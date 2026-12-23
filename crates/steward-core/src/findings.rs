//! Basic diagnostics. Each check yields at most one grouped finding to keep output quiet.

use crate::{Component, ComponentKind, DiskInfo, Finding, PathEntry, Severity, wslconf};

const GIB: u64 = 1 << 30;

/// Notice listing the lines of a WSL configuration file that do not match the settings
/// Microsoft documents. It says only that: Microsoft does not document what WSL does with
/// such lines.
pub fn wsl_config(file: wslconf::File, checked: &wslconf::Checked) -> Option<Finding> {
    if checked.issues.is_empty() {
        return None;
    }
    let mut items = checked.issues.clone();
    items.push(format!("documented settings: {}", wslconf::DOCS_URL));
    Some(Finding {
        id: "wsl.config".into(),
        severity: Severity::Notice,
        summary: format!(
            "{} {} entr(ies) are not in Microsoft's documented WSL settings (as of {}) or have an invalid value",
            checked.issues.len(),
            file.label(),
            wslconf::DOCS_DATE
        ),
        items,
    })
}
/// Read-only image filesystems are always full by design.
const IMAGE_FILESYSTEMS: [&str; 4] = ["squashfs", "iso9660", "udf", "erofs"];

/// The volumes whose free space says something. Those under 1 GiB and image filesystems are left out;
/// volumes reporting identical totals (APFS containers, bind mounts, a folder a Windows volume is mounted into) are
/// counted once. Drive letters are disks of their own, since two new ones can have the same numbers.
pub fn volumes(disks: &[DiskInfo]) -> Vec<&DiskInfo> {
    let image = |d: &DiskInfo| IMAGE_FILESYSTEMS.contains(&d.fs.to_ascii_lowercase().as_str());
    let letter = |d: &DiskInfo| d.mount.len() == 3 && d.mount.ends_with(":\\");
    let all: Vec<&DiskInfo> = disks
        .iter()
        .filter(|d| d.total_bytes >= GIB && !image(d))
        .collect();
    let counted = |n: usize, d: &DiskInfo| {
        let same =
            |o: &DiskInfo| (o.total_bytes, o.available_bytes) == (d.total_bytes, d.available_bytes);
        let mut others = all.iter().enumerate();
        others.any(|(m, o)| m != n && same(o) && (m < n || letter(o)))
    };
    let each = all.iter().enumerate();
    each.filter(|(n, d)| letter(d) || !counted(*n, d))
        .map(|(_, d)| *d)
        .collect()
}

/// Warning when one of the [`volumes`] has less than 10% AND less than 100 GiB free.
pub fn low_disk_space(disks: &[DiskInfo]) -> Option<Finding> {
    let mut items = Vec::new();
    for d in volumes(disks) {
        let low =
            d.available_bytes.saturating_mul(10) < d.total_bytes && d.available_bytes < 100 * GIB;
        if low {
            items.push(format!(
                "{}: {:.1} GiB free of {:.1} GiB ({:.1}%)",
                d.mount,
                d.available_bytes as f64 / GIB as f64,
                d.total_bytes as f64 / GIB as f64,
                d.available_bytes as f64 * 100.0 / d.total_bytes as f64
            ));
        }
    }
    (!items.is_empty()).then(|| Finding {
        id: "disk.low_free_space".into(),
        severity: Severity::Warning,
        summary: format!("{} volume(s) low on free space", items.len()),
        items,
    })
}

/// Notice listing search-path entries that do not exist or still contain variable syntax.
pub fn missing_path_entries(entries: &[PathEntry]) -> Option<Finding> {
    let items: Vec<String> = entries
        .iter()
        .filter_map(|e| {
            if e.dir.contains('%') || e.dir.contains('$') || e.dir.starts_with('~') {
                Some(format!("{} (unexpanded variable)", e.dir))
            } else if !e.exists {
                Some(format!("{} (missing)", e.dir))
            } else {
                None
            }
        })
        .collect();
    (!items.is_empty()).then(|| Finding {
        id: "path.missing_entries".into(),
        severity: Severity::Notice,
        summary: format!(
            "{} search-path entr(ies) missing or unexpanded",
            items.len()
        ),
        items,
    })
}

/// Normalized directory for comparison: separators unified to `/`, trailing separators
/// removed, ASCII-lowercased for Windows-style paths (a `\` or a drive letter).
fn norm_dir(dir: &str) -> String {
    let b = dir.as_bytes();
    let windows =
        dir.contains('\\') || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':');
    let d = dir.replace('\\', "/");
    let d = d.trim_end_matches('/');
    if windows {
        d.to_ascii_lowercase()
    } else {
        d.to_string()
    }
}

/// Index of the existing PATH entry that contains `location`, if any.
fn path_index(location: &str, path_entries: &[PathEntry]) -> Option<usize> {
    let loc = norm_dir(location);
    // A PATH entry that ends with `/` gives `/usr/bin//git`.
    let parent = loc.rsplit_once('/')?.0.trim_end_matches('/');
    path_entries
        .iter()
        .position(|e| e.exists && norm_dir(&e.dir) == parent)
}

/// Keys of the tools whose folder is an existing entry of the search path.
pub fn on_path(components: &[Component], path_entries: &[PathEntry]) -> Vec<String> {
    let on_path = |c: &&Component| {
        let location = c.location.as_deref().unwrap_or_default();
        path_index(location, path_entries).is_some()
    };
    let tools = components
        .iter()
        .filter(|c| matches!(c.kind, ComponentKind::Tool | ComponentKind::PackageManager));
    tools.filter(on_path).map(|c| c.key.clone()).collect()
}

/// Info listing tools found more than once, each install marked "on PATH" or "not on PATH".
/// Only an install whose directory is on PATH can be "first on PATH"; installs found in
/// known version-manager dirs never claim precedence, because which one the user's shell runs
/// depends on shell setup steward does not read.
pub fn multiple_installations(
    components: &[Component],
    path_entries: &[PathEntry],
) -> Option<Finding> {
    let mut groups: Vec<(&str, Vec<&Component>)> = Vec::new();
    for c in components
        .iter()
        .filter(|c| matches!(c.kind, ComponentKind::Tool | ComponentKind::PackageManager))
    {
        match groups.iter_mut().find(|(n, _)| *n == c.name) {
            Some((_, v)) => v.push(c),
            None => groups.push((&c.name, vec![c])),
        }
    }
    let items: Vec<String> = groups
        .into_iter()
        .filter(|(_, v)| v.len() > 1)
        .map(|(name, v)| {
            let indexes: Vec<Option<usize>> = v
                .iter()
                .map(|c| path_index(c.location.as_deref().unwrap_or(""), path_entries))
                .collect();
            let first = indexes.iter().flatten().min().copied();
            let installs: Vec<String> = v
                .iter()
                .zip(&indexes)
                .map(|(c, idx)| {
                    let where_ = match idx {
                        Some(i) if Some(*i) == first => "first on PATH",
                        Some(_) => "on PATH",
                        None => "not on PATH",
                    };
                    format!(
                        "{} ({}, {where_})",
                        c.location.as_deref().unwrap_or("?"),
                        c.version.as_deref().unwrap_or("unknown version"),
                    )
                })
                .collect();
            format!("{name}: {}", installs.join("; "))
        })
        .collect();
    (!items.is_empty()).then(|| Finding {
        id: "tools.multiple_installations".into(),
        severity: Severity::Info,
        summary: format!("{} tool(s) installed more than once", items.len()),
        items,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk(mount: &str, fs: &str, total_gib: u64, free_gib: u64) -> DiskInfo {
        DiskInfo {
            mount: mount.into(),
            fs: fs.into(),
            total_bytes: total_gib * GIB,
            available_bytes: free_gib * GIB,
            removable: false,
            used_bytes: None,
        }
    }

    #[test]
    fn low_disk_needs_both_thresholds_and_dedupes() {
        let disks = [
            disk("C:\\", "NTFS", 1000, 50),  // 5% and < 100 GiB -> warn
            disk("D:\\", "NTFS", 4000, 200), // 5% but 200 GiB free -> fine
            disk("E:\\", "NTFS", 100, 20),   // 20% -> fine
            disk("/", "apfs", 500, 10),      // warn
            disk("/System/Volumes/Data", "apfs", 500, 10), // same container -> deduped
            disk("/snap/core", "squashfs", 2, 0), // image fs -> ignored
        ];
        let mut tiny = disk("/boot/efi", "vfat", 0, 0);
        tiny.total_bytes = GIB / 2;
        let mut all = disks.to_vec();
        all.push(tiny);
        let f = low_disk_space(&all).expect("finding");
        assert_eq!(f.severity, Severity::Warning);
        assert_eq!(f.items.len(), 2, "{:?}", f.items);
        assert!(f.items[0].starts_with("C:\\: 50.0 GiB free of 1000.0 GiB"));
        assert!(low_disk_space(&disks[1..3]).is_none());
    }

    #[test]
    fn wsl_config_finding_lists_issues_and_the_documentation() {
        use wslconf::{File, check};
        let checked = check(File::WslConfig, "[wsl2]\nmemry=4GB\nmemory=lots\n");
        let f = wsl_config(File::WslConfig, &checked).expect("finding");
        assert_eq!(
            (f.id.as_str(), f.severity),
            ("wsl.config", Severity::Notice)
        );
        assert_eq!(
            f.summary,
            "2 .wslconfig entr(ies) are not in Microsoft's documented WSL settings \
             (as of 2026-10-16) or have an invalid value"
        );
        assert_eq!(
            f.items,
            [
                "[wsl2] memry=4GB: unknown key",
                "[wsl2] memory=lots: expected a size such as 8GB",
                "documented settings: https://learn.microsoft.com/windows/wsl/wsl-config",
            ]
        );
        let fine = check(File::WslConf, "[boot]\nsystemd=true\n");
        assert!(wsl_config(File::WslConf, &fine).is_none());
    }

    #[test]
    fn path_finding_lists_missing_and_unexpanded() {
        let entries = [
            PathEntry {
                dir: "C:\\ok".into(),
                exists: true,
            },
            PathEntry {
                dir: "C:\\gone".into(),
                exists: false,
            },
            PathEntry {
                dir: "%JAVA_HOME%\\bin".into(),
                exists: false,
            },
            PathEntry {
                dir: "$HOME/bin".into(),
                exists: false,
            },
        ];
        let f = missing_path_entries(&entries).expect("finding");
        assert_eq!(
            f.items,
            [
                "C:\\gone (missing)",
                "%JAVA_HOME%\\bin (unexpanded variable)",
                "$HOME/bin (unexpanded variable)"
            ]
        );
        assert!(missing_path_entries(&entries[..1]).is_none());
    }

    fn tool(name: &str, loc: &str, version: &str) -> Component {
        Component {
            key: format!("tool:{name}:{loc}"),
            kind: ComponentKind::Tool,
            name: name.into(),
            version: Some(version.into()),
            source: "tools".into(),
            install_hint: None,
            location: Some(loc.into()),
            canonical: None,
            publisher: None,
            ecosystem: None,
            package_id: None,
            package_version: None,
            scheme: Some(crate::version::Scheme::Dotted),
            candidate: None,
        }
    }

    #[test]
    fn multiple_installations_groups_by_tool_in_search_order() {
        let comps = [
            tool(
                "node",
                "/home/u/.nvm/versions/node/v22.11.0/bin/node",
                "22.11.0",
            ),
            tool("git", "/usr/bin//git", "2.47.1"),
            tool(
                "node",
                "/home/u/.nvm/versions/node/v20.18.1/bin/node",
                "20.18.1",
            ),
            tool("node", "/usr/bin/node", "18.19.1"),
        ];
        let path = [
            PathEntry {
                dir: "/usr/local/bin".into(),
                exists: true,
            },
            PathEntry {
                dir: "/usr/bin/".into(),
                exists: true,
            },
        ];
        let f = multiple_installations(&comps, &path).expect("finding");
        assert_eq!(f.items.len(), 1);
        assert_eq!(
            f.items[0],
            "node: /home/u/.nvm/versions/node/v22.11.0/bin/node (22.11.0, not on PATH); \
             /home/u/.nvm/versions/node/v20.18.1/bin/node (20.18.1, not on PATH); \
             /usr/bin/node (18.19.1, first on PATH)"
        );
        assert!(multiple_installations(&comps[..2], &path).is_none());
        assert_eq!(
            on_path(&comps, &path),
            ["tool:git:/usr/bin//git", "tool:node:/usr/bin/node"]
        );
    }

    #[test]
    fn nvm_known_dir_installs_never_claim_precedence() {
        // Neither nvm dir is on the non-login PATH; glob order must not read as precedence.
        let comps = [
            tool(
                "node",
                "/home/u/.nvm/versions/node/v20.10.0/bin/node",
                "20.10.0",
            ),
            tool(
                "node",
                "/home/u/.nvm/versions/node/v22.23.4/bin/node",
                "22.23.4",
            ),
        ];
        let path = [PathEntry {
            dir: "/usr/bin".into(),
            exists: true,
        }];
        let f = multiple_installations(&comps, &path).expect("finding");
        assert!(!f.items[0].contains("first"), "{}", f.items[0]);
        assert_eq!(f.items[0].matches("not on PATH").count(), 2);
    }

    #[test]
    fn windows_paths_compare_case_insensitively_in_path_order() {
        let comps = [
            tool("go", "C:\\Users\\u\\go\\bin\\go.exe", "1.26.5"),
            tool("go", "C:\\Program Files\\Go\\bin\\go.exe", "1.27.0"),
        ];
        let path = [
            PathEntry {
                dir: "c:\\program files\\go\\bin\\".into(),
                exists: true,
            },
            PathEntry {
                dir: "C:\\Users\\U\\go\\bin".into(),
                exists: true,
            },
        ];
        let f = multiple_installations(&comps, &path).expect("finding");
        assert_eq!(
            f.items[0],
            "go: C:\\Users\\u\\go\\bin\\go.exe (1.26.5, on PATH); \
             C:\\Program Files\\Go\\bin\\go.exe (1.27.0, first on PATH)"
        );
        // Unix paths stay case-sensitive.
        let comps = [tool("x", "/Opt/x", "1"), tool("x", "/opt/x", "2")];
        let path = [PathEntry {
            dir: "/opt".into(),
            exists: true,
        }];
        let f = multiple_installations(&comps, &path).expect("finding");
        assert_eq!(
            f.items[0],
            "x: /Opt/x (1, not on PATH); /opt/x (2, first on PATH)"
        );
    }
}
