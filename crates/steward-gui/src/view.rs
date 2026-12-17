//! The window: top bar, sidebar and pages. Every user action goes through [`Root::handle`];
//! what the pages show comes from `model`. Store reads and writes run on GPUI's background
//! executor and scans on their own thread, so the UI thread never waits for IO, except for
//! saving the small settings file.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context as _, anyhow};
use gpui::{
    AccessibleAction, AnyElement, App, Context, Div, ElementId, FocusHandle, FontWeight, Global,
    PromptLevel, Rgba, Role, SharedString, Stateful, Subscription, Toggled,
    UniformListScrollHandle, Window, WindowAppearance, actions, div, prelude::*, px, relative, rgb,
    uniform_list,
};
use steward_app::settings::{HISTORY_RANGE, OpenOn, Settings, Stopped, Theme};
use steward_app::{ScanOptions, ScanResult};
use steward_core::text::now_ms;
use steward_core::{ComponentKind, EnvKind, Finding, Severity};

use crate::input::{Changed, TextInput};
use crate::model::{self, Column, Data, EnvData, Page, Selection, Sort};

actions!(steward, [Tab, TabPrev, FocusSearch, ClearSearch]);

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
    history: gpui::Entity<TextInput>,
    history_error: Option<String>,
    scanning: Option<Instant>,
    busy: bool,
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
        let history_text = settings.history.scans_per_environment.to_string();
        let history = cx.new(|cx| {
            TextInput::new(
                "history",
                "History to keep, scans per environment",
                "50",
                history_text,
                cx,
            )
        });
        let subscriptions = vec![
            cx.subscribe(&search, |this, _, _: &Changed, cx| this.search_changed(cx)),
            cx.subscribe(&history, |this, input, _: &Changed, cx| {
                let text = input.read(cx).text().trim().to_string();
                this.history_changed(&text, cx);
            }),
            cx.observe_window_appearance(window, |this, window, cx| this.apply_theme(window, cx)),
        ];
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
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
            scanning: None,
            busy: false,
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

    /// Reads the store off the UI thread and shows the result.
    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let db = self.db.clone();
        let task = cx
            .background_executor()
            .spawn(async move { model::load(&db) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| this.loaded(result, window, cx))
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
            Msg::Page(p) => self.page = p,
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
        }
        cx.notify();
    }

    fn start_scan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.scanning.is_some() || self.busy {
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
        // Redraw the elapsed time once a second while the scan runs.
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let running = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        this.scanning.is_some()
                    })
                    .unwrap_or(false);
                if !running {
                    break;
                }
            }
        })
        .detach();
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
        if self.scanning.is_some() {
            self.status = Some("Wait for the scan to finish before deleting data.".into());
            return;
        }
        let detail = format!(
            "This deletes the database {} with all scan history, and the settings file {}. \
             It cannot be undone.",
            self.db.display(),
            self.config.display()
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
                .update(cx, |this, _| {
                    let free = this.scanning.is_none() && !this.busy;
                    this.busy = free;
                    free
                })
                .unwrap_or(false);
            if !ok {
                return;
            }
            let task = cx.background_executor().spawn(async move {
                let mut deleted = steward_app::delete_data(&db)?;
                match std::fs::remove_file(&config) {
                    Ok(()) => deleted.push(config),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => {
                        return Err(anyhow!(e).context(format!("deleting {}", config.display())));
                    }
                }
                anyhow::Ok(deleted.len())
            });
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(n) => {
                        this.settings = Settings::default();
                        this.settings_error = None;
                        this.history_error = None;
                        let text = this.settings.history.scans_per_environment.to_string();
                        this.history
                            .update(cx, |h, cx| h.set_text(text, window, cx));
                        this.status = Some(format!(
                            "Deleted all steward data ({}).",
                            model::plural(n, "file or folder", "files or folders")
                        ));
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
                div()
                    .text_xs()
                    .text_color(p.muted)
                    .border_1()
                    .border_color(p.line)
                    .rounded_full()
                    .px_2()
                    .py(px(2.))
                    .child("Online checks: arrive later in Phase 2"),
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
            };
            n.to_string()
        };
        let later = [
            ("Updates and recommendations", "later in Phase 2"),
            ("Development environments", "Phase 4"),
            ("Configuration management", "Phase 4"),
            ("Performance history", "Phase 4"),
            ("Maintenance policies", "Phase 3"),
            ("Activity and audit history", "Phase 3"),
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
        let answers = model::overview(&picked);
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
            .child(cards)
            .child(attention_card)
            .into_any_element()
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
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .w(px(90.))
                            .flex()
                            .px_2()
                            .py_1()
                            .border_1()
                            .border_color(if self.history_error.is_some() {
                                p.danger
                            } else {
                                p.line
                            })
                            .rounded_md()
                            .bg(p.bg)
                            .child(self.history.clone()),
                    )
                    .when_some(self.history_error.clone(), |d, e| {
                        d.child(div().w(px(260.)).text_xs().text_color(p.danger).child(e))
                    })
                    .into_any_element(),
            ));

        let later = |title: &'static str, what: &'static str| {
            section(p, title).opacity(0.6).child(row(
                what,
                "Arrives later in Phase 2.",
                div().into_any_element(),
            ))
        };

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
                    "Scans, history and the settings file ({}). Asks you to confirm first.",
                    self.config.display()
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
                "None. steward sends nothing anywhere.",
                div().into_any_element(),
            ));

        div()
            .flex()
            .flex_col()
            .gap_4()
            .max_w(px(960.))
            .child(appearance)
            .child(scanning)
            .child(later("Online checks", "When to check, sources, cache"))
            .child(later(
                "Update recommendations",
                "Waiting periods, beta and nightly releases",
            ))
            .child(later("Notifications", "System notifications after a check"))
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
