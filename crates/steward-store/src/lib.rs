//! Local SQLite persistence. All SQL is parameterized; schema changes are ordered migrations
//! tracked with `PRAGMA user_version`.

use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use steward_core::text::now_ms;
use steward_core::{Component, ComponentKind, EnvKind, Environment, Machine, ScanReport};

/// Scans kept per environment; older ones are deleted with their components.
pub const RETENTION: usize = 50;

const MIGRATIONS: &[&str] = &[r#"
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
"#];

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
    pub report: ScanReport,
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
        migrate(&mut conn)?;
        Ok(Self { conn })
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
            "INSERT INTO scans (environment_id, started_at, duration_ms, os, resources, capabilities, findings)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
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
                 (scan_id, key, kind, name, version, source, install_hint, location, canonical, publisher)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )?;
            for c in &report.components {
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
                    c.publisher
                ])?;
            }
        }
        tx.execute(
            "DELETE FROM scans WHERE environment_id = ?1 AND id NOT IN
             (SELECT id FROM scans WHERE environment_id = ?1 ORDER BY id DESC LIMIT ?2)",
            params![report.environment.id, RETENTION as i64],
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
            "SELECT id, started_at, duration_ms, os, resources, capabilities, findings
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
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        heads
            .into_iter()
            .map(
                |(id, started_at_ms, duration_ms, os, resources, caps, findings)| {
                    Ok(StoredScan {
                        id,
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

    fn components(&self, scan_id: i64) -> Result<Vec<Component>> {
        // rowid order is insertion order, which is discovery (search) order.
        let mut stmt = self.conn.prepare_cached(
            "SELECT key, kind, name, version, source, install_hint, location, canonical, publisher
             FROM components WHERE scan_id = ?1 ORDER BY rowid",
        )?;
        let rows = stmt.query_map(params![scan_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, Option<String>>(8)?,
            ))
        })?;
        rows.map(|row| {
            let (key, kind, name, version, source, install_hint, location, canonical, publisher) =
                row?;
            Ok(Component {
                key,
                kind: ComponentKind::parse(&kind)
                    .ok_or_else(|| StoreError::Corrupt(format!("component kind {kind:?}")))?,
                name,
                version,
                source,
                install_hint,
                location,
                canonical,
                publisher,
            })
        })
        .collect()
    }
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

fn migrate(conn: &mut Connection) -> Result<()> {
    let supported = MIGRATIONS.len() as i64;
    let found: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if found > supported {
        return Err(StoreError::TooNew { found, supported });
    }
    for (i, sql) in MIGRATIONS
        .iter()
        .enumerate()
        .skip(usize::try_from(found).unwrap_or(0))
    {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", i as i64 + 1)?;
        tx.commit()?;
    }
    Ok(())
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
