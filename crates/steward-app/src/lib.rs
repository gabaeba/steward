//! What every steward front end shares: data locations, settings, the scan, reads of the
//! store and data export and deletion. Returns data and errors; never prints.

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use steward_core::diff::{Changes, diff};
use steward_core::history::{History, Sample, history};
use steward_core::text::{format_utc, now_ms};
use steward_core::{EnvKind, Environment, Finding, OsInfo, ScanReport};
use steward_discovery::exec::{HostExec, WslExec};
use steward_discovery::wsl::{self, Disposition, WslDistro};
use steward_discovery::{scan_host, scan_wsl_distro};
use steward_store::{ActionEvent, EnvironmentSummary, Store, StoredScan, is_expected};

pub mod actions;
pub mod appearance;
pub mod apply;
pub mod authorize;
pub mod check;
pub mod dependencies;
pub mod files;
pub mod health;
pub mod maintain;
pub mod migration;
pub mod policy;
mod products;
pub mod repos;
pub mod settings;
pub mod update;
pub mod updates;
mod workflows;

use settings::{Settings, WslScan};

/// The platform's local data directory for steward, if the user has a home directory.
pub fn data_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", "steward").map(|d| d.data_local_dir().to_path_buf())
}

pub fn default_db() -> Result<PathBuf> {
    Ok(data_dir()
        .context("no home directory to store data in")?
        .join("steward.db"))
}

/// Probe working directory on Windows. Always under the default data dir, never next to a
/// `--db` file, so a database placed inside a project cannot put probes under that
/// project's rust-toolchain.toml, global.json, package.json or go.mod.
pub fn probe_path(db: &Path) -> PathBuf {
    data_dir()
        .unwrap_or_else(|| db.parent().unwrap_or(Path::new(".")).to_path_buf())
        .join("probe-cwd")
}

/// Empty working directory for probes, so project files cannot change what a tool does.
pub fn probe_dir(db: &Path) -> Result<PathBuf> {
    if cfg!(unix) {
        return Ok(PathBuf::from("/"));
    }
    let dir = probe_path(db);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok(dir)
}

/// What to scan besides the environment steward runs in.
#[derive(Debug, Clone, PartialEq)]
pub struct ScanOptions {
    /// WSL distros to scan by name.
    pub wsl: Vec<String>,
    /// Also scan every running WSL distro except Docker Desktop's.
    pub all_running_wsl: bool,
    /// Stopped distros, named in `wsl`, that may be started for this scan: the user approved
    /// each one (ADR-007). Empty: no distro is started.
    pub allow_start: Vec<String>,
    /// Scans kept per environment.
    pub retention: usize,
}

impl ScanOptions {
    /// The scan the settings describe. A stopped distro is never started from settings:
    /// only an explicit request (`--allow-start`, or the user's answer in the GUI) fills
    /// `allow_start`.
    pub fn from_settings(s: &Settings) -> Self {
        Self {
            wsl: match s.wsl.scan {
                WslScan::Selected => s.wsl.distros.clone(),
                WslScan::None | WslScan::AllRunning => Vec::new(),
            },
            all_running_wsl: s.wsl.scan == WslScan::AllRunning,
            allow_start: Vec::new(),
            retention: s.history.scans_per_environment,
        }
    }
}

/// What happened to one environment during a scan.
pub struct ScanOutcome {
    pub scan_id: i64,
    pub report: ScanReport,
    /// Diff with the previous scan of the environment; `None` for its first scan.
    pub changes: Option<Changes>,
    /// Ids of the report's findings the user marked as expected (with unchanged items).
    pub expected: Vec<String>,
}

pub struct ScanResult {
    /// The environment steward runs in first, then each scanned WSL distro.
    pub outcomes: Vec<ScanOutcome>,
    /// Every WSL distro enumerated on the host.
    pub distros: Vec<WslDistro>,
    pub plan: Vec<(String, Disposition)>,
    pub total_ms: u128,
}

/// Scans this machine and the WSL distros `opts` selects, saves each scan and diffs it with
/// the previous one. Must run on a multi-thread tokio runtime.
pub async fn scan(db: &Path, opts: &ScanOptions) -> Result<ScanResult> {
    let started = Instant::now();
    let mut store = Store::open(db).with_context(|| format!("opening {}", db.display()))?;
    store.set_retention(opts.retention);
    let cwd = probe_dir(db)?;

    let host = scan_host(&HostExec::new(cwd.clone())).await;
    store.save_machine(&host.machine)?;
    let mut outcomes = vec![record(&mut store, host.report)?];

    let mut plan = wsl::plan(
        host.wsl_distros.as_deref(),
        &opts.wsl,
        opts.all_running_wsl,
        &opts.allow_start,
    );
    let mut distros = host.wsl_distros.unwrap_or_default();
    for d in &distros {
        store.save_environment(&wsl::environment(&host.machine.id, d))?;
    }
    for (name, disposition) in &mut plan {
        if *disposition != Disposition::Scan {
            continue;
        }
        // The environments before it took their time, and the probes would start a distro that stopped meanwhile. So the
        // same rule is asked again, with the list as it is now.
        let now = apply::wsl_distros(cwd.clone()).await;
        let again = wsl::plan(
            now.as_deref(),
            std::slice::from_ref(name),
            false,
            &opts.allow_start,
        );
        let again = again
            .into_iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name));
        *disposition = again.map_or(Disposition::NotFound, |(_, d)| d);
        let Some(d) = distros.iter_mut().find(|d| &d.name == name) else {
            continue;
        };
        if let Some(fresh) = now.into_iter().flatten().find(|d| &d.name == name) {
            *d = fresh;
            store.save_environment(&wsl::environment(&host.machine.id, d))?;
        }
        if *disposition != Disposition::Scan {
            continue;
        }
        tracing::info!(distro = %name, running = d.running(), "scanning WSL distro");
        let env = wsl::environment(&host.machine.id, d);
        let report = scan_wsl_distro(&WslExec::new(&d.name, cwd.clone()), env, d.vhdx_bytes).await;
        outcomes.push(record(&mut store, report)?);
    }

    Ok(ScanResult {
        outcomes,
        distros,
        plan,
        total_ms: started.elapsed().as_millis(),
    })
}

/// Scans the one environment an action changed, saves the scan and diffs it with the previous
/// one: the environment steward runs in (`local`), or the WSL distro `selector` names, only when
/// the host's list read right now says it is running. Its probes run off the terminal's Ctrl+C.
/// Must run on a multi-thread tokio runtime.
pub async fn rescan(
    store: &mut Store,
    db: &Path,
    selector: &str,
    local: bool,
    retention: usize,
) -> Result<ScanOutcome> {
    store.set_retention(retention);
    let cwd = probe_dir(db)?;
    if !local {
        let name = selector.strip_prefix("wsl:").unwrap_or(selector);
        let listed = apply::wsl_distros(cwd.clone()).await;
        let d = running_distro(name, listed).map_err(anyhow::Error::msg)?;
        let known = store
            .find_environment(selector)?
            .with_context(|| format!("unknown environment {selector:?}"))?;
        let env = wsl::environment(&known.machine_id, &d);
        let report = scan_wsl_distro(&WslExec::new(&d.name, cwd), env, d.vhdx_bytes).await;
        return record(store, report);
    }
    let host = scan_host(&HostExec::new(cwd).in_own_group()).await;
    store.save_machine(&host.machine)?;
    for d in host.wsl_distros.iter().flatten() {
        store.save_environment(&wsl::environment(&host.machine.id, d))?;
    }
    record(store, host.report)
}

/// The distro to scan after an action, from the host's list read just before: only a running
/// one, since the scan's `wsl.exe` probes would start a stopped distro.
pub fn running_distro(name: &str, listed: Option<Vec<WslDistro>>) -> Result<WslDistro, String> {
    let Some(list) = listed else {
        return Err("not scanned: the list of WSL distros could not be read".into());
    };
    match list.into_iter().find(|d| d.name.eq_ignore_ascii_case(name)) {
        Some(d) if d.running() => Ok(d),
        Some(d) => Err(format!(
            "not scanned: {} is {}; steward never starts a distro",
            d.name, d.state
        )),
        None => Err(format!("not scanned: WSL lists no distro {name}")),
    }
}

fn record(store: &mut Store, report: ScanReport) -> Result<ScanOutcome> {
    let scan_id = store.save_scan(&report)?;
    let previous = store.recent_scans(&report.environment, 2)?;
    let changes = previous.get(1).map(|p| diff(&p.report, &report));
    let marks = store.expected(&report.environment)?;
    let expected = report
        .findings
        .iter()
        .filter(|f| is_expected(f, &marks))
        .map(|f| f.id.clone())
        .collect();
    Ok(ScanOutcome {
        scan_id,
        report,
        changes,
        expected,
    })
}

/// Opens a database that must already exist (read commands never create one).
pub fn open_existing(db: &Path) -> Result<Store> {
    if !db.exists() {
        bail!("no database at {}; run `steward scan` first", db.display());
    }
    Store::open(db).with_context(|| format!("opening {}", db.display()))
}

/// The environment `selector` names and up to `n` of its scans, newest first. Errors when
/// the environment is unknown or has never been scanned.
pub fn latest(store: &Store, selector: &str, n: usize) -> Result<(Environment, Vec<StoredScan>)> {
    let env = known(store, selector)?;
    let scans = store.recent_scans(&env, n)?;
    if scans.is_empty() {
        bail!(
            "{selector} has not been scanned yet; run `steward scan{}`",
            wsl_hint(&env)
        );
    }
    Ok((env, scans))
}

fn known(store: &Store, selector: &str) -> Result<Environment> {
    store
        .find_environment(selector)?
        .with_context(|| format!("unknown environment {selector:?}; see `steward environments`"))
}

/// What the values of an environment's past scans say over time (ADR-036). Errors when there are none.
pub fn performance(store: &Store, selector: &str) -> Result<(Environment, History)> {
    let env = known(store, selector)?;
    let h = history(&store.history(&env)?);
    if h.days == 0 {
        bail!(
            "{selector} has no values of past scans yet; run `steward scan{}`",
            wsl_hint(&env)
        );
    }
    Ok((env, h))
}

fn wsl_hint(env: &Environment) -> String {
    match env.kind {
        EnvKind::Wsl => format!(" --wsl {}", env.name),
        EnvKind::Host => String::new(),
    }
}

/// One environment with its latest scan's OS and, for WSL distros, the virtual disk file
/// size and the space df reports as used on the root filesystem.
pub type EnvironmentRow = (EnvironmentSummary, Option<OsInfo>, Option<(u64, u64)>);

pub fn environment_rows(store: &Store) -> Result<Vec<EnvironmentRow>> {
    let mut rows = Vec::new();
    for s in store.environments()? {
        let latest = store.recent_scans(&s.environment, 1)?.into_iter().next();
        let Some(r) = latest.map(|x| x.report) else {
            rows.push((s, None, None));
            continue;
        };
        let disk = wsl_disk(&r);
        rows.push((s, r.os, disk));
    }
    Ok(rows)
}

/// A WSL distro scan's virtual disk file size and the space df reports as used on its root
/// filesystem. `None` for other scans and for scans before M3, which did not record the used
/// space.
pub fn wsl_disk(r: &ScanReport) -> Option<(u64, u64)> {
    let vhdx = r.resources.wsl_vhdx_bytes?;
    let root = r.resources.disks.iter().find(|d| d.mount == "/")?;
    Some((vhdx, root.used_bytes?))
}

/// Findings of a scan split into those that need attention and those the user marked as
/// expected (with unchanged items).
pub fn split_expected(
    store: &Store,
    env: &Environment,
    findings: &[Finding],
) -> Result<(Vec<Finding>, Vec<Finding>)> {
    let marks = store.expected(env)?;
    Ok(findings
        .iter()
        .cloned()
        .partition(|f| !is_expected(f, &marks)))
}

/// Deletes the database (with its WAL files) and the probe directory when it is empty.
/// Returns what was deleted.
pub fn delete_data(db: &Path) -> Result<Vec<PathBuf>> {
    let mut deleted = Vec::new();
    for suffix in ["", "-wal", "-shm"] {
        let mut p = db.as_os_str().to_owned();
        p.push(suffix);
        let p = PathBuf::from(p);
        if p.exists() {
            std::fs::remove_file(&p).with_context(|| format!("deleting {}", p.display()))?;
            deleted.push(p);
        }
    }
    let probe = probe_path(db);
    // remove_dir only succeeds on an empty directory, so nothing else is ever removed.
    if probe.is_dir() && std::fs::remove_dir(&probe).is_ok() {
        deleted.push(probe);
    }
    Ok(deleted)
}

/// The desktop window's application id, and its name. On Windows the first system notification
/// registers the id under [`NOTIFICATION_KEY`].
pub const APP_ID: &str = "steward.gui";
pub const APP_NAME: &str = "steward";

/// Where Windows keeps the window's notification registration, under HKEY_CURRENT_USER.
pub const NOTIFICATION_KEY: &str = r"Software\Classes\AppUserModelId\steward.gui";

/// Removes the window's notification registration on Windows when `db` is the default
/// database, and only when the key names steward, so another program's key is never touched.
/// Another database (tests, a copy) leaves the registry alone. Returns what was removed.
pub fn delete_notification_registration(db: &Path) -> Result<Option<String>> {
    #[cfg(windows)]
    {
        if default_db().ok().as_deref() != Some(db) {
            return Ok(None);
        }
        delete_registration(NOTIFICATION_KEY)
    }
    #[cfg(not(windows))]
    {
        let _ = db;
        Ok(None)
    }
}

#[cfg(windows)]
fn delete_registration(key: &str) -> Result<Option<String>> {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let name = match hkcu.open_subkey(key) {
        Ok(k) => k.get_value::<String, _>("DisplayName").ok(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading HKCU\\{key}")),
    };
    if name.as_deref() != Some(APP_NAME) {
        return Ok(None);
    }
    hkcu.delete_subkey_all(key)
        .with_context(|| format!("deleting HKCU\\{key}"))?;
    Ok(Some(format!("HKCU\\{key}")))
}

/// Everything the store holds as one JSON document: machines, for every environment its
/// summary, its retained scans (newest first, with components and findings), its
/// expected findings and what the history keeps of its scans (oldest first), the stored answers of online sources and their failed attempts, the action
/// history in the order it was recorded, and the last reading of each registered repository that
/// `repos` still allows with its expected findings, and the snapshots of the configuration files
/// `files` registers.
pub fn export(store: &Store, repos: &repos::Repositories, files: &files::Files) -> Result<Value> {
    let summaries = store.environments()?;
    let mut machines = Vec::new();
    let mut environments = Vec::new();
    for s in &summaries {
        let env = &s.environment;
        if !machines
            .iter()
            .any(|m: &Value| m["id"] == env.machine_id.as_str())
            && let Some(m) = store.machine(&env.machine_id)?
        {
            machines.push(serde_json::to_value(m)?);
        }
        // Every retained scan: the limit only has to exceed the retention.
        let scans: Vec<Value> = store
            .recent_scans(env, usize::MAX >> 1)?
            .into_iter()
            .map(|s| {
                let r = s.report;
                json!({
                    "id": s.id,
                    "started_at": format_utc(r.started_at_ms),
                    "duration_ms": r.duration_ms,
                    "os": r.os,
                    "resources": r.resources,
                    "capabilities": r.capabilities,
                    "components": r.components,
                    "findings": r.findings,
                    "tool_search": r.tool_search,
                })
            })
            .collect();

        environments.push(json!({
            "selector": env.selector(),
            "environment": env,
            "last_seen": format_utc(s.last_seen_ms),
            "scan_count": s.scan_count,
            "last_scan": s.last_scan_ms.map(format_utc),
            "scans": scans,
            "expected_findings": marks_json(store.expected(env)?),
            "history": history_json(store, env)?,
        }));
    }
    let evidence: Vec<Value> = store
        .all_evidence()?
        .into_iter()
        .map(|e| {
            let mut v = serde_json::to_value(&e)?;
            v["retrieved_at"] = json!(format_utc(e.retrieved_at_ms));
            Ok(v)
        })
        .collect::<Result<_>>()?;
    let failed: Vec<Value> = store
        .all_failed_attempts()?
        .into_iter()
        .map(|f| {
            json!({
                "source": f.source,
                "url": f.url,
                "subject": f.subject,
                "why": f.why,
                "failed_at": format_utc(f.failed_at_ms),
                "asked": f.asked,
            })
        })
        .collect();
    let actions: Vec<Value> = store.action_history()?.iter().map(action_json).collect();

    let repositories: Vec<Value> = store
        .readings()?
        .into_iter()
        .filter(|r| repos.allows(r))
        .map(|r| {
            Ok(json!({
                "environment": r.environment,
                "path": r.path,
                "read_at": format_utc(r.read_at_ms),
                "reading": r.reading,
                "expected_findings": marks_json(store.expected_in(&r.environment, &r.path)?),
            }))
        })
        .collect::<Result<_>>()?;
    let config_files: Vec<Value> = files
        .list
        .iter()
        .map(|f| {
            let mut v = json!(f);
            let snapshots = files.snapshots(Some(store), f)?;
            v["snapshots"] = snapshots.iter().map(files::snapshot_json).collect();
            Ok(v)
        })
        .collect::<Result<_>>()?;
    Ok(json!({
        "steward_version": env!("CARGO_PKG_VERSION"),
        "schema_version": store.schema_version()?,
        "exported_at": format_utc(now_ms()),
        "machines": machines,
        "environments": environments,
        "evidence": evidence,
        "failed_attempts": failed,
        "actions": actions,
        "repositories": repositories,
        "config_files": config_files,
    }))
}

fn history_json(store: &Store, env: &Environment) -> Result<Vec<Value>> {
    let one = |s: &Sample| {
        let mut v = serde_json::to_value(s)?;
        v["started_at"] = json!(format_utc(s.at_ms));
        Ok(v)
    };
    store.history(env)?.iter().map(one).collect()
}

/// One row of the action history as JSON, for the export and `steward history --json`.
pub fn action_json(e: &ActionEvent) -> Value {
    json!({
        "id": e.id,
        "action_id": e.action_id,
        "state": e.state.as_str(),
        "at": format_utc(e.at_ms),
        "machine": e.machine,
        "environment": e.environment,
        "key": e.key,
        "manager": e.manager,
        "package": e.package,
        "installed": e.installed,
        "target": e.target,
        "argv": e.argv,
        "exit_code": e.exit_code,
        "duration_ms": e.duration_ms,
        "detail": e.detail,
    })
}

fn marks_json(marks: Vec<(String, Vec<String>)>) -> Vec<Value> {
    let one = |(id, items)| json!({ "finding_id": id, "items": items });
    marks.into_iter().map(one).collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

    use super::*;
    use steward_core::{Hardware, Machine, Severity};

    fn finding(id: &str, items: &[&str]) -> Finding {
        Finding {
            id: id.into(),
            severity: Severity::Notice,
            summary: format!("{id} summary"),
            items: items.iter().map(|i| i.to_string()).collect(),
        }
    }

    fn store_with_scans(dir: &tempfile::TempDir) -> (Store, Environment) {
        let mut store = Store::open(&dir.path().join("steward.db")).unwrap();
        store
            .save_machine(&Machine {
                id: "m1".into(),
                identity_stable: true,
                hostname: Some("box".into()),
                hardware: Hardware::default(),
            })
            .unwrap();
        let env = Environment::host("m1");
        for i in 0..2 {
            store
                .save_scan(&ScanReport {
                    environment: env.clone(),
                    started_at_ms: i,
                    duration_ms: 1,
                    os: None,
                    resources: Default::default(),
                    capabilities: Vec::new(),
                    components: Vec::new(),
                    findings: vec![
                        finding("path.missing_entries", &["C:\\gone (missing)"]),
                        finding("tools.multiple_installations", &["node: a, b"]),
                    ],
                    tool_search: None,
                })
                .unwrap();
        }
        (store, env)
    }

    #[test]
    fn options_follow_the_settings_and_never_start_a_distro() {
        let mut s = Settings::default();
        let o = ScanOptions::from_settings(&s);
        assert_eq!(
            o,
            ScanOptions {
                wsl: Vec::new(),
                all_running_wsl: false,
                allow_start: Vec::new(),
                retention: steward_store::RETENTION,
            }
        );
        s.wsl.scan = WslScan::AllRunning;
        s.wsl.distros = vec!["Debian".into()];
        s.wsl.stopped = settings::Stopped::Ask;
        s.history.scans_per_environment = 7;
        let o = ScanOptions::from_settings(&s);
        assert!(o.all_running_wsl && o.wsl.is_empty() && o.allow_start.is_empty());
        assert_eq!(o.retention, 7);
        s.wsl.scan = WslScan::Selected;
        let o = ScanOptions::from_settings(&s);
        assert!(!o.all_running_wsl && o.allow_start.is_empty());
        assert_eq!(o.wsl, ["Debian"]);
    }

    #[test]
    fn expected_findings_are_split_out_until_their_items_change() {
        let dir = tempfile::tempdir().unwrap();
        let (store, env) = store_with_scans(&dir);
        let (_, scans) = latest(&store, "host", 1).unwrap();
        let findings = &scans[0].report.findings;
        store.mark_expected(&env, &findings[1]).unwrap();

        let (open, expected) = split_expected(&store, &env, findings).unwrap();
        assert_eq!(open, [findings[0].clone()]);
        assert_eq!(expected, [findings[1].clone()]);

        let mut changed = findings.clone();
        changed[1].items.push("node: c".into());
        let (open, expected) = split_expected(&store, &env, &changed).unwrap();
        assert_eq!(open.len(), 2, "a changed finding needs attention again");
        assert!(expected.is_empty());
    }

    #[test]
    fn export_holds_every_scan_and_mark() {
        let dir = tempfile::tempdir().unwrap();
        let (mut store, env) = store_with_scans(&dir);
        store
            .mark_expected(&env, &finding("path.missing_entries", &["x"]))
            .unwrap();
        store
            .save_failed_attempts(&[steward_store::FailedAttempt {
                source: "npm".into(),
                url: "https://registry.npmjs.org/lodash".into(),
                subject: steward_core::evidence::Subject::new("npm", "lodash", ""),
                why: "HTTP 500".into(),
                failed_at_ms: 0,
                asked: false,
            }])
            .unwrap();
        let row = |state, at_ms| ActionEvent {
            id: 0,
            action_id: "0123456789ab".into(),
            state,
            at_ms,
            machine: "box".into(),
            environment: "host".into(),
            key: "npm:C:\\n\\npm.cmd:semver".into(),
            manager: "npm".into(),
            package: "semver".into(),
            installed: "7.6.2".into(),
            target: "7.6.3".into(),
            argv: vec!["C:\\n\\npm.cmd".into(), "install".into()],
            exit_code: None,
            duration_ms: None,
            detail: None,
        };
        use steward_store::ActionState::{Approved, Refused};
        store.record_action(&row(Approved, 0)).unwrap();
        store
            .record_action(&ActionEvent {
                detail: Some("semver is at 7.6.3, not 7.6.2".into()),
                ..row(Refused, 1000)
            })
            .unwrap();
        for path in ["/code/x", "/code/withdrawn", "/code/removed"] {
            store
                .save_reading(&steward_store::StoredReading {
                    environment: "host".into(),
                    path: path.into(),
                    read_at_ms: 0,
                    reading: Default::default(),
                })
                .unwrap();
            let marked = finding("project.node", &[path]);
            store.mark_expected_in("host", path, &marked).unwrap();
        }
        let entry = |path: &str, kind| repos::Repository {
            name: "x".into(),
            environment: "host".into(),
            path: path.into(),
            kind,
            read_offline: false,
            public_npm_registry: false,
            public_pypi: false,
            public_go_modules: false,
            public_github_actions: false,
            public_scopes: Vec::new(),
        };
        let registered = repos::Repositories {
            list: vec![
                entry("/code/x", repos::Kind::Personal),
                entry("/code/withdrawn", repos::Kind::Professional),
            ],
            exists: true,
        };
        let doc = export(&store, &registered, &files::Files::default()).unwrap();
        assert_eq!(doc["schema_version"], 17);
        assert_eq!(
            doc["repositories"],
            json!([{
                "environment": "host",
                "path": "/code/x",
                "read_at": "1970-01-01T00:00:00Z",
                "reading": { "projects": [], "left_out": [], "own_scopes": [], "scopes_unknown": false,
                    "module_owners_unknown": false, "reader": steward_core::repo::READER, "demands": null },
                "expected_findings": [{ "finding_id": "project.node", "items": ["/code/x"] }],
            }])
        );
        let actions = doc["actions"].as_array().unwrap();
        assert_eq!(actions.len(), 2);
        assert_eq!(
            actions[1],
            json!({
                "id": actions[1]["id"],
                "action_id": "0123456789ab",
                "state": "refused",
                "at": "1970-01-01T00:00:01Z",
                "machine": "box",
                "environment": "host",
                "key": "npm:C:\\n\\npm.cmd:semver",
                "manager": "npm",
                "package": "semver",
                "installed": "7.6.2",
                "target": "7.6.3",
                "argv": ["C:\\n\\npm.cmd", "install"],
                "exit_code": null,
                "duration_ms": null,
                "detail": "semver is at 7.6.3, not 7.6.2",
            })
        );
        assert_eq!(actions[0]["state"], "approved", "in the order recorded");
        assert_eq!(
            doc["failed_attempts"],
            json!([{
                "source": "npm",
                "url": "https://registry.npmjs.org/lodash",
                "subject": { "ecosystem": "npm", "package": "lodash", "version": "" },
                "why": "HTTP 500",
                "failed_at": "1970-01-01T00:00:00Z",
                "asked": false,
            }])
        );
        assert_eq!(doc["machines"][0]["hostname"], "box");
        let host = &doc["environments"][0];
        assert_eq!(host["selector"], "host");
        let scans = host["scans"].as_array().unwrap();
        assert_eq!(scans.len(), 2);
        assert!(
            scans[0]["id"].as_i64() > scans[1]["id"].as_i64(),
            "newest first"
        );
        assert_eq!(scans[0]["findings"].as_array().unwrap().len(), 2);
        let kept = host["history"].as_array().unwrap();
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0]["started_at"], "1970-01-01T00:00:00Z");
        assert_eq!(
            (&kept[0]["took_ms"], &kept[0]["installation"]),
            (&json!(1), &json!("host"))
        );
        assert_eq!(
            host["expected_findings"],
            json!([{ "finding_id": "path.missing_entries", "items": ["x"] }])
        );
    }

    /// What the history keeps longer than the scans is exported too.
    #[test]
    fn an_export_has_the_values_of_scans_that_are_gone() {
        let dir = tempfile::tempdir().unwrap();
        let (mut store, env) = store_with_scans(&dir);
        store.set_retention(1);
        let (_, scans) = latest(&store, "host", 1).unwrap();
        for day in 1..4 {
            let started_at_ms = day * 86_400_000;
            let scan = ScanReport {
                started_at_ms,
                ..scans[0].report.clone()
            };
            store.save_scan(&scan).unwrap();
        }
        let none = (repos::Repositories::default(), files::Files::default());
        let doc = export(&store, &none.0, &none.1).unwrap();
        let host = &doc["environments"][0];
        assert_eq!(host["scans"].as_array().unwrap().len(), 1);
        let days: Vec<&str> = host["history"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|k| k["started_at"].as_str()?.split('T').next())
            .collect();
        assert_eq!(
            days,
            ["1970-01-01", "1970-01-02", "1970-01-03", "1970-01-04"]
        );
        assert_eq!(performance(&store, "host").unwrap().1.days, 4);
        store
            .save_environment(&Environment::wsl(&env.machine_id, "Debian"))
            .unwrap();
        let e = performance(&store, "wsl:Debian").unwrap_err().to_string();
        assert!(e.contains("run `steward scan --wsl Debian`"), "{e}");
    }

    /// After an action the distro is scanned only when the list read just then says it runs:
    /// a distro terminated meanwhile is never started again by the scan's probes.
    #[test]
    fn only_a_distro_running_now_is_scanned_after_an_action() {
        let d = |name: &str, state: &str| WslDistro {
            name: name.into(),
            state: state.into(),
            ..WslDistro::default()
        };
        let listed = || Some(vec![d("Ubuntu-26.04", "Stopped"), d("Debian", "Running")]);
        assert_eq!(running_distro("debian", listed()).unwrap().name, "Debian");
        assert_eq!(
            running_distro("Ubuntu-26.04", listed()).unwrap_err(),
            "not scanned: Ubuntu-26.04 is Stopped; steward never starts a distro"
        );
        assert_eq!(
            running_distro("Arch", listed()).unwrap_err(),
            "not scanned: WSL lists no distro Arch"
        );
        assert_eq!(
            running_distro("Debian", None).unwrap_err(),
            "not scanned: the list of WSL distros could not be read"
        );
    }

    #[test]
    fn delete_data_removes_the_database_files() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("steward.db");
        drop(store_with_scans(&dir));
        let deleted = delete_data(&db).unwrap();
        assert!(deleted.contains(&db));
        assert!(!db.exists());
    }
}
