//! Checks WSL configuration files (`%USERPROFILE%\.wslconfig` on the Windows host,
//! `/etc/wsl.conf` inside a distro) against the settings Microsoft documents at
//! [`DOCS_URL`] (page updated 2026-10-16). Pure: the caller reads the file.

/// Microsoft's documentation of both files.
pub const DOCS_URL: &str = "https://learn.microsoft.com/windows/wsl/wsl-config";
/// Date of the documentation page the tables below follow.
pub const DOCS_DATE: &str = "2026-10-16";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum File {
    /// `%USERPROFILE%\.wslconfig`: settings for the WSL 2 VM, read on the Windows host.
    WslConfig,
    /// `/etc/wsl.conf`: settings of one distro.
    WslConf,
}

impl File {
    pub fn label(self) -> &'static str {
        match self {
            Self::WslConfig => ".wslconfig",
            Self::WslConf => "/etc/wsl.conf",
        }
    }

    fn sections(self) -> &'static [Section] {
        match self {
            Self::WslConfig => WSLCONFIG,
            Self::WslConf => WSL_CONF,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Kind {
    Bool,
    /// Digits with an optional unit: B, KB, MB, GB or TB.
    Size,
    /// Digits with an optional leading `-`.
    Int,
    Enum(&'static [&'static str]),
    Str,
    /// Any non-empty value.
    Path,
}

use Kind::{Bool, Enum, Int, Path, Size, Str};

type Keys = &'static [(&'static str, Kind)];
type Section = (&'static str, Keys);

const WSLCONFIG: &[Section] = &[
    (
        "wsl2",
        &[
            ("kernel", Path),
            ("kernelModules", Path),
            ("memory", Size),
            ("processors", Int),
            ("localhostForwarding", Bool),
            ("kernelCommandLine", Str),
            ("safeMode", Bool),
            ("swap", Size),
            ("swapFile", Path),
            ("guiApplications", Bool),
            ("debugConsole", Bool),
            ("maxCrashDumpCount", Int),
            ("nestedVirtualization", Bool),
            ("vmIdleTimeout", Int),
            ("dnsProxy", Bool),
            (
                "networkingMode",
                Enum(&[
                    "none",
                    "nat",
                    "bridged",
                    "mirrored",
                    "consomme",
                    "virtioproxy",
                ]),
            ),
            ("firewall", Bool),
            ("dnsTunneling", Bool),
            ("autoProxy", Bool),
            ("defaultVhdSize", Size),
            ("virtiofs", Bool),
            ("kernelDebugPort", Int),
            ("gpuSupport", Bool),
            ("systemDistro", Path),
            ("telemetry", Bool),
            ("debugConsoleLogFile", Path),
            ("kernelBootTimeout", Int),
            ("distributionStartTimeout", Int),
            ("mountDeviceTimeout", Int),
            ("crashDumpFolder", Path),
            ("loadDefaultKernelModules", Bool),
            ("loadKernelModules", Str),
            ("isolateDistroCgroup", Bool),
        ],
    ),
    (
        "general",
        &[
            ("instanceIdleTimeout", Int),
            ("distributionInstallPath", Path),
        ],
    ),
    (
        "experimental",
        &[
            (
                "autoMemoryReclaim",
                Enum(&["disabled", "gradual", "dropCache"]),
            ),
            ("sparseVhd", Bool),
            ("bestEffortDnsParsing", Bool),
            ("dnsTunnelingIpAddress", Str),
            ("initialAutoProxyTimeout", Int),
            ("ignoredPorts", Str),
            ("hostAddressLoopback", Bool),
        ],
    ),
];

const WSL_CONF: &[Section] = &[
    (
        "automount",
        &[
            ("enabled", Bool),
            ("mountFsTab", Bool),
            ("root", Str),
            ("options", Str),
            ("ldconfig", Bool),
            ("cgroups", Enum(&["v1", "v2"])),
        ],
    ),
    (
        "network",
        &[
            ("generateHosts", Bool),
            ("generateResolvConf", Bool),
            ("hostname", Str),
        ],
    ),
    ("interop", &[("enabled", Bool), ("appendWindowsPath", Bool)]),
    ("user", &[("default", Str)]),
    (
        "boot",
        &[
            ("command", Str),
            ("protectBinfmt", Bool),
            ("systemd", Bool),
            ("initTimeout", Int),
        ],
    ),
    ("gpu", &[("enabled", Bool), ("appendLibPath", Bool)]),
    ("time", &[("useWindowsTimezone", Bool)]),
];

/// What [`check`] found in one file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Checked {
    /// `key = value` lines, valid or not.
    pub settings: usize,
    /// One line per problem, such as `[wsl2] memry=4GB: unknown key`.
    pub issues: Vec<String>,
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// `None` when `value` fits `kind`, otherwise what was expected.
fn invalid(kind: Kind, value: &str) -> Option<String> {
    // Microsoft's examples quote some strings; a quoted value is checked without its quotes.
    let v = value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(value);
    let ok = match kind {
        Bool => v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("false"),
        Size => {
            let n = v.trim_end_matches(|c: char| c.is_ascii_alphabetic());
            let unit = &v[n.len()..];
            digits(n)
                && (unit.is_empty()
                    || ["B", "KB", "MB", "GB", "TB"]
                        .iter()
                        .any(|u| u.eq_ignore_ascii_case(unit)))
        }
        Int => digits(v.strip_prefix('-').unwrap_or(v)),
        Enum(values) => values.iter().any(|e| e.eq_ignore_ascii_case(v)),
        Str => true,
        Path => !v.is_empty(),
    };
    if ok {
        return None;
    }
    Some(match kind {
        Bool => "expected true or false".into(),
        Size => "expected a size such as 8GB".into(),
        Int => "expected a whole number".into(),
        Enum(values) => format!("expected one of {}", values.join(", ")),
        Str | Path => "expected a value".into(),
    })
}

fn excerpt(s: &str) -> String {
    s.chars().take(80).collect()
}

/// Checks `text` line by line: sections `[name]`, `key = value` settings, comment lines
/// starting with `#` or `;`, and blank lines. Section and key names and enum values match
/// case-insensitively. Inline comments are not stripped: they are part of the value.
pub fn check(file: File, text: &str) -> Checked {
    let mut out = Checked::default();
    // `None` before the first section; `Some((name as written, known keys))` after.
    let mut section: Option<(&str, Option<Keys>)> = None;
    for (n, raw) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            let name = name.trim();
            let keys = file
                .sections()
                .iter()
                .find(|(s, _)| s.eq_ignore_ascii_case(name))
                .map(|(_, k)| *k);
            if keys.is_none() {
                out.issues
                    .push(format!("[{}]: unknown section", excerpt(name)));
            }
            section = Some((name, keys));
            continue;
        }
        let Some((key, value)) = line.split_once('=').map(|(k, v)| (k.trim(), v.trim())) else {
            out.issues.push(format!(
                "line {}: unrecognized line: {}",
                n + 1,
                excerpt(line)
            ));
            continue;
        };
        if key.is_empty() {
            out.issues.push(format!(
                "line {}: unrecognized line: {}",
                n + 1,
                excerpt(line)
            ));
            continue;
        }
        out.settings += 1;
        let shown = excerpt(&format!("{key}={value}"));
        match section {
            None => out
                .issues
                .push(format!("{shown}: setting before any section")),
            // The unknown section was reported once; its keys are not checked.
            Some((_, None)) => {}
            Some((name, Some(keys))) => {
                match keys.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)) {
                    None => out.issues.push(format!("[{name}] {shown}: unknown key")),
                    Some((_, kind)) => {
                        if let Some(why) = invalid(*kind, value) {
                            out.issues.push(format!("[{name}] {shown}: {why}"));
                        }
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/wslconf")
            .join(name);
        String::from_utf8(std::fs::read(p).unwrap()).unwrap()
    }

    #[test]
    fn recorded_files_have_no_issues() {
        let host = check(File::WslConfig, &fixture("wslconfig-recorded.ini"));
        assert_eq!(
            host,
            Checked {
                settings: 4,
                issues: vec![]
            }
        );
        let distro = check(File::WslConf, &fixture("wsl.conf-ubuntu"));
        assert_eq!(
            distro,
            Checked {
                settings: 2,
                issues: vec![]
            }
        );
    }

    #[test]
    fn reports_every_issue_kind() {
        let c = check(File::WslConfig, &fixture("wslconfig-issues.ini"));
        assert_eq!(c.settings, 12);
        assert_eq!(
            c.issues,
            [
                "swap=0: setting before any section",
                "[wsl2] memry=4GB: unknown key",
                "[wsl2] memory=lots: expected a size such as 8GB",
                "[wsl2] processors=two: expected a whole number",
                "[wsl2] networkingMode=wifi: expected one of none, nat, bridged, mirrored, consomme, virtioproxy",
                "[wsl2] guiApplications=yes: expected true or false",
                "[wsl2] swap=8GB # half of memory: expected a size such as 8GB",
                "[wsl2] kernel=: expected a value",
                "line 13: unrecognized line: this is not a setting",
                "[wsl3]: unknown section",
                "[experimental] autoMemoryReclaim=sometimes: expected one of disabled, gradual, dropCache",
            ]
        );

        let c = check(File::WslConf, &fixture("wsl.conf-issues"));
        assert_eq!(
            c.issues,
            [
                "[boot] systemd=on: expected true or false",
                "[automount] cgroups=v3: expected one of v1, v2",
                "[network] generateHost=false: unknown key",
                "[wsl2]: unknown section",
            ]
        );
    }

    #[test]
    fn matches_case_insensitively() {
        let text = "\u{feff}[WSL2]\nMemory = 8gb\nNETWORKINGMODE=Mirrored\nswap=0\n\
                    processors=-1\nkernelCommandLine = quiet # kept as part of the value\n\n\
                    [Experimental]\n  autoMemoryReclaim = DROPCACHE\nsparseVhd=TRUE\n";
        let c = check(File::WslConfig, text);
        assert_eq!(c.issues, Vec::<String>::new());
        assert_eq!(c.settings, 7);
        let c = check(
            File::WslConf,
            "[Boot]\nSystemD=\"true\"\n[USER]\ndefault=root\n",
        );
        assert_eq!(c.issues, Vec::<String>::new());
        // `.wslconfig` sections are not valid in wsl.conf and the reverse.
        assert_eq!(
            check(File::WslConf, "[wsl2]\nmemory=8GB\n").issues,
            ["[wsl2]: unknown section"]
        );
        assert_eq!(
            check(File::WslConfig, "[boot]\nsystemd=true\n").issues,
            ["[boot]: unknown section"]
        );
    }

    #[test]
    fn empty_and_comment_only_files_are_fine() {
        for text in ["", "\n\n", "# only a comment\n; another\n", "[wsl2]\n"] {
            assert_eq!(check(File::WslConfig, text).issues, Vec::<String>::new());
        }
        assert_eq!(check(File::WslConfig, "").settings, 0);
    }

    #[test]
    fn sizes_and_integers() {
        for ok in ["8GB", "512MB", "1TB", "1024", "100B", "4kb"] {
            assert_eq!(invalid(Size, ok), None, "{ok}");
        }
        for bad in ["", "GB", "8 GB", "1.5GB", "8GiB", "-1GB", "8XB"] {
            assert!(invalid(Size, bad).is_some(), "{bad}");
        }
        for ok in ["0", "-1", "60000"] {
            assert_eq!(invalid(Int, ok), None, "{ok}");
        }
        for bad in ["", "-", "1.0", "1e3", "+1"] {
            assert!(invalid(Int, bad).is_some(), "{bad}");
        }
    }
}
