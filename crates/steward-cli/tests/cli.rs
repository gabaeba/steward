#![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

//! Smoke test against the real host (read-only): two scans, then every read command as JSON.

use std::path::Path;
use std::process::Command;

use serde_json::Value;

fn steward(db: &Path, args: &[&str]) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_steward"))
        .arg("--db")
        .arg(db)
        .args(args)
        .env_remove("STEWARD_DB")
        .output()
        .expect("run steward");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn json(db: &Path, args: &[&str]) -> Value {
    let (ok, stdout, stderr) = steward(db, args);
    assert!(ok, "steward {args:?} failed: {stderr}");
    serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("steward {args:?} printed invalid JSON ({e}): {stdout}"))
}

#[test]
fn scan_twice_then_read_everything_as_json() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("steward.db");

    let (ok, _, stderr) = steward(&db, &["health"]);
    assert!(
        !ok && stderr.contains("steward scan"),
        "reading before scanning explains what to do: {stderr}"
    );

    let first = json(&db, &["scan", "--json"]);
    // Inside WSL steward's own environment is the distro, and read commands default to it.
    let local = steward_discovery::local_selector();
    let host = &first["scans"][0];
    assert_eq!(host["environment"], local.as_str());
    assert!(
        host["changes"].is_null(),
        "first scan has nothing to compare"
    );
    let caps = host["capabilities"].as_array().unwrap();
    for id in ["identity", "resources", "os", "tools"] {
        let cap = caps
            .iter()
            .find(|c| c["id"] == id)
            .unwrap_or_else(|| panic!("missing capability {id}"));
        assert_eq!(cap["status"], "available", "{cap}");
    }
    assert!(host["os"]["name"].as_str().is_some_and(|n| !n.is_empty()));

    let second = json(&db, &["scan", "--json"]);
    assert!(second["scans"][0]["changes"].is_object());

    let changes = json(&db, &["changes", "--json"]);
    assert!(changes["changes"]["added"].is_array());
    assert!(changes["previous_scan"]["id"].as_i64() < changes["current_scan"]["id"].as_i64());

    let envs = json(&db, &["environments", "--json"]);
    let own = envs["environments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["selector"] == local.as_str())
        .unwrap();
    // Only a distro scanned from the Windows host has a virtual disk size.
    assert!(own["disk"].is_null(), "{own}");
    let inv = json(&db, &["inventory", "--json", "--kind", "tool"]);
    assert!(
        inv["components"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["kind"] == "tool")
    );
    assert!(json(&db, &["health", "--json"])["findings"].is_array());
    assert!(json(&db, &["capabilities", "--json"])["capabilities"].is_array());

    let path = json(&db, &["data", "path", "--json"]);
    assert_eq!(path["exists"], true);

    let (ok, _, stderr) = steward(&db, &["data", "delete"]);
    assert!(!ok && stderr.contains("--yes"));
    assert!(db.exists(), "nothing deleted without --yes");
    let deleted = json(&db, &["data", "delete", "--yes", "--json"]);
    assert!(!deleted["deleted"].as_array().unwrap().is_empty());
    assert!(!db.exists());
}

#[test]
fn unknown_environment_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("steward.db");
    json(&db, &["scan", "--json"]);
    let (ok, _, stderr) = steward(&db, &["inventory", "--env", "wsl:does-not-exist"]);
    assert!(!ok && stderr.contains("unknown environment"), "{stderr}");
}
