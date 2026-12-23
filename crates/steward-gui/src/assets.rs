//! The window's drawings: outlined icons on a 24 by 24 grid and the lookout landscape. Both take
//! their colors from the palette, so they follow the theme.

use std::borrow::Cow;

use gpui::{AssetSource, Rgba, SharedString, Svg, prelude::*, rems, svg};

macro_rules! icons {
    ($($name:ident: $path:literal,)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Icon { $($name,)* }

        impl Icon {
            /// The asset path of the icon.
            pub fn path(self) -> &'static str {
                match self { $(Self::$name => concat!("icons/", stringify!($name)),)* }
            }
        }

        fn outline(path: &str) -> Option<&'static str> {
            match path { $(concat!("icons/", stringify!($name)) => Some($path),)* _ => None }
        }
    };
}

icons! {
    Overview: "M3 3h7v7H3zM14 3h7v7h-7zM3 14h7v7H3zM14 14h7v7h-7z",
    Inventory: "M3 7l9-5 9 5v10l-9 5-9-5zM3 7l9 5 9-5M12 12v10M7.5 4.5l9 5",
    Health: "M2 12h5l3-8 4 16 3-8h5",
    Performance: "M3 3v18h18M7 15l4-5 4 3 5-7",
    Updates: "M3 10a9 9 0 0116-4l2 3m0-6v6h-6M21 14a9 9 0 01-16 4l-2-3m0 6v-6h6",
    Changes: "M5 3v13a4 4 0 004 4h10m-4-4 4 4-4 3M19 12V8a4 4 0 00-4-4h-4m3-3-3 3 3 3",
    Actions: "M7 4H4v17h16V4h-3M8 2h8v5H8zM8 13l3 3 5-5",
    Policies: "M12 2l8 3v6c0 5-4 9-8 11-4-2-8-6-8-11V5zM9 12l2 2 4-4",
    Appearance: "M12 22a10 10 0 110-20c5 0 10 4 10 9 0 4-3 5-6 5-2 0-3 1-2 3s0 3-2 3zM7 11h.5m2-4h.5m4 0h.5m2.5 4h.5",
    Environments: "M3 3h18v13H3zM12 16v5m-5 0h10",
    Settings: "M3 6h5m4 0h9M3 18h9m4 0h5M8 4h4v4H8zM12 16h4v4h-4z",
    Search: "M18 10a8 8 0 11-16 0 8 8 0 0116 0zm-2 6 6 6",
    Scan: "M3 8V5a2 2 0 012-2h3m8 0h3a2 2 0 012 2v3m0 8v3a2 2 0 01-2 2h-3m-8 0H5a2 2 0 01-2-2v-3M2 12h20",
    Right: "M9 5l7 7-7 7",
    Left: "M15 5l-7 7 7 7",
    Down: "M5 9l7 7 7-7",
    Up: "M5 15l7-7 7 7",
    Arrow: "M3 12h18m-6-6 6 6-6 6",
    Back: "M3 12h18m-12-6-6 6 6 6",
    Close: "M5 5l14 14M19 5 5 19",
    Ok: "M4 12l5 5L20 6",
    Circle: "M22 12a10 10 0 11-20 0 10 10 0 0120 0M7.5 12l3 3 6-6",
    Info: "M22 12a10 10 0 11-20 0 10 10 0 0120 0M12 11v5m0-9v.5",
    Alert: "M12 3l10 18H2zM12 10v5m0 3v.1",
    File: "M5 2h9l5 5v15H5zM14 2v6h5M9 13h6M9 17h6",
    Folder: "M3 6V4h6l2 3h10v12H3zM12 10v3m0 3v.1",
    Cloud: "M7 18a5 5 0 01-1-10 6 6 0 0111.5 1A4.5 4.5 0 0118 18H7z",
    Menu: "M3 5h18M3 12h18M3 19h18",
    Terminal: "M2 4h20v16H2zM6 9l3 3-3 3m6 0h5",
    Layers: "M2 7l10-5 10 5-10 5zM2 12l10 5 10-5M2 17l10 5 10-5",
    Sun: "M17 12a5 5 0 11-10 0 5 5 0 0110 0M12 1v2m0 18v2M1 12h2m18 0h2M4 4l2 2m12 12 2 2M4 20l2-2M18 6l2-2",
    Moon: "M21 13A9 9 0 1111 3a8 8 0 0010 10z",
    Git: "M3 12l9-9 9 9-9 9zM9 6l6 6m-3-3v7m-1 0h2m1-4h2",
    Bell: "M6 9a6 6 0 0 1 12 0v4l2 4H4l2-4zM10 20q2 3 4 0M12 1v2",
    Database: "M4 6c0-5 16-5 16 0s-16 5-16 0v12c0 5 16 5 16 0V6M4 12c0 5 16 5 16 0",
    Disk: "M3 13l3-9h12l3 9v7H3zM3 13h18M17 16.5h.5",
    Windows: "M3 3h7v7H3zM14 3h7v7h-7zM3 14h7v7H3zM14 14h7v7h-7z",
}

/// An icon at the size of the text beside it. An svg paints only in a color of its own.
pub fn icon(i: Icon, color: Rgba) -> Svg {
    icon_sized(i, color, 1.22)
}

pub fn icon_sized(i: Icon, color: Rgba, size: f32) -> Svg {
    svg()
        .path(i.path())
        .flex_none()
        .size(rems(size))
        .text_color(color)
}

/// One layer of a drawing, filling its parent.
pub fn layer(path: &'static str, color: Rgba) -> Svg {
    svg()
        .path(path)
        .absolute()
        .inset_0()
        .size_full()
        .text_color(color)
}

pub const HILLS_FAR: &str = "art/hills-far.svg";
pub const HILLS_NEAR: &str = "art/hills-near.svg";

/// The lookout and its forest at a size in pixels, 480 by 150 in shape.
///
/// It is one drawing in its colors rather than layers of [`Svg`]: those pass through the
/// contrast correction GPUI gives text, which darkens the faint far hills.
pub fn lookout(accent: Rgba, sun: Rgba, height: u32) -> String {
    let hex = |c: Rgba| format!("#{:06x}", u32::from(c) >> 8);
    include_str!("../art/lookout.svg")
        .replace("ACCENT", &hex(accent))
        .replace("SUN", &hex(sun))
        .replacen("WIDTH", &(height * 480 / 150).to_string(), 1)
        .replacen("HEIGHT", &height.to_string(), 1)
}

/// `steward-icon.svg` at 128 pixels.
pub const LOGO: &[u8] = include_bytes!("../icons/png/steward-128.png");

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        let art: &'static [u8] = match path {
            HILLS_FAR => include_bytes!("../art/hills-far.svg"),
            HILLS_NEAR => include_bytes!("../art/hills-near.svg"),
            _ => {
                return Ok(outline(path).map(|d| {
                    // The Windows mark is the one solid icon.
                    let fill = if path == Icon::Windows.path() {
                        "#000"
                    } else {
                        "none"
                    };
                    Cow::Owned(
                        format!(
                            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\" \
                             stroke=\"#000\" stroke-width=\"1.7\" fill=\"{fill}\" \
                             stroke-linejoin=\"round\" stroke-linecap=\"round\"><path \
                             d=\"{d}\"/></svg>"
                        )
                        .into_bytes(),
                    )
                }));
            }
        };
        Ok(Some(Cow::Borrowed(art)))
    }

    fn list(&self, _: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}
