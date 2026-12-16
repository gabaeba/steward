#![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

use std::time::Instant;

use steward_core::diff::diff;
use steward_core::{
    Capability, CapabilityStatus, Component, ComponentKind, DiskInfo, Environment, Finding,
    Hardware, Machine, OsInfo, Resources, ScanReport, Severity,
};
use steward_store::{RETENTION, Store, StoreError};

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
    }
}

fn open(dir: &tempfile::TempDir) -> Store {
    Store::open(&dir.path().join("nested/steward.db")).unwrap()
}

#[test]
fn fresh_database_is_migrated() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir);
    assert_eq!(store.schema_version().unwrap(), 1);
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
    assert_eq!(store.schema_version().unwrap(), 1);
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
            supported: 1,
        }) => {}
        Err(e) => panic!("unexpected error {e}"),
        Ok(_) => panic!("newer schema must be refused"),
    }
}

#[test]
fn scan_roundtrips_exactly() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(&dir);
    store.save_machine(&machine()).unwrap();
    let env = Environment::wsl("m1", "Ubuntu-26.04");
    let original = report(&env, 5, "2.0", 42);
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

/// Prints timings for a 5,000-component scan; no assertions on time.
/// `cargo test -p steward-store --release -- --ignored --nocapture timing`
#[test]
#[ignore = "timing report, run manually"]
fn timing_5000_component_scan() {
    let dir = tempfile::tempdir().unwrap();
    let t = Instant::now();
    let mut store = open(&dir);
    store.save_machine(&machine()).unwrap();
    let open_ms = t.elapsed().as_secs_f64() * 1000.0;
    let env = Environment::host("m1");
    let first = report(&env, 5000, "1.0", 1);
    let mut second = report(&env, 5000, "1.0", 2);
    for c in second.components.iter_mut().step_by(10) {
        c.version = Some("1.1".into());
    }

    let t = Instant::now();
    store.save_scan(&first).unwrap();
    let insert1 = t.elapsed().as_secs_f64() * 1000.0;
    let t = Instant::now();
    store.save_scan(&second).unwrap();
    let insert2 = t.elapsed().as_secs_f64() * 1000.0;
    let t = Instant::now();
    let scans = store.recent_scans(&env, 2).unwrap();
    let load = t.elapsed().as_secs_f64() * 1000.0;
    let t = Instant::now();
    let d = diff(&scans[1].report, &scans[0].report);
    let diff_ms = t.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(d.changed.len(), 500);
    println!(
        "open+migrate {open_ms:.1} ms; insert 5000 {insert1:.1} ms; insert 5000 (2nd) {insert2:.1} ms; \
         load 2 scans {load:.1} ms; diff {diff_ms:.1} ms ({} changed)",
        d.changed.len()
    );
}
