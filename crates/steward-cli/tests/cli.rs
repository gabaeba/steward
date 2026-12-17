#![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

//! Smoke test against the real host (read-only): two scans, then every read command as JSON.
//! Every run uses a database and a settings file in a temporary directory.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

/// steward with `db` and `config.json` next to it.
fn command(db: &Path, args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_steward"));
    c.arg("--db")
        .arg(db)
        .arg("--config")
        .arg(config(db))
        .args(args)
        .env_remove("STEWARD_DB")
        .env_remove("STEWARD_CONFIG");
    c
}

fn steward(db: &Path, args: &[&str]) -> (bool, String, String) {
    let out = command(db, args).output().expect("run steward");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn config(db: &Path) -> PathBuf {
    db.with_file_name("config.json")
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
    expect_and_unexpect(&db);
    assert!(json(&db, &["capabilities", "--json"])["capabilities"].is_array());

    // A dry run contacts nothing. The real check is never run by a test.
    let dry = json(&db, &["check", "--dry-run", "--json"]);
    assert_eq!(dry["dry_run"], true);
    assert_eq!(dry["environments"][0]["environment"], local.as_str());
    assert!(dry["hosts"].is_array() && dry["not_asked"].is_array());
    // Without a terminal nothing is sent unless --yes says so. An empty certificate file makes
    // the HTTPS client fail before any connection, should that ever break.
    let hosts = dry["hosts"].as_array().unwrap();
    if hosts.iter().any(|h| h["contacted"] == true) {
        let no_certs = dir.path().join("no-certificates.pem");
        std::fs::write(&no_certs, "").unwrap();
        for (args, why) in [
            (&["check"][..], "--yes"),
            (&["check", "--json"], "--yes"),
            (&["check", "--yes"], "no trusted root certificates"),
        ] {
            let out = command(&db, args)
                .env("SSL_CERT_FILE", &no_certs)
                .env_remove("SSL_CERT_DIR")
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                !out.status.success() && stderr.contains(why),
                "{args:?}: {stderr}"
            );
        }
    }

    // Nothing was asked yet, so nothing can be called safe.
    let updates = json(&db, &["updates", "--json"]);
    assert_eq!(updates["environments"][0]["environment"], local.as_str());
    assert_eq!(updates["environments"][0]["labels"]["safe_to_update"], 0);
    let (ok, text, _) = steward(&db, &["updates"]);
    assert!(ok && text.contains("run `steward check` first"), "{text}");
    if let Some(i) = updates["items"].as_array().unwrap().first() {
        assert_eq!(i["failed"], Value::Array(Vec::new()), "{i}");
        let key = i["key"].as_str().unwrap();
        let why = json(&db, &["explain", key, "--json"]);
        assert_eq!(why["items"][0]["key"], key);
        assert!(steward(&db, &["explain", key]).1.contains("[scan]"));
    }
    let (ok, _, stderr) = steward(&db, &["explain", "no such component"]);
    assert!(!ok && stderr.contains("no such component"), "{stderr}");

    let path = json(&db, &["data", "path", "--json"]);
    assert_eq!(path["exists"], true);

    let export = json(&db, &["data", "export"]);
    assert_eq!(export["schema_version"], 8);
    assert_eq!(export["evidence"], Value::Array(Vec::new()));
    assert_eq!(export["failed_attempts"], Value::Array(Vec::new()));
    let own_export = export["environments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["selector"] == local.as_str())
        .unwrap();
    assert_eq!(own_export["scans"].as_array().unwrap().len(), 2);
    let file = dir.path().join("export.json");
    let written = json(
        &db,
        &[
            "data",
            "export",
            "--json",
            "--output",
            file.to_str().unwrap(),
        ],
    );
    assert_eq!(
        written["environments"],
        export["environments"].as_array().unwrap().len()
    );
    let from_file: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(from_file["environments"], export["environments"]);
    let (ok, _, stderr) = steward(&db, &["data", "export", "--output", file.to_str().unwrap()]);
    assert!(
        !ok && stderr.contains("--force"),
        "never overwrites: {stderr}"
    );
    json(
        &db,
        &[
            "data",
            "export",
            "--json",
            "--force",
            "--output",
            file.to_str().unwrap(),
        ],
    );

    let (ok, _, stderr) = steward(&db, &["data", "delete"]);
    assert!(!ok && stderr.contains("--yes"));
    assert!(db.exists(), "nothing deleted without --yes");
    let deleted = json(&db, &["data", "delete", "--yes", "--json"]);
    assert!(!deleted["deleted"].as_array().unwrap().is_empty());
    assert!(!db.exists());
}

/// Marks a finding of the real scan as expected and removes the mark again. The host may
/// have no finding; the matching rules are covered in steward-store and steward-app.
fn expect_and_unexpect(db: &Path) {
    let health = json(db, &["health", "--json"]);
    assert!(health["findings"].is_array());
    assert_eq!(health["expected"], serde_json::json!([]));
    let (ok, _, stderr) = steward(db, &["health", "--expect", "no.such.finding"]);
    assert!(!ok && stderr.contains("no.such.finding"), "{stderr}");
    let (ok, _, stderr) = steward(db, &["health", "--unexpect", "no.such.finding"]);
    assert!(!ok && stderr.contains("not marked"), "{stderr}");

    let Some(first) = health["findings"].as_array().unwrap().first() else {
        return;
    };
    let id = first["id"].as_str().unwrap();
    let marked = json(db, &["health", "--json", "--expect", id]);
    assert!(
        marked["findings"]
            .as_array()
            .unwrap()
            .iter()
            .all(|f| f["id"] != id)
    );
    assert_eq!(marked["expected"][0]["id"], id);
    let (ok, text, _) = steward(db, &["health"]);
    assert!(
        ok && text.contains("expected (marked): ") && text.contains(id),
        "{text}"
    );
    let export = json(db, &["data", "export"]);
    assert!(export["environments"].as_array().unwrap().iter().any(|e| {
        e["expected_findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["finding_id"] == id)
    }));
    let unmarked = json(db, &["health", "--json", "--unexpect", id]);
    assert_eq!(unmarked["findings"], health["findings"]);
    assert_eq!(unmarked["expected"], serde_json::json!([]));
}

#[test]
fn config_path_and_show() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("steward.db");
    let file = config(&db);

    let path = json(&db, &["config", "path", "--json"]);
    assert_eq!(path["config"], file.to_str().unwrap());
    assert_eq!(path["exists"], false);
    let (ok, text, _) = steward(&db, &["config", "path"]);
    assert!(ok && text.contains("defaults apply"), "{text}");
    let defaults = json(&db, &["config", "show"]);
    assert_eq!(defaults["history"]["scans_per_environment"], 50);
    assert_eq!(defaults["wsl"]["scan"], "none");
    assert_eq!(defaults["wsl"]["stopped"], "skip");
    assert_eq!(defaults["open_on"], "all");

    std::fs::write(&file, r#"{"theme": "dark", "wsl": {"stopped": "ask"}}"#).unwrap();
    assert_eq!(json(&db, &["config", "path", "--json"])["exists"], true);
    let shown = json(&db, &["config", "show"]);
    assert_eq!(shown["theme"], "dark");
    assert_eq!(shown["wsl"]["stopped"], "ask");
    assert_eq!(shown["history"]["scans_per_environment"], 50);

    std::fs::write(&file, r#"{"history": {"scans_per_environment": 1}}"#).unwrap();
    for args in [&["config", "show"][..], &["scan"]] {
        let (ok, _, stderr) = steward(&db, args);
        assert!(
            !ok && stderr.contains(file.to_str().unwrap())
                && stderr.contains("history.scans_per_environment"),
            "{args:?}: {stderr}"
        );
    }
    assert!(
        !db.exists(),
        "an invalid settings file stops the scan before it starts"
    );
    assert!(
        steward(&db, &["config", "path"]).0,
        "path works with an invalid file"
    );
}

#[test]
fn unknown_environment_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("steward.db");
    json(&db, &["scan", "--json"]);
    let (ok, _, stderr) = steward(&db, &["inventory", "--env", "wsl:does-not-exist"]);
    assert!(!ok && stderr.contains("unknown environment"), "{stderr}");
}
