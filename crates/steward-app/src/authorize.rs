//! Standing authorizations (ADR-029 item 2, Level 3, as amended before pass 4):
//! `authorizations.json` beside `config.json`, parsed strictly, and which actions an active one
//! covers. An authorization only removes the per-action yes for an action a policy already
//! prepared for approval; `steward maintain` runs what they cover after one yes for the list.
//! Only [`add`] and [`revoke`] write the file.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use steward_core::text::{format_utc, parse_utc};
use steward_core::version::{Scheme, compare, is_major, is_prerelease};
use steward_discovery::exec::valid_distro_name;

use crate::actions::{Action, Manager, Plan, Rights, Status, action_heading, label_words};
use crate::check::DAY_MS;
use crate::policy::Outcome;
use crate::updates::Label;

pub const FILE_NAME: &str = "authorizations.json";
/// The longest an authorization lasts, in days.
pub const MAX_DAYS: u32 = 90;
/// How long `steward authorization add` makes one last unless told otherwise, in days.
pub const DEFAULT_DAYS: u32 = 30;

/// `authorizations.json` in the folder of the settings file at `config`.
pub fn path(config: &Path) -> PathBuf {
    config.with_file_name(FILE_NAME)
}

/// `Authorizations: <path>`, or that the file does not exist and what that means.
pub fn note(path: &Path, exists: bool) -> String {
    if exists {
        format!("Authorizations: {}", path.display())
    } else {
        format!(
            "Authorizations: {} does not exist, so no action runs without its own yes",
            path.display()
        )
    }
}

/// One standing authorization: a scope (environment, manager, optionally a package), the labels
/// it allows and its time. It always allows at most a minor-version jump.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Authorization {
    /// 12 lowercase hex digits, unique in the file.
    pub id: String,
    /// RFC 3339 in UTC. It covers nothing before.
    pub created: String,
    /// RFC 3339 in UTC, after `created` and at most [`MAX_DAYS`] later. It covers nothing from
    /// then on.
    pub expires: String,
    /// `host` or `wsl:<distro>`.
    pub environment: String,
    /// npm, pipx or uv.
    pub manager: Manager,
    /// Every package of the manager when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    /// Safe to update, Security update recommended, or both.
    pub labels: Vec<Label>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    authorizations: Vec<Authorization>,
}

/// What an authorization's time says at a moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Active,
    Expired,
    NotYet,
}

impl State {
    pub fn text(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Expired => "expired",
            Self::NotYet => "not yet active",
        }
    }
}

/// The authorization an action names in the plan: its id and [`Authorization::describe`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Authorized {
    pub id: String,
    pub text: String,
}

impl Authorization {
    /// A new authorization from now, valid as [`Authorizations::load`] requires, its id made
    /// from its content.
    pub fn new(
        environment: &str,
        manager: Manager,
        package: Option<&str>,
        labels: &[Label],
        days: u32,
        now_ms: i64,
    ) -> Result<Self> {
        if !(1..=MAX_DAYS).contains(&days) {
            bail!("an authorization lasts 1 to {MAX_DAYS} days, not {days}");
        }
        let created = now_ms.div_euclid(1000) * 1000;
        let mut a = Self {
            id: String::new(),
            created: format_utc(created),
            expires: format_utc(created + i64::from(days) * DAY_MS),
            environment: environment.to_string(),
            manager,
            package: package.map(Into::into),
            labels: labels.to_vec(),
        };
        let hash = Sha256::digest(serde_json::to_vec(&a)?);
        a.id = hash.iter().take(6).map(|b| format!("{b:02x}")).collect();
        a.validate()?;
        Ok(a)
    }

    /// `host npm semver; Safe to update or Security update recommended; at most a minor-version
    /// jump; until 2027-01-18T10:00:00Z`.
    pub fn describe(&self) -> String {
        let labels: Vec<&str> = self.labels.iter().map(|l| l.text()).collect();
        format!(
            "{} {} {}; {}; at most a minor-version jump; until {}",
            self.environment,
            self.manager.id(),
            self.package.as_deref().unwrap_or("(any package)"),
            labels.join(" or "),
            self.expires
        )
    }

    pub fn state(&self, now_ms: i64) -> State {
        let window = parse_utc(&self.created).zip(parse_utc(&self.expires));
        match window {
            Some((created, _)) if now_ms < created => State::NotYet,
            Some((_, expires)) if now_ms < expires => State::Active,
            // A time steward cannot read covers nothing ([`Authorizations::load`] refuses it).
            _ => State::Expired,
        }
    }

    /// The action is in its environment, of its manager and, when it names one, its package.
    fn in_scope(&self, a: &Action) -> bool {
        a.environment.eq_ignore_ascii_case(&self.environment)
            && a.manager == self.manager
            && self
                .package
                .as_deref()
                .is_none_or(|p| self.manager.same_package(p, &a.package))
    }

    /// Whether it covers the action at `now_ms`, or the first reason it does not, in words.
    pub fn explain(&self, a: &Action, now_ms: i64) -> Result<(), String> {
        if !a.environment.eq_ignore_ascii_case(&self.environment) {
            return Err(format!(
                "it is in {}, not {}",
                a.environment, self.environment
            ));
        }
        if a.manager != self.manager {
            return Err(format!(
                "its manager is {}, not {}",
                a.manager.id(),
                self.manager.id()
            ));
        }
        if let Some(p) = &self.package
            && !self.manager.same_package(p, &a.package)
        {
            return Err(format!("its package is {}, not {p}", a.package));
        }
        match self.state(now_ms) {
            State::Active => {}
            State::Expired => return Err(format!("the authorization expired at {}", self.expires)),
            State::NotYet => return Err(format!("the authorization starts at {}", self.created)),
        }
        if a.status != Status::PreparedForApproval {
            // Below Level 2 the policy says why; otherwise the action's own reason does.
            let why = match &a.policy {
                Some(d) if matches!(d.outcome, Outcome::Level(l) if l < 2) => {
                    format!("{}: {}", d.outcome.text(), d.why)
                }
                _ => a.why.clone(),
            };
            return Err(format!(
                "not prepared for approval: it is {} ({why})",
                a.status.text()
            ));
        }
        // Level 3's own restrictions, ahead of the planner's: a later widening of Level 2 does not
        // widen Level 3.
        if !a.manager.runs_in_pass_2() {
            return Err(format!("steward does not run {}", a.manager.id()));
        }
        if a.rights != Rights::User {
            return Err("it needs administrator or root rights".into());
        }
        if !a.executable {
            return Err("steward cannot run it where it runs".into());
        }
        if a.undone {
            return Err(
                "it ran and was verified before, yet the latest scan shows its old version: it was \
                 undone, or no scan succeeded since (`steward scan` settles which); only \
                 `steward apply` runs it again"
                    .into(),
            );
        }
        if !self.labels.contains(&a.label) {
            return Err(format!(
                "it is labelled {}, which the authorization does not name",
                label_words(a)
            ));
        }
        minor_jump(a.manager, &a.installed, &a.target)
    }

    pub fn covers(&self, a: &Action, now_ms: i64) -> bool {
        self.explain(a, now_ms).is_ok()
    }

    /// The rules [`Authorizations::load`] applies to each entry.
    fn validate(&self) -> Result<()> {
        let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
        if self.id.len() != 12 || !self.id.bytes().all(hex) {
            bail!("id must be 12 lowercase hex digits, not {:?}", self.id);
        }
        // Only the form steward writes, so a date that does not exist (February 31, second 60)
        // cannot roll over to a later time than the one shown.
        let time = |name: &str, v: &str| {
            parse_utc(v)
                .filter(|ms| format_utc(*ms) == v)
                .with_context(|| {
                    format!("{name} must be a time in UTC such as 2027-01-18T10:00:00Z, not {v:?}")
                })
        };
        let (created, expires) = (
            time("created", &self.created)?,
            time("expires", &self.expires)?,
        );
        if expires <= created {
            bail!("expires must be after created");
        }
        if expires - created > i64::from(MAX_DAYS) * DAY_MS {
            bail!("expires must be at most {MAX_DAYS} days after created");
        }
        check_environment(&self.environment)?;
        if !self.manager.runs_in_pass_2() {
            bail!(
                "manager must be npm, pipx or uv, the managers steward runs, not {}",
                self.manager.id()
            );
        }
        if let Some(p) = &self.package
            && !self.manager.accepts(p)
        {
            bail!("package {p:?} is not a name {} accepts", self.manager.id());
        }
        if self.labels.is_empty() {
            bail!("labels must name safe_to_update, security_update_recommended or both");
        }
        for l in &self.labels {
            match l {
                Label::SafeToUpdate | Label::SecurityUpdateRecommended => {}
                Label::UpdateWithCaution => bail!(
                    "Update with caution is never authorized: it is the higher risk; approve \
                     each such action with `steward apply`"
                ),
                other => bail!(
                    "{} cannot be authorized; labels are safe_to_update and \
                     security_update_recommended",
                    other.text()
                ),
            }
        }
        Ok(())
    }
}

/// `host` or `wsl:<distro>`, never one of Docker Desktop's distros.
pub(crate) fn check_environment(e: &str) -> Result<()> {
    let distro = e.strip_prefix("wsl:");
    if e != "host" && !distro.is_some_and(valid_distro_name) {
        bail!("environment must be \"host\" or \"wsl:<distro>\", not {e:?}");
    }
    if distro.is_some_and(|d| d.to_ascii_lowercase().starts_with("docker-desktop")) {
        bail!("Docker Desktop's distros are never touched");
    }
    Ok(())
}

/// At most a minor-version jump under the manager's scheme (npm SemVer, pipx and uv PEP 440): an
/// upgrade, to a release that is not a pre-release, without a new major version as
/// [`is_major`] defines it (Cargo's caret rule, so 0.22 to 0.23 is one). What does not parse is
/// not covered.
fn minor_jump(manager: Manager, installed: &str, target: &str) -> Result<(), String> {
    let scheme = match manager {
        Manager::Npm => Scheme::Semver,
        Manager::Pipx | Manager::Uv => Scheme::Pep440,
        m => return Err(format!("no version rule for {}", m.id())),
    };
    match compare(scheme, target, installed) {
        Some(Ordering::Greater) => {}
        Some(_) => return Err(format!("{target} is not newer than {installed}")),
        None => {
            return Err(format!(
                "{installed} or {target} is not a {} version",
                scheme.as_str()
            ));
        }
    }
    if is_prerelease(scheme, target) != Some(false) {
        return Err(format!("{target} is a pre-release"));
    }
    if is_major(scheme, installed, target) != Some(false) {
        return Err(format!("{installed} → {target} is a major-version jump"));
    }
    Ok(())
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Authorizations {
    pub list: Vec<Authorization>,
    /// False: no file, so nothing is authorized.
    pub exists: bool,
}

impl Authorizations {
    /// Reads the file at `path`. A missing file means no authorizations; anything the format
    /// does not have, or a value it does not allow, is an error naming the file and the entry.
    pub fn load(path: &Path) -> Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => {
                return Err(e)
                    .with_context(|| format!("reading authorization file {}", path.display()));
            }
        };
        let invalid = || format!("invalid authorization file {}", path.display());
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let file: File = serde_json::from_str(text).with_context(invalid)?;
        for (n, a) in file.authorizations.iter().enumerate() {
            let entry = || format!("authorization {}", n + 1);
            a.validate().with_context(entry).with_context(invalid)?;
            if let Some(m) = file.authorizations[..n].iter().position(|x| x.id == a.id) {
                return Err(anyhow::anyhow!(
                    "id {} is also authorization {}",
                    a.id,
                    m + 1
                ))
                .with_context(entry)
                .with_context(invalid);
            }
        }
        Ok(Self {
            list: file.authorizations,
            exists: true,
        })
    }

    /// The active authorization that covers `a`, the one with the smallest id when several do:
    /// the order of the file never decides.
    pub fn covering(&self, a: &Action, now_ms: i64) -> Option<&Authorization> {
        self.list
            .iter()
            .filter(|x| x.covers(a, now_ms))
            .min_by(|x, y| x.id.cmp(&y.id))
    }

    fn save(&self, path: &Path) -> Result<()> {
        let mut text =
            serde_json::to_string_pretty(&serde_json::json!({ "authorizations": self.list }))?;
        text.push('\n');
        crate::settings::write_atomic(path, &text)
    }
}

/// Adds `a` to the file at `path`, which must be valid or missing, and writes it atomically.
pub fn add(path: &Path, a: Authorization) -> Result<()> {
    let mut file = Authorizations::load(path)?;
    a.validate()?;
    if file.list.iter().any(|x| x.id == a.id) {
        bail!("authorization {} is already in {}", a.id, path.display());
    }
    file.list.push(a);
    file.save(path)
}

/// Removes authorization `id` from the file at `path`, which must be valid, and writes it
/// atomically. Returns what it removed.
pub fn revoke(path: &Path, id: &str) -> Result<Authorization> {
    let mut file = Authorizations::load(path)?;
    let i = file
        .list
        .iter()
        .position(|x| x.id == id)
        .with_context(|| format!("no authorization {id} in {}", path.display()))?;
    let gone = file.list.remove(i);
    file.save(path)?;
    Ok(gone)
}

/// Sets each action's authorization: the covering one with the smallest id, or none. Pure.
pub fn mark(actions: &mut [Action], authorizations: &Authorizations, now_ms: i64) {
    for a in actions {
        a.authorization = authorizations.covering(a, now_ms).map(|x| Authorized {
            id: x.id.clone(),
            text: x.describe(),
        });
    }
}

/// One authorization and the actions of a plan in its scope, each covered or why not.
pub struct Scoped<'a> {
    pub authorization: &'a Authorization,
    pub state: State,
    pub actions: Vec<(&'a Action, Result<(), String>)>,
}

/// Per authorization, in file order, the actions of `plan` in its scope (environment, manager,
/// package) and whether it covers each. Pure.
pub fn scope<'a>(
    plan: &'a Plan,
    authorizations: &'a Authorizations,
    now_ms: i64,
) -> Vec<Scoped<'a>> {
    authorizations
        .list
        .iter()
        .map(|x| Scoped {
            authorization: x,
            state: x.state(now_ms),
            actions: plan
                .actions
                .iter()
                .filter(|a| x.in_scope(a))
                .map(|a| (a, x.explain(a, now_ms)))
                .collect(),
        })
        .collect()
}

/// `<id> <heading>: covered`, or `: not covered: <why>`.
pub fn scope_line(a: &Action, covered: &Result<(), String>) -> String {
    match covered {
        Ok(()) => format!("{} {}: covered", a.id, action_heading(a)),
        Err(why) => format!("{} {}: not covered: {why}", a.id, action_heading(a)),
    }
}

/// [`scope`] as text: each authorization with its state, then its actions.
pub fn scope_text(plan: &Plan, authorizations: &Authorizations, now_ms: i64) -> String {
    let mut t = String::new();
    for s in scope(plan, authorizations, now_ms) {
        let x = s.authorization;
        t.push_str(&format!(
            "  {} ({}): {}\n",
            x.id,
            s.state.text(),
            x.describe()
        ));
        if s.actions.is_empty() {
            t.push_str("      no action of the plan is in its scope\n");
        }
        for (a, covered) in &s.actions {
            t.push_str(&format!("      {}\n", scope_line(a, covered)));
        }
    }
    t
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

    use super::*;
    use crate::actions::{Risk, Rollback};
    use crate::policy::Decision;

    /// 2027-01-01T00:00:00Z.
    pub(crate) const T0: i64 = 1_798_761_600_000;

    /// host npm semver, Safe to update, from T0 for 30 days.
    pub(crate) fn auth(id: &str) -> Authorization {
        Authorization {
            id: id.into(),
            created: format_utc(T0),
            expires: format_utc(T0 + 30 * DAY_MS),
            environment: "host".into(),
            manager: Manager::Npm,
            package: Some("semver".into()),
            labels: vec![Label::SafeToUpdate],
        }
    }

    /// host npm semver 7.6.3 → 7.8.6, Safe to update, prepared for approval.
    pub(crate) fn action() -> Action {
        Action {
            id: "0123456789ab".into(),
            machine: "pc".into(),
            environment: "host".into(),
            key: "npm:C:\\n\\npm.cmd:semver".into(),
            name: "semver".into(),
            manager: Manager::Npm,
            package: "semver".into(),
            installed: "7.6.3".into(),
            target: "7.8.6".into(),
            label: Label::SafeToUpdate,
            reason: None,
            risk: Risk::Normal,
            rights: Rights::User,
            executable: true,
            preconditions: Vec::new(),
            command: None,
            contacts: String::new(),
            runs_code: String::new(),
            impact: Vec::new(),
            verification: String::new(),
            rollback: Rollback {
                text: String::new(),
                command: None,
            },
            timeout_secs: 600,
            status: Status::PreparedForApproval,
            why: String::new(),
            policy: None,
            authorization: None,
            undone: false,
        }
    }

    const NOW: i64 = T0 + DAY_MS;

    #[test]
    fn the_file_is_parsed_strictly_and_errors_name_it_and_the_entry() {
        let dir = tempfile::tempdir().unwrap();
        let file = path(&dir.path().join("config.json"));
        assert_eq!(file, dir.path().join("authorizations.json"));
        let none = Authorizations::load(&file).unwrap();
        assert!(!none.exists && none.list.is_empty(), "missing: nothing");
        let good = serde_json::to_string(&auth("aaaaaaaaaaaa")).unwrap();
        std::fs::write(&file, format!("\u{feff}{{\"authorizations\":[{good}]}}")).unwrap();
        let loaded = Authorizations::load(&file).unwrap();
        assert!(loaded.exists);
        assert_eq!(loaded.list, [auth("aaaaaaaaaaaa")]);
        // Each case changes the second entry, so the error names entry 2.
        let entry = |change: &dyn Fn(&mut serde_json::Value)| {
            let mut v = serde_json::to_value(auth("bbbbbbbbbbbb")).unwrap();
            change(&mut v);
            format!("{{\"authorizations\":[{good},{v}]}}")
        };
        let set = |k: &'static str, v: serde_json::Value| {
            move |x: &mut serde_json::Value| x[k] = v.clone()
        };
        let days = |d: i64| format_utc(T0 + d * DAY_MS);
        let numbered: Vec<(String, &str)> = vec![
            (
                entry(&set("id", "BBBBBBBBBBBB".into())),
                "id must be 12 lowercase hex",
            ),
            (
                entry(&set("id", "bbbbbbbbbbb".into())),
                "id must be 12 lowercase hex",
            ),
            (
                entry(&set("id", "aaaaaaaaaaaa".into())),
                "is also authorization 1",
            ),
            (
                entry(&set("created", "2027-01-01".into())),
                "created must be a time",
            ),
            (
                entry(&set("expires", "soon".into())),
                "expires must be a time",
            ),
            // Dates that do not exist would roll over to a later time than the one shown.
            (
                entry(&set("expires", "2027-02-31T00:00:00Z".into())),
                "expires must be a time",
            ),
            (
                entry(&set("expires", "2027-01-02T23:59:60Z".into())),
                "expires must be a time",
            ),
            (
                entry(&set("created", "2027-01-01T00:00:00.000Z".into())),
                "created must be a time",
            ),
            (
                entry(&set("expires", days(0).into())),
                "expires must be after created",
            ),
            (
                entry(&set("expires", days(-1).into())),
                "expires must be after created",
            ),
            (
                entry(&set("expires", format_utc(T0 + 90 * DAY_MS + 1000).into())),
                "at most 90 days",
            ),
            (
                entry(&set("environment", "Host".into())),
                "environment must be",
            ),
            (
                entry(&set("environment", "wsl".into())),
                "environment must be",
            ),
            (
                entry(&set("environment", "wsl:a b".into())),
                "environment must be",
            ),
            (
                entry(&set("environment", "wsl:docker-desktop-data".into())),
                "Docker Desktop",
            ),
            (
                entry(&set("manager", "rustup".into())),
                "manager must be npm, pipx or uv",
            ),
            (
                entry(&set("package", "-g".into())),
                "is not a name npm accepts",
            ),
            (
                entry(&set("labels", serde_json::json!([]))),
                "labels must name",
            ),
            (
                entry(&set("labels", serde_json::json!(["update_with_caution"]))),
                "Update with caution is never authorized: it is the higher risk",
            ),
            (
                entry(&set(
                    "labels",
                    serde_json::json!(["safe_to_update", "skip_this_release"]),
                )),
                "Skip this release cannot be authorized",
            ),
        ];
        for (text, says) in &numbered {
            std::fs::write(&file, text).unwrap();
            let e = format!("{:#}", Authorizations::load(&file).unwrap_err());
            assert!(e.contains(&file.display().to_string()), "{e}");
            assert!(e.contains("authorization 2: "), "{says}: {e}");
            assert!(e.contains(says), "{text}: {e}");
        }
        for (text, says) in [
            ("{not json".to_string(), "invalid authorization file"),
            ("{}".into(), "authorizations"),
            ("{\"authorizations\":[],\"extra\":1}".into(), "extra"),
            (entry(&set("extra", 1.into())), "extra"),
            (entry(&set("manager", "brew".into())), "brew"),
            (entry(&set("labels", serde_json::json!(["safe"]))), "safe"),
        ] {
            std::fs::write(&file, &text).unwrap();
            let e = format!("{:#}", Authorizations::load(&file).unwrap_err());
            assert!(e.contains(&file.display().to_string()), "{e}");
            assert!(e.contains(says), "{text}: {e}");
        }
        // Exactly 90 days, any package, both labels and a distro are allowed.
        let mut most = auth("bbbbbbbbbbbb");
        most.expires = days(90);
        most.package = None;
        most.environment = "wsl:Ubuntu-26.04".into();
        most.labels = vec![Label::SecurityUpdateRecommended, Label::SafeToUpdate];
        let most = serde_json::to_string(&most).unwrap();
        std::fs::write(&file, format!("{{\"authorizations\":[{good},{most}]}}")).unwrap();
        assert_eq!(Authorizations::load(&file).unwrap().list.len(), 2);
    }

    /// Each condition flipped on an action the authorization otherwise covers.
    #[test]
    fn an_authorization_covers_only_what_each_condition_allows() {
        let base = auth("aaaaaaaaaaaa");
        assert_eq!(base.explain(&action(), NOW), Ok(()));
        let with = |f: &dyn Fn(&mut Action)| {
            let mut a = action();
            f(&mut a);
            a
        };
        let versions = |installed: &str, target: &str| {
            let (i, t) = (installed.to_string(), target.to_string());
            with(&move |a: &mut Action| {
                a.installed = i.clone();
                a.target = t.clone();
            })
        };
        let not = [
            (
                with(&|a| a.environment = "wsl:Ubuntu-26.04".into()),
                "it is in wsl:Ubuntu-26.04, not host",
            ),
            (
                with(&|a| a.manager = Manager::Pipx),
                "its manager is pipx, not npm",
            ),
            (
                with(&|a| a.package = "semver-x".into()),
                "its package is semver-x, not semver",
            ),
            (
                with(&|a| a.label = Label::SecurityUpdateRecommended),
                "it is labelled Security update recommended, which the authorization does not name",
            ),
            (
                with(&|a| a.label = Label::UpdateWithCaution),
                "it is labelled Update with caution",
            ),
            (
                with(&|a| a.executable = false),
                "steward cannot run it where it runs",
            ),
            (
                with(&|a| a.rights = Rights::Root),
                "it needs administrator or root rights",
            ),
            (
                with(&|a| a.status = Status::Blocked),
                "not prepared for approval: it is blocked",
            ),
            (
                with(&|a| a.undone = true),
                "it ran and was verified before, yet the latest scan shows its old version",
            ),
            (
                versions("7.6.3", "8.0.0"),
                "7.6.3 → 8.0.0 is a major-version jump",
            ),
            (
                versions("0.22.0", "0.23.0"),
                "0.22.0 → 0.23.0 is a major-version jump",
            ),
            (
                versions("7.6.3", "7.8.6-rc.1"),
                "7.8.6-rc.1 is a pre-release",
            ),
            (versions("7.6.3", "7.6.3"), "7.6.3 is not newer than 7.6.3"),
            (versions("7.6.3", "7.6.2"), "7.6.2 is not newer than 7.6.3"),
            (
                versions("7.6.3", "latest"),
                "7.6.3 or latest is not a semver version",
            ),
        ];
        for (a, why) in not {
            let e = base.explain(&a, NOW).unwrap_err();
            assert!(e.starts_with(why), "{why}: {e}");
            assert!(!base.covers(&a, NOW));
        }
        for a in [
            versions("7.6.3", "7.6.4"),
            versions("0.22.0", "0.22.1"),
            versions("1.0.0", "1.99.0"),
        ] {
            assert!(base.covers(&a, NOW), "{} → {}", a.installed, a.target);
        }
        // Environment without case; a named label; PyPI names by PEP 503.
        let distro = Authorization {
            environment: "wsl:Ubuntu-26.04".into(),
            ..base.clone()
        };
        assert!(distro.covers(&with(&|a| a.environment = "wsl:ubuntu-26.04".into()), NOW));
        let security = Authorization {
            labels: vec![Label::SecurityUpdateRecommended],
            ..base.clone()
        };
        assert!(security.covers(&with(&|a| a.label = Label::SecurityUpdateRecommended), NOW));
        assert!(
            !security.covers(&action(), NOW),
            "Safe to update not listed"
        );
        let every = Authorization {
            package: None,
            ..base.clone()
        };
        assert!(every.covers(&with(&|a| a.package = "other".into()), NOW));
        let uv = |package: &str, installed: &str, target: &str| {
            let (p, i, t) = (
                package.to_string(),
                installed.to_string(),
                target.to_string(),
            );
            with(&move |a: &mut Action| {
                a.manager = Manager::Uv;
                a.package = p.clone();
                a.installed = i.clone();
                a.target = t.clone();
            })
        };
        let pypi = Authorization {
            manager: Manager::Uv,
            package: Some("Black_Formatter".into()),
            ..base.clone()
        };
        assert!(pypi.covers(&uv("black-formatter", "6.0", "6.1"), NOW));
        for (installed, target, why) in [
            ("6.0", "7.0", "6.0 → 7.0 is a major-version jump"),
            ("1!6.0", "1!6.1", ""),
            ("6.0", "1!6.1", "6.0 → 1!6.1 is a major-version jump"),
            ("6.0", "6.1rc1", "6.1rc1 is a pre-release"),
            ("6.0", "6.1.dev1", "6.1.dev1 is a pre-release"),
            (
                "0.0.0.1",
                "0.0.0.2",
                "0.0.0.1 → 0.0.0.2 is a major-version jump",
            ),
        ] {
            let got = pypi.explain(&uv("black-formatter", installed, target), NOW);
            match why {
                "" => assert_eq!(got, Ok(()), "{installed} → {target}"),
                why => assert_eq!(got, Err(why.to_string()), "{installed} → {target}"),
            }
        }
        // Level 3's own checks hold for a manager the format refuses, should Level 2 ever widen.
        let rustup = Authorization {
            manager: Manager::Rustup,
            package: None,
            ..base.clone()
        };
        let a = with(&|a| a.manager = Manager::Rustup);
        assert_eq!(
            rustup.explain(&a, NOW),
            Err("steward does not run rustup".into())
        );
    }

    #[test]
    fn it_covers_from_created_until_expires() {
        let base = auth("aaaaaaaaaaaa");
        let expires = T0 + 30 * DAY_MS;
        for (now, state) in [
            (T0 - 1, State::NotYet),
            (T0, State::Active),
            (expires - 1, State::Active),
            (expires, State::Expired),
        ] {
            assert_eq!(base.state(now), state, "{now}");
            assert_eq!(base.covers(&action(), now), state == State::Active, "{now}");
        }
        assert_eq!(
            base.explain(&action(), expires),
            Err(format!(
                "the authorization expired at {}",
                format_utc(expires)
            ))
        );
        assert_eq!(
            base.explain(&action(), T0 - 1),
            Err(format!("the authorization starts at {}", format_utc(T0)))
        );
    }

    /// Below Level 2 the reason names the policy, so "covers nothing" is never left to guess.
    #[test]
    fn an_action_not_prepared_says_why() {
        let recommended = Action {
            status: Status::Recommended,
            why: "run it yourself".into(),
            policy: Some(Decision {
                outcome: Outcome::Level(1),
                rule: None,
                why: "no policy file; the default is Level 1".into(),
            }),
            ..action()
        };
        assert_eq!(
            auth("aaaaaaaaaaaa").explain(&recommended, NOW),
            Err(
                "not prepared for approval: it is recommended (Level 1: no policy file; the \
                 default is Level 1)"
                    .into()
            )
        );
        let elsewhere = Action {
            policy: Some(Decision {
                outcome: Outcome::Level(2),
                rule: Some(1),
                why: "rule 1 (global: Level 2) decides".into(),
            }),
            why: "steward runs actions only where it runs".into(),
            ..recommended
        };
        assert_eq!(
            auth("aaaaaaaaaaaa").explain(&elsewhere, NOW),
            Err(
                "not prepared for approval: it is recommended (steward runs actions only where \
                 it runs)"
                    .into()
            )
        );
    }

    #[test]
    fn the_smallest_covering_id_wins_whatever_the_order_of_the_file() {
        let expired = Authorization {
            expires: format_utc(T0 + 1000),
            ..auth("000000000000")
        };
        let (b, c) = (auth("bbbbbbbbbbbb"), auth("cccccccccccc"));
        for list in [
            vec![expired.clone(), c.clone(), b.clone()],
            vec![b.clone(), expired.clone(), c.clone()],
        ] {
            let all = Authorizations { list, exists: true };
            assert_eq!(
                all.covering(&action(), NOW).map(|x| x.id.as_str()),
                Some("bbbbbbbbbbbb")
            );
            let mut actions = [action()];
            mark(&mut actions, &all, NOW);
            assert_eq!(
                actions[0].authorization,
                Some(Authorized {
                    id: "bbbbbbbbbbbb".into(),
                    text: format!(
                        "host npm semver; Safe to update; at most a minor-version jump; until {}",
                        format_utc(T0 + 30 * DAY_MS)
                    ),
                })
            );
        }
        let mut actions = [action()];
        mark(
            &mut actions,
            &Authorizations {
                list: vec![expired],
                exists: true,
            },
            NOW,
        );
        assert_eq!(actions[0].authorization, None);
    }

    #[test]
    fn new_makes_a_valid_entry_with_an_id_from_its_content() {
        let make = |days| {
            Authorization::new(
                "host",
                Manager::Npm,
                Some("semver"),
                &[Label::SafeToUpdate],
                days,
                T0 + 999,
            )
        };
        let a = make(30).unwrap();
        assert_eq!(a.created, format_utc(T0));
        assert_eq!(a.expires, format_utc(T0 + 30 * DAY_MS));
        assert_eq!(a.id.len(), 12);
        assert!(
            a.id.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
        assert_eq!(make(30).unwrap().id, a.id, "the same content, the same id");
        assert_ne!(make(31).unwrap().id, a.id);
        assert!(make(1).is_ok() && make(90).is_ok());
        let any = Authorization::new("host", Manager::Npm, None, &[Label::SafeToUpdate], 1, T0);
        assert!(
            any.unwrap().describe().starts_with(
                "host npm (any package); Safe to update; at most a minor-version jump"
            )
        );
        for days in [0, 91] {
            let e = make(days).unwrap_err().to_string();
            assert_eq!(
                e,
                format!("an authorization lasts 1 to 90 days, not {days}")
            );
        }
        let e = Authorization::new(
            "host",
            Manager::Npm,
            None,
            &[Label::UpdateWithCaution],
            30,
            T0,
        );
        assert!(
            e.unwrap_err()
                .to_string()
                .starts_with("Update with caution is never authorized")
        );
        let e = Authorization::new("host", Manager::Pip, None, &[Label::SafeToUpdate], 30, T0);
        assert!(e.is_err(), "pip is never authorized");
    }

    #[test]
    fn add_and_revoke_write_the_file_and_refuse_an_invalid_one() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("nested").join(FILE_NAME);
        let a =
            Authorization::new("host", Manager::Npm, None, &[Label::SafeToUpdate], 30, T0).unwrap();
        let b = Authorization::new(
            "wsl:Ubuntu-26.04",
            Manager::Uv,
            Some("cowsay"),
            &[Label::SafeToUpdate],
            7,
            T0,
        )
        .unwrap();
        add(&file, a.clone()).unwrap();
        add(&file, b.clone()).unwrap();
        assert_eq!(
            Authorizations::load(&file).unwrap().list,
            [a.clone(), b.clone()]
        );
        let e = add(&file, a.clone()).unwrap_err().to_string();
        assert!(
            e.starts_with(&format!("authorization {} is already in", a.id)),
            "{e}"
        );
        assert_eq!(revoke(&file, &a.id).unwrap(), a);
        assert_eq!(
            Authorizations::load(&file).unwrap().list,
            std::slice::from_ref(&b)
        );
        let e = revoke(&file, &a.id).unwrap_err().to_string();
        assert_eq!(
            e,
            format!("no authorization {} in {}", a.id, file.display())
        );
        let names: Vec<_> = std::fs::read_dir(file.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, [FILE_NAME], "no temporary file left behind");
        // Neither rewrites a file it cannot parse.
        let broken = "{\"authorizations\": [{\"id\": \"x\"}]}";
        std::fs::write(&file, broken).unwrap();
        assert!(add(&file, a.clone()).is_err());
        assert!(revoke(&file, &b.id).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), broken);
    }

    #[test]
    fn scope_lists_each_authorizations_actions_covered_or_why_not() {
        let plan = Plan {
            actions: vec![
                action(),
                Action {
                    id: "222222222222".into(),
                    target: "8.0.0".into(),
                    ..action()
                },
                Action {
                    id: "333333333333".into(),
                    manager: Manager::Pipx,
                    ..action()
                },
            ],
            ..Plan::default()
        };
        let all = Authorizations {
            list: vec![auth("aaaaaaaaaaaa")],
            exists: true,
        };
        let s = scope(&plan, &all, NOW);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].state, State::Active);
        let lines: Vec<String> = s[0].actions.iter().map(|(a, c)| scope_line(a, c)).collect();
        assert_eq!(
            lines,
            [
                "0123456789ab host npm semver 7.6.3 → 7.8.6: covered",
                "222222222222 host npm semver 7.6.3 → 8.0.0: not covered: 7.6.3 → 8.0.0 is a \
                 major-version jump",
            ]
        );
        assert!(
            scope_text(&Plan::default(), &all, NOW)
                .ends_with("no action of the plan is in its scope\n")
        );
    }
}
