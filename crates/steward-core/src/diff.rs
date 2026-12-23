//! Scan-to-scan change detection for one environment.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{CapabilityStatus, Component, ComponentKind, ScanReport, version};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Changes {
    pub os: Option<OsChange>,
    pub added: Vec<Component>,
    pub removed: Vec<Component>,
    pub changed: Vec<VersionChange>,
    /// Sources skipped because their capability was not available in both scans.
    pub not_compared: Vec<NotCompared>,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.os.is_none()
            && self.added.is_empty()
            && self.removed.is_empty()
            && self.changed.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OsChange {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionChange {
    pub key: String,
    pub kind: ComponentKind,
    pub name: String,
    pub source: String,
    pub from: Option<String>,
    pub to: Option<String>,
    pub direction: Direction,
}

/// How `to` relates to `from` under the component's version scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Upgrade,
    Downgrade,
    /// Different spelling of the same version (`1.0` and `1.0.0` under the dotted scheme).
    Equivalent,
    /// No scheme, different schemes, or a version that does not parse.
    Unknown,
}

impl Direction {
    pub fn of(from: &Component, to: &Component) -> Self {
        let ordering = match (from.scheme, to.scheme, &from.version, &to.version) {
            (Some(a), Some(b), Some(x), Some(y)) if a == b => version::compare(a, x, y),
            _ => None,
        };
        match ordering {
            Some(Ordering::Less) => Self::Upgrade,
            Some(Ordering::Greater) => Self::Downgrade,
            Some(Ordering::Equal) => Self::Equivalent,
            None => Self::Unknown,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Upgrade => "upgrade",
            Self::Downgrade => "downgrade",
            Self::Equivalent => "equivalent",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotCompared {
    pub source: String,
    pub reason: String,
}

/// Compares `cur` against `prev`. A source is compared only when its capability was
/// `available` in both scans, so a failed or missing adapter never reads as mass removal.
pub fn diff(prev: &ScanReport, cur: &ScanReport) -> Changes {
    let mut out = Changes::default();

    if let (Some(a), Some(b)) = (&prev.os, &cur.os) {
        let (a, b) = (a.display(), b.display());
        if a != b {
            out.os = Some(OsChange { from: a, to: b });
        }
    }

    let sources: BTreeSet<&str> = [prev, cur]
        .iter()
        .flat_map(|s| {
            s.capabilities
                .iter()
                .filter(|c| c.item_count.is_some())
                .map(|c| c.id.as_str())
                .chain(s.components.iter().map(|c| c.source.as_str()))
        })
        .collect();

    for source in sources {
        let status = |s: &ScanReport| s.capability(source).map(|c| c.status);
        let (p, c) = (status(prev), status(cur));
        let available = Some(CapabilityStatus::Available);
        if p != available || c != available {
            if p == available || c == available {
                let describe = |s: Option<CapabilityStatus>| s.map_or("absent", |s| s.as_str());
                out.not_compared.push(NotCompared {
                    source: source.to_string(),
                    reason: format!(
                        "{} in previous scan, {} in current scan",
                        describe(p),
                        describe(c)
                    ),
                });
            }
            continue;
        }
        let by_key = |s: &'_ ScanReport| -> BTreeMap<String, Component> {
            s.components
                .iter()
                .filter(|c| c.source == source)
                .map(|c| (c.key.clone(), c.clone()))
                .collect()
        };
        let (old, new) = (by_key(prev), by_key(cur));
        for (key, n) in &new {
            match old.get(key) {
                None => out.added.push(n.clone()),
                Some(o) if o.version != n.version => out.changed.push(VersionChange {
                    key: key.clone(),
                    kind: n.kind,
                    name: n.name.clone(),
                    source: n.source.clone(),
                    from: o.version.clone(),
                    to: n.version.clone(),
                    direction: Direction::of(o, n),
                }),
                Some(_) => {}
            }
        }
        out.removed.extend(
            old.into_iter()
                .filter(|(k, _)| !new.contains_key(k))
                .map(|(_, c)| c),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Capability, Environment, OsInfo, Resources};

    fn comp(source: &str, key: &str, version: &str) -> Component {
        Component {
            key: key.into(),
            kind: ComponentKind::Package,
            name: key.into(),
            version: Some(version.into()),
            source: source.into(),
            install_hint: None,
            location: None,
            canonical: None,
            publisher: None,
            ecosystem: None,
            package_id: None,
            package_version: None,
            scheme: Some(version::Scheme::Debian),
            candidate: None,
        }
    }

    fn scan(caps: &[(&str, CapabilityStatus)], comps: Vec<Component>, build: &str) -> ScanReport {
        ScanReport {
            environment: Environment::host("m"),
            started_at_ms: 0,
            duration_ms: 0,
            os: Some(OsInfo {
                family: "linux".into(),
                name: "Ubuntu".into(),
                version: Some("26.04".into()),
                build: Some(build.into()),
                ..Default::default()
            }),
            resources: Resources::default(),
            capabilities: caps
                .iter()
                .map(|(id, st)| {
                    let n = comps.iter().filter(|c| c.source == *id).count();
                    Capability::new(*id, *st).items(n)
                })
                .collect(),
            components: comps,
            findings: vec![],
            tool_search: None,
        }
    }

    use CapabilityStatus::*;

    #[test]
    fn reports_added_removed_changed_and_os() {
        let prev = scan(
            &[("packages.dpkg", Available)],
            vec![
                comp("packages.dpkg", "a", "1"),
                comp("packages.dpkg", "b", "1"),
                comp("packages.dpkg", "c", "1"),
            ],
            "1",
        );
        let cur = scan(
            &[("packages.dpkg", Available)],
            vec![
                comp("packages.dpkg", "a", "1"),
                comp("packages.dpkg", "b", "2"),
                comp("packages.dpkg", "d", "1"),
            ],
            "2",
        );
        let d = diff(&prev, &cur);
        assert_eq!(
            d.added.iter().map(|c| c.key.as_str()).collect::<Vec<_>>(),
            ["d"]
        );
        assert_eq!(
            d.removed.iter().map(|c| c.key.as_str()).collect::<Vec<_>>(),
            ["c"]
        );
        assert_eq!(d.changed.len(), 1);
        assert_eq!(
            (d.changed[0].from.as_deref(), d.changed[0].to.as_deref()),
            (Some("1"), Some("2"))
        );
        assert_eq!(d.changed[0].direction, Direction::Upgrade);
        let os = d.os.expect("os change");
        assert!(os.from.contains("build 1") && os.to.contains("build 2"));
        assert!(d.not_compared.is_empty());
    }

    #[test]
    fn failed_source_is_not_compared_instead_of_mass_removal() {
        let prev = scan(
            &[("packages.dpkg", Available), ("tools", Available)],
            vec![comp("packages.dpkg", "a", "1"), comp("tools", "t", "1")],
            "1",
        );
        let cur = scan(
            &[("packages.dpkg", Failed), ("tools", Available)],
            vec![comp("tools", "t", "2")],
            "1",
        );
        let d = diff(&prev, &cur);
        assert!(d.removed.is_empty(), "{d:?}");
        assert_eq!(d.changed.len(), 1);
        assert_eq!(d.not_compared.len(), 1);
        assert_eq!(d.not_compared[0].source, "packages.dpkg");
        assert_eq!(
            d.not_compared[0].reason,
            "available in previous scan, failed in current scan"
        );
    }

    #[test]
    fn source_missing_from_previous_scan_is_not_compared() {
        let prev = scan(&[], vec![], "1");
        let cur = scan(
            &[("apps.registry", Available)],
            vec![comp("apps.registry", "x", "1")],
            "1",
        );
        let d = diff(&prev, &cur);
        assert!(d.added.is_empty());
        assert_eq!(
            d.not_compared[0].reason,
            "absent in previous scan, available in current scan"
        );
    }

    #[test]
    fn direction_needs_one_scheme_on_both_sides() {
        let dir = |a: Component, b: Component| Direction::of(&a, &b);
        let deb = |v: &str| comp("packages.dpkg", "p", v);
        assert_eq!(dir(deb("1:1.0"), deb("2.0")), Direction::Downgrade);
        assert_eq!(dir(deb("1.0~rc1"), deb("1.0")), Direction::Upgrade);
        assert_eq!(dir(deb("1.0"), deb("1.0-0")), Direction::Equivalent);
        assert_eq!(dir(deb("1.0"), deb("a1.0")), Direction::Unknown);
        let dotted = |v: &str| Component {
            scheme: Some(version::Scheme::Dotted),
            ..deb(v)
        };
        assert_eq!(dir(deb("1.0"), dotted("2.0")), Direction::Unknown);
        let none = Component {
            scheme: None,
            ..deb("2.0")
        };
        assert_eq!(dir(deb("1.0"), none), Direction::Unknown);
    }

    #[test]
    fn candidates_are_not_compared() {
        let prev = scan(
            &[("packages.dpkg", Available)],
            vec![
                comp("packages.dpkg", "a", "1"),
                comp("packages.dpkg", "b", "1"),
            ],
            "1",
        );
        let mut cur = prev.clone();
        cur.components[0].candidate = Some(crate::CandidateVersion {
            version: "2".into(),
            origin: Some("Ubuntu:26.04/resolute-updates".into()),
            as_of_ms: Some(1),
        });
        let mut prev = prev;
        prev.components[1].candidate = Some(crate::CandidateVersion {
            version: "3".into(),
            origin: None,
            as_of_ms: None,
        });
        let d = diff(&prev, &cur);
        assert!(d.is_empty() && d.not_compared.is_empty(), "{d:?}");
    }

    #[test]
    fn sources_unavailable_in_both_scans_are_silent() {
        let prev = scan(&[("packages.rpm", Unavailable)], vec![], "1");
        let cur = scan(&[("packages.rpm", Unavailable)], vec![], "1");
        let d = diff(&prev, &cur);
        assert!(d.is_empty() && d.not_compared.is_empty());
    }
}
