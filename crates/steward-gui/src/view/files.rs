//! The Config files page (ADR-035): the registered configuration files, and one of them opened, with what
//! changed between two of its snapshots. What it shows comes from `model::files`; adding and removing a file
//! stays on the command line. A registered file is read only by the two buttons.

use std::collections::HashMap;
use std::time::Instant;

use gpui::{
    AnyElement, Context, Div, ElementId, FocusHandle, KeyDownEvent, Role, ScrollStrategy, Stateful,
    UniformListScrollHandle, Window, div, prelude::*, px, relative, rems, uniform_list,
};
use steward_app::files::{self, State};
use steward_app::settings::Settings;
use steward_core::linediff::Kind;
use steward_core::text::now_ms;
use steward_store::StoredSnapshot;

use super::ui::{
    Choice, Tone, badge, banner, block, chevron, code, empty, heading2, named, page_title, panel,
    rows, section, small, tabs, unavailable,
};
use super::{Dialog, Msg, Root, on_thread};
use crate::assets::{Icon, icon_sized};
use crate::model::files::{
    self as shown, Known, Line, LineKind, Part, Registered, Row, Shown, Side, Trouble,
};
use crate::model::{self, Op, Page, Selection};
use crate::theme::{self, Palette};

/// What the two buttons do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Work {
    Compare,
    Snapshot,
}

/// The page's own state.
pub(super) struct Files {
    /// What the page shows, or why it cannot; `None` until it was read once.
    data: Option<Result<Registered, Trouble>>,
    /// Only the newest read is shown.
    generation: u64,
    /// The file that is opened, by name.
    open: Option<String>,
    /// How files were when they were read last, by name. Forgotten when the page is entered.
    looked: HashMap<String, Known>,
    part: Part,
    /// The older and the newer side, when they were chosen.
    sides: (Option<Side>, Option<Side>),
    /// The snapshot whose text is shown, when one was chosen.
    snapshot: Option<i64>,
    lines: Shown,
    /// The lines' list: one stop of the Tab key, with the arrow keys inside it.
    list_focus: FocusHandle,
    cursor: usize,
    scroll: UniformListScrollHandle,
    /// The files that are read right now, what for, and since when.
    pub working: Option<(Vec<String>, Work, Instant)>,
    /// What the last try said went wrong: over with the next one.
    failed: Option<String>,
}

impl Files {
    pub fn new(cx: &mut Context<Root>) -> Self {
        Self {
            data: None,
            generation: 0,
            open: None,
            looked: HashMap::new(),
            part: Part::Changes,
            sides: (None, None),
            snapshot: None,
            lines: Shown::default(),
            list_focus: cx.focus_handle().tab_stop(true),
            cursor: 0,
            scroll: UniformListScrollHandle::new(),
            working: None,
            failed: None,
        }
    }

    fn registered(&self) -> Option<&Registered> {
        self.data.as_ref()?.as_ref().ok()
    }

    fn row(&self) -> Option<&Row> {
        self.registered()?.find(self.open.as_deref()?)
    }

    /// Whether `sel` shows the file that is opened, if one is.
    pub fn open_shows(&self, sel: &Selection) -> bool {
        self.row().is_none_or(|r| r.shown(sel))
    }

    /// How a file was when it was compared, while that is still about what is shown.
    fn looked(&self, r: &Row) -> Option<&Known> {
        self.looked.get(&r.entry.name).filter(|k| k.is_about(r))
    }

    fn snapshots(&self) -> &[StoredSnapshot] {
        let opened = self.registered().and_then(|r| r.opened.as_deref());
        opened.unwrap_or_default()
    }

    /// What can be a side of the comparison.
    fn all_sides(&self) -> Vec<(Side, String)> {
        let looked = self.row().and_then(|r| self.looked(r));
        let read = looked.filter(|k| k.looked.now.is_some()).map(|k| k.at_ms);
        shown::sides(self.snapshots(), read)
    }

    /// The older and the newer side: the chosen ones, or the two newest.
    fn compared(&self) -> Option<(Side, Side)> {
        let sides = self.all_sides();
        let (old, new) = shown::newest(&sides)?;
        let there = |s: &Side| sides.iter().any(|(x, _)| x == s);
        Some((
            self.sides.0.filter(there).unwrap_or(old),
            self.sides.1.filter(there).unwrap_or(new),
        ))
    }

    fn text_of(&self) -> Option<&StoredSnapshot> {
        let all = self.snapshots();
        let chosen = self.snapshot.and_then(|id| all.iter().find(|s| s.id == id));
        chosen.or(all.first())
    }

    /// Works out the lines the opened file shows.
    // ponytail: on the UI thread, at most 0.26 s for two files of 1 MiB (measured); a task of its own if that shows.
    fn refresh(&mut self) {
        let content = |side: Side| match side {
            Side::Snapshot(id) => {
                let s = self.snapshots().iter().find(|s| s.id == id)?;
                Some((&s.format, &s.text))
            }
            Side::File => {
                let known = self.looked(self.row()?)?;
                known
                    .looked
                    .now
                    .as_ref()
                    .map(|(format, text)| (format, text))
            }
        };
        let lines = match self.part {
            Part::Changes => self
                .compared()
                .and_then(|(old, new)| Some(shown::changes(content(old)?, content(new)?))),
            Part::Text => self.text_of().map(shown::text),
        };
        let lines = lines.unwrap_or_default();
        // Read again for another reason: who reads the lines keeps the place.
        if lines == self.lines {
            return;
        }
        self.lines = lines;
        self.cursor = 0;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
    }
}

impl Root {
    /// Reads what the page shows off the UI thread. No registered file is read for it.
    pub(super) fn reload_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // As for the repositories: not while the database is deleted.
        if self.busy {
            return;
        }
        self.files.generation += 1;
        let generation = self.files.generation;
        let (db, config, open) = (
            self.db.clone(),
            self.config.clone(),
            self.files.open.clone(),
        );
        let task = cx
            .background_executor()
            .spawn(async move { shown::load(&db, &config, open.as_deref()) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.files.generation == generation {
                    this.files.data = Some(result);
                    // The list no longer has it: back to all of them.
                    if this.files.open.is_some() && this.files.row().is_none() {
                        this.files.open = None;
                    }
                    this.files.refresh();
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// The page is entered: what was read of a file before says nothing about it now.
    pub(super) fn enter_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.files.looked.clear();
        self.reload_files(window, cx);
    }

    /// Opens a file, or with `None` goes back to the list.
    pub(super) fn open_file(
        &mut self,
        name: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_file();
        self.files.open = name;
        self.page_scroll.set_offset(gpui::point(px(0.), px(0.)));
        if self.files.open.is_some() {
            self.reload_files(window, cx);
        }
    }

    /// The page was left, or the environment selector no longer shows what is opened.
    pub(super) fn close_file(&mut self) {
        self.files.open = None;
        self.files.part = Part::Changes;
        self.files.sides = (None, None);
        self.files.snapshot = None;
        self.files.lines = Shown::default();
        if let Some(Ok(r)) = &mut self.files.data {
            r.opened = None;
        }
    }

    pub(super) fn show_part(&mut self, part: Part) {
        self.files.part = part;
        self.files.refresh();
    }

    pub(super) fn choose_side(&mut self, newer: bool, side: Side) {
        let sides = &mut self.files.sides;
        *(if newer { &mut sides.1 } else { &mut sides.0 }) = Some(side);
        self.files.refresh();
    }

    pub(super) fn choose_snapshot(&mut self, id: i64) {
        self.files.snapshot = Some(id);
        self.files.refresh();
    }

    /// Whether the page is a list of lines, which scrolls by itself.
    pub(super) fn shows_lines(&self) -> bool {
        self.page == Page::Files && self.files.row().is_some() && !self.files.lines.lines.is_empty()
    }

    /// `steward file status` or `steward file snapshot` for these files, on their own thread.
    pub(super) fn work_on_files(
        &mut self,
        names: Vec<String>,
        work: Work,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(why) = model::refused(Op::Read, &self.busy()) {
            self.say(why, cx);
            return;
        }
        // An empty list would mean every file.
        if names.is_empty() {
            return;
        }
        self.files.working = Some((names.clone(), work, Instant::now()));
        self.status = None;
        let earlier = self.files.failed.take();
        self.error = self.error.take().filter(|e| Some(e) != earlier.as_ref());
        let (db, config) = (self.db.clone(), self.config.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result = on_thread("steward-files", move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()?;
                let since = now_ms();
                let (looked, words, notes) = match work {
                    Work::Compare => {
                        let done = rt.block_on(files::look(&config, &db, &names))?;
                        let looked = done.results.into_iter().map(|l| (l, since));
                        (looked.collect(), None, done.notes)
                    }
                    Work::Snapshot => {
                        // As the file has it now: a smaller number deletes the oldest ones.
                        let limit = Settings::load(&config)?.history.snapshots_per_file;
                        let done = rt.block_on(files::snapshot(&config, &db, &names, limit))?;
                        let words = shown::taken_words(&done.results, &done.notes);
                        (shown::after(&done.results, since), Some(words), Vec::new())
                    }
                };
                let stored = shown::load(&db, &config, None).ok();
                let known = |(l, at)| Known::new(l, at, stored.as_ref());
                let known: Vec<Known> = looked.into_iter().map(known).collect();
                anyhow::Ok((known, words, notes))
            })
            .await;
            this.update_in(cx, |this, window, cx| {
                this.files.working = None;
                match result {
                    Ok((known, words, notes)) => {
                        // The newest two are what somebody who just pressed it wants to see.
                        let open = this.files.open.as_ref();
                        if known.iter().any(|k| Some(&k.looked.file.name) == open) {
                            this.files.sides = (None, None);
                        }
                        let known = known.into_iter();
                        this.files
                            .looked
                            .extend(known.map(|k| (k.looked.file.name.clone(), k)));
                        this.files.refresh();
                        match words {
                            Some(Err(why)) => this.files.failed = Some(why),
                            Some(Ok(text)) => this.report(text, None, cx),
                            None if !notes.is_empty() => this.report(notes.join(" "), None, cx),
                            None => {}
                        }
                    }
                    // An invalid list is told on the page, which reads it again below.
                    Err(e) if files::Files::load(&this.config).is_ok() => {
                        this.files.failed = Some(format!("{e:#}"));
                    }
                    Err(_) => {}
                }
                if this.files.failed.is_some() {
                    this.error = this.files.failed.clone();
                }
                this.reload_files(window, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        self.redraw_while(window, cx, |this| this.files.working.is_some());
    }

    /// Compare and Take a snapshot, for one file or for all that are shown.
    fn work_buttons(&self, names: Vec<String>, one: Option<&str>, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let why = model::refused(Op::Read, &self.busy());
        let of = |work: Work, name: String, label: &str| {
            let (id, now) = match work {
                Work::Compare => ("files-compare", "Reading…"),
                Work::Snapshot => ("files-snapshot", "Taking…"),
            };
            let working = self.files.working.as_ref();
            // The list's buttons count only for work on the whole list.
            let of_this = |read: &[String]| match one {
                Some(n) => read.iter().any(|x| x == n),
                None => read == names,
            };
            let working = working.filter(|(read, w, _)| *w == work && of_this(read));
            let label = match working {
                Some((_, _, since)) => format!("{now} {} s", since.elapsed().as_secs()),
                None => label.to_string(),
            };
            let msg = Msg::WorkOnFiles(names.clone(), work);
            let button = match work {
                Work::Compare => self.button(id, name, label, msg, cx),
                Work::Snapshot => self.primary(id, name, label, msg, cx),
            };
            unavailable(button, why)
        };
        let (compare, take) = match one {
            Some(n) => (
                (
                    format!("Compare {n} with its newest snapshot"),
                    "Compare with the file",
                ),
                (format!("Take a snapshot of {n}"), "Take a snapshot"),
            ),
            None => (
                (
                    "Compare the listed files with their newest snapshots".into(),
                    "Compare all",
                ),
                (
                    "Take a snapshot of the listed files".into(),
                    "Take snapshots",
                ),
            ),
        };
        div()
            .flex()
            .flex_wrap()
            .gap(rems(0.6))
            .text_color(p.ink)
            .child(of(Work::Compare, compare.0, compare.1))
            .child(of(Work::Snapshot, take.0, take.1))
    }

    pub(super) fn files_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.files.row().is_some() {
            return self.file(cx);
        }
        let p = *cx.global::<Palette>();
        let now = now_ms();
        let page = div().pt(rems(2.)).child(page_title(
            Page::Files.title(),
            format!(
                "Snapshots of the files you registered, and what changed. · {}",
                self.selection_name()
            ),
            p,
            cx,
        ));
        let list = files::path(&self.config).display().to_string();
        let commands = block(p, cx).child(div().child("steward file add <PATH>"));
        let mut action = None;
        let body = match &self.files.data {
            None => panel(p).child(empty("Reading the registered files…", "", p)),
            Some(Err(trouble)) => {
                let (why, about) = trouble.words();
                return page
                    .child(banner(p.danger, p).child(named(why, about, p)))
                    .into_any_element();
            }
            Some(Ok(r)) if r.list.is_empty() => panel(p).child(
                empty(
                    "No configuration file is registered",
                    "steward reads only the files you name, when you ask for it, and never looks for them. It \
                     leaves out what looks like a secret and never writes to a file. Add one in a terminal.",
                    p,
                )
                .child(commands.w_full()),
            ),
            Some(Ok(r)) => {
                let picked = r.pick(&self.selection);
                if picked.is_empty() {
                    panel(p).child(empty(
                        "No file in this environment",
                        "Choose All environments to see every registered one.",
                        p,
                    ))
                } else {
                    let readable = picked.iter().filter(|r| r.refused.is_none());
                    let names: Vec<String> = readable.map(|r| r.entry.name.clone()).collect();
                    if !names.is_empty() {
                        action = Some(self.work_buttons(names, None, cx).into_any_element());
                    }
                    rows(p, picked.iter().map(|r| self.file_row(r, now, cx)))
                }
            }
        };
        let empty = self.files.registered().is_none_or(|r| r.list.is_empty());
        page.child(section(
            heading2("registered-files", "Registered files"),
            action,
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
                        "Add one in a terminal with `steward file add <PATH>`, and remove one with its \
                         snapshots with `steward file remove <NAME>`.",
                    )
                })
                .child(format!(
                    "They are kept in {list}. Opening this page reads none of them. Nothing about them is \
                     ever sent."
                )),
        )
        .into_any_element()
    }

    /// One registered file; the whole row opens it.
    fn file_row(&self, r: &Row, now: i64, cx: &Context<Self>) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        let name = &r.entry.name;
        let (asks, status) = r.status(self.files.looked(r).map(|k| &k.looked));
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
            ElementId::Name(format!("file-{name}").into()),
            format!("File {name}"),
            Msg::File(Some(name.clone())),
            cx,
        )
        .aria_description(match status {
            "" => format!("{about}. {}", r.entry.path),
            _ => format!("{status}. {about}. {}", r.entry.path),
        })
        .child(badge(Icon::File, tone, p))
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
                // Nothing is known of it before a comparison, and an empty line would take room.
                .when(self.narrow && !status.is_empty(), |d| {
                    d.child(small(p).text_color(color).child(status))
                }),
        )
        .when(!self.narrow, |d| {
            d.child(
                small(p)
                    .flex_none()
                    .text_color(color)
                    .when(asks, |d| d.font_weight(theme::SEMIBOLD))
                    .child(status),
            )
        })
        .child(chevron(p))
    }

    /// The file that is opened.
    fn file(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let Some(r) = self.files.row() else {
            return div().into_any_element();
        };
        let entry = &r.entry;
        let looked = self.files.looked(r);
        let back = self
            .control(
                "file-back",
                Role::Button,
                "Back to config files",
                Msg::File(None),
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
            .child(Page::Files.name());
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
        let env = self.env_label(&entry.environment);
        // Why nothing of it is shown stands below.
        let about = match r.refused {
            Some(_) => env,
            None => r.about(&env, now_ms()),
        };
        let state = looked.map(|k| {
            let text = model::capitalized(&files::state_text(&k.looked.state, model::utc));
            let what = match k.looked.state {
                State::Failed(_) => "Tried",
                _ => "Read",
            };
            small(p).child(format!("{text}. {what} {}.", model::utc(k.at_ms)))
        });
        let head = div()
            .flex_1()
            .min_w(rems(16.))
            .flex()
            .flex_col()
            .gap(rems(0.45))
            .child(title)
            .child(div().text_size(theme::LEAD).text_color(p.sub).child(about))
            .child(code(entry.path.clone(), cx).text_color(p.sub))
            .children(state);
        let buttons = r
            .refused
            .is_none()
            .then(|| self.work_buttons(vec![entry.name.clone()], Some(&entry.name), cx));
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
                    .children(buttons),
            );
        if let Some(why) = &r.refused {
            let title = "steward does not read this file";
            return page
                .child(
                    panel(p)
                        .mt(rems(1.4))
                        .child(empty(title, model::capitalized(why), p)),
                )
                .into_any_element();
        }
        if r.snapshots.is_none() {
            let title = "No snapshot yet";
            let why = "Take a snapshot to have something to compare with later. What looks like a secret is left \
                       out of it; look at its text afterwards, since steward cannot know every secret.";
            return page
                .child(panel(p).mt(rems(1.4)).child(empty(title, why, p)))
                .into_any_element();
        }
        if self.files.registered().is_none_or(|r| r.opened.is_none()) {
            return page
                .child(small(p).pt(rems(1.)).child("Reading what is stored…"))
                .into_any_element();
        }
        let parts = Part::ALL.into_iter().fold(tabs(p), |d, part| {
            d.child(self.radio(
                ElementId::Name(format!("file-{}", part.name()).into()),
                format!("Show {}", part.name()),
                part.name().to_string(),
                self.files.part == part,
                Msg::FilePart(part),
                cx,
            ))
        });
        page = page.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(rems(0.8))
                .pt(rems(1.1))
                .child(parts)
                .child(self.file_choices(cx)),
        );
        let s = &self.files.lines;
        if self.files.part == Part::Changes && self.files.compared().is_none() {
            let title = "Nothing to compare yet";
            let why =
                "There is one snapshot. Compare with the file to see what changed since then.";
            return page
                .child(panel(p).mt(rems(0.9)).child(empty(title, why, p)))
                .into_any_element();
        }
        let notes = s.notes.iter().map(|n| div().child(n.clone()));
        page = page.child(
            small(p)
                .pt(rems(0.8))
                .flex()
                .flex_col()
                .gap(rems(0.2))
                .children(notes),
        );
        if s.lines.is_empty() {
            return page.into_any_element();
        }
        page.flex_1()
            .min_h_0()
            .child(self.file_lines(cx))
            .into_any_element()
    }

    /// The selects above the lines.
    fn file_choices(&self, cx: &Context<Self>) -> Div {
        let out = div().flex().flex_wrap().items_center().gap(rems(0.6));
        let label = |text: &'static str| div().text_size(theme::SMALL).child(text);
        match self.files.part {
            Part::Changes => {
                let sides = self.files.all_sides();
                let Some((old, new)) = self.files.compared() else {
                    return out;
                };
                let select = |id, name, newer: bool, side: Side| {
                    let choice = |(s, label): &(Side, String)| {
                        Choice::new(label.clone(), Msg::FileSide(newer, *s))
                    };
                    let at = sides.iter().position(|(s, _)| *s == side).unwrap_or(0);
                    self.select(id, name, sides.iter().map(choice).collect(), at, cx)
                };
                out.child(label("From"))
                    .child(select("file-from", "Compare from", false, old))
                    .child(label("to"))
                    .child(select("file-to", "Compare to", true, new))
            }
            Part::Text => {
                let all = shown::sides(self.files.snapshots(), None);
                let id = self.files.text_of().map(|s| Side::Snapshot(s.id));
                let at = all.iter().position(|(s, _)| Some(*s) == id).unwrap_or(0);
                let choices = all.into_iter().filter_map(|(s, label)| match s {
                    Side::Snapshot(id) => Some(Choice::new(label, Msg::FileText(id))),
                    Side::File => None,
                });
                out.child(self.select("file-text", "Snapshot to show", choices.collect(), at, cx))
            }
        }
    }

    /// The lines of the diff or of a snapshot.
    fn file_lines(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        let list = uniform_list(
            "file-lines",
            self.files.lines.lines.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range
                    .filter_map(|ix| this.file_line(ix, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .flex_1()
        .track_scroll(&self.files.scroll);
        let focused = self.focused.as_ref() == Some(&self.files.list_focus);
        let bar = self.files.scroll.0.borrow().base_handle.clone();
        panel(p)
            .id("file-lines-list")
            .role(Role::List)
            .aria_label(match self.files.part {
                Part::Changes => "Changed lines",
                Part::Text => "Lines of the snapshot",
            })
            .aria_description("Up and Down move through the lines, Enter shows more of a long one")
            .track_focus(&self.files.list_focus)
            .mt(rems(0.8))
            .map(|d| match self.short {
                // The page scrolls, and the list keeps room for a few lines.
                true => d.flex_none().h(rems(26.)),
                false => d.flex_1().min_h_0(),
            })
            .overflow_hidden()
            .when(self.revealing && focused, |d| d.child(self.revealer()))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                this.file_key(e, window, cx);
            }))
            .relative()
            .child(list)
            .child(self.scroll_mark("file-lines-mark", &bar, cx))
    }

    fn file_line(&self, ix: usize, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let p = *cx.global::<Palette>();
        let line = self.files.lines.lines.get(ix)?;
        let here = ix == self.files.cursor && self.focused.as_ref() == Some(&self.files.list_focus);
        let color = match line.kind {
            LineKind::Line(Kind::Removed) => p.danger,
            LineKind::Line(Kind::Added) => p.accent,
            LineKind::Line(Kind::Same) => p.ink,
            LineKind::Place => p.sub,
        };
        let changed = !matches!(line.kind, LineKind::Line(Kind::Same) | LineKind::Place);
        let number = line.number.map_or(String::new(), |n| n.to_string());
        Some(
            div()
                .id(("file-line", ix))
                .role(Role::ListItem)
                .aria_label(line.said())
                .aria_position_in_set(ix + 1)
                .aria_size_of_set(self.files.lines.lines.len())
                .flex()
                .items_center()
                .gap(rems(0.7))
                .w_full()
                .h(rems(1.5))
                .px(rems(0.9))
                .overflow_hidden()
                .whitespace_nowrap()
                .font_family(theme::mono(cx))
                .text_size(theme::SMALL)
                .text_color(color)
                .when(line.kind == LineKind::Place, |d| d.bg(p.rail))
                .when(changed, |d| d.font_weight(theme::SEMIBOLD))
                .cursor_pointer()
                .hover(move |s| s.bg(p.hover))
                .when(here, |d| d.aria_active_descendant().shadow(p.ring_inside()))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.files.cursor = ix;
                    this.open_line(window, cx);
                }))
                .when(line.kind != LineKind::Place, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .w(rems(3.))
                            .text_right()
                            .text_color(p.sub)
                            .child(number),
                    )
                    .child(div().flex_none().w(rems(0.7)).child(line.sign()))
                })
                .child(div().flex_1().min_w_0().truncate().child(line.text.clone())),
        )
    }

    /// Shows a line that is cut in its row.
    fn open_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(line) = self.files.lines.lines.get(self.files.cursor) else {
            return;
        };
        if line.kind == LineKind::Place {
            return;
        }
        let dialog = line_dialog(line);
        self.handle(Msg::Open(dialog), window, cx);
    }

    /// The arrow keys in the list of lines.
    fn file_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = e.keystroke.key.as_str();
        if matches!(key, "enter" | "space") {
            cx.stop_propagation();
            self.open_line(window, cx);
            return;
        }
        let last = self.files.lines.lines.len().saturating_sub(1);
        let Some(to) = super::pages::list_step(key, self.files.cursor, last) else {
            return;
        };
        cx.stop_propagation();
        self.files.cursor = to;
        self.files
            .scroll
            .scroll_to_item(to, ScrollStrategy::Nearest);
        cx.notify();
    }
}

fn line_dialog(line: &Line) -> Dialog {
    let what = match line.kind {
        LineKind::Line(Kind::Removed) => "Removed line",
        LineKind::Line(Kind::Added) => "Added line",
        _ => "Line",
    };
    let number = line.number.map_or(String::new(), |n| format!(" {n}"));
    Dialog::Known {
        title: format!("{what}{number}"),
        facts: vec![(
            "Text",
            line.more.as_ref().unwrap_or(&line.text).clone(),
            true,
        )],
    }
}
