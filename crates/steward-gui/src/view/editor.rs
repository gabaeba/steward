//! The Appearance section: the mode, the themes with their previews, the colors of a theme with
//! a picker, text and layout, and importing and exporting themes. Everything shows at once and
//! is saved with the settings.

use std::cell::Cell;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use anyhow::Context as _;
use gpui::{
    AnyElement, Bounds, Context, Div, ElementId, Entity, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, PathPromptOptions, Pixels, Role, SharedString, Stateful, Window, canvas, div,
    linear_color_stop, linear_gradient, prelude::*, px, relative, rems, rgba,
};
use steward_app::appearance::{
    self, Appearance, Color, Corners, CustomTheme, MAX_THEME_BYTES, Rows, TEXT_SIZES, ThemeColors,
};
use steward_app::settings::Theme;

use super::ui::{
    Choice, Tone, badge, block, code, heading2, named, over, panel, small, tabs, unavailable,
};
use super::{Dialog, Look, Msg, Root};
use crate::assets::{self, Icon, icon, icon_sized, layer};
use crate::input::{Changed, TextInput};
use crate::model::Page;
use crate::theme::{self, PRESETS, Palette, Token};

/// Id of the part that shows the less used colors.
const MORE: &str = "more-colors";

/// What the Appearance page keeps besides the settings.
pub(super) struct Editor {
    /// The mode on screen, whose theme the page edits.
    pub dark: bool,
    /// The color whose picker is open.
    pub token: Option<Token>,
    /// Hue, saturation and value of the picker. Kept apart from the color, which has no hue
    /// when it is gray.
    hsv: (f64, f64, f64),
    name: Entity<TextInput>,
    name_error: Option<String>,
    hex: Entity<TextInput>,
    hex_error: Option<String>,
    /// The part of the picker a drag began on: the hue strip, or the square.
    pub dragging: Option<bool>,
    /// Where the picker's square and strip were drawn.
    square: Rc<Cell<Bounds<Pixels>>>,
    strip: Rc<Cell<Bounds<Pixels>>>,
    /// Where the square was when a change made a copy of the theme. The copy adds its preview
    /// and its name above the picker; the page scrolls by as much, so the picker stays under
    /// the pointer.
    keep: Rc<Cell<Option<Pixels>>>,
}

impl Editor {
    pub fn new(name: Entity<TextInput>, hex: Entity<TextInput>) -> Self {
        Self {
            dark: false,
            token: None,
            hsv: (0., 0., 0.),
            name,
            name_error: None,
            hex,
            hex_error: None,
            dragging: None,
            square: Rc::default(),
            strip: Rc::default(),
            keep: Rc::default(),
        }
    }
}

/// A theme in small: the sidebar, a heading, the lookout's hills and a panel.
fn preview(c: &ThemeColors, line: gpui::Rgba) -> Div {
    let [canvas, rail, surface, ink, sub, accent, notice, sun] = [
        c.background,
        c.sidebar,
        c.panel,
        c.text,
        c.secondary,
        c.accent,
        c.notice,
        c.sun,
    ]
    .map(theme::paint);
    // Places on a drawing of 150 by 78, as the approved one has them.
    let at = |x: f32, y: f32, w: f32, h: f32| {
        div()
            .absolute()
            .left(relative(x / 150.))
            .top(relative(y / 78.))
            .w(relative(w / 150.))
            .h(relative(h / 78.))
    };
    let bar = |x, y, w, h, color| at(x, y, w, h).rounded(px(2.)).bg(color);
    let mut faint = sub;
    faint.a = 0.6;
    let edge = theme::paint(theme::blend(c.panel, c.text, 0.18));
    div()
        .relative()
        .w_full()
        .aspect_ratio(150. / 78.)
        .overflow_hidden()
        .rounded(px(6.))
        .border_1()
        .border_color(line)
        .bg(canvas)
        .child(at(0., 0., 38., 78.).bg(rail))
        .child(bar(6., 10., 19., 4., ink))
        .child(bar(6., 24., 24., 2., faint))
        .child(bar(6., 32., 16., 2., faint))
        .child(bar(6., 40., 20., 2., faint))
        .child(bar(46., 12., 32., 5., ink))
        .child(at(107., 9., 14., 14.).child(div().size_full().rounded_full().bg(sun)))
        .child(layer(
            assets::HILLS_FAR,
            theme::paint(theme::blend(c.background, c.accent, 0.55)),
        ))
        .child(layer(assets::HILLS_NEAR, accent))
        .child(
            at(46., 35., 95., 33.)
                .rounded(px(4.))
                .border_1()
                .border_color(edge)
                .bg(surface),
        )
        .child(at(52., 42., 6., 6.).rounded_full().bg(notice))
        .child(at(52., 54., 6., 6.).rounded_full().bg(accent))
        .child(bar(64., 43.7, 35., 2.6, ink))
        .child(bar(64., 55.7, 27., 2.6, ink))
        .child(bar(114., 43.5, 19., 3., accent))
        .child(bar(114., 55.5, 19., 3., accent))
}

/// A file name for a theme: its letters, digits and spaces.
fn file_name(theme: &str) -> String {
    let name: String = theme
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect();
    format!(
        "{}.steward-theme.json",
        name.trim_matches('-').to_lowercase()
    )
}

/// Reads a theme file, no further than its largest size.
fn read_theme(path: &Path) -> anyhow::Result<CustomTheme> {
    let file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(MAX_THEME_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("reading {}", path.display()))?;
    appearance::import_theme(&bytes)
        .map_err(|why| anyhow::anyhow!("{} cannot be used: {why}", path.display()))
}

impl Root {
    fn looks(&mut self) -> &mut Appearance {
        &mut self.settings.appearance
    }

    pub(super) fn look(&mut self, look: Look, window: &mut Window, cx: &mut Context<Self>) {
        let dark = self.editor.dark;
        match look {
            Look::Theme(name) => {
                self.editor.token = None;
                theme::show(self.looks(), dark, &name);
            }
            Look::MoreContrast => {
                let a = self.looks();
                a.increase_contrast = !a.increase_contrast;
            }
            Look::Font(f) => self.looks().font = f,
            Look::TextSize(step) => {
                let a = self.looks();
                a.text_size = a
                    .text_size
                    .saturating_add_signed(step)
                    .clamp(*TEXT_SIZES.start(), *TEXT_SIZES.end());
            }
            Look::Rows(r) => self.looks().rows = r,
            Look::Corners(c) => self.looks().corners = c,
            Look::ReduceMotion => {
                let a = self.looks();
                a.reduce_motion = !a.reduce_motion;
            }
            Look::Token(t) => {
                let open = self.editor.token != Some(t);
                self.editor.token = open.then_some(t);
                self.editor.hex_error = None;
                self.sync_editor(window, cx);
                return;
            }
            Look::ResetColors => theme::reset_colors(self.looks(), dark),
            Look::ResetLayout => {
                let d = Appearance::default();
                let a = self.looks();
                (a.font, a.text_size, a.rows, a.corners, a.reduce_motion) =
                    (d.font, d.text_size, d.rows, d.corners, d.reduce_motion);
            }
            Look::ResetAll => {
                self.dialog = None;
                self.editor.token = None;
                self.settings.theme = Theme::default();
                let a = self.looks();
                *a = Appearance {
                    custom_themes: std::mem::take(&mut a.custom_themes),
                    ..Appearance::default()
                };
            }
            Look::Duplicate => {
                let name = theme::duplicate(self.looks(), dark);
                self.say(format!("Made {name}. Name it and change its colors."), cx);
            }
            Look::DeleteTheme(name) => {
                self.dialog = None;
                self.editor.token = None;
                self.looks().remove_theme(&name);
                self.say(format!("Deleted {name}."), cx);
            }
            Look::Import => return self.import_theme(window, cx),
            Look::Export => return self.export_theme(window, cx),
        }
        self.apply_theme(window, cx);
        self.save_settings();
    }

    /// The fields follow the theme on screen, except the one being typed in.
    pub(super) fn sync_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t = theme::active(&self.settings.appearance, self.editor.dark);
        let (name, colors) = (t.name.to_string(), t.colors);
        let field = self.editor.name.clone();
        if !field.read(cx).focus.is_focused(window) {
            self.editor.name_error = None;
            field.update(cx, |f, cx| f.set_text(name, window, cx));
        }
        if let Some(token) = self.editor.token {
            let color = token.of(&colors);
            let (h, s, v) = self.editor.hsv;
            if theme::from_hsv(h, s, v) != color {
                self.editor.hsv = theme::to_hsv(color);
            }
            let field = self.editor.hex.clone();
            if !field.read(cx).focus.is_focused(window) {
                self.editor.hex_error = None;
                field.update(cx, |f, cx| f.set_text(color.to_string(), window, cx));
            }
        }
    }

    fn edit_color(&mut self, color: Color, window: &mut Window, cx: &mut Context<Self>) {
        let Some(token) = self.editor.token else {
            return;
        };
        let dark = self.editor.dark;
        let now = theme::active(&self.settings.appearance, dark);
        if token.of(&now.colors) != color {
            if now.custom.is_none() {
                self.editor.keep.set(Some(self.editor.square.get().top()));
            }
            theme::edit(self.looks(), dark, token, color);
            self.apply_theme(window, cx);
            self.save_soon(cx);
        }
    }

    pub(super) fn hex_changed(
        &mut self,
        input: &Entity<TextInput>,
        _: &Changed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = input.read(cx).text().to_string();
        match Color::parse(&text) {
            Some(c) => {
                self.editor.hex_error = None;
                self.edit_color(c, window, cx);
            }
            None => {
                self.editor.hex_error =
                    Some("Enter a color like #16644f; the color stays as it is.".into());
            }
        }
        cx.notify();
    }

    pub(super) fn theme_name_changed(
        &mut self,
        input: &Entity<TextInput>,
        _: &Changed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = input.read(cx).text().to_string();
        let dark = self.editor.dark;
        let current = theme::active(&self.settings.appearance, dark)
            .name
            .to_string();
        self.editor.name_error = None;
        if text.trim() != current {
            match theme::rename(self.looks(), dark, &text) {
                Ok(()) => {
                    self.apply_theme(window, cx);
                    self.save_soon(cx);
                }
                Err(why) => {
                    self.editor.name_error =
                        Some(format!("Not renamed: {why}. The name stays {current}."));
                }
            }
        }
        cx.notify();
    }

    /// Reads a theme file the user picks and shows it in the mode it is for.
    fn import_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import theme".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let path = match paths.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                Ok(Ok(None)) | Err(_) => None,
                Ok(Err(e)) => {
                    this.update(cx, |this, cx| {
                        this.error = Some(format!("Could not open the file dialog: {e:#}"));
                        cx.notify();
                    })
                    .ok();
                    None
                }
            };
            let Some(path) = path else { return };
            let read = cx
                .background_executor()
                .spawn(async move { read_theme(&path) })
                .await;
            this.update_in(cx, |this, window, cx| {
                match read {
                    Ok(theme) => {
                        let mode = if theme.dark { "dark" } else { "light" };
                        let name = theme::adopt(this.looks(), theme);
                        this.apply_theme(window, cx);
                        this.save_settings();
                        this.say(format!("Imported {name} as the {mode} theme."), cx);
                    }
                    Err(e) => this.error = Some(format!("The theme was not imported: {e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Writes the theme on screen to a file the user names.
    fn export_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t = theme::active(&self.settings.appearance, self.editor.dark);
        let theme = CustomTheme {
            name: t.name.into(),
            dark: self.editor.dark,
            based_on: t.base.name.into(),
            colors: t.colors,
        };
        let dir = std::env::home_dir()
            .or_else(|| self.config.parent().map(PathBuf::from))
            .unwrap_or_default();
        let path = cx.prompt_for_new_path(&dir, Some(&file_name(&theme.name)));
        cx.spawn_in(window, async move |this, cx| {
            let path = match path.await {
                Ok(Ok(Some(p))) => p,
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(e)) => {
                    this.update(cx, |this, cx| {
                        this.error = Some(format!("Could not open the save dialog: {e:#}"));
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            let done = cx
                .background_executor()
                .spawn(async move {
                    std::fs::write(&path, appearance::export_theme(&theme))
                        .with_context(|| format!("writing {}", path.display()))?;
                    anyhow::Ok(format!("Exported {} to {}", theme.name, path.display()))
                })
                .await;
            this.update(cx, |this, cx| {
                match done {
                    Ok(s) => this.say(s, cx),
                    Err(e) => this.error = Some(format!("Export failed: {e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn appearance(&self, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let a = &self.settings.appearance;
        let dark = self.editor.dark;
        let modes = [
            (Theme::Light, "Light", Icon::Sun),
            (Theme::Dark, "Dark", Icon::Moon),
            (Theme::System, "System", Icon::Environments),
        ];
        let modes = modes.into_iter().fold(tabs(p), |t, (mode, label, i)| {
            let on = self.settings.theme == mode;
            t.child(
                self.radio(
                    ElementId::Name(format!("theme-{label}").into()),
                    format!("Theme {label}"),
                    "",
                    on,
                    Msg::Theme(mode),
                    cx,
                )
                .child(icon(i, if on { p.accent } else { p.ink }))
                .child(label),
            )
        });
        let shown = if dark { "Dark" } else { "Light" };
        let shown = if self.settings.theme == Theme::System {
            format!("Following your system · {shown}")
        } else {
            shown.to_string()
        };
        let current = theme::active(a, dark).name.to_string();
        let presets = PRESETS
            .iter()
            .filter(|t| t.dark == dark)
            .map(|t| (t.name.to_string(), t.colors));
        let custom = a
            .themes()
            .filter(|t| t.dark == dark)
            .map(|t| (t.name.clone(), t.colors));
        let swatches = presets.chain(custom).map(|(name, colors)| {
            let on = name == current;
            self.control(
                ElementId::Name(format!("use-theme-{name}").into()),
                Role::RadioButton,
                format!("Use theme {name}"),
                Msg::Look(Look::Theme(name.clone())),
                cx,
            )
            .aria_toggled(if on {
                gpui::Toggled::True
            } else {
                gpui::Toggled::False
            })
            .flex()
            .flex_col()
            .min_w_0()
            .gap(rems(0.48))
            .p(rems(0.32))
            .text_size(rems(0.88))
            .font_weight(theme::SEMIBOLD)
            .hover(move |s| s.bg(p.hover))
            .when(on, |d| d.text_color(p.accent).font_weight(theme::BOLD))
            .child(
                div()
                    .rounded(px(6.))
                    .when(on, |d| d.shadow(p.ring_near()))
                    .child(preview(&colors, p.line)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(rems(0.35))
                    .min_w_0()
                    .when(on, |d| d.child(icon_sized(Icon::Ok, p.accent, 0.9)))
                    .child(div().min_w_0().truncate().child(name)),
            )
        });
        let columns = if self.narrow { 3 } else { 4 };
        let unusable = a.unusable.iter().map(|u| {
            super::ui::banner(p.warn, p)
                .child(icon(Icon::Alert, p.warn))
                .child(div().flex_1().min_w_0().child(format!(
                    "The settings file has something this page cannot use. {u}"
                )))
        });
        div()
            .children(unusable)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(rems(0.8))
                    .mt(rems(1.5))
                    .child(modes)
                    .child(small(p).child(shown)),
            )
            .child(
                div()
                    .grid()
                    .grid_cols(columns)
                    .gap_x(rems(0.65))
                    .gap_y(rems(0.85))
                    .mt(rems(1.3))
                    .children(swatches),
            )
            .child(
                div()
                    .flex()
                    .when(self.compact, |d| d.flex_col())
                    .items_start()
                    .gap(rems(1.6))
                    .mt(rems(1.4))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(rems(1.))
                            .min_w_0()
                            .w_full()
                            .when(!self.compact, |d| d.w(relative(0.5)).flex_none())
                            .child(self.colors(cx))
                            .child(self.text_and_layout(cx)),
                    )
                    .child(self.sample(cx)),
            )
    }

    /// The colors of the theme on screen, and what can be done with it.
    fn colors(&self, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let a = &self.settings.appearance;
        let t = theme::active(a, self.editor.dark);
        let (protected, adjusted) = theme::protect(&t.colors, t.base, a.increase_contrast);
        let is_custom = t.custom.is_some();
        let changed = t.colors != t.base.colors;
        let reset = self.link(
            "reset-colors",
            "Reset colors",
            "Reset colors",
            Msg::Look(Look::ResetColors),
            cx,
        );
        let head = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(rems(0.8))
            .child(heading2("theme-heading", t.name.to_string()).min_w_0())
            .when(is_custom && changed, |d| d.child(reset));
        let about = if is_custom {
            format!("Your theme, made from {}.", t.base.name)
        } else {
            "Built in. Changing a color makes a copy, which you can name.".into()
        };
        let name = is_custom.then(|| {
            div()
                .flex()
                .items_start()
                .justify_between()
                .gap(rems(0.8))
                .child(div().pt(rems(0.5)).child("Name"))
                .child(self.field(&self.editor.name, self.editor.name_error.as_ref(), 17., cx))
        });
        let grid = |tokens: &[Token]| {
            div()
                .grid()
                .grid_cols(2)
                .gap(rems(0.7))
                .children(tokens.iter().map(|t2| self.token(*t2, &t.colors, cx)))
        };
        let open = self.editor.token;
        let picker = |among: &[Token]| {
            open.filter(|t| among.contains(t))
                .map(|t| self.picker(t, cx))
        };
        let more = self.unfolded.contains(MORE);
        let mut warning = String::new();
        if !adjusted.is_empty() {
            let names: Vec<&str> = adjusted.iter().map(|t| t.name()).collect();
            warning = format!(
                " · Contrast protection adjusted {} on screen, so text stays readable.",
                names.join(", ").to_lowercase()
            );
        }
        let reads = format!(
            "Body text {:.1}:1 · Accent {:.1}:1{warning}",
            theme::contrast(protected.text, protected.panel),
            theme::contrast(protected.accent, protected.panel),
        );
        let action = |id: &'static str, label: &'static str, msg: Msg| {
            self.button(id, label, label, msg, cx).min_h(rems(2.2))
        };
        let delete = is_custom.then(|| {
            action(
                "delete-theme",
                "Delete theme",
                Msg::Open(Dialog::DeleteTheme(t.name.to_string())),
            )
            .text_color(p.danger)
        });
        div()
            .flex()
            .flex_col()
            .gap(rems(0.9))
            .child(div().child(head).child(small(p).child(about)))
            .children(name)
            .child(grid(&Token::MAIN))
            .children(picker(&Token::MAIN))
            .child(self.fold(MORE, "More colors".into(), cx))
            .when(more, |d| {
                d.child(grid(&Token::MORE)).children(picker(&Token::MORE))
            })
            .child(self.check_box(
                "increase-contrast",
                "Increase contrast",
                a.increase_contrast,
                Msg::Look(Look::MoreContrast),
                cx,
            ))
            .child(small(p).child(reads))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(rems(0.6))
                    .child(action(
                        "duplicate-theme",
                        "Duplicate",
                        Msg::Look(Look::Duplicate),
                    ))
                    .child(action("import-theme", "Import…", Msg::Look(Look::Import)))
                    .child(action("export-theme", "Export…", Msg::Look(Look::Export)))
                    .children(delete),
            )
    }

    /// One color of the theme; it opens the picker under the group.
    fn token(&self, t: Token, colors: &ThemeColors, cx: &Context<Self>) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        let color = t.of(colors);
        let open = self.editor.token == Some(t);
        let well = self.control(
            ElementId::Name(format!("color-{}", t.name()).into()),
            Role::ColorWell,
            format!("{} color", t.name()),
            Msg::Look(Look::Token(t)),
            cx,
        );
        self.expands(well, open, Msg::Look(Look::Token(t)), cx)
            .aria_value(SharedString::from(color.to_string()))
            .flex()
            .items_center()
            .gap(rems(0.65))
            .p(rems(0.2))
            .hover(move |s| s.bg(p.hover))
            .child(
                div()
                    .flex_none()
                    .size(rems(2.5))
                    .p(px(3.))
                    .border_1()
                    .border_color(if open { p.accent } else { p.stroke })
                    .rounded(px(7.))
                    .bg(p.surface)
                    .child(div().size_full().rounded(px(4.)).bg(theme::paint(color))),
            )
            .child(
                div()
                    .min_w_0()
                    .child(t.name())
                    .child(code(color.to_string(), cx).text_color(p.sub)),
            )
    }

    /// Takes a place on the square (saturation and value) or the strip (hue), 0 to 1 each.
    fn pick(&mut self, hue: bool, x: f64, y: f64, window: &mut Window, cx: &mut Context<Self>) {
        let (x, y) = (x.clamp(0., 1.), y.clamp(0., 1.));
        if hue {
            self.editor.hsv.0 = x * 359.9;
        } else {
            (self.editor.hsv.1, self.editor.hsv.2) = (x, 1. - y);
        }
        let (h, s, v) = self.editor.hsv;
        self.edit_color(theme::from_hsv(h, s, v), window, cx);
        cx.notify();
    }

    /// The square or the strip: dragging on it and the arrow keys pick a color.
    fn surface(&self, hue: bool, name: &'static str, cx: &Context<Self>) -> Stateful<Div> {
        let p = *cx.global::<Palette>();
        let id: ElementId = if hue { "hue" } else { "shade" }.into();
        let focus = self.focus_of(&id, cx);
        let place = if hue {
            self.editor.strip.clone()
        } else {
            self.editor.square.clone()
        };
        let (down, drag) = (place.clone(), place.clone());
        // The square is drawn first and moves the page for both.
        let keep = if hue {
            Rc::default()
        } else {
            self.editor.keep.clone()
        };
        let scroll = self.page_scroll.clone();
        let share = |at: gpui::Point<Pixels>, b: Bounds<Pixels>| {
            (
                f64::from((at.x - b.left()) / b.size.width.max(px(1.))),
                f64::from((at.y - b.top()) / b.size.height.max(px(1.))),
            )
        };
        div()
            .id(id)
            .track_focus(&focus)
            .role(Role::Slider)
            .aria_label(name)
            .relative()
            .w_full()
            .rounded(px(6.))
            .cursor_pointer()
            .focus_visible(move |s| s.shadow(p.ring()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    let (x, y) = share(e.position, down.get());
                    this.editor.dragging = Some(hue);
                    this.pick(hue, x, y, window, cx);
                }),
            )
            .on_mouse_move(cx.listener(move |this, e: &MouseMoveEvent, window, cx| {
                if e.pressed_button == Some(MouseButton::Left) && this.editor.dragging == Some(hue)
                {
                    let (x, y) = share(e.position, drag.get());
                    this.pick(hue, x, y, window, cx);
                }
            }))
            .on_key_down(cx.listener(move |this, e: &KeyDownEvent, window, cx| {
                let (dx, dy) = match e.keystroke.key.as_str() {
                    "left" => (-0.02, 0.),
                    "right" => (0.02, 0.),
                    "up" => (0., -0.02),
                    "down" => (0., 0.02),
                    _ => return,
                };
                cx.stop_propagation();
                let (h, s, v) = this.editor.hsv;
                if hue {
                    this.pick(true, h / 359.9 + dx - dy, 0., window, cx);
                } else {
                    this.pick(false, s + dx, 1. - v + dy, window, cx);
                }
            }))
            .child(
                canvas(
                    move |bounds, window, _| {
                        place.set(bounds);
                        if let Some(top) = keep.take() {
                            let at = scroll.offset();
                            let y = at.y - (bounds.top() - top);
                            scroll.set_offset(gpui::point(at.x, y.min(px(0.))));
                            window.on_next_frame(|window, _| window.refresh());
                        }
                    },
                    |_, _, _, _| (),
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
    }

    fn picker(&self, t: Token, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let (h, s, v) = self.editor.hsv;
        let knob = |color: Color| {
            div()
                .absolute()
                .size(px(16.))
                .ml(px(-8.))
                .rounded_full()
                .border_2()
                .border_color(gpui::white())
                .shadow_sm()
                .bg(theme::paint(color))
        };
        let pure = theme::from_hsv(h, 1., 1.);
        let (clear_white, clear_black) = (rgba(0xffff_ff00), rgba(0x0000_0000));
        let square = self
            .surface(false, "Saturation and brightness", cx)
            .aria_value(SharedString::from(format!(
                "saturation {:.0}%, brightness {:.0}%",
                s * 100.,
                v * 100.
            )))
            .h(rems(8.5))
            .bg(theme::paint(pure))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .size_full()
                    .rounded(px(6.))
                    .bg(linear_gradient(
                        90.,
                        linear_color_stop(gpui::white(), 0.),
                        linear_color_stop(clear_white, 1.),
                    )),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .size_full()
                    .rounded(px(6.))
                    .bg(linear_gradient(
                        180.,
                        linear_color_stop(clear_black, 0.),
                        linear_color_stop(gpui::black(), 1.),
                    )),
            )
            .child(
                knob(theme::from_hsv(h, s, v))
                    .mt(px(-8.))
                    .left(relative(s as f32))
                    .top(relative(1. - v as f32)),
            );
        let strip = self
            .surface(true, "Hue", cx)
            .aria_numeric_value(h.round())
            .aria_min_numeric_value(0.)
            .aria_max_numeric_value(360.)
            .flex()
            .h(px(16.))
            .children((0..6).map(|n| {
                let at = |n: i32| theme::paint(theme::from_hsv(f64::from(n) * 60., 1., 1.));
                div()
                    .h_full()
                    .flex_1()
                    .when(n == 0, |d| d.rounded_l(px(6.)))
                    .when(n == 5, |d| d.rounded_r(px(6.)))
                    .bg(linear_gradient(
                        90.,
                        linear_color_stop(at(n), 0.),
                        linear_color_stop(at(n + 1), 1.),
                    ))
            }))
            .child(knob(pure).top_0().left(relative((h / 360.) as f32)));
        panel(p)
            .gap(rems(0.9))
            .p(rems(0.9))
            .child(square)
            .child(strip)
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap(rems(0.8))
                    .child(div().pt(rems(0.5)).child(format!("{} value", t.name())))
                    .child(self.field(&self.editor.hex, self.editor.hex_error.as_ref(), 8., cx)),
            )
    }

    fn text_and_layout(&self, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let a = &self.settings.appearance;
        let line = |label: &'static str, control: AnyElement| {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(rems(0.8))
                .child(label)
                .child(control)
        };
        let fonts = theme::interface_fonts(cx);
        let current = a
            .font
            .as_ref()
            .and_then(|f| fonts.iter().position(|x| x == f))
            .map_or(0, |i| i + 1);
        let choices = std::iter::once(Choice::new("System default", Msg::Look(Look::Font(None))))
            .chain(
                fonts
                    .iter()
                    .map(|f| Choice::new(*f, Msg::Look(Look::Font(Some(f.to_string()))))),
            )
            .collect();
        let step = |id: &'static str, name: &'static str, label: &'static str, by: i8, end: u8| {
            let button = self
                .button(id, name, label, Msg::Look(Look::TextSize(by)), cx)
                .w(rems(2.55));
            unavailable(
                button,
                (a.text_size == end).then_some("This is the end of the range"),
            )
        };
        let size = div()
            .flex()
            .items_center()
            .gap(rems(0.8))
            .child(step(
                "smaller",
                "Smaller text",
                "−",
                -1,
                *TEXT_SIZES.start(),
            ))
            .child(
                div()
                    .id("text-size")
                    .role(Role::Status)
                    .aria_label(format!("Text size {} px", a.text_size))
                    .min_w(rems(3.))
                    .text_center()
                    .child(format!("{} px", a.text_size)),
            )
            .child(step("larger", "Larger text", "+", 1, *TEXT_SIZES.end()));
        let rows = [(Rows::Default, "Default"), (Rows::Compact, "Compact")];
        let rows = rows.into_iter().fold(tabs(p), |t, (v, label)| {
            t.child(self.radio(
                ElementId::Name(format!("rows-{label}").into()),
                format!("Rows {label}"),
                label,
                a.rows == v,
                Msg::Look(Look::Rows(v)),
                cx,
            ))
        });
        let corners = [
            (Corners::Square, "Square"),
            (Corners::Subtle, "Subtle"),
            (Corners::Round, "Round"),
        ];
        let corners = corners.into_iter().fold(tabs(p), |t, (v, label)| {
            t.child(self.radio(
                ElementId::Name(format!("corners-{label}").into()),
                format!("Corners {label}"),
                label,
                a.corners == v,
                Msg::Look(Look::Corners(v)),
                cx,
            ))
        });
        div()
            .flex()
            .flex_col()
            .gap(rems(1.))
            .pt(rems(0.6))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(rems(0.8))
                    .child(heading2("layout-heading", "Text and layout"))
                    .child(self.link(
                        "reset-layout",
                        "Reset layout",
                        "Reset layout",
                        Msg::Look(Look::ResetLayout),
                        cx,
                    )),
            )
            .child(line(
                "Interface",
                self.select("font", "Interface font", choices, current, cx)
                    .into_any_element(),
            ))
            .child(line("Text size", size.into_any_element()))
            .child(line("Rows", rows.into_any_element()))
            .child(line("Corners", corners.into_any_element()))
            .child(self.check_box(
                "reduce-motion",
                "Reduce motion",
                a.reduce_motion,
                Msg::Look(Look::ReduceMotion),
                cx,
            ))
            .child(
                self.button(
                    "reset-appearance",
                    "Reset everything here",
                    "Reset everything here…",
                    Msg::Open(Dialog::ResetAppearance),
                    cx,
                )
                .self_start(),
            )
    }

    /// The parts of the window in small, drawn with the theme as it is now.
    fn sample(&self, cx: &Context<Self>) -> Div {
        let p = *cx.global::<Palette>();
        let title = div()
            .relative()
            .flex()
            .flex_col()
            .justify_center()
            .h(rems(6.3))
            .border_b_1()
            .border_color(p.line)
            .child(self.lookout(4.3, cx).right_0())
            .child(
                div()
                    .font_family(theme::title_font(cx))
                    .text_size(rems(1.55))
                    .child("Overview"),
            );
        panel(p)
            .flex_1()
            .min_w_0()
            .w_full()
            .gap(rems(1.))
            .p(rems(1.))
            .child(over("Live preview", p))
            .child(title)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(rems(0.8))
                    .child(badge(Icon::Folder, Tone::Notice, p))
                    .child(named("Missing folder", "A finding · Notice", p)),
            )
            .child(block(p, cx).child("C:\\Users\\user\\.dotnet\\tools"))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(rems(0.8))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(rems(0.3))
                            .text_size(rems(0.83))
                            .font_weight(theme::SEMIBOLD)
                            .text_color(p.accent)
                            .child(icon_sized(Icon::Ok, p.accent, 1.1))
                            .child("Scan complete"),
                    )
                    .child(self.primary(
                        "see-overview",
                        "See the overview",
                        "See overview",
                        Msg::Page(Page::Overview),
                        cx,
                    )),
            )
    }
}
