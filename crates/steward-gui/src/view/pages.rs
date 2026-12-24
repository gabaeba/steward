//! The pages over the scanned data: Overview, Inventory, Changes, Health, Updates, Actions and
//! Policies.

use std::collections::HashMap;

use gpui::{
    AnyElement, Context, Div, ElementId, FontWeight, KeyDownEvent, Role, ScrollStrategy,
    SharedString, Stateful, div, img, prelude::*, px, relative, rems, uniform_list,
};
use steward_app::actions::Status;
use steward_app::check;
use steward_app::updates::{self, Judged, Label, NOT_JUDGED, Updates};
use steward_app::{authorize, policy};
use steward_core::evidence::Evidence;
use steward_core::text::{format_day, now_ms};
use steward_core::{ComponentKind, Severity};

use super::ui::{
    Choice, Tone, badge, block, chevron, chip, code, cue, detail, empty, heading2, heading3, ident,
    meter, named, page_title, panel, rows, section, small, tabs, unavailable, versions,
};
use super::{Art, CheckState, Dialog, Msg, Root};
use crate::assets::{self, Icon, icon_sized};
use crate::model::{self, Column, Data, EnvData, HistoryFilter, Op, Page, Selection, UpdateRow};
use crate::theme::{self, Palette};

/// ponytail: release notes drawn in the evidence panel; a scrolling text view if people want
/// whole changelogs in the window.
const MAX_NOTES_CHARS: usize = 3000;

/// How many rows a list on the Overview shows before it points to its page.
const OVERVIEW_ROWS: usize = 5;

/// The parts of pages that start hidden.
const ANSWERS: &str = "answers";
const LEGEND: &str = "legend";
const NO_NEWER: &str = "no-newer";
const SOURCES: &str = "sources";

fn tone(label: &str) -> Tone {
    match label {
        "Warning" | "Notice" => Tone::Notice,
        "Failed" => Tone::Error,
        _ => Tone::Plain,
    }
}

fn kind_icon(kind: Option<ComponentKind>, name: &str) -> Icon {
    match kind {
        _ if name.to_ascii_lowercase().starts_with("git") => Icon::Git,
        Some(ComponentKind::Tool | ComponentKind::PackageManager) => Icon::Terminal,
        Some(_) => Icon::Inventory,
        None => Icon::Info,
    }
}

impl Root {
    /// The lookout and its forest, in the colors of the theme, at the end of a heading. `height`
    /// is in lines of text.
    pub(super) fn lookout(&self, height: f32, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let px_height = (height * f32::from(self.settings.appearance.text_size)).round() as u32;
        let mut art = self.art.borrow_mut();
        let known = art
            .iter()
            .position(|a| a.accent == p.accent && a.sun == p.sun && a.height == px_height);
        let at = known.or_else(|| {
            let svg = assets::lookout(p.accent, p.sun, px_height);
            // Drawn at twice its size, so it stays sharp on dense screens.
            let image = cx
                .svg_renderer()
                .render_single_frame(svg.as_bytes(), 1.)
                .ok()?;
            art.push(Art {
                accent: p.accent,
                sun: p.sun,
                height: px_height,
                image,
                shown: false,
            });
            Some(art.len() - 1)
        });
        let image = at.and_then(|i| art.get_mut(i)).map(|a| {
            a.shown = true;
            img(a.image.clone()).size_full()
        });
        div()
            .absolute()
            .right(rems(0.9))
            .bottom_0()
            .h(rems(height))
            .w(rems(height * 3.2))
            .children(image)
    }

    /// The heading of the two landing pages, with the lookout.
    pub(super) fn hero(&self, title: &'static str, about: String, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let height = match (self.narrow, self.compact) {
            (true, _) => 6.7,
            (false, true) => 7.4,
            (false, false) => 8.53,
        };
        div()
            .relative()
            .flex()
            .flex_col()
            .justify_center()
            .min_h(rems(8.6))
            .border_b_1()
            .border_color(p.line)
            .child(self.lookout(height, cx))
            .child(
                page_title(title, about, p, cx)
                    .gap(rems(0.5))
                    .max_w(relative(if self.compact { 0.5 } else { 0.55 })),
            )
    }

    pub(super) fn selection_name(&self) -> String {
        match &self.selection {
            Selection::All => "All environments".into(),
            Selection::Env(s) => self.env_label(s),
        }
    }

    /// The page before the first scan, or while the database is read.
    pub(super) fn nothing_yet(&self, cx: &Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let body = if !self.loaded {
            empty("Reading the database…", "", p)
        } else if self.unreadable {
            empty(
                "steward could not show its data",
                "The message above says why. Nothing was changed. Once the file can be read, scan \
                 again or reopen steward.",
                p,
            )
        } else {
            empty(
                "Start with a local scan",
                "steward has not scanned this computer yet. A scan is offline and read-only: it \
                 lists what is installed, checks disk space and PATH, and keeps the result on \
                 this computer so the next scan can show what changed.",
                p,
            )
        };
        let body = body.when(self.loaded, |d| {
            let label = if self.scanning.is_some() {
                "Scanning…"
            } else {
                "Scan this computer"
            };
            let button = self.primary("first-scan", "Start the first scan", label, Msg::Scan, cx);
            d.child(unavailable(button, model::refused(Op::Scan, &self.busy())))
        });
        let about = if let Some(t) = self.scanning {
            format!("First scan, {} s", t.elapsed().as_secs())
        } else if self.unreadable {
            "The saved results could not be read".into()
        } else if self.loaded {
            "Not scanned yet".into()
        } else {
            "Reading the saved results".into()
        };
        let head = if self.page == Page::Overview {
            self.hero(self.page.title(), about, cx)
        } else {
            page_title(self.page.title(), about, p, cx).pt(rems(2.))
        };
        div()
            .child(head)
            .child(panel(p).mt(rems(1.5)).child(body))
            .into_any_element()
    }

    pub(super) fn overview(&self, cx: &Context<Self>) -> AnyElement {
        let now = now_ms();
        let picked = self.selection.pick(self.envs());
        let about = if let Some(t) = self.scanning {
            format!(
                "Scanning locally, {} s. Showing the saved results.",
                t.elapsed().as_secs()
            )
        } else {
            model::health_summary(&picked, now)
        };
        let environments = section(
            heading2("environments", "Environments"),
            Some(self.go("browse", "Browse inventory", Msg::Page(Page::Inventory), cx)),
            self.env_rows(&picked, cx),
        );
        div()
            .child(self.hero("Overview", about, cx))
            .children(self.attention_banner(cx))
            .child(self.review_section(&picked, cx))
            .child(environments)
            .child(self.recent_changes(&picked, cx))
            .child(self.answers(&picked, cx))
            .into_any_element()
    }

    /// What asks for something, the most pressing first, and the online check.
    fn review_section(&self, picked: &[&EnvData], cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let mut list: Vec<Stateful<Div>> = Vec::new();
        let attention = model::attention(picked);
        let more = attention.len().saturating_sub(OVERVIEW_ROWS);
        for (n, a) in attention.iter().take(OVERVIEW_ROWS).enumerate() {
            list.push(self.attention_row(a, ("overview", n), cx));
        }
        if more > 0 {
            let text = format!("{more} more under Health");
            list.push(
                self.row("more-findings", text.clone(), Msg::Page(Page::Health), cx)
                    .child(div().flex_1().child(text))
                    .child(chevron(p)),
            );
        }
        let mut pending = String::from("No pending approvals");
        if let Some(d) = &self.data {
            let selectors: Vec<String> = picked.iter().map(|e| e.env.selector()).collect();
            match &d.plan {
                Ok(plan) => {
                    let prepared: Vec<model::ActionRow> = model::action_groups(plan, &selectors)
                        .into_iter()
                        .flat_map(|(_, rows)| rows)
                        .filter(|r| r.prepared)
                        .collect();
                    let n = prepared.len();
                    if n > 0 {
                        pending = format!(
                            "{} awaiting approval",
                            model::plural(n, "action", "actions")
                        );
                    }
                    for row in prepared.iter().take(OVERVIEW_ROWS) {
                        list.push(self.action_row(row, d, true, cx));
                    }
                    if n > OVERVIEW_ROWS {
                        let text = format!("{} more under Actions", n - OVERVIEW_ROWS);
                        list.push(
                            self.row("more-actions", text.clone(), Msg::Page(Page::Actions), cx)
                                .child(div().flex_1().child(text))
                                .child(chevron(p)),
                        );
                    }
                }
                Err(e) => {
                    pending = "Nothing planned".into();
                    list.push(
                        self.row("no-plan", "Open Actions", Msg::Page(Page::Actions), cx)
                            .child(badge(Icon::Alert, Tone::Error, p))
                            .child(named("Maintenance is not planned", e.clone(), p))
                            .child(cue("Open Actions", p)),
                    );
                }
            }
            let notes =
                model::action_notes(&d.history, &d.unfinished, self.acting.is_some(), picked);
            for (n, note) in notes.into_iter().enumerate() {
                list.push(
                    self.row(("doubt", n), note.clone(), Msg::Page(Page::Actions), cx)
                        .child(badge(Icon::Alert, Tone::Notice, p))
                        .child(named("An action is in doubt", note, p))
                        .child(cue("Open Actions", p)),
                );
            }
        }
        if let Some(u) = self.updates() {
            let items = model::of_envs(u, picked);
            let names: Vec<(String, String)> = picked
                .iter()
                .map(|e| (e.env.selector(), model::env_title(e)))
                .collect();
            if let Some(text) = model::attention_summary(&items, &names) {
                list.push(
                    self.row(
                        "updates-attention",
                        format!("Updates: {text}"),
                        Msg::Page(Page::Updates),
                        cx,
                    )
                    .child(badge(Icon::Updates, Tone::Notice, p))
                    .child(named("Updates need your attention", text, p))
                    .child(cue("Review updates", p)),
                );
            }
        }
        list.extend(self.performance_attention(cx));
        list.extend(self.repositories_attention(cx));
        list.push(self.check_row(picked, cx));
        section(
            heading2("review", "Review"),
            Some(small(p).flex_none().child(pending).into_any_element()),
            rows(p, list),
        )
    }

    /// One finding or failed capability; the whole row opens it.
    fn attention_row(
        &self,
        a: &model::Attention,
        (place, n): (&'static str, usize),
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        let failed = a.label == "Failed";
        let (env, id) = (a.env_id.clone(), a.id.clone());
        let i = if failed {
            Icon::Alert
        } else {
            finding_icon(&a.id)
        };
        let dialog = if failed {
            Dialog::Failed { env, id }
        } else {
            Dialog::Finding { env, id }
        };
        let mut about = vec![a.env.clone()];
        if a.label != "Notice" {
            about.push(a.label.into());
        }
        about.extend((!a.about.is_empty()).then(|| model::capped(&a.about, 160).0));
        self.row(
            // The number keeps ids apart when a database holds two machines, both "host".
            ElementId::Name(format!("{place}-{}-{}-{n}", a.selector, a.id).into()),
            format!("View {} ({})", a.text, a.selector),
            Msg::Open(dialog),
            cx,
        )
        .child(badge(i, tone(a.label), p))
        .child(named(a.text.clone(), about.join(" · "), p))
        .child(cue(
            if failed {
                "View details"
            } else {
                "View finding"
            },
            p,
        ))
    }

    /// Where the online check stands, opening the list of what it would send.
    fn check_row(&self, picked: &[&EnvData], cx: &Context<Self>) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        let answered = self.updates().and_then(|u| {
            let items = model::of_envs(u, picked);
            items.iter().filter_map(|i| i.answered_ms).max()
        });
        let unanswered = self
            .updates()
            .map_or(Vec::new(), |u| model::never_answered(u, picked));
        let blocked = model::refused(Op::Check, &self.busy());
        let (title, about) = match &self.check {
            CheckState::Running { started, .. } => (
                format!("Checking online… {} s", started.elapsed().as_secs()),
                "The Updates page shows it and can stop it.".to_string(),
            ),
            _ if self.scanning.is_some() => (
                "Local scan in progress".into(),
                "Online checks resume when the scan is finished.".into(),
            ),
            _ => match answered {
                Some(ms) if !unanswered.is_empty() => (
                    format!("Updates checked in part {}", model::ago(now_ms(), ms)),
                    format!("Never checked online: {}.", unanswered.join(", ")),
                ),
                Some(ms) => (
                    format!("Updates checked {}", model::ago(now_ms(), ms)),
                    "Preview what a new check would send. Nothing is sent before you say so."
                        .into(),
                ),
                None => (
                    "Updates haven’t been checked".into(),
                    "See what steward would send before connecting.".into(),
                ),
            },
        };
        let running = matches!(self.check, CheckState::Running { .. });
        let row = if running {
            self.row("check-row", "Open Updates", Msg::Page(Page::Updates), cx)
        } else {
            unavailable(
                self.row("check-row", "Preview online check", Msg::Check, cx),
                blocked,
            )
        };
        row.child(badge(Icon::Cloud, Tone::Plain, p))
            .child(named(title, about, p))
            .child(cue(
                if running {
                    "Open Updates"
                } else {
                    "Preview online check"
                },
                p,
            ))
    }

    /// Each environment with its disk, how much it lists and when it was scanned; the row opens
    /// everything known about it.
    pub(super) fn env_rows(&self, picked: &[&EnvData], cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let now = now_ms();
        rows(
            p,
            picked.iter().enumerate().map(|(n, e)| {
                let r = model::env_row(e, now);
                let i = match (r.windows, e.env.kind) {
                    (true, _) => Icon::Windows,
                    (false, steward_core::EnvKind::Host) => Icon::Environments,
                    (false, steward_core::EnvKind::Wsl) => Icon::Terminal,
                };
                let disk = match r.disk {
                    Some((share, text)) => div()
                        .flex()
                        .items_center()
                        .gap(rems(0.7))
                        .when(!self.compact, |d| d.child(meter(share, p)))
                        .child(small(p).flex_none().child(text)),
                    None => small(p).child(if r.items.is_some() {
                        "Disk not measured"
                    } else {
                        ""
                    }),
                };
                let items = r
                    .items
                    .map_or("No inventory".into(), |n| model::plural(n, "item", "items"));
                let when = if self.scanning.is_some() && model::scanned_next(&self.settings, e) {
                    "Scanning…".to_string()
                } else {
                    r.when.clone()
                };
                let failed = (r.failed > 0).then(|| {
                    div().text_color(p.danger).child(model::plural(
                        r.failed,
                        "check failed",
                        "checks failed",
                    ))
                });
                self.row(
                    ElementId::Name(format!("env-{}-{n}", r.selector).into()),
                    format!("Environment {}", r.selector),
                    Msg::Open(Dialog::Environment(e.env.id.clone())),
                    cx,
                )
                .child(ident(i, p))
                .child(named(r.name, r.about, p))
                .child(
                    disk.flex_none()
                        .when(!self.compact, |d| d.w(relative(0.265))),
                )
                .child(
                    small(p)
                        .flex_none()
                        .text_right()
                        .when(!self.compact, |d| d.w(relative(0.12)))
                        .child(items),
                )
                .child(
                    small(p)
                        .flex_none()
                        .text_right()
                        .when(!self.compact, |d| d.w(relative(0.165)))
                        .child(when)
                        .children(failed),
                )
                .child(chevron(p))
            }),
        )
    }

    fn change_row(
        &self,
        id: impl Into<ElementId>,
        group: &model::ChangeGroup,
        name_env: bool,
        l: &model::ChangeLine,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        let id = id.into();
        let quiet = matches!(l.label, "No changes" | "Not compared");
        let selector = &group.selector;
        let mut about: Vec<String> = name_env.then(|| group.env.clone()).into_iter().collect();
        if l.label != "No changes" {
            about.push(l.label.into());
        }
        about.push(l.about.clone());
        let row = match &l.key {
            Some(key) => self
                .row(
                    id,
                    format!("{} {} ({selector})", l.label, l.name),
                    Msg::Open(Dialog::Component {
                        env: group.env_id.clone(),
                        key: key.clone(),
                    }),
                    cx,
                )
                .flex_wrap(),
            None => self.space_row(div().id(id), p).flex_wrap(),
        };
        row.child(ident(kind_icon(l.kind, &l.name), p))
            .child(
                named(l.name.clone(), about.join(" · "), p)
                    .min_w(rems(8.))
                    .when(quiet, |d| d.text_color(p.sub)),
            )
            .child(versions(l.from.as_deref(), l.to.as_deref(), p, cx).max_w(relative(0.6)))
            .children(l.key.is_some().then(|| chevron(p)))
    }

    /// Version changes first: they are what a scan is made for.
    fn recent_changes(&self, picked: &[&EnvData], cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let groups = model::change_groups(picked);
        let mut lines: Vec<(&model::ChangeGroup, &model::ChangeLine)> = groups
            .iter()
            .flat_map(|g| g.lines.iter().map(move |l| (g, l)))
            .filter(|(_, l)| !matches!(l.label, "No changes" | "Not compared"))
            .collect();
        lines.sort_by_key(|(_, l)| (l.from.is_none() || l.to.is_none()) as u8);
        // What the scans cannot say is said, not taken for "no changes".
        let skipped: Vec<String> = groups
            .iter()
            .flat_map(|g| {
                let lines = g.lines.iter().filter(|l| l.label == "Not compared");
                lines.map(|l| format!("{} ({})", l.name, g.env))
            })
            .collect();
        let single: Vec<String> = picked
            .iter()
            .filter(|e| e.changes.is_none())
            .map(|e| model::env_title(e))
            .collect();
        let mut gaps = Vec::new();
        if !skipped.is_empty() {
            gaps.push(format!("Not compared: {}.", skipped.join(", ")));
        }
        if !single.is_empty() && single.len() < picked.len() {
            gaps.push(format!("No earlier scan: {}.", single.join(", ")));
        }
        let gaps = gaps.join(" ");
        let body = if lines.is_empty() {
            let compared = picked.iter().any(|e| e.changes.is_some());
            panel(p).child(if !compared {
                empty(
                    "No earlier scan",
                    "Changes appear after another scan of this environment.",
                    p,
                )
            } else if gaps.is_empty() {
                empty(
                    "No changes",
                    "The latest scan found what the one before it found.",
                    p,
                )
            } else {
                empty("No changes in what could be compared", gaps.clone(), p)
            })
        } else {
            rows(
                p,
                lines
                    .iter()
                    .take(OVERVIEW_ROWS)
                    .enumerate()
                    .map(|(n, (g, l))| self.change_row(("recent", n), g, true, l, cx)),
            )
        };
        section(
            heading2("recent-changes", "Recent changes"),
            Some(self.go("view-changes", "View changes", Msg::Page(Page::Changes), cx)),
            body,
        )
        .when(!lines.is_empty() && !gaps.is_empty(), |d| {
            d.child(small(p).pt(rems(0.6)).child(gaps))
        })
    }

    /// A line that shows or hides a part of the page.
    pub(super) fn fold(
        &self,
        id: &'static str,
        label: String,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        let open = self.unfolded.contains(id);
        let i = if open { Icon::Down } else { Icon::Right };
        let line = self.control(id, Role::Button, label.clone(), Msg::Fold(id), cx);
        self.expands(line, open, Msg::Fold(id), cx)
            .flex()
            .items_center()
            .self_start()
            .gap(rems(0.6))
            .min_h(rems(2.2))
            .px(rems(0.45))
            .ml(rems(-0.45))
            .font_weight(theme::SEMIBOLD)
            .hover(move |s| s.bg(p.hover))
            .child(icon_sized(i, p.ink, 0.85))
            .child(label)
    }

    /// The questions the brief asks of an overview, each with its short answer.
    fn answers(&self, picked: &[&EnvData], cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let out =
            div()
                .mt(rems(1.2))
                .child(self.fold(ANSWERS, "More answers from this scan".into(), cx));
        if !self.unfolded.contains(ANSWERS) {
            return out;
        }
        let mut answers = model::overview(picked, self.updates());
        answers.extend(self.performance_answer());
        if let Some(d) = &self.data {
            let notes =
                model::action_notes(&d.history, &d.unfinished, self.acting.is_some(), picked);
            answers.push(model::awaiting(&d.plan, &d.prepared, &notes, picked));
        }
        let list = answers.into_iter().enumerate().map(|(n, a)| {
            let text = named(a.question, a.evidence.clone(), p);
            let answer = div()
                .flex_none()
                .max_w(relative(0.4))
                .text_right()
                .font_weight(theme::SEMIBOLD)
                .child(a.answer.clone());
            match a.page {
                Some(page) => self
                    .row(
                        ("answer", n),
                        format!("{} {}", a.question, a.answer),
                        Msg::Page(page),
                        cx,
                    )
                    .child(text)
                    .child(answer)
                    .child(chevron(p)),
                None => self
                    .space_row(div().id(("answer", n)), p)
                    .child(text)
                    .child(answer),
            }
        });
        out.child(rows(p, list).mt(rems(0.6)))
    }

    /// What needed attention after the last check, on Overview and Updates.
    fn attention_banner(&self, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let p = *cx.global::<Palette>();
        let text = model::attention_now(self.updates()?, self.last_check.as_ref()?)?;
        Some(
            super::ui::banner(p.warn, p)
                .id("attention-banner")
                .role(Role::Status)
                .aria_label(SharedString::from(format!("After the check: {text}")))
                .child(chip("After the check", p.warn, p))
                .child(div().flex_1().min_w_0().child(text)),
        )
    }

    pub(super) fn inventory(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let (total, per_kind) = self.counts;
        let all: usize = self
            .selection
            .pick(self.envs())
            .iter()
            .filter_map(|e| e.latest.as_ref())
            .map(|r| r.components.len())
            .sum();
        let count = |label: &str, n: usize| format!("{label}  {n}");
        let mut kinds = tabs(p).child(self.radio(
            "kind-all",
            "Kind All",
            count("All", total),
            self.kind.is_none(),
            Msg::Kind(None),
            cx,
        ));
        for (k, n) in model::KINDS.iter().zip(per_kind) {
            let label = model::kind_label(*k);
            kinds = kinds.child(self.radio(
                ElementId::Name(format!("kind-{}", k.as_str()).into()),
                format!("Kind {label}"),
                count(label, n),
                self.kind == Some(*k),
                Msg::Kind(Some(*k)),
                cx,
            ));
        }
        let choices = Column::ALL
            .iter()
            .filter(|c| **c != self.sort.column)
            .map(|c| Choice::new(c.title(), Msg::SortBy(*c)));
        let choices: Vec<Choice> = std::iter::once(Choice::new(
            self.sort.column.title(),
            Msg::SortBy(self.sort.column),
        ))
        .chain(choices)
        .collect();
        let way = if self.sort.ascending {
            ("Ascending", Icon::Up)
        } else {
            ("Descending", Icon::Down)
        };
        let order = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(rems(0.5))
            .child(self.sort_select(choices, cx))
            .child(
                self.button(
                    "sort-way",
                    format!("Sorted {}, change direction", way.0.to_lowercase()),
                    "",
                    Msg::SortBy(self.sort.column),
                    cx,
                )
                .px(rems(0.7))
                .child(icon_sized(way.1, p.ink, 1.)),
            );
        let about = format!(
            "{} of {} · {}",
            self.rows.len(),
            model::plural(all, "item", "items"),
            self.selection_name()
        );

        let height = p.pad * 2.
            + rems(1.45 + 0.13 + 0.89 * 1.5)
                .to_pixels(px(f32::from(self.settings.appearance.text_size)))
            + px(1.);
        let count = self.rows.len();
        let list = uniform_list(
            "inventory",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range
                    .filter_map(|ix| this.inventory_row(ix, height, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .flex_1()
        .track_scroll(&self.scroll);
        let body = panel(p)
            .id("inventory-list")
            .role(Role::List)
            .aria_label("Software")
            .aria_description("Up and Down move through the list, Enter opens an item")
            .track_focus(&self.list_focus)
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                this.inventory_key(e, window, cx);
            }));
        let bar = self.scroll.0.borrow().base_handle.clone();
        let mark = self.scroll_mark("inventory-mark", &bar, cx);
        let body = if self.rows.is_empty() {
            let why = if all == 0 {
                "The latest scan of this selection has no inventory."
            } else {
                "Try another name or location, or show every kind."
            };
            body.child(empty("No matching software", why, p))
        } else {
            body.relative().child(list).child(mark)
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap(rems(1.1))
            .pt(rems(1.8))
            .child(page_title("Software inventory", about, p, cx))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(rems(0.8))
                    .child(kinds)
                    .child(order),
            )
            .child(body)
            .into_any_element()
    }

    fn sort_select(&self, choices: Vec<Choice>, cx: &Context<Self>) -> Div {
        self.select("sort", "Sort by", choices, 0, cx)
    }

    fn inventory_row(
        &self,
        ix: usize,
        height: gpui::Pixels,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let p = *cx.global::<Palette>();
        let &(i, j) = self.rows.get(ix)?;
        let e = self.data.as_ref()?.envs.get(i)?;
        let c = e.latest.as_ref()?.components.get(j)?;
        let version = model::version_text(c);
        let place = c.location.clone().unwrap_or_else(|| model::found_via(c));
        let about = format!("{} · {}", model::env_title(e), model::kind_label(c.kind));
        let here = ix == self.cursor && self.focused.as_ref() == Some(&self.list_focus);
        let dialog = Dialog::Component {
            env: e.env.id.clone(),
            key: c.key.clone(),
        };
        // One line per cell; a long path keeps its end, which names the file.
        let line = small(p)
            .mt(rems(0.13))
            .flex()
            .whitespace_nowrap()
            .child(div().flex_none().child(format!("{about} · ")))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis_start()
                    .child(place.clone()),
            );
        let row = div()
            .id(("row", ix))
            .role(Role::ListItem)
            .aria_label(format!("{}, {version}, {about}, {place}", c.name))
            .aria_position_in_set(ix + 1)
            .aria_size_of_set(self.rows.len())
            .cursor_pointer()
            .hover(move |s| s.bg(p.hover))
            .active(move |s| s.bg(p.pressed))
            .when(here, |d| d.aria_active_descendant().shadow(p.ring_inside()))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.cursor = ix;
                this.handle(Msg::Open(dialog.clone()), window, cx);
            }));
        Some(
            self.space_row(row, p)
                .py(px(0.))
                .h(height)
                .overflow_hidden()
                .border_b_1()
                .border_color(p.line)
                .child(ident(kind_icon(Some(c.kind), &c.name), p))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .font_weight(theme::SEMIBOLD)
                                .child(c.name.clone()),
                        )
                        .child(line),
                )
                .child(
                    code(version, cx)
                        .flex_none()
                        .max_w(relative(0.42))
                        .truncate(),
                )
                .child(chevron(p)),
        )
    }

    /// The arrow keys in the inventory's list.
    fn inventory_key(
        &mut self,
        e: &KeyDownEvent,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let last = self.rows.len().saturating_sub(1);
        let to = match e.keystroke.key.as_str() {
            "enter" | "space" => {
                let at = self.rows.get(self.cursor).copied();
                let dialog = at.and_then(|(i, j)| {
                    let e = self.data.as_ref()?.envs.get(i)?;
                    let c = e.latest.as_ref()?.components.get(j)?;
                    Some(Dialog::Component {
                        env: e.env.id.clone(),
                        key: c.key.clone(),
                    })
                });
                if let Some(d) = dialog {
                    cx.stop_propagation();
                    self.handle(Msg::Open(d), window, cx);
                }
                return;
            }
            key => list_step(key, self.cursor, last),
        };
        let Some(to) = to else {
            return;
        };
        cx.stop_propagation();
        self.cursor = to;
        self.scroll
            .scroll_to_item(self.cursor, ScrollStrategy::Nearest);
        cx.notify();
    }

    pub(super) fn changes(&self, cx: &Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let groups = model::change_groups(&self.selection.pick(self.envs()));
        let about = format!(
            "The latest scan against the one before it · {}",
            self.selection_name()
        );
        div()
            .pt(rems(2.))
            .child(page_title("Changes", about, p, cx))
            .children(groups.into_iter().enumerate().map(|(i, g)| {
                let heading = heading2(("changes", i), g.env.clone());
                if g.lines.is_empty() {
                    let why = empty("Nothing to compare", g.when, p);
                    return section(heading, None, panel(p).child(why));
                }
                let list = g
                    .lines
                    .iter()
                    .enumerate()
                    .map(|(n, l)| {
                        let id = ElementId::Name(format!("change-{i}-{n}").into());
                        self.change_row(id, &g, false, l, cx)
                    })
                    .collect::<Vec<_>>();
                section(
                    heading,
                    Some(small(p).child(g.when.clone()).into_any_element()),
                    rows(p, list),
                )
                .when(g.more > 0, |d| {
                    d.child(small(p).pt(rems(0.6)).child(format!(
                        "… and {} more; `steward changes --env` lists them all.",
                        g.more
                    )))
                })
            }))
            .into_any_element()
    }

    pub(super) fn health(&self, cx: &Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let now = now_ms();
        let picked = self.selection.pick(self.envs());
        let open = model::attention(&picked);
        let unscanned: Vec<String> = picked
            .iter()
            .filter(|e| e.latest.is_none())
            .map(|e| model::env_title(e))
            .collect();
        let findings = if open.is_empty() {
            let scanned = picked.len() > unscanned.len();
            let why = if picked.iter().any(|e| !e.expected.is_empty()) {
                "Everything the latest scan found is marked as expected. It shows here again \
                 when it changes."
            } else {
                "The latest scan found nothing to look at."
            };
            panel(p).child(if scanned {
                empty("No open findings", why, p)
            } else {
                empty(
                    "Not scanned yet",
                    "Scan this environment to see its findings.",
                    p,
                )
            })
        } else {
            rows(
                p,
                open.iter()
                    .enumerate()
                    .map(|(n, a)| self.attention_row(a, ("health", n), cx)),
            )
        };
        let mut page = div()
            .pt(rems(2.))
            .child(page_title(
                "System health",
                format!(
                    "{} · {}",
                    model::health_summary(&picked, now),
                    self.selection_name()
                ),
                p,
                cx,
            ))
            .child(section(
                heading2("open-findings", "Open findings"),
                None,
                findings,
            ));
        let expected: Vec<Stateful<Div>> = picked
            .iter()
            .flat_map(|e| e.expected.iter().map(move |f| (*e, f)))
            .enumerate()
            .map(|(n, (e, f))| {
                let words = model::finding_words(f, e);
                let selector = e.env.selector();
                self.row(
                    ElementId::Name(format!("expected-{selector}-{}-{n}", f.id).into()),
                    format!("View {} ({selector})", words.title),
                    Msg::Open(Dialog::Finding {
                        env: e.env.id.clone(),
                        id: f.id.clone(),
                    }),
                    cx,
                )
                .child(badge(Icon::Ok, Tone::Plain, p))
                .child(named(
                    words.title,
                    format!("{} · Marked as expected", model::env_title(e)),
                    p,
                ))
                .child(cue("View finding", p))
            })
            .collect();
        if !expected.is_empty() {
            page = page.child(section(
                heading2("expected-findings", "Expected"),
                None,
                rows(p, expected),
            ));
        }
        let disks: Vec<Stateful<Div>> = picked
            .iter()
            .flat_map(|e| {
                let env = model::env_title(e);
                model::disk_lines(e)
                    .into_iter()
                    .map(move |(name, share, text)| (env.clone(), name, share, text))
            })
            .enumerate()
            .map(|(n, (env, name, share, text))| {
                self.space_row(div().id(("disk", n)), p)
                    .flex_wrap()
                    .child(ident(Icon::Disk, p))
                    .child(named(name, env, p).min_w(rems(10.)))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(rems(0.8))
                            .child(div().w(rems(9.)).flex().child(meter(share, p)))
                            .child(small(p).child(text)),
                    )
            })
            .collect();
        let disks = if disks.is_empty() {
            panel(p).child(empty(
                "Not measured",
                "The latest scan has no disk information.",
                p,
            ))
        } else {
            rows(p, disks)
        };
        page.child(section(heading2("disk-space", "Disk space"), None, disks))
            .when(!unscanned.is_empty(), |d| {
                d.child(
                    small(p)
                        .pt(rems(0.8))
                        .child(format!("Not scanned: {}", unscanned.join(", "))),
                )
            })
            .into_any_element()
    }

    pub(super) fn updates_page(&self, cx: &Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let picked = self.selection.pick(self.envs());
        let page = div()
            .pt(rems(2.))
            .child(page_title(
                "Updates",
                format!(
                    "Online checks run only after you review what will be sent. · {}",
                    self.selection_name()
                ),
                p,
                cx,
            ))
            .children(self.attention_banner(cx))
            .child(self.check_section(&picked, cx));
        let u = match self.data.as_ref().map(|d| &d.updates) {
            Some(Ok(u)) => u,
            Some(Err(e)) => {
                return page
                    .child(super::ui::banner(p.danger, p).child(format!(
                        "The updates could not be judged from the stored answers: {e}"
                    )))
                    .into_any_element();
            }
            None => return page.into_any_element(),
        };
        let items = model::of_envs(u, &picked);
        let groups = model::label_groups(&items);
        let ended = model::ended_lines(&items);
        // Every update group by its accessible name; an ended line can also be an update.
        let names: Vec<String> = groups
            .iter()
            .flat_map(|(_, rows)| rows)
            .map(|r| model::update_control_name(r.item))
            .chain(ended.iter().map(|r| model::ended_control_name(r.item)))
            .collect();
        let shown = self.shown_update(&names);
        // When what a component was judged from was scanned.
        let scanned = |j: &Judged| {
            let of = u.environments.iter();
            let mut of = of.filter(|(e, _)| *e == j.report.environment);
            of.next().map_or(0, |(_, at)| *at)
        };

        let mut page = page;
        for (i, (label, list)) in groups.iter().enumerate() {
            let mut body = panel(p);
            for (n, row) in list.iter().enumerate() {
                let from = (&u.evidence, scanned(row.item));
                body = body.child(self.update_group(Some(*label), row, shown, n == 0, from, cx));
            }
            let heading = heading2(("label", i), label.text());
            let count = small(p).child(model::plural(list.len(), "update", "updates"));
            page = page.child(section(heading, Some(count.into_any_element()), body));
        }
        if !ended.is_empty() {
            let mut body = panel(p);
            for (n, row) in ended.iter().enumerate() {
                let from = (&u.evidence, scanned(row.item));
                body = body.child(self.update_group(None, row, shown, n == 0, from, cx));
            }
            page = page.child(section(
                heading2("ended-lines", "Release lines past their end of support"),
                None,
                body,
            ));
        }
        if groups.is_empty() {
            let unanswered = model::never_answered(u, &picked);
            let (title, why) = if !model::checked(&items) {
                (
                    "Not checked online",
                    "This selection has no online answer from the last 7 days, so steward cannot \
                     say whether it is up to date. Check online shows what it sends first."
                        .to_string(),
                )
            } else if !unanswered.is_empty() {
                (
                    "Checked in part",
                    format!(
                        "No update has a label where steward has answers. It cannot say anything \
                         about {}: never checked online.",
                        unanswered.join(", ")
                    ),
                )
            } else {
                (
                    "No updates to review",
                    "No update of this selection has a label. Nothing newer was found for what \
                     steward could ask about; what it could not ask is listed below."
                        .to_string(),
                )
            };
            page = page.child(section(
                heading2("no-updates", "Results"),
                None,
                panel(p).child(empty(title, why, p)),
            ));
        }
        page.child(self.not_listed(&items, u, cx))
            .child(self.legend(cx))
            .into_any_element()
    }

    /// The one of the updates `names` whose evidence shows: the picked one, else the first.
    pub(super) fn shown_update<'a>(&'a self, names: &'a [String]) -> Option<&'a str> {
        match &self.update_sel {
            Some(name) if name.is_empty() || names.contains(name) => Some(name),
            _ => names.first().map(String::as_str),
        }
    }

    /// The environments a check covers, when they were last scanned and answered, and the
    /// button that opens the list of what it sends.
    fn check_section(&self, picked: &[&EnvData], cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let now = now_ms();
        let c = model::checkable(self.envs(), &self.selection);
        let mut lines: Vec<String> = c
            .names
            .iter()
            .map(|(selector, name)| {
                let scanned = picked
                    .iter()
                    .find(|e| e.env.selector() == *selector)
                    .and_then(|e| e.latest.as_ref())
                    .map_or(String::new(), |r| {
                        format!("scan of {}; ", model::utc(r.started_at_ms))
                    });
                let oldest = self.updates().and_then(|u| {
                    u.items
                        .iter()
                        .filter(|i| i.report.environment == *selector)
                        .filter_map(|i| i.answered_ms)
                        .min()
                });
                let answered = match oldest {
                    Some(ms) => format!("oldest answer used {}", model::ago(now, ms)),
                    None => "never checked online".into(),
                };
                format!("{name}: {scanned}{answered}")
            })
            .collect();
        lines.extend(
            c.old_scans
                .iter()
                .map(|n| format!("{n}: Scan again so its updates can be judged.")),
        );
        let last = self
            .updates()
            .and_then(|u| model::last_answer_ms(&model::of_envs(u, picked), u));
        let (title, control) = match &self.check {
            CheckState::Running {
                started,
                stop,
                repository,
            } => {
                let what = repository
                    .as_ref()
                    .map_or(String::new(), |r| format!(" the repository {r}"));
                let title = if stop.load(std::sync::atomic::Ordering::SeqCst) {
                    "Stopping: waiting for requests already sent".to_string()
                } else {
                    format!("Checking{what}… {} s", started.elapsed().as_secs())
                };
                let stop =
                    self.button("stop-check", "Stop check", "Stop check", Msg::StopCheck, cx);
                (title, stop)
            }
            _ => {
                let why = model::refused(Op::Check, &self.busy()).or_else(|| {
                    c.selectors
                        .is_empty()
                        .then_some("Nothing here can be checked.")
                });
                let title = last.map_or("No answer from the last 7 days".to_string(), |ms| {
                    format!("Last answer {}", model::ago(now, ms))
                });
                let check = self.primary("check", "Check online", "Check online…", Msg::Check, cx);
                (title, unavailable(check, why))
            }
        };
        let row = self
            .space_row(div(), p)
            .flex_wrap()
            .child(badge(Icon::Cloud, Tone::Plain, p))
            .child(
                named(
                    title,
                    div()
                        .flex()
                        .flex_col()
                        .children(lines.into_iter().map(|l| div().child(l))),
                    p,
                )
                .min_w(rems(16.)),
            )
            .child(control);
        section(
            heading2("online-check", "Online check"),
            None,
            panel(p).child(row),
        )
        .child(small(p).pt(rems(0.6)).child(
            "Labels come from the latest scan and the answers of the last 7 days. Check online \
             shows everything it would send; nothing is sent before you press Send this list.",
        ))
    }

    /// One update group with its evidence under it when it is the one shown. `label` is `None`
    /// for a release line past its end of support. `from`: the stored answers, and when the scan or
    /// the repository's reading it was judged from was made.
    pub(super) fn update_group(
        &self,
        label: Option<Label>,
        row: &UpdateRow,
        shown: Option<&str>,
        first: bool,
        from: (&HashMap<i64, Evidence>, i64),
        cx: &Context<Self>,
    ) -> Div {
        let p = *cx.global::<Palette>();
        let j = row.item;
        let (name, tone, why) = match label {
            Some(l) => (
                model::update_control_name(j),
                label_tone(l),
                j.verdict
                    .reasons
                    .first()
                    .map_or(String::new(), |r| r.text.clone()),
            ),
            None => (
                model::ended_control_name(j),
                Tone::Notice,
                j.out_of_support().map_or(String::new(), |s| {
                    format!(
                        "support {} {}, according to endoflife.date",
                        s.line,
                        check::support_text(s)
                    )
                }),
            ),
        };
        let on = shown == Some(name.as_str());
        let r = &j.report;
        let title = if j.is_os() {
            r.name.clone()
        } else {
            r.package.clone()
        };
        let mut about: Vec<String> = match &r.dependency {
            // Its page names the repository.
            Some(d) => (d.project != "." && row.installs == 1)
                .then(|| d.project.clone())
                .into_iter()
                .collect(),
            None => vec![self.env_label(&r.environment)],
        };
        if !j.is_os() {
            about.push(r.ecosystem.clone());
        }
        if row.installs > 1 {
            about.push(format!("{} {}", row.installs, model::places_word(j)));
        }
        about.extend(updates::requirement_note(r));
        about.push(why);
        let select = Msg::SelectUpdate(if on { String::new() } else { name.clone() });
        let head = self.row(
            ElementId::Name(format!("update-{name}").into()),
            name,
            select.clone(),
            cx,
        );
        let head = self
            .expands(head, on, select, cx)
            .flex_wrap()
            .child(badge(Icon::Updates, tone, p))
            .child(named(title, about.join(" · "), p).min_w(rems(12.)))
            .when(row.low, |d| d.child(low_tag(p)))
            .child(
                versions(
                    Some(&r.installed)
                        .filter(|v| !v.is_empty())
                        .map(String::as_str),
                    j.verdict.version.as_deref(),
                    p,
                    cx,
                )
                .max_w(relative(0.5)),
            )
            .child(icon_sized(
                if on { Icon::Up } else { Icon::Down },
                p.ink,
                1.,
            ));
        div()
            .when(!first, |d| d.border_t_1().border_color(p.line))
            .child(head)
            .when(on, |d| {
                d.child(
                    self.evidence(row, from, cx)
                        .border_t_1()
                        .border_color(p.line),
                )
            })
    }

    /// Everything `steward explain` shows about one update group.
    fn evidence(
        &self,
        row: &UpdateRow,
        (cited, from_ms): (&HashMap<i64, Evidence>, i64),
        cx: &Context<Self>,
    ) -> Div {
        let p = *cx.global::<Palette>();
        let now = now_ms();
        let j = row.item;
        let e = updates::explanation(j, row.installs, cited, from_ms);
        let title = model::update_title(j, row.installs);
        let part = |id: &'static str, text: &'static str| heading3(id, text).pt(rems(0.2));
        let mut out = detail().child(
            div()
                .id("evidence-heading")
                .role(Role::Heading)
                .aria_level(3)
                .aria_label(SharedString::from(format!("Evidence: {title}")))
                .flex()
                .flex_wrap()
                .items_center()
                .gap(rems(0.7))
                .child(match e.label {
                    Some(l) => label_chip(l, row.low, p),
                    None => chip("No newer version known", p.sub, p),
                })
                .when(row.low, |d| d.child(low_tag(p)))
                .child(div().min_w_0().font_weight(theme::SEMIBOLD).child(title)),
        );
        // What steward can do about it, when the plan has an action for this very component. A repository's
        // package never has one.
        let data = self.data.as_ref().filter(|_| e.dependency.is_none());
        let action = data.and_then(|d| {
            let plan = d.plan.as_ref().ok()?;
            plan.actions
                .iter()
                .find(|a| a.environment == j.report.environment && a.key == j.report.key)
        });
        let reasons = e.reasons.iter().map(|r| {
            let mut marks: Vec<String> = r.sources.iter().map(usize::to_string).collect();
            if r.from_scan {
                marks.push("scan".into());
            }
            let marks = if marks.is_empty() {
                String::new()
            } else {
                format!(" [{}]", marks.join(", "))
            };
            div()
                .flex()
                .gap(rems(0.6))
                .child(div().flex_none().text_color(p.accent).child("•"))
                .child(div().flex_1().min_w_0().child(format!("{}{marks}", r.text)))
        });
        out = out
            .child(part("why", "Why this label"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(rems(0.35))
                    .max_w(rems(50.))
                    .children(reasons)
                    .when(e.label.is_none(), |d| d.child("Nothing to decide.")),
            )
            .children(action.map(|a| {
                let label = if a.status == Status::PreparedForApproval {
                    "Review action"
                } else {
                    "See the action"
                };
                self.button(
                    "update-action",
                    format!("Review action {}", a.id),
                    label,
                    Msg::Review(a.id.clone()),
                    cx,
                )
                .self_start()
            }));
        if let Some(d) = &e.dependency {
            let named = d.reference.as_ref().map(|(r, v)| match v {
                Some(v) => format!("{r}, which is {v} by GitHub's tags"),
                None => r.clone(),
            });
            let (newest, locked) = match &named {
                Some(_) => (
                    "Newest version GitHub lists",
                    "Advisories on the used version",
                ),
                None => (
                    "Latest version of its registry",
                    "Advisories on the locked version",
                ),
            };
            let known = [
                ("The files name", &named),
                ("Newest version its requirements allow", &d.allowed),
                (newest, &d.newest),
            ];
            let known = known
                .into_iter()
                .filter_map(|(what, v)| Some(format!("{what}: {}", v.as_ref()?)));
            out = out
                .child(part("required-by", "Asked for by"))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .text_size(theme::SMALL)
                        .children(self.repos.asked_for_by(j).into_iter().map(|u| code(u, cx)))
                        .children(known),
                )
                .child(part("locked", locked))
                .children(match d.advisories.as_deref() {
                    None => vec![small(p).child("Not known; the reasons above say why.")],
                    Some([]) => vec![small(p).child(
                        "No listed advisory covers it. That is not proof that there is none.",
                    )],
                    Some(all) => all
                        .iter()
                        .map(|a| div().text_size(theme::SMALL).child(a.clone()))
                        .collect(),
                });
        }
        if let Some(d) = &e.dimensions {
            let age = d.age_days.map_or("not known".into(), |n| {
                model::plural(n.max(0) as usize, "day", "days")
            });
            let facts = [
                ("Security", d.security.clone()),
                ("Stability", d.stability.clone()),
                ("Breaking changes", d.breaking_changes.clone()),
                ("Rollback", d.rollback.clone()),
                ("Confidence", d.confidence.clone()),
                ("Age", age),
            ];
            out = out
                .child(
                    div()
                        .grid()
                        .grid_cols(if self.narrow { 2 } else { 3 })
                        .gap_x(rems(1.5))
                        .gap_y(rems(0.8))
                        .py(rems(0.4))
                        .children(facts.into_iter().map(|(what, value)| {
                            let low = what == "Confidence" && row.low;
                            div()
                                .min_w_0()
                                .pt(rems(0.5))
                                .border_t_1()
                                .border_color(if low { p.warn } else { p.line })
                                .when(low, |d| d.border_dashed())
                                .child(small(p).child(what))
                                .child(div().child(value))
                        })),
                )
                .child(small(p).child(format!("Not judged, no source: {}", NOT_JUDGED.join(", "))));
        }
        for f in &e.failed {
            let on = format_day(f.failed_at_ms);
            let what = if f.asked {
                format!("The last attempt to ask {} on {on} failed", f.source)
            } else {
                format!("The check on {on} did not ask {}", f.source)
            };
            out = out.child(div().text_color(p.warn).child(format!(
                "{what} ({}); this uses its answer of {}.",
                f.why,
                format_day(f.answer_retrieved_ms)
            )));
        }
        if let Some(s) = j.out_of_support() {
            out = out.child(div().text_color(p.warn).child(format!(
                "Release line past its end of support, according to endoflife.date: {} {}",
                s.line,
                check::support_text(s)
            )));
        }
        if let Some(s) = &e.support {
            out = out.child(div().child(format!(
                "Support, according to endoflife.date: {} {}",
                s.line,
                check::support_text(s)
            )));
        }
        for (id, title, notes) in [
            ("fixes", "Advisories it fixes", &e.fixes),
            ("brings", "Advisories it brings", &e.brings),
        ] {
            if notes.is_empty() {
                continue;
            }
            out = out.child(part(id, title)).children(notes.iter().map(|a| {
                let mut line = a.id.clone();
                if let Some(s) = &a.summary {
                    line.push_str(&format!(": {s}"));
                }
                if !a.aliases.is_empty() {
                    line.push_str(&format!(" (also {})", a.aliases.join(", ")));
                }
                div().text_size(theme::SMALL).child(line)
            }));
        }
        if let Some(notes) = &e.notes {
            out = out
                .child(part("notes", "Release notes"))
                .child(if model::openable(&notes.url) {
                    self.control(
                        "release-notes",
                        Role::Link,
                        format!("Open release notes {}", notes.tag),
                        Msg::OpenUrl(notes.url.clone()),
                        cx,
                    )
                    .self_start()
                    .text_color(p.accent)
                    .underline()
                    .child(format!("{} on GitHub: {}", notes.tag, notes.url))
                    .into_any_element()
                } else {
                    div()
                        .child(format!("{}: {}", notes.tag, notes.url))
                        .into_any_element()
                });
            let text = cited.get(&notes.evidence).and_then(|ev| ev.text.as_deref());
            if let Some(text) = text {
                let (shown, cut) = model::capped(text, MAX_NOTES_CHARS);
                out = out
                    .child(
                        div()
                            .id("notes-text")
                            .max_h(rems(18.))
                            .overflow_y_scroll()
                            .px(rems(1.))
                            .py(rems(0.75))
                            .rounded(px(6.))
                            .bg(p.rail)
                            .text_size(theme::SMALL)
                            .child(shown),
                    )
                    .when(cut, |d| {
                        d.child(small(p).child(format!(
                            "Cut at {MAX_NOTES_CHARS} characters; the link has all of it."
                        )))
                    });
            }
        } else if let Some(why) = &e.notes_missing {
            out = out.child(div().child(format!("Release notes: none, {why}")));
        }
        out = out.child(self.fold(
            SOURCES,
            format!("Evidence and sources ({})", e.sources.len() + 1),
            cx,
        ));
        if self.unfolded.contains(SOURCES) {
            out = out.child(
                small(p)
                    .flex()
                    .flex_col()
                    .gap(rems(0.3))
                    .child(format!(
                        "{} of {}",
                        if e.dependency.is_some() {
                            "[reading] steward repo scan"
                        } else {
                            "[scan] steward scan"
                        },
                        model::utc(e.scanned_ms)
                    ))
                    .children(e.sources.iter().map(|s| {
                        let about = s.about.as_ref().map(|a| format!(" about {a}"));
                        div().child(format!(
                            "[{}] {}{} ({}, retrieved {}): {}",
                            s.number,
                            s.title,
                            about.unwrap_or_default(),
                            s.kind,
                            model::ago(now, s.retrieved_at_ms),
                            s.url
                        ))
                    })),
            );
        }
        out.when(e.dependency.is_none(), |d| {
            d.child(small(p).child(
                "Actions lists the update steward can run for you after your yes, or the command \
                 to run yourself; Policies says what decides which.",
            ))
        })
    }

    /// What has no newer version known and what no source is asked about.
    fn not_listed(&self, items: &[&Judged], u: &Updates, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let current = items.iter().filter(|i| i.verdict.label.is_none()).count();
        let left_out: usize = u.not_asked.iter().map(|n| n.names.len()).sum();
        let out = div().mt(rems(1.2)).child(self.fold(
            NO_NEWER,
            format!("Not listed above ({})", current + left_out),
            cx,
        ));
        if !self.unfolded.contains(NO_NEWER) {
            return out;
        }
        // NotAsked has no environment, so the count is never of one environment alone.
        let left_out = match self.selection {
            Selection::All => format!("{left_out} components no source is asked about:"),
            Selection::Env(_) => {
                format!("{left_out} components in all environments: no source is asked about them:")
            }
        };
        out.child(
            panel(p).mt(rems(0.6)).child(
                detail()
                    .gap(rems(0.5))
                    .child(format!("No newer version known: {current}"))
                    .child(left_out)
                    .children(u.not_asked.iter().map(|n| {
                        small(p)
                            .pl(rems(1.))
                            .child(format!("{}: {}", n.reason, n.names.len()))
                    })),
            ),
        )
    }

    /// The seven labels with one line each.
    pub(super) fn legend(&self, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let out = div()
            .mt(rems(0.3))
            .child(self.fold(LEGEND, "What the labels mean".into(), cx));
        if !self.unfolded.contains(LEGEND) {
            return out;
        }
        let line = |chip: Div, text: &'static str| {
            div()
                .flex()
                .flex_wrap()
                .items_start()
                .gap(rems(0.8))
                .child(div().flex().flex_none().w(rems(16.)).child(chip))
                .child(div().flex_1().min_w(rems(16.)).child(text))
        };
        out.child(
            panel(p).mt(rems(0.6)).child(
                detail()
                    .gap(rems(0.7))
                    .children(
                        Label::ALL
                            .into_iter()
                            .map(|l| line(label_chip(l, false, p), meaning(l))),
                    )
                    .child(line(
                        div()
                            .flex()
                            .items_center()
                            .gap(rems(0.5))
                            .child(label_chip(Label::SafeToUpdate, true, p))
                            .child(low_tag(p)),
                        "A dashed outline: part of the label rests on a community report alone, \
                         or is missing.",
                    )),
            ),
        )
    }

    /// One action or reinstall of the plan; the row opens its disclosure. `brief` leaves out
    /// which policy decided it.
    fn action_row(
        &self,
        row: &model::ActionRow,
        d: &Data,
        brief: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        let id = row.id.clone();
        let refused = row
            .prepared
            .then(|| d.prepared.get(&id))
            .flatten()
            .and_then(|r| r.as_ref().err());
        let mut about = vec![
            self.env_label(&row.environment),
            row.manager.to_string(),
            row.label.clone(),
        ];
        if row.prepared {
            about.push("Approval required".into());
        }
        let lines = div()
            .child(about.join(" · "))
            .children((!row.prepared).then(|| div().child(row.line.clone())))
            .children(
                row.policy
                    .clone()
                    .filter(|_| !brief)
                    .map(|t| div().child(t)),
            )
            .children(row.authorization.clone().map(|t| div().child(t)))
            .children(refused.map(|why| div().text_color(p.danger).child(why.clone())));
        let icon = if row.prepared {
            badge(Icon::Actions, Tone::Plain, p)
        } else {
            ident(Icon::Actions, p)
        };
        self.row(
            ElementId::Name(format!("review-{id}").into()),
            format!("Review action {id}"),
            Msg::Review(id.clone()),
            cx,
        )
        .flex_wrap()
        .child(icon)
        .child(named(row.package.clone(), lines, p).min_w(rems(14.)))
        .child(versions(Some(&row.installed), Some(&row.target), p, cx).max_w(relative(0.5)))
        .child(cue(
            if row.prepared {
                "Review action"
            } else {
                "View details"
            },
            p,
        ))
    }

    /// The plan's actions in the selection, as `steward plan` lists them; the running or last
    /// action; the action history.
    pub(super) fn actions_page(&self, cx: &Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let picked = self.selection.pick(self.envs());
        let selectors: Vec<String> = picked.iter().map(|e| e.env.selector()).collect();
        let mut page = div()
            .pt(rems(2.))
            .child(page_title(
                "Maintenance actions",
                format!(
                    "Nothing runs before you approve its exact command. · {}",
                    self.selection_name()
                ),
                p,
                cx,
            ))
            .children(self.run_section(cx));
        let Some(d) = &self.data else {
            return page.into_any_element();
        };
        let notes = model::action_notes(&d.history, &d.unfinished, self.acting.is_some(), &picked);
        if !notes.is_empty() {
            let list = notes.into_iter().enumerate().map(|(n, text)| {
                self.space_row(div().id(("note", n)), p)
                    .child(badge(Icon::Alert, Tone::Notice, p))
                    .child(div().flex_1().min_w_0().child(text))
            });
            page = page.child(section(
                heading2("action-notes", "In doubt"),
                None,
                rows(p, list),
            ));
        }
        page = match &d.plan {
            Err(e) => page.child(super::ui::banner(p.danger, p).child(e.clone())),
            Ok(plan) => {
                let groups = model::action_groups(plan, &selectors);
                let counts = model::plan_counts(plan, &self.selection);
                let mut out = page;
                for (i, (heading, list)) in groups.iter().enumerate() {
                    out = out.child(section(
                        heading2(("action-group", i), *heading),
                        Some(
                            small(p)
                                .child(model::plural(list.len(), "action", "actions"))
                                .into_any_element(),
                        ),
                        rows(p, list.iter().map(|r| self.action_row(r, d, false, cx))),
                    ));
                }
                if groups.is_empty() {
                    let why = if plan.actions.is_empty()
                        && plan.reinstalls.is_empty()
                        && counts.is_empty()
                    {
                        "No update has a label yet. Scan, then check online on Updates."
                    } else {
                        "No action in this selection."
                    };
                    out = out.child(section(
                        heading2("no-actions", "Awaiting approval"),
                        None,
                        panel(p).child(empty("Nothing to approve", why, p)),
                    ));
                }
                let note = match &d.policy {
                    Ok(policy) => policy::note(&policy::path(&self.config), policy.exists),
                    Err(e) => e.clone(),
                };
                out.child(
                    small(p)
                        .pt(rems(0.8))
                        .flex()
                        .flex_col()
                        .gap(rems(0.3))
                        .children(counts.into_iter().map(|c| div().child(c)))
                        .child(format!(
                            "{note}. steward runs an action only after you press Approve and run \
                             under its disclosure, or `steward maintain` in a terminal runs the \
                             ones an authorization covers after one yes for the list; it runs \
                             npm, pipx and uv with your user rights, one at a time, and records \
                             every step in the action history."
                        )),
                )
            }
        };
        page.child(self.history_section(&selectors, d, cx))
            .into_any_element()
    }

    /// The running action with its elapsed seconds, Cancel until its command starts and its
    /// live output; afterwards how it ended. Both stay until the next action starts.
    fn run_section(&self, cx: &Context<Self>) -> Option<Div> {
        let p = *cx.global::<Palette>();
        let (id, status) = match (&self.acting, &self.action_result) {
            (Some(a), _) => {
                let mut status = div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(rems(0.8))
                    .child(
                        div()
                            .text_color(p.sub)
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
                            .text_color(p.sub)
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
        let output: Vec<String> = self.output.iter().cloned().collect();
        Some(section(
            heading2("action-run", SharedString::from(format!("Action {id}"))),
            None,
            panel(p).border_color(p.accent).child(
                detail()
                    .child(status)
                    .child(
                        block(p, cx)
                            .id("action-output")
                            .max_h(rems(17.))
                            .overflow_y_scroll()
                            .child(if output.is_empty() {
                                "No output.".to_string()
                            } else {
                                output.join("\n")
                            }),
                    )
                    .child(small(p).child(format!(
                        "The last {} lines of the command's output, cleaned; steward does not \
                         store them.",
                        model::MAX_OUTPUT_LINES
                    ))),
            ),
        ))
    }

    /// The action history of the selection, one row per run, with a filter by newest state.
    fn history_section(&self, selectors: &[String], d: &Data, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let lines = model::history_lines(&d.history, selectors, self.history_filter);
        let filters = HistoryFilter::ALL.iter().fold(tabs(p), |g, f| {
            g.child(self.radio(
                ElementId::Name(format!("history-{}", f.name()).into()),
                format!("History state {}", f.name()),
                f.name(),
                self.history_filter == *f,
                Msg::HistoryState(*f),
                cx,
            ))
        });
        let body = if lines.is_empty() {
            panel(p).child(if self.history_filter == HistoryFilter::All {
                empty(
                    "No actions recorded",
                    "Approved, completed and interrupted actions appear here.",
                    p,
                )
            } else {
                empty(
                    "No action with this state",
                    "Choose All to see every one.",
                    p,
                )
            })
        } else {
            rows(
                p,
                lines.into_iter().enumerate().map(|(n, l)| {
                    use steward_store::ActionState as S;
                    let (i, tone) = match l.states.last().map(|(s, _)| *s) {
                        Some(S::Verified) => (Icon::Circle, Tone::Plain),
                        Some(S::Failed | S::Interrupted) => (Icon::Alert, Tone::Error),
                        _ => (Icon::Info, Tone::Notice),
                    };
                    let about = format!("{} · {}", self.env_label(&l.environment), l.text());
                    self.space_row(div().id(("run", n)), p)
                        .flex_wrap()
                        .child(badge(i, tone, p))
                        .child(named(l.title.clone(), about, p).min_w(rems(14.)))
                        .child(code(l.action_id.clone(), cx).flex_none().text_color(p.sub))
                }),
            )
        };
        section(
            heading2("action-history", "Action history"),
            None,
            div()
                .flex()
                .flex_col()
                .items_start()
                .gap(rems(0.7))
                .child(filters)
                .child(body.w_full()),
        )
        .child(small(p).pt(rems(0.6)).child(
            "Newest first; one row per run of an action. The history is append-only: steward \
             never changes or removes a row.",
        ))
    }

    /// `policies.json` as steward reads it: the rules in precedence order and the actions each
    /// decides. Read-only.
    pub(super) fn policies_page(&self, cx: &Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let page = div().pt(rems(2.)).child(page_title(
            "Maintenance policies",
            "Read-only in this window. Policies decide what steward may prepare.".into(),
            p,
            cx,
        ));
        let Some(d) = &self.data else {
            return page.into_any_element();
        };
        let path = policy::path(&self.config);
        let policy = match &d.policy {
            Ok(policy) => policy,
            Err(e) => {
                let why = named(
                    e.clone(),
                    "steward plans and runs nothing while the policy file is invalid; scans, \
                     checks and labels keep working.",
                    p,
                );
                return page
                    .child(super::ui::banner(p.danger, p).child(why))
                    .child(self.authorizations(d, cx))
                    .into_any_element();
            }
        };
        let (list, unmatched) = model::policy_rules(policy, d.plan.as_ref().ok());
        let body = if list.is_empty() {
            panel(p).child(empty(
                "No rules",
                "Without a matching rule steward recommends a command and prepares nothing for \
                 approval.",
                p,
            ))
        } else {
            rows(
                p,
                list.into_iter().map(|r| {
                    self.rule_row(r.text, r.actions, "Decides no action of the plan.", cx)
                }),
            )
        };
        let unmatched = match &d.plan {
            Ok(_) => div().child(format!(
                "{} no rule matches, so they get Level {}.",
                model::plural(unmatched, "action of the plan", "actions of the plan"),
                policy::DEFAULT_LEVEL
            )),
            Err(e) => div().text_color(p.danger).child(e.clone()),
        };
        page.child(section(
            heading2("policy-rules", "Rules"),
            Some(small(p).child("The most specific first").into_any_element()),
            body,
        ))
        .child(
            small(p)
                .pt(rems(0.8))
                .flex()
                .flex_col()
                .gap(rems(0.3))
                .child(format!(
                    "{}. Default level: Level {}. Nothing in this window writes the file; edit \
                     it, then open this page again.",
                    policy::note(&path, policy.exists),
                    policy::DEFAULT_LEVEL
                ))
                .child(policy::PRECEDENCE)
                .child(unmatched),
        )
        .child(self.authorizations(d, cx))
        .into_any_element()
    }

    fn rule_row(
        &self,
        text: String,
        actions: Vec<String>,
        none: &'static str,
        cx: &Context<Self>,
    ) -> Div {
        let p = *cx.global::<Palette>();
        let about = div()
            .flex()
            .flex_col()
            .when(actions.is_empty(), |d| d.child(none))
            .children(actions.into_iter().map(|a| code(a, cx).text_color(p.sub)));
        self.space_row(div(), p)
            .items_start()
            .child(ident(Icon::Policies, p))
            .child(named(text, about, p))
    }

    /// `authorizations.json` as steward reads it: each standing authorization with its state and
    /// what it covers. Read-only.
    fn authorizations(&self, d: &Data, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let path = authorize::path(&self.config);
        let heading = heading2("authorizations", "Standing authorizations");
        let auths = match &d.authorizations {
            Ok(a) => a,
            Err(e) => {
                let why = empty(
                    "The authorization file is invalid",
                    format!(
                        "{e}. steward plans and runs nothing while it is; scans, checks and \
                         labels keep working."
                    ),
                    p,
                );
                return section(heading, None, panel(p).border_color(p.danger).child(why));
            }
        };
        let lines = model::authorization_lines(auths, d.plan.as_ref().ok(), now_ms());
        let body = if lines.is_empty() {
            panel(p).child(empty(
                "None active",
                "Create and revoke them in a terminal with `steward authorization add` and \
                 `steward authorization revoke`.",
                p,
            ))
        } else {
            rows(
                p,
                lines.into_iter().map(|l| {
                    self.rule_row(
                        l.text,
                        l.actions,
                        "No action of the plan is in its scope.",
                        cx,
                    )
                }),
            )
        };
        section(
            heading,
            Some(small(p).child("Level 3").into_any_element()),
            body,
        )
        .child(small(p).pt(rems(0.8)).child(format!(
            "{}. An authorization covers an action a policy prepared for approval in its scope, \
             with a label it names and at most a minor-version jump, until it expires; `steward \
             maintain` in a terminal runs those after one yes for the list. Nothing in this \
             window writes the file or runs them: create and revoke them with `steward \
             authorization add` and `steward authorization revoke`.",
            authorize::note(&path, auths.exists)
        )))
    }
}

/// Where a key moves the arrow keys' place in a list from `at`; `None` for any other key.
pub(super) fn list_step(key: &str, at: usize, last: usize) -> Option<usize> {
    let to = match key {
        "down" => at + 1,
        "up" => at.saturating_sub(1),
        "pagedown" => at + 8,
        "pageup" => at.saturating_sub(8),
        "home" => 0,
        "end" => last,
        _ => return None,
    };
    Some(to.min(last))
}

fn label_tone(l: Label) -> Tone {
    match l {
        Label::SecurityUpdateRecommended | Label::SkipThisRelease => Tone::Error,
        Label::ManualMigrationRequired | Label::UpdateWithCaution => Tone::Notice,
        Label::SafeToUpdate | Label::WaitForFurtherValidation | Label::InsufficientInformation => {
            Tone::Plain
        }
    }
}

/// A label's chip. With low confidence it is dashed and muted, so it never looks as certain as
/// the others.
fn label_chip(label: Label, low: bool, p: Palette) -> Div {
    let color = match label {
        Label::WaitForFurtherValidation | Label::InsufficientInformation => p.sub,
        l => label_tone(l).color(p),
    };
    let c = chip(label.text(), if low { p.sub } else { color }, p);
    if low {
        c.border_dashed().font_weight(FontWeight::NORMAL)
    } else {
        c
    }
}

fn low_tag(p: Palette) -> Div {
    small(p).flex_none().italic().child("low confidence")
}

fn meaning(l: Label) -> &'static str {
    match l {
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
    }
}

pub(super) fn finding_icon(id: &str) -> Icon {
    match id {
        "path.missing_entries" => Icon::Folder,
        "disk.low_free_space" => Icon::Disk,
        "wsl.config" => Icon::Terminal,
        _ => Icon::Info,
    }
}

/// How bad a finding is, for the mark of its dialog.
pub(super) fn severity_tone(s: Severity) -> Tone {
    match s {
        Severity::Warning | Severity::Notice => Tone::Notice,
        Severity::Info => Tone::Plain,
    }
}
