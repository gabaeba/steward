//! `steward`: read-only workstation discovery with local history.

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use serde_json::json;
use steward_core::diff::diff;
use steward_core::{ComponentKind, Environment, ScanReport};
use steward_discovery::exec::{HostExec, WslExec};
use steward_discovery::wsl::{self, Disposition};
use steward_discovery::{scan_host, scan_wsl_distro};
use steward_store::{Store, StoredScan};

mod output;

#[derive(Parser)]
#[command(
    name = "steward",
    version,
    about = "Local-first, read-only workstation inventory and change history"
)]
struct Cli {
    /// Print JSON instead of text.
    #[arg(long, global = true)]
    json: bool,
    /// Database file. Defaults to steward.db in the platform's local data directory.
    #[arg(long, global = true, env = "STEWARD_DB", value_name = "PATH")]
    db: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Scan this machine (read-only). On Windows also lists WSL distros without starting them.
    Scan {
        /// Also scan this WSL distro (repeatable). A stopped distro is skipped unless --allow-start.
        #[arg(long = "wsl", value_name = "NAME")]
        wsl: Vec<String>,
        /// Also scan every running WSL distro except Docker Desktop's.
        #[arg(long)]
        all_running_wsl: bool,
        /// Allow starting a stopped distro named with --wsl.
        #[arg(long)]
        allow_start: bool,
    },
    /// List known environments (host and WSL distros).
    Environments,
    /// Show installed components from the latest scan.
    Inventory {
        /// Environment (default: the one steward runs in).
        #[arg(long, value_name = "host|wsl:NAME")]
        env: Option<String>,
        #[arg(long, value_enum)]
        kind: Option<Kind>,
        /// Case-insensitive match on name, key or location.
        #[arg(long)]
        search: Option<String>,
    },
    /// Compare the latest scan with the previous one.
    Changes {
        /// Environment (default: the one steward runs in).
        #[arg(long, value_name = "host|wsl:NAME")]
        env: Option<String>,
    },
    /// Show diagnostics from the latest scan.
    Health {
        /// Environment (default: the one steward runs in).
        #[arg(long, value_name = "host|wsl:NAME")]
        env: Option<String>,
    },
    /// Show what each adapter could and could not do in the latest scan.
    Capabilities {
        /// Environment (default: the one steward runs in).
        #[arg(long, value_name = "host|wsl:NAME")]
        env: Option<String>,
    },
    /// Locate or delete local data.
    Data {
        #[command(subcommand)]
        command: DataCommand,
    },
}

#[derive(Subcommand)]
enum DataCommand {
    /// Print the database path.
    Path,
    /// Delete the database and steward's probe directory.
    Delete {
        /// Confirm deletion.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Kind {
    Tool,
    PackageManager,
    App,
    Package,
}

impl From<Kind> for ComponentKind {
    fn from(k: Kind) -> Self {
        match k {
            Kind::Tool => Self::Tool,
            Kind::PackageManager => Self::PackageManager,
            Kind::App => Self::App,
            Kind::Package => Self::Package,
        }
    }
}

fn main() -> Result<()> {
    let filter = tracing_subscriber::EnvFilter::try_from_env("STEWARD_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();
    let db = match cli.db.clone() {
        Some(p) => p,
        None => default_db()?,
    };
    match cli.command {
        Command::Scan {
            wsl,
            all_running_wsl,
            allow_start,
        } => {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            rt.block_on(scan(&db, &wsl, all_running_wsl, allow_start, cli.json))
        }
        Command::Environments => environments(&db, cli.json),
        Command::Inventory { env, kind, search } => {
            inventory(&db, &selector(env), kind.map(Into::into), search, cli.json)
        }
        Command::Changes { env } => changes(&db, &selector(env), cli.json),
        Command::Health { env } => health(&db, &selector(env), cli.json),
        Command::Capabilities { env } => capabilities(&db, &selector(env), cli.json),
        Command::Data {
            command: DataCommand::Path,
        } => {
            output::print_data_path(&db, cli.json);
            Ok(())
        }
        Command::Data {
            command: DataCommand::Delete { yes },
        } => delete_data(&db, yes, cli.json),
    }
}

/// `--env`, or the environment steward runs in (`wsl:<distro>` when run inside WSL).
fn selector(env: Option<String>) -> String {
    env.unwrap_or_else(steward_discovery::local_selector)
}

/// The platform's local data directory for steward, if the user has a home directory.
fn data_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", "steward").map(|d| d.data_local_dir().to_path_buf())
}

fn default_db() -> Result<PathBuf> {
    Ok(data_dir()
        .context("no home directory to store data in")?
        .join("steward.db"))
}

/// Probe working directory on Windows. Always under the default data dir, never next to a
/// `--db` file, so a database placed inside a project cannot put probes under that
/// project's rust-toolchain.toml, global.json, package.json or go.mod.
fn probe_path(db: &Path) -> PathBuf {
    data_dir()
        .unwrap_or_else(|| db.parent().unwrap_or(Path::new(".")).to_path_buf())
        .join("probe-cwd")
}

/// Empty working directory for probes, so project files cannot change what a tool does.
fn probe_dir(db: &Path) -> Result<PathBuf> {
    if cfg!(unix) {
        return Ok(PathBuf::from("/"));
    }
    let dir = probe_path(db);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok(dir)
}

/// What happened to one environment during `steward scan`.
pub struct ScanOutcome {
    pub scan_id: i64,
    pub report: ScanReport,
    pub changes: Option<steward_core::diff::Changes>,
}

async fn scan(
    db: &Path,
    wsl_names: &[String],
    all_running: bool,
    allow_start: bool,
    json: bool,
) -> Result<()> {
    let started = Instant::now();
    let mut store = Store::open(db).with_context(|| format!("opening {}", db.display()))?;
    let cwd = probe_dir(db)?;

    let host = scan_host(&HostExec::new(cwd.clone())).await;
    store.save_machine(&host.machine)?;
    let mut outcomes = vec![record(&mut store, host.report)?];

    let plan = wsl::plan(
        host.wsl_distros.as_deref(),
        wsl_names,
        all_running,
        allow_start,
    );
    let distros = host.wsl_distros.unwrap_or_default();
    for d in &distros {
        store.save_environment(&wsl::environment(&host.machine.id, d))?;
    }
    for (name, disposition) in &plan {
        let Some(d) = distros.iter().find(|d| &d.name == name) else {
            continue;
        };
        if *disposition != Disposition::Scan {
            continue;
        }
        tracing::info!(distro = %name, running = d.running(), "scanning WSL distro");
        let env = wsl::environment(&host.machine.id, d);
        let report = scan_wsl_distro(&WslExec::new(&d.name, cwd.clone()), env, d.vhdx_bytes).await;
        outcomes.push(record(&mut store, report)?);
    }

    let total_ms = started.elapsed().as_millis();
    output::print_scan(db, &outcomes, &distros, &plan, total_ms, json);
    Ok(())
}

fn record(store: &mut Store, report: ScanReport) -> Result<ScanOutcome> {
    let scan_id = store.save_scan(&report)?;
    let previous = store.recent_scans(&report.environment, 2)?;
    let changes = previous.get(1).map(|p| diff(&p.report, &report));
    Ok(ScanOutcome {
        scan_id,
        report,
        changes,
    })
}

fn open_existing(db: &Path) -> Result<Store> {
    if !db.exists() {
        bail!("no database at {}; run `steward scan` first", db.display());
    }
    Store::open(db).with_context(|| format!("opening {}", db.display()))
}

fn latest(store: &Store, selector: &str, n: usize) -> Result<(Environment, Vec<StoredScan>)> {
    let env = store
        .find_environment(selector)?
        .with_context(|| format!("unknown environment {selector:?}; see `steward environments`"))?;
    let scans = store.recent_scans(&env, n)?;
    if scans.is_empty() {
        bail!(
            "{selector} has not been scanned yet; run `steward scan{}`",
            wsl_hint(&env)
        );
    }
    Ok((env, scans))
}

fn wsl_hint(env: &Environment) -> String {
    match env.kind {
        steward_core::EnvKind::Wsl => format!(" --wsl {}", env.name),
        steward_core::EnvKind::Host => String::new(),
    }
}

fn environments(db: &Path, json: bool) -> Result<()> {
    let store = open_existing(db)?;
    let mut rows = Vec::new();
    for s in store.environments()? {
        let latest = store.recent_scans(&s.environment, 1)?.into_iter().next();
        let Some(r) = latest.map(|x| x.report) else {
            rows.push((s, None, None));
            continue;
        };
        // WSL distros: the virtual disk file on the host, and the space df reports as used
        // inside (scans before M3 did not record it).
        let disk = r.resources.wsl_vhdx_bytes.and_then(|vhdx| {
            let root = r.resources.disks.iter().find(|d| d.mount == "/")?;
            Some((vhdx, root.used_bytes?))
        });
        rows.push((s, r.os, disk));
    }
    output::print_environments(&rows, json);
    Ok(())
}

fn inventory(
    db: &Path,
    selector: &str,
    kind: Option<ComponentKind>,
    search: Option<String>,
    json: bool,
) -> Result<()> {
    let store = open_existing(db)?;
    let (env, scans) = latest(&store, selector, 1)?;
    let needle = search.map(|s| s.to_lowercase());
    let scan = &scans[0];
    let items: Vec<_> = scan
        .report
        .components
        .iter()
        .filter(|c| kind.is_none_or(|k| c.kind == k))
        .filter(|c| {
            needle.as_deref().is_none_or(|n| {
                [Some(&c.name), Some(&c.key), c.location.as_ref()]
                    .into_iter()
                    .flatten()
                    .any(|s| s.to_lowercase().contains(n))
            })
        })
        .collect();
    output::print_inventory(&env, scan, &items, json);
    Ok(())
}

fn changes(db: &Path, selector: &str, json: bool) -> Result<()> {
    let store = open_existing(db)?;
    let (env, scans) = latest(&store, selector, 2)?;
    let changes = scans
        .get(1)
        .map(|prev| diff(&prev.report, &scans[0].report));
    output::print_changes(&env, &scans, changes.as_ref(), json);
    Ok(())
}

fn health(db: &Path, selector: &str, json: bool) -> Result<()> {
    let store = open_existing(db)?;
    let (env, scans) = latest(&store, selector, 1)?;
    output::print_health(&env, &scans[0], json);
    Ok(())
}

fn capabilities(db: &Path, selector: &str, json: bool) -> Result<()> {
    let store = open_existing(db)?;
    let (env, scans) = latest(&store, selector, 1)?;
    output::print_capabilities(&env, &scans[0], json);
    Ok(())
}

fn delete_data(db: &Path, yes: bool, json: bool) -> Result<()> {
    if !yes {
        bail!(
            "this deletes {} and its history; re-run with --yes to confirm",
            db.display()
        );
    }
    let mut deleted = Vec::new();
    for suffix in ["", "-wal", "-shm"] {
        let mut p = db.as_os_str().to_owned();
        p.push(suffix);
        let p = PathBuf::from(p);
        if p.exists() {
            std::fs::remove_file(&p).with_context(|| format!("deleting {}", p.display()))?;
            deleted.push(p.display().to_string());
        }
    }
    let probe = probe_path(db);
    // remove_dir only succeeds on an empty directory, so nothing else is ever removed.
    if probe.is_dir() && std::fs::remove_dir(&probe).is_ok() {
        deleted.push(probe.display().to_string());
    }
    if json {
        println!("{}", json!({ "deleted": deleted }));
    } else if deleted.is_empty() {
        println!("Nothing to delete at {}", db.display());
    } else {
        for d in deleted {
            println!("deleted {d}");
        }
    }
    Ok(())
}
