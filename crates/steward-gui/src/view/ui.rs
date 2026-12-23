//! The shared controls and pieces every page is built from: buttons, switches, tabs, selects,
//! rows, panels, headings, dialogs and the message. Sizes are relative to the text size of the
//! settings; colors and radii come from the palette.

use std::time::Duration;

use gpui::{
    AccessibleAction, Animation, AnimationExt as _, AnyElement, App, Bounds, Context, Div, Element,
    ElementId, Entity, FocusHandle, GlobalElementId, InspectorElementId, KeyDownEvent, LayoutId,
    MouseButton, MouseDownEvent, Pixels, Rgba, Role, ScrollHandle, ShapedLine, SharedString,
    Stateful, Style, Toggled, Window, anchored, canvas, deferred, div, ease_out_quint, fill, point,
    prelude::*, px, relative, rems,
};

use super::{Layer, Msg, Root};
use crate::assets::{Icon, icon, icon_sized};
use crate::input::TextInput;
use crate::theme::{self, Palette};

/// One line of text with extra space between its letters, in em, which GPUI's text has not:
/// tighter for headings, wider for the small capitals above groups.
pub struct Spaced {
    text: SharedString,
    em: f32,
}

pub fn spaced(text: impl Into<SharedString>, em: f32) -> Spaced {
    Spaced {
        text: text.into(),
        em,
    }
}

pub struct SpacedLine {
    line: ShapedLine,
    font_size: Pixels,
    height: Pixels,
    extra: Pixels,
    color: gpui::Hsla,
}

impl Element for Spaced {
    type RequestLayoutState = SpacedLine;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, SpacedLine) {
        let text = window.text_style();
        let rem = window.rem_size();
        let font_size = text.font_size.to_pixels(rem);
        let height = text.line_height.to_pixels(text.font_size, rem);
        let extra = font_size * self.em;
        let runs = [text.to_run(self.text.len())];
        let line = window
            .text_system()
            .shape_line(self.text.clone(), font_size, &runs, None);
        let letters: usize = line.runs.iter().map(|r| r.glyphs.len()).sum();
        let mut style = Style::default();
        style.size.width = (line.width + extra * letters as f32).into();
        style.size.height = height.into();
        style.flex_shrink = 0.;
        let id = window.request_layout(style, [], cx);
        let color = text.color;
        (
            id,
            SpacedLine {
                line,
                font_size,
                height,
                extra,
                color,
            },
        )
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut SpacedLine,
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        s: &mut SpacedLine,
        _: &mut (),
        window: &mut Window,
        _: &mut App,
    ) {
        let (up, down) = (s.line.ascent, s.line.descent);
        let baseline = bounds.origin.y + (s.height - up - down) / 2. + up;
        let mut n = 0;
        for run in &s.line.runs {
            for g in run.glyphs.iter() {
                let x = bounds.origin.x + g.position.x + s.extra * n as f32;
                n += 1;
                // A glyph that cannot be drawn is left out, as GPUI's own text does.
                let _ = window.paint_glyph(
                    point(x, baseline + g.position.y),
                    run.font_id,
                    g.id,
                    s.font_size,
                    s.color,
                );
            }
        }
    }
}

/// How much a mark stands out: the neutral green of everything else, a notice, or an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Notice,
    Error,
}

impl Tone {
    pub fn color(self, p: Palette) -> Rgba {
        match self {
            Tone::Plain => p.accent,
            Tone::Notice => p.warn,
            Tone::Error => p.danger,
        }
    }

    fn tint(self, p: Palette) -> Rgba {
        match self {
            Tone::Plain => p.tint,
            Tone::Notice => p.warn_tint,
            Tone::Error => p.danger_tint,
        }
    }
}

/// A round mark at the start of a row that asks for something.
pub fn badge(i: Icon, tone: Tone, p: Palette) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .size(rems(2.55))
        .rounded_full()
        .bg(tone.tint(p))
        .child(icon_sized(i, tone.color(p), 1.38))
}

/// The square mark of a settings section.
pub fn icon_box(i: Icon, p: Palette) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .size(rems(2.8))
        .rounded(p.r)
        .bg(p.tint)
        .child(icon_sized(i, p.accent, 1.44))
}

/// The quiet icon at the start of a row that lists something.
pub fn ident(i: Icon, p: Palette) -> Div {
    div()
        .flex()
        .justify_center()
        .flex_none()
        .w(rems(2.))
        .child(icon_sized(i, p.sub, 1.5))
}

pub fn small(p: Palette) -> Div {
    div()
        .text_size(theme::SMALL)
        .line_height(relative(1.5))
        .text_color(p.sub)
}

/// A name with a quieter line under it, filling the row.
pub fn named(name: impl IntoElement, about: impl IntoElement, p: Palette) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .child(div().font_weight(theme::SEMIBOLD).child(name))
        .child(small(p).mt(rems(0.13)).child(about))
}

/// Small capitals above a group.
pub fn over(text: &str, p: Palette) -> Div {
    div()
        .text_size(theme::OVER)
        .font_weight(theme::BOLD)
        .text_color(p.sub)
        .child(spaced(text.to_uppercase(), 0.1))
}

/// A heading of level 2 over a panel.
pub fn heading2(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
    let text = text.into();
    div()
        .id(id)
        .role(Role::Heading)
        .aria_level(2)
        .aria_label(text.clone())
        .text_size(theme::HEADING)
        .font_weight(theme::BOLD)
        .child(spaced(text, -0.02))
}

/// A heading of level 3 inside a panel.
pub fn heading3(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
    let text = text.into();
    div()
        .id(id)
        .role(Role::Heading)
        .aria_level(3)
        .aria_label(text.clone())
        .text_size(theme::SUBHEADING)
        .font_weight(theme::BOLD)
        .child(text)
}

/// The heading of a page with the line under it.
pub fn page_title(title: &'static str, about: String, p: Palette, cx: &App) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(rems(0.6))
        .child(
            div()
                .id("heading")
                .role(Role::Heading)
                .aria_level(1)
                .aria_label(title)
                .font_family(theme::title_font(cx))
                .text_size(theme::TITLE)
                .line_height(relative(1.14))
                .child(spaced(title, -0.045)),
        )
        .child(
            div()
                .text_size(theme::LEAD)
                .text_color(p.sub)
                .max_w(rems(46.))
                .child(about),
        )
}

pub fn panel(p: Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .border_1()
        .border_color(p.line)
        .rounded(p.r)
        .bg(p.surface)
}

/// A panel of rows with a line between them. The first and last follow its corners, so what a
/// row draws under the pointer stays inside them.
pub fn rows<E: Styled + IntoElement>(p: Palette, list: impl IntoIterator<Item = E>) -> Div {
    let inner = p.r - px(1.);
    let mut list = list.into_iter().peekable();
    let mut out = panel(p);
    let mut first = true;
    while let Some(mut row) = list.next() {
        if first {
            row = row.rounded_t(inner);
        } else {
            row = row.border_t_1().border_color(p.line);
        }
        if list.peek().is_none() {
            row = row.rounded_b(inner);
        }
        first = false;
        out = out.child(row);
    }
    out
}

/// A section of a page: its heading, an optional action at the right, and what it holds.
pub fn section(heading: Stateful<Div>, action: Option<AnyElement>, body: impl IntoElement) -> Div {
    div()
        .mt(rems(1.2))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(rems(0.8))
                .min_h(rems(1.8))
                .mb(rems(0.6))
                .child(heading)
                .children(action),
        )
        .child(body)
}

/// Padding of text inside a panel.
pub fn detail() -> Div {
    div().flex().flex_col().gap(rems(1.)).p(rems(1.3))
}

/// What a panel says when it has nothing to list.
pub fn empty(title: impl Into<SharedString>, about: impl IntoElement, p: Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .items_start()
        .gap(rems(0.8))
        .p(rems(2.1))
        .child(
            div()
                .text_size(theme::SUBHEADING)
                .font_weight(theme::BOLD)
                .child(title.into()),
        )
        .child(
            div()
                .text_size(theme::LEAD)
                .text_color(p.sub)
                .max_w(rems(44.))
                .child(about),
        )
}

/// Text to copy exactly: paths, commands, what steward sends.
pub fn block(p: Palette, cx: &App) -> Div {
    div()
        .px(rems(1.))
        .py(rems(0.75))
        .rounded(px(6.))
        .bg(p.rail)
        .font_family(theme::mono(cx))
        .text_size(theme::SMALL)
        .line_height(relative(1.5))
}

pub fn code(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .font_family(theme::mono(cx))
        .text_size(theme::SMALL)
        .child(text.into())
}

/// `1.2.3 → 1.2.4`, the new one in the accent color.
pub fn versions(from: Option<&str>, to: Option<&str>, p: Palette, cx: &App) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_end()
        .gap(rems(0.6))
        .min_w_0()
        .font_family(theme::mono(cx))
        .text_size(theme::SMALL)
        .children(from.map(|v| div().min_w_0().child(v.to_string())))
        .when(from.is_some() && to.is_some(), |d| {
            d.child(icon_sized(Icon::Arrow, p.sub, 1.))
        })
        .children(to.map(|v| div().min_w_0().text_color(p.accent).child(v.to_string())))
}

/// A label with its own outline, such as an update's verdict.
pub fn chip(label: impl Into<SharedString>, color: Rgba, p: Palette) -> Div {
    div()
        .flex_none()
        .px(rems(0.6))
        .py(rems(0.1))
        .border_1()
        .border_color(color)
        .rounded(p.r_control())
        .text_size(rems(0.83))
        .font_weight(theme::SEMIBOLD)
        .text_color(color)
        .child(label.into())
}

/// The words at the end of a row that opens something.
pub fn cue(text: impl Into<SharedString>, p: Palette) -> Div {
    div()
        .flex()
        .items_center()
        .flex_none()
        .gap(rems(0.55))
        .text_size(rems(0.92))
        .font_weight(theme::SEMIBOLD)
        .text_color(p.accent)
        .child(text.into())
        .child(icon_sized(Icon::Right, p.accent, 1.08))
}

pub fn chevron(p: Palette) -> gpui::Svg {
    icon_sized(Icon::Right, p.ink, 1.22)
}

/// How far a volume is filled; nearly full stands out.
pub fn meter(share: u8, p: Palette) -> Div {
    let color = if share >= 90 { p.warn } else { p.accent };
    div()
        .h(px(6.))
        .flex_1()
        .min_w(rems(3.))
        .rounded(px(3.))
        .bg(p.line)
        .child(
            div()
                .h_full()
                .w(relative(f32::from(share) / 100.))
                .rounded(px(3.))
                .bg(color),
        )
}

/// One option of a select.
pub struct Choice {
    pub label: SharedString,
    pub about: Option<SharedString>,
    /// Shown above the first option of a group.
    pub group: Option<&'static str>,
    pub msg: Msg,
}

impl Choice {
    pub fn new(label: impl Into<SharedString>, msg: Msg) -> Self {
        Self {
            label: label.into(),
            about: None,
            group: None,
            msg,
        }
    }
}

/// The label of the option that is set.
fn chosen(choices: &[Choice], current: usize) -> SharedString {
    choices
        .get(current)
        .map_or(SharedString::default(), |c| c.label.clone())
}

impl Root {
    /// The focus handle of a control, the same one for as long as the window is open, so focus
    /// can return to the control that opened a dialog.
    pub(super) fn focus_of(&self, id: &ElementId, cx: &App) -> FocusHandle {
        self.handles
            .borrow_mut()
            .entry(id.clone())
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    /// Scrolls what holds it until the control that just got the keyboard focus shows whole.
    pub(super) fn revealer(&self) -> impl IntoElement + use<> {
        let scroll = match self.layer.get() {
            Layer::Page => self.page_scroll.clone(),
            Layer::Dialog => self.dialog_scroll.clone(),
            Layer::Sidebar => self.side_scroll.clone(),
        };
        canvas(
            move |bounds, window, _| reveal(&scroll, bounds, window),
            |_, _, _, _| (),
        )
        .absolute()
        .inset_0()
        .size_full()
    }

    /// A focusable control that sends `msg` on click, Enter, Space and the accessibility
    /// "click" action (UI Automation Invoke, Toggle or Select). The accessible name is
    /// `name`; children give the visible text.
    pub(super) fn control(
        &self,
        id: impl Into<ElementId>,
        role: Role,
        name: impl Into<SharedString>,
        msg: Msg,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        let id = id.into();
        let focus = self.focus_of(&id, cx);
        let reveal = self.revealing && self.focused.as_ref() == Some(&focus);
        let in_dialog = self.layer.get() == Layer::Dialog;
        let (click, a11y) = (cx.entity().downgrade(), cx.entity().downgrade());
        let m = msg.clone();
        div()
            .id(id)
            .track_focus(&focus)
            .role(role)
            .aria_label(name)
            .cursor_pointer()
            .rounded(p.r_control())
            .focus_visible(move |s| s.shadow(p.ring_inside()))
            .on_click(move |e, window, cx| {
                // The second click of a double click that opened a dialog is no answer to it,
                // wherever its buttons came to be: never an approval, never a yes to sending.
                if in_dialog && e.click_count() > 1 {
                    return;
                }
                click
                    .update(cx, |this, cx| this.handle(msg.clone(), window, cx))
                    .ok();
            })
            .on_a11y_action(AccessibleAction::Click, move |_, window, cx| {
                a11y.update(cx, |this, cx| this.handle(m.clone(), window, cx))
                    .ok();
            })
            .when(reveal, |d| d.child(self.revealer()))
    }

    /// Marks a control that shows or hides something, for assistive technology too, which then
    /// expands and collapses it instead of pressing it.
    pub(super) fn expands(
        &self,
        d: Stateful<Div>,
        open: bool,
        msg: Msg,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        [AccessibleAction::Expand, AccessibleAction::Collapse]
            .into_iter()
            .fold(d.aria_expanded(open), |d, action| {
                let (root, msg) = (cx.entity().downgrade(), msg.clone());
                d.on_a11y_action(action, move |_, window, cx| {
                    root.update(cx, |this, cx| this.handle(msg.clone(), window, cx))
                        .ok();
                })
            })
    }

    fn button_base(
        &self,
        id: impl Into<ElementId>,
        name: impl Into<SharedString>,
        msg: Msg,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        self.control(id, Role::Button, name, msg, cx)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .gap(rems(0.55))
            .min_h(rems(2.55))
            .px(rems(0.8))
            .py(rems(0.3))
            .text_size(theme::CONTROL)
            .line_height(relative(1.35))
            .font_weight(theme::SEMIBOLD)
            .focus_visible(move |s| s.shadow(p.ring()))
    }

    pub(super) fn button(
        &self,
        id: impl Into<ElementId>,
        name: impl Into<SharedString>,
        label: impl Into<SharedString>,
        msg: Msg,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        self.button_base(id, name, msg, cx)
            .border_1()
            .border_color(p.stroke)
            .bg(p.surface)
            .hover(move |s| s.bg(p.hover))
            .active(move |s| s.bg(p.pressed))
            .children(words(label))
    }

    /// The one button that does what the page or dialog is for.
    pub(super) fn primary(
        &self,
        id: impl Into<ElementId>,
        name: impl Into<SharedString>,
        label: impl Into<SharedString>,
        msg: Msg,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        self.button_base(id, name, msg, cx)
            .px(rems(1.08))
            .bg(p.accent)
            .text_color(p.on_accent)
            .hover(|s| s.opacity(0.9))
            .active(|s| s.opacity(0.8))
            .children(words(label))
    }

    /// A button that is only its text, for going somewhere.
    pub(super) fn link(
        &self,
        id: impl Into<ElementId>,
        name: impl Into<SharedString>,
        label: impl Into<SharedString>,
        msg: Msg,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        self.control(id, Role::Button, name, msg, cx)
            .flex()
            .flex_none()
            .items_center()
            .gap(rems(0.55))
            .min_h(rems(2.55))
            .px(rems(0.45))
            .text_size(theme::CONTROL)
            .font_weight(theme::SEMIBOLD)
            .text_color(p.accent)
            .hover(move |s| s.bg(p.hover))
            .child(label.into())
    }

    /// A link with an arrow after it.
    pub(super) fn go(
        &self,
        id: impl Into<ElementId>,
        label: &'static str,
        msg: Msg,
        cx: &Context<Self>,
    ) -> AnyElement {
        let p = *cx.global::<Palette>();
        self.link(id, label, label, msg, cx)
            .child(icon_sized(Icon::Arrow, p.accent, 1.))
            .into_any_element()
    }

    /// One of several that exclude each other, inside [`tabs`].
    pub(super) fn radio(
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
            .aria_toggled(toggled(on))
            .flex()
            .flex_none()
            .items_center()
            .gap(rems(0.55))
            .min_h(rems(2.2))
            .px(rems(0.8))
            .text_size(theme::CONTROL)
            .font_weight(theme::MEDIUM)
            .when(!on, |d| d.hover(move |s| s.bg(p.hover)))
            .when(on, |d| {
                d.bg(p.surface)
                    .text_color(p.accent)
                    .font_weight(theme::BOLD)
                    .shadow_xs()
            })
            .children(words(label))
    }

    pub(super) fn switch(
        &self,
        id: impl Into<ElementId>,
        name: impl Into<SharedString>,
        on: bool,
        msg: Msg,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        self.control(id, Role::Switch, name, msg, cx)
            .aria_toggled(toggled(on))
            .flex()
            .flex_none()
            .items_center()
            .w(rems(2.85))
            .h(rems(1.62))
            .rounded_full()
            .focus_visible(move |s| s.shadow(p.ring()))
            .bg(if on { p.accent } else { p.sub })
            .child(
                div()
                    .size(rems(1.2))
                    .ml(rems(if on { 1.43 } else { 0.22 }))
                    .rounded_full()
                    .bg(if on { p.on_accent } else { p.canvas }),
            )
    }

    /// A small box with its label.
    pub(super) fn check_box(
        &self,
        id: impl Into<ElementId>,
        label: &'static str,
        on: bool,
        msg: Msg,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        self.control(id, Role::CheckBox, label, msg, cx)
            .aria_toggled(toggled(on))
            .flex()
            .items_center()
            .self_start()
            .gap(rems(0.7))
            .min_h(rems(2.2))
            .pr(rems(0.5))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_none()
                    .size(rems(1.2))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(if on { p.accent } else { p.sub })
                    .bg(if on { p.accent } else { p.surface })
                    .when(on, |d| d.child(icon_sized(Icon::Ok, p.on_accent, 0.9))),
            )
            .child(label)
    }

    /// A row that opens something, whole.
    pub(super) fn row(
        &self,
        id: impl Into<ElementId>,
        name: impl Into<SharedString>,
        msg: Msg,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        self.space_row(self.control(id, Role::Button, name, msg, cx), p)
            .rounded_none()
            .hover(move |s| s.bg(p.hover))
            .active(move |s| s.bg(p.pressed))
    }

    /// The spacing of a row, for one that is not itself a control too.
    pub(super) fn space_row<E: Styled>(&self, row: E, p: Palette) -> E {
        row.flex()
            .items_center()
            .w_full()
            .gap(rems(if self.compact { 0.75 } else { 1. }))
            .px(rems(if self.compact { 0.92 } else { 1.25 }))
            .py(p.pad)
    }

    /// A setting: what it is called, what it does, and its control.
    pub(super) fn setting(
        &self,
        title: impl Into<SharedString>,
        about: impl IntoElement,
        control: impl IntoElement,
        cx: &Context<Self>,
    ) -> Div {
        let p = *cx.global::<Palette>();
        self.space_row(div(), p)
            .flex_wrap()
            .child(named(title.into(), about, p).min_w(rems(15.)))
            .child(control)
    }

    /// A text field with its error below; an invalid value is never saved.
    pub(super) fn field(
        &self,
        input: &Entity<TextInput>,
        error: Option<&String>,
        width: f32,
        cx: &Context<Self>,
    ) -> Div {
        let p = *cx.global::<Palette>();
        let focus = input.read(cx).focus.clone();
        let reveal = self.revealing && self.focused.as_ref() == Some(&focus);
        let focused = self.focused.as_ref() == Some(&focus);
        let edge = match (error.is_some(), focused) {
            (true, _) => p.danger,
            (false, true) => p.accent,
            (false, false) => p.stroke,
        };
        div()
            .flex()
            .flex_col()
            .flex_none()
            .max_w_full()
            .gap(rems(0.35))
            .child(
                div()
                    .flex()
                    .items_center()
                    .w(rems(width))
                    .max_w_full()
                    .h(rems(2.55))
                    .px(rems(0.7))
                    .border_1()
                    .border_color(edge)
                    .rounded(p.r_control())
                    .bg(p.surface)
                    .when(focused, |d| d.shadow(p.ring()))
                    .child(input.clone())
                    .when(reveal, |d| d.child(self.revealer())),
            )
            .children(error.map(|e| {
                div()
                    .w(rems(width.max(17.)))
                    .text_size(theme::SMALL)
                    .text_color(p.danger)
                    .child(e.clone())
            }))
    }

    /// A button that shows the current choice and opens the list of them.
    pub(super) fn select(
        &self,
        id: &'static str,
        name: &'static str,
        choices: Vec<Choice>,
        current: usize,
        cx: &Context<Self>,
    ) -> Div {
        let p = *cx.global::<Palette>();
        let label = chosen(&choices, current);
        let trigger = self
            .button_base(id, name, Msg::Menu(id), cx)
            .justify_between()
            .border_1()
            .border_color(p.stroke)
            .bg(p.surface)
            .hover(move |s| s.bg(p.hover))
            .child(div().min_w_0().truncate().child(label))
            .child(icon_sized(Icon::Down, p.ink, 0.85));
        self.menu(id, name, trigger, choices, current, cx)
    }

    /// `trigger` as the button of a select, with its list under it while it is open.
    pub(super) fn menu(
        &self,
        id: &'static str,
        name: &'static str,
        trigger: Stateful<Div>,
        choices: Vec<Choice>,
        current: usize,
        cx: &Context<Self>,
    ) -> Div {
        let open = self.menu == Some(id);
        let value = chosen(&choices, current);
        let opener = cx.entity().downgrade();
        let trigger = self
            .expands(trigger, open, Msg::Menu(id), cx)
            .role(Role::ComboBox)
            .aria_value(value)
            .on_key_down(move |e: &KeyDownEvent, window, cx| {
                if !open && matches!(e.keystroke.key.as_str(), "down" | "up") {
                    cx.stop_propagation();
                    opener
                        .update(cx, |this, cx| this.handle(Msg::Menu(id), window, cx))
                        .ok();
                }
            });
        div()
            .flex()
            .flex_col()
            .flex_none()
            .max_w_full()
            .child(trigger)
            .when(open, |d| {
                // An anchored element takes no part in the layout; its place is a line of no
                // height under the button.
                let list = self.menu_list(id, name, choices, current, cx);
                d.child(div().h_0().child(list))
            })
    }

    fn menu_list(
        &self,
        id: &'static str,
        name: &'static str,
        choices: Vec<Choice>,
        current: usize,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let p = *cx.global::<Palette>();
        let closer = cx.entity().downgrade();
        let count = choices.len();
        let mut list = div()
            .id("menu-list")
            .role(Role::ListBox)
            .aria_label(name)
            .track_focus(&self.menu_focus)
            .occlude()
            .mt(rems(0.35))
            .min_w(rems(13.))
            .max_w(rems(26.))
            .max_h(rems(26.))
            .overflow_y_scroll()
            .p(rems(0.35))
            .border_1()
            .border_color(p.stroke)
            .rounded(p.r)
            .bg(p.surface)
            .shadow(p.raised())
            .on_mouse_down_out(move |_, window, cx| {
                closer
                    .update(cx, |this, cx| {
                        // A press on the select itself closes it too: its click, which
                        // follows, must not open it again.
                        this.menu_shut = this.menu;
                        this.close_menu(false, window, cx);
                    })
                    .ok();
            })
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                match e.keystroke.key.as_str() {
                    "down" => this.focus_step(true, window, cx),
                    "up" => this.focus_step(false, window, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }));
        for (n, c) in choices.into_iter().enumerate() {
            let on = n == current;
            if let Some(group) = c.group {
                list = list.child(over(group, p).px(rems(0.6)).pt(rems(0.6)).pb(rems(0.3)));
            }
            list = list.child(
                self.control(
                    option_id(id, n),
                    Role::ListBoxOption,
                    c.label.clone(),
                    Msg::Pick(Box::new(c.msg)),
                    cx,
                )
                .aria_selected(on)
                .aria_position_in_set(n + 1)
                .aria_size_of_set(count)
                .flex()
                .items_center()
                .gap(rems(0.6))
                .min_h(rems(2.3))
                .px(rems(0.6))
                .py(rems(0.35))
                .text_size(theme::CONTROL)
                .hover(move |s| s.bg(p.hover))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .when(on, |d| d.font_weight(theme::SEMIBOLD).text_color(p.accent))
                                .child(c.label),
                        )
                        .children(c.about.map(|a| small(p).child(a))),
                )
                .child(
                    div()
                        .flex_none()
                        .w(rems(1.))
                        .when(on, |d| d.child(icon_sized(Icon::Ok, p.accent, 1.))),
                ),
            );
        }
        deferred(anchored().snap_to_window_with_margin(px(8.)).child(list)).with_priority(2)
    }

    /// Where a scrolled part is, at its right edge, once there is more than fits. Dragging the
    /// mark scrolls, and a press beside it goes there.
    pub(super) fn scroll_mark(
        &self,
        id: &'static str,
        scroll: &ScrollHandle,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        let (drawn, pressed) = (scroll.clone(), scroll.clone());
        div()
            .id(id)
            .absolute()
            .top_0()
            .right_0()
            .bottom_0()
            .w(px(12.))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    let Some((_, _, top, height)) = thumb(&pressed) else {
                        return;
                    };
                    let at = e.position.y - pressed.bounds().top();
                    // Beside the mark, its middle comes to the pointer.
                    let held = if at < top || at > top + height {
                        height / 2.
                    } else {
                        at - top
                    };
                    this.scroll_drag = Some((pressed.clone(), held));
                    this.drag_scroll(e.position.y, window);
                    cx.stop_propagation();
                }),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        if let Some((_, _, top, height)) = thumb(&drawn) {
                            let at = bounds.origin + point(px(4.), top + px(2.));
                            let size = gpui::size(px(5.), height - px(4.));
                            window.paint_quad(
                                fill(Bounds::new(at, size), p.stroke).corner_radii(px(2.5)),
                            );
                        }
                    },
                )
                .size_full(),
            )
    }

    /// Follows the pointer that holds a scroll mark.
    pub(super) fn drag_scroll(&self, y: Pixels, window: &mut Window) {
        if let Some((scroll, held)) = &self.scroll_drag
            && let Some((view, more, _, height)) = thumb(scroll)
        {
            let room = (view - height).max(px(1.));
            let share = ((y - scroll.bounds().top() - *held) / room).clamp(0., 1.);
            let x = scroll.offset().x;
            scroll.set_offset(point(x, -more * share));
            window.refresh();
        }
    }

    /// A dialog over the window: its title and Close at the top, what it says in the middle,
    /// scrolling when it is long, and its buttons at the bottom, always in view.
    pub(super) fn dialog(
        &self,
        title: impl Into<SharedString>,
        body: Div,
        buttons: Option<Div>,
        width: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let p = *cx.global::<Palette>();
        let title = title.into();
        let frame = div()
            .id("dialog")
            .role(Role::Dialog)
            .aria_label(title.clone())
            .track_focus(&self.dialog_focus)
            .flex()
            .flex_col()
            .w(rems(width))
            .max_w(relative(0.94))
            .max_h(relative(0.92))
            .border_1()
            .border_color(p.line)
            .rounded(p.r + px(4.))
            .bg(p.canvas)
            .shadow(p.raised())
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .flex_none()
                    .gap(rems(1.))
                    .px(rems(1.55))
                    .pt(rems(1.4))
                    .child(
                        div()
                            .id("dialog-heading")
                            .role(Role::Heading)
                            .aria_level(2)
                            .aria_label(title.clone())
                            .flex_1()
                            .min_w_0()
                            .pt(rems(0.1))
                            .font_family(theme::title_font(cx))
                            .text_size(theme::DIALOG_TITLE)
                            .line_height(relative(1.3))
                            .child(title),
                    )
                    .child(
                        self.control("dialog-close", Role::Button, "Close", Msg::CloseDialog, cx)
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(rems(2.55))
                            .hover(move |s| s.bg(p.hover))
                            .focus_visible(move |s| s.shadow(p.ring()))
                            .child(icon(Icon::Close, p.ink)),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .child(
                        div()
                            .id("dialog-body")
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.dialog_scroll)
                            .px(rems(1.55))
                            .pt(rems(1.))
                            .pb(rems(if buttons.is_some() { 0.6 } else { 1.55 }))
                            .child(body.flex().flex_col().gap(rems(1.1))),
                    )
                    .child(self.scroll_mark("dialog-mark", &self.dialog_scroll, cx)),
            )
            .children(buttons.map(|b| {
                b.flex()
                    .flex_none()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(rems(0.8))
                    .px(rems(1.55))
                    .pt(rems(0.7))
                    .pb(rems(1.4))
            }))
            .with_animation(
                "dialog-enter",
                Animation::new(Duration::from_millis(160)).with_easing(ease_out_quint()),
                |d, t| d.opacity(0.4 + 0.6 * t).mt(px(5. * (1. - t))),
            );
        deferred(
            div()
                .absolute()
                .inset_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .occlude()
                .bg(p.backdrop)
                .child(frame),
        )
        .with_priority(1)
        .into_any_element()
    }
}

/// The label of a control, unless what it shows starts with an icon and is added after it.
fn words(label: impl Into<SharedString>) -> Option<SharedString> {
    Some(label.into()).filter(|l| !l.is_empty())
}

/// How far down a scrolled part is: the height of what shows, how much more there is, and the
/// mark's top and height at its edge.
fn thumb(scroll: &ScrollHandle) -> Option<(Pixels, Pixels, Pixels, Pixels)> {
    let (view, more) = (scroll.bounds().size.height, scroll.max_offset().y);
    if view <= px(0.) || more <= px(1.) {
        return None;
    }
    let height = (view * (view / (view + more))).max(px(36.)).min(view);
    let top = (view - height) * (-scroll.offset().y / more).clamp(0., 1.);
    Some((view, more, top, height))
}

/// The element id of option `n` of a select.
pub fn option_id(menu: &'static str, n: usize) -> ElementId {
    ElementId::Name(format!("{menu}-option-{n}").into())
}

fn toggled(on: bool) -> Toggled {
    if on { Toggled::True } else { Toggled::False }
}

/// Moves `scroll` just enough to show `bounds` whole with some room around it.
fn reveal(scroll: &ScrollHandle, bounds: Bounds<Pixels>, window: &mut Window) {
    let view = scroll.bounds();
    // A control beside what scrolls, such as a dialog's buttons, is always in view.
    if window.content_mask().bounds.size.height > view.size.height + px(1.) {
        return;
    }
    let room = px(20.).min(view.size.height / 8.);
    let mut offset = scroll.offset();
    let (above, below) = (
        view.top() + room - bounds.top(),
        bounds.bottom() + room - view.bottom(),
    );
    if above > px(0.) {
        offset.y += above;
    } else if below > px(0.) {
        offset.y -= below.min(bounds.top() - view.top() - room);
    }
    offset.y = offset.y.min(px(0.)).max(-scroll.max_offset().y);
    if offset != scroll.offset() {
        scroll.set_offset(offset);
        window.on_next_frame(|window, _| window.refresh());
    }
}

/// The frame of a row of [`Root::radio`]s.
pub fn tabs(p: Palette) -> Div {
    div()
        .flex()
        .flex_wrap()
        .flex_none()
        .gap(rems(0.25))
        .p(px(3.))
        .border_1()
        .border_color(p.line)
        .rounded(p.r)
        .bg(p.rail)
}

/// Marks a control that cannot be used now, with why, and leaves it otherwise.
pub fn unavailable(d: Stateful<Div>, why: Option<impl Into<SharedString>>) -> Stateful<Div> {
    match why {
        Some(why) => d.opacity(0.6).cursor_default().aria_description(why),
        None => d,
    }
}

/// A line that needs reading before anything else on the page.
pub fn banner(color: Rgba, p: Palette) -> Div {
    div()
        .flex()
        .items_center()
        .gap(rems(0.9))
        .mt(rems(1.))
        .px(rems(1.))
        .py(rems(0.6))
        .border_1()
        .border_color(color)
        .rounded(p.r)
        .bg(p.surface)
}
