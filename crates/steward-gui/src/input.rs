//! A one-line text field: typing (with IME composition), Backspace, paste, and the
//! accessible value. The caret stays at the end; there is no selection or mouse placement.
//! Adapted from GPUI's `examples/input.rs`.

use std::ops::Range;

use gpui::{
    AccessibleAction, App, Bounds, Context, ElementInputHandler, EntityInputHandler, EventEmitter,
    FocusHandle, Pixels, Role, SharedString, UTF16Selection, Window, accesskit::ActionData,
    actions, canvas, div, prelude::*, px,
};

use crate::view::Palette;

actions!(text_input, [Backspace, Paste]);

pub struct TextInput {
    pub focus: FocusHandle,
    id: &'static str,
    label: SharedString,
    placeholder: SharedString,
    content: String,
    marked: Option<Range<usize>>,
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
            content,
            marked: None,
        }
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    pub fn set_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        if text != self.content {
            self.content = text;
            window.notify_text_input_changed(&self.focus);
            cx.emit(Changed);
        }
        cx.notify();
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        let mut text = self.content.clone();
        text.pop();
        self.set_text(text, window, cx);
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pasted) = cx.read_from_clipboard().and_then(|i| i.text()) {
            let text = self.content.clone() + &pasted.replace(['\r', '\n'], " ");
            self.set_text(text, window, cx);
        }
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

    /// The range the platform asked for, else the composition, else the caret at the end.
    fn target(&self, range: Option<Range<usize>>) -> Range<usize> {
        range
            .map(|r| self.range_from_utf16(&r))
            .or(self.marked.clone())
            .unwrap_or(self.content.len()..self.content.len())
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
        let end = self.to_utf16(self.content.len());
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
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
        let mut content = self.content.clone();
        let end = range.end.min(content.len());
        content.replace_range(range.start.min(end)..end, text);
        self.set_text(content, window, cx);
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
        window.notify_text_input_changed(&self.focus);
        cx.emit(Changed);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // The composition window opens at the field; the caret position is not measured.
        Some(bounds)
    }

    fn character_index_for_point(
        &mut self,
        _: gpui::Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.to_utf16(self.content.len()))
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *cx.global::<Palette>();
        let entity = cx.entity();
        let focus = self.focus.clone();
        let focused = focus.is_focused(window);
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
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::paste))
            .relative()
            .flex()
            .items_center()
            .flex_1()
            .min_w_0()
            .h(px(22.))
            .overflow_hidden()
            .whitespace_nowrap()
            .cursor_text()
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window: &mut Window, cx: &mut App| {
                        window.handle_input(&focus, ElementInputHandler::new(bounds, entity), cx)
                    },
                )
                .absolute()
                .size_full(),
            )
            .when(!empty, |d| d.child(self.content.clone()))
            .when(focused, |d| {
                d.child(
                    div()
                        .flex_none()
                        .w(px(1.5))
                        .h(px(16.))
                        .mx(px(1.))
                        .bg(p.text),
                )
            })
            .when(empty, |d| {
                d.child(div().text_color(p.muted).child(self.placeholder.clone()))
            })
    }
}
