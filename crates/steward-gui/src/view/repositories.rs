//! The Repositories page (ADR-034): the registered repositories, and one of them opened, with its findings,
//! the updates of its packages and the packages themselves. What it shows comes from
//! `model::repositories`; adding and removing a repository stays on the command line.

use gpui::{
    AnyElement, Context, Div, ElementId, Entity, FocusHandle, KeyDownEvent, Role, ScrollStrategy,
    SharedString, Stateful, UniformListScrollHandle, Window, div, prelude::*, px, relative, rems,
    uniform_list,
};
use std::time::Instant;
use steward_app::repos::{self, Repository};
use steward_app::updates::{self, Judged, RepositoryUpdates};
use steward_core::Finding;
use steward_core::repo::Show;
use steward_core::text::now_ms;

use super::pages::severity_tone;
use super::ui::{
    Tone, badge, banner, block, chevron, code, cue, empty, heading2, named, page_title, panel,
    rows, section, small, tabs, unavailable,
};
use super::{CheckState, Dialog, Msg, Root, on_thread};
use crate::assets::{Icon, icon_sized};
use crate::input::TextInput;
use crate::model::repositories::{
    self as shown, Line, Opened, Registered, Row, SHOWS, Trouble, View, Want,
};
use crate::model::{self, Op, Page, Selection};
use crate::theme::{self, Palette};

/// The part of an opened repository that starts hidden.
const NOT_ASKED: &str = "not-asked";

/// The page's own state.
pub(super) struct Repos {
    /// What the page shows, or why it cannot; `None` until it was read once.
    pub data: Option<Result<Registered, Trouble>>,
    /// Only the newest read is shown.
    generation: u64,
    /// The repository that is opened, by name.
    pub open: Option<String>,
    view: View,
    show: Show,
    pub search: Entity<TextInput>,
    lines: Vec<Line>,
    counts: [usize; 4],
    /// The packages' list: one stop of the Tab key, with the arrow keys inside it.
    list_focus: FocusHandle,
    cursor: usize,
    scroll: UniformListScrollHandle,
    /// The repository that is read right now.
    pub reading: Option<(String, Instant)>,
}

impl Repos {
    pub fn new(search: Entity<TextInput>, cx: &mut Context<Root>) -> Self {
        Self {
            data: None,
            generation: 0,
            open: None,
            view: View::Findings,
            show: Show::Direct,
            search,
            lines: Vec::new(),
            counts: [0; 4],
            list_focus: cx.focus_handle().tab_stop(true),
            cursor: 0,
            scroll: UniformListScrollHandle::new(),
            reading: None,
        }
    }

    pub fn registered(&self) -> Option<&Registered> {
        self.data.as_ref()?.as_ref().ok()
    }

    /// Whether `sel` shows the repository that is opened, if one is.
    pub fn open_shows(&self, sel: &Selection) -> bool {
        self.row().is_none_or(|r| r.shown(sel))
    }

    fn row(&self) -> Option<&Row> {
        self.registered()?.find(self.open.as_deref()?)
    }

    /// Who asks for the package of an update of the opened repository.
    pub fn asked_for_by(&self, j: &Judged) -> Vec<String> {
        let updates = self.opened().and_then(|o| o.updates.as_ref().ok());
        updates.map_or(Vec::new(), |u| shown::asked_for_by(u, j))
    }

    /// The packages of the opened repository, once they were read.
    fn opened(&self) -> Option<&Opened> {
        let (r, o) = (self.row()?, self.registered()?.opened.as_ref()?);
        let same = r.entry.path == o.read.path && r.entry.environment == o.read.environment;
        same.then_some(o)
    }
}

impl Root {
    /// Reads what the page shows off the UI thread: the findings of every repository, and with the page
    /// open its updates and the packages of the one that is opened.
    pub(super) fn reload_repositories(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A reader holding the database open could make a deletion fail; it reads again when it ends.
        if self.busy {
            return;
        }
        self.repos.generation += 1;
        let generation = self.repos.generation;
        let (db, config) = (self.db.clone(), self.config.clone());
        let here = self.page == Page::Repositories;
        let want = Want {
            updates: here,
            opened: self.repos.open.clone().filter(|_| here),
        };
        let opts = steward_app::check::CheckOptions::from_settings(&self.settings, false);
        let periods = self.settings.updates;
        let task = cx
            .background_executor()
            .spawn(async move { shown::load(&db, &config, &want, &opts, &periods, now_ms()) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.repos.generation == generation {
                    this.repos.data = Some(result);
                    // The file no longer has it: back to the list.
                    if this.repos.open.is_some() && this.repos.row().is_none() {
                        this.repos.open = None;
                    }
                    this.refresh_packages(cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Opens a repository, or with `None` goes back to the list.
    pub(super) fn open_repository(
        &mut self,
        name: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.repos.open = name;
        self.repos.view = View::Findings;
        self.repos.show = Show::Direct;
        self.repos
            .search
            .update(cx, |s, cx| s.set_text(String::new(), window, cx));
        if let Some(Ok(r)) = &mut self.repos.data {
            r.opened = None;
        }
        self.page_scroll.set_offset(gpui::point(px(0.), px(0.)));
        self.refresh_packages(cx);
        if self.repos.open.is_some() {
            self.reload_repositories(window, cx);
        }
    }

    /// The page was left, or the environment selector no longer shows what is opened.
    pub(super) fn close_repository(&mut self) {
        self.repos.open = None;
        if let Some(Ok(r)) = &mut self.repos.data {
            r.opened = None;
        }
    }

    pub(super) fn view_repository(&mut self, view: View, show: Option<Show>, cx: &gpui::App) {
        self.repos.view = view;
        if let Some(show) = show {
            self.repos.show = show;
        }
        self.page_scroll.set_offset(gpui::point(px(0.), px(0.)));
        self.refresh_packages(cx);
    }

    /// The packages the filter and the search leave.
    pub(super) fn refresh_packages(&mut self, cx: &gpui::App) {
        let query = self.repos.search.read(cx).text().trim().to_string();
        let show = self.repos.show;
        let (lines, counts) = match self.repos.opened() {
            Some(o) => (
                shown::lines(&o.read.reading, show, &query),
                shown::counts(&o.read.reading, &query),
            ),
            None => Default::default(),
        };
        self.repos.cursor = self.repos.cursor.min(lines.len().saturating_sub(1));
        (self.repos.lines, self.repos.counts) = (lines, counts);
    }

    /// Whether the page is the list of packages, which scrolls by itself.
    pub(super) fn shows_packages(&self) -> bool {
        self.page == Page::Repositories
            && self.repos.view == View::Packages
            && self.repos.opened().is_some()
    }

    /// Marks a finding as expected, as it is shown, or takes the mark back.
    pub(super) fn expect_in_repository(
        &mut self,
        entry: Repository,
        finding: Finding,
        on: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (db, config) = (self.db.clone(), self.config.clone());
        let undo = Msg::ExpectIn {
            entry: entry.clone(),
            finding: finding.clone(),
            on: !on,
        };
        let task = cx
            .background_executor()
            .spawn(async move { shown::set_expected(&db, &config, &entry, &finding, on) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(()) if on => this.say_with("Marked as expected.", Some(undo), cx),
                    Ok(()) => this.say_with("The finding shows again.", Some(undo), cx),
                    Err(e) => this.error = Some(format!("Could not change the mark: {e:#}")),
                }
                this.reload_repositories(window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Read: `steward repo scan` for this one repository, on its own thread. Nothing is stored when
    /// it fails.
    pub(super) fn read_repository(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(why) = model::refused(Op::Read, &self.busy()) {
            self.say(why, cx);
            return;
        }
        self.repos.reading = Some((name.clone(), Instant::now()));
        // What an earlier try said is over.
        let earlier = shown::not_read(&name, "");
        self.error = self.error.take().filter(|e| !e.starts_with(&earlier));
        self.status = None;
        let (db, file) = (self.db.clone(), repos::path(&self.config));
        cx.spawn_in(window, async move |this, cx| {
            let names = [name.clone()];
            let result = on_thread("steward-repository", move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()?;
                rt.block_on(repos::scan(&file, &db, &names))
            })
            .await;
            this.update_in(cx, |this, window, cx| {
                this.repos.reading = None;
                let ended = match &result {
                    Ok(all) => match all.first() {
                        Some((_, outcome)) => shown::read_summary(&name, outcome),
                        None => Err("it is no longer registered".into()),
                    },
                    Err(e) => Err(format!("{e:#}")),
                };
                match ended {
                    Ok(text) => this.report(text, None, cx),
                    // As for a scan: it shows wherever the page is, until it is dismissed.
                    Err(why) => this.error = Some(shown::not_read(&name, &why)),
                }
                this.reload_repositories(window, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        self.redraw_while(window, cx, |this| this.repos.reading.is_some());
    }

    pub(super) fn repositories_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.repos.row().is_some() {
            return self.repository(cx);
        }
        let p = *cx.global::<Palette>();
        let now = now_ms();
        let page = div().pt(rems(2.)).child(page_title(
            Page::Repositories.title(),
            format!(
                "What the folders you registered ask for and depend on. · {}",
                self.selection_name()
            ),
            p,
            cx,
        ));
        let file = repos::path(&self.config).display().to_string();
        let commands = block(p, cx)
            .child(div().child("steward repo add <PATH> --personal"))
            .child(div().child("steward repo add <PATH> --professional"));
        let body = match &self.repos.data {
            None => panel(p).child(empty("Reading the registered repositories…", "", p)),
            Some(Err(trouble)) => {
                let (why, about) = trouble.words();
                return page
                    .child(banner(p.danger, p).child(named(why, about, p)))
                    .into_any_element();
            }
            Some(Ok(r)) if r.list.is_empty() => panel(p).child(
                empty(
                    "No repository is registered",
                    "steward reads only the folders you name, and never looks for repositories. Add one in a \
                     terminal. A professional one is not read unless its entry allows it, and nothing about it \
                     is ever sent.",
                    p,
                )
                .child(commands.w_full()),
            ),
            Some(Ok(r)) => {
                let list = r.pick(&self.selection);
                if list.is_empty() {
                    panel(p).child(empty(
                        "No repository in this environment",
                        "Choose All environments to see every registered one.",
                        p,
                    ))
                } else {
                    rows(p, list.iter().map(|r| self.repository_row(r, now, cx)))
                }
            }
        };
        let empty = self.repos.registered().is_none_or(|r| r.list.is_empty());
        page.child(section(
            heading2("registered", "Registered repositories"),
            None,
            body,
        ))
        .child(
            small(p)
                .pt(rems(0.8))
                .flex()
                .flex_col()
                .gap(rems(0.3))
                .when(!empty, |d| {
                    d.child(
                        "Add one in a terminal with `steward repo add <PATH> --personal` or \
                         `--professional`, and remove one with `steward repo remove <NAME>`.",
                    )
                })
                .child(format!(
                    "They are kept in {file}. This page shows what steward read last: opening it reads no \
                     repository and sends nothing."
                )),
        )
        .into_any_element()
    }

    /// One registered repository; the whole row opens it.
    fn repository_row(&self, r: &Row, now: i64, cx: &Context<Self>) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        let name = &r.entry.name;
        let (asks, status) = r.status();
        let status = match &self.repos.reading {
            Some((reading, _)) if reading == name => "Reading…".into(),
            _ => status,
        };
        let about = r.about(&self.env_label(&r.entry.environment), now);
        let path = div()
            .flex_1()
            .min_w(rems(6.))
            .whitespace_nowrap()
            .overflow_hidden()
            .text_ellipsis_start()
            .font_family(theme::mono(cx))
            .text_size(theme::SMALL)
            .text_color(p.sub)
            .child(r.entry.path.clone());
        let tone = if asks { Tone::Notice } else { Tone::Plain };
        let color = if asks { p.warn } else { p.sub };
        self.row(
            ElementId::Name(format!("repository-{name}").into()),
            format!("Repository {name}"),
            Msg::Repository(Some(name.clone())),
            cx,
        )
        .aria_description(format!("{status}. {about}. {}", r.entry.path))
        .child(badge(Icon::Git, tone, p))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(rems(0.8))
                        .when(self.narrow, |d| d.flex_col().items_start().gap(px(0.)))
                        .child(
                            div()
                                .min_w_0()
                                .max_w(relative(if self.narrow { 1. } else { 0.62 }))
                                .truncate()
                                .font_weight(theme::SEMIBOLD)
                                .child(name.clone()),
                        )
                        .child(path.when(self.narrow, |d| d.w_full())),
                )
                .child(small(p).mt(rems(0.13)).child(about))
                .when(self.narrow, |d| {
                    d.child(small(p).text_color(color).child(status.clone()))
                }),
        )
        .when(!self.narrow, |d| {
            d.child(
                small(p)
                    .flex_none()
                    .max_w(relative(0.34))
                    .text_right()
                    .text_color(color)
                    .when(asks, |d| d.font_weight(theme::SEMIBOLD))
                    .child(status),
            )
        })
        .child(chevron(p))
    }

    /// The repository that is opened.
    fn repository(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let Some(r) = self.repos.row() else {
            return div().into_any_element();
        };
        let now = now_ms();
        let entry = &r.entry;
        let env = self.env_label(&entry.environment);
        let back = self
            .control(
                "repository-back",
                Role::Button,
                "Back to repositories",
                Msg::Repository(None),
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
            .child("Repositories");
        // A name can be 64 letters long and has to wrap, which the titles of the pages never do.
        let title = div()
            .id("heading")
            .role(Role::Heading)
            .aria_level(1)
            .aria_label(entry.name.clone())
            .font_family(theme::title_font(cx))
            .text_size(if entry.name.len() > 24 {
                theme::DIALOG_TITLE
            } else {
                theme::TITLE
            })
            .line_height(relative(1.14))
            .child(entry.name.clone());
        let packages = self.shows_packages();
        let mut head = div()
            .flex_1()
            .min_w(rems(16.))
            .flex()
            .flex_col()
            .gap(rems(0.45))
            .child(title)
            .child(
                div()
                    .text_size(theme::LEAD)
                    .text_color(p.sub)
                    .child(format!("{} · {env}", model::capitalized(&entry.about()))),
            );
        if !packages {
            head = head
                .child(code(entry.path.clone(), cx).text_color(p.sub))
                .children(r.times(&env, now).map(|t| small(p).child(t)));
        }
        let mut page = div()
            .flex()
            .flex_col()
            .pt(rems(1.4))
            .child(div().flex().child(back))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_end()
                    .justify_between()
                    .gap(rems(1.))
                    .pt(rems(0.6))
                    .child(head)
                    .children(self.read_button(r, cx)),
            );
        if let Some((title, why)) = r.nothing() {
            return page
                .child(panel(p).mt(rems(1.4)).child(empty(title, why, p)))
                .into_any_element();
        }
        let views = View::ALL.into_iter().fold(tabs(p), |d, v| {
            let n = match v {
                View::Findings => r.health().map_or(0, |h| h.findings.len()),
                View::Updates => self.repos.opened().map_or(0, |o| match &o.updates {
                    Ok(u) => model::actionable(&u.items.iter().collect::<Vec<_>>()),
                    Err(_) => 0,
                }),
                View::Packages => self.repos.opened().map_or(0, |o| {
                    o.read
                        .reading
                        .projects
                        .iter()
                        .map(|p| p.packages.len())
                        .sum()
                }),
            };
            let label = if n > 0 {
                format!("{}  {n}", v.name())
            } else {
                v.name().to_string()
            };
            d.child(self.radio(
                ElementId::Name(format!("repository-{}", v.name()).into()),
                format!("Show {}", v.name()),
                label,
                self.repos.view == v,
                Msg::RepositoryView(v, None),
                cx,
            ))
        });
        page = page.child(div().flex().pt(rems(1.1)).child(views));
        let Some(o) = self.repos.opened() else {
            return page
                .child(small(p).pt(rems(1.)).child("Reading what is stored…"))
                .into_any_element();
        };
        match self.repos.view {
            View::Findings => page.child(self.repository_findings(r, o, cx)),
            View::Updates => page.child(self.repository_updates(&entry.name, o, now, cx)),
            View::Packages => page
                .flex_1()
                .min_h_0()
                .gap(rems(0.2))
                .child(self.repository_packages(o, cx)),
        }
        .into_any_element()
    }

    /// Read, for a repository steward may read.
    fn read_button(&self, r: &Row, cx: &Context<Self>) -> Option<Stateful<Div>> {
        if !r.entry.readable() {
            return None;
        }
        let name = &r.entry.name;
        let msg = Msg::Read(name.clone());
        if let Some((_, started)) = self.repos.reading.as_ref().filter(|(n, _)| n == name) {
            let label = format!("Reading… {} s", started.elapsed().as_secs());
            let button = self.button("read", format!("Reading {name}"), label, msg, cx);
            return Some(unavailable(button, Some("It is being read")));
        }
        let refused = model::refused(Op::Read, &self.busy());
        let button = if r.health().is_some() {
            self.button("read", format!("Read {name} again"), "Read again", msg, cx)
        } else {
            self.primary("read", format!("Read {name}"), "Read", msg, cx)
        };
        Some(unavailable(button, refused))
    }

    fn repository_findings(&self, r: &Row, o: &Opened, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let Some(h) = r.health() else {
            return div();
        };
        let name = &r.entry.name;
        let env = self.env_label(&r.entry.environment);
        let findings = shown::by_severity(h).into_iter().map(|f| {
            let mark = self.button(
                ElementId::Name(format!("expect-{}", f.id).into()),
                format!("Mark {} as expected ({name})", f.id),
                "Mark as expected",
                Msg::ExpectIn {
                    entry: r.entry.clone(),
                    finding: f.clone(),
                    on: true,
                },
                cx,
            );
            let about = format!("{} · {}", model::severity_label(f.severity), f.id);
            panel(p)
                .mb(rems(0.7))
                .child(
                    self.space_row(div(), p)
                        .flex_wrap()
                        .child(badge(Icon::Info, severity_tone(f.severity), p))
                        .child(named(f.summary.clone(), about, p).min_w(rems(13.)))
                        .child(mark),
                )
                .child(
                    div()
                        .px(rems(if self.compact { 0.92 } else { 1.25 }))
                        .pb(rems(1.1))
                        .child(self.exact_lines(&f.items, cx)),
                )
        });
        let findings: Vec<Div> = findings.collect();
        let open = if findings.is_empty() {
            let (title, why) = shown::no_findings(h);
            div().child(panel(p).child(empty(title, why, p)))
        } else {
            div().children(findings)
        };
        let mut out = div().child(section(
            heading2("repository-findings", "Findings"),
            None,
            open,
        ));
        if !h.expected.is_empty() {
            let list = h.expected.iter().map(|f| {
                let back = self.button(
                    ElementId::Name(format!("unexpect-{}", f.id).into()),
                    format!("Unmark {} ({name})", f.id),
                    "Show it again",
                    Msg::ExpectIn {
                        entry: r.entry.clone(),
                        finding: f.clone(),
                        on: false,
                    },
                    cx,
                );
                self.space_row(div(), p)
                    .flex_wrap()
                    .child(badge(Icon::Ok, Tone::Plain, p))
                    .child(
                        named(
                            f.summary.clone(),
                            format!("Marked as expected · {}", f.id),
                            p,
                        )
                        .min_w(rems(13.)),
                    )
                    .child(back)
            });
            out = out.child(section(
                heading2("repository-expected", "Expected"),
                None,
                rows(p, list),
            ));
        }
        let unknown = h.not_known_by_reason();
        if !unknown.is_empty() {
            let list = unknown.into_iter().map(|(why, about)| {
                self.space_row(div(), p).items_start().child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(r.reason(why, &env))
                        .when(!about.is_empty(), |d| {
                            d.child(div().mt(rems(0.4)).child(self.exact_lines(&about, cx)))
                        }),
                )
            });
            out = out.child(section(
                heading2("repository-unknown", "Not known"),
                None,
                rows(p, list),
            ));
        }
        if !h.others.is_empty() || !h.several_versions.is_empty() {
            let others = h.others.iter().map(|d| {
                self.space_row(div(), p).child(named(
                    d.text(),
                    "Other repositories of this environment pin another version",
                    p,
                ))
            });
            let several = (!h.several_versions.is_empty()).then(|| {
                let text: Vec<String> = h.several_versions.iter().map(|s| s.text()).collect();
                self.space_row(div(), p)
                    .flex_wrap()
                    .child(
                        named(
                            "Packages in several versions",
                            format!("{}. Often necessary.", text.join(", ")),
                            p,
                        )
                        .min_w(rems(13.)),
                    )
                    .child(self.link(
                        "several-versions",
                        "Show packages in several versions",
                        "Show them",
                        Msg::RepositoryView(View::Packages, Some(Show::Several)),
                        cx,
                    ))
            });
            out = out.child(section(
                heading2("repository-information", "For information"),
                None,
                rows(p, others.chain(several)),
            ));
        }
        let demands = shown::demands(h);
        if !demands.is_empty() {
            let lines: Vec<String> = demands
                .into_iter()
                .map(|(what, places)| format!("{what} ({places})"))
                .collect();
            out = out.child(section(
                heading2("repository-demands", "What it asks for"),
                None,
                self.exact_lines(&lines, cx),
            ));
        }
        let left_out = &o.read.reading.left_out;
        if !left_out.is_empty() {
            let lines: Vec<String> = left_out
                .iter()
                .map(|l| format!("{}: {}", l.file, l.why))
                .collect();
            out = out.child(section(
                heading2("repository-left-out", "Not read"),
                Some(
                    small(p)
                        .child(model::plural(
                            lines.len(),
                            "file or folder",
                            "files or folders",
                        ))
                        .into_any_element(),
                ),
                self.exact_lines(&lines, cx),
            ));
        }
        out.child(small(p).pt(rems(0.8)).child(
            "This compares the last reading with the last scan of its environment. steward starts nothing for it \
             and does not see what an override, a shell's setup or a version manager does in the folder.",
        ))
    }

    /// Lines to be read exactly, as many as one page can hold.
    fn exact_lines(&self, lines: &[String], cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let (first, more) = shown::first_lines(lines);
        block(p, cx)
            .flex()
            .flex_col()
            .gap(rems(0.25))
            .children(first.iter().map(|l| div().min_w_0().child(l.clone())))
            .children(more.map(|m| div().text_color(p.sub).child(m)))
    }

    fn repository_updates(&self, name: &str, o: &Opened, now: i64, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let out = div().child(self.repository_check(name, o, now, cx));
        let u = match &o.updates {
            Ok(u) => u,
            Err(why) => {
                return out.child(banner(p.danger, p).child(format!(
                    "The updates could not be judged from the stored answers: {why}"
                )));
            }
        };
        let changes_nothing = small(p)
            .pt(rems(0.8))
            .child("steward changes nothing in a repository and never updates its packages.");
        if shown::checkable(o).is_err() {
            return out.child(changes_nothing);
        }
        let items: Vec<&Judged> = u.items.iter().collect();
        let groups = model::label_groups(&items);
        let names: Vec<String> = groups
            .iter()
            .flat_map(|(_, rows)| rows)
            .map(|r| model::update_control_name(r.item))
            .collect();
        let shown_update = self.shown_update(&names);
        let read_ms = o.read.read_at_ms;
        let mut out = out;
        for (i, (label, list)) in groups.iter().enumerate() {
            let mut body = panel(p);
            for (n, row) in list.iter().enumerate() {
                body = body.child(self.update_group(
                    Some(*label),
                    row,
                    shown_update,
                    n == 0,
                    (&u.evidence, read_ms),
                    cx,
                ));
            }
            let count = small(p).child(model::plural(list.len(), "update", "updates"));
            out = out.child(section(
                heading2(("label", i), label.text()),
                Some(count.into_any_element()),
                body,
            ));
        }
        out.children(self.repository_rest(&items, u, cx))
            .child(self.repository_not_asked(u, cx))
            .child(self.legend(cx))
            .child(changes_nothing)
    }

    /// What the answers are from, and the online check of this one repository.
    fn repository_check(&self, name: &str, o: &Opened, now: i64, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let allowed = shown::checkable(o);
        let (title, about) = match (&o.updates, allowed) {
            (Ok(_), Err(why)) => (
                "Nothing about it is ever sent".to_string(),
                format!("{}.", model::capitalized(why)),
            ),
            (Ok(u), Ok(())) => (shown::answers(u, now), shown::asked_about(u, now)),
            (Err(_), _) => ("Not judged".to_string(), String::new()),
        };
        let row = self
            .space_row(div(), p)
            .flex_wrap()
            .child(badge(Icon::Cloud, Tone::Plain, p));
        let row = match &self.check {
            CheckState::Running {
                started,
                stop,
                repository: Some(of),
            } if of == name => {
                let title = if stop.load(std::sync::atomic::Ordering::SeqCst) {
                    "Stopping: waiting for requests already sent".to_string()
                } else {
                    format!("Checking… {} s", started.elapsed().as_secs())
                };
                row.child(named(title, about, p).min_w(rems(16.)))
                    .child(self.button(
                        "stop-check",
                        "Stop check",
                        "Stop check",
                        Msg::StopCheck,
                        cx,
                    ))
            }
            check => {
                let running = matches!(check, CheckState::Running { .. });
                let why = running
                    .then_some("Wait for the online check that runs.")
                    .or_else(|| model::refused(Op::Check, &self.busy()));
                let button = (o.updates.is_ok() && allowed.is_ok()).then(|| {
                    let check = self.primary(
                        "check-repository",
                        format!("Check {name} online"),
                        "Check online…",
                        Msg::CheckRepository(name.to_string()),
                        cx,
                    );
                    unavailable(check, why)
                });
                row.child(named(title, about, p).min_w(rems(16.)))
                    .children(button)
            }
        };
        let note = allowed.is_ok().then(|| {
            small(p).pt(rems(0.6)).child(
                "Labels come from the last reading and the answers of the last 7 days. Check online shows \
                 everything it would send about this repository; nothing is sent before you press Send this \
                 list. Check online on Updates never asks about a repository.",
            )
        });
        section(
            heading2("repository-check", "Online check"),
            None,
            panel(p).child(row),
        )
        .children(note)
    }

    /// What `steward updates --repo` says besides the labelled updates.
    fn repository_rest(
        &self,
        items: &[&Judged],
        u: &RepositoryUpdates,
        cx: &Context<Self>,
    ) -> Vec<Div> {
        let p = *cx.global::<Palette>();
        let rest = updates::rest(items);
        let mut out = Vec::new();
        let line = |title: String, lines: Vec<String>| {
            self.space_row(div(), p).items_start().child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().font_weight(theme::SEMIBOLD).child(title))
                    .children(lines.into_iter().map(|l| small(p).child(l))),
            )
        };
        if !rest.advised.is_empty() {
            let list = updates::same_update(&rest.advised);
            let list = list.into_iter().map(|(j, n)| {
                let why = j.report.installed_withdrawn.clone().unwrap_or_default();
                line(model::update_title(j, n), vec![why])
            });
            out.push(section(
                heading2(
                    "advised-against",
                    "Locked versions their source advises against",
                ),
                None,
                rows(p, list),
            ));
        }
        for (id, title, all) in [
            (
                "covered",
                "Locked versions with listed advisories",
                &rest.covered,
            ),
            (
                "covered-indirect",
                "Advisories on packages only other packages need",
                &rest.indirect.covered,
            ),
        ] {
            if all.is_empty() {
                continue;
            }
            let list = shown::advisories(all, u);
            out.push(section(
                heading2(id, title),
                None,
                rows(p, list.into_iter().map(|(title, lines)| line(title, lines))),
            ));
        }
        let lines = shown::rest_lines(&rest);
        if !lines.is_empty() {
            let lines = lines.into_iter().map(|l| div().child(l));
            out.push(section(
                heading2("no-update", "Without a label"),
                None,
                panel(p)
                    .p(rems(1.25))
                    .flex()
                    .flex_col()
                    .gap(rems(0.4))
                    .children(lines),
            ));
        }
        out
    }

    /// The packages that stay on this computer, each with why.
    fn repository_not_asked(&self, u: &RepositoryUpdates, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let not_sent = shown::chosen(u).map_or(&[][..], |c| &c.not_sent);
        let n: usize = not_sent.iter().map(|n| n.names.len()).sum();
        if n == 0 {
            return div();
        }
        let out = div().mt(rems(1.2)).child(self.fold(
            NOT_ASKED,
            format!("What no source is asked about ({n})"),
            cx,
        ));
        if !self.unfolded.contains(NOT_ASKED) {
            return out;
        }
        let list = not_sent.iter().map(|n| {
            self.space_row(div(), p).items_start().child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(format!("{} {}", n.names.len(), n.reason))
                    .child(code(n.names.join(", "), cx).mt(rems(0.3)).text_color(p.sub)),
            )
        });
        out.child(rows(p, list).mt(rems(0.6)))
    }

    fn repository_packages(&self, o: &Opened, cx: &mut Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let mut filters = tabs(p);
        for ((show, name), n) in SHOWS.into_iter().zip(self.repos.counts) {
            filters = filters.child(self.radio(
                ElementId::Name(format!("packages-{name}").into()),
                format!("Packages {name}"),
                format!("{name}  {n}"),
                self.repos.show == show,
                Msg::RepositoryView(View::Packages, Some(show)),
                cx,
            ));
        }
        let height = p.pad * 2.
            + rems(1.45 + 0.13 + 0.89 * 1.5)
                .to_pixels(px(f32::from(self.settings.appearance.text_size)))
            + px(1.);
        let list = uniform_list(
            "packages",
            self.repos.lines.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range
                    .filter_map(|ix| this.package_row(ix, height, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .flex_1()
        .track_scroll(&self.repos.scroll);
        let focused = self.focused.as_ref() == Some(&self.repos.list_focus);
        let body = panel(p)
            .id("package-list")
            .role(Role::List)
            .aria_label("Projects and packages")
            .aria_description("Up and Down move through the list, Enter opens an item")
            .track_focus(&self.repos.list_focus)
            .map(|d| match self.short {
                // The page scrolls, and the list keeps room for a few rows.
                true => d.flex_none().h(rems(26.)),
                false => d.flex_1().min_h_0(),
            })
            .overflow_hidden()
            .when(self.revealing && focused, |d| d.child(self.revealer()))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                this.package_key(e, window, cx);
            }));
        let bar = self.repos.scroll.0.borrow().base_handle.clone();
        let body = if self.repos.lines.is_empty() {
            let why = if o.read.reading.projects.is_empty() {
                "steward found no project in it whose files it reads."
            } else {
                "Try another name."
            };
            body.child(empty("No package to show", why, p))
        } else {
            body.relative()
                .child(list)
                .child(self.scroll_mark("packages-mark", &bar, cx))
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap(rems(0.8))
            .pt(rems(0.8))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(rems(0.8))
                    .child(filters)
                    .child(self.field(&self.repos.search, None, 17., cx)),
            )
            .child(body)
    }

    /// The dialog a line of the list opens.
    fn package_dialog(&self, ix: usize) -> Option<Dialog> {
        let o = self.repos.opened()?;
        let &(n, i) = self.repos.lines.get(ix)?;
        let project = o.read.reading.projects.get(n)?;
        Some(match i {
            None => Dialog::Known {
                title: shown::folder(&project.dir).to_string(),
                facts: shown::project_facts(project),
            },
            Some(i) => {
                let package = project.packages.get(i)?;
                Dialog::Known {
                    title: package.name.clone(),
                    facts: shown::package_facts(o, project, package),
                }
            }
        })
    }

    fn package_row(
        &self,
        ix: usize,
        height: gpui::Pixels,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let p = *cx.global::<Palette>();
        let o = self.repos.opened()?;
        let &(n, i) = self.repos.lines.get(ix)?;
        let project = o.read.reading.projects.get(n)?;
        let (name, about, version) = match i {
            None => (
                shown::folder(&project.dir).to_string(),
                shown::project_about(project),
                None,
            ),
            Some(i) => {
                let package = project.packages.get(i)?;
                let about = package
                    .about(project.manager, &o.read.reading.own_scopes)
                    .join("; ");
                let version = shown::version(package).to_string();
                (package.name.clone(), about, Some(version))
            }
        };
        let here = ix == self.repos.cursor && self.focused.as_ref() == Some(&self.repos.list_focus);
        // Two projects can have the same package.
        let place = shown::folder(&project.dir);
        let said = match &version {
            Some(v) => format!("{name} {v}, {about}, in {place}"),
            None => format!("Project {name}, {about}"),
        };
        let row = div()
            .id(("package", ix))
            .role(Role::ListItem)
            .aria_label(said)
            .aria_position_in_set(ix + 1)
            .aria_size_of_set(self.repos.lines.len())
            .cursor_pointer()
            .when(i.is_none(), |d| d.bg(p.rail))
            .hover(move |s| s.bg(p.hover))
            .active(move |s| s.bg(p.pressed))
            .when(here, |d| d.aria_active_descendant().shadow(p.ring_inside()))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.repos.cursor = ix;
                if let Some(d) = this.package_dialog(ix) {
                    this.handle(Msg::Open(d), window, cx);
                }
            }));
        Some(
            self.space_row(row, p)
                .py(px(0.))
                .h(height)
                .overflow_hidden()
                .border_b_1()
                .border_color(p.line)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .when(i.is_some(), |d| d.pl(rems(0.9)))
                        .child(div().truncate().font_weight(theme::SEMIBOLD).child(name))
                        .child(small(p).mt(rems(0.13)).truncate().child(about)),
                )
                .children(version.map(|v| code(v, cx).flex_none().max_w(relative(0.42)).truncate()))
                .child(chevron(p)),
        )
    }

    /// The arrow keys in the packages' list.
    fn package_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = e.keystroke.key.as_str();
        if matches!(key, "enter" | "space") {
            if let Some(d) = self.package_dialog(self.repos.cursor) {
                cx.stop_propagation();
                self.handle(Msg::Open(d), window, cx);
            }
            return;
        }
        let last = self.repos.lines.len().saturating_sub(1);
        let Some(to) = super::pages::list_step(key, self.repos.cursor, last) else {
            return;
        };
        cx.stop_propagation();
        self.repos.cursor = to;
        self.repos
            .scroll
            .scroll_to_item(to, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// The Overview's row when a repository has a finding.
    pub(super) fn repositories_attention(&self, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let p = *cx.global::<Palette>();
        let text = self.repos.registered()?.attention(&self.selection)?;
        Some(
            self.row(
                "repositories-attention",
                format!("Repositories: {text}"),
                Msg::Page(Page::Repositories),
                cx,
            )
            .child(badge(Icon::Git, Tone::Notice, p))
            .child(named(
                "Repositories to look at",
                SharedString::from(text),
                p,
            ))
            .child(cue("Open repositories", p)),
        )
    }
}
