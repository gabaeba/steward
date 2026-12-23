//! Windows host discovery: registry-installed apps, PATH tools, OS version, WSL distros.
//! Pure filters are compiled everywhere so fixtures test them on every OS.

use serde::Deserialize;
use steward_core::version::Scheme;
use steward_core::{Capability, CapabilityStatus, Component, ComponentKind, ecosystem};

use crate::exec::Exec;
use crate::langpkg;

pub const APPS_SOURCE: &str = "apps.registry";
pub const CHOCO_SOURCE: &str = "packages.choco";
/// Says whether Chocolatey packages can come from anywhere but the community repository.
pub const CHOCO_ORIGINS: &str = "origins.choco";
pub const WINGET_SOURCE: &str = "packages.winget";
/// Chocolatey 2.x lists local packages only.
pub const CHOCO_ARGS: &[&str] = &["list", "--limit-output"];
/// Reads Chocolatey's configuration; shown to work offline (2026-12-17).
pub const CHOCO_SOURCES_ARGS: &[&str] = &["source", "list", "--limit-output"];
const CHOCO_COMMUNITY: [&str; 2] = [
    "https://community.chocolatey.org/api/v2",
    "https://chocolatey.org/api/v2",
];
/// Why steward does not run `winget list` (ROADMAP M3, Phase 2 decision 5).
pub const WINGET_NOT_RUN: &str = "not run: `winget list` refreshes its source index over the network when the index is older than 15 minutes (measured 2026-12-16), so steward never runs it (decided 2026-12-16)";

/// `choco list --limit-output`: one `name|version` line per package.
pub fn parse_choco(text: &str) -> Result<Vec<Component>, String> {
    let mut out = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let Some((name, version)) = line
            .split_once('|')
            .filter(|(n, v)| !n.is_empty() && !v.contains('|'))
        else {
            return Err(langpkg::unrecognized(line));
        };
        out.push(Component {
            key: format!("choco:{name}"),
            ..langpkg::package(
                CHOCO_SOURCE,
                Some(ecosystem::CHOCOLATEY),
                Scheme::Dotted,
                name,
                Some(version),
            )
        });
    }
    Ok(out)
}

/// Lists Chocolatey packages with the first probed `choco` in `tools`.
pub async fn list_choco<E: Exec>(exec: &E, tools: &[Component]) -> (Capability, Vec<Component>) {
    let t = std::time::Instant::now();
    let Some(choco) = langpkg::installs(tools, "choco").first().copied() else {
        return langpkg::unavailable(CHOCO_SOURCE, "choco");
    };
    let mut l = langpkg::Listing::default();
    let r = langpkg::stdout(exec, false, choco, CHOCO_ARGS)
        .await
        .and_then(|s| parse_choco(&s));
    l.add(choco, r);
    l.finish(CHOCO_SOURCE, t)
}

/// `choco source list --limit-output`: one `name|address|disabled|user|...` line per source.
/// Returns (the community repository is configured, number of other sources).
fn parse_choco_sources(text: &str) -> Result<(bool, usize), String> {
    let (mut community, mut others) = (false, 0);
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let mut fields = line.split('|');
        let (Some(_), Some(address), Some("True" | "False")) =
            (fields.next(), fields.next(), fields.next())
        else {
            // Not the line itself: it can hold a user name or an internal address.
            return Err("unrecognized line in the source list".into());
        };
        let address = address.trim_end_matches('/').to_ascii_lowercase();
        if CHOCO_COMMUNITY.contains(&address.as_str()) {
            community = true;
        } else {
            others += 1;
        }
    }
    Ok((community, others))
}

/// Chocolatey does not record where a package came from. Only when the community repository is
/// the one source configured, a disabled one included, do its packages count as public;
/// otherwise they lose their ecosystem, so an online check never sends their names.
pub async fn choco_origins<E: Exec>(
    exec: &E,
    tools: &[Component],
    components: &mut [Component],
) -> Capability {
    let t = std::time::Instant::now();
    let cap = |status| Capability::new(CHOCO_ORIGINS, status);
    let Some(choco) = langpkg::installs(tools, "choco").first().copied() else {
        return cap(CapabilityStatus::Unavailable).detail("choco not found");
    };
    let sources = langpkg::stdout(exec, false, choco, CHOCO_SOURCES_ARGS)
        .await
        .and_then(|s| parse_choco_sources(&s));
    let detail = match sources {
        Err(e) => return cap(CapabilityStatus::Failed).detail(e).took(t),
        Ok((true, 0)) => "the community repository is the only source".to_string(),
        Ok((_, others)) => {
            for c in components.iter_mut().filter(|c| c.source == CHOCO_SOURCE) {
                c.ecosystem = None;
            }
            format!("{others} source(s) besides the community repository: packages can be private")
        }
    };
    cap(CapabilityStatus::Available).detail(detail).took(t)
}

/// winget is never run to list packages; the capability says why, or that it is missing.
pub fn winget_capability(tools: &[Component]) -> Capability {
    let detail = if langpkg::installs(tools, "winget").is_empty() {
        "winget not found"
    } else {
        WINGET_NOT_RUN
    };
    Capability::new(WINGET_SOURCE, CapabilityStatus::Unavailable).detail(detail)
}

/// Values of one `...\CurrentVersion\Uninstall\<key>` registry key.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct UninstallEntry {
    /// `HKLM` (64-bit view), `HKLM32` (WOW6432Node) or `HKCU`.
    pub hive: String,
    pub key: String,
    pub display_name: Option<String>,
    pub display_version: Option<String>,
    pub publisher: Option<String>,
    pub install_location: Option<String>,
    pub system_component: Option<u32>,
    pub parent_key_name: Option<String>,
    pub release_type: Option<String>,
}

/// What Programs and Features shows: named, not a system component, not an update/hotfix.
pub fn keep_uninstall_entry(e: &UninstallEntry) -> bool {
    e.display_name
        .as_deref()
        .is_some_and(|n| !n.trim().is_empty())
        && e.system_component != Some(1)
        && e.parent_key_name
            .as_deref()
            .is_none_or(|p| p.trim().is_empty())
        && !matches!(
            e.release_type.as_deref(),
            Some("Update" | "Hotfix" | "Security Update")
        )
}

pub fn app_component(e: UninstallEntry) -> Component {
    let nonempty = |s: Option<String>| s.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    Component {
        key: format!("reg:{}:{}", e.hive, e.key),
        kind: ComponentKind::App,
        name: e.display_name.unwrap_or_default().trim().to_string(),
        version: nonempty(e.display_version),
        source: APPS_SOURCE.to_string(),
        install_hint: None,
        location: nonempty(e.install_location),
        canonical: None,
        publisher: nonempty(e.publisher),
        ecosystem: Some(ecosystem::WINDOWS_REGISTRY.to_string()),
        package_id: Some(e.key),
        package_version: None,
        scheme: Some(Scheme::Dotted),
        candidate: None,
    }
}

/// `ProductName` still says "Windows 10" on Windows 11; build 22000 is the first Windows 11.
pub fn windows_product_name(product_name: &str, build: u32) -> String {
    if build >= 22000 {
        product_name.replacen("Windows 10", "Windows 11", 1)
    } else {
        product_name.to_string()
    }
}

/// Removes the `\\?\` prefix that `canonicalize` adds on Windows.
pub fn strip_verbatim(p: &str) -> String {
    if let Some(rest) = p.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else {
        p.strip_prefix(r"\\?\").unwrap_or(p).to_string()
    }
}

#[cfg(windows)]
pub use imp::*;

#[cfg(windows)]
mod imp {
    use std::path::Path;
    use std::time::Instant;

    use steward_core::{Capability, CapabilityStatus, OsInfo, PathEntry};
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};

    use super::*;
    use crate::Parts;
    use crate::exec::{Exec, ExecError, HostExec, wsl_exe};
    use crate::tools::{self, Candidate};
    use crate::wsl::{ListResult, WslDistro, decode_output, parse_list_verbose};

    fn hklm(path: &str) -> std::io::Result<RegKey> {
        RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(path, KEY_READ | KEY_WOW64_64KEY)
    }

    pub fn machine_guid() -> Result<String, String> {
        hklm(r"SOFTWARE\Microsoft\Cryptography")
            .and_then(|k| k.get_value::<String, _>("MachineGuid"))
            .map_err(|e| format!("MachineGuid: {e}"))
    }

    pub fn read_os() -> Result<OsInfo, String> {
        let k = hklm(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion").map_err(|e| e.to_string())?;
        let s = |n: &str| k.get_value::<String, _>(n).ok();
        let product = s("ProductName").ok_or("ProductName missing")?;
        let build = s("CurrentBuildNumber").or_else(|| s("CurrentBuild"));
        let build_num = build
            .as_deref()
            .and_then(|b| b.parse::<u32>().ok())
            .unwrap_or(0);
        let ubr = k.get_value::<u32, _>("UBR").ok();
        Ok(OsInfo {
            family: "windows".into(),
            name: windows_product_name(&product, build_num),
            version: s("DisplayVersion"),
            build: build.map(|b| match ubr {
                Some(u) => format!("{b}.{u}"),
                None => b,
            }),
            kernel: None,
            arch: Some(std::env::consts::ARCH.to_string()),
            distro_id: None,
        })
    }

    /// Reads all three Uninstall roots. Errors per root are returned alongside the entries.
    pub fn read_uninstall() -> (Vec<UninstallEntry>, Vec<String>) {
        const ROOT: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
        let roots = [
            ("HKLM", hklm(ROOT)),
            (
                "HKLM32",
                RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(
                    r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
                    KEY_READ,
                ),
            ),
            (
                "HKCU",
                RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(ROOT, KEY_READ),
            ),
        ];
        let (mut entries, mut errors) = (Vec::new(), Vec::new());
        for (hive, root) in roots {
            let root = match root {
                Ok(r) => r,
                Err(e) => {
                    errors.push(format!("{hive}: {e}"));
                    continue;
                }
            };
            for name in root.enum_keys().filter_map(Result::ok) {
                let Ok(k) = root.open_subkey_with_flags(&name, KEY_READ) else {
                    continue;
                };
                let s = |n: &str| k.get_value::<String, _>(n).ok();
                entries.push(UninstallEntry {
                    hive: hive.to_string(),
                    display_name: s("DisplayName"),
                    display_version: s("DisplayVersion"),
                    publisher: s("Publisher"),
                    install_location: s("InstallLocation"),
                    system_component: k.get_value::<u32, _>("SystemComponent").ok(),
                    parent_key_name: s("ParentKeyName"),
                    release_type: s("ReleaseType"),
                    key: name,
                });
            }
        }
        (entries, errors)
    }

    /// Walks PATH like `cmd.exe`: per directory, the first `name + ext` that exists, for
    /// `.COM/.EXE/.BAT/.CMD` in PATHEXT order. Script hosts (`.JS`, `.VBS`, ...) are never run.
    pub fn path_walk(
        path_var: &std::ffi::OsStr,
        pathext: &str,
        names: &[&str],
    ) -> (Vec<PathEntry>, Vec<Candidate>) {
        let exts: Vec<String> = pathext
            .split(';')
            .map(|e| e.trim().to_ascii_lowercase())
            .filter(|e| [".com", ".exe", ".bat", ".cmd"].contains(&e.as_str()))
            .collect();
        let (mut entries, mut candidates) = (Vec::new(), Vec::new());
        let mut seen = Vec::new();
        for dir in std::env::split_paths(path_var) {
            let shown = dir.to_string_lossy().into_owned();
            if shown.trim().is_empty() || seen.contains(&shown.to_ascii_lowercase()) {
                continue;
            }
            seen.push(shown.to_ascii_lowercase());
            let exists = dir.is_dir();
            entries.push(PathEntry { dir: shown, exists });
            if !exists {
                continue;
            }
            for name in names {
                // App execution aliases are reparse points: metadata works, canonicalize fails.
                let found = exts
                    .iter()
                    .map(|e| dir.join(format!("{name}{e}")))
                    .find(|p| std::fs::symlink_metadata(p).is_ok_and(|m| !m.is_dir()));
                if let Some(p) = found {
                    let path = p.to_string_lossy().into_owned();
                    let canonical = std::fs::canonicalize(&p)
                        .map(|c| strip_verbatim(&c.to_string_lossy()))
                        .unwrap_or_else(|_| path.clone());
                    candidates.push(Candidate {
                        name: name.to_string(),
                        path,
                        canonical,
                    });
                }
            }
        }
        (entries, candidates)
    }

    struct Lxss {
        guid: String,
        name: String,
        vhdx_bytes: Option<u64>,
    }

    fn read_lxss() -> Vec<Lxss> {
        let Ok(root) = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags(r"Software\Microsoft\Windows\CurrentVersion\Lxss", KEY_READ)
        else {
            return vec![];
        };
        root.enum_keys()
            .filter_map(Result::ok)
            .filter_map(|guid| {
                let k = root.open_subkey_with_flags(&guid, KEY_READ).ok()?;
                let name = k.get_value::<String, _>("DistributionName").ok()?;
                let vhdx_bytes = k.get_value::<String, _>("BasePath").ok().and_then(|base| {
                    let vhd = k
                        .get_value::<String, _>("VhdFileName")
                        .unwrap_or_else(|_| "ext4.vhdx".into());
                    std::fs::metadata(Path::new(&base).join(vhd))
                        .ok()
                        .map(|m| m.len())
                });
                Some(Lxss {
                    guid,
                    name,
                    vhdx_bytes,
                })
            })
            .collect()
    }

    pub async fn enumerate_wsl(exec: &HostExec) -> (Capability, Option<Vec<WslDistro>>) {
        let t = Instant::now();
        let wsl = wsl_exe();
        let unavailable = |d: String| {
            (
                Capability::new("wsl.distros", CapabilityStatus::Unavailable)
                    .detail(d)
                    .took(t),
                None,
            )
        };
        if !wsl.exists() {
            return unavailable("wsl.exe not found; WSL is not installed".into());
        }
        let out = match exec
            .run(&wsl.to_string_lossy(), &["--list", "--verbose"])
            .await
        {
            Ok(o) => o,
            Err(ExecError::NotFound) => return unavailable("wsl.exe not found".into()),
            Err(e) => {
                return (
                    Capability::new("wsl.distros", CapabilityStatus::Failed)
                        .detail(e.to_string())
                        .took(t),
                    None,
                );
            }
        };
        let text = decode_output(&out.stdout);
        match parse_list_verbose(&text) {
            Ok(ListResult::Distros(mut distros)) => {
                let lxss = read_lxss();
                for d in &mut distros {
                    if let Some(l) = lxss.iter().find(|l| l.name.eq_ignore_ascii_case(&d.name)) {
                        d.guid = Some(l.guid.clone());
                        d.vhdx_bytes = l.vhdx_bytes;
                    }
                }
                let running = distros.iter().filter(|d| d.running()).count();
                let cap =
                    Capability::new("wsl.distros", CapabilityStatus::Available).detail(format!(
                        "{} distro(s), {running} running; none started",
                        distros.len()
                    ));
                (cap.took(t), Some(distros))
            }
            Ok(ListResult::Empty) => (
                Capability::new("wsl.distros", CapabilityStatus::Available)
                    .detail("no distros installed")
                    .took(t),
                Some(vec![]),
            ),
            Err(_) if !out.success() => {
                let msg = text
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .unwrap_or("")
                    .to_string();
                unavailable(format!("wsl.exe exit {:?}: {msg}", out.code))
            }
            Err(e) => (
                Capability::new("wsl.distros", CapabilityStatus::Failed)
                    .detail(e)
                    .took(t),
                None,
            ),
        }
    }

    pub(crate) async fn scan(exec: &HostExec) -> Parts {
        let mut p = Parts::default();

        let t = Instant::now();
        p.capabilities.push(match read_os() {
            Ok(os) => {
                p.os = Some(os);
                Capability::new("os", CapabilityStatus::Available).took(t)
            }
            Err(e) => Capability::new("os", CapabilityStatus::Failed)
                .detail(e)
                .took(t),
        });

        let t = Instant::now();
        let path_var = std::env::var_os("PATH").unwrap_or_default();
        let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        let (entries, candidates) = path_walk(&path_var, &pathext, &tools::all_names());
        let probed = tools::probe(exec, tools::dedupe(candidates), false).await;
        let mut detail = vec!["search order: PATH of the steward process".to_string()];
        if !probed.failures.is_empty() {
            detail.push(format!(
                "not counted (probe failed): {}",
                probed.failures.join("; ")
            ));
        }
        p.capabilities.push(
            Capability::new(tools::SOURCE, CapabilityStatus::Available)
                .detail(detail.join("; "))
                .items(probed.components.len())
                .took(t),
        );
        let (lang_caps, lang_comps) =
            crate::langpkg::discover(exec, &probed.components, false).await;
        let (choco_cap, mut choco_comps) = list_choco(exec, &probed.components).await;
        let choco_origins = choco_origins(exec, &probed.components, &mut choco_comps).await;
        let winget_cap = winget_capability(&probed.components);
        p.components = probed.components;
        p.no_answer = Some(probed.no_answer);
        p.path_entries = entries;

        let t = Instant::now();
        let (entries, errors) = read_uninstall();
        let total = entries.len();
        let apps: Vec<Component> = entries
            .into_iter()
            .filter(keep_uninstall_entry)
            .map(app_component)
            .collect();
        let status = if errors.len() == 3 {
            CapabilityStatus::Failed
        } else {
            CapabilityStatus::Available
        };
        let mut detail = format!(
            "{total} uninstall keys, {} shown in Programs and Features terms",
            apps.len()
        );
        if !errors.is_empty() {
            detail.push_str(&format!("; unreadable: {}", errors.join("; ")));
        }
        p.capabilities.push(
            Capability::new(APPS_SOURCE, status)
                .detail(detail)
                .items(apps.len())
                .took(t),
        );
        p.components.extend(apps);
        p.capabilities.extend(lang_caps);
        p.components.extend(lang_comps);
        p.capabilities.push(choco_cap);
        p.capabilities.push(choco_origins);
        p.components.extend(choco_comps);
        p.capabilities.push(winget_cap);

        let (cap, distros) = enumerate_wsl(exec).await;
        p.capabilities.push(cap);
        p.wsl = distros;

        let (cap, finding) = match std::env::var_os("USERPROFILE") {
            Some(home) => crate::wsl::check_wslconfig(&Path::new(&home).join(".wslconfig")),
            None => (
                Capability::new(crate::wsl::CONFIG_CAPABILITY, CapabilityStatus::Failed)
                    .detail("USERPROFILE is not set"),
                None,
            ),
        };
        p.capabilities.push(cap);
        p.findings.extend(finding);
        p
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_filter_matches_programs_and_features() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/windows/uninstall-entries.json");
        let entries: Vec<UninstallEntry> =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let kept: Vec<Component> = entries
            .into_iter()
            .filter(keep_uninstall_entry)
            .map(app_component)
            .collect();
        let names: Vec<&str> = kept.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["7-Zip 24.09 (x64)", "Git", "Example User App"]);
        assert_eq!(kept[1].key, "reg:HKLM:Git_is1");
        assert_eq!(kept[1].package_id.as_deref(), Some("Git_is1"));
        assert_eq!(kept[1].ecosystem.as_deref(), Some("windows-registry"));
        assert_eq!(kept[1].version.as_deref(), Some("2.55.0.3"));
        assert_eq!(
            kept[1].publisher.as_deref(),
            Some("The Git Development Community")
        );
        assert_eq!(kept[2].key, "reg:HKCU:ExampleUserApp");
    }

    #[test]
    fn parses_choco_limit_output() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/windows/choco-list.txt");
        let comps = parse_choco(&String::from_utf8(std::fs::read(path).unwrap()).unwrap()).unwrap();
        assert_eq!(comps.len(), 27);
        let kb = comps.iter().find(|c| c.name == "KB2919355").unwrap();
        assert_eq!(kb.key, "choco:KB2919355");
        assert_eq!(kb.version.as_deref(), Some("1.0.20160915"));
        assert!(comps.iter().all(|c| c.kind == ComponentKind::Package
            && c.source == CHOCO_SOURCE
            && c.ecosystem.as_deref() == Some("chocolatey")
            && c.package_id.as_deref() == Some(c.name.as_str())
            && c.scheme == Some(Scheme::Dotted)));
        assert_eq!(parse_choco("").unwrap(), vec![]);
        assert_eq!(parse_choco("\r\n").unwrap(), vec![]);
        for bad in [
            "Chocolatey v2.4.3\n",
            "a|1.0|extra\n",
            "|1.0\n",
            "git|2.0\nwarning: something\n",
        ] {
            assert!(parse_choco(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn winget_is_never_run() {
        let winget = Component {
            key: "tool:winget:C:\\w\\winget.exe".into(),
            kind: ComponentKind::PackageManager,
            name: "winget".into(),
            source: crate::tools::SOURCE.into(),
            location: Some("C:\\w\\winget.exe".into()),
            ..langpkg::package("tools", None, Scheme::Dotted, "winget", Some("1.10.390"))
        };
        let cap = winget_capability(&[winget]);
        assert_eq!(
            (cap.id.as_str(), cap.status, cap.detail.as_deref()),
            (
                WINGET_SOURCE,
                CapabilityStatus::Unavailable,
                Some(WINGET_NOT_RUN)
            )
        );
        assert_eq!(cap.item_count, None, "not a diff source");
        assert_eq!(
            winget_capability(&[]).detail.as_deref(),
            Some("winget not found")
        );
    }

    #[test]
    fn windows_11_is_reported_from_build_number() {
        assert_eq!(
            windows_product_name("Windows 10 Pro", 26300),
            "Windows 11 Pro"
        );
        assert_eq!(
            windows_product_name("Windows 10 Pro", 22000),
            "Windows 11 Pro"
        );
        assert_eq!(
            windows_product_name("Windows 10 Pro", 19045),
            "Windows 10 Pro"
        );
        assert_eq!(
            windows_product_name("Windows Server 2022 Datacenter", 20348),
            "Windows Server 2022 Datacenter"
        );
    }

    #[test]
    fn strips_verbatim_prefixes() {
        assert_eq!(
            strip_verbatim(r"\\?\C:\Program Files\Git\cmd\git.exe"),
            r"C:\Program Files\Git\cmd\git.exe"
        );
        assert_eq!(
            strip_verbatim(r"\\?\UNC\server\share\x"),
            r"\\server\share\x"
        );
        assert_eq!(strip_verbatim(r"C:\x"), r"C:\x");
    }

    #[cfg(windows)]
    #[test]
    fn path_walk_finds_first_extension_per_dir_and_flags_missing_entries() {
        let dir = std::env::temp_dir().join(format!("steward-pathwalk-{}", std::process::id()));
        let a = dir.join("a");
        let b = dir.join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("npm.cmd"), b"").unwrap();
        std::fs::write(a.join("npm.js"), b"").unwrap();
        std::fs::write(b.join("node.exe"), b"").unwrap();
        std::fs::write(b.join("npm.exe"), b"").unwrap();
        let missing = dir.join("missing");
        let path = std::env::join_paths([&a, &missing, &b, &a]).unwrap();
        let (entries, cands) = path_walk(&path, ".COM;.EXE;.BAT;.CMD;.VBS;.JS", &["node", "npm"]);
        assert_eq!(entries.len(), 3, "duplicate dir listed once");
        assert!(!entries[1].exists);
        let found: Vec<(String, String)> = cands
            .iter()
            .map(|c| {
                (
                    c.name.clone(),
                    Path::new(&c.path)
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                ("npm".into(), "npm.cmd".into()),
                ("node".into(), "node.exe".into()),
                ("npm".into(), "npm.exe".into())
            ]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(windows)]
    use std::path::Path;
}
