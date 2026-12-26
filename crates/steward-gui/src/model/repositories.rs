//! What the Repositories page shows (ADR-034): the registered repositories with their findings, and of the
//! one that is opened its packages and their updates. Everything comes from `repositories.json` and the
//! store, through the functions the commands use. It looks at no repository, contacts nothing and,
//! except for a mark, writes nothing.

use std::collections::HashSet;
use std::path::Path;

use anyhow::{Result, bail};
use steward_app::check::{self, CheckOptions, ItemReport, Plan};
use steward_app::dependencies::{self, Chosen};
use steward_app::health::{self, RepositoryHealth};
use steward_app::repos::{self, Outcome, PROFESSIONAL, Repositories, Repository};
use steward_app::settings::{Settings, UpdateSettings};
use steward_app::updates::{self, Judged, RepositoryUpdates, Rest};
use steward_core::Finding;
use steward_core::evidence::Facts;
use steward_core::repo::{Manager, Origin, Package, Project, Reading, Show, Use, alike, places};
use steward_store::{Store, StoredReading};

use super::{Selection, ago, attention_counts, capitalized, plural, utc};

/// What to read besides the findings of every repository, which the Overview and the sidebar need too.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Want {
    /// The page is open: what of the updates of each repository needs attention.
    pub updates: bool,
    /// The repository that is opened, by name: its packages and all of its updates.
    pub opened: Option<String>,
}

/// `repositories.json` with what is stored of each entry.
pub struct Registered {
    /// In the order of the file.
    pub list: Vec<Row>,
    /// `None` also when the file has no such entry any more.
    pub opened: Option<Opened>,
}

/// Why the page has nothing to show.
#[derive(Debug)]
pub enum Trouble {
    /// `repositories.json` is invalid, or cannot be read.
    File(String),
    Database(String),
}

impl Trouble {
    /// What is wrong, and what that means.
    pub fn words(&self) -> (String, &'static str) {
        match self {
            Trouble::File(why) => (
                capitalized(why),
                "Nothing is shown of any repository until this is put right, and nothing about one is sent. \
                 Everything else in steward keeps working.",
            ),
            Trouble::Database(why) => (
                capitalized(why),
                "What steward read of your repositories is in its database. Nothing was changed.",
            ),
        }
    }
}

/// One registered repository.
#[derive(Debug, PartialEq)]
pub struct Row {
    pub entry: Repository,
    pub state: State,
    /// With [`Want::updates`]: `1 security update recommended` when there is something, or why the updates cannot be
    /// judged.
    pub updates: std::result::Result<Option<String>, String>,
}

#[derive(Debug, PartialEq)]
pub enum State {
    /// Professional without `read_offline`.
    NotAllowed,
    NeverRead,
    Read(Box<RepositoryHealth>),
    /// What is stored of it cannot be used.
    Failed(String),
}

/// The repository that is opened, when it was read.
pub struct Opened {
    pub read: StoredReading,
    /// Its packages judged from the stored answers, or why they cannot be.
    pub updates: std::result::Result<RepositoryUpdates, String>,
}

/// Reads what the page shows. The store is opened without `repos::store`, so looking deletes nothing;
/// `Repositories::last` leaves out what no entry allows.
pub fn load(
    db: &Path,
    config: &Path,
    want: &Want,
    opts: &CheckOptions,
    periods: &UpdateSettings,
    now_ms: i64,
) -> std::result::Result<Registered, Trouble> {
    let repos = Repositories::load(&repos::path(config));
    let repos = repos.map_err(|e| Trouble::File(format!("{e:#}")))?;
    let store = match db.exists() && !repos.list.is_empty() {
        true => Some(steward_app::open_existing(db)),
        false => None,
    };
    let store = store.transpose();
    let store = store.map_err(|e| Trouble::Database(format!("{e:#}")))?;
    // One at a time: `choose` fails for all it is asked about when it fails for one.
    let judged = |store: &Store, name: &str| -> Result<RepositoryUpdates> {
        let named = dependencies::choose(config, store, &[name.to_string()], opts)?;
        updates::repository_updates(store, named, opts, periods, now_ms)
    };
    let mut out = Registered {
        list: Vec::new(),
        opened: None,
    };
    for entry in &repos.list {
        let is_open = want.opened.as_ref() == Some(&entry.name);
        let (state, read) = match repos.last(store.as_ref(), entry) {
            _ if !entry.readable() => (State::NotAllowed, None),
            Ok(None) => (State::NeverRead, None),
            Err(e) => (State::Failed(format!("{e:#}")), None),
            Ok(Some(read)) => match health::of_repository(&repos, store.as_ref(), &entry.name) {
                Ok(h) => (State::Read(Box::new(h)), Some(read)),
                Err(e) => (State::Failed(format!("{e:#}")), None),
            },
        };
        let mut updates = Ok(None);
        if let (Some(read), Some(store)) = (read, &store)
            && (want.updates || is_open)
        {
            let mut found = judged(store, &entry.name).map_err(|e| format!("{e:#}"));
            match &mut found {
                Ok(u) => {
                    updates = Ok(attention_counts(&u.items.iter().collect::<Vec<_>>()));
                    drop_what_is_not_shown(u);
                }
                Err(why) => updates = Err(why.clone()),
            }
            if is_open {
                out.opened = Some(Opened {
                    read,
                    updates: found,
                });
            }
        }
        out.list.push(Row {
            entry: entry.clone(),
            state,
            updates,
        });
    }
    Ok(out)
}

/// Every stored answer comes with the judged packages. Only those that are cited are shown, and the
/// records of the advisories that are named.
fn drop_what_is_not_shown(u: &mut RepositoryUpdates) {
    let reports = || u.items.iter().map(|j| &j.report);
    let cited: HashSet<i64> = reports().flat_map(|r| &r.evidence).map(|c| c.id).collect();
    let named = |r: &'_ ItemReport| -> Vec<String> {
        let lists = [&r.advisories, &r.fixed_by_newer, &r.added_by_newer];
        lists.into_iter().flatten().flatten().cloned().collect()
    };
    let named: HashSet<String> = reports().flat_map(named).collect();
    u.evidence.retain(|id, e| {
        cited.contains(id) || matches!(&e.facts, Facts::Advisory(a) if named.contains(&a.id))
    });
}

impl Registered {
    pub fn find(&self, name: &str) -> Option<&Row> {
        self.list.iter().find(|r| r.entry.name == name)
    }

    /// The repositories of the selected environments.
    pub fn pick(&self, sel: &Selection) -> Vec<&Row> {
        self.list.iter().filter(|r| r.shown(sel)).collect()
    }

    /// How many findings are open in the selected environments.
    pub fn findings(&self, sel: &Selection) -> usize {
        self.pick(sel).iter().map(|r| r.findings()).sum()
    }

    /// The Overview's row: `2 findings in shop and api`, or nothing.
    pub fn attention(&self, sel: &Selection) -> Option<String> {
        const NAMED: usize = 3;
        let rows = self.pick(sel);
        let with: Vec<&str> = rows
            .iter()
            .filter(|r| r.findings() > 0)
            .map(|r| r.entry.name.as_str())
            .collect();
        let n = self.findings(sel);
        let names = match with.len() {
            0 => return None,
            1..=NAMED => with.join(", "),
            all => format!("{} and {} more", with[..NAMED].join(", "), all - NAMED),
        };
        Some(format!("{} in {names}", plural(n, "finding", "findings")))
    }
}

impl Row {
    pub fn shown(&self, sel: &Selection) -> bool {
        match sel {
            Selection::All => true,
            Selection::Env(s) => self.entry.environment.eq_ignore_ascii_case(s),
        }
    }

    pub fn health(&self) -> Option<&RepositoryHealth> {
        match &self.state {
            State::Read(h) => Some(h),
            _ => None,
        }
    }

    fn findings(&self) -> usize {
        self.health().map_or(0, |h| h.findings.len())
    }

    /// The quiet line: `Personal · Windows host · Read 3 h ago`. `env`: its environment's name.
    pub fn about(&self, env: &str, now_ms: i64) -> String {
        let mut out = format!("{} · {env}", capitalized(self.entry.kind.as_str()));
        if let Some(h) = self.health() {
            out.push_str(&format!(" · Read {}", ago(now_ms, h.read_at_ms)));
        }
        out
    }

    /// The words at the end of its row, and whether they ask for something.
    pub fn status(&self) -> (bool, String) {
        let h = match &self.state {
            State::NotAllowed => return (false, "Not read".into()),
            State::NeverRead => return (false, "Not read yet".into()),
            State::Failed(_) => return (true, "Cannot be shown".into()),
            State::Read(h) => h,
        };
        let findings = Some(h.findings.len()).filter(|n| *n > 0);
        let findings = findings.map(|n| plural(n, "finding", "findings"));
        let updates = match &self.updates {
            Ok(updates) => updates.clone(),
            Err(_) => Some("updates cannot be judged".into()),
        };
        let asks: Vec<String> = findings.into_iter().chain(updates).collect();
        if !asks.is_empty() {
            return (true, capitalized(&asks.join(" · ")));
        }
        let quiet = match (h.not_known.is_empty(), compared(h)) {
            (true, _) => "No open findings",
            (false, true) => "Not everything is known",
            (false, false) => "Not compared",
        };
        (false, quiet.into())
    }

    /// When it was read and its environment scanned.
    pub fn times(&self, env: &str, now_ms: i64) -> Option<String> {
        let h = self.health()?;
        let when = |ms: i64| format!("{} ({})", utc(ms), ago(now_ms, ms));
        Some(match h.scanned_at_ms {
            Some(ms) => format!("Read {}. {env} scanned {}.", when(h.read_at_ms), when(ms)),
            None => format!("Read {}. {env} never scanned.", when(h.read_at_ms)),
        })
    }

    /// Why something is not known, as a sentence: the commands start some with the environment's selector.
    pub fn reason(&self, why: &str, env: &str) -> String {
        match why.strip_prefix(&self.entry.environment) {
            Some(rest) => format!("{env}{rest}"),
            None => capitalized(why),
        }
    }

    /// Why there is nothing to show of it: a title and what to do.
    pub fn nothing(&self) -> Option<(&'static str, String)> {
        Some(match &self.state {
            State::Read(_) => return None,
            State::NotAllowed => (
                "steward does not read it",
                format!(
                    "{}. steward does not look at its folder.",
                    capitalized(PROFESSIONAL)
                ),
            ),
            State::NeverRead => (
                "Not read yet",
                "Read opens the manifests, the lock files, the files that name versions of tools, the \
                 workflows and actions of GitHub Actions, Dockerfiles and Compose files in this folder, and \
                 nothing else. It is offline, runs nothing and changes nothing there."
                    .into(),
            ),
            State::Failed(why) => ("What is stored of it cannot be shown", why.clone()),
        })
    }
}

/// Whether there was something to compare with: a scan, and a reading that knows what is asked for.
fn compared(h: &RepositoryHealth) -> bool {
    h.demands.is_some() && h.scanned_at_ms.is_some()
}

/// The parts of an opened repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Findings,
    Updates,
    Packages,
}

impl View {
    pub const ALL: [View; 3] = [View::Findings, View::Updates, View::Packages];

    pub fn name(self) -> &'static str {
        match self {
            View::Findings => "Findings",
            View::Updates => "Updates",
            View::Packages => "Packages",
        }
    }
}

/// The open findings, the most severe first.
pub fn by_severity(h: &RepositoryHealth) -> Vec<&Finding> {
    let mut all: Vec<&Finding> = h.findings.iter().collect();
    all.sort_by_key(|f| std::cmp::Reverse(f.severity));
    all
}

/// What to say when no finding is open, never more than the comparison does.
pub fn no_findings(h: &RepositoryHealth) -> (&'static str, String) {
    if let Some(text) = h.fine() {
        return ("No findings", text.into());
    }
    if !compared(h) && h.expected.is_empty() {
        return ("Not compared", "What is missing for it is below.".into());
    }
    let mut why = match h.expected.is_empty() {
        true => "Nothing was found in what could be compared.",
        false => "Everything the comparison found is marked as expected. It shows here again when it changes.",
    }
    .to_string();
    if !h.not_known.is_empty() {
        why.push_str(" What is not known is below.");
    }
    ("No open findings", why)
}

/// The lines one block shows, and what to say about the others.
pub fn first_lines(all: &[String]) -> (&[String], Option<String>) {
    match all.len().checked_sub(super::MAX_CHANGE_LINES) {
        None | Some(0) => (all, None),
        Some(more) => (
            &all[..super::MAX_CHANGE_LINES],
            Some(format!("and {more} more, which the command line lists")),
        ),
    }
}

/// What the repository asks for, the demands for the same together: `node >=22`, and where.
pub fn demands(h: &RepositoryHealth) -> Vec<(String, String)> {
    let all = h.demands.as_deref().unwrap_or_default();
    alike(all)
        .iter()
        .map(|a| (a[0].text(), places(a)))
        .collect()
}

/// A line of the packages' list: a project, or one of its packages, by position.
pub type Line = (usize, Option<usize>);

/// The packages `show` lists whose name has `search` in it, each project before its own. While something
/// is searched for, projects without a match are left out.
pub fn lines(r: &Reading, show: Show, search: &str) -> Vec<Line> {
    let mut out = Vec::new();
    for (n, p) in r.projects.iter().enumerate() {
        let listed = p.listed(show, search);
        if listed.is_empty() && !search.is_empty() {
            continue;
        }
        out.push((n, None));
        out.extend(listed.into_iter().map(|i| (n, Some(i))));
    }
    out
}

/// The filters of the packages, with their names.
pub const SHOWS: [(Show, &str); 4] = [
    (Show::Direct, "Direct"),
    (Show::Indirect, "Indirect"),
    (Show::All, "All"),
    (Show::Several, "In several versions"),
];

/// How many packages each of [`SHOWS`] lists.
pub fn counts(r: &Reading, search: &str) -> [usize; 4] {
    SHOWS.map(|(show, _)| {
        r.projects
            .iter()
            .map(|p| p.listed(show, search).len())
            .sum()
    })
}

/// A folder of the repository, in words.
pub fn folder(dir: &str) -> &str {
    match dir {
        "." => "Top folder",
        dir => dir,
    }
}

/// `packages/web: ^1.2.0 (normal)`.
pub fn used(u: &Use) -> String {
    format!("{}: {}", folder(&u.member), u.text())
}

/// `cargo · Cargo.lock (format 4) · 782 packages, 66 direct`.
pub fn project_about(p: &Project) -> String {
    format!(
        "{} · {} · {}",
        p.manager.as_str(),
        p.lock_text(),
        p.counted()
    )
}

/// Its version, or what its file names in the place of one.
pub fn version(p: &Package) -> String {
    p.shown().unwrap_or_else(|| "no version".into())
}

/// A name, a value, and whether the value is to be read exactly.
pub type Known = (&'static str, String, bool);

/// Everything about a project, for a dialog.
pub fn project_facts(p: &Project) -> Vec<Known> {
    let members: Vec<&str> = p.members.iter().map(|m| folder(m)).collect();
    let members = match members.as_slice() {
        [] => "None found".into(),
        all => all.join(", "),
    };
    vec![
        ("Project", project_about(p), false),
        (
            if p.manager.by_file() {
                "Files"
            } else {
                "Members"
            },
            members,
            true,
        ),
    ]
}

/// Everything about a package, for a dialog: what its row says, whole, and what the updates say about it.
pub fn package_facts(o: &Opened, project: &Project, p: &Package) -> Vec<Known> {
    let members: Vec<String> = p.used_by.iter().map(used).collect();
    let mut from = match project.manager {
        Manager::GithubActions => "GitHub; no file says whether it is public".into(),
        Manager::Docker if p.origin == Origin::Unnamed => {
            "Docker Hub, or a mirror the Docker service has in its place".into()
        }
        _ => capitalized(p.origin.text()),
    };
    if let Some(own) = p.own(project.manager, &o.read.reading.own_scopes) {
        from.push_str(&format!(", {own}"));
    }
    let mut out = vec![
        match &p.reference {
            // Whole, unlike in its row.
            Some(named) => (
                "Version",
                format!("Not known; the file names {named}"),
                false,
            ),
            None => ("Version", version(p), true),
        },
        match members.is_empty() {
            true => ("Asked for by", "Only by other packages".into(), false),
            false => ("Asked for by", members.join("\n"), true),
        },
        ("From", from, false),
        (
            "Project",
            format!("{} · {}", folder(&project.dir), project_about(project)),
            false,
        ),
    ];
    let Ok(u) = &o.updates else {
        return out;
    };
    if let Some(why) = chosen(u).and_then(|c| c.why_not_asked(project, p)) {
        out.push((
            "Online check",
            format!("No source is asked about it: {why}"),
            false,
        ));
        return out;
    }
    let same = |j: &&Judged| {
        let r = &j.report;
        r.package == p.name
            && r.dependency.as_ref().is_some_and(|d| {
                let named = d.reference.as_ref().unwrap_or(&r.installed);
                d.is_in(project) && p.named() == Some(named)
            })
    };
    if let Some(j) = u.items.iter().find(same) {
        let stands_for = j
            .report
            .dependency
            .as_ref()
            .and_then(|d| d.stands_for.as_ref());
        if let (Some(v), Some(named)) = (stands_for, &p.reference) {
            out[0].1 = format!("{v}, by GitHub's tags; the file names {named}");
        }
        let label = match j.verdict.label {
            Some(l) => l.text(),
            None if updates::is_indirect(&j.report) => {
                "Only other packages need it, so only its advisories are asked for"
            }
            None => "No newer version known",
        };
        out.push(("Updates", label.into(), false));
        out.push((
            "Advisories on this version",
            match updates::locked_advisories(&j.report, &u.evidence).as_deref() {
                None => "Not known".into(),
                Some([]) => "None listed, which is not proof that there is none".into(),
                Some(all) => all.join("\n"),
            },
            false,
        ));
    }
    out
}

/// A package with listed advisories: `lodash 4.17.15`, and each advisory in a line.
pub fn advisories(all: &[&ItemReport], u: &RepositoryUpdates) -> Vec<(String, Vec<String>)> {
    all.iter()
        .map(|r| {
            let lines = updates::locked_advisories(r, &u.evidence).unwrap_or_default();
            (format!("{} {}", r.package, r.installed), lines)
        })
        .collect()
}

/// What the stored answers know about the packages, before the updates themselves.
pub fn answers(u: &RepositoryUpdates, now_ms: i64) -> String {
    match u.items.iter().filter_map(|i| i.answered_ms).min() {
        _ if u.items.is_empty() => "No package a source can be asked about".into(),
        None => "Never checked online, or not in the last 7 days".into(),
        Some(ms) => format!("Oldest answer used {}", ago(now_ms, ms)),
    }
}

/// How many of its packages a source can be asked about, from which reading, and how old that is.
pub fn asked_about(u: &RepositoryUpdates, now_ms: i64) -> String {
    let Some(c) = chosen(u) else {
        return String::new();
    };
    let (direct, others) = c.counts();
    let mut out = match direct + others {
        0 => format!("From {}.", c.reading_text(now_ms)),
        _ => format!(
            "{} its projects ask for and {}, from {}.",
            plural(direct, "package", "packages"),
            plural(others, "other", "others"),
            c.reading_text(now_ms)
        ),
    };
    if let Some(old) = c.old_text(now_ms) {
        out.push_str(&format!(" {old}"));
    }
    out
}

/// What `steward updates --repo` counts without a label.
pub fn rest_lines(rest: &Rest) -> Vec<String> {
    let all = [
        rest.current_text(),
        rest.indirect.text(),
        rest.not_renewed.clone(),
    ];
    let all = all.into_iter().flatten();
    all.map(|l| format!("{}.", capitalized(&l))).collect()
}

/// Who asks for the package of an update group: `same_update` tells several projects with one answer as one.
pub fn asked_for_by(u: &RepositoryUpdates, j: &Judged) -> Vec<String> {
    let same = |i: &&Judged| {
        let (a, b) = (&i.report, &j.report);
        (&a.ecosystem, &a.package, &a.installed) == (&b.ecosystem, &b.package, &b.installed)
            && i.verdict == j.verdict
    };
    let all = u.items.iter().filter(same);
    let all = all.filter_map(|i| i.report.dependency.as_ref());
    all.flat_map(|d| d.used_by.iter().map(used)).collect()
}

/// The one repository of an opened page as `dependencies::choose` gives it.
pub fn chosen(u: &RepositoryUpdates) -> Option<&Chosen> {
    u.named.repositories.first()
}

/// Whether the page offers an online check, or why nothing about the repository is ever sent.
pub fn checkable(o: &Opened) -> std::result::Result<(), &str> {
    match &o.updates {
        Ok(u) => match chosen(u).and_then(|c| c.refused.as_deref()) {
            None => Ok(()),
            Some(why) => Err(why),
        },
        Err(why) => Err(why),
    }
}

/// The list of a check of the one repository `name`, with the options it was made with. As the command
/// does, it takes the settings from their file at that moment: they decide what stays, and right before
/// the first request `check::run` compares them.
pub fn check_list(
    db: &Path,
    config: &Path,
    name: &str,
    now_ms: i64,
) -> Result<(Plan, CheckOptions)> {
    let opts = CheckOptions::from_settings(&Settings::load(config)?, false);
    let store = steward_app::open_existing(db)?;
    let named = dependencies::choose(config, &store, &[name.to_string()], &opts)?;
    if let Some(why) = named.repositories.iter().find_map(|c| c.refused.as_ref()) {
        bail!("nothing of {name} is sent: {why}");
    }
    let plan = check::plan_with(&store, &[], named, &opts, now_ms)?;
    Ok((plan, opts))
}

/// Marks a finding of the repository of `entry` as expected, both as they were shown, or takes the mark back.
pub fn set_expected(
    db: &Path,
    config: &Path,
    entry: &Repository,
    finding: &Finding,
    on: bool,
) -> Result<()> {
    let repos = Repositories::load(&repos::path(config))?;
    let store = steward_app::open_existing(db)?;
    if on {
        health::expect(&repos, Some(&store), entry, &finding.id, Some(finding))
    } else {
        health::unexpect(&repos, Some(&store), entry, &finding.id)
    }
}

/// What the window says when Read failed. The last reading stays, unless no entry allows it any more.
pub fn not_read(name: &str, why: &str) -> String {
    format!("Reading {name} failed, and nothing was stored: {why}")
}

/// How Read ended: what it found, or why the repository was not read.
pub fn read_summary(name: &str, outcome: &Outcome) -> std::result::Result<String, String> {
    match outcome {
        Outcome::Read(s) => {
            let packages = s.reading.projects.iter().map(|p| p.packages.len()).sum();
            Ok(format!(
                "Read {name}: {}, {}.",
                plural(s.reading.projects.len(), "project", "projects"),
                plural(packages, "package", "packages")
            ))
        }
        Outcome::NotAllowed => Err(PROFESSIONAL.into()),
        Outcome::Failed(why) => Err(why.clone()),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

    use super::*;
    use serde_json::{Value, json};
    use std::path::PathBuf;
    use steward_core::evidence::{Advisory, Evidence, EvidenceKind, Release, Releases, Subject};
    use steward_core::repo::{Demand, DemandKind, LeftOut, Lock, Use, UseKind};
    use steward_core::{
        Capability, CapabilityStatus, Component, ComponentKind, Environment, Machine, ScanReport,
        ToolSearch,
    };

    const NOW: i64 = 1_800_000_000_000;
    const HOUR: i64 = 3_600_000;
    #[cfg(windows)]
    const CODE: &str = r"D:\code";
    #[cfg(not(windows))]
    const CODE: &str = "/code";

    struct Setup {
        dir: tempfile::TempDir,
        store: Store,
        entries: Vec<Value>,
    }

    impl Setup {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open(&dir.path().join("steward.db")).unwrap();
            store
                .save_machine(&Machine {
                    id: "m".into(),
                    identity_stable: true,
                    hostname: None,
                    hardware: Default::default(),
                })
                .unwrap();
            let s = Self {
                dir,
                store,
                entries: Vec::new(),
            };
            s.settings(json!({}));
            s.write();
            s
        }

        fn db(&self) -> PathBuf {
            self.dir.path().join("steward.db")
        }

        fn config(&self) -> PathBuf {
            self.dir.path().join("config.json")
        }

        fn settings(&self, check: Value) {
            std::fs::write(self.config(), json!({ "check": check }).to_string()).unwrap();
        }

        fn write(&self) {
            let text = json!({ "repositories": self.entries }).to_string();
            std::fs::write(repos::path(&self.config()), text).unwrap();
        }

        /// Registers `name` in a folder of that name, as `more` says, with what reading it gave.
        fn add(&mut self, name: &str, environment: &str, more: Value, reading: Option<Reading>) {
            let path = match environment {
                "host" => format!("{CODE}{}{name}", std::path::MAIN_SEPARATOR),
                _ => format!("/code/{name}"),
            };
            let mut entry = json!({ "name": name, "environment": environment, "path": path });
            for (k, v) in more.as_object().unwrap() {
                entry[k] = v.clone();
            }
            self.entries.push(entry);
            self.write();
            if let Some(reading) = reading {
                self.store
                    .save_reading(&StoredReading {
                        environment: environment.into(),
                        path,
                        read_at_ms: NOW - 3 * HOUR,
                        reading,
                    })
                    .unwrap();
            }
        }

        /// A scan of the host that found one node.
        fn scan(&mut self, node: &str) {
            let key = "tool:node:/usr/bin/node".to_string();
            let component = Component {
                key: key.clone(),
                kind: ComponentKind::Tool,
                name: "node".into(),
                version: Some(node.into()),
                source: "tools".into(),
                install_hint: None,
                location: Some("/usr/bin/node".into()),
                canonical: None,
                publisher: None,
                ecosystem: None,
                package_id: None,
                package_version: None,
                scheme: None,
                candidate: None,
            };
            self.store
                .save_scan(&ScanReport {
                    environment: Environment::host("m"),
                    started_at_ms: NOW - HOUR,
                    duration_ms: 0,
                    os: None,
                    resources: Default::default(),
                    capabilities: vec![Capability::new("tools", CapabilityStatus::Available)],
                    components: vec![component],
                    findings: Vec::new(),
                    tool_search: Some(ToolSearch {
                        on_path: vec![key],
                        no_answer: Vec::new(),
                    }),
                })
                .unwrap();
        }

        /// npm's answer that `name` has `newest` besides 1.0.0, and OSV's about both versions.
        fn answers(&mut self, name: &str, newest: &str, advisories: &[&str]) {
            let answer = |url: &str, version: &str, facts| Evidence {
                id: 0,
                source: if url == steward_online::parse::OSV_BATCH {
                    "osv".into()
                } else {
                    "npm".into()
                },
                kind: EvidenceKind::ObservedFact,
                url: url.into(),
                subject: Subject::new("npm", name, version),
                facts,
                text: None,
                http_status: 200,
                content_sha256: String::new(),
                etag: None,
                last_modified: None,
                retrieved_at_ms: NOW - HOUR,
                expires_at_ms: NOW + HOUR,
            };
            let release = |v: &str| Release {
                version: v.into(),
                published_ms: Some(NOW - 1_000 * HOUR),
                withdrawn: None,
                runtime: None,
            };
            let covering = advisories
                .iter()
                .map(|id| steward_core::evidence::AdvisoryRef {
                    id: id.to_string(),
                    modified: String::new(),
                });
            let releases = Releases {
                latest: Some(newest.into()),
                releases: vec![release(newest), release("1.0.0")],
                ..Releases::default()
            };
            let osv = steward_online::parse::OSV_BATCH;
            let registry = format!("https://registry.npmjs.org/{name}");
            self.store
                .save_evidence(&[
                    answer(&registry, "", Facts::Releases(releases)),
                    answer(
                        osv,
                        "1.0.0",
                        Facts::Advisories {
                            ids: covering.collect(),
                        },
                    ),
                    answer(osv, newest, Facts::Advisories { ids: Vec::new() }),
                ])
                .unwrap();
        }

        fn load(&self, opened: Option<&str>) -> Registered {
            let want = Want {
                updates: true,
                opened: opened.map(String::from),
            };
            self.want(&want).unwrap()
        }

        fn want(&self, want: &Want) -> std::result::Result<Registered, Trouble> {
            let opts = Settings::load(&self.config()).unwrap();
            let opts = CheckOptions::from_settings(&opts, false);
            let periods = UpdateSettings::default();
            load(&self.db(), &self.config(), want, &opts, &periods, NOW)
        }
    }

    fn personal() -> Value {
        json!({ "kind": "personal" })
    }

    fn node(version: &str) -> Demand {
        Demand {
            file: ".nvmrc".into(),
            kind: DemandKind::VersionFile,
            tool: "node".into(),
            version: Some(version.into()),
            why: None,
        }
    }

    fn package(name: &str, version: &str, requirement: Option<&str>) -> Package {
        let used = requirement.map(|r| Use {
            member: ".".into(),
            kind: UseKind::Normal,
            requirement: Some(r.into()),
            file: None,
        });
        Package {
            name: name.into(),
            version: Some(version.into()),
            reference: None,
            origin: Origin::Public,
            used_by: used.into_iter().collect(),
            needed_by: None,
        }
    }

    fn project(dir: &str, packages: Vec<Package>) -> Project {
        Project {
            manager: Manager::Npm,
            dir: dir.into(),
            lock: Some(Lock {
                file: "package-lock.json".into(),
                version: "3".into(),
            }),
            members: vec![".".into()],
            packages,
            covers_others: false,
            unread: Vec::new(),
        }
    }

    fn reading(demands: Option<Vec<Demand>>, projects: Vec<Project>) -> Reading {
        Reading {
            projects,
            demands,
            ..Reading::default()
        }
    }

    /// One of each state, and what its row and its page say.
    #[test]
    fn each_repository_says_what_is_known_of_it_and_no_more() {
        let mut s = Setup::new();
        s.scan("22.1.0");
        let asks = |v: &str| Some(reading(Some(vec![node(v)]), Vec::new()));
        s.add("fits", "host", personal(), asks("22"));
        s.add("missing", "host", personal(), asks("24"));
        s.add(
            "silent",
            "host",
            personal(),
            Some(reading(Some(Vec::new()), Vec::new())),
        );
        s.add("alias", "host", personal(), asks("lts/*"));
        s.add("older", "host", personal(), Some(reading(None, Vec::new())));
        s.add("never", "host", personal(), None);
        s.add(
            "work",
            "host",
            json!({ "kind": "professional" }),
            asks("24"),
        );
        let offline = json!({ "kind": "professional", "read_offline": true });
        s.add("open", "host", offline, asks("22"));
        s.add("distro", "wsl:Debian", personal(), asks("22"));
        let r = s.load(None);
        let says: Vec<(&str, bool, String)> = r
            .list
            .iter()
            .map(|x| (x.entry.name.as_str(), x.status()))
            .map(|(name, (asks, text))| (name, asks, text))
            .collect();
        let want = [
            ("fits", false, "No open findings"),
            ("missing", true, "1 finding"),
            ("silent", false, "No open findings"),
            ("alias", false, "Not everything is known"),
            ("older", false, "Not compared"),
            ("never", false, "Not read yet"),
            ("work", false, "Not read"),
            ("open", false, "No open findings"),
            ("distro", false, "Not compared"),
        ];
        let want: Vec<_> = want.map(|(n, a, t)| (n, a, t.to_string())).into();
        assert_eq!(says, want);

        let row = |name: &str| r.find(name).unwrap();
        assert_eq!(
            row("fits").about("Windows host", NOW),
            "Personal · Windows host · Read 3 h ago"
        );
        assert_eq!(
            row("work").about("Windows host", NOW),
            "Professional · Windows host"
        );
        let none = |name: &str| no_findings(row(name).health().unwrap());
        assert_eq!(none("fits").1, "The scan found every version it asks for.");
        assert_eq!(none("silent").1, "It asks for no version of a tool.");
        assert!(
            none("alias")
                .1
                .starts_with("Nothing was found in what could be compared.")
        );
        assert_eq!(none("distro").0, "Not compared");
        let why = row("distro").health().unwrap().not_known_by_reason()[0].0;
        let why = row("distro").reason(why, "WSL · Debian");
        assert!(
            why.starts_with("WSL · Debian has not been scanned"),
            "{why}"
        );
        let times = row("distro").times("wsl:Debian", NOW).unwrap();
        assert!(times.ends_with("wsl:Debian never scanned."), "{times}");
        // Nothing of the professional one is told, not even that something is stored of it.
        assert_eq!(row("work").state, State::NotAllowed);
        assert_eq!(row("work").times("Windows host", NOW), None);
        let why = row("work").nothing().unwrap().1;
        assert!(
            why.contains("read_offline") && why.ends_with("steward does not look at its folder.")
        );
        assert!(row("never").nothing().is_some() && row("fits").nothing().is_none());

        // The sidebar's number and the Overview's row count open findings alone.
        assert_eq!(r.findings(&Selection::All), 1);
        assert_eq!(
            r.attention(&Selection::All).as_deref(),
            Some("1 finding in missing")
        );
        let debian = Selection::Env("wsl:Debian".into());
        assert_eq!(r.pick(&debian).len(), 1);
        assert_eq!((r.findings(&debian), r.attention(&debian)), (0, None));
    }

    /// Looking deletes nothing, so what is still stored has to be kept off the page.
    #[test]
    fn what_no_entry_allows_is_not_shown_and_not_deleted() {
        let mut s = Setup::new();
        s.scan("22.1.0");
        let marker = || {
            reading(
                Some(vec![node("24")]),
                vec![project(".", vec![package("marker", "1.0.0", Some("^1"))])],
            )
        };
        s.add("app", "host", personal(), Some(marker()));
        s.add("gone", "host", personal(), Some(marker()));
        assert_eq!(s.load(Some("app")).opened.unwrap().read.reading, marker());

        // Withdrawn, and a professional folder inside that the reading was made with.
        s.entries.pop();
        let path = s.entries[0]["path"].as_str().unwrap().to_string();
        s.entries.push(json!({
            "name": "inner", "environment": "host", "kind": "professional", "read_offline": true,
            "path": format!("{path}{}inner", std::path::MAIN_SEPARATOR),
        }));
        s.write();
        let r = s.load(Some("app"));
        assert_eq!(r.find("app").unwrap().state, State::NeverRead);
        assert!(r.opened.is_none() && r.find("gone").is_none());
        assert_eq!(r.findings(&Selection::All), 0);
        assert_eq!(
            s.store.readings().unwrap().len(),
            2,
            "looking deletes nothing"
        );

        // An entry that is gone closes what was opened.
        s.entries.clear();
        s.write();
        let r = s.load(Some("app"));
        assert!(r.list.is_empty() && r.opened.is_none());
    }

    #[test]
    fn an_invalid_file_is_an_error_of_the_page_and_names_the_entry() {
        let mut s = Setup::new();
        s.add("app", "host", personal(), None);
        s.add("other", "host", json!({}), None);
        let want = Want::default();
        let Err(Trouble::File(e)) = s.want(&want) else {
            panic!("an error of the file")
        };
        assert!(
            e.contains(repos::FILE_NAME) && e.contains("repository 2"),
            "{e}"
        );
        let file = repos::path(&s.config());
        std::fs::remove_file(&file).unwrap();
        assert!(s.want(&want).unwrap().list.is_empty());
        assert!(!file.exists());

        // A database that cannot be read is another matter: then more is wrong than this page.
        s.entries.pop();
        s.write();
        let db = s.dir.path().join("broken.db");
        std::fs::write(&db, "no database").unwrap();
        let opts = CheckOptions::default();
        let periods = UpdateSettings::default();
        let trouble = load(&db, &s.config(), &want, &opts, &periods, NOW)
            .err()
            .unwrap();
        assert!(matches!(&trouble, Trouble::Database(_)));
        assert!(!trouble.words().1.contains("keeps working"));
    }

    #[test]
    fn no_database_is_made_by_looking() {
        let mut s = Setup::new();
        s.add("app", "host", personal(), None);
        let other = s.dir.path().join("none").join("steward.db");
        let opts = CheckOptions::default();
        let want = Want::default();
        let r = load(
            &other,
            &s.config(),
            &want,
            &opts,
            &UpdateSettings::default(),
            NOW,
        )
        .unwrap();
        assert_eq!(r.list[0].state, State::NeverRead);
        assert!(!other.exists());
    }

    /// One package in two lock files with two answers, another only others need, and one that stays here.
    fn shop() -> Reading {
        let mut own = package("@shop/ui", "1.0.0", Some("^1"));
        own.used_by[0].member = "web".into();
        let top = vec![
            package("lodash", "1.0.0", Some("^1.0.0")),
            package("deep", "1.0.0", None),
            package("deep", "2.0.0", None),
            own,
        ];
        Reading {
            own_scopes: vec!["@shop".into()],
            left_out: vec![LeftOut::new("vendor", "a link")],
            ..reading(
                Some(vec![node("22")]),
                vec![
                    project(".", top),
                    project("docs", vec![package("lodash", "1.0.0", Some("1.0.0"))]),
                ],
            )
        }
    }

    #[test]
    fn the_updates_of_an_opened_repository_have_their_own_names_and_words() {
        let mut s = Setup::new();
        s.scan("22.1.0");
        s.add("shop", "host", personal(), Some(shop()));
        s.answers("lodash", "1.5.0", &["GHSA-1"]);
        let r = s.load(Some("shop"));
        assert_eq!(
            r.list[0].status(),
            (true, "2 security updates recommended".into())
        );
        // A security update is no finding: the sidebar and the Overview stay quiet.
        assert_eq!(r.attention(&Selection::All), None);
        let o = r.opened.unwrap();
        let u = o.updates.as_ref().unwrap();
        let names: Vec<String> = u
            .items
            .iter()
            .filter(|j| j.verdict.label.is_some())
            .map(crate::model::update_control_name)
            .collect();
        assert_eq!(
            names,
            [
                "Update npm lodash 1.0.0 in shop",
                "Update npm lodash 1.0.0 in shop, docs"
            ]
        );
        assert_eq!(answers(u, NOW), "Oldest answer used 1 h ago");
        let about = asked_about(u, NOW);
        assert!(
            about.starts_with("1 package its projects ask for and 2 others"),
            "{about}"
        );
        let items: Vec<&Judged> = u.items.iter().collect();
        assert_eq!(
            rest_lines(&updates::rest(&items)),
            [
                "Only other packages need 2, so only their advisories are asked for; not known for 2 of them."
            ]
        );
        let stays: Vec<&str> = chosen(u)
            .unwrap()
            .not_sent
            .iter()
            .flat_map(|n| n.names.iter().map(String::as_str))
            .collect();
        assert_eq!(stays, ["@shop/ui", "vendor"]);
        assert_eq!(checkable(&o), Ok(()));

        let project = &o.read.reading.projects[1];
        let facts = package_facts(&o, project, &project.packages[0]);
        let fact = |what: &str| {
            let found = facts.iter().find(|(w, _, _)| *w == what);
            found.map(|(_, v, _)| v.as_str()).unwrap_or_default()
        };
        assert_eq!(fact("Version"), "1.0.0");
        assert_eq!(fact("Asked for by"), "Top folder: 1.0.0 (normal)");
        assert_eq!(fact("From"), "Public registry");
        assert_eq!(fact("Updates"), "Security update recommended");
        assert!(fact("Advisories on this version").starts_with("GHSA-1"));
        let top = &o.read.reading.projects[0];
        let facts = package_facts(&o, top, &top.packages[3]);
        let why = facts.iter().find(|(w, _, _)| *w == "Online check").unwrap();
        assert!(
            why.1.contains("scope of a registered repository's own"),
            "{}",
            why.1
        );
        assert!(facts.iter().all(|(w, _, _)| *w != "Updates"));
    }

    /// The same name of two registries, and in one folder with two lock files, is told apart: each dialog says
    /// what is known of its own package.
    #[test]
    fn packages_of_one_name_are_not_mixed_up() {
        let mut s = Setup::new();
        let one = |manager| Project {
            manager,
            ..project(".", vec![package("uuid", "1.0.0", Some("^1"))])
        };
        let projects = [
            Manager::Cargo,
            Manager::Npm,
            Manager::Pnpm,
            Manager::YarnClassic,
        ]
        .map(one)
        .to_vec();
        s.add(
            "mixed",
            "host",
            personal(),
            Some(reading(Some(Vec::new()), projects)),
        );
        s.answers("uuid", "1.5.0", &["GHSA-1"]);
        let o = s.load(Some("mixed")).opened.unwrap();
        let known = |n: usize| {
            let project = &o.read.reading.projects[n];
            let facts = package_facts(&o, project, &project.packages[0]);
            let of = |what: &str| {
                facts
                    .iter()
                    .find(|(w, _, _)| *w == what)
                    .map(|(_, v, _)| v.clone())
            };
            (
                of("Online check"),
                of("Updates"),
                of("Advisories on this version"),
            )
        };
        let (cargo, npm, pnpm) = (known(0), known(1), known(2));
        assert_eq!((cargo.0, cargo.2.as_deref()), (None, Some("Not known")));
        assert_eq!(
            (npm.0, npm.1.as_deref()),
            (None, Some("Security update recommended"))
        );
        assert!(npm.2.unwrap().starts_with("GHSA-1"));
        assert!(pnpm.0.unwrap().contains("pnpm's lock file") && pnpm.1.is_none());

        s.entries[0]["public_npm_registry"] = json!(true);
        s.write();
        let u = s.load(Some("mixed")).opened.unwrap().updates.unwrap();
        let names: HashSet<String> = u
            .items
            .iter()
            .map(crate::model::update_control_name)
            .collect();
        assert_eq!(names.len(), 4, "{names:?}");
    }

    /// Two projects with one answer are one update, and both are named as asking for it.
    #[test]
    fn an_update_of_two_projects_names_both() {
        let mut s = Setup::new();
        let mut docs = package("lodash", "1.0.0", Some("^1.0.0"));
        docs.used_by[0].member = "docs".into();
        let top = package("lodash", "1.0.0", Some("^1.0.0"));
        let projects = vec![project(".", vec![top]), project("docs", vec![docs])];
        s.add(
            "shop",
            "host",
            personal(),
            Some(reading(Some(Vec::new()), projects)),
        );
        s.answers("lodash", "1.5.0", &[]);
        let u = s.load(Some("shop")).opened.unwrap().updates.unwrap();
        let items: Vec<&Judged> = u.items.iter().collect();
        let groups = crate::model::label_groups(&items);
        let [(_, rows)] = &groups[..] else {
            panic!("one label")
        };
        assert_eq!((rows.len(), rows[0].installs), (1, 2));
        assert_eq!(
            asked_for_by(&u, rows[0].item),
            ["Top folder: ^1.0.0 (normal)", "docs: ^1.0.0 (normal)"]
        );
    }

    /// Only what is shown of the stored answers is kept in memory.
    #[test]
    fn answers_about_other_things_do_not_come_along() {
        let mut s = Setup::new();
        s.add("shop", "host", personal(), Some(shop()));
        s.answers("lodash", "1.5.0", &["GHSA-1"]);
        s.answers("elsewhere", "2.0.0", &[]);
        for id in ["GHSA-1", "GHSA-other"] {
            let mut record = s.store.all_evidence().unwrap().remove(0);
            record.url = format!("https://api.osv.dev/v1/vulns/{id}");
            record.subject = Subject::new("", id, "");
            record.facts = Facts::Advisory(Advisory {
                id: id.into(),
                modified: String::new(),
                aliases: Vec::new(),
                published_ms: None,
                withdrawn: false,
                severity: Vec::new(),
                summary: Some("a summary".into()),
                affected: None,
                unmaintained: None,
            });
            s.store.save_evidence(&[record]).unwrap();
        }
        let u = s.load(Some("shop")).opened.unwrap().updates.unwrap();
        let mut about: Vec<&str> = u
            .evidence
            .values()
            .map(|e| e.subject.package.as_str())
            .collect();
        about.sort_unstable();
        about.dedup();
        assert_eq!(about, ["GHSA-1", "lodash"]);
    }

    #[test]
    fn packages_are_listed_under_their_project() {
        let r = shop();
        assert_eq!(
            lines(&r, Show::Direct, ""),
            [
                (0, None),
                (0, Some(0)),
                (0, Some(3)),
                (1, None),
                (1, Some(0))
            ]
        );
        assert_eq!(
            lines(&r, Show::Indirect, ""),
            [(0, None), (0, Some(1)), (0, Some(2)), (1, None)]
        );
        assert_eq!(
            lines(&r, Show::Several, "EE"),
            [(0, None), (0, Some(1)), (0, Some(2))]
        );
        assert_eq!(lines(&r, Show::All, "nothing"), []);
        assert_eq!(counts(&r, ""), [3, 2, 5, 2]);
        assert_eq!(counts(&r, "lod"), [2, 0, 2, 0]);
        assert_eq!(
            project_about(&r.projects[0]),
            "npm · package-lock.json (format 3) · 4 packages, 2 direct"
        );
    }

    /// The files of each ecosystem from their text to the words of the page: what was read, why a name stays and
    /// what an entry changes about that.
    #[test]
    fn go_modules_say_why_they_stay() {
        let mut s = Setup::new();
        let file = "module github.com/me/srv\ngo 1.26.5\nrequire (\n\tgithub.com/me/own v1.0.0\n\t\
                    golang.org/x/text v0.33.0\n\tx.example/fork v1.0.0\n\t\
                    golang.org/x/sys v0.40.0 // indirect\n)\n\
                    replace x.example/fork => github.com/me/fork v1.0.1\n";
        let read = steward_discovery::repo::parse(&[("srv/go.mod".into(), file.into())]);
        s.add("srv", "host", personal(), Some(read));
        let facts = |s: &Setup, name: &str| -> Vec<(&'static str, String)> {
            let o = s.load(Some("srv")).opened.unwrap();
            let project = &o.read.reading.projects[0];
            let package = project.packages.iter().find(|p| p.name == name).unwrap();
            let all = package_facts(&o, project, package).into_iter();
            all.map(|(what, value, _)| (what, value)).collect()
        };
        let of = |facts: &[(&'static str, String)], what: &str| -> String {
            let found = facts.iter().find(|(w, _)| *w == what);
            found.map(|(_, v)| v.clone()).unwrap_or_default()
        };
        let text = facts(&s, "golang.org/x/text");
        assert_eq!(of(&text, "Version"), "v0.33.0");
        assert_eq!(of(&text, "Asked for by"), "srv: >=v0.33.0 (normal)");
        assert_eq!(of(&text, "From"), "Registry not known");
        assert_eq!(
            of(&text, "Project"),
            "srv · go · srv/go.mod (go 1.26.5) · 4 packages, 3 direct"
        );
        let why = of(&text, "Online check");
        assert!(why.contains("\"public_go_modules\": true"), "{why}");

        s.entries[0]["public_go_modules"] = json!(true);
        s.write();
        let text = facts(&s, "golang.org/x/text");
        assert_eq!(of(&text, "Online check"), "");
        assert_eq!(
            of(&text, "Updates"),
            "Insufficient information",
            "never asked"
        );
        let own = facts(&s, "github.com/me/own");
        assert!(of(&own, "From").ends_with(", of the owner of the repository's own modules"));
        assert!(of(&own, "Online check").contains("of the owner of a registered repository's own"));
        let fork = facts(&s, "x.example/fork");
        assert_eq!(of(&fork, "Version"), "no version");
        assert!(of(&fork, "Online check").ends_with("from a module that replaces it"));
        let sys = facts(&s, "golang.org/x/sys");
        assert_eq!(of(&sys, "Asked for by"), "Only by other packages");
    }

    /// An action is named by files and has no version, and the page says both.
    #[test]
    fn actions_say_what_names_them_and_why_they_stay() {
        let mut s = Setup::new();
        let commit = "3d3c42e5aac5ba805825da76410c181273ba90b1";
        let ci = format!(
            "jobs: {{a: {{steps: [{{uses: actions/checkout@{commit}}}, {{uses: actions/cache@v5}}]}}}}"
        );
        let web = format!("jobs: {{a: {{steps: [{{uses: actions/checkout@{commit}}}]}}}}");
        let files = [("ci", &ci), ("web", &web)]
            .map(|(f, t)| (format!(".github/workflows/{f}.yml"), t.as_bytes().to_vec()));
        s.add(
            "app",
            "host",
            personal(),
            Some(steward_discovery::repo::parse(&files)),
        );
        let o = s.load(Some("app")).opened.unwrap();
        let project = &o.read.reading.projects[0];
        assert_eq!(
            project_about(project),
            "github-actions · what its workflows and own actions use · 2 actions in 2 files"
        );
        assert_eq!(
            project_facts(project)[1],
            (
                "Files",
                ".github/workflows/ci.yml, .github/workflows/web.yml".into(),
                true
            )
        );
        let checkout = &project.packages[1];
        assert_eq!(version(checkout), "commit 3d3c42e5aac5");
        assert_eq!(
            checkout.about(project.manager, &[]),
            ["in .github/workflows/ci.yml, .github/workflows/web.yml"]
        );
        let facts = package_facts(&o, project, checkout);
        let of = |what: &str| facts.iter().find(|(w, _, _)| *w == what).unwrap().1.clone();
        assert_eq!(of("Version"), format!("Not known; the file names {commit}"));
        assert_eq!(
            of("Asked for by"),
            ".github/workflows/ci.yml: named there\n.github/workflows/web.yml: named there"
        );
        assert_eq!(of("From"), "GitHub; no file says whether it is public");
        let why = of("Online check");
        assert!(why.contains("\"public_github_actions\": true"), "{why}");

        // After a check: what GitHub's tags say the commit is.
        s.entries[0]["public_github_actions"] = json!(true);
        s.write();
        let tag = |name: &str| steward_core::evidence::Tag {
            name: name.into(),
            commit: commit.into(),
        };
        let row = |source: &str, url: &str, subject, facts| steward_core::evidence::Evidence {
            id: 0,
            source: source.into(),
            kind: steward_core::evidence::EvidenceKind::VendorClaim,
            url: url.into(),
            subject,
            facts,
            text: None,
            http_status: 200,
            content_sha256: String::new(),
            etag: None,
            last_modified: None,
            retrieved_at_ms: NOW - 3_600_000,
            expires_at_ms: NOW,
        };
        let tags = Facts::Releases(steward_core::evidence::Releases {
            latest: Some("v7.0.1".into()),
            repository: Some("actions/checkout".into()),
            tags: vec![tag("v7.0.1"), tag("v7")],
            ..Default::default()
        });
        let none = Facts::Advisories { ids: Vec::new() };
        s.store
            .save_evidence(&[
                row(
                    "github",
                    "https://api.github.com/repos/actions/checkout/tags?per_page=100",
                    Subject::new("github-actions", "actions/checkout", ""),
                    tags,
                ),
                row(
                    "osv",
                    "https://api.osv.dev/v1/querybatch",
                    Subject::new("GitHub Actions", "actions/checkout", ""),
                    none,
                ),
            ])
            .unwrap();
        let o = s.load(Some("app")).opened.unwrap();
        let project = &o.read.reading.projects[0];
        let facts = package_facts(&o, project, &project.packages[1]);
        let of = |what: &str| facts.iter().find(|(w, _, _)| *w == what).unwrap().1.clone();
        assert_eq!(
            of("Version"),
            format!("v7.0.1, by GitHub's tags; the file names {commit}")
        );
        assert_eq!(of("Updates"), "No newer version known");
        assert_eq!(
            of("Advisories on this version"),
            "None listed, which is not proof that there is none"
        );
        // Never asked about the other one.
        let facts = package_facts(&o, project, &project.packages[0]);
        let version = &facts.iter().find(|(w, _, _)| *w == "Version").unwrap().1;
        assert_eq!(version, "Not known; the file names v5");
    }

    /// An image has a tag or a digest, and no source is ever asked about it.
    #[test]
    fn images_say_where_they_are_from_and_that_they_stay() {
        let mut s = Setup::new();
        let hash = "6ff07edce8775d0f64be7aba9197229407301bddf2054d62c27b541a6238a181";
        let file = format!("FROM golang:1.27@sha256:{hash}\nFROM quay.io/a/b\n");
        let files = [("srv/Dockerfile".to_string(), file.into_bytes())];
        s.add(
            "srv",
            "host",
            personal(),
            Some(steward_discovery::repo::parse(&files)),
        );
        let o = s.load(Some("srv")).opened.unwrap();
        let project = &o.read.reading.projects[0];
        assert_eq!(
            project_about(project),
            "docker · what its Dockerfiles, Compose files and workflows use · 2 images in 1 file"
        );
        let [go, other] = &project.packages[..] else {
            panic!("{project:?}")
        };
        assert_eq!(version(go), "1.27@sha256:6ff07edce877");
        assert_eq!(version(other), "latest");
        let about = |p: &Package| p.about(project.manager, &[]).join("; ");
        assert_eq!(about(go), "in srv/Dockerfile");
        assert_eq!(about(other), "in srv/Dockerfile; another registry");
        let of = |p: &Package, what: &str| {
            let facts = package_facts(&o, project, p);
            facts.iter().find(|(w, _, _)| *w == what).unwrap().1.clone()
        };
        assert!(of(go, "Version").ends_with(&format!("the file names 1.27@sha256:{hash}")));
        assert!(of(go, "From").starts_with("Docker Hub, or a mirror"));
        assert_eq!(of(other, "From"), "Another registry");
        assert!(of(go, "Online check").contains("steward asks no source about them"));
    }

    /// Two Python tools in one folder, and what each says about where a package is from.
    #[test]
    fn python_packages_say_why_they_stay() {
        let mut s = Setup::new();
        let uv = "version = 1\n[[package]]\nname = \"requests\"\nversion = \"2.32.5\"\n\
                  source = { registry = \"https://pypi.org/simple\" }\n[[package]]\nname = \"inner\"\n\
                  version = \"1.0\"\nsource = { registry = \"https://pypi.acme.example/simple\" }\n";
        let poetry = "[[package]]\nname = \"requests\"\nversion = \"2.32.5\"\n\
                      [metadata]\nlock-version = \"2.1\"\n";
        let top = "[project]\ndependencies = [\"Requests>=2.31\"]\n";
        let files = [
            ("uv.lock", uv),
            ("poetry.lock", poetry),
            ("pyproject.toml", top),
        ];
        let files = files.map(|(f, t)| (f.to_string(), t.as_bytes().to_vec()));
        s.add(
            "sci",
            "host",
            personal(),
            Some(steward_discovery::repo::parse(&files)),
        );
        let online = |s: &Setup, n: usize, name: &str| -> Option<String> {
            let o = s.load(Some("sci")).opened.unwrap();
            let project = &o.read.reading.projects[n];
            let package = project.packages.iter().find(|p| p.name == name).unwrap();
            let facts = package_facts(&o, project, package);
            let found = facts
                .into_iter()
                .find(|(what, _, _)| *what == "Online check");
            found.map(|(_, why, _)| why)
        };
        let about = |s: &Setup| -> Vec<String> {
            let o = s.load(Some("sci")).opened.unwrap();
            o.read.reading.projects.iter().map(project_about).collect()
        };
        assert_eq!(
            about(&s),
            [
                "poetry · poetry.lock (format 2.1) · 1 package, 1 direct",
                "uv · uv.lock (format 1) · 2 packages, 0 direct",
            ]
        );
        assert!(
            online(&s, 0, "requests")
                .unwrap()
                .contains("\"public_pypi\": true")
        );
        assert_eq!(online(&s, 1, "requests"), None);
        assert!(
            online(&s, 1, "inner")
                .unwrap()
                .ends_with("from another registry")
        );
        s.entries[0]["public_pypi"] = json!(true);
        s.write();
        assert_eq!(online(&s, 0, "requests"), None);
        assert!(online(&s, 1, "inner").is_some());
        // The same package in the same folder, for two tools.
        let updates = s.load(Some("sci")).opened.unwrap().updates.unwrap();
        let names = updates.items.iter().map(crate::model::update_control_name);
        let names: HashSet<String> = names.collect();
        assert_eq!((updates.items.len(), names.len()), (2, 2), "{names:?}");
    }

    /// The list is the command's: one repository, no environment, the settings as their file has them.
    #[test]
    fn a_check_lists_one_personal_repository_and_nothing_else() {
        let mut s = Setup::new();
        s.scan("22.1.0");
        s.add("shop", "host", personal(), Some(shop()));
        let marker = || {
            Some(reading(
                Some(Vec::new()),
                vec![project(".", vec![package("marker", "1.0.0", Some("^1"))])],
            ))
        };
        s.add("other", "host", personal(), marker());
        let offline = json!({ "kind": "professional", "read_offline": true });
        s.add("work", "host", offline, marker());
        let list = |name: &str| check_list(&s.db(), &s.config(), name, NOW);
        let (plan, opts) = list("shop").unwrap();
        assert!(plan.environments.is_empty());
        let text = check::disclosure_text(&plan);
        assert!(
            text.contains("Repository shop") && text.contains("lodash"),
            "{text}"
        );
        assert!(
            !text.contains("marker") && !text.contains("nodejs"),
            "{text}"
        );
        assert_eq!(opts, CheckOptions::default());
        // The dialog has every word of it, in its order.
        let shown = crate::model::list_parts(&text)
            .into_iter()
            .flat_map(|(head, list)| {
                let list = list
                    .into_iter()
                    .flat_map(|f| [vec![f.text], f.under].concat());
                head.into_iter().chain(list)
            });
        let shown = shown.collect::<Vec<_>>().join(" ");
        let words = |t: &str| t.split_whitespace().map(String::from).collect::<Vec<_>>();
        assert_eq!(words(&shown), words(&text));

        // Excluded by hand while the window is open.
        s.settings(json!({ "exclude": ["lodash"] }));
        let (plan, _) = list("shop").unwrap();
        let sent = plan.disclosures.iter().flat_map(|d| &d.asks);
        assert!(sent.clone().count() > 0 && sent.clone().all(|a| a.package != "lodash"));

        let work = s.entries[2]["path"].as_str().unwrap();
        let inside = format!("{work}{}mine", std::path::MAIN_SEPARATOR);
        s.add(
            "inside",
            "host",
            json!({ "kind": "personal", "path": inside }),
            None,
        );
        s.store
            .save_reading(&StoredReading {
                environment: "host".into(),
                path: inside,
                read_at_ms: NOW,
                reading: marker().unwrap(),
            })
            .unwrap();
        for name in ["work", "inside"] {
            let e = check_list(&s.db(), &s.config(), name, NOW).unwrap_err();
            assert!(e.to_string().contains("professional"), "{e}");
            let opened = s.load(Some(name)).opened.unwrap();
            assert!(checkable(&opened).unwrap_err().contains("professional"));
        }
        let list = |name: &str| check_list(&s.db(), &s.config(), name, NOW);
        std::fs::write(s.config(), "{").unwrap();
        assert!(list("shop").is_err());
    }

    #[test]
    fn a_mark_is_kept_and_taken_back_as_the_command_does() {
        let mut s = Setup::new();
        s.scan("22.1.0");
        let asks = Some(reading(Some(vec![node("24")]), Vec::new()));
        s.add("app", "host", personal(), asks);
        let shown = |s: &Setup| {
            let r = s.load(None).list.remove(0);
            let State::Read(h) = r.state else { panic!() };
            (r.entry, h)
        };
        let (entry, h) = shown(&s);
        let finding = h.findings[0].clone();
        let set = |on: bool| set_expected(&s.db(), &s.config(), &entry, &finding, on);
        set(true).unwrap();
        let (_, h) = shown(&s);
        assert_eq!(
            (h.findings.len(), &h.expected[..]),
            (0, &[finding.clone()][..])
        );
        assert!(
            no_findings(&h)
                .1
                .starts_with("Everything the comparison found is marked")
        );
        set(false).unwrap();
        assert_eq!(shown(&s).1.findings, std::slice::from_ref(&finding));

        // Not another finding than the one that was shown.
        let mut other = finding.clone();
        other.items.push("something else".into());
        assert!(set_expected(&s.db(), &s.config(), &entry, &other, true).is_err());
        assert!(shown(&s).1.expected.is_empty());

        s.entries[0]["kind"] = json!("professional");
        s.write();
        assert!(set_expected(&s.db(), &s.config(), &entry, &finding, true).is_err());
    }

    #[test]
    fn how_reading_ended_is_told() {
        let mut s = Setup::new();
        s.add("app", "host", personal(), Some(shop()));
        let read = s.load(Some("app")).opened.unwrap().read;
        assert_eq!(
            read_summary("app", &Outcome::Read(read)),
            Ok("Read app: 2 projects, 5 packages.".into())
        );
        let why = "Ubuntu is not running".to_string();
        assert_eq!(
            read_summary("app", &Outcome::Failed(why.clone())),
            Err(why.clone())
        );
        let said = not_read("app", &why);
        assert_eq!(
            said,
            "Reading app failed, and nothing was stored: Ubuntu is not running"
        );
        // Reading it again takes that away, and what is said of another one stays.
        assert!(said.starts_with(&not_read("app", "")) && !said.starts_with(&not_read("ap", "")));
        assert_eq!(
            read_summary("app", &Outcome::NotAllowed),
            Err(PROFESSIONAL.into())
        );
    }

    #[test]
    fn a_long_block_says_how_much_it_leaves_out() {
        let all: Vec<String> = (0..302).map(|n| n.to_string()).collect();
        let (first, more) = first_lines(&all);
        assert_eq!(first.len(), 300);
        assert!(more.unwrap().starts_with("and 2 more"));
        assert_eq!(first_lines(&all[..300]), (&all[..300], None));
    }
}
