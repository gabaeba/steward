//! `steward`: read-only workstation discovery with local history.

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use serde_json::json;
use steward_app::actions::{self, Here};
use steward_app::apply::{self, Cancel, Chosen};
use steward_app::check::CheckOptions;
use steward_app::policy::{self, Policy};
use steward_app::settings::{self, Settings};
use steward_app::update::{self, Latest};
use steward_app::updates::{Updates, updates};
use steward_app::{ScanOptions, latest, open_existing};
use steward_core::ComponentKind;
use steward_core::diff::diff;
use steward_core::text::{format_utc, now_ms};
use steward_online::http::Https;
use steward_store::{ActionState, Store};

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
    /// Say whether a newer steward exists, and install it after you said yes.
    ///
    /// Running it is the request to go online: it asks github.com, which redirects to
    /// release-assets.githubusercontent.com, for one public file, the feed of steward's latest
    /// release. It sends no name; like every request, its User-Agent names steward's version.
    /// When a newer release exists and this copy can update itself, it asks "Install steward X
    /// now?", then downloads the release file for this copy from the same hosts, checks its
    /// signature against the key built into steward, and runs its setup or replaces steward's
    /// files. It never asks for administrator rights; the MSI's Windows Installer does.
    Update {
        /// Only report; never install.
        #[arg(long, conflicts_with = "yes")]
        check: bool,
        /// Install without asking. Needed where there is no terminal to ask on, and with --json.
        #[arg(long)]
        yes: bool,
    },
    /// Turn the labelled updates into actions, each with its exact command. Runs nothing.
    ///
    /// Contacts nothing and writes nothing: it plans from the same labels as `steward updates`,
    /// applies the restrictions no policy can lift, then the rules in policies.json beside the
    /// settings file (`steward policy path`). It also lists the reinstalls of what verified
    /// actions replaced. Only `steward apply` runs an action, and only one prepared for approval.
    Plan {
        /// An action's or a reinstall's id from the list: show everything about it.
        id: Option<String>,
        /// Environment (repeatable; default: the one steward runs in).
        #[arg(long, value_name = "host|wsl:NAME")]
        env: Vec<String>,
    },
    /// Run one action prepared for approval, after showing everything about it and your yes.
    ///
    /// The id comes from `steward plan` and changes with every scan, check or policy change.
    /// steward runs actions in the environment it runs in, and from Windows in a running WSL
    /// distro; one at a time. It checks the manager's listing first, runs the exact command by
    /// absolute path under the manager's timeout, shows its output as it comes without storing
    /// it, checks the listing again and scans that environment. Ctrl+C cancels until the command
    /// starts; after that only its timeout stops it. The approval, the start and the result go to
    /// the action history (`steward history`).
    Apply {
        /// The action's or the reinstall's id from `steward plan`.
        id: String,
        /// Environment (repeatable; default: the one steward runs in), as for `steward plan`.
        #[arg(long, value_name = "host|wsl:NAME")]
        env: Vec<String>,
        /// Run it without asking. Needed where there is no terminal to ask on, and with --json.
        #[arg(long)]
        yes: bool,
    },
    /// Show the history of maintenance actions, oldest first: every approval, start and result.
    History,
    /// Locate or show the policy file.
    Policy {
        #[command(subcommand)]
        command: PolicyCommand,
    },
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
    /// Delete the database (scans, stored answers and the history of maintenance actions) and
    /// steward's probe directory. On Windows, deleting the default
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

#[derive(Subcommand)]
enum PolicyCommand {
    /// Print the policy file path and whether it exists.
    Path,
    /// Print the rules, the most specific first.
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
            let u = judged(&open_existing(&db)?, env, &settings, now)?;
            output::print_updates(&u, &settings.updates, now, cli.json);
            Ok(())
        }
        Command::Update { check, yes } => self_update(check, yes, cli.json),
        Command::Explain { name, env } => {
            let now = now_ms();
            let u = judged(&open_existing(&db)?, env, &Settings::load(&config()?)?, now)?;
            output::print_explain(&u, &u.find(&name)?, now, cli.json);
            Ok(())
        }
        Command::Plan { id, env } => {
            let config = config()?;
            let settings = Settings::load(&config)?;
            // An invalid policy file stops the plan before anything is read.
            let path = policy::path(&config);
            let policy = Policy::load(&path)?;
            let store = open_existing(&db)?;
            let now = now_ms();
            let u = judged(&store, env, &settings, now)?;
            let plan = actions::plan(&store, &u, &policy, &Here::current(), now)?;
            match id {
                Some(id) => {
                    match (
                        plan.actions.iter().find(|a| a.id == id),
                        plan.reinstalls.iter().find(|r| r.id == id),
                    ) {
                        (Some(a), _) => output::print_action(a, cli.json),
                        (None, Some(r)) => output::print_reinstall(r, cli.json),
                        (None, None) => bail!("no action {id:?} in the plan; see `steward plan`"),
                    }
                }
                None => output::print_plan(&plan, &path, policy.exists, now, cli.json),
            }
            Ok(())
        }
        Command::Apply { id, env, yes } => apply(&db, &config()?, &id, env, yes, cli.json),
        Command::History => {
            output::print_history(&open_existing(&db)?.action_history()?, cli.json);
            Ok(())
        }
        Command::Policy {
            command: PolicyCommand::Path,
        } => {
            output::print_policy_path(&policy::path(&config()?), cli.json);
            Ok(())
        }
        Command::Policy {
            command: PolicyCommand::Show,
        } => {
            let path = policy::path(&config()?);
            output::print_policy(&Policy::load(&path)?, &path, cli.json);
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
        if !confirmed(
            "Send this?",
            &mut std::io::stdin().lock(),
            &mut std::io::stderr(),
        )? {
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

fn judged(store: &Store, mut envs: Vec<String>, settings: &Settings, now: i64) -> Result<Updates> {
    if envs.is_empty() {
        envs.push(selector(None));
    }
    let opts = CheckOptions::from_settings(settings, false);
    updates(store, &envs, &opts, &settings.updates, now)
}

/// `steward update`: reports, then installs a newer release this copy can install, after a yes
/// on the terminal or `--yes`. `--check` only reports, and `--json` never asks.
fn self_update(check: bool, yes: bool, json: bool) -> Result<()> {
    let https = Https::new().map_err(anyhow::Error::msg)?;
    let exe = std::env::current_exe().context("finding the running steward")?;
    let report = update::report(&https, &exe, update::PUBLIC_KEY);
    if let Latest::Failed { why } = &report.latest {
        bail!("could not read steward's latest release: {why}");
    }
    let installable = report.installable().filter(|_| !check);
    // With --json the report is printed once, with what the install did when it runs now.
    if !(json && yes && installable.is_some()) {
        output::print_update(&report, None, json);
    }
    let Some((feed, kind)) = installable else {
        if check && !json && report.installable().is_some() {
            println!("Run `steward update` without --check to install it.");
        }
        return Ok(());
    };
    let version = &feed.version;
    let terminal = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    let consent = consent(yes, json, terminal);
    // A setup cannot replace a program that runs. The NSIS setup closes a running window
    // without asking; what Windows Installer does with one has not been seen yet.
    if !matches!(consent, Consent::Refused(_)) {
        match kind {
            update::Kind::Nsis => eprintln!(
                "The setup closes a running steward window; end any other running steward \
                 command first."
            ),
            update::Kind::Msi => {
                eprintln!("Close every steward window and end every other steward command first.")
            }
            _ => {}
        }
    }
    match consent {
        Consent::Given => {}
        Consent::Refused(why) => {
            bail!("nothing was installed: {why}; pass --yes to install steward {version}")
        }
        Consent::Ask => {
            let question = format!("Install steward {version} now?");
            if !confirmed(
                &question,
                &mut std::io::stdin().lock(),
                &mut std::io::stderr(),
            )? {
                println!("Nothing was installed.");
                return Ok(());
            }
        }
    }
    let appimage = std::env::var_os("APPIMAGE").map(PathBuf::from);
    let appdir = std::env::var_os("APPDIR").map(PathBuf::from);
    let downloads = update::downloads().context("no home directory to download into")?;
    let installed = update::Installed {
        kind,
        exe: &exe,
        appimage: appimage.as_deref(),
        appdir: appdir.as_deref(),
        downloads: &downloads,
    };
    let done = update::install(&https, feed, &installed, false, update::PUBLIC_KEY)
        .map_err(|why| anyhow::anyhow!("could not install steward {version}: {why}"))?;
    if json {
        output::print_update(&report, Some(&done.text), true);
    } else {
        println!("{}", done.text);
    }
    Ok(())
}

/// `steward apply`: finds a prepared action or reinstall in the plan, shows everything about it,
/// runs it after a yes on the terminal or `--yes`, then scans the environment it changed.
fn apply(
    db: &Path,
    config: &Path,
    id: &str,
    envs: Vec<String>,
    yes: bool,
    json: bool,
) -> Result<()> {
    let mut store = open_existing(db)?;
    let here = Here::current();
    // The plan as it stands at `now`, from the settings and policies as they are then.
    let planned = |store: &Store, now: i64| -> Result<(actions::Plan, Updates, Settings)> {
        let settings = Settings::load(config)?;
        let policy = Policy::load(&policy::path(config))?;
        let u = judged(store, envs.clone(), &settings, now)?;
        let plan = actions::plan(store, &u, &policy, &here, now)?;
        Ok((plan, u, settings))
    };
    let now = now_ms();
    let (plan, u, settings) = planned(&store, now)?;
    let spec = apply::resolve(&plan, &u, id, now)?;
    let (disclosure, reinstall_of) = match apply::choose(&plan, id)? {
        Chosen::Action(a) => (output::action_text(a), None),
        Chosen::Reinstall(r) => (output::reinstall_text(r), Some(r.of.clone())),
    };
    // Shown before anything runs; standard output stays clean for --json.
    if json {
        eprint!("{disclosure}");
    } else {
        print!("{disclosure}");
    }
    let terminal = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    let how = match consent(yes, json, terminal) {
        Consent::Given => "approved with --yes",
        Consent::Refused(why) => bail!("nothing was run: {why}; pass --yes to run action {id}"),
        Consent::Ask => {
            if !confirmed(
                "Run this action now?",
                &mut std::io::stdin().lock(),
                &mut std::io::stderr(),
            )? {
                println!("Nothing was run.");
                return Ok(());
            }
            "approved on the terminal"
        }
    };
    // A question can stay open for days: the plan made again now must still run the same.
    let now = now_ms();
    let again = planned(&store, now).and_then(|(plan, u, _)| apply::resolve(&plan, &u, id, now));
    apply::unchanged(&spec, again)?;
    let approval = match &reinstall_of {
        Some(of) => format!("{how}; reinstall of action {of}"),
        None => how.to_string(),
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let cancel = std::sync::Arc::new(Cancel::default());
    {
        let _entered = rt.enter();
        let mut interrupts = interrupts().context("listening for Ctrl+C")?;
        let cancel = cancel.clone();
        // At the latest: `timeout`'s own time and steward's backstop after it.
        let ends_ms = 1000 * i64::try_from(spec.timeout_secs + 60).unwrap_or(i64::MAX / 2000);
        rt.spawn(async move {
            while interrupts.recv().await.is_some() {
                // A closed stderr must not end steward while the command runs.
                let mut err = std::io::stderr().lock();
                let _ = match cancel.request() {
                    None => writeln!(err, "Cancelling: the command has not started and will not."),
                    Some(started) => writeln!(
                        err,
                        "The command cannot be stopped now; its timeout ends it by {} at the latest.",
                        format_utc(started + ends_ms)
                    ),
                };
            }
        });
    }
    let echo: fn(&str) = |line| {
        let _ = writeln!(std::io::stderr().lock(), "    {line}");
    };
    let outcome = rt.block_on(apply::run(
        &store,
        db,
        &spec,
        &approval,
        &here,
        &cancel,
        Some(echo),
    ))?;
    let scan = outcome.ran.then(|| {
        let retention = ScanOptions::from_settings(&settings).retention;
        rt.block_on(steward_app::rescan(
            &mut store,
            db,
            &spec.environment,
            here.is_local(&spec.environment),
            retention,
        ))
        .map_err(|e| format!("{e:#}"))
    });
    // A verified action may be undone by a reinstall of its own.
    let reinstall =
        if outcome.state == ActionState::Verified && scan.as_ref().is_some_and(Result::is_ok) {
            let (plan, _, _) = planned(&store, now_ms())?;
            plan.reinstalls.into_iter().find(|r| r.of == spec.id)
        } else {
            None
        };
    output::print_applied(
        &spec,
        &outcome,
        scan.as_ref().map(|s| s.as_ref().map_err(Clone::clone)),
        reinstall.as_ref(),
        json,
    );
    if outcome.state != ActionState::Verified {
        bail!(
            "action {id} ended {}; see `steward history`",
            outcome.state.as_str()
        );
    }
    Ok(())
}

#[cfg(windows)]
fn interrupts() -> std::io::Result<tokio::signal::windows::CtrlC> {
    tokio::signal::windows::ctrl_c()
}

#[cfg(unix)]
fn interrupts() -> std::io::Result<tokio::signal::unix::Signal> {
    tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
}

#[derive(Debug, PartialEq)]
enum Consent {
    Given,
    Ask,
    Refused(&'static str),
}

/// Whether installing has the user's yes: `--yes`, or an answer on the terminal. `--json` never
/// asks.
fn consent(yes: bool, json: bool, terminal: bool) -> Consent {
    match (yes, json, terminal) {
        (true, _, _) => Consent::Given,
        (false, true, _) => Consent::Refused("--json never asks"),
        (false, false, false) => Consent::Refused("there is no terminal to ask on"),
        (false, false, true) => Consent::Ask,
    }
}

/// Asks `question` on the terminal. Only a clear yes counts.
fn confirmed(
    question: &str,
    input: &mut impl BufRead,
    out: &mut impl Write,
) -> std::io::Result<bool> {
    write!(out, "{question} [y/N] ")?;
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
            "this deletes {} with its scan history, its stored answers and the history of \
             maintenance actions; re-run with --yes to confirm",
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
            let mut asked = Vec::new();
            let sent = confirmed(
                "Install steward 0.2.0 now?",
                &mut typed.as_bytes(),
                &mut asked,
            );
            assert_eq!(sent.ok(), Some(want), "{typed:?}");
            assert_eq!(asked, b"Install steward 0.2.0 now? [y/N] ");
        }
    }

    #[test]
    fn an_update_installs_only_after_a_yes() {
        assert_eq!(consent(true, false, false), Consent::Given);
        assert_eq!(consent(true, true, false), Consent::Given);
        assert_eq!(consent(false, false, true), Consent::Ask);
        assert_eq!(
            consent(false, false, false),
            Consent::Refused("there is no terminal to ask on")
        );
        assert_eq!(
            consent(false, true, true),
            Consent::Refused("--json never asks")
        );
    }
}
