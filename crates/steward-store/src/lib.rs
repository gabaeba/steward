//! Local SQLite persistence. All SQL is parameterized; schema changes are ordered migrations
//! tracked with `PRAGMA user_version`.

use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, ErrorCode, OptionalExtension, TransactionBehavior, params};
use steward_core::config::{self, Filtered, Format, again};
use steward_core::evidence::{Evidence, EvidenceKind, Subject};
use steward_core::history::{Sample, day};
use steward_core::repo::Reading;
use steward_core::text::now_ms;
use steward_core::version::Scheme;
use steward_core::{
    CandidateVersion, Component, ComponentKind, EnvKind, Environment, Finding, Hardware, Machine,
    ScanReport,
};

/// Default number of scans kept per environment; older ones are deleted with their
/// components. See [`Store::set_retention`].
pub const RETENTION: usize = 50;

const MIGRATIONS: &[&str] = &[
    // v1 (Phase 1).
    r#"
CREATE TABLE machines (
    id TEXT PRIMARY KEY,
    hostname TEXT,
    identity_stable INTEGER NOT NULL,
    hardware TEXT NOT NULL,
    first_seen INTEGER NOT NULL,
    last_seen INTEGER NOT NULL
);
CREATE TABLE environments (
    id TEXT PRIMARY KEY,
    machine_id TEXT NOT NULL REFERENCES machines(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    attributes TEXT NOT NULL,
    first_seen INTEGER NOT NULL,
    last_seen INTEGER NOT NULL
);
CREATE TABLE scans (
    id INTEGER PRIMARY KEY,
    environment_id TEXT NOT NULL REFERENCES environments(id) ON DELETE CASCADE,
    started_at INTEGER NOT NULL,
    duration_ms INTEGER NOT NULL,
    os TEXT,
    resources TEXT NOT NULL,
    capabilities TEXT NOT NULL,
    findings TEXT NOT NULL
);
CREATE INDEX scans_by_environment ON scans(environment_id, id);
CREATE TABLE components (
    scan_id INTEGER NOT NULL REFERENCES scans(id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    version TEXT,
    source TEXT NOT NULL,
    install_hint TEXT,
    location TEXT,
    canonical TEXT,
    publisher TEXT,
    PRIMARY KEY (scan_id, key)
);
"#,
    // v2 (Phase 2, M1): package identity and version scheme (ADR-020). Rows written by v1
    // get what can be derived from their source; Debian source packages and macOS bundle
    // ids were not recorded, so those stay NULL until the next scan.
    r#"
ALTER TABLE components ADD COLUMN ecosystem TEXT;
ALTER TABLE components ADD COLUMN package_id TEXT;
ALTER TABLE components ADD COLUMN package_version TEXT;
ALTER TABLE components ADD COLUMN scheme TEXT;
UPDATE components SET ecosystem = 'deb', scheme = 'debian' WHERE source = 'packages.dpkg';
UPDATE components SET ecosystem = 'rpm', package_id = name, scheme = 'rpm' WHERE source = 'packages.rpm';
UPDATE components SET ecosystem = 'pacman', package_id = name WHERE source = 'packages.pacman';
UPDATE components SET ecosystem = 'flatpak', package_id = name WHERE source = 'packages.flatpak';
UPDATE components SET ecosystem = 'snap', package_id = name WHERE source = 'packages.snap';
UPDATE components SET ecosystem = 'windows-registry', scheme = 'dotted',
    package_id = substr(key, instr(substr(key, 5), ':') + 5)
    WHERE source = 'apps.registry' AND key LIKE 'reg:%:%';
UPDATE components SET ecosystem = 'macos-bundle', scheme = 'dotted' WHERE source = 'apps.bundles';
UPDATE components SET scheme = 'dotted' WHERE source = 'tools';
"#,
    // v3 (Phase 2, M3): update candidates known offline (ADR-019). No backfill: older scans
    // did not read them.
    r#"
ALTER TABLE components ADD COLUMN candidate_version TEXT;
ALTER TABLE components ADD COLUMN candidate_origin TEXT;
ALTER TABLE components ADD COLUMN candidate_as_of INTEGER;
"#,
    // v4 (Phase 2, M4): findings the user marked as expected, with the finding's sorted items
    // at that time as a JSON array. A mark applies only while the items are unchanged.
    r#"
CREATE TABLE expected_findings (
    environment_id TEXT NOT NULL REFERENCES environments(id) ON DELETE CASCADE,
    finding_id TEXT NOT NULL,
    items TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (environment_id, finding_id)
);
"#,
    // v5 (Phase 2, M5): answers of online sources (ADR-021). One row per question (url and
    // subject), replaced by a newer answer. A later change to the shape of `facts` must delete
    // the rows it concerns in its migration: every one can be asked again, but a 304 would keep
    // old facts.
    r#"
CREATE TABLE evidence (
    id INTEGER PRIMARY KEY,
    source TEXT NOT NULL,
    kind TEXT NOT NULL,
    url TEXT NOT NULL,
    ecosystem TEXT NOT NULL,
    package TEXT NOT NULL,
    version TEXT NOT NULL,
    facts TEXT NOT NULL,
    text TEXT,
    http_status INTEGER NOT NULL,
    content_sha256 TEXT NOT NULL,
    etag TEXT,
    last_modified TEXT,
    retrieved_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    UNIQUE (url, ecosystem, package, version)
);
-- Scans made before v5 gave every language and dpkg package its public ecosystem, also the
-- private ones. An online check must not use them.
ALTER TABLE scans ADD COLUMN origins_known INTEGER NOT NULL DEFAULT 0;
"#,
    // v6 (Phase 2, M5): registry answers also name the project's repository. Stored ones do
    // not, and a 304 would keep them that way.
    "DELETE FROM evidence;",
    // v7 (Phase 2, M6): endoflife.date's answers also say when a release line started. The
    // other sources' facts did not change.
    "DELETE FROM evidence WHERE source = 'endoflife';",
    // v8 (Phase 2, M7): questions of an online check that got no answer, one row per question as
    // in `evidence`, replaced by a later failure and deleted by an answer.
    r#"
CREATE TABLE failed_attempts (
    source TEXT NOT NULL,
    url TEXT NOT NULL,
    ecosystem TEXT NOT NULL,
    package TEXT NOT NULL,
    version TEXT NOT NULL,
    why TEXT NOT NULL,
    failed_at INTEGER NOT NULL,
    asked INTEGER NOT NULL,
    PRIMARY KEY (url, ecosystem, package, version)
);
"#,
    // v9 (Phase 3, pass 2): the history of maintenance actions (ADR-029 item 9). Append-only and
    // never pruned; no foreign key, since retention prunes scans and environments.
    r#"
CREATE TABLE action_history (
    id INTEGER PRIMARY KEY,
    action_id TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN
        ('approved','cancelled','refused','started','verified','failed','interrupted')),
    at INTEGER NOT NULL,
    machine TEXT NOT NULL,
    environment TEXT NOT NULL,
    key TEXT NOT NULL,
    manager TEXT NOT NULL,
    package TEXT NOT NULL,
    installed TEXT NOT NULL,
    target TEXT NOT NULL,
    argv TEXT NOT NULL,
    exit_code INTEGER,
    duration_ms INTEGER,
    detail TEXT
);
CREATE INDEX action_history_action ON action_history (action_id);
CREATE TRIGGER action_history_no_update BEFORE UPDATE ON action_history
BEGIN SELECT RAISE(ABORT, 'the action history is append-only'); END;
CREATE TRIGGER action_history_no_delete BEFORE DELETE ON action_history
BEGIN SELECT RAISE(ABORT, 'the action history is append-only'); END;
-- INSERT OR REPLACE deletes the conflicting row without firing delete triggers (recursive
-- triggers are off), so an insert onto an existing id is refused too.
CREATE TRIGGER action_history_no_replace BEFORE INSERT ON action_history
WHEN EXISTS (SELECT 1 FROM action_history WHERE id = NEW.id)
BEGIN SELECT RAISE(ABORT, 'the action history is append-only'); END;
"#,
    // v10 (Phase 4, milestone 1): the last reading of each registered repository (ADR-031), a
    // `steward_core::repo::Reading` as JSON.
    r#"
CREATE TABLE repository_readings (
    environment TEXT NOT NULL,
    path TEXT NOT NULL,
    read_at INTEGER NOT NULL,
    report TEXT NOT NULL,
    PRIMARY KEY (environment, path)
);
"#,
    // v11 (Phase 4, milestone 2): registry answers hold up to 1,000 releases and say when that is not
    // all; a 304 would keep the short lists. Readings say which npm packages are in the scope of the
    // repository's own; one without that would call them public.
    r#"
DELETE FROM evidence WHERE source IN ('npm', 'crates.io', 'pypi', 'go-proxy', 'chocolatey');
DELETE FROM repository_readings;
"#,
    // v12 (Phase 4, milestone 3): how a scan looked for tools, NULL in older ones, and the findings of a
    // repository marked as expected (ADR-033). They go with its reading, so deleting the readings in a
    // later migration deletes them too. Older readings stay: they say which npm scopes are private, and
    // what they do not say reads as not known.
    r#"
ALTER TABLE scans ADD COLUMN tool_search TEXT;
CREATE TABLE expected_repository_findings (
    environment TEXT NOT NULL,
    path TEXT NOT NULL,
    finding_id TEXT NOT NULL,
    items TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (environment, path, finding_id),
    FOREIGN KEY (environment, path) REFERENCES repository_readings (environment, path)
        ON DELETE CASCADE
);
"#,
    // v13 (Phase 4, milestone 4): snapshots of registered configuration files (ADR-035). `text` is
    // `steward_core::config::Filtered` as stored, `filter` the filter it went through (`config::version`), `format` its
    // `Format` as JSON.
    r#"
CREATE TABLE config_snapshots (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    environment TEXT NOT NULL,
    path TEXT NOT NULL,
    taken_at INTEGER NOT NULL,
    format TEXT NOT NULL,
    text TEXT NOT NULL,
    filter INTEGER NOT NULL
);
CREATE INDEX config_snapshots_by_file ON config_snapshots (environment, path, id);
"#,
    // v14 (Phase 4, milestone 5): what is kept of a scan longer than the scan itself (ADR-036). `sample` is a
    // `steward_core::history::Sample` as JSON, `day` its `history::day`. No foreign key: retention deletes scans and
    // must not reach this. [`fill_history`] then fills it from the scans that are there.
    r#"
CREATE TABLE scan_history (
    id INTEGER PRIMARY KEY,
    environment_id TEXT NOT NULL,
    scan_id INTEGER NOT NULL,
    started_at INTEGER NOT NULL,
    day INTEGER NOT NULL,
    sample TEXT NOT NULL
);
CREATE INDEX scan_history_by_environment ON scan_history (environment_id, day, id, scan_id);
"#,
    // v15 (Phase 4, milestone 6): no change of a table. Readings name managers an earlier steward cannot read, and
    // it now says so (ADR-037). The stored ones stay, since they say which npm scopes are private, and the lack of
    // `Reading::reader` marks them.
    "",
    // v16 (Phase 4, milestone 6b): no change of a table, for the same reason: readings can name GitHub Actions and Docker (ADR-038).
    "",
    // v17 (Phase 5, milestone 3): no change of a table. An answer can say what a crate asks of others, which an earlier
    // steward cannot read (ADR-040). What it did not look for in the stored answers is asked for again, whole, when a plan
    // needs it.
    "",
];

/// The schema whose migration ends with [`fill_history`].
const HISTORY_SCHEMA: i64 = 14;

/// Days with a scan that the history of an environment keeps, about five years of one scan a day.
pub const HISTORY_DAYS: usize = 1825;

/// Which steward makes the scans that are stored. A debug build does the same work more slowly.
const STEWARD: &str = if cfg!(debug_assertions) {
    concat!(env!("CARGO_PKG_VERSION"), " (debug)")
} else {
    env!("CARGO_PKG_VERSION")
};

/// Longest reason kept for a failed attempt, as for other one-line texts (docs/SECURITY.md).
const MAX_WHY: usize = 500;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("stored JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error(
        "database schema version {found} is newer than this steward supports ({supported}); upgrade steward"
    )]
    TooNew { found: i64, supported: i64 },
    #[error("unexpected stored value: {0}")]
    Corrupt(String),
}

pub type Result<T> = std::result::Result<T, StoreError>;

#[derive(Debug, Clone, PartialEq)]
pub struct StoredScan {
    pub id: i64,
    /// False for a scan made before steward told private packages from public ones (v5).
    pub origins_known: bool,
    pub report: ScanReport,
}

/// A question of an online check that got no answer.
#[derive(Debug, Clone, PartialEq)]
pub struct FailedAttempt {
    pub source: String,
    pub url: String,
    pub subject: Subject,
    /// The source's error text or steward's own, already cleaned. Stored cut to 500 bytes.
    pub why: String,
    pub failed_at_ms: i64,
    /// The request was sent. False when the check had already given up on the source or used
    /// its share of requests.
    pub asked: bool,
}

/// Where an action stands. Every approval ends in one of the last five states, or stays open
/// until recovery marks it interrupted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionState {
    Approved,
    Cancelled,
    Refused,
    Started,
    Verified,
    Failed,
    Interrupted,
}

impl ActionState {
    pub const ALL: [Self; 7] = [
        Self::Approved,
        Self::Cancelled,
        Self::Refused,
        Self::Started,
        Self::Verified,
        Self::Failed,
        Self::Interrupted,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Approved => "approved",
            Self::Cancelled => "cancelled",
            Self::Refused => "refused",
            Self::Started => "started",
            Self::Verified => "verified",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|x| x.as_str() == s)
    }
}

/// One row of the action history: the action's full identity, its state and when.
#[derive(Debug, Clone, PartialEq)]
pub struct ActionEvent {
    /// Assigned by the store; ignored by [`Store::record_action`].
    pub id: i64,
    pub action_id: String,
    pub state: ActionState,
    pub at_ms: i64,
    pub machine: String,
    /// The selector: `host` or `wsl:<distro>`.
    pub environment: String,
    pub key: String,
    pub manager: String,
    pub package: String,
    pub installed: String,
    pub target: String,
    /// The exact command.
    pub argv: Vec<String>,
    pub exit_code: Option<i32>,
    pub duration_ms: Option<i64>,
    /// Cleaned and cut to 500 bytes when stored.
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EnvironmentSummary {
    pub environment: Environment,
    pub last_seen_ms: i64,
    pub scan_count: i64,
    pub last_scan_ms: Option<i64>,
}

/// The last reading of one registered repository.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredReading {
    /// The selector: `host` or `wsl:<distro>`.
    pub environment: String,
    pub path: String,
    pub read_at_ms: i64,
    pub reading: Reading,
}

/// One snapshot of a registered configuration file.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredSnapshot {
    pub id: i64,
    pub taken_at_ms: i64,
    pub format: Format,
    /// Filtered again on the way out of the database, so what an earlier steward let through is not in it.
    pub text: Filtered,
}

/// The snapshots of one file, without their text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotFile {
    pub environment: String,
    pub path: String,
    pub count: usize,
    /// The id of the newest, and when it was taken.
    pub newest: i64,
    pub newest_ms: i64,
}

pub struct Store {
    conn: Connection,
    retention: usize,
}

impl Store {
    /// Opens or creates the database, creating the parent directory (mode 0700 on unix) and
    /// applying pending migrations. Refuses databases written by a newer steward.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            create_private_dir(dir)?;
        }
        let mut conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "foreign_keys", true)?;
        // What is deleted is overwritten: a snapshot can hold a secret steward did not recognize.
        conn.pragma_update(None, "secure_delete", true)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        migrate(&mut conn, MIGRATIONS)?;
        Ok(Self {
            conn,
            retention: RETENTION,
        })
    }

    /// Scans kept per environment from the next [`Store::save_scan`] on (at least 1, so the
    /// scan just saved is never deleted). Defaults to [`RETENTION`].
    pub fn set_retention(&mut self, scans: usize) {
        self.retention = scans.max(1);
    }

    pub fn schema_version(&self) -> Result<i64> {
        Ok(self
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))?)
    }

    pub fn save_machine(&self, m: &Machine) -> Result<()> {
        let now = now_ms();
        self.conn.execute(
            "INSERT INTO machines (id, hostname, identity_stable, hardware, first_seen, last_seen)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)
             ON CONFLICT(id) DO UPDATE SET hostname = ?2, identity_stable = ?3, hardware = ?4, last_seen = ?5",
            params![m.id, m.hostname, m.identity_stable, serde_json::to_string(&m.hardware)?, now],
        )?;
        Ok(())
    }

    pub fn machine(&self, id: &str) -> Result<Option<Machine>> {
        self.conn
            .query_row(
                "SELECT id, hostname, identity_stable, hardware FROM machines WHERE id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, String>(3)?)),
            )
            .optional()?
            .map(|(id, hostname, identity_stable, hw)| {
                Ok(Machine {
                    id,
                    hostname,
                    identity_stable,
                    hardware: serde_json::from_str(&hw)?,
                })
            })
            .transpose()
    }

    /// Records an environment (for example a WSL distro that was enumerated but not scanned).
    /// The machine must have been saved first.
    pub fn save_environment(&self, env: &Environment) -> Result<()> {
        upsert_environment(&self.conn, env)
    }

    /// Stores a scan with its components and what the history keeps of it in one transaction, then applies
    /// retention to both.
    pub fn save_scan(&mut self, report: &ScanReport) -> Result<i64> {
        let tx = self.conn.transaction()?;
        upsert_environment(&tx, &report.environment)?;
        tx.execute(
            "INSERT INTO scans (environment_id, started_at, duration_ms, os, resources, capabilities, findings,
                                tool_search, origins_known)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1)",
            params![
                report.environment.id,
                report.started_at_ms,
                i64::try_from(report.duration_ms).unwrap_or(i64::MAX),
                report.os.as_ref().map(serde_json::to_string).transpose()?,
                serde_json::to_string(&report.resources)?,
                serde_json::to_string(&report.capabilities)?,
                serde_json::to_string(&report.findings)?,
                report.tool_search.as_ref().map(serde_json::to_string).transpose()?,
            ],
        )?;
        let scan_id = tx.last_insert_rowid();
        {
            // Keys are unique per scan; if discovery ever repeats one, the first wins.
            let mut stmt = tx.prepare(
                "INSERT OR IGNORE INTO components
                 (scan_id, key, kind, name, version, source, install_hint, location, canonical,
                  publisher, ecosystem, package_id, package_version, scheme,
                  candidate_version, candidate_origin, candidate_as_of)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
            )?;
            for c in &report.components {
                let cand = c.candidate.as_ref();
                stmt.execute(params![
                    scan_id,
                    c.key,
                    c.kind.as_str(),
                    c.name,
                    c.version,
                    c.source,
                    c.install_hint,
                    c.location,
                    c.canonical,
                    c.publisher,
                    c.ecosystem,
                    c.package_id,
                    c.package_version,
                    c.scheme.map(Scheme::as_str),
                    cand.map(|x| &x.version),
                    cand.and_then(|x| x.origin.as_ref()),
                    cand.and_then(|x| x.as_of_ms),
                ])?;
            }
        }
        tx.execute(
            "DELETE FROM scans WHERE environment_id = ?1 AND id NOT IN
             (SELECT id FROM scans WHERE environment_id = ?1 ORDER BY id DESC LIMIT ?2)",
            params![report.environment.id, self.retention as i64],
        )?;
        let hardware: Option<String> = tx
            .query_row(
                "SELECT hardware FROM machines WHERE id = ?1",
                params![report.environment.machine_id],
                |r| r.get(0),
            )
            .optional()?;
        let hardware: Option<Hardware> = hardware.and_then(|h| serde_json::from_str(&h).ok());
        let sample = Sample::of(report, Some(STEWARD), hardware.as_ref());
        insert_sample(&tx, &report.environment.id, scan_id, &sample)?;
        // A scan's values stay as long as the scan, then only those of each day's last one.
        tx.execute(
            "DELETE FROM scan_history WHERE environment_id = ?1
             AND scan_id NOT IN (SELECT id FROM scans WHERE environment_id = ?1)
             AND id NOT IN (SELECT MAX(id) FROM scan_history WHERE environment_id = ?1
                            GROUP BY day ORDER BY MAX(id) DESC LIMIT ?2)",
            params![report.environment.id, HISTORY_DAYS as i64],
        )?;
        tx.commit()?;
        Ok(scan_id)
    }

    /// What is kept of the scans of an environment, in the order they were stored. A row with a damaged value is
    /// left out, so that it does not hide the others for years.
    pub fn history(&self, environment: &Environment) -> Result<Vec<Sample>> {
        let mut stmt = self.conn.prepare(
            "SELECT started_at, sample FROM scan_history WHERE environment_id = ?1 ORDER BY id",
        )?;
        let rows = stmt.query_map(params![environment.id], |r| {
            Ok((r.get::<_, i64>(0).ok(), r.get::<_, String>(1).ok()))
        })?;
        let mut out = Vec::new();
        for row in rows {
            // An error here is one of the file, and what follows is not known.
            let (at_ms, sample) = row?;
            let sample = sample.and_then(|s| serde_json::from_str(&s).ok());
            out.extend(at_ms.zip(sample).map(|(at_ms, s)| Sample { at_ms, ..s }));
        }
        Ok(out)
    }

    /// Environments: host first, then WSL distros by name.
    pub fn environments(&self) -> Result<Vec<EnvironmentSummary>> {
        let mut stmt = self.conn.prepare(
            "SELECT e.id, e.machine_id, e.kind, e.name, e.attributes, e.last_seen,
                    COUNT(s.id), MAX(s.started_at)
             FROM environments e LEFT JOIN scans s ON s.environment_id = e.id
             GROUP BY e.id ORDER BY e.kind, e.name, e.last_seen DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, i64>(6)?,
                r.get::<_, Option<i64>>(7)?,
            ))
        })?;
        rows.map(|row| {
            let (id, machine_id, kind, name, attrs, last_seen_ms, scan_count, last_scan_ms) = row?;
            Ok(EnvironmentSummary {
                environment: Environment {
                    id,
                    machine_id,
                    kind: parse_kind(&kind)?,
                    name,
                    attributes: serde_json::from_str(&attrs)?,
                },
                last_seen_ms,
                scan_count,
                last_scan_ms,
            })
        })
        .collect()
    }

    /// Resolves `host` or `wsl:<name>` (most recently seen machine first on ties).
    pub fn find_environment(&self, selector: &str) -> Result<Option<Environment>> {
        let (kind, name) = match selector.split_once(':') {
            Some(("wsl", name)) => (EnvKind::Wsl, name),
            None if selector == "host" => (EnvKind::Host, "host"),
            _ => return Ok(None),
        };
        Ok(self
            .environments()?
            .into_iter()
            .map(|s| s.environment)
            .find(|e| e.kind == kind && e.name.eq_ignore_ascii_case(name)))
    }

    /// Up to `limit` scans of an environment, newest first, with components.
    pub fn recent_scans(&self, environment: &Environment, limit: usize) -> Result<Vec<StoredScan>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, started_at, duration_ms, os, resources, capabilities, findings, tool_search,
                    origins_known
             FROM scans WHERE environment_id = ?1 ORDER BY id DESC LIMIT ?2",
        )?;
        let heads = stmt
            .query_map(params![environment.id, limit as i64], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, Option<String>>(7)?,
                    r.get::<_, bool>(8)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        heads
            .into_iter()
            .map(
                |(
                    id,
                    started_at_ms,
                    duration_ms,
                    os,
                    resources,
                    caps,
                    findings,
                    search,
                    origins_known,
                )| {
                    Ok(StoredScan {
                        id,
                        origins_known,
                        report: ScanReport {
                            environment: environment.clone(),
                            started_at_ms,
                            duration_ms: u64::try_from(duration_ms).unwrap_or(0),
                            os: os.as_deref().map(serde_json::from_str).transpose()?,
                            resources: serde_json::from_str(&resources)?,
                            capabilities: serde_json::from_str(&caps)?,
                            components: self.components(id)?,
                            findings: serde_json::from_str(&findings)?,
                            tool_search: search.as_deref().map(serde_json::from_str).transpose()?,
                        },
                    })
                },
            )
            .collect()
    }

    /// Marks a finding of an environment as expected, replacing an earlier mark of the same
    /// finding id. The finding's items are stored sorted.
    pub fn mark_expected(&self, environment: &Environment, finding: &Finding) -> Result<()> {
        self.conn.execute(
            "INSERT INTO expected_findings (environment_id, finding_id, items, created_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(environment_id, finding_id) DO UPDATE SET items = ?3, created_at = ?4",
            params![
                environment.id,
                finding.id,
                serde_json::to_string(&sorted_items(finding))?,
                now_ms()
            ],
        )?;
        Ok(())
    }

    /// Removes the mark of a finding. Returns false when there was none.
    pub fn unmark_expected(&self, environment: &Environment, finding_id: &str) -> Result<bool> {
        let n = self.conn.execute(
            "DELETE FROM expected_findings WHERE environment_id = ?1 AND finding_id = ?2",
            params![environment.id, finding_id],
        )?;
        Ok(n > 0)
    }

    /// Marked findings of an environment as `(finding id, sorted items)`, by finding id.
    pub fn expected(&self, environment: &Environment) -> Result<Vec<(String, Vec<String>)>> {
        let mut stmt = self.conn.prepare(
            "SELECT finding_id, items FROM expected_findings
             WHERE environment_id = ?1 ORDER BY finding_id",
        )?;
        let rows = stmt.query_map(params![environment.id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        rows.map(|row| {
            let (id, items) = row?;
            Ok((id, serde_json::from_str(&items)?))
        })
        .collect()
    }

    /// The stored answer to one question, fresh or not.
    pub fn evidence(&self, url: &str, subject: &Subject) -> Result<Option<Evidence>> {
        self.conn
            .prepare_cached(&format!(
                "{SELECT_EVIDENCE} WHERE url = ?1 AND ecosystem = ?2 AND package = ?3 AND version = ?4"
            ))?
            .query_row(
                params![url, subject.ecosystem, subject.package, subject.version],
                evidence_row,
            )
            .optional()?
            .transpose()
    }

    /// When a source last answered.
    pub fn last_answer_ms(&self, source: &str) -> Result<Option<i64>> {
        Ok(self.conn.query_row(
            "SELECT MAX(retrieved_at) FROM evidence WHERE source = ?1",
            params![source],
            |r| r.get(0),
        )?)
    }

    /// Every stored answer, oldest question first.
    pub fn all_evidence(&self) -> Result<Vec<Evidence>> {
        let mut stmt = self
            .conn
            .prepare(&format!("{SELECT_EVIDENCE} ORDER BY id"))?;
        let rows = stmt.query_map([], evidence_row)?;
        rows.map(|row| row?).collect()
    }

    /// Stores answers in one transaction, each replacing an earlier one to the same question and
    /// deleting its failed attempt. A row keeps its id when it is replaced; the ids in `answers`
    /// are ignored.
    pub fn save_evidence(&mut self, answers: &[Evidence]) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut answered = tx.prepare_cached(
                "DELETE FROM failed_attempts
                 WHERE url = ?1 AND ecosystem = ?2 AND package = ?3 AND version = ?4",
            )?;
            let mut stmt = tx.prepare_cached(
                "INSERT INTO evidence (source, kind, url, ecosystem, package, version, facts, text,
                    http_status, content_sha256, etag, last_modified, retrieved_at, expires_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
                 ON CONFLICT(url, ecosystem, package, version) DO UPDATE SET
                    source = ?1, kind = ?2, facts = ?7, text = ?8, http_status = ?9,
                    content_sha256 = ?10, etag = ?11, last_modified = ?12, retrieved_at = ?13,
                    expires_at = ?14",
            )?;
            for e in answers {
                let s = &e.subject;
                answered.execute(params![e.url, s.ecosystem, s.package, s.version])?;
                stmt.execute(params![
                    e.source,
                    e.kind.as_str(),
                    e.url,
                    e.subject.ecosystem,
                    e.subject.package,
                    e.subject.version,
                    serde_json::to_string(&e.facts)?,
                    e.text,
                    e.http_status,
                    e.content_sha256,
                    e.etag,
                    e.last_modified,
                    e.retrieved_at_ms,
                    e.expires_at_ms,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Deletes answers that stopped being fresh before `ms`, and attempts that failed before it.
    /// Returns how many answers.
    pub fn delete_evidence_expired_before(&self, ms: i64) -> Result<usize> {
        self.conn.execute(
            "DELETE FROM failed_attempts WHERE failed_at < ?1",
            params![ms],
        )?;
        Ok(self
            .conn
            .execute("DELETE FROM evidence WHERE expires_at < ?1", params![ms])?)
    }

    /// Stores failed attempts in one transaction, each replacing an earlier one to the same
    /// question.
    pub fn save_failed_attempts(&mut self, attempts: &[FailedAttempt]) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO failed_attempts (source, url, ecosystem, package, version, why,
                    failed_at, asked)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(url, ecosystem, package, version) DO UPDATE SET
                    source = ?1, why = ?6, failed_at = ?7, asked = ?8",
            )?;
            for a in attempts {
                let why = &a.why[..a.why.floor_char_boundary(MAX_WHY)];
                stmt.execute(params![
                    a.source,
                    a.url,
                    a.subject.ecosystem,
                    a.subject.package,
                    a.subject.version,
                    why,
                    a.failed_at_ms,
                    a.asked,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The last failed attempt to ask one question, if no answer came since.
    pub fn failed_attempt(&self, url: &str, subject: &Subject) -> Result<Option<FailedAttempt>> {
        Ok(self
            .conn
            .prepare_cached(&format!(
                "{SELECT_FAILED} WHERE url = ?1 AND ecosystem = ?2 AND package = ?3 AND version = ?4"
            ))?
            .query_row(
                params![url, subject.ecosystem, subject.package, subject.version],
                failed_row,
            )
            .optional()?)
    }

    /// Every stored failed attempt, oldest first.
    pub fn all_failed_attempts(&self) -> Result<Vec<FailedAttempt>> {
        let mut stmt = self.conn.prepare(&format!(
            "{SELECT_FAILED} ORDER BY failed_at, url, ecosystem, package, version"
        ))?;
        let rows = stmt.query_map([], failed_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Appends one row to the action history and returns its id. The detail is cleaned and cut
    /// like a failed attempt's reason.
    pub fn record_action(&self, e: &ActionEvent) -> Result<i64> {
        let detail = e.detail.as_deref().map(|d| {
            let d = steward_core::text::clean(d);
            d[..d.floor_char_boundary(MAX_WHY)].to_string()
        });
        self.conn.execute(
            "INSERT INTO action_history (action_id, state, at, machine, environment, key, manager,
                package, installed, target, argv, exit_code, duration_ms, detail)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                e.action_id,
                e.state.as_str(),
                e.at_ms,
                e.machine,
                e.environment,
                e.key,
                e.manager,
                e.package,
                e.installed,
                e.target,
                serde_json::to_string(&e.argv)?,
                e.exit_code,
                e.duration_ms,
                detail,
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Every row of the action history, in the order it was recorded.
    pub fn action_history(&self) -> Result<Vec<ActionEvent>> {
        self.actions(&format!("{SELECT_ACTION} ORDER BY id"))
    }

    /// The newest row of every action that was approved or started and has no later row: what a
    /// steward that stopped left open.
    pub fn unfinished_actions(&self) -> Result<Vec<ActionEvent>> {
        self.actions(&format!(
            "{SELECT_ACTION} h WHERE state IN ('approved', 'started')
             AND id = (SELECT MAX(id) FROM action_history WHERE action_id = h.action_id)
             ORDER BY id"
        ))
    }

    fn actions(&self, sql: &str) -> Result<Vec<ActionEvent>> {
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map([], |r| {
            Ok((
                (
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                ),
                (
                    r.get::<_, String>(8)?,
                    r.get::<_, String>(9)?,
                    r.get::<_, String>(10)?,
                    r.get::<_, String>(11)?,
                    r.get::<_, Option<i32>>(12)?,
                    r.get::<_, Option<i64>>(13)?,
                    r.get::<_, Option<String>>(14)?,
                ),
            ))
        })?;
        rows.map(|row| {
            let (
                (id, action_id, state, at_ms, machine, environment, key, manager),
                (package, installed, target, argv, exit_code, duration_ms, detail),
            ) = row?;
            Ok(ActionEvent {
                id,
                action_id,
                state: ActionState::parse(&state)
                    .ok_or_else(|| StoreError::Corrupt(format!("action state {state:?}")))?,
                at_ms,
                machine,
                environment,
                key,
                manager,
                package,
                installed,
                target,
                argv: serde_json::from_str(&argv)?,
                exit_code,
                duration_ms,
                detail,
            })
        })
        .collect()
    }

    /// Stores the reading of a repository in place of its last one. Its marks stay, which replacing the row
    /// would delete.
    pub fn save_reading(&self, r: &StoredReading) -> Result<()> {
        self.conn.execute(
            "INSERT INTO repository_readings (environment, path, read_at, report)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (environment, path) DO UPDATE SET read_at = ?3, report = ?4",
            params![
                r.environment,
                r.path,
                r.read_at_ms,
                serde_json::to_string(&r.reading)?
            ],
        )?;
        Ok(())
    }

    /// The last reading of the repository at `path` in `environment`.
    pub fn reading(&self, environment: &str, path: &str) -> Result<Option<StoredReading>> {
        let all = self.select_readings(
            "WHERE environment = ?1 AND path = ?2",
            params![environment, path],
        )?;
        Ok(all.into_iter().next())
    }

    /// The last reading of every repository.
    pub fn readings(&self) -> Result<Vec<StoredReading>> {
        self.select_readings("ORDER BY environment, path", params![])
    }

    /// Deletes the reading and, with it, the findings marked as expected.
    pub fn delete_reading(&self, environment: &str, path: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM repository_readings WHERE environment = ?1 AND path = ?2",
            params![environment, path],
        )?;
        Ok(())
    }

    /// [`Store::mark_expected`] for a finding of the repository at `path`, which has a reading.
    pub fn mark_expected_in(&self, environment: &str, path: &str, finding: &Finding) -> Result<()> {
        self.conn.execute(
            "INSERT INTO expected_repository_findings (environment, path, finding_id, items, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (environment, path, finding_id) DO UPDATE SET items = ?4, created_at = ?5",
            params![
                environment,
                path,
                finding.id,
                serde_json::to_string(&sorted_items(finding))?,
                now_ms()
            ],
        )?;
        Ok(())
    }

    /// Removes the mark of a repository's finding. Returns false when there was none.
    pub fn unmark_expected_in(
        &self,
        environment: &str,
        path: &str,
        finding_id: &str,
    ) -> Result<bool> {
        let n = self.conn.execute(
            "DELETE FROM expected_repository_findings
             WHERE environment = ?1 AND path = ?2 AND finding_id = ?3",
            params![environment, path, finding_id],
        )?;
        Ok(n > 0)
    }

    /// Marked findings of a repository, as [`Store::expected`] gives them.
    pub fn expected_in(&self, environment: &str, path: &str) -> Result<Vec<(String, Vec<String>)>> {
        let mut stmt = self.conn.prepare(
            "SELECT finding_id, items FROM expected_repository_findings
             WHERE environment = ?1 AND path = ?2 ORDER BY finding_id",
        )?;
        let rows = stmt.query_map(params![environment, path], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        rows.map(|row| {
            let (id, items) = row?;
            Ok((id, serde_json::from_str(&items)?))
        })
        .collect()
    }

    /// Stores a snapshot of the file at `path` and deletes the oldest over `limit`, unless the newest one has the
    /// same: then that one comes back as `Err`. In one step, so that two stewards never store the same twice.
    pub fn save_snapshot(
        &mut self,
        environment: &str,
        path: &str,
        taken_at_ms: i64,
        format: &Format,
        text: &Filtered,
        limit: usize,
    ) -> Result<std::result::Result<StoredSnapshot, StoredSnapshot>> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let newest = select_snapshots(&tx, environment, path, 1)?
            .into_iter()
            .next();
        if let Some(newest) = newest.filter(|s| s.format == *format && s.text == *text) {
            return Ok(Err(newest));
        }
        tx.execute(
            "INSERT INTO config_snapshots (environment, path, taken_at, format, text, filter)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                environment,
                path,
                taken_at_ms,
                serde_json::to_string(format)?,
                text.stored(),
                config::version()
            ],
        )?;
        let id = tx.last_insert_rowid();
        tx.execute(
            "DELETE FROM config_snapshots WHERE environment = ?1 AND path = ?2 AND id NOT IN
             (SELECT id FROM config_snapshots WHERE environment = ?1 AND path = ?2
              ORDER BY id DESC LIMIT ?3)",
            params![environment, path, limit.max(1) as i64],
        )?;
        tx.commit()?;
        Ok(Ok(StoredSnapshot {
            id,
            taken_at_ms,
            format: *format,
            text: text.clone(),
        }))
    }

    /// The snapshots of the file at `path`, newest first, at most `limit` of them.
    pub fn snapshots(
        &self,
        environment: &str,
        path: &str,
        limit: usize,
    ) -> Result<Vec<StoredSnapshot>> {
        select_snapshots(&self.conn, environment, path, limit)
    }

    /// Every file that has snapshots.
    pub fn snapshot_files(&self) -> Result<Vec<SnapshotFile>> {
        // Beside one MAX, SQLite gives a bare column from the row that has it: the time of the newest one, also when
        // the clock was once ahead.
        let mut stmt = self.conn.prepare(
            "SELECT environment, path, COUNT(*), MAX(id), taken_at FROM config_snapshots
             GROUP BY environment, path ORDER BY environment, path",
        )?;
        let rows = stmt.query_map([], |r| {
            let count: i64 = r.get(2)?;
            Ok(SnapshotFile {
                environment: r.get(0)?,
                path: r.get(1)?,
                count: usize::try_from(count).unwrap_or(0),
                newest: r.get(3)?,
                newest_ms: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Deletes the snapshots of a file. Returns how many. Call [`Store::erase`] afterwards.
    pub fn delete_snapshots(&self, environment: &str, path: &str) -> Result<usize> {
        Ok(self.conn.execute(
            "DELETE FROM config_snapshots WHERE environment = ?1 AND path = ?2",
            params![environment, path],
        )?)
    }

    /// Writes every snapshot again that the filter of today would change. Returns how many. Call
    /// [`Store::erase`] afterwards.
    pub fn filter_snapshots(&self) -> Result<usize> {
        let mut changed = Vec::new();
        {
            let mut stmt = self
                .conn
                .prepare("SELECT id, path, text FROM config_snapshots WHERE filter != ?1")?;
            let mut rows = stmt.query(params![config::version()])?;
            while let Some(r) = rows.next()? {
                let (id, path, old): (i64, String, String) = (r.get(0)?, r.get(1)?, r.get(2)?);
                let new = again(&path, &old).stored();
                changed.push((id, new != old, new));
            }
        }
        for (id, _, text) in &changed {
            self.conn.execute(
                "UPDATE config_snapshots SET text = ?2, filter = ?3 WHERE id = ?1",
                params![id, text, config::version()],
            )?;
        }
        Ok(changed.iter().filter(|(_, other, _)| *other).count())
    }

    /// Moves the write-ahead log into the database file and empties it: deleted text is overwritten in
    /// the file, and the log would keep its old pages. False when another connection holds the log, so that
    /// old text can still be in it.
    pub fn erase(&self) -> Result<bool> {
        let busy: i64 = self
            .conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
        Ok(busy == 0)
    }

    fn select_readings(
        &self,
        which: &str,
        params: &[&dyn rusqlite::ToSql],
    ) -> Result<Vec<StoredReading>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT environment, path, read_at, report FROM repository_readings {which}"
        ))?;
        let rows = stmt.query_map(params, |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, String>(3)?))
        })?;
        rows.map(|row| {
            let (environment, path, read_at_ms, report) = row?;
            Ok(StoredReading {
                environment,
                path,
                read_at_ms,
                reading: serde_json::from_str(&report)?,
            })
        })
        .collect()
    }

    fn components(&self, scan_id: i64) -> Result<Vec<Component>> {
        // rowid order is insertion order, which is discovery (search) order.
        let mut stmt = self.conn.prepare_cached(
            "SELECT key, kind, name, version, source, install_hint, location, canonical, publisher,
                    ecosystem, package_id, package_version, scheme,
                    candidate_version, candidate_origin, candidate_as_of
             FROM components WHERE scan_id = ?1 ORDER BY rowid",
        )?;
        // Inner `Err` carries an unknown kind, reported as corruption below.
        let rows = stmt.query_map(params![scan_id], |r| {
            let kind: String = r.get(1)?;
            let Some(kind) = ComponentKind::parse(&kind) else {
                return Ok(Err(kind));
            };
            let scheme: Option<String> = r.get(12)?;
            let candidate = r
                .get::<_, Option<String>>(13)?
                .map(|version| -> rusqlite::Result<CandidateVersion> {
                    Ok(CandidateVersion {
                        version,
                        origin: r.get(14)?,
                        as_of_ms: r.get(15)?,
                    })
                })
                .transpose()?;
            Ok(Ok(Component {
                key: r.get(0)?,
                kind,
                name: r.get(2)?,
                version: r.get(3)?,
                source: r.get(4)?,
                install_hint: r.get(5)?,
                location: r.get(6)?,
                canonical: r.get(7)?,
                publisher: r.get(8)?,
                ecosystem: r.get(9)?,
                package_id: r.get(10)?,
                package_version: r.get(11)?,
                // A scheme this steward does not know reads as "never compared".
                scheme: scheme.as_deref().and_then(Scheme::parse),
                candidate,
            }))
        })?;
        rows.map(|row| row?.map_err(|kind| StoreError::Corrupt(format!("component kind {kind:?}"))))
            .collect()
    }
}

fn select_snapshots(
    conn: &Connection,
    environment: &str,
    path: &str,
    limit: usize,
) -> Result<Vec<StoredSnapshot>> {
    let mut stmt = conn.prepare(
        "SELECT id, taken_at, format, text FROM config_snapshots
         WHERE environment = ?1 AND path = ?2 ORDER BY id DESC LIMIT ?3",
    )?;
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let rows = stmt.query_map(params![environment, path, limit], |r| {
        Ok((
            r.get(0)?,
            r.get(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
        ))
    })?;
    rows.map(|row| {
        let (id, taken_at_ms, format, text) = row?;
        Ok(StoredSnapshot {
            id,
            taken_at_ms,
            format: serde_json::from_str(&format)?,
            text: again(path, &text),
        })
    })
    .collect()
}

const SELECT_EVIDENCE: &str = "SELECT id, source, kind, url, ecosystem, package, version, facts,
    text, http_status, content_sha256, etag, last_modified, retrieved_at, expires_at FROM evidence";

const SELECT_ACTION: &str = "SELECT id, action_id, state, at, machine, environment, key, manager,
    package, installed, target, argv, exit_code, duration_ms, detail FROM action_history";

const SELECT_FAILED: &str = "SELECT source, url, ecosystem, package, version, why, failed_at, asked
    FROM failed_attempts";

fn failed_row(r: &rusqlite::Row) -> rusqlite::Result<FailedAttempt> {
    Ok(FailedAttempt {
        source: r.get(0)?,
        url: r.get(1)?,
        subject: Subject {
            ecosystem: r.get(2)?,
            package: r.get(3)?,
            version: r.get(4)?,
        },
        why: r.get(5)?,
        failed_at_ms: r.get(6)?,
        asked: r.get(7)?,
    })
}

/// The inner error is a stored value this steward cannot read.
fn evidence_row(r: &rusqlite::Row) -> rusqlite::Result<Result<Evidence>> {
    let kind: String = r.get(2)?;
    let Some(kind) = EvidenceKind::parse(&kind) else {
        return Ok(Err(StoreError::Corrupt(format!("evidence kind {kind:?}"))));
    };
    let facts = match serde_json::from_str(&r.get::<_, String>(7)?) {
        Ok(f) => f,
        Err(e) => return Ok(Err(e.into())),
    };
    Ok(Ok(Evidence {
        id: r.get(0)?,
        source: r.get(1)?,
        kind,
        url: r.get(3)?,
        subject: Subject {
            ecosystem: r.get(4)?,
            package: r.get(5)?,
            version: r.get(6)?,
        },
        facts,
        text: r.get(8)?,
        http_status: r.get(9)?,
        content_sha256: r.get(10)?,
        etag: r.get(11)?,
        last_modified: r.get(12)?,
        retrieved_at_ms: r.get(13)?,
        expires_at_ms: r.get(14)?,
    }))
}

/// A finding's items, sorted: the form [`Store::mark_expected`] stores and compares.
pub fn sorted_items(finding: &Finding) -> Vec<String> {
    let mut items = finding.items.clone();
    items.sort();
    items
}

/// Whether `finding` is expected: marked for its id with exactly its current items.
pub fn is_expected(finding: &Finding, marks: &[(String, Vec<String>)]) -> bool {
    marks
        .iter()
        .any(|(id, items)| *id == finding.id && *items == sorted_items(finding))
}

fn kind_str(kind: EnvKind) -> &'static str {
    match kind {
        EnvKind::Host => "host",
        EnvKind::Wsl => "wsl",
    }
}

fn parse_kind(s: &str) -> Result<EnvKind> {
    match s {
        "host" => Ok(EnvKind::Host),
        "wsl" => Ok(EnvKind::Wsl),
        _ => Err(StoreError::Corrupt(format!("environment kind {s:?}"))),
    }
}

fn upsert_environment(conn: &Connection, env: &Environment) -> Result<()> {
    let now = now_ms();
    conn.execute(
        "INSERT INTO environments (id, machine_id, kind, name, attributes, first_seen, last_seen)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)
         ON CONFLICT(id) DO UPDATE SET attributes = ?5, last_seen = ?6",
        params![
            env.id,
            env.machine_id,
            kind_str(env.kind),
            env.name,
            serde_json::to_string(&env.attributes)?,
            now
        ],
    )?;
    Ok(())
}

fn insert_sample(
    conn: &Connection,
    environment_id: &str,
    scan_id: i64,
    sample: &Sample,
) -> Result<()> {
    conn.execute(
        "INSERT INTO scan_history (environment_id, scan_id, started_at, day, sample) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            environment_id,
            scan_id,
            sample.at_ms,
            day(sample.at_ms),
            serde_json::to_string(sample)?
        ],
    )?;
    Ok(())
}

/// What the history keeps of the scans that were made before it, with their ids, in the order they were made;
/// `None` for one that is damaged, which is no reason to refuse the database. None says which steward made it, on
/// which hardware, or which registration of a distro it saw, since every scan overwrites those.
type OlderScans = Vec<(i64, Option<(String, Sample)>)>;

/// From the index, so that a damaged page of the table hides only the scans on it.
fn scan_ids(conn: &Connection) -> rusqlite::Result<Vec<i64>> {
    conn.prepare("SELECT id FROM scans INDEXED BY scans_by_environment ORDER BY id")?
        .query_map([], |r| r.get(0))?
        .collect()
}

fn older_scans(conn: &Connection) -> Result<OlderScans> {
    let one = |id: i64| -> Result<(String, Sample)> {
        let mut stmt = conn.prepare_cached(
            "SELECT s.started_at, s.duration_ms, s.os, s.resources, s.capabilities, e.id, e.machine_id, e.kind,
                    e.name
             FROM scans s JOIN environments e ON e.id = s.environment_id WHERE s.id = ?1",
        )?;
        let report = stmt.query_row(params![id], |r| Ok(older_scan(r)))??;
        let sample = Sample::of(&report, None, None);
        Ok((report.environment.id, sample))
    };
    // A new database has no scans yet, and no table of them.
    let ids = scan_ids(conn).unwrap_or_default();
    let read = ids.into_iter().map(|id| match one(id) {
        Ok(kept) => Ok((id, Some(kept))),
        // Another program was in the way: the next open tries again.
        Err(StoreError::Sqlite(e))
            if matches!(
                e.sqlite_error_code(),
                Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
            ) =>
        {
            Err(e.into())
        }
        // Damaged, or on a part of the disk that cannot be read.
        Err(_) => Ok((id, None)),
    });
    read.collect()
}

/// Fills the history from `older`, which was read before the transaction. False when another steward stored a
/// scan since then: nothing is filled, and it has to be read again.
fn fill_history(tx: &Connection, older: &OlderScans) -> Result<bool> {
    if scan_ids(tx)?.last() != older.last().map(|(id, _)| id) {
        return Ok(false);
    }
    for (id, kept) in older {
        if let Some((environment_id, sample)) = kept {
            insert_sample(tx, environment_id, *id, sample)?;
        }
    }
    Ok(true)
}

/// What [`older_scans`] needs of a scan.
fn older_scan(r: &rusqlite::Row) -> Result<ScanReport> {
    let json = |i: usize| r.get::<_, String>(i);
    let duration: i64 = r.get(1)?;
    Ok(ScanReport {
        environment: Environment {
            id: r.get(5)?,
            machine_id: r.get(6)?,
            kind: parse_kind(&json(7)?)?,
            name: r.get(8)?,
            attributes: Default::default(),
        },
        started_at_ms: r.get(0)?,
        duration_ms: u64::try_from(duration)
            .map_err(|_| StoreError::Corrupt(format!("duration {duration}")))?,
        os: r
            .get::<_, Option<String>>(2)?
            .map(|os| serde_json::from_str(&os))
            .transpose()?,
        resources: serde_json::from_str(&json(3)?)?,
        capabilities: serde_json::from_str(&json(4)?)?,
        components: Vec::new(),
        findings: Vec::new(),
        tool_search: None,
    })
}

/// Applies `migrations[user_version..]`, one transaction each. Takes the list as an argument
/// so tests can run an older steward's list against a newer file.
fn migrate(conn: &mut Connection, migrations: &[&str]) -> Result<()> {
    let supported = migrations.len() as i64;
    let version = |c: &Connection| -> Result<i64> {
        let found: i64 = c.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if found > supported {
            return Err(StoreError::TooNew { found, supported });
        }
        Ok(found)
    };
    if version(conn)? == supported {
        return Ok(());
    }
    // Read before any transaction: SQLite writes nothing more in one that met a damaged page.
    let mut older = older_scans(conn)?;
    loop {
        // Take the write lock before reading the version, so two processes opening the same
        // old file never both apply a step: the second waits, then sees the new version.
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let found = version(&tx)?;
        let Some(sql) = usize::try_from(found).ok().and_then(|i| migrations.get(i)) else {
            return Ok(());
        };
        tx.execute_batch(sql)?;
        if found + 1 == HISTORY_SCHEMA && !fill_history(&tx, &older)? {
            drop(tx);
            older = older_scans(conn)?;
            continue;
        }
        tx.pragma_update(None, "user_version", found + 1)?;
        tx.commit()?;
    }
}

/// Creates `dir` and its parents, private to the user (mode 0700) on unix.
pub fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        if !dir.exists() {
            return std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir);
        }
        Ok(())
    }
    #[cfg(not(unix))]
    std::fs::create_dir_all(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_code_refuses_a_newer_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("steward.db");
        drop(Store::open(&path).unwrap());
        let mut conn = Connection::open(&path).unwrap();
        for supported in 1..MIGRATIONS.len() {
            match migrate(&mut conn, &MIGRATIONS[..supported]) {
                Err(StoreError::TooNew {
                    found: 17,
                    supported: s,
                }) if s == supported as i64 => {}
                other => panic!("expected TooNew 17 > {supported}, got {other:?}"),
            }
        }
    }

    /// Another steward stores a scan between the read and the transaction: nothing is filled then, and after
    /// another read every scan is, once.
    #[test]
    fn a_scan_stored_during_the_migration_is_in_the_history() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(&dir.path().join("steward.db")).unwrap();
        store
            .save_machine(&Machine {
                id: "m1".into(),
                identity_stable: true,
                hostname: None,
                hardware: Default::default(),
            })
            .unwrap();
        let env = Environment::host("m1");
        let save = |store: &mut Store, at: i64| {
            let scan = ScanReport {
                environment: env.clone(),
                started_at_ms: at,
                duration_ms: 1,
                os: None,
                resources: Default::default(),
                capabilities: Vec::new(),
                components: Vec::new(),
                findings: Vec::new(),
                tool_search: None,
            };
            store.save_scan(&scan).unwrap();
        };
        save(&mut store, 1);
        save(&mut store, 2);
        let older = older_scans(&store.conn).unwrap();
        save(&mut store, 3);
        store.conn.execute("DELETE FROM scan_history", []).unwrap();
        assert!(!fill_history(&store.conn, &older).unwrap());
        assert!(store.history(&env).unwrap().is_empty());
        let older = older_scans(&store.conn).unwrap();
        assert!(fill_history(&store.conn, &older).unwrap());
        let kept = store.history(&env).unwrap();
        let kept: Vec<i64> = kept.iter().map(|s| s.at_ms).collect();
        assert_eq!(kept, [1, 2, 3]);
    }
}
