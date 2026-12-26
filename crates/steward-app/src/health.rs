//! What a registered repository asks for against the latest scan of its environment (ADR-033). Offline, and
//! it looks at no repository: everything comes from `repositories.json` and the store.

use anyhow::{Context, Result, bail};
use serde::Serialize;
use steward_core::Finding;
use steward_core::project::{self, Compared, NotKnown};
use steward_core::repo::Demand;
use steward_discovery::repo::hides_demands;
use steward_store::{Store, is_expected};

use crate::repos::{PROFESSIONAL, Repositories, Repository};

/// One repository, as `steward health --repo` tells it.
#[derive(Debug, Clone, PartialEq)]
pub struct RepositoryHealth {
    pub entry: Repository,
    pub read_at_ms: i64,
    /// The scan it was compared with. `None`: its environment has none.
    pub scanned_at_ms: Option<i64>,
    /// `None` when an earlier steward read it.
    pub demands: Option<Vec<Demand>>,
    pub findings: Vec<Finding>,
    /// Findings marked as expected whose items did not change since.
    pub expected: Vec<Finding>,
    pub not_known: Vec<NotKnown>,
    /// Information, not findings: often necessary, and never stored.
    pub several_versions: Vec<SeveralVersions>,
    pub others: Vec<Difference>,
}

impl RepositoryHealth {
    /// What to say when there is nothing else to: no finding, also none that was marked, and
    /// nothing that is not known.
    pub fn fine(&self) -> Option<&'static str> {
        let nothing =
            self.findings.is_empty() && self.expected.is_empty() && self.not_known.is_empty();
        nothing.then_some(match self.demands.as_deref() {
            Some([_, ..]) => "The scan found every version it asks for.",
            _ => "It asks for no version of a tool.",
        })
    }

    /// Each reason why something is not known, with what it is about.
    pub fn not_known_by_reason(&self) -> Vec<(&str, Vec<String>)> {
        let mut out: Vec<(&str, Vec<String>)> = Vec::new();
        for n in &self.not_known {
            let at = out.iter().position(|(why, _)| *why == n.why);
            let at = at.unwrap_or_else(|| {
                out.push((&n.why, Vec::new()));
                out.len() - 1
            });
            // `.`: all of the repository.
            if n.places != "." {
                out[at].1.push(match (&n.asks, n.tool.as_str()) {
                    (Some(asks), tool) => format!("{tool} {asks} ({})", n.places),
                    (None, "") => n.places.clone(),
                    (None, tool) => format!("{tool} ({})", n.places),
                });
            }
        }
        out
    }
}

/// The packages one lock file has in more than one version.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SeveralVersions {
    pub file: String,
    pub packages: Vec<Versions>,
}

impl SeveralVersions {
    /// `2 packages in Cargo.lock`.
    pub fn text(&self) -> String {
        let n = self.packages.len();
        format!(
            "{n} package{} in {}",
            if n == 1 { "" } else { "s" },
            self.file
        )
    }
}

/// A tool that other registered repositories of the environment pin to other versions.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Difference {
    pub tool: String,
    pub here: Vec<String>,
    pub others: Vec<Versions>,
}

impl Difference {
    /// `node: 24 here, 22 in api, 20 in billing`.
    pub fn text(&self) -> String {
        let one = |o: &Versions| format!("{} in {}", o.versions.join(" and "), o.name);
        let others: Vec<String> = self.others.iter().map(one).collect();
        let here = self.here.join(" and ");
        format!("{}: {here} here, {}", self.tool, others.join(", "))
    }
}

/// The versions of a package, or those a repository asks for.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Versions {
    pub name: String,
    pub versions: Vec<String>,
}

/// Compares the last reading of the repository `name` with the latest scan of the environment its entry
/// names, never of another one.
pub fn of_repository(
    repos: &Repositories,
    store: Option<&Store>,
    name: &str,
) -> Result<RepositoryHealth> {
    let entry = repos.find(name)?;
    if !entry.readable() {
        bail!("{} is not read: {PROFESSIONAL}", entry.name);
    }
    let unread = || {
        format!(
            "{0} has not been read yet; run `steward repo scan {0}`",
            entry.name
        )
    };
    let store = store.with_context(unread)?;
    let read = repos.last(Some(store), entry)?.with_context(unread)?;
    let scan = match store.find_environment(&entry.environment)? {
        Some(env) => store.recent_scans(&env, 1)?.into_iter().next(),
        None => None,
    };

    let reading = &read.reading;
    let Compared {
        findings,
        mut not_known,
    } = match (&reading.demands, &scan) {
        (Some(demands), Some(scan)) => project::compared(demands, &scan.report),
        (Some(demands), None) => {
            let distro = entry.environment.strip_prefix("wsl:");
            let which = distro.map_or(String::new(), |d| format!(" --wsl {d}"));
            let why = format!(
                "{} has not been scanned; run `steward scan{which}`",
                entry.environment
            );
            project::unknown(demands, &why)
        }
        (None, _) => Compared::default(),
    };
    let file = |places: &str, why: String| NotKnown {
        places: places.into(),
        tool: String::new(),
        asks: None,
        why,
    };
    if reading.demands.is_none() {
        let why = format!(
            "an earlier steward read it, without the versions it asks for; run `steward repo scan {}`",
            entry.name
        );
        not_known.push(file(".", why));
    }
    let left_out = reading.left_out.iter().filter(|l| hides_demands(l));
    not_known.extend(left_out.map(|l| file(&l.file, l.why.clone())));

    let marks = store.expected_in(&entry.environment, &entry.path)?;
    let (expected, findings) = findings.into_iter().partition(|f| is_expected(f, &marks));
    let owned = |v: &str| v.to_string();
    let several_versions = reading.projects.iter().filter_map(|p| {
        let packages = p
            .several_versions()
            .into_iter()
            .map(|(name, versions)| Versions {
                name: name.into(),
                versions: versions.into_iter().map(owned).collect(),
            });
        let packages: Vec<Versions> = packages.collect();
        let file = p.lock.as_ref()?.file.clone();
        (!packages.is_empty()).then_some(SeveralVersions { file, packages })
    });
    Ok(RepositoryHealth {
        entry: entry.clone(),
        read_at_ms: read.read_at_ms,
        scanned_at_ms: scan.map(|s| s.report.started_at_ms),
        findings,
        expected,
        not_known,
        several_versions: several_versions.collect(),
        others: differences(repos, store, entry, reading.demands.as_deref())?,
        demands: read.reading.demands,
    })
}

/// The health of the repository of `entry`, worked out again before its marks change. An error when the file has
/// no such entry any more: another folder can have its name by now.
fn of_entry(
    repos: &Repositories,
    store: Option<&Store>,
    entry: &Repository,
) -> Result<RepositoryHealth> {
    if !repos.list.contains(entry) {
        bail!(
            "the entry of {} in repositories.json is not what it was; look at it again",
            entry.name
        );
    }
    of_repository(repos, store, &entry.name)
}

/// Marks the finding `id` of the repository of `entry` as expected. `shown`: the finding the answer was
/// about, when it was shown before; another one by now is not marked.
pub fn expect(
    repos: &Repositories,
    store: Option<&Store>,
    entry: &Repository,
    id: &str,
    shown: Option<&Finding>,
) -> Result<()> {
    let h = of_entry(repos, store, entry)?;
    let mut known = h.findings.iter().chain(&h.expected);
    let f = known.find(|f| f.id == id).with_context(|| {
        format!(
            "no finding {id:?} for {0}; see `steward health --repo {0}`",
            entry.name
        )
    })?;
    if shown.is_some_and(|s| s != f) {
        bail!(
            "{id} of {} is not what it was; look at it again",
            entry.name
        );
    }
    if let Some(store) = store {
        store.mark_expected_in(&entry.environment, &entry.path, f)?;
    }
    Ok(())
}

/// Takes the mark of [`expect`] back.
pub fn unexpect(
    repos: &Repositories,
    store: Option<&Store>,
    entry: &Repository,
    id: &str,
) -> Result<()> {
    of_entry(repos, store, entry)?;
    let gone = match store {
        Some(store) => store.unmark_expected_in(&entry.environment, &entry.path, id)?,
        None => false,
    };
    if !gone {
        bail!("{id:?} is not marked as expected for {}", entry.name);
    }
    Ok(())
}

/// The tools that `entry` pins and another repository of its environment pins to other versions.
fn differences(
    repos: &Repositories,
    store: &Store,
    entry: &Repository,
    demands: Option<&[Demand]>,
) -> Result<Vec<Difference>> {
    let mut out: Vec<Difference> = Vec::new();
    let mine = project::pins(demands.unwrap_or_default());
    let same_place = |o: &&Repository| o.environment.eq_ignore_ascii_case(&entry.environment);
    for other in repos.list.iter().filter(same_place).filter(|o| *o != entry) {
        let Some(read) = repos.last(Some(store), other)? else {
            continue;
        };
        let theirs = project::pins(read.reading.demands.as_deref().unwrap_or_default());
        for (tool, here) in &mine {
            let Some(there) = theirs.get(tool).filter(|t| *t != here) else {
                continue;
            };
            let list =
                |v: &std::collections::BTreeSet<&str>| v.iter().map(|v| v.to_string()).collect();
            let found = Versions {
                name: other.name.clone(),
                versions: list(there),
            };
            match out.iter_mut().find(|d| d.tool == *tool) {
                Some(d) => d.others.push(found),
                None => out.push(Difference {
                    tool: tool.to_string(),
                    here: list(here),
                    others: vec![found],
                }),
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

    use super::*;
    use crate::repos::{self, Kind};
    use steward_core::repo::{
        DemandKind, LeftOut, Lock, Manager, Origin, Package, Project, Reading,
    };
    use steward_core::{
        Capability, CapabilityStatus, Component, ComponentKind, Environment, Machine, ScanReport,
        Severity, ToolSearch,
    };
    use steward_store::StoredReading;

    const DISTRO: &str = "wsl:Ubuntu-26.04";

    struct Setup {
        dir: tempfile::TempDir,
        store: Store,
        repos: Repositories,
    }

    impl Setup {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open(&dir.path().join("steward.db")).unwrap();
            store
                .save_machine(&Machine {
                    id: "m".into(),
                    identity_stable: true,
                    hostname: None,
                    hardware: Default::default(),
                })
                .unwrap();
            let repos = Repositories {
                exists: true,
                ..Default::default()
            };
            Self { dir, store, repos }
        }

        /// Registers a repository and stores what reading it gave.
        fn add(&mut self, name: &str, environment: &str, demands: Option<Vec<Demand>>) {
            self.repos.list.push(Repository {
                name: name.into(),
                environment: environment.into(),
                path: format!("/code/{name}"),
                kind: Kind::Personal,
                read_offline: false,
                public_npm_registry: false,
                public_pypi: false,
                public_go_modules: false,
                public_github_actions: false,
                public_scopes: Vec::new(),
            });
            self.read(name, environment, demands);
        }

        fn read(&self, name: &str, environment: &str, demands: Option<Vec<Demand>>) {
            let package = |version: &str| Package {
                name: "syn".into(),
                version: Some(version.into()),
                reference: None,
                origin: Origin::Public,
                used_by: Vec::new(),
                needed_by: None,
            };
            let reading = Reading {
                projects: vec![Project {
                    manager: Manager::Cargo,
                    dir: ".".into(),
                    lock: Some(Lock {
                        file: "Cargo.lock".into(),
                        version: "4".into(),
                    }),
                    members: Vec::new(),
                    packages: vec![package("2.0.1"), package("1.0.9")],
                    covers_others: false,
                    unread: Vec::new(),
                }],
                left_out: vec![
                    LeftOut::new("a/package.json", "a link"),
                    LeftOut::new(
                        "sub",
                        "another repository; register it by itself to read it",
                    ),
                    LeftOut::new(".", "folders more than 8 levels down were not searched"),
                ],
                demands,
                ..Default::default()
            };
            self.store
                .save_reading(&StoredReading {
                    environment: environment.into(),
                    path: format!("/code/{name}"),
                    read_at_ms: 5,
                    reading,
                })
                .unwrap();
        }

        /// A scan of `environment` that found one node.
        fn scan(&mut self, environment: Environment, node: &str, started_at_ms: i64) {
            let key = "tool:node:/usr/bin/node".to_string();
            self.store
                .save_scan(&ScanReport {
                    environment,
                    started_at_ms,
                    duration_ms: 0,
                    os: None,
                    resources: Default::default(),
                    capabilities: vec![Capability::new("tools", CapabilityStatus::Available)],
                    components: vec![Component {
                        key: key.clone(),
                        kind: ComponentKind::Tool,
                        name: "node".into(),
                        version: Some(node.into()),
                        source: "tools".into(),
                        install_hint: None,
                        location: Some("/usr/bin/node".into()),
                        canonical: None,
                        publisher: None,
                        ecosystem: None,
                        package_id: None,
                        package_version: None,
                        scheme: None,
                        candidate: None,
                    }],
                    findings: Vec::new(),
                    tool_search: Some(ToolSearch {
                        on_path: vec![key],
                        no_answer: Vec::new(),
                    }),
                })
                .unwrap();
        }

        fn health(&self, name: &str) -> RepositoryHealth {
            of_repository(&self.repos, Some(&self.store), name).unwrap()
        }
    }

    fn node(file: &str, version: &str) -> Demand {
        Demand {
            file: file.into(),
            kind: DemandKind::VersionFile,
            tool: "node".into(),
            version: Some(version.into()),
            why: None,
        }
    }

    /// Never against the host, also when only that one was scanned and has what is asked for.
    #[test]
    fn a_repository_in_a_distro_is_compared_with_that_distro() {
        let mut s = Setup::new();
        s.scan(Environment::host("m"), "24.19.0", 1);
        s.add("app", DISTRO, Some(vec![node(".nvmrc", "24")]));
        let h = s.health("APP");
        assert_eq!((h.read_at_ms, h.scanned_at_ms), (5, None));
        assert!(h.findings.is_empty() && h.expected.is_empty());
        assert_eq!(
            h.not_known[0].why,
            "wsl:Ubuntu-26.04 has not been scanned; run `steward scan --wsl Ubuntu-26.04`"
        );
        assert_eq!(h.not_known[0].places, ".nvmrc");

        s.scan(Environment::wsl("m", "Ubuntu-26.04"), "18.19.1", 7);
        s.scan(Environment::host("m"), "24.19.0", 9);
        let h = s.health("app");
        assert_eq!(h.scanned_at_ms, Some(7));
        assert_eq!(h.findings.len(), 1);
        assert_eq!(h.findings[0].severity, Severity::Notice);
        assert_eq!(
            h.findings[0].items[1],
            "found: 18.19.1 at /usr/bin/node (first on PATH)"
        );
        // The last scan counts.
        s.scan(Environment::wsl("m", "Ubuntu-26.04"), "24.1.0", 11);
        assert!(s.health("app").findings.is_empty());
    }

    #[test]
    fn what_was_not_read_is_told_and_nothing_is_guessed_from_an_old_reading() {
        let mut s = Setup::new();
        s.scan(Environment::host("m"), "24.19.0", 1);
        s.add("app", "host", Some(vec![node(".nvmrc", "24")]));
        s.add("old", "host", None);
        let files = |h: &RepositoryHealth| -> Vec<String> {
            h.not_known.iter().map(|n| n.places.clone()).collect()
        };
        assert_eq!(
            files(&s.health("app")),
            ["a/package.json"],
            "no other left out line can name a tool"
        );
        let old = s.health("old");
        assert!(old.findings.is_empty() && old.demands.is_none());
        assert_eq!(files(&old), [".", "a/package.json"]);
        assert!(old.not_known[0].why.contains("run `steward repo scan old`"));

        s.repos.list[0].kind = Kind::Professional;
        let refused = of_repository(&s.repos, Some(&s.store), "app").unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("app is not read: professional")
        );
        s.repos.list[1].path = "/code/moved".into();
        for (store, name) in [(Some(&s.store), "old"), (None, "old")] {
            let e = of_repository(&s.repos, store, name).unwrap_err();
            assert_eq!(
                e.to_string(),
                "old has not been read yet; run `steward repo scan old`"
            );
        }
    }

    #[test]
    fn a_marked_finding_is_expected_until_its_items_change_and_goes_with_the_repository() {
        let mut s = Setup::new();
        s.scan(Environment::host("m"), "18.19.1", 1);
        s.add("app", "host", Some(vec![node(".nvmrc", "24")]));
        let found = s.health("app").findings;
        s.store
            .mark_expected_in("host", "/code/app", &found[0])
            .unwrap();
        // The next scan and the next reading find the same.
        s.scan(Environment::host("m"), "18.19.1", 100);
        s.read("app", "host", Some(vec![node(".nvmrc", "24")]));
        let h = s.health("app");
        assert_eq!((h.findings.len(), &h.expected), (0, &found));
        s.scan(Environment::host("m"), "20.10.0", 200);
        let h = s.health("app");
        assert_eq!((h.findings.len(), h.expected.len()), (1, 0));

        let file = s.dir.path().join(repos::FILE_NAME);
        let path = if cfg!(windows) { r"C:\\app" } else { "/app" };
        let text = format!(
            r#"{{"repositories": [{{"name": "app", "environment": "host", "path": "{path}", "kind": "personal"}}]}}"#
        );
        std::fs::write(&file, text).unwrap();
        // Only about the finding that was shown, and only while the file has that very entry. Another folder with
        // the same finding can have its name by now.
        s.add("twin", "host", Some(vec![node(".nvmrc", "24")]));
        let (id, store, entry) = ("project.node", Some(&s.store), &s.repos.list[0]);
        let e = expect(&s.repos, store, entry, id, Some(&found[0])).unwrap_err();
        assert!(e.to_string().contains("not what it was"), "{e}");
        assert_eq!(s.health("app").expected, []);
        let shown = Some(&h.findings[0]);
        expect(&s.repos, store, entry, id, shown).unwrap();
        assert_eq!(s.health("app").expected, h.findings);
        let (mut withdrawn, mut moved) = (s.repos.clone(), s.repos.clone());
        withdrawn.list[0].kind = Kind::Professional;
        moved.list[0].path = moved.list.remove(1).path;
        for changed in [&withdrawn, &moved] {
            assert!(expect(changed, store, entry, id, shown).is_err());
            assert!(unexpect(changed, store, entry, id).is_err());
        }
        assert!(unexpect(&withdrawn, store, &withdrawn.list[0], id).is_err());
        assert_eq!(s.health("app").expected, h.findings);
        unexpect(&s.repos, store, entry, id).unwrap();
        assert_eq!(s.health("app").expected, []);
        assert!(unexpect(&s.repos, store, entry, id).is_err());
        // Registered at another path: the old reading and its marks go with the next command.
        let moved = Repositories::load(&file).unwrap();
        drop(repos::store(&moved, &s.dir.path().join("steward.db")).unwrap());
        assert!(s.store.expected_in("host", "/code/app").unwrap().is_empty());
    }

    #[test]
    fn several_versions_and_other_projects_are_information() {
        let mut s = Setup::new();
        s.scan(Environment::host("m"), "22.1.0", 1);
        s.add("app", "host", Some(vec![node(".nvmrc", "22")]));
        s.add("same", "host", Some(vec![node(".node-version", "22")]));
        s.add(
            "shop",
            "host",
            Some(vec![node(".nvmrc", "20"), node("a/.nvmrc", "18")]),
        );
        s.add("distro", DISTRO, Some(vec![node(".nvmrc", "16")]));
        s.add("old", "host", None);
        let h = s.health("app");
        assert!(h.findings.is_empty());
        let versions = |name: &str, versions: &[&str]| Versions {
            name: name.into(),
            versions: versions.iter().map(|v| v.to_string()).collect(),
        };
        assert_eq!(
            h.others,
            [Difference {
                tool: "node".into(),
                here: vec!["22".into()],
                others: vec![versions("shop", &["18", "20"])],
            }]
        );
        assert_eq!(
            h.several_versions,
            [SeveralVersions {
                file: "Cargo.lock".into(),
                packages: vec![versions("syn", &["1.0.9", "2.0.1"])],
            }]
        );
        assert!(s.health("distro").others.is_empty());
    }
}
