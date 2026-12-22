//! How the window looks: the `appearance` part of the settings file, and the theme files the
//! window imports and exports (ADR-030).
//!
//! Unlike the other settings, a value here that cannot be used never makes the file invalid:
//! it falls back to its default and is named in [`Appearance::unusable`], because a wrong color
//! must not keep steward from scanning, checking or saving. A custom theme that cannot be read
//! stays in the file as it is.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use steward_core::text::clean;

/// Valid range of `appearance.text_size`, in pixels.
pub const TEXT_SIZES: std::ops::RangeInclusive<u8> = 13..=20;

/// Longest theme and font name, in characters.
pub const MAX_NAME_CHARS: usize = 60;

/// Largest theme file [`import_theme`] reads.
pub const MAX_THEME_BYTES: usize = 64 * 1024;

/// An opaque sRGB color, written `#rrggbb`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Color(pub u32);

impl Color {
    /// `#rgb` or `#rrggbb`, with or without the `#`.
    pub fn parse(s: &str) -> Option<Self> {
        let hex = s.trim();
        let hex = hex.strip_prefix('#').unwrap_or(hex);
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        match hex.len() {
            6 => u32::from_str_radix(hex, 16).ok().map(Self),
            3 => u32::from_str_radix(hex, 16).ok().map(|v| {
                let (r, g, b) = (v >> 8, (v >> 4) & 0xf, v & 0xf);
                Self(r * 0x11_0000 + g * 0x1100 + b * 0x11)
            }),
            _ => None,
        }
    }
}

impl std::fmt::Display for Color {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "#{:06x}", self.0)
    }
}

impl TryFrom<String> for Color {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        Self::parse(&s).ok_or_else(|| format!("{:?} is not a color like #16644f", clean(&s)))
    }
}

impl From<Color> for String {
    fn from(c: Color) -> Self {
        c.to_string()
    }
}

/// The colors a theme sets; everything else the window draws with is worked out from them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeColors {
    pub background: Color,
    pub sidebar: Color,
    pub panel: Color,
    pub text: Color,
    pub secondary: Color,
    pub accent: Color,
    pub notice: Color,
    pub error: Color,
    pub sun: Color,
}

/// A theme made from a preset. Its name is unique among the custom themes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawTheme")]
pub struct CustomTheme {
    pub name: String,
    /// Shown in dark mode rather than light mode.
    pub dark: bool,
    /// The preset it started from, whose colors Reset colors brings back.
    pub based_on: String,
    pub colors: ThemeColors,
}

#[derive(Deserialize)]
struct RawTheme {
    name: String,
    dark: bool,
    #[serde(default)]
    based_on: String,
    colors: ThemeColors,
}

impl TryFrom<RawTheme> for CustomTheme {
    type Error = String;
    fn try_from(t: RawTheme) -> Result<Self, String> {
        Ok(Self {
            name: theme_name(&t.name)?,
            dark: t.dark,
            based_on: clean(&t.based_on).chars().take(MAX_NAME_CHARS).collect(),
            colors: t.colors,
        })
    }
}

/// `text` as the name of a theme: without control characters, trimmed, not empty and at most
/// [`MAX_NAME_CHARS`] characters.
pub fn theme_name(text: &str) -> Result<String, String> {
    let name = clean(text).replace('\t', " ").trim().to_string();
    match name.chars().count() {
        0 => Err("a theme needs a name".into()),
        n if n > MAX_NAME_CHARS => Err(format!(
            "a theme's name has at most {MAX_NAME_CHARS} characters"
        )),
        _ => Ok(name),
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rows {
    #[default]
    Default,
    Compact,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Corners {
    Square,
    #[default]
    Subtle,
    Round,
}

/// GUI only. The CLI ignores it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Appearance {
    /// The theme of light mode, by name: a preset or a custom theme.
    pub light_theme: String,
    /// The theme of dark mode.
    pub dark_theme: String,
    /// Custom themes, and entries of the file that could not be read, kept as they are.
    pub custom_themes: Vec<ThemeEntry>,
    pub increase_contrast: bool,
    /// Font family of the interface; `None` is the platform's.
    pub font: Option<String>,
    pub text_size: u8,
    pub rows: Rows,
    pub corners: Corners,
    pub reduce_motion: bool,
    /// Why values of the file were not used, for the window to show.
    #[serde(skip)]
    pub unusable: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum ThemeEntry {
    Theme(CustomTheme),
    Unreadable(Value),
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            light_theme: "Lookout".into(),
            dark_theme: "Catppuccin Mocha".into(),
            custom_themes: Vec::new(),
            increase_contrast: false,
            font: None,
            text_size: 15,
            rows: Rows::default(),
            corners: Corners::default(),
            reduce_motion: false,
            unusable: Vec::new(),
        }
    }
}

impl<'de> Deserialize<'de> for Appearance {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut out = Self::default();
        let mut bad = Vec::new();
        let mut fields = match Value::deserialize(d)? {
            Value::Object(m) => m,
            _ => {
                out.unusable
                    .push("appearance: not an object, so the defaults apply".into());
                return Ok(out);
            }
        };
        take(&mut fields, "light_theme", &mut out.light_theme, &mut bad);
        take(&mut fields, "dark_theme", &mut out.dark_theme, &mut bad);
        take(
            &mut fields,
            "increase_contrast",
            &mut out.increase_contrast,
            &mut bad,
        );
        take(&mut fields, "font", &mut out.font, &mut bad);
        take(&mut fields, "text_size", &mut out.text_size, &mut bad);
        take(&mut fields, "rows", &mut out.rows, &mut bad);
        take(&mut fields, "corners", &mut out.corners, &mut bad);
        take(
            &mut fields,
            "reduce_motion",
            &mut out.reduce_motion,
            &mut bad,
        );
        if !TEXT_SIZES.contains(&out.text_size) {
            bad.push(format!(
                "text_size: {} is not from {} to {}",
                out.text_size,
                TEXT_SIZES.start(),
                TEXT_SIZES.end()
            ));
            out.text_size = Self::default().text_size;
        }
        out.font = out
            .font
            .map(|f| clean(&f).chars().take(MAX_NAME_CHARS).collect::<String>())
            .filter(|f| !f.trim().is_empty());

        let entries: Vec<Value> = match fields.remove("custom_themes") {
            Some(Value::Array(list)) => list,
            None | Some(Value::Null) => Vec::new(),
            // Not a list, but it may be the user's theme: kept like an entry that cannot be read.
            Some(other) => vec![other],
        };
        for (n, v) in entries.into_iter().enumerate() {
            let read = serde_json::from_value::<CustomTheme>(v.clone())
                .map_err(|e| e.to_string())
                .and_then(|t| match out.theme(&t.name) {
                    Some(_) => Err(format!("a second theme named {:?}", t.name)),
                    None => Ok(t),
                });
            out.custom_themes.push(match read {
                Ok(t) => ThemeEntry::Theme(t),
                Err(why) => {
                    bad.push(format!(
                        "custom theme {}: {}; it stays in the file as it is",
                        n + 1,
                        clean(&why)
                    ));
                    ThemeEntry::Unreadable(v)
                }
            });
        }
        out.unusable = bad;
        Ok(out)
    }
}

/// Moves field `key` into `into`; one that has another type or value is left at its default and
/// named in `bad`.
fn take<T: DeserializeOwned>(
    fields: &mut Map<String, Value>,
    key: &str,
    into: &mut T,
    bad: &mut Vec<String>,
) {
    if let Some(v) = fields.remove(key) {
        match serde_json::from_value(v) {
            Ok(x) => *into = x,
            Err(e) => bad.push(format!("{key}: {}", clean(&e.to_string()))),
        }
    }
}

impl Appearance {
    /// The custom themes that could be read, in the order of the file.
    pub fn themes(&self) -> impl Iterator<Item = &CustomTheme> {
        self.custom_themes.iter().filter_map(|e| match e {
            ThemeEntry::Theme(t) => Some(t),
            ThemeEntry::Unreadable(_) => None,
        })
    }

    pub fn theme(&self, name: &str) -> Option<&CustomTheme> {
        self.themes().find(|t| t.name == name)
    }

    pub fn theme_mut(&mut self, name: &str) -> Option<&mut CustomTheme> {
        self.custom_themes.iter_mut().find_map(|e| match e {
            ThemeEntry::Theme(t) if t.name == name => Some(t),
            _ => None,
        })
    }

    /// `wanted` cut to a valid length, or `wanted 2`, `wanted 3`, … when a custom theme or one of `reserved` (the
    /// presets) has that name, ignoring case.
    pub fn free_name(&self, wanted: &str, reserved: &[&str]) -> String {
        let used = |n: &str| {
            let n = n.to_lowercase();
            reserved.iter().any(|r| r.to_lowercase() == n)
                || self.themes().any(|t| t.name.to_lowercase() == n)
        };
        let base: String = wanted.chars().take(MAX_NAME_CHARS - 4).collect();
        std::iter::once(wanted.chars().take(MAX_NAME_CHARS).collect())
            .chain((2..).map(|n| format!("{} {n}", base.trim_end())))
            .find(|n| !used(n))
            .unwrap_or_default()
    }

    /// Removes the custom theme `name`. The modes that showed it go back to the preset it
    /// started from.
    pub fn remove_theme(&mut self, name: &str) {
        let Some(t) = self.theme(name).cloned() else {
            return;
        };
        self.custom_themes
            .retain(|e| !matches!(e, ThemeEntry::Theme(x) if x.name == name));
        for shown in [&mut self.light_theme, &mut self.dark_theme] {
            if *shown == name {
                shown.clone_from(&t.based_on);
            }
        }
    }
}

/// One theme as a file: the entry of the settings file with a marker.
pub fn export_theme(t: &CustomTheme) -> String {
    let doc = serde_json::json!({
        "steward_theme": 1,
        "name": t.name,
        "dark": t.dark,
        "based_on": t.based_on,
        "colors": t.colors,
    });
    // A map of strings and booleans always serializes.
    serde_json::to_string_pretty(&doc).unwrap_or_default() + "\n"
}

/// Reads a theme file: at most [`MAX_THEME_BYTES`] of JSON with the marker, a name and all nine
/// colors. Nothing else in it is used.
pub fn import_theme(bytes: &[u8]) -> Result<CustomTheme, String> {
    if bytes.len() > MAX_THEME_BYTES {
        return Err(format!("it is larger than {} KiB", MAX_THEME_BYTES / 1024));
    }
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let v: Value = serde_json::from_slice(bytes).map_err(|e| format!("it is not JSON: {e}"))?;
    match v.get("steward_theme").and_then(Value::as_u64) {
        Some(1) => {}
        Some(n) => {
            return Err(format!(
                "it uses version {n} of the theme format; this steward reads version 1"
            ));
        }
        None => return Err("it is not a steward theme".into()),
    }
    serde_json::from_value(v).map_err(|e| clean(&e.to_string()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

    use super::*;

    fn theme(name: &str) -> CustomTheme {
        let c = |v| Color(v);
        CustomTheme {
            name: name.into(),
            dark: true,
            based_on: "Nord".into(),
            colors: ThemeColors {
                background: c(0x2e3440),
                sidebar: c(0x242933),
                panel: c(0x353d4b),
                text: c(0xeceff4),
                secondary: c(0xced7e6),
                accent: c(0x88c0d0),
                notice: c(0xebcb8b),
                error: c(0xf5a6ae),
                sun: c(0xebc887),
            },
        }
    }

    /// The settings survive theme data that cannot be used, say what it was, and writing them
    /// again keeps the entry the user can still fix.
    #[test]
    fn unusable_values_fall_back_and_stay_in_the_file() {
        let mut broken = serde_json::to_value(theme("Broken")).unwrap();
        broken["colors"]["accent"] = "purple-ish".into();
        let good = serde_json::to_value(theme("Mine")).unwrap();
        let file = serde_json::json!({
            "dark_theme": "Mine",
            "text_size": 99,
            "corners": "wavy",
            "rows": "compact",
            "font": 7,
            "from_the_future": true,
            "custom_themes": [good, broken, good, "x"],
        });
        let a: Appearance = serde_json::from_value(file).unwrap();
        assert_eq!(a.dark_theme, "Mine");
        assert_eq!(a.light_theme, "Lookout");
        assert_eq!((a.text_size, a.corners), (15, Corners::Subtle));
        assert_eq!((a.rows, &a.font), (Rows::Compact, &None));
        assert_eq!(
            a.themes().map(|t| t.name.as_str()).collect::<Vec<_>>(),
            ["Mine"]
        );
        for part in [
            "text_size: 99",
            "corners",
            "font",
            "custom theme 2",
            "second theme",
        ] {
            assert!(
                a.unusable.iter().any(|u| u.contains(part)),
                "{part}: {:?}",
                a.unusable
            );
        }
        let written = serde_json::to_value(&a).unwrap();
        assert_eq!(written["custom_themes"][1], broken);
        assert_eq!(written["custom_themes"][3], "x");
        assert!(written.get("unusable").is_none());

        // Themes that are not in a list are kept too, not replaced by an empty one.
        let a: Appearance =
            serde_json::from_value(serde_json::json!({ "custom_themes": broken })).unwrap();
        assert_eq!(
            serde_json::to_value(&a).unwrap()["custom_themes"][0],
            broken
        );

        let a: Appearance = serde_json::from_value(serde_json::json!([1])).unwrap();
        assert_eq!(a.text_size, 15);
        assert_eq!(a.unusable.len(), 1);
    }

    #[test]
    fn a_theme_file_reads_back_and_a_bad_one_says_why() {
        let t = theme("Nord copy");
        assert_eq!(import_theme(export_theme(&t).as_bytes()).unwrap(), t);

        let mut v: Value = serde_json::from_str(&export_theme(&t)).unwrap();
        v["name"] = "  Sea\u{1b}[31m \n".into();
        let named = import_theme(v.to_string().as_bytes()).unwrap();
        assert!(
            !named.name.chars().any(char::is_control),
            "{:?}",
            named.name
        );

        for (change, says) in [
            (("steward_theme", Value::Null), "not a steward theme"),
            (("steward_theme", 2.into()), "version 2"),
            (("name", "".into()), "needs a name"),
            (("name", "x".repeat(61).into()), "at most 60"),
            (("colors", serde_json::json!({})), "missing field"),
            (("dark", "yes".into()), "boolean"),
        ] {
            let mut v: Value = serde_json::from_str(&export_theme(&t)).unwrap();
            v[change.0] = change.1;
            let e = import_theme(v.to_string().as_bytes()).unwrap_err();
            assert!(e.contains(says), "{says}: {e}");
        }
        let mut v: Value = serde_json::from_str(&export_theme(&t)).unwrap();
        v["colors"]["sun"] = "url(http://x)".into();
        let e = import_theme(v.to_string().as_bytes()).unwrap_err();
        assert!(e.contains("not a color"), "{e}");
        assert!(import_theme(b"{").unwrap_err().contains("not JSON"));
        let big = vec![b' '; MAX_THEME_BYTES + 1];
        assert!(import_theme(&big).unwrap_err().contains("64 KiB"));
    }

    #[test]
    fn colors_read_short_and_long_hex_only() {
        assert_eq!(Color::parse(" #16644F "), Some(Color(0x16644f)));
        assert_eq!(Color::parse("abc"), Some(Color(0xaabbcc)));
        assert_eq!(Color(0x00_0a0b).to_string(), "#000a0b");
        for bad in [
            "", "#", "#12", "#12345", "#1234567", "#ggg", "+12345", "é12345",
        ] {
            assert_eq!(Color::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn names_stay_free_and_a_removed_theme_leaves_its_preset() {
        let mut a = Appearance::default();
        assert_eq!(a.free_name("Nord copy", &["Nord"]), "Nord copy");
        assert_eq!(a.free_name("nord", &["Nord"]), "nord 2");
        a.custom_themes.push(ThemeEntry::Theme(theme("Nord copy")));
        assert_eq!(a.free_name("Nord copy", &["Nord"]), "Nord copy 2");
        let long = "x".repeat(MAX_NAME_CHARS);
        a.custom_themes.push(ThemeEntry::Theme(theme(&long)));
        assert!(theme_name(&a.free_name(&long, &[])).is_ok());
        a.dark_theme = "Nord copy".into();
        a.remove_theme("Nord copy");
        assert_eq!(a.dark_theme, "Nord");
        assert!(a.theme("Nord copy").is_none());
        assert!(a.theme(&long).is_some());
    }
}
