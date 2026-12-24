//! `steward-gui`: the desktop window over the same local data as the `steward` CLI.
//! Reads the store and runs scans through `steward-app`. It contacts public sources only for an
//! online check, after showing everything the check sends and the user pressing Send this list,
//! and steward's own releases when the user presses Check for updates or Install. It runs a
//! package manager only for an action prepared for approval, after Approve and run, through the
//! same `steward_app::apply` code as `steward apply`.

// Windows opens a terminal beside a console program that was started from Explorer. Not in tests: cargo would
// not show what they print.
#![cfg_attr(not(test), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use gpui::{
    App, Bounds, KeyBinding, TitlebarOptions, WindowBounds, WindowOptions, prelude::*, px, size,
};
use gpui_platform::application;
use steward_app::settings::{self, Settings};

mod assets;
mod input;
mod model;
mod theme;
mod view;

#[derive(Parser)]
#[command(
    name = "steward-gui",
    version,
    about = "Desktop window for steward: local-first, read-only workstation inventory. It \
             contacts public sources only after Check online has shown what it sends and you \
             press Send this list, and steward's own releases when you press Check for updates \
             or Install"
)]
struct Args {
    /// Database file. Defaults to steward.db in the platform's local data directory.
    #[arg(long, env = "STEWARD_DB", value_name = "PATH")]
    db: Option<PathBuf>,
    /// Settings file. Defaults to config.json in the platform's configuration directory.
    #[arg(long, env = "STEWARD_CONFIG", value_name = "PATH")]
    config: Option<PathBuf>,
    /// Open the window on this display: an index into the platform's display list, 0 first.
    #[arg(long, value_name = "N")]
    display: Option<usize>,
    /// Open the window without taking keyboard focus.
    #[arg(long)]
    no_activate: bool,
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn AttachConsole(process: u32) -> i32;
    fn FreeConsole() -> i32;
}

/// Runs `say`, which prints. A window program of Windows has no console, so for that time it uses the one of
/// the terminal that started it, if there is one. Not longer: closing that terminal would close the window.
fn in_terminal<T>(say: impl FnOnce() -> T) -> T {
    #[cfg(windows)]
    const PARENT: u32 = u32::MAX;
    // SAFETY: it takes a number and touches no memory of this process.
    #[cfg(windows)]
    let attached = unsafe { AttachConsole(PARENT) } != 0;
    let said = say();
    #[cfg(windows)]
    if attached {
        // SAFETY: it takes nothing and touches no memory of this process.
        unsafe { FreeConsole() };
    }
    said
}

fn main() -> ExitCode {
    let args = Args::try_parse().unwrap_or_else(|e| in_terminal(|| e.exit()));
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            in_terminal(|| eprintln!("Error: {e:?}"));
            ExitCode::FAILURE
        }
    }
}

fn run(args: Args) -> anyhow::Result<()> {
    let db = match args.db {
        Some(p) => p,
        None => steward_app::default_db()?,
    };
    let config = match args.config {
        Some(p) => p,
        None => settings::default_path()?,
    };
    // An invalid file is shown in the window, never replaced silently (ADR-024).
    let (settings, settings_error) = match Settings::load(&config) {
        Ok(s) => (s, None),
        Err(e) => (Settings::default(), Some(format!("{e:#}"))),
    };

    let app = application().with_assets(assets::Assets);
    app.run(move |cx: &mut App| {
        // On Windows this names the process; the first notification registers the id.
        cx.set_app_identity(steward_app::APP_ID, steward_app::APP_NAME);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.bind_keys([
            KeyBinding::new("tab", view::Tab, None),
            KeyBinding::new("shift-tab", view::TabPrev, None),
            KeyBinding::new("ctrl-k", view::FocusSearch, None),
            KeyBinding::new("escape", view::ClearSearch, None),
        ]);
        input::bind_keys(cx);
        if cfg!(target_os = "macos") {
            cx.bind_keys([KeyBinding::new("cmd-k", view::FocusSearch, None)]);
        }
        let display = args.display.and_then(|n| {
            let displays = cx.displays();
            let id = displays.get(n).map(|d| d.id());
            if id.is_none() {
                let found = displays.len();
                in_terminal(|| {
                    eprintln!(
                        "steward-gui: no display {n} ({found} found, numbered from 0); using the default"
                    );
                });
            }
            id
        });
        let dark = theme::is_dark(settings.theme, cx.window_appearance());
        cx.set_global(theme::Palette::new(&settings.appearance, dark));
        let bounds = Bounds::centered(display, size(px(1200.), px(780.)), cx);
        let focus = !args.no_activate;
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("steward".into()),
                    ..Default::default()
                }),
                focus,
                display_id: display,
                window_min_size: Some(size(px(800.), px(500.))),
                app_id: Some("steward".into()),
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| view::Root::new(db, config, settings, settings_error, window, cx))
            },
        )
        .detach_and_log_err(cx);
        if focus {
            cx.activate(true);
        }
    });
    Ok(())
}
