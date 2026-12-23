//! The settings file the CLI and the GUI share: pretty JSON at `<config dir>/config.json`
//! (ADR-024). A missing file means defaults; fields a newer steward added are ignored.

use std::marker::PhantomData;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::de::{Error, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use steward_online::Source;

use crate::appearance::Appearance;

/// Valid range of the numbers in `history`. Two scans or snapshots are the least a diff needs.
pub const HISTORY_RANGE: std::ops::RangeInclusive<usize> = 2..=1000;

/// Longest waiting period in `updates.*`, in days.
pub const MAX_WAIT_DAYS: u32 = 365;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Which of the two themes in `appearance` the GUI shows.
    pub theme: Theme,
    /// GUI only.
    pub appearance: Appearance,
    /// Which environment the GUI shows when it starts.
    pub open_on: OpenOn,
    /// The environment the GUI showed last (a selector such as `host` or `wsl:Ubuntu`),
    /// written by the GUI. The CLI ignores it.
    pub last_environment: Option<String>,
    /// GUI only.
    pub scan_on_launch: bool,
    pub wsl: WslSettings,
    pub history: History,
    pub check: CheckSettings,
    pub updates: UpdateSettings,
    pub notifications: Notifications,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenOn {
    /// All environments.
    #[default]
    All,
    /// The host steward runs on.
    Host,
    /// `last_environment`.
    Last,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WslSettings {
    pub scan: WslScan,
    /// Distros scanned when `scan` is `selected`.
    pub distros: Vec<String>,
    pub stopped: Stopped,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WslScan {
    #[default]
    None,
    AllRunning,
    Selected,
}

/// What to do with a selected distro that is stopped. No value starts one without asking
/// (ADR-007): the CLI never prompts, so it skips the distro either way.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stopped {
    #[default]
    Skip,
    /// The GUI asks before starting it.
    Ask,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct History {
    pub scans_per_environment: usize,
    /// Snapshots kept of each registered configuration file (ADR-035).
    pub snapshots_per_file: usize,
}

impl Default for History {
    fn default() -> Self {
        Self {
            scans_per_environment: steward_store::RETENTION,
            snapshots_per_file: steward_store::RETENTION,
        }
    }
}

/// What an online check may ask, and about what.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CheckSettings {
    /// Sources a check never contacts (`steward_online::Source::id`).
    pub disabled_sources: Vec<String>,
    /// Package names a check never sends: an exact name, or a prefix ending in `*`
    /// (`@company/*`).
    pub exclude: Vec<String>,
}

/// How long to let a release settle before it is called safe, in days. Security updates do not
/// wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateSettings {
    /// From the day a version was released.
    pub wait_days: u32,
    /// A new release line of a runtime (Node.js 26, Python 3.15), from the day it started.
    pub new_runtime_line_wait_days: u32,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            wait_days: 7,
            new_runtime_line_wait_days: 30,
        }
    }
}

/// System notifications after an online check. GUI only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Notifications {
    /// At most one grouped notification per check, only when something needs attention.
    pub enabled: bool,
}

impl Default for Notifications {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// `config.json` in the platform's configuration directory for steward.
pub fn default_path() -> Result<PathBuf> {
    Ok(directories::ProjectDirs::from("", "", "steward")
        .context("no home directory to find the settings file in")?
        .config_dir()
        .join("config.json"))
}

impl Settings {
    /// Reads the file at `path`. A missing file gives the defaults; an unreadable or invalid
    /// one is an error that names the file.
    pub fn load(path: &Path) -> Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => {
                return Err(e).with_context(|| format!("reading settings file {}", path.display()));
            }
        };
        // Some editors write a byte order mark, which JSON does not allow.
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let settings: Self = serde_json::from_str(text)
            .with_context(|| format!("invalid settings file {}", path.display()))?;
        settings
            .validate()
            .with_context(|| format!("invalid settings file {}", path.display()))?;
        Ok(settings)
    }

    /// Writes the whole file atomically ([`write_atomic`]). Creates the directory.
    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate()?;
        let mut text = serde_json::to_string_pretty(self)?;
        text.push('\n');
        write_atomic(path, &text)
    }

    /// The rules [`Settings::load`] and [`Settings::save`] apply, for a front end to check a
    /// value before it saves it.
    pub fn validate(&self) -> Result<()> {
        for (name, n) in [
            ("scans_per_environment", self.history.scans_per_environment),
            ("snapshots_per_file", self.history.snapshots_per_file),
        ] {
            if !HISTORY_RANGE.contains(&n) {
                bail!(
                    "history.{name} must be between {} and {}, not {n}",
                    HISTORY_RANGE.start(),
                    HISTORY_RANGE.end()
                );
            }
        }
        for (name, days) in [
            ("wait_days", self.updates.wait_days),
            (
                "new_runtime_line_wait_days",
                self.updates.new_runtime_line_wait_days,
            ),
        ] {
            if days > MAX_WAIT_DAYS {
                bail!("updates.{name} must be at most {MAX_WAIT_DAYS}, not {days}");
            }
        }
        for id in &self.check.disabled_sources {
            if Source::parse(id).is_none() {
                let known: Vec<&str> = Source::ALL.iter().map(|s| s.id()).collect();
                bail!(
                    "check.disabled_sources: unknown source {id:?}; known: {}",
                    known.join(", ")
                );
            }
        }
        // A star elsewhere would silently match nothing, and the name would be sent.
        for p in &self.check.exclude {
            let name = p.strip_suffix('*').unwrap_or(p);
            if p.trim().is_empty() || name.contains('*') {
                bail!("check.exclude: {p:?} must be a name, or a prefix ending in *");
            }
        }
        Ok(())
    }
}

/// Writes `text` to `path` atomically: a temporary file in the same directory, renamed over
/// `path`. Creates the directory. The settings and the authorizations are written this way.
pub(crate) fn write_atomic(path: &Path, text: &str) -> Result<()> {
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let name = path
        .file_name()
        .with_context(|| format!("{} is not a file path", path.display()))?;
    let mut tmp_name = std::ffi::OsString::from(".");
    tmp_name.push(name);
    tmp_name.push(format!(".{}.tmp", std::process::id()));
    let tmp = dir.join(tmp_name);
    std::fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("replacing {}", path.display()));
    }
    Ok(())
}

/// The entries of a list in a strict file, with the number of the one an error is in: `what` 2: ... Straight
/// from the text: a field given twice is an error too, where the last one would silently win.
pub(crate) fn numbered<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
    what: &'static str,
) -> Result<Vec<T>, D::Error> {
    struct Entries<T>(&'static str, PhantomData<T>);
    impl<'de, T: Deserialize<'de>> Visitor<'de> for Entries<T> {
        type Value = Vec<T>;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a list")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut list = Vec::new();
            loop {
                match seq.next_element() {
                    Ok(Some(entry)) => list.push(entry),
                    Ok(None) => return Ok(list),
                    Err(e) => {
                        let (what, n) = (self.0, list.len() + 1);
                        return Err(A::Error::custom(format_args!("{what} {n}: {e}")));
                    }
                }
            }
        }
    }
    d.deserialize_seq(Entries(what, PhantomData))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

    use super::*;

    #[test]
    fn missing_file_gives_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let s = Settings::load(&dir.path().join("config.json")).unwrap();
        assert_eq!(s, Settings::default());
        assert_eq!(s.history.scans_per_environment, 50);
        assert_eq!(
            serde_json::to_value(&s).unwrap(),
            serde_json::json!({
                "theme": "system",
                "appearance": {
                    "light_theme": "Lookout",
                    "dark_theme": "Catppuccin Mocha",
                    "custom_themes": [],
                    "increase_contrast": false,
                    "font": null,
                    "text_size": 15,
                    "rows": "default",
                    "corners": "subtle",
                    "reduce_motion": false,
                },
                "open_on": "all",
                "last_environment": null,
                "scan_on_launch": false,
                "wsl": { "scan": "none", "distros": [], "stopped": "skip" },
                "history": { "scans_per_environment": 50, "snapshots_per_file": 50 },
                "check": { "disabled_sources": [], "exclude": [] },
                "updates": { "wait_days": 7, "new_runtime_line_wait_days": 30 },
                "notifications": { "enabled": true },
            })
        );
    }

    #[test]
    fn partial_file_with_unknown_fields_reads_with_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(
            &path,
            "\u{feff}{\"theme\":\"dark\",\"from_the_future\":1,\
             \"wsl\":{\"scan\":\"selected\",\"distros\":[\"Ubuntu\"],\"later\":true}}",
        )
        .unwrap();
        let s = Settings::load(&path).unwrap();
        assert_eq!(s.theme, Theme::Dark);
        assert_eq!(s.wsl.scan, WslScan::Selected);
        assert_eq!(s.wsl.distros, ["Ubuntu"]);
        assert_eq!(s.wsl.stopped, Stopped::Skip);
        assert_eq!(s.open_on, OpenOn::All);
        assert_eq!(s.history, History::default());
        assert!(s.notifications.enabled, "on unless the file turns them off");
    }

    #[test]
    fn invalid_files_are_errors_naming_the_file_and_field() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        for (text, says) in [
            ("{not json", "invalid settings file"),
            ("{\"theme\":\"purple\"}", "purple"),
            ("{\"wsl\":{\"stopped\":\"start\"}}", "start"),
            (
                "{\"history\":{\"scans_per_environment\":1}}",
                "history.scans_per_environment",
            ),
            (
                "{\"history\":{\"snapshots_per_file\":1}}",
                "history.snapshots_per_file",
            ),
            (
                "{\"history\":{\"scans_per_environment\":1001}}",
                "history.scans_per_environment",
            ),
            (
                "{\"check\":{\"disabled_sources\":[\"npmjs\"]}}",
                "check.disabled_sources",
            ),
            ("{\"check\":{\"exclude\":[\"@acme/*/x\"]}}", "check.exclude"),
            ("{\"check\":{\"exclude\":[\"\"]}}", "check.exclude"),
            ("{\"updates\":{\"wait_days\":366}}", "updates.wait_days"),
            ("{\"updates\":{\"wait_days\":-1}}", "invalid settings file"),
        ] {
            std::fs::write(&path, text).unwrap();
            let e = format!("{:#}", Settings::load(&path).unwrap_err());
            assert!(e.contains(&path.display().to_string()), "{e}");
            assert!(e.contains(says), "{text}: {e}");
        }
        std::fs::write(&path, "{\"history\":{\"scans_per_environment\":1000}}").unwrap();
        assert_eq!(
            Settings::load(&path).unwrap().history.scans_per_environment,
            1000
        );
    }

    #[test]
    fn save_writes_the_whole_file_and_creates_the_directory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/config.json");
        let mut s = Settings {
            theme: Theme::Light,
            open_on: OpenOn::Last,
            last_environment: Some("wsl:Ubuntu".into()),
            ..Settings::default()
        };
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path).unwrap(), s);
        s.wsl.stopped = Stopped::Ask;
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path).unwrap(), s);
        let names: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["config.json"], "no temporary file left behind");
        s.history.scans_per_environment = 0;
        assert!(s.save(&path).is_err());
    }
}
