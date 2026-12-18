//! `steward`: read-only workstation discovery with local history.

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use serde_json::json;
use steward_app::check::CheckOptions;
use steward_app::settings::{self, Settings};
use steward_app::update::{self, Latest};
use steward_app::updates::{Updates, updates};
use steward_app::{ScanOptions, latest, open_existing};
use steward_core::ComponentKind;
use steward_core::diff::diff;
use steward_core::text::now_ms;
use steward_online::http::Https;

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
    /// Settings file. Defaults to config.json in the platform's configuration directory.
    #[arg(long, global = true, env = "STEWARD_CONFIG", value_name = "PATH")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Scan this machine (read-only). On Windows also lists WSL distros without starting them.
    Scan {
        /// Also scan this WSL distro (repeatable). A stopped distro is skipped unless --allow-start.
        /// Replaces the distros chosen in the settings file.
        #[arg(long = "wsl", value_name = "NAME")]
        wsl: Vec<String>,
        /// Also scan every running WSL distro except Docker Desktop's. Replaces the settings file's choice.
        #[arg(long)]
        all_running_wsl: bool,
        /// Allow starting a stopped distro selected for this scan.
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
        /// Mark this finding of the latest scan as expected. It shows again if its items change.
        #[arg(long, value_name = "FINDING_ID", conflicts_with = "unexpect")]
        expect: Option<String>,
        /// Remove the expected mark from this finding.
        #[arg(long, value_name = "FINDING_ID")]
        unexpect: Option<String>,
    },
    /// Ask public registries and OSV.dev about newer versions and security advisories.
    ///
    /// With `steward update`, the only command that uses the network. It first prints every host
    /// it contacts and every package name and version it sends, then asks whether to send it.
    /// It also asks for steward's own latest release, unless the settings turn that off.
    Check {
        /// Environment (repeatable; default: the one steward runs in).
        #[arg(long, value_name = "host|wsl:NAME")]
        env: Vec<String>,
        /// Print what would be sent and stop. Contacts nothing.
        #[arg(long)]
        dry_run: bool,
        /// Ask again even when the stored answers are still fresh.
        #[arg(long)]
        refresh: bool,
        /// Send the list without asking first. Needed where there is no terminal to ask on.
        #[arg(long)]
        yes: bool,
    },
    /// Say which updates to install, from the latest scan and the stored answers.
    ///
    /// Contacts nothing: run `steward check` first. Deterministic rules give each update one of
    /// seven labels. Answers older than 7 days are not used.
    Updates {
        /// Environment (repeatable; default: the one steward runs in).
        #[arg(long, value_name = "host|wsl:NAME")]
        env: Vec<String>,
    },
    /// Say whether a newer steward exists. Only reports; installs nothing.
    ///
    /// Running it is the request to go online: it asks github.com, which redirects to
    /// release-assets.githubusercontent.com, for one public file, the feed of steward's latest
    /// release. It sends no name and no version.
    Update,
    /// Say why a component has its label, with every source.
    Explain {
        /// Its name, its package name, or its key from `steward inventory --json`.
        name: String,
        /// Environment (repeatable; default: the one steward runs in).
        #[arg(long, value_name = "host|wsl:NAME")]
        env: Vec<String>,
    },
    /// Show what each adapter could and could not do in the latest scan.
    Capabilities {
        /// Environment (default: the one steward runs in).
        #[arg(long, value_name = "host|wsl:NAME")]
        env: Option<String>,
    },
    /// Locate, export or delete local data.
    Data {
        #[command(subcommand)]
        command: DataCommand,
    },
    /// Locate or show the settings file.
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
}

#[derive(Subcommand)]
enum DataCommand {
    /// Print the database path.
    Path,
    /// Write every environment, its retained scans and its expected findings as one JSON document.
    Export {
        /// Write to this file instead of standard output.
        #[arg(long, value_name = "FILE")]
        output: Option<PathBuf>,
        /// Overwrite the output file if it exists.
        #[arg(long, requires = "output")]
        force: bool,
    },
    /// Delete the database and steward's probe directory. On Windows, deleting the default
    /// database also removes the desktop window's notification registration.
    Delete {
        /// Confirm deletion.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum ConfigCommand {
    /// Print the settings file path and whether it exists.
    Path,
    /// Print the effective settings as JSON, defaults included.
    Show,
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
        None => steward_app::default_db()?,
    };
    // Resolved only by the commands that read settings.
    let config = || cli.config.clone().map_or_else(settings::default_path, Ok);
    match cli.command {
        Command::Scan {
            wsl,
            all_running_wsl,
            allow_start,
        } => {
            let mut opts = ScanOptions::from_settings(&Settings::load(&config()?)?);
            if !wsl.is_empty() || all_running_wsl {
                opts.wsl = wsl;
                opts.all_running_wsl = all_running_wsl;
            }
            // --allow-start approves starting the distros this scan names, and only those.
            if allow_start {
                opts.allow_start = opts.wsl.clone();
            }
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            let result = rt.block_on(steward_app::scan(&db, &opts))?;
            output::print_scan(&db, &result, cli.json);
            Ok(())
        }
        Command::Environments => {
            let rows = steward_app::environment_rows(&open_existing(&db)?)?;
            output::print_environments(&rows, cli.json);
            Ok(())
        }
        Command::Inventory { env, kind, search } => {
            inventory(&db, &selector(env), kind.map(Into::into), search, cli.json)
        }
        Command::Changes { env } => changes(&db, &selector(env), cli.json),
        Command::Health {
            env,
            expect,
            unexpect,
        } => health(&db, &selector(env), expect, unexpect, cli.json),
        Command::Check {
            env,
            dry_run,
            refresh,
            yes,
        } => {
            let opts = CheckOptions::from_settings(&Settings::load(&config()?)?, refresh);
            check(&db, env, &opts, dry_run, yes, cli.json)
        }
        Command::Updates { env } => {
            let settings = Settings::load(&config()?)?;
            let now = now_ms();
            let u = judged(&db, env, &settings, now)?;
            output::print_updates(&u, &settings.updates, now, cli.json);
            Ok(())
        }
        Command::Update => {
            let https = Https::new().map_err(anyhow::Error::msg)?;
            let exe = std::env::current_exe().context("finding the running steward")?;
            let report = update::report(&https, &exe, update::PUBLIC_KEY);
            if let Latest::Failed { why } = &report.latest {
                bail!("could not read steward's latest release: {why}");
            }
            output::print_update(&report, cli.json);
            Ok(())
        }
        Command::Explain { name, env } => {
            let now = now_ms();
            let u = judged(&db, env, &Settings::load(&config()?)?, now)?;
            output::print_explain(&u, &u.find(&name)?, now, cli.json);
            Ok(())
        }
        Command::Capabilities { env } => capabilities(&db, &selector(env), cli.json),
        Command::Data {
            command: DataCommand::Path,
        } => {
            output::print_data_path(&db, cli.json);
            Ok(())
        }
        Command::Data {
            command: DataCommand::Export { output, force },
        } => export(&db, output.as_deref(), force, cli.json),
        Command::Data {
            command: DataCommand::Delete { yes },
        } => delete_data(&db, yes, cli.json),
        Command::Config {
            command: ConfigCommand::Path,
        } => {
            output::print_config_path(&config()?, cli.json);
            Ok(())
        }
        Command::Config {
            command: ConfigCommand::Show,
        } => {
            let s = Settings::load(&config()?)?;
            println!("{}", serde_json::to_string_pretty(&s)?);
            Ok(())
        }
    }
}

/// `--env`, or the environment steward runs in (`wsl:<distro>` when run inside WSL).
fn selector(env: Option<String>) -> String {
    env.unwrap_or_else(steward_discovery::local_selector)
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

fn health(
    db: &Path,
    selector: &str,
    expect: Option<String>,
    unexpect: Option<String>,
    json: bool,
) -> Result<()> {
    let store = open_existing(db)?;
    let (env, scans) = latest(&store, selector, 1)?;
    let findings = &scans[0].report.findings;
    if let Some(id) = &expect {
        let f = findings.iter().find(|f| &f.id == id).with_context(|| {
            format!("no finding {id:?} in the latest scan of {selector}; see `steward health`")
        })?;
        store.mark_expected(&env, f)?;
    }
    if let Some(id) = &unexpect
        && !store.unmark_expected(&env, id)?
    {
        bail!("{id:?} is not marked as expected in {selector}");
    }
    let (open, expected) = steward_app::split_expected(&store, &env, findings)?;
    if !json {
        if let Some(id) = expect {
            println!("Marked {id} as expected; it shows again if its items change.");
        }
        if let Some(id) = unexpect {
            println!("Removed the expected mark from {id}.");
        }
    }
    output::print_health(&env, &scans[0], &open, &expected, json);
    Ok(())
}

fn check(
    db: &Path,
    mut envs: Vec<String>,
    opts: &CheckOptions,
    dry_run: bool,
    yes: bool,
    json: bool,
) -> Result<()> {
    if envs.is_empty() {
        envs.push(selector(None));
    }
    let mut store = open_existing(db)?;
    let plan = steward_app::check::plan(&store, &envs, opts, now_ms())?;
    let disclosure = output::disclosure_text(&plan);
    if dry_run {
        output::print_dry_run(&plan, &disclosure, json);
        return Ok(());
    }
    // Shown before anything is sent; standard output stays clean for --json.
    if json {
        eprint!("{disclosure}");
    } else {
        print!("{disclosure}");
    }
    if !yes && plan.disclosures.iter().any(|d| d.contacted) {
        if !(std::io::stdin().is_terminal() && std::io::stderr().is_terminal()) {
            bail!("nothing was sent: there is no terminal to ask on; pass --yes to send this list");
        }
        if !confirmed(&mut std::io::stdin().lock(), &mut std::io::stderr())? {
            output::print_dry_run(&plan, "", json);
            return Ok(());
        }
    }
    let https = Https::new().map_err(anyhow::Error::msg)?;
    // Nothing stops a check from the command line.
    let never = std::sync::atomic::AtomicBool::new(false);
    let report = steward_app::check::run(&mut store, &plan, opts, &https, &never)?;
    output::print_check(&plan, &report, json);
    Ok(())
}

fn judged(db: &Path, mut envs: Vec<String>, settings: &Settings, now: i64) -> Result<Updates> {
    if envs.is_empty() {
        envs.push(selector(None));
    }
    let opts = CheckOptions::from_settings(settings, false);
    updates(&open_existing(db)?, &envs, &opts, &settings.updates, now)
}

/// Asks whether to send the list just printed. Only a clear yes counts.
fn confirmed(input: &mut impl BufRead, out: &mut impl Write) -> std::io::Result<bool> {
    write!(out, "Send this? [y/N] ")?;
    out.flush()?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

fn capabilities(db: &Path, selector: &str, json: bool) -> Result<()> {
    let store = open_existing(db)?;
    let (env, scans) = latest(&store, selector, 1)?;
    output::print_capabilities(&env, &scans[0], json);
    Ok(())
}

fn export(db: &Path, file: Option<&Path>, force: bool, json: bool) -> Result<()> {
    let doc = steward_app::export(&open_existing(db)?)?;
    let text = serde_json::to_string_pretty(&doc)? + "\n";
    let Some(file) = file else {
        print!("{text}");
        return Ok(());
    };
    let mut f = if force {
        std::fs::File::create(file)
    } else {
        std::fs::File::create_new(file)
    }
    .with_context(|| {
        if file.exists() && !force {
            format!("{} exists; pass --force to overwrite it", file.display())
        } else {
            format!("creating {}", file.display())
        }
    })?;
    f.write_all(text.as_bytes())
        .with_context(|| format!("writing {}", file.display()))?;
    let n = doc["environments"].as_array().map_or(0, Vec::len);
    if json {
        println!("{}", json!({ "output": file, "environments": n }));
    } else {
        println!("Exported {n} environment(s) to {}", file.display());
    }
    Ok(())
}

fn delete_data(db: &Path, yes: bool, json: bool) -> Result<()> {
    if !yes {
        bail!(
            "this deletes {} and its history; re-run with --yes to confirm",
            db.display()
        );
    }
    let mut deleted: Vec<String> = steward_app::delete_data(db)?
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    deleted.extend(steward_app::delete_notification_registration(db)?);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_clear_yes_sends_the_list() {
        for (typed, want) in [
            ("y\n", true),
            ("YES\r\n", true),
            ("\n", false),
            ("", false),
            ("n\n", false),
            ("yes please\n", false),
        ] {
            let sent = confirmed(&mut typed.as_bytes(), &mut Vec::new());
            assert_eq!(sent.ok(), Some(want), "{typed:?}");
        }
    }
}
