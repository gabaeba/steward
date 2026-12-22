//! A one-line text field: typing (with IME composition), a caret and a selection moved with the
//! keyboard and the mouse, cut, copy and paste, and the accessible value. Adapted from GPUI's
//! `examples/input.rs`.

use std::ops::Range;

use gpui::{
    AccessibleAction, App, Bounds, ClipboardItem, Context, ElementInputHandler, EntityInputHandler,
    EventEmitter, FocusHandle, KeyBinding, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels,
    Role, ShapedLine, SharedString, TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window,
    accesskit::ActionData, actions, canvas, div, fill, point, prelude::*, px, rems, size,
};

use crate::theme::Palette;

actions!(
    text_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        Home,
        End,
        SelectLeft,
        SelectRight,
        SelectHome,
        SelectEnd,
        SelectAll,
        Cut,
        Copy,
        Paste
    ]
);

pub fn bind_keys(cx: &mut App) {
    const IN: Option<&str> = Some("TextInput");
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, IN),
        KeyBinding::new("delete", Delete, IN),
        KeyBinding::new("left", Left, IN),
        KeyBinding::new("right", Right, IN),
        KeyBinding::new("home", Home, IN),
        KeyBinding::new("end", End, IN),
        KeyBinding::new("shift-left", SelectLeft, IN),
        KeyBinding::new("shift-right", SelectRight, IN),
        KeyBinding::new("shift-home", SelectHome, IN),
        KeyBinding::new("shift-end", SelectEnd, IN),
        KeyBinding::new("ctrl-a", SelectAll, IN),
        KeyBinding::new("ctrl-x", Cut, IN),
        KeyBinding::new("ctrl-c", Copy, IN),
        KeyBinding::new("ctrl-v", Paste, IN),
    ]);
    if cfg!(target_os = "macos") {
        cx.bind_keys([
            KeyBinding::new("cmd-a", SelectAll, IN),
            KeyBinding::new("cmd-x", Cut, IN),
            KeyBinding::new("cmd-c", Copy, IN),
            KeyBinding::new("cmd-v", Paste, IN),
        ]);
    }
}

pub struct TextInput {
    pub focus: FocusHandle,
    id: &'static str,
    label: SharedString,
    placeholder: SharedString,
    content: String,
    marked: Option<Range<usize>>,
    /// Where the selection started, and the caret. Equal when nothing is selected.
    anchor: usize,
    caret: usize,
    /// The text as it was last drawn, where its first letter was and how far it was scrolled.
    drawn: Option<(ShapedLine, Bounds<Pixels>)>,
    scrolled: Pixels,
}

/// Emitted whenever the text changes.
pub struct Changed;

impl EventEmitter<Changed> for TextInput {}

impl TextInput {
    pub fn new(
        id: &'static str,
        label: &str,
        placeholder: &str,
        content: String,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            focus: cx.focus_handle().tab_stop(true),
            id,
            label: label.to_string().into(),
            placeholder: placeholder.to_string().into(),
            anchor: content.len(),
            caret: content.len(),
            content,
            marked: None,
            drawn: None,
            scrolled: px(0.),
        }
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    /// Replaces the whole text, with the caret at its end.
    pub fn set_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        if text != self.content {
            self.caret = text.len();
            self.anchor = self.caret;
            self.content = text;
            window.notify_text_input_changed(&self.focus);
            cx.emit(Changed);
        }
        cx.notify();
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        (self.anchor, self.caret) = (0, self.content.len());
        cx.notify();
    }

    fn selected(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }

    fn before(&self, at: usize) -> usize {
        self.content[..at]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn after(&self, at: usize) -> usize {
        self.content[at..]
            .chars()
            .next()
            .map_or(at, |c| at + c.len_utf8())
    }

    /// Moves the caret, keeping the selection's start when `select`.
    fn go(&mut self, to: usize, select: bool, window: &Window, cx: &mut Context<Self>) {
        self.caret = to;
        if !select {
            self.anchor = to;
        }
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        let r = self.selected();
        let to = if r.is_empty() {
            self.before(r.start)
        } else {
            r.start
        };
        self.go(to, false, window, cx);
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        let r = self.selected();
        let to = if r.is_empty() {
            self.after(r.end)
        } else {
            r.end
        };
        self.go(to, false, window, cx);
    }

    fn insert(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_text_in_range(None, text, window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected().is_empty() {
            self.anchor = self.before(self.caret);
        }
        self.insert("", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected().is_empty() {
            self.anchor = self.after(self.caret);
        }
        self.insert("", window, cx);
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        let r = self.selected();
        if !r.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[r].to_string()));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected().is_empty() {
            self.copy(&Copy, window, cx);
            self.insert("", window, cx);
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pasted) = cx.read_from_clipboard().and_then(|i| i.text()) {
            self.insert(&pasted.replace(['\r', '\n'], " "), window, cx);
        }
    }

    /// The letter boundary nearest to a point of the window.
    fn index_at(&self, at: gpui::Point<Pixels>) -> usize {
        self.drawn.as_ref().map_or(0, |(line, bounds)| {
            // The text may have changed since it was drawn.
            let i = line.closest_index_for_x(at.x - bounds.left() + self.scrolled);
            self.content.floor_char_boundary(i)
        })
    }

    fn mouse_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if e.click_count > 1 {
            return self.select_all(cx);
        }
        self.go(self.index_at(e.position), e.modifiers.shift, window, cx);
    }

    fn mouse_move(&mut self, e: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if e.pressed_button == Some(MouseButton::Left) && self.focus.is_focused(window) {
            self.go(self.index_at(e.position), true, window, cx);
        }
    }

    /// The text as one shaped line, with what an input method is composing underlined.
    fn shape(&self, color: gpui::Hsla, window: &Window) -> ShapedLine {
        let style = window.text_style();
        let text: SharedString = self.content.clone().into();
        let run = TextRun {
            len: text.len(),
            font: style.font(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let marked = self.marked.clone().unwrap_or(0..0);
        let runs: Vec<TextRun> = [
            (marked.start, false),
            (marked.len(), true),
            (text.len() - marked.end, false),
        ]
        .into_iter()
        .filter(|(len, _)| *len > 0)
        .map(|(len, composing)| TextRun {
            len,
            underline: composing.then_some(UnderlineStyle {
                color: Some(color),
                thickness: px(1.),
                wavy: false,
            }),
            ..run.clone()
        })
        .collect();
        let font_size = style.font_size.to_pixels(window.rem_size());
        window
            .text_system()
            .shape_line(text, font_size, &runs, None)
    }

    /// Draws the selection, the text and the caret, scrolled so the caret is in view.
    fn draw(&mut self, bounds: Bounds<Pixels>, p: Palette, window: &mut Window, cx: &mut App) {
        let line = self.shape(p.ink.into(), window);
        let caret = line.x_for_index(self.caret);
        let room = bounds.size.width - px(2.);
        let most = (line.width - room).max(px(0.));
        self.scrolled = self
            .scrolled
            .max(caret - room)
            .min(caret)
            .clamp(px(0.), most);
        let origin = bounds.origin - point(self.scrolled, px(0.));
        let focused = self.focus.is_focused(window);
        let r = self.selected();
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            if focused && !r.is_empty() {
                let (from, to) = (line.x_for_index(r.start), line.x_for_index(r.end));
                let area = Bounds::new(
                    origin + point(from, px(0.)),
                    size(to - from, bounds.size.height),
                );
                window.paint_quad(fill(area, p.marked));
            }
            // Text that cannot be drawn is left out, as GPUI's own text does.
            let _ = line.paint(
                origin,
                bounds.size.height,
                TextAlign::Left,
                None,
                window,
                cx,
            );
            if focused {
                let height = bounds.size.height * 0.78;
                let at = origin + point(caret, (bounds.size.height - height) / 2.);
                window.paint_quad(fill(Bounds::new(at, size(px(1.5), height)), p.ink));
            }
        });
        self.drawn = Some((line, bounds));
    }

    fn to_utf8(&self, utf16: usize) -> usize {
        let mut units = 0;
        for (i, ch) in self.content.char_indices() {
            if units >= utf16 {
                return i;
            }
            units += ch.len_utf16();
        }
        self.content.len()
    }

    fn to_utf16(&self, utf8: usize) -> usize {
        self.content.get(..utf8).map_or_else(
            || self.content.encode_utf16().count(),
            |s| s.encode_utf16().count(),
        )
    }

    fn range_from_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.to_utf8(r.start)..self.to_utf8(r.end)
    }

    /// The range the platform asked for, else the composition, else the selection.
    fn target(&self, range: Option<Range<usize>>) -> Range<usize> {
        range
            .map(|r| self.range_from_utf16(&r))
            .or(self.marked.clone())
            .unwrap_or_else(|| self.selected())
    }

    fn replace(&mut self, range: Range<usize>, text: &str) -> usize {
        let end = range.end.min(self.content.len());
        let start = range.start.min(end);
        self.content.replace_range(start..end, text);
        start
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let r = self.range_from_utf16(&range);
        adjusted.replace(self.to_utf16(r.start)..self.to_utf16(r.end));
        self.content.get(r).map(str::to_string)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let r = self.selected();
        Some(UTF16Selection {
            range: self.to_utf16(r.start)..self.to_utf16(r.end),
            reversed: self.caret < self.anchor,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked
            .as_ref()
            .map(|r| self.to_utf16(r.start)..self.to_utf16(r.end))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked = None;
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.target(range);
        let start = self.replace(range, text);
        self.marked = None;
        self.caret = start + text.len();
        self.anchor = self.caret;
        window.notify_text_input_changed(&self.focus);
        cx.emit(Changed);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.target(range);
        let start = self.replace(range, text);
        self.marked = (!text.is_empty()).then(|| start..start + text.len());
        self.caret = start + text.len();
        self.anchor = self.caret;
        window.notify_text_input_changed(&self.focus);
        cx.emit(Changed);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let r = self.range_from_utf16(&range);
        let (line, _) = self.drawn.as_ref()?;
        let x = |i| bounds.left() + line.x_for_index(i) - self.scrolled;
        Some(Bounds::from_corners(
            point(x(r.start), bounds.top()),
            point(x(r.end), bounds.bottom()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        at: gpui::Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.to_utf16(self.index_at(at)))
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.to_utf16(self.content.len()))
    }
}

impl Render for TextInput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *cx.global::<Palette>();
        let entity = cx.entity();
        let focus = self.focus.clone();
        let weak = entity.downgrade();
        let empty = self.content.is_empty();
        div()
            .id(self.id)
            .key_context("TextInput")
            .track_focus(&self.focus)
            .role(Role::TextInput)
            .aria_label(self.label.clone())
            .aria_value(SharedString::from(self.content.clone()))
            .aria_placeholder(self.placeholder.clone())
            .on_a11y_action(AccessibleAction::SetValue, move |data, window, cx| {
                if let Some(ActionData::Value(v)) = data {
                    let text = v.to_string();
                    weak.update(cx, |this, cx| this.set_text(text, window, cx))
                        .ok();
                }
            })
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(|this, _: &Home, window, cx| this.go(0, false, window, cx)))
            .on_action(cx.listener(|this, _: &End, window, cx| {
                this.go(this.content.len(), false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectLeft, window, cx| {
                this.go(this.before(this.caret), true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectRight, window, cx| {
                this.go(this.after(this.caret), true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectHome, window, cx| {
                this.go(0, true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectEnd, window, cx| {
                this.go(this.content.len(), true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| this.select_all(cx)))
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::paste))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .relative()
            .flex()
            .items_center()
            .flex_1()
            .min_w_0()
            .h(rems(1.5))
            .whitespace_nowrap()
            .cursor_text()
            .when(empty, |d| {
                d.child(
                    div()
                        .truncate()
                        .text_color(p.sub)
                        .child(self.placeholder.clone()),
                )
            })
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window: &mut Window, cx: &mut App| {
                        window.handle_input(
                            &focus,
                            ElementInputHandler::new(bounds, entity.clone()),
                            cx,
                        );
                        entity.update(cx, |this, cx| this.draw(bounds, p, window, cx));
                    },
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
    }
}
