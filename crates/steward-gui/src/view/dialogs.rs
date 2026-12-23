//! The dialogs: a finding with its evidence, one component, one environment, the list of what an
//! online check sends, and the disclosure of an action with Approve and run.

use gpui::{AnyElement, Context, Div, ElementId, Role, SharedString, div, prelude::*, rems};
use steward_app::check;
use steward_core::CapabilityStatus;
use steward_core::text::now_ms;

use super::pages::{finding_icon, severity_tone};
use super::ui::{
    Tone, badge, block, code, heading3, meter, named, over, panel, rows, small, unavailable,
    versions,
};
use super::{CheckState, Dialog, Listed, Msg, Root};
use crate::assets::Icon;
use crate::model::repositories::Known;
use crate::model::{self, EnvData, Op, Page, Selection};
use crate::theme::{self, Palette};

/// Widths of a dialog, in lines of text: for a question, and for something to read through.
const SMALL: f32 = 36.;
const WIDE: f32 = 46.;

impl Root {
    /// The dialog that is open.
    pub(super) fn open_dialog(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if let Some(id) = &self.review {
            return Some(self.action_dialog(id, cx));
        }
        match &self.check {
            CheckState::Planning => {
                let p = *cx.global::<Palette>();
                let body = div().child(
                    div()
                        .text_color(p.sub)
                        .child("Preparing the list of what a check sends. Nothing has been sent."),
                );
                return Some(self.dialog("Preview online check", body, None, WIDE, cx));
            }
            CheckState::Listed(l) => return Some(self.check_dialog(l, cx)),
            CheckState::Idle | CheckState::Running { .. } => {}
        }
        Some(match self.dialog.as_ref()? {
            Dialog::Navigation => self.navigation_dialog(cx),
            Dialog::Finding { env, id } => self.finding_dialog(env, id, cx),
            Dialog::Failed { env, id } => self.failed_dialog(env, id, cx),
            Dialog::Component { env, key } => self.component_dialog(env, key, cx),
            Dialog::Environment(env) => self.environment_dialog(env, cx),
            Dialog::Known { title, facts } => self.known_dialog(title.clone(), facts.clone(), cx),
            Dialog::DeleteTheme(name) => self.delete_theme_dialog(name, cx),
            Dialog::ResetAppearance => self.reset_appearance_dialog(cx),
        })
    }

    fn env(&self, id: &str) -> Option<&EnvData> {
        self.envs().iter().find(|e| e.env.id == id)
    }

    pub(super) fn close_button(&self, label: &'static str, cx: &Context<Self>) -> AnyElement {
        // The cross at the top is "Close" already; two controls never share a name.
        self.button(
            "dialog-cancel",
            if label == "Close" { "Done" } else { label },
            label,
            Msg::CloseDialog,
            cx,
        )
        .into_any_element()
    }

    /// What a dialog says when a newer scan no longer has what it was opened for.
    fn gone(&self, cx: &Context<Self>) -> AnyElement {
        let body = div().child("The latest data no longer has it. Close this and look again.");
        self.dialog("No longer there", body, None, SMALL, cx)
    }

    fn navigation_dialog(&self, cx: &Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let body = Page::GROUPS
            .iter()
            .fold(div(), |d, (name, pages)| {
                d.child(over(name, p)).child(
                    div()
                        .grid()
                        .grid_cols(2)
                        .gap(rems(0.3))
                        .children(pages.iter().map(|page| self.entry(*page, cx))),
                )
            })
            .child(
                div()
                    .pt(rems(0.8))
                    .border_t_1()
                    .border_color(p.line)
                    .child(self.entry(Page::Settings, cx)),
            );
        self.dialog("Navigation", body, None, SMALL, cx)
    }

    fn finding_dialog(&self, env: &str, id: &str, cx: &Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let found = self.env(env).and_then(|e| {
            let open = e.open.iter().find(|f| f.id == id).map(|f| (e, f, false));
            open.or_else(|| {
                let f = e.expected.iter().find(|f| f.id == id)?;
                Some((e, f, true))
            })
        });
        let Some((e, f, expected)) = found else {
            return self.gone(cx);
        };
        let selector = e.env.selector();
        let words = model::finding_words(f, e);
        let scanned = e
            .latest
            .as_ref()
            .map_or(String::new(), |r| model::ago(now_ms(), r.started_at_ms));
        let mut about = format!(
            "{} · Local scan {scanned}",
            model::severity_label(f.severity)
        );
        if expected {
            about.push_str(" · Marked as expected");
        }
        let body = div()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(rems(0.8))
                    .child(badge(finding_icon(&f.id), severity_tone(f.severity), p))
                    .child(named(model::env_title(e), about, p)),
            )
            .when(!words.meaning.is_empty(), |d| {
                d.child(div().child(words.meaning.clone()))
            })
            .child(
                block(p, cx)
                    .flex()
                    .flex_col()
                    .gap(rems(0.25))
                    .children(f.items.iter().map(|i| div().child(i.clone()))),
            )
            .child(
                div()
                    .text_size(theme::LEAD)
                    .text_color(p.sub)
                    .child(if expected {
                        "You marked this as expected. It shows again when its items change."
                    } else {
                        words.advice
                    }),
            )
            .child(small(p).child(format!("{} · {}", f.id, f.summary)));
        let (name, label) = if expected {
            (format!("Unmark {} ({selector})", f.id), "Show it again")
        } else {
            (
                format!("Mark {} as expected ({selector})", f.id),
                "Mark as expected",
            )
        };
        let mark = self.primary(
            "mark",
            name,
            label,
            Msg::Expect {
                selector,
                finding: f.clone(),
                on: !expected,
            },
            cx,
        );
        let buttons = div().child(self.close_button("Close", cx)).child(mark);
        self.dialog(words.title, body, Some(buttons), SMALL, cx)
    }

    fn failed_dialog(&self, env: &str, id: &str, cx: &Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let Some((e, c)) = self
            .env(env)
            .and_then(|e| Some((e, e.failed().into_iter().find(|c| c.id == id)?)))
        else {
            return self.gone(cx);
        };
        let body = div()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(rems(0.8))
                    .child(badge(Icon::Alert, Tone::Error, p))
                    .child(named(
                        model::env_title(e),
                        "This check failed in the latest scan",
                        p,
                    )),
            )
            .child(
                "What it would have found is missing from the results, which show what the other \
                 checks found.",
            )
            .child(
                block(p, cx).child(
                    c.detail
                        .clone()
                        .unwrap_or_else(|| "It gave no reason.".into()),
                ),
            );
        let scan = self.primary("scan-again", "Scan again", "Scan again", Msg::Scan, cx);
        let buttons = div()
            .child(self.close_button("Close", cx))
            .child(unavailable(scan, model::refused(Op::Scan, &self.busy())));
        self.dialog(
            format!("{id} could not run"),
            body,
            Some(buttons),
            SMALL,
            cx,
        )
    }

    /// A list of what is known: a name, and its value under it.
    fn fact(what: &str, value: impl IntoElement, p: Palette) -> Div {
        div()
            .child(small(p).child(what.to_string()))
            .child(div().min_w_0().child(value))
    }

    fn component_dialog(&self, env: &str, key: &str, cx: &Context<Self>) -> AnyElement {
        let Some((e, c)) = self.env(env).and_then(|e| {
            let c = e
                .latest
                .as_ref()?
                .components
                .iter()
                .find(|c| c.key == key)?;
            Some((e, c))
        }) else {
            return self.gone(cx);
        };
        self.known_dialog(c.name.clone(), model::component_facts(e, c), cx)
    }

    /// Everything known about one thing of a list.
    fn known_dialog(&self, title: String, facts: Vec<Known>, cx: &Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let body = facts.into_iter().fold(div(), |d, (what, value, exact)| {
            let value = if exact {
                block(p, cx).mt(rems(0.25)).child(value)
            } else {
                div().child(value)
            };
            d.child(Self::fact(what, value, p))
        });
        let buttons = div().child(self.close_button("Close", cx));
        self.dialog(title, body, Some(buttons), SMALL, cx)
    }

    /// Everything known about one environment: the system, its scans, what they could check,
    /// and its volumes.
    fn environment_dialog(&self, env: &str, cx: &Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let Some(e) = self.env(env) else {
            return self.gone(cx);
        };
        let c = model::card(e, now_ms());
        let mut body = div()
            .child(Self::fact(c.kind, c.os, p))
            .child(Self::fact("State", c.state, p))
            .child(Self::fact("Inventory", c.inventory, p));
        let disks = model::disk_lines(e);
        if !disks.is_empty() {
            body = body
                .child(heading3("volumes", "Volumes"))
                .children(disks.into_iter().map(|(name, share, text)| {
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(rems(0.8))
                        .child(code(name, cx).flex_1().min_w(rems(9.)))
                        .child(div().flex().w(rems(7.)).child(meter(share, p)))
                        .child(small(p).child(text))
                }));
        }
        body = body.children(c.disk.map(|d| small(p).child(d)));
        if let Some(r) = &e.latest {
            body = body
                .child(heading3("checks", "What the scan checked"))
                .child(small(p).child(c.capabilities))
                .children(r.capabilities.iter().map(|x| {
                    let failed = x.status == CapabilityStatus::Failed;
                    let mut text = x.status.as_str().to_string();
                    if let Some(n) = x.item_count {
                        text.push_str(&format!(", {}", model::plural(n, "item", "items")));
                    }
                    if let Some(d) = &x.detail {
                        text.push_str(&format!(": {d}"));
                    }
                    div()
                        .flex()
                        .gap(rems(0.8))
                        .child(code(x.id.clone(), cx).flex_none().w(rems(12.)))
                        .child(
                            small(p)
                                .flex_1()
                                .min_w_0()
                                .when(failed, |d| d.text_color(p.danger))
                                .child(text),
                        )
                }));
        }
        let selection = Selection::Env(e.env.selector());
        let buttons = div()
            .child(self.button(
                "only-this",
                "Show only this environment",
                "Show only this environment",
                Msg::Select(selection.clone()),
                cx,
            ))
            .child(self.primary(
                "browse-this",
                "Browse its inventory",
                "Browse its inventory",
                Msg::Browse(selection),
                cx,
            ));
        self.dialog(model::env_title(e), body, Some(buttons), WIDE, cx)
    }

    /// Everything an online check would send, before anything is sent, with Send this list and
    /// Cancel, or Close when nothing would be sent.
    fn check_dialog(&self, l: &Listed, cx: &Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let mut body = div()
            .child(
                div()
                    .id("check-heading")
                    .role(Role::Heading)
                    .aria_level(3)
                    .aria_label(SharedString::from(l.heading.clone()))
                    .font_weight(theme::SEMIBOLD)
                    .child(l.heading.clone()),
            )
            .children(
                l.left_out
                    .iter()
                    .map(|x| div().text_color(p.sub).child(format!("Left out: {x}"))),
            );
        if l.pending.is_some() {
            body = body.child(
                "Nothing has been sent yet. Only what is listed below is sent, over HTTPS, after \
                 you press Send this list.",
            );
        }
        body = match &l.text {
            Ok(text) => {
                // Each paragraph heads a group of rows, one for each host.
                model::list_parts(text)
                    .into_iter()
                    .fold(body, |d, (head, list)| {
                        let empty = list.is_empty();
                        let hosts = list.into_iter().map(|f| {
                            div()
                                .flex()
                                .flex_col()
                                .gap(rems(0.3))
                                .px(rems(1.))
                                .py(rems(0.75))
                                .child(div().font_weight(theme::SEMIBOLD).child(f.text))
                                .children(
                                    f.under.into_iter().map(|u| code(u, cx).text_color(p.sub)),
                                )
                        });
                        let list = (!empty).then(|| rows(p, hosts));
                        d.children(head.map(|h| div().child(h))).children(list)
                    })
            }
            Err(e) => body.child(div().text_color(p.danger).child(e.clone())),
        };
        let nothing = matches!(&l.text, Ok(t) if t.starts_with(check::ALL_FRESH));
        if nothing {
            body = body.child(
                small(p).child("Answers are asked for again when they are no longer fresh."),
            );
        }
        let buttons = if l.pending.is_some() {
            div()
                .child(self.close_button("Cancel", cx))
                .child(self.primary(
                    "send-check",
                    "Send this list",
                    "Send this list",
                    Msg::SendCheck,
                    cx,
                ))
        } else {
            div().child(self.button(
                "close-check",
                "Close the list",
                "Close",
                Msg::CloseDialog,
                cx,
            ))
        };
        self.dialog("Preview online check", body, Some(buttons), WIDE, cx)
    }

    /// Everything about one action or reinstall, its command first, and, when it is prepared for
    /// approval, Approve and run.
    fn action_dialog(&self, id: &str, cx: &Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let Some((d, plan)) = self
            .data
            .as_ref()
            .and_then(|d| Some((d, d.plan.as_ref().ok()?)))
        else {
            return self.gone(cx);
        };
        let all: Vec<String> = self.envs().iter().map(|e| e.env.selector()).collect();
        let row = model::action_groups(plan, &all)
            .into_iter()
            .flat_map(|(_, rows)| rows)
            .find(|r| r.id == id);
        let (Some(row), Some(text)) = (row, model::disclosure(plan, id)) else {
            return self.gone(cx);
        };
        let mut facts = model::facts(&text, false);
        // The first line names the action, as the heading below does; the command goes first,
        // since it is what the yes is for.
        let named_by = if facts.is_empty() {
            String::new()
        } else {
            facts.remove(0).1.text
        };
        let command = facts
            .iter()
            .position(|(_, f)| f.text.starts_with("Command"))
            .map(|i| facts.remove(i).1);
        let mut body = div()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(rems(0.5))
                    .child(over(
                        &format!("{} · {}", self.env_label(&row.environment), row.id),
                        p,
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(rems(0.9))
                            .child(
                                div()
                                    .text_size(theme::HEADING)
                                    .font_weight(theme::BOLD)
                                    .child(row.package.clone()),
                            )
                            .child(versions(Some(&row.installed), Some(&row.target), p, cx)),
                    )
                    .child(
                        div()
                            .text_size(theme::LEAD)
                            .text_color(p.sub)
                            .child(row.label.clone()),
                    ),
            )
            .children(command.map(|c| {
                div()
                    .child(div().font_weight(theme::SEMIBOLD).child(c.text))
                    .child(
                        block(p, cx).mt(rems(0.35)).children(
                            c.under
                                .into_iter()
                                .map(|line| div().child(SharedString::from(line))),
                        ),
                    )
            }));
        let details = facts.into_iter().map(|(_, f)| {
            let (what, value) = match f.text.split_once(": ") {
                Some((what, value)) => (what.to_string(), value.to_string()),
                None => (String::new(), f.text.clone()),
            };
            div()
                .flex()
                .items_start()
                .gap(rems(1.))
                .text_size(theme::SMALL)
                .line_height(gpui::relative(1.5))
                .child(
                    div()
                        .flex_none()
                        .w(rems(7.2))
                        .font_weight(theme::SEMIBOLD)
                        .child(what),
                )
                .child(
                    div().flex_1().min_w_0().child(value).children(
                        f.under
                            .into_iter()
                            .map(|line| block(p, cx).mt(rems(0.35)).child(line)),
                    ),
                )
        });
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap(rems(0.55))
                .pt(rems(0.9))
                .border_t_1()
                .border_color(p.line)
                .children(details),
        );
        body = body.child(small(p).child(named_by));
        if !row.prepared {
            let buttons = div().child(self.close_button("Close", cx));
            return self.dialog("Review action", body, Some(buttons), WIDE, cx);
        }
        let refused = model::approve_refused(d.prepared.get(id), true, &self.busy());
        let approve = self.primary(
            ElementId::Name(format!("approve-{id}").into()),
            format!("Approve and run action {id}"),
            "Approve and run",
            Msg::Approve(id.to_string()),
            cx,
        );
        let color = if refused.is_some() { p.warn } else { p.sub };
        let note = small(p)
            .w_full()
            .text_color(color)
            .child(refused.clone().unwrap_or_else(|| {
                "Approve and run is your yes to exactly this command. steward makes the plan \
                 again first and runs nothing if it changed."
                    .into()
            }));
        let buttons = div()
            .child(note)
            .child(self.close_button("Cancel", cx))
            .child(unavailable(approve, refused));
        self.dialog("Review action", body, Some(buttons), WIDE, cx)
    }

    fn delete_theme_dialog(&self, name: &str, cx: &Context<Self>) -> AnyElement {
        let p = *cx.global::<Palette>();
        let body = div()
            .child(panel(p).p(rems(1.)).child(name.to_string()))
            .child(
                "The theme is removed from the settings file. What showed it goes back to the \
             built-in theme it was made from. Export it first to keep a copy.",
            );
        let buttons = div()
            .child(self.close_button("Cancel", cx))
            .child(self.primary(
                "delete-theme-now",
                "Delete this theme",
                "Delete theme",
                Msg::Look(super::Look::DeleteTheme(name.to_string())),
                cx,
            ));
        self.dialog("Delete theme?", body, Some(buttons), SMALL, cx)
    }

    fn reset_appearance_dialog(&self, cx: &Context<Self>) -> AnyElement {
        let body = div().child(
            "The mode, both preferred themes, contrast, font, text size, rows, corners and \
             motion go back to how steward came. Your custom themes stay in the list.",
        );
        let buttons = div()
            .child(self.close_button("Cancel", cx))
            .child(self.primary(
                "reset-all-now",
                "Reset the appearance",
                "Reset appearance",
                Msg::Look(super::Look::ResetAll),
                cx,
            ));
        self.dialog("Reset the appearance?", body, Some(buttons), SMALL, cx)
    }
}
