//! GPUI spike for ADR-012: one window with text, a clickable and keyboard-focusable
//! button exposed to assistive technology, and quit on close. Not part of steward.

use gpui::{
    App, Bounds, Context, Role, TitlebarOptions, Window, WindowBounds, WindowOptions, div,
    prelude::*, px, rgb, size, text,
};
use gpui_platform::application;

struct Spike {
    clicks: u32,
}

impl Render for Spike {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .size_full()
            .gap_3()
            .p_6()
            .bg(rgb(0x1f2328))
            .text_color(rgb(0xe6edf3))
            .child(div().text_xl().child("steward GPUI spike"))
            .child(format!(
                "{} {} on {}",
                std::env::consts::OS,
                std::env::consts::ARCH,
                env!("CARGO_PKG_NAME")
            ))
            .child(
                div()
                    .id("count")
                    .focusable()
                    .tab_stop(true)
                    .role(Role::Button)
                    .aria_label("Count clicks")
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .bg(rgb(0x2f81f7))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.clicks += 1;
                        cx.notify();
                    }))
                    .child(text!(format!("Clicked {} times", self.clicks))),
            )
    }
}

fn main() {
    application().run(|cx: &mut App| {
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(420.), px(220.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("steward GPUI spike".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_, cx| cx.new(|_| Spike { clicks: 0 }),
        )
        .detach_and_log_err(cx);
    });
}
