//! `steward`: read-only workstation discovery with local history.

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use serde_json::json;
use steward_app::actions::{self, Here};
use steward_app::apply::{self, Cancel};
use steward_app::authorize::{self, Authorization, Authorizations};
use steward_app::check::CheckOptions;
use steward_app::dependencies::{self, Named, Step};
use steward_app::health;
use steward_app::maintain;
use steward_app::migration;
use steward_app::policy::{self, Policy};
use steward_app::repos::{self, Repositories};
use steward_app::settings::{self, Settings};
use steward_app::update::{self, Latest};
use steward_app::updates::{Label, Updates, repository_updates, updates};
use steward_app::{ScanOptions, latest, open_existing};
use steward_core::ComponentKind;
use steward_core::diff::diff;
use steward_core::text::{format_utc, now_ms};
use steward_online::http::Https;
use steward_store::{ActionState, Store};

mod files;
mod output;
mod performance;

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
    ///
    /// With --repo it compares the versions of tools a registered repository asks for (rust-toolchain.toml,
    /// rust-version, engines, packageManager, .nvmrc, .node-version, .tool-versions) with what the latest
    /// scan of that repository's own environment found. It works from the last `steward repo scan` and the
    /// last `steward scan`, runs nothing and contacts nothing.
    Health {
        /// Environment (default: the one steward runs in).
        #[arg(long, value_name = "host|wsl:NAME")]
        env: Option<String>,
        /// A registered repository (repeatable), instead of an environment.
        #[arg(long, value_name = "NAME", conflicts_with = "env")]
        repo: Vec<String>,
        /// Mark this finding of the latest scan as expected. It shows again if its items change.
        #[arg(long, value_name = "FINDING_ID", conflicts_with = "unexpect")]
        expect: Option<String>,
        /// Remove the expected mark from this finding.
        #[arg(long, value_name = "FINDING_ID")]
        unexpect: Option<String>,
    },
    /// Show how scan times, free disk space, disk files and installed counts changed over time.
    ///
    /// Every scan leaves its values in a small history that lasts longer than the scan. One value a day
    /// counts, that of the day's last scan. The newest five are compared with the ones before them, and
    /// the times also before and after a new version of the system. Reads only the database.
    Performance {
        /// One value, day by day: scan, free:C:, disk-file, time:<part> or count:<part>, as the list names them.
        value: Option<String>,
        /// Environment (default: the one steward runs in).
        #[arg(long, value_name = "host|wsl:NAME")]
        env: Option<String>,
    },
    /// Ask public registries and OSV.dev about newer versions and security advisories.
    ///
    /// With `steward update`, the only command that uses the network. It first prints every host
    /// it contacts and every package name and version it sends, then asks whether to send it.
    /// It also asks for steward's own latest release, unless the settings turn that off.
    /// A registered repository takes part only when --repo names it, and a professional one never does.
    Check {
        /// Environment (repeatable; default: the one steward runs in, or none with --repo).
        #[arg(long, value_name = "host|wsl:NAME")]
        env: Vec<String>,
        /// A registered personal repository (repeatable), from its last `steward repo scan`.
        #[arg(long, value_name = "NAME")]
        repo: Vec<String>,
        /// Ask only about this package of the repositories, and what its migration plan needs: the versions between, the
        /// crates that need it and its release notes. See `steward explain --to`.
        #[arg(
            long,
            value_name = "PACKAGE",
            requires = "repo",
            conflicts_with = "env"
        )]
        package: Option<String>,
        /// The repository on GitHub that has the release notes. crates.io names none; npm's can be another one.
        #[arg(long, value_name = "OWNER/REPOSITORY", requires = "package")]
        notes_from: Option<String>,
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
    /// seven labels. Answers older than 7 days are not used. With --repo it also says what the
    /// requirements in the repository's manifests allow; steward changes nothing in it.
    Updates {
        /// Environment (repeatable; default: the one steward runs in, or none with --repo).
        #[arg(long, value_name = "host|wsl:NAME")]
        env: Vec<String>,
        /// A registered personal repository (repeatable), after `steward check --repo`.
        #[arg(long, value_name = "NAME")]
        repo: Vec<String>,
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
    /// settings file (`steward policy path`), and names the standing authorization that covers
    /// an action (`steward authorization show`). It also lists the reinstalls of what verified
    /// actions replaced. Only `steward apply` and `steward maintain` run an action, and only
    /// one prepared for approval.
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
    /// Run, after one yes for the list, the actions prepared for approval that a standing
    /// authorization covers.
    ///
    /// Lists each covered action with its exact command and the authorization that covers it, and
    /// the covered ones it will not run and why; --dry-run stops there, printing every action's
    /// full disclosure and what each authorization covers. Otherwise it asks "Run these N
    /// actions now?" (or needs --yes), then runs them one at a time in plan order exactly as
    /// `steward apply` runs one, after showing each one's disclosure: the plan is made again
    /// first and must give the same command, still covered by the same authorization. It stops
    /// at the first action that does not end verified. Ctrl+C cancels the current action until
    /// its command starts, and no further action starts.
    Maintain {
        /// Environment (repeatable; default: the one steward runs in), as for `steward plan`.
        #[arg(long, value_name = "host|wsl:NAME")]
        env: Vec<String>,
        /// List what would run and stop. Runs and writes nothing.
        #[arg(long, conflicts_with = "yes")]
        dry_run: bool,
        /// Run the list without asking. Needed where there is no terminal to ask on, and with --json.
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
    /// Create, show or revoke standing authorizations (Level 3).
    ///
    /// An authorization lets `steward maintain` run, without asking for each one, the actions a
    /// policy prepared for approval in its scope: one environment, npm, pipx or uv, optionally
    /// one package, the labels it names (Safe to update, Security update recommended) and at
    /// most a minor-version jump, until it expires (at most 90 days). They live in
    /// authorizations.json beside the settings file.
    Authorization {
        #[command(subcommand)]
        command: AuthorizationCommand,
    },
    /// Say why a component has its label, with every source.
    ///
    /// With --to it says instead what a step to a newer version means for a repository that uses the package: the versions
    /// between, which manifests would have to change, who else needs it, what the version asks of Rust or Node.js,
    /// advisories, whether it is marked as given up, and release notes. For packages of Cargo, npm, pnpm and Yarn. It
    /// contacts nothing and changes nothing: `steward check --repo NAME --package PACKAGE` asks for what is missing.
    Explain {
        /// Its name, its package name, or its key from `steward inventory --json`.
        name: String,
        /// Environment (repeatable; default: the one steward runs in, or none with --repo).
        #[arg(long, value_name = "host|wsl:NAME")]
        env: Vec<String>,
        /// A registered repository (repeatable) that uses it.
        #[arg(long, value_name = "NAME")]
        repo: Vec<String>,
        /// Plan the step to this version, or to the newest with `latest`.
        #[arg(
            long,
            value_name = "VERSION|latest",
            requires = "repo",
            conflicts_with = "env"
        )]
        to: Option<String>,
        /// Name everything in the plan, and list every version between.
        #[arg(long, requires = "to")]
        all: bool,
        /// Print the stored release notes of one version of the step instead of the plan, or of `all` its versions as one
        /// text that does not name your repository.
        #[arg(
            long,
            value_name = "VERSION|all",
            requires = "to",
            conflicts_with = "all"
        )]
        notes: Option<String>,
    },
    /// Show what each adapter could and could not do in the latest scan.
    Capabilities {
        /// Environment (default: the one steward runs in).
        #[arg(long, value_name = "host|wsl:NAME")]
        env: Option<String>,
    },
    /// Register repositories and show which packages they use.
    ///
    /// Offline: reads the lock files and manifests of Cargo, npm, pnpm, Yarn, Go and Python, the workflows of
    /// GitHub Actions, Dockerfiles and Compose files in the folders you register, and nothing else in them. It runs nothing from a
    /// repository, no package manager either, and writes nothing into it. `steward scan` leaves
    /// repositories out, and an online check asks about one only when `steward check --repo` names it.
    /// They are listed in repositories.json beside the settings file.
    Repo {
        #[command(subcommand)]
        command: RepoCommand,
    },
    /// Registered configuration files, their snapshots and what changed.
    ///
    /// steward reads only the files you register, one by one, and only when a command here asks for it. It
    /// never writes to one and never sends anything about them. What looks like a secret is left out before
    /// anything is stored or shown; read `docs/SECURITY.md` for what steward cannot recognize. The files are
    /// listed in files.json beside the settings file. steward's own settings are under `steward config`.
    File {
        #[command(subcommand)]
        command: files::FileCommand,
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
    /// Write every environment, its retained scans, its expected findings and the values kept of its
    /// past scans, the last reading of each registered repository and the snapshots of each registered
    /// configuration file, as one JSON document.
    Export {
        /// Write to this file instead of standard output.
        #[arg(long, value_name = "FILE")]
        output: Option<PathBuf>,
        /// Overwrite the output file if it exists.
        #[arg(long, requires = "output")]
        force: bool,
    },
    /// Delete the database (scans and the values kept of past ones, stored answers, the history of maintenance
    /// actions, the readings of repositories and the snapshots of configuration files) and steward's probe directory. On
    /// Windows, deleting the default database also removes the desktop window's notification
    /// registration. The settings, policies.json, authorizations.json, repositories.json and
    /// files.json stay.
    Delete {
        /// Confirm deletion.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum RepoCommand {
    /// Register a repository's folder. Reads no file in it.
    ///
    /// The folder must have .git at its top. A professional repository is never read, and its
    /// folder not even looked at, unless you pass --read-offline.
    #[command(group = clap::ArgGroup::new("kind").required(true))]
    Add {
        /// The folder. For --env wsl:NAME, its path inside the distro.
        path: String,
        /// Your own: steward reads it when you ask.
        #[arg(long, group = "kind")]
        personal: bool,
        /// For work: steward does not read it.
        #[arg(long, group = "kind")]
        professional: bool,
        /// Allow steward to read the professional repository, offline.
        #[arg(long)]
        read_offline: bool,
        /// Confirm that its projects with pnpm or with Yarn 2 or later use npm's public registry. Without it an
        /// online check sends no name from them, since their lock files do not say it. For a personal one.
        #[arg(long)]
        public_npm_registry: bool,
        /// Confirm that its Poetry projects use PyPI. Without it an online check sends no name from them, since
        /// poetry.lock names an index only when it is another one. For a personal one.
        #[arg(long)]
        public_pypi: bool,
        /// Confirm that the modules its Go projects require are public. Without it an online check sends no
        /// name of one, since no file of Go's says it. For a personal one.
        #[arg(long)]
        public_go_modules: bool,
        /// Confirm that the actions its GitHub Actions workflows use are public. Without it an online check
        /// sends no name of one, since no file says it. For a personal one.
        #[arg(long)]
        public_github_actions: bool,
        /// An npm scope or an owner of Go modules and actions (github.com/me) whose packages are public
        /// (repeatable), such as the one of its own packages, which would count as private. For a personal one.
        #[arg(long = "public-scope", value_name = "@SCOPE|OWNER")]
        public_scopes: Vec<String>,
        /// Where the folder is (default: the environment steward runs in).
        #[arg(long, value_name = "host|wsl:NAME")]
        env: Option<String>,
        /// What to call it (default: the folder's name).
        #[arg(long)]
        name: Option<String>,
    },
    /// List the registered repositories and when each was last read.
    List,
    /// Read the named repositories, or all, and keep what they use in place of the last reading.
    Scan {
        #[arg(value_name = "NAME")]
        names: Vec<String>,
    },
    /// Show what a repository uses, from its last reading.
    Show {
        name: String,
        /// Also list the packages that only other packages need.
        #[arg(long)]
        all: bool,
        /// Only packages with this in their name, without case.
        #[arg(long, value_name = "TEXT")]
        search: Option<String>,
        /// Only packages that a lock file has in more than one version, whoever needs them.
        #[arg(long)]
        duplicates: bool,
    },
    /// Forget a repository and its reading. Its folder is not touched.
    Remove { name: String },
    /// Print the repository file path and whether it exists.
    Path,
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

#[derive(Subcommand)]
enum AuthorizationCommand {
    /// Print the authorization file path and whether it exists.
    Path,
    /// Print each authorization with its state and, when there is a database, what it covers.
    Show,
    /// Create an authorization, after showing what it grants and your yes.
    Add {
        /// Environment (default: the one steward runs in).
        #[arg(long, value_name = "host|wsl:NAME")]
        env: Option<String>,
        #[arg(long, value_enum)]
        manager: AuthManager,
        /// Only this package (default: every package of the manager).
        #[arg(long)]
        package: Option<String>,
        /// A label it allows (repeatable; default: safe-to-update).
        #[arg(long = "label", value_enum)]
        labels: Vec<AuthLabel>,
        /// How long it lasts.
        #[arg(long, default_value_t = authorize::DEFAULT_DAYS,
              value_parser = clap::value_parser!(u32).range(1..=i64::from(authorize::MAX_DAYS)))]
        days: u32,
        /// Create it without asking. Needed where there is no terminal to ask on, and with --json.
        #[arg(long)]
        yes: bool,
    },
    /// Delete an authorization. It only takes permission away, so it does not ask.
    Revoke {
        /// Its id from `steward authorization show`.
        id: String,
    },
}

/// The managers an authorization may name: those steward runs.
#[derive(Clone, Copy, ValueEnum)]
enum AuthManager {
    Npm,
    Pipx,
    Uv,
}

#[derive(Clone, Copy, ValueEnum)]
enum AuthLabel {
    SafeToUpdate,
    SecurityUpdateRecommended,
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
        Command::Performance { value, env } => {
            performance::run(&db, &selector(env), value.as_deref(), cli.json)
        }
        Command::Health {
            env,
            repo,
            expect,
            unexpect,
        } => {
            if repo.is_empty() {
                health(&db, &selector(env), expect, unexpect, cli.json)
            } else {
                repository_health(&db, &config()?, &repo, expect, unexpect, cli.json)
            }
        }
        Command::Check {
            env,
            repo,
            package,
            notes_from,
            dry_run,
            refresh,
            yes,
        } => {
            let config = config()?;
            let opts = CheckOptions::from_settings(&Settings::load(&config)?, refresh);
            let step = package.map(|p| Step::new(&p, notes_from.as_deref()));
            let (envs, store, named) =
                asked_about(&db, &config, env, &repo, step.transpose()?, &opts)?;
            check(store, &envs, named, &opts, dry_run, yes, cli.json)
        }
        Command::Updates { env, repo } => {
            let config = config()?;
            let settings = Settings::load(&config)?;
            let opts = CheckOptions::from_settings(&settings, false);
            let (envs, store, named) = asked_about(&db, &config, env, &repo, None, &opts)?;
            let (now, periods) = (now_ms(), &settings.updates);
            let u = updates(&store, &envs, &opts, periods, now)?;
            let r = repository_updates(&store, named, &opts, periods, now)?;
            output::print_updates(&u, &r, periods, now, cli.json);
            Ok(())
        }
        Command::Update { check, yes } => self_update(check, yes, cli.json),
        Command::Explain {
            name,
            repo,
            to: Some(to),
            all,
            notes,
            ..
        } => planned_step(&db, &config()?, &name, &repo, &to, all, notes, cli.json),
        Command::Explain {
            name, env, repo, ..
        } => {
            let config = config()?;
            let settings = Settings::load(&config)?;
            let opts = CheckOptions::from_settings(&settings, false);
            let (envs, store, named) = asked_about(&db, &config, env, &repo, None, &opts)?;
            let (now, periods) = (now_ms(), &settings.updates);
            let r = repository_updates(&store, named, &opts, periods, now)?;
            let used = r.find(&name);
            let u = updates(&store, &envs, &opts, periods, now)?;
            let installed = if used.is_empty() && !envs.is_empty() {
                u.find(&name)?
            } else {
                u.find(&name).unwrap_or_default()
            };
            if used.is_empty() && installed.is_empty() {
                bail!(no_answer_about(&r.named, r.why_not_asked(&name), &name));
            }
            output::print_explain(&u, &installed, &r, &used, now, cli.json);
            Ok(())
        }
        Command::Plan { id, env } => {
            let config = config()?;
            let settings = Settings::load(&config)?;
            // An invalid policy file stops the plan before anything is read.
            let path = policy::path(&config);
            let policy = Policy::load(&path)?;
            let auths_path = authorize::path(&config);
            let auths = Authorizations::load(&auths_path)?;
            let store = open_existing(&db)?;
            let now = now_ms();
            let u = judged(&store, env, &settings, now)?;
            let plan = actions::plan(&store, &u, &policy, &auths, &Here::current(), now)?;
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
                None => output::print_plan(
                    &plan,
                    (&path, policy.exists),
                    (&auths_path, auths.exists),
                    now,
                    cli.json,
                ),
            }
            Ok(())
        }
        Command::Apply { id, env, yes } => apply(&db, &config()?, &id, env, yes, cli.json),
        Command::Maintain { env, dry_run, yes } => {
            maintain(&db, &config()?, env, dry_run, yes, cli.json)
        }
        Command::Authorization { command } => authorization(&db, &config()?, command, cli.json),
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
        Command::Repo { command } => repo(&db, &config()?, command, cli.json),
        Command::File { command } => files::run(&db, &config()?, command, cli.json),
        Command::Capabilities { env } => capabilities(&db, &selector(env), cli.json),
        Command::Data {
            command: DataCommand::Path,
        } => {
            output::print_data_path(&db, cli.json);
            Ok(())
        }
        Command::Data {
            command: DataCommand::Export { output, force },
        } => export(&db, &config()?, output.as_deref(), force, cli.json),
        Command::Data {
            command: DataCommand::Delete { yes },
        } => {
            // Kept, and said so: one still lets `steward maintain` run actions, the others still
            // name the repositories and files steward may read.
            let kept =
                |path: fn(&Path) -> PathBuf| config().ok().map(|c| path(&c)).filter(|p| p.exists());
            let (auths, repos) = (kept(authorize::path), kept(repos::path));
            let files = kept(steward_app::files::path);
            let kept = [auths.as_deref(), repos.as_deref(), files.as_deref()];
            delete_data(&db, kept, yes, cli.json)
        }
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

/// `steward health --repo`: each named repository against its own environment.
fn repository_health(
    db: &Path,
    config: &Path,
    names: &[String],
    expect: Option<String>,
    unexpect: Option<String>,
    json: bool,
) -> Result<()> {
    let repos = Repositories::load(&repos::path(config))?;
    if names.len() > 1 && (expect.is_some() || unexpect.is_some()) {
        bail!("--expect and --unexpect are for one repository");
    }
    let store = repos::store(&repos, db)?;
    let all = |names: &[String]| {
        let one = |n: &String| health::of_repository(&repos, store.as_ref(), n);
        names.iter().map(one).collect::<Result<Vec<_>>>()
    };
    let mut found = all(names)?;
    if let Some(id) = expect.as_ref().or(unexpect.as_ref()) {
        let (store, entry) = (store.as_ref(), &found[0].entry);
        if expect.is_some() {
            health::expect(&repos, store, entry, id, None)?;
        } else {
            health::unexpect(&repos, store, entry, id)?;
        }
        found = all(names)?;
        if !json {
            println!(
                "{}",
                if expect.is_some() {
                    format!("Marked {id} as expected; it shows again if its items change.")
                } else {
                    format!("Removed the expected mark from {id}.")
                }
            );
        }
    }
    output::print_repository_health(&found, now_ms(), json);
    Ok(())
}

/// The environments and repositories a command is about, and the store. Without either it is the
/// environment steward runs in; with repositories only, no environment.
fn asked_about(
    db: &Path,
    config: &Path,
    mut envs: Vec<String>,
    repo: &[String],
    step: Option<Step>,
    opts: &CheckOptions,
) -> Result<(Vec<String>, Store, Named)> {
    if envs.is_empty() && repo.is_empty() {
        envs.push(selector(None));
    }
    if envs.is_empty() && !db.exists() {
        bail!(
            "no database at {}; run `steward repo scan` first",
            db.display()
        );
    }
    let store = open_existing(db)?;
    let named = match repo {
        [] => Named::default(),
        names => dependencies::choose_for(config, &store, names, step, opts)?,
    };
    Ok((envs, store, named))
}

/// `steward explain --to`: what a step of one package means for each repository, from the reading and the stored answers.
#[allow(clippy::too_many_arguments)] // Each is one option of the command.
fn planned_step(
    db: &Path,
    config: &Path,
    package: &str,
    repo: &[String],
    to: &str,
    all: bool,
    notes: Option<String>,
    json: bool,
) -> Result<()> {
    let registered = Repositories::load(&repos::path(config))?;
    let opts = CheckOptions::from_settings(&Settings::load(config)?, false);
    let store = open_existing(db)?;
    let now = now_ms();
    let mut plans = Vec::new();
    for name in repo {
        let all = all || json;
        plans.extend(migration::plan(
            &registered,
            &store,
            name,
            package,
            to,
            all,
            &opts,
            now,
        )?);
    }
    match notes.as_deref() {
        Some("all") => output::print_all_notes(&plans, json),
        Some(version) => output::print_step_notes(&plans, version, json),
        None => {
            output::print_steps(&plans, all, now, json);
            Ok(())
        }
    }
}

/// Why `steward explain` has nothing to say about `name` in the named repositories.
fn no_answer_about(named: &Named, why: Option<&str>, name: &str) -> String {
    if let Some(why) = why {
        return format!("no source is asked about {name}: {why}");
    }
    let refused = named.repositories.iter().find_map(|c| {
        let why = c.refused.as_ref()?;
        Some(format!("{}: {why}", c.entry.name))
    });
    refused.unwrap_or_else(|| {
        format!("no lock file of the repository has {name:?}; see `steward repo show NAME --all`")
    })
}

#[allow(clippy::too_many_arguments)] // Each is one option of the command.
fn check(
    mut store: Store,
    envs: &[String],
    named: Named,
    opts: &CheckOptions,
    dry_run: bool,
    yes: bool,
    json: bool,
) -> Result<()> {
    let plan = steward_app::check::plan_with(&store, envs, named, opts, now_ms())?;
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
    if let Some(step) = plan.named.step.as_ref().filter(|_| !json) {
        let named = plan.named.repositories.iter();
        for c in named.filter(|c| c.refused.is_none()) {
            println!(
                "`steward explain {} --repo {} --to latest` says what the step to the newest version means.",
                step.package, c.entry.name
            );
        }
    }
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

/// The plan as it stands at `now`, from the settings, policies and authorizations as they are
/// then.
fn planned(
    store: &Store,
    config: &Path,
    envs: &[String],
    here: &Here,
    now: i64,
) -> Result<(actions::Plan, Updates, Settings)> {
    let settings = Settings::load(config)?;
    let policy = Policy::load(&policy::path(config))?;
    let auths = Authorizations::load(&authorize::path(config))?;
    let u = judged(store, envs.to_vec(), &settings, now)?;
    let plan = actions::plan(store, &u, &policy, &auths, here, now)?;
    Ok((plan, u, settings))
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
    let planned = |store: &Store, now: i64| planned(store, config, &envs, &here, now);
    let now = now_ms();
    let (plan, u, settings) = planned(&store, now)?;
    let prepared = apply::prepare(&plan, &u, id, now)?;
    let disclosure = &prepared.disclosure;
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
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let cancel = std::sync::Arc::new(Cancel::default());
    {
        let _entered = rt.enter();
        let mut interrupts = interrupts().context("listening for Ctrl+C")?;
        let cancel = cancel.clone();
        let timeout = prepared.spec.timeout_secs;
        rt.spawn(async move {
            while interrupts.recv().await.is_some() {
                // A closed stderr must not end steward while the command runs.
                let mut err = std::io::stderr().lock();
                let _ = match cancel.request() {
                    None => writeln!(err, "Cancelling: the command has not started and will not."),
                    Some(started) => writeln!(
                        err,
                        "The command cannot be stopped now; its timeout ends it by {} at the latest.",
                        format_utc(apply::ends_by_ms(started, timeout))
                    ),
                };
            }
        });
    }
    let echo: apply::Echo = std::sync::Arc::new(|line| {
        let _ = writeln!(std::io::stderr().lock(), "    {line}");
    });
    let retention = ScanOptions::from_settings(&settings).retention;
    // The plan made again after the yes, the run, the scan and the reinstall it offers.
    let applied = rt.block_on(apply::approved(
        &mut store,
        db,
        &prepared,
        how,
        &here,
        &cancel,
        Some(echo),
        retention,
        |store, now| planned(store, now).map(|(plan, u, _)| (plan, u)),
    ))?;
    let (spec, outcome) = (&prepared.spec, &applied.outcome);
    output::print_applied(
        spec,
        outcome,
        applied
            .scan
            .as_ref()
            .map(|s| s.as_ref().map_err(Clone::clone)),
        &applied.reinstall,
        json,
    );
    // The action stands; only the offer of its reinstall is missing.
    if let Err(why) = &applied.reinstall {
        let _ = writeln!(
            std::io::stderr(),
            "No reinstall is offered: steward could not plan again: {why}"
        );
    }
    if outcome.state != ActionState::Verified {
        bail!(
            "action {id} ended {}; see `steward history`",
            outcome.state.as_str()
        );
    }
    Ok(())
}

/// `steward maintain`: lists the actions an authorization covers, then, after one yes for the
/// list, runs them one at a time as `steward apply` runs one, stopping at the first that does not
/// end verified.
fn maintain(
    db: &Path,
    config: &Path,
    envs: Vec<String>,
    dry_run: bool,
    yes: bool,
    json: bool,
) -> Result<()> {
    let mut store = open_existing(db)?;
    let here = Here::current();
    let now = now_ms();
    let (plan, u, settings) = planned(&store, config, &envs, &here, now)?;
    let path = authorize::path(config);
    let auths = Authorizations::load(&path)?;
    let listed = maintain::list(&plan, &u, now);
    if dry_run {
        output::print_maintain_dry_run(&listed, &plan, &auths, &path, now, json);
        return Ok(());
    }
    // Shown before anything runs; standard output stays clean for --json.
    let list = output::maintain_text(&listed, &plan, &path, auths.exists);
    if json {
        eprint!("{list}");
    } else {
        print!("{list}");
    }
    let n = listed.run.len();
    if n == 0 {
        if json {
            output::print_maintained(&listed, &plan, &[], &[], true);
        }
        return Ok(());
    }
    let these = match n {
        1 => "this action".to_string(),
        n => format!("these {n} actions"),
    };
    let terminal = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    let how = match consent(yes, json, terminal) {
        Consent::Given => "maintenance started with --yes",
        Consent::Refused(why) => bail!("nothing was run: {why}; pass --yes to run {these}"),
        Consent::Ask => {
            if !confirmed(
                &format!("Run {these} now?"),
                &mut std::io::stdin().lock(),
                &mut std::io::stderr(),
            )? {
                println!("Nothing was run.");
                return Ok(());
            }
            "maintenance started on the terminal"
        }
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let slot = std::sync::Arc::new(std::sync::Mutex::new(
        std::sync::Arc::new(Cancel::default()),
    ));
    {
        let _entered = rt.enter();
        let mut interrupts = interrupts().context("listening for Ctrl+C")?;
        let (stop, slot) = (stop.clone(), slot.clone());
        // Every manager steward runs has its own timeout; the longest is the latest end.
        let timeout = listed.run.iter().map(|p| p.spec.timeout_secs).max();
        rt.spawn(async move {
            while interrupts.recv().await.is_some() {
                let mut err = std::io::stderr().lock();
                let _ = match maintain::interrupt(&stop, &slot) {
                    None => writeln!(
                        err,
                        "Cancelling: the command has not started and will not. No further \
                         action starts."
                    ),
                    // The slot still holds a finished command's Cancel during the scan after it
                    // and until the next action, so this must stay true when nothing runs.
                    Some(started) => writeln!(
                        err,
                        "A started command cannot be stopped; if one still runs, its timeout ends \
                         it by {} at the latest. No further action starts.",
                        format_utc(apply::ends_by_ms(started, timeout.unwrap_or_default()))
                    ),
                };
            }
        });
    }
    let echo: apply::Echo = std::sync::Arc::new(|line| {
        let _ = writeln!(std::io::stderr().lock(), "    {line}");
    });
    let retention = ScanOptions::from_settings(&settings).retention;
    let ran = maintain::run_all(&listed.run, &stop, &slot, |p, cancel| {
        if json {
            eprint!("{}", p.disclosure);
        } else {
            print!("{}", p.disclosure);
        }
        let applied = rt.block_on(apply::approved(
            &mut store,
            db,
            p,
            how,
            &here,
            cancel,
            Some(echo.clone()),
            retention,
            |store, now| planned(store, config, &envs, &here, now).map(|(plan, u, _)| (plan, u)),
        ));
        if !json {
            output::print_maintained_one(&p.spec, &applied);
        }
        applied
    });
    output::print_maintained(&listed, &plan, &ran.results, &ran.not_run, json);
    match ran.results.last() {
        Some(Err(e)) => bail!("maintenance stopped: {e:#}"),
        Some(Ok(a)) if a.outcome.state != ActionState::Verified => {
            let id = &listed.run[ran.results.len() - 1].spec.id;
            bail!(
                "maintenance stopped: action {id} ended {}; see `steward history`",
                a.outcome.state.as_str()
            )
        }
        _ if !ran.not_run.is_empty() => bail!(
            "maintenance stopped after Ctrl+C; {} not run",
            plural(ran.not_run.len(), "action was", "actions were")
        ),
        _ => Ok(()),
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// `steward authorization path|show|add|revoke`.
fn authorization(
    db: &Path,
    config: &Path,
    command: AuthorizationCommand,
    json: bool,
) -> Result<()> {
    let path = authorize::path(config);
    // The plan of the scanned environments the authorizations name, which says what each
    // covers, when there is a database to plan from.
    let scope = |auths: &Authorizations| -> Option<std::result::Result<actions::Plan, String>> {
        let plan = || -> Result<actions::Plan> {
            let store = open_existing(db)?;
            let envs: Vec<String> = store
                .environments()?
                .into_iter()
                .map(|e| e.environment.selector())
                .filter(|e| {
                    auths
                        .list
                        .iter()
                        .any(|a| a.environment.eq_ignore_ascii_case(e))
                })
                .collect();
            if envs.is_empty() {
                return Ok(actions::Plan::default());
            }
            Ok(planned(&store, config, &envs, &Here::current(), now_ms())?.0)
        };
        db.exists().then(|| plan().map_err(|e| format!("{e:#}")))
    };
    match command {
        AuthorizationCommand::Path => output::print_authorization_path(&path, json),
        AuthorizationCommand::Show => {
            let auths = Authorizations::load(&path)?;
            output::print_authorizations(&auths, &path, scope(&auths).as_ref(), now_ms(), json);
        }
        AuthorizationCommand::Add {
            env,
            manager,
            package,
            labels,
            days,
            yes,
        } => {
            // An invalid file is refused before anything is asked.
            Authorizations::load(&path)?;
            let manager = match manager {
                AuthManager::Npm => actions::Manager::Npm,
                AuthManager::Pipx => actions::Manager::Pipx,
                AuthManager::Uv => actions::Manager::Uv,
            };
            let mut labels: Vec<Label> = labels
                .into_iter()
                .map(|l| match l {
                    AuthLabel::SafeToUpdate => Label::SafeToUpdate,
                    AuthLabel::SecurityUpdateRecommended => Label::SecurityUpdateRecommended,
                })
                .collect();
            if labels.is_empty() {
                labels.push(Label::SafeToUpdate);
            }
            labels.sort();
            labels.dedup();
            let a = Authorization::new(
                &selector(env),
                manager,
                package.as_deref(),
                &labels,
                days,
                now_ms(),
            )?;
            let grants = output::grant_text(&a, &path);
            if json {
                eprint!("{grants}");
            } else {
                print!("{grants}");
            }
            let terminal = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
            match consent(yes, json, terminal) {
                Consent::Given => {}
                Consent::Refused(why) => {
                    bail!("nothing was written: {why}; pass --yes to create this authorization")
                }
                Consent::Ask => {
                    if !confirmed(
                        "Create this authorization?",
                        &mut std::io::stdin().lock(),
                        &mut std::io::stderr(),
                    )? {
                        println!("Nothing was written.");
                        return Ok(());
                    }
                }
            }
            authorize::add(&path, a.clone())?;
            let added = Authorizations {
                list: vec![a],
                exists: true,
            };
            output::print_added(&added, &path, scope(&added).as_ref(), now_ms(), json);
        }
        AuthorizationCommand::Revoke { id } => {
            let gone = authorize::revoke(&path, &id)?;
            output::print_revoked(&gone, &path, json);
        }
    }
    Ok(())
}

/// `steward repo ...`: everything about registered repositories.
fn repo(db: &Path, config: &Path, command: RepoCommand, json: bool) -> Result<()> {
    let file = repos::path(config);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    match command {
        RepoCommand::Path => output::print_repositories_path(&file, json),
        RepoCommand::Add {
            path,
            personal,
            read_offline,
            public_npm_registry,
            public_pypi,
            public_go_modules,
            public_github_actions,
            public_scopes,
            env,
            name,
            ..
        } => {
            // The command line requires exactly one of the two.
            let kind = if personal {
                repos::Kind::Personal
            } else {
                repos::Kind::Professional
            };
            let new = repos::Repository {
                name: String::new(),
                environment: selector(env),
                path,
                kind,
                read_offline,
                public_npm_registry,
                public_pypi,
                public_go_modules,
                public_github_actions,
                public_scopes,
            };
            let added = repos::add(&file, db, name, new);
            output::print_repository_added(&rt.block_on(added)?, &file, json);
        }
        RepoCommand::List => {
            let repos = Repositories::load(&file)?;
            let store = repos::store(&repos, db)?;
            let rows = repos
                .list
                .iter()
                .map(|r| Ok((r, repos.last(store.as_ref(), r)?)))
                .collect::<Result<Vec<_>>>()?;
            output::print_repositories(&rows, &file, repos.exists, json);
        }
        RepoCommand::Scan { names } => {
            let results = rt.block_on(repos::scan(&file, db, &names))?;
            output::print_repository_scans(&results, json);
            // Not being allowed to read one is a failure only when it was asked for by name.
            let failed = results
                .iter()
                .filter(|(_, o)| match o {
                    repos::Outcome::Read(_) => false,
                    repos::Outcome::NotAllowed => !names.is_empty(),
                    repos::Outcome::Failed(_) => true,
                })
                .count();
            if failed > 0 {
                bail!(
                    "{} not read",
                    plural(failed, "repository was", "repositories were")
                );
            }
        }
        RepoCommand::Show {
            name,
            all,
            search,
            duplicates,
        } => {
            let repos = Repositories::load(&file)?;
            let r = repos.find(&name)?;
            let store = repos::store(&repos, db)?;
            if !r.readable() {
                bail!("{} is not read: {}", r.name, repos::PROFESSIONAL);
            }
            let last = repos.last(store.as_ref(), r)?.with_context(|| {
                format!(
                    "{0} has not been read yet; run `steward repo scan {0}`",
                    r.name
                )
            })?;
            output::print_repository(r, &last, all, search.as_deref(), duplicates, json);
        }
        RepoCommand::Remove { name } => {
            let gone = repos::remove(&file, db, &name)?;
            output::print_repository_removed(&gone, &file, json);
        }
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

fn export(db: &Path, config: &Path, file: Option<&Path>, force: bool, json: bool) -> Result<()> {
    // Without valid ones steward cannot tell which readings and snapshots may still be exported.
    let repos = Repositories::load(&repos::path(config))?;
    let files = steward_app::files::Files::load(config)?;
    let doc = steward_app::export(&open_existing(db)?, &repos, &files)?;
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

/// `kept` and `kept_repos`: the authorization and the repository file, which deleting the data
/// leaves in place.
fn delete_data(
    db: &Path,
    [kept, kept_repos, kept_files]: [Option<&Path>; 3],
    yes: bool,
    json: bool,
) -> Result<()> {
    let auths = kept.map(|k| {
        format!(
            "{} stays: it still lets `steward maintain` run the actions it covers; revoke them \
             with `steward authorization revoke`",
            k.display()
        )
    });
    let repos = kept_repos.map(|k| {
        format!(
            "{} stays: it still names the repositories steward may read; remove them with \
             `steward repo remove`",
            k.display()
        )
    });
    let files = kept_files.map(|k| {
        format!(
            "{} stays: it still names the configuration files steward may read; remove them with \
             `steward file remove`",
            k.display()
        )
    });
    let keeps: Vec<String> = [auths, repos, files].into_iter().flatten().collect();
    if !yes {
        let keeps: String = keeps.iter().map(|k| format!("; {k}")).collect();
        bail!(
            "this deletes {} with its scan history, its stored answers, the history of \
             maintenance actions, the readings of repositories and the snapshots of configuration \
             files{keeps}; re-run with --yes to confirm",
            db.display()
        );
    }
    let mut deleted: Vec<String> = steward_app::delete_data(db)?
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    deleted.extend(steward_app::delete_notification_registration(db)?);
    if json {
        println!(
            "{}",
            json!({
                "deleted": deleted,
                "kept": kept,
                "kept_repositories": kept_repos,
                "kept_files": kept_files,
            })
        );
        return Ok(());
    }
    if deleted.is_empty() {
        println!("Nothing to delete at {}", db.display());
    }
    for d in deleted {
        println!("deleted {d}");
    }
    for k in keeps {
        println!("{k}");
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
