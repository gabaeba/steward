#![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

use std::time::Instant;

use steward_core::config::{Filtered, Format, read};
use steward_core::diff::{Direction, diff};
use steward_core::evidence::{AdvisoryRef, Evidence, EvidenceKind, Facts, Subject};
use steward_core::history::{Part, Sample};
use steward_core::repo::{LeftOut, Lock, Manager, Origin, Package, Project, Reading, Use, UseKind};
use steward_core::version::Scheme;
use steward_core::{
    CandidateVersion, Capability, CapabilityStatus, Component, ComponentKind, DiskInfo,
    Environment, Finding, Hardware, Machine, OsInfo, Resources, ScanReport, Severity, ToolSearch,
};
use steward_store::{
    ActionEvent, ActionState, FailedAttempt, HISTORY_DAYS, RETENTION, Store, StoreError,
    StoredReading, is_expected,
};

fn machine() -> Machine {
    Machine {
        id: "m1".into(),
        identity_stable: true,
        hostname: Some("box".into()),
        hardware: Hardware {
            cpu_brand: Some("CPU".into()),
            physical_cores: Some(8),
            logical_cpus: Some(16),
            total_memory_bytes: Some(1 << 34),
        },
    }
}

fn component(i: usize, version: &str) -> Component {
    Component {
        key: format!("dpkg:pkg{i}:amd64"),
        kind: ComponentKind::Package,
        name: format!("pkg{i}"),
        version: Some(version.into()),
        source: "packages.dpkg".into(),
        install_hint: None,
        location: Some(format!("/usr/lib/pkg{i}")),
        canonical: None,
        publisher: Some("Example".into()),
        ecosystem: Some("deb".into()),
        package_id: Some(format!("src{i}")),
        package_version: Some("0.9".into()),
        scheme: Some(Scheme::Debian),
        candidate: None,
    }
}

fn report(env: &Environment, n: usize, version: &str, started_at_ms: i64) -> ScanReport {
    let mut environment = env.clone();
    environment
        .attributes
        .insert("state".into(), "Running".into());
    ScanReport {
        environment,
        started_at_ms,
        duration_ms: 1234,
        os: Some(OsInfo {
            family: "linux".into(),
            name: "Ubuntu 26.04.1 LTS".into(),
            version: Some("26.04".into()),
            ..Default::default()
        }),
        resources: Resources {
            memory_available_bytes: Some(1 << 30),
            load_average: Some([0.5, 0.25, 0.125]),
            disks: vec![DiskInfo {
                mount: "/".into(),
                fs: "ext4".into(),
                total_bytes: 100,
                available_bytes: 50,
                removable: false,
                used_bytes: Some(40),
            }],
            ..Default::default()
        },
        capabilities: vec![
            Capability::new("packages.dpkg", CapabilityStatus::Available)
                .items(n)
                .detail("ok"),
        ],
        components: (0..n).map(|i| component(i, version)).collect(),
        findings: vec![Finding {
            id: "x".into(),
            severity: Severity::Notice,
            summary: "s".into(),
            items: vec!["i".into()],
        }],
        tool_search: Some(ToolSearch {
            on_path: vec!["dpkg:pkg0:amd64".into()],
            no_answer: vec!["python3".into()],
        }),
    }
}

fn open(dir: &tempfile::TempDir) -> Store {
    Store::open(&dir.path().join("nested/steward.db")).unwrap()
}

#[test]
fn fresh_database_is_migrated() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir);
    assert_eq!(store.schema_version().unwrap(), 17);
    assert!(store.environments().unwrap().is_empty());
}

#[test]
fn reopening_is_idempotent_and_keeps_data() {
    let dir = tempfile::tempdir().unwrap();
    let env = Environment::host("m1");
    {
        let mut store = open(&dir);
        store.save_machine(&machine()).unwrap();
        store.save_scan(&report(&env, 3, "1", 1)).unwrap();
    }
    let store = open(&dir);
    let store2 = open(&dir);
    assert_eq!(store.schema_version().unwrap(), 17);
    assert_eq!(store2.recent_scans(&env, 10).unwrap().len(), 1);
    assert_eq!(store.machine("m1").unwrap(), Some(machine()));
}

#[test]
fn newer_schema_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("steward.db");
    drop(Store::open(&path).unwrap());
    rusqlite::Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", 99)
        .unwrap();
    match Store::open(&path) {
        Err(StoreError::TooNew {
            found: 99,
            supported: 17,
        }) => {}
        Err(e) => panic!("unexpected error {e}"),
        Ok(_) => panic!("newer schema must be refused"),
    }
}

/// A v1 database (tests/fixtures/v1.sql) opens as v14 with every scan intact, each
/// component gets what its v1 source implies, and no component has a candidate.
#[test]
fn v1_database_migrates_to_v14() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("steward.db");
    let sql = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v1.sql"),
    )
    .unwrap();
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(&sql)
        .unwrap();

    let mut store = Store::open(&path).unwrap();
    assert_eq!(store.schema_version().unwrap(), 17);
    let host = store.find_environment("host").unwrap().unwrap();
    let wsl = store.find_environment("wsl:Ubuntu-26.04").unwrap().unwrap();
    assert_eq!(wsl.attributes["state"], "Running");
    let host_scans = store.recent_scans(&host, 10).unwrap();
    let wsl_scans = store.recent_scans(&wsl, 10).unwrap();
    assert_eq!((host_scans.len(), wsl_scans.len()), (2, 1));
    assert!(store.expected(&host).unwrap().is_empty());
    assert!(store.all_evidence().unwrap().is_empty());
    assert!(store.all_failed_attempts().unwrap().is_empty());
    assert!(store.readings().unwrap().is_empty());
    assert!(host_scans.iter().all(|s| !s.origins_known));
    for (env, scans) in [(&host, &host_scans), (&wsl, &wsl_scans)] {
        let kept = store.history(env).unwrap();
        let of = |s: &steward_store::StoredScan| Sample {
            installation: (env.kind == steward_core::EnvKind::Host).then(|| "host".into()),
            ..Sample::of(&s.report, None, None)
        };
        let expected: Vec<Sample> = scans.iter().rev().map(of).collect();
        assert_eq!(kept, expected, "in the order they were made");
    }
    assert_eq!(host_scans[1].report.findings.len(), 1);
    assert_eq!(
        wsl_scans[0].report.resources.wsl_vhdx_bytes,
        Some(76603719680)
    );
    let all = host_scans
        .iter()
        .chain(&wsl_scans)
        .flat_map(|s| &s.report.components);
    assert!(all.clone().count() > 0);
    assert!(all.into_iter().all(|c| c.candidate.is_none()));

    let by_key = |key: &str| {
        wsl_scans[0]
            .report
            .components
            .iter()
            .chain(&host_scans[0].report.components)
            .find(|c| c.key == key)
            .unwrap_or_else(|| panic!("{key}"))
            .clone()
    };
    let identity = |key: &str| {
        let c = by_key(key);
        (c.ecosystem, c.package_id, c.package_version, c.scheme)
    };
    let s = |v: &str| Some(v.to_string());
    // Source package names were not recorded by v1.
    assert_eq!(
        identity("dpkg:bsdutils:amd64"),
        (s("deb"), None, None, Some(Scheme::Debian))
    );
    assert_eq!(
        identity("rpm:bash:x86_64"),
        (s("rpm"), s("bash"), None, Some(Scheme::Rpm))
    );
    assert_eq!(
        identity("pacman:bash"),
        (s("pacman"), s("bash"), None, None)
    );
    assert_eq!(
        identity("flatpak:org.mozilla.firefox//stable"),
        (s("flatpak"), s("org.mozilla.firefox"), None, None)
    );
    assert_eq!(
        identity("snap:firefox"),
        (s("snap"), s("firefox"), None, None)
    );
    assert_eq!(
        identity("bundle:/Applications/Example.app"),
        (s("macos-bundle"), None, None, Some(Scheme::Dotted))
    );
    assert_eq!(
        identity("reg:HKLM:Git_is1"),
        (
            s("windows-registry"),
            s("Git_is1"),
            None,
            Some(Scheme::Dotted)
        )
    );
    assert_eq!(
        identity("reg:HKLM32:7-Zip"),
        (
            s("windows-registry"),
            s("7-Zip"),
            None,
            Some(Scheme::Dotted)
        )
    );
    assert_eq!(
        identity(r"tool:git:C:\Program Files\Git\cmd\git.exe"),
        (None, None, None, Some(Scheme::Dotted))
    );

    // Scans written by v1 diff with direction; the git tool version has a suffix.
    let d = diff(&host_scans[1].report, &host_scans[0].report);
    let dirs: Vec<(&str, Direction)> = d
        .changed
        .iter()
        .map(|c| (c.name.as_str(), c.direction))
        .collect();
    assert_eq!(
        dirs,
        [("Git", Direction::Upgrade), ("git", Direction::Unknown)]
    );

    // A v2 scan with the same data as the last v1 scan reports no changes: identity
    // fields are not compared.
    let mut next = host_scans[0].report.clone();
    next.started_at_ms += 1;
    for c in &mut next.components {
        c.package_version = Some("x".into());
    }
    store.save_scan(&next).unwrap();
    let latest = store.recent_scans(&host, 2).unwrap();
    assert!(diff(&latest[1].report, &latest[0].report).is_empty());

    drop(store);
    assert_eq!(Store::open(&path).unwrap().schema_version().unwrap(), 17);
}

/// Several processes opening the same v1 file at once: each migration step runs once and
/// every open succeeds (the step takes the write lock before reading the version).
#[test]
fn concurrent_opens_migrate_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("steward.db");
    let sql = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v1.sql"),
    )
    .unwrap();
    let setup = rusqlite::Connection::open(&path).unwrap();
    setup.execute_batch(&sql).unwrap();
    // Every file a v1 steward wrote is already in WAL mode (set on its first open).
    setup.pragma_update(None, "journal_mode", "WAL").unwrap();
    drop(setup);
    let opened: Vec<_> = (0..4)
        .map(|_| {
            let path = path.clone();
            std::thread::spawn(move || Store::open(&path).map(|s| s.schema_version().unwrap()))
        })
        .collect();
    for t in opened {
        assert_eq!(t.join().unwrap().unwrap(), 17);
    }
    assert_eq!(history_rows(&path), 3, "each scan once in the history");
}

#[test]
fn unknown_stored_scheme_reads_as_never_compared() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("steward.db");
    let mut store = Store::open(&path).unwrap();
    store.save_machine(&machine()).unwrap();
    let env = Environment::host("m1");
    store.save_scan(&report(&env, 1, "1", 1)).unwrap();
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute("UPDATE components SET scheme = 'from-the-future'", [])
        .unwrap();
    let back = store.recent_scans(&env, 1).unwrap();
    assert_eq!(back[0].report.components[0].scheme, None);
}

#[test]
fn scan_roundtrips_exactly() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(&dir);
    store.save_machine(&machine()).unwrap();
    let env = Environment::wsl("m1", "Ubuntu-26.04");
    let mut original = report(&env, 5, "2.0", 42);
    original.components[1].candidate = Some(CandidateVersion {
        version: "2.1".into(),
        origin: Some("Ubuntu:26.04/resolute, Ubuntu:26.04/resolute-updates".into()),
        as_of_ms: Some(1_797_426_584_000),
    });
    original.components[2].candidate = Some(CandidateVersion {
        version: "2.2".into(),
        origin: None,
        as_of_ms: None,
    });
    let id = store.save_scan(&original).unwrap();
    let back = store.recent_scans(&original.environment, 1).unwrap();
    assert_eq!(back.len(), 1);
    assert_eq!(back[0].id, id);
    assert_eq!(back[0].report, original);
}

#[test]
fn retention_keeps_latest_scans_and_drops_their_components() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("steward.db");
    let mut store = Store::open(&path).unwrap();
    store.save_machine(&machine()).unwrap();
    let env = Environment::host("m1");
    let other = Environment::wsl("m1", "Debian");
    store.save_scan(&report(&other, 2, "1", 0)).unwrap();
    for i in 0..RETENTION + 5 {
        store
            .save_scan(&report(&env, 2, &i.to_string(), i as i64))
            .unwrap();
    }
    let scans = store.recent_scans(&env, 1000).unwrap();
    assert_eq!(scans.len(), RETENTION);
    assert_eq!(scans[0].report.started_at_ms, (RETENTION + 4) as i64);
    assert_eq!(scans.last().unwrap().report.started_at_ms, 5);
    assert_eq!(
        store.recent_scans(&other, 10).unwrap().len(),
        1,
        "retention is per environment"
    );
    let conn = rusqlite::Connection::open(&path).unwrap();
    let components: i64 = conn
        .query_row("SELECT COUNT(*) FROM components", [], |r| r.get(0))
        .unwrap();
    assert_eq!(components, (RETENTION as i64 + 1) * 2);
}

#[test]
fn retention_can_be_set() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(&dir);
    store.save_machine(&machine()).unwrap();
    let env = Environment::host("m1");
    store.set_retention(3);
    for i in 0..5 {
        store.save_scan(&report(&env, 1, "1", i)).unwrap();
    }
    let scans = store.recent_scans(&env, 100).unwrap();
    let started: Vec<i64> = scans.iter().map(|s| s.report.started_at_ms).collect();
    assert_eq!(started, [4, 3, 2]);
    store.set_retention(0);
    store.save_scan(&report(&env, 1, "1", 5)).unwrap();
    assert_eq!(
        store.recent_scans(&env, 100).unwrap().len(),
        1,
        "the scan just saved is always kept"
    );
}

fn finding(id: &str, items: &[&str]) -> Finding {
    Finding {
        id: id.into(),
        severity: Severity::Info,
        summary: "s".into(),
        items: items.iter().map(|i| i.to_string()).collect(),
    }
}

#[test]
fn expected_findings_roundtrip_and_match_only_unchanged_items() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(&dir);
    store.save_machine(&machine()).unwrap();
    let env = Environment::host("m1");
    let other = Environment::wsl("m1", "Debian");
    store.save_scan(&report(&env, 1, "1", 1)).unwrap();
    store.save_scan(&report(&other, 1, "1", 1)).unwrap();

    let dup = finding("tools.multiple_installations", &["node b", "node a"]);
    store.mark_expected(&env, &dup).unwrap();
    let marks = store.expected(&env).unwrap();
    assert_eq!(
        marks,
        [(
            "tools.multiple_installations".to_string(),
            vec!["node a".to_string(), "node b".to_string()]
        )]
    );
    assert!(
        store.expected(&other).unwrap().is_empty(),
        "per environment"
    );

    // Item order does not matter; any change in the items does.
    assert!(is_expected(
        &finding("tools.multiple_installations", &["node a", "node b"]),
        &marks
    ));
    assert!(!is_expected(
        &finding(
            "tools.multiple_installations",
            &["node a", "node b", "node c"]
        ),
        &marks
    ));
    assert!(!is_expected(
        &finding("tools.multiple_installations", &["node a", "node b 2"]),
        &marks
    ));
    assert!(!is_expected(
        &finding("path.missing_entries", &["node a", "node b"]),
        &marks
    ));

    // Marking again replaces the stored items.
    store
        .mark_expected(&env, &finding("tools.multiple_installations", &["x"]))
        .unwrap();
    assert_eq!(store.expected(&env).unwrap()[0].1, ["x"]);

    assert!(
        store
            .unmark_expected(&env, "tools.multiple_installations")
            .unwrap()
    );
    assert!(
        !store
            .unmark_expected(&env, "tools.multiple_installations")
            .unwrap()
    );
    assert!(store.expected(&env).unwrap().is_empty());
}

#[test]
fn expected_findings_go_with_their_environment() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("steward.db");
    let mut store = Store::open(&path).unwrap();
    store.save_machine(&machine()).unwrap();
    let env = Environment::wsl("m1", "Debian");
    store.save_scan(&report(&env, 1, "1", 1)).unwrap();
    store.mark_expected(&env, &finding("x", &["i"])).unwrap();
    drop(store);

    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    conn.execute("DELETE FROM environments WHERE id = ?1", [&env.id])
        .unwrap();
    let left: i64 = conn
        .query_row("SELECT COUNT(*) FROM expected_findings", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 0);
}

#[test]
fn previous_scan_lookup_feeds_diff() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(&dir);
    store.save_machine(&machine()).unwrap();
    let env = Environment::host("m1");
    store.save_scan(&report(&env, 3, "1", 1)).unwrap();
    let mut second = report(&env, 4, "1", 2);
    second.components[0].version = Some("2".into());
    store.save_scan(&second).unwrap();

    let found = store.find_environment("host").unwrap().unwrap();
    assert_eq!(found.id, env.id);
    assert!(store.find_environment("wsl:nope").unwrap().is_none());
    assert!(store.find_environment("bogus").unwrap().is_none());

    let scans = store.recent_scans(&found, 2).unwrap();
    assert_eq!(scans.len(), 2);
    assert!(scans[0].id > scans[1].id, "newest first");
    let d = diff(&scans[1].report, &scans[0].report);
    assert_eq!(d.added.len(), 1);
    assert_eq!(d.changed.len(), 1);
    assert!(d.removed.is_empty());

    let envs = store.environments().unwrap();
    assert_eq!(envs[0].scan_count, 2);
    assert_eq!(envs[0].last_scan_ms, Some(2));
}

#[test]
fn components_keep_discovery_order() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(&dir);
    store.save_machine(&machine()).unwrap();
    let env = Environment::host("m1");
    let mut r = report(&env, 0, "1", 1);
    for (i, key) in ["z", "a", "m"].iter().enumerate() {
        let mut c = component(i, "1");
        c.key = key.to_string();
        r.components.push(c);
    }
    store.save_scan(&r).unwrap();
    let keys: Vec<String> = store.recent_scans(&env, 1).unwrap()[0]
        .report
        .components
        .iter()
        .map(|c| c.key.clone())
        .collect();
    assert_eq!(keys, ["z", "a", "m"]);
}

/// Saving, loading and comparing a scan of 5,000 components, each within its budget
/// (docs/TESTING.md, "Performance budgets"). The fastest of five runs counts: other work on the
/// computer only slows a run down.
/// `cargo test -p steward-store --release --test store -- --ignored --nocapture timing`
#[test]
#[ignore = "timing, run by hand with --release"]
fn timing_5000_component_scan() {
    const BUDGET_MS: f64 = 25.0;
    if cfg!(debug_assertions) {
        panic!("the budgets are for a release build: add --release");
    }
    let mut runs = [(); 5].map(|()| time_5000_components());
    for (i, step) in ["save", "save the next", "load both", "compare"]
        .iter()
        .enumerate()
    {
        runs.sort_by(|a, b| a[i].total_cmp(&b[i]));
        let (low, median, high) = (runs[0][i], runs[2][i], runs[4][i]);
        println!("{step}: {low:.1} ms, median {median:.1}, slowest {high:.1}, budget {BUDGET_MS}");
        assert!(low <= BUDGET_MS, "{step} took at least {low:.1} ms");
    }
}

fn time_5000_components() -> [f64; 4] {
    fn ms<T>(f: impl FnOnce() -> T) -> (f64, T) {
        let t = Instant::now();
        let r = f();
        (t.elapsed().as_secs_f64() * 1000.0, r)
    }
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(&dir);
    store.save_machine(&machine()).unwrap();
    let env = Environment::host("m1");
    let first = report(&env, 5000, "1.0", 1);
    let mut second = report(&env, 5000, "1.0", 2);
    for c in second.components.iter_mut().step_by(10) {
        c.version = Some("1.1".into());
    }
    let (save, _) = ms(|| store.save_scan(&first).unwrap());
    let (save_next, _) = ms(|| store.save_scan(&second).unwrap());
    let (load, scans) = ms(|| store.recent_scans(&env, 2).unwrap());
    let (compare, d) = ms(|| diff(&scans[1].report, &scans[0].report));
    assert_eq!(d.changed.len(), 500);
    [save, save_next, load, compare]
}

/// A 304 would keep stored facts that lack what a later steward reads. Answers of v5 lack a
/// project's repository, so all of them go; those of v6 only lack when a release line started,
/// which endoflife.date says; those of v10 lack whether a registry's list was cut. A reading of v10
/// does not say which npm packages are the repository's own, so it would call them public. The scans
/// stay.
#[test]
fn answers_that_lack_newer_facts_are_asked_again() {
    for (version, left) in [
        (5, &[][..]),
        (6, &["osv"][..]),
        (10, &["endoflife", "osv"][..]),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("steward.db");
        let env = Environment::host("m1");
        {
            let mut store = Store::open(&path).unwrap();
            store.save_machine(&machine()).unwrap();
            store.save_scan(&report(&env, 1, "1", 1)).unwrap();
            let answer = |source: &str| Evidence {
                id: 0,
                source: source.into(),
                kind: EvidenceKind::ObservedFact,
                url: format!("https://{source}.example/"),
                subject: Subject::new("", "x", ""),
                facts: Facts::NotFound,
                text: None,
                http_status: 200,
                content_sha256: String::new(),
                etag: Some("\"x\"".into()),
                last_modified: None,
                retrieved_at_ms: 1,
                expires_at_ms: 2,
            };
            store
                .save_evidence(&["npm", "endoflife", "osv", "crates.io"].map(answer))
                .unwrap();
        }
        // Neither v6, v7 nor v11 changed a table, so without what v8 to v10 and v12 added this is the
        // file an older steward leaves.
        let conn = rusqlite::Connection::open(&path).unwrap();
        before_v12(&conn);
        conn.execute_batch(if version == 10 {
            "INSERT INTO repository_readings VALUES ('host', '/x', 1, '{\"projects\":[],\"left_out\":[]}')"
        } else {
            "DROP TABLE failed_attempts; DROP TABLE action_history;
             DROP TABLE repository_readings"
        })
        .unwrap();
        conn.pragma_update(None, "user_version", version).unwrap();
        drop(conn);
        let store = Store::open(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), 17);
        let stored = store.all_evidence().unwrap();
        let sources: Vec<&str> = stored.iter().map(|e| e.source.as_str()).collect();
        assert_eq!(sources, left, "from v{version}");
        assert!(store.readings().unwrap().is_empty());
        let scans = store.recent_scans(&env, 9).unwrap();
        assert!(scans.len() == 1 && scans[0].origins_known);
    }
}

#[test]
fn evidence_is_replaced_per_question_and_keeps_its_id() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(&dir);
    let answer = |version: &str, ids: &[&str], expires_at_ms: i64| Evidence {
        id: 0,
        source: "osv".into(),
        kind: EvidenceKind::VendorClaim,
        url: "https://api.osv.dev/v1/querybatch".into(),
        subject: Subject::new("npm", "lodash", version),
        facts: Facts::Advisories {
            ids: ids
                .iter()
                .map(|id| AdvisoryRef {
                    id: id.to_string(),
                    modified: "2026-10-17T02:55:38.085813Z".into(),
                })
                .collect(),
        },
        text: Some("line one\nline two".into()),
        http_status: 200,
        content_sha256: "ab".repeat(32),
        etag: Some("W/\"x\"".into()),
        last_modified: Some("Thu, 17 Dec 2026 02:21:56 GMT".into()),
        retrieved_at_ms: 1,
        expires_at_ms,
    };
    let (old, new) = (answer("1.0.0", &["A", "B"], 10), answer("2.0.0", &[], 20));
    store.save_evidence(&[old.clone(), new.clone()]).unwrap();
    let get = |store: &Store, e: &Evidence| store.evidence(&e.url, &e.subject).unwrap();
    let stored = get(&store, &old).unwrap();
    assert_eq!(
        Evidence {
            id: 0,
            ..stored.clone()
        },
        old,
        "exact roundtrip"
    );
    let elsewhere = Subject::new("npm", "lodash", "3.0.0");
    assert_eq!(store.evidence(&old.url, &elsewhere).unwrap(), None);

    store.save_evidence(&[answer("1.0.0", &["A"], 30)]).unwrap();
    let replaced = get(&store, &old).unwrap();
    assert_eq!(replaced.id, stored.id, "cited ids stay valid");
    assert_eq!(replaced.expires_at_ms, 30);
    assert_eq!(store.all_evidence().unwrap().len(), 2);

    assert_eq!(store.delete_evidence_expired_before(30).unwrap(), 1);
    assert!(get(&store, &new).is_none() && get(&store, &old).is_some());
}

#[test]
fn a_failed_attempt_is_kept_until_an_answer_or_expiry() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(&dir);
    let url = "https://registry.npmjs.org/lodash";
    let attempt = |package: &str, why: &str, failed_at_ms: i64, asked: bool| FailedAttempt {
        source: "npm".into(),
        url: url.into(),
        subject: Subject::new("npm", package, ""),
        why: why.into(),
        failed_at_ms,
        asked,
    };
    let lodash = Subject::new("npm", "lodash", "");
    let first = attempt("lodash", "HTTP 500", 10, true);
    let other = attempt("left-pad", "HTTP 500", 10, true);
    store
        .save_failed_attempts(&[first.clone(), other.clone()])
        .unwrap();
    assert_eq!(
        store.failed_attempt(url, &lodash).unwrap(),
        Some(first),
        "exact roundtrip"
    );

    // A later failure replaces the earlier one; its reason is cut like other short texts.
    let long = "é".repeat(400);
    store
        .save_failed_attempts(&[attempt("lodash", &long, 20, false)])
        .unwrap();
    let replaced = store.failed_attempt(url, &lodash).unwrap().unwrap();
    assert_eq!((replaced.failed_at_ms, replaced.asked), (20, false));
    assert_eq!(replaced.why, "é".repeat(250));
    assert_eq!(store.all_failed_attempts().unwrap().len(), 2);

    // An answer to the question deletes its failed attempt, and only that one.
    let answer = Evidence {
        id: 0,
        source: "npm".into(),
        kind: EvidenceKind::ObservedFact,
        url: url.into(),
        subject: lodash.clone(),
        facts: Facts::NotFound,
        text: None,
        http_status: 404,
        content_sha256: String::new(),
        etag: None,
        last_modified: None,
        retrieved_at_ms: 30,
        expires_at_ms: 1_000,
    };
    store.save_evidence(&[answer]).unwrap();
    assert_eq!(store.failed_attempt(url, &lodash).unwrap(), None);
    assert_eq!(store.all_failed_attempts().unwrap(), [other]);

    // Pruned with the expired answers, by the time it failed.
    store
        .save_failed_attempts(&[attempt("lodash", "HTTP 500", 50, true)])
        .unwrap();
    store.delete_evidence_expired_before(11).unwrap();
    let left = store.all_failed_attempts().unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].subject, lodash, "the one from 10 is gone");
}

fn event(action_id: &str, state: ActionState, at_ms: i64) -> ActionEvent {
    ActionEvent {
        id: 0,
        action_id: action_id.into(),
        state,
        at_ms,
        machine: "box".into(),
        environment: "wsl:Ubuntu-26.04".into(),
        key: "npm:/usr/local/bin/npm:semver".into(),
        manager: "npm".into(),
        package: "semver".into(),
        installed: "7.6.2".into(),
        target: "7.6.3".into(),
        argv: vec![
            "/usr/local/bin/npm".into(),
            "install".into(),
            "--global".into(),
            "semver@7.6.3".into(),
        ],
        exit_code: None,
        duration_ms: None,
        detail: None,
    }
}

#[test]
fn the_action_history_keeps_every_row_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir);
    assert!(store.action_history().unwrap().is_empty());
    let failed = ActionEvent {
        exit_code: Some(1),
        duration_ms: Some(4200),
        // Escape sequences and direction tricks are dropped; the rest is cut to 500 bytes.
        detail: Some(format!("\u{1b}[31mexit 1:\u{202e} x{}", "é".repeat(400))),
        ..event("a1", ActionState::Failed, 3)
    };
    let rows = [
        event("a1", ActionState::Approved, 1),
        event("a1", ActionState::Started, 2),
        failed,
    ];
    for r in &rows {
        store.record_action(r).unwrap();
    }
    let stored = store.action_history().unwrap();
    assert_eq!(stored.len(), 3);
    assert!(stored[0].id < stored[1].id && stored[1].id < stored[2].id);
    for (s, r) in stored.iter().zip(&rows).take(2) {
        assert_eq!(&ActionEvent { id: 0, ..s.clone() }, r, "exact roundtrip");
    }
    let detail = stored[2].detail.as_deref().unwrap();
    assert!(detail.starts_with("[31mexit 1: xé"), "{detail}");
    assert_eq!(
        detail.len(),
        499,
        "cut on a character boundary at 500 bytes"
    );
    assert_eq!(
        (stored[2].exit_code, stored[2].duration_ms),
        (Some(1), Some(4200))
    );
}

#[test]
fn the_action_history_is_append_only() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("steward.db");
    let store = Store::open(&path).unwrap();
    let id = store
        .record_action(&event("a1", ActionState::Approved, 1))
        .unwrap();
    let before = store.action_history().unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    for sql in [
        "UPDATE action_history SET state = 'verified'".to_string(),
        "DELETE FROM action_history".to_string(),
        format!(
            "INSERT OR REPLACE INTO action_history (id, action_id, state, at, machine, environment,
                key, manager, package, installed, target, argv)
             VALUES ({id}, 'a1', 'verified', 9, 'm', 'host', 'k', 'npm', 'p', '1', '2', '[]')"
        ),
    ] {
        let e = conn.execute_batch(&sql).unwrap_err();
        assert!(e.to_string().contains("append-only"), "{sql}: {e}");
    }
    assert_eq!(
        store.action_history().unwrap(),
        before,
        "the row is unchanged"
    );
    // A state outside the list is refused by the table itself.
    let unknown = conn.execute_batch(
        "INSERT INTO action_history (action_id, state, at, machine, environment, key, manager,
            package, installed, target, argv)
         VALUES ('a2', 'done', 1, 'm', 'host', 'k', 'npm', 'p', '1', '2', '[]')",
    );
    assert!(unknown.is_err());
}

#[test]
fn unfinished_actions_are_those_whose_newest_row_is_approved_or_started() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir);
    use ActionState::*;
    for (id, state) in [
        ("approved-only", Approved),
        ("ran", Approved),
        ("ran", Started),
        ("done", Approved),
        ("done", Started),
        ("done", Verified),
        ("refused", Approved),
        ("refused", Refused),
        // Approved again after an earlier attempt ended.
        ("again", Approved),
        ("again", Cancelled),
        ("again", Approved),
    ] {
        store.record_action(&event(id, state, 1)).unwrap();
    }
    let open: Vec<(String, ActionState)> = store
        .unfinished_actions()
        .unwrap()
        .into_iter()
        .map(|e| (e.action_id, e.state))
        .collect();
    assert_eq!(
        open,
        [
            ("approved-only".to_string(), Approved),
            ("ran".to_string(), Started),
            ("again".to_string(), Approved),
        ]
    );
}

/// Takes away what v12 to v14 added, so that the file is one an older steward leaves.
fn before_v12(conn: &rusqlite::Connection) {
    conn.execute_batch(
        "DROP TABLE expected_repository_findings; ALTER TABLE scans DROP COLUMN tool_search;
         DROP TABLE config_snapshots; DROP TABLE scan_history",
    )
    .unwrap();
}

/// A steward that knew nothing of versions of tools: its scans and readings stay and say that those are not
/// known. What a reading says about private npm scopes is still needed.
#[test]
fn a_v11_database_keeps_its_scans_and_readings() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("steward.db");
    let env = Environment::host("m1");
    {
        let mut store = Store::open(&path).unwrap();
        store.save_machine(&machine()).unwrap();
        store.save_scan(&report(&env, 2, "1", 1)).unwrap();
    }
    let conn = rusqlite::Connection::open(&path).unwrap();
    before_v12(&conn);
    conn.execute_batch(
        r#"INSERT INTO repository_readings VALUES ('host', '/x', 1,
           '{"projects":[],"left_out":[],"own_scopes":["@me"],"scopes_unknown":true}')"#,
    )
    .unwrap();
    conn.pragma_update(None, "user_version", 11).unwrap();
    drop(conn);
    let store = Store::open(&path).unwrap();
    assert_eq!(store.schema_version().unwrap(), 17);
    let scan = &store.recent_scans(&env, 9).unwrap()[0].report;
    assert_eq!((scan.components.len(), &scan.tool_search), (2, &None));
    let old = store.reading("host", "/x").unwrap().unwrap().reading;
    assert_eq!(
        (old.own_scopes, old.scopes_unknown),
        (vec!["@me".to_string()], true)
    );
    assert_eq!(old.demands, None);
}

/// A steward that knew nothing of Go: its readings do not say which owners of modules are private. They stay for the
/// npm scopes they know, and can be told from those of today.
#[test]
fn a_v14_database_keeps_its_readings_and_they_count_as_outdated() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("steward.db");
    drop(Store::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        r#"INSERT INTO repository_readings VALUES ('host', '/x', 1,
           '{"projects":[],"left_out":[],"own_scopes":["@me"],"scopes_unknown":false,"demands":[]}');
           INSERT INTO repository_readings VALUES ('host', '/damaged', 1, '{"projects":');"#,
    )
    .unwrap();
    conn.pragma_update(None, "user_version", 14).unwrap();
    drop(conn);
    let store = Store::open(&path).unwrap();
    assert_eq!(store.schema_version().unwrap(), 17);
    let old = store.reading("host", "/x").unwrap().unwrap().reading;
    let want = Reading {
        reader: 0,
        own_scopes: vec!["@me".into()],
        demands: Some(Vec::new()),
        ..Reading::default()
    };
    assert_eq!(old, want);
    assert!(old.outdated() && !Reading::default().outdated());
    assert!(store.reading("host", "/damaged").is_err());
}

/// Marks of a repository's findings: kept by the next reading, gone with the repository.
#[test]
fn expected_findings_of_a_repository_live_as_long_as_its_reading() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir);
    let reading = |path: &str, read_at_ms| StoredReading {
        environment: "wsl:never-scanned".into(),
        path: path.into(),
        read_at_ms,
        reading: Reading::default(),
    };
    let finding = |items: &[&str]| Finding {
        id: "project.node".into(),
        severity: Severity::Info,
        summary: String::new(),
        items: items.iter().map(|i| i.to_string()).collect(),
    };
    let env = "wsl:never-scanned";
    assert!(
        store.mark_expected_in(env, "/a", &finding(&["x"])).is_err(),
        "there is nothing it could be deleted with"
    );
    for path in ["/a", "/b"] {
        store.save_reading(&reading(path, 1)).unwrap();
        store
            .mark_expected_in(env, path, &finding(&["b", "a"]))
            .unwrap();
    }
    store.save_reading(&reading("/a", 2)).unwrap();
    let marks = store.expected_in(env, "/a").unwrap();
    assert_eq!(
        marks,
        [("project.node".into(), vec!["a".into(), "b".into()])]
    );
    assert!(is_expected(&finding(&["a", "b"]), &marks));
    assert!(!is_expected(&finding(&["a", "c"]), &marks));
    store.mark_expected_in(env, "/a", &finding(&["c"])).unwrap();
    assert_eq!(store.expected_in(env, "/a").unwrap()[0].1, ["c"]);

    store.delete_reading(env, "/a").unwrap();
    store.save_reading(&reading("/a", 3)).unwrap();
    assert!(store.expected_in(env, "/a").unwrap().is_empty());
    assert!(store.unmark_expected_in(env, "/b", "project.node").unwrap());
    assert!(!store.unmark_expected_in(env, "/b", "project.node").unwrap());
}

/// A file steward 0.1.2 wrote (v8) gets the later tables and keeps everything else.
#[test]
fn a_v8_database_migrates_with_its_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("steward.db");
    let env = Environment::host("m1");
    {
        let mut store = Store::open(&path).unwrap();
        store.save_machine(&machine()).unwrap();
        store.save_scan(&report(&env, 3, "1", 1)).unwrap();
    }
    let conn = rusqlite::Connection::open(&path).unwrap();
    before_v12(&conn);
    conn.execute_batch("DROP TABLE action_history; DROP TABLE repository_readings")
        .unwrap();
    conn.pragma_update(None, "user_version", 8).unwrap();
    drop(conn);
    let store = Store::open(&path).unwrap();
    assert_eq!(store.schema_version().unwrap(), 17);
    let scans = store.recent_scans(&env, 9).unwrap();
    assert_eq!(scans[0].report.components.len(), 3);
    assert_eq!(store.machine("m1").unwrap(), Some(machine()));
    store
        .record_action(&event("a1", ActionState::Approved, 1))
        .unwrap();
    assert_eq!(store.action_history().unwrap().len(), 1);
}

/// A file steward 0.2.0 wrote (v9) gets the readings and keeps its action history.
#[test]
fn a_v9_database_migrates_with_its_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("steward.db");
    Store::open(&path)
        .unwrap()
        .record_action(&event("a1", ActionState::Approved, 1))
        .unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    before_v12(&conn);
    conn.execute_batch("DROP TABLE repository_readings")
        .unwrap();
    conn.pragma_update(None, "user_version", 9).unwrap();
    drop(conn);
    let store = Store::open(&path).unwrap();
    assert_eq!(store.schema_version().unwrap(), 17);
    assert_eq!(store.action_history().unwrap().len(), 1);
    assert!(store.readings().unwrap().is_empty());
}

#[test]
fn only_the_last_reading_of_a_repository_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir);
    let stored = |environment: &str, read_at_ms, reading| StoredReading {
        environment: environment.into(),
        path: "/code/x".into(),
        read_at_ms,
        reading,
    };
    let full = Reading {
        projects: vec![Project {
            manager: Manager::Cargo,
            dir: ".".into(),
            lock: Some(Lock {
                file: "Cargo.lock".into(),
                version: "4".into(),
            }),
            members: vec![".".into()],
            covers_others: false,
            unread: vec!["a".into()],
            packages: vec![Package {
                name: "serde".into(),
                version: Some("1.0.230".into()),
                reference: None,
                origin: Origin::Public,
                needed_by: None,
                used_by: vec![Use {
                    member: ".".into(),
                    kind: UseKind::Dev,
                    requirement: Some("1".into()),
                    file: None,
                }],
            }],
        }],
        left_out: vec![LeftOut::new("a/package.json", "a link")],
        own_scopes: vec!["@me".into()],
        reader: 1,
        module_owners_unknown: true,
        scopes_unknown: true,
        demands: None,
    };
    store
        .save_reading(&stored("host", 1, Reading::default()))
        .unwrap();
    store
        .save_reading(&stored("wsl:a", 2, Reading::default()))
        .unwrap();
    store
        .save_reading(&stored("host", 3, full.clone()))
        .unwrap();
    let host = stored("host", 3, full);
    assert_eq!(
        store.reading("host", "/code/x").unwrap(),
        Some(host.clone())
    );
    assert_eq!(store.reading("host", "/code").unwrap(), None);
    let wsl = stored("wsl:a", 2, Reading::default());
    assert_eq!(store.readings().unwrap(), [host.clone(), wsl]);
    store.delete_reading("wsl:a", "/code/x").unwrap();
    assert_eq!(store.readings().unwrap(), [host]);
}

fn kept(text: &str) -> (Format, Filtered) {
    read("/x.conf", text.as_bytes()).unwrap()
}

/// The bytes of the database and of its write-ahead log.
fn raw(path: &std::path::Path) -> Vec<u8> {
    let log = path.with_file_name("steward.db-wal");
    let mut all = std::fs::read(path).unwrap();
    all.extend(std::fs::read(log).unwrap_or_default());
    all
}

fn holds(path: &std::path::Path, text: &str) -> bool {
    raw(path).windows(text.len()).any(|w| w == text.as_bytes())
}

#[test]
fn snapshots_are_kept_per_file_up_to_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(&dir);
    let mut ids = Vec::new();
    for n in 0..5 {
        for path in ["/x.conf", "/y.conf"] {
            let (format, text) = kept(&format!("n = {n}\r\n"));
            let new = store.save_snapshot("host", path, n, &format, &text, 3);
            ids.push(new.unwrap().unwrap().id);
            // The same again is not stored again.
            let same = store.save_snapshot("host", path, 99, &format, &text, 3);
            assert_eq!(same.unwrap().unwrap_err().taken_at_ms, n);
        }
    }
    let all = store.snapshots("host", "/x.conf", usize::MAX).unwrap();
    let times: Vec<i64> = all.iter().map(|s| s.taken_at_ms).collect();
    assert_eq!(times, [4, 3, 2], "the newest, and first");
    let (format, text) = kept("n = 4\r\n");
    assert_eq!(
        (all[0].id, all[0].format, &all[0].text),
        (ids[8], format, &text)
    );
    assert_eq!(store.snapshots("host", "/x.conf", 1).unwrap(), all[..1]);
    assert!(
        store
            .snapshots("wsl:Ubuntu", "/x.conf", 9)
            .unwrap()
            .is_empty()
    );
    // The clock was ahead before: the time is that of the newest one all the same.
    let (format, text) = kept("later");
    let new = store.save_snapshot("host", "/y.conf", 1, &format, &text, 3);
    let later = new.unwrap().unwrap().id;
    let files = store.snapshot_files().unwrap();
    let files: Vec<_> = files
        .iter()
        .map(|f| (f.path.as_str(), f.count, f.newest, f.newest_ms))
        .collect();
    assert_eq!(files, [("/x.conf", 3, ids[8], 4), ("/y.conf", 3, later, 1)]);
}

/// Deleting overwrites the text in the file, and the log is emptied. With texts of many sizes, since a large
/// one has pages of its own and small ones move between pages.
#[test]
fn the_text_of_deleted_snapshots_is_in_none_of_the_databases_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("steward.db");
    let mut store = Store::open(&path).unwrap();
    for n in 0..60usize {
        let words = format!("gone{n:03}x ").repeat(1 + n * n * 3);
        let (format, text) = kept(&words);
        let file = if n % 3 == 0 { "/stays" } else { "/x.conf" };
        store
            .save_snapshot("host", file, 1, &format, &text, 1000)
            .unwrap()
            .unwrap();
    }
    assert!(holds(&path, "gone001x"));
    assert_eq!(store.delete_snapshots("host", "/x.conf").unwrap(), 40);
    assert!(store.erase().unwrap());
    let bytes = raw(&path);
    for n in 0..60usize {
        let word = format!("gone{n:03}x");
        let there = bytes.windows(word.len()).any(|w| w == word.as_bytes());
        assert_eq!(there, n % 3 == 0, "{word}");
    }
    // The limit deletes like that too.
    let (format, text) = kept("last");
    store
        .save_snapshot("host", "/stays", 2, &format, &text, 1)
        .unwrap()
        .unwrap();
    assert!(store.erase().unwrap());
    assert!(!holds(&path, "gone0"));
}

/// Someone who reads holds the log: steward says so instead of claiming that the text is gone.
#[test]
fn erasing_says_when_another_connection_is_in_the_way() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("steward.db");
    let mut store = Store::open(&path).unwrap();
    let (format, text) = kept("gone001x");
    store
        .save_snapshot("host", "/x.conf", 1, &format, &text, 9)
        .unwrap()
        .unwrap();
    let other = rusqlite::Connection::open(&path).unwrap();
    let count = "SELECT COUNT(*) FROM config_snapshots";
    other.execute_batch("BEGIN").unwrap();
    let n: i64 = other.query_row(count, [], |r| r.get(0)).unwrap();
    assert_eq!(n, 1);
    store.delete_snapshots("host", "/x.conf").unwrap();
    assert!(!store.erase().unwrap());
    other.execute_batch("COMMIT").unwrap();
    assert!(store.erase().unwrap());
    assert!(!holds(&path, "gone001x"));
}

/// Text that a steward with a weaker filter stored: never read as it is, and written again without it.
#[test]
fn an_older_filters_text_is_filtered_on_the_way_out_and_in_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("steward.db");
    let mut store = Store::open(&path).unwrap();
    let (format, text) = kept("a = 1");
    store
        .save_snapshot("host", "/x.conf", 1, &format, &text, 9)
        .unwrap()
        .unwrap();
    let raw = rusqlite::Connection::open(&path).unwrap();
    raw.execute_batch(
        "UPDATE config_snapshots SET text = 'a = 1\npassword = hunter2\n', filter = 0",
    )
    .unwrap();
    drop(raw);
    let seen = store.snapshots("host", "/x.conf", 9).unwrap();
    assert_eq!(seen[0].text.gaps(), [2]);
    assert!(!format!("{seen:?}").contains("hunter2"));
    assert!(holds(&path, "hunter2"), "looking writes nothing");
    assert_eq!(store.filter_snapshots().unwrap(), 1);
    assert!(store.erase().unwrap());
    assert!(!holds(&path, "hunter2"));
    assert_eq!(store.snapshots("host", "/x.conf", 9).unwrap(), seen);
    assert_eq!(store.filter_snapshots().unwrap(), 0);
}

const DAY: i64 = 86_400_000;

fn history_rows(path: &std::path::Path) -> i64 {
    rusqlite::Connection::open(path)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM scan_history", [], |r| r.get(0))
        .unwrap()
}

/// What is kept of a scan is stored with it, and says who made it and on what.
#[test]
fn a_scan_leaves_its_values_in_the_history() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(&dir);
    store.save_machine(&machine()).unwrap();
    let mut env = Environment::wsl("m1", "Ubuntu-26.04");
    env.attributes.insert("lxss_guid".into(), "{1}".into());
    env.attributes.insert("wsl_version".into(), "2".into());
    let scan = report(&env, 3, "1", 42);
    store.save_scan(&scan).unwrap();
    let kept = store.history(&env).unwrap();
    let steward = kept[0].steward.clone().unwrap();
    assert!(steward.starts_with(env!("CARGO_PKG_VERSION")), "{steward}");
    // A debug build does the same work more slowly.
    assert_eq!(steward.ends_with(" (debug)"), cfg!(debug_assertions));
    assert_eq!(
        kept,
        [Sample::of(&scan, Some(&steward), Some(&machine().hardware))]
    );
    assert_eq!((kept[0].at_ms, kept[0].took_ms), (42, 1234));
    assert_eq!(kept[0].installation.as_deref(), Some("{1} 2"));
    assert_eq!(kept[0].parts["packages.dpkg"], Part::Ran(0, Some(3)));
    assert!(store.history(&Environment::host("m1")).unwrap().is_empty());
}

/// A scan's values stay as long as the scan. Then only the last ones of each day do, which are the ones
/// that count, and nothing of another environment is touched.
#[test]
fn the_history_outlives_the_scans_and_keeps_the_last_of_each_day() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(&dir);
    store.save_machine(&machine()).unwrap();
    store.set_retention(2);
    let env = Environment::host("m1");
    let other = Environment::wsl("m1", "Debian");
    for at in [1, 2] {
        store.save_scan(&report(&other, 1, "1", at)).unwrap();
    }
    // Three on the first day, one on the second, a clock that was ahead, and three on the third. The one that was
    // stored last counts, not the one with the latest time.
    let at = [3, 2, 1, DAY, 900 * DAY, 2 * DAY + 2, 2 * DAY + 1, 2 * DAY];
    for at in at {
        store.save_scan(&report(&env, 1, "1", at)).unwrap();
    }
    let times = |store: &Store, env: &Environment| -> Vec<i64> {
        store
            .history(env)
            .unwrap()
            .iter()
            .map(|s| s.at_ms)
            .collect()
    };
    assert_eq!(
        times(&store, &env),
        [1, DAY, 900 * DAY, 2 * DAY + 1, 2 * DAY]
    );
    assert_eq!(store.recent_scans(&env, 9).unwrap().len(), 2);
    assert_eq!(times(&store, &other), [1, 2]);
    // Fewer scans are kept from now on: the next one thins what is there.
    store.set_retention(1);
    store.save_scan(&report(&env, 1, "1", 3 * DAY)).unwrap();
    assert_eq!(times(&store, &env), [1, DAY, 900 * DAY, 2 * DAY, 3 * DAY]);
}

/// Without its values a scan is not stored either: they are one step.
#[test]
fn a_scan_is_stored_with_its_values_or_not_at_all() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("steward.db");
    let mut store = Store::open(&path).unwrap();
    store.save_machine(&machine()).unwrap();
    let env = Environment::host("m1");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER no BEFORE INSERT ON scan_history BEGIN SELECT RAISE(ABORT, 'no'); END",
    )
    .unwrap();
    assert!(store.save_scan(&report(&env, 1, "1", 1)).is_err());
    assert!(store.environments().unwrap().is_empty());
    conn.execute_batch("DROP TRIGGER no").unwrap();
    store.save_scan(&report(&env, 1, "1", 1)).unwrap();
    assert_eq!(store.history(&env).unwrap().len(), 1);
}

/// A row somebody damaged hides only itself.
#[test]
fn a_damaged_row_of_the_history_hides_no_other() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("steward.db");
    let mut store = Store::open(&path).unwrap();
    store.save_machine(&machine()).unwrap();
    let env = Environment::host("m1");
    for i in 0..4 {
        store.save_scan(&report(&env, 1, "1", i * DAY)).unwrap();
    }
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "UPDATE scan_history SET sample = '{' WHERE id = 2;
             UPDATE scan_history SET sample = x'00' WHERE id = 3",
        )
        .unwrap();
    let kept: Vec<i64> = store
        .history(&env)
        .unwrap()
        .iter()
        .map(|s| s.at_ms / DAY)
        .collect();
    assert_eq!(kept, [0, 3]);
}

#[test]
fn the_history_of_an_environment_ends_after_five_years_of_days() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("steward.db");
    let mut store = Store::open(&path).unwrap();
    store.save_machine(&machine()).unwrap();
    store.set_retention(1);
    let env = Environment::host("m1");
    // Made with a clock that was far ahead: it goes first all the same, since it was stored first.
    store.save_scan(&report(&env, 1, "1", 9000 * DAY)).unwrap();
    // The same row again for each of the days after it, without a scan.
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1)
             INSERT INTO scan_history (environment_id, scan_id, started_at, day, sample)
             SELECT environment_id, 0, i * 86400000, i, sample FROM scan_history, n",
            [HISTORY_DAYS as i64 + 9],
        )
        .unwrap();
    let last = HISTORY_DAYS as i64 + 10;
    store.save_scan(&report(&env, 1, "1", last * DAY)).unwrap();
    let kept = store.history(&env).unwrap();
    assert_eq!(kept.len(), HISTORY_DAYS);
    assert_eq!(kept.last().unwrap().at_ms, last * DAY);
    assert_eq!(kept[0].at_ms, (last - HISTORY_DAYS as i64 + 1) * DAY);
}

#[test]
fn two_stewards_storing_at_once_lose_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("steward.db");
    Store::open(&path)
        .unwrap()
        .save_machine(&machine())
        .unwrap();
    let env = Environment::host("m1");
    std::thread::scope(|scope| {
        for start in [0, 100] {
            let (path, env) = (&path, &env);
            scope.spawn(move || {
                let mut store = Store::open(path).unwrap();
                for i in 0..10 {
                    let scan = report(env, 5, "1", (start + i) * DAY);
                    store.save_scan(&scan).unwrap();
                }
            });
        }
    });
    let store = Store::open(&path).unwrap();
    let mut kept: Vec<i64> = store
        .history(&env)
        .unwrap()
        .iter()
        .map(|s| s.at_ms / DAY)
        .collect();
    kept.sort_unstable();
    let expected: Vec<i64> = (0..10).chain(100..110).collect();
    assert_eq!(kept, expected);
}

/// The history is filled once from the scans that are stored. One that is damaged is left out, and a
/// migration that failed half way leaves nothing behind to be counted twice.
#[test]
fn the_history_is_filled_once_from_the_scans_that_can_be_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("steward.db");
    let env = Environment::host("m1");
    {
        let mut store = Store::open(&path).unwrap();
        store.save_machine(&machine()).unwrap();
        for i in 0..8 {
            store.save_scan(&report(&env, 1, "1", i * DAY)).unwrap();
        }
    }
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "DROP TABLE scan_history; PRAGMA user_version = 13;
         UPDATE scans SET capabilities = '[{\"id\":' WHERE id = 1;
         UPDATE scans SET resources = '' WHERE id = 2;
         UPDATE scans SET os = 'x' WHERE id = 3;
         UPDATE scans SET duration_ms = -5 WHERE id = 4;
         UPDATE scans SET started_at = 'yesterday' WHERE id = 5;
         UPDATE scans SET capabilities = x'00ff' WHERE id = 6;
         -- In the way of the first try, after the new table was made.
         CREATE TABLE scan_history_by_environment (x)",
    )
    .unwrap();
    assert!(matches!(Store::open(&path), Err(StoreError::Sqlite(_))));
    let version: i64 = conn
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(version, 13);
    assert!(conn.prepare("SELECT 1 FROM scan_history").is_err());
    conn.execute_batch("DROP TABLE scan_history_by_environment")
        .unwrap();
    for _ in 0..2 {
        let store = Store::open(&path).unwrap();
        let kept = store.history(&env).unwrap();
        let days: Vec<i64> = kept.iter().map(|s| s.at_ms / DAY).collect();
        assert_eq!(days, [6, 7]);
        // Nobody knows which steward made them, or on what.
        assert!(
            kept.iter()
                .all(|s| s.steward.is_none() && s.hardware.is_none())
        );
        assert_eq!(kept[0].took_ms, 1234);
    }
    // The next scan goes on from there.
    let mut store = Store::open(&path).unwrap();
    store.save_scan(&report(&env, 1, "1", 8 * DAY)).unwrap();
    assert_eq!(store.history(&env).unwrap().len(), 3);
}

/// Not a wrong value but a page of the file that the disk lost: a query that meets it ends with an error.
/// `text` marks the page.
fn lose_page(path: &std::path::Path, text: &str) {
    let conn = rusqlite::Connection::open(path).unwrap();
    let size: i64 = conn
        .pragma_query_value(None, "page_size", |r| r.get(0))
        .unwrap();
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .unwrap();
    drop(conn);
    let mut bytes = std::fs::read(path).unwrap();
    let page = bytes
        .chunks_mut(size as usize)
        .find(|p| p.windows(text.len()).any(|w| w == text.as_bytes()))
        .expect("a page with the text");
    page.fill(0);
    std::fs::write(path, bytes).unwrap();
}

/// The page can be one of the table, with a whole scan on it, or one of a long text.
#[test]
fn a_damaged_page_of_one_scan_does_not_keep_the_database_closed() {
    for long in [600, 6000] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("steward.db");
        let env = Environment::host("m1");
        {
            let mut store = Store::open(&path).unwrap();
            store.save_machine(&machine()).unwrap();
            for i in 0..4 {
                store.save_scan(&report(&env, 1, "1", i * DAY)).unwrap();
            }
        }
        let conn = rusqlite::Connection::open(&path).unwrap();
        for id in 1..5 {
            // Each scan fills a page of the table, or many pages besides.
            conn.execute(
                "UPDATE scans SET resources = json_object('disks', json_array(), 'x', ?1) WHERE id = ?2",
                rusqlite::params![format!("mark{id}").repeat(long), id],
            )
            .unwrap();
        }
        conn.execute_batch("DROP TABLE scan_history; VACUUM; PRAGMA user_version = 13")
            .unwrap();
        drop(conn);
        lose_page(&path, &"mark2".repeat(400));

        let mut store = Store::open(&path).unwrap();
        assert!(store.recent_scans(&env, 9).is_err(), "the scan is damaged");
        let days = |store: &Store| -> Vec<i64> {
            let kept = store.history(&env).unwrap();
            kept.iter().map(|s| s.at_ms / DAY).collect()
        };
        assert_eq!(days(&store), [0, 2, 3], "{long}");
        store.save_scan(&report(&env, 1, "1", 4 * DAY)).unwrap();
        assert_eq!(days(&store), [0, 2, 3, 4], "{long}");
    }
}

/// What follows a lost page of the history is not known, so nothing is said as if it were all. A scan is stored
/// all the same.
#[test]
fn a_damaged_page_of_the_history_is_an_error_and_stops_no_scan() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("steward.db");
    let env = Environment::host("m1");
    {
        let mut store = Store::open(&path).unwrap();
        store.save_machine(&machine()).unwrap();
        for i in 0..60 {
            store.save_scan(&report(&env, 1, "1", i * DAY)).unwrap();
        }
    }
    lose_page(
        &path,
        &format!("\"steward\":\"{}", env!("CARGO_PKG_VERSION")),
    );
    let mut store = Store::open(&path).unwrap();
    assert!(matches!(store.history(&env), Err(StoreError::Sqlite(_))));
    store.save_scan(&report(&env, 1, "1", 60 * DAY)).unwrap();
}

/// An older steward goes on storing scans while a newer one upgrades the file: every scan that was there at the end of
/// the upgrade has its values, once and in order. The later ones have none, since the older steward knows no history.
#[test]
fn scans_stored_during_the_upgrade_are_not_lost() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("steward.db");
    let env = Environment::host("m1");
    {
        let mut store = Store::open(&path).unwrap();
        store.save_machine(&machine()).unwrap();
        store.set_retention(1000);
        for i in 0..100 {
            store.save_scan(&report(&env, 1, "1", i * DAY)).unwrap();
        }
    }
    let old = rusqlite::Connection::open(&path).unwrap();
    old.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
    old.execute_batch("DROP TABLE scan_history; PRAGMA user_version = 13")
        .unwrap();
    let store_scan = |old: &rusqlite::Connection| {
        old.execute_batch(
            "INSERT INTO scans (environment_id, started_at, duration_ms, os, resources, capabilities, findings)
             SELECT environment_id, started_at + 86400000, duration_ms, os, resources, capabilities, findings
             FROM scans ORDER BY id DESC LIMIT 1",
        )
        .unwrap();
    };
    let (started, first) = std::sync::mpsc::channel();
    let writer = std::thread::spawn(move || {
        for _ in 0..60 {
            store_scan(&old);
            started.send(()).ok();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    });
    first.recv().unwrap();
    let store = Store::open(&path).unwrap();
    writer.join().unwrap();
    let kept: Vec<i64> = store
        .history(&env)
        .unwrap()
        .iter()
        .map(|s| s.at_ms / DAY)
        .collect();
    assert!(kept.len() > 100, "{} values", kept.len());
    let expected: Vec<i64> = (0..kept.len() as i64).collect();
    assert_eq!(kept, expected);
}
