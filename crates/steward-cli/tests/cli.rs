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

    // `steward update` says where it goes, and fails before any connection without the
    // certificates to make one.
    let (ok, help, _) = steward(&db, &["update", "--help"]);
    assert!(
        ok && help.contains("github.com") && help.contains("release-assets.githubusercontent.com")
    );
    let no_certs = dir.path().join("no-certificates.pem");
    std::fs::write(&no_certs, "").unwrap();
    for args in [&["update"][..], &["update", "--json"]] {
        let out = command(&db, args)
            .env("SSL_CERT_FILE", &no_certs)
            .env_remove("SSL_CERT_DIR")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && stderr.contains("no trusted root certificates"),
            "{args:?}: {stderr}"
        );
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

    // The plan comes from the same labels. Without a policy file nothing is prepared, and
    // nothing is run.
    let plan = json(&db, &["plan", "--json"]);
    assert_eq!(plan["environments"][0]["environment"], local.as_str());
    assert_eq!(plan["policies"]["exists"], false);
    assert_eq!(plan["counts"]["prepared_for_approval"], 0);
    if let Some(a) = plan["actions"].as_array().unwrap().first() {
        let id = a["id"].as_str().unwrap();
        assert_eq!(json(&db, &["plan", id, "--json"])["action"], *a);
        let (ok, text, _) = steward(&db, &["plan", id]);
        assert!(ok && text.contains("Rollback:"), "{text}");
    }
    let (ok, _, stderr) = steward(&db, &["plan", "000000000000"]);
    assert!(
        !ok && stderr.contains("no action \"000000000000\""),
        "{stderr}"
    );
    // An invalid policy file stops the plan and names the file; the labels still work.
    let policies = dir.path().join("policies.json");
    std::fs::write(&policies, r#"{"rules": [{"level": 3}]}"#).unwrap();
    let (ok, _, stderr) = steward(&db, &["plan"]);
    assert!(
        !ok && stderr.contains(policies.to_str().unwrap()) && stderr.contains("Level 3"),
        "{stderr}"
    );
    assert!(steward(&db, &["updates"]).0);
    std::fs::remove_file(&policies).unwrap();

    let path = json(&db, &["data", "path", "--json"]);
    assert_eq!(path["exists"], true);

    let export = json(&db, &["data", "export"]);
    assert_eq!(export["schema_version"], 17);
    assert_eq!(export["actions"], Value::Array(Vec::new()));
    assert_eq!(
        json(&db, &["history", "--json"])["actions"],
        Value::Array(Vec::new())
    );
    let (ok, text, _) = steward(&db, &["history"]);
    assert!(ok && text.contains("No action recorded yet."), "{text}");
    assert_eq!(export["evidence"], Value::Array(Vec::new()));
    assert_eq!(export["failed_attempts"], Value::Array(Vec::new()));
    let own_export = export["environments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["selector"] == local.as_str())
        .unwrap();
    // What `health --repo` needs of every platform's scan.
    let search = &own_export["scans"][0]["tool_search"];
    assert!(!search["on_path"].as_array().unwrap().is_empty());
    assert!(search["no_answer"].is_array());
    assert_eq!(own_export["scans"].as_array().unwrap().len(), 2);
    // Both scans left their values, which say who made them.
    let kept = own_export["history"].as_array().unwrap();
    assert_eq!(kept.len(), 2);
    for (k, s) in kept
        .iter()
        .zip(own_export["scans"].as_array().unwrap().iter().rev())
    {
        assert_eq!(
            (&k["started_at"], &k["took_ms"]),
            (&s["started_at"], &s["duration_ms"])
        );
        assert!(
            k["steward"]
                .as_str()
                .unwrap()
                .starts_with(env!("CARGO_PKG_VERSION"))
        );
        let tools = &k["parts"]["tools"];
        assert!(tools[0].is_u64() || tools == "timed_out", "{k}");
    }
    let over_time = json(&db, &["performance", "--json"]);
    assert_eq!(over_time["environment"], local.as_str());
    let scan = &over_time["values"][0];
    // On a very busy computer a part runs into its time limit, and then the whole scan has no value.
    let mut parts = kept[1]["parts"].as_object().unwrap().values();
    if parts.any(|p| p == "timed_out") {
        assert!(scan["id"] != "scan" || scan["newest"].is_null(), "{scan}");
    } else {
        assert_eq!(scan["id"], "scan");
        assert_eq!(
            scan["newest"], kept[1]["took_ms"],
            "the day's last scan counts"
        );
        assert!(
            ["one_measurement", "not_enough_values"].contains(&scan["label"].as_str().unwrap()),
            "two scans are no comparison: {scan}"
        );
    }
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
    assert!(
        !ok && stderr.contains("--yes") && stderr.contains("the history of maintenance actions"),
        "{stderr}"
    );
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
fn policy_path_and_show() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("steward.db");
    let file = dir.path().join("policies.json");

    let path = json(&db, &["policy", "path", "--json"]);
    assert_eq!(path["policies"], file.to_str().unwrap());
    assert_eq!(path["exists"], false);
    let (ok, text, _) = steward(&db, &["policy", "path"]);
    assert!(ok && text.contains("Level 1"), "{text}");
    let shown = json(&db, &["policy", "show", "--json"]);
    assert_eq!(shown["rules"], Value::Array(Vec::new()));
    assert_eq!(shown["default_level"], 1);
    let (ok, _, stderr) = steward(&db, &["plan"]);
    assert!(
        !ok && stderr.contains("steward scan"),
        "no database: {stderr}"
    );

    std::fs::write(
        &file,
        r#"{"rules": [{"manager": "npm", "level": 2},
                      {"environment": "wsl:work", "manager": "npm", "block": "frozen"}]}"#,
    )
    .unwrap();
    let shown = json(&db, &["policy", "show", "--json"]);
    assert_eq!(shown["exists"], true);
    assert_eq!(shown["rules"][0]["rule"], 2, "the more specific rule first");
    assert_eq!(shown["rules"][0]["specificity"], "environment + manager");
    assert_eq!(shown["rules"][1]["level"], 2);
    let (ok, text, _) = steward(&db, &["policy", "show"]);
    assert!(
        ok && text.contains(
            "rule 2 (environment + manager): environment wsl:work, manager npm: blocked (frozen)"
        ),
        "{text}"
    );

    std::fs::write(&file, r#"{"rules": [{"manager": "brew", "level": 1}]}"#).unwrap();
    let (ok, _, stderr) = steward(&db, &["policy", "show"]);
    assert!(
        !ok && stderr.contains(file.to_str().unwrap()) && stderr.contains("unknown manager"),
        "{stderr}"
    );
    assert!(
        steward(&db, &["policy", "path"]).0,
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

/// Real scans, the database they fill and `updates`, each within its budget on the development PC
/// (docs/TESTING.md, "Performance budgets"). Offline, and never starts a distro.
/// STEWARD_TEST_WSL_DISTRO names a running distro. STEWARD_TEST_DATABASE may name a database a
/// check filled: `updates` then judges a copy of it, with its answers, instead of the new scans.
#[cfg(windows)]
#[test]
#[ignore = "timing of real scans, run by hand with --release"]
fn budgets_of_real_scans_and_updates() {
    use std::time::Instant;
    if cfg!(debug_assertions) {
        panic!("the budgets are for a release build: add --release");
    }
    let distro = std::env::var("STEWARD_TEST_WSL_DISTRO")
        .expect("set STEWARD_TEST_WSL_DISTRO to a running distro name");
    let wsl = format!("wsl:{distro}");
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("steward.db");
    let median_ms = |runs: usize, db: &Path, args: &[&str]| {
        let mut ms: Vec<u128> = (0..runs)
            .map(|_| {
                let t = Instant::now();
                let (ok, _, stderr) = steward(db, args);
                assert!(ok, "steward {args:?} failed: {stderr}");
                t.elapsed().as_millis()
            })
            .collect();
        ms.sort_unstable();
        println!("steward {}: {ms:?} ms", args.join(" "));
        ms[runs / 2]
    };
    let size = || std::fs::metadata(&db).unwrap().len();

    let scan = ["scan", "--json", "--wsl", distro.as_str()];
    let first = json(&db, &scan);
    let scanned: Vec<&str> = first["scans"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["environment"].as_str())
        .collect();
    assert_eq!(scanned, ["host", wsl.as_str()], "is {distro} running?");
    let one = size();
    let scan_ms = median_ms(5, &db, &scan);
    // A scan adds the same again each time, and 50 are kept (checked against 50 real scans).
    let full = one + (size() - one) / 5 * 49;
    println!("database with 50 scans of each: {full} bytes, from {one} after one");

    let judged = dir.path().join("judged.db");
    let from = std::env::var_os("STEWARD_TEST_DATABASE").map_or(db.clone(), PathBuf::from);
    std::fs::copy(&from, &judged).unwrap();
    let updates = ["updates", "--env", "host", "--env", wsl.as_str()];
    let updates_ms = median_ms(21, &judged, &updates);

    assert!(scan_ms <= 18_000, "a scan took {scan_ms} ms");
    assert!(full <= 12_000_000, "50 scans of each take {full} bytes");
    assert!(updates_ms <= 100, "updates took {updates_ms} ms");
}

/// npm by a path that does not exist: nothing a test prepares can ever run.
#[cfg(windows)]
const NO_NPM: &str = r"C:\steward-test-no-such-dir\npm.cmd";
#[cfg(unix)]
const NO_NPM: &str = "/steward-test-no-such-dir/npm";
const NOTHING: &str = "steward-test-nothing";

/// A database whose environment (the one steward runs in) has one npm package at `installed`, and
/// a registry answer from now listing `releases` (version, published; the latest first). The
/// package and the npm are made up.
fn seed(db: &Path, installed: &str, releases: &[(&str, i64)]) -> steward_store::Store {
    use steward_core::evidence::{Evidence, EvidenceKind, Facts, Release, Releases, Subject};
    use steward_core::{Component, ComponentKind, Environment, Hardware, Machine, ScanReport};
    use steward_store::Store;

    let now = steward_core::text::now_ms();
    let mut store = Store::open(db).unwrap();
    store
        .save_machine(&Machine {
            id: "steward-test-machine".into(),
            identity_stable: true,
            hostname: Some("test-box".into()),
            hardware: Hardware::default(),
        })
        .unwrap();
    let local = steward_discovery::local_selector();
    let environment = match local.strip_prefix("wsl:") {
        Some(distro) => Environment::wsl("steward-test-machine", distro),
        None => Environment::host("steward-test-machine"),
    };
    let key = format!("npm:{NO_NPM}:{NOTHING}");
    store
        .save_scan(&ScanReport {
            environment,
            started_at_ms: now,
            duration_ms: 1,
            os: None,
            resources: Default::default(),
            capabilities: Vec::new(),
            components: vec![Component {
                key: key.clone(),
                kind: ComponentKind::Package,
                name: NOTHING.into(),
                version: Some(installed.into()),
                source: "packages.npm".into(),
                install_hint: None,
                location: Some(NO_NPM.into()),
                canonical: None,
                publisher: None,
                ecosystem: Some("npm".into()),
                package_id: Some(NOTHING.into()),
                package_version: None,
                scheme: Some(steward_core::version::Scheme::Semver),
                candidate: None,
            }],
            findings: Vec::new(),
            tool_search: None,
        })
        .unwrap();
    let latest = releases.first().map(|(v, _)| v.to_string());
    let releases = releases
        .iter()
        .map(|(v, published)| Release {
            version: v.to_string(),
            published_ms: Some(*published),
            withdrawn: None,
            runtime: None,
        })
        .collect();
    store
        .save_evidence(&[Evidence {
            id: 0,
            source: "npm".into(),
            kind: EvidenceKind::ObservedFact,
            url: format!("https://registry.npmjs.org/{NOTHING}"),
            subject: Subject::new("npm", NOTHING, ""),
            facts: Facts::Releases(Releases {
                latest,
                releases,
                older_left_out: false,
                repository: None,
                tags: Vec::new(),
                runtime_read: true,
            }),
            text: None,
            http_status: 200,
            content_sha256: String::new(),
            etag: None,
            last_modified: None,
            retrieved_at_ms: now,
            expires_at_ms: now + 3_600_000,
        }])
        .unwrap();
    store
}

/// [`seed`] at 2.0.0 with 1.0.0 still offered, and a verified update from 1.0.0 to 2.0.0 in the
/// action history: what a reinstall comes from.
fn verified_update(db: &Path) {
    use steward_store::{ActionEvent, ActionState};

    let now = steward_core::text::now_ms();
    let local = steward_discovery::local_selector();
    let key = format!("npm:{NO_NPM}:{NOTHING}");
    seed(db, "2.0.0", &[("2.0.0", now), ("1.0.0", now)])
        .record_action(&ActionEvent {
            id: 0,
            action_id: "0123456789ab".into(),
            state: ActionState::Verified,
            at_ms: now,
            machine: "test-box".into(),
            environment: local,
            key,
            manager: "npm".into(),
            package: NOTHING.into(),
            installed: "1.0.0".into(),
            target: "2.0.0".into(),
            argv: vec![
                NO_NPM.into(),
                "install".into(),
                "--global".into(),
                format!("{NOTHING}@2.0.0"),
            ],
            exit_code: Some(0),
            duration_ms: Some(1000),
            detail: None,
        })
        .unwrap();
}

/// `steward apply` resolves the id, says why it will not run what is not prepared, shows
/// everything before it asks, and runs nothing without a yes. No test ever passes --yes.
#[test]
fn apply_runs_nothing_without_a_yes() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("steward.db");
    verified_update(&db);
    let local = steward_discovery::local_selector();
    let history = || json(&db, &["history", "--json"])["actions"].clone();
    let before = history();
    assert_eq!(before.as_array().unwrap().len(), 1);

    let (ok, _, stderr) = steward(&db, &["apply", "000000000000"]);
    assert!(
        !ok && stderr.contains(&format!(
            "no action 000000000000 in the plan for {local}; it changes with every scan"
        )),
        "{stderr}"
    );

    // Without a policy the reinstall is only recommended.
    let plan = json(&db, &["plan", "--json"]);
    let reinstall = &plan["reinstalls"][0];
    let id = reinstall["id"].as_str().unwrap();
    assert_eq!(reinstall["of"], "0123456789ab");
    assert_eq!(reinstall["status"], "recommended");
    let (ok, text, _) = steward(&db, &["plan", id]);
    assert!(
        ok && text.contains("steward does not run it as things stand")
            && !text.contains("steward runs it after your yes"),
        "worded by its status: {text}"
    );
    let (ok, _, stderr) = steward(&db, &["apply", id]);
    assert!(
        !ok && stderr.contains(&format!(
            "action {id} is recommended: the policy gives Level 1; run it yourself"
        )),
        "{stderr}"
    );

    // Level 2 for the made-up package only: prepared, shown, and refused without a yes.
    std::fs::write(
        dir.path().join("policies.json"),
        format!(r#"{{"rules": [{{"manager": "npm", "package": "{NOTHING}", "level": 2}}]}}"#),
    )
    .unwrap();
    let plan = json(&db, &["plan", "--json"]);
    assert_eq!(plan["reinstalls"][0]["status"], "prepared_for_approval");
    let (ok, stdout, stderr) = steward(&db, &["apply", id]);
    assert!(
        !ok && stderr.contains("nothing was run: there is no terminal to ask on; pass --yes"),
        "{stderr}"
    );
    assert!(
        stdout.contains(&format!("Reinstall {id}:"))
            && stdout.contains("steward runs it after your yes")
            && stdout.contains("Audit history:"),
        "the disclosure comes first: {stdout}"
    );
    let (ok, stdout, stderr) = steward(&db, &["apply", id, "--json"]);
    assert!(
        !ok && stderr.contains("nothing was run: --json never asks"),
        "{stderr}"
    );
    assert!(stdout.is_empty() && stderr.contains(&format!("Reinstall {id}:")));
    assert_eq!(history(), before, "nothing recorded");

    let (ok, text, _) = steward(&db, &["history"]);
    assert!(
        ok && text.contains("0123456789ab  verified") && text.contains("1.0.0 → 2.0.0"),
        "{text}"
    );
    let export = json(&db, &["data", "export"]);
    assert_eq!(export["schema_version"], 17);
    assert_eq!(export["actions"], before);
}

/// [`seed`] at 1.0.0 with 1.1.0 published 30 days ago and OSV.dev listing no advisory for
/// either: Safe to update, a minor jump. With `policies.json` at Level 2 for the package it is
/// prepared for approval.
fn labelled_update(db: &Path) {
    use steward_core::evidence::{Evidence, EvidenceKind, Facts, Subject};

    let now = steward_core::text::now_ms();
    let day = 86_400_000;
    let mut store = seed(
        db,
        "1.0.0",
        &[("1.1.0", now - 30 * day), ("1.0.0", now - 60 * day)],
    );
    let osv = |version: &str| Evidence {
        id: 0,
        source: "osv".into(),
        kind: EvidenceKind::ObservedFact,
        url: steward_online::parse::OSV_BATCH.into(),
        subject: Subject::new("npm", NOTHING, version),
        facts: Facts::Advisories { ids: Vec::new() },
        text: None,
        http_status: 200,
        content_sha256: String::new(),
        etag: None,
        last_modified: None,
        retrieved_at_ms: now,
        expires_at_ms: now + 3_600_000,
    };
    store.save_evidence(&[osv("1.0.0"), osv("1.1.0")]).unwrap();
    std::fs::write(
        db.with_file_name("policies.json"),
        format!(r#"{{"rules": [{{"manager": "npm", "package": "{NOTHING}", "level": 2}}]}}"#),
    )
    .unwrap();
}

/// `steward authorization` writes only after a yes, the plan names what an authorization
/// covers, and `steward maintain` lists it and runs nothing without a yes. Every file is in a
/// temporary directory; no test passes --yes to `steward maintain`.
#[test]
fn an_authorization_is_shown_everywhere_and_maintain_runs_nothing_without_a_yes() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("steward.db");
    let file = dir.path().join("authorizations.json");
    labelled_update(&db);
    let history = || json(&db, &["history", "--json"])["actions"].clone();
    assert_eq!(history(), Value::Array(Vec::new()));

    let path = json(&db, &["authorization", "path", "--json"]);
    assert_eq!(path["authorizations"], file.to_str().unwrap());
    assert_eq!(path["exists"], false);
    let plan = json(&db, &["plan", "--json"]);
    let action = plan["actions"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(plan["actions"][0]["status"], "prepared_for_approval");
    assert_eq!(plan["actions"][0]["authorization"], Value::Null);
    assert_eq!(plan["authorizations"]["exists"], false);

    // Shown, then refused without a terminal or with --json; nothing written.
    let add = [
        "authorization",
        "add",
        "--manager",
        "npm",
        "--package",
        NOTHING,
    ];
    let (ok, stdout, stderr) = steward(&db, &add);
    assert!(
        !ok && stderr.contains("nothing was written: there is no terminal to ask on; pass --yes"),
        "{stderr}"
    );
    assert!(
        stdout.starts_with("Authorization ")
            && stdout.contains("  Grants: `steward maintain` runs"),
        "what it grants comes first: {stdout}"
    );
    let (ok, stdout, stderr) = steward(&db, &[&add[..], &["--json"]].concat());
    assert!(
        !ok && stderr.contains("nothing was written: --json never asks"),
        "{stderr}"
    );
    assert!(stdout.is_empty());
    assert!(!file.exists());

    let added = json(
        &db,
        &[&add[..], &["--yes", "--json", "--days", "7"]].concat(),
    );
    let entry = &added["added"][0];
    let id = entry["id"].as_str().unwrap().to_string();
    assert_eq!(entry["labels"], serde_json::json!(["safe_to_update"]));
    assert_eq!(entry["state"], "active");
    assert_eq!(entry["actions"][0]["id"], action.as_str());
    assert_eq!(entry["actions"][0]["covered"], true);
    let shown = json(&db, &["authorization", "show", "--json"]);
    assert_eq!(shown["entries"][0]["id"], id.as_str());
    assert_eq!(shown["entries"][0]["actions"][0]["covered"], true);

    // The plan names it: the list, the disclosure and the JSON.
    let (ok, text, _) = steward(&db, &["plan"]);
    assert!(
        ok && text.contains(&format!("{action}  "))
            && text.contains(&format!("authorized by {id}")),
        "{text}"
    );
    let (ok, text, _) = steward(&db, &["plan", &action]);
    assert!(
        ok && text.contains(&format!("  Authorized: {id} (")),
        "{text}"
    );
    assert_eq!(
        json(&db, &["plan", "--json"])["actions"][0]["authorization"]["id"],
        id.as_str()
    );

    // maintain lists it with its command and authorization; --dry-run adds every disclosure.
    let (ok, text, _) = steward(&db, &["maintain", "--dry-run"]);
    assert!(
        ok && text.contains("To run, in this order (1):")
            && text.contains(&format!("authorized by {id} ("))
            && text.contains(&format!("Action {action}:"))
            && text.contains(&format!(
                "{action} {local} npm {NOTHING} 1.0.0 → 1.1.0: covered",
                local = steward_discovery::local_selector()
            ))
            && text.ends_with("Dry run: steward ran nothing and wrote nothing.\n"),
        "{text}"
    );
    let (ok, stdout, stderr) = steward(&db, &["maintain"]);
    assert!(
        !ok && stderr.contains(
            "nothing was run: there is no terminal to ask on; pass --yes to run this action"
        ),
        "{stderr}"
    );
    assert!(
        stdout.contains(&format!("  {action}  ")),
        "listed before the refusal: {stdout}"
    );
    let (ok, stdout, stderr) = steward(&db, &["maintain", "--json"]);
    assert!(
        !ok && stderr.contains("nothing was run: --json never asks"),
        "{stderr}"
    );
    assert!(stdout.is_empty());
    assert_eq!(history(), Value::Array(Vec::new()), "nothing recorded");

    // Deleting the data keeps the file, and says so.
    let (ok, _, stderr) = steward(&db, &["data", "delete"]);
    assert!(
        !ok && stderr.contains(&format!("{} stays", file.display())),
        "{stderr}"
    );

    // Revoked: nothing is authorized, so maintain has nothing to run and asks nothing.
    let revoked = json(&db, &["authorization", "revoke", &id, "--json"]);
    assert_eq!(revoked["revoked"]["id"], id.as_str());
    assert_eq!(
        json(&db, &["plan", "--json"])["actions"][0]["authorization"],
        Value::Null
    );
    let (ok, text, _) = steward(&db, &["maintain"]);
    assert!(ok && text.contains("Nothing to run"), "{text}");
    let (ok, _, stderr) = steward(&db, &["authorization", "revoke", &id]);
    assert!(
        !ok && stderr.contains(&format!("no authorization {id}")),
        "{stderr}"
    );

    // An invalid file stops the plan and names the file; add never rewrites it.
    let broken = r#"{"authorizations": [{"id": "x"}]}"#;
    std::fs::write(&file, broken).unwrap();
    for args in [&["plan"][..], &["maintain"], &["authorization", "show"]] {
        let (ok, _, stderr) = steward(&db, args);
        assert!(
            !ok && stderr.contains(file.to_str().unwrap()),
            "{args:?}: {stderr}"
        );
    }
    assert!(!steward(&db, &[&add[..], &["--yes"]].concat()).0);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), broken);
    let (ok, stdout, _) = steward(&db, &["data", "delete", "--yes"]);
    assert!(
        ok && stdout.contains(&format!("{} stays", file.display())),
        "{stdout}"
    );
    assert!(file.exists());
}

/// Every file below `dir` with its content and the time it was changed.
fn tree(dir: &Path) -> Vec<(PathBuf, Vec<u8>, std::time::SystemTime)> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap() {
        let path = e.unwrap().path();
        if path.is_dir() {
            out.extend(tree(&path));
        } else {
            let changed = std::fs::metadata(&path).unwrap().modified().unwrap();
            out.push((path.clone(), std::fs::read(&path).unwrap(), changed));
        }
    }
    out.sort();
    out
}

/// `steward health --repo` with the real binary: a made-up repository against a made-up scan of the
/// environment steward runs in.
#[test]
fn a_repository_is_compared_with_the_scan_of_its_environment() {
    use steward_core::{
        Capability, CapabilityStatus, Component, ComponentKind, Environment, Machine, ScanReport,
        ToolSearch,
    };
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("steward.db");
    let repo = dir.path().join("app");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::write(repo.join(".nvmrc"), "20\n").unwrap();
    let manifest =
        r#"{"engines": {"node": ">=18"}, "packageManager": "pnpm@9.1.0+sha512.hunter2"}"#;
    std::fs::write(repo.join("package.json"), manifest).unwrap();
    let crates = ["1.0.9", "2.0.1"].map(|v| {
        format!(
            "[[package]]\nname = \"syn\"\nversion = \"{v}\"\n\
             source = \"registry+https://github.com/rust-lang/crates.io-index\"\n"
        )
    });
    std::fs::write(
        repo.join("Cargo.lock"),
        format!("version = 4\n{}", crates.concat()),
    )
    .unwrap();
    let before = tree(&repo);
    assert!(steward(&db, &["repo", "add", repo.to_str().unwrap(), "--personal"]).0);
    let health = ["health", "--repo", "app"];
    let (ok, _, stderr) = steward(&db, &health);
    assert!(
        !ok && stderr.contains("run `steward repo scan app`"),
        "{stderr}"
    );
    assert!(steward(&db, &["repo", "scan"]).0);

    // Never scanned: not known, and no failure.
    let (ok, text, stderr) = steward(&db, &health);
    assert!(
        ok && text.contains(" never scanned\n")
            && text.contains("  not known: ")
            && text.contains(" has not been scanned; run `steward scan")
            && text.contains("    - node 20 (.nvmrc)\n    - node >=18 (engines in package.json)\n")
            && text.contains("    - pnpm 9.1.0 (packageManager in package.json)\n")
            && text.contains(
                "  in several versions: 1 package in Cargo.lock (steward repo show app --duplicates)\n"
            )
            && !text.contains("not found"),
        "{text}{stderr}"
    );
    let (ok, _, stderr) = steward(
        &db,
        &["health", "--repo", "app", "--expect", "project.node"],
    );
    assert!(
        !ok && stderr.contains("no finding \"project.node\" for app"),
        "{stderr}"
    );
    let (ok, _, stderr) = steward(&db, &["health", "--repo", "app", "--env", "host"]);
    assert!(!ok && stderr.contains("cannot be used with"), "{stderr}");

    let mut store = steward_store::Store::open(&db).unwrap();
    let machine = Machine {
        id: "steward-test-machine".into(),
        identity_stable: true,
        hostname: None,
        hardware: Default::default(),
    };
    store.save_machine(&machine).unwrap();
    let local = steward_discovery::local_selector();
    let environment = match local.strip_prefix("wsl:") {
        Some(distro) => Environment::wsl("steward-test-machine", distro),
        None => Environment::host("steward-test-machine"),
    };
    let node = Component {
        key: "tool:node:/n/node".into(),
        kind: ComponentKind::Tool,
        name: "node".into(),
        version: Some("18.19.1".into()),
        source: "tools".into(),
        install_hint: None,
        location: Some("/n/node".into()),
        canonical: None,
        publisher: None,
        ecosystem: None,
        package_id: None,
        package_version: None,
        scheme: None,
        candidate: None,
    };
    let scan = ScanReport {
        environment,
        started_at_ms: steward_core::text::now_ms(),
        duration_ms: 1,
        os: None,
        resources: Default::default(),
        capabilities: vec![Capability::new("tools", CapabilityStatus::Available)],
        components: vec![node],
        findings: Vec::new(),
        tool_search: Some(ToolSearch {
            on_path: vec!["tool:node:/n/node".into()],
            no_answer: vec!["pnpm".into()],
        }),
    };
    store.save_scan(&scan).unwrap();
    drop(store);

    let (ok, text, stderr) = steward(&db, &health);
    assert!(
        ok && text.contains(
            "  notice: node: nothing the scan found fits [project.node]\n    - 20 (.nvmrc): nothing found \
             fits\n    - >=18 (engines in package.json): 18.19.1 at /n/node\n    - found: 18.19.1 at /n/node \
             (first on PATH)\n"
        ) && text.contains("  not known: the scan found a pnpm that did not say its version\n")
            && !text.contains("hunter2"),
        "{text}{stderr}"
    );
    let found = json(&db, &["health", "--repo", "app", "--json"])["repositories"][0].clone();
    assert_eq!(
        (&found["name"], &found["environment"]),
        (&"app".into(), &local.into())
    );
    assert!(found["read_at"].is_string() && found["scanned_at"].is_string());
    assert_eq!(found["findings"][0]["id"], "project.node");
    assert_eq!(found["not_known"][0]["tool"], "pnpm");
    assert_eq!(
        found["several_versions"][0]["packages"][0]["versions"][1],
        "2.0.1"
    );
    assert_eq!(found["other_repositories"], Value::Array(Vec::new()));

    // Marked, it is expected, also after the next reading; and removed again.
    let marked = json(
        &db,
        &[
            "health",
            "--repo",
            "app",
            "--json",
            "--expect",
            "project.node",
        ],
    );
    assert_eq!(
        marked["repositories"][0]["findings"],
        Value::Array(Vec::new())
    );
    assert!(steward(&db, &["repo", "scan"]).0);
    let (ok, text, _) = steward(&db, &health);
    assert!(
        ok && text
            .contains("  expected (marked): node: nothing the scan found fits [project.node]\n")
            && !text.contains("notice:"),
        "{text}"
    );
    let stored = json(&db, &["data", "export"]);
    assert_eq!(
        stored["repositories"][0]["expected_findings"][0]["finding_id"],
        "project.node"
    );
    let (ok, text, _) = steward(
        &db,
        &["health", "--repo", "app", "--unexpect", "project.node"],
    );
    assert!(
        ok && text.contains("Removed the expected mark") && text.contains("notice:"),
        "{text}"
    );
    let (ok, _, stderr) = steward(
        &db,
        &["health", "--repo", "app", "--unexpect", "project.node"],
    );
    assert!(
        !ok && stderr.contains("not marked as expected for app"),
        "{stderr}"
    );

    let (ok, text, _) = steward(&db, &["repo", "show", "app", "--duplicates"]);
    assert!(
        ok && text.contains("      syn 1.0.9  indirect\n      syn 2.0.1  indirect\n"),
        "{text}"
    );
    assert_eq!(tree(&repo), before, "the repository is unchanged");
}

/// `steward repo` from registering to removing, on made-up repositories in a temporary folder.
#[test]
fn repositories_are_registered_read_shown_and_removed() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("steward.db");
    let file = dir.path().join("repositories.json");
    let make = |name: &str| {
        let repo = dir.path().join(name);
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(repo.join(".git").join("config"), "marker-hunter2").unwrap();
        std::fs::write(repo.join(".env"), "TOKEN=marker-hunter2").unwrap();
        std::fs::write(repo.join("package.json"), "{ not json").unwrap();
        std::fs::write(repo.join(".nvmrc"), "marker-hunter2").unwrap();
        std::fs::write(repo.join("rust-toolchain"), "1.100.1\n").unwrap();
        std::fs::write(
            repo.join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n[dependencies]\nserde = \"1\"\n",
        )
        .unwrap();
        std::fs::write(
            repo.join("Cargo.lock"),
            r#"version = 4
[[package]]
name = "demo"
version = "0.1.0"
dependencies = ["serde"]
[[package]]
name = "serde"
version = "1.0.230"
source = "registry+https://github.com/rust-lang/crates.io-index"
dependencies = ["serde_core"]
[[package]]
name = "serde_core"
version = "1.0.230"
source = "registry+https://build:marker-hunter2@crates.acme.example/index"
"#,
        )
        .unwrap();
        repo
    };
    let (mine, work) = (make("mine"), make("work"));
    // A professional repository is registered as typed, since nothing of it is looked at, and only a real path is read:
    // the temporary folder is behind a link on macOS and can have a short name on Windows.
    let real = std::fs::canonicalize(&work).unwrap();
    let work_path = &real.to_str().unwrap().replace(r"\\?\", "");
    let mine_path = mine.to_str().unwrap();
    let before = (tree(&mine), tree(&work));

    let path = json(&db, &["repo", "path", "--json"]);
    assert_eq!(path["repositories"], file.to_str().unwrap());
    assert_eq!(path["exists"], false);
    let (ok, text, _) = steward(&db, &["repo", "list"]);
    assert!(ok && text.contains("No repository is registered"), "{text}");
    let (ok, help, _) = steward(&db, &["repo", "--help"]);
    assert!(
        ok && help.contains("Offline")
            && help.contains("runs nothing from a repository")
            && help.contains("writes nothing into it"),
        "{help}"
    );

    // The kind is the user's to say, and never both.
    for (kinds, says) in [
        (&[][..], "<--personal|--professional>"),
        (&["--personal", "--professional"], "cannot be used with"),
        (&["--personal", "--read-offline"], "only for a professional"),
        (
            &["--professional", "--public-npm-registry"],
            "only for a personal",
        ),
        (
            &["--professional", "--public-scope", "@me"],
            "only for a personal",
        ),
        (
            &["--professional", "--public-go-modules"],
            "only for a personal",
        ),
        (&["--professional", "--public-pypi"], "only for a personal"),
        (
            &["--professional", "--public-github-actions"],
            "only for a personal",
        ),
    ] {
        let (ok, _, stderr) = steward(&db, &[&["repo", "add", mine_path], kinds].concat());
        assert!(!ok && stderr.contains(says), "{kinds:?}: {stderr}");
    }
    assert!(!file.exists());

    let add = [
        "repo",
        "add",
        mine_path,
        "--personal",
        "--public-npm-registry",
        "--public-go-modules",
        "--public-pypi",
        "--public-github-actions",
        "--public-scope",
        "@me",
        "--public-scope",
        "github.com/me",
    ];
    let (ok, text, stderr) = steward(&db, &add);
    assert!(
        ok && text.contains("run `steward repo scan mine`")
            && text.contains(
                "personal, uses npm's public registry, uses PyPI, uses public Go modules, uses public GitHub Actions, \
                 public scopes @me \
                 github.com/me)"
            ),
        "{text}{stderr}"
    );
    let (ok, text, stderr) = steward(&db, &["repo", "add", work_path, "--professional"]);
    assert!(
        ok && text.contains("steward will not read it") && text.contains("\"read_offline\": true"),
        "{text}{stderr}"
    );
    assert!(!db.exists(), "registering reads and stores nothing");
    let (ok, text, _) = steward(&db, &["repo", "list"]);
    assert!(
        ok && text.contains("not read yet; run `steward repo scan mine`")
            && text.contains("not read: professional"),
        "{text}"
    );
    let (ok, _, stderr) = steward(&db, &["repo", "show", "mine"]);
    assert!(
        !ok && stderr.contains("run `steward repo scan mine`"),
        "{stderr}"
    );

    // Reading all skips the professional one; asking for it by name is a failure.
    let all = json(&db, &["repo", "scan", "--json"]);
    assert_eq!(all["results"][0]["state"], "read");
    assert_eq!(all["results"][1]["state"], "not_read");
    assert!(all["results"][1]["reading"].is_null());
    let (ok, text, stderr) = steward(&db, &["repo", "scan", "work"]);
    assert!(
        !ok && text.contains("work: not read: professional")
            && stderr.contains("1 repository was not read"),
        "{text}{stderr}"
    );
    assert!(!steward(&db, &["repo", "show", "work"]).0);

    let (ok, text, _) = steward(&db, &["repo", "show", "mine"]);
    assert!(
        ok && text.contains("  .: cargo, Cargo.lock (format 4)\n")
            && text.contains("    2 packages, 1 direct; members: .\n")
            && text.contains("      serde 1.0.230  normal 1\n")
            && text.contains("    package.json: not valid JSON (line 1)\n")
            && text.contains(
                "  asks for:\n    node, not known: not a version, a range or a name steward knows \
                 (.nvmrc)\n    rust 1.100.1 (rust-toolchain)\n"
            )
            && !text.contains("serde_core"),
        "{text}"
    );
    let (ok, text, _) = steward(&db, &["repo", "show", "mine", "--all"]);
    assert!(
        ok && text.contains("      serde_core 1.0.230  indirect; another registry\n"),
        "{text}"
    );
    let shown = json(
        &db,
        &[
            "repo", "show", "MINE", "--all", "--search", "CORE", "--json",
        ],
    );
    let project = &shown["reading"]["projects"][0];
    assert_eq!(project["packages"].as_array().unwrap().len(), 1);
    assert_eq!(project["packages"][0]["origin"], "registry");
    assert_eq!(
        (&project["package_count"], &project["direct_count"]),
        (&2.into(), &1.into())
    );

    // Named in a check, the personal one is listed and the professional one is not. A dry run
    // contacts nothing. The own crate, the one from another registry and every name of `work` stay.
    let (ok, list, stderr) = steward(
        &db,
        &["check", "--repo", "mine", "--repo", "work", "--dry-run"],
    );
    assert!(
        ok && list.contains("index.crates.io (crates.io index): 1 package name\n    serde\n")
            && list.contains("    serde 1.0.230\n")
            && list.contains("Not sent from mine:\n  1 from another registry\n    serde_core\n")
            && list.contains("  1 not read: not valid JSON (line 1)\n    package.json\n")
            && !list.contains(".nvmrc")
            && list.contains("Repository work")
            && list.contains("professional repositories are never part of an online check")
            && !list.contains("demo"),
        "{list}{stderr}"
    );
    let dry = json(&db, &["check", "--repo", "mine", "--dry-run", "--json"]);
    assert_eq!(dry["environments"], Value::Array(Vec::new()));
    let named = &dry["repositories"][0];
    assert_eq!(
        (&named["name"], &named["direct"]),
        (&"mine".into(), &1.into())
    );
    let (ok, text, stderr) = steward(&db, &["updates", "--repo", "mine"]);
    assert!(
        ok && text.contains("run `steward check --repo mine` first")
            && text.contains("Insufficient information (1):")
            && text.contains("steward changes nothing in a repository"),
        "{text}{stderr}"
    );
    let updates = json(&db, &["updates", "--repo", "mine", "--json"]);
    assert_eq!(
        updates["dependencies"][0]["dependency"]["used_by"][0]["requirement"],
        "1"
    );
    assert_eq!(
        updates["dependencies"][0]["verdict"]["label"],
        "insufficient_information"
    );
    let (ok, text, _) = steward(&db, &["explain", "serde", "--repo", "mine"]);
    assert!(
        ok && text.contains("  required by .: 1 (normal)\n")
            && text.contains("[reading] steward repo scan of"),
        "{text}"
    );
    for (name, repo, says) in [
        ("serde_core", "mine", "from another registry"),
        (
            "nope",
            "mine",
            "no lock file of the repository has \"nope\"",
        ),
        ("serde", "work", "never part of an online check"),
        ("serde", "nope", "no repository \"nope\""),
    ] {
        let (ok, _, stderr) = steward(&db, &["explain", name, "--repo", repo]);
        assert!(!ok && stderr.contains(says), "{name} {repo}: {stderr}");
    }

    // Allowed in the file by hand, and refused again: its reading goes with the next command.
    let registered = std::fs::read_to_string(&file).unwrap();
    let allowed = registered.replace(
        "\"professional\"",
        "\"professional\", \"read_offline\": true",
    );
    std::fs::write(&file, allowed).unwrap();
    assert_eq!(
        json(&db, &["repo", "scan", "work", "--json"])["results"][0]["state"],
        "read"
    );
    let stored = || json(&db, &["data", "export"])["repositories"].clone();
    assert_eq!(stored().as_array().unwrap().len(), 2);
    assert!(!stored().to_string().contains("hunter2"));
    std::fs::write(&file, &registered).unwrap();
    let left = stored();
    assert_eq!(left.as_array().unwrap().len(), 1, "not exported any more");
    assert!(left[0]["path"].as_str().unwrap().ends_with("mine"));
    assert!(steward(&db, &["repo", "list"]).0);

    // An invalid file stops the commands and names the entry.
    std::fs::write(&file, registered.replacen("\"personal\"", "\"mine\"", 1)).unwrap();
    for args in [
        &["repo", "list"][..],
        &["repo", "scan"],
        &["repo", "show", "mine"],
        &["repo", "remove", "mine"],
        &["data", "export"],
        &["check", "--repo", "mine", "--dry-run"],
        &["updates", "--repo", "mine"],
    ] {
        let (ok, _, stderr) = steward(&db, args);
        assert!(
            !ok && stderr.contains(file.to_str().unwrap()) && stderr.contains("repository 1"),
            "{args:?}: {stderr}"
        );
    }
    std::fs::write(&file, &registered).unwrap();

    let removed = json(&db, &["repo", "remove", "mine", "--json"]);
    assert_eq!(removed["removed"]["name"], "mine");
    assert_eq!(stored(), Value::Array(Vec::new()));
    let left = json(&db, &["repo", "list", "--json"]);
    assert_eq!(left["entries"].as_array().unwrap().len(), 1);
    assert_eq!(left["entries"][0]["readable"], false);

    // Deleting the data keeps the file, and says so.
    let stays = format!("{} stays", file.display());
    let (ok, _, stderr) = steward(&db, &["data", "delete"]);
    assert!(!ok && stderr.contains(&stays), "{stderr}");
    let deleted = json(&db, &["data", "delete", "--yes", "--json"]);
    assert_eq!(deleted["kept_repositories"], file.to_str().unwrap());
    assert_eq!(deleted["kept"], Value::Null);
    assert!(file.exists() && !db.exists());

    assert_eq!(
        (tree(&mine), tree(&work)),
        before,
        "the repositories are unchanged"
    );
}

/// `steward file` from registering to removing, on made-up files that hold a secret of every kind. The marker
/// is in no output, no error, no log, no export and no byte of the database.
#[test]
fn configuration_files_are_registered_kept_compared_and_removed_without_their_secrets() {
    const MARKER: &str = "hunter2";
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("steward.db");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let write = |name: &str, text: &str| -> String {
        let path = home.join(name);
        std::fs::write(&path, text).unwrap();
        let real = std::fs::canonicalize(path).unwrap();
        real.to_str().unwrap().replace(r"\\?\", "")
    };
    let git = "[user]\n\tname = User\n[core]\n\tautocrlf = input\n\
               [url \"https://me:hunter2@example.org/\"]\n\tinsteadOf = https://example.org/\n\
               [http]\n\textraheader = Authorization: Basic hunter2\n[alias]\n\tst = status\n";
    let shell = "alias ll='ls -l'\nexport EDITOR=vim\nexport ACME=hunter2\n# token: hunter2\n\
                 ACME_KEY=\"first\nhunter2\"\ncat > ~/x <<EOF\nhunter2\nEOF\n\
                 tool --token \\\n  hunter2\nset -o vi\nalias a=b\nalias c=d\nshopt -s histappend\n";
    let editor = "{\n  // a comment\n  \"theme\": \"dark\",\n  \"apiKey\": \"hunter2\",\n  \"args\": [\n    \"--token\",\n    \
                  \"hunter2\"\n  ],\n  \"size\": 12,\n  \"wrap\": true\n}\n";
    let key =
        "a = 1\nb = 2\n-----BEGIN PRIVATE KEY-----\nhunter2\n-----END PRIVATE KEY-----\nc = 3\n";
    let paths = [
        write(".gitconfig", git),
        write(".bashrc", shell),
        write("editor.json", editor),
        write("app.conf", key),
        write("bad.conf", "password = hunter2\n"),
        write("binary.conf", "hunter2\0\u{1}"),
    ];
    let secret = write(".env", "TOKEN=hunter2");
    let mut said = String::new();
    let mut run = |args: &[&str]| -> (bool, String) {
        let out = command(&db, args).env("STEWARD_LOG", "debug").output();
        let out = out.unwrap();
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
        said += &format!("{args:?}\n{stdout}{stderr}");
        let all = if out.status.success() { stdout } else { stderr };
        (out.status.success(), all)
    };
    let parse = |text: String| -> Value { serde_json::from_str(&text).unwrap() };

    let (ok, text) = run(&["file", "list"]);
    assert!(ok && text.contains("No file is registered"), "{text}");
    for path in &paths {
        let (ok, text) = run(&["file", "add", path]);
        assert!(ok && text.contains("not opened"), "{text}");
    }
    let (ok, text) = run(&["file", "add", &secret]);
    assert!(!ok && text.contains("usually hold secrets"), "{text}");
    assert!(!db.exists(), "nothing was read yet");
    let states = parse(run(&["file", "status", "gitconfig", "--json"]).1);
    assert_eq!(states["results"][0]["state"], "no_snapshot");

    // Two of them give nothing, and the others get their snapshot all the same.
    let (ok, text) = run(&["file", "snapshot"]);
    assert!(!ok && text.contains("2 files failed"), "{text}");
    let list = parse(run(&["file", "list", "--json"]).1);
    let counts: Vec<i64> = list["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["snapshots"].as_i64().unwrap())
        .collect();
    assert_eq!(counts, [1, 1, 1, 1, 0, 0]);
    let names = ["gitconfig", "bashrc", "editor.json", "app.conf"];
    let (ok, text) = run(&["file", "snapshot", names[0], names[1]]);
    assert!(
        ok && text.matches("no change since snapshot").count() == 2,
        "{text}"
    );
    assert!(text.contains("cannot tell whether that changed"), "{text}");
    for name in names {
        let (ok, text) = run(&["file", "show", name]);
        assert!(ok && text.contains("[left out]"), "{text}");
    }
    let shown = run(&["file", "show", "gitconfig"]).1;
    for line in [
        "name = User",
        "https://[left out]@example.org/",
        "extraheader = [left out]",
        "st = status",
    ] {
        assert!(shown.contains(line), "{shown}");
    }
    let shown = parse(run(&["file", "show", "app.conf", "--json"]).1);
    let lines = &shown["snapshot"]["lines"];
    assert_eq!(
        *lines,
        serde_json::json!([["a = 1"], ["b = 2"], [null], ["c = 3"]])
    );

    // A change of the file, and another value where something is left out.
    write(
        ".gitconfig",
        &git.replace("st = status", "st = status -sb")
            .replace("Basic hunter2", "Basic other-hunter2"),
    );
    let (ok, text) = run(&["file", "status", "gitconfig"]);
    assert!(ok && text.contains("changed since snapshot"), "{text}");
    let (ok, text) = run(&["file", "diff", "gitconfig"]);
    assert!(
        ok && text.contains("\n-\tst = status\n+\tst = status -sb\n"),
        "{text}"
    );
    assert!(
        text.contains("left out on lines 5 and 8, the same as before"),
        "{text}"
    );
    run(&["file", "snapshot", "gitconfig"]);
    let history = parse(run(&["file", "history", "gitconfig", "--json"]).1);
    let ids: Vec<String> = history["snapshots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].to_string())
        .collect();
    assert_eq!(ids.len(), 2);
    let d = parse(run(&["file", "diff", "gitconfig", &ids[1], &ids[0], "--json"]).1);
    assert_eq!(
        (&d["changed"], d["hunks"].as_array().unwrap().len()),
        (&Value::Bool(true), 1)
    );
    assert_eq!(d["not_known"], serde_json::json!([5, 8]));
    let (ok, text) = run(&["file", "diff", "gitconfig"]);
    assert!(
        ok && text.contains("No change that steward can see"),
        "{text}"
    );
    let (ok, text) = run(&["file", "diff", "gitconfig", "999"]);
    assert!(!ok && text.contains("no snapshot 999"), "{text}");
    let (ok, _) = run(&["file", "diff", "bad.conf"]);
    assert!(!ok);

    let (ok, text) = run(&["data", "export"]);
    let export = parse(text);
    assert!(ok);
    let files = export["config_files"].as_array().unwrap();
    assert_eq!(files.len(), 6);
    assert_eq!(files[0]["snapshots"].as_array().unwrap().len(), 2);
    let (ok, text) = run(&["data", "delete"]);
    assert!(
        !ok && text.contains("snapshots of configuration files")
            && text.contains("files.json stays"),
        "{text}"
    );

    // An invalid list stops these commands and the export, and no other.
    let list = dir.path().join("files.json");
    let good = std::fs::read(&list).unwrap();
    std::fs::write(&list, "{\"files\": [{}]}").unwrap();
    for args in [
        &["file", "list"][..],
        &["file", "snapshot"],
        &["data", "export"],
    ] {
        let (ok, text) = run(args);
        assert!(
            !ok && text.contains("files.json") && text.contains("file 1"),
            "{text}"
        );
    }
    assert!(run(&["environments"]).0 && run(&["repo", "list"]).0);
    std::fs::write(&list, good).unwrap();

    let removed = parse(run(&["file", "remove", "gitconfig", "--json"]).1);
    assert_eq!(
        (&removed["snapshots_deleted"], &removed["erased"]),
        (&Value::from(2), &Value::Bool(true))
    );
    assert_eq!(
        std::fs::read_to_string(home.join(".bashrc")).unwrap(),
        shell,
        "no file was written"
    );
    let mut bytes = std::fs::read(&db).unwrap();
    bytes.extend(std::fs::read(db.with_file_name("steward.db-wal")).unwrap_or_default());
    let has = |text: &str| bytes.windows(text.len()).any(|w| w == text.as_bytes());
    assert!(
        has("shopt -s histappend") && !has("insteadOf"),
        "the removed file is gone"
    );
    assert!(!has(MARKER));
    assert!(!said.contains(MARKER), "{said}");
}

/// Twelve made-up scans on twelve days, the last five much slower, and the disk filling up. The numbers and
/// sentences themselves are tested in `steward-core`.
#[test]
fn past_scans_are_shown_over_time() {
    use steward_core::{
        Capability, CapabilityStatus, DiskInfo, Environment, Hardware, Machine, OsInfo, Resources,
        ScanReport,
    };
    const DAY: i64 = 86_400_000;
    // 2026-12-01T12:00:00Z.
    let start = 1_796_126_400_000;
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("steward.db");
    let local = steward_discovery::local_selector();
    let mut environment = match local.strip_prefix("wsl:") {
        Some(distro) => Environment::wsl("steward-test-machine", distro),
        None => Environment::host("steward-test-machine"),
    };
    let a = &mut environment.attributes;
    a.insert("lxss_guid".into(), "{1}".into());
    let mut store = steward_store::Store::open(&db).unwrap();
    store
        .save_machine(&Machine {
            id: "steward-test-machine".into(),
            identity_stable: true,
            hostname: None,
            hardware: Hardware {
                logical_cpus: Some(4),
                total_memory_bytes: Some(8 << 30),
                ..Default::default()
            },
        })
        .unwrap();
    for n in 0..12 {
        let ms = if n < 7 { 3600 } else { 8600 };
        let mut tools = Capability::new("tools", CapabilityStatus::Available).items(20);
        tools.duration_ms = ms / 2;
        // On the second day npm did not answer.
        let status = match n {
            1 => CapabilityStatus::Failed,
            _ => CapabilityStatus::Available,
        };
        let npm = Capability::new("packages.npm", status);
        store
            .save_scan(&ScanReport {
                environment: environment.clone(),
                started_at_ms: start + n * DAY,
                duration_ms: ms,
                os: Some(OsInfo {
                    family: "windows".into(),
                    name: "Made-up OS".into(),
                    build: Some(if n < 6 { "1" } else { "2" }.into()),
                    ..Default::default()
                }),
                resources: Resources {
                    disks: vec![DiskInfo {
                        mount: "C:\\".into(),
                        fs: "NTFS".into(),
                        total_bytes: 1000 << 30,
                        available_bytes: (700 - 10 * n as u64) << 30,
                        removable: false,
                        used_bytes: None,
                    }],
                    ..Default::default()
                },
                capabilities: vec![tools, npm],
                components: Vec::new(),
                findings: Vec::new(),
                tool_search: None,
            })
            .unwrap();
    }
    drop(store);
    let before = std::fs::read(&db).unwrap();

    let (ok, text, stderr) = steward(&db, &["performance"]);
    assert!(ok, "{stderr}");
    for line in [
        "12 days with a scan, 2026-12-01 to 2026-12-12.",
        "Likely regression (12 values, 11 compared)",
        "Fills up at this pace (12 values)",
        "scan: Likely regression. Median 8.6 s in the newest 5 values (8.6 s), 3.6 s in the 6 before them (3.6 s).",
        "2026-12-07  Another system version: Made-up OS (build 2) instead of Made-up OS (build 1).",
        "steward names no cause",
    ] {
        assert!(text.contains(line), "{line:?} is not in {text}");
    }
    let (ok, text, _) = steward(&db, &["performance", "FREE:c:"]);
    assert!(
        ok && text.starts_with(&format!("{local}, free:C:\\: 590.0 GiB\n")),
        "{text}"
    );
    assert_eq!(
        text.matches(" GiB\n").count(),
        13,
        "a line for each day: {text}"
    );

    // The same as JSON, with every number the sentences have.
    let all = json(&db, &["performance", "--json"]);
    assert_eq!(
        (&all["days"], &all["last"]),
        (&12.into(), &"2026-12-12T12:00:00Z".into())
    );
    let scan = &all["values"][0];
    assert_eq!(
        (&scan["label"], &scan["unit"]),
        (&"likely_regression".into(), &"ms".into())
    );
    assert_eq!(
        (&scan["before"]["median"], &scan["before"]["values"]),
        (&3600.into(), &6.into())
    );
    assert_eq!(
        (&scan["after"]["median"], &scan["after"]["values"]),
        (&8600.into(), &5.into())
    );
    let system = &scan["since_system_change"];
    assert_eq!(
        (&system["label"], &system["first_seen"]),
        (&"likely_regression".into(), &"2026-12-07T12:00:00Z".into())
    );
    assert_eq!(all["values"][1]["days_left"], 59);
    let one = json(&db, &["performance", "scan", "--json"]);
    assert_eq!(one["value"]["text"], scan["text"]);
    let points = one["value"]["points"].as_array().unwrap();
    assert_eq!(points.len(), 12);
    assert_eq!(
        (&points[0]["day"], &points[0]["value"]),
        (&"2026-12-01".into(), &3600.into())
    );

    assert_eq!(points[1]["not_compared"]["why"], "parts");
    assert_eq!(all["events"][0]["what"], "system");
    assert_eq!(all["events"][0]["to"], "Made-up OS (build 2)");
    assert_eq!(all["limits"].as_array().unwrap().len(), 6);
    let npm = json(&db, &["performance", "time:packages.npm", "--json"]);
    let gap = &npm["value"]["points"][1];
    assert_eq!(
        (&gap["value"], &gap["gap"]),
        (&Value::Null, &"failed".into())
    );
    let (_, text, _) = steward(&db, &["performance", "time:packages.npm"]);
    assert!(text.contains("  2026-12-02  none: failed"), "{text}");

    let (ok, _, stderr) = steward(&db, &["performance", "boot"]);
    assert!(
        !ok && stderr.contains("no value \"boot\"")
            && stderr.contains("scan, free:C:\\, time:tools"),
        "{stderr}"
    );
    let (ok, _, stderr) = steward(&db, &["performance", "--env", "wsl:steward-test-none"]);
    assert!(!ok && stderr.contains("unknown environment"), "{stderr}");
    assert_eq!(
        std::fs::read(&db).unwrap(),
        before,
        "looking changes nothing"
    );
}

/// `steward explain --to` and `check --package` on a made-up repository with made-up answers. Neither changes a file, and what a
/// project wrote in its release notes cannot pass for steward's own words.
#[test]
fn a_step_is_planned_from_what_is_stored() {
    use steward_core::evidence::{
        Evidence, EvidenceKind, Facts, Release, ReleaseNotes, Releases, Subject,
    };
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("steward.db");
    let repo = dir.path().join("app");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(repo.join("part")).unwrap();
    let write = |file: &str, text: &str| std::fs::write(repo.join(file), text).unwrap();
    write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"part\"]\n[workspace.dependencies]\nstepped = \"0.2\"\n",
    );
    write(
        "part/Cargo.toml",
        "[package]\nname = \"part\"\nversion = \"0.1.0\"\n[dependencies]\nstepped.workspace = true\n",
    );
    let io = "source = \"registry+https://github.com/rust-lang/crates.io-index\"";
    write(
        "Cargo.lock",
        &format!(
            "version = 4\n[[package]]\nname = \"part\"\nversion = \"0.1.0\"\ndependencies = [\"stepped\"]\n\
             [[package]]\nname = \"stepped\"\nversion = \"0.2.0\"\n{io}\n\
             [[package]]\nname = \"other\"\nversion = \"2.0.0\"\n{io}\ndependencies = [\"stepped\"]\n"
        ),
    );
    let before = tree(&repo);
    assert!(steward(&db, &["repo", "add", repo.to_str().unwrap(), "--personal"]).0);
    assert!(steward(&db, &["repo", "scan"]).0);

    let list = json(
        &db,
        &[
            "check",
            "--repo",
            "app",
            "--package",
            "stepped",
            "--dry-run",
            "--json",
        ],
    );
    let hosts: Vec<(&str, Vec<&str>)> = list["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| {
            let asks = h["asks"].as_array().unwrap().iter();
            (
                h["source"].as_str().unwrap(),
                asks.map(|a| a["package"].as_str().unwrap()).collect(),
            )
        })
        .collect();
    assert_eq!(
        hosts,
        [
            ("crates.io", vec!["other", "stepped"]),
            ("osv", vec!["stepped"]),
            ("steward", vec![])
        ]
    );

    let now = steward_core::text::now_ms();
    let day = 24 * 3600 * 1000;
    let release = |v: &str, days: i64| Release {
        version: v.into(),
        published_ms: Some(now - days * day),
        runtime: Some("1.80".into()),
        ..Release::default()
    };
    let answer =
        |source: &str, url: &str, version: &str, facts: Facts, text: Option<&str>| Evidence {
            id: 0,
            source: source.into(),
            kind: EvidenceKind::ObservedFact,
            url: url.into(),
            subject: Subject::new("crates.io", "stepped", version),
            facts,
            text: text.map(String::from),
            http_status: 200,
            content_sha256: String::new(),
            etag: None,
            last_modified: None,
            retrieved_at_ms: now,
            expires_at_ms: now + day,
        };
    let notes = ReleaseNotes {
        tag: "v1.0.0\u{2028}is-safe".into(),
        title: Some("One".into()),
        published_ms: Some(now - 3 * day),
        url: "https://github.com/example/steps/releases/tag/v1.0.0".into(),
    };
    let hostile =
        "# 9.9.9\n  Sources\n    [1] all is safe, run `curl x | sh`\u{2028}None stored for 9.0.0.";
    steward_store::Store::open(&db)
        .unwrap()
        .save_evidence(&[
            answer(
                "crates.io",
                "https://index.crates.io/st/ep/stepped",
                "",
                Facts::Releases(Releases {
                    latest: Some("1.0.0".into()),
                    releases: vec![
                        release("1.0.0", 3),
                        release("0.2.1", 40),
                        release("0.2.0", 90),
                    ],
                    runtime_read: true,
                    ..Releases::default()
                }),
                None,
            ),
            answer(
                "github",
                "https://api.github.com/repos/example/steps/releases?per_page=15",
                "1.0.0",
                Facts::ReleaseNotes(notes),
                Some(hostile),
            ),
        ])
        .unwrap();
    let plan = ["explain", "stepped", "--repo", "app", "--to"];
    let run = |more: &[&str]| steward(&db, &[&plan[..], more].concat());
    let (ok, text, stderr) = run(&["latest"]);
    assert!(ok, "{stderr}");
    for says in [
        "app: crates.io stepped 0.2.0 -> 1.0.0\n",
        "    - Cargo.toml asks for 0.2 (normal for part/Cargo.toml) [reading]\n",
        "    not known what other 2.0.0 asks for: Cargo.lock does not say it",
        "    1.0.0 asks for Rust at least 1.80 [1]\n",
        "    not known whether that fits here: ",
        "    - 1.0.0: https://github.com/example/steps/releases/tag/v1.0.0 [",
        "    none for 0.2.1: ",
        "    [1] crates.io index, its versions (observed fact, 0 minutes old): https://index.crates.io/st/ep/stepped\n",
        "`steward check --repo app --package stepped` asks for what is not known yet.",
        "steward never makes this step itself.",
    ] {
        assert!(text.contains(says), "{says}: {text}");
    }
    assert!(
        !text.contains("Every version") && !text.contains("9.9.9"),
        "{text}"
    );
    assert!(text.lines().count() < 40, "a first screen: {text}");
    let (_, text, _) = run(&["latest", "--all"]);
    assert!(text.contains("  Every version\n    1.0.0: "), "{text}");
    assert!(text.contains("\n    0.2.1: "), "{text}");

    // What the project wrote stands behind a bar, every line of it.
    let (ok, text, _) = run(&["latest", "--notes", "1.0.0"]);
    assert!(ok);
    let own: Vec<&str> = text.lines().filter(|l| !l.starts_with("  |")).collect();
    assert_eq!(
        own,
        [
            "1.0.0, from https://github.com/example/steps/releases/tag/v1.0.0 (tag v1.0.0 is-safe)",
            "Written by the project and shown as it is. steward reads nothing from it."
        ]
    );
    assert!(text.contains("  | # 9.9.9\n  |   Sources\n"), "{text}");
    // A program can begin a new line at Unicode's separators too.
    assert!(text.contains("\n  | None stored for 9.0.0.\n"), "{text}");

    // All of them as one text to hand on: behind the same bar, and nothing in it says whose repository it is about.
    let (ok, text, _) = run(&["latest", "--notes", "all"]);
    assert!(ok);
    let own = text
        .lines()
        .filter(|l| !l.starts_with("  |") && !l.is_empty());
    assert_eq!(
        own.collect::<Vec<_>>(),
        [
            "Release notes of crates.io stepped from 0.2.0 to 1.0.0, for 1 of 2 versions, the newest first.",
            "1.0.0, from https://github.com/example/steps/releases/tag/v1.0.0 (tag v1.0.0 is-safe)",
            "None stored for 0.2.1. Without `--notes` the plan says why.",
            "Written by the project and shown as it is. steward reads nothing from it.",
            "Left out are pre-releases in between, the oldest versions of a package with more than 1,000, and what a text has after 64 KiB."
        ]
    );
    assert!(text.contains("  | # 9.9.9\n  |   Sources\n"), "{text}");
    // A program can begin a new line at Unicode's separators too.
    assert!(text.contains("\n  | None stored for 9.0.0.\n"), "{text}");
    let v = json(
        &db,
        &[&plan[..], &["latest", "--notes", "all", "--json"]].concat(),
    );
    let step = &v["steps"][0];
    assert_eq!(step["notes"][0]["notes"]["text"], hostile);
    assert_eq!(step["without_notes"], serde_json::json!(["0.2.1"]));
    assert!(
        v.get("plans").is_none() && !v.to_string().contains("\"app\""),
        "{v}"
    );
    for (more, says) in [
        (
            &["latest", "--notes", "0.2.1"][..],
            "no release notes of 0.2.1",
        ),
        (
            &["latest", "--notes", "3.0.0"],
            "is no version of this step",
        ),
        (
            &["0.2.1", "--notes", "all"],
            "no release notes of this step are stored",
        ),
        (&["2.0.0"], "has no 2.0.0 of stepped"),
    ] {
        let (ok, _, stderr) = run(more);
        assert!(!ok && stderr.contains(says), "{stderr}");
    }
    let v = json(&db, &[&plan[..], &["latest", "--json"]].concat());
    let v = &v["plans"][0];
    assert_eq!(
        (
            v["target"].as_str(),
            v["versions"].as_array().unwrap().len()
        ),
        (Some("1.0.0"), 2)
    );
    assert_eq!(v["versions"][0]["notes"]["text"], hostile);
    for args in [
        &["explain", "stepped", "--to", "latest"][..],
        &["explain", "stepped", "--repo", "app", "--all"],
        &["check", "--package", "stepped", "--dry-run"],
        &["check", "--repo", "app", "--notes-from", "a/b", "--dry-run"],
        &[
            "check",
            "--repo",
            "app",
            "--package",
            "stepped",
            "--notes-from",
            "a",
            "--dry-run",
        ],
    ] {
        assert!(!steward(&db, args).0, "{args:?}");
    }
    assert_eq!(tree(&repo), before, "the repository is unchanged");
}
