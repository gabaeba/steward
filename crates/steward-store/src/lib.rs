//! Local SQLite persistence. All SQL is parameterized; schema changes are ordered migrations
//! tracked with `PRAGMA user_version`.

use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use steward_core::evidence::{Evidence, EvidenceKind, Subject};
use steward_core::text::now_ms;
use steward_core::version::Scheme;
use steward_core::{
    CandidateVersion, Component, ComponentKind, EnvKind, Environment, Finding, Machine, ScanReport,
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
];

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

#[derive(Debug, Clone, PartialEq)]
pub struct EnvironmentSummary {
    pub environment: Environment,
    pub last_seen_ms: i64,
    pub scan_count: i64,
    pub last_scan_ms: Option<i64>,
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

    /// Stores a scan and its components in one transaction, then applies retention.
    pub fn save_scan(&mut self, report: &ScanReport) -> Result<i64> {
        let tx = self.conn.transaction()?;
        upsert_environment(&tx, &report.environment)?;
        tx.execute(
            "INSERT INTO scans (environment_id, started_at, duration_ms, os, resources, capabilities, findings,
                                origins_known)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1)",
            params![
                report.environment.id,
                report.started_at_ms,
                i64::try_from(report.duration_ms).unwrap_or(i64::MAX),
                report.os.as_ref().map(serde_json::to_string).transpose()?,
                serde_json::to_string(&report.resources)?,
                serde_json::to_string(&report.capabilities)?,
                serde_json::to_string(&report.findings)?,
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
        tx.commit()?;
        Ok(scan_id)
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
            "SELECT id, started_at, duration_ms, os, resources, capabilities, findings, origins_known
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
                    r.get::<_, bool>(7)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        heads
            .into_iter()
            .map(
                |(id, started_at_ms, duration_ms, os, resources, caps, findings, origins_known)| {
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

const SELECT_EVIDENCE: &str = "SELECT id, source, kind, url, ecosystem, package, version, facts,
    text, http_status, content_sha256, etag, last_modified, retrieved_at, expires_at FROM evidence";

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
    loop {
        // Take the write lock before reading the version, so two processes opening the same
        // old file never both apply a step: the second waits, then sees the new version.
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let found = version(&tx)?;
        let Some(sql) = usize::try_from(found).ok().and_then(|i| migrations.get(i)) else {
            return Ok(());
        };
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", found + 1)?;
        tx.commit()?;
    }
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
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
                    found: 8,
                    supported: s,
                }) if s == supported as i64 => {}
                other => panic!("expected TooNew 8 > {supported}, got {other:?}"),
            }
        }
    }
}
