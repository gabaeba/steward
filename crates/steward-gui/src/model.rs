//! What the window shows, without GPUI: the data read from the store, the environment
//! selection, the overview answers, the attention list, inventory filtering and sorting,
//! the change groups, the updates and what a check is about, and the settings changes behind
//! the controls. Unit-tested.

use std::path::Path;

use anyhow::{Context, Result};
use steward_app::check::{CheckOptions, CheckReport};
use steward_app::settings::{
    MAX_WAIT_DAYS, OpenOn, Settings, Stopped, UpdateSettings, WslScan, WslSettings,
};
use steward_app::update::{self, Asset, Kind, Latest, Report};
use steward_app::updates::{Confidence, Judged, Label, Updates, same_update};
use steward_app::{ScanOptions, ScanResult};
use steward_core::diff::{Changes, Direction, diff};
use steward_core::text::{format_day, format_utc};
use steward_core::{
    Capability, CapabilityStatus, Component, ComponentKind, EnvKind, Environment, Finding,
    ScanReport, Severity,
};
use steward_discovery::wsl::Disposition;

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
}

/// Reads everything the window shows. `None` when there is no database yet. `opts` and
/// `periods` come from the settings: the labels depend on them.
pub fn load(
    db: &Path,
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
    Environments,
    Inventory,
    Changes,
    Updates,
    Health,
    Settings,
}

impl Page {
    pub const SECTIONS: [Page; 6] = [
        Page::Overview,
        Page::Environments,
        Page::Inventory,
        Page::Changes,
        Page::Updates,
        Page::Health,
    ];

    /// Name in the sidebar and in accessible names.
    pub fn name(self) -> &'static str {
        match self {
            Page::Overview => "Overview",
            Page::Environments => "Environments",
            Page::Inventory => "Inventory",
            Page::Changes => "Changes",
            Page::Updates => "Updates",
            Page::Health => "Health",
            Page::Settings => "Settings",
        }
    }

    /// Heading of the page.
    pub fn title(self) -> &'static str {
        match self {
            Page::Overview => "Overview",
            Page::Environments => "Machines and environments",
            Page::Inventory => "Software inventory",
            Page::Changes => "Changes since last scan",
            Page::Updates => "Updates and recommendations",
            Page::Health => "System health",
            Page::Settings => "Settings",
        }
    }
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

    pub fn selector(&self) -> &str {
        match self {
            Selection::All => "all",
            Selection::Env(s) => s,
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
    format!("{:.1} GiB", bytes as f64 / (1u64 << 30) as f64)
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

/// One environment card on the Environments page.
pub struct Card {
    pub kind: &'static str,
    pub name: String,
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
            name: env_name(e),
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
        name: env_name(e),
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
    /// Where the evidence is; `None` for questions later milestones answer.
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
            Some(Page::Environments),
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
            Some(Page::Environments),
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
    out.push(answer(
        "Has performance regressed?",
        "Not tracked",
        "Performance history arrives in Phase 4",
        None,
    ));
    out.push(answer(
        "Actions awaiting approval?",
        "None",
        "Actions and approvals arrive in Phase 3",
        None,
    ));
    out
}

/// One line of "Needs your attention".
#[derive(Debug, Clone, PartialEq)]
pub struct Attention {
    pub label: &'static str,
    pub text: String,
    pub env: String,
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
                    text: f.summary.clone(),
                    env: env_title(e),
                },
            ));
        }
        for c in e.failed() {
            let mut text = format!("{} could not run", c.id);
            if let Some(d) = &c.detail {
                text.push_str(&format!(": {d}"));
            }
            out.push((
                1,
                Attention {
                    label: "Failed",
                    text,
                    env: env_title(e),
                },
            ));
        }
    }
    out.sort_by_key(|(rank, _)| *rank);
    out.into_iter().map(|(_, a)| a).collect()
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

/// Changes of one environment, latest scan against the previous one.
#[derive(Debug, Clone, PartialEq)]
pub struct ChangeGroup {
    pub env: String,
    pub when: String,
    /// (label, text).
    pub lines: Vec<(&'static str, String)>,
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
                    env,
                    when: when.into(),
                    lines: Vec::new(),
                    more: 0,
                };
            };
            let mut lines = Vec::new();
            if let Some(os) = &c.os {
                lines.push(("OS", format!("{} → {}", os.from, os.to)));
            }
            let item = |x: &Component| {
                format!(
                    "{} {} ({})",
                    x.name,
                    x.version.as_deref().unwrap_or("?"),
                    x.source
                )
            };
            lines.extend(c.added.iter().map(|x| ("Added", item(x))));
            lines.extend(c.removed.iter().map(|x| ("Removed", item(x))));
            lines.extend(c.changed.iter().map(|x| {
                let label = match x.direction {
                    Direction::Upgrade => "Upgrade",
                    Direction::Downgrade => "Downgrade",
                    Direction::Equivalent => "Equivalent",
                    Direction::Unknown => "Changed",
                };
                (
                    label,
                    format!(
                        "{}: {} → {} ({})",
                        x.name,
                        x.from.as_deref().unwrap_or("?"),
                        x.to.as_deref().unwrap_or("?"),
                        x.source
                    ),
                )
            }));
            if c.is_empty() {
                lines.push(("No changes", "Nothing was added, removed or changed".into()));
            }
            lines.extend(
                c.not_compared
                    .iter()
                    .map(|n| ("Not compared", format!("{}: {}", n.source, n.reason))),
            );
            let more = lines.len().saturating_sub(MAX_CHANGE_LINES);
            lines.truncate(MAX_CHANGE_LINES);
            ChangeGroup {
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
    if parts.is_empty() {
        return None;
    }
    let envs: Vec<&str> = names
        .iter()
        .filter(|(sel, _)| needing.iter().any(|i| i.report.environment == *sel))
        .map(|(_, name)| name.as_str())
        .collect();
    Some(format!("{}: {}", parts.join(", "), envs.join(", ")))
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
        let what = if j.report.ecosystem == "deb" {
            "packages"
        } else {
            "installs"
        };
        s.push_str(&format!(" ({installs} {what})"));
    }
    s
}

/// Accessible name of an update group: `Update deb vim 2:9.1.2141-1ubuntu4.9 in wsl:Ubuntu-26.04`.
pub fn update_control_name(j: &Judged) -> String {
    format!("Update {} in {}", update_name(j), j.report.environment)
}

/// When the newest stored answer was retrieved; `None` when nothing was ever checked.
pub fn last_answer_ms(u: &Updates) -> Option<i64> {
    u.evidence.values().map(|e| e.retrieved_at_ms).max()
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
            ". steward {} is available: see Settings, Updates",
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

/// Why Install cannot start now: a scan, an online check or a deletion is running or open.
pub fn install_refused(scanning: bool, check_open: bool, deleting: bool) -> Option<&'static str> {
    if scanning {
        Some("Wait for the scan to finish before installing.")
    } else if check_open {
        Some("Wait for the online check to finish, or close its list, before installing.")
    } else if deleting {
        Some("Wait for the deletion to finish before installing.")
    } else {
        None
    }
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
                }],
                repository: None,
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
        assert!(a[6..].iter().all(|x| x.page.is_none()), "later phases");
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
        assert_eq!(lines[1].text, "packages.npm could not run: exit 1");
        assert_eq!(lines[1].env, "WSL · Ubuntu");

        let only_host = Selection::Env("host".into()).pick(&envs);
        assert_eq!(overview(&only_host, None)[0].answer, "Mostly");
        assert_eq!(
            overview(&only_host, None)[0].evidence,
            "1 finding; nothing at warning level"
        );
        assert_eq!(attention(&only_host).len(), 1);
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
        let labels: Vec<_> = groups[0].lines.iter().map(|l| l.0).collect();
        assert_eq!(labels, ["Removed", "Upgrade", "Not compared"]);
        assert_eq!(groups[0].lines[1].1, "git: 2.55.0 → 2.56.0 (tools)");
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
        assert!(stopped_to_ask(&s, &envs).is_empty(), "skip by default");
        s.wsl.stopped = Stopped::Ask;
        assert_eq!(stopped_to_ask(&s, &envs), ["Debian"]);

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
    }

    #[test]
    fn load_reads_the_store_and_marks_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("steward.db");
        const NOW: i64 = 1_797_000_000_000;
        let (opts, periods) = (CheckOptions::default(), UpdateSettings::default());
        let read = |db: &Path| load(db, &opts, &periods, NOW).unwrap();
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
        assert_eq!(last_answer_ms(u), Some(NOW));
        let mut excluding = opts.clone();
        excluding.exclude = vec!["left-pad".into()];
        let data2 = load(&db, &excluding, &periods, NOW).unwrap().unwrap();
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

        // Only the distro was checked online: the host's answers must not claim "None".
        let mut only_distro = u.items.clone();
        for i in only_distro
            .iter_mut()
            .filter(|i| i.report.environment == "host")
        {
            i.answered_ms = None;
        }
        let only_distro = updates_of(only_distro);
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

    #[test]
    fn an_update_waits_for_scans_checks_and_deletions() {
        assert_eq!(install_refused(false, false, false), None);
        assert!(
            install_refused(true, false, false)
                .unwrap()
                .contains("scan")
        );
        assert!(
            install_refused(false, true, false)
                .unwrap()
                .contains("online check")
        );
        assert!(
            install_refused(false, false, true)
                .unwrap()
                .contains("deletion")
        );
    }

    #[test]
    fn a_check_names_a_newer_steward() {
        let mut r = CheckReport {
            items: Vec::new(),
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
             Settings, Updates."
        );
        r.steward = Some(Latest::UpToDate {
            version: update::INSTALLED.into(),
        });
        assert!(!check_summary(&r).contains("available"));
    }
}
