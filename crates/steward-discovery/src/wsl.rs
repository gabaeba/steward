//! WSL distro enumeration (from the Windows host only) and scan selection.

use serde::{Deserialize, Serialize};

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
    NotSelected,
    NotFound,
}

/// Decides which distros to scan. Explicit names win; `all_running` adds running distros
/// except Docker Desktop's. A stopped distro is never started without `allow_start`.
pub fn plan(
    distros: &[WslDistro],
    selected: &[String],
    all_running: bool,
    allow_start: bool,
) -> Vec<(String, Disposition)> {
    let mut out: Vec<(String, Disposition)> = distros
        .iter()
        .map(|d| {
            let named = selected.iter().any(|s| s.eq_ignore_ascii_case(&d.name));
            let disposition = if named {
                if d.running() || allow_start {
                    Disposition::Scan
                } else {
                    Disposition::SkippedStopped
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

#[cfg(test)]
mod tests {
    use super::*;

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
            &distros,
            &[
                "ubuntu-26.04".into(),
                "docker-desktop".into(),
                "Nope".into(),
            ],
            false,
            false,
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
        let p = plan(&distros, &["Debian".into()], false, true);
        assert_eq!(p[2], ("Debian".into(), Scan));
    }

    #[test]
    fn all_running_excludes_docker_desktop_unless_named() {
        let distros = [
            d("Ubuntu", "Running"),
            d("docker-desktop", "Running"),
            d("Debian", "Stopped"),
        ];
        use Disposition::*;
        let p = plan(&distros, &[], true, false);
        assert_eq!(
            p.iter().map(|(_, x)| *x).collect::<Vec<_>>(),
            [Scan, NotSelected, NotSelected]
        );
        let p = plan(&distros, &["docker-desktop".into()], true, false);
        assert_eq!(p[1].1, Scan);
    }
}
