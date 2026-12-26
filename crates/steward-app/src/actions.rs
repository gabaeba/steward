//! The planner (ADR-029): the labelled updates of the latest scans as typed actions, each with
//! its exact command and what running it means. The mandatory restrictions apply first, then
//! the policies. It contacts nothing, writes nothing and runs nothing.

use std::collections::{BTreeMap, HashMap};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use steward_core::Component;
use steward_core::evidence::{Facts, Subject};
use steward_discovery::langpkg::pep503;
use steward_online::Source;
use steward_online::parse::package_url;
use steward_store::{ActionEvent, ActionState, Store};

use crate::authorize::{Authorizations, Authorized};
use crate::check::{DAY_MS, OPERATING_SYSTEM, RUNTIME};
use crate::policy::{Decision, Outcome, Policy};
use crate::updates::{Judged, Label, Updates};

/// The managers steward plans actions for. Their ids are the `manager` values of the policy and
/// authorization files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Manager {
    Npm,
    Pipx,
    Uv,
    Rustup,
    Cargo,
    Pip,
    Pnpm,
    Apt,
    Choco,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Rights {
    User,
    Administrator,
    Root,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    Normal,
    /// Update with caution.
    Higher,
}

/// What steward does with a listed action, in the order a plan lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Level 2, for a manager steward runs after a yes, in an environment it can run it in.
    PreparedForApproval,
    /// Level 1, a manager steward does not run, or an environment it cannot run it in: the user
    /// runs it.
    Recommended,
    /// A policy rule blocks it.
    Blocked,
    /// A mandatory restriction refuses it; no policy lifts that.
    Refused,
}

impl Status {
    pub const ALL: [Self; 4] = [
        Self::PreparedForApproval,
        Self::Recommended,
        Self::Blocked,
        Self::Refused,
    ];

    pub fn text(self) -> &'static str {
        match self {
            Self::PreparedForApproval => "prepared for approval",
            Self::Recommended => "recommended",
            Self::Blocked => "blocked",
            Self::Refused => "refused",
        }
    }
}

impl Manager {
    pub const ALL: [Self; 9] = [
        Self::Npm,
        Self::Pipx,
        Self::Uv,
        Self::Rustup,
        Self::Cargo,
        Self::Pip,
        Self::Pnpm,
        Self::Apt,
        Self::Choco,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Npm => "npm",
            Self::Pipx => "pipx",
            Self::Uv => "uv",
            Self::Rustup => "rustup",
            Self::Cargo => "cargo",
            Self::Pip => "pip",
            Self::Pnpm => "pnpm",
            Self::Apt => "apt",
            Self::Choco => "choco",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.id() == id)
    }

    /// The manager whose listing gave a component its key.
    fn of_key(key: &str) -> Option<Self> {
        match key.split(':').next()? {
            "npm" => Some(Self::Npm),
            "pipx" => Some(Self::Pipx),
            "uv" => Some(Self::Uv),
            "rustup" => Some(Self::Rustup),
            "cargo" => Some(Self::Cargo),
            "pip" => Some(Self::Pip),
            "pnpm" => Some(Self::Pnpm),
            "dpkg" => Some(Self::Apt),
            "choco" => Some(Self::Choco),
            _ => None,
        }
    }

    /// steward runs these after a yes (ADR-029 item 1); the others are only planned. rustup
    /// stays plan-only: every Rust toolchain is labelled "Insufficient information".
    pub fn runs_in_pass_2(self) -> bool {
        matches!(self, Self::Npm | Self::Pipx | Self::Uv)
    }

    pub fn rights(self) -> Rights {
        match self {
            Self::Apt => Rights::Root,
            Self::Choco => Rights::Administrator,
            _ => Rights::User,
        }
    }

    /// The program name for managers whose install the scan does not tie to the package.
    fn program_name(self) -> &'static str {
        match self {
            Self::Apt => "apt-get",
            m => m.id(),
        }
    }

    /// How long steward lets it run before it stops it and records it as interrupted.
    pub fn timeout_secs(self) -> u64 {
        match self {
            Self::Npm | Self::Pnpm | Self::Pipx | Self::Uv | Self::Pip => 600,
            Self::Rustup | Self::Apt | Self::Choco => 1800,
            Self::Cargo => 3600,
        }
    }

    fn registry(self) -> &'static str {
        match self {
            Self::Npm => "the registry npm is configured for",
            Self::Pnpm => "the registry pnpm is configured for",
            Self::Pipx => "the package index pipx's pip is configured for",
            Self::Uv => "the package index uv is configured for",
            Self::Pip => "the package index pip is configured for",
            Self::Cargo => "the registry cargo is configured for",
            Self::Rustup => "the distribution server rustup is configured for",
            Self::Apt => "the archives in apt's sources",
            Self::Choco => "the sources Chocolatey is configured for",
        }
    }

    fn runs_code(self) -> &'static str {
        match self {
            Self::Rustup => "downloads and runs the Rust toolchain's installer components",
            Self::Cargo => "builds this crate and its dependencies and runs their build scripts",
            Self::Apt => "runs the package's maintainer scripts with root rights",
            Self::Choco => "runs the package's install scripts with administrator rights",
            _ => "runs code from this package and its dependencies while installing",
        }
    }

    /// The manager's own offline listing that must show the new version.
    pub fn listing(self) -> &'static str {
        match self {
            Self::Npm => "npm ls -g --json --depth=0",
            Self::Pnpm => "pnpm ls -g --json",
            Self::Pipx => "pipx list --json",
            Self::Uv => "uv tool list",
            Self::Pip => "pip list --user",
            Self::Cargo => "cargo install --list",
            Self::Rustup => "the toolchain's own rustc --version",
            Self::Apt => "dpkg-query",
            Self::Choco => "choco list --limit-output",
        }
    }

    /// Names as the manager compares them, so a policy rule cannot miss by spelling.
    pub(crate) fn same_package(self, a: &str, b: &str) -> bool {
        match self {
            Self::Pip | Self::Pipx | Self::Uv => pep503(a) == pep503(b),
            Self::Choco => a.eq_ignore_ascii_case(b),
            _ => a == b,
        }
    }

    /// The ecosystem's character check. Nothing that starts with `-` is ever an argument.
    pub(crate) fn accepts(self, name: &str) -> bool {
        if name.starts_with('-') {
            return false;
        }
        let registry = match self {
            Self::Npm | Self::Pnpm => Source::Npm,
            Self::Cargo => Source::CratesIo,
            Self::Pip | Self::Pipx | Self::Uv => Source::PyPi,
            Self::Choco => Source::Chocolatey,
            // Debian Policy 5.6.1: lower case letters, digits, `+`, `-` and `.`, starting with
            // a letter or digit, at least two characters.
            Self::Apt => {
                return (2..=128).contains(&name.len())
                    && name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
                    && name.chars().all(|c| {
                        c.is_ascii_lowercase() || c.is_ascii_digit() || "+-.".contains(c)
                    });
            }
            Self::Rustup => {
                return (1..=100).contains(&name.len())
                    && name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
            }
        };
        package_url(registry, name).is_some()
    }
}

/// Longest version steward passes to a manager.
const MAX_VERSION: usize = 64;

/// Versions are plain: letters, digits and `.+~:-`, never starting with `-`.
fn plain_version(v: &str) -> bool {
    (1..=MAX_VERSION).contains(&v.len())
        && !v.starts_with('-')
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || ".+~:-".contains(c))
}

/// The command that installs exactly `version` of `package`, as argv. The name and the version
/// pass the character checks first; nothing here is ever a shell string.
pub fn argv(
    manager: Manager,
    program: &str,
    package: &str,
    version: &str,
) -> Result<Vec<String>, String> {
    if !manager.accepts(package) || !plain_version(version) {
        return Err(format!(
            "name or version steward will not pass to {}",
            manager.id()
        ));
    }
    let spec = |sep: &str| format!("{package}{sep}{version}");
    let args: Vec<String> = match manager {
        Manager::Npm => vec!["install".into(), "--global".into(), spec("@")],
        Manager::Pnpm => vec!["add".into(), "--global".into(), spec("@")],
        Manager::Pipx => vec!["install".into(), "--force".into(), spec("==")],
        Manager::Uv => vec!["tool".into(), "install".into(), spec("==")],
        // A channel cannot be pinned: the version is checked, not passed.
        Manager::Rustup => vec!["update".into(), package.into()],
        Manager::Cargo => vec![
            "install".into(),
            package.into(),
            "--version".into(),
            version.into(),
            "--locked".into(),
        ],
        Manager::Pip => vec!["install".into(), "--user".into(), spec("==")],
        Manager::Apt => vec!["install".into(), "--only-upgrade".into(), spec("=")],
        Manager::Choco => vec![
            "upgrade".into(),
            package.into(),
            "--version".into(),
            version.into(),
            "-y".into(),
        ],
    };
    Ok([vec![program.to_string()], args].concat())
}

/// First 12 hex digits of SHA-256 over what the action is: a different command, installed or
/// target version is another action (ADR-029 item 6).
pub fn action_id(
    environment: &str,
    key: &str,
    argv: &[String],
    installed: &str,
    target: &str,
) -> String {
    let mut h = Sha256::new();
    let parts = [environment, key]
        .into_iter()
        .chain(argv.iter().map(String::as_str))
        .chain([installed, target]);
    for part in parts {
        h.update(part.as_bytes());
        h.update([0]);
    }
    h.finalize()
        .iter()
        .take(6)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A command as argv and as the line to type.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Command {
    pub argv: Vec<String>,
    pub line: String,
    /// Where to type it.
    pub run_in: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Rollback {
    pub text: String,
    pub command: Option<Command>,
}

/// One planned update with everything its disclosure shows (ADR-029 item 10).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Action {
    pub id: String,
    pub machine: String,
    pub environment: String,
    pub key: String,
    pub name: String,
    pub manager: Manager,
    /// The name the command passes to the manager.
    pub package: String,
    pub installed: String,
    pub target: String,
    pub label: Label,
    /// What decided the label.
    pub reason: Option<String>,
    pub risk: Risk,
    pub rights: Rights,
    /// steward may run it after a yes: a manager it runs, with no administrator or root rights,
    /// in an environment it can run it in.
    pub executable: bool,
    pub preconditions: Vec<String>,
    /// `None` when refused.
    pub command: Option<Command>,
    pub contacts: String,
    pub runs_code: String,
    pub impact: Vec<String>,
    pub verification: String,
    pub rollback: Rollback,
    pub timeout_secs: u64,
    pub status: Status,
    /// Why it has its status: the restriction, or the policy's level or block.
    pub why: String,
    /// `None` when a mandatory restriction refused it first.
    pub policy: Option<Decision>,
    /// The active standing authorization that covers it (Level 3), with the smallest id.
    pub authorization: Option<Authorized>,
    /// The history has a verified run of this very action, yet the latest scan shows its old
    /// version: it was undone (a reinstall, a change outside steward), or no scan succeeded since.
    /// No authorization covers it.
    pub undone: bool,
}

/// Components with the same reason for not being an action.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Group {
    pub reason: String,
    /// `<environment> <name>`.
    pub names: Vec<String>,
}

/// A reinstall of the version a verified action replaced: an action of its own, with its own
/// id, approved on its own.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Reinstall {
    pub id: String,
    /// The verified action it goes back from.
    pub of: String,
    pub machine: String,
    pub environment: String,
    pub key: String,
    pub manager: Manager,
    pub package: String,
    /// What the verified action installed.
    pub installed: String,
    /// What it replaced.
    pub target: String,
    pub command: Command,
    pub contacts: String,
    pub runs_code: String,
    pub verification: String,
    pub timeout_secs: u64,
    pub status: Status,
    pub why: String,
}

/// Where steward runs, which decides the environments it runs actions in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Here {
    /// The environment steward runs in: `host`, or `wsl:<distro>` inside WSL.
    pub selector: String,
    /// steward runs on Windows, so it reaches running WSL distros through `wsl.exe`.
    pub windows: bool,
}

impl Here {
    pub fn current() -> Self {
        Self {
            selector: steward_discovery::local_selector(),
            windows: cfg!(windows),
        }
    }

    /// `environment` is the one steward runs in.
    pub fn is_local(&self, environment: &str) -> bool {
        environment.eq_ignore_ascii_case(&self.selector)
    }

    /// steward can run an action in `environment`: the one it runs in, or from Windows a WSL
    /// distro through `wsl.exe`.
    pub fn runs_in(&self, environment: &str) -> bool {
        self.is_local(environment) || (self.windows && environment.starts_with("wsl:"))
    }
}

const NOT_HERE: &str = "steward runs actions only in the environment it runs in, or from Windows \
                        in a WSL distro; run it yourself";

/// The why of an action prepared for approval.
fn apply_hint(id: &str, environment: &str) -> String {
    format!("run `steward apply {id} --env {environment}`")
}

#[derive(Debug, Default, PartialEq, Serialize)]
pub struct Plan {
    /// Environment selectors with the start of the scan they are planned from.
    pub environments: Vec<(String, i64)>,
    pub actions: Vec<Action>,
    /// Reinstalls of what verified actions replaced, from the action history.
    pub reinstalls: Vec<Reinstall>,
    /// Actions a Level 0 rule keeps to a count.
    pub observe_only: usize,
    /// Labelled "Wait for further validation".
    pub not_proposed: Vec<Group>,
    /// Updates of things steward has no action type for.
    pub no_action: Vec<Group>,
}

/// What the planner needs of one environment's latest scan.
#[derive(Debug, Clone, Default)]
pub struct Scanned {
    /// The machine's hostname, or its id.
    pub machine: String,
    /// A WSL distro's state when steward last listed it.
    pub state: Option<String>,
    /// The scan's operating system family: `windows`, `macos` or `linux` (WSL distros too).
    pub family: Option<String>,
    pub components: Vec<Component>,
}

/// Plans from what `steward updates` judged, with each environment's latest scan for program
/// paths and the WSL state, and the reinstalls the action history allows. Each action an active
/// authorization covers names it.
pub fn plan(
    store: &Store,
    updates: &Updates,
    policy: &Policy,
    authorizations: &Authorizations,
    here: &Here,
    now_ms: i64,
) -> Result<Plan> {
    let mut scanned = HashMap::new();
    for (selector, _) in &updates.environments {
        let (env, scans) = crate::latest(store, selector, 1)?;
        let machine = store.machine(&env.machine_id)?.and_then(|m| m.hostname);
        let report = scans.into_iter().next().map(|s| s.report);
        let family = report
            .as_ref()
            .and_then(|r| r.os.as_ref())
            .map(|o| o.family.clone());
        scanned.insert(
            selector.clone(),
            Scanned {
                machine: machine.unwrap_or_else(|| env.machine_id.clone()),
                state: env.attributes.get("state").cloned(),
                family,
                components: report.map(|r| r.components).unwrap_or_default(),
            },
        );
    }
    // The registry's answer from the last 24 hours lists `version` and does not withdraw it.
    let offered = |c: &Component, version: &str| {
        let (Some(ecosystem), Some(package)) = (c.ecosystem.as_deref(), c.package_id.as_deref())
        else {
            return false;
        };
        let Some(url) = Source::registry(ecosystem).and_then(|(s, _)| package_url(s, package))
        else {
            return false;
        };
        let answer = store.evidence(&url, &Subject::new(ecosystem, package, ""));
        match answer {
            Ok(Some(e)) if now_ms - e.retrieved_at_ms < DAY_MS => {
                matches!(&e.facts, Facts::Releases(r) if r.releases.iter()
                    .any(|x| x.version == version && x.withdrawn.is_none()))
            }
            _ => false,
        }
    };
    let history = store.action_history()?;
    let mut planned = actions(&updates.items, &scanned, policy, here);
    // An id hashes the command and both versions, so a verified run of the same id that the
    // plan lists again was undone; an authorization must not redo it.
    for a in &mut planned.actions {
        a.undone = history
            .iter()
            .any(|e| e.action_id == a.id && e.state == ActionState::Verified);
    }
    crate::authorize::mark(&mut planned.actions, authorizations, now_ms);
    let mut back = reinstalls(&history, &scanned, policy, here, offered);
    // A reinstall of a reinstall runs the update again, which the plan already lists by its
    // label under the same id.
    back.retain(|r| planned.actions.iter().all(|a| a.id != r.id));
    Ok(Plan {
        environments: updates.environments.clone(),
        reinstalls: back,
        ..planned
    })
}

/// The reinstalls of what verified actions replaced: one for each action whose newest history
/// row is `verified` while its environment's latest scan still shows its target. `offered` says
/// whether the registry's recent answer lists a version of a scanned component. Pure.
pub fn reinstalls(
    history: &[ActionEvent],
    scanned: &HashMap<String, Scanned>,
    policy: &Policy,
    here: &Here,
    offered: impl Fn(&Component, &str) -> bool,
) -> Vec<Reinstall> {
    let mut newest: Vec<&ActionEvent> = Vec::new();
    for e in history {
        newest.retain(|n| n.action_id != e.action_id);
        newest.push(e);
    }
    let mut out: Vec<Reinstall> = Vec::new();
    for e in newest
        .into_iter()
        .filter(|e| e.state == ActionState::Verified)
    {
        let Some(scan) = scanned.get(&e.environment) else {
            continue;
        };
        let Some(component) = scan.components.iter().find(|c| c.key == e.key) else {
            continue;
        };
        let (Some(manager), Some(program)) = (Manager::from_id(&e.manager), e.argv.first()) else {
            continue;
        };
        if component.version.as_deref() != Some(e.target.as_str()) || !manager.runs_in_pass_2() {
            continue;
        }
        let Ok(args) = argv(manager, program, &e.package, &e.installed) else {
            continue;
        };
        let id = action_id(&e.environment, &e.key, &args, &e.target, &e.installed);
        let ctx = Context {
            environment: &e.environment,
            manager,
            unix: program.starts_with('/'),
            rights: Rights::User,
            machine: &scan.machine,
        };
        let d = policy.evaluate(&e.environment, manager, &e.package);
        let (status, why) = match d.outcome {
            // Level 0 observes only: nothing to do is listed.
            Outcome::Level(0) => continue,
            Outcome::Blocked(reason) => (
                Status::Blocked,
                format!("rule {}: {reason}", d.rule.unwrap_or_default()),
            ),
            Outcome::Level(l) if l < 2 => (
                Status::Recommended,
                format!("the policy gives Level {l}; run it yourself"),
            ),
            Outcome::Level(_) if !here.runs_in(&e.environment) => {
                (Status::Recommended, NOT_HERE.to_string())
            }
            Outcome::Level(_) if !offered(component, &e.installed) => (
                Status::Recommended,
                format!(
                    "no answer of the registry from the last 24 hours lists {} as installable; \
                     run `steward check --env {}` first",
                    e.installed, e.environment
                ),
            ),
            Outcome::Level(_) => (Status::PreparedForApproval, apply_hint(&id, &e.environment)),
        };
        out.retain(|r| r.id != id);
        out.push(Reinstall {
            id,
            of: e.action_id.clone(),
            machine: scan.machine.clone(),
            environment: e.environment.clone(),
            key: e.key.clone(),
            manager,
            installed: e.target.clone(),
            target: e.installed.clone(),
            command: ctx.command(args),
            contacts: format!(
                "{}; steward does not read that configuration",
                manager.registry()
            ),
            runs_code: manager.runs_code().to_string(),
            verification: format!(
                "{} shows {} at {}, then a scan",
                manager.listing(),
                e.package,
                e.installed
            ),
            timeout_secs: manager.timeout_secs(),
            status,
            why,
            package: e.package.clone(),
        });
    }
    out
}

/// Why an item is no action.
enum Skip {
    NotProposed(String),
    NoAction(String),
    ObserveOnly,
}

/// The planner over judged items and the scans they came from. Pure.
pub fn actions(
    items: &[Judged],
    scanned: &HashMap<String, Scanned>,
    policy: &Policy,
    here: &Here,
) -> Plan {
    let mut plan = Plan::default();
    let mut not_proposed: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut no_action: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for i in items {
        let Some(label) = i.verdict.label else {
            continue;
        };
        let name = format!("{} {}", i.report.environment, i.report.name);
        match action(i, label, scanned.get(&i.report.environment), policy, here) {
            Ok(a) => plan.actions.push(a),
            Err(Skip::NotProposed(why)) => not_proposed.entry(why).or_default().push(name),
            Err(Skip::NoAction(why)) => no_action.entry(why).or_default().push(name),
            Err(Skip::ObserveOnly) => plan.observe_only += 1,
        }
    }
    plan.actions.sort_by_key(|a| a.status);
    let groups = |m: BTreeMap<String, Vec<String>>| {
        m.into_iter()
            .map(|(reason, names)| Group { reason, names })
            .collect()
    };
    plan.not_proposed = groups(not_proposed);
    plan.no_action = groups(no_action);
    plan
}

/// What has no action type, in words.
fn no_action_type(ecosystem: &str) -> String {
    let what = match ecosystem {
        RUNTIME => "runtimes",
        OPERATING_SYSTEM => "the operating system",
        "go" => "Go binaries",
        "windows-registry" => "Windows apps",
        "macos-bundle" => "macOS apps",
        other => return format!("no action type for {other} packages"),
    };
    format!("no action type for {what}")
}

/// The mandatory refusal of a label (ADR-029 item 5), or `None` when it may become an action.
fn refused_label(label: Label) -> Option<String> {
    let never = match label {
        Label::SkipThisRelease => "steward never installs such a release",
        Label::InsufficientInformation | Label::ManualMigrationRequired => {
            "steward never acts on it"
        }
        Label::SecurityUpdateRecommended
        | Label::SafeToUpdate
        | Label::UpdateWithCaution
        | Label::WaitForFurtherValidation => return None,
    };
    Some(format!("labelled {}: {never}", label.text()))
}

// ponytail: a name list, not a classification; a kernel module or driver package named
// otherwise (a vendor's DKMS package, a Chocolatey driver without "driver" in its id) gets
// through. Upgrade path: dpkg's Section field (kernel, firmware) once the scan records it.
const KERNEL_PREFIXES: [&str; 6] = [
    "linux-image-",
    "linux-headers-",
    "linux-modules",
    "linux-generic",
    "linux-firmware",
    "nvidia-",
];

fn kernel_or_driver(manager: Manager, package: &str) -> bool {
    match manager {
        Manager::Apt => KERNEL_PREFIXES.iter().any(|p| package.starts_with(p)),
        Manager::Choco => package.to_ascii_lowercase().contains("driver"),
        _ => false,
    }
}

fn absolute(path: &str, unix: bool) -> bool {
    if unix {
        path.starts_with('/')
    } else {
        path.get(1..3) == Some(":\\") || path.starts_with(r"\\")
    }
}

/// The manager program that would run, by absolute path when the scan ties it to the package.
/// `Ok(Err(why))`: refused; `Err`: no action.
fn program(
    manager: Manager,
    component: Option<&Component>,
    scan: Option<&Scanned>,
    unix: bool,
) -> Result<Result<String, String>, Skip> {
    let unknown = format!(
        "steward does not know which {} install listed it",
        manager.id()
    );
    Ok(match manager {
        // The location of their packages is the manager install that listed them.
        Manager::Npm | Manager::Pip | Manager::Cargo | Manager::Pipx => {
            match component.and_then(|c| c.location.as_deref()) {
                Some(l) if absolute(l, unix) => Ok(l.to_string()),
                _ => Err(unknown),
            }
        }
        // Their packages are located at the tool or toolchain: the environment's one install.
        Manager::Uv | Manager::Rustup => {
            let prefix = format!("tool:{}:", manager.id());
            let installs: Vec<&str> = scan
                .map(|s| s.components.as_slice())
                .unwrap_or_default()
                .iter()
                .filter(|c| c.key.starts_with(&prefix))
                .filter_map(|c| c.location.as_deref())
                .collect();
            match installs.as_slice() {
                [one] if absolute(one, unix) => Ok(one.to_string()),
                [_, _, ..] => {
                    return Err(Skip::NoAction(format!("several {} installs", manager.id())));
                }
                _ => Err(unknown),
            }
        }
        Manager::Pnpm | Manager::Apt | Manager::Choco => Ok(manager.program_name().to_string()),
    })
}

/// POSIX shell quoting for a line the user types.
fn sh_quote(s: &str) -> String {
    let plain = !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._+=:@,-".contains(c));
    if plain {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

/// Command Prompt quoting: names and versions are plain, so only paths need it.
fn cmd_quote(s: &str) -> String {
    let plain = !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || r"\/._+=:@,-".contains(c));
    if plain {
        s.to_string()
    } else {
        format!("\"{s}\"")
    }
}

/// The line to type for `argv`. nvm's npm runs with its own directory first on PATH, as
/// discovery runs it (ADR-008), so `#!/usr/bin/env node` finds its own node.
fn line(argv: &[String], unix: bool, own_dir_first: bool) -> String {
    let quote = if unix { sh_quote } else { cmd_quote };
    let words: Vec<String> = argv.iter().map(|a| quote(a)).collect();
    let program = argv.iter().find(|a| a.starts_with('/'));
    match program.and_then(|p| p.rsplit_once('/')) {
        Some((dir, _)) if unix && own_dir_first && !dir.is_empty() => {
            format!("PATH={}:\"$PATH\" {}", sh_quote(dir), words.join(" "))
        }
        _ => words.join(" "),
    }
}

struct Context<'a> {
    environment: &'a str,
    manager: Manager,
    unix: bool,
    rights: Rights,
    machine: &'a str,
}

impl Context<'_> {
    fn command(&self, argv: Vec<String>) -> Command {
        let argv = if self.rights == Rights::Root {
            [vec!["sudo".to_string()], argv].concat()
        } else {
            argv
        };
        let line = line(&argv, self.unix, self.manager == Manager::Npm);
        let place = match self.environment.strip_prefix("wsl:") {
            Some(distro) => format!(
                "inside the distro ({}), as its default user",
                line_of(&["wsl", "-d", distro])
            ),
            None if self.unix => format!("in a terminal on {}", self.machine),
            None => format!("in a Command Prompt on {}", self.machine),
        };
        let run_in = match self.rights {
            Rights::User => place,
            Rights::Administrator => format!("{place}, run as administrator"),
            Rights::Root => format!("{place}; sudo asks for root rights"),
        };
        Command { argv, line, run_in }
    }
}

fn line_of(words: &[&str]) -> String {
    let words: Vec<String> = words.iter().map(|w| sh_quote(w)).collect();
    words.join(" ")
}

fn action(
    i: &Judged,
    label: Label,
    scan: Option<&Scanned>,
    policy: &Policy,
    here: &Here,
) -> Result<Action, Skip> {
    let r = &i.report;
    let Some(manager) = Manager::of_key(&r.key) else {
        return Err(Skip::NoAction(no_action_type(&r.ecosystem)));
    };
    if label == Label::WaitForFurtherValidation {
        return Err(Skip::NotProposed(
            "Wait for further validation: its waiting period has not passed (settings updates.*)"
                .into(),
        ));
    }
    let environment = r.environment.as_str();
    let component = scan.and_then(|s| s.components.iter().find(|c| c.key == r.key));
    // apt installs binary packages: the key's name and the binary version. The report has the
    // source package and, where the two differ, its version.
    let package = match manager {
        Manager::Apt => r
            .key
            .strip_prefix("dpkg:")
            .and_then(|k| k.rsplit_once(':'))
            .map_or("", |(name, _)| name),
        Manager::Rustup => r.key.strip_prefix("rustup:").unwrap_or_default(),
        _ => &r.package,
    }
    .to_string();
    // The label is about Rust's stable releases, and `rustup update` moves only a channel.
    if manager == Manager::Rustup && !package.starts_with("stable") {
        return Err(Skip::NoAction(
            "no action type for rustup toolchains other than stable".into(),
        ));
    }
    let installed = component
        .and_then(|c| c.version.clone())
        .unwrap_or_else(|| r.installed.clone());
    let target = i.verdict.version.clone().unwrap_or_default();
    // dpkg packages have no location, so the scan's OS decides; the paths only without one.
    let unix = match scan.and_then(|s| s.family.as_deref()) {
        Some(family) => family != "windows",
        None => {
            environment.starts_with("wsl:")
                || component
                    .and_then(|c| c.location.as_deref())
                    .is_some_and(|l| l.starts_with('/'))
        }
    };
    let program = program(manager, component, scan, unix)?;
    // ponytail: a system node's global prefix is under /usr and root's; an npm elsewhere is
    // taken to be the user's. Upgrade path: read npm's prefix in the scan.
    let rights = match manager {
        Manager::Npm if program.as_deref().is_ok_and(|p| p.starts_with("/usr/")) => Rights::Root,
        m => m.rights(),
    };
    let ctx = Context {
        environment,
        manager,
        unix,
        rights,
        machine: scan.map_or("", |s| s.machine.as_str()),
    };
    let args = program
        .clone()
        .and_then(|p| argv(manager, &p, &package, &target));
    let id = action_id(
        environment,
        &r.key,
        args.as_deref().unwrap_or_default(),
        &installed,
        &target,
    );

    // The mandatory restrictions, before any policy (ADR-029 item 5).
    let distro = environment.strip_prefix("wsl:");
    let refusal = refused_label(label)
        .or_else(|| {
            distro
                .is_some_and(|d| d.to_ascii_lowercase().starts_with("docker-desktop"))
                .then(|| "Docker Desktop's distros are never touched".to_string())
        })
        .or_else(|| {
            kernel_or_driver(manager, &package)
                .then(|| "steward never updates kernels, drivers or firmware".to_string())
        })
        .or_else(|| args.as_ref().err().cloned());

    let mut preconditions = vec![format!("{} is still at {installed}", r.name)];
    let running = scan
        .and_then(|s| s.state.as_deref())
        .is_some_and(|s| s.eq_ignore_ascii_case("running"));
    // A distro steward runs inside is running by then.
    if distro.is_some() && !running && !here.is_local(environment) {
        preconditions
            .push("the distro must be running; steward never starts it for an action".into());
    }
    let mut impact = Vec::new();
    match manager {
        Manager::Rustup => preconditions.push(format!(
            "rustup update cannot pin a version: it installs the channel's latest release, which can be newer than {target}"
        )),
        Manager::Pipx => impact.push(format!(
            "pipx 1.8 reuses the application's environment and reinstalls with pip's --force-reinstall, \
             so injected packages stay installed, though their shared dependencies can change; it \
             records {package}=={target} as what was asked for (both seen in a real run with pipx \
             1.8.0), which `pipx upgrade` drops and `pipx reinstall` keeps (from pipx 1.8's source)"
        )),
        Manager::Uv => impact.push(format!(
            "uv records {package}=={target} as the tool's requirement, so `uv tool upgrade {package}` \
             keeps it at {target} until `uv tool install {package}` runs again (uv 0.13's help); \
             the tool is replaced, and packages added with --with when it was installed are \
             removed (both seen in a real run with uv 0.13.17)"
        )),
        _ => {}
    }

    let executable =
        manager.runs_in_pass_2() && rights == Rights::User && here.runs_in(environment);
    let (status, why, decision) = match refusal {
        Some(why) => (Status::Refused, why, None),
        None => {
            let d = policy.evaluate(environment, manager, &package);
            let (status, why) = match &d.outcome {
                Outcome::Level(0) => return Err(Skip::ObserveOnly),
                Outcome::Level(1) => (Status::Recommended, "run it yourself".into()),
                Outcome::Level(_) if executable => {
                    (Status::PreparedForApproval, apply_hint(&id, environment))
                }
                Outcome::Level(_) if !manager.runs_in_pass_2() => (
                    Status::Recommended,
                    format!("steward does not run {}; run it yourself", manager.id()),
                ),
                Outcome::Level(_) if rights != Rights::User => (
                    Status::Recommended,
                    "it needs root rights, which steward never asks for; run it yourself".into(),
                ),
                Outcome::Level(_) => (Status::Recommended, NOT_HERE.into()),
                Outcome::Blocked(reason) => (
                    Status::Blocked,
                    format!("rule {}: {reason}", d.rule.unwrap_or_default()),
                ),
            };
            (status, why, Some(d))
        }
    };

    let rollback = match (manager, &program) {
        (Manager::Rustup, _) => Rollback {
            text: "none: a channel cannot go back".into(),
            command: None,
        },
        (_, Ok(p)) if r.installed_offered => Rollback {
            text: format!("reinstall {installed}"),
            command: argv(manager, p, &package, &installed)
                .ok()
                .map(|a| ctx.command(a)),
        },
        _ => Rollback {
            text: format!("none: steward does not know that {installed} can still be installed"),
            command: None,
        },
    };
    let verification = if manager == Manager::Rustup {
        format!(
            "{} names the channel's new version, at least {target}, then a scan",
            manager.listing()
        )
    } else {
        format!(
            "{} shows {package} at {target}, then a scan",
            manager.listing()
        )
    };
    Ok(Action {
        id,
        machine: ctx.machine.to_string(),
        environment: environment.to_string(),
        key: r.key.clone(),
        name: r.name.clone(),
        manager,
        installed,
        target,
        label,
        reason: i.verdict.reasons.first().map(|x| x.text.clone()),
        risk: if label == Label::UpdateWithCaution {
            Risk::Higher
        } else {
            Risk::Normal
        },
        rights,
        executable,
        preconditions,
        command: args
            .ok()
            .filter(|_| status != Status::Refused)
            .map(|a| ctx.command(a)),
        contacts: format!(
            "{}; steward does not read that configuration",
            manager.registry()
        ),
        runs_code: manager.runs_code().to_string(),
        impact,
        verification,
        rollback,
        timeout_secs: manager.timeout_secs(),
        status,
        why,
        policy: decision,
        authorization: None,
        undone: false,
        package,
    })
}

/// `host npm corepack 0.22.0 → 0.37.0`.
pub fn action_heading(a: &Action) -> String {
    format!(
        "{} {} {} {} → {}",
        a.environment,
        a.manager.id(),
        a.package,
        a.installed,
        a.target
    )
}

/// The label in words, `(higher risk)` for Update with caution.
pub fn label_words(a: &Action) -> String {
    match a.risk {
        Risk::Higher => format!("{} (higher risk)", a.label.text()),
        Risk::Normal => a.label.text().to_string(),
    }
}

/// `wsl:Ubuntu-26.04 npm semver 7.6.3 → 7.6.2 (reinstall)`.
pub fn reinstall_heading(r: &Reinstall) -> String {
    format!(
        "{} {} {} {} → {} (reinstall)",
        r.environment,
        r.manager.id(),
        r.package,
        r.installed,
        r.target
    )
}

fn minutes(secs: u64) -> String {
    match secs / 60 {
        1 => "1 minute".into(),
        n => format!("{n} minutes"),
    }
}

fn where_line(environment: &str, machine: &str) -> String {
    // Inside a distro steward runs as whoever started it, like on a host.
    let inside = Here::current().is_local(environment);
    let user = if environment.starts_with("wsl:") && !inside {
        "the distro's default user"
    } else {
        "the user steward runs as"
    };
    format!("  Where: {environment} on {machine}, as {user}")
}

fn timeout_line(secs: u64) -> String {
    format!(
        "  Timeout: {}; steward then stops the command and records it as interrupted",
        minutes(secs)
    )
}

const AUDIT_LINE: &str = "  Audit history: steward records the approval, the start, and the \
                          result with exit code, duration and, on failure, the manager's first \
                          error line (`steward history`)";

/// Everything about one action, in the order of ADR-029 item 10: what `steward plan <id>` prints
/// and both front ends show before they ask.
pub fn action_text(a: &Action) -> String {
    let mut t = vec![
        format!("Action {}: {}", a.id, action_heading(a)),
        format!("  Status: {}: {}", a.status.text(), a.why),
    ];
    if let Some(d) = &a.policy {
        t.push(format!("  Policy: {}: {}", d.outcome.text(), d.why));
    }
    if let Some(x) = &a.authorization {
        t.push(format!(
            "  Authorized: {} ({}); `steward maintain` runs it without asking for this action",
            x.id, x.text
        ));
    }
    t.push(where_line(&a.environment, &a.machine));
    t.push(format!("  Component: {} ({})", a.name, a.key));
    let rights = match a.rights {
        Rights::User => "user",
        Rights::Administrator => "administrator",
        Rights::Root => "root",
    };
    let runs = if a.executable {
        "steward runs it after your yes"
    } else {
        "steward never runs it: you do"
    };
    t.push(format!(
        "  Manager: {}, with {rights} rights; {runs}",
        a.manager.id()
    ));
    t.push(match &a.reason {
        Some(r) => format!("  Label: {}: {r}", label_words(a)),
        None => format!("  Label: {}", label_words(a)),
    });
    match &a.command {
        Some(c) => {
            t.push(format!("  Command, {}:", c.run_in));
            t.push(format!("    {}", c.line));
            let program = c.argv.iter().find(|a| *a != "sudo");
            t.push(format!("  Program: {}", program.map_or("", String::as_str)));
        }
        None => t.push("  Command: none".into()),
    }
    for p in &a.preconditions {
        t.push(format!("  Before: {p}"));
    }
    t.push(format!("  Contacts: {}", a.contacts));
    t.push(format!("  Runs code: {}", a.runs_code));
    for i in &a.impact {
        t.push(format!("  Impact: {i}"));
    }
    t.push(format!("  Verified by: {}", a.verification));
    t.push(format!("  Rollback: {}", a.rollback.text));
    if let Some(c) = &a.rollback.command {
        t.push(format!("    {}", c.line));
    }
    t.push(timeout_line(a.timeout_secs));
    t.push(AUDIT_LINE.into());
    t.join("\n") + "\n"
}

/// Everything about one reinstall, as for an action.
pub fn reinstall_text(r: &Reinstall) -> String {
    [
        format!("Reinstall {}: {}", r.id, reinstall_heading(r)),
        format!("  Status: {}: {}", r.status.text(), r.why),
        format!(
            "  What: reinstall {} {}, which verified action {} replaced with {}",
            r.package, r.target, r.of, r.installed
        ),
        where_line(&r.environment, &r.machine),
        format!(
            "  Manager: {}, with user rights; {}",
            r.manager.id(),
            match r.status {
                Status::PreparedForApproval => "steward runs it after your yes",
                _ => "steward does not run it as things stand (see its status)",
            }
        ),
        format!("  Command, {}:", r.command.run_in),
        format!("    {}", r.command.line),
        format!("  Before: {} is still at {}", r.package, r.installed),
        format!("  Contacts: {} (as for any action)", r.contacts),
        format!("  Runs code: {} (as for any action)", r.runs_code),
        format!("  Verified by: {}", r.verification),
        timeout_line(r.timeout_secs),
        AUDIT_LINE.into(),
    ]
    .join("\n")
        + "\n"
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

    use steward_core::ComponentKind;

    use super::*;
    use crate::authorize::Authorization;
    use crate::check::ItemReport;
    use crate::policy::Rule;
    use crate::updates::{
        self, BreakingChanges, Confidence, Dimensions, Reason, Security, Stability, Verdict,
    };

    const HOST: &str = "host";
    const WSL: &str = "wsl:Ubuntu-26.04";
    const NPM_CMD: &str = r"C:\Program Files\nodejs\npm.cmd";
    const NVM_NPM: &str = "/home/u/.nvm/versions/node/v22.1.0/bin/npm";

    fn judged(env: &str, key: &str, package: &str, label: Option<Label>) -> Judged {
        Judged {
            report: ItemReport {
                environment: env.into(),
                key: key.into(),
                name: package.into(),
                ecosystem: "npm".into(),
                package: package.into(),
                installed: "1.0.0".into(),
                installed_offered: true,
                ..ItemReport::default()
            },
            verdict: Verdict {
                label,
                version: Some("1.1.0".into()),
                dimensions: Dimensions {
                    security: Security::Unknown,
                    stability: Stability::Unknown,
                    breaking_changes: BreakingChanges::Unknown,
                    rollback: updates::Rollback::Unknown,
                    confidence: Confidence::Low,
                    age_days: None,
                },
                reasons: vec![Reason {
                    text: "published 30 days ago".into(),
                    evidence: Vec::new(),
                    from_scan: false,
                }],
            },
            answered_ms: None,
        }
    }

    fn component(key: &str, version: &str, location: Option<&str>) -> Component {
        Component {
            key: key.into(),
            kind: ComponentKind::Package,
            name: key.rsplit(':').next().unwrap().into(),
            version: Some(version.into()),
            source: "test".into(),
            install_hint: None,
            location: location.map(Into::into),
            canonical: None,
            publisher: None,
            ecosystem: None,
            package_id: None,
            package_version: None,
            scheme: None,
            candidate: None,
        }
    }

    /// A Windows host and a running distro, with one package of each manager.
    fn scans() -> HashMap<String, Scanned> {
        let host = vec![
            component(&format!("npm:{NPM_CMD}:eslint"), "1.0.0", Some(NPM_CMD)),
            component("tool:uv:C:\\u\\uv.exe", "0.13.0", Some(r"C:\u\uv.exe")),
            component("uv:ruff", "1.0.0", Some(r"C:\u\tools\ruff")),
            component(
                "tool:rustup:C:\\r\\rustup.exe",
                "1.28.0",
                Some(r"C:\r\rustup.exe"),
            ),
            component(
                "rustup:stable-x86_64-pc-windows-msvc",
                "1.0.0",
                Some(r"C:\r\t"),
            ),
            component(
                "choco:git",
                "1.0.0",
                Some(r"C:\ProgramData\chocolatey\bin\choco.exe"),
            ),
        ];
        let wsl = vec![
            component(&format!("npm:{NVM_NPM}:corepack"), "1.0.0", Some(NVM_NPM)),
            component("npm:/usr/bin/npm:eslint", "1.0.0", Some("/usr/bin/npm")),
            component("pipx:black", "1.0.0", Some("/usr/bin/pipx")),
            component("pip:/usr/bin/pip:requests", "1.0.0", Some("/usr/bin/pip")),
            component("cargo:ripgrep", "1.0.0", Some("/home/u/.cargo/bin/cargo")),
            component(
                "pnpm:/home/u/.pnpm:typescript",
                "1.0.0",
                Some("/home/u/.pnpm"),
            ),
            component("dpkg:libldap2:amd64", "2.6.10+dfsg-1ubuntu5", None),
        ];
        HashMap::from([
            (
                HOST.into(),
                Scanned {
                    machine: "pc".into(),
                    state: None,
                    family: Some("windows".into()),
                    components: host,
                },
            ),
            (
                WSL.into(),
                Scanned {
                    machine: "pc".into(),
                    state: Some("Running".into()),
                    family: Some("linux".into()),
                    components: wsl,
                },
            ),
        ])
    }

    /// steward on the Windows host.
    fn windows() -> Here {
        Here {
            selector: HOST.into(),
            windows: true,
        }
    }

    fn plan_of(items: &[Judged], policy: &Policy) -> Plan {
        actions(items, &scans(), policy, &windows())
    }

    fn one(item: Judged, policy: &Policy) -> Action {
        let plan = plan_of(&[item], policy);
        assert_eq!(plan.actions.len(), 1, "{plan:?}");
        plan.actions.into_iter().next().unwrap()
    }

    fn rules(rules: Vec<Rule>) -> Policy {
        Policy {
            rules,
            exists: true,
        }
    }

    fn npm(label: Label) -> Judged {
        judged(
            HOST,
            &format!("npm:{NPM_CMD}:eslint"),
            "eslint",
            Some(label),
        )
    }

    #[test]
    fn each_label_becomes_an_action_or_is_left_out() {
        use Label::*;
        let default = Policy::default();
        for (label, status) in [
            (SecurityUpdateRecommended, Some(Status::Recommended)),
            (SafeToUpdate, Some(Status::Recommended)),
            (UpdateWithCaution, Some(Status::Recommended)),
            (SkipThisRelease, Some(Status::Refused)),
            (InsufficientInformation, Some(Status::Refused)),
            (ManualMigrationRequired, Some(Status::Refused)),
            (WaitForFurtherValidation, None),
        ] {
            let plan = plan_of(&[npm(label)], &default);
            assert_eq!(plan.actions.first().map(|a| a.status), status, "{label:?}");
            if let Some(a) = plan.actions.first() {
                let risk = if label == UpdateWithCaution {
                    Risk::Higher
                } else {
                    Risk::Normal
                };
                assert_eq!(a.risk, risk, "{label:?}");
                assert_eq!(a.command.is_some(), status != Some(Status::Refused));
            }
        }
        let refused = |label| one(npm(label), &default).why;
        assert_eq!(
            refused(SkipThisRelease),
            "labelled Skip this release: steward never installs such a release"
        );
        assert_eq!(
            refused(InsufficientInformation),
            "labelled Insufficient information: steward never acts on it"
        );
        assert_eq!(
            refused(ManualMigrationRequired),
            "labelled Manual migration required: steward never acts on it"
        );
        let waiting = plan_of(&[npm(WaitForFurtherValidation)], &default);
        assert_eq!(waiting.not_proposed[0].names, ["host eslint"]);
        assert!(waiting.not_proposed[0].reason.contains("waiting period"));
        let none = plan_of(&[judged(HOST, "npm:x:y", "y", None)], &default);
        assert_eq!(none, Plan::default(), "no label, nothing to do");
    }

    #[test]
    fn what_has_no_manager_is_counted_not_planned() {
        let of = |key: &str, ecosystem: &str| {
            let mut i = judged(HOST, key, "x", Some(Label::SafeToUpdate));
            i.report.ecosystem = ecosystem.into();
            i
        };
        let runtime = of("tool:node:C:\\node.exe", RUNTIME);
        let os = of(OPERATING_SYSTEM, OPERATING_SYSTEM);
        let go = of("go:C:\\go\\bin\\gopls.exe", "go");
        let plan = plan_of(&[runtime, os, go], &Policy::default());
        assert!(plan.actions.is_empty());
        let reasons: Vec<&str> = plan.no_action.iter().map(|g| g.reason.as_str()).collect();
        assert_eq!(
            reasons,
            [
                "no action type for Go binaries",
                "no action type for runtimes",
                "no action type for the operating system",
            ]
        );
    }

    #[test]
    fn commands_pin_the_judged_version_for_each_manager() {
        let p = Policy::default();
        let line = |item: Judged| one(item, &p).command.unwrap().line;
        let wsl = |key: &str, package: &str| judged(WSL, key, package, Some(Label::SafeToUpdate));
        let host = |key: &str, package: &str| judged(HOST, key, package, Some(Label::SafeToUpdate));
        assert_eq!(
            line(npm(Label::SafeToUpdate)),
            r#""C:\Program Files\nodejs\npm.cmd" install --global eslint@1.1.0"#
        );
        assert_eq!(
            line(wsl(&format!("npm:{NVM_NPM}:corepack"), "corepack")),
            format!(
                "PATH=/home/u/.nvm/versions/node/v22.1.0/bin:\"$PATH\" {NVM_NPM} install --global corepack@1.1.0"
            )
        );
        assert_eq!(
            line(wsl("pipx:black", "black")),
            "/usr/bin/pipx install --force black==1.1.0"
        );
        assert_eq!(
            line(host("uv:ruff", "ruff")),
            r"C:\u\uv.exe tool install ruff==1.1.0"
        );
        assert_eq!(
            line(host("rustup:stable-x86_64-pc-windows-msvc", "rust")),
            r"C:\r\rustup.exe update stable-x86_64-pc-windows-msvc"
        );
        assert_eq!(
            line(wsl("cargo:ripgrep", "ripgrep")),
            "/home/u/.cargo/bin/cargo install ripgrep --version 1.1.0 --locked"
        );
        assert_eq!(
            line(wsl("pip:/usr/bin/pip:requests", "requests")),
            "/usr/bin/pip install --user requests==1.1.0"
        );
        assert_eq!(
            line(wsl("pnpm:/home/u/.pnpm:typescript", "typescript")),
            "pnpm add --global typescript@1.1.0"
        );
        assert_eq!(
            line(host("choco:git", "git")),
            "choco upgrade git --version 1.1.0 -y"
        );
        // apt installs the binary package at its binary version; the report names the source.
        let ldap = Judged {
            report: ItemReport {
                ecosystem: "deb".into(),
                package: "openldap".into(),
                installed: "2.6.10+dfsg-1ubuntu5-source".into(),
                ..wsl("dpkg:libldap2:amd64", "openldap").report
            },
            verdict: Verdict {
                version: Some("2.6.13+dfsg-0ubuntu0.26.04.1".into()),
                ..wsl("x", "x").verdict
            },
            ..wsl("x", "x")
        };
        let a = one(ldap, &p);
        assert_eq!(
            a.command.as_ref().unwrap().argv,
            [
                "sudo",
                "apt-get",
                "install",
                "--only-upgrade",
                "libldap2=2.6.13+dfsg-0ubuntu0.26.04.1"
            ]
        );
        assert_eq!(a.installed, "2.6.10+dfsg-1ubuntu5");
        assert_eq!((a.rights, a.executable), (Rights::Root, false));
        assert!(a.command.unwrap().run_in.contains("wsl -d Ubuntu-26.04"));
    }

    #[test]
    fn hostile_names_and_versions_never_become_arguments() {
        let good = |m: Manager| match m {
            Manager::Apt => "libfoo2",
            Manager::Rustup => "stable-x86_64-unknown-linux-gnu",
            _ => "foo-bar",
        };
        for m in Manager::ALL {
            assert!(argv(m, "/p", good(m), "1.2.3").is_ok(), "{m:?}");
            for name in [
                "--registry=x",
                "-g",
                "a;b",
                "a b",
                "$(x)",
                "caf\u{e9}",
                "",
                "a\nb",
            ] {
                let e = argv(m, "/p", name, "1.0.0").unwrap_err();
                assert_eq!(
                    e,
                    format!("name or version steward will not pass to {}", m.id()),
                    "{m:?} {name:?}"
                );
            }
            let long = "1".repeat(MAX_VERSION + 1);
            for version in [
                "-1",
                "--force",
                "1 0",
                "1;0",
                "$(x)",
                "",
                "1\u{2024}0",
                &long,
            ] {
                assert!(
                    argv(m, "/p", good(m), version).is_err(),
                    "{m:?} {version:?}"
                );
            }
            assert!(argv(m, "/p", good(m), &"1".repeat(MAX_VERSION)).is_ok());
            assert!(argv(m, "/p", good(m), "1:2.0~rc1+b2-3").is_ok(), "{m:?}");
        }
        // Debian Policy: lower case, starting with a letter or digit, two characters at least.
        for name in ["+lib", ".lib", "Libfoo", "a"] {
            assert!(
                argv(Manager::Apt, "apt-get", name, "1").is_err(),
                "{name:?}"
            );
        }
        assert!(argv(Manager::Apt, "apt-get", "g++-14", "1").is_ok());
        // The planner refuses such a name with the same words and shows no command.
        let key = format!("npm:{NPM_CMD}:-g");
        let mut s = scans();
        let host = s.get_mut(HOST).unwrap();
        host.components
            .push(component(&key, "1.0.0", Some(NPM_CMD)));
        let hostile = judged(HOST, &key, "-g", Some(Label::SafeToUpdate));
        let a = actions(&[hostile], &s, &Policy::default(), &windows())
            .actions
            .remove(0);
        assert_eq!(a.status, Status::Refused);
        assert_eq!(a.why, "name or version steward will not pass to npm");
        assert!(a.command.is_none() && a.policy.is_none());
    }

    #[test]
    fn mandatory_restrictions_refuse_or_restrict_with_their_reason() {
        let p = rules(vec![Rule {
            level: Some(2),
            ..Rule::default()
        }]);
        let safe = Some(Label::SafeToUpdate);
        let mut s = scans();
        let docker = "wsl:docker-desktop-data";
        s.insert(docker.into(), s[WSL].clone());
        let deb = |name: &str| judged(WSL, &format!("dpkg:{name}:amd64"), name, safe);
        let cases = [
            (
                judged(docker, "pipx:black", "black", safe),
                "Docker Desktop's distros are never touched",
            ),
            (
                deb("linux-image-6.8.0-31-generic"),
                "steward never updates kernels, drivers or firmware",
            ),
            (
                deb("linux-headers-generic"),
                "steward never updates kernels, drivers or firmware",
            ),
            (
                deb("linux-modules-extra-6.8.0"),
                "steward never updates kernels, drivers or firmware",
            ),
            (
                deb("linux-generic-hwe-24.04"),
                "steward never updates kernels, drivers or firmware",
            ),
            (
                deb("linux-firmware"),
                "steward never updates kernels, drivers or firmware",
            ),
            (
                deb("nvidia-utils-550"),
                "steward never updates kernels, drivers or firmware",
            ),
            (
                judged(
                    HOST,
                    "choco:nvidia-display-Driver",
                    "nvidia-display-Driver",
                    safe,
                ),
                "steward never updates kernels, drivers or firmware",
            ),
            (
                judged(WSL, "pipx:missing", "missing", safe),
                "steward does not know which pipx install listed it",
            ),
        ];
        for (item, why) in cases {
            let a = actions(&[item], &s, &p, &windows()).actions.remove(0);
            assert_eq!(
                (a.status, a.why.as_str()),
                (Status::Refused, why),
                "{}",
                a.key
            );
            assert!(a.command.is_none());
        }
        assert_eq!(
            one(deb("linux-tools-common"), &p).status,
            Status::Recommended,
            "a kernel tool is not the kernel"
        );

        // A stopped distro keeps its action, with the precondition.
        let mut stopped = scans();
        stopped.get_mut(WSL).unwrap().state = Some("Stopped".into());
        let pipx = judged(WSL, "pipx:black", "black", safe);
        let a = actions(std::slice::from_ref(&pipx), &stopped, &p, &windows())
            .actions
            .remove(0);
        assert_eq!(a.status, Status::PreparedForApproval);
        assert_eq!(
            a.preconditions,
            [
                "black is still at 1.0.0",
                "the distro must be running; steward never starts it for an action"
            ]
        );
        // A steward inside that distro runs there: no state to wait for.
        let inside = Here {
            selector: WSL.into(),
            windows: false,
        };
        let a = actions(std::slice::from_ref(&pipx), &stopped, &p, &inside)
            .actions
            .remove(0);
        assert_eq!(a.preconditions, ["black is still at 1.0.0"]);
        assert_eq!(one(pipx, &p).preconditions, ["black is still at 1.0.0"]);

        // Rights: what needs administrator or root rights is never executable.
        let system_npm = one(judged(WSL, "npm:/usr/bin/npm:eslint", "eslint", safe), &p);
        assert_eq!(
            (system_npm.rights, system_npm.executable),
            (Rights::Root, false)
        );
        assert_eq!(system_npm.status, Status::Recommended);
        assert_eq!(
            system_npm.why,
            "it needs root rights, which steward never asks for; run it yourself"
        );
        assert_eq!(system_npm.command.unwrap().argv[0], "sudo");
        let choco = one(judged(HOST, "choco:git", "git", safe), &p);
        assert_eq!(
            (choco.rights, choco.executable),
            (Rights::Administrator, false)
        );
        assert!(
            choco
                .command
                .unwrap()
                .run_in
                .ends_with("run as administrator")
        );
    }

    #[test]
    fn uv_and_rustup_need_exactly_one_install() {
        let mut s = scans();
        let host = s.get_mut(HOST).unwrap();
        host.components.push(component(
            "tool:uv:C:\\v\\uv.exe",
            "0.13.0",
            Some(r"C:\v\uv.exe"),
        ));
        host.components.push(component(
            "tool:rustup:C:\\s\\rustup.exe",
            "1",
            Some(r"C:\s\r.exe"),
        ));
        let safe = Some(Label::SafeToUpdate);
        let items = [
            judged(HOST, "uv:ruff", "ruff", safe),
            judged(HOST, "rustup:stable-x86_64-pc-windows-msvc", "rust", safe),
            judged(HOST, "rustup:1.80.0-x86_64-pc-windows-msvc", "rust", safe),
        ];
        let plan = actions(&items, &s, &Policy::default(), &windows());
        assert!(plan.actions.is_empty());
        let reasons: Vec<(&str, usize)> = plan
            .no_action
            .iter()
            .map(|g| (g.reason.as_str(), g.names.len()))
            .collect();
        assert_eq!(
            reasons,
            [
                ("no action type for rustup toolchains other than stable", 1),
                ("several rustup installs", 1),
                ("several uv installs", 1),
            ]
        );
        let none = actions(&items[..1], &HashMap::new(), &Policy::default(), &windows());
        assert_eq!(
            none.actions[0].why,
            "steward does not know which uv install listed it"
        );
    }

    /// A unix host's packages often have no location: the scan's OS decides the quoting.
    #[test]
    fn the_hosts_os_decides_how_a_command_is_written() {
        let safe = Some(Label::SafeToUpdate);
        let host = |family: &str, components: Vec<Component>| {
            HashMap::from([(
                HOST.to_string(),
                Scanned {
                    machine: "pc".into(),
                    state: None,
                    family: Some(family.into()),
                    components,
                },
            )])
        };
        let command = |item: Judged, s: &HashMap<String, Scanned>| {
            let a = actions(&[item], s, &Policy::default(), &windows())
                .actions
                .remove(0);
            a.command.unwrap()
        };
        let linux = host(
            "linux",
            vec![component("dpkg:libfoo2:amd64", "1.0-1", None)],
        );
        let apt = command(judged(HOST, "dpkg:libfoo2:amd64", "foo", safe), &linux);
        assert_eq!(
            apt.line,
            "sudo apt-get install --only-upgrade libfoo2=1.1.0"
        );
        assert_eq!(apt.run_in, "in a terminal on pc; sudo asks for root rights");
        let mut tilde = judged(HOST, "dpkg:libfoo2:amd64", "foo", safe);
        tilde.verdict.version = Some("1.1~rc1".into());
        assert_eq!(
            command(tilde, &linux).line,
            "sudo apt-get install --only-upgrade 'libfoo2=1.1~rc1'"
        );
        let pip = "/Users/u/Library/Application Support/pip";
        let mac = host(
            "macos",
            vec![component("pip:x:requests", "1.0.0", Some(pip))],
        );
        let a = command(judged(HOST, "pip:x:requests", "requests", safe), &mac);
        assert_eq!(a.line, format!("'{pip}' install --user requests==1.1.0"));
        assert_eq!(a.run_in, "in a terminal on pc");
        let windows = command(npm(Label::SafeToUpdate), &scans());
        assert_eq!(windows.run_in, "in a Command Prompt on pc");
        assert!(windows.line.starts_with(&format!("\"{NPM_CMD}\" ")));
    }

    #[test]
    fn policy_levels_and_blocks_give_their_status() {
        let level = |l: u8| {
            rules(vec![Rule {
                level: Some(l),
                ..Rule::default()
            }])
        };
        let safe = Label::SafeToUpdate;
        let observed = plan_of(&[npm(safe)], &level(0));
        assert!(observed.actions.is_empty());
        assert_eq!(observed.observe_only, 1);
        // A refusal still shows at Level 0: the restriction applies first.
        let refused = plan_of(&[npm(Label::SkipThisRelease)], &level(0));
        assert_eq!(refused.actions[0].status, Status::Refused);

        let a = one(npm(safe), &level(1));
        assert_eq!(
            (a.status, a.why.as_str()),
            (Status::Recommended, "run it yourself")
        );
        assert_eq!(a.policy.unwrap().rule, Some(1));
        let a = one(npm(safe), &level(2));
        assert_eq!(
            (a.status, a.why.clone(), a.executable),
            (
                Status::PreparedForApproval,
                format!("run `steward apply {} --env host`", a.id),
                true
            )
        );
        let pnpm = judged(
            WSL,
            "pnpm:/home/u/.pnpm:typescript",
            "typescript",
            Some(safe),
        );
        let a = one(pnpm, &level(2));
        assert_eq!(
            (a.status, a.why.as_str()),
            (
                Status::Recommended,
                "steward does not run pnpm; run it yourself"
            )
        );
        // rustup stays plan-only: every Rust toolchain is labelled Insufficient information.
        let rustup = judged(
            HOST,
            "rustup:stable-x86_64-pc-windows-msvc",
            "rust",
            Some(safe),
        );
        let a = one(rustup, &level(2));
        assert_eq!(
            (a.status, a.why.as_str(), a.executable),
            (
                Status::Recommended,
                "steward does not run rustup; run it yourself",
                false
            )
        );
        let blocked = rules(vec![Rule {
            manager: Some("npm".into()),
            block: Some("frozen for a release".into()),
            ..Rule::default()
        }]);
        let a = one(npm(safe), &blocked);
        assert_eq!(
            (a.status, a.why.as_str()),
            (Status::Blocked, "rule 1: frozen for a release")
        );
        assert!(a.command.is_some(), "a policy may lift a block later");
        // Listed in status order.
        let plan = plan_of(&[npm(Label::SkipThisRelease), npm(safe)], &level(2));
        let order: Vec<Status> = plan.actions.iter().map(|a| a.status).collect();
        assert_eq!(order, [Status::PreparedForApproval, Status::Refused]);
    }

    #[test]
    fn a_rollback_is_a_reinstall_only_where_one_is_possible() {
        let p = Policy::default();
        let a = one(npm(Label::SafeToUpdate), &p);
        assert_eq!(a.rollback.text, "reinstall 1.0.0");
        assert_eq!(
            a.rollback.command.unwrap().argv,
            [NPM_CMD, "install", "--global", "eslint@1.0.0"]
        );
        let mut gone = npm(Label::SafeToUpdate);
        gone.report.installed_offered = false;
        let a = one(gone, &p);
        assert!(a.rollback.text.starts_with("none") && a.rollback.command.is_none());
        let rustup = judged(
            HOST,
            "rustup:stable-x86_64-pc-windows-msvc",
            "rust",
            Some(Label::SafeToUpdate),
        );
        let a = one(rustup, &p);
        assert_eq!(a.rollback.text, "none: a channel cannot go back");
        assert!(a.preconditions[1].starts_with("rustup update cannot pin a version"));
    }

    #[test]
    fn an_id_is_stable_and_changes_with_each_input() {
        let argv = |v: &str| vec!["npm".to_string(), "install".into(), format!("x@{v}")];
        let id = action_id(HOST, "npm:k:x", &argv("2"), "1", "2");
        assert_eq!(id.len(), 12);
        assert!(id.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(id, action_id(HOST, "npm:k:x", &argv("2"), "1", "2"));
        for other in [
            action_id(WSL, "npm:k:x", &argv("2"), "1", "2"),
            action_id(HOST, "npm:j:x", &argv("2"), "1", "2"),
            action_id(HOST, "npm:k:x", &argv("3"), "1", "2"),
            action_id(HOST, "npm:k:x", &argv("2"), "0", "2"),
            action_id(HOST, "npm:k:x", &argv("2"), "1", "3"),
        ] {
            assert_ne!(id, other);
        }
        let a = one(npm(Label::SafeToUpdate), &Policy::default());
        let b = one(npm(Label::SafeToUpdate), &Policy::default());
        assert_eq!(a.id, b.id);
        assert_eq!(
            a.id,
            action_id(HOST, &a.key, &a.command.unwrap().argv, "1.0.0", "1.1.0")
        );
    }

    #[test]
    fn steward_prepares_only_what_it_can_run_where_it_runs() {
        let p = rules(vec![Rule {
            level: Some(2),
            ..Rule::default()
        }]);
        let safe = Some(Label::SafeToUpdate);
        let host = npm(Label::SafeToUpdate);
        let wsl = judged(WSL, "pipx:black", "black", safe);
        let status = |here: &Here, item: &Judged| {
            let a = actions(std::slice::from_ref(item), &scans(), &p, here)
                .actions
                .remove(0);
            (a.status, a.executable, a.why)
        };
        let not_here = (Status::Recommended, false, NOT_HERE.to_string());
        let prepared = |item: &Judged| {
            let a = one(item.clone(), &p);
            (
                Status::PreparedForApproval,
                true,
                apply_hint(&a.id, &a.environment),
            )
        };
        // From Windows: the host and, through wsl.exe, a WSL distro.
        assert_eq!(status(&windows(), &host), prepared(&host));
        assert_eq!(status(&windows(), &wsl), prepared(&wsl));
        // A Linux or macOS host reaches no WSL distro.
        let unix_host = Here {
            selector: HOST.into(),
            windows: false,
        };
        assert_eq!(status(&unix_host, &host), prepared(&host));
        assert_eq!(status(&unix_host, &wsl), not_here);
        // Inside a distro steward runs there, and nowhere else.
        let inside = Here {
            selector: "wsl:ubuntu-26.04".into(),
            windows: false,
        };
        assert_eq!(status(&inside, &wsl), prepared(&wsl));
        assert_eq!(status(&inside, &host), not_here);
        assert!(inside.is_local(WSL) && !windows().is_local(WSL));
    }

    fn history_row(
        action: &str,
        state: ActionState,
        key: &str,
        versions: (&str, &str),
    ) -> ActionEvent {
        let (manager, program, package) = match key {
            "pipx:black" => ("pipx", "/usr/bin/pipx", "black"),
            _ => ("npm", NPM_CMD, "eslint"),
        };
        ActionEvent {
            id: 0,
            action_id: action.into(),
            state,
            at_ms: 1,
            machine: "pc".into(),
            environment: if manager == "pipx" { WSL } else { HOST }.into(),
            key: key.into(),
            manager: manager.into(),
            package: package.into(),
            installed: versions.0.into(),
            target: versions.1.into(),
            argv: argv(
                Manager::from_id(manager).unwrap(),
                program,
                package,
                versions.1,
            )
            .unwrap(),
            exit_code: None,
            duration_ms: None,
            detail: None,
        }
    }

    #[test]
    fn a_verified_action_whose_target_is_installed_offers_a_reinstall() {
        use ActionState::*;
        let npm_key = format!("npm:{NPM_CMD}:eslint");
        let history = [
            history_row("a1", Approved, "pipx:black", ("0.9.0", "1.0.0")),
            history_row("a1", Started, "pipx:black", ("0.9.0", "1.0.0")),
            history_row("a1", Verified, "pipx:black", ("0.9.0", "1.0.0")),
            // Verified once, then approved again and failed: its newest row decides.
            history_row("a2", Verified, &npm_key, ("0.9.0", "1.0.0")),
            history_row("a2", Failed, &npm_key, ("0.9.0", "1.0.0")),
            // The scan shows 1.0.0, not its target.
            history_row("a3", Verified, &npm_key, ("1.0.0", "2.0.0")),
        ];
        let level2 = rules(vec![Rule {
            level: Some(2),
            ..Rule::default()
        }]);
        let asked = std::cell::RefCell::new(Vec::new());
        let offered = |c: &Component, v: &str| {
            asked.borrow_mut().push((c.key.clone(), v.to_string()));
            true
        };
        let r = reinstalls(&history, &scans(), &level2, &windows(), offered);
        assert_eq!(r.len(), 1, "{r:?}");
        let r = &r[0];
        let args = ["/usr/bin/pipx", "install", "--force", "black==0.9.0"];
        assert_eq!(r.command.argv, args);
        assert_eq!(
            (r.installed.as_str(), r.target.as_str()),
            ("1.0.0", "0.9.0")
        );
        let args: Vec<String> = args.map(String::from).to_vec();
        assert_eq!(r.id, action_id(WSL, "pipx:black", &args, "1.0.0", "0.9.0"));
        assert_ne!(r.id, "a1");
        assert_eq!(r.of, "a1");
        assert_eq!(
            (r.status, r.why.clone()),
            (Status::PreparedForApproval, apply_hint(&r.id, WSL))
        );
        assert_eq!(
            asked.into_inner(),
            [("pipx:black".to_string(), "0.9.0".to_string())]
        );

        let why = |policy: &Policy, here: &Here, offered: bool| {
            let r = reinstalls(&history, &scans(), policy, here, |_, _| offered);
            (r[0].status, r[0].why.clone())
        };
        assert_eq!(
            why(&level2, &windows(), false),
            (
                Status::Recommended,
                "no answer of the registry from the last 24 hours lists 0.9.0 as installable; \
                 run `steward check --env wsl:Ubuntu-26.04` first"
                    .to_string()
            )
        );
        assert_eq!(
            why(&Policy::default(), &windows(), true),
            (
                Status::Recommended,
                "the policy gives Level 1; run it yourself".to_string()
            )
        );
        let linux = Here {
            selector: HOST.into(),
            windows: false,
        };
        assert_eq!(
            why(&level2, &linux, true),
            (Status::Recommended, NOT_HERE.to_string())
        );
        let blocked = rules(vec![Rule {
            manager: Some("pipx".into()),
            block: Some("frozen".into()),
            ..Rule::default()
        }]);
        assert_eq!(why(&blocked, &windows(), true).0, Status::Blocked);
        let observe = rules(vec![Rule {
            level: Some(0),
            ..Rule::default()
        }]);
        assert!(reinstalls(&history, &scans(), &observe, &windows(), |_, _| true).is_empty());
    }

    /// The registry's stored answer decides whether a reinstall is prepared: retrieved less than
    /// 24 hours ago, listing the old version, and not withdrawing it.
    #[test]
    fn a_reinstall_needs_a_recent_answer_that_offers_the_old_version() {
        use steward_core::evidence::{Evidence, EvidenceKind, Release, Releases};
        use steward_core::{Environment, Machine, ScanReport};

        const NOW: i64 = 10 * DAY_MS;
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(&dir.path().join("steward.db")).unwrap();
        store
            .save_machine(&Machine {
                id: "m".into(),
                identity_stable: true,
                hostname: Some("pc".into()),
                hardware: Default::default(),
            })
            .unwrap();
        let key = format!("npm:{NPM_CMD}:eslint");
        let mut eslint = component(&key, "2.0.0", Some(NPM_CMD));
        eslint.ecosystem = Some("npm".into());
        eslint.package_id = Some("eslint".into());
        store
            .save_scan(&ScanReport {
                environment: Environment::host("m"),
                started_at_ms: 0,
                duration_ms: 0,
                os: None,
                resources: Default::default(),
                capabilities: Vec::new(),
                components: vec![eslint],
                findings: Vec::new(),
                tool_search: None,
            })
            .unwrap();
        let verified = history_row("a1", ActionState::Verified, &key, ("1.0.0", "2.0.0"));
        store.record_action(&verified).unwrap();
        let updates = Updates {
            environments: vec![(HOST.into(), 0)],
            items: Vec::new(),
            not_asked: Vec::new(),
            evidence: HashMap::new(),
        };
        let level2 = rules(vec![Rule {
            level: Some(2),
            ..Rule::default()
        }]);
        let release = |v: &str, withdrawn: Option<&str>| Release {
            version: v.into(),
            published_ms: None,
            withdrawn: withdrawn.map(Into::into),
            runtime: None,
        };
        let mut status = |retrieved_at_ms: i64, releases: Vec<Release>| {
            store
                .save_evidence(&[Evidence {
                    id: 0,
                    source: "npm".into(),
                    kind: EvidenceKind::ObservedFact,
                    url: package_url(Source::Npm, "eslint").unwrap(),
                    subject: Subject::new("npm", "eslint", ""),
                    facts: Facts::Releases(Releases {
                        latest: Some("2.0.0".into()),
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
                    retrieved_at_ms,
                    expires_at_ms: NOW + DAY_MS,
                }])
                .unwrap();
            let none = Authorizations::default();
            let plan = plan(&store, &updates, &level2, &none, &windows(), NOW).unwrap();
            plan.reinstalls[0].status
        };
        let both = || vec![release("2.0.0", None), release("1.0.0", None)];
        assert_eq!(
            status(NOW - DAY_MS + 1, both()),
            Status::PreparedForApproval
        );
        assert_eq!(
            status(NOW - DAY_MS, both()),
            Status::Recommended,
            "24 hours old"
        );
        assert_eq!(status(NOW - 2 * DAY_MS, both()), Status::Recommended);
        let withdrawn = vec![release("2.0.0", None), release("1.0.0", Some("deprecated"))];
        assert_eq!(status(NOW, withdrawn), Status::Recommended, "withdrawn");
        let newer_only = vec![release("2.0.0", None)];
        assert_eq!(
            status(NOW, newer_only),
            Status::Recommended,
            "1.0.0 not listed"
        );

        // Undone by its reinstall, the update is offered again once: as the action its label
        // makes, not also as a reinstall of the reinstall, which has the same id.
        let back = ActionState::Verified;
        store
            .record_action(&history_row("a2", back, &key, ("2.0.0", "1.0.0")))
            .unwrap();
        let mut eslint = component(&key, "1.0.0", Some(NPM_CMD));
        eslint.ecosystem = Some("npm".into());
        eslint.package_id = Some("eslint".into());
        store
            .save_scan(&ScanReport {
                environment: Environment::host("m"),
                started_at_ms: 1,
                duration_ms: 0,
                os: None,
                resources: Default::default(),
                capabilities: Vec::new(),
                components: vec![eslint],
                findings: Vec::new(),
                tool_search: None,
            })
            .unwrap();
        let mut item = npm(Label::SafeToUpdate);
        item.verdict.version = Some("2.0.0".into());
        let updates = Updates {
            items: vec![item],
            ..updates
        };
        let none = Authorizations::default();
        let plan = plan(&store, &updates, &level2, &none, &windows(), NOW).unwrap();
        let again = &plan.actions[0];
        assert_eq!(
            (
                again.installed.as_str(),
                again.target.as_str(),
                again.status
            ),
            ("1.0.0", "2.0.0", Status::PreparedForApproval)
        );
        assert!(plan.reinstalls.is_empty(), "{:?}", plan.reinstalls);

        // The plan marks what an active authorization covers: the minor jump to 1.1.0, not the
        // major one to 2.0.0, and never a reinstall (the one of action a2 goes 1.0.0 → 2.0.0).
        let eslint = Authorization {
            id: "aaaaaaaaaaaa".into(),
            created: steward_core::text::format_utc(NOW - DAY_MS),
            expires: steward_core::text::format_utc(NOW + DAY_MS),
            environment: HOST.into(),
            manager: Manager::Npm,
            package: Some("eslint".into()),
            labels: vec![Label::SafeToUpdate],
        };
        let auths = Authorizations {
            list: vec![eslint.clone()],
            exists: true,
        };
        let marked = |target: &str| {
            let mut u = Updates {
                environments: updates.environments.clone(),
                items: updates.items.clone(),
                not_asked: Vec::new(),
                evidence: HashMap::new(),
            };
            u.items[0].verdict.version = Some(target.into());
            let p = super::plan(&store, &u, &level2, &auths, &windows(), NOW).unwrap();
            (p.actions[0].clone(), p.reinstalls.len())
        };
        let (major, n) = marked("2.0.0");
        assert_eq!((major.authorization, n), (None, 0));
        let covered = Authorized {
            id: "aaaaaaaaaaaa".into(),
            text: eslint.describe(),
        };
        let (minor, n) = marked("1.1.0");
        assert_eq!(
            (minor.authorization, minor.undone, n),
            (Some(covered), false, 1)
        );

        // A run of it that failed undid nothing: still covered.
        let failed = history_row(&minor.id, ActionState::Failed, &key, ("1.0.0", "1.1.0"));
        store.record_action(&failed).unwrap();
        assert!(marked("1.1.0").0.authorization.is_some());
        // Once that very update ran and was verified, the scan showing 1.0.0 again means it was
        // undone: no authorization redoes it, though `steward apply` still may.
        let undone = history_row(&minor.id, ActionState::Verified, &key, ("1.0.0", "1.1.0"));
        store.record_action(&undone).unwrap();
        let (again, _) = marked("1.1.0");
        assert_eq!(
            (again.undone, again.authorization, again.status),
            (true, None, Status::PreparedForApproval)
        );
    }

    /// The disclosure both front ends show before they ask, in the order of ADR-029 item 10.
    #[test]
    fn the_disclosure_shows_everything_before_the_yes() {
        let level2 = rules(vec![Rule {
            manager: Some("npm".into()),
            level: Some(2),
            ..Rule::default()
        }]);
        let a = one(npm(Label::UpdateWithCaution), &level2);
        let npm = r#""C:\Program Files\nodejs\npm.cmd""#;
        assert_eq!(
            action_text(&a),
            format!(
                "Action {id}: host npm eslint 1.0.0 → 1.1.0\n\
                 \x20 Status: prepared for approval: run `steward apply {id} --env host`\n\
                 \x20 Policy: Level 2: rule 1 (manager npm: Level 2) decides\n\
                 \x20 Where: host on pc, as the user steward runs as\n\
                 \x20 Component: eslint (npm:{NPM_CMD}:eslint)\n\
                 \x20 Manager: npm, with user rights; steward runs it after your yes\n\
                 \x20 Label: Update with caution (higher risk): published 30 days ago\n\
                 \x20 Command, in a Command Prompt on pc:\n\
                 \x20   {npm} install --global eslint@1.1.0\n\
                 \x20 Program: {NPM_CMD}\n\
                 \x20 Before: eslint is still at 1.0.0\n\
                 \x20 Contacts: the registry npm is configured for; steward does not read that \
                 configuration\n\
                 \x20 Runs code: runs code from this package and its dependencies while installing\n\
                 \x20 Verified by: npm ls -g --json --depth=0 shows eslint at 1.1.0, then a scan\n\
                 \x20 Rollback: reinstall 1.0.0\n\
                 \x20   {npm} install --global eslint@1.0.0\n\
                 \x20 Timeout: 10 minutes; steward then stops the command and records it as \
                 interrupted\n\
                 \x20 Audit history: steward records the approval, the start, and the result \
                 with exit code, duration and, on failure, the manager's first error line \
                 (`steward history`)\n",
                id = a.id
            )
        );
        // A covered action says so right after its policy.
        let covered = Action {
            authorization: Some(Authorized {
                id: "aaaaaaaaaaaa".into(),
                text: "host npm eslint; Safe to update".into(),
            }),
            ..a.clone()
        };
        let text = action_text(&covered);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[3],
            "  Authorized: aaaaaaaaaaaa (host npm eslint; Safe to update); `steward maintain` runs \
             it without asking for this action"
        );
        assert_eq!(
            text.replace(&format!("{}\n", lines[3]), ""),
            action_text(&a)
        );

        let history = [history_row(
            "a1",
            ActionState::Verified,
            &format!("npm:{NPM_CMD}:eslint"),
            ("1.0.0", "1.1.0"),
        )];
        let mut scanned = scans();
        scanned.get_mut(HOST).unwrap().components[0].version = Some("1.1.0".into());
        let r = &reinstalls(
            &history,
            &scanned,
            &Policy::default(),
            &windows(),
            |_, _| true,
        )[0];
        assert_eq!(
            reinstall_text(r),
            format!(
                "Reinstall {id}: host npm eslint 1.1.0 → 1.0.0 (reinstall)\n\
                 \x20 Status: recommended: the policy gives Level 1; run it yourself\n\
                 \x20 What: reinstall eslint 1.0.0, which verified action a1 replaced with 1.1.0\n\
                 \x20 Where: host on pc, as the user steward runs as\n\
                 \x20 Manager: npm, with user rights; steward does not run it as things stand \
                 (see its status)\n\
                 \x20 Command, in a Command Prompt on pc:\n\
                 \x20   {npm} install --global eslint@1.0.0\n\
                 \x20 Before: eslint is still at 1.1.0\n\
                 \x20 Contacts: the registry npm is configured for; steward does not read that \
                 configuration (as for any action)\n\
                 \x20 Runs code: runs code from this package and its dependencies while \
                 installing (as for any action)\n\
                 \x20 Verified by: npm ls -g --json --depth=0 shows eslint at 1.0.0, then a scan\n\
                 \x20 Timeout: 10 minutes; steward then stops the command and records it as \
                 interrupted\n\
                 \x20 Audit history: steward records the approval, the start, and the result \
                 with exit code, duration and, on failure, the manager's first error line \
                 (`steward history`)\n",
                id = r.id
            )
        );
    }
}
