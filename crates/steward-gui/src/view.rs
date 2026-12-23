//! The window: its state, what every control does, and the frame around the pages. Every user
//! action goes through [`Root::handle`]; what the pages show comes from `model`, how they look
//! from `theme`. Store reads and writes run on GPUI's background executor and scans, checks,
//! approved actions and steward's own update on their own threads, so the UI thread never waits
//! for IO, except for saving the small settings file and reading the install-kind marker once.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context as _, anyhow};
use gpui::{
    AnyElement, App, Context, Div, ElementId, Entity, FocusHandle, Image, ImageFormat,
    KeyDownEvent, MouseButton, MouseMoveEvent, PromptLevel, Role, ScrollHandle, SharedString,
    Stateful, Subscription, SystemNotification, UniformListScrollHandle, Window, actions, deferred,
    div, img, prelude::*, px, relative, rems,
};
use steward_app::actions::Here;
use steward_app::appearance::{Corners, Rows};
use steward_app::apply::{self, Applied, Cancel, Prepared, Spec};
use steward_app::check::{self, CheckOptions, CheckReport, Plan};
use steward_app::settings::{
    HISTORY_RANGE, OpenOn, Settings, Stopped, Theme, UpdateSettings, WslScan,
};
use steward_app::update::{self, Kind, Report};
use steward_app::updates::{self, Judged, Updates};
use steward_app::{ScanOptions, ScanResult, authorize, policy, repos};
use steward_core::history::Id;
use steward_core::repo::Show;
use steward_core::text::now_ms;
use steward_core::{ComponentKind, EnvKind, Finding};
use steward_online::Source;
use steward_online::http::Https;

use crate::assets::{self, Icon, icon, icon_sized};
use crate::input::{Changed, TextInput};
use crate::model::files::{Part, Side};
use crate::model::repositories::{Known, View};
use crate::model::{self, Busy, Column, Data, EnvData, HistoryFilter, Op, Page, Selection, Sort};
use crate::theme::{self, Palette, Token};

mod dialogs;
mod editor;
mod files;
mod pages;
mod performance;
mod prefs;
mod repositories;
mod ui;

use ui::{Choice, over, unavailable};

actions!(steward, [Tab, TabPrev, FocusSearch, ClearSearch]);

/// Everything a control can ask for.
#[derive(Clone)]
enum Msg {
    Page(Page),
    Select(Selection),
    /// Selects the environment and shows its inventory.
    Browse(Selection),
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
    WslScan(WslScan),
    Distro(String),
    Stopped(Stopped),
    OpenFolder,
    Export,
    Delete,
    DismissError,
    DismissStatus,
    Check,
    SendCheck,
    StopCheck,
    /// An update group by its accessible name.
    SelectUpdate(String),
    /// Opened only when `model::openable` holds.
    OpenUrl(String),
    Source(Source),
    Notifications,
    CheckForUpdates,
    InstallUpdate,
    /// Opens a registered repository, by name, or goes back to the list of them.
    Repository(Option<String>),
    /// A part of the repository that is opened, and which packages it lists.
    RepositoryView(View, Option<Show>),
    /// Reads a registered repository again, by name.
    Read(String),
    /// [`Msg::Expect`] for a finding of a registered repository.
    ExpectIn {
        entry: repos::Repository,
        finding: Finding,
        on: bool,
    },
    /// Check online for one registered repository, by name.
    CheckRepository(String),
    /// Opens a registered configuration file, by name, or goes back to the list of them.
    File(Option<String>),
    /// What the opened file shows.
    FilePart(Part),
    /// The newer (`true`) or the older side of its comparison.
    FileSide(bool, Side),
    /// The snapshot whose text it shows.
    FileText(i64),
    /// Compares these registered files with their newest snapshots, or takes new ones.
    WorkOnFiles(Vec<String>, files::Work),
    /// Opens a value of past scans, by the environment's id, or with `None` goes back to all of them.
    Value(Option<(String, Id)>),
    /// Which kind of values the Performance page lists.
    Values(model::performance::Kind),
    /// Opens the disclosure of an action or reinstall, by id.
    Review(String),
    /// Approve and run, by id: the yes to what the panel shows.
    Approve(String),
    /// Cancels the running action, by id, while its command has not started.
    CancelAction(String),
    HistoryState(HistoryFilter),
    /// Shows or hides a part of a page, by id.
    Fold(&'static str),
    Open(Dialog),
    /// Closes the dialog that is open. For the online check's list this is Cancel: nothing is
    /// sent.
    CloseDialog,
    /// Opens or closes a select, by id.
    Menu(&'static str),
    /// An option of the open select.
    Pick(Box<Msg>),
    Look(Look),
}

/// What the Appearance page changes.
#[derive(Clone)]
enum Look {
    /// The theme of the current mode, by name.
    Theme(String),
    MoreContrast,
    Font(Option<String>),
    TextSize(i8),
    Rows(Rows),
    Corners(Corners),
    ReduceMotion,
    /// Opens or closes the color picker of a color.
    Token(Token),
    ResetColors,
    ResetLayout,
    ResetAll,
    Duplicate,
    DeleteTheme(String),
    Import,
    Export,
}

/// A dialog that shows something of the current data. The online check's list and an action's
/// disclosure are dialogs too, open while `CheckState` and `Root::review` say so. Environments
/// go by their id: two machines in one database both have a `host`.
#[derive(Clone, PartialEq)]
enum Dialog {
    /// The sections, in a window too narrow for the sidebar.
    Navigation,
    Finding {
        env: String,
        id: String,
    },
    /// A capability that could not run.
    Failed {
        env: String,
        id: String,
    },
    Component {
        env: String,
        key: String,
    },
    Environment(String),
    /// What is known of a project or package of a repository, as it was when the row was pressed.
    Known {
        title: String,
        facts: Vec<Known>,
    },
    DeleteTheme(String),
    ResetAppearance,
}

/// Which part of the window is being built: its scroll position follows the keyboard focus.
#[derive(Clone, Copy, PartialEq)]
enum Layer {
    Page,
    Sidebar,
    Dialog,
}

/// One rendering of the lookout.
struct Art {
    accent: gpui::Rgba,
    sun: gpui::Rgba,
    height: u32,
    image: Arc<gpui::RenderImage>,
    shown: bool,
}

/// The line at the bottom of the window, with what takes it back.
struct Status {
    text: String,
    undo: Option<Msg>,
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
        /// Set when it is about a registered repository, by name.
        repository: Option<String>,
    },
}

/// What a check is about.
enum About {
    /// (selector, name) of each environment, for the attention summary, which judges with `periods`.
    Environments {
        names: Vec<(String, String)>,
        periods: UpdateSettings,
    },
    /// One registered repository, by name. After it there is no notification and no banner (ADR-034):
    /// its name and its packages stay on its page.
    Repository(String),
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
    about: About,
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
    /// The update group whose evidence shows, by accessible name; `None` is the first one, and
    /// an empty name none.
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
    status: Option<Status>,
    /// Only the newest status is hidden by its timer.
    status_seq: u64,
    error: Option<String>,
    /// The last read of the database failed.
    unreadable: bool,
    dialog: Option<Dialog>,
    /// The select that is open, by id.
    menu: Option<&'static str>,
    /// The select the mouse button now held closed.
    menu_shut: Option<&'static str>,
    /// The parts of pages that are shown although they start hidden.
    unfolded: HashSet<&'static str>,
    repos: repositories::Repos,
    files: files::Files,
    performance: performance::Performance,
    editor: editor::Editor,
    /// A settings change made while dragging, saved shortly after the last one.
    unsaved: bool,
    save_seq: u64,

    focus: FocusHandle,
    dialog_focus: FocusHandle,
    menu_focus: FocusHandle,
    /// The rows of the inventory: one stop of the Tab key, with the arrow keys inside it.
    list_focus: FocusHandle,
    /// The inventory row the arrow keys are on.
    cursor: usize,
    /// Where the focus was before the dialog, and the select, opened.
    dialog_back: Option<FocusHandle>,
    menu_back: Option<FocusHandle>,
    /// The focus handle of each control, by element id.
    handles: RefCell<HashMap<ElementId, FocusHandle>>,
    /// What has the focus in the frame being built.
    focused: Option<FocusHandle>,
    /// The keyboard moved the focus: the next frame scrolls to it.
    reveal: bool,
    revealing: bool,
    layer: Cell<Layer>,
    /// The width of the window in the prototype's steps, from its width and the text size.
    compact: bool,
    narrow: bool,
    /// Too low for a list with a scroll of its own under the heading of a repository.
    short: bool,
    scroll: UniformListScrollHandle,
    page_scroll: ScrollHandle,
    side_scroll: ScrollHandle,
    dialog_scroll: ScrollHandle,
    /// The scroll mark being dragged, and how far below its top it is held.
    scroll_drag: Option<(ScrollHandle, gpui::Pixels)>,
    logo: Arc<Image>,
    /// The lookout as last drawn, by its colors and height, and whether this frame shows it.
    art: RefCell<Vec<Art>>,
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
                "Search inventory",
                "Search inventory",
                String::new(),
                cx,
            )
        });
        let mut field = |id, label, placeholder, text: String| {
            cx.new(|cx| TextInput::new(id, label, placeholder, text, cx))
        };
        let history = field(
            "history",
            "Scans per environment",
            "50",
            settings.history.scans_per_environment.to_string(),
        );
        let exclude = field(
            "exclude",
            "Excluded packages",
            "@company/*, internal-tool",
            settings.check.exclude.join(", "),
        );
        let wait = field(
            "wait-days",
            "Wait after a release",
            "7",
            settings.updates.wait_days.to_string(),
        );
        let packages = field(
            "package-search",
            "Search packages",
            "Search packages",
            String::new(),
        );
        let theme_name = field("theme-name", "Theme name", "Name", String::new());
        let hex = field("hex", "Color value", "#16644f", String::new());
        let line_wait = field(
            "line-wait-days",
            "Wait for a new runtime line",
            "30",
            settings.updates.new_runtime_line_wait_days.to_string(),
        );
        let text = |input: &Entity<TextInput>, cx: &App| input.read(cx).text().to_string();
        let subscriptions = vec![
            cx.subscribe_in(&hex, window, Self::hex_changed),
            cx.subscribe_in(&theme_name, window, Self::theme_name_changed),
            // The focus never stays on something that is gone: the keys would do nothing.
            cx.on_focus_lost(window, |this, window, cx| window.focus(&this.focus, cx)),
            cx.subscribe(&search, |this, _, _: &Changed, cx| this.search_changed(cx)),
            cx.subscribe(&packages, |this, _, _: &Changed, cx| {
                this.refresh_packages(cx);
                cx.notify();
            }),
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
                        this.show(Page::Updates);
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
                    if this.unsaved {
                        this.save_settings();
                    }
                    return true;
                };
                this.say(why, cx);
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
            status_seq: 0,
            error: None,
            unreadable: false,
            dialog: None,
            menu: None,
            menu_shut: None,
            unfolded: HashSet::new(),
            repos: repositories::Repos::new(packages, cx),
            files: files::Files::new(cx),
            performance: performance::Performance::new(cx),
            editor: editor::Editor::new(theme_name, hex),
            unsaved: false,
            save_seq: 0,
            focus,
            dialog_focus: cx.focus_handle(),
            menu_focus: cx.focus_handle(),
            list_focus: cx.focus_handle().tab_stop(true),
            cursor: 0,
            dialog_back: None,
            menu_back: None,
            handles: RefCell::default(),
            focused: None,
            reveal: false,
            revealing: false,
            layer: Cell::new(Layer::Page),
            compact: false,
            narrow: false,
            short: false,
            scroll: UniformListScrollHandle::new(),
            page_scroll: ScrollHandle::new(),
            side_scroll: ScrollHandle::new(),
            dialog_scroll: ScrollHandle::new(),
            scroll_drag: None,
            art: RefCell::default(),
            logo: Arc::new(Image::from_bytes(ImageFormat::Png, assets::LOGO.to_vec())),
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

    /// Puts the appearance settings on screen.
    fn apply_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let a = &self.settings.appearance;
        self.editor.dark = theme::is_dark(self.settings.theme, window.appearance());
        cx.set_global(Palette::new(a, self.editor.dark));
        cx.set_reduce_motion(a.reduce_motion);
        window.set_rem_size(px(f32::from(a.text_size)));
        self.sync_editor(window, cx);
        cx.notify();
    }

    /// Shows a page from its top.
    fn show(&mut self, page: Page) {
        self.menu = None;
        if page != self.page {
            self.close_repository();
            self.close_file();
            self.open_value(None);
            self.page = page;
            self.page_scroll.set_offset(gpui::point(px(0.), px(0.)));
        }
    }

    /// Shows `text` at the bottom of the window until it was there long enough to read.
    fn say(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.say_with(text, None, cx);
    }

    fn say_with(&mut self, text: impl Into<String>, undo: Option<Msg>, cx: &mut Context<Self>) {
        let text = text.into();
        let shown = Duration::from_millis(9_000 + 60 * text.chars().count() as u64);
        self.report(text, undo, cx);
        let seq = self.status_seq;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(shown).await;
            this.update(cx, |this, cx| {
                if this.status_seq == seq {
                    this.status = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Shows `text` until it is dismissed or something newer is said: how a scan or a check
    /// ended may be read long after it did, and nothing else in the window says it.
    fn report(&mut self, text: impl Into<String>, undo: Option<Msg>, cx: &mut Context<Self>) {
        self.status = Some(Status {
            text: text.into(),
            undo,
        });
        self.status_seq += 1;
        cx.notify();
    }

    fn dialog_open(&self) -> bool {
        self.dialog.is_some()
            || self.review.is_some()
            || matches!(self.check, CheckState::Planning | CheckState::Listed(_))
    }

    /// Moves the focus into a dialog that just opened, and back when it closed.
    fn follow_dialog(&mut self, was_open: bool, window: &mut Window, cx: &mut Context<Self>) {
        match (was_open, self.dialog_open()) {
            (false, true) => {
                self.dialog_back = window.focused(cx);
                self.dialog_scroll.set_offset(gpui::point(px(0.), px(0.)));
                window.focus(&self.dialog_focus, cx);
            }
            (true, false) => {
                let back = self.dialog_back.take().unwrap_or(self.focus.clone());
                window.focus(&back, cx);
            }
            _ => {}
        }
    }

    fn close_dialog(&mut self, cx: &mut Context<Self>) {
        if self.review.take().is_some() {
            return;
        }
        match self.check {
            CheckState::Listed(_) => {
                self.check = CheckState::Idle;
                self.say("Nothing was sent.", cx);
            }
            // The list is about to show; it can be closed then.
            CheckState::Planning => {}
            _ => self.dialog = None,
        }
    }

    fn open_menu(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu == Some(id) {
            return self.close_menu(true, window, cx);
        }
        if self.menu_shut.take() == Some(id) {
            return;
        }
        self.menu = Some(id);
        self.menu_back = Some(self.focus_of(&id.into(), cx));
        window.focus(&self.menu_focus, cx);
        cx.notify();
    }

    fn close_menu(&mut self, refocus: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        if let Some(back) = self.menu_back.take().filter(|_| refocus) {
            window.focus(&back, cx);
        }
        cx.notify();
    }

    /// The next or previous control. Inside a dialog or an open select, the focus stays there.
    fn focus_step(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let inside = if self.menu.is_some() {
            Some(&self.menu_focus)
        } else if self.dialog_open() {
            Some(&self.dialog_focus)
        } else {
            None
        };
        // More steps than any page has controls, so a dialog without one cannot hang the window.
        for _ in 0..5_000 {
            if forward {
                window.focus_next(cx);
            } else {
                window.focus_prev(cx);
            }
            if inside.is_none_or(|i| i.contains_focused(window, cx) && !i.is_focused(window)) {
                break;
            }
        }
        self.reveal = true;
        cx.notify();
    }

    /// The keys that scroll a page or a dialog when no control used them.
    fn scroll_key(&self, key: &str, window: &mut Window) {
        let scroll = if self.dialog_open() {
            &self.dialog_scroll
        } else {
            &self.page_scroll
        };
        let page = scroll.bounds().size.height * 0.85;
        let (at, most) = (scroll.offset(), scroll.max_offset().y);
        let y = match key {
            "down" => at.y - px(56.),
            "up" => at.y + px(56.),
            "pagedown" => at.y - page,
            "pageup" => at.y + page,
            "home" => px(0.),
            "end" => -most,
            _ => return,
        };
        scroll.set_offset(gpui::point(at.x, y.min(px(0.)).max(-most)));
        window.refresh();
    }

    /// Escape closes what is on top: a select, a dialog, the color picker; else it clears the
    /// search.
    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.is_some() {
            self.close_menu(true, window, cx);
        } else if self.dialog_open() {
            self.close_dialog(cx);
            let open = self.dialog_open();
            if !open {
                self.follow_dialog(true, window, cx);
            }
        } else if self.editor.token.is_some()
            && self.page == Page::Section(model::Section::Appearance)
        {
            self.editor.token = None;
        } else if self.shows_packages() && !self.repos.search.read(cx).text().is_empty() {
            self.repos
                .search
                .update(cx, |s, cx| s.set_text(String::new(), window, cx));
        } else {
            self.search
                .update(cx, |s, cx| s.set_text(String::new(), window, cx));
        }
        cx.notify();
    }

    fn refresh(&mut self, cx: &App) {
        let query = self.search.read(cx).text().to_string();
        let envs = self.data.as_ref().map_or(&[][..], |d| &d.envs);
        self.rows = model::inventory_rows(envs, &self.selection, self.kind, &query, self.sort);
        self.counts = model::kind_counts(envs, &self.selection, &query);
        self.cursor = self.cursor.min(self.rows.len().saturating_sub(1));
    }

    fn search_changed(&mut self, cx: &mut Context<Self>) {
        if !self.search.read(cx).text().is_empty() {
            self.show(Page::Inventory);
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
        self.unsaved = false;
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

    /// Saves the settings once no change follows for a moment: a drag through the colors makes
    /// one write, not hundreds.
    fn save_soon(&mut self, cx: &mut Context<Self>) {
        self.unsaved = true;
        self.save_seq += 1;
        let seq = self.save_seq;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(400))
                .await;
            this.update(cx, |this, cx| {
                if this.save_seq == seq && this.unsaved {
                    this.save_settings();
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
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
        self.unreadable = result.is_err();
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
        // After the rest, so the window does not wait for it.
        self.reload_repositories(window, cx);
        self.reload_performance(window, cx);
        if self.page == Page::Files {
            self.reload_files(window, cx);
        }
        cx.notify();
        if first && self.settings.scan_on_launch {
            self.start_scan(window, cx);
        }
    }

    fn handle(&mut self, msg: Msg, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.dialog_open();
        self.act(msg, window, cx);
        self.follow_dialog(open, window, cx);
        cx.notify();
    }

    fn choose(&mut self, s: Selection, cx: &App) {
        self.settings.last_environment = match &s {
            Selection::All => None,
            Selection::Env(sel) => Some(sel.clone()),
        };
        self.selection = s;
        if !self.repos.open_shows(&self.selection) {
            self.close_repository();
        }
        if !self.files.open_shows(&self.selection) {
            self.close_file();
        }
        if !self.performance.open_shows(&self.selection) {
            self.open_value(None);
        }
        self.save_settings();
        self.refresh(cx);
    }

    fn act(&mut self, msg: Msg, window: &mut Window, cx: &mut Context<Self>) {
        match msg {
            Msg::Page(p) => {
                self.dialog = None;
                self.show(p);
                match p {
                    Page::Repositories => self.close_repository(),
                    Page::Files => self.close_file(),
                    Page::Performance => self.open_value(None),
                    _ => {}
                }
                if model::reload_on_entry(p, &self.busy()) {
                    match p {
                        Page::Repositories => self.reload_repositories(window, cx),
                        Page::Files => self.enter_files(window, cx),
                        Page::Performance => self.reload_performance(window, cx),
                        _ => self.reload(window, cx),
                    }
                }
            }
            Msg::Select(s) => {
                self.dialog = None;
                self.choose(s, cx);
            }
            Msg::Browse(s) => {
                self.dialog = None;
                self.choose(s, cx);
                self.show(Page::Inventory);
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
            Msg::WslScan(scan) => {
                self.settings.wsl.scan = scan;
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
            Msg::DismissStatus => self.status = None,
            Msg::Check => self.start_check(window, cx),
            Msg::SendCheck => self.send_check(window, cx),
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
            Msg::Repository(name) => self.open_repository(name, window, cx),
            Msg::RepositoryView(view, show) => self.view_repository(view, show, cx),
            Msg::Read(name) => self.read_repository(name, window, cx),
            Msg::ExpectIn { entry, finding, on } => {
                self.expect_in_repository(entry, finding, on, window, cx);
            }
            Msg::CheckRepository(name) => self.check_repository(name, window, cx),
            Msg::File(name) => self.open_file(name, window, cx),
            Msg::FilePart(part) => self.show_part(part),
            Msg::FileSide(newer, side) => self.choose_side(newer, side),
            Msg::FileText(id) => self.choose_snapshot(id),
            Msg::WorkOnFiles(names, work) => self.work_on_files(names, work, window, cx),
            Msg::Value(value) => {
                // Also from the Overview.
                self.show(Page::Performance);
                self.open_value(value);
            }
            Msg::Values(kind) => self.show_values(kind),
            Msg::CheckForUpdates => self.check_for_updates(window, cx),
            Msg::InstallUpdate => self.install_update(window, cx),
            Msg::Review(id) => {
                self.dialog = None;
                self.review = Some(id);
            }
            Msg::Approve(id) => self.approve(id, window, cx),
            Msg::CancelAction(id) => {
                if let Some(a) = self.acting.as_ref().filter(|a| a.id == id) {
                    let started = a.cancel.request();
                    let text = model::cancel_text(started, a.spec.timeout_secs);
                    self.say(text, cx);
                }
            }
            Msg::HistoryState(f) => self.history_filter = f,
            Msg::Fold(id) => {
                if !self.unfolded.remove(id) {
                    self.unfolded.insert(id);
                }
            }
            Msg::Open(d) => self.dialog = Some(d),
            Msg::CloseDialog => self.close_dialog(cx),
            Msg::Menu(id) => self.open_menu(id, window, cx),
            Msg::Pick(msg) => {
                self.close_menu(true, window, cx);
                self.act(*msg, window, cx);
            }
            Msg::Look(look) => self.look(look, window, cx),
        }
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
            reading: self.repos.reading.is_some() || self.files.working.is_some(),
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
            self.say(why, cx);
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
                    Ok(done) if done.exit => {
                        if this.unsaved {
                            this.save_settings();
                        }
                        cx.quit();
                    }
                    Ok(done) => this.report(done.text, None, cx),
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
        if !self.may_check(cx) {
            return;
        }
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
        // An invalid settings file is the first thing to say (`show_list`).
        if c.selectors.is_empty() && self.settings_error.is_none() {
            let why = "No selected environment has a scan an online check can use.";
            self.show_no_list(heading, left_out, why.into());
            return;
        }
        let opts = CheckOptions::from_settings(&self.settings, false);
        let about = About::Environments {
            names: c.names,
            periods: self.settings.updates,
        };
        let db = self.db.clone();
        self.show_list(heading, left_out, about, window, cx, move || {
            let store = steward_app::open_existing(&db)?;
            check::plan(&store, &c.selectors, &opts, now_ms()).map(|plan| (plan, opts))
        });
    }

    /// Check online for one registered repository, from its page (ADR-034). The same list, Cancel and Send
    /// this list as every check, about nothing else. Nothing is sent.
    fn check_repository(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        if !self.may_check(cx) {
            return;
        }
        let heading = format!("Check online: the repository {name}");
        let (db, config) = (self.db.clone(), self.config.clone());
        let about = About::Repository(name.clone());
        self.show_list(heading, Vec::new(), about, window, cx, move || {
            model::repositories::check_list(&db, &config, &name, now_ms())
        });
    }

    /// Whether a list may be made now. It says why not.
    fn may_check(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.check_idle() {
            return false;
        }
        if let Some(why) = model::refused(Op::Check, &self.busy()) {
            self.say(why, cx);
            return false;
        }
        self.dialog = None;
        // It could cover the buttons of the list.
        self.status = None;
        true
    }

    fn show_no_list(&mut self, heading: String, left_out: Vec<String>, why: String) {
        self.check = CheckState::Listed(Box::new(Listed {
            heading,
            left_out,
            text: Err(why),
            pending: None,
        }));
    }

    /// Makes the list of what a check sends off the UI thread with `make`, and shows it. As the CLI does,
    /// steward never checks with defaults in place of a settings file that could not be read: they would
    /// drop its excluded names and disabled sources.
    fn show_list(
        &mut self,
        heading: String,
        left_out: Vec<String>,
        about: About,
        window: &mut Window,
        cx: &mut Context<Self>,
        make: impl FnOnce() -> anyhow::Result<(Plan, CheckOptions)> + Send + 'static,
    ) {
        if let Some(e) = &self.settings_error {
            let why = format!(
                "Nothing is checked while the settings file is invalid, because its excluded names and \
                 disabled sources would not apply. Fix or delete it, then reopen steward: {e}"
            );
            self.show_no_list(heading, left_out, why);
            return;
        }
        self.check = CheckState::Planning;
        let task = cx.background_executor().spawn(async move { make() });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok((plan, opts)) => {
                        let send = plan.disclosures.iter().any(|d| d.contacted);
                        this.check = CheckState::Listed(Box::new(Listed {
                            heading,
                            left_out,
                            text: Ok(check::disclosure_text(&plan)),
                            pending: send.then_some(Pending { plan, opts, about }),
                        }));
                    }
                    Err(e) => this.show_no_list(heading, left_out, format!("{e:#}")),
                }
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
            self.say(why, cx);
            return;
        }
        let CheckState::Listed(listed) = &mut self.check else {
            return;
        };
        let Some(pending) = listed.pending.take() else {
            return;
        };
        let stop = Arc::new(AtomicBool::new(false));
        // A check of a repository stays on its page and says nothing about the environments, so what the
        // last check of those said still holds.
        let (names, repository) = match &pending.about {
            About::Environments { names, .. } => {
                self.last_check = None;
                self.show(Page::Updates);
                (Some(names.clone()), None)
            }
            About::Repository(name) => (None, Some(name.clone())),
        };
        self.check = CheckState::Running {
            started: Instant::now(),
            stop: stop.clone(),
            repository,
        };
        self.status = None;
        let db = self.db.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = run_check(db, pending, stop).await;
            this.update_in(cx, |this, window, cx| {
                this.check = CheckState::Idle;
                match result {
                    Ok(done) => {
                        this.report(model::check_summary(&done.report), None, cx);
                        if names.is_some() {
                            this.last_check = names;
                        }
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
            self.say(why, cx);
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
                    Ok(r) => this.report(model::scan_summary(&r), None, cx),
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
            self.say(why, cx);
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
        // The run shows on Actions; its disclosure is no longer something to answer.
        self.review = None;
        self.show(Page::Actions);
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
                let open = this.dialog_open();
                if this.review.as_deref() == Some(id.as_str()) {
                    this.review = None;
                }
                this.follow_dialog(open, window, cx);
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
        // Its dialog is about the finding as it was.
        self.dialog = None;
        let db = self.db.clone();
        let undo = Msg::Expect {
            selector: selector.clone(),
            finding: finding.clone(),
            on: !on,
        };
        let task = cx
            .background_executor()
            .spawn(async move { model::set_expected(&db, &selector, &finding, on) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(()) if on => this.say_with("Marked as expected.", Some(undo), cx),
                    Ok(()) => this.say_with("The finding shows again.", Some(undo), cx),
                    Err(e) => this.error = Some(format!("Could not change the mark: {e:#}")),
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
            self.say(
                "There is no data folder yet; it is created by the first scan.",
                cx,
            );
        }
    }

    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.data.is_none() {
            self.say("Nothing to export yet: run a scan first.", cx);
            return;
        }
        let dir = std::env::home_dir()
            .or_else(|| self.db.parent().map(PathBuf::from))
            .unwrap_or_default();
        let path = cx.prompt_for_new_path(&dir, Some("steward-export.json"));
        let (db, config) = (self.db.clone(), self.config.clone());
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
                let registered = repos::Repositories::load(&repos::path(&config))?;
                let files = steward_app::files::Files::load(&config)?;
                let store = steward_app::open_existing(&db)?;
                let doc = steward_app::export(&store, &registered, &files)?;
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
                    Ok(s) => this.say(s, cx),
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
            self.say(why, cx);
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
             history of maintenance actions, the readings of repositories and the snapshots of \
             configuration files, and the settings file {}{registry}. It cannot be undone. {}, {}, \
             {} and {} stay: delete them by hand, revoke each authorization with `steward \
             authorization revoke`, or remove each repository with `steward repo remove` and each \
             file with `steward file remove`.",
            self.db.display(),
            self.config.display(),
            policy::path(&self.config).display(),
            authorize::path(&self.config).display(),
            repos::path(&self.config).display(),
            steward_app::files::path(&self.config).display()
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
                    if this.busy {
                        // A save still waiting would write the file again after it is deleted.
                        this.unsaved = false;
                    }
                    if let Some(why) = why {
                        this.say(why, cx);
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
                        let text = if deleted.is_empty() {
                            "There was no steward data to delete.".to_string()
                        } else {
                            format!("Deleted all steward data: {}.{restart}", deleted.join(", "))
                        };
                        this.report(text, None, cx);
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
        let summary = match &p.about {
            About::Environments { names, periods } => {
                let selectors: Vec<String> = names.iter().map(|(s, _)| s.clone()).collect();
                updates::updates(&store, &selectors, &p.opts, periods, now_ms()).map(|u| {
                    let items: Vec<&Judged> = u.items.iter().collect();
                    model::attention_summary(&items, names)
                })
            }
            About::Repository(_) => Ok(None),
        };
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

impl Root {
    /// The environment every page shows, the search and Scan now.
    fn header(&self, side: gpui::Pixels, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let (scan_label, why) = if self.scanning.is_some() {
            ("Scanning…", Some("A scan is running"))
        } else {
            ("Scan now", model::refused(Op::Scan, &self.busy()))
        };
        let scan = self
            .primary("scan", "Scan now", "", Msg::Scan, cx)
            // Wide enough for both labels, so the header stays put during a scan.
            .w(rems(8.3))
            .child(icon_sized(Icon::Scan, p.on_accent, 1.22))
            .child(scan_label);
        let scan = unavailable(scan, why);
        let search = div()
            .flex()
            .flex_1()
            .items_center()
            .min_w_0()
            .gap(rems(0.55))
            .h(rems(2.52))
            .px(rems(0.72))
            .border_1()
            .border_color(
                if self.focused.as_ref() == Some(&self.search.read(cx).focus) {
                    p.accent
                } else {
                    p.line
                },
            )
            .rounded(p.r_control())
            .bg(p.surface)
            .text_size(rems(0.93))
            .child(icon(Icon::Search, p.sub))
            .child(self.search.clone())
            .when(!self.compact, |d| {
                d.child(
                    div()
                        .flex_none()
                        .px(rems(0.36))
                        .py(rems(0.08))
                        .border_1()
                        .border_color(p.line)
                        .rounded(px(4.))
                        .text_size(rems(0.78))
                        .text_color(p.sub)
                        .child("Ctrl K"),
                )
            });
        let bar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(rems(if self.compact { 0.8 } else { 1.2 }))
            .px(side);
        let frame = div()
            .flex_none()
            .border_b_1()
            .border_color(p.line)
            .text_size(theme::SMALL);
        if self.narrow {
            let menu = self
                .control(
                    "navigation",
                    Role::Button,
                    "Navigation and settings",
                    Msg::Open(Dialog::Navigation),
                    cx,
                )
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(rems(2.4))
                .hover(move |s| s.bg(p.hover))
                .child(icon(Icon::Menu, p.ink));
            return frame
                .pb(rems(0.7))
                .child(
                    bar.min_h(rems(3.9))
                        .child(menu)
                        .child(self.scope(cx))
                        .child(div().flex_1())
                        .child(scan),
                )
                .child(div().flex().px(side).child(search));
        }
        frame.child(
            bar.min_h(rems(4.5))
                .child(self.scope(cx))
                .child(div().flex_1())
                .child(div().flex().min_w_0().w(rems(23.)).child(search))
                .child(scan),
        )
    }

    /// The environment selector: everything, the host, and its WSL distributions apart.
    fn scope(&self, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let now = now_ms();
        let envs = self.envs();
        let mut choices = vec![Choice {
            about: (!envs.is_empty()).then(|| model::all_subline(envs).into()),
            ..Choice::new("All environments", Msg::Select(Selection::All))
        }];
        let mut selections = vec![Selection::All];
        for (kind, group) in [
            (EnvKind::Host, "This computer"),
            (EnvKind::Wsl, "Windows Subsystem for Linux"),
        ] {
            let mut group = Some(group);
            for e in envs.iter().filter(|e| e.env.kind == kind) {
                let selection = Selection::Env(e.env.selector());
                choices.push(Choice {
                    about: Some(model::env_subline(e, now).into()),
                    group: group.take(),
                    ..Choice::new(model::env_name(e), Msg::Select(selection.clone()))
                });
                selections.push(selection);
            }
        }
        let current = selections
            .iter()
            .position(|s| *s == self.selection)
            .unwrap_or_default();
        let label = choices[current].label.clone();
        let trigger = self
            .control("scope", Role::Button, "Environment", Msg::Menu("scope"), cx)
            .flex()
            .items_center()
            .gap(rems(0.65))
            .min_h(rems(2.4))
            .px(rems(0.5))
            .text_size(theme::CONTROL)
            .font_weight(theme::SEMIBOLD)
            .hover(move |s| s.bg(p.hover))
            .child(icon(Icon::Layers, p.ink))
            .child(div().min_w_0().truncate().child(label))
            .child(icon_sized(Icon::Down, p.ink, 0.85).ml(rems(0.25)));
        self.menu("scope", "Environment", trigger, choices, current, cx)
            .ml(rems(-0.5))
    }

    /// How many things a page lists, when that says something.
    fn count(&self, page: Page) -> Option<usize> {
        if page == Page::Repositories {
            let n = self.repos.registered()?.findings(&self.selection);
            return (n > 0).then_some(n);
        }
        let picked = self.selection.pick(self.envs());
        let data = self.data.as_ref()?;
        let n = match page {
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
            // What can be acted on, not what has to wait or could not be judged.
            Page::Updates => model::actionable(&model::of_envs(self.updates()?, &picked)),
            Page::Actions => {
                let selectors: Vec<String> = picked.iter().map(|e| e.env.selector()).collect();
                model::action_groups(data.plan.as_ref().ok()?, &selectors)
                    .iter()
                    .flat_map(|(_, rows)| rows)
                    .filter(|r| r.prepared)
                    .count()
            }
            _ => return None,
        };
        (n > 0).then_some(n)
    }

    /// One entry of the sidebar.
    fn entry(&self, page: Page, cx: &Context<Self>) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        let i = match page {
            Page::Overview => Icon::Overview,
            Page::Inventory => Icon::Inventory,
            Page::Changes => Icon::Changes,
            Page::Health => Icon::Health,
            Page::Performance => Icon::Performance,
            Page::Repositories => Icon::Git,
            Page::Files => Icon::File,
            Page::Updates => Icon::Updates,
            Page::Actions => Icon::Actions,
            Page::Policies => Icon::Policies,
            Page::Settings | Page::Section(_) => Icon::Settings,
        };
        let on = self.page.name() == page.name();
        self.control(
            ElementId::Name(format!("section-{}", page.name()).into()),
            Role::Tab,
            format!("Section {}", page.name()),
            Msg::Page(page),
            cx,
        )
        .aria_selected(on)
        .flex()
        .items_center()
        .w_full()
        .gap(rems(0.78))
        .min_h(rems(2.55))
        .px(rems(0.76))
        .text_size(rems(0.96))
        .font_weight(theme::MEDIUM)
        .when(on, |d| {
            d.bg(p.tint).text_color(p.accent).font_weight(theme::BOLD)
        })
        .when(!on, |d| d.hover(move |s| s.bg(p.hover)))
        .child(icon(i, if on { p.accent } else { p.sub }))
        .child(div().flex_1().min_w_0().child(page.name()))
        .children(self.count(page).map(|n| {
            div()
                .flex_none()
                .text_size(rems(0.85))
                .text_color(if on { p.accent } else { p.sub })
                .child(n.to_string())
        }))
    }

    fn sidebar(&self, cx: &Context<Self>) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        self.layer.set(Layer::Sidebar);
        let brand = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(rems(0.65))
            .min_h(rems(4.5))
            .pl(rems(0.48))
            .child(
                img(self.logo.clone())
                    .flex_none()
                    .size(rems(2.16))
                    .rounded(rems(0.6)),
            )
            .child(
                div()
                    .font_family(theme::title_font(cx))
                    .text_size(rems(1.55))
                    .font_weight(theme::BOLD)
                    .child(ui::spaced("Steward", -0.05)),
            );
        let groups = Page::GROUPS.iter().map(|(name, pages)| {
            div()
                .flex()
                .flex_col()
                .flex_none()
                .gap(rems(0.15))
                .child(over(name, p).px(rems(0.7)).pt(rems(0.2)).pb(rems(0.52)))
                .children(pages.iter().map(|page| self.entry(*page, cx)))
        });
        let side = div()
            .id("sidebar")
            .role(Role::TabList)
            .aria_label("Sections")
            .flex()
            .flex_col()
            .flex_none()
            .w(rems(if self.compact { 12.8 } else { 15. }))
            .h_full()
            .overflow_y_scroll()
            .track_scroll(&self.side_scroll)
            .gap(rems(1.35))
            .px(rems(if self.compact { 0.65 } else { 1. }))
            .pb(rems(1.))
            .border_r_1()
            .border_color(p.line)
            .bg(p.rail)
            .child(brand)
            .children(groups)
            .child(div().flex_1())
            .child(
                div()
                    .flex_none()
                    .pt(rems(0.85))
                    .border_t_1()
                    .border_color(p.line)
                    .child(self.entry(Page::Settings, cx)),
            );
        self.layer.set(Layer::Page);
        side
    }

    fn page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        match self.page {
            Page::Settings => return self.settings_home(cx),
            Page::Section(s) => return self.settings_section(s, cx),
            // Repositories and files can be registered and read before the first scan.
            Page::Repositories => return self.repositories_page(cx),
            Page::Files => return self.files_page(cx),
            _ if self.data.is_none() => return self.nothing_yet(cx),
            _ => {}
        }
        match self.page {
            Page::Overview => self.overview(cx),
            Page::Inventory => self.inventory(cx),
            Page::Changes => self.changes(cx),
            Page::Updates => self.updates_page(cx),
            Page::Actions => self.actions_page(cx),
            Page::Policies => self.policies_page(cx),
            Page::Performance => self.performance_page(cx),
            Page::Health | Page::Repositories | Page::Files | Page::Settings | Page::Section(_) => {
                self.health(cx)
            }
        }
    }

    /// The last thing steward has to say, over the bottom of the window.
    fn status_line(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let p = *cx.global::<Palette>();
        let s = self.status.as_ref()?;
        let button = |id: &'static str, label: &'static str, msg: Msg| {
            self.control(id, Role::Button, label, msg, cx)
                .flex_none()
                .px(rems(0.5))
                .py(rems(0.2))
                .text_color(p.canvas)
                .font_weight(theme::SEMIBOLD)
                .underline()
                .hover(|s| s.opacity(0.8))
        };
        let undo = s
            .undo
            .clone()
            .map(|msg| button("undo", "Undo", msg).child("Undo"));
        let line =
            div()
                .id("status")
                .role(Role::Status)
                .aria_label(SharedString::from(s.text.clone()))
                .absolute()
                .right(rems(1.))
                .bottom(rems(1.))
                .max_w(rems(40.))
                .flex()
                .items_center()
                .gap(rems(0.6))
                .pl(rems(1.))
                .pr(rems(0.6))
                .py(rems(0.6))
                .rounded(p.r)
                .bg(p.ink)
                .text_color(p.canvas)
                .text_size(theme::CONTROL)
                .shadow(p.raised())
                .occlude()
                .child(div().flex_1().min_w_0().child(s.text.clone()))
                .children(undo)
                .child(
                    button("dismiss-status", "Dismiss message", Msg::DismissStatus)
                        .child(icon_sized(Icon::Close, p.canvas, 0.9)),
                );
        Some(
            deferred(div().absolute().inset_0().size_full().child(line))
                .with_priority(3)
                .into_any_element(),
        )
    }

    /// What is wrong with the settings file or the last thing that failed.
    fn problems(&self, cx: &Context<Self>) -> Vec<Div> {
        let p = *cx.global::<Palette>();
        let line = |text: String| {
            ui::banner(p.danger, p)
                .child(icon(Icon::Alert, p.danger))
                .child(div().flex_1().min_w_0().child(text))
        };
        let settings = self.settings_error.as_ref().map(|e| {
            line(format!(
                "The settings file is invalid, so defaults are in use and changes are not \
                 saved: {e}"
            ))
        });
        let error = self.error.clone().map(|e| {
            line(e).child(self.button(
                "dismiss-error",
                "Dismiss error",
                "Dismiss",
                Msg::DismissError,
                cx,
            ))
        });
        settings.into_iter().chain(error).collect()
    }
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *cx.global::<Palette>();
        // Larger text leaves less room, so the layout steps follow the width in lines of text.
        let wide = f32::from(window.viewport_size().width);
        let rem = f32::from(window.rem_size());
        let width = wide / rem * 15.;
        self.compact = width <= 1000.;
        self.narrow = width <= 820.;
        self.short = f32::from(window.viewport_size().height) / rem * 15. <= 700.;
        self.focused = window.focused(cx);
        self.revealing = std::mem::take(&mut self.reveal);
        for a in self.art.get_mut() {
            a.shown = false;
        }
        let side = |share: f32, most: f32| {
            if self.narrow {
                rem * 1.2
            } else {
                (wide * share).clamp(rem * 1.1, rem * most)
            }
        };
        let (header_side, side) = (px(side(0.03, 3.)), px(side(0.035, 3.75)));

        self.layer.set(Layer::Page);
        let sidebar = (!self.narrow).then(|| self.sidebar(cx));
        let header = self.header(header_side, cx);
        let problems = self.problems(cx);
        // The inventory, a repository's packages and the lines of a file scroll inside their own list, which
        // draws only the rows in view.
        let fixed = self.page == Page::Inventory && self.data.is_some()
            || (self.shows_packages() || self.shows_lines()) && !self.short;
        let page = self.page(cx);
        let column = div()
            .flex()
            .flex_col()
            .w_full()
            .max_w(rems(78.))
            .mx_auto()
            .px(side);
        let main = div().relative().flex_1().min_h_0().w_full();
        let main = if fixed {
            main.child(column.h_full().pb(rems(1.2)).child(page))
        } else {
            main.child(
                div()
                    .id("page")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.page_scroll)
                    .child(column.pb(rems(2.5)).child(page)),
            )
            .child(self.scroll_mark("page-mark", &self.page_scroll, cx))
        };
        self.layer.set(Layer::Dialog);
        let dialog = self.open_dialog(cx);
        // A drag through the colors draws the lookout many times; only what shows is kept.
        for old in self.art.get_mut().extract_if(.., |a| !a.shown) {
            cx.drop_image(old.image, Some(window));
        }
        self.layer.set(Layer::Page);
        let family = theme::interface_font(&self.settings.appearance, cx);
        div()
            .id("root")
            .key_context("Root")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Tab, window, cx| this.focus_step(true, window, cx)))
            .on_action(
                cx.listener(|this, _: &TabPrev, window, cx| this.focus_step(false, window, cx)),
            )
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                if !this.dialog_open() {
                    this.close_menu(false, window, cx);
                    let focus = this.search.read(cx).focus.clone();
                    window.focus(&focus, cx);
                    this.search.update(cx, |s, cx| s.select_all(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &ClearSearch, window, cx| this.escape(window, cx)))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, _| {
                this.scroll_key(&e.keystroke.key, window);
            }))
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, window, _| {
                if e.pressed_button == Some(MouseButton::Left) {
                    this.drag_scroll(e.position.y, window);
                } else {
                    this.scroll_drag = None;
                    this.editor.dragging = None;
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.scroll_drag = None;
                    this.editor.dragging = None;
                    this.menu_shut = None;
                }),
            )
            .relative()
            .size_full()
            .flex()
            .bg(p.canvas)
            .text_color(p.ink)
            .font_family(family)
            .text_size(theme::BODY)
            .line_height(relative(1.45))
            .children(sidebar)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(header)
                    .children((!problems.is_empty()).then(|| {
                        // Outside what scrolls: a failure shows wherever the page is.
                        div()
                            .flex_none()
                            .w_full()
                            .max_w(rems(78.))
                            .mx_auto()
                            .px(side)
                            .pb(rems(0.8))
                            .children(problems)
                    }))
                    .child(main),
            )
            .children(dialog)
            .children(self.status_line(cx))
    }
}
