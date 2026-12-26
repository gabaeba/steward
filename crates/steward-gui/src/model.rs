//! What the window shows, without GPUI: the data read from the store, the environment
//! selection, the overview answers, the attention list, inventory filtering and sorting,
//! the change groups, the updates and what a check is about, the actions, policies and action
//! history, what may start while something else runs, and the settings changes behind the
//! controls. Unit-tested.

pub mod files;
pub mod performance;
pub mod repositories;

use std::collections::{HashMap, VecDeque};
use std::path::Path;

use anyhow::{Context, Result};
use steward_app::actions::{self, Action, Group, Here, Plan, Reinstall, Status};
use steward_app::apply::{self, Applied, Prepared, Spec};
use steward_app::authorize::{self, Authorizations};
use steward_app::check::{CheckOptions, CheckReport};
use steward_app::policy::{self, Policy};
use steward_app::settings::{
    MAX_WAIT_DAYS, OpenOn, Settings, Stopped, UpdateSettings, WslScan, WslSettings,
};
use steward_app::update::{self, Asset, Kind, Latest, Report};
use steward_app::updates::{Confidence, Judged, Label, Updates, same_update};
use steward_app::{ScanOptions, ScanResult};
use steward_core::diff::{Changes, Direction, diff};
use steward_core::repo::Manager;
use steward_core::text::{format_day, format_utc};
use steward_core::{
    Capability, CapabilityStatus, Component, ComponentKind, DiskInfo, EnvKind, Environment,
    Finding, ScanReport, Severity,
};
use steward_discovery::wsl::Disposition;
use steward_store::{ActionEvent, ActionState, Store};

/// One environment as the store holds it.
pub struct EnvData {
    pub env: Environment,
    /// Scans kept.
    pub scan_count: i64,
    /// `None` when the environment has never been scanned (a WSL distro seen in the list).
    pub latest: Option<ScanReport>,
    /// False when the latest scan is from a steward before v5, whose updates cannot be judged.
    pub origins_known: bool,
    pub previous_ms: Option<i64>,
    /// Latest scan against the previous one; `None` with fewer than two scans.
    pub changes: Option<Changes>,
    /// Findings of the latest scan that need attention, and those marked as expected.
    pub open: Vec<Finding>,
    pub expected: Vec<Finding>,
    /// WSL virtual disk file size and space used inside.
    pub disk: Option<(u64, u64)>,
}

impl EnvData {
    pub fn failed(&self) -> Vec<&Capability> {
        self.latest.iter().flat_map(failed).collect()
    }

    fn components(&self) -> &[Component] {
        self.latest.as_ref().map_or(&[], |r| &r.components)
    }
}

fn failed(r: &ScanReport) -> impl Iterator<Item = &Capability> {
    r.capabilities
        .iter()
        .filter(|c| c.status == CapabilityStatus::Failed)
}

pub struct Data {
    pub envs: Vec<EnvData>,
    /// Database file plus its write-ahead log.
    pub db_bytes: u64,
    /// The updates of every environment the store can answer for ([`checkable`]), or why they
    /// could not be judged.
    pub updates: std::result::Result<Updates, String>,
    /// `policies.json` beside the settings file, or why it is invalid (naming the file).
    pub policy: std::result::Result<Policy, String>,
    /// `authorizations.json` beside the settings file, or why it is invalid (naming the file).
    /// The window only reads it.
    pub authorizations: std::result::Result<Authorizations, String>,
    /// The plan of the same environments ([`planned`]), or why steward refuses to plan.
    pub plan: std::result::Result<Plan, String>,
    /// For each action and reinstall prepared for approval, by id, what Approve and run would
    /// run, or why it cannot.
    pub prepared: HashMap<String, std::result::Result<Prepared, String>>,
    /// The action history, oldest row first.
    pub history: Vec<ActionEvent>,
    /// The newest row of each action left `approved` or `started`.
    pub unfinished: Vec<ActionEvent>,
}

impl Data {
    /// This window's action `id` ended: Approve and run is no longer offered for it, and its
    /// rows no longer count as open, until the next read of the store says otherwise.
    pub fn finished(&mut self, id: &str) {
        self.prepared.remove(id);
        self.unfinished.retain(|e| e.action_id != id);
    }
}

/// The plan at `now_ms` of the environments `selectors` names, from the settings, policy and
/// authorization files beside `config` as they are at that moment, for a steward running `here`:
/// the window makes both the plan it shows and the plan after Approve and run this way. Invalid
/// settings, policies or authorizations refuse it.
pub fn planned(
    store: &Store,
    config: &Path,
    selectors: &[String],
    here: &Here,
    now_ms: i64,
) -> Result<(Plan, Updates)> {
    let settings = Settings::load(config)?;
    let policy = Policy::load(&policy::path(config))?;
    let auths = Authorizations::load(&authorize::path(config))?;
    let opts = CheckOptions::from_settings(&settings, false);
    let u = steward_app::updates::updates(store, selectors, &opts, &settings.updates, now_ms)?;
    let plan = actions::plan(store, &u, &policy, &auths, here, now_ms)?;
    Ok((plan, u))
}

/// What Approve and run would run for each action and reinstall prepared for approval.
fn prepared_of(
    plan: &Plan,
    u: &Updates,
    now_ms: i64,
) -> HashMap<String, std::result::Result<Prepared, String>> {
    let prepared = Status::PreparedForApproval;
    let ids = plan
        .actions
        .iter()
        .filter(|a| a.status == prepared)
        .map(|a| &a.id);
    let ids = ids.chain(
        plan.reinstalls
            .iter()
            .filter(|r| r.status == prepared)
            .map(|r| &r.id),
    );
    ids.map(|id| {
        let p = apply::prepare(plan, u, id, now_ms).map_err(|e| format!("{e:#}"));
        (id.clone(), p)
    })
    .collect()
}

/// Reads everything the window shows. `None` when there is no database yet. `opts` and
/// `periods` come from the settings: the labels depend on them. `config` is the settings file,
/// beside which `policies.json` lives; `here`, where steward runs, decides what it can run.
pub fn load(
    db: &Path,
    config: &Path,
    here: &Here,
    opts: &CheckOptions,
    periods: &UpdateSettings,
    now_ms: i64,
) -> Result<Option<Data>> {
    if !db.exists() {
        return Ok(None);
    }
    let store = steward_app::open_existing(db)?;
    let mut envs = Vec::new();
    for s in store.environments()? {
        let mut scans = store.recent_scans(&s.environment, 2)?.into_iter();
        let latest = scans.next();
        let origins_known = latest.as_ref().is_some_and(|x| x.origins_known);
        let latest = latest.map(|x| x.report);
        let previous = scans.next().map(|x| x.report);
        let changes = latest
            .as_ref()
            .zip(previous.as_ref())
            .map(|(cur, prev)| diff(prev, cur));
        let (open, expected) = match &latest {
            Some(r) => steward_app::split_expected(&store, &s.environment, &r.findings)?,
            None => Default::default(),
        };
        envs.push(EnvData {
            disk: latest.as_ref().and_then(steward_app::wsl_disk),
            previous_ms: previous.map(|p| p.started_at_ms),
            env: s.environment,
            scan_count: s.scan_count,
            latest,
            origins_known,
            changes,
            open,
            expected,
        });
    }
    let selectors = checkable(&envs, &Selection::All).selectors;
    let updates = steward_app::updates::updates(&store, &selectors, opts, periods, now_ms)
        .map_err(|e| format!("{e:#}"));
    let policy = Policy::load(&policy::path(config)).map_err(|e| format!("{e:#}"));
    let authorizations =
        Authorizations::load(&authorize::path(config)).map_err(|e| format!("{e:#}"));
    let (plan, prepared) = match planned(&store, config, &selectors, here, now_ms) {
        Ok((plan, u)) => {
            let prepared = prepared_of(&plan, &u, now_ms);
            (Ok(plan), prepared)
        }
        Err(e) => (
            Err(format!("steward refuses to plan: {e:#}")),
            HashMap::new(),
        ),
    };
    let history = store.action_history()?;
    let unfinished = store.unfinished_actions()?;
    let db_bytes = ["", "-wal"]
        .iter()
        .filter_map(|suffix| {
            let mut p = db.as_os_str().to_owned();
            p.push(suffix);
            std::fs::metadata(p).ok()
        })
        .map(|m| m.len())
        .sum();
    Ok(Some(Data {
        envs,
        db_bytes,
        updates,
        policy,
        authorizations,
        plan,
        prepared,
        history,
        unfinished,
    }))
}

/// Marks or unmarks a finding of an environment's latest scan as expected.
pub fn set_expected(db: &Path, selector: &str, finding: &Finding, expected: bool) -> Result<()> {
    let store = steward_app::open_existing(db)?;
    let env = store
        .find_environment(selector)?
        .with_context(|| format!("unknown environment {selector}"))?;
    if expected {
        store.mark_expected(&env, finding)?;
    } else {
        store.unmark_expected(&env, &finding.id)?;
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Overview,
    Inventory,
    Changes,
    Health,
    Performance,
    Repositories,
    Files,
    Updates,
    Actions,
    Policies,
    /// The settings' landing page.
    Settings,
    /// One section of the settings.
    Section(Section),
}

impl Page {
    /// The groups of the sidebar; Settings stays at its bottom.
    pub const GROUPS: [(&'static str, &'static [Page]); 2] = [
        (
            "Workspace",
            &[
                Page::Overview,
                Page::Inventory,
                Page::Changes,
                Page::Health,
                Page::Performance,
                Page::Repositories,
                Page::Files,
            ],
        ),
        (
            "Maintenance",
            &[Page::Updates, Page::Actions, Page::Policies],
        ),
    ];

    /// Name in the sidebar and in accessible names.
    pub fn name(self) -> &'static str {
        match self {
            Page::Overview => "Overview",
            Page::Inventory => "Inventory",
            Page::Changes => "Changes",
            Page::Health => "Health",
            Page::Performance => "Performance",
            Page::Repositories => "Repositories",
            Page::Files => "Config files",
            Page::Updates => "Updates",
            Page::Actions => "Actions",
            Page::Policies => "Policies",
            Page::Settings | Page::Section(_) => "Settings",
        }
    }

    /// Heading of the page.
    pub fn title(self) -> &'static str {
        match self {
            Page::Overview => "Overview",
            Page::Inventory => "Software inventory",
            Page::Changes => "Changes",
            Page::Health => "System health",
            Page::Performance => "Performance history",
            Page::Repositories => "Repositories",
            Page::Files => "Configuration files",
            Page::Updates => "Updates",
            Page::Actions => "Maintenance actions",
            Page::Policies => "Maintenance policies",
            Page::Settings => "Settings",
            Page::Section(s) => s.title(),
        }
    }

    /// Read again on entering it: `policies.json`, `repositories.json` and `files.json` are edited by hand, and
    /// nothing polls.
    pub fn reloads(self) -> bool {
        matches!(
            self,
            Page::Actions | Page::Policies | Page::Performance | Page::Repositories | Page::Files
        )
    }
}

/// The sections of the settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    General,
    Appearance,
    Scanning,
    Online,
    Notifications,
    Rules,
    Privacy,
    About,
}

impl Section {
    /// As the landing page groups them.
    pub const GROUPS: [(&'static str, &'static [Section]); 3] = [
        ("Workspace", &[Section::General, Section::Appearance]),
        (
            "Scans and maintenance",
            &[
                Section::Scanning,
                Section::Online,
                Section::Notifications,
                Section::Rules,
            ],
        ),
        ("Application", &[Section::Privacy, Section::About]),
    ];

    pub fn title(self) -> &'static str {
        match self {
            Section::General => "General",
            Section::Appearance => "Appearance",
            Section::Scanning => "Scanning and environments",
            Section::Online => "Online checks",
            Section::Notifications => "Notifications",
            Section::Rules => "Maintenance policies",
            Section::Privacy => "Privacy and data",
            Section::About => "About and app updates",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Section::General => "Startup and default environment",
            Section::Appearance => "Themes, colors and typography",
            Section::Scanning => "Windows, Linux and scan history",
            Section::Online => "Sources and excluded packages",
            Section::Notifications => "Alerts after an online check",
            Section::Rules => "Waiting periods and approvals",
            Section::Privacy => "Storage, export and deletion",
            Section::About => "Version and updates to steward",
        }
    }
}

/// Whether entering `page` reads the store again: not while a deletion runs, which a reader
/// holding the database open could make fail.
pub fn reload_on_entry(page: Page, b: &Busy) -> bool {
    page.reloads() && !b.deleting
}

/// Which environments the views show: all of them or one, by selector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    All,
    Env(String),
}

impl Selection {
    pub fn includes(&self, env: &Environment) -> bool {
        match self {
            Selection::All => true,
            Selection::Env(s) => env.selector() == *s,
        }
    }

    pub fn pick<'a>(&self, envs: &'a [EnvData]) -> Vec<&'a EnvData> {
        envs.iter().filter(|e| self.includes(&e.env)).collect()
    }

    /// The selection when the window opens: the `open_on` setting, or all environments when
    /// the one it names is not known.
    pub fn initial(s: &Settings, envs: &[EnvData]) -> Self {
        let wanted = match s.open_on {
            OpenOn::All => None,
            OpenOn::Host => Some("host"),
            OpenOn::Last => s.last_environment.as_deref(),
        };
        Self::find(wanted, envs)
    }

    /// The same selection after a reload, or all environments when it is gone.
    pub fn keep(&self, envs: &[EnvData]) -> Self {
        match self {
            Selection::All => Selection::All,
            Selection::Env(s) => Self::find(Some(s), envs),
        }
    }

    fn find(selector: Option<&str>, envs: &[EnvData]) -> Self {
        selector
            .and_then(|s| {
                envs.iter()
                    .map(|e| e.env.selector())
                    .find(|x| x.eq_ignore_ascii_case(s))
            })
            .map_or(Selection::All, Selection::Env)
    }
}

/// Name of the host by its OS family. WSL distros go by their own name.
pub fn host_label(family: Option<&str>) -> &'static str {
    match family {
        Some("windows") => "Windows host",
        Some("macos") => "macOS host",
        Some("linux") => "Linux host",
        _ => "Host",
    }
}

/// Short name in lists: "Windows host" or the distro name.
pub fn env_name(e: &EnvData) -> String {
    match e.env.kind {
        EnvKind::Host => host_label(
            e.latest
                .as_ref()
                .and_then(|r| r.os.as_ref())
                .map(|o| o.family.as_str()),
        )
        .to_string(),
        EnvKind::Wsl => e.env.name.clone(),
    }
}

/// Name where host and distros mix: "Windows host" or "WSL · Ubuntu".
pub fn env_title(e: &EnvData) -> String {
    match e.env.kind {
        EnvKind::Host => env_name(e),
        EnvKind::Wsl => format!("WSL · {}", e.env.name),
    }
}

pub fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

pub fn ago(now_ms: i64, then_ms: i64) -> String {
    let s = (now_ms - then_ms).max(0) / 1000;
    match s {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", s / 60),
        3600..86_400 => format!("{} h ago", s / 3600),
        _ => format!("{} ago", plural((s / 86_400) as usize, "day", "days")),
    }
}

/// `2026-12-16 10:04 UTC`.
pub fn utc(ms: i64) -> String {
    let s = format_utc(ms);
    format!("{} UTC", s.get(..16).unwrap_or(&s).replace('T', " "))
}

pub fn gib(bytes: u64) -> String {
    let gib = bytes as f64 / (1u64 << 30) as f64;
    if gib < 1024. {
        format!("{gib:.1} GiB")
    } else {
        format!("{:.1} TiB", gib / 1024.)
    }
}

pub fn mib(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_000_000.0)
}

/// Sub-line of an environment in the sidebar.
pub fn env_subline(e: &EnvData, now_ms: i64) -> String {
    let mut parts = Vec::new();
    match e.env.kind {
        EnvKind::Host => {
            if let Some(os) = e.latest.as_ref().and_then(|r| r.os.as_ref()) {
                parts.push(os.display());
            }
        }
        EnvKind::Wsl => parts.extend(wsl_notes(&e.env)),
    }
    parts.push(match &e.latest {
        Some(r) => format!("scanned {}", ago(now_ms, r.started_at_ms)),
        None => "not scanned".into(),
    });
    parts.join(" · ")
}

fn wsl_notes(env: &Environment) -> Vec<String> {
    let a = &env.attributes;
    let mut notes = Vec::new();
    if let Some(st) = a.get("state") {
        notes.push(st.clone());
    }
    if let Some(v) = a.get("wsl_version") {
        notes.push(format!("WSL {v}"));
    }
    if a.get("default").is_some_and(|d| d == "true") {
        notes.push("default".into());
    }
    if is_docker(env) {
        notes.push("Docker Desktop".into());
    }
    notes
}

fn is_docker(env: &Environment) -> bool {
    env.attributes
        .get("docker_desktop")
        .is_some_and(|d| d == "true")
}

/// Sub-line of "All environments".
pub fn all_subline(envs: &[EnvData]) -> String {
    let scanned = envs.iter().filter(|e| e.latest.is_some()).count();
    let mut s = format!("{scanned} scanned");
    if scanned < envs.len() {
        s.push_str(&format!(" · {} not scanned", envs.len() - scanned));
    }
    s
}

pub const KINDS: [ComponentKind; 4] = [
    ComponentKind::Tool,
    ComponentKind::PackageManager,
    ComponentKind::App,
    ComponentKind::Package,
];

pub fn kind_label(k: ComponentKind) -> &'static str {
    match k {
        ComponentKind::Tool => "Tool",
        ComponentKind::PackageManager => "Package manager",
        ComponentKind::App => "App",
        ComponentKind::Package => "Package",
    }
}

/// "17 tools, 2 package managers, 114 apps".
pub fn inventory_line(r: &ScanReport) -> String {
    let parts: Vec<String> = KINDS
        .iter()
        .map(|k| (*k, r.components.iter().filter(|c| c.kind == *k).count()))
        .filter(|(_, n)| *n > 0)
        .map(|(k, n)| {
            let (one, many) = match k {
                ComponentKind::Tool => ("tool", "tools"),
                ComponentKind::PackageManager => ("package manager", "package managers"),
                ComponentKind::App => ("app", "apps"),
                ComponentKind::Package => ("package", "packages"),
            };
            plural(n, one, many)
        })
        .collect();
    if parts.is_empty() {
        "No components found".into()
    } else {
        parts.join(", ")
    }
}

/// What one environment's dialog says about it.
pub struct Card {
    pub kind: &'static str,
    pub os: String,
    pub state: String,
    pub inventory: String,
    pub capabilities: String,
    pub disk: Option<String>,
}

pub fn card(e: &EnvData, now_ms: i64) -> Card {
    let kind = match e.env.kind {
        EnvKind::Host => "Host",
        EnvKind::Wsl => "WSL distribution",
    };
    let mut state = match e.env.kind {
        EnvKind::Host => Vec::new(),
        EnvKind::Wsl => wsl_notes(&e.env),
    };
    let Some(r) = &e.latest else {
        state.push("never scanned".into());
        return Card {
            kind,
            os: "Not scanned yet".into(),
            state: state.join(" · "),
            inventory: "No inventory: scan it to see what is installed".into(),
            capabilities: String::new(),
            disk: None,
        };
    };
    state.push(format!(
        "scanned {} in {:.1} s, {} kept",
        ago(now_ms, r.started_at_ms),
        r.duration_ms as f64 / 1000.0,
        plural(e.scan_count.max(0) as usize, "scan", "scans")
    ));
    let mut os =
        r.os.as_ref()
            .map_or_else(|| "OS unknown".into(), |o| o.display());
    if let Some(arch) = r.os.as_ref().and_then(|o| o.arch.as_ref()) {
        os.push_str(&format!(" · {arch}"));
    }
    let available = r
        .capabilities
        .iter()
        .filter(|c| c.status == CapabilityStatus::Available)
        .count();
    let failed: Vec<&str> = failed(r).map(|c| c.id.as_str()).collect();
    let mut capabilities = format!(
        "{available} of {} available",
        plural(r.capabilities.len(), "capability", "capabilities")
    );
    if !failed.is_empty() {
        capabilities.push_str(&format!("; failed: {}", failed.join(", ")));
    }
    Card {
        kind,
        os,
        state: state.join(" · "),
        inventory: inventory_line(r),
        capabilities,
        disk: e.disk.map(|(vhdx, used)| {
            format!("Virtual disk file {}, {} used inside", gib(vhdx), gib(used))
        }),
    }
}

/// One question of the overview with its short answer and one line of evidence.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub question: &'static str,
    pub answer: String,
    pub evidence: String,
    /// Where the evidence is, when a page shows it.
    pub page: Option<Page>,
}

fn answer(question: &'static str, answer: &str, evidence: &str, page: Option<Page>) -> Answer {
    Answer {
        question,
        answer: answer.into(),
        evidence: evidence.into(),
        page,
    }
}

const LOW_DISK: &str = "disk.low_free_space";

/// The brief's questions, answered from the latest scans of `envs` and their updates.
pub fn overview(envs: &[&EnvData], updates: Option<&Updates>) -> Vec<Answer> {
    let scanned = envs.iter().filter(|e| e.latest.is_some()).count();
    let open: usize = envs.iter().map(|e| e.open.len()).sum();
    let failed: usize = envs.iter().map(|e| e.failed().len()).sum();
    let warnings: Vec<(&EnvData, &Finding)> = envs
        .iter()
        .flat_map(|e| e.open.iter().map(move |f| (*e, f)))
        .filter(|(_, f)| f.severity == Severity::Warning)
        .collect();
    let items = updates.map(|u| of_envs(u, envs)).unwrap_or_default();
    let checked = checked(&items);
    let groups = |labels: &[Label]| groups_labelled(&items, labels);
    let affected: Vec<String> = envs
        .iter()
        .filter(|e| !e.open.is_empty() || !e.failed().is_empty())
        .map(|e| env_title(e))
        .collect();
    let not_scanned: Vec<String> = envs
        .iter()
        .filter(|e| e.latest.is_none())
        .map(|e| env_title(e))
        .collect();

    let mut out = Vec::new();
    if scanned == 0 {
        out.push(answer(
            "Is my machine healthy?",
            "Not scanned yet",
            "Press Scan now to look at this machine",
            None,
        ));
    } else if !warnings.is_empty() {
        let rest = open - warnings.len() + failed;
        let mut evidence = plural(warnings.len(), "warning", "warnings");
        if rest > 0 {
            evidence.push_str(&format!(
                " and {}",
                plural(
                    rest,
                    "other finding or failed capability",
                    "other findings or failed capabilities"
                )
            ));
        }
        out.push(answer(
            "Is my machine healthy?",
            "No",
            &evidence,
            Some(Page::Health),
        ));
    } else if open + failed > 0 {
        let parts: Vec<String> = [
            (open, "finding", "findings"),
            (failed, "failed capability", "failed capabilities"),
        ]
        .into_iter()
        .filter(|(n, _, _)| *n > 0)
        .map(|(n, one, many)| plural(n, one, many))
        .collect();
        out.push(answer(
            "Is my machine healthy?",
            "Mostly",
            &format!("{}; nothing at warning level", parts.join(" and ")),
            Some(Page::Health),
        ));
    } else {
        out.push(answer(
            "Is my machine healthy?",
            "Yes",
            "No open findings, and every capability ran in the latest scan",
            Some(Page::Health),
        ));
    }

    let security = groups(&[Label::SecurityUpdateRecommended]).len();
    let warning = warnings
        .first()
        .map(|(e, f)| format!("{} ({})", f.summary, env_title(e)));
    out.push(match (security, warning) {
        (0, Some(w)) => answer("Is anything urgent?", "Yes", &w, Some(Page::Health)),
        (0, None) => answer(
            "Is anything urgent?",
            "No",
            if checked {
                "Nothing at warning level, and no security update recommended"
            } else {
                "Nothing at warning level. Security updates: not checked online yet"
            },
            Some(Page::Health),
        ),
        (n, w) => {
            let mut evidence = plural(
                n,
                "security update recommended",
                "security updates recommended",
            );
            if let Some(w) = w {
                evidence.push_str(&format!("; also {w}"));
            }
            answer("Is anything urgent?", "Yes", &evidence, Some(Page::Updates))
        }
    });

    let low_disk = envs
        .iter()
        .find_map(|e| e.open.iter().find(|f| f.id == LOW_DISK).map(|f| (*e, f)));
    out.push(match low_disk {
        Some((e, f)) => answer(
            "Is anything consuming unnecessary resources?",
            "Low disk space",
            &format!("{} ({})", f.summary, env_title(e)),
            Some(Page::Health),
        ),
        None => answer(
            "Is anything consuming unnecessary resources?",
            "Nothing found",
            "Free disk space was checked in the latest scan; running processes are not inspected",
            Some(Page::Health),
        ),
    });

    let unscanned = if not_scanned.is_empty() {
        String::new()
    } else {
        format!("Not scanned: {}", not_scanned.join(", "))
    };
    out.push(if scanned == 0 {
        answer(
            "Which machine or environment is affected?",
            "Unknown",
            "Nothing has been scanned",
            None,
        )
    } else if affected.is_empty() {
        answer(
            "Which machine or environment is affected?",
            "None",
            if unscanned.is_empty() {
                "Every scanned environment is clear"
            } else {
                &unscanned
            },
            None,
        )
    } else {
        answer(
            "Which machine or environment is affected?",
            &affected.join(", "),
            if unscanned.is_empty() {
                "Details under Health"
            } else {
                &unscanned
            },
            Some(Page::Health),
        )
    });

    const NOT_CHECKED: &str = "Not checked online yet: press Check online on Updates";
    let safe = groups(&[Label::SafeToUpdate]);
    let low = safe.iter().filter(|(i, _)| low_confidence(i)).count();
    out.push(if !checked {
        answer(
            "Updates worth installing?",
            "Not checked",
            NOT_CHECKED,
            Some(Page::Updates),
        )
    } else if safe.is_empty() {
        answer(
            "Updates worth installing?",
            "None",
            "No update is labelled Safe to update",
            Some(Page::Updates),
        )
    } else {
        answer(
            "Updates worth installing?",
            &format!("{} safe to update", safe.len()),
            &format!("{low} of {} with low confidence", safe.len()),
            Some(Page::Updates),
        )
    });
    let skip = groups(&[Label::SkipThisRelease]).len();
    let wait = groups(&[Label::WaitForFurtherValidation]).len();
    out.push(if !checked {
        answer(
            "Updates to avoid for now?",
            "Not checked",
            NOT_CHECKED,
            Some(Page::Updates),
        )
    } else if skip + wait == 0 {
        answer(
            "Updates to avoid for now?",
            "None",
            "No update is labelled Skip this release or Wait for further validation",
            Some(Page::Updates),
        )
    } else {
        answer(
            "Updates to avoid for now?",
            &format!("{} to avoid for now", skip + wait),
            &format!(
                "{}: {skip}; {}: {wait}",
                Label::SkipThisRelease.text(),
                Label::WaitForFurtherValidation.text()
            ),
            Some(Page::Updates),
        )
    });
    out
}

/// "Actions awaiting approval?": the actions and reinstalls prepared for approval in `envs`,
/// per environment, then `notes` ([`action_notes`]). Opens Actions.
pub fn awaiting(
    plan: &std::result::Result<Plan, String>,
    prepared: &HashMap<String, std::result::Result<Prepared, String>>,
    notes: &[String],
    envs: &[&EnvData],
) -> Answer {
    const QUESTION: &str = "Actions awaiting approval?";
    let plan = match plan {
        Ok(p) => p,
        Err(e) => return answer(QUESTION, "Not planned", e, Some(Page::Actions)),
    };
    let prepared_status = Status::PreparedForApproval;
    let per_env: Vec<(String, usize)> = envs
        .iter()
        .map(|e| {
            let sel = e.env.selector();
            let actions = plan.actions.iter().filter(|a| a.status == prepared_status);
            let n = actions.filter(|a| a.environment == sel).count()
                + plan
                    .reinstalls
                    .iter()
                    .filter(|r| r.status == prepared_status && r.environment == sel)
                    .count();
            (env_title(e), n)
        })
        .filter(|(_, n)| *n > 0)
        .collect();
    let total: usize = per_env.iter().map(|(_, n)| n).sum();
    // Of those, the ones `prepare` refused, such as on answers older than 24 hours.
    let selected = |env: &str| envs.iter().any(|e| e.env.selector() == env);
    let ids = plan
        .actions
        .iter()
        .filter(|a| a.status == prepared_status && selected(&a.environment))
        .map(|a| &a.id)
        .chain(
            plan.reinstalls
                .iter()
                .filter(|r| r.status == prepared_status && selected(&r.environment))
                .map(|r| &r.id),
        );
    let blocked = ids
        .filter(|id| matches!(prepared.get(*id), Some(Err(_))))
        .count();
    // Of those, the ones a standing authorization covers.
    let covered = plan
        .actions
        .iter()
        .filter(|a| a.authorization.is_some() && a.status == prepared_status)
        .filter(|a| selected(&a.environment))
        .count();
    let mut evidence = if total == 0 {
        "Nothing is prepared for approval".to_string()
    } else {
        let parts: Vec<String> = per_env.iter().map(|(e, n)| format!("{e}: {n}")).collect();
        parts.join("; ")
    };
    if blocked > 0 {
        evidence.push_str(&format!(". {blocked} cannot run now; see Actions"));
    }
    if covered > 0 {
        evidence.push_str(&format!(
            ". Covered by an authorization: {covered}; `steward maintain` in a terminal runs \
             those after one yes for the list"
        ));
    }
    for n in notes {
        evidence.push_str(&format!(". {n}"));
    }
    let text = if total == 0 {
        "None".to_string()
    } else {
        plural(total, "action", "actions")
    };
    answer(QUESTION, &text, &evidence, Some(Page::Actions))
}

/// Actions in `envs` whose state the history leaves in doubt: open ones (newest row `approved`
/// or `started`), named only while this window runs no action of its own, and interrupted ones
/// whose environment was not scanned since.
pub fn action_notes(
    history: &[ActionEvent],
    unfinished: &[ActionEvent],
    acting: bool,
    envs: &[&EnvData],
) -> Vec<String> {
    let selected = |env: &str| {
        envs.iter()
            .find(|e| e.env.selector().eq_ignore_ascii_case(env))
    };
    let what = |e: &ActionEvent, d: &EnvData| {
        format!(
            "{} ({} {} → {}, {})",
            e.action_id,
            e.package,
            e.installed,
            e.target,
            env_title(d)
        )
    };
    let mut notes = Vec::new();
    if !acting {
        for e in unfinished {
            if let Some(d) = selected(&e.environment) {
                notes.push(format!(
                    "{}: open: running in another steward, or left by one that stopped",
                    what(e, d)
                ));
            }
        }
    }
    let mut newest: Vec<&ActionEvent> = Vec::new();
    for e in history {
        newest.retain(|n| n.action_id != e.action_id);
        newest.push(e);
    }
    for e in newest
        .into_iter()
        .filter(|e| e.state == ActionState::Interrupted)
    {
        let Some(d) = selected(&e.environment) else {
            continue;
        };
        let scanned = d.latest.as_ref().map(|r| r.started_at_ms);
        if scanned.is_none_or(|ms| e.at_ms > ms) {
            notes.push(format!(
                "{}: interrupted; its state is unknown until the next scan",
                what(e, d)
            ));
        }
    }
    notes
}

/// One finding or failed capability that needs attention.
#[derive(Debug, Clone, PartialEq)]
pub struct Attention {
    pub label: &'static str,
    /// The finding in words, or the capability that could not run.
    pub text: String,
    pub env: String,
    /// What it is about, in a few words: the first item, or why the capability failed.
    pub about: String,
    pub selector: String,
    /// Which environment and finding or capability it is, for opening it.
    pub env_id: String,
    pub id: String,
}

pub fn severity_label(s: Severity) -> &'static str {
    match s {
        Severity::Warning => "Warning",
        Severity::Notice => "Notice",
        Severity::Info => "Info",
    }
}

/// Open findings and failed capabilities, warnings first.
pub fn attention(envs: &[&EnvData]) -> Vec<Attention> {
    let mut out: Vec<(u8, Attention)> = Vec::new();
    for e in envs {
        for f in &e.open {
            let rank = match f.severity {
                Severity::Warning => 0,
                Severity::Notice => 2,
                Severity::Info => 3,
            };
            out.push((
                rank,
                Attention {
                    label: severity_label(f.severity),
                    text: finding_words(f, e).title,
                    env: env_title(e),
                    about: finding_about(f),
                    selector: e.env.selector(),
                    env_id: e.env.id.clone(),
                    id: f.id.clone(),
                },
            ));
        }
        for c in e.failed() {
            out.push((
                1,
                Attention {
                    label: "Failed",
                    text: format!("{} could not run", c.id),
                    env: env_title(e),
                    about: c.detail.clone().unwrap_or_default(),
                    selector: e.env.selector(),
                    env_id: e.env.id.clone(),
                    id: c.id.clone(),
                },
            ));
        }
    }
    out.sort_by_key(|(rank, _)| *rank);
    out.into_iter().map(|(_, a)| a).collect()
}

/// A finding in words for people; its own summary, id and items are shown with it.
#[derive(Debug, Clone, PartialEq)]
pub struct FindingWords {
    pub title: String,
    pub meaning: String,
    pub advice: &'static str,
}

pub fn finding_words(f: &Finding, e: &EnvData) -> FindingWords {
    const MARK: &str = "Mark it as expected if this is how you want it. It shows again when its \
                        items change.";
    let n = f.items.len();
    let windows = e
        .latest
        .as_ref()
        .and_then(|r| r.os.as_ref())
        .is_some_and(|o| o.family == "windows");
    let words = |title: String, meaning: &str, advice| FindingWords {
        title,
        meaning: meaning.into(),
        advice,
    };
    match f.id.as_str() {
        "path.missing_entries" => {
            let path = if windows { "Windows PATH" } else { "PATH" };
            let missing = f.items.iter().all(|i| i.ends_with("(missing)"));
            let title = match (missing, n) {
                (true, 1) => format!("Missing folder in {path}"),
                (true, _) => format!("{n} missing folders in {path}"),
                (false, _) => format!(
                    "{} in {path} missing or unexpanded",
                    plural(n, "entry", "entries")
                ),
            };
            words(
                title,
                if n == 1 {
                    "The system looks for commands in this folder, but it could not be used \
                     during the scan."
                } else {
                    "The system looks for commands in these folders, but they could not be used \
                     during the scan."
                },
                "If you removed the tools on purpose, mark this as expected. The notice returns \
                 when the list changes.",
            )
        }
        LOW_DISK => words(
            match f.items.first().and_then(|i| i.split_once(": ")) {
                Some((mount, _)) if n == 1 => format!("Low disk space on {mount}"),
                _ => format!("Low disk space on {}", plural(n, "volume", "volumes")),
            },
            "Less than 10% and less than 100 GiB is free. Updates and scans need room to work.",
            MARK,
        ),
        "tools.multiple_installations" => words(
            match f.items.first().and_then(|i| i.split_once(": ")) {
                Some((name, _)) if n == 1 => format!("{name} is installed more than once"),
                _ => format!("{} installed more than once", plural(n, "tool", "tools")),
            },
            "Which copy runs depends on the order of the search path.",
            MARK,
        ),
        "wsl.config" => words(
            "WSL settings to look at".into(),
            &format!("{}.", f.summary),
            MARK,
        ),
        _ => words(f.summary.clone(), "", MARK),
    }
}

/// The first item of a finding in a few words, and how many more there are.
fn finding_about(f: &Finding) -> String {
    let Some(first) = f.items.first() else {
        return String::new();
    };
    let mut s = if f.id == "path.missing_entries" {
        let dir = first.rsplit_once(" (").map_or(first.as_str(), |(d, _)| d);
        // The end of a path names it: `.dotnet\tools`.
        let cut = dir
            .rmatch_indices(['\\', '/'])
            .nth(1)
            .map_or(0, |(i, _)| i + 1);
        dir[cut..].to_string()
    } else {
        capped(first, 90).0
    };
    if f.items.len() > 1 {
        s.push_str(&format!(" and {} more", f.items.len() - 1));
    }
    s
}

/// After how many days a scan is called old next to its result.
const OLD_SCAN_DAYS: i64 = 7;

/// The line under the Overview's heading: what the latest scans found, and what is missing from
/// them. "No local warnings" only when every environment was scanned and every check ran.
pub fn health_summary(envs: &[&EnvData], now_ms: i64) -> String {
    let scans: Vec<i64> = envs
        .iter()
        .filter_map(|e| e.latest.as_ref())
        .map(|r| r.started_at_ms)
        .collect();
    let Some(oldest) = scans.iter().min() else {
        return "Not scanned yet".into();
    };
    let of = |s: Severity| {
        envs.iter()
            .flat_map(|e| &e.open)
            .filter(|f| f.severity == s)
            .count()
    };
    let (warnings, notices, infos) = (
        of(Severity::Warning),
        of(Severity::Notice),
        of(Severity::Info),
    );
    let failed: usize = envs.iter().map(|e| e.failed().len()).sum();
    let unscanned = envs.len() - scans.len();
    let mut parts: Vec<String> = [
        (warnings, "warning", "warnings"),
        (failed, "check failed", "checks failed"),
        (notices, "notice", "notices"),
        (infos, "note", "notes"),
    ]
    .into_iter()
    .filter(|(n, _, _)| *n > 0)
    .map(|(n, one, many)| plural(n, one, many))
    .collect();
    if warnings + failed + unscanned == 0 {
        parts.push("No local warnings".into());
    }
    if unscanned > 0 {
        parts.push(format!(
            "{} not scanned",
            plural(unscanned, "environment", "environments")
        ));
    }
    if now_ms - oldest > OLD_SCAN_DAYS * 86_400_000 {
        parts.push(format!("Oldest scan {}", ago(now_ms, *oldest)));
    }
    parts.join(" · ")
}

/// One environment in a list.
#[derive(Debug, Clone, PartialEq)]
pub struct EnvRow {
    pub selector: String,
    /// The host of Windows, whose row shows the Windows mark.
    pub windows: bool,
    pub name: String,
    /// `Host · 26H2` or `WSL 2 · Running`.
    pub about: String,
    /// Share of the system disk in use, 0 to 100, with its words; `None` when it was not
    /// measured.
    pub disk: Option<(u8, String)>,
    /// `None` when never scanned.
    pub items: Option<usize>,
    pub when: String,
    /// Checks that failed in the latest scan.
    pub failed: usize,
}

pub fn env_row(e: &EnvData, now_ms: i64) -> EnvRow {
    let os = e.latest.as_ref().and_then(|r| r.os.as_ref());
    let host = e.env.kind == EnvKind::Host;
    let name = match os {
        Some(o) if host => o.name.clone(),
        _ => env_name(e),
    };
    let about = if host {
        let version = os.and_then(|o| o.version.clone());
        [Some("Host".to_string()), version]
            .into_iter()
            .flatten()
            .collect()
    } else {
        // The WSL version first: it says what kind of environment this is.
        let mut notes = wsl_notes(&e.env);
        notes.sort_by_key(|n| !n.starts_with("WSL"));
        if !notes.iter().any(|n| n.starts_with("WSL")) {
            notes.insert(0, "WSL".into());
        }
        notes
    };
    let disks = e.latest.as_ref().map_or(&[][..], |r| &r.resources.disks);
    let disk = disks
        .iter()
        .find(|d| d.mount.eq_ignore_ascii_case("c:\\") || d.mount == "/")
        .or_else(|| disks.iter().max_by_key(|d| d.total_bytes))
        .and_then(|d| {
            let (share, _) = disk_use(d)?;
            Some((share, format!("{share}% disk used")))
        });
    EnvRow {
        selector: e.env.selector(),
        windows: host && os.is_some_and(|o| o.family == "windows"),
        name,
        about: about.join(" · "),
        disk,
        items: e.latest.as_ref().map(|r| r.components.len()),
        when: e
            .latest
            .as_ref()
            .map_or("Never scanned".into(), |r| ago(now_ms, r.started_at_ms)),
        failed: e.failed().len(),
    }
}

/// Share of a volume in use, 0 to 100, and the bytes; `None` for one without a size.
fn disk_use(d: &DiskInfo) -> Option<(u8, u64)> {
    let used = d
        .used_bytes
        .unwrap_or_else(|| d.total_bytes.saturating_sub(d.available_bytes));
    let share = (used as f64 * 100. / d.total_bytes as f64).clamp(0., 100.);
    (d.total_bytes > 0).then_some((share.round() as u8, used))
}

/// Every volume of the latest scan: name, share in use and `1.1 TiB of 1.8 TiB used`.
pub fn disk_lines(e: &EnvData) -> Vec<(String, u8, String)> {
    let disks = e.latest.as_ref().map_or(&[][..], |r| &r.resources.disks);
    disks
        .iter()
        .filter_map(|d| {
            let (share, used) = disk_use(d)?;
            let kind = if d.removable { ", removable" } else { "" };
            Some((
                format!("{} ({}{kind})", d.mount, d.fs),
                share,
                format!("{share}%: {} of {} used", gib(used), gib(d.total_bytes)),
            ))
        })
        .collect()
}

/// Everything known about one component, as (what, value, whether it is a path or an id).
pub fn component_facts(e: &EnvData, c: &Component) -> Vec<(&'static str, String, bool)> {
    let mut out = vec![
        ("Version", version_text(c), true),
        ("Kind", kind_label(c.kind).to_string(), false),
        ("Environment", env_title(e), false),
    ];
    let more = [
        ("Location", c.location.clone(), true),
        ("Resolves to", c.canonical.clone(), true),
        ("Found via", Some(found_via(c)), false),
        ("Publisher", c.publisher.clone(), false),
        ("Ecosystem", c.ecosystem.clone(), false),
        ("Package", c.package_id.clone(), true),
        ("Package version", c.package_version.clone(), true),
        ("Key", Some(c.key.clone()), true),
    ];
    out.extend(
        more.into_iter()
            .filter_map(|(what, v, mono)| Some((what, v?, mono))),
    );
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Column {
    Name,
    Version,
    Kind,
    Environment,
    Location,
    FoundVia,
}

impl Column {
    pub const ALL: [Column; 6] = [
        Column::Name,
        Column::Version,
        Column::Kind,
        Column::Environment,
        Column::Location,
        Column::FoundVia,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Column::Name => "Name",
            Column::Version => "Version",
            Column::Kind => "Kind",
            Column::Environment => "Environment",
            Column::Location => "Location",
            Column::FoundVia => "Found via",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sort {
    pub column: Column,
    pub ascending: bool,
}

impl Default for Sort {
    fn default() -> Self {
        Self {
            column: Column::Name,
            ascending: true,
        }
    }
}

impl Sort {
    /// Clicking a header: the same column flips direction, another one sorts ascending.
    pub fn click(self, column: Column) -> Self {
        Self {
            column,
            ascending: self.column != column || !self.ascending,
        }
    }
}

/// `1.2.3 → 1.2.4 (origin, index 2026-12-16)`, leaving out what is unknown.
pub fn version_text(c: &Component) -> String {
    let mut s = c.version.clone().unwrap_or_else(|| "?".into());
    if let Some(cand) = &c.candidate {
        s.push_str(&format!(" → {}", cand.version));
        let mut about: Vec<String> = cand.origin.iter().cloned().collect();
        if let Some(ms) = cand.as_of_ms {
            let date = format_utc(ms);
            about.push(format!(
                "index {}",
                date.split('T').next().unwrap_or_default()
            ));
        }
        if !about.is_empty() {
            s.push_str(&format!(" ({})", about.join(", ")));
        }
    }
    s
}

/// The source capability, plus the install hint, which is only inferred from the path.
pub fn found_via(c: &Component) -> String {
    match &c.install_hint {
        Some(h) => format!("{} · {h} (inferred)", c.source),
        None => c.source.clone(),
    }
}

pub fn cell(e: &EnvData, c: &Component, col: Column) -> String {
    match col {
        Column::Name => c.name.clone(),
        Column::Version => version_text(c),
        Column::Kind => kind_label(c.kind).into(),
        Column::Environment => env_title(e),
        Column::Location => c.location.clone().unwrap_or_default(),
        Column::FoundVia => found_via(c),
    }
}

/// Case-insensitive match on name, key or location, as `steward inventory --search`.
/// `needle` must be lowercase; empty matches everything.
fn matches(c: &Component, needle: &str) -> bool {
    needle.is_empty()
        || [Some(&c.name), Some(&c.key), c.location.as_ref()]
            .into_iter()
            .flatten()
            .any(|s| s.to_lowercase().contains(needle))
}

/// Rows of the inventory as (environment index, component index), filtered and sorted.
pub fn inventory_rows(
    envs: &[EnvData],
    sel: &Selection,
    kind: Option<ComponentKind>,
    query: &str,
    sort: Sort,
) -> Vec<(usize, usize)> {
    let needle = query.trim().to_lowercase();
    let mut rows: Vec<(usize, usize)> = envs
        .iter()
        .enumerate()
        .filter(|(_, e)| sel.includes(&e.env))
        .flat_map(|(i, e)| {
            e.components()
                .iter()
                .enumerate()
                .filter(|(_, c)| kind.is_none_or(|k| c.kind == k) && matches(c, &needle))
                .map(move |(j, _)| (i, j))
        })
        .collect();
    // ponytail: plain lowercase string order, so version "10.0" sorts before "9.0"; compare
    // per version scheme if people sort by version often.
    let key = |&(i, j): &(usize, usize)| {
        let (e, c) = (&envs[i], &envs[i].components()[j]);
        (
            cell(e, c, sort.column).to_lowercase(),
            c.name.to_lowercase(),
            i,
        )
    };
    if sort.ascending {
        rows.sort_by_cached_key(key);
    } else {
        rows.sort_by_cached_key(|r| std::cmp::Reverse(key(r)));
    }
    rows
}

/// Component counts of the selection matching `query`: all, then per kind.
pub fn kind_counts(envs: &[EnvData], sel: &Selection, query: &str) -> (usize, [usize; 4]) {
    let needle = query.trim().to_lowercase();
    let mut counts = [0; 4];
    for c in sel
        .pick(envs)
        .into_iter()
        .flat_map(|e| e.components())
        .filter(|c| matches(c, &needle))
    {
        if let Some(i) = KINDS.iter().position(|k| *k == c.kind) {
            counts[i] += 1;
        }
    }
    (counts.iter().sum(), counts)
}

/// One change: what happened to what, with the versions it went between.
#[derive(Debug, Clone, PartialEq)]
pub struct ChangeLine {
    /// "Upgrade", "Added", "Not compared", …
    pub label: &'static str,
    pub name: String,
    /// Which source shows it, or why it was not compared.
    pub about: String,
    pub from: Option<String>,
    pub to: Option<String>,
    /// The component of the latest scan it is about; `None` for one that is gone.
    pub key: Option<String>,
    pub kind: Option<ComponentKind>,
}

impl ChangeLine {
    fn note(label: &'static str, name: &str, about: &str) -> Self {
        Self {
            label,
            name: name.into(),
            about: about.into(),
            from: None,
            to: None,
            key: None,
            kind: None,
        }
    }
}

/// Changes of one environment, latest scan against the previous one.
#[derive(Debug, Clone, PartialEq)]
pub struct ChangeGroup {
    pub env_id: String,
    pub selector: String,
    pub env: String,
    pub when: String,
    pub lines: Vec<ChangeLine>,
    /// Lines left out beyond [`MAX_CHANGE_LINES`].
    pub more: usize,
}

/// ponytail: lines per environment the Changes page renders; a virtualized list if a full
/// distro upgrade needs them all on screen.
pub const MAX_CHANGE_LINES: usize = 300;

pub fn change_groups(envs: &[&EnvData]) -> Vec<ChangeGroup> {
    envs.iter()
        .map(|e| {
            let env = env_title(e);
            let (Some(r), Some(c), Some(prev)) = (&e.latest, &e.changes, e.previous_ms) else {
                let when = if e.latest.is_some() {
                    "Only one scan so far; scan again to see changes."
                } else {
                    "Not scanned yet."
                };
                return ChangeGroup {
                    env_id: e.env.id.clone(),
                    selector: e.env.selector(),
                    env,
                    when: when.into(),
                    lines: Vec::new(),
                    more: 0,
                };
            };
            let mut lines = Vec::new();
            let version = |v: &Option<String>| Some(v.clone().unwrap_or_else(|| "?".into()));
            if let Some(os) = &c.os {
                lines.push(ChangeLine {
                    from: Some(os.from.clone()),
                    to: Some(os.to.clone()),
                    ..ChangeLine::note("OS", "Operating system", "os")
                });
            }
            lines.extend(c.added.iter().map(|x| ChangeLine {
                to: version(&x.version),
                key: Some(x.key.clone()),
                kind: Some(x.kind),
                ..ChangeLine::note("Added", &x.name, &x.source)
            }));
            lines.extend(c.removed.iter().map(|x| ChangeLine {
                from: version(&x.version),
                kind: Some(x.kind),
                ..ChangeLine::note("Removed", &x.name, &x.source)
            }));
            lines.extend(c.changed.iter().map(|x| {
                let label = match x.direction {
                    Direction::Upgrade => "Upgrade",
                    Direction::Downgrade => "Downgrade",
                    Direction::Equivalent => "Equivalent",
                    Direction::Unknown => "Changed",
                };
                ChangeLine {
                    from: version(&x.from),
                    to: version(&x.to),
                    key: Some(x.key.clone()),
                    kind: Some(x.kind),
                    ..ChangeLine::note(label, &x.name, &x.source)
                }
            }));
            if c.is_empty() {
                lines.push(ChangeLine::note(
                    "No changes",
                    "No changes",
                    "Nothing was added, removed or changed",
                ));
            }
            lines.extend(
                c.not_compared
                    .iter()
                    .map(|n| ChangeLine::note("Not compared", &n.source, &n.reason)),
            );
            let more = lines.len().saturating_sub(MAX_CHANGE_LINES);
            lines.truncate(MAX_CHANGE_LINES);
            ChangeGroup {
                env_id: e.env.id.clone(),
                selector: e.env.selector(),
                env,
                when: format!(
                    "Scan of {} compared with {}",
                    utc(r.started_at_ms),
                    utc(prev)
                ),
                lines,
                more,
            }
        })
        .collect()
}

/// Count of a change set for the sidebar: OS, added, removed and version changes.
pub fn change_count(c: &Changes) -> usize {
    usize::from(c.os.is_some()) + c.added.len() + c.removed.len() + c.changed.len()
}

/// Whether a distro's scan toggle is on under the settings.
pub fn distro_on(wsl: &WslSettings, name: &str, docker: bool) -> bool {
    match wsl.scan {
        WslScan::None => false,
        WslScan::AllRunning => !docker,
        WslScan::Selected => wsl.distros.iter().any(|d| d.eq_ignore_ascii_case(name)),
    }
}

/// Whether a scan with these settings covers the environment: the host always, a distro when it
/// is chosen and, as last seen, runs or may be started.
pub fn scanned_next(s: &Settings, e: &EnvData) -> bool {
    let stopped = e
        .env
        .attributes
        .get("state")
        .is_some_and(|st| st.eq_ignore_ascii_case("stopped"));
    e.env.kind == EnvKind::Host
        || (distro_on(&s.wsl, &e.env.name, is_docker(&e.env))
            && (!stopped || s.wsl.stopped == Stopped::Ask))
}

/// Turns a distro's scan toggle on or off. `known` lists every known distro with whether it
/// is Docker Desktop's. "All running" becomes an explicit list of the non-Docker distros
/// first; an empty list means no WSL scan.
pub fn set_distro(wsl: &mut WslSettings, known: &[(String, bool)], name: &str, on: bool) {
    match wsl.scan {
        WslScan::AllRunning => {
            wsl.distros = known
                .iter()
                .filter(|(_, docker)| !docker)
                .map(|(n, _)| n.clone())
                .collect();
        }
        WslScan::None => wsl.distros.clear(),
        WslScan::Selected => {}
    }
    wsl.distros.retain(|d| !d.eq_ignore_ascii_case(name));
    if on {
        wsl.distros.push(name.to_string());
    }
    wsl.scan = if wsl.distros.is_empty() {
        WslScan::None
    } else {
        WslScan::Selected
    };
}

/// Known distros as (name, is Docker Desktop's).
pub fn known_distros(envs: &[EnvData]) -> Vec<(String, bool)> {
    envs.iter()
        .filter(|e| e.env.kind == EnvKind::Wsl)
        .map(|e| (e.env.name.clone(), is_docker(&e.env)))
        .collect()
}

/// Selected distros the store last saw stopped, when the settings ask before starting one.
pub fn stopped_to_ask(s: &Settings, envs: &[EnvData]) -> Vec<String> {
    if s.wsl.stopped != Stopped::Ask || s.wsl.scan != WslScan::Selected {
        return Vec::new();
    }
    envs.iter()
        .filter(|e| {
            e.env.kind == EnvKind::Wsl
                && e.env
                    .attributes
                    .get("state")
                    .is_some_and(|st| st.eq_ignore_ascii_case("stopped"))
                && s.wsl
                    .distros
                    .iter()
                    .any(|d| d.eq_ignore_ascii_case(&e.env.name))
        })
        .map(|e| e.env.name.clone())
        .collect()
}

/// Applies the answers to "Start <distro>?": declined distros are not scanned, and only the
/// distros the user said yes to may be started (a distro that stopped since the last scan
/// and was not asked about stays stopped and is skipped).
pub fn apply_answers(opts: &mut ScanOptions, started: &[String], declined: &[String]) {
    opts.wsl
        .retain(|d| !declined.iter().any(|x| x.eq_ignore_ascii_case(d)));
    opts.allow_start = started.to_vec();
}

/// The short line shown after a scan.
pub fn scan_summary(r: &ScanResult) -> String {
    let parts: Vec<String> = r
        .outcomes
        .iter()
        .map(|o| {
            let what = match &o.changes {
                None => "first scan".to_string(),
                Some(c) if c.is_empty() => "no changes".to_string(),
                Some(c) => plural(change_count(c), "change", "changes"),
            };
            format!("{}: {what}", o.report.environment.selector())
        })
        .collect();
    let mut s = format!(
        "Scanned {} in {:.1} s ({})",
        plural(r.outcomes.len(), "environment", "environments"),
        r.total_ms as f64 / 1000.0,
        parts.join("; ")
    );
    let skipped: Vec<String> = r
        .plan
        .iter()
        .filter_map(|(name, d)| {
            let why = match d {
                Disposition::SkippedStopped => "stopped",
                Disposition::SkippedBusy => "busy",
                Disposition::NotFound => "not found",
                Disposition::ListUnavailable => "WSL list unavailable",
                Disposition::Scan | Disposition::NotSelected => return None,
            };
            Some(format!("{name} ({why})"))
        })
        .collect();
    if !skipped.is_empty() {
        s.push_str(&format!(". Not scanned: {}", skipped.join(", ")));
    }
    s
}

/// The environments of a selection that a check, and the Updates page, can use, and the others.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Checkable {
    pub selectors: Vec<String>,
    /// (selector, name) of each, in the same order.
    pub names: Vec<(String, String)>,
    /// Names of environments never scanned.
    pub never_scanned: Vec<String>,
    /// Names of environments whose latest scan is from a steward before v5.
    pub old_scans: Vec<String>,
}

/// Decided before M7 (ADR-023): the selected environment, or with "All environments" every one whose latest
/// scan the store can answer for. Never scanned distros and scans from before v5, which did not
/// tell private packages from public ones, are left out.
pub fn checkable(envs: &[EnvData], sel: &Selection) -> Checkable {
    let mut out = Checkable::default();
    for e in sel.pick(envs) {
        let name = env_title(e);
        match (&e.latest, e.origins_known) {
            (None, _) => out.never_scanned.push(name),
            (Some(_), false) => out.old_scans.push(name),
            (Some(_), true) => {
                out.selectors.push(e.env.selector());
                out.names.push((e.env.selector(), name));
            }
        }
    }
    out
}

/// The judged components of `envs`.
pub fn of_envs<'a>(u: &'a Updates, envs: &[&EnvData]) -> Vec<&'a Judged> {
    let selectors: Vec<String> = envs.iter().map(|e| e.env.selector()).collect();
    u.items
        .iter()
        .filter(|i| selectors.contains(&i.report.environment))
        .collect()
}

/// Groups of installs (`same_update`) with one of `labels`.
fn groups_labelled<'a>(items: &[&'a Judged], labels: &[Label]) -> Vec<(&'a Judged, usize)> {
    let with: Vec<&Judged> = items
        .iter()
        .filter(|i| i.verdict.label.is_some_and(|l| labels.contains(&l)))
        .copied()
        .collect();
    same_update(&with)
}

/// Part of the label rests on a community report alone, or is missing: it must not look as
/// certain as the others.
pub fn low_confidence(j: &Judged) -> bool {
    j.verdict.dimensions.confidence == Confidence::Low
}

/// Decided before M7 (ADR-023): security updates, manual migrations and installed release lines past their
/// end of support need attention.
fn needs_attention(j: &Judged) -> bool {
    matches!(
        j.verdict.label,
        Some(Label::SecurityUpdateRecommended | Label::ManualMigrationRequired)
    ) || j.out_of_support().is_some()
}

/// [`attention_summary`] for the environments of the last check (`names`), from the current
/// data, so a new scan or a settings change shows at once.
pub fn attention_now(u: &Updates, names: &[(String, String)]) -> Option<String> {
    let items: Vec<&Judged> = u
        .items
        .iter()
        .filter(|i| names.iter().any(|(s, _)| *s == i.report.environment))
        .collect();
    attention_summary(&items, names)
}

/// Whether any of `items` was judged from an online answer: otherwise they were never checked
/// online, or not in the last 7 days.
pub fn checked(items: &[&Judged]) -> bool {
    items.iter().any(|i| i.answered_ms.is_some())
}

/// The environments of `envs` that have something to ask online about and no answer: what is
/// said about the others is not about them.
pub fn never_answered(u: &Updates, envs: &[&EnvData]) -> Vec<String> {
    envs.iter()
        .filter(|e| {
            let items = of_envs(u, &[*e]);
            !items.is_empty() && !checked(&items)
        })
        .map(|e| env_title(e))
        .collect()
}

/// Installs whose release line has ended (`Judged::out_of_support`), grouped as `same_update`
/// does, as `steward updates` lists them.
pub fn ended_lines<'a>(items: &[&'a Judged]) -> Vec<UpdateRow<'a>> {
    let ended: Vec<&Judged> = items
        .iter()
        .copied()
        .filter(|i| i.out_of_support().is_some())
        .collect();
    same_update(&ended)
        .into_iter()
        .map(|(item, installs)| UpdateRow {
            item,
            installs,
            low: low_confidence(item),
        })
        .collect()
}

/// Accessible name of an ended release line: `Ended line runtime nodejs 20.10.0 in wsl:Ubuntu`.
pub fn ended_control_name(j: &Judged) -> String {
    format!("Ended line {} in {}", update_name(j), j.report.environment)
}

/// What needs attention after a check, in one line: update groups (`same_update`, so a source
/// package installed as five binary packages counts once) and the environments they are in, in
/// the order of `names` ((selector, name) pairs). `None` when nothing needs attention.
pub fn attention_summary(items: &[&Judged], names: &[(String, String)]) -> Option<String> {
    let what = attention_counts(items)?;
    let needing = |sel: &String| {
        let mut of = items.iter().filter(|i| i.report.environment == *sel);
        of.any(|i| needs_attention(i))
    };
    let envs: Vec<&str> = names
        .iter()
        .filter(|(sel, _)| needing(sel))
        .map(|(_, name)| name.as_str())
        .collect();
    Some(format!("{what}: {}", envs.join(", ")))
}

/// How many update groups need attention, by why, or `None`.
pub fn attention_counts(items: &[&Judged]) -> Option<String> {
    let needing: Vec<&Judged> = items
        .iter()
        .copied()
        .filter(|i| needs_attention(i))
        .collect();
    let groups = same_update(&needing);
    let count = |f: fn(&Judged) -> bool| groups.iter().filter(|(i, _)| f(i)).count();
    let parts: Vec<String> = [
        (
            count(|i| i.verdict.label == Some(Label::SecurityUpdateRecommended)),
            "security update recommended",
            "security updates recommended",
        ),
        (
            count(|i| i.verdict.label == Some(Label::ManualMigrationRequired)),
            "manual migration required",
            "manual migrations required",
        ),
        (
            count(|i| i.out_of_support().is_some()),
            "release line past its end of support",
            "release lines past their end of support",
        ),
    ]
    .into_iter()
    .filter(|(n, _, _)| *n > 0)
    .map(|(n, one, many)| plural(n, one, many))
    .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// The text of the system notification after a check, if one is shown: only with the setting on
/// and something that needs attention.
pub fn notification(enabled: bool, summary: Option<&str>) -> Option<&str> {
    summary.filter(|_| enabled)
}

/// Whether a link from a source may become a control that opens a browser: a GitHub page over
/// HTTPS and nothing else. Anything else shows as plain text.
pub fn openable(url: &str) -> bool {
    url.starts_with("https://github.com/")
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// One update group on the Updates page.
pub struct UpdateRow<'a> {
    pub item: &'a Judged,
    pub installs: usize,
    pub low: bool,
}

/// The labelled update groups of `items`, in `Label::ALL` order; labels without one are left out.
pub fn label_groups<'a>(items: &[&'a Judged]) -> Vec<(Label, Vec<UpdateRow<'a>>)> {
    Label::ALL
        .into_iter()
        .filter_map(|l| {
            let rows: Vec<UpdateRow> = groups_labelled(items, &[l])
                .into_iter()
                .map(|(item, installs)| UpdateRow {
                    item,
                    installs,
                    low: low_confidence(item),
                })
                .collect();
            (!rows.is_empty()).then_some((l, rows))
        })
        .collect()
}

/// How many of the labelled updates can be acted on: not those that have to wait or could not be judged.
pub fn actionable(items: &[&Judged]) -> usize {
    let waits = |l: &Label| {
        matches!(
            l,
            Label::WaitForFurtherValidation | Label::InsufficientInformation
        )
    };
    let groups = label_groups(items);
    let groups = groups.iter().filter(|(l, _)| !waits(l));
    groups.map(|(_, rows)| rows.len()).sum()
}

/// `deb vim 2:9.1.2141-1ubuntu4.9`, as the CLI heads it, or the operating system's name.
pub fn update_name(j: &Judged) -> String {
    let r = &j.report;
    if j.is_os() {
        r.name.clone()
    } else {
        format!("{} {} {}", r.ecosystem, r.package, r.installed)
    }
}

/// `deb vim 2:9.1.2141-1ubuntu4.9 → 2:9.1.2141-1ubuntu4.12 (5 packages)`.
pub fn update_title(j: &Judged, installs: usize) -> String {
    let mut s = update_name(j);
    if let Some(v) = &j.verdict.version {
        s.push_str(&format!(" → {v}"));
    }
    if installs > 1 {
        s.push_str(&format!(" ({installs} {})", places_word(j)));
    }
    s
}

/// What several of one update are.
pub fn places_word(j: &Judged) -> &'static str {
    match &j.report.dependency {
        Some(_) => "projects",
        None if j.report.ecosystem == "deb" => "packages",
        None => "installs",
    }
}

/// Accessible name of an update group: `Update deb vim 2:9.1.2141-1ubuntu4.9 in wsl:Ubuntu-26.04`, or for a
/// repository's package `Update npm vue 3.5.1 in shop, docs`: two projects can have the same package with two
/// answers.
pub fn update_control_name(j: &Judged) -> String {
    let place = match &j.report.dependency {
        Some(d) => {
            let mut place = d.repository.clone();
            if d.project != "." {
                place.push_str(&format!(", {}", d.project));
            }
            // One folder can have the lock files of several managers of one registry. The first is npm, or uv.
            let named = [
                Manager::Pnpm,
                Manager::Yarn,
                Manager::YarnClassic,
                Manager::Poetry,
                Manager::Python,
            ];
            if let Some(m) = d.manager.filter(|m| named.contains(m)) {
                place.push_str(&format!(" ({})", m.as_str()));
            }
            place
        }
        None => j.report.environment.clone(),
    };
    format!("Update {} in {place}", update_name(j))
}

/// When the newest answer behind `items` was retrieved, of `u`. The stored ones can also be about the
/// packages of repositories, or too old to be used.
pub fn last_answer_ms(items: &[&Judged], u: &Updates) -> Option<i64> {
    let cited = items.iter().flat_map(|i| &i.report.evidence);
    let cited = cited.filter_map(|c| u.evidence.get(&c.id));
    cited.map(|e| e.retrieved_at_ms).max()
}

/// `text` up to `max` characters, with "…" and `true` when it was cut.
pub fn capped(text: &str, max: usize) -> (String, bool) {
    match text.char_indices().nth(max) {
        Some((i, _)) => (format!("{}…", &text[..i]), true),
        None => (text.to_string(), false),
    }
}

/// The short line shown after a check, as `steward check` ends.
pub fn check_summary(r: &CheckReport) -> String {
    let mut s = format!("Checked online in {:.1} s", r.duration_ms as f64 / 1000.0);
    let usage: Vec<String> = r
        .usage
        .iter()
        .map(|u| {
            let mut t = format!(
                "{}: {}, {} unchanged (304)",
                u.host,
                plural(u.requests as usize, "request", "requests"),
                u.not_modified
            );
            if let Some(why) = &u.stopped {
                t.push_str(&format!(", stopped: {why}"));
            }
            t
        })
        .collect();
    if usage.is_empty() {
        s.push_str(". No request was sent");
    } else {
        s.push_str(&format!(". {}", usage.join("; ")));
    }
    if r.stopped {
        s.push_str(". The check was stopped: what it did not ask is insufficient information");
    }
    if r.advisories_unread > 0 {
        s.push_str(&format!(
            ". {} left for the next check",
            plural(
                r.advisories_unread,
                "advisory record is",
                "advisory records are"
            )
        ));
    }
    if r.notes_unread > 0 {
        s.push_str(&format!(
            ". Release notes from {} can be asked for by the next check",
            plural(
                r.notes_unread,
                "more GitHub repository",
                "more GitHub repositories"
            )
        ));
    }
    if let Some(Latest::Newer(feed)) = &r.steward {
        s.push_str(&format!(
            ". steward {} is available: see Settings, About and app updates",
            feed.version
        ));
    }
    s.push('.');
    s
}

/// The Updates card's first line: the running version and how this copy was installed, or why
/// it cannot update itself.
pub fn running_copy(kind: &std::result::Result<Kind, String>) -> String {
    match kind {
        Ok(kind) => format!("steward {}, {}", update::INSTALLED, kind.title()),
        Err(why) => format!("steward {}: {why}", update::INSTALLED),
    }
}

/// What Check for updates found, for the Updates card.
#[derive(Debug, PartialEq)]
pub struct UpdateResult {
    pub summary: String,
    pub failed: bool,
    /// The newer release's notes, plain text.
    pub notes: String,
    /// The Install control's name, and what pressing it does, when this copy can update itself.
    pub install: Option<(String, &'static str)>,
    /// The `.deb` notice, or why this copy cannot install the newer release.
    pub note: Option<String>,
}

pub fn update_result(r: &Report) -> UpdateResult {
    let (summary, notes) = match &r.latest {
        Latest::NoInformation => (
            "The latest release publishes no update information yet.".to_string(),
            "",
        ),
        Latest::UpToDate { .. } => ("Up to date: this is the latest release.".into(), ""),
        Latest::NothingNewer { version } => (
            format!("The latest release, {version}, is not newer: nothing to update."),
            "",
        ),
        Latest::Newer(feed) => {
            let published = feed.published_ms.map_or(String::new(), |ms| {
                format!(", published {}", format_day(ms))
            });
            (
                format!("steward {} is available{published}.", feed.version),
                feed.notes.as_str(),
            )
        }
        Latest::Failed { why } => (
            format!("steward's latest release could not be read: {why}"),
            "",
        ),
    };
    let note = match (&r.latest, &r.asset, &r.unavailable) {
        (_, Some(Asset::Notice { name, url, command }), _) => Some(format!(
            "apt manages this copy: download {name} from {url} and install it with `{command}`."
        )),
        (Latest::Newer(_), _, Some(why)) => Some(format!("This copy cannot update itself: {why}.")),
        _ => None,
    };
    UpdateResult {
        summary,
        failed: matches!(r.latest, Latest::Failed { .. }),
        notes: notes.to_string(),
        install: r
            .installable()
            .map(|(feed, kind)| (install_name(&feed.version), install_effect(kind))),
        note,
    }
}

/// The Install control's accessible name and label.
pub fn install_name(version: &str) -> String {
    format!("Install steward {version}")
}

/// What Install does for a copy of `kind`.
pub fn install_effect(kind: Kind) -> &'static str {
    match kind {
        Kind::Nsis => {
            "Downloads the setup and checks its signature. The setup then closes this window, \
             replaces steward and opens the window again."
        }
        Kind::Msi => {
            "Downloads the package and checks its signature. Windows Installer then asks for \
             administrator rights, closes this window and replaces steward; open steward again \
             when it is done."
        }
        Kind::AppImage | Kind::App | Kind::Archive => {
            "Downloads the release file and checks its signature, then replaces steward's files, \
             opens the new window and closes this one."
        }
        Kind::Deb => "apt installs this copy.",
    }
}

/// What runs or is open in the window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Busy {
    pub scanning: bool,
    /// An online check is being listed, is listed, or runs.
    pub check_open: bool,
    pub deleting: bool,
    /// steward's own update installs.
    pub updating: bool,
    /// An approved action runs.
    pub acting: bool,
    /// Registered repositories or files are read.
    pub reading: bool,
}

/// What the user can start, or closing the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Scan,
    /// Check online, and Send this list.
    Check,
    Delete,
    Install,
    /// Approve and run.
    Action,
    /// Read, for a registered repository; Compare and Take a snapshot, for registered files.
    Read,
    Close,
}

/// Why `op` cannot start now, or `None`. While an action runs nothing else starts and the
/// window stays open; an action starts only when nothing else runs or is open. The same holds for reading
/// repositories and files, except that the window can close: what was read of one is stored in one step.
pub fn refused(op: Op, b: &Busy) -> Option<&'static str> {
    use Op::*;
    Some(match op {
        Scan if b.acting => "Wait for the action to finish before scanning.",
        Scan if b.scanning => "A scan is already running.",
        Scan if b.check_open => {
            "Wait for the online check to finish, or close its list, before scanning."
        }
        Scan if b.deleting => "Wait for the deletion to finish before scanning.",
        Scan if b.updating => "Wait for the update to finish before scanning.",
        Scan if b.reading => "Wait until reading is finished before scanning.",
        Check if b.acting => "Wait for the action to finish before checking online.",
        Check if b.scanning => "Wait for the scan to finish before checking online.",
        Check if b.deleting => "Wait for the deletion to finish before checking online.",
        Check if b.updating => "Wait for the update to finish before checking online.",
        Check if b.reading => "Wait until reading is finished before checking online.",
        Delete if b.acting => "Wait for the action to finish before deleting data.",
        Delete if b.scanning => "Wait for the scan to finish before deleting data.",
        Delete if b.check_open => {
            "Wait for the online check to finish, or close its list, before deleting data."
        }
        Delete if b.deleting => "The deletion is already running.",
        Delete if b.updating => "Wait for the update to finish before deleting data.",
        Delete if b.reading => "Wait until reading is finished before deleting data.",
        Install if b.acting => "Wait for the action to finish before installing.",
        Install if b.scanning => "Wait for the scan to finish before installing.",
        Install if b.check_open => {
            "Wait for the online check to finish, or close its list, before installing."
        }
        Install if b.deleting => "Wait for the deletion to finish before installing.",
        Install if b.reading => "Wait until reading is finished before installing.",
        Action if b.acting => "An action is running; steward runs one at a time.",
        Action if b.scanning => "Wait for the scan to finish before running an action.",
        Action if b.check_open => {
            "Wait for the online check to finish, or close its list, before running an action."
        }
        Action if b.deleting => "Wait for the deletion to finish before running an action.",
        Action if b.updating => "Wait for the update to finish before running an action.",
        Action if b.reading => "Wait until reading is finished before running an action.",
        Read if b.acting => "Wait for the action to finish before reading.",
        Read if b.scanning => "Wait for the scan to finish before reading.",
        Read if b.check_open => {
            "Wait for the online check to finish, or close its list, before reading."
        }
        Read if b.deleting => "Wait for the deletion to finish before reading.",
        Read if b.updating => "Wait for the update to finish before reading.",
        Read if b.reading => "Something is already being read.",
        Close if b.updating => {
            "Wait for the update to finish: closing steward now could leave it half replaced."
        }
        Close if b.acting => {
            "Wait for the action to finish: closing steward now would leave it open in the \
             history until the next action."
        }
        _ => return None,
    })
}

/// Why the window cannot close now. `started`: when the action's command started, and its
/// manager's timeout; once it started, the text also says when the timeout ends it.
pub fn close_refused(b: &Busy, started: Option<(i64, u64)>) -> Option<String> {
    let why = refused(Op::Close, b)?;
    Some(match started.filter(|_| b.acting && !b.updating) {
        Some((ms, secs)) => format!("{why} {}", cancel_text(Some(ms), secs)),
        None => why.to_string(),
    })
}

/// What Cancel does: before the command starts, it will not start; once it started (`started_ms`),
/// nothing stops it but its timeout.
pub fn cancel_text(started_ms: Option<i64>, timeout_secs: u64) -> String {
    match started_ms {
        None => "Cancelling: the command has not started and will not.".into(),
        Some(ms) => format!(
            "The command cannot be stopped now; its timeout ends it by {} at the latest.",
            utc(apply::ends_by_ms(ms, timeout_secs))
        ),
    }
}

/// Why Approve and run cannot run an action now: it is not prepared any more, its disclosure is
/// not the one open (`open`), its preparation failed (answers older than 24 hours, an unknown
/// id), or something else runs or is open.
pub fn approve_refused(
    prepared: Option<&std::result::Result<Prepared, String>>,
    open: bool,
    b: &Busy,
) -> Option<String> {
    match prepared {
        None => Some("It is no longer prepared for approval.".into()),
        Some(_) if !open => Some("Open its disclosure with Review first.".into()),
        Some(Err(why)) => Some(format!("steward will not run it now: {why}")),
        Some(Ok(_)) => refused(Op::Action, b).map(str::to_string),
    }
}

/// How the action history records a yes given with Approve and run.
pub const APPROVED_HERE: &str = "approved in the window";

/// Output lines kept on screen while an action runs; older ones scroll away, and none is stored.
pub const MAX_OUTPUT_LINES: usize = 200;

/// Appends one cleaned output line, keeping the last [`MAX_OUTPUT_LINES`].
pub fn push_line(lines: &mut VecDeque<String>, line: String) {
    if lines.len() >= MAX_OUTPUT_LINES {
        lines.pop_front();
    }
    lines.push_back(line);
}

pub fn capitalized(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
}

/// The result panel after Approve and run, as `steward apply` ends: how the action ended, the
/// scan after it or why there was none, and the reinstall a verified action offers. An `Err`
/// says what stopped it: before the command's start nothing ran; after it the error says the
/// command may have run.
pub fn applied_lines(spec: &Spec, result: &std::result::Result<Applied, String>) -> Vec<String> {
    let a = match result {
        Ok(a) => a,
        Err(why) => return vec![format!("Not completed: {why}")],
    };
    let o = &a.outcome;
    let took = o.duration_ms.map_or(String::new(), |ms| {
        format!(" after {:.1} s", ms as f64 / 1000.0)
    });
    let mut lines = vec![match o.state {
        ActionState::Verified => format!(
            "Verified{took}: {} shows {} at {}.",
            spec.manager.listing(),
            spec.package,
            spec.target
        ),
        state => format!(
            "{}{took}: {}",
            capitalized(state.as_str()),
            o.detail.as_deref().unwrap_or_default()
        ),
    }];
    let env = &spec.environment;
    lines.push(match &a.scan {
        Some(Ok(s)) => match &s.changes {
            Some(c) if c.is_empty() => format!("{env}: scanned again, no changes."),
            Some(c) => format!(
                "{env}: scanned again, {}.",
                plural(change_count(c), "change", "changes")
            ),
            None => format!("{env}: scanned for the first time, nothing to compare."),
        },
        Some(Err(e)) => format!("{env}: {e}"),
        None => format!("{env}: not scanned, since the command did not start."),
    });
    match &a.reinstall {
        Ok(Some(r)) => lines.push(match r.status {
            Status::PreparedForApproval => format!(
                "To go back to {}: reinstall {} under Actions, with its own approval.",
                r.target, r.id
            ),
            s => format!("Reinstall {}: {}: {}", r.id, s.text(), r.why),
        }),
        Ok(None) => {}
        Err(why) => lines.push(format!(
            "No reinstall is offered: steward could not plan again: {why}"
        )),
    }
    lines
}

/// One row of the Actions page.
#[derive(Debug, Clone, PartialEq)]
pub struct ActionRow {
    pub id: String,
    pub heading: String,
    pub environment: String,
    pub manager: &'static str,
    pub package: String,
    pub installed: String,
    pub target: String,
    /// The label in words for an action, the status for a reinstall.
    pub label: String,
    /// The command to run, or why there is none.
    pub line: String,
    /// `Policy: <outcome>: <why>`; `None` for a refused action and a reinstall.
    pub policy: Option<String>,
    /// `Authorized: <id> (<text>)` for an action a standing authorization covers.
    pub authorization: Option<String>,
    /// Prepared for approval: its panel offers Approve and run.
    pub prepared: bool,
}

/// The plan's actions in the environments `selectors` names, grouped as `steward plan` lists
/// them, then the reinstalls; empty groups left out.
pub fn action_groups(plan: &Plan, selectors: &[String]) -> Vec<(&'static str, Vec<ActionRow>)> {
    let picked = |env: &str| selectors.iter().any(|s| s == env);
    let mut out: Vec<(&'static str, Vec<ActionRow>)> = Status::ALL
        .into_iter()
        .map(|status| {
            let rows = plan
                .actions
                .iter()
                .filter(|a| a.status == status && picked(&a.environment))
                .map(|a| ActionRow {
                    id: a.id.clone(),
                    heading: actions::action_heading(a),
                    environment: a.environment.clone(),
                    manager: a.manager.id(),
                    package: a.package.clone(),
                    installed: a.installed.clone(),
                    target: a.target.clone(),
                    label: actions::label_words(a),
                    line: match (&a.command, status) {
                        (Some(c), Status::PreparedForApproval | Status::Recommended) => {
                            c.line.clone()
                        }
                        _ => a.why.clone(),
                    },
                    policy: a
                        .policy
                        .as_ref()
                        .map(|d| format!("Policy: {}: {}", d.outcome.text(), d.why)),
                    authorization: a
                        .authorization
                        .as_ref()
                        .map(|x| format!("Authorized: {} ({})", x.id, x.text)),
                    prepared: status == Status::PreparedForApproval,
                })
                .collect();
            let heading = match status {
                Status::PreparedForApproval => "Prepared for approval",
                Status::Recommended => "Recommended: run it yourself",
                Status::Blocked => "Blocked by a policy",
                Status::Refused => "Refused",
            };
            (heading, rows)
        })
        .collect();
    let reinstalls = plan
        .reinstalls
        .iter()
        .filter(|r| picked(&r.environment))
        .map(|r| ActionRow {
            id: r.id.clone(),
            heading: actions::reinstall_heading(r),
            environment: r.environment.clone(),
            manager: r.manager.id(),
            package: r.package.clone(),
            installed: r.installed.clone(),
            target: r.target.clone(),
            label: capitalized(r.status.text()),
            // Prepared: its command, as for an action; otherwise why it is not.
            line: if r.status == Status::PreparedForApproval {
                r.command.line.clone()
            } else {
                r.why.clone()
            },
            policy: None,
            authorization: None,
            prepared: r.status == Status::PreparedForApproval,
        })
        .collect();
    out.push(("Reinstalls of what verified actions replaced", reinstalls));
    out.retain(|(_, rows)| !rows.is_empty());
    out
}

/// How the window says to run what is prepared for approval, where `steward plan` names
/// `steward apply`.
pub const APPROVE_HINT: &str = "press Approve and run below once you have read this";

/// Everything about the action or reinstall `id`, as `steward plan <id>` prints it, except that
/// one prepared for approval says to press Approve and run instead of naming `steward apply`.
pub fn disclosure(plan: &Plan, id: &str) -> Option<String> {
    let hint = |status: Status, why: &str| match status {
        Status::PreparedForApproval => APPROVE_HINT.to_string(),
        _ => why.to_string(),
    };
    match plan.actions.iter().find(|a| a.id == id) {
        Some(a) => Some(actions::action_text(&Action {
            why: hint(a.status, &a.why),
            ..a.clone()
        })),
        None => plan.reinstalls.iter().find(|r| r.id == id).map(|r| {
            actions::reinstall_text(&Reinstall {
                why: hint(r.status, &r.why),
                ..r.clone()
            })
        }),
    }
}

/// A disclosure's text taken apart for a dialog: nothing is added or left out, only its line
/// breaks and indents go.
#[derive(Debug, Clone, PartialEq)]
pub struct Fact {
    /// The line itself.
    pub text: String,
    /// The lines under it, further in: a command, or the names sent to a host, joined where the
    /// text was only wrapped.
    pub under: Vec<String>,
}

/// The lines of a disclosure without an indent ([`Fact::under`] empty), and those with one, each
/// with what is under it. A wrapped list is one line again; `wrapped` says that lines four
/// spaces in are such a list, not commands of their own.
pub fn facts(text: &str, wrapped: bool) -> Vec<(bool, Fact)> {
    let mut out: Vec<(bool, Fact)> = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let indent = line.len() - line.trim_start().len();
        let words = line.trim().to_string();
        let Some((_, last)) = out.last_mut().filter(|_| indent > 2) else {
            out.push((
                indent == 0,
                Fact {
                    text: words,
                    under: Vec::new(),
                },
            ));
            continue;
        };
        match last.under.last_mut() {
            // Three spaces start a list of their own.
            Some(list) if wrapped && indent > 3 => {
                list.push(' ');
                list.push_str(&words);
            }
            _ => last.under.push(words),
        }
    }
    out
}

/// The text of an online check's list taken apart for its dialog: each paragraph, with the lines that belong
/// under it. A paragraph the text wrapped is one again.
pub fn list_parts(text: &str) -> Vec<(Option<String>, Vec<Fact>)> {
    let mut out: Vec<(Option<String>, Vec<Fact>)> = Vec::new();
    for (heads, f) in facts(text, true) {
        match out.last_mut() {
            Some((Some(head), under))
                if heads && under.is_empty() && !head.ends_with(['.', ':']) =>
            {
                head.push(' ');
                head.push_str(&f.text);
            }
            _ if heads => out.push((Some(f.text), Vec::new())),
            Some((_, under)) => under.push(f),
            None => out.push((None, vec![f])),
        }
    }
    out
}

/// What the plan counts without listing, in `sel`: not proposed, no action, observe only.
pub fn plan_counts(plan: &Plan, sel: &Selection) -> Vec<String> {
    let mine = |name: &&String| match sel {
        Selection::All => true,
        Selection::Env(s) => name.starts_with(&format!("{s} ")),
    };
    let count = |title: &str, groups: &[Group]| {
        let parts: Vec<(String, usize)> = groups
            .iter()
            .map(|g| (g.reason.clone(), g.names.iter().filter(mine).count()))
            .filter(|(_, n)| *n > 0)
            .collect();
        let n: usize = parts.iter().map(|(_, n)| n).sum();
        let parts: Vec<String> = parts.iter().map(|(r, n)| format!("{r}: {n}")).collect();
        (n > 0).then(|| format!("{title}: {n} ({})", parts.join("; ")))
    };
    let mut out: Vec<String> = [
        count("Not proposed", &plan.not_proposed),
        count("No action", &plan.no_action),
    ]
    .into_iter()
    .flatten()
    .collect();
    if plan.observe_only > 0 {
        let all = match sel {
            Selection::All => "",
            Selection::Env(_) => " in all environments",
        };
        out.push(format!(
            "Observe only (Level 0){all}: {}",
            plan.observe_only
        ));
    }
    out
}

/// Which runs the history section shows: all, or those whose newest row has one state, or the
/// open ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryFilter {
    All,
    Verified,
    Failed,
    Interrupted,
    Refused,
    Cancelled,
    /// Newest row `approved` or `started`.
    Open,
}

impl HistoryFilter {
    pub const ALL: [Self; 7] = [
        Self::All,
        Self::Verified,
        Self::Failed,
        Self::Interrupted,
        Self::Refused,
        Self::Cancelled,
        Self::Open,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Verified => "Verified",
            Self::Failed => "Failed",
            Self::Interrupted => "Interrupted",
            Self::Refused => "Refused",
            Self::Cancelled => "Cancelled",
            Self::Open => "Open",
        }
    }

    fn matches(self, newest: ActionState) -> bool {
        use ActionState as S;
        match self {
            Self::All => true,
            Self::Verified => newest == S::Verified,
            Self::Failed => newest == S::Failed,
            Self::Interrupted => newest == S::Interrupted,
            Self::Refused => newest == S::Refused,
            Self::Cancelled => newest == S::Cancelled,
            Self::Open => matches!(newest, S::Approved | S::Started),
        }
    }
}

/// One run of an action: an approval and the rows after it.
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryLine {
    pub action_id: String,
    pub environment: String,
    /// `npm semver 7.6.2 → 7.6.3`.
    pub title: String,
    /// Its states in order, with when.
    pub states: Vec<(ActionState, i64)>,
    pub exit_code: Option<i32>,
    pub duration_ms: Option<i64>,
    /// The newest detail: the failure line, why it was refused or cancelled, or how it was
    /// approved.
    pub detail: Option<String>,
}

impl HistoryLine {
    /// `approved 2026-12-18 10:04 UTC, started …, verified …; exit 0; 3.2 s; detail`.
    pub fn text(&self) -> String {
        let states: Vec<String> = self
            .states
            .iter()
            .map(|(s, ms)| format!("{} {}", s.as_str(), utc(*ms)))
            .collect();
        let mut parts = vec![states.join(", ")];
        if let Some(code) = self.exit_code {
            parts.push(format!("exit {code}"));
        }
        if let Some(ms) = self.duration_ms {
            parts.push(format!("{:.1} s", ms as f64 / 1000.0));
        }
        parts.extend(self.detail.clone());
        parts.join("; ")
    }
}

/// The action history as runs, newest first: rows in the order they were recorded, each
/// `approved` row starting a new run of its action id, later rows of that id joining its
/// current run (an id recurs: a refused action tried again, an update undone and made again).
/// Only runs in the environments `selectors` names whose newest row `filter` matches.
pub fn history_lines(
    events: &[ActionEvent],
    selectors: &[String],
    filter: HistoryFilter,
) -> Vec<HistoryLine> {
    let mut runs: Vec<Vec<&ActionEvent>> = Vec::new();
    for e in events {
        let current = runs.iter().rposition(|r| r[0].action_id == e.action_id);
        match current {
            Some(i) if e.state != ActionState::Approved => runs[i].push(e),
            _ => runs.push(vec![e]),
        }
    }
    runs.into_iter()
        .rev()
        .filter(|r| {
            selectors
                .iter()
                .any(|s| s.eq_ignore_ascii_case(&r[0].environment))
        })
        .filter_map(|r| {
            let (first, last) = (r.first()?, r.last()?);
            filter.matches(last.state).then(|| HistoryLine {
                action_id: first.action_id.clone(),
                environment: first.environment.clone(),
                title: format!(
                    "{} {} {} → {}",
                    first.manager, first.package, first.installed, first.target
                ),
                states: r.iter().map(|e| (e.state, e.at_ms)).collect(),
                exit_code: r.iter().rev().find_map(|e| e.exit_code),
                duration_ms: r.iter().rev().find_map(|e| e.duration_ms),
                detail: r.iter().rev().find_map(|e| e.detail.clone()),
            })
        })
        .collect()
}

/// One rule of the Policies page and the actions it decides.
#[derive(Debug, Clone, PartialEq)]
pub struct RuleLine {
    /// `rule 2 (environment + manager): environment host, manager npm: Level 2`.
    pub text: String,
    /// `<id> <heading>` of each action of the plan this rule decides.
    pub actions: Vec<String>,
}

/// The rules in precedence order with the actions each decides, and how many actions no rule
/// matched (they get Level 1).
pub fn policy_rules(policy: &Policy, plan: Option<&Plan>) -> (Vec<RuleLine>, usize) {
    let decided = plan.map_or(&[][..], |p| &p.actions);
    let rules = policy
        .in_precedence_order()
        .into_iter()
        .map(|(n, r)| RuleLine {
            text: format!("rule {n} ({}): {}", r.specificity(), r.describe()),
            actions: decided
                .iter()
                .filter(|a| a.policy.as_ref().is_some_and(|d| d.rule == Some(n)))
                .map(|a| format!("{} {}", a.id, actions::action_heading(a)))
                .collect(),
        })
        .collect();
    let unmatched = decided
        .iter()
        .filter(|a| a.policy.as_ref().is_some_and(|d| d.rule.is_none()))
        .count();
    (rules, unmatched)
}

/// One standing authorization of the Policies page and the actions in its scope.
#[derive(Debug, Clone, PartialEq)]
pub struct AuthorizationLine {
    /// `<id> (<state>): <text>`.
    pub text: String,
    /// Each action of the plan in its scope: `<id> <heading>: covered`, or why not.
    pub actions: Vec<String>,
}

/// Each authorization with its state and, from `plan` when there is one, the actions in its
/// scope, covered or why not ([`authorize::scope`]).
pub fn authorization_lines(
    a: &Authorizations,
    plan: Option<&Plan>,
    now_ms: i64,
) -> Vec<AuthorizationLine> {
    let empty = Plan::default();
    authorize::scope(plan.unwrap_or(&empty), a, now_ms)
        .into_iter()
        .map(|s| AuthorizationLine {
            text: format!(
                "{} ({}): {}",
                s.authorization.id,
                s.state.text(),
                s.authorization.describe()
            ),
            actions: s
                .actions
                .iter()
                .map(|(x, covered)| authorize::scope_line(x, covered))
                .collect(),
        })
        .collect()
}

/// The settings with the "Exclude names" field's text as `check.exclude`: one entry per line or
/// separated by commas, trimmed, empty ones dropped. An error says which rule it breaks.
pub fn with_exclude(s: &Settings, text: &str) -> std::result::Result<Settings, String> {
    let mut new = s.clone();
    new.check.exclude = text
        .split([',', '\n'])
        .map(str::trim)
        .filter(|x| !x.is_empty())
        .map(String::from)
        .collect();
    new.validate().map_err(|e| format!("{e:#}"))?;
    Ok(new)
}

/// The settings with a waiting period from its field: `updates.new_runtime_line_wait_days` when
/// `new_line`, else `updates.wait_days`.
pub fn with_wait(
    s: &Settings,
    text: &str,
    new_line: bool,
) -> std::result::Result<Settings, String> {
    let wrong = || format!("Enter a whole number of days from 0 to {MAX_WAIT_DAYS}");
    let days: u32 = text.trim().parse().map_err(|_| wrong())?;
    let mut new = s.clone();
    if new_line {
        new.updates.new_runtime_line_wait_days = days;
    } else {
        new.updates.wait_days = days;
    }
    new.validate().map_err(|_| wrong())?;
    Ok(new)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

    use super::*;
    use std::collections::HashMap;
    use steward_app::check::{ItemReport, Support};
    use steward_app::updates::Verdict;
    use steward_app::updates::{
        BreakingChanges, Dimensions, Reason, Rollback, Security, Stability,
    };
    use steward_core::diff::NotCompared;
    use steward_core::evidence::{Evidence, EvidenceKind, Facts, Release, Releases, Subject};
    use steward_core::{CandidateVersion, OsInfo};

    /// One install of `package` in `env` with `label`.
    fn judged(env: &str, package: &str, installed: &str, label: Option<Label>) -> Judged {
        Judged {
            report: ItemReport {
                environment: env.into(),
                key: format!("deb:{package}:{installed}"),
                name: package.into(),
                ecosystem: "deb".into(),
                package: package.into(),
                installed: installed.into(),
                ..ItemReport::default()
            },
            verdict: Verdict {
                label,
                version: label.map(|_| format!("{installed}.1")),
                dimensions: Dimensions {
                    security: Security::Unknown,
                    stability: Stability::Unknown,
                    breaking_changes: BreakingChanges::Unknown,
                    rollback: Rollback::Unknown,
                    confidence: Confidence::Medium,
                    age_days: None,
                },
                reasons: vec![Reason {
                    text: "because".into(),
                    evidence: Vec::new(),
                    from_scan: true,
                }],
            },
            answered_ms: Some(0),
        }
    }

    fn low(mut j: Judged) -> Judged {
        j.verdict.dimensions.confidence = Confidence::Low;
        j
    }

    fn ended(mut j: Judged) -> Judged {
        j.report.support = Some(Support {
            line: "20".into(),
            what: None,
            ended: true,
            ends_ms: None,
            dropped_by_vendor: false,
        });
        j
    }

    fn evidence(retrieved_at_ms: i64) -> Evidence {
        Evidence {
            id: 0,
            source: "npm".into(),
            kind: EvidenceKind::ObservedFact,
            url: "https://registry.npmjs.org/left-pad".into(),
            subject: Subject::new("npm", "left-pad", ""),
            facts: Facts::Releases(Releases {
                latest: Some("1.3.0".into()),
                releases: vec![Release {
                    version: "1.3.0".into(),
                    published_ms: Some(retrieved_at_ms - 30 * 86_400_000),
                    withdrawn: None,
                    runtime: None,
                }],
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
            expires_at_ms: retrieved_at_ms + 3_600_000,
        }
    }

    fn updates_of(items: Vec<Judged>) -> Updates {
        Updates {
            environments: Vec::new(),
            items,
            not_asked: Vec::new(),
            evidence: HashMap::new(),
        }
    }

    fn comp(key: &str, kind: ComponentKind, name: &str, version: &str) -> Component {
        Component {
            key: key.into(),
            kind,
            name: name.into(),
            version: Some(version.into()),
            source: "tools".into(),
            install_hint: None,
            location: Some(format!("C:\\bin\\{name}.exe")),
            canonical: None,
            publisher: None,
            ecosystem: None,
            package_id: None,
            package_version: None,
            scheme: None,
            candidate: None,
        }
    }

    fn finding(id: &str, severity: Severity) -> Finding {
        Finding {
            id: id.into(),
            severity,
            summary: format!("{id} summary"),
            items: vec!["x".into()],
        }
    }

    fn report(env: Environment, family: &str, components: Vec<Component>) -> ScanReport {
        ScanReport {
            environment: env,
            started_at_ms: 1_000_000,
            duration_ms: 1500,
            os: Some(OsInfo {
                family: family.into(),
                name: if family == "windows" {
                    "Windows 11 Pro".into()
                } else {
                    "Ubuntu 26.04 LTS".into()
                },
                ..OsInfo::default()
            }),
            resources: Default::default(),
            capabilities: vec![
                Capability::new("tools", CapabilityStatus::Available).items(2),
                Capability::new("os", CapabilityStatus::Available),
            ],
            components,
            findings: Vec::new(),
            tool_search: None,
        }
    }

    fn host() -> EnvData {
        let env = Environment::host("m1");
        EnvData {
            latest: Some(report(
                env.clone(),
                "windows",
                vec![
                    comp("tool:git:a", ComponentKind::Tool, "git", "2.55.0"),
                    comp("tool:node:a", ComponentKind::Tool, "node", "24.19.0"),
                    comp("reg:HKLM:7z", ComponentKind::App, "7-Zip", "24.09"),
                ],
            )),
            env,
            scan_count: 1,
            origins_known: true,
            previous_ms: None,
            changes: None,
            open: Vec::new(),
            expected: Vec::new(),
            disk: None,
        }
    }

    fn wsl(name: &str, state: &str, scanned: bool) -> EnvData {
        let mut env = Environment::wsl("m1", name);
        env.attributes.insert("state".into(), state.into());
        env.attributes.insert(
            "docker_desktop".into(),
            name.starts_with("docker-desktop").to_string(),
        );
        let latest = scanned.then(|| {
            report(
                env.clone(),
                "linux",
                vec![comp(
                    "dpkg:git:amd64",
                    ComponentKind::Package,
                    "git",
                    "1:2.53.0-1",
                )],
            )
        });
        EnvData {
            env,
            scan_count: i64::from(scanned),
            latest,
            origins_known: scanned,
            previous_ms: None,
            changes: None,
            open: Vec::new(),
            expected: Vec::new(),
            disk: None,
        }
    }

    #[test]
    fn a_healthy_machine_answers_briefly_and_shows_no_attention_lines() {
        let envs = [host(), wsl("Ubuntu", "Running", true)];
        let picked = Selection::All.pick(&envs);
        let a = overview(&picked, None);
        assert_eq!(a[0].answer, "Yes");
        assert_eq!(a[1].answer, "No");
        assert_eq!(a[2].answer, "Nothing found");
        assert_eq!(a[3].answer, "None");
        assert_eq!(a[3].evidence, "Every scanned environment is clear");
        assert!(attention(&picked).is_empty());
    }

    #[test]
    fn findings_and_failures_name_their_environment_warnings_first() {
        let mut h = host();
        h.open = vec![finding("tools.multiple_installations", Severity::Info)];
        let mut u = wsl("Ubuntu", "Running", true);
        u.open = vec![finding(LOW_DISK, Severity::Warning)];
        u.latest
            .as_mut()
            .unwrap()
            .capabilities
            .push(Capability::new("packages.npm", CapabilityStatus::Failed).detail("exit 1"));
        let envs = [h, u, wsl("Debian", "Stopped", false)];
        let picked = Selection::All.pick(&envs);
        let a = overview(&picked, None);
        assert_eq!(a[0].answer, "No");
        assert_eq!(
            a[0].evidence,
            "1 warning and 2 other findings or failed capabilities"
        );
        assert_eq!(a[1].answer, "Yes");
        assert_eq!(a[2].answer, "Low disk space");
        assert_eq!(a[3].answer, "Windows host, WSL · Ubuntu");
        assert_eq!(a[3].evidence, "Not scanned: WSL · Debian");
        let lines = attention(&picked);
        let labels: Vec<_> = lines.iter().map(|l| l.label).collect();
        assert_eq!(labels, ["Warning", "Failed", "Info"]);
        assert_eq!(lines[1].text, "packages.npm could not run");
        assert_eq!(lines[1].about, "exit 1");
        assert_eq!(lines[1].env, "WSL · Ubuntu");

        let only_host = Selection::Env("host".into()).pick(&envs);
        assert_eq!(overview(&only_host, None)[0].answer, "Mostly");
        assert_eq!(
            overview(&only_host, None)[0].evidence,
            "1 finding; nothing at warning level"
        );
        assert_eq!(attention(&only_host).len(), 1);
    }

    /// The line under the Overview never calls a machine clear when a check failed, an
    /// environment was not scanned or the scan is old.
    #[test]
    fn the_summary_claims_no_more_than_the_scans_show() {
        let now = 1_000_000 + 60_000;
        let clear = [host(), wsl("Ubuntu", "Running", true)];
        let picked = Selection::All.pick(&clear);
        assert_eq!(health_summary(&picked, now), "No local warnings");
        assert_eq!(
            health_summary(&picked, now + 8 * 86_400_000),
            "No local warnings · Oldest scan 8 days ago"
        );

        let mut u = wsl("Ubuntu", "Running", true);
        u.latest
            .as_mut()
            .unwrap()
            .capabilities
            .push(Capability::new("packages.npm", CapabilityStatus::Failed));
        let mut h = host();
        h.open = vec![finding("path.missing_entries", Severity::Notice)];
        let envs = [h, u, wsl("Debian", "Stopped", false)];
        assert_eq!(
            health_summary(&Selection::All.pick(&envs), now),
            "1 check failed · 1 notice · 1 environment not scanned"
        );
        let debian = Selection::Env("wsl:Debian".into()).pick(&envs);
        assert_eq!(health_summary(&debian, now), "Not scanned yet");
    }

    #[test]
    fn an_environment_row_says_what_was_not_measured() {
        let now = 1_000_000 + 60_000;
        let mut h = host();
        let r = h.latest.as_mut().unwrap();
        let disk = |mount: &str, total, available, used| DiskInfo {
            mount: mount.into(),
            fs: "NTFS".into(),
            total_bytes: total,
            available_bytes: available,
            removable: false,
            used_bytes: used,
        };
        // The system disk counts, not the largest; a volume without a size counts for nothing.
        r.resources.disks = vec![
            disk("E:\\", 0, 0, None),
            disk("D:\\", 4000, 4000, None),
            disk("C:\\", 1000, 390, None),
        ];
        let row = env_row(&h, now);
        assert_eq!(row.disk, Some((61, "61% disk used".into())));
        assert_eq!((row.name.as_str(), row.windows), ("Windows 11 Pro", true));
        assert_eq!((row.items, row.when.as_str()), (Some(3), "1 min ago"));
        assert_eq!(disk_lines(&h).len(), 2);

        // WSL reports what is used; free space there counts blocks kept for root.
        let mut u = wsl("Ubuntu", "Running", true);
        u.latest.as_mut().unwrap().resources.disks = vec![disk("/", 1000, 845, Some(111))];
        assert_eq!(env_row(&u, now).disk.unwrap().0, 11);

        let row = env_row(&wsl("Debian", "Stopped", false), now);
        assert_eq!((row.disk, row.items), (None, None));
        assert_eq!(row.when, "Never scanned");
        assert_eq!(row.about, "WSL · Stopped");
        assert_eq!(env_row(&host(), now).disk, None, "no disk in the scan");
    }

    #[test]
    fn findings_are_worded_for_people_and_keep_their_count() {
        let h = host();
        let title = |id: &str, items: &[&str]| {
            let f = Finding {
                items: items.iter().map(|s| s.to_string()).collect(),
                ..finding(id, Severity::Notice)
            };
            (finding_words(&f, &h).title, finding_about(&f))
        };
        assert_eq!(
            title(
                "path.missing_entries",
                &[r"C:\Users\u\.dotnet\tools (missing)"]
            ),
            (
                "Missing folder in Windows PATH".into(),
                r".dotnet\tools".into()
            )
        );
        let two = [r"C:\a (missing)", "%X% (unexpanded variable)"];
        assert_eq!(
            title("path.missing_entries", &two),
            (
                "2 entries in Windows PATH missing or unexpanded".into(),
                r"C:\a and 1 more".into()
            )
        );
        assert_eq!(
            title(
                "disk.low_free_space",
                &[r"C:\: 9.0 GiB free of 930.0 GiB (1.0%)"]
            )
            .0,
            r"Low disk space on C:\"
        );
        // One steward does not know keeps its own words.
        assert_eq!(title("new.kind", &["x"]).0, "new.kind summary");
    }

    #[test]
    fn nothing_scanned_says_so() {
        let envs = [wsl("Ubuntu", "Stopped", false)];
        let a = overview(&Selection::All.pick(&envs), None);
        assert_eq!(a[0].answer, "Not scanned yet");
        assert_eq!(a[3].answer, "Unknown");
    }

    #[test]
    fn selection_follows_open_on_and_falls_back_to_all() {
        let envs = [host(), wsl("Ubuntu-26.04", "Running", true)];
        let mut s = Settings::default();
        assert_eq!(Selection::initial(&s, &envs), Selection::All);
        s.open_on = OpenOn::Host;
        assert_eq!(Selection::initial(&s, &envs), Selection::Env("host".into()));
        s.open_on = OpenOn::Last;
        s.last_environment = Some("wsl:ubuntu-26.04".into());
        assert_eq!(
            Selection::initial(&s, &envs),
            Selection::Env("wsl:Ubuntu-26.04".into())
        );
        s.last_environment = Some("wsl:Gone".into());
        assert_eq!(Selection::initial(&s, &envs), Selection::All);
        assert_eq!(
            Selection::Env("wsl:Gone".into()).keep(&envs),
            Selection::All
        );
        assert_eq!(Selection::Env("host".into()).pick(&envs).len(), 1);
    }

    #[test]
    fn inventory_filters_searches_and_sorts_both_ways() {
        let envs = [host(), wsl("Ubuntu", "Running", true)];
        let names = |rows: &[(usize, usize)]| -> Vec<String> {
            rows.iter()
                .map(|&(i, j)| envs[i].latest.as_ref().unwrap().components[j].name.clone())
                .collect()
        };
        let all = inventory_rows(&envs, &Selection::All, None, "", Sort::default());
        assert_eq!(names(&all), ["7-Zip", "git", "git", "node"]);
        let rows = inventory_rows(&envs, &Selection::All, None, "  GIT ", Sort::default());
        assert_eq!(names(&rows), ["git", "git"]);
        let rows = inventory_rows(
            &envs,
            &Selection::All,
            Some(ComponentKind::Tool),
            "",
            Sort::default(),
        );
        assert_eq!(names(&rows), ["git", "node"]);
        let by_env_desc = Sort::default()
            .click(Column::Environment)
            .click(Column::Environment);
        assert!(!by_env_desc.ascending);
        let rows = inventory_rows(&envs, &Selection::All, None, "git", by_env_desc);
        assert_eq!(rows[0].0, 1, "WSL · Ubuntu sorts after Windows host");
        let rows = inventory_rows(
            &envs,
            &Selection::Env("host".into()),
            None,
            "bin\\node",
            Sort::default(),
        );
        assert_eq!(names(&rows), ["node"], "location matches");
        assert_eq!(kind_counts(&envs, &Selection::All, ""), (4, [2, 0, 1, 1]));
        assert_eq!(
            kind_counts(&envs, &Selection::All, "git"),
            (2, [1, 0, 0, 1])
        );
    }

    #[test]
    fn inventory_stays_fast_with_thousands_of_rows() {
        let mut h = host();
        let r = h.latest.as_mut().unwrap();
        r.components = (0..5000)
            .map(|i| {
                comp(
                    &format!("dpkg:p{i}"),
                    ComponentKind::Package,
                    &format!("p{i}"),
                    "1",
                )
            })
            .collect();
        let envs = [h];
        let started = std::time::Instant::now();
        let rows = inventory_rows(
            &envs,
            &Selection::All,
            None,
            "p1",
            Sort::default().click(Column::Location),
        );
        assert_eq!(rows.len(), 1111);
        // Generous bound for debug builds on slow CI machines; the point is "not seconds".
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
    }

    #[test]
    fn version_and_found_via_show_candidate_and_inferred_hint() {
        let mut c = comp(
            "dpkg:curl:amd64",
            ComponentKind::Package,
            "curl",
            "8.18.0-1",
        );
        assert_eq!(version_text(&c), "8.18.0-1");
        c.candidate = Some(CandidateVersion {
            version: "8.18.0-2".into(),
            origin: Some("Ubuntu:26.04/resolute-security".into()),
            as_of_ms: Some(1_797_426_584_000),
        });
        assert_eq!(
            version_text(&c),
            "8.18.0-1 → 8.18.0-2 (Ubuntu:26.04/resolute-security, index 2026-12-16)"
        );
        assert_eq!(found_via(&c), "tools");
        c.install_hint = Some("rustup".into());
        assert_eq!(found_via(&c), "tools · rustup (inferred)");
    }

    #[test]
    fn changes_are_grouped_per_environment() {
        let mut h = host();
        let prev = h.latest.clone().unwrap();
        let mut cur = prev.clone();
        cur.started_at_ms += 60_000;
        cur.components[0].version = Some("2.56.0".into());
        cur.components[0].scheme = Some(steward_core::version::Scheme::Dotted);
        cur.components.remove(2);
        let mut old = prev.clone();
        old.components[0].scheme = Some(steward_core::version::Scheme::Dotted);
        let mut c = diff(&old, &cur);
        c.not_compared.push(NotCompared {
            source: "packages.npm".into(),
            reason: "failed in the previous scan".into(),
        });
        h.changes = Some(c);
        h.previous_ms = Some(prev.started_at_ms);
        h.latest = Some(cur);
        let envs = [
            h,
            wsl("Ubuntu", "Running", true),
            wsl("Debian", "Stopped", false),
        ];
        let groups = change_groups(&Selection::All.pick(&envs));
        assert_eq!(groups[0].env, "Windows host");
        assert_eq!(
            groups[0].when,
            "Scan of 1970-01-01 00:17 UTC compared with 1970-01-01 00:16 UTC"
        );
        let labels: Vec<_> = groups[0].lines.iter().map(|l| l.label).collect();
        assert_eq!(labels, ["Removed", "Upgrade", "Not compared"]);
        let git = &groups[0].lines[1];
        assert_eq!((git.name.as_str(), git.about.as_str()), ("git", "tools"));
        assert_eq!(
            (git.from.as_deref(), git.to.as_deref()),
            (Some("2.55.0"), Some("2.56.0"))
        );
        assert_eq!(
            groups[1].when,
            "Only one scan so far; scan again to see changes."
        );
        assert_eq!(groups[2].when, "Not scanned yet.");
        assert_eq!(change_count(envs[0].changes.as_ref().unwrap()), 2);
    }

    #[test]
    fn distro_toggles_map_to_wsl_settings() {
        let known = vec![
            ("Ubuntu".to_string(), false),
            ("Debian".to_string(), false),
            ("docker-desktop".to_string(), true),
        ];
        let mut w = WslSettings::default();
        assert!(!distro_on(&w, "Ubuntu", false));
        set_distro(&mut w, &known, "Ubuntu", true);
        assert_eq!(w.scan, WslScan::Selected);
        assert_eq!(w.distros, ["Ubuntu"]);
        assert!(distro_on(&w, "ubuntu", false));
        set_distro(&mut w, &known, "Ubuntu", false);
        assert_eq!(w.scan, WslScan::None);
        assert!(w.distros.is_empty());

        w.scan = WslScan::AllRunning;
        assert!(distro_on(&w, "Debian", false));
        assert!(!distro_on(&w, "docker-desktop", true), "never implicitly");
        set_distro(&mut w, &known, "Debian", false);
        assert_eq!(w.scan, WslScan::Selected);
        assert_eq!(w.distros, ["Ubuntu"]);
        set_distro(&mut w, &known, "docker-desktop", true);
        assert_eq!(w.distros, ["Ubuntu", "docker-desktop"]);
    }

    #[test]
    fn stopped_distros_are_asked_about_and_declined_ones_dropped() {
        let envs = [
            host(),
            wsl("Ubuntu", "Running", true),
            wsl("Debian", "Stopped", true),
        ];
        let mut s = Settings::default();
        s.wsl.scan = WslScan::Selected;
        s.wsl.distros = vec!["ubuntu".into(), "debian".into()];
        let next = |s: &Settings| envs.iter().map(|e| scanned_next(s, e)).collect::<Vec<_>>();
        assert_eq!(next(&Settings::default()), [true, false, false]);
        assert!(stopped_to_ask(&s, &envs).is_empty(), "skip by default");
        assert_eq!(next(&s), [true, true, false]);
        s.wsl.stopped = Stopped::Ask;
        assert_eq!(stopped_to_ask(&s, &envs), ["Debian"]);
        assert_eq!(next(&s), [true, true, true]);

        let mut opts = ScanOptions::from_settings(&s);
        apply_answers(&mut opts, &[], &["Debian".into()]);
        assert_eq!(opts.wsl, ["ubuntu"]);
        assert!(opts.allow_start.is_empty());
        let mut opts = ScanOptions::from_settings(&s);
        apply_answers(&mut opts, &["Debian".into()], &[]);
        assert_eq!(opts.wsl.len(), 2);
        assert_eq!(opts.allow_start, ["Debian"], "only the approved distro");
    }

    #[test]
    fn labels_and_lines() {
        let envs = [
            host(),
            wsl("Ubuntu", "Running", true),
            wsl("docker-desktop", "Stopped", false),
        ];
        assert_eq!(env_name(&envs[0]), "Windows host");
        assert_eq!(env_title(&envs[1]), "WSL · Ubuntu");
        assert_eq!(host_label(Some("macos")), "macOS host");
        assert_eq!(all_subline(&envs), "2 scanned · 1 not scanned");
        let now = 1_000_000 + 4 * 60_000;
        assert_eq!(
            env_subline(&envs[0], now),
            "Windows 11 Pro · scanned 4 min ago"
        );
        assert_eq!(
            env_subline(&envs[2], now),
            "Stopped · Docker Desktop · not scanned"
        );
        assert_eq!(ago(0, 0), "just now");
        assert_eq!(ago(2 * 3_600_000, 0), "2 h ago");
        assert_eq!(ago(86_400_000, 0), "1 day ago");
        let c = card(&envs[0], now);
        assert_eq!(c.inventory, "2 tools, 1 app");
        assert_eq!(c.capabilities, "2 of 2 capabilities available");
        assert_eq!(c.state, "scanned 4 min ago in 1.5 s, 1 scan kept");
        let c = card(&envs[2], now);
        assert_eq!(c.os, "Not scanned yet");
        assert_eq!(c.state, "Stopped · Docker Desktop · never scanned");
        assert_eq!(gib(3 << 29), "1.5 GiB");
        assert_eq!(gib(3 << 39), "1.5 TiB");
    }

    #[test]
    fn load_reads_the_store_and_marks_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("steward.db");
        const NOW: i64 = 1_797_000_000_000;
        let (opts, periods) = (CheckOptions::default(), UpdateSettings::default());
        let config = dir.path().join("config.json");
        let here = Here::current();
        let read = |db: &Path| load(db, &config, &here, &opts, &periods, NOW).unwrap();
        assert!(read(&db).is_none(), "no database yet");
        let mut store = steward_store::Store::open(&db).unwrap();
        store
            .save_machine(&steward_core::Machine {
                id: "m1".into(),
                identity_stable: true,
                hostname: None,
                hardware: Default::default(),
            })
            .unwrap();
        let mut r = host().latest.unwrap();
        r.findings = vec![finding("path.missing_entries", Severity::Notice)];
        let mut pad = comp("npm:left-pad", ComponentKind::Package, "left-pad", "1.0.0");
        pad.ecosystem = Some("npm".into());
        pad.package_id = Some("left-pad".into());
        pad.scheme = Some(steward_core::version::Scheme::Semver);
        r.components.insert(0, pad);
        store.save_scan(&r).unwrap();
        r.started_at_ms += 1;
        r.components.pop();
        store.save_scan(&r).unwrap();
        store.save_evidence(&[evidence(NOW)]).unwrap();
        drop(store);

        let data = read(&db).unwrap();
        let u = data.updates.as_ref().unwrap();
        let judged = u.items.iter().find(|i| i.report.package == "left-pad");
        let judged = judged.expect("the stored answer judges left-pad");
        assert_eq!(judged.verdict.version.as_deref(), Some("1.3.0"));
        assert_eq!(judged.answered_ms, Some(NOW));
        let all: Vec<&Judged> = u.items.iter().collect();
        assert_eq!(last_answer_ms(&all, u), Some(NOW));
        // An answer about something else is not one about these.
        let others: Vec<&Judged> = u.items.iter().filter(|i| i.answered_ms.is_none()).collect();
        assert_eq!(last_answer_ms(&others, u), None);
        let mut excluding = opts.clone();
        excluding.exclude = vec!["left-pad".into()];
        let data2 = load(&db, &config, &here, &excluding, &periods, NOW)
            .unwrap()
            .unwrap();
        let u2 = data2.updates.unwrap();
        assert!(
            u2.items.iter().all(|i| i.report.package != "left-pad"),
            "the settings passed in decide what is judged"
        );
        assert!(data.db_bytes > 0);
        let h = &data.envs[0];
        assert_eq!(h.scan_count, 2);
        assert_eq!(h.changes.as_ref().unwrap().removed.len(), 1);
        assert_eq!(h.open.len(), 1);

        set_expected(&db, "host", &h.open[0], true).unwrap();
        let data = read(&db).unwrap();
        assert!(data.envs[0].open.is_empty());
        assert_eq!(data.envs[0].expected.len(), 1);
        set_expected(&db, "host", &data.envs[0].expected[0], false).unwrap();
        assert_eq!(read(&db).unwrap().envs[0].open.len(), 1);
        assert!(set_expected(&db, "wsl:Nope", &r.findings[0], true).is_err());
    }

    #[test]
    fn a_check_covers_the_selection_and_names_what_it_leaves_out() {
        let mut old = wsl("Old", "Running", true);
        old.origins_known = false;
        let envs = [
            host(),
            wsl("Ubuntu", "Running", true),
            wsl("Debian", "Stopped", false),
            old,
        ];
        let all = checkable(&envs, &Selection::All);
        assert_eq!(all.selectors, ["host", "wsl:Ubuntu"], "one plan for all");
        assert_eq!(
            all.names,
            [
                ("host".to_string(), "Windows host".to_string()),
                ("wsl:Ubuntu".to_string(), "WSL · Ubuntu".to_string())
            ]
        );
        assert_eq!(all.never_scanned, ["WSL · Debian"]);
        assert_eq!(all.old_scans, ["WSL · Old"]);

        let one = checkable(&envs, &Selection::Env("wsl:Ubuntu".into()));
        assert_eq!(one.selectors, ["wsl:Ubuntu"], "only the selected one");
        assert!(one.never_scanned.is_empty() && one.old_scans.is_empty());
        let none = checkable(&envs, &Selection::Env("wsl:Debian".into()));
        assert!(none.selectors.is_empty());
        assert_eq!(none.never_scanned, ["WSL · Debian"]);
        let old = checkable(&envs, &Selection::Env("wsl:Old".into()));
        assert!(old.selectors.is_empty());
        assert_eq!(old.old_scans, ["WSL · Old"]);
    }

    #[test]
    fn attention_counts_update_groups_and_names_their_environments() {
        let security = Some(Label::SecurityUpdateRecommended);
        let items = [
            judged("host", "nodejs", "24.19.0", security),
            // Three installs of one Go: one update.
            judged("host", "go", "1.26.5", security),
            judged("host", "go", "1.26.5", security),
            judged("host", "go", "1.26.5", security),
            ended(judged(
                "host",
                "oracle-jdk",
                "1.8.0_501",
                Some(Label::InsufficientInformation),
            )),
            judged("host", "left-pad", "1.0.0", Some(Label::SafeToUpdate)),
            judged("wsl:Debian", "curl", "8.0", Some(Label::SafeToUpdate)),
            ended(judged("wsl:Ubuntu", "nodejs", "20.10.0", security)),
            // Five binary packages of one source package: one update.
            judged("wsl:Ubuntu", "vim", "9.1", security),
            judged("wsl:Ubuntu", "vim", "9.1", security),
            judged("wsl:Ubuntu", "vim", "9.1", security),
            judged("wsl:Ubuntu", "vim", "9.1", security),
            judged("wsl:Ubuntu", "vim", "9.1", security),
            // An ended line without a newer version, and a migration that already says it.
            ended(judged("wsl:Ubuntu", "python", "3.8.10", None)),
            ended(judged(
                "wsl:Ubuntu",
                "php",
                "7.4",
                Some(Label::ManualMigrationRequired),
            )),
        ];
        let names = [
            ("host".to_string(), "Windows host".to_string()),
            ("wsl:Debian".to_string(), "WSL · Debian".to_string()),
            ("wsl:Ubuntu".to_string(), "WSL · Ubuntu".to_string()),
        ];
        let all: Vec<&Judged> = items.iter().collect();
        assert_eq!(
            attention_summary(&all, &names).as_deref(),
            Some(
                "4 security updates recommended, 1 manual migration required, 3 release lines \
                 past their end of support: Windows host, WSL · Ubuntu"
            )
        );
        let safe: Vec<&Judged> = items
            .iter()
            .filter(|i| i.report.package == "left-pad")
            .collect();
        assert_eq!(
            attention_summary(&safe, &names),
            None,
            "nothing to attend to"
        );
        let one = [ended(judged("host", "oracle-jdk", "8", None))];
        let one: Vec<&Judged> = one.iter().collect();
        assert_eq!(
            attention_summary(&one, &names).as_deref(),
            Some("1 release line past its end of support: Windows host")
        );

        assert_eq!(notification(true, Some("x")), Some("x"));
        assert_eq!(notification(false, Some("x")), None, "the setting is off");
        assert_eq!(notification(true, None), None, "nothing needs attention");
    }

    #[test]
    fn only_https_github_pages_become_links() {
        for good in [
            "https://github.com/nodejs/node/releases/tag/v24.24.0",
            "https://github.com/a/b",
        ] {
            assert!(openable(good), "{good}");
        }
        for bad in [
            "file:///C:/x",
            r"\\server\share",
            "steward:x",
            "javascript:x",
            "http://github.com/a/b",
            "https://github.com.evil.example/",
            "https://github.com@evil.example/",
            "https://github.com/a/b c",
            "https://github.com/a/b\nhttps://evil.example/",
            "https://github.com/a/b\u{7}",
            "",
        ] {
            assert!(!openable(bad), "{bad:?}");
        }
    }

    #[test]
    fn settings_fields_save_only_valid_values() {
        let s = Settings::default();
        let new = with_exclude(&s, " @acme/* , left-pad\n\ninternal_tool ,, ").unwrap();
        assert_eq!(new.check.exclude, ["@acme/*", "left-pad", "internal_tool"]);
        assert!(with_exclude(&s, "").unwrap().check.exclude.is_empty());
        let e = with_exclude(&s, "left-pad, @acme/*/x").unwrap_err();
        assert!(e.contains("@acme/*/x"), "{e}");

        assert_eq!(with_wait(&s, "0", false).unwrap().updates.wait_days, 0);
        let new = with_wait(&s, " 365 ", true).unwrap();
        assert_eq!(new.updates.new_runtime_line_wait_days, 365);
        assert_eq!(
            new.updates.wait_days, s.updates.wait_days,
            "the other one stays"
        );
        for bad in ["366", "-1", "seven", "", "1.5"] {
            assert!(with_wait(&s, bad, false).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn overview_answers_from_the_updates() {
        let envs = [host(), wsl("Ubuntu", "Running", true)];
        let picked = Selection::All.pick(&envs);
        let u = updates_of(vec![
            judged(
                "wsl:Ubuntu",
                "vim",
                "9.1",
                Some(Label::SecurityUpdateRecommended),
            ),
            judged(
                "wsl:Ubuntu",
                "vim",
                "9.1",
                Some(Label::SecurityUpdateRecommended),
            ),
            low(judged(
                "wsl:Ubuntu",
                "apt",
                "3.2",
                Some(Label::SafeToUpdate),
            )),
            low(judged(
                "wsl:Ubuntu",
                "tmux",
                "3.6",
                Some(Label::SafeToUpdate),
            )),
            judged("host", "left-pad", "1.0.0", Some(Label::SafeToUpdate)),
            judged(
                "host",
                "codex",
                "0.175.0",
                Some(Label::WaitForFurtherValidation),
            ),
            judged("host", "bad", "1.0", Some(Label::SkipThisRelease)),
        ]);
        let a = overview(&picked, Some(&u));
        assert_eq!(a[1].question, "Is anything urgent?");
        assert_eq!(
            (a[1].answer.as_str(), a[1].evidence.as_str()),
            ("Yes", "1 security update recommended")
        );
        assert_eq!(a[1].page, Some(Page::Updates));
        assert_eq!(a[4].answer, "3 safe to update");
        assert_eq!(a[4].evidence, "2 of 3 with low confidence");
        assert_eq!(a[5].answer, "2 to avoid for now");
        assert_eq!(
            a[5].evidence,
            "Skip this release: 1; Wait for further validation: 1"
        );
        assert!(a[4..6].iter().all(|x| x.page == Some(Page::Updates)));

        let host_only = Selection::Env("host".into()).pick(&envs);
        let a = overview(&host_only, Some(&u));
        assert_eq!(a[1].answer, "No", "the security update is in the distro");
        assert_eq!(a[4].evidence, "0 of 1 with low confidence");

        assert!(never_answered(&u, &picked).is_empty());

        // Only the distro was checked online: the host's answers must not claim "None".
        let mut only_distro = u.items.clone();
        for i in only_distro
            .iter_mut()
            .filter(|i| i.report.environment == "host")
        {
            i.answered_ms = None;
        }
        let only_distro = updates_of(only_distro);
        assert_eq!(never_answered(&only_distro, &picked), ["Windows host"]);
        let a = overview(&host_only, Some(&only_distro));
        assert_eq!(
            (a[4].answer.as_str(), a[5].answer.as_str()),
            ("Not checked", "Not checked")
        );
        assert!(a[1].evidence.contains("not checked online yet"));
        assert_eq!(
            overview(&picked, Some(&only_distro))[4].answer,
            "3 safe to update"
        );

        let never = updates_of(Vec::new());
        let a = overview(&picked, Some(&never));
        assert_eq!(a[4].answer, "Not checked");
        assert_eq!(a[5].answer, "Not checked");
        assert!(a[1].evidence.contains("not checked online yet"));
    }

    #[test]
    fn updates_are_grouped_by_label_and_low_confidence_is_marked() {
        let items = [
            low(judged(
                "wsl:Ubuntu",
                "apt",
                "3.2",
                Some(Label::SafeToUpdate),
            )),
            judged(
                "wsl:Ubuntu",
                "vim",
                "9.1",
                Some(Label::SecurityUpdateRecommended),
            ),
            judged(
                "wsl:Ubuntu",
                "vim",
                "9.1",
                Some(Label::SecurityUpdateRecommended),
            ),
            judged("host", "left-pad", "1.0.0", Some(Label::SafeToUpdate)),
            judged("host", "git", "2.55.0", None),
        ];
        let refs: Vec<&Judged> = items.iter().collect();
        let groups = label_groups(&refs);
        let labels: Vec<Label> = groups.iter().map(|(l, _)| *l).collect();
        assert_eq!(
            labels,
            [Label::SecurityUpdateRecommended, Label::SafeToUpdate],
            "Label::ALL order, unlabelled left out"
        );
        let vim = &groups[0].1;
        assert_eq!(vim.len(), 1);
        assert_eq!(vim[0].installs, 2);
        assert!(!vim[0].low);
        assert_eq!(
            update_title(vim[0].item, vim[0].installs),
            "deb vim 9.1 → 9.1.1 (2 packages)"
        );
        assert_eq!(
            update_control_name(vim[0].item),
            "Update deb vim 9.1 in wsl:Ubuntu"
        );
        let safe: Vec<(&str, bool)> = groups[1]
            .1
            .iter()
            .map(|r| (r.item.report.package.as_str(), r.low))
            .collect();
        assert_eq!(safe, [("apt", true), ("left-pad", false)]);
    }

    #[test]
    fn a_package_and_a_runtime_of_one_name_and_version_are_told_apart() {
        let mut choco = judged("host", "nodejs", "24.11.0", Some(Label::SafeToUpdate));
        choco.report.ecosystem = "chocolatey".into();
        let mut runtime = judged(
            "host",
            "nodejs",
            "24.11.0",
            Some(Label::SecurityUpdateRecommended),
        );
        runtime.report.ecosystem = "runtime".into();
        let both = [choco, runtime];
        let refs: Vec<&Judged> = both.iter().collect();
        let names: Vec<String> = label_groups(&refs)
            .iter()
            .flat_map(|(_, rows)| rows.iter().map(|r| update_control_name(r.item)))
            .collect();
        assert_eq!(
            names,
            [
                "Update runtime nodejs 24.11.0 in host",
                "Update chocolatey nodejs 24.11.0 in host"
            ]
        );
        assert_eq!(
            update_title(&both[0], 1),
            "chocolatey nodejs 24.11.0 → 24.11.0.1"
        );
    }

    #[test]
    fn ended_release_lines_are_listed_with_their_own_names() {
        let items = [
            ended(judged(
                "host",
                "oracle-jdk",
                "1.8.0_501",
                Some(Label::InsufficientInformation),
            )),
            ended(judged(
                "wsl:Ubuntu",
                "nodejs",
                "20.10.0",
                Some(Label::SecurityUpdateRecommended),
            )),
            ended(judged(
                "wsl:Ubuntu",
                "nodejs",
                "20.10.0",
                Some(Label::SecurityUpdateRecommended),
            )),
            // A migration says so in its label, and a supported line is not listed.
            ended(judged(
                "wsl:Ubuntu",
                "php",
                "7.4",
                Some(Label::ManualMigrationRequired),
            )),
            judged("host", "left-pad", "1.0.0", Some(Label::SafeToUpdate)),
        ];
        let refs: Vec<&Judged> = items.iter().collect();
        let rows = ended_lines(&refs);
        let listed: Vec<(String, usize)> = rows
            .iter()
            .map(|r| (ended_control_name(r.item), r.installs))
            .collect();
        assert_eq!(
            listed,
            [
                ("Ended line deb oracle-jdk 1.8.0_501 in host".to_string(), 1),
                ("Ended line deb nodejs 20.10.0 in wsl:Ubuntu".to_string(), 2)
            ]
        );
        // Its update row has another name, so both can be on the page at once.
        assert_ne!(
            ended_control_name(&items[1]),
            update_control_name(&items[1])
        );
    }

    #[test]
    fn the_banner_follows_the_current_data_of_the_checked_environments() {
        let names = [("wsl:Ubuntu".to_string(), "WSL · Ubuntu".to_string())];
        let mut u = updates_of(vec![
            judged(
                "wsl:Ubuntu",
                "vim",
                "9.1",
                Some(Label::SecurityUpdateRecommended),
            ),
            // Not part of the last check.
            judged(
                "host",
                "go",
                "1.26.5",
                Some(Label::SecurityUpdateRecommended),
            ),
        ]);
        assert_eq!(
            attention_now(&u, &names).as_deref(),
            Some("1 security update recommended: WSL · Ubuntu")
        );
        // vim updated and scanned again: nothing is left to say.
        u.items.remove(0);
        assert_eq!(attention_now(&u, &names), None);
    }

    fn newer(version: &str) -> Latest {
        Latest::Newer(steward_online::steward::Feed {
            version: version.into(),
            published_ms: steward_core::text::parse_utc("2026-12-20T10:00:00Z"),
            notes: "Faster scans.\nA fix.".into(),
            signatures: Default::default(),
        })
    }

    #[test]
    fn the_updates_card_offers_install_only_to_a_copy_that_can_install() {
        let download = Some(Asset::Download {
            name: "steward_9.0.0_x64-setup.exe".into(),
        });
        let report = |kind, latest, asset, unavailable: Option<&str>| Report {
            installed: update::INSTALLED,
            kind,
            latest,
            asset,
            unavailable: unavailable.map(str::to_string),
        };

        let r = update_result(&report(
            Some(Kind::Nsis),
            newer("9.0.0"),
            download.clone(),
            None,
        ));
        assert_eq!(
            r.summary,
            "steward 9.0.0 is available, published 2026-12-20."
        );
        assert_eq!(r.notes, "Faster scans.\nA fix.");
        assert_eq!(
            r.install,
            Some((
                "Install steward 9.0.0".to_string(),
                install_effect(Kind::Nsis)
            ))
        );
        assert_eq!((r.note, r.failed), (None, false));
        assert!(install_effect(Kind::Nsis).contains("opens the window again"));
        assert!(install_effect(Kind::Msi).contains("administrator rights"));
        assert!(!install_effect(Kind::Msi).contains("opens the window again"));

        // No key, no marker, or apt: no Install, and the card says why.
        let r = update_result(&report(
            Some(Kind::Nsis),
            newer("9.0.0"),
            download.clone(),
            Some(update::NO_KEY),
        ));
        assert_eq!(r.install, None);
        assert_eq!(
            r.note.as_deref(),
            Some("This copy cannot update itself: no signing key is built into this steward.")
        );
        let r = update_result(&report(
            None,
            newer("9.0.0"),
            None,
            Some(update::NOT_FROM_A_RELEASE),
        ));
        assert_eq!(r.install, None);
        assert!(r.note.unwrap().contains("not installed from a release"));
        let notice = Asset::Notice {
            name: "steward_9.0.0_amd64.deb".into(),
            url: "https://github.com/gabaeba/steward/releases/download/v9.0.0/steward_9.0.0_amd64.deb"
                .into(),
            command: "sudo apt install ./steward_9.0.0_amd64.deb".into(),
        };
        let r = update_result(&report(Some(Kind::Deb), newer("9.0.0"), Some(notice), None));
        assert_eq!(r.install, None);
        assert!(
            r.note
                .unwrap()
                .contains("sudo apt install ./steward_9.0.0_amd64.deb")
        );

        // Nothing newer: no Install and no reason why not.
        for (latest, summary) in [
            (
                Latest::UpToDate {
                    version: update::INSTALLED.into(),
                },
                "Up to date: this is the latest release.",
            ),
            (
                Latest::NoInformation,
                "The latest release publishes no update information yet.",
            ),
            (
                Latest::NothingNewer {
                    version: "0.0.1".into(),
                },
                "The latest release, 0.0.1, is not newer: nothing to update.",
            ),
        ] {
            let r = update_result(&report(
                Some(Kind::Nsis),
                latest,
                None,
                Some(update::NO_KEY),
            ));
            assert_eq!(
                (r.summary.as_str(), &r.install, &r.note),
                (summary, &None, &None)
            );
        }
        let r = update_result(&report(
            Some(Kind::Nsis),
            Latest::Failed {
                why: "HTTP 500".into(),
            },
            None,
            None,
        ));
        assert!(r.failed && r.summary.ends_with("HTTP 500"));

        assert_eq!(
            running_copy(&Ok(Kind::Archive)),
            format!("steward {}, archive", update::INSTALLED)
        );
        assert!(running_copy(&Err(update::NOT_FROM_A_RELEASE.into())).ends_with("unavailable"));
    }

    /// One flag of [`Busy`] set, by name.
    fn busy(flag: &str) -> Busy {
        let mut b = Busy::default();
        match flag {
            "scanning" => b.scanning = true,
            "check_open" => b.check_open = true,
            "deleting" => b.deleting = true,
            "updating" => b.updating = true,
            "acting" => b.acting = true,
            "reading" => b.reading = true,
            _ => {}
        }
        b
    }

    /// While an action runs nothing else starts and the window stays open; an action starts
    /// only when nothing else runs or is open (decision 1 of pass 3). The older rules stay.
    #[test]
    fn what_may_start_while_something_else_runs() {
        use Op::*;
        let flags = [
            "scanning",
            "check_open",
            "deleting",
            "updating",
            "acting",
            "reading",
        ];
        // For each operation, the flags that refuse it and a word its text has for each.
        let rules: [(Op, &[(&str, &str)]); 7] = [
            (
                Scan,
                &[
                    ("scanning", "already"),
                    ("check_open", "online check"),
                    ("deleting", "deletion"),
                    ("updating", "update"),
                    ("acting", "action"),
                    ("reading", "reading is finished"),
                ],
            ),
            (
                Check,
                &[
                    ("scanning", "scan"),
                    ("deleting", "deletion"),
                    ("updating", "update"),
                    ("acting", "action"),
                    ("reading", "reading is finished"),
                ],
            ),
            (
                Delete,
                &[
                    ("scanning", "scan"),
                    ("check_open", "online check"),
                    ("deleting", "already"),
                    ("updating", "update"),
                    ("acting", "action"),
                    ("reading", "reading is finished"),
                ],
            ),
            (
                Install,
                &[
                    ("scanning", "scan"),
                    ("check_open", "online check"),
                    ("deleting", "deletion"),
                    ("acting", "action"),
                    ("reading", "reading is finished"),
                ],
            ),
            (
                Action,
                &[
                    ("scanning", "scan"),
                    ("check_open", "online check"),
                    ("deleting", "deletion"),
                    ("updating", "update"),
                    ("acting", "one at a time"),
                    ("reading", "reading is finished"),
                ],
            ),
            (
                Read,
                &[
                    ("scanning", "scan"),
                    ("check_open", "online check"),
                    ("deleting", "deletion"),
                    ("updating", "update"),
                    ("acting", "action"),
                    ("reading", "already"),
                ],
            ),
            (
                Close,
                &[("updating", "half replaced"), ("acting", "action")],
            ),
        ];
        for (op, refusing) in rules {
            assert_eq!(
                refused(op, &Busy::default()),
                None,
                "{op:?} with nothing busy"
            );
            for flag in flags {
                let why = refused(op, &busy(flag));
                match refusing.iter().find(|(f, _)| *f == flag) {
                    Some((_, word)) => {
                        let why = why.unwrap_or_else(|| panic!("{op:?} while {flag}"));
                        assert!(why.contains(word), "{op:?} while {flag}: {why}");
                    }
                    None => assert_eq!(why, None, "{op:?} while {flag}"),
                }
            }
        }
        // The update's texts are kept.
        assert_eq!(
            refused(Install, &busy("check_open")),
            Some("Wait for the online check to finish, or close its list, before installing.")
        );
        // An action that runs comes first: its text is the one shown.
        let both = Busy {
            scanning: true,
            acting: true,
            ..Busy::default()
        };
        assert!(refused(Scan, &both).unwrap().contains("action"));
    }

    /// Closing is refused while an action runs; once its command started, the text says when its
    /// timeout ends it at the latest.
    #[test]
    fn the_window_stays_open_while_an_action_runs() {
        assert_eq!(close_refused(&Busy::default(), None), None);
        let acting = busy("acting");
        let before = close_refused(&acting, None).unwrap();
        assert!(
            before.starts_with("Wait for the action to finish"),
            "{before}"
        );
        assert!(!before.contains("timeout"), "{before}");
        // npm's 600 s and the 60 s backstop after a start at 0.
        let after = close_refused(&acting, Some((0, 600))).unwrap();
        assert!(
            after.ends_with(
                "The command cannot be stopped now; its timeout ends it by 1970-01-01 00:11 UTC \
                 at the latest."
            ),
            "{after}"
        );
        // A start only matters while the action runs.
        assert_eq!(close_refused(&Busy::default(), Some((0, 600))), None);
        let updating = close_refused(&busy("updating"), Some((0, 600))).unwrap();
        assert!(updating.contains("half replaced") && !updating.contains("timeout"));
    }

    /// Cancel stops an action until its command starts, and afterwards says it cannot.
    #[test]
    fn cancel_works_only_before_the_command_starts() {
        assert_eq!(
            cancel_text(None, 600),
            "Cancelling: the command has not started and will not."
        );
        assert_eq!(
            cancel_text(Some(60_000), 1800),
            "The command cannot be stopped now; its timeout ends it by 1970-01-01 00:32 UTC at \
             the latest."
        );
        assert_eq!(APPROVED_HERE, "approved in the window");
        // Entering Actions or Policies reads the policy file again.
        let reloading: Vec<Page> = Page::GROUPS
            .iter()
            .flat_map(|(_, pages)| pages.iter().copied())
            .chain([Page::Settings, Page::Section(Section::Rules)])
            .filter(|p| p.reloads())
            .collect();
        assert_eq!(
            reloading,
            [
                Page::Performance,
                Page::Repositories,
                Page::Files,
                Page::Actions,
                Page::Policies
            ]
        );
    }

    #[test]
    fn the_output_box_keeps_the_last_200_lines() {
        let mut lines = VecDeque::new();
        for n in 0..=MAX_OUTPUT_LINES {
            push_line(&mut lines, format!("line {n}"));
        }
        assert_eq!(MAX_OUTPUT_LINES, 200);
        assert_eq!(lines.len(), 200);
        assert_eq!(lines.front().map(String::as_str), Some("line 1"));
        assert_eq!(lines.back().map(String::as_str), Some("line 200"));
    }

    #[test]
    fn a_check_names_a_newer_steward() {
        let mut r = CheckReport {
            items: Vec::new(),
            dependencies: Vec::new(),
            usage: Vec::new(),
            advisories_unread: 0,
            notes_unread: 0,
            duration_ms: 1500,
            stopped: false,
            steward: None,
        };
        assert_eq!(
            check_summary(&r),
            "Checked online in 1.5 s. No request was sent."
        );
        r.steward = Some(newer("9.0.0"));
        assert_eq!(
            check_summary(&r),
            "Checked online in 1.5 s. No request was sent. steward 9.0.0 is available: see \
             Settings, About and app updates."
        );
        r.steward = Some(Latest::UpToDate {
            version: update::INSTALLED.into(),
        });
        assert!(!check_summary(&r).contains("available"));
    }

    const SEMVER: &str = r"npm:C:\bin\semver.exe:semver";

    /// The plan for semver 7.6.2 on the Windows host under `rules`, with steward running there.
    fn npm_plan(rules: Vec<policy::Rule>, label: Label) -> Plan {
        let mut item = judged("host", "semver", "7.6.2", Some(label));
        item.report.key = SEMVER.into();
        item.report.ecosystem = "npm".into();
        let scanned = HashMap::from([(
            "host".to_string(),
            actions::Scanned {
                machine: "pc".into(),
                state: None,
                family: Some("windows".into()),
                components: vec![comp(SEMVER, ComponentKind::Package, "semver", "7.6.2")],
            },
        )]);
        let policy = Policy {
            rules,
            exists: true,
        };
        let here = Here {
            selector: "host".into(),
            windows: true,
        };
        actions::actions(&[item], &scanned, &policy, &here)
    }

    fn level(level: u8) -> policy::Rule {
        policy::Rule {
            level: Some(level),
            ..policy::Rule::default()
        }
    }

    fn reinstall_in(env: &str, id: &str, status: Status) -> actions::Reinstall {
        actions::Reinstall {
            id: id.into(),
            of: "0123456789ab".into(),
            machine: "pc".into(),
            environment: env.into(),
            key: SEMVER.into(),
            manager: actions::Manager::Npm,
            package: "semver".into(),
            installed: "7.6.3".into(),
            target: "7.6.2".into(),
            command: actions::Command {
                argv: vec!["npm".into()],
                line: "npm install --global semver@7.6.2".into(),
                run_in: String::new(),
            },
            contacts: String::new(),
            runs_code: String::new(),
            verification: String::new(),
            timeout_secs: 600,
            status,
            why: "run `steward apply` it".into(),
        }
    }

    fn row(id: &str, state: ActionState, at_ms: i64, env: &str) -> ActionEvent {
        ActionEvent {
            id: 0,
            action_id: id.into(),
            state,
            at_ms,
            machine: "pc".into(),
            environment: env.into(),
            key: SEMVER.into(),
            manager: "npm".into(),
            package: "semver".into(),
            installed: "7.6.2".into(),
            target: "7.6.3".into(),
            argv: Vec::new(),
            exit_code: None,
            duration_ms: None,
            detail: None,
        }
    }

    #[test]
    fn actions_are_grouped_as_steward_plan_lists_them() {
        let mut plan = npm_plan(vec![level(2)], Label::UpdateWithCaution);
        let skip = npm_plan(vec![level(2)], Label::SkipThisRelease);
        plan.actions.extend(skip.actions);
        plan.actions[0].authorization = Some(authorize::Authorized {
            id: "aaaaaaaaaaaa".into(),
            text: "host npm semver".into(),
        });
        plan.reinstalls = vec![
            reinstall_in("host", "rrrrrrrrrrrr", Status::Recommended),
            reinstall_in("wsl:Ubuntu", "ssssssssssss", Status::PreparedForApproval),
        ];
        let host = ["host".to_string()];
        let groups = action_groups(&plan, &host);
        let headings: Vec<&str> = groups.iter().map(|(h, _)| *h).collect();
        assert_eq!(
            headings,
            [
                "Prepared for approval",
                "Refused",
                "Reinstalls of what verified actions replaced"
            ]
        );
        let a = &groups[0].1[0];
        assert_eq!(a.heading, "host npm semver 7.6.2 → 7.6.2.1");
        assert_eq!(a.label, "Update with caution (higher risk)");
        assert_eq!(a.line, r"C:\bin\semver.exe install --global semver@7.6.2.1");
        assert_eq!(
            a.policy.as_deref(),
            Some("Policy: Level 2: rule 1 (global: Level 2) decides")
        );
        assert!(a.prepared);
        assert_eq!(
            a.authorization.as_deref(),
            Some("Authorized: aaaaaaaaaaaa (host npm semver)")
        );
        let refused = &groups[1].1[0];
        assert_eq!(refused.authorization, None);
        assert_eq!(
            (refused.line.as_str(), &refused.policy, refused.prepared),
            (
                "labelled Skip this release: steward never installs such a release",
                &None,
                false
            )
        );
        let r = &groups[2].1;
        assert_eq!(r.len(), 1, "the other reinstall is in another environment");
        assert_eq!(
            (r[0].label.as_str(), r[0].prepared, r[0].policy.is_none()),
            ("Recommended", false, true)
        );
        let distro = action_groups(&plan, &["wsl:Ubuntu".to_string()]);
        assert_eq!(distro.len(), 1);
        assert!(distro[0].1[0].prepared);
        assert_eq!(
            distro[0].1[0].line, plan.reinstalls[1].command.line,
            "its command"
        );
        assert!(action_groups(&plan, &[]).is_empty());

        assert!(
            disclosure(&plan, &a.id)
                .unwrap()
                .starts_with(&format!("Action {}: host npm semver", a.id))
        );
        assert!(
            disclosure(&plan, "ssssssssssss")
                .unwrap()
                .starts_with("Reinstall ssssssssssss:")
        );
        // What is prepared says to press Approve and run, never to type `steward apply`.
        for id in [a.id.as_str(), "ssssssssssss"] {
            let text = disclosure(&plan, id).unwrap();
            assert!(
                text.contains(&format!("Status: prepared for approval: {APPROVE_HINT}")),
                "{text}"
            );
            assert!(!text.contains("steward apply"), "{text}");
        }
        assert_eq!(disclosure(&plan, "nope"), None);
    }

    /// Both disclosures keep every word, in order, when they are taken apart for a dialog.
    #[test]
    fn a_disclosure_taken_apart_keeps_every_word() {
        let action = "Action 0123: host npm x 1 → 2\n  Status: ready\n  Command, in cmd:\n    \
                      \"C:\\a b\\npm.cmd\" install --global x@2\n  Before: a\n  Before: b\n";
        let check = "An online check contacts 2 hosts over HTTPS and sends only this:\n  \
                     api.osv.dev (OSV.dev): 3 package names with versions, newer versions the\n    \
                     registries report, and ids of advisories to read\n   npm:\n    a 1, b 2,\n    \
                     c 3\n   deb:\n    d 4\nNot sent:\n  2 excluded by you\n    e, f\n";
        let words = |s: &str| s.split_whitespace().map(String::from).collect::<Vec<_>>();
        for (text, wrapped) in [(action, false), (check, true)] {
            let parts: Vec<String> = facts(text, wrapped)
                .into_iter()
                .flat_map(|(_, f)| std::iter::once(f.text).chain(f.under))
                .collect();
            assert_eq!(words(&parts.join(" ")), words(text));
        }
        let parts = facts(action, false);
        assert!(parts[0].0 && !parts[1].0);
        assert_eq!(
            parts[2].1.under,
            ["\"C:\\a b\\npm.cmd\" install --global x@2"]
        );
        let sent = &facts(check, true)[1].1;
        assert_eq!(sent.under[1..], ["npm: a 1, b 2, c 3", "deb: d 4"]);
    }

    #[test]
    fn a_checks_list_keeps_its_paragraphs_and_every_line() {
        let text = "Repository shop, from its reading:\n  1 package at its registry.\n\
                    Read the names below. A private one on\nnpmjs.com can look public.\n\
                    An online check sends only this:\n  registry.npmjs.org: 2 package names\n    a,\n    b\n\
                    Not sent from shop:\n  1 from git\n    c\n";
        let parts = list_parts(text);
        let heads: Vec<(&str, usize)> = parts
            .iter()
            .map(|(head, list)| (head.as_deref().unwrap_or_default(), list.len()))
            .collect();
        assert_eq!(
            heads,
            [
                ("Repository shop, from its reading:", 1),
                (
                    "Read the names below. A private one on npmjs.com can look public.",
                    0
                ),
                ("An online check sends only this:", 1),
                ("Not sent from shop:", 1),
            ]
        );
        assert_eq!(parts[2].1[0].under, ["a, b"]);
    }

    #[test]
    fn the_plan_counts_what_it_does_not_list() {
        let plan = Plan {
            not_proposed: vec![Group {
                reason: "waiting".into(),
                names: vec!["host a".into(), "wsl:Ubuntu b".into()],
            }],
            no_action: vec![Group {
                reason: "no action type for runtimes".into(),
                names: vec!["wsl:Ubuntu node".into()],
            }],
            observe_only: 2,
            ..Plan::default()
        };
        assert_eq!(
            plan_counts(&plan, &Selection::All),
            [
                "Not proposed: 2 (waiting: 2)",
                "No action: 1 (no action type for runtimes: 1)",
                "Observe only (Level 0): 2"
            ]
        );
        assert_eq!(
            plan_counts(&plan, &Selection::Env("host".into())),
            [
                "Not proposed: 1 (waiting: 1)",
                "Observe only (Level 0) in all environments: 2"
            ]
        );
    }

    /// Approve and run is offered only for what `prepare` accepted, and only when nothing else
    /// runs or is open.
    #[test]
    fn approve_needs_a_prepared_action_and_a_free_window() {
        let plan = npm_plan(vec![level(2)], Label::SafeToUpdate);
        let reinstall = Plan {
            reinstalls: vec![reinstall_in(
                "host",
                "rrrrrrrrrrrr",
                Status::PreparedForApproval,
            )],
            environments: vec![("host".into(), 0)],
            ..plan
        };
        let ok = apply::prepare(&reinstall, &updates_of(Vec::new()), "rrrrrrrrrrrr", 0)
            .map_err(|e| e.to_string());
        assert!(ok.is_ok());
        assert_eq!(approve_refused(Some(&ok), true, &Busy::default()), None);
        assert!(
            approve_refused(Some(&ok), true, &busy("scanning"))
                .unwrap()
                .contains("scan")
        );
        // Only under the disclosure that is open.
        assert_eq!(
            approve_refused(Some(&ok), false, &Busy::default()).as_deref(),
            Some("Open its disclosure with Review first.")
        );
        let old = Err("the answers behind this action are from 2026-12-16".to_string());
        assert_eq!(
            approve_refused(Some(&old), true, &Busy::default()).as_deref(),
            Some("steward will not run it now: the answers behind this action are from 2026-12-16")
        );
        assert!(approve_refused(None, true, &Busy::default()).is_some());
    }

    /// When this window's action ends, its Approve and run and its open row go at once, before
    /// the store is read again.
    #[test]
    fn a_finished_action_is_no_longer_offered_or_open() {
        let ok = Err::<Prepared, String>("x".into());
        let mut data = Data {
            envs: Vec::new(),
            db_bytes: 0,
            updates: Err("x".into()),
            policy: Ok(Policy::default()),
            authorizations: Ok(Authorizations::default()),
            plan: Ok(Plan::default()),
            prepared: HashMap::from([("a".to_string(), ok.clone()), ("b".to_string(), ok)]),
            history: Vec::new(),
            unfinished: vec![
                row("a", ActionState::Started, 1, "host"),
                row("b", ActionState::Approved, 1, "host"),
            ],
        };
        data.finished("a");
        assert_eq!(data.prepared.keys().collect::<Vec<_>>(), ["b"]);
        let open: Vec<&str> = data
            .unfinished
            .iter()
            .map(|e| e.action_id.as_str())
            .collect();
        assert_eq!(open, ["b"]);
    }

    /// Entering a page over a file edited by hand reads it again, except while a deletion runs.
    #[test]
    fn entering_a_page_over_a_file_reads_again_unless_deleting() {
        for page in [
            Page::Actions,
            Page::Policies,
            Page::Repositories,
            Page::Files,
        ] {
            assert!(reload_on_entry(page, &Busy::default()), "{page:?}");
            assert!(reload_on_entry(page, &busy("acting")), "{page:?}");
            assert!(!reload_on_entry(page, &busy("deleting")), "{page:?}");
        }
        assert!(!reload_on_entry(Page::Overview, &Busy::default()));
    }

    fn spec() -> Spec {
        Spec {
            id: "0123456789ab".into(),
            machine: "pc".into(),
            environment: "host".into(),
            key: SEMVER.into(),
            manager: actions::Manager::Npm,
            program: r"C:\bin\semver.exe".into(),
            package: "semver".into(),
            installed: "7.6.2".into(),
            target: "7.6.3".into(),
            argv: Vec::new(),
            unix: false,
            own_dir_first: false,
            timeout_secs: 600,
        }
    }

    fn outcome(state: ActionState, ms: Option<i64>, detail: Option<&str>) -> apply::Outcome {
        apply::Outcome {
            state,
            exit_code: None,
            duration_ms: ms,
            detail: detail.map(str::to_string),
            ran: ms.is_some(),
        }
    }

    #[test]
    fn the_result_panel_says_how_the_action_ended() {
        let report = host().latest.unwrap();
        let mut changed = report.clone();
        changed.components[0].version = Some("2.56.0".into());
        let scanned = |r: &ScanReport, changes| steward_app::ScanOutcome {
            scan_id: 1,
            report: r.clone(),
            changes,
            expected: Vec::new(),
        };
        let verified = Applied {
            outcome: outcome(ActionState::Verified, Some(3200), None),
            scan: Some(Ok(scanned(&changed, Some(diff(&report, &changed))))),
            reinstall: Ok(Some(reinstall_in(
                "host",
                "rrrrrrrrrrrr",
                Status::PreparedForApproval,
            ))),
        };
        assert_eq!(
            applied_lines(&spec(), &Ok(verified)),
            [
                "Verified after 3.2 s: npm ls -g --json --depth=0 shows semver at 7.6.3.",
                "host: scanned again, 1 change.",
                "To go back to 7.6.2: reinstall rrrrrrrrrrrr under Actions, with its own approval."
            ]
        );
        let failed = Applied {
            outcome: outcome(
                ActionState::Failed,
                Some(1000),
                Some("exit 1: npm error E404"),
            ),
            scan: Some(Err("not scanned: WSL lists no distro X".into())),
            reinstall: Ok(Some(reinstall_in("host", "rrrrrrrrrrrr", Status::Blocked))),
        };
        assert_eq!(
            applied_lines(&spec(), &Ok(failed)),
            [
                "Failed after 1.0 s: exit 1: npm error E404",
                "host: not scanned: WSL lists no distro X",
                "Reinstall rrrrrrrrrrrr: blocked: run `steward apply` it"
            ]
        );
        let cancelled = Applied {
            outcome: outcome(
                ActionState::Cancelled,
                None,
                Some("cancelled before it started"),
            ),
            scan: None,
            reinstall: Ok(None),
        };
        assert_eq!(
            applied_lines(&spec(), &Ok(cancelled)),
            [
                "Cancelled: cancelled before it started",
                "host: not scanned, since the command did not start."
            ]
        );
        let first = Applied {
            outcome: outcome(ActionState::Verified, Some(0), None),
            scan: Some(Ok(scanned(&report, None))),
            reinstall: Ok(None),
        };
        assert_eq!(
            applied_lines(&spec(), &Ok(first))[1],
            "host: scanned for the first time, nothing to compare."
        );
        // A verified action whose plan could not be made again to look for its reinstall.
        let unplanned = Applied {
            outcome: outcome(ActionState::Verified, Some(0), None),
            scan: Some(Ok(scanned(&report, None))),
            reinstall: Err("invalid policy file p".into()),
        };
        assert_eq!(
            applied_lines(&spec(), &Ok(unplanned))[2],
            "No reinstall is offered: steward could not plan again: invalid policy file p"
        );
        // An error says itself what happened: before the start nothing ran, after it the
        // command may have.
        assert_eq!(
            applied_lines(&spec(), &Err("another steward action is running".into())),
            ["Not completed: another steward action is running"]
        );
        let after = "the command may have run (steward reached its start at x), but steward \
                     could not record how it ended";
        assert_eq!(
            applied_lines(&spec(), &Err(after.into())),
            [format!("Not completed: {after}")]
        );
    }

    /// History lines are runs: an id recurs, and each approval starts a new run of it.
    #[test]
    fn the_history_lists_runs_newest_first_and_filters_by_their_newest_state() {
        use ActionState::*;
        let with = |mut e: ActionEvent, code: Option<i32>, ms: Option<i64>, detail: &str| {
            e.exit_code = code;
            e.duration_ms = ms;
            e.detail = Some(detail.into());
            e
        };
        let events = [
            with(
                row("a", Approved, 60_000, "host"),
                None,
                None,
                "approved with --yes",
            ),
            with(
                row("a", Refused, 120_000, "host"),
                None,
                None,
                "semver is at 7.6.1",
            ),
            row("b", Approved, 180_000, "wsl:Ubuntu"),
            row("b", Started, 240_000, "wsl:Ubuntu"),
            with(
                row("b", Verified, 300_000, "wsl:Ubuntu"),
                Some(0),
                Some(1000),
                "ok",
            ),
            with(
                row("a", Approved, 360_000, "host"),
                None,
                None,
                APPROVED_HERE,
            ),
            row("a", Started, 420_000, "host"),
            with(
                row("a", Failed, 480_000, "host"),
                Some(1),
                Some(2000),
                "exit 1: E404",
            ),
            row("c", Approved, 540_000, "host"),
            with(
                row("c", Interrupted, 600_000, "host"),
                None,
                None,
                "steward stopped",
            ),
            row("d", Approved, 660_000, "host"),
            row("d", Started, 720_000, "host"),
            // Another steward's action, then the recovery of d: rows of two runs interleave.
            row("e", Approved, 780_000, "host"),
            with(
                row("d", Interrupted, 840_000, "host"),
                None,
                None,
                "steward stopped while the command ran",
            ),
            row("e", Refused, 900_000, "host"),
            row("f", Approved, 960_000, "host"),
            row("f", Started, 1_020_000, "host"),
        ];
        let both = ["host".to_string(), "wsl:Ubuntu".to_string()];
        let runs = |sel: &[String], f| -> Vec<(String, Vec<ActionState>)> {
            history_lines(&events, sel, f)
                .into_iter()
                .map(|l| (l.action_id, l.states.iter().map(|s| s.0).collect()))
                .collect()
        };
        let all = runs(&both, HistoryFilter::All);
        let s = |id: &str, states: &[ActionState]| (id.to_string(), states.to_vec());
        assert_eq!(
            all,
            [
                s("f", &[Approved, Started]),
                s("e", &[Approved, Refused]),
                s("d", &[Approved, Started, Interrupted]),
                s("c", &[Approved, Interrupted]),
                s("a", &[Approved, Started, Failed]),
                s("b", &[Approved, Started, Verified]),
                s("a", &[Approved, Refused]),
            ]
        );
        assert_eq!(
            runs(&both, HistoryFilter::Failed),
            [s("a", &[Approved, Started, Failed])]
        );
        assert_eq!(
            runs(&both, HistoryFilter::Refused),
            [s("e", &[Approved, Refused]), s("a", &[Approved, Refused])]
        );
        assert_eq!(
            runs(&both, HistoryFilter::Verified),
            [s("b", &[Approved, Started, Verified])]
        );
        assert_eq!(
            runs(&both, HistoryFilter::Interrupted),
            [
                s("d", &[Approved, Started, Interrupted]),
                s("c", &[Approved, Interrupted])
            ]
        );
        assert_eq!(
            runs(&both, HistoryFilter::Open),
            [s("f", &[Approved, Started])]
        );
        assert!(runs(&both, HistoryFilter::Cancelled).is_empty());
        let host_only = runs(&["host".to_string()], HistoryFilter::All);
        assert!(host_only.iter().all(|(id, _)| id != "b"), "{host_only:?}");
        assert_eq!(host_only.len(), 6);

        let failed = &history_lines(&events, &both, HistoryFilter::Failed)[0];
        assert_eq!(
            (failed.environment.as_str(), failed.title.as_str()),
            ("host", "npm semver 7.6.2 → 7.6.3")
        );
        assert_eq!(
            failed.text(),
            "approved 1970-01-01 00:06 UTC, started 1970-01-01 00:07 UTC, failed 1970-01-01 \
             00:08 UTC; exit 1; 2.0 s; exit 1: E404"
        );
        let names: Vec<&str> = HistoryFilter::ALL.iter().map(|f| f.name()).collect();
        assert_eq!(
            names,
            [
                "All",
                "Verified",
                "Failed",
                "Interrupted",
                "Refused",
                "Cancelled",
                "Open"
            ]
        );
    }

    #[test]
    fn the_overview_counts_what_awaits_approval_per_environment() {
        let envs = [host(), wsl("Ubuntu", "Running", true)];
        let picked = Selection::All.pick(&envs);
        let mut plan = npm_plan(vec![level(2)], Label::SafeToUpdate);
        plan.actions
            .extend(npm_plan(vec![level(1)], Label::SafeToUpdate).actions);
        plan.reinstalls = vec![
            reinstall_in("wsl:Ubuntu", "rrrrrrrrrrrr", Status::PreparedForApproval),
            reinstall_in("wsl:Ubuntu", "ssssssssssss", Status::Recommended),
        ];
        let plan = Ok(plan);
        let none_refused = HashMap::new();
        let a = awaiting(&plan, &none_refused, &[], &picked);
        assert_eq!(
            (a.answer.as_str(), a.evidence.as_str(), a.page),
            (
                "2 actions",
                "Windows host: 1; WSL · Ubuntu: 1",
                Some(Page::Actions)
            )
        );
        let host_only = Selection::Env("host".into()).pick(&envs);
        let a = awaiting(&plan, &none_refused, &["x: interrupted".into()], &host_only);
        assert_eq!(
            (a.answer.as_str(), a.evidence.as_str()),
            ("1 action", "Windows host: 1. x: interrupted")
        );
        let none = awaiting(&Ok(Plan::default()), &none_refused, &[], &picked);
        assert_eq!(
            (none.answer.as_str(), none.evidence.as_str()),
            ("None", "Nothing is prepared for approval")
        );
        let refused = awaiting(
            &Err("steward refuses to plan: x".into()),
            &none_refused,
            &[],
            &picked,
        );
        assert_eq!(
            (
                refused.answer.as_str(),
                refused.evidence.as_str(),
                refused.page
            ),
            (
                "Not planned",
                "steward refuses to plan: x",
                Some(Page::Actions)
            )
        );
        // The count stays; its detail says how many of them cannot run now.
        // The host's action cannot run now, the distro's reinstall can; a recommended one never
        // counts.
        let id = plan.as_ref().unwrap().actions[0].id.clone();
        let reinstall = Plan {
            reinstalls: vec![reinstall_in(
                "host",
                "rrrrrrrrrrrr",
                Status::PreparedForApproval,
            )],
            environments: vec![("host".into(), 0)],
            ..Plan::default()
        };
        let ready = apply::prepare(&reinstall, &updates_of(Vec::new()), "rrrrrrrrrrrr", 0)
            .map_err(|e| e.to_string());
        assert!(ready.is_ok());
        let old = || Err::<Prepared, String>("old answers".into());
        let refusing = HashMap::from([
            (id, old()),
            ("rrrrrrrrrrrr".to_string(), ready),
            ("ssssssssssss".to_string(), old()),
        ]);
        let a = awaiting(&plan, &refusing, &[], &picked);
        assert_eq!(
            (a.answer.as_str(), a.evidence.as_str()),
            (
                "2 actions",
                "Windows host: 1; WSL · Ubuntu: 1. 1 cannot run now; see Actions"
            )
        );
        let a = awaiting(&plan, &refusing, &[], &host_only);
        assert_eq!(a.evidence, "Windows host: 1. 1 cannot run now; see Actions");
        let ubuntu = Selection::Env("wsl:Ubuntu".into()).pick(&envs);
        let a = awaiting(&plan, &refusing, &[], &ubuntu);
        assert_eq!(
            a.evidence, "WSL · Ubuntu: 1",
            "the host's action is not selected"
        );

        // It says how many of the prepared actions in the selection an authorization covers.
        let mut covered = npm_plan(vec![level(2)], Label::SafeToUpdate);
        covered
            .actions
            .extend(npm_plan(vec![level(1)], Label::SafeToUpdate).actions);
        for a in &mut covered.actions {
            a.authorization = Some(authorize::Authorized {
                id: "aaaaaaaaaaaa".into(),
                text: "host npm semver".into(),
            });
        }
        let covered = Ok(covered);
        let a = awaiting(&covered, &none_refused, &[], &picked);
        assert_eq!(
            a.evidence,
            "Windows host: 1. Covered by an authorization: 1; `steward maintain` in a terminal \
             runs those after one yes for the list"
        );
        let a = awaiting(&covered, &none_refused, &[], &ubuntu);
        assert_eq!(a.evidence, "Nothing is prepared for approval");
    }

    #[test]
    fn each_authorization_lists_what_it_covers_or_why_not() {
        let mut plan = npm_plan(vec![level(2)], Label::SafeToUpdate);
        plan.actions[0].target = "7.7.0".into();
        let id = plan.actions[0].id.clone();
        const NOW: i64 = 1_797_000_000_000;
        let entry = |id: &str, expires: i64| authorize::Authorization {
            id: id.into(),
            created: format_utc(NOW - 86_400_000),
            expires: format_utc(expires),
            environment: "host".into(),
            manager: actions::Manager::Npm,
            package: Some("semver".into()),
            labels: vec![Label::SafeToUpdate],
        };
        let auths = Authorizations {
            list: vec![
                entry("aaaaaaaaaaaa", NOW + 1000),
                entry("bbbbbbbbbbbb", NOW),
            ],
            exists: true,
        };
        let lines = authorization_lines(&auths, Some(&plan), NOW);
        let shown: Vec<(&str, Vec<String>)> = lines
            .iter()
            .map(|l| (l.text.as_str(), l.actions.clone()))
            .collect();
        let text = |id: &str, state: &str, until: i64| {
            format!(
                "{id} ({state}): host npm semver; Safe to update; at most a minor-version jump; \
                 until {}",
                format_utc(until)
            )
        };
        assert_eq!(
            shown,
            [
                (
                    text("aaaaaaaaaaaa", "active", NOW + 1000).as_str(),
                    vec![format!("{id} host npm semver 7.6.2 → 7.7.0: covered")]
                ),
                (
                    text("bbbbbbbbbbbb", "expired", NOW).as_str(),
                    vec![format!(
                        "{id} host npm semver 7.6.2 → 7.7.0: not covered: the authorization \
                         expired at {}",
                        format_utc(NOW)
                    )]
                ),
            ]
        );
        // Without a plan, the entries alone.
        let alone = authorization_lines(&auths, None, NOW);
        assert_eq!(alone.len(), 2);
        assert!(alone.iter().all(|l| l.actions.is_empty()));
    }

    /// Open actions are named unless this window runs one; an interrupted one until its
    /// environment is scanned again (both scanned at 1,000,000 here).
    #[test]
    fn doubtful_actions_are_named_until_a_scan_or_an_end_settles_them() {
        use ActionState::*;
        let envs = [
            host(),
            wsl("Ubuntu", "Running", true),
            wsl("Debian", "Stopped", false),
        ];
        let picked = Selection::All.pick(&envs);
        let history = [
            row("x", Approved, 5, "host"),
            row("x", Started, 6, "host"),
            row("x", Interrupted, 2_000_000, "host"),
            row("y", Approved, 7, "wsl:Ubuntu"),
            row("y", Interrupted, 999_999, "wsl:Ubuntu"),
            row("e", Approved, 8, "wsl:Ubuntu"),
            row("e", Interrupted, 1_000_000, "wsl:Ubuntu"),
            row("n", Approved, 9, "wsl:Debian"),
            row("n", Interrupted, 10, "wsl:Debian"),
            row("z", Interrupted, 2_000_000, "host"),
            row("z", Approved, 2_000_001, "host"),
        ];
        let unfinished = [row("z", Approved, 2_000_001, "host")];
        let notes = action_notes(&history, &unfinished, false, &picked);
        assert_eq!(
            notes,
            [
                "z (semver 7.6.2 → 7.6.3, Windows host): open: running in another steward, or \
                 left by one that stopped",
                "x (semver 7.6.2 → 7.6.3, Windows host): interrupted; its state is unknown \
                 until the next scan",
                "n (semver 7.6.2 → 7.6.3, WSL · Debian): interrupted; its state is unknown \
                 until the next scan",
            ]
        );
        let acting = action_notes(&history, &unfinished, true, &picked);
        assert_eq!(acting.len(), 2, "this window's own action is not in doubt");
        assert!(acting.iter().all(|n| !n.contains("open")));
        let ubuntu = Selection::Env("wsl:Ubuntu".into()).pick(&envs);
        assert!(action_notes(&history, &unfinished, false, &ubuntu).is_empty());
    }

    #[test]
    fn each_rule_lists_the_actions_it_decides() {
        let rules = vec![
            policy::Rule {
                manager: Some("npm".into()),
                level: Some(2),
                ..policy::Rule::default()
            },
            level(1),
            policy::Rule {
                environment: Some("host".into()),
                manager: Some("npm".into()),
                package: Some("semver".into()),
                block: Some("pinned".into()),
                ..policy::Rule::default()
            },
        ];
        let policy = Policy {
            rules: rules.clone(),
            exists: true,
        };
        let plan = npm_plan(rules, Label::SafeToUpdate);
        let id = &plan.actions[0].id;
        let (lines, unmatched) = policy_rules(&policy, Some(&plan));
        let shown: Vec<(&str, Vec<String>)> = lines
            .iter()
            .map(|l| (l.text.as_str(), l.actions.clone()))
            .collect();
        assert_eq!(
            shown,
            [
                (
                    "rule 3 (environment + manager + package): environment host, manager npm, \
                     package semver: blocked (pinned)",
                    vec![format!("{id} host npm semver 7.6.2 → 7.6.2.1")]
                ),
                ("rule 1 (manager): manager npm: Level 2", Vec::new()),
                ("rule 2 (global): global: Level 1", Vec::new()),
            ]
        );
        assert_eq!(unmatched, 0);
        // Without a matching rule the action gets the default, and is counted.
        let elsewhere = vec![policy::Rule {
            environment: Some("wsl:Debian".into()),
            level: Some(2),
            ..policy::Rule::default()
        }];
        let plan = npm_plan(elsewhere.clone(), Label::SafeToUpdate);
        let policy = Policy {
            rules: elsewhere,
            exists: true,
        };
        let (lines, unmatched) = policy_rules(&policy, Some(&plan));
        assert!(lines[0].actions.is_empty());
        assert_eq!(unmatched, 1);
        assert_eq!(policy_rules(&policy, None).1, 0);
    }

    /// The plan comes from the settings and policy files as they are, beside the settings file;
    /// an invalid one refuses it, and Approve and run needs answers from the last 24 hours.
    #[test]
    fn load_plans_from_the_files_and_prepares_what_it_may_run() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("steward.db");
        let config = dir.path().join("config.json");
        const NOW: i64 = 1_797_000_000_000;
        let mut store = steward_store::Store::open(&db).unwrap();
        store
            .save_machine(&steward_core::Machine {
                id: "m1".into(),
                identity_stable: true,
                hostname: None,
                hardware: Default::default(),
            })
            .unwrap();
        let mut r = host().latest.unwrap();
        let mut pad = comp("npm:left-pad", ComponentKind::Package, "left-pad", "1.0.0");
        pad.ecosystem = Some("npm".into());
        pad.package_id = Some("left-pad".into());
        pad.scheme = Some(steward_core::version::Scheme::Semver);
        r.components = vec![pad];
        store.save_scan(&r).unwrap();
        // The registry's releases, and OSV.dev listing no advisory for either version.
        let osv = |version: &str| Evidence {
            source: "osv".into(),
            url: steward_online::parse::OSV_BATCH.into(),
            subject: Subject::new("npm", "left-pad", version),
            facts: Facts::Advisories { ids: Vec::new() },
            ..evidence(NOW)
        };
        // The registry also offers 0.9.0, which a verified action replaced with 1.0.0.
        let mut registry = evidence(NOW);
        if let Facts::Releases(r) = &mut registry.facts {
            r.releases.push(Release {
                version: "0.9.0".into(),
                published_ms: Some(NOW - 90 * 86_400_000),
                withdrawn: None,
                runtime: None,
            });
        }
        store
            .save_evidence(&[registry, osv("1.0.0"), osv("1.3.0")])
            .unwrap();
        let verified = ActionEvent {
            key: "npm:left-pad".into(),
            package: "left-pad".into(),
            installed: "0.9.0".into(),
            target: "1.0.0".into(),
            argv: [
                r"C:\bin\left-pad.exe",
                "install",
                "--global",
                "left-pad@1.0.0",
            ]
            .map(String::from)
            .to_vec(),
            ..row("fedcba987654", ActionState::Verified, NOW - 1, "host")
        };
        store.record_action(&verified).unwrap();
        store
            .record_action(&row("0123456789ab", ActionState::Approved, NOW, "host"))
            .unwrap();
        drop(store);
        let (opts, periods) = (CheckOptions::default(), UpdateSettings::default());
        // steward on the Windows host, wherever the test runs.
        let here = Here {
            selector: "host".into(),
            windows: true,
        };
        let read = |now| {
            load(&db, &config, &here, &opts, &periods, now)
                .unwrap()
                .unwrap()
        };

        // No policy file: Level 1, nothing to run.
        let data = read(NOW);
        let plan = data.plan.as_ref().unwrap();
        assert_eq!(
            plan.actions[0].status,
            Status::Recommended,
            "{}",
            plan.actions[0].why
        );
        assert!(data.prepared.is_empty());
        assert!(!data.policy.as_ref().unwrap().exists);
        assert_eq!(data.history.len(), 2);
        assert_eq!(data.unfinished.len(), 1, "approved and nothing after");

        std::fs::write(
            dir.path().join("policies.json"),
            r#"{"rules": [{"level": 2}]}"#,
        )
        .unwrap();
        let data = read(NOW);
        let a = &data.plan.as_ref().unwrap().actions[0];
        assert_eq!(a.status, Status::PreparedForApproval);
        let p = data.prepared[&a.id].as_ref().unwrap();
        assert_eq!(p.spec.target, "1.3.0");
        // Where steward runs decides: from elsewhere the host's action is only recommended.
        let elsewhere = Here {
            selector: "wsl:Elsewhere".into(),
            windows: false,
        };
        let there = load(&db, &config, &elsewhere, &opts, &periods, NOW)
            .unwrap()
            .unwrap();
        let b = &there.plan.as_ref().unwrap().actions[0];
        assert_eq!(b.status, Status::Recommended, "{}", b.why);
        assert!(!there.prepared.contains_key(&b.id));
        assert!(p.disclosure.starts_with(&format!("Action {}:", a.id)));
        assert_eq!(a.authorization, None);
        assert!(!data.authorizations.as_ref().unwrap().exists);
        // An authorization for left-pad covers the minor jump to 1.3.0; the plan names it.
        let auths = dir.path().join("authorizations.json");
        let left_pad = authorize::Authorization {
            id: "aaaaaaaaaaaa".into(),
            created: format_utc(NOW - 86_400_000),
            expires: format_utc(NOW + 29 * 86_400_000),
            environment: "host".into(),
            manager: actions::Manager::Npm,
            package: Some("left-pad".into()),
            labels: vec![Label::SafeToUpdate],
        };
        let file = serde_json::json!({ "authorizations": [left_pad] });
        std::fs::write(&auths, file.to_string()).unwrap();
        let covered = read(NOW);
        assert!(covered.authorizations.as_ref().unwrap().exists);
        let by = covered.plan.as_ref().unwrap().actions[0]
            .authorization
            .as_ref();
        assert_eq!(by.map(|x| x.id.as_str()), Some("aaaaaaaaaaaa"));
        std::fs::write(&auths, r#"{"authorizations": [{"id": "x"}]}"#).unwrap();
        let broken = read(NOW);
        let e = broken.plan.as_ref().unwrap_err();
        assert!(
            e.starts_with("steward refuses to plan: invalid authorization file"),
            "{e}"
        );
        assert!(
            broken
                .authorizations
                .as_ref()
                .unwrap_err()
                .contains("authorizations.json")
        );
        assert!(broken.prepared.is_empty());
        std::fs::remove_file(&auths).unwrap();
        // The reinstall of what the verified action replaced is prepared too.
        let r = &data.plan.as_ref().unwrap().reinstalls[0];
        assert_eq!(r.status, Status::PreparedForApproval);
        let p = data.prepared[&r.id].as_ref().unwrap();
        assert_eq!(p.reinstall_of.as_deref(), Some("fedcba987654"));
        // Two days later the label holds, but the answers are too old to run it on.
        let later = read(NOW + 2 * 86_400_000);
        let a = &later.plan.as_ref().unwrap().actions[0];
        let why = later.prepared[&a.id].as_ref().unwrap_err();
        assert!(
            why.starts_with("the answers behind this action are from"),
            "{why}"
        );

        // A rule the format does not have: no plan, and both say which file.
        std::fs::write(
            dir.path().join("policies.json"),
            r#"{"rules": [{"levle": 2}]}"#,
        )
        .unwrap();
        let data = read(NOW);
        assert!(data.policy.as_ref().unwrap_err().contains("policies.json"));
        let e = data.plan.as_ref().unwrap_err();
        assert!(
            e.starts_with("steward refuses to plan: invalid policy file"),
            "{e}"
        );
        assert!(data.prepared.is_empty());
        assert!(data.updates.is_ok(), "the labels still show");

        std::fs::write(
            dir.path().join("policies.json"),
            r#"{"rules": [{"level": 2}]}"#,
        )
        .unwrap();
        std::fs::write(&config, "{ not json").unwrap();
        let e = read(NOW).plan.unwrap_err();
        assert!(e.contains("invalid settings file"), "{e}");
    }
}
