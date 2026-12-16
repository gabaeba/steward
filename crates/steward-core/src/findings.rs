//! Basic diagnostics. Each check yields at most one grouped finding to keep output quiet.

use crate::{Component, ComponentKind, DiskInfo, Finding, PathEntry, Severity};

const GIB: u64 = 1 << 30;
/// Read-only image filesystems are always full by design.
const IMAGE_FILESYSTEMS: [&str; 4] = ["squashfs", "iso9660", "udf", "erofs"];

/// Warning when a volume has less than 10% AND less than 100 GiB free. Volumes under 1 GiB and
/// image filesystems are ignored; volumes reporting identical totals (APFS containers, bind
/// mounts) are counted once.
pub fn low_disk_space(disks: &[DiskInfo]) -> Option<Finding> {
    let mut seen = Vec::new();
    let mut items = Vec::new();
    for d in disks {
        if d.total_bytes < GIB || IMAGE_FILESYSTEMS.contains(&d.fs.to_ascii_lowercase().as_str()) {
            continue;
        }
        let pair = (d.total_bytes, d.available_bytes);
        if seen.contains(&pair) {
            continue;
        }
        seen.push(pair);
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

/// Info listing tools found more than once. `components` must be in discovery order, so the
/// first install of each tool is the one found first in search order.
pub fn multiple_installations(components: &[Component]) -> Option<Finding> {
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
            let installs: Vec<String> = v
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    format!(
                        "{} ({}{})",
                        c.location.as_deref().unwrap_or("?"),
                        c.version.as_deref().unwrap_or("unknown version"),
                        if i == 0 {
                            ", first in search order"
                        } else {
                            ""
                        }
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
            tool("git", "/usr/bin/git", "2.47.1"),
            tool(
                "node",
                "/home/u/.nvm/versions/node/v20.18.1/bin/node",
                "20.18.1",
            ),
            tool("node", "/usr/bin/node", "18.19.1"),
        ];
        let f = multiple_installations(&comps).expect("finding");
        assert_eq!(f.items.len(), 1);
        assert_eq!(
            f.items[0],
            "node: /home/u/.nvm/versions/node/v22.11.0/bin/node (22.11.0, first in search order); \
             /home/u/.nvm/versions/node/v20.18.1/bin/node (20.18.1); /usr/bin/node (18.19.1)"
        );
        assert!(multiple_installations(&comps[..2]).is_none());
    }
}
