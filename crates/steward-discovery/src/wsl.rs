//! WSL distro enumeration (from the Windows host only) and scan selection.

use std::path::Path;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use steward_core::wslconf::{self, File};
use steward_core::{Capability, CapabilityStatus, Finding, findings};

use crate::exec::{Exec, sh};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WslDistro {
    pub name: String,
    /// As printed by `wsl.exe` (`Running`, `Stopped`, `Installing`, ...).
    pub state: String,
    pub version: Option<u8>,
    pub default: bool,
    /// Lxss registry key, when found.
    pub guid: Option<String>,
    pub vhdx_bytes: Option<u64>,
}

impl WslDistro {
    pub fn running(&self) -> bool {
        self.state.eq_ignore_ascii_case("running")
    }

    /// Only a `Stopped` distro may be started on request. Transitional states (`Installing`,
    /// `Converting`, `Compacting`, `Uninstalling`) mean another operation owns the distro.
    pub fn stopped(&self) -> bool {
        self.state.eq_ignore_ascii_case("stopped")
    }

    /// Docker Desktop's own distros: managed by Docker, never scanned implicitly.
    pub fn docker_desktop(&self) -> bool {
        self.name.to_ascii_lowercase().starts_with("docker-desktop")
    }
}

/// The environment record for a distro seen from the Windows host.
pub fn environment(machine_id: &str, d: &WslDistro) -> steward_core::Environment {
    let mut env = steward_core::Environment::wsl(machine_id, &d.name);
    let a = &mut env.attributes;
    a.insert("state".into(), d.state.clone());
    a.insert("default".into(), d.default.to_string());
    a.insert("docker_desktop".into(), d.docker_desktop().to_string());
    if let Some(v) = d.version {
        a.insert("wsl_version".into(), v.to_string());
    }
    if let Some(g) = &d.guid {
        a.insert("lxss_guid".into(), g.clone());
    }
    env
}

/// `wsl.exe` prints UTF-16LE unless `WSL_UTF8=1`; accept both, with or without a BOM.
pub fn decode_output(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let utf16 = bytes.starts_with(&[0xFF, 0xFE])
        || (bytes.len() >= 4 && bytes.len().is_multiple_of(2) && bytes[1] == 0 && bytes[3] == 0);
    if utf16 {
        let body = bytes.strip_prefix(&[0xFF, 0xFE]).unwrap_or(bytes);
        let units: Vec<u16> = body
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ListResult {
    Distros(Vec<WslDistro>),
    /// WSL is installed but has no distros.
    Empty,
}

/// Parses `wsl.exe --list --verbose`. Rows are `[*] NAME STATE VERSION`; the header is
/// recognized by its non-numeric last column, so localized headers also work.
pub fn parse_list_verbose(text: &str) -> Result<ListResult, String> {
    let mut distros = Vec::new();
    let mut lines = 0;
    for line in text
        .lines()
        .map(|l| l.trim_matches(|c: char| c.is_whitespace() || c == '\0'))
    {
        if line.is_empty() {
            continue;
        }
        lines += 1;
        let mut toks: Vec<&str> = line.split_whitespace().collect();
        let default = toks.first() == Some(&"*");
        if default {
            toks.remove(0);
        }
        if let [name, state, version] = toks.as_slice()
            && let Ok(v) = version.parse::<u8>()
        {
            distros.push(WslDistro {
                name: name.to_string(),
                state: state.to_string(),
                version: Some(v),
                default,
                ..Default::default()
            });
        }
    }
    if !distros.is_empty() {
        Ok(ListResult::Distros(distros))
    } else if text.contains("no installed distributions") {
        Ok(ListResult::Empty)
    } else if lines == 0 {
        Err("empty output".into())
    } else {
        Err(format!("unrecognized output ({lines} lines)"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Disposition {
    Scan,
    /// Selected but stopped; `--allow-start` was not given.
    SkippedStopped,
    /// Selected but in a transitional state such as `Compacting`; never started or scanned.
    SkippedBusy,
    NotSelected,
    NotFound,
    /// Selected, but the distro list could not be read (for example `wsl.exe` timed out while
    /// WSL was compacting a virtual disk), so its state is unknown and it is not touched.
    ListUnavailable,
}

/// Decides which distros to scan. Explicit names win; `all_running` adds running distros
/// except Docker Desktop's. A stopped distro is started only when it is named and also listed
/// in `allow_start` (the user approved starting that distro).
/// `distros` is `None` when enumeration failed: nothing is scanned, since no state is known.
pub fn plan(
    distros: Option<&[WslDistro]>,
    selected: &[String],
    all_running: bool,
    allow_start: &[String],
) -> Vec<(String, Disposition)> {
    let Some(distros) = distros else {
        return selected
            .iter()
            .map(|s| (s.clone(), Disposition::ListUnavailable))
            .collect();
    };
    let mut out: Vec<(String, Disposition)> = distros
        .iter()
        .map(|d| {
            let named = selected.iter().any(|s| s.eq_ignore_ascii_case(&d.name));
            let disposition = if named {
                let approved = allow_start.iter().any(|a| a.eq_ignore_ascii_case(&d.name));
                if d.running() || (d.stopped() && approved) {
                    Disposition::Scan
                } else if d.stopped() {
                    Disposition::SkippedStopped
                } else {
                    Disposition::SkippedBusy
                }
            } else if all_running && d.running() && !d.docker_desktop() {
                Disposition::Scan
            } else {
                Disposition::NotSelected
            };
            (d.name.clone(), disposition)
        })
        .collect();
    for s in selected {
        if !distros.iter().any(|d| d.name.eq_ignore_ascii_case(s)) {
            out.push((s.clone(), Disposition::NotFound));
        }
    }
    out
}

/// Capability for the WSL configuration file of an environment: `.wslconfig` on the
/// Windows host, `/etc/wsl.conf` in a distro.
pub const CONFIG_CAPABILITY: &str = "wsl.config";
/// Prints `/etc/wsl.conf`; exits 3 when the file does not exist.
pub const WSL_CONF_SCRIPT: &str = "[ -e /etc/wsl.conf ] || exit 3; exec cat /etc/wsl.conf";

fn config_outcome(file: File, text: &str) -> (Capability, Option<Finding>) {
    let checked = wslconf::check(file, text);
    (
        Capability::new(CONFIG_CAPABILITY, CapabilityStatus::Available).detail(format!(
            "{}: {} setting(s)",
            file.label(),
            checked.settings
        )),
        findings::wsl_config(file, &checked),
    )
}

/// Reads and checks the host's `.wslconfig`. A missing file is normal: WSL uses defaults.
pub fn check_wslconfig(path: &Path) -> (Capability, Option<Finding>) {
    let t = Instant::now();
    let (cap, finding) = match std::fs::read_to_string(path) {
        Ok(text) => config_outcome(File::WslConfig, &text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (
            Capability::new(CONFIG_CAPABILITY, CapabilityStatus::Available)
                .detail("no .wslconfig (WSL defaults apply)"),
            None,
        ),
        Err(e) => (
            Capability::new(CONFIG_CAPABILITY, CapabilityStatus::Failed)
                .detail(format!("{}: {e}", path.display())),
            None,
        ),
    };
    (cap.took(t), finding)
}

/// Reads and checks a distro's `/etc/wsl.conf` through `exec`.
pub async fn check_wsl_conf<E: Exec>(exec: &E) -> (Capability, Option<Finding>) {
    let t = Instant::now();
    let (cap, finding) = match sh(exec, WSL_CONF_SCRIPT, &[]).await {
        Ok(o) if o.success() => config_outcome(File::WslConf, &o.stdout_text()),
        Ok(o) if o.code == Some(3) => (
            Capability::new(CONFIG_CAPABILITY, CapabilityStatus::Available)
                .detail("no /etc/wsl.conf"),
            None,
        ),
        Ok(o) => (
            Capability::new(CONFIG_CAPABILITY, CapabilityStatus::Failed).detail(o.failure()),
            None,
        ),
        Err(e) => (
            Capability::new(CONFIG_CAPABILITY, CapabilityStatus::Failed).detail(e.to_string()),
            None,
        ),
    };
    (cap.took(t), finding)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_the_host_wslconfig_file() {
        let dir = std::env::temp_dir().join(format!("steward-wslconfig-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(".wslconfig");
        let (cap, finding) = check_wslconfig(&path);
        assert_eq!(cap.status, CapabilityStatus::Available);
        assert_eq!(
            cap.detail.as_deref(),
            Some("no .wslconfig (WSL defaults apply)")
        );
        assert!(finding.is_none());

        std::fs::write(&path, "[wsl2]\nmemory=8GB\nmemry=4GB\n").unwrap();
        let (cap, finding) = check_wslconfig(&path);
        assert_eq!(cap.detail.as_deref(), Some(".wslconfig: 2 setting(s)"));
        let finding = finding.unwrap();
        assert_eq!(finding.id, "wsl.config");
        assert_eq!(finding.items[0], "[wsl2] memry=4GB: unknown key");

        // A directory cannot be read as a file.
        let (cap, finding) = check_wslconfig(&dir);
        assert_eq!(cap.status, CapabilityStatus::Failed);
        assert!(finding.is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/wsl")
                .join(name),
        )
        .unwrap()
    }

    fn expect_recorded(text: &str) {
        let ListResult::Distros(d) = parse_list_verbose(text).unwrap() else {
            panic!("expected distros")
        };
        assert_eq!(d.len(), 2);
        assert_eq!(
            (
                d[0].name.as_str(),
                d[0].state.as_str(),
                d[0].version,
                d[0].default
            ),
            ("Ubuntu-26.04", "Running", Some(2), true)
        );
        assert_eq!(
            (d[1].name.as_str(), d[1].running(), d[1].default),
            ("docker-desktop", false, false)
        );
        assert!(d[1].docker_desktop() && !d[0].docker_desktop());
    }

    #[test]
    fn parses_recorded_utf16le_and_utf8_listings() {
        expect_recorded(&decode_output(&fixture("list-verbose-utf16le.bin")));
        expect_recorded(&decode_output(&fixture("list-verbose-utf8.txt")));
        let mut bom = vec![0xFF, 0xFE];
        bom.extend(fixture("list-verbose-utf16le.bin"));
        expect_recorded(&decode_output(&bom));
    }

    #[test]
    fn no_distros_not_installed_and_garbage() {
        let empty = decode_output(&fixture("list-verbose-no-distros-utf16le.bin"));
        assert_eq!(parse_list_verbose(&empty), Ok(ListResult::Empty));
        assert!(parse_list_verbose("").is_err());
        assert!(parse_list_verbose("\u{0}\u{7}garbage that is not a table\nmore").is_err());
        let help = String::from_utf8_lossy(&fixture("not-installed.txt")).into_owned();
        assert!(parse_list_verbose(&help).is_err());
    }

    fn d(name: &str, state: &str) -> WslDistro {
        WslDistro {
            name: name.into(),
            state: state.into(),
            ..Default::default()
        }
    }

    #[test]
    fn plan_never_starts_stopped_distros_without_permission() {
        let distros = [
            d("Ubuntu-26.04", "Running"),
            d("docker-desktop", "Stopped"),
            d("Debian", "Stopped"),
        ];
        use Disposition::*;
        let p = plan(
            Some(&distros),
            &[
                "ubuntu-26.04".into(),
                "docker-desktop".into(),
                "Nope".into(),
            ],
            false,
            &[],
        );
        assert_eq!(
            p,
            [
                ("Ubuntu-26.04".into(), Scan),
                ("docker-desktop".into(), SkippedStopped),
                ("Debian".into(), NotSelected),
                ("Nope".into(), NotFound)
            ]
        );
        let p = plan(
            Some(&distros),
            &["Debian".into()],
            false,
            &["debian".into()],
        );
        assert_eq!(p[2], ("Debian".into(), Scan));
        // Approval is per distro: approving Debian never starts docker-desktop.
        let p = plan(
            Some(&distros),
            &["Debian".into(), "docker-desktop".into()],
            false,
            &["Debian".into()],
        );
        assert_eq!((p[1].1, p[2].1), (SkippedStopped, Scan), "{p:?}");
    }

    #[test]
    fn allow_start_never_touches_a_distro_in_a_transitional_state() {
        // Observed 2026-12-16: Ubuntu-26.04 in `Compacting` while another tool compacted its disk.
        let distros = [d("Ubuntu-26.04", "Compacting"), d("Debian", "Installing")];
        let p = plan(
            Some(&distros),
            &["Ubuntu-26.04".into(), "Debian".into()],
            true,
            &["Ubuntu-26.04".into(), "Debian".into()],
        );
        assert!(
            p.iter().all(|(_, x)| *x == Disposition::SkippedBusy),
            "{p:?}"
        );
    }

    #[test]
    fn failed_enumeration_is_not_reported_as_not_found() {
        use Disposition::*;
        let p = plan(None, &["Ubuntu-26.04".into()], true, &[]);
        assert_eq!(p, [("Ubuntu-26.04".into(), ListUnavailable)]);
        assert!(plan(None, &[], true, &[]).is_empty());
        assert_eq!(
            plan(Some(&[]), &["Ubuntu".into()], false, &[]),
            [("Ubuntu".into(), NotFound)]
        );
    }

    #[test]
    fn all_running_excludes_docker_desktop_unless_named() {
        let distros = [
            d("Ubuntu", "Running"),
            d("docker-desktop", "Running"),
            d("Debian", "Stopped"),
        ];
        use Disposition::*;
        let p = plan(Some(&distros), &[], true, &[]);
        assert_eq!(
            p.iter().map(|(_, x)| *x).collect::<Vec<_>>(),
            [Scan, NotSelected, NotSelected]
        );
        let p = plan(Some(&distros), &["docker-desktop".into()], true, &[]);
        assert_eq!(p[1].1, Scan);
    }
}
