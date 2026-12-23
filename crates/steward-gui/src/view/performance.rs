//! The Performance page (ADR-036): what the values of past scans say, and one of them day by day. What it shows comes
//! from `model::performance`. Nothing on it starts anything.

use std::ops::Range;

use gpui::{
    AnyElement, Context, Div, ElementId, FocusHandle, KeyDownEvent, Rems, Role, ScrollStrategy,
    Stateful, UniformListScrollHandle, Window, div, prelude::*, px, relative, rems, uniform_list,
};
use steward_core::history::Id;

use super::ui::{
    Tone, badge, banner, chevron, cue, empty, heading2, ident, named, page_title, panel, rows,
    section, small, tabs,
};
use super::{Dialog, Msg, Root};
use crate::assets::{Icon, icon_sized};
use crate::model::performance::{self as shown, Bar, Chart, Histories, Kind, Line, Of};
use crate::model::{self, Page, Selection};
use crate::theme::{self, Palette};

/// Days drawn in a row of the list.
const IN_A_ROW: usize = 24;
/// Changes between the scans an environment's section lists. The command lists all of them.
const EVENTS: usize = 5;
/// Days the list of an opened value shows at once, and in a low window.
const DAYS: usize = 14;
const FEW_DAYS: usize = 8;
/// The height of one of them, in rems.
const DAY: f32 = 1.9;

/// The page's own state.
pub(super) struct Performance {
    /// What is known, or why it could not be read; `None` until it was read once.
    data: Option<Result<Histories, String>>,
    /// Only the newest read is shown.
    generation: u64,
    kind: Kind,
    /// The value that is opened, by the environment's id.
    open: Option<(String, Id)>,
    /// Its days and what changed between them.
    lines: Vec<Line>,
    /// Their list: one stop of the Tab key, with the arrow keys inside it.
    list_focus: FocusHandle,
    cursor: usize,
    scroll: UniformListScrollHandle,
}

impl Performance {
    pub fn new(cx: &mut Context<Root>) -> Self {
        Self {
            data: None,
            generation: 0,
            kind: Kind::Main,
            open: None,
            lines: Vec::new(),
            list_focus: cx.focus_handle().tab_stop(true),
            cursor: 0,
            scroll: UniformListScrollHandle::new(),
        }
    }

    fn all(&self) -> &[Of] {
        match &self.data {
            Some(Ok(all)) => &all.list,
            _ => &[],
        }
    }

    /// The opened value with its environment.
    fn opened(&self) -> Option<(&Of, &steward_core::history::Value)> {
        let (env, id) = self.open.as_ref()?;
        let of = self.all().iter().find(|o| o.env.id == *env)?;
        Some((of, of.history.values.iter().find(|v| v.id == *id)?))
    }

    /// Works out the lines of the opened value; none is opened when it is gone.
    fn refresh(&mut self) {
        let lines = self.opened().map(|(o, v)| shown::lines(&o.history, v));
        if lines.is_none() {
            self.open = None;
        }
        self.lines = lines.unwrap_or_default();
        self.cursor = self.cursor.min(self.lines.len().saturating_sub(1));
    }

    /// Whether `sel` shows the value that is opened, if one is.
    pub fn open_shows(&self, sel: &Selection) -> bool {
        self.opened().is_none_or(|(o, _)| sel.includes(&o.env))
    }
}

impl Root {
    /// Reads the history off the UI thread, for the page and the Overview.
    pub(super) fn reload_performance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // As for the repositories: not while the database is deleted.
        if self.busy {
            return;
        }
        self.performance.generation += 1;
        let generation = self.performance.generation;
        let db = self.db.clone();
        let task = cx
            .background_executor()
            .spawn(async move { shown::load(&db) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.performance.generation == generation {
                    this.performance.data = Some(result);
                    this.performance.refresh();
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Opens a value, or with `None` goes back to the list.
    pub(super) fn open_value(&mut self, value: Option<(String, Id)>) {
        self.performance.open = value;
        self.performance.cursor = 0;
        self.performance.refresh();
        self.performance
            .scroll
            .scroll_to_item(0, ScrollStrategy::Top);
        self.page_scroll.set_offset(gpui::point(px(0.), px(0.)));
    }

    pub(super) fn show_values(&mut self, kind: Kind) {
        self.performance.kind = kind;
    }

    /// The row the Overview shows while a time is a likely regression or a disk fills up.
    pub(super) fn performance_attention(&self, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let p = *cx.global::<Palette>();
        let all = self.performance.data.as_ref()?.as_ref().ok()?;
        let title = |e: &steward_core::Environment| self.env_label(&e.selector());
        let (what, which) = shown::attention(all, &self.selection, title)?;
        Some(
            self.row(
                "performance-attention",
                format!("Performance: {what}"),
                Msg::Page(Page::Performance),
                cx,
            )
            .aria_description(which.clone())
            .child(badge(Icon::Performance, Tone::Notice, p))
            .child(named(what, which, p))
            .child(cue("Open Performance", p)),
        )
    }

    /// "Has performance regressed?", once the history was read.
    pub(super) fn performance_answer(&self) -> Option<model::Answer> {
        let title = |e: &steward_core::Environment| self.env_label(&e.selector());
        Some(shown::regressed(
            self.performance.data.as_ref()?,
            &self.selection,
            title,
        ))
    }

    pub(super) fn performance_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.performance.opened().is_some() {
            return self.value_page(cx);
        }
        let p = *cx.global::<Palette>();
        let mut page = div().pt(rems(2.)).child(page_title(
            Page::Performance.title(),
            format!(
                "What past scans say about time, disk space and installed counts. · {}",
                self.selection_name()
            ),
            p,
            cx,
        ));
        let broken = |id: ElementId, title: String, why: &str| {
            let about = "The history is in steward's database. Nothing was changed.";
            banner(p.danger, p)
                .mt(rems(0.8))
                .id(id)
                .role(Role::Paragraph)
                .aria_label(format!("{title}: {why}. {about}"))
                .child(named(
                    title,
                    format!("{}. {about}", model::capitalized(why)),
                    p,
                ))
        };
        let all = match &self.performance.data {
            None => {
                return page
                    .child(panel(p).child(empty("Reading the history…", "", p)))
                    .into_any_element();
            }
            Some(Err(why)) => {
                let title = "The history cannot be read".to_string();
                return page
                    .child(broken("broken".into(), title, why))
                    .into_any_element();
            }
            Some(Ok(all)) => all,
        };
        let unread = all.unread.iter();
        let unread: Vec<_> = unread
            .filter(|(env, _)| self.selection.includes(env))
            .collect();
        for (env, why) in &unread {
            let name = self.env_label(&env.selector());
            page = page.child(broken(
                ElementId::Name(format!("unread-{}", env.id).into()),
                format!("The history of {name} cannot be read"),
                why,
            ));
        }
        let picked = shown::pick(&all.list, &self.selection);
        if picked.is_empty() && !unread.is_empty() {
            return page.into_any_element();
        }
        if picked.is_empty() {
            let title = "Nothing measured here yet";
            let about = "Each scan of an environment adds its values. Nothing else is measured, and nothing runs in \
                         the background.";
            return page
                .child(panel(p).child(empty(title, about, p)))
                .into_any_element();
        }
        let kinds = Kind::ALL.into_iter().fold(tabs(p), |d, k| {
            d.child(self.radio(
                ElementId::Name(format!("values-{}", k.name()).into()),
                format!("Show {}", k.name()),
                k.name().to_string(),
                self.performance.kind == k,
                Msg::Values(k),
                cx,
            ))
        });
        page = page
            .child(self.changed_values(&picked, cx))
            .child(div().flex().pt(rems(1.6)).child(kinds));
        for o in &picked {
            page = page.child(self.values_of(o, cx));
        }
        let mut limits: Vec<&'static str> = Vec::new();
        for l in picked.iter().flat_map(|o| o.limits()) {
            if !limits.contains(&l) {
                limits.push(l);
            }
        }
        page.child(section(
            heading2("limits", "What these numbers cannot say"),
            None,
            texts("limit", limits.into_iter().map(String::from), p),
        ))
        .into_any_element()
    }

    /// What changed enough to be named, in every environment that is shown, and where nothing did.
    fn changed_values(&self, picked: &[&Of], cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let mut list = Vec::new();
        let mut quiet = Vec::new();
        for o in picked {
            let selector = o.env.selector();
            let env = self.env_label(&selector);
            let changes = o.history.changes();
            if changes.is_empty() {
                quiet.push(format!("{env}: {}", o.nothing_named()));
            }
            for c in changes {
                let id = &c.value.id;
                let title = shown::change_title(&c);
                let tone = match c.judgement.label.stands_out() {
                    true => Tone::Notice,
                    false => Tone::Plain,
                };
                list.push(
                    self.row(
                        ElementId::Name(
                            format!("changed-{}-{id}-{}", o.env.id, c.since_system).into(),
                        ),
                        format!("{title} ({selector})"),
                        Msg::Value(Some((o.env.id.clone(), id.clone()))),
                        cx,
                    )
                    .aria_description(c.judgement.text.clone())
                    .child(badge(icon_of(id), tone, p))
                    .child(named(title, format!("{env} · {}", c.judgement.text), p))
                    .child(chevron(p)),
                );
            }
        }
        let quiet = texts("quiet", quiet.into_iter(), p);
        let body = if list.is_empty() {
            panel(p).child(empty("Nothing to name", quiet, p))
        } else {
            div().child(rows(p, list)).child(quiet.pt(rems(0.6)))
        };
        section(heading2("changed", "What changed, or may have"), None, body)
    }

    /// The values of one environment, of the kind that is chosen, and what changed between its scans.
    fn values_of(&self, o: &Of, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let selector = o.env.selector();
        let list = o.values(self.performance.kind).into_iter().map(|v| {
            let about = shown::about(v);
            let newest = shown::newest(v);
            let chart = shown::chart(v, IN_A_ROW).filter(|_| !self.narrow);
            self.row(
                ElementId::Name(format!("value-{}-{}", o.env.id, v.id).into()),
                format!("{} ({selector})", shown::long_name(&v.id)),
                Msg::Value(Some((o.env.id.clone(), v.id.clone()))),
                cx,
            )
            .aria_description(format!("{newest}. {}", v.sentences().join(" ")))
            .child(ident(icon_of(&v.id), p))
            .child(named(shown::name(&v.id), about, p))
            .children(chart.map(|c| {
                let bars = bars(&c, rems(1.6), false, p).justify_end();
                div().flex_none().w(rems(9.)).child(bars)
            }))
            .child(
                small(p)
                    .flex_none()
                    .w(rems(6.))
                    .text_right()
                    .text_color(p.ink)
                    .child(newest),
            )
            .child(chevron(p))
        });
        let list: Vec<_> = list.collect();
        let body = if list.is_empty() {
            panel(p).child(empty("None in these scans", "", p))
        } else {
            rows(p, list)
        };
        let all = &o.history.events;
        let events = all.iter().rev().take(EVENTS).map(|e| {
            let day = steward_core::text::format_day(e.at_ms);
            format!("{day}: {}", e.text())
        });
        let more = all.len().saturating_sub(EVENTS);
        let more = (more > 0).then(|| {
            let n = model::plural(more, "earlier change", "earlier changes");
            format!("{n}: `steward performance --env {selector}` in a terminal lists all of them.")
        });
        let id = |what: &str| ElementId::Name(format!("{what}-{}", o.env.id).into());
        let about = format!("{}. {}", self.env_label(&selector), o.history.about());
        section(
            heading2(id("env"), self.env_label(&selector)).min_w_0(),
            None,
            div()
                .child(
                    small(p)
                        .id(id("about"))
                        .role(Role::Paragraph)
                        .aria_label(about)
                        .pb(rems(0.5))
                        .child(model::capitalized(&o.history.about())),
                )
                .child(body),
        )
        .child(texts(&format!("event-{}", o.env.id), events.chain(more), p).pt(rems(0.6)))
    }

    /// The value that is opened.
    fn value_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let Some((o, v)) = self.performance.opened() else {
            return div().into_any_element();
        };
        let back = self
            .control(
                "value-back",
                Role::Button,
                "Back to performance",
                Msg::Value(None),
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
            .child(Page::Performance.name());
        let name = shown::long_name(&v.id);
        let title = div()
            .id("heading")
            .role(Role::Heading)
            .aria_level(1)
            .aria_label(name.clone())
            .font_family(theme::title_font(cx))
            .text_size(theme::DIALOG_TITLE)
            .line_height(relative(1.14))
            .child(name);
        let about = format!(
            "{} · {} · {}",
            self.env_label(&o.env.selector()),
            shown::newest(v),
            v.counts()
        );
        let about = texts("value-about", std::iter::once(about), p);
        let sentences = texts("sentence", v.sentences().into_iter(), p);
        let chart = match shown::chart(v, shown::DRAWN) {
            Some(c) => {
                let wide = px(BAR * c.bars.len() as f32);
                let dates = small(p);
                let dates = match c.bars.len() {
                    1 => dates.child(c.first.clone()),
                    // Too few bars for a date under each end.
                    2..10 => dates.child(format!("{} to {}", c.first, c.last)),
                    _ => dates
                        .max_w(wide)
                        .flex()
                        .justify_between()
                        .child(c.first.clone())
                        .child(c.last.clone()),
                };
                panel(p)
                    .id("chart")
                    .role(Role::Image)
                    .aria_label(c.said.clone())
                    .p(rems(1.))
                    .gap(rems(0.4))
                    .child(small(p).child(c.top.clone()))
                    .child(
                        div()
                            .border_t_1()
                            .border_b_1()
                            .border_color(p.line)
                            .child(bars(&c, rems(7.), true, p).max_w(wide)),
                    )
                    .child(dates)
                    .child(small(p).child(c.legend.clone()))
            }
            None => {
                let none = format!(
                    "None of the newest {} days with a scan has a value.",
                    shown::DRAWN
                );
                let none = texts("no-chart", std::iter::once(none), p);
                panel(p).id("chart").p(rems(1.)).child(none)
            }
        };
        div()
            .flex()
            .flex_col()
            .pt(rems(1.4))
            .child(div().flex().child(back))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(rems(0.45))
                    .pt(rems(0.6))
                    .child(title)
                    .child(about.text_size(theme::LEAD))
                    .child(sentences.text_size(theme::CONTROL).text_color(p.ink)),
            )
            .child(chart.mt(rems(1.)))
            .child(self.day_lines(cx))
            .into_any_element()
    }
}

impl Root {
    /// Every day of the opened value.
    fn day_lines(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        let list = uniform_list(
            "value-days",
            self.performance.lines.len(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                range
                    .filter_map(|ix| this.day_line(ix, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .flex_1()
        .track_scroll(&self.performance.scroll);
        let (lines, room) = (
            self.performance.lines.len(),
            if self.short { FEW_DAYS } else { DAYS },
        );
        let focused = self.focused.as_ref() == Some(&self.performance.list_focus);
        let bar = self.performance.scroll.0.borrow().base_handle.clone();
        panel(p)
            .id("value-days-list")
            .role(Role::List)
            .aria_label("Every day with a scan, the newest first")
            .aria_description(
                "Up and Down move through the days, Enter shows the whole of a change between them",
            )
            .track_focus(&self.performance.list_focus)
            .mt(rems(1.))
            .flex_none()
            .h(rems(DAY * lines.min(room) as f32 + 0.15))
            // Over a list that scrolls the wheel moves the list and never the page too.
            .when(lines > room, |d| {
                d.on_scroll(|_, _, cx| cx.stop_propagation())
            })
            .overflow_hidden()
            .when(self.revealing && focused, |d| d.child(self.revealer()))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                let key = e.keystroke.key.as_str();
                if matches!(key, "enter" | "space") {
                    cx.stop_propagation();
                    this.open_day(window, cx);
                    return;
                }
                let last = this.performance.lines.len().saturating_sub(1);
                if let Some(to) = super::pages::list_step(key, this.performance.cursor, last) {
                    cx.stop_propagation();
                    this.performance.cursor = to;
                    this.performance
                        .scroll
                        .scroll_to_item(to, ScrollStrategy::Nearest);
                    cx.notify();
                }
            }))
            .relative()
            .child(list)
            .child(self.scroll_mark("value-days-mark", &bar, cx))
    }

    /// Shows the whole of a change that is cut in its row.
    fn open_day(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let line = self.performance.lines.get(self.performance.cursor);
        if let Some(Line::Event { day, text }) = line {
            let dialog = Dialog::Known {
                title: format!("Between the scans, {day}"),
                facts: vec![("Changed", text.clone(), false)],
            };
            self.handle(Msg::Open(dialog), window, cx);
        }
    }

    fn day_line(&self, ix: usize, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let p = *cx.global::<Palette>();
        let state = &self.performance;
        let line = state.lines.get(ix)?;
        let here = ix == state.cursor && self.focused.as_ref() == Some(&state.list_focus);
        let (day, value, note, quiet) = match line {
            Line::Day { day, value, apart } => {
                let note = apart.map_or(String::new(), shown::not_compared);
                match value {
                    Ok(v) => (day, v.clone(), note, apart.is_some()),
                    Err(gap) => (day, "–".into(), gap.text().to_string(), true),
                }
            }
            Line::Event { day, text } => (day, String::new(), text.clone(), false),
        };
        let event = matches!(line, Line::Event { .. });
        Some(
            div()
                .id(("value-day", ix))
                .role(Role::ListItem)
                .aria_label(line.said())
                .aria_position_in_set(ix + 1)
                .aria_size_of_set(state.lines.len())
                .flex()
                .items_center()
                .gap(rems(1.))
                .w_full()
                .h(rems(DAY))
                .px(rems(1.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(theme::SMALL)
                .text_color(if quiet { p.sub } else { p.ink })
                .when(event, |d| {
                    d.bg(p.rail)
                        .cursor_pointer()
                        .hover(move |s| s.bg(p.hover))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.performance.cursor = ix;
                            this.open_day(window, cx);
                        }))
                })
                .when(here, |d| d.aria_active_descendant().shadow(p.ring_inside()))
                .child(div().flex_none().w(rems(5.6)).child(day.clone()))
                .when(!event, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .w(rems(6.))
                            .text_right()
                            .font_weight(theme::SEMIBOLD)
                            .child(value),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(p.sub)
                        .child(note),
                ),
        )
    }
}

/// The room of one bar with its gap, at most.
const BAR: f32 = 18.;

/// The bars of a chart. `marks`: a day without a value gets a sign, which a row has no room for.
fn bars(c: &Chart, height: Rems, marks: bool, p: Palette) -> Div {
    let one = |b: &Bar| {
        let place = div().flex_1().min_w(px(1.)).max_w(px(BAR - 2.));
        match b {
            Bar::Value { share, compared } => place
                .h(relative(*share))
                .min_h(px(2.))
                .rounded_t(px(2.))
                .map(|d| match compared {
                    true => d.bg(p.accent),
                    false => d.border_1().border_color(p.sub),
                }),
            Bar::Gap => place.flex().justify_center().when(marks, |d| {
                d.text_size(theme::SMALL)
                    .line_height(relative(1.))
                    .text_color(p.sub)
                    .child("×")
            }),
        }
    };
    div()
        .flex()
        .items_end()
        .gap(px(2.))
        .h(height)
        .children(c.bars.iter().map(one))
}

/// Lines of plain text that a screen reader can reach, which text without a role is not.
fn texts(id: &str, lines: impl Iterator<Item = String>, p: Palette) -> Div {
    let line = |(n, text): (usize, String)| {
        div()
            .id(ElementId::Name(format!("{id}-{n}").into()))
            .role(Role::Paragraph)
            .aria_label(text.clone())
            .child(text)
    };
    small(p)
        .flex()
        .flex_col()
        .gap(rems(0.3))
        .children(lines.enumerate().map(line))
}

fn icon_of(id: &Id) -> Icon {
    match id {
        Id::Scan | Id::Time(_) => Icon::Scan,
        Id::Free(_) | Id::DiskFile => Icon::Disk,
        Id::Count(_) => Icon::Inventory,
    }
}
