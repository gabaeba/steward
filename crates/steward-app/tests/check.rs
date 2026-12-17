//! The online check against recorded answers. Nothing here touches the network.

#![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

use std::collections::BTreeSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use steward_app::check::{CheckOptions, CheckReport, ItemReport, Plan, plan, run};
use steward_core::evidence::Facts;
use steward_core::version::Scheme;
use steward_core::{
    CandidateVersion, Capability, CapabilityStatus, Component, ComponentKind, Environment,
    Hardware, Machine, OsInfo, ScanReport,
};
use steward_online::{Request, Response, Source, Transport, TransportError};
use steward_store::Store;

const HOUR: i64 = 3_600_000;

/// Answers by address, like the recorded sources. The clock moves only while waiting.
struct Net {
    sent: Mutex<Vec<Request>>,
    clock: AtomicI64,
    answer: Box<Answer>,
}

type Answer = dyn Fn(&Request) -> Result<Response, TransportError> + Sync;

impl Net {
    fn new(answer: impl Fn(&Request) -> Result<Response, TransportError> + Sync + 'static) -> Self {
        Self {
            sent: Mutex::default(),
            clock: AtomicI64::new(1_000 * HOUR),
            answer: Box::new(answer),
        }
    }

    /// Requests since the last call.
    fn take(&self) -> Vec<Request> {
        std::mem::take(&mut self.sent.lock().unwrap())
    }
}

impl Transport for Net {
    fn send(&self, r: &Request) -> Result<Response, TransportError> {
        self.sent.lock().unwrap().push(r.clone());
        (self.answer)(r)
    }
    fn now_ms(&self) -> i64 {
        self.clock.load(Ordering::SeqCst)
    }
    fn wait(&self, time: Duration) {
        self.clock
            .fetch_add(time.as_millis() as i64, Ordering::SeqCst);
    }
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../steward-online/tests/fixtures")
            .join(name),
    )
    .unwrap()
}

fn ok(body: impl Into<Vec<u8>>) -> Result<Response, TransportError> {
    Ok(Response {
        status: 200,
        etag: Some("\"v1\"".into()),
        body: body.into(),
        ..Response::default()
    })
}

fn status(status: u16) -> Result<Response, TransportError> {
    Ok(Response {
        status,
        ..Response::default()
    })
}

/// What OSV listed for these versions on 2026-12-17.
fn osv_ids(name: &str, version: &str) -> &'static [&'static str] {
    match (name, version) {
        ("lodash", "4.17.15") => &[
            "GHSA-29mw-wpgm-hmr9",
            "GHSA-35jh-r3h4-6jhm",
            "GHSA-p6mc-m468-83gw",
            "GHSA-r5fr-rjxr-66jc",
            "GHSA-xxjr-mmjv-4gpg",
        ],
        ("lodash", "4.17.21") => &["GHSA-r5fr-rjxr-66jc", "GHSA-xxjr-mmjv-4gpg"],
        ("dpkg", "1.23.7ubuntu1") => &["UBUNTU-CVE-2026-91094", "USN-1-1"],
        ("dpkg", "1.23.7ubuntu1.1") => &["UBUNTU-CVE-2026-91094"],
        _ => &[],
    }
}

fn osv_batch(r: &Request) -> Result<Response, TransportError> {
    let body: Value = serde_json::from_str(r.body.as_deref().unwrap()).unwrap();
    let results: Vec<Value> = body["queries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|q| {
            let (name, version) = (&q["package"]["name"], &q["version"]);
            let vulns: Vec<Value> = osv_ids(name.as_str().unwrap(), version.as_str().unwrap())
                .iter()
                .map(|id| json!({ "id": id, "modified": "2026-10-17T02:55:38.085813Z" }))
                .collect();
            json!({ "vulns": vulns })
        })
        .collect();
    ok(json!({ "results": results }).to_string())
}

fn recorded(r: &Request) -> Result<Response, TransportError> {
    if r.if_none_match.is_some() {
        return status(304);
    }
    match r.url.as_str() {
        "https://registry.npmjs.org/@openai%2Fcodex" => ok(fixture("npm-codex.json")),
        "https://registry.npmjs.org/lodash" => ok(
            r#"{"name":"lodash","dist-tags":{"latest":"4.17.21"},"versions":{"4.17.15":{},"4.17.21":{}},
                "time":{"4.17.21":"2021-02-20T15:42:16.891Z"}}"#,
        ),
        "https://pypi.org/pypi/requests/json" => ok(fixture("pypi-requests.json")),
        "https://api.osv.dev/v1/querybatch" => osv_batch(r),
        url if url.starts_with("https://api.osv.dev/v1/vulns/") => {
            let mut record: Value = serde_json::from_slice(&fixture("osv-ghsa.json")).unwrap();
            record["id"] = json!(url.rsplit('/').next().unwrap());
            ok(record.to_string())
        }
        _ => status(404),
    }
}

fn component(ecosystem: Option<&str>, scheme: Scheme, name: &str, version: &str) -> Component {
    Component {
        key: format!("{ecosystem:?}:{name}"),
        kind: ComponentKind::Package,
        name: name.into(),
        version: Some(version.into()),
        source: "packages.test".into(),
        install_hint: None,
        location: None,
        canonical: None,
        publisher: None,
        ecosystem: ecosystem.map(str::to_string),
        package_id: Some(name.into()),
        package_version: None,
        scheme: Some(scheme),
        candidate: None,
    }
}

/// A host with language packages and an Ubuntu distro with dpkg packages.
fn store(dir: &tempfile::TempDir) -> Store {
    let mut store = Store::open(&dir.path().join("steward.db")).unwrap();
    store
        .save_machine(&Machine {
            id: "m1".into(),
            identity_stable: true,
            hostname: Some("secret-hostname".into()),
            hardware: Hardware::default(),
        })
        .unwrap();
    let npm = |n: &str, v: &str| component(Some("npm"), Scheme::Semver, n, v);
    let host = vec![
        npm("@openai/codex", "0.175.0"),
        npm("lodash", "4.17.15"),
        npm("@acme/internal", "1.0.0"),
        component(Some("pypi"), Scheme::Pep440, "requests", "2.31.0"),
        component(None, Scheme::Semver, "linked-tool", "1.2.3"),
        npm("odd", "not a version"),
        component(Some("windows-registry"), Scheme::Dotted, "Some App", "1.0"),
    ];
    let mut dpkg = component(Some("deb"), Scheme::Debian, "dpkg", "1.23.7ubuntu1");
    dpkg.candidate = Some(CandidateVersion {
        version: "1.23.7ubuntu1.1".into(),
        origin: None,
        as_of_ms: None,
    });
    // Built from another source version: its candidate's source version is not known.
    let mut bsdutils = component(Some("deb"), Scheme::Debian, "util-linux", "1:2.41.3-3");
    bsdutils.name = "bsdutils".into();
    bsdutils.package_version = Some("2.41.3-3".into());
    bsdutils.candidate = Some(CandidateVersion {
        version: "1:2.41.3-4".into(),
        origin: None,
        as_of_ms: None,
    });
    let ubuntu = OsInfo {
        family: "linux".into(),
        name: "Ubuntu 26.04.1 LTS".into(),
        version: Some("26.04".into()),
        distro_id: Some("ubuntu".into()),
        ..OsInfo::default()
    };
    for (environment, os, components) in [
        (Environment::host("m1"), None, host),
        (
            Environment::wsl("m1", "Ubuntu"),
            Some(ubuntu),
            vec![
                dpkg,
                bsdutils,
                component(None, Scheme::Debian, "docker-ce", "5:29.0.0"),
            ],
        ),
    ] {
        store
            .save_scan(&ScanReport {
                environment,
                started_at_ms: 0,
                duration_ms: 1,
                os,
                resources: Default::default(),
                capabilities: ["candidates.apt", "origins.apt"]
                    .map(|id| Capability::new(id, CapabilityStatus::Available))
                    .into(),
                components,
                findings: Vec::new(),
            })
            .unwrap();
    }
    store
}

fn options() -> CheckOptions {
    CheckOptions {
        exclude: vec!["@acme/*".into()],
        ..CheckOptions::default()
    }
}

fn check(store: &mut Store, opts: &CheckOptions, net: &Net) -> (Plan, CheckReport) {
    let envs = ["host".to_string(), "wsl:Ubuntu".to_string()];
    let p = plan(store, &envs, opts, net.now_ms()).unwrap();
    assert!(net.take().is_empty(), "planning contacts nothing");
    let report = run(store, &p, opts, net).unwrap();
    (p, report)
}

fn plan_for(store: &Store, envs: &[String], now_ms: i64) -> Plan {
    plan(store, envs, &options(), now_ms).unwrap()
}

/// (host, package) of everything the disclosure says is sent.
fn names_listed(plan: &Plan) -> BTreeSet<(String, String)> {
    let contacted = plan.disclosures.iter().filter(|d| d.contacted);
    contacted
        .flat_map(|d| {
            let sent = d.asks.iter().filter(|a| !a.fresh);
            sent.map(|a| (d.host.to_string(), a.package.clone()))
        })
        .collect()
}

/// (host, package) of everything that was sent. Checks that the host belongs to the source.
fn names_sent(sent: &[Request]) -> BTreeSet<(String, String)> {
    let mut out = BTreeSet::new();
    for r in sent {
        let rest = r.url.strip_prefix("https://").unwrap();
        let (host, path) = rest.split_once('/').unwrap();
        assert_eq!(host, r.source.host());
        let names = match &r.body {
            Some(body) => {
                let body: Value = serde_json::from_str(body).unwrap();
                let queries = body["queries"].as_array().unwrap();
                let name = |q: &Value| q["package"]["name"].as_str().unwrap().to_string();
                queries.iter().map(name).collect()
            }
            None if host == "api.osv.dev" => {
                assert!(path.starts_with("v1/vulns/"));
                Vec::new()
            }
            None if host == "pypi.org" => {
                let name = path
                    .strip_prefix("pypi/")
                    .and_then(|p| p.strip_suffix("/json"));
                vec![name.unwrap().to_string()]
            }
            None => vec![path.replace("%2F", "/")],
        };
        out.extend(names.into_iter().map(|n| (host.to_string(), n)));
    }
    out
}

fn of<'a>(r: &'a CheckReport, name: &str) -> &'a ItemReport {
    r.items.iter().find(|i| i.name == name).unwrap()
}

#[test]
fn a_check_sends_only_what_the_dry_run_listed() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = store(&dir);
    let net = Net::new(recorded);
    let (plan, _) = check(&mut store, &options(), &net);
    let sent = net.take();

    let hosts: BTreeSet<&str> = plan
        .disclosures
        .iter()
        .filter(|d| d.contacted)
        .map(|d| d.host)
        .collect();
    assert_eq!(
        hosts,
        BTreeSet::from(["api.osv.dev", "pypi.org", "registry.npmjs.org"])
    );
    assert_eq!(names_sent(&sent), names_listed(&plan));

    let everything = format!("{sent:?}");
    for private in [
        "acme",
        "linked-tool",
        "docker-ce",
        "Some App",
        "secret-hostname",
        "m1:",
    ] {
        assert!(!everything.contains(private), "{private} was sent");
    }
    let left_out: Vec<(&str, &[String])> = plan
        .not_asked
        .iter()
        .map(|n| (n.reason.as_str(), n.names.as_slice()))
        .collect();
    assert_eq!(
        left_out,
        [
            ("excluded in the settings", &["@acme/internal".into()][..]),
            (
                "no online source yet: windows-registry",
                &["Some App".into()][..]
            ),
            (
                "not known to be from a public registry or the distribution, so the name is never sent",
                &["linked-tool".into(), "docker-ce".into()][..]
            ),
            ("the installed version cannot be read", &["odd".into()][..]),
        ]
    );
}

#[test]
fn reports_newer_versions_and_the_advisories_they_fix() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = store(&dir);
    let net = Net::new(recorded);
    let (_, r) = check(&mut store, &options(), &net);

    let codex = of(&r, "@openai/codex");
    assert_eq!(codex.newer.as_deref(), Some("0.178.0"));
    assert_eq!(codex.newer_published_ms, Some(1_797_373_149_151));
    assert_eq!(codex.advisories, Some(vec![]), "none listed is an answer");
    assert!(codex.missing.is_empty());

    let lodash = of(&r, "lodash");
    assert_eq!(lodash.advisories.as_ref().unwrap().len(), 5);
    assert_eq!(
        lodash.fixed_by_newer.as_ref().unwrap(),
        &[
            "GHSA-29mw-wpgm-hmr9",
            "GHSA-35jh-r3h4-6jhm",
            "GHSA-p6mc-m468-83gw"
        ]
    );

    // apt's candidate, from the scan.
    let dpkg = of(&r, "dpkg");
    assert_eq!(dpkg.newer.as_deref(), Some("1.23.7ubuntu1.1"));
    assert_eq!(dpkg.fixed_by_newer.as_ref().unwrap(), &["USN-1-1"]);
    let bsdutils = of(&r, "bsdutils");
    assert_eq!(bsdutils.installed, "2.41.3-3", "the source version");
    assert_eq!(bsdutils.advisories, Some(vec![]));
    assert_eq!(bsdutils.fixed_by_newer, None, "source version not known");

    // Every answer is stored with where it came from; the report names the rows.
    let stored = store.all_evidence().unwrap();
    assert!(
        codex
            .evidence
            .iter()
            .all(|id| stored.iter().any(|e| e.id == *id))
    );
    let advisory = stored
        .iter()
        .find(|e| e.url.ends_with("/GHSA-35jh-r3h4-6jhm"))
        .unwrap();
    assert!(
        advisory
            .text
            .as_ref()
            .unwrap()
            .contains("Command Injection")
    );
    assert_eq!(
        (advisory.http_status, advisory.content_sha256.len()),
        (200, 64)
    );
    // Of dpkg's two advisories only the one the update fixes is read in full.
    assert!(stored.iter().any(|e| e.url.ends_with("/USN-1-1")));
    assert!(
        !stored
            .iter()
            .any(|e| e.url.ends_with("/UBUNTU-CVE-2026-91094"))
    );
}

#[test]
fn fresh_answers_are_not_asked_again_and_expired_ones_are_revalidated() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = store(&dir);
    let net = Net::new(recorded);
    let (_, first) = check(&mut store, &options(), &net);
    net.take();

    let (plan, second) = check(&mut store, &options(), &net);
    assert!(plan.disclosures.iter().all(|d| !d.contacted));
    assert!(net.take().is_empty());
    assert_eq!(second.items, first.items);

    net.clock.fetch_add(HOUR, Ordering::SeqCst);
    let (plan, third) = check(&mut store, &options(), &net);
    assert!(plan.disclosures.iter().all(|d| d.contacted));
    let sent = net.take();
    let registries: Vec<&Request> = sent.iter().filter(|r| r.source != Source::Osv).collect();
    assert_eq!(registries.len(), 3);
    assert!(
        registries
            .iter()
            .all(|r| r.if_none_match.as_deref() == Some("\"v1\""))
    );
    assert!(
        !sent.iter().any(|r| r.url.contains("/vulns/")),
        "unchanged records are not read again"
    );
    assert_eq!(third.items, first.items, "a 304 keeps the stored facts");
    let codex = store
        .all_evidence()
        .unwrap()
        .into_iter()
        .find(|e| e.url.ends_with("codex"))
        .unwrap();
    assert_eq!(codex.http_status, 304);
    assert!(codex.retrieved_at_ms >= 1_001 * HOUR, "confirmed just now");

    // Answers stored while the clock was a year ahead are not trusted once it is right.
    net.clock.fetch_sub(365 * 24 * HOUR, Ordering::SeqCst);
    let envs = ["host".to_string(), "host".to_string()];
    let p = plan_for(&store, &envs, net.now_ms());
    assert!(p.disclosures.iter().all(|d| d.contacted));
    assert_eq!(p.environments.len(), 1, "named twice, checked once");

    let refresh = CheckOptions {
        refresh: true,
        ..options()
    };
    check(&mut store, &refresh, &net);
    assert!(!net.take().is_empty(), "--refresh asks even when fresh");
}

#[test]
fn without_a_network_nothing_is_known() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = store(&dir);
    let net = Net::new(|_| Err(TransportError::Network("dns error".into())));
    let (_, r) = check(&mut store, &options(), &net);
    assert_eq!(r.items.len(), 5);
    for i in &r.items {
        assert!(!i.missing.is_empty(), "{}", i.name);
        assert_eq!((&i.advisories, &i.fixed_by_newer), (&None, &None));
    }
    let sent = net.take();
    for source in [Source::Npm, Source::PyPi, Source::Osv] {
        let n = sent.iter().filter(|r| r.source == source).count();
        assert_eq!(n, 3, "{source:?} is given up on after the retries");
    }
    assert!(store.all_evidence().unwrap().is_empty());

    // An answer that expired does not stand in for one that could not be had.
    let online = Net::new(recorded);
    check(&mut store, &options(), &online);
    net.clock.fetch_add(48 * HOUR, Ordering::SeqCst);
    let (_, r) = check(&mut store, &options(), &net);
    assert!(r.items.iter().all(|i| !i.missing.is_empty()));
    assert!(of(&r, "lodash").advisories.is_none());
}

#[test]
fn long_advisory_lists_are_read_page_by_page_or_not_at_all() {
    let paged = |fail: bool| {
        move |r: &Request| {
            if !r.url.ends_with("querybatch") {
                return recorded(r);
            }
            let body: Value = serde_json::from_str(r.body.as_deref().unwrap()).unwrap();
            let queries = body["queries"].as_array().unwrap();
            let token = queries[0]["page_token"].as_str();
            if token == Some("next") {
                // Only the query that had more is asked again.
                assert_eq!(queries.len(), 1);
                if fail {
                    return status(400);
                }
                return ok(r#"{"results":[{"vulns":[{"id":"CVE-2","modified":"m"}]}]}"#);
            }
            let results: Vec<Value> = queries
                .iter()
                .map(|q| match q["package"]["name"].as_str() {
                    Some("dpkg") if q["version"] == "1.23.7ubuntu1" => json!({
                        "vulns": [{ "id": "CVE-1", "modified": "m" }],
                        "next_page_token": "next",
                    }),
                    _ => json!({}),
                })
                .collect();
            ok(json!({ "results": results }).to_string())
        }
    };
    let dir = tempfile::tempdir().unwrap();
    let mut db = store(&dir);
    let (_, r) = check(&mut db, &options(), &Net::new(paged(false)));
    assert_eq!(
        of(&r, "dpkg").advisories.as_ref().unwrap(),
        &["CVE-1", "CVE-2"]
    );

    let dir = tempfile::tempdir().unwrap();
    let mut db = store(&dir);
    let (_, r) = check(&mut db, &options(), &Net::new(paged(true)));
    let dpkg = of(&r, "dpkg");
    assert_eq!(dpkg.advisories, None, "a partial list is not an answer");
    assert_eq!(dpkg.missing, ["HTTP 400"]);
    assert!(of(&r, "lodash").missing.is_empty(), "the others are fine");
}

#[test]
fn a_source_turned_off_is_never_contacted_and_said_to_be_missing() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = store(&dir);
    let opts = CheckOptions {
        disabled: vec![Source::Osv, Source::PyPi],
        ..options()
    };
    let net = Net::new(recorded);
    let (plan, r) = check(&mut store, &opts, &net);
    assert!(net.take().iter().all(|r| r.source == Source::Npm));
    assert_eq!(plan.disclosures.len(), 1);
    assert_eq!(
        of(&r, "requests").missing,
        [
            "PyPI is turned off in the settings",
            "OSV.dev is turned off in the settings"
        ]
    );
}

#[test]
fn a_package_the_registry_does_not_have_is_not_up_to_date() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = store(&dir);
    let net = Net::new(|r: &Request| {
        if r.url.ends_with("/lodash") {
            status(404)
        } else {
            recorded(r)
        }
    });
    let (_, r) = check(&mut store, &options(), &net);
    let lodash = of(&r, "lodash");
    assert_eq!(lodash.newer, None);
    assert_eq!(lodash.missing, ["npm registry does not have this package"]);
    let stored = store.all_evidence().unwrap();
    let e = stored.iter().find(|e| e.url.ends_with("/lodash")).unwrap();
    assert_eq!((&e.facts, e.http_status), (&Facts::NotFound, 404));
}

/// The disclosure is also complete when part of the answers is stored: a registry that answers
/// for the first time makes OSV questions about packages OSV already answered for.
#[test]
fn a_partly_fresh_check_still_lists_every_name_it_sends() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = store(&dir);
    let npm_down = Net::new(|r: &Request| {
        if r.source == Source::Npm {
            return Err(TransportError::Network("down".into()));
        }
        recorded(r)
    });
    check(&mut store, &options(), &npm_down);

    let net = Net::new(recorded);
    net.clock
        .store(npm_down.now_ms() + HOUR / 6, Ordering::SeqCst);
    let (plan, r) = check(&mut store, &options(), &net);
    let sent = net.take();
    assert_eq!(of(&r, "lodash").fixed_by_newer.as_ref().unwrap().len(), 3);
    assert!(names_sent(&sent).is_subset(&names_listed(&plan)));
    assert!(
        !names_sent(&sent).contains(&("api.osv.dev".into(), "dpkg".into())),
        "nothing new to ask about dpkg"
    );

    // An answer that expires between the list and the questions is used as it is: PyPI's has
    // expired when the list is made, OSV's expire a little later.
    let envs = ["host".to_string(), "wsl:Ubuntu".to_string()];
    let mut stored = store.all_evidence().unwrap();
    for e in stored.iter_mut().filter(|e| e.source == "osv") {
        e.expires_at_ms += 60_000;
    }
    store.save_evidence(&stored).unwrap();
    let expires = |part: &str, package: &str| {
        let of = stored
            .iter()
            .find(|e| e.url.contains(part) && e.subject.package == package);
        of.unwrap().expires_at_ms
    };
    let listed_at = expires("pypi.org", "requests");
    assert!(listed_at < expires("osv.dev", "dpkg"));
    net.clock.store(listed_at, Ordering::SeqCst);
    let p = plan_for(&store, &envs, net.now_ms());
    net.clock.fetch_add(HOUR, Ordering::SeqCst);
    run(&mut store, &p, &options(), &net).unwrap();
    let sent = names_sent(&net.take());
    assert!(sent.contains(&("api.osv.dev".into(), "requests".into())));
    assert!(sent.is_subset(&names_listed(&p)), "{sent:?}");
}

#[test]
fn a_scan_from_before_origins_were_known_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    rusqlite::Connection::open(dir.path().join("steward.db"))
        .unwrap()
        .execute("UPDATE scans SET origins_known = 0", [])
        .unwrap();
    let e = plan(&store, &["wsl:Ubuntu".to_string()], &options(), 0).unwrap_err();
    assert!(e.to_string().contains("steward scan --wsl Ubuntu"), "{e}");
}

#[test]
fn a_release_osv_does_not_cover_is_not_free_of_advisories() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = store(&dir);
    // OSV answers an unknown release with empty results, not with an error.
    let net = Net::new(|r: &Request| match &r.body {
        Some(b) if b.contains("Ubuntu") => {
            let n = b.matches("\"version\"").count();
            ok(json!({ "results": vec![json!({}); n] }).to_string())
        }
        _ => recorded(r),
    });
    let (_, r) = check(&mut store, &options(), &net);
    let dpkg = of(&r, "dpkg");
    assert_eq!((&dpkg.advisories, &dpkg.fixed_by_newer), (&None, &None));
    assert!(dpkg.missing[0].contains("may not cover this release"));
    assert_eq!(
        of(&r, "@openai/codex").advisories,
        Some(vec![]),
        "a language package can have none"
    );
}

#[test]
fn excluded_names_match_however_they_are_spelled() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    for pattern in ["Requests", " requests ", "req*", "LODASH", "@OpenAI/*"] {
        let opts = CheckOptions {
            exclude: vec![pattern.into()],
            ..CheckOptions::default()
        };
        let p = plan(&store, &["host".to_string()], &opts, 0).unwrap();
        let left = p.not_asked.iter().find(|n| n.reason.contains("excluded"));
        assert_eq!(left.map(|n| n.names.len()), Some(1), "{pattern}");
    }
    let mut scan = store
        .recent_scans(&Environment::host("m1"), 1)
        .unwrap()
        .remove(0)
        .report;
    scan.components = vec![component(
        Some("crates.io"),
        Scheme::Semver,
        "acme_tool",
        "1.0.0",
    )];
    let mut store = store;
    store.save_scan(&scan).unwrap();
    for pattern in ["acme_tool", "acme_*", "Acme.Tool", "acme-tool"] {
        let opts = CheckOptions {
            exclude: vec![pattern.into()],
            ..CheckOptions::default()
        };
        let p = plan(&store, &["host".to_string()], &opts, 0).unwrap();
        assert!(p.disclosures.is_empty(), "{pattern}");
    }
}
