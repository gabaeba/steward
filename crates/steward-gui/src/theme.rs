//! The design tokens: the built-in themes, what a theme's nine colors become on screen, and the
//! shared sizes. Every color and radius the window draws with comes from [`Palette`].

use std::sync::OnceLock;

use gpui::{
    App, BoxShadow, FontWeight, Global, Hsla, Pixels, Rems, Rgba, WindowAppearance, point, px,
    rems, rgb,
};
use steward_app::appearance::{
    Appearance, Color, Corners, CustomTheme, MAX_NAME_CHARS, Rows, ThemeColors, ThemeEntry,
    theme_name,
};
use steward_app::settings::Theme;

/// A built-in theme. Never changed: editing one makes a [`CustomTheme`] from it.
pub struct Preset {
    pub name: &'static str,
    pub dark: bool,
    pub colors: ThemeColors,
}

/// In the order of the roles: background, sidebar, panel, text, secondary, accent, notice,
/// error, sun.
const fn preset(name: &'static str, dark: bool, c: [u32; 9]) -> Preset {
    Preset {
        name,
        dark,
        colors: ThemeColors {
            background: Color(c[0]),
            sidebar: Color(c[1]),
            panel: Color(c[2]),
            text: Color(c[3]),
            secondary: Color(c[4]),
            accent: Color(c[5]),
            notice: Color(c[6]),
            error: Color(c[7]),
            sun: Color(c[8]),
        },
    }
}

/// The light themes, then the dark ones.
#[rustfmt::skip]
pub const PRESETS: [Preset; 12] = [
    preset("Lookout", false, [0xfcfbf6, 0xf2f2e9, 0xfffefb, 0x192e29, 0x53625d, 0x16644f, 0x8a4900, 0xaf3422, 0xeaa343]),
    preset("Catppuccin Latte", false, [0xeff1f5, 0xe6e9ef, 0xf8f9fc, 0x4c4f69, 0x5c5f77, 0x7330cf, 0x924b00, 0xb51a3c, 0xdf8e1d]),
    preset("Rosé Pine Dawn", false, [0xfaf4ed, 0xf2e9e1, 0xfffaf3, 0x575279, 0x65607d, 0x286983, 0x925414, 0xa53c65, 0xea9d34]),
    preset("High contrast", false, [0xffffff, 0xf6f6f6, 0xffffff, 0x101010, 0x242424, 0x003799, 0x633300, 0x810020, 0xfabe40]),
    preset("Lookout Night", true, [0x142321, 0x101e1b, 0x1b2e2b, 0xf1f3e9, 0xb0c2bc, 0x8bd7b7, 0xffc577, 0xff9587, 0xffc175]),
    preset("Catppuccin Mocha", true, [0x1e1e2e, 0x181825, 0x252537, 0xcdd6f4, 0xbac2de, 0xcba6f7, 0xf9e2af, 0xf38ba8, 0xfab387]),
    preset("Nord", true, [0x2e3440, 0x242933, 0x353d4b, 0xeceff4, 0xced7e6, 0x88c0d0, 0xebcb8b, 0xf5a6ae, 0xebc887]),
    preset("Dracula", true, [0x282a36, 0x21222c, 0x303241, 0xf8f8f2, 0xc5c8e3, 0xbd93f9, 0xffb86c, 0xff9696, 0xff79c6]),
    preset("Tokyo Night", true, [0x1a1b26, 0x16161e, 0x202231, 0xc0caf5, 0xa9b1d6, 0x7aa2f7, 0xe0af68, 0xf7768e, 0xff9e64]),
    preset("Gruvbox Dark", true, [0x282828, 0x1d2021, 0x32302f, 0xebdbb2, 0xd5c4a1, 0xb8bb26, 0xfabd2f, 0xfb8074, 0xfe8019]),
    preset("Rosé Pine", true, [0x191724, 0x151320, 0x1f1d2e, 0xe0def4, 0xb7b1d2, 0xc4a7e7, 0xf6c177, 0xeb849b, 0xeb6f92]),
    preset("High contrast dark", true, [0x090909, 0x000000, 0x141414, 0xffffff, 0xf2f2f2, 0x8efbf0, 0xffdb77, 0xff9c9c, 0xffdb77]),
];

pub fn preset_named(name: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.name == name)
}

/// The preset a mode falls back to when its theme is gone: the first of the default settings.
fn fallback(dark: bool) -> &'static Preset {
    let d = Appearance::default();
    let name = if dark { d.dark_theme } else { d.light_theme };
    preset_named(&name).unwrap_or(&PRESETS[0])
}

/// The nine colors of a theme, as the editor names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Token {
    Accent,
    Background,
    Sidebar,
    Text,
    Panels,
    Secondary,
    Notice,
    Error,
    Sun,
}

impl Token {
    pub const MAIN: [Self; 4] = [Self::Accent, Self::Background, Self::Sidebar, Self::Text];
    pub const MORE: [Self; 5] = [
        Self::Panels,
        Self::Secondary,
        Self::Notice,
        Self::Error,
        Self::Sun,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Accent => "Accent",
            Self::Background => "Background",
            Self::Sidebar => "Sidebar",
            Self::Text => "Text",
            Self::Panels => "Panels",
            Self::Secondary => "Secondary",
            Self::Notice => "Notice",
            Self::Error => "Error",
            Self::Sun => "Sun",
        }
    }

    pub fn of(self, c: &ThemeColors) -> Color {
        let mut c = *c;
        *self.of_mut(&mut c)
    }

    pub fn of_mut(self, c: &mut ThemeColors) -> &mut Color {
        match self {
            Self::Accent => &mut c.accent,
            Self::Background => &mut c.background,
            Self::Sidebar => &mut c.sidebar,
            Self::Text => &mut c.text,
            Self::Panels => &mut c.panel,
            Self::Secondary => &mut c.secondary,
            Self::Notice => &mut c.notice,
            Self::Error => &mut c.error,
            Self::Sun => &mut c.sun,
        }
    }
}

/// The theme a mode shows.
pub struct Active<'a> {
    pub name: &'a str,
    pub colors: ThemeColors,
    /// The preset it is, or came from.
    pub base: &'static Preset,
    pub custom: Option<&'a CustomTheme>,
}

/// The theme the settings name for the mode. One that does not exist, or belongs to the other
/// mode, falls back to the mode's default preset.
pub fn active(a: &Appearance, dark: bool) -> Active<'_> {
    let name = if dark { &a.dark_theme } else { &a.light_theme };
    if let Some(t) = a.theme(name).filter(|t| t.dark == dark) {
        return Active {
            name: &t.name,
            colors: t.colors,
            base: preset_named(&t.based_on)
                .filter(|p| p.dark == dark)
                .unwrap_or_else(|| fallback(dark)),
            custom: Some(t),
        };
    }
    let p = preset_named(name)
        .filter(|p| p.dark == dark)
        .unwrap_or_else(|| fallback(dark));
    Active {
        name: p.name,
        colors: p.colors,
        base: p,
        custom: None,
    }
}

pub fn is_dark(theme: Theme, appearance: WindowAppearance) -> bool {
    match theme {
        Theme::System => matches!(
            appearance,
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        ),
        Theme::Light => false,
        Theme::Dark => true,
    }
}

/// Makes `name` the theme of the mode.
pub fn show(a: &mut Appearance, dark: bool, name: &str) {
    *(if dark {
        &mut a.dark_theme
    } else {
        &mut a.light_theme
    }) = name.to_string();
}

fn preset_names() -> [&'static str; 12] {
    PRESETS.each_ref().map(|p| p.name)
}

/// Adds `theme` under a name that is free and shows it. Returns that name.
pub fn adopt(a: &mut Appearance, mut theme: CustomTheme) -> String {
    let name = a.free_name(&theme.name, &preset_names());
    theme.name.clone_from(&name);
    let dark = theme.dark;
    a.custom_themes.push(ThemeEntry::Theme(theme));
    show(a, dark, &name);
    name
}

/// A copy of the mode's theme, preset or custom, shown in its place. Returns its name.
pub fn duplicate(a: &mut Appearance, dark: bool) -> String {
    let t = active(a, dark);
    let start: String = t.name.chars().take(MAX_NAME_CHARS - 5).collect();
    let copy = CustomTheme {
        name: format!("{} copy", start.trim_end()),
        dark,
        based_on: t.base.name.into(),
        colors: t.colors,
    };
    adopt(a, copy)
}

/// Sets one color of the mode's theme. A preset never changes: its copy does, and is shown from
/// then on.
pub fn edit(a: &mut Appearance, dark: bool, token: Token, color: Color) {
    let name = match active(a, dark).custom {
        Some(t) => t.name.clone(),
        None => duplicate(a, dark),
    };
    if let Some(t) = a.theme_mut(&name) {
        *token.of_mut(&mut t.colors) = color;
    }
}

/// Gives the mode's custom theme the colors of the preset it came from.
pub fn reset_colors(a: &mut Appearance, dark: bool) {
    let t = active(a, dark);
    let (colors, name) = (t.base.colors, t.name.to_string());
    if let Some(t) = a.theme_mut(&name) {
        t.colors = colors;
    }
}

/// Renames the mode's custom theme. A name a preset or another custom theme has is refused.
pub fn rename(a: &mut Appearance, dark: bool, text: &str) -> Result<(), String> {
    let name = theme_name(text)?;
    let Some(old) = active(a, dark).custom.map(|t| t.name.clone()) else {
        return Err("a built-in theme keeps its name".into());
    };
    let same = |x: &str| x.to_lowercase() == name.to_lowercase();
    if preset_names().into_iter().any(same) || a.themes().any(|t| t.name != old && same(&t.name)) {
        return Err(format!("another theme is named {name}"));
    }
    if let Some(t) = a.theme_mut(&old) {
        t.name.clone_from(&name);
    }
    show(a, dark, &name);
    Ok(())
}

/// Hue (0 to 360), saturation and value (0 to 1).
pub fn to_hsv(c: Color) -> (f64, f64, f64) {
    let [r, g, b] = channels(c).map(|v| v / 255.);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let d = max - min;
    let hue = if d == 0. {
        0.
    } else if max == r {
        60. * ((g - b) / d).rem_euclid(6.)
    } else if max == g {
        60. * ((b - r) / d + 2.)
    } else {
        60. * ((r - g) / d + 4.)
    };
    (hue, if max == 0. { 0. } else { d / max }, max)
}

pub fn from_hsv(hue: f64, saturation: f64, value: f64) -> Color {
    let channel = |n: f64| {
        let k = (n + hue / 60.).rem_euclid(6.);
        let v = value - value * saturation * k.min(4. - k).clamp(0., 1.);
        (v * 255.).round() as u32
    };
    Color((channel(5.) << 16) | (channel(3.) << 8) | channel(1.))
}

fn channels(c: Color) -> [f64; 3] {
    [16, 8, 0].map(|shift| f64::from((c.0 >> shift) & 0xff))
}

/// `share` of `b` over `a`, in sRGB as CSS `color-mix` does.
pub fn blend(a: Color, b: Color, share: f64) -> Color {
    let (a, b) = (channels(a), channels(b));
    let mix = |i: usize| (a[i] * (1. - share) + b[i] * share).round() as u32;
    Color((mix(0) << 16) | (mix(1) << 8) | mix(2))
}

fn luminance(c: Color) -> f64 {
    let linear = channels(c).map(|v| {
        let v = v / 255.;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2]
}

/// The contrast ratio of WCAG 2, 1 to 21.
pub fn contrast(a: Color, b: Color) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

const WHITE: Color = Color(0xffffff);
const BLACK: Color = Color(0x000000);

/// Every surface text is drawn on.
fn grounds(c: &ThemeColors) -> [Color; 6] {
    [
        c.background,
        c.sidebar,
        c.panel,
        blend(c.sidebar, c.accent, 0.1),
        blend(c.panel, c.accent, 0.07),
        blend(c.panel, c.notice, 0.12),
    ]
}

/// Contrast protection: a background too close to the mode's text goes back to the base preset's,
/// and a text color moves towards white or black until it reads on every surface (4.5 to 1, or
/// 7 to 1 with more contrast). Returns the colors and the tokens it changed.
pub fn protect(
    colors: &ThemeColors,
    base: &Preset,
    more_contrast: bool,
) -> (ThemeColors, Vec<Token>) {
    let ink = if base.dark { WHITE } else { BLACK };
    let mut out = *colors;
    let mut adjusted = Vec::new();
    for t in [Token::Sidebar, Token::Panels, Token::Background] {
        if contrast(t.of(&out), ink) < if more_contrast { 9. } else { 6. } {
            *t.of_mut(&mut out) = t.of(&base.colors);
            adjusted.push(t);
        }
    }
    let least = if more_contrast { 7. } else { 4.55 };
    let mut texts = [
        (Token::Text, 0),
        (Token::Secondary, 0),
        (Token::Accent, 0),
        (Token::Notice, 0),
        (Token::Error, 0),
    ];
    // The surfaces are tinted with the accent and the notice color, so moving one of those can
    // bring another text color under the limit: go on until nothing moves.
    loop {
        let mut moved = false;
        for (t, step) in &mut texts {
            while *step < 100
                && grounds(&out)
                    .iter()
                    .any(|g| contrast(*g, t.of(&out)) < least)
            {
                *step += 2;
                *t.of_mut(&mut out) = blend(t.of(colors), ink, f64::from(*step) / 100.);
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }
    adjusted.extend(texts.iter().filter(|(_, step)| *step > 0).map(|(t, _)| *t));
    (out, adjusted)
}

/// What the window draws with. Colors by role, then the shared sizes.
#[derive(Clone, Copy)]
pub struct Palette {
    /// The application background.
    pub canvas: Rgba,
    /// The sidebar, and wells such as code blocks.
    pub rail: Rgba,
    /// Panels, fields and popups.
    pub surface: Rgba,
    pub ink: Rgba,
    pub sub: Rgba,
    pub accent: Rgba,
    pub on_accent: Rgba,
    pub warn: Rgba,
    pub danger: Rgba,
    pub sun: Rgba,
    /// Separators and panel borders.
    pub line: Rgba,
    /// Borders of controls, which need more contrast than separators.
    pub stroke: Rgba,
    /// The selected navigation entry, and badges.
    pub tint: Rgba,
    pub warn_tint: Rgba,
    pub danger_tint: Rgba,
    pub hover: Rgba,
    pub pressed: Rgba,
    /// Selected text in a field.
    pub marked: Rgba,
    /// Over the window behind a dialog.
    pub backdrop: Rgba,
    pub shadow: Rgba,
    /// Corner radius of panels; controls use [`Palette::r_control`].
    pub r: Pixels,
    /// Padding above and below a row.
    pub pad: Pixels,
}

impl Global for Palette {}

pub fn paint(c: Color) -> Rgba {
    rgb(c.0)
}

impl Palette {
    /// The palette of a theme's colors after [`protect`].
    pub fn of(c: &ThemeColors, base: &Preset, a: &Appearance) -> Self {
        let on = if contrast(WHITE, c.accent) > contrast(BLACK, c.accent) {
            WHITE
        } else {
            BLACK
        };
        let high = a.increase_contrast || base.name.starts_with("High contrast");
        let on_panel = |over: Color, share: f64| paint(blend(c.panel, over, share));
        Self {
            canvas: paint(c.background),
            rail: paint(c.sidebar),
            surface: paint(c.panel),
            ink: paint(c.text),
            sub: paint(c.secondary),
            accent: paint(c.accent),
            on_accent: paint(on),
            warn: paint(c.notice),
            danger: paint(c.error),
            sun: paint(c.sun),
            line: on_panel(c.text, if high { 0.43 } else { 0.16 }),
            stroke: on_panel(c.text, if high { 0.6 } else { 0.24 }),
            tint: paint(blend(c.sidebar, c.accent, 0.1)),
            warn_tint: on_panel(c.notice, 0.12),
            danger_tint: on_panel(c.error, 0.12),
            hover: on_panel(c.accent, 0.07),
            pressed: on_panel(c.accent, 0.14),
            marked: on_panel(c.accent, 0.3),
            backdrop: gpui::rgba(0x071c_1c70),
            shadow: gpui::rgba(0x081a_1840),
            r: px(match a.corners {
                Corners::Square => 3.,
                Corners::Subtle => 9.,
                Corners::Round => 15.,
            }),
            pad: px(match a.rows {
                Rows::Default => 15.,
                Rows::Compact => 10.,
            }),
        }
    }

    /// The palette the settings give the mode.
    pub fn new(a: &Appearance, dark: bool) -> Self {
        let t = active(a, dark);
        let (colors, _) = protect(&t.colors, t.base, a.increase_contrast);
        Self::of(&colors, t.base, a)
    }

    pub fn r_control(&self) -> Pixels {
        self.r * 0.76
    }

    /// The focus ring of a control on a plain ground: outside it, with a gap.
    pub fn ring(&self) -> Vec<BoxShadow> {
        let edge = |color: Rgba, spread: f32| shadow(color, 0., 0., spread);
        vec![edge(self.accent, 5.), edge(self.canvas, 2.)]
    }

    /// The ring of the chosen theme's preview.
    pub fn ring_near(&self) -> Vec<BoxShadow> {
        vec![
            shadow(self.accent, 0., 0., 4.),
            shadow(self.canvas, 0., 0., 2.),
        ]
    }

    /// The focus ring of a row or an entry that fills its space: inside it.
    pub fn ring_inside(&self) -> Vec<BoxShadow> {
        let mut s = shadow(self.accent, 0., 0., 2.);
        s.inset = true;
        vec![s]
    }

    /// The shadow of dialogs, popups and the message.
    pub fn raised(&self) -> Vec<BoxShadow> {
        vec![shadow(self.shadow, 16., 64., 0.)]
    }
}

fn shadow(color: Rgba, down: f32, blur: f32, spread: f32) -> BoxShadow {
    BoxShadow {
        color: Hsla::from(color),
        offset: point(px(0.), px(down)),
        blur_radius: px(blur),
        spread_radius: px(spread),
        inset: false,
    }
}

/// Weights of the prototype, as the platform's font families have them.
pub const MEDIUM: FontWeight = FontWeight::MEDIUM;
pub const SEMIBOLD: FontWeight = FontWeight::SEMIBOLD;
pub const BOLD: FontWeight = FontWeight::BOLD;

/// Type sizes, relative to the text size of the settings.
pub const TITLE: Rems = rems(2.48);
pub const DIALOG_TITLE: Rems = rems(1.72);
pub const HEADING: Rems = rems(1.18);
pub const SUBHEADING: Rems = rems(1.03);
pub const BODY: Rems = rems(1.);
pub const LEAD: Rems = rems(0.97);
pub const CONTROL: Rems = rems(0.94);
pub const SMALL: Rems = rems(0.89);
pub const OVER: Rems = rems(0.76);

struct Fonts {
    installed: Vec<String>,
    mono: &'static str,
    title: &'static str,
}

static FONTS: OnceLock<Fonts> = OnceLock::new();

/// The first of `wanted` that is installed, else the last.
fn first_installed(installed: &[String], wanted: &[&'static str]) -> &'static str {
    wanted
        .iter()
        .find(|w| installed.iter().any(|i| i == *w))
        .or(wanted.last())
        .copied()
        .unwrap_or_default()
}

fn fonts(cx: &App) -> &'static Fonts {
    FONTS.get_or_init(|| {
        let installed = cx.text_system().all_font_names();
        let (mono, title): (&[&str], &[&str]) = if cfg!(windows) {
            (&["Cascadia Mono", "Consolas"], &["Georgia"])
        } else if cfg!(target_os = "macos") {
            (&["SF Mono", "Menlo"], &["Georgia"])
        } else {
            (
                &["Cascadia Mono", "Liberation Mono", "DejaVu Sans Mono"],
                &["Georgia", "Gelasio", "Liberation Serif", "DejaVu Serif"],
            )
        };
        Fonts {
            mono: first_installed(&installed, mono),
            title: first_installed(&installed, title),
            installed,
        }
    })
}

/// Versions, commands and paths.
pub fn mono(cx: &App) -> &'static str {
    fonts(cx).mono
}

/// Page headings.
pub fn title_font(cx: &App) -> &'static str {
    fonts(cx).title
}

/// GPUI's name for the platform's interface font.
pub const SYSTEM_FONT: &str = ".SystemUIFont";

/// The interface font of the settings when it is installed, else the platform's.
pub fn interface_font(a: &Appearance, cx: &App) -> String {
    a.font
        .clone()
        .filter(|f| fonts(cx).installed.contains(f))
        .unwrap_or_else(|| SYSTEM_FONT.into())
}

/// Interface fonts to offer: the ones of this list that are installed.
pub fn interface_fonts(cx: &App) -> Vec<&'static str> {
    const OFFERED: [&str; 13] = [
        "Segoe UI",
        "Segoe UI Variable Text",
        "Arial",
        "Calibri",
        "Verdana",
        "Helvetica Neue",
        "Avenir Next",
        "Inter",
        "Noto Sans",
        "Ubuntu",
        "Cantarell",
        "Liberation Sans",
        "Atkinson Hyperlegible",
    ];
    let installed = &fonts(cx).installed;
    OFFERED
        .into_iter()
        .filter(|f| installed.iter().any(|i| i == f))
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

    use super::*;

    fn least(c: &ThemeColors) -> f64 {
        [c.text, c.secondary, c.accent, c.notice, c.error]
            .into_iter()
            .flat_map(|t| grounds(c).map(|g| contrast(g, t)))
            .fold(f64::MAX, f64::min)
    }

    /// WCAG 2 asks for 4.5 to 1 (AA) and 7 to 1 (AAA) of text on its background.
    #[test]
    fn text_reads_on_every_surface_of_every_theme() {
        for p in &PRESETS {
            let (normal, _) = protect(&p.colors, p, false);
            assert!(least(&normal) >= 4.5, "{}: {}", p.name, least(&normal));
            let (more, _) = protect(&p.colors, p, true);
            assert!(least(&more) >= 7., "{}: {}", p.name, least(&more));
            let shown = Palette::of(&normal, p, &Appearance::default());
            assert!(shown.on_accent == rgb(0xffffff) || shown.on_accent == rgb(0x000000));
        }
        // A theme of one color everywhere, dark and light in the wrong mode too.
        for color in [0x808080, 0xffffff, 0x000000, 0xff0000] {
            for name in ["Lookout", "Nord"] {
                let base = preset_named(name).unwrap();
                let mut c = base.colors;
                for t in Token::MAIN.into_iter().chain(Token::MORE) {
                    *t.of_mut(&mut c) = Color(color);
                }
                let (c, adjusted) = protect(&c, base, false);
                assert!(least(&c) >= 4.5, "{name} {color:06x}: {}", least(&c));
                assert!(!adjusted.is_empty(), "{name} {color:06x}");
            }
        }
    }

    #[test]
    fn a_missing_or_wrong_mode_theme_falls_back_to_the_modes_preset() {
        let mut a = Appearance {
            light_theme: "Nord".into(),
            dark_theme: "Gone".into(),
            ..Appearance::default()
        };
        assert_eq!(active(&a, false).name, "Lookout");
        assert_eq!(active(&a, true).name, "Catppuccin Mocha");
        a.custom_themes.push(ThemeEntry::Theme(CustomTheme {
            name: "Gone".into(),
            dark: true,
            based_on: "Lookout".into(),
            colors: preset_named("Nord").unwrap().colors,
        }));
        let t = active(&a, true);
        assert_eq!((t.name, t.custom.is_some()), ("Gone", true));
        assert_eq!(t.base.name, "Catppuccin Mocha", "a light base in dark mode");
        assert_eq!(t.colors, preset_named("Nord").unwrap().colors);
    }

    #[test]
    fn editing_a_preset_changes_its_copy_only() {
        let mut a = Appearance::default();
        edit(&mut a, true, Token::Accent, Color(0x123456));
        assert_eq!(a.dark_theme, "Catppuccin Mocha copy");
        assert_eq!(a.light_theme, "Lookout");
        edit(&mut a, true, Token::Sun, Color(0x654321));
        assert_eq!(
            a.themes().count(),
            1,
            "the copy is edited, not copied again"
        );
        let t = active(&a, true);
        assert_eq!(
            (t.colors.accent, t.colors.sun),
            (Color(0x123456), Color(0x654321))
        );
        let mocha = preset_named("Catppuccin Mocha").unwrap();
        assert_eq!(mocha.colors.accent, Color(0xcba6f7));

        assert!(rename(&mut a, true, "nord").is_err(), "a preset's name");
        assert!(rename(&mut a, true, "  ").is_err());
        assert!(
            rename(&mut a, false, "Mine").is_err(),
            "Lookout is built in"
        );
        rename(&mut a, true, " Mine ").unwrap();
        assert_eq!(a.dark_theme, "Mine");
        assert_eq!(duplicate(&mut a, true), "Mine copy");
        assert_eq!(a.dark_theme, "Mine copy");
        assert!(
            rename(&mut a, true, "mine").is_err(),
            "the other custom theme's"
        );
        reset_colors(&mut a, true);
        assert_eq!(active(&a, true).colors, mocha.colors);
        // The copy of a theme with the longest name reads back from the settings file.
        let long = "x".repeat(MAX_NAME_CHARS);
        rename(&mut a, true, &long).unwrap();
        duplicate(&mut a, true);
        let name = duplicate(&mut a, true);
        let read: Appearance = serde_json::from_value(serde_json::to_value(&a).unwrap()).unwrap();
        assert!(read.theme(&name).is_some(), "{name}: {:?}", read.unusable);
        a.remove_theme(&name);
        show(&mut a, true, &long);
        rename(&mut a, true, "Mine copy").unwrap();
        assert_eq!(a.theme("Mine").unwrap().colors.accent, Color(0x123456));

        // An imported theme of a preset's name gets a free one, and shows in its own mode.
        let mut nord = a.theme("Mine").unwrap().clone();
        nord.name = "Nord".into();
        nord.dark = false;
        assert_eq!(adopt(&mut a, nord), "Nord 2");
        assert_eq!(
            (a.light_theme.as_str(), a.dark_theme.as_str()),
            ("Nord 2", "Mine copy")
        );
    }

    #[test]
    fn hue_saturation_and_value_read_back() {
        for p in &PRESETS {
            for t in Token::MAIN.into_iter().chain(Token::MORE) {
                let c = t.of(&p.colors);
                let (h, s, v) = to_hsv(c);
                assert_eq!(from_hsv(h, s, v), c, "{} {}", p.name, t.name());
            }
        }
        assert_eq!(from_hsv(120., 1., 1.), Color(0x00ff00));
        assert_eq!(to_hsv(Color(0x0000ff)), (240., 1., 1.));
    }
}
