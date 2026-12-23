//! The settings: the landing page and its sections. The Appearance section is in `editor`.

use gpui::{AnyElement, Context, Div, ElementId, Role, SharedString, div, img, prelude::*, rems};
use steward_app::settings::{OpenOn, Stopped, WslScan};
use steward_core::EnvKind;
use steward_online::Source;

use super::ui::{
    Choice, detail, heading2, heading3, icon_box, named, over, page_title, panel, rows, section,
    small, unavailable,
};
use super::{Msg, Root, SelfUpdate};
use crate::assets::{Icon, icon_sized};
use crate::model::{self, Op, Page, Section};
use crate::theme::{self, Palette};

fn section_icon(s: Section) -> Icon {
    match s {
        Section::General => Icon::Settings,
        Section::Appearance => Icon::Appearance,
        Section::Scanning => Icon::Scan,
        Section::Online => Icon::Cloud,
        Section::Notifications => Icon::Bell,
        Section::Rules => Icon::Policies,
        Section::Privacy => Icon::Database,
        Section::About => Icon::Info,
    }
}

/// Position of `value` in the options of a select.
fn position<T: PartialEq>(options: &[(T, &str)], value: &T) -> usize {
    options
        .iter()
        .position(|(v, _)| v == value)
        .unwrap_or_default()
}

impl Root {
    pub(super) fn settings_home(&self, cx: &Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let entry = |s: &Section| {
            self.control(
                ElementId::Name(format!("settings-{}", s.title()).into()),
                Role::Button,
                format!("Settings, {}", s.title()),
                Msg::Page(Page::Section(*s)),
                cx,
            )
            .rounded_none()
            .flex()
            .items_center()
            .min_w_0()
            .gap(rems(1.))
            .px(rems(0.35))
            .py(rems(1.22))
            .hover(move |s| s.bg(p.hover))
            .child(icon_box(section_icon(*s), p))
            .child(named(
                div().text_size(theme::SUBHEADING).child(s.title()),
                s.hint(),
                p,
            ))
            .child(icon_sized(Icon::Right, p.sub, 1.))
        };
        let groups = Section::GROUPS.iter().map(|(name, list)| {
            let grid = div().grid().grid_cols(2).gap_x(rems(2.25)).children(
                list.iter()
                    .enumerate()
                    .map(|(n, s)| entry(s).when(n > 1, |d| d.border_t_1().border_color(p.line))),
            );
            div()
                .mt(rems(1.65))
                .child(
                    over(name, p)
                        .pb(rems(0.75))
                        .border_b_1()
                        .border_color(p.line),
                )
                .child(grid)
        });
        div()
            .child(self.hero("Settings", "Preferences for this computer".into(), cx))
            .children(groups)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(rems(0.8))
                    .mt(rems(1.35))
                    .pt(rems(1.25))
                    .border_t_1()
                    .border_color(p.line)
                    .child(small(p).child("Changes are saved right away."))
                    .child(
                        self.control(
                            "back-to-overview",
                            Role::Button,
                            "Back to overview",
                            Msg::Page(Page::Overview),
                            cx,
                        )
                        .flex()
                        .items_center()
                        .gap(rems(0.55))
                        .min_h(rems(2.1))
                        .text_size(theme::CONTROL)
                        .font_weight(theme::SEMIBOLD)
                        .text_color(p.accent)
                        .hover(move |s| s.bg(p.hover))
                        .child(icon_sized(Icon::Back, p.accent, 1.))
                        .child("Back to overview"),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn settings_section(&self, s: Section, cx: &Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let all: Vec<Section> = Section::GROUPS
            .iter()
            .flat_map(|(_, list)| list.iter().copied())
            .collect();
        let current = all.iter().position(|x| *x == s).unwrap_or_default();
        let jump = all
            .iter()
            .map(|x| Choice::new(x.title(), Msg::Page(Page::Section(*x))))
            .collect();
        let crumb = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(rems(0.5))
            .pt(rems(1.4))
            .child(
                self.control(
                    "back-to-settings",
                    Role::Button,
                    "Back to settings",
                    Msg::Page(Page::Settings),
                    cx,
                )
                .flex()
                .items_center()
                .gap(rems(0.55))
                .min_h(rems(2.1))
                .ml(rems(-0.35))
                .px(rems(0.35))
                .text_size(theme::CONTROL)
                .font_weight(theme::SEMIBOLD)
                .text_color(p.accent)
                .hover(move |s| s.bg(p.hover))
                .child(icon_sized(Icon::Left, p.accent, 1.))
                .child("Settings"),
            )
            .child(
                self.select("jump", "Settings section", jump, current, cx)
                    .min_w(rems(15.)),
            );
        let about = if s == Section::Appearance {
            "Choose a theme, or make your own copy by changing a color. Changes show and save \
             right away."
        } else {
            s.hint()
        };
        let body = match s {
            Section::General => self.general(cx),
            Section::Appearance => self.appearance(cx),
            Section::Scanning => self.scanning(cx),
            Section::Online => self.online(cx),
            Section::Notifications => self.notifications(cx),
            Section::Rules => self.waiting(cx),
            Section::Privacy => self.privacy(cx),
            Section::About => self.about(cx),
        };
        div()
            .child(crumb)
            .child(page_title(s.title(), about.into(), p, cx).pt(rems(1.)))
            .child(body)
            .into_any_element()
    }

    fn general(&self, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let s = &self.settings;
        let host = if cfg!(windows) {
            "Windows host"
        } else {
            "This computer"
        };
        let opens = [
            (OpenOn::All, "All environments"),
            (OpenOn::Host, host),
            (OpenOn::Last, "Last environment used"),
        ];
        let choices = opens
            .iter()
            .map(|(o, label)| Choice::new(*label, Msg::OpenOn(*o)))
            .collect();
        let theme_name = theme::active(&s.appearance, self.editor.dark)
            .name
            .to_string();
        div()
            .child(section(
                heading2("startup", "When steward opens"),
                None,
                rows(
                    p,
                    [
                        self.setting(
                            "Default environment",
                            "Which inventory shows first.",
                            self.select(
                                "open-on",
                                "Default environment",
                                choices,
                                position(&opens, &s.open_on),
                                cx,
                            ),
                            cx,
                        ),
                        self.setting(
                            "Scan on launch",
                            "Reads local software and disk information without going online. \
                             Off: scans run only when you press Scan now.",
                            self.switch(
                                "scan-on-launch",
                                "Scan on launch",
                                s.scan_on_launch,
                                Msg::ScanOnLaunch,
                                cx,
                            ),
                            cx,
                        ),
                    ],
                ),
            ))
            .child(section(
                heading2("personalization", "Personalization"),
                None,
                rows(
                    p,
                    [self.setting(
                        theme_name,
                        format!("Current theme · {} px text", s.appearance.text_size),
                        self.go(
                            "open-appearance",
                            "Appearance",
                            Msg::Page(Page::Section(Section::Appearance)),
                            cx,
                        ),
                        cx,
                    )],
                ),
            ))
    }

    fn scanning(&self, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let s = &self.settings;
        let scans = [
            (WslScan::None, "None"),
            (WslScan::AllRunning, "All running"),
            (WslScan::Selected, "Selected distributions"),
        ];
        let stopped = [
            (Stopped::Skip, "Skip"),
            (Stopped::Ask, "Ask before starting"),
        ];
        let mut wsl = vec![
            self.setting(
                "Include Linux distributions",
                "steward always scans the Windows host. A scan is offline and read-only.",
                self.select(
                    "wsl-scan",
                    "Include Linux distributions",
                    scans
                        .iter()
                        .map(|(v, label)| Choice::new(*label, Msg::WslScan(*v)))
                        .collect(),
                    position(&scans, &s.wsl.scan),
                    cx,
                ),
                cx,
            ),
        ];
        let distros = self.envs().iter().filter(|e| e.env.kind == EnvKind::Wsl);
        for (n, e) in distros.enumerate() {
            let name = e.env.name.clone();
            let docker = model::known_distros(std::slice::from_ref(e))
                .first()
                .is_some_and(|(_, d)| *d);
            let state = e
                .env
                .attributes
                .get("state")
                .map_or("state unknown".to_string(), |s| s.to_lowercase());
            let about = if docker {
                "Managed by Docker Desktop. Off by default; steward never starts or stops it."
                    .to_string()
            } else {
                format!("WSL distribution, {state}. Scanned with the host when this is on.")
            };
            wsl.push(self.setting(
                name.clone(),
                about,
                self.switch(
                    ElementId::Name(format!("scan-distro-{name}-{n}").into()),
                    format!("Scan {name}"),
                    model::distro_on(&s.wsl, &name, docker),
                    Msg::Distro(name.clone()),
                    cx,
                ),
                cx,
            ));
        }
        wsl.push(
            self.setting(
                "Stopped distributions",
                "steward never shuts WSL down and never starts a distribution on its own. \
                 Asking applies to the selected ones.",
                self.select(
                    "stopped",
                    "Stopped distributions",
                    stopped
                        .iter()
                        .map(|(v, label)| Choice::new(*label, Msg::Stopped(*v)))
                        .collect(),
                    position(&stopped, &s.wsl.stopped),
                    cx,
                ),
                cx,
            ),
        );
        div()
            .child(section(
                heading2("wsl", "Windows Subsystem for Linux"),
                None,
                rows(p, wsl),
            ))
            .child(section(
                heading2("history", "Scan history"),
                None,
                rows(
                    p,
                    [self.setting(
                        "Scans per environment",
                        "Keep 2 to 1,000 scans. The next scan removes older ones. The action \
                         history is kept apart and never shortened.",
                        self.field(&self.history, self.history_error.as_ref(), 6., cx),
                        cx,
                    )],
                ),
            ))
    }

    fn online(&self, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let s = &self.settings;
        let preview = self
            .button("check", "Preview list", "", Msg::Check, cx)
            .child(icon_sized(Icon::Cloud, p.ink, 1.1))
            .child("Preview list");
        let why = model::refused(Op::Check, &self.busy());
        let sources = Source::ALL.into_iter().map(|source| {
            let on = !s.check.disabled_sources.iter().any(|d| d == source.id());
            div()
                .flex()
                .items_center()
                .gap(rems(0.9))
                .py(rems(0.55))
                .child(named(source.title(), source.host(), p))
                .child(self.switch(
                    ElementId::Name(format!("source-{}", source.id()).into()),
                    format!("Ask {}", source.title()),
                    on,
                    Msg::Source(source),
                    cx,
                ))
        });
        let sources = detail()
            .child(div().text_size(theme::LEAD).text_color(p.sub).child(
                "Turn off any source steward should not ask. All are free and need no \
                            account; no user, host or machine identifiers are sent.",
            ))
            .child(
                div()
                    .grid()
                    .grid_cols(if self.narrow { 1 } else { 2 })
                    .gap_x(rems(2.))
                    .children(sources),
            );
        div()
            .child(section(
                heading2("outgoing", "What leaves this computer"),
                None,
                rows(
                    p,
                    [
                        self.setting(
                            "Excluded packages",
                            "Names a check never sends: exact names, or prefixes ending in *. \
                             Separate them with commas.",
                            self.field(&self.exclude, self.exclude_error.as_ref(), 19., cx),
                            cx,
                        ),
                        self.setting(
                            "Review outgoing requests",
                            "steward waits for your confirmation before sending the list.",
                            unavailable(preview, why),
                            cx,
                        ),
                    ],
                ),
            ))
            .child(section(
                heading2("sources", "Allowed sources"),
                None,
                panel(p).child(sources),
            ))
    }

    fn notifications(&self, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let platform = if cfg!(windows) {
            "The first notification registers steward with Windows under \
             HKCU\\Software\\Classes\\AppUserModelId\\steward.gui; Delete all steward data \
             removes it with the default database."
        } else if cfg!(target_os = "macos") {
            "macOS shows steward's notifications only for an app bundle; the result always \
             shows in this window."
        } else {
            "Sent through the desktop's notification service."
        };
        div()
            .child(section(
                heading2("alerts", "Desktop alerts"),
                None,
                rows(
                    p,
                    [self.setting(
                        "Notify after an online check",
                        "At most one grouped alert per check, only when security updates, \
                         migrations or ended release lines need attention.",
                        self.switch(
                            "notifications",
                            "System notifications",
                            self.settings.notifications.enabled,
                            Msg::Notifications,
                            cx,
                        ),
                        cx,
                    )],
                ),
            ))
            .child(
                small(p)
                    .pt(rems(0.8))
                    .flex()
                    .flex_col()
                    .gap(rems(0.3))
                    .child("Opening an alert shows Updates. It never approves an action.")
                    .child(platform),
            )
    }

    fn waiting(&self, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        div()
            .child(section(
                heading2("recommendations", "Update recommendations"),
                None,
                rows(
                    p,
                    [
                        self.setting(
                            "Wait after a release",
                            "Days before steward calls a routine update safe, 0 to 365. Security \
                             updates do not wait.",
                            self.field(&self.wait, self.wait_error.as_ref(), 6., cx),
                            cx,
                        ),
                        self.setting(
                            "Wait for a new runtime line",
                            "Days from the first release of a line such as Node.js 26, 0 to 365.",
                            self.field(&self.line_wait, self.line_wait_error.as_ref(), 6., cx),
                            cx,
                        ),
                    ],
                ),
            ))
            .child(section(
                heading2("approval-rules", "Approval rules"),
                None,
                rows(
                    p,
                    [self.setting(
                        "Policies and standing authorizations",
                        "Which actions the current rules cover. This window only reads them.",
                        self.go(
                            "view-policies",
                            "View policies",
                            Msg::Page(Page::Policies),
                            cx,
                        ),
                        cx,
                    )],
                ),
            ))
    }

    fn privacy(&self, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let size = match &self.data {
            Some(d) => model::mib(d.db_bytes),
            None => "not created yet".into(),
        };
        let registry = if cfg!(windows) {
            ", and with the default database the notification registration in the registry"
        } else {
            ""
        };
        let delete = self
            .button(
                "delete",
                "Delete all steward data",
                "Delete…",
                Msg::Delete,
                cx,
            )
            .border_color(p.danger)
            .text_color(p.danger);
        let delete = unavailable(delete, model::refused(Op::Delete, &self.busy()));
        div()
            .child(section(
                heading2("storage", "Local storage"),
                None,
                rows(
                    p,
                    [
                        self.setting(
                            "Inventory database",
                            format!("{} · {size}", self.db.display()),
                            self.button(
                                "open-folder",
                                "Open folder",
                                "Open folder",
                                Msg::OpenFolder,
                                cx,
                            ),
                            cx,
                        ),
                        self.setting(
                            "Settings file",
                            self.config.display().to_string(),
                            div(),
                            cx,
                        ),
                        self.setting(
                            "Export data",
                            "Every environment, its kept scans, the values of its past scans, its expected \
                             findings, the action history, the readings of repositories and the snapshots of \
                             configuration files as JSON. It has local paths and the text of those \
                             files in it: read it before sharing.",
                            self.button("export", "Export data", "Export…", Msg::Export, cx),
                            cx,
                        ),
                    ],
                ),
            ))
            .child(section(
                heading2("network", "What steward sends"),
                None,
                rows(
                    p,
                    [self.setting(
                        "Telemetry: none",
                        "steward contacts public sources only during an online check you start, \
                         after showing everything it sends, and asks for its own releases when \
                         you press Check for updates or Install; nothing else is sent anywhere.",
                        div(),
                        cx,
                    )],
                ),
            ))
            .child(section(
                heading2("deletion", "Delete local data"),
                None,
                rows(
                    p,
                    [self.setting(
                        "Delete all steward data",
                        format!(
                            "Scans, history, snapshots, stored answers and the settings file with \
                             your custom themes{registry}. Asks you to confirm first."
                        ),
                        delete,
                        cx,
                    )],
                ),
            ))
    }

    fn about(&self, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let checking = matches!(self.self_update, SelfUpdate::Checking);
        let busy = checking || self.updating();
        let check = self.button(
            "check-updates",
            "Check for updates",
            if checking {
                "Checking…"
            } else {
                "Check for updates"
            },
            Msg::CheckForUpdates,
            cx,
        );
        let check = unavailable(
            check,
            busy.then_some("Unavailable while steward checks or installs an update"),
        );
        let identity = div()
            .flex()
            .items_center()
            .gap(rems(1.))
            .p(rems(1.3))
            .child(
                img(self.logo.clone())
                    .flex_none()
                    .size(rems(3.3))
                    .rounded(rems(0.9)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(heading3(
                        "version",
                        format!("steward {}", steward_app::update::INSTALLED),
                    ))
                    .child(small(p).child(model::running_copy(&self.install_kind))),
            );
        let updates = self.setting(
            "Application updates",
            "Check for updates asks github.com, which redirects to \
             release-assets.githubusercontent.com, for one public file about steward's latest \
             release. It sends no name; like every request, its User-Agent names steward's \
             version. Nothing is installed before you press Install, and only a file signed with \
             steward's release key.",
            check,
            cx,
        );
        let mut list = vec![identity, updates];
        if let SelfUpdate::Checked(report) | SelfUpdate::Installing { report, .. } =
            &self.self_update
        {
            let r = model::update_result(report);
            let mut result = detail()
                .child(
                    div()
                        .font_weight(theme::SEMIBOLD)
                        .when(r.failed, |d| d.text_color(p.danger))
                        .child(r.summary),
                )
                .when(!r.notes.is_empty(), |d| {
                    d.child(
                        div()
                            .id("update-notes")
                            .max_h(rems(14.))
                            .overflow_y_scroll()
                            .px(rems(1.))
                            .py(rems(0.75))
                            .rounded(gpui::px(6.))
                            .bg(p.rail)
                            .text_size(theme::SMALL)
                            .child(r.notes.clone()),
                    )
                })
                .when_some(r.note, |d, note| {
                    d.child(div().text_color(p.sub).child(note))
                });
            if let SelfUpdate::Installing { started, .. } = &self.self_update {
                let text = format!(
                    "Downloading, checking and installing… {} s",
                    started.elapsed().as_secs()
                );
                result = result.child(
                    div()
                        .id("update-status")
                        .role(Role::Status)
                        .aria_label(SharedString::from(text.clone()))
                        .text_color(p.sub)
                        .child(text),
                );
                list.push(result);
            } else {
                list.push(result);
                if let Some((name, effect)) = r.install {
                    let install = self.primary(
                        "install-update",
                        name.clone(),
                        name.clone(),
                        Msg::InstallUpdate,
                        cx,
                    );
                    let why = model::refused(Op::Install, &self.busy());
                    list.push(self.setting(name, effect, unavailable(install, why), cx));
                }
            }
        }
        if let Some(e) = &self.update_error {
            list.push(detail().text_color(p.danger).child(e.clone()));
        }
        div()
            .child(section(
                heading2("this-app", "This application"),
                None,
                rows(p, list),
            ))
            .child(section(
                heading2("installed-software", "Installed software"),
                None,
                rows(
                    p,
                    [self.setting(
                        "Package updates",
                        "Recommendations for the software on this computer are on Updates.",
                        self.go("open-updates", "Open Updates", Msg::Page(Page::Updates), cx),
                        cx,
                    )],
                ),
            ))
    }
}
