//! The window: top bar, sidebar and pages. Every user action goes through [`Root::handle`];
//! what the pages show comes from `model`. Store reads and writes run on GPUI's background
//! executor and scans, checks, approved actions and steward's own update on their own threads,
//! so the UI thread
//! never waits for IO, except for saving the small settings file and reading the install-kind
//! marker once.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context as _, anyhow};
use gpui::{
    AccessibleAction, AnyElement, App, Context, Div, ElementId, Entity, FocusHandle, FontWeight,
    Global, PromptLevel, Rgba, Role, SharedString, Stateful, Subscription, SystemNotification,
    Toggled, UniformListScrollHandle, Window, WindowAppearance, actions, div, prelude::*, px,
    relative, rgb, uniform_list,
};
use steward_app::actions::Here;
use steward_app::apply::{self, Applied, Cancel, Prepared, Spec};
use steward_app::check::{self, CheckOptions, CheckReport, Plan};
use steward_app::settings::{HISTORY_RANGE, OpenOn, Settings, Stopped, Theme, UpdateSettings};
use steward_app::update::{self, Kind, Report};
use steward_app::updates::{self, Judged, Label, NOT_JUDGED, Updates};
use steward_app::{ScanOptions, ScanResult, authorize, policy};
use steward_core::text::{format_day, now_ms};
use steward_core::{ComponentKind, EnvKind, Finding, Severity};
use steward_online::Source;
use steward_online::http::Https;

use crate::input::{Changed, TextInput};
use crate::model::{
    self, Busy, Column, Data, EnvData, HistoryFilter, Op, Page, Selection, Sort, UpdateRow,
};

actions!(steward, [Tab, TabPrev, FocusSearch, ClearSearch]);

/// A monospace font every platform has.
const MONO: &str = if cfg!(windows) {
    "Consolas"
} else if cfg!(target_os = "macos") {
    "Menlo"
} else {
    "DejaVu Sans Mono"
};

/// ponytail: release notes drawn in the evidence panel; a scrolling text view if people want
/// whole changelogs in the window.
const MAX_NOTES_CHARS: usize = 3000;

/// Colors of the light and dark themes, from the approved mockup.
#[derive(Clone, Copy)]
pub struct Palette {
    pub bg: Rgba,
    pub panel: Rgba,
    pub line: Rgba,
    pub text: Rgba,
    pub muted: Rgba,
    pub accent: Rgba,
    pub on_accent: Rgba,
    pub hover: Rgba,
    pub sel: Rgba,
    pub warn: Rgba,
    pub danger: Rgba,
}

impl Global for Palette {}

impl Palette {
    pub fn new(dark: bool) -> Self {
        if dark {
            Self {
                bg: rgb(0x101317),
                panel: rgb(0x171b20),
                line: rgb(0x2b3139),
                text: rgb(0xe6e9ed),
                muted: rgb(0xa0a8b3),
                accent: rgb(0x5b95ff),
                on_accent: rgb(0x0b0d10),
                hover: rgb(0x1f242b),
                sel: rgb(0x1b2940),
                warn: rgb(0xf0a060),
                danger: rgb(0xff8a80),
            }
        } else {
            Self {
                bg: rgb(0xf5f6f8),
                panel: rgb(0xffffff),
                line: rgb(0xdfe3e8),
                text: rgb(0x15181c),
                muted: rgb(0x565e69),
                accent: rgb(0x1d63d6),
                on_accent: rgb(0xffffff),
                hover: rgb(0xedf0f4),
                sel: rgb(0xe3ecfb),
                warn: rgb(0xb54708),
                danger: rgb(0xb42318),
            }
        }
    }
}

pub fn is_dark(theme: Theme, appearance: WindowAppearance) -> bool {
    match theme {
        Theme::System => matches!(
            appearance,
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        ),
        Theme::Light => false,
        Theme::Dark => true,
    }
}

/// Everything a control can ask for.
#[derive(Clone)]
enum Msg {
    Page(Page),
    Select(Selection),
    Kind(Option<ComponentKind>),
    SortBy(Column),
    Scan,
    Expect {
        selector: String,
        finding: Finding,
        on: bool,
    },
    Theme(Theme),
    OpenOn(OpenOn),
    ScanOnLaunch,
    Distro(String),
    Stopped(Stopped),
    OpenFolder,
    Export,
    Delete,
    DismissError,
    Check,
    SendCheck,
    CancelCheck,
    StopCheck,
    /// An update group by its accessible name.
    SelectUpdate(String),
    /// Opened only when `model::openable` holds.
    OpenUrl(String),
    Source(Source),
    Notifications,
    CheckForUpdates,
    InstallUpdate,
    /// Opens the disclosure panel of an action or reinstall, by id.
    Review(String),
    /// Closes it.
    CloseReview(String),
    /// Approve and run, by id: the yes to what the panel shows.
    Approve(String),
    /// Cancels the running action, by id, while its command has not started.
    CancelAction(String),
    HistoryState(HistoryFilter),
}

/// The action that runs after Approve and run.
struct Acting {
    id: String,
    spec: Spec,
    cancel: Arc<Cancel>,
    started: Instant,
}

/// Where Check for updates and Install are.
enum SelfUpdate {
    Idle,
    Checking,
    Checked(Box<Report>),
    /// Downloading, checking and installing the newer release of the report.
    Installing {
        report: Box<Report>,
        started: Instant,
    },
}

/// Where the online check is.
enum CheckState {
    Idle,
    /// Building the list of what it sends; nothing is sent.
    Planning,
    /// The list is shown; nothing was sent.
    Listed(Box<Listed>),
    Running {
        started: Instant,
        stop: Arc<AtomicBool>,
    },
}

/// What Check online shows before anything is sent.
struct Listed {
    heading: String,
    /// Environments left out, with why.
    left_out: Vec<String>,
    /// Everything the check sends in words, or why there is no list.
    text: Result<String, String>,
    /// `None` when there is nothing to send.
    pending: Option<Pending>,
}

/// One check, built when Check online was pressed. Send this list moves it whole into the check
/// thread: nothing is rebuilt after the user's yes, and settings changed while the list is open
/// do not change what is sent.
struct Pending {
    plan: Plan,
    opts: CheckOptions,
    selectors: Vec<String>,
    /// (selector, name) of each environment, for the attention summary.
    names: Vec<(String, String)>,
    periods: UpdateSettings,
}

/// What the check thread returns.
struct CheckDone {
    report: CheckReport,
    /// What needs attention now, or why the updates could not be judged.
    summary: anyhow::Result<Option<String>>,
}

pub struct Root {
    db: PathBuf,
    config: PathBuf,
    settings: Settings,
    /// Why the settings file could not be read. While set, settings are not saved, so a file
    /// the user can still fix is never overwritten.
    settings_error: Option<String>,
    data: Option<Data>,
    loaded: bool,
    selection: Selection,
    page: Page,
    kind: Option<ComponentKind>,
    sort: Sort,
    rows: Vec<(usize, usize)>,
    counts: (usize, [usize; 4]),
    search: gpui::Entity<TextInput>,
    history: Entity<TextInput>,
    history_error: Option<String>,
    exclude: Entity<TextInput>,
    exclude_error: Option<String>,
    wait: Entity<TextInput>,
    wait_error: Option<String>,
    line_wait: Entity<TextInput>,
    line_wait_error: Option<String>,
    /// The running executable, and how it was installed (read once, when the window opens).
    exe: Option<PathBuf>,
    install_kind: Result<Kind, String>,
    self_update: SelfUpdate,
    /// Why the last Check for updates or Install failed.
    update_error: Option<String>,
    scanning: Option<Instant>,
    busy: bool,
    check: CheckState,
    /// (selector, name) of the environments the last check covered, until the next one: the
    /// attention banner is worked out from the current data for them.
    last_check: Option<Vec<(String, String)>>,
    /// The update group the evidence panel shows, by accessible name.
    update_sel: Option<String>,
    /// The action whose disclosure panel is open, by id.
    review: Option<String>,
    acting: Option<Acting>,
    /// The running or last action's output, cleaned, the last `model::MAX_OUTPUT_LINES`; never
    /// stored.
    output: VecDeque<String>,
    /// How the last action ended, until the next one starts.
    action_result: Option<(String, Vec<String>)>,
    history_filter: HistoryFilter,
    /// Only the newest store read is shown.
    generation: u64,
    status: Option<String>,
    error: Option<String>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl Root {
    pub fn new(
        db: PathBuf,
        config: PathBuf,
        settings: Settings,
        settings_error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            TextInput::new(
                "search",
                "Search everything",
                "Search software by name or location",
                String::new(),
                cx,
            )
        });
        let mut field = |id, label, placeholder, text: String| {
            cx.new(|cx| TextInput::new(id, label, placeholder, text, cx))
        };
        let history = field(
            "history",
            "History to keep, scans per environment",
            "50",
            settings.history.scans_per_environment.to_string(),
        );
        let exclude = field(
            "exclude",
            "Exclude names",
            "@company/*, internal-tool",
            settings.check.exclude.join(", "),
        );
        let wait = field(
            "wait-days",
            "Wait before calling an update safe",
            "7",
            settings.updates.wait_days.to_string(),
        );
        let line_wait = field(
            "line-wait-days",
            "Wait for a new release line of a runtime",
            "30",
            settings.updates.new_runtime_line_wait_days.to_string(),
        );
        let text = |input: &Entity<TextInput>, cx: &App| input.read(cx).text().to_string();
        let subscriptions = vec![
            cx.subscribe(&search, |this, _, _: &Changed, cx| this.search_changed(cx)),
            cx.subscribe(&history, move |this, input, _: &Changed, cx| {
                let text = text(&input, cx).trim().to_string();
                this.history_changed(&text, cx);
            }),
            cx.subscribe_in(
                &exclude,
                window,
                move |this, input, _: &Changed, window, cx| {
                    let result = model::with_exclude(&this.settings, &text(input, cx));
                    this.exclude_error = result
                        .as_ref()
                        .err()
                        .map(|e| format!("{e}; the saved list stays as it was."));
                    this.apply_settings(result, window, cx);
                },
            ),
            cx.subscribe_in(
                &wait,
                window,
                move |this, input, _: &Changed, window, cx| {
                    let saved = this.settings.updates.wait_days;
                    let result = model::with_wait(&this.settings, &text(input, cx), false);
                    this.wait_error = result
                        .as_ref()
                        .err()
                        .map(|e| format!("{e}; the saved value stays {saved}."));
                    this.apply_settings(result, window, cx);
                },
            ),
            cx.subscribe_in(
                &line_wait,
                window,
                move |this, input, _: &Changed, window, cx| {
                    let saved = this.settings.updates.new_runtime_line_wait_days;
                    let result = model::with_wait(&this.settings, &text(input, cx), true);
                    this.line_wait_error = result
                        .as_ref()
                        .err()
                        .map(|e| format!("{e}; the saved value stays {saved}."));
                    this.apply_settings(result, window, cx);
                },
            ),
            cx.observe_window_appearance(window, |this, window, cx| this.apply_theme(window, cx)),
        ];
        // A click on the notification after a check opens the Updates page.
        if let Some(handle) = window.window_handle().downcast::<Root>() {
            cx.on_system_notification_response(move |_, cx| {
                handle
                    .update(cx, |this, window, cx| {
                        this.page = Page::Updates;
                        window.activate_window();
                        cx.notify();
                    })
                    .ok();
            });
        }
        // Closing the window while it installs would stop the update between its renames, and
        // while an action runs would leave it open in the history.
        let root = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            root.update(cx, |this, cx| {
                let Some(why) = model::close_refused(&this.busy(), this.action_started()) else {
                    return true;
                };
                this.status = Some(why);
                cx.notify();
                false
            })
            .unwrap_or(true)
        });
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let exe = std::env::current_exe().ok();
        let mut this = Self {
            db,
            config,
            settings,
            settings_error,
            data: None,
            loaded: false,
            selection: Selection::All,
            page: Page::Overview,
            kind: None,
            sort: Sort::default(),
            rows: Vec::new(),
            counts: (0, [0; 4]),
            search,
            history,
            history_error: None,
            exclude,
            exclude_error: None,
            wait,
            wait_error: None,
            line_wait,
            line_wait_error: None,
            install_kind: exe
                .as_deref()
                .ok_or_else(|| update::NOT_FROM_A_RELEASE.to_string())
                .and_then(update::install_kind),
            exe,
            self_update: SelfUpdate::Idle,
            update_error: None,
            scanning: None,
            busy: false,
            check: CheckState::Idle,
            last_check: None,
            update_sel: None,
            review: None,
            acting: None,
            output: VecDeque::new(),
            action_result: None,
            history_filter: HistoryFilter::All,
            generation: 0,
            status: None,
            error: None,
            focus,
            scroll: UniformListScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        this.apply_theme(window, cx);
        this.reload(window, cx);
        this
    }

    fn envs(&self) -> &[EnvData] {
        self.data.as_ref().map_or(&[], |d| &d.envs)
    }

    fn updates(&self) -> Option<&Updates> {
        self.data.as_ref().and_then(|d| d.updates.as_ref().ok())
    }

    /// "Windows host" or "WSL · Ubuntu" for a selector.
    fn env_label(&self, selector: &str) -> String {
        self.envs()
            .iter()
            .find(|e| e.env.selector() == selector)
            .map_or_else(|| selector.to_string(), model::env_title)
    }

    fn apply_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.set_global(Palette::new(is_dark(
            self.settings.theme,
            window.appearance(),
        )));
        cx.notify();
    }

    fn refresh(&mut self, cx: &App) {
        let query = self.search.read(cx).text().to_string();
        let envs = self.data.as_ref().map_or(&[][..], |d| &d.envs);
        self.rows = model::inventory_rows(envs, &self.selection, self.kind, &query, self.sort);
        self.counts = model::kind_counts(envs, &self.selection, &query);
    }

    fn search_changed(&mut self, cx: &mut Context<Self>) {
        if !self.search.read(cx).text().is_empty() {
            self.page = Page::Inventory;
        }
        self.refresh(cx);
        cx.notify();
    }

    fn history_changed(&mut self, text: &str, cx: &mut Context<Self>) {
        match text.parse::<usize>() {
            Ok(n) if HISTORY_RANGE.contains(&n) => {
                self.history_error = None;
                if self.settings.history.scans_per_environment != n {
                    self.settings.history.scans_per_environment = n;
                    self.save_settings();
                }
            }
            _ => {
                self.history_error = Some(format!(
                    "Enter a whole number from {} to {}; the saved value stays {}.",
                    HISTORY_RANGE.start(),
                    HISTORY_RANGE.end(),
                    self.settings.history.scans_per_environment
                ));
            }
        }
        cx.notify();
    }

    // ponytail: the settings file is a few hundred bytes written with an atomic rename, so it
    // is saved on the UI thread; move it to a background queue if it ever shows in frame times.
    fn save_settings(&mut self) {
        if let Some(e) = &self.settings_error {
            self.error = Some(format!(
                "Settings were not saved because the settings file is invalid: {e}"
            ));
            return;
        }
        if let Err(e) = self.settings.save(&self.config) {
            self.error = Some(format!("Settings were not saved: {e:#}"));
        }
    }

    /// Saves changed settings, and reads the store again when they change what the update
    /// labels say. An error leaves the settings as they are.
    fn apply_settings(
        &mut self,
        new: Result<Settings, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Ok(new) = new
            && new != self.settings
        {
            let judged = new.check != self.settings.check || new.updates != self.settings.updates;
            self.settings = new;
            self.save_settings();
            if judged {
                self.reload(window, cx);
            }
        }
        cx.notify();
    }

    /// Reads the store off the UI thread and shows the result, unless a newer read started.
    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        let (db, config) = (self.db.clone(), self.config.clone());
        let opts = CheckOptions::from_settings(&self.settings, false);
        let periods = self.settings.updates;
        let task = cx.background_executor().spawn(async move {
            model::load(&db, &config, &Here::current(), &opts, &periods, now_ms())
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                if this.generation == generation {
                    this.loaded(result, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn loaded(
        &mut self,
        result: anyhow::Result<Option<Data>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let first = !self.loaded;
        self.loaded = true;
        match result {
            Ok(data) => {
                self.data = data.filter(|d| !d.envs.is_empty());
                self.selection = if first {
                    Selection::initial(&self.settings, self.envs())
                } else {
                    self.selection.keep(self.envs())
                };
            }
            Err(e) => {
                self.error = Some(format!("Could not read {}: {e:#}", self.db.display()));
            }
        }
        self.refresh(cx);
        cx.notify();
        if first && self.settings.scan_on_launch {
            self.start_scan(window, cx);
        }
    }

    fn handle(&mut self, msg: Msg, window: &mut Window, cx: &mut Context<Self>) {
        match msg {
            Msg::Page(p) => {
                self.page = p;
                if model::reload_on_entry(p, &self.busy()) {
                    self.reload(window, cx);
                }
            }
            Msg::Select(s) => {
                self.settings.last_environment = match &s {
                    Selection::All => None,
                    Selection::Env(sel) => Some(sel.clone()),
                };
                self.selection = s;
                self.save_settings();
                self.refresh(cx);
            }
            Msg::Kind(k) => {
                self.kind = k;
                self.refresh(cx);
            }
            Msg::SortBy(c) => {
                self.sort = self.sort.click(c);
                self.refresh(cx);
            }
            Msg::Scan => self.start_scan(window, cx),
            Msg::Expect {
                selector,
                finding,
                on,
            } => self.set_expected(selector, finding, on, window, cx),
            Msg::Theme(t) => {
                self.settings.theme = t;
                self.save_settings();
                self.apply_theme(window, cx);
            }
            Msg::OpenOn(o) => {
                self.settings.open_on = o;
                self.save_settings();
            }
            Msg::ScanOnLaunch => {
                self.settings.scan_on_launch = !self.settings.scan_on_launch;
                self.save_settings();
            }
            Msg::Distro(name) => {
                let known = model::known_distros(self.envs());
                let docker = known.iter().any(|(n, d)| *d && *n == name);
                let on = !model::distro_on(&self.settings.wsl, &name, docker);
                model::set_distro(&mut self.settings.wsl, &known, &name, on);
                self.save_settings();
            }
            Msg::Stopped(s) => {
                self.settings.wsl.stopped = s;
                self.save_settings();
            }
            Msg::OpenFolder => self.open_folder(cx),
            Msg::Export => self.export(window, cx),
            Msg::Delete => self.delete(window, cx),
            Msg::DismissError => self.error = None,
            Msg::Check => self.start_check(window, cx),
            Msg::SendCheck => self.send_check(window, cx),
            Msg::CancelCheck => {
                if matches!(self.check, CheckState::Listed(_)) {
                    self.check = CheckState::Idle;
                    self.status = Some("Nothing was sent.".into());
                }
            }
            Msg::StopCheck => {
                if let CheckState::Running { stop, .. } = &self.check {
                    stop.store(true, Ordering::SeqCst);
                }
            }
            Msg::SelectUpdate(name) => self.update_sel = Some(name),
            Msg::OpenUrl(url) => {
                if model::openable(&url) {
                    cx.open_url(&url);
                }
            }
            Msg::Source(source) => {
                let mut new = self.settings.clone();
                let disabled = &mut new.check.disabled_sources;
                if disabled.iter().any(|d| d == source.id()) {
                    disabled.retain(|d| d != source.id());
                } else {
                    disabled.push(source.id().to_string());
                }
                self.apply_settings(Ok(new), window, cx);
            }
            Msg::Notifications => {
                self.settings.notifications.enabled = !self.settings.notifications.enabled;
                self.save_settings();
            }
            Msg::CheckForUpdates => self.check_for_updates(window, cx),
            Msg::InstallUpdate => self.install_update(window, cx),
            Msg::Review(id) => self.review = Some(id),
            Msg::CloseReview(id) => {
                if self.review.as_ref() == Some(&id) {
                    self.review = None;
                }
            }
            Msg::Approve(id) => self.approve(id, window, cx),
            Msg::CancelAction(id) => {
                if let Some(a) = self.acting.as_ref().filter(|a| a.id == id) {
                    let started = a.cancel.request();
                    self.status = Some(model::cancel_text(started, a.spec.timeout_secs));
                }
            }
            Msg::HistoryState(f) => self.history_filter = f,
        }
        cx.notify();
    }

    fn check_idle(&self) -> bool {
        matches!(self.check, CheckState::Idle)
    }

    fn updating(&self) -> bool {
        matches!(self.self_update, SelfUpdate::Installing { .. })
    }

    /// What runs or is open, for `model::refused`.
    fn busy(&self) -> Busy {
        Busy {
            scanning: self.scanning.is_some(),
            check_open: !self.check_idle(),
            deleting: self.busy,
            updating: self.updating(),
            acting: self.acting.is_some(),
        }
    }

    /// When the running action's command started, and its timeout.
    fn action_started(&self) -> Option<(i64, u64)> {
        let a = self.acting.as_ref()?;
        Some((a.cancel.started()?, a.spec.timeout_secs))
    }

    /// Check for updates: asks steward's feed on its own thread. Pressing it is the request to
    /// go online, as running `steward update` is.
    fn check_for_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(
            self.self_update,
            SelfUpdate::Checking | SelfUpdate::Installing { .. }
        ) {
            return;
        }
        let Some(exe) = self.exe.clone() else {
            self.update_error = Some("steward could not find its own program file.".into());
            return;
        };
        self.self_update = SelfUpdate::Checking;
        self.update_error = None;
        cx.spawn_in(window, async move |this, cx| {
            let result = on_thread("steward-update", move || {
                let https = Https::new().map_err(anyhow::Error::msg)?;
                Ok(update::report(&https, &exe, update::PUBLIC_KEY))
            })
            .await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(report) => this.self_update = SelfUpdate::Checked(Box::new(report)),
                    Err(e) => {
                        this.self_update = SelfUpdate::Idle;
                        this.update_error = Some(format!("Check for updates failed: {e:#}"));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Install steward X: downloads the release file on its own thread, checks its signature and
    /// runs the install step of this copy's kind, which starts the new window. The window then
    /// quits. Refused while a scan, an online check or a deletion runs or is open.
    fn install_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let SelfUpdate::Checked(report) = &self.self_update else {
            return;
        };
        let Some((feed, kind)) = report.installable() else {
            return;
        };
        if let Some(why) = model::refused(Op::Install, &self.busy()) {
            self.status = Some(why.into());
            return;
        }
        let Some(exe) = self.exe.clone() else {
            return;
        };
        let feed = feed.clone();
        let SelfUpdate::Checked(report) =
            std::mem::replace(&mut self.self_update, SelfUpdate::Idle)
        else {
            return;
        };
        self.self_update = SelfUpdate::Installing {
            report,
            started: Instant::now(),
        };
        self.update_error = None;
        self.status = None;
        let appimage = std::env::var_os("APPIMAGE").map(PathBuf::from);
        let appdir = std::env::var_os("APPDIR").map(PathBuf::from);
        cx.spawn_in(window, async move |this, cx| {
            let result = on_thread("steward-update", move || {
                let https = Https::new().map_err(anyhow::Error::msg)?;
                let downloads =
                    update::downloads().context("no home directory to download into")?;
                let installed = update::Installed {
                    kind,
                    exe: &exe,
                    appimage: appimage.as_deref(),
                    appdir: appdir.as_deref(),
                    downloads: &downloads,
                };
                update::install(&https, &feed, &installed, true, update::PUBLIC_KEY)
                    .map_err(anyhow::Error::msg)
            })
            .await;
            this.update(cx, |this, cx| {
                let state = std::mem::replace(&mut this.self_update, SelfUpdate::Idle);
                match result {
                    // The setup runs, or the new window started: this one makes way.
                    Ok(done) if done.exit => cx.quit(),
                    Ok(done) => this.status = Some(done.text),
                    Err(e) => {
                        if let SelfUpdate::Installing { report, .. } = state {
                            this.self_update = SelfUpdate::Checked(report);
                        }
                        this.update_error = Some(format!("The update failed: {e:#}"));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        self.redraw_while(window, cx, Self::updating);
    }

    /// Check online: works out the environments (decided before M7, ADR-023) and the list of what a check
    /// sends, off the UI thread, and shows it. Nothing is sent.
    fn start_check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.check_idle() {
            return;
        }
        if let Some(why) = model::refused(Op::Check, &self.busy()) {
            self.status = Some(why.into());
            return;
        }
        self.page = Page::Updates;
        let c = model::checkable(self.envs(), &self.selection);
        let mut left_out: Vec<String> = c
            .never_scanned
            .iter()
            .map(|n| format!("{n}: never scanned"))
            .collect();
        left_out.extend(c.old_scans.iter().map(|n| {
            format!("{n}: its latest scan is from an older steward; scan it again first")
        }));
        let names: Vec<&str> = c.names.iter().map(|(_, n)| n.as_str()).collect();
        let heading = if names.is_empty() {
            "Check online: no environment to check".to_string()
        } else {
            format!("Check online: {}", names.join(", "))
        };
        // As the CLI does, never check with defaults in place of a settings file that could not
        // be read: they would drop its excluded names and disabled sources.
        let refused = match &self.settings_error {
            Some(e) => Some(format!(
                "Nothing is checked while the settings file is invalid, because its excluded \
                 names and disabled sources would not apply. Fix or delete it, then reopen \
                 steward: {e}"
            )),
            None if c.selectors.is_empty() => {
                Some("No selected environment has a scan an online check can use.".into())
            }
            None => None,
        };
        if let Some(why) = refused {
            self.check = CheckState::Listed(Box::new(Listed {
                heading,
                left_out,
                text: Err(why),
                pending: None,
            }));
            return;
        }
        self.check = CheckState::Planning;
        let opts = CheckOptions::from_settings(&self.settings, false);
        let periods = self.settings.updates;
        let db = self.db.clone();
        let selectors = c.selectors.clone();
        let task = cx.background_executor().spawn(async move {
            let store = steward_app::open_existing(&db)?;
            check::plan(&store, &selectors, &opts, now_ms()).map(|plan| (plan, opts))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                let (text, pending) = match result {
                    Ok((plan, opts)) => {
                        let send = plan.disclosures.iter().any(|d| d.contacted);
                        let text = check::disclosure_text(&plan);
                        let pending = send.then_some(Pending {
                            plan,
                            opts,
                            selectors: c.selectors,
                            names: c.names,
                            periods,
                        });
                        (Ok(text), pending)
                    }
                    Err(e) => (Err(format!("{e:#}")), None),
                };
                this.check = CheckState::Listed(Box::new(Listed {
                    heading,
                    left_out,
                    text,
                    pending,
                }));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Send this list: runs the pending check on its own thread, then shows what needs
    /// attention, and at most one system notification.
    fn send_check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Only a listed check with something to send starts one; any other state stays as it is.
        if let Some(why) = model::refused(Op::Check, &self.busy()) {
            self.status = Some(why.into());
            return;
        }
        let CheckState::Listed(listed) = &mut self.check else {
            return;
        };
        let Some(pending) = listed.pending.take() else {
            return;
        };
        let stop = Arc::new(AtomicBool::new(false));
        self.check = CheckState::Running {
            started: Instant::now(),
            stop: stop.clone(),
        };
        self.last_check = None;
        self.status = None;
        let names = pending.names.clone();
        let db = self.db.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = run_check(db, pending, stop).await;
            this.update_in(cx, |this, window, cx| {
                this.check = CheckState::Idle;
                match result {
                    Ok(done) => {
                        this.status = Some(model::check_summary(&done.report));
                        this.last_check = Some(names);
                        let summary = match done.summary {
                            Ok(s) => s,
                            Err(e) => {
                                this.error = Some(format!(
                                    "The check finished, but its updates could not be judged: \
                                     {e:#}"
                                ));
                                None
                            }
                        };
                        let enabled = this.settings.notifications.enabled;
                        if let Some(text) = model::notification(enabled, summary.as_deref()) {
                            // The only notification steward shows; a newer one replaces it.
                            cx.show_system_notification(SystemNotification {
                                tag: "check".into(),
                                title: "Updates need your attention".into(),
                                body: text.to_string().into(),
                                actions: Vec::new(),
                            });
                        }
                    }
                    Err(e) => this.error = Some(format!("Check failed: {e:#}")),
                }
                this.reload(window, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        self.redraw_while(window, cx, |this| {
            matches!(this.check, CheckState::Running { .. })
        });
    }

    /// Redraws once a second while `running` holds, for the elapsed seconds.
    fn redraw_while(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        running: fn(&Self) -> bool,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let more = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        running(this)
                    })
                    .unwrap_or(false);
                if !more {
                    break;
                }
            }
        })
        .detach();
    }

    fn start_scan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(why) = model::refused(Op::Scan, &self.busy()) {
            self.status = Some(why.into());
            return;
        }
        let mut opts = ScanOptions::from_settings(&self.settings);
        let ask = model::stopped_to_ask(&self.settings, self.envs());
        self.scanning = Some(Instant::now());
        self.status = None;
        let db = self.db.clone();
        cx.spawn_in(window, async move |this, cx| {
            let (mut started, mut declined) = (Vec::new(), Vec::new());
            for name in ask {
                let Ok(answer) = this.update_in(cx, |_, window, cx| {
                    window.prompt(
                        PromptLevel::Info,
                        &format!("Start {name} to scan it?"),
                        Some("steward never starts a distro without asking."),
                        &["Start and scan", "Skip"],
                        cx,
                    )
                }) else {
                    return;
                };
                if answer.await == Ok(0) {
                    started.push(name);
                } else {
                    declined.push(name);
                }
            }
            model::apply_answers(&mut opts, &started, &declined);
            let result = run_scan(db, opts).await;
            this.update_in(cx, |this, window, cx| {
                this.scanning = None;
                match result {
                    Ok(r) => this.status = Some(model::scan_summary(&r)),
                    Err(e) => this.error = Some(format!("Scan failed: {e:#}")),
                }
                this.reload(window, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        self.redraw_while(window, cx, |this| this.scanning.is_some());
    }

    /// Approve and run: the yes to the action whose disclosure the panel shows. It runs on its
    /// own `steward-action` thread through `apply::approved`, as `steward apply` runs it after a
    /// yes, and its output lines come back through a channel. Refused while anything else runs
    /// or is open, and for an action `prepare` did not accept.
    fn approve(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let prepared = self.data.as_ref().and_then(|d| d.prepared.get(&id));
        // Only the action whose disclosure is open can be approved.
        let open = self.review.as_deref() == Some(id.as_str());
        if let Some(why) = model::approve_refused(prepared, open, &self.busy()) {
            self.status = Some(why);
            return;
        }
        let Some(Ok(prepared)) = prepared.cloned() else {
            return;
        };
        let cancel = Arc::new(Cancel::default());
        self.acting = Some(Acting {
            id: id.clone(),
            spec: prepared.spec.clone(),
            cancel: cancel.clone(),
            started: Instant::now(),
        });
        self.output.clear();
        self.action_result = None;
        self.status = None;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        cx.spawn_in(window, async move |this, cx| {
            while let Some(line) = rx.recv().await {
                let shown = this.update(cx, |this, cx| {
                    model::push_line(&mut this.output, line);
                    cx.notify();
                });
                if shown.is_err() {
                    break;
                }
            }
        })
        .detach();
        let work = ActionWork {
            db: self.db.clone(),
            config: self.config.clone(),
            // The environments the window plans for, as `model::load` judges them.
            selectors: model::checkable(self.envs(), &Selection::All).selectors,
            retention: self.settings.history.scans_per_environment,
            cancel,
        };
        let spec = prepared.spec.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = run_action(work, prepared, tx).await;
            this.update_in(cx, |this, window, cx| {
                this.acting = None;
                // Until the store is read again, the action is neither offered nor open.
                if let Some(d) = this.data.as_mut() {
                    d.finished(&id);
                }
                if this.review.as_deref() == Some(id.as_str()) {
                    this.review = None;
                }
                this.action_result = Some((id, model::applied_lines(&spec, &result)));
                this.reload(window, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        self.redraw_while(window, cx, |this| this.acting.is_some());
    }

    fn set_expected(
        &mut self,
        selector: String,
        finding: Finding,
        on: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let db = self.db.clone();
        let task = cx
            .background_executor()
            .spawn(async move { model::set_expected(&db, &selector, &finding, on) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                if let Err(e) = result {
                    this.error = Some(format!("Could not change the mark: {e:#}"));
                }
                this.reload(window, cx);
            })
            .ok();
        })
        .detach();
    }

    fn open_folder(&mut self, cx: &mut Context<Self>) {
        if self.db.exists() {
            cx.reveal_path(&self.db);
        } else if let Some(dir) = self.db.parent().filter(|d| d.is_dir()) {
            cx.open_with_system(dir);
        } else {
            self.status =
                Some("There is no data folder yet; it is created by the first scan.".into());
        }
    }

    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.data.is_none() {
            self.status = Some("Nothing to export yet: run a scan first.".into());
            return;
        }
        let dir = std::env::home_dir()
            .or_else(|| self.db.parent().map(PathBuf::from))
            .unwrap_or_default();
        let path = cx.prompt_for_new_path(&dir, Some("steward-export.json"));
        let db = self.db.clone();
        cx.spawn_in(window, async move |this, cx| {
            let path = match path.await {
                Ok(Ok(Some(p))) => p,
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(e)) => {
                    this.update(cx, |this, cx| {
                        this.error = Some(format!("Could not open the save dialog: {e:#}"));
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            let task = cx.background_executor().spawn(async move {
                let doc = steward_app::export(&steward_app::open_existing(&db)?)?;
                let text = serde_json::to_string_pretty(&doc)? + "\n";
                std::fs::write(&path, text)
                    .with_context(|| format!("writing {}", path.display()))?;
                let n = doc["environments"].as_array().map_or(0, Vec::len);
                anyhow::Ok(format!(
                    "Exported {} to {}",
                    model::plural(n, "environment", "environments"),
                    path.display()
                ))
            });
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(s) => this.status = Some(s),
                    Err(e) => this.error = Some(format!("Export failed: {e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(why) = model::refused(Op::Delete, &self.busy()) {
            self.status = Some(why.into());
            return;
        }
        let default = steward_app::default_db().ok().as_deref() == Some(self.db.as_path());
        let registry = if cfg!(windows) && default {
            format!(
                ", and the notification registration HKCU\\{}",
                steward_app::NOTIFICATION_KEY
            )
        } else {
            String::new()
        };
        let detail = format!(
            "This deletes the database {} with all scan history, stored answers and the \
             history of maintenance actions, the settings file {}{registry}. It cannot be \
             undone. {} and {} stay: delete them by hand, or revoke each authorization with \
             `steward authorization revoke`.",
            self.db.display(),
            self.config.display(),
            policy::path(&self.config).display(),
            authorize::path(&self.config).display()
        );
        let answer = window.prompt(
            PromptLevel::Critical,
            "Delete all steward data?",
            Some(&detail),
            &["Delete", "Cancel"],
            cx,
        );
        let (db, config) = (self.db.clone(), self.config.clone());
        cx.spawn_in(window, async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let ok = this
                .update(cx, |this, cx| {
                    // Something may have started while the prompt was open.
                    let why = model::refused(Op::Delete, &this.busy());
                    this.busy = why.is_none();
                    if let Some(why) = why {
                        this.status = Some(why.into());
                        cx.notify();
                    }
                    this.busy
                })
                .unwrap_or(false);
            if !ok {
                return;
            }
            let task = cx.background_executor().spawn(async move {
                let mut deleted: Vec<String> = steward_app::delete_data(&db)?
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect();
                match std::fs::remove_file(&config) {
                    Ok(()) => deleted.push(config.display().to_string()),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => {
                        return Err(anyhow!(e).context(format!("deleting {}", config.display())));
                    }
                }
                deleted.extend(steward_app::delete_notification_registration(&db)?);
                anyhow::Ok(deleted)
            });
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(deleted) => {
                        this.settings = Settings::default();
                        this.settings_error = None;
                        this.history_error = None;
                        this.exclude_error = None;
                        this.wait_error = None;
                        this.line_wait_error = None;
                        this.last_check = None;
                        let s = &this.settings;
                        for (input, text) in [
                            (&this.history, s.history.scans_per_environment.to_string()),
                            (&this.exclude, s.check.exclude.join(", ")),
                            (&this.wait, s.updates.wait_days.to_string()),
                            (
                                &this.line_wait,
                                s.updates.new_runtime_line_wait_days.to_string(),
                            ),
                        ] {
                            input.update(cx, |i, cx| i.set_text(text, window, cx));
                        }
                        // GPUI registers the id once per process, so with the key gone this
                        // window's next notifications may not show.
                        let restart = if deleted.iter().any(|d| d.starts_with("HKCU\\")) {
                            " System notifications show again after steward is restarted."
                        } else {
                            ""
                        };
                        this.status = Some(if deleted.is_empty() {
                            "There was no steward data to delete.".to_string()
                        } else {
                            format!("Deleted all steward data: {}.{restart}", deleted.join(", "))
                        });
                        this.apply_theme(window, cx);
                    }
                    Err(e) => this.error = Some(format!("Delete failed: {e:#}")),
                }
                this.reload(window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// A focusable control that sends `msg` on click, Enter, Space and the accessibility
    /// "click" action (UI Automation Invoke, Toggle or Select). The accessible name is
    /// `name`; children give the visible text.
    fn control(
        &self,
        id: impl Into<ElementId>,
        role: Role,
        name: impl Into<SharedString>,
        msg: Msg,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        let (click, a11y) = (cx.entity().downgrade(), cx.entity().downgrade());
        let m = msg.clone();
        div()
            .id(id)
            .focusable()
            .tab_stop(true)
            .role(role)
            .aria_label(name)
            .cursor_pointer()
            .border_1()
            .border_color(gpui::transparent_black())
            .rounded_md()
            .focus_visible(move |s| s.border_color(p.accent))
            .on_click(move |_, window, cx| {
                click
                    .update(cx, |this, cx| this.handle(msg.clone(), window, cx))
                    .ok();
            })
            .on_a11y_action(AccessibleAction::Click, move |_, window, cx| {
                a11y.update(cx, |this, cx| this.handle(m.clone(), window, cx))
                    .ok();
            })
    }

    fn button(
        &self,
        id: impl Into<ElementId>,
        name: impl Into<SharedString>,
        label: impl Into<SharedString>,
        msg: Msg,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        self.control(id, Role::Button, name, msg, cx)
            .border_color(p.line)
            .hover(move |s| s.bg(p.hover))
            .px_3()
            .py_1()
            .child(label.into())
    }

    fn radio(
        &self,
        id: impl Into<ElementId>,
        name: impl Into<SharedString>,
        label: impl Into<SharedString>,
        on: bool,
        msg: Msg,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        self.control(id, Role::RadioButton, name, msg, cx)
            .aria_toggled(if on { Toggled::True } else { Toggled::False })
            .px_3()
            .py_1()
            .when(!on, |d| d.hover(move |s| s.bg(p.hover)))
            .when(on, |d| d.bg(p.sel).font_weight(FontWeight::SEMIBOLD))
            .child(label.into())
    }

    fn switch(
        &self,
        id: impl Into<ElementId>,
        name: impl Into<SharedString>,
        on: bool,
        msg: Msg,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        self.control(id, Role::Switch, name, msg, cx)
            .aria_toggled(if on { Toggled::True } else { Toggled::False })
            .flex_none()
            .w(px(42.))
            .h(px(24.))
            .rounded_full()
            .bg(if on { p.accent } else { p.line })
            .child(
                div()
                    .size(px(18.))
                    .mt(px(2.))
                    .ml(px(if on { 20. } else { 2. }))
                    .rounded_full()
                    .bg(if on { p.on_accent } else { p.panel }),
            )
    }

    fn top_bar(&self, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let scan_label = match self.scanning {
            Some(t) => format!("Scanning… {} s", t.elapsed().as_secs()),
            None => "Scan now".into(),
        };
        let last = match self.updates().and_then(model::last_answer_ms) {
            Some(ms) => format!("last answer {}", model::ago(now_ms(), ms)),
            None => "never run".into(),
        };
        let blocked = model::refused(Op::Scan, &self.busy()).filter(|_| self.scanning.is_none());
        div()
            .flex()
            .items_center()
            .gap_3()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(p.line)
            .bg(p.panel)
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .text_base()
                    .child("steward"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .w(px(420.))
                    .min_w_0()
                    .px_2()
                    .py_1()
                    .border_1()
                    .border_color(p.line)
                    .rounded_lg()
                    .bg(p.bg)
                    .child(self.search.clone())
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(p.muted)
                            .border_1()
                            .border_color(p.line)
                            .rounded_sm()
                            .px_1()
                            .child("Ctrl K"),
                    ),
            )
            .child(
                self.control(
                    "online-checks",
                    Role::Button,
                    "Online checks",
                    Msg::Page(Page::Updates),
                    cx,
                )
                .text_xs()
                .text_color(p.muted)
                .border_color(p.line)
                .rounded_full()
                .px_2()
                .py(px(2.))
                .hover(move |s| s.bg(p.hover))
                .child(format!("Online checks: on request · {last}")),
            )
            .child(div().flex_1())
            .child(
                self.button(
                    "settings",
                    "Settings",
                    "Settings",
                    Msg::Page(Page::Settings),
                    cx,
                )
                .when(self.page == Page::Settings, |d| d.bg(p.sel)),
            )
            .child(
                self.control("scan", Role::Button, "Scan now", Msg::Scan, cx)
                    .px_4()
                    .py_1()
                    .bg(p.accent)
                    .text_color(p.on_accent)
                    .font_weight(FontWeight::SEMIBOLD)
                    .hover(|s| s.opacity(0.9))
                    .when(self.scanning.is_some(), |d| {
                        d.opacity(0.7).aria_description("A scan is running")
                    })
                    .when_some(blocked, |d, why| d.opacity(0.5).aria_description(why))
                    .child(scan_label),
            )
    }

    fn sidebar(&self, cx: &Context<Self>) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        let now = now_ms();
        let envs = self.envs();
        let picked = self.selection.pick(envs);
        let group = |text: &'static str| {
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.muted)
                .px_2()
                .pt_2()
                .pb_1()
                .child(text)
        };
        let env_button = |sel: Selection, name: String, sub: String, indent: bool| {
            let on = self.selection == sel;
            let id = SharedString::from(format!("env-{}", sel.selector()));
            self.control(
                ElementId::Name(id),
                Role::RadioButton,
                format!("Environment {}", sel.selector()),
                Msg::Select(sel),
                cx,
            )
            .aria_toggled(if on { Toggled::True } else { Toggled::False })
            .when(on, |d| d.bg(p.sel))
            .when(!on, |d| d.hover(move |s| s.bg(p.hover)))
            .flex()
            .flex_col()
            .px_2()
            .py_1()
            .when(indent, |d| d.pl_5())
            .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
            .child(div().text_xs().text_color(p.muted).child(sub))
        };
        let host_envs: Vec<&EnvData> = envs
            .iter()
            .filter(|e| e.env.kind == EnvKind::Host)
            .collect();
        let wsl_envs: Vec<&EnvData> = envs.iter().filter(|e| e.env.kind == EnvKind::Wsl).collect();

        let count = |page: Page| -> String {
            let n: usize = match page {
                Page::Overview | Page::Settings => return String::new(),
                Page::Environments => picked.len(),
                Page::Inventory => picked
                    .iter()
                    .filter_map(|e| e.latest.as_ref())
                    .map(|r| r.components.len())
                    .sum(),
                Page::Changes => picked
                    .iter()
                    .filter_map(|e| e.changes.as_ref())
                    .map(model::change_count)
                    .sum(),
                Page::Health => picked.iter().map(|e| e.open.len() + e.failed().len()).sum(),
                Page::Updates => match self.updates() {
                    Some(u) => model::label_groups(&model::of_envs(u, &picked))
                        .iter()
                        .map(|(_, rows)| rows.len())
                        .sum(),
                    None => return String::new(),
                },
                Page::Actions => match self.data.as_ref().map(|d| &d.plan) {
                    Some(Ok(plan)) => {
                        let selectors: Vec<String> =
                            picked.iter().map(|e| e.env.selector()).collect();
                        model::action_groups(plan, &selectors)
                            .iter()
                            .map(|(_, rows)| rows.len())
                            .sum()
                    }
                    _ => return String::new(),
                },
                Page::Policies => match self.data.as_ref().map(|d| &d.policy) {
                    Some(Ok(p)) => p.rules.len(),
                    _ => return String::new(),
                },
            };
            n.to_string()
        };
        let later = [
            ("Development environments", "Phase 4"),
            ("Configuration management", "Phase 4"),
            ("Performance history", "Phase 4"),
        ];

        div()
            .id("sidebar")
            .flex_none()
            .w(px(260.))
            .h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .border_r_1()
            .border_color(p.line)
            .bg(p.panel)
            .child(group("THIS PC"))
            .child(env_button(
                Selection::All,
                "All environments".into(),
                model::all_subline(envs),
                false,
            ))
            .children(host_envs.iter().map(|e| {
                env_button(
                    Selection::Env(e.env.selector()),
                    model::env_name(e),
                    model::env_subline(e, now),
                    false,
                )
            }))
            .when(!wsl_envs.is_empty(), |d| {
                d.child(group("WSL DISTRIBUTIONS"))
            })
            .children(wsl_envs.iter().map(|e| {
                env_button(
                    Selection::Env(e.env.selector()),
                    model::env_name(e),
                    model::env_subline(e, now),
                    true,
                )
            }))
            .child(div().h(px(1.)).my_2().bg(p.line))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .id("sections")
                    .role(Role::TabList)
                    .children(Page::SECTIONS.iter().map(|&page| {
                        let on = self.page == page;
                        self.control(
                            ElementId::Name(format!("section-{}", page.name()).into()),
                            Role::Tab,
                            format!("Section {}", page.name()),
                            Msg::Page(page),
                            cx,
                        )
                        .aria_selected(on)
                        .flex()
                        .justify_between()
                        .px_2()
                        .py_1()
                        .when(on, |d| d.bg(p.sel).font_weight(FontWeight::SEMIBOLD))
                        .when(!on, |d| d.hover(move |s| s.bg(p.hover)))
                        .child(page.name())
                        .child(div().text_xs().text_color(p.muted).child(count(page)))
                    })),
            )
            .child(group("LATER PHASES"))
            .children(later.iter().map(|(label, phase)| {
                div()
                    .flex()
                    .justify_between()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .text_color(p.muted)
                    .child(div().flex_1().min_w_0().child(*label))
                    .child(div().flex_none().text_xs().child(*phase))
            }))
    }

    fn page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.page == Page::Settings {
            return self.settings_page(cx);
        }
        if self.data.is_none() {
            return self.empty_state(cx);
        }
        match self.page {
            Page::Overview => self.overview(cx),
            Page::Environments => self.environments(cx),
            Page::Inventory => self.inventory(cx),
            Page::Changes => self.changes(cx),
            Page::Updates => self.updates_page(cx),
            Page::Actions => self.actions_page(cx),
            Page::Policies => self.policies_page(cx),
            Page::Health | Page::Settings => self.health(cx),
        }
    }

    fn empty_state(&self, cx: &Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let text = if self.loaded {
            "steward has not scanned this computer yet. A scan is offline and read-only: it \
             lists what is installed, checks disk space and PATH, and keeps the result on this \
             computer so the next scan can show what changed."
        } else {
            "Reading the database…"
        };
        card(p)
            .gap_3()
            .child(heading2("empty", "Nothing scanned yet"))
            .child(div().text_color(p.muted).child(text))
            .when(self.loaded && self.scanning.is_none(), |d| {
                d.child(
                    self.button(
                        "first-scan",
                        "Start the first scan",
                        "Scan now",
                        Msg::Scan,
                        cx,
                    )
                    .self_start(),
                )
            })
            .into_any_element()
    }

    fn overview(&self, cx: &Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let picked = self.selection.pick(self.envs());
        let mut answers = model::overview(&picked, self.updates());
        if let Some(d) = &self.data {
            let notes =
                model::action_notes(&d.history, &d.unfinished, self.acting.is_some(), &picked);
            answers.push(model::awaiting(&d.plan, &d.prepared, &notes, &picked));
        }
        let attention = model::attention(&picked);
        let mut cards = div().flex().flex_wrap().gap_3();
        for (i, a) in answers.into_iter().enumerate() {
            let body = |d: Stateful<Div>| {
                d.w(px(255.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_3()
                    .border_1()
                    .border_color(p.line)
                    .rounded_lg()
                    .bg(p.panel)
                    .child(div().text_xs().text_color(p.muted).child(a.question))
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(a.answer.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.muted)
                            .child(a.evidence.clone()),
                    )
            };
            cards = cards.child(match a.page {
                Some(page) => body(self.control(
                    ("answer", i),
                    Role::Button,
                    format!("{} {}", a.question, a.answer),
                    Msg::Page(page),
                    cx,
                ))
                .hover(move |s| s.bg(p.hover)),
                None => body(div().id(("answer", i))),
            });
        }
        let lines = attention.into_iter().map(|t| {
            let color = match t.label {
                "Warning" => p.warn,
                "Failed" => p.danger,
                _ => p.line,
            };
            div()
                .flex()
                .gap_2()
                .items_start()
                .py_1()
                .border_t_1()
                .border_color(p.line)
                .child(chip(t.label, color))
                .child(div().flex_1().min_w_0().child(t.text))
                .child(div().flex_none().text_xs().text_color(p.muted).child(t.env))
        });
        let mut attention_card = card(p)
            .gap_1()
            .child(heading2("attention", "Needs your attention"));
        let mut any = false;
        for l in lines {
            any = true;
            attention_card = attention_card.child(l);
        }
        if !any {
            attention_card = attention_card.child(
                div()
                    .text_color(p.muted)
                    .child("Nothing needs your attention."),
            );
        }
        attention_card = attention_card.child(div().pt_1().text_xs().text_color(p.muted).child(
            "One line per finding or failed capability. Findings you mark as expected stay \
                 quiet until they change.",
        ));
        div()
            .flex()
            .flex_col()
            .gap_4()
            .children(self.attention_banner(cx))
            .child(cards)
            .child(attention_card)
            .into_any_element()
    }

    /// What needed attention after the last check, on Overview and Updates.
    fn attention_banner(&self, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let p = *cx.global::<Palette>();
        let text = model::attention_now(self.updates()?, self.last_check.as_ref()?)?;
        Some(
            div()
                .id("attention-banner")
                .role(Role::Status)
                .aria_label(SharedString::from(format!("After the check: {text}")))
                .flex()
                .gap_2()
                .items_center()
                .px_3()
                .py_2()
                .border_1()
                .border_color(p.warn)
                .rounded_md()
                .bg(p.panel)
                .child(chip("After the check", p.warn))
                .child(div().flex_1().min_w_0().child(text)),
        )
    }

    fn environments(&self, cx: &Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let now = now_ms();
        let cards = self.selection.pick(self.envs()).into_iter().map(|e| {
            let c = model::card(e, now);
            card(p)
                .flex_row()
                .flex_wrap()
                .gap_4()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .w(px(300.))
                        .child(div().text_xs().text_color(p.muted).child(c.kind))
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(c.name),
                        )
                        .child(c.os)
                        .child(div().text_xs().text_color(p.muted).child(c.state)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(260.))
                        .gap_1()
                        .child(c.inventory)
                        .when(!c.capabilities.is_empty(), |d| {
                            d.child(div().text_color(p.muted).child(c.capabilities))
                        })
                        .when_some(c.disk, |d, disk| {
                            d.child(div().text_color(p.muted).child(disk))
                        }),
                )
        });
        div()
            .flex()
            .flex_col()
            .gap_3()
            .children(cards)
            .into_any_element()
    }

    fn inventory(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let (total, per_kind) = self.counts;
        let mut chips = div().flex().flex_wrap().items_center().gap_2().child(
            self.radio(
                "kind-all",
                "Kind All",
                format!("All {total}"),
                self.kind.is_none(),
                Msg::Kind(None),
                cx,
            )
            .border_color(p.line)
            .rounded_full(),
        );
        for (k, n) in model::KINDS.iter().zip(per_kind) {
            let label = model::kind_label(*k);
            chips = chips.child(
                self.radio(
                    ElementId::Name(format!("kind-{}", k.as_str()).into()),
                    format!("Kind {label}"),
                    format!("{label} {n}"),
                    self.kind == Some(*k),
                    Msg::Kind(Some(*k)),
                    cx,
                )
                .border_color(p.line)
                .rounded_full(),
            );
        }
        chips = chips.child(div().flex_1()).child(
            div()
                .text_xs()
                .text_color(p.muted)
                .child(format!("Showing {} of {total}", self.rows.len())),
        );

        let widths = [0.16, 0.18, 0.11, 0.13, 0.26, 0.16];
        let header = div()
            .flex()
            .border_b_1()
            .border_color(p.line)
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(p.muted)
            .children(Column::ALL.iter().zip(widths).map(|(&col, w)| {
                let arrow = match (self.sort.column == col, self.sort.ascending) {
                    (false, _) => "",
                    (true, true) => " ▲",
                    (true, false) => " ▼",
                };
                self.control(
                    ElementId::Name(format!("sort-{}", col.title()).into()),
                    Role::Button,
                    format!("Sort by {}", col.title()),
                    Msg::SortBy(col),
                    cx,
                )
                .w(relative(w))
                .px_2()
                .py_1()
                .hover(move |s| s.bg(p.hover))
                .child(format!("{}{arrow}", col.title()))
            }));
        let list = uniform_list(
            "inventory",
            self.rows.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let p = *cx.global::<Palette>();
                range
                    .filter_map(|ix| {
                        let &(i, j) = this.rows.get(ix)?;
                        let e = this.data.as_ref()?.envs.get(i)?;
                        let c = e.latest.as_ref()?.components.get(j)?;
                        let cells: Vec<String> = Column::ALL
                            .iter()
                            .map(|&col| model::cell(e, c, col))
                            .collect();
                        let name =
                            format!("{}, {}, {}, {}", cells[0], cells[1], cells[2], cells[3]);
                        Some(
                            div()
                                .id(("row", ix))
                                .role(Role::ListItem)
                                .aria_label(name)
                                .flex()
                                .w_full()
                                .h(px(32.))
                                .items_center()
                                .border_b_1()
                                .border_color(p.line)
                                .children(cells.into_iter().zip(widths).enumerate().map(
                                    |(n, (text, w))| {
                                        // One line per cell; a long path keeps its end,
                                        // which names the file.
                                        let location = n == 4;
                                        div()
                                            .flex_none()
                                            .w(relative(w))
                                            .px_2()
                                            .when(location, |d| {
                                                d.whitespace_nowrap()
                                                    .overflow_hidden()
                                                    .text_ellipsis_start()
                                            })
                                            .when(!location, |d| d.truncate())
                                            .when(n == 0, |d| d.font_weight(FontWeight::SEMIBOLD))
                                            .when(n >= 4, |d| d.text_xs().text_color(p.muted))
                                            .child(text)
                                    },
                                )),
                        )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .flex_1()
        .track_scroll(&self.scroll);
        div()
            .flex()
            .flex_col()
            .gap_3()
            .flex_1()
            .min_h_0()
            .child(chips)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .border_1()
                    .border_color(p.line)
                    .rounded_lg()
                    .bg(p.panel)
                    .child(header)
                    .when(self.rows.is_empty(), |d| {
                        d.child(
                            div()
                                .p_3()
                                .text_color(p.muted)
                                .child("No matching components."),
                        )
                    })
                    .child(list),
            )
            .into_any_element()
    }

    fn changes(&self, cx: &Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let groups = model::change_groups(&self.selection.pick(self.envs()));
        div()
            .flex()
            .flex_col()
            .gap_3()
            .children(groups.into_iter().enumerate().map(|(i, g)| {
                card(p)
                    .gap_1()
                    .child(heading2(("changes", i), g.env))
                    .child(div().text_xs().text_color(p.muted).child(g.when))
                    .children(g.lines.into_iter().map(|(label, text)| {
                        div()
                            .flex()
                            .gap_2()
                            .py_1()
                            .border_t_1()
                            .border_color(p.line)
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(110.))
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.muted)
                                    .child(label),
                            )
                            .child(div().flex_1().min_w_0().child(text))
                    }))
                    .when(g.more > 0, |d| {
                        d.child(div().pt_1().text_xs().text_color(p.muted).child(format!(
                            "… and {} more; `steward changes --env` lists them all.",
                            g.more
                        )))
                    })
            }))
            .into_any_element()
    }

    fn updates_page(&self, cx: &Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let picked = self.selection.pick(self.envs());
        let page = div()
            .flex()
            .flex_col()
            .gap_4()
            .child(self.updates_header(&picked, cx))
            .children(self.check_panel(cx));
        let u = match self.data.as_ref().map(|d| &d.updates) {
            Some(Ok(u)) => u,
            Some(Err(e)) => {
                return page
                    .child(card(p).border_color(p.danger).child(format!(
                        "The updates could not be judged from the stored answers: {e}"
                    )))
                    .into_any_element();
            }
            None => return page.into_any_element(),
        };
        let items = model::of_envs(u, &picked);
        let groups = model::label_groups(&items);
        let ended = model::ended_lines(&items);
        // Every selectable row by its accessible name; an ended line can also be an update.
        let all: Vec<(String, &UpdateRow)> = groups
            .iter()
            .flat_map(|(_, rows)| rows)
            .map(|r| (model::update_control_name(r.item), r))
            .chain(ended.iter().map(|r| (model::ended_control_name(r.item), r)))
            .collect();
        let selected = all
            .iter()
            .find(|(n, _)| Some(n) == self.update_sel.as_ref())
            .or_else(|| all.first());
        let sel_name = selected.map(|(n, _)| n.as_str());

        let mut left = div().flex().flex_col().gap_2().flex_1().min_w(px(380.));
        for (i, (label, rows)) in groups.iter().enumerate() {
            left = left
                .child(heading2(("label", i), format!("{} ({})", label.text(), rows.len())).pt_2());
            for row in rows {
                left = left.child(self.update_row(*label, row, sel_name, cx));
            }
        }
        if !ended.is_empty() {
            left = left.child(
                heading2(
                    "ended-lines",
                    format!("Release lines past their end of support ({})", ended.len()),
                )
                .pt_2(),
            );
            for row in &ended {
                left = left.child(self.ended_row(row, sel_name, cx));
            }
        }
        let current = items.iter().filter(|i| i.verdict.label.is_none()).count();
        let left_out: usize = u.not_asked.iter().map(|n| n.names.len()).sum();
        // NotAsked has no environment, so the count is never of one environment alone.
        let left_out = match self.selection {
            Selection::All => format!("{left_out} components no source is asked about:"),
            Selection::Env(_) => {
                format!("{left_out} components in all environments: no source is asked about them:")
            }
        };
        let empty = if model::checked(&items) {
            "No update with a label in this selection."
        } else {
            "This selection has not been checked online yet: press Check online."
        };
        left = left
            .when(groups.is_empty(), |d| {
                d.child(div().text_color(p.muted).child(empty))
            })
            .child(
                div()
                    .pt_2()
                    .text_color(p.muted)
                    .child(format!("No newer version known: {current}")),
            )
            .child(div().text_color(p.muted).child(left_out))
            .children(u.not_asked.iter().map(|n| {
                div().text_xs().text_color(p.muted).pl_3().child(format!(
                    "{}: {}",
                    n.reason,
                    n.names.len()
                ))
            }));

        let right = match selected {
            Some((_, row)) => self.evidence_panel(row, u, cx),
            None => card(p).flex_1().min_w(px(380.)).child(
                div()
                    .text_color(p.muted)
                    .child("Select an update to see why it has its label."),
            ),
        };
        page.child(
            div()
                .flex()
                .flex_wrap()
                .items_start()
                .gap_4()
                .child(left)
                .child(right),
        )
        .child(legend(p))
        .into_any_element()
    }

    /// The environments the Updates page covers, the Check online button and what needed
    /// attention after the last check.
    fn updates_header(&self, picked: &[&EnvData], cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let now = now_ms();
        let c = model::checkable(self.envs(), &self.selection);
        let lines = c.names.iter().map(|(selector, name)| {
            let scanned = picked
                .iter()
                .find(|e| e.env.selector() == *selector)
                .and_then(|e| e.latest.as_ref())
                .map(|r| r.started_at_ms);
            let items: Vec<&Judged> = self
                .updates()
                .map(|u| {
                    u.items
                        .iter()
                        .filter(|i| i.report.environment == *selector)
                        .collect()
                })
                .unwrap_or_default();
            let answered = match items.iter().filter_map(|i| i.answered_ms).min() {
                Some(ms) => format!("oldest answer used {}", model::ago(now, ms)),
                None => "never checked online".into(),
            };
            let scan = scanned.map_or(String::new(), |ms| format!("scan of {}; ", model::utc(ms)));
            div().child(format!("{name}: {scan}{answered}"))
        });
        let button = match &self.check {
            CheckState::Running { started, stop } => {
                let what = if stop.load(Ordering::SeqCst) {
                    "Stopping: waiting for requests already sent".to_string()
                } else {
                    format!("Checking… {} s", started.elapsed().as_secs())
                };
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_color(p.muted).child(what))
                    .child(self.button(
                        "stop-check",
                        "Stop check",
                        "Stop check",
                        Msg::StopCheck,
                        cx,
                    ))
            }
            state => {
                let free = matches!(state, CheckState::Idle)
                    && model::refused(Op::Check, &self.busy()).is_none()
                    && !c.selectors.is_empty();
                div().child(
                    self.control("check", Role::Button, "Check online", Msg::Check, cx)
                        .px_4()
                        .py_1()
                        .bg(p.accent)
                        .text_color(p.on_accent)
                        .font_weight(FontWeight::SEMIBOLD)
                        .when(free, |d| d.hover(|s| s.opacity(0.9)))
                        .when(!free, |d| {
                            d.opacity(0.5).aria_description(
                                "Unavailable while a scan, a deletion, an update, an action or \
                                 another check is open, or with nothing to check",
                            )
                        })
                        .child("Check online"),
                )
            }
        };
        card(p)
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(320.))
                            .children(lines),
                    )
                    .child(button),
            )
            .children(c.old_scans.iter().map(|n| {
                div()
                    .text_color(p.muted)
                    .child(format!("{n}: Scan again so its updates can be judged."))
            }))
            .child(div().text_xs().text_color(p.muted).child(
                "Labels come from the latest scan and the answers of the last 7 days. Checks run \
                 only when you press Check online, after you have seen what they send.",
            ))
            .children(self.attention_banner(cx))
    }

    /// What Check online would send, with Send this list and Cancel, or Close when nothing
    /// would be sent.
    fn check_panel(&self, cx: &Context<Self>) -> Option<Div> {
        let p = *cx.global::<Palette>();
        let listed = match &self.check {
            CheckState::Planning => {
                return Some(
                    card(p)
                        .gap_2()
                        .child(heading2("check-heading", "Check online"))
                        .child(div().text_color(p.muted).child(
                            "Preparing the list of what a check sends. Nothing has been sent.",
                        )),
                );
            }
            CheckState::Listed(l) => l,
            CheckState::Idle | CheckState::Running { .. } => return None,
        };
        let mut panel = card(p)
            .gap_2()
            .border_color(p.accent)
            .child(heading2("check-heading", listed.heading.clone()))
            .children(
                listed
                    .left_out
                    .iter()
                    .map(|l| div().text_color(p.muted).child(format!("Left out: {l}"))),
            );
        if listed.pending.is_some() {
            panel = panel.child(
                "Nothing has been sent yet. Only what is listed below is sent, over HTTPS, after \
                 you press Send this list.",
            );
        }
        panel = match &listed.text {
            Ok(text) => panel.child(
                div()
                    .id("check-list")
                    .max_h(px(320.))
                    .overflow_y_scroll()
                    .p_2()
                    .rounded_md()
                    .bg(p.bg)
                    .font_family(MONO)
                    .text_xs()
                    .child(text.clone()),
            ),
            Err(e) => panel.child(div().text_color(p.danger).child(e.clone())),
        };
        let buttons = div().flex().gap_2();
        let buttons = if listed.pending.is_some() {
            buttons
                .child(
                    self.control(
                        "send-check",
                        Role::Button,
                        "Send this list",
                        Msg::SendCheck,
                        cx,
                    )
                    .px_4()
                    .py_1()
                    .bg(p.accent)
                    .text_color(p.on_accent)
                    .font_weight(FontWeight::SEMIBOLD)
                    .hover(|s| s.opacity(0.9))
                    .child("Send this list"),
                )
                .child(self.button("cancel-check", "Cancel", "Cancel", Msg::CancelCheck, cx))
        } else {
            buttons.child(self.button(
                "close-check",
                "Close the list",
                "Close",
                Msg::CancelCheck,
                cx,
            ))
        };
        Some(panel.child(buttons))
    }

    /// One update group: name and versions, environment and first reason, and a label chip that
    /// looks less certain when the confidence is low.
    fn update_row(
        &self,
        label: Label,
        row: &UpdateRow,
        selected: Option<&str>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        let j = row.item;
        let name = model::update_control_name(j);
        let on = selected == Some(name.as_str());
        let reason = j
            .verdict
            .reasons
            .first()
            .map_or(String::new(), |r| r.text.clone());
        self.control(
            ElementId::Name(format!("update-{name}").into()),
            Role::RadioButton,
            name.clone(),
            Msg::SelectUpdate(name),
            cx,
        )
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .flex()
        .flex_col()
        .gap_1()
        .p_2()
        .border_color(p.line)
        .when(on, |d| d.bg(p.sel))
        .when(!on, |d| d.hover(move |s| s.bg(p.hover)))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(label_chip(label, row.low, p))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(model::update_title(j, row.installs)),
                )
                .when(row.low, |d| d.child(low_tag(p))),
        )
        .child(div().text_xs().text_color(p.muted).child(format!(
            "{} · {reason}",
            self.env_label(&j.report.environment)
        )))
    }

    /// An installed release line past its end of support, as `steward updates` lists it.
    fn ended_row(
        &self,
        row: &UpdateRow,
        selected: Option<&str>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        let j = row.item;
        let name = model::ended_control_name(j);
        let on = selected == Some(name.as_str());
        let support = j
            .out_of_support()
            .map(|s| format!("{} {}", s.line, check::support_text(s)))
            .unwrap_or_default();
        self.control(
            ElementId::Name(format!("ended-{name}").into()),
            Role::RadioButton,
            name.clone(),
            Msg::SelectUpdate(name),
            cx,
        )
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .flex()
        .flex_col()
        .gap_1()
        .p_2()
        .border_color(p.line)
        .when(on, |d| d.bg(p.sel))
        .when(!on, |d| d.hover(move |s| s.bg(p.hover)))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(chip("Ended", p.warn))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(model::update_title(j, row.installs)),
                ),
        )
        .child(div().text_xs().text_color(p.muted).child(format!(
            "{} · support {support}, according to endoflife.date",
            self.env_label(&j.report.environment)
        )))
    }

    /// Everything `steward explain` shows about one update group.
    fn evidence_panel(&self, row: &UpdateRow, u: &Updates, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let now = now_ms();
        let j = row.item;
        let scanned = u
            .environments
            .iter()
            .find(|(e, _)| *e == j.report.environment)
            .map_or(0, |(_, at)| *at);
        let e = updates::explanation(j, row.installs, &u.evidence, scanned);
        let title = model::update_title(j, row.installs);
        let small = |text: String| div().text_xs().text_color(p.muted).child(text);
        let part = |text: &'static str| {
            div()
                .pt_2()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.muted)
                .child(text)
        };
        let mut panel = card(p)
            .flex_1()
            .min_w(px(380.))
            .gap_1()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(match e.label {
                        Some(l) => label_chip(l, row.low, p),
                        None => chip("No newer version known", p.line),
                    })
                    .when(row.low, |d| d.child(low_tag(p)))
                    .child(small(self.env_label(&e.environment))),
            )
            .child(
                div()
                    .id("evidence-heading")
                    .role(Role::Heading)
                    .aria_level(2)
                    .aria_label(SharedString::from(format!("Evidence: {title}")))
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            );
        if e.label.is_none() {
            panel = panel.child(small("Nothing to decide.".into()));
        }
        panel = panel.children(e.reasons.iter().map(|r| {
            let mut marks: Vec<String> = r.sources.iter().map(usize::to_string).collect();
            if r.from_scan {
                marks.push("scan".into());
            }
            let marks = if marks.is_empty() {
                String::new()
            } else {
                format!(" [{}]", marks.join(", "))
            };
            div().child(format!("• {}{marks}", r.text))
        }));
        if let Some(d) = &e.dimensions {
            let age = d.age_days.map_or("not known".into(), |n| {
                model::plural(n.max(0) as usize, "day", "days")
            });
            let tiles = [
                ("Security", d.security.clone()),
                ("Stability", d.stability.clone()),
                ("Breaking changes", d.breaking_changes.clone()),
                ("Rollback", d.rollback.clone()),
                ("Confidence", d.confidence.clone()),
                ("Age", age),
            ];
            panel = panel
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .pt_2()
                        .children(tiles.into_iter().map(|(what, value)| {
                            let low = what == "Confidence" && row.low;
                            div()
                                .w(px(150.))
                                .p_2()
                                .border_1()
                                .border_color(p.line)
                                .rounded_md()
                                .when(low, |d| d.border_dashed().border_color(p.warn))
                                .child(small(what.to_string()))
                                .child(div().child(value))
                        })),
                )
                .child(small(format!(
                    "Not judged, no source: {}",
                    NOT_JUDGED.join(", ")
                )));
        }
        for f in &e.failed {
            let on = format_day(f.failed_at_ms);
            let what = if f.asked {
                format!("The last attempt to ask {} on {on} failed", f.source)
            } else {
                format!("The check on {on} did not ask {}", f.source)
            };
            panel = panel.child(div().text_color(p.warn).child(format!(
                "{what} ({}); this uses its answer of {}.",
                f.why,
                format_day(f.answer_retrieved_ms)
            )));
        }
        if let Some(s) = j.out_of_support() {
            panel = panel.child(div().text_color(p.warn).child(format!(
                "Release line past its end of support, according to endoflife.date: {} {}",
                s.line,
                check::support_text(s)
            )));
        }
        if let Some(s) = &e.support {
            panel = panel.child(div().child(format!(
                "Support, according to endoflife.date: {} {}",
                s.line,
                check::support_text(s)
            )));
        }
        for (title, notes) in [
            ("Advisories it fixes", &e.fixes),
            ("Advisories it brings", &e.brings),
        ] {
            if notes.is_empty() {
                continue;
            }
            panel = panel.child(part(title)).children(notes.iter().map(|a| {
                let mut line = a.id.clone();
                if let Some(s) = &a.summary {
                    line.push_str(&format!(": {s}"));
                }
                if !a.aliases.is_empty() {
                    line.push_str(&format!(" (also {})", a.aliases.join(", ")));
                }
                div().text_xs().child(line)
            }));
        }
        if let Some(notes) = &e.notes {
            panel = panel
                .child(part("Release notes"))
                .child(if model::openable(&notes.url) {
                    self.control(
                        "release-notes",
                        Role::Link,
                        format!("Open release notes {}", notes.tag),
                        Msg::OpenUrl(notes.url.clone()),
                        cx,
                    )
                    .text_color(p.accent)
                    .underline()
                    .child(format!("{} on GitHub: {}", notes.tag, notes.url))
                    .into_any_element()
                } else {
                    div()
                        .child(format!("{}: {}", notes.tag, notes.url))
                        .into_any_element()
                });
            let text = u
                .evidence
                .get(&notes.evidence)
                .and_then(|ev| ev.text.as_deref());
            if let Some(text) = text {
                let (shown, cut) = model::capped(text, MAX_NOTES_CHARS);
                panel = panel
                    .child(div().p_2().rounded_md().bg(p.bg).text_xs().child(shown))
                    .when(cut, |d| {
                        d.child(small(format!(
                            "Cut at {MAX_NOTES_CHARS} characters; the link has all of it."
                        )))
                    });
            }
        } else if let Some(why) = &e.notes_missing {
            panel = panel.child(div().child(format!("Release notes: none, {why}")));
        }
        panel
            .child(part("Sources"))
            .child(small(format!(
                "[scan] steward scan of {}",
                model::utc(e.scanned_ms)
            )))
            .children(e.sources.iter().map(|s| {
                let about = s.about.as_ref().map(|a| format!(" about {a}"));
                small(format!(
                    "[{}] {}{} ({}, retrieved {}): {}",
                    s.number,
                    s.title,
                    about.unwrap_or_default(),
                    s.kind,
                    model::ago(now, s.retrieved_at_ms),
                    s.url
                ))
            }))
            .child(div().pt_2().text_color(p.muted).child(
                "Actions lists the update steward can run for you after your yes, or the command \
                 to run yourself; Policies says what decides which.",
            ))
    }

    /// The plan's actions in the selection, as `steward plan` lists them, each with Review; the
    /// running or last action; the action history.
    fn actions_page(&self, cx: &Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let picked = self.selection.pick(self.envs());
        let selectors: Vec<String> = picked.iter().map(|e| e.env.selector()).collect();
        let mut page = div().flex().flex_col().gap_4().children(self.run_panel(cx));
        let Some(d) = &self.data else {
            return page.into_any_element();
        };
        let notes = model::action_notes(&d.history, &d.unfinished, self.acting.is_some(), &picked);
        if !notes.is_empty() {
            page = page.child(
                card(p)
                    .gap_1()
                    .border_color(p.warn)
                    .child(heading2("action-notes", "In doubt"))
                    .children(notes.into_iter().map(|n| div().child(n))),
            );
        }
        page = match &d.plan {
            Err(e) => page.child(card(p).border_color(p.danger).child(e.clone())),
            Ok(plan) => {
                let groups = model::action_groups(plan, &selectors);
                let counts = model::plan_counts(plan, &self.selection);
                let empty = if plan.actions.is_empty()
                    && plan.reinstalls.is_empty()
                    && counts.is_empty()
                {
                    "Nothing to plan: no update has a label yet. Scan, then press Check online on \
                     Updates."
                } else {
                    "No action in this selection."
                };
                let mut list = div().flex().flex_col().gap_2();
                for (i, (heading, rows)) in groups.iter().enumerate() {
                    list = list.child(
                        heading2(("action-group", i), format!("{heading} ({})", rows.len())).pt_2(),
                    );
                    for row in rows {
                        list = list.child(self.action_row(row, plan, d, cx));
                    }
                }
                let note = match &d.policy {
                    Ok(policy) => policy::note(&policy::path(&self.config), policy.exists),
                    Err(e) => e.clone(),
                };
                page.child(
                    list.when(groups.is_empty(), |l| {
                        l.child(div().text_color(p.muted).child(empty))
                    })
                    .children(
                        counts
                            .into_iter()
                            .map(|c| div().text_color(p.muted).child(c)),
                    )
                    .child(div().pt_1().text_xs().text_color(p.muted).child(format!(
                        "{note}. steward runs an action only after you press Approve and run \
                         under its disclosure, or `steward maintain` in a terminal runs the ones \
                         an authorization covers after one yes for the list; it runs npm, pipx \
                         and uv with your user rights, one at a time, and records every step in \
                         the action history."
                    ))),
                )
            }
        };
        page.child(self.history_section(&selectors, d, cx))
            .into_any_element()
    }

    /// One action or reinstall, with Review and, once opened, its full disclosure and, when it
    /// is prepared for approval, Approve and run.
    fn action_row(
        &self,
        row: &model::ActionRow,
        plan: &steward_app::actions::Plan,
        d: &Data,
        cx: &Context<Self>,
    ) -> Div {
        let p = *cx.global::<Palette>();
        let id = row.id.clone();
        let open = self.review.as_ref() == Some(&id);
        let prepared = row.prepared.then(|| d.prepared.get(&id)).flatten();
        let mut item = div()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .border_1()
            .border_color(if open { p.accent } else { p.line })
            .rounded_md()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(div().font_family(MONO).text_xs().child(id.clone()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(row.heading.clone()),
                    )
                    .child(div().text_xs().text_color(p.muted).child(row.label.clone()))
                    .child(if open {
                        self.button(
                            ElementId::Name(format!("close-{id}").into()),
                            format!("Close action {id}"),
                            "Close",
                            Msg::CloseReview(id.clone()),
                            cx,
                        )
                    } else {
                        self.button(
                            ElementId::Name(format!("review-{id}").into()),
                            format!("Review action {id}"),
                            "Review",
                            Msg::Review(id.clone()),
                            cx,
                        )
                    }),
            )
            .child(div().font_family(MONO).text_xs().child(row.line.clone()))
            .when_some(row.policy.clone(), |d, policy| {
                d.child(div().text_xs().text_color(p.muted).child(policy))
            })
            .when_some(row.authorization.clone(), |d, authorized| {
                d.child(div().text_xs().text_color(p.muted).child(authorized))
            })
            .when_some(prepared.and_then(|r| r.as_ref().err()), |d, why| {
                d.child(div().text_xs().text_color(p.danger).child(why.clone()))
            });
        if !open {
            return item;
        }
        let text = model::disclosure(plan, &id).unwrap_or_default();
        item = item.child(
            div()
                .id(ElementId::Name(format!("disclosure-{id}").into()))
                .max_h(px(320.))
                .overflow_y_scroll()
                .p_2()
                .rounded_md()
                .bg(p.bg)
                .font_family(MONO)
                .text_xs()
                .child(text),
        );
        if !row.prepared {
            return item;
        }
        let refused = model::approve_refused(prepared, open, &self.busy());
        item.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    self.control(
                        ElementId::Name(format!("approve-{id}").into()),
                        Role::Button,
                        format!("Approve and run action {id}"),
                        Msg::Approve(id.clone()),
                        cx,
                    )
                    .px_4()
                    .py_1()
                    .bg(p.accent)
                    .text_color(p.on_accent)
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(refused.is_none(), |d| d.hover(|s| s.opacity(0.9)))
                    .when_some(refused.clone(), |d, why| d.opacity(0.5).aria_description(why))
                    .child("Approve and run"),
                )
                .child(div().flex_1().min_w(px(240.)).text_xs().text_color(p.muted).child(
                    refused.unwrap_or_else(|| {
                        "Pressing it is your yes to exactly this command. steward makes the plan \
                         again first and runs nothing if it changed."
                            .into()
                    }),
                )),
        )
    }

    /// The running action with its elapsed seconds, Cancel until its command starts and its
    /// live output; afterwards how it ended. Both stay until the next action starts.
    fn run_panel(&self, cx: &Context<Self>) -> Option<Div> {
        let p = *cx.global::<Palette>();
        let (id, status) = match (&self.acting, &self.action_result) {
            (Some(a), _) => {
                let mut status = div().flex().flex_wrap().items_center().gap_2().child(
                    div()
                        .text_color(p.muted)
                        .child(format!("Running… {} s", a.started.elapsed().as_secs())),
                );
                status = match a.cancel.started() {
                    None => status.child(self.button(
                        ElementId::Name(format!("cancel-{}", a.id).into()),
                        format!("Cancel action {}", a.id),
                        "Cancel",
                        Msg::CancelAction(a.id.clone()),
                        cx,
                    )),
                    Some(ms) => status.child(
                        div()
                            .text_color(p.muted)
                            .child(model::cancel_text(Some(ms), a.spec.timeout_secs)),
                    ),
                };
                (a.id.clone(), status)
            }
            (None, Some((id, lines))) => (
                id.clone(),
                div()
                    .flex()
                    .flex_col()
                    .children(lines.iter().map(|l| div().child(l.clone()))),
            ),
            (None, None) => return None,
        };
        let text = SharedString::from(format!("Action {id}"));
        let output: Vec<String> = self.output.iter().cloned().collect();
        Some(
            card(p)
                .gap_2()
                .border_color(p.accent)
                .child(heading2("action-run", text))
                .child(status)
                .child(
                    div()
                        .id("action-output")
                        .max_h(px(240.))
                        .overflow_y_scroll()
                        .p_2()
                        .rounded_md()
                        .bg(p.bg)
                        .font_family(MONO)
                        .text_xs()
                        .child(if output.is_empty() {
                            "No output.".to_string()
                        } else {
                            output.join("\n")
                        }),
                )
                .child(div().text_xs().text_color(p.muted).child(format!(
                    "The last {} lines of the command's output, cleaned; steward does not store \
                     them.",
                    model::MAX_OUTPUT_LINES
                ))),
        )
    }

    /// The action history of the selection, one line per run, with a filter by newest state.
    fn history_section(&self, selectors: &[String], d: &Data, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let lines = model::history_lines(&d.history, selectors, self.history_filter);
        let filters = HistoryFilter::ALL.iter().fold(
            div()
                .flex()
                .flex_wrap()
                .border_1()
                .border_color(p.line)
                .rounded_lg()
                .overflow_hidden(),
            |g, f| {
                g.child(self.radio(
                    ElementId::Name(format!("history-{}", f.name()).into()),
                    format!("History state {}", f.name()),
                    f.name(),
                    self.history_filter == *f,
                    Msg::HistoryState(*f),
                    cx,
                ))
            },
        );
        card(p)
            .gap_2()
            .child(heading2("action-history", "Action history"))
            .child(filters)
            .when(lines.is_empty(), |c| {
                c.child(div().text_color(p.muted).child("No action recorded here."))
            })
            .children(lines.into_iter().map(|l| {
                div()
                    .flex()
                    .flex_col()
                    .py_1()
                    .border_t_1()
                    .border_color(p.line)
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(div().font_family(MONO).text_xs().child(l.action_id.clone()))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(l.title.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.muted)
                                    .child(self.env_label(&l.environment)),
                            ),
                    )
                    .child(div().text_xs().text_color(p.muted).child(l.text()))
            }))
            .child(div().text_xs().text_color(p.muted).child(
                "Newest first; one line per run of an action. The history is append-only: \
                 steward never changes or removes a row.",
            ))
    }

    /// `policies.json` as steward reads it: the rules in precedence order and the actions each
    /// decides. Read-only.
    fn policies_page(&self, cx: &Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let Some(d) = &self.data else {
            return div().into_any_element();
        };
        let path = policy::path(&self.config);
        let mut page = div().flex().flex_col().gap_4();
        let policy = match &d.policy {
            Ok(policy) => policy,
            Err(e) => {
                return page
                    .child(
                        card(p)
                            .border_color(p.danger)
                            .gap_2()
                            .child(e.clone())
                            .child(div().text_color(p.muted).child(
                                "steward plans and runs nothing while the policy file is invalid; \
                             scans, checks and labels keep working.",
                            )),
                    )
                    .child(self.authorizations_card(d, cx))
                    .into_any_element();
            }
        };
        let (rules, unmatched) = model::policy_rules(policy, d.plan.as_ref().ok());
        page = page.child(
            card(p)
                .gap_1()
                .child(policy::note(&path, policy.exists))
                .child(div().text_color(p.muted).child(format!(
                    "Default level: Level {}. Nothing in this window writes the file; edit it, \
                     then open this page again.",
                    policy::DEFAULT_LEVEL
                ))),
        );
        let mut list = card(p)
            .gap_1()
            .child(heading2("policy-rules", "Rules, the most specific first"));
        if rules.is_empty() {
            list = list.child(div().text_color(p.muted).child("No rules."));
        }
        for r in rules {
            list = list
                .child(
                    div()
                        .pt_1()
                        .border_t_1()
                        .border_color(p.line)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(r.text),
                )
                .when(r.actions.is_empty(), |l| {
                    l.child(
                        div()
                            .pl_3()
                            .text_xs()
                            .text_color(p.muted)
                            .child("Decides no action of the plan."),
                    )
                })
                .children(
                    r.actions
                        .into_iter()
                        .map(|a| div().pl_3().text_xs().font_family(MONO).child(a)),
                );
        }
        list = list.child(div().pt_2().text_color(p.muted).child(policy::PRECEDENCE));
        list = match &d.plan {
            Ok(_) => list.child(div().text_color(p.muted).child(format!(
                "{} no rule matches, so they get Level {}.",
                model::plural(unmatched, "action of the plan", "actions of the plan"),
                policy::DEFAULT_LEVEL
            ))),
            Err(e) => list.child(div().text_color(p.danger).child(e.clone())),
        };
        page.child(list)
            .child(self.authorizations_card(d, cx))
            .into_any_element()
    }

    /// `authorizations.json` as steward reads it: each standing authorization with its state and
    /// what it covers. Read-only.
    fn authorizations_card(&self, d: &Data, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let path = authorize::path(&self.config);
        let mut card = card(p).gap_1().child(heading2(
            "authorizations",
            "Standing authorizations (Level 3)",
        ));
        let auths = match &d.authorizations {
            Ok(a) => a,
            Err(e) => {
                return card.border_color(p.danger).child(e.clone()).child(
                    div().text_color(p.muted).child(
                        "steward plans and runs nothing while the authorization file is \
                         invalid; scans, checks and labels keep working.",
                    ),
                );
            }
        };
        card = card.child(authorize::note(&path, auths.exists));
        if auths.list.is_empty() {
            card = card.child(div().text_color(p.muted).child("No authorization."));
        }
        for line in model::authorization_lines(auths, d.plan.as_ref().ok(), now_ms()) {
            card = card
                .child(
                    div()
                        .pt_1()
                        .border_t_1()
                        .border_color(p.line)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(line.text),
                )
                .when(line.actions.is_empty(), |c| {
                    c.child(
                        div()
                            .pl_3()
                            .text_xs()
                            .text_color(p.muted)
                            .child("No action of the plan is in its scope."),
                    )
                })
                .children(
                    line.actions
                        .into_iter()
                        .map(|a| div().pl_3().text_xs().font_family(MONO).child(a)),
                );
        }
        card.child(div().pt_2().text_color(p.muted).child(
            "An authorization covers an action a policy prepared for approval in its scope, with \
             a label it names and at most a minor-version jump, until it expires; \
             `steward maintain` in a terminal runs those after one yes for the list. Nothing in \
             this window writes the file or runs them: create and revoke them with \
             `steward authorization add` and `steward authorization revoke`.",
        ))
    }

    fn health(&self, cx: &Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let mut out = div().flex().flex_col().gap_3();
        let mut shown = false;
        for e in self.selection.pick(self.envs()) {
            let selector = e.env.selector();
            let env = model::env_title(e);
            let mut open: Vec<&Finding> = e.open.iter().collect();
            open.sort_by_key(|f| std::cmp::Reverse(f.severity));
            for f in open {
                shown = true;
                out = out.child(self.finding_card(f, &selector, &env, false, cx));
            }
            for c in e.failed() {
                shown = true;
                out = out.child(
                    card(p)
                        .gap_1()
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .items_center()
                                .child(chip("Failed", p.danger))
                                .child(
                                    div()
                                        .flex_1()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(format!("{} could not run", c.id)),
                                )
                                .child(div().text_xs().text_color(p.muted).child(env.clone())),
                        )
                        .child(
                            div()
                                .text_color(p.muted)
                                .child(c.detail.clone().unwrap_or_default()),
                        ),
                );
            }
            for f in &e.expected {
                shown = true;
                out = out.child(self.finding_card(f, &selector, &env, true, cx));
            }
        }
        if !shown {
            out = out.child(
                card(p).child(
                    div()
                        .text_color(p.muted)
                        .child("No findings in the latest scan of this selection."),
                ),
            );
        }
        out.into_any_element()
    }

    fn finding_card(
        &self,
        f: &Finding,
        selector: &str,
        env: &str,
        expected: bool,
        cx: &Context<Self>,
    ) -> Div {
        let p = *cx.global::<Palette>();
        let color = match f.severity {
            Severity::Warning => p.warn,
            Severity::Notice | Severity::Info => p.line,
        };
        let id = SharedString::from(format!(
            "{}-{selector}-{}",
            if expected { "unmark" } else { "mark" },
            f.id
        ));
        let (name, label) = if expected {
            (format!("Unmark {} ({selector})", f.id), "Unmark")
        } else {
            (
                format!("Mark {} as expected ({selector})", f.id),
                "Mark as expected",
            )
        };
        card(p)
            .gap_1()
            .when(expected, |d| d.opacity(0.6))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(chip(model::severity_label(f.severity), color))
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(f.summary.clone()),
                    )
                    .child(div().text_xs().text_color(p.muted).child(env.to_string())),
            )
            .child(div().text_xs().text_color(p.muted).child(f.id.clone()))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .p_2()
                    .rounded_md()
                    .bg(p.bg)
                    .text_xs()
                    .children(f.items.iter().map(|i| div().child(i.clone()))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(self.button(
                        ElementId::Name(id),
                        name,
                        label,
                        Msg::Expect {
                            selector: selector.to_string(),
                            finding: f.clone(),
                            on: !expected,
                        },
                        cx,
                    ))
                    .when(expected, |d| {
                        d.child(div().text_xs().text_color(p.muted).child(
                            "Marked as expected by you. It shows again if its items change.",
                        ))
                    }),
            )
    }

    fn settings_page(&self, cx: &Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let s = &self.settings;
        let row = |title: &str, help: &str, control: AnyElement| {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_4()
                .py_2()
                .border_t_1()
                .border_color(p.line)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(280.))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title.to_string()),
                        )
                        .child(div().text_xs().text_color(p.muted).child(help.to_string())),
                )
                .child(control)
        };
        let group = || {
            div()
                .flex()
                .flex_wrap()
                .border_1()
                .border_color(p.line)
                .rounded_lg()
                .overflow_hidden()
        };
        let themes = [
            (Theme::System, "System"),
            (Theme::Light, "Light"),
            (Theme::Dark, "Dark"),
        ];
        let host_name = if cfg!(windows) {
            "Windows host"
        } else {
            "This computer"
        };
        let opens = [
            (OpenOn::All, "All environments"),
            (OpenOn::Host, host_name),
            (OpenOn::Last, "Last environment used"),
        ];
        let stopped = [
            (Stopped::Skip, "Skip them"),
            (Stopped::Ask, "Ask before starting one"),
        ];

        // A text field with its error below; an invalid value is never saved.
        let field = |input: &Entity<TextInput>, error: &Option<String>, width: f32| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .w(px(width))
                        .flex()
                        .px_2()
                        .py_1()
                        .border_1()
                        .border_color(if error.is_some() { p.danger } else { p.line })
                        .rounded_md()
                        .bg(p.bg)
                        .child(input.clone()),
                )
                .when_some(error.clone(), |d, e| {
                    d.child(div().w(px(260.)).text_xs().text_color(p.danger).child(e))
                })
                .into_any_element()
        };

        let appearance = section(p, "Appearance")
            .child(row(
                "Theme",
                "System follows your operating system's light or dark setting.",
                themes
                    .iter()
                    .fold(group(), |g, (t, label)| {
                        g.child(self.radio(
                            ElementId::Name(format!("theme-{label}").into()),
                            format!("Theme {label}"),
                            *label,
                            s.theme == *t,
                            Msg::Theme(*t),
                            cx,
                        ))
                    })
                    .into_any_element(),
            ))
            .child(row(
                "Open on",
                "The view steward shows when it starts.",
                opens
                    .iter()
                    .fold(group(), |g, (o, label)| {
                        g.child(self.radio(
                            ElementId::Name(format!("open-on-{label}").into()),
                            format!("Open on {label}"),
                            *label,
                            s.open_on == *o,
                            Msg::OpenOn(*o),
                            cx,
                        ))
                    })
                    .into_any_element(),
            ));

        let mut scanning = section(p, "Scanning").child(row(
            "Scan when steward opens",
            "Off: scans run only when you press Scan now. A scan is offline and read-only.",
            self.switch(
                "scan-on-launch",
                "Scan when steward opens",
                s.scan_on_launch,
                Msg::ScanOnLaunch,
                cx,
            )
            .into_any_element(),
        ));
        for e in self.envs().iter().filter(|e| e.env.kind == EnvKind::Wsl) {
            let name = e.env.name.clone();
            let docker = model::known_distros(std::slice::from_ref(e))
                .first()
                .is_some_and(|(_, d)| *d);
            let state = e
                .env
                .attributes
                .get("state")
                .map_or("state unknown".to_string(), |s| s.to_lowercase());
            let help = if docker {
                "Managed by Docker Desktop. Off by default; steward never starts or stops it."
                    .to_string()
            } else {
                format!("WSL distro, {state}. Scanned with the host when this is on.")
            };
            scanning = scanning.child(row(
                &format!("Scan {name}"),
                &help,
                self.switch(
                    ElementId::Name(format!("scan-distro-{name}").into()),
                    format!("Scan {name}"),
                    model::distro_on(&s.wsl, &name, docker),
                    Msg::Distro(name.clone()),
                    cx,
                )
                .into_any_element(),
            ));
        }
        scanning = scanning
            .child(row(
                "Stopped WSL distros",
                "steward never shuts WSL down and never starts a distro on its own.",
                stopped
                    .iter()
                    .fold(group(), |g, (v, label)| {
                        g.child(self.radio(
                            ElementId::Name(format!("stopped-{label}").into()),
                            format!("Stopped WSL distros: {label}"),
                            *label,
                            s.wsl.stopped == *v,
                            Msg::Stopped(*v),
                            cx,
                        ))
                    })
                    .into_any_element(),
            ))
            .child(row(
                "History to keep",
                "Scans per environment, 2 to 1000. Older scans are deleted at the next scan.",
                field(&self.history, &self.history_error, 90.),
            ));

        let mut online =
            section(p, "Online checks").child(div().text_xs().text_color(p.muted).child(
                "Checks run only when you press Check online. Free sources, no account; no user, \
             host or machine identifiers are sent.",
            ));
        for source in Source::ALL {
            let on = !s.check.disabled_sources.iter().any(|d| d == source.id());
            online = online.child(row(
                source.title(),
                source.host(),
                self.switch(
                    ElementId::Name(format!("source-{}", source.id()).into()),
                    format!("Ask {}", source.title()),
                    on,
                    Msg::Source(source),
                    cx,
                )
                .into_any_element(),
            ));
        }
        online = online.child(row(
            "Exclude names",
            "Package names a check never sends: an exact name, or a prefix ending in * \
             (@company/*). Separate them with commas.",
            field(&self.exclude, &self.exclude_error, 260.),
        ));

        let recommendations = section(p, "Update recommendations")
            .child(row(
                "Wait before calling an update safe",
                "Days from the release of a version, 0 to 365. Security updates do not wait.",
                field(&self.wait, &self.wait_error, 90.),
            ))
            .child(row(
                "Wait for a new release line of a runtime",
                "Days from the start of a line such as Node.js 26, 0 to 365.",
                field(&self.line_wait, &self.line_wait_error, 90.),
            ));

        let platform = if cfg!(windows) {
            "The first notification registers steward with Windows under \
             HKCU\\Software\\Classes\\AppUserModelId\\steward.gui; Delete all steward data \
             removes it with the default database."
        } else if cfg!(target_os = "macos") {
            "macOS shows steward's notifications only for an app bundle, which steward does not \
             have yet; the result shows in this window."
        } else {
            "Sent through the desktop's notification service."
        };
        let notifications = section(p, "Notifications")
            .child(row(
                "System notifications after a check",
                "At most one per check, grouped, only when security updates, migrations or \
                 ended release lines need attention.",
                self.switch(
                    "notifications",
                    "System notifications",
                    s.notifications.enabled,
                    Msg::Notifications,
                    cx,
                )
                .into_any_element(),
            ))
            .child(div().text_xs().text_color(p.muted).child(platform));

        let checking = matches!(self.self_update, SelfUpdate::Checking);
        let busy = checking || self.updating();
        let mut steward_updates = section(p, "Updates").child(row(
            &model::running_copy(&self.install_kind),
            "Check for updates asks github.com, which redirects to \
             release-assets.githubusercontent.com, for one public file about steward's latest \
             release. It sends no name; like every request, its User-Agent names steward's \
             version. Nothing is installed before you press Install, and only a file signed \
             with steward's release key.",
            self.button(
                "check-updates",
                "Check for updates",
                if checking {
                    "Checking…"
                } else {
                    "Check for updates"
                },
                Msg::CheckForUpdates,
                cx,
            )
            .when(busy, |d| {
                d.opacity(0.5)
                    .aria_description("Unavailable while steward checks or installs an update")
            })
            .into_any_element(),
        ));
        if let SelfUpdate::Checked(report) | SelfUpdate::Installing { report, .. } =
            &self.self_update
        {
            let r = model::update_result(report);
            steward_updates = steward_updates
                .child(
                    div()
                        .pt_2()
                        .border_t_1()
                        .border_color(p.line)
                        .when(r.failed, |d| d.text_color(p.danger))
                        .child(r.summary),
                )
                .when(!r.notes.is_empty(), |d| {
                    d.child(
                        div()
                            .id("update-notes")
                            .max_h(px(160.))
                            .overflow_y_scroll()
                            .mt_1()
                            .p_2()
                            .rounded_md()
                            .bg(p.bg)
                            .text_xs()
                            .child(r.notes.clone()),
                    )
                })
                .when_some(r.note, |d, note| {
                    d.child(div().pt_1().text_color(p.muted).child(note))
                });
            if let SelfUpdate::Installing { started, .. } = &self.self_update {
                let text = format!(
                    "Downloading, checking and installing… {} s",
                    started.elapsed().as_secs()
                );
                steward_updates = steward_updates.child(
                    div()
                        .id("update-status")
                        .role(Role::Status)
                        .aria_label(SharedString::from(text.clone()))
                        .pt_2()
                        .text_color(p.muted)
                        .child(text),
                );
            } else if let Some((name, effect)) = r.install {
                let refused = model::refused(Op::Install, &self.busy());
                steward_updates = steward_updates.child(row(
                    &name,
                    effect,
                    self.control(
                        "install-update",
                        Role::Button,
                        name.clone(),
                        Msg::InstallUpdate,
                        cx,
                    )
                    .px_4()
                    .py_1()
                    .bg(p.accent)
                    .text_color(p.on_accent)
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(refused.is_none(), |d| d.hover(|s| s.opacity(0.9)))
                    .when_some(refused, |d, why| d.opacity(0.5).aria_description(why))
                    .child(name.clone())
                    .into_any_element(),
                ));
            }
        }
        if let Some(e) = &self.update_error {
            steward_updates =
                steward_updates.child(div().pt_2().text_color(p.danger).child(e.clone()));
        }

        let db_line = match &self.data {
            Some(d) => format!("{} · {}", self.db.display(), model::mib(d.db_bytes)),
            None => format!("{} · not created yet", self.db.display()),
        };
        let data = section(p, "Data and privacy")
            .child(row(
                "Database",
                &db_line,
                self.button(
                    "open-folder",
                    "Open folder",
                    "Open folder",
                    Msg::OpenFolder,
                    cx,
                )
                .into_any_element(),
            ))
            .child(row(
                "Export",
                "Every environment, its kept scans and its expected findings as JSON.",
                self.button("export", "Export data", "Export…", Msg::Export, cx)
                    .into_any_element(),
            ))
            .child(row(
                "Delete all steward data",
                &format!(
                    "Scans, history, stored answers and the settings file ({}){}. Asks you to \
                     confirm first.",
                    self.config.display(),
                    if cfg!(windows) {
                        ", and with the default database the notification registration in \
                         the registry"
                    } else {
                        ""
                    }
                ),
                self.button(
                    "delete",
                    "Delete all steward data",
                    "Delete…",
                    Msg::Delete,
                    cx,
                )
                .border_color(p.danger)
                .text_color(p.danger)
                .into_any_element(),
            ))
            .child(row(
                "Telemetry",
                "None. steward contacts public sources only during an online check you start, \
                 after showing everything it sends, and asks for its own releases when you press \
                 Check for updates or Install; nothing else is sent anywhere.",
                div().into_any_element(),
            ));

        div()
            .flex()
            .flex_col()
            .gap_4()
            .max_w(px(960.))
            .child(appearance)
            .child(scanning)
            .child(online)
            .child(recommendations)
            .child(notifications)
            .child(steward_updates)
            .child(data)
            .into_any_element()
    }
}

/// Runs a scan on its own thread with its own multi-thread tokio runtime, as the CLI does.
async fn run_scan(db: PathBuf, opts: ScanOptions) -> anyhow::Result<ScanResult> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("steward-scan".into())
        .spawn(move || {
            let result = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .map_err(anyhow::Error::from)
                .and_then(|rt| rt.block_on(steward_app::scan(&db, &opts)));
            let _ = tx.send(result);
        })
        .context("starting the scan thread")?;
    rx.await
        .unwrap_or_else(|_| Err(anyhow!("the scan stopped without a result")))
}

/// Runs the pending check on its own thread with the only HTTP client, then judges the checked
/// environments again for the attention summary. `stop` ends it between requests.
async fn run_check(
    db: PathBuf,
    pending: Pending,
    stop: Arc<AtomicBool>,
) -> anyhow::Result<CheckDone> {
    fn work(db: &std::path::Path, p: &Pending, stop: &AtomicBool) -> anyhow::Result<CheckDone> {
        let mut store = steward_app::open_existing(db)?;
        let https = Https::new().map_err(anyhow::Error::msg)?;
        let report = check::run(&mut store, &p.plan, &p.opts, &https, stop)?;
        let summary =
            updates::updates(&store, &p.selectors, &p.opts, &p.periods, now_ms()).map(|u| {
                let items: Vec<&Judged> = u.items.iter().collect();
                model::attention_summary(&items, &p.names)
            });
        Ok(CheckDone { report, summary })
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("steward-check".into())
        .spawn(move || {
            let _ = tx.send(work(&db, &pending, &stop));
        })
        .context("starting the check thread")?;
    rx.await
        .unwrap_or_else(|_| Err(anyhow!("the check stopped without a result")))
}

/// What the action thread needs besides the prepared action.
struct ActionWork {
    db: PathBuf,
    config: PathBuf,
    selectors: Vec<String>,
    retention: usize,
    cancel: Arc<Cancel>,
}

/// Runs an approved action on its own `steward-action` thread with its own multi-thread tokio
/// runtime and store, through `apply::approved` as `steward apply` does: the plan made again from
/// the files as they are now, the command, the scan after it. Each cleaned output line goes to
/// `lines`. `Err`: what stopped it (see `apply::approved`).
async fn run_action(
    w: ActionWork,
    prepared: Prepared,
    lines: tokio::sync::mpsc::UnboundedSender<String>,
) -> Result<Applied, String> {
    let result = on_thread("steward-action", move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;
        let mut store = steward_app::open_existing(&w.db)?;
        let echo: apply::Echo = Arc::new(move |line| {
            // The window may be gone; the command runs on regardless.
            let _ = lines.send(line.to_string());
        });
        let (config, selectors, here) = (&w.config, &w.selectors, Here::current());
        rt.block_on(apply::approved(
            &mut store,
            &w.db,
            &prepared,
            model::APPROVED_HERE,
            &here,
            &w.cancel,
            Some(echo),
            w.retention,
            |store, now| model::planned(store, config, selectors, &here, now),
        ))
    })
    .await;
    result.map_err(|e| format!("{e:#}"))
}

/// Runs `work` on a new thread named `name` and returns its result, so a request that waits
/// on the network never holds the UI thread or the background executor.
async fn on_thread<R: Send + 'static>(
    name: &'static str,
    work: impl FnOnce() -> anyhow::Result<R> + Send + 'static,
) -> anyhow::Result<R> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let _ = tx.send(work());
        })
        .with_context(|| format!("starting the {name} thread"))?;
    rx.await
        .unwrap_or_else(|_| Err(anyhow!("the {name} thread stopped without a result")))
}

fn card(p: Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .p_4()
        .border_1()
        .border_color(p.line)
        .rounded_lg()
        .bg(p.panel)
}

fn section(p: Palette, title: &'static str) -> Div {
    card(p).child(
        div()
            .pb_1()
            .text_base()
            .font_weight(FontWeight::SEMIBOLD)
            .child(title),
    )
}

fn heading2(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
    let text = text.into();
    div()
        .id(id)
        .role(Role::Heading)
        .aria_level(2)
        .aria_label(text.clone())
        .text_base()
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

fn chip(label: &'static str, color: Rgba) -> Div {
    div()
        .flex_none()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .border_1()
        .border_color(color)
        .rounded_full()
        .px_2()
        .child(label)
}

/// A label's chip. With low confidence it is dashed and muted, so it never looks as certain as
/// the others.
fn label_chip(label: Label, low: bool, p: Palette) -> Div {
    let color = match label {
        Label::SecurityUpdateRecommended | Label::SkipThisRelease => p.danger,
        Label::ManualMigrationRequired | Label::UpdateWithCaution => p.warn,
        Label::SafeToUpdate => p.accent,
        Label::WaitForFurtherValidation | Label::InsufficientInformation => p.muted,
    };
    let c = chip(label.text(), color);
    if low {
        c.border_dashed()
            .text_color(p.muted)
            .font_weight(FontWeight::NORMAL)
    } else {
        c.text_color(color)
    }
}

fn low_tag(p: Palette) -> Div {
    div()
        .flex_none()
        .text_xs()
        .italic()
        .text_color(p.muted)
        .child("low confidence")
}

/// The seven labels with one line each, as in the approved mockup.
fn legend(p: Palette) -> Div {
    let meaning = |l: Label| match l {
        Label::SecurityUpdateRecommended => {
            "A security fix applies to what you run. Evaluated now, without the waiting period."
        }
        Label::SafeToUpdate => {
            "Evidence supports updating and nothing listed argues against it. That is not proof \
             that nothing will."
        }
        Label::UpdateWithCaution => "Worth having, with a known risk or side effect to plan for.",
        Label::WaitForFurtherValidation => "Too new for your waiting period.",
        Label::SkipThisRelease => "This version has a known problem.",
        Label::ManualMigrationRequired => "Not an in-place update: a migration with its own steps.",
        Label::InsufficientInformation => "steward could not collect enough evidence to judge.",
    };
    card(p)
        .gap_1()
        .child(heading2("legend", "What the labels mean"))
        .children(Label::ALL.into_iter().map(|l| {
            div()
                .flex()
                .items_start()
                .gap_2()
                .py_1()
                .child(div().w(px(230.)).flex_none().child(label_chip(l, false, p)))
                .child(div().flex_1().min_w_0().child(meaning(l)))
        }))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .pt_1()
                .child(label_chip(Label::SafeToUpdate, true, p))
                .child(low_tag(p))
                .child(div().text_xs().text_color(p.muted).child(
                    "A dashed chip: part of the label rests on a community report alone, or is \
                     missing.",
                )),
        )
}

impl Render for Root {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *cx.global::<Palette>();
        let title = self.page.title();
        let env_line = match (&self.page, &self.selection) {
            (Page::Settings, _) => "For this computer. Changes are saved right away.".to_string(),
            (_, Selection::All) => "All environments on this computer".to_string(),
            (_, Selection::Env(_)) => self
                .selection
                .pick(self.envs())
                .first()
                .map(|e| model::env_title(e))
                .unwrap_or_default(),
        };
        let inventory = self.page == Page::Inventory && self.data.is_some();
        let page = self.page(cx);
        let content = if inventory {
            div()
                .id("page")
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .px_6()
                .pb_4()
                .child(page)
        } else {
            div()
                .id("page")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px_6()
                .pb_6()
                .child(page)
        };
        div()
            .id("root")
            .key_context("Root")
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &Tab, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &TabPrev, window, cx| window.focus_prev(cx)))
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                let focus = this.search.read(cx).focus.clone();
                window.focus(&focus, cx);
            }))
            .on_action(cx.listener(|this, _: &ClearSearch, window, cx| {
                this.search
                    .update(cx, |s, cx| s.set_text(String::new(), window, cx));
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(p.bg)
            .text_color(p.text)
            .text_sm()
            .child(self.top_bar(cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.sidebar(cx))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_baseline()
                                    .gap_3()
                                    .px_6()
                                    .pt_5()
                                    .pb_3()
                                    .child(
                                        div()
                                            .id("heading")
                                            .role(Role::Heading)
                                            .aria_level(1)
                                            .aria_label(title)
                                            .text_xl()
                                            .font_weight(FontWeight::BOLD)
                                            .child(title),
                                    )
                                    .child(div().text_color(p.muted).child(env_line)),
                            )
                            .when_some(self.settings_error.clone(), |d, e| {
                                d.child(banner(p, p.danger).child(format!(
                                    "The settings file is invalid, so defaults are in use and \
                                     changes are not saved: {e}"
                                )))
                            })
                            .when_some(self.error.clone(), |d, e| {
                                d.child(
                                    banner(p, p.danger)
                                        .child(div().flex_1().min_w_0().child(e))
                                        .child(self.button(
                                            "dismiss-error",
                                            "Dismiss error",
                                            "Dismiss",
                                            Msg::DismissError,
                                            cx,
                                        )),
                                )
                            })
                            .when_some(self.status.clone(), |d, s| {
                                d.child(
                                    div()
                                        .id("status")
                                        .role(Role::Status)
                                        .aria_label(SharedString::from(s.clone()))
                                        .px_6()
                                        .pb_2()
                                        .text_xs()
                                        .text_color(p.muted)
                                        .child(s),
                                )
                            })
                            .child(content),
                    ),
            )
    }
}

fn banner(p: Palette, color: Rgba) -> Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .mx_6()
        .mb_3()
        .px_3()
        .py_2()
        .border_1()
        .border_color(color)
        .rounded_md()
        .bg(p.panel)
}
