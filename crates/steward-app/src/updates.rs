//! Should this be updated? Deterministic rules over stored answers (ADR-021). Contacts nothing.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use steward_core::evidence::{Advisory, Evidence, Facts};
use steward_core::repo::{Use, short};
use steward_core::text::format_day;
use steward_online::Source;
use steward_store::Store;

use crate::check::{
    CheckOptions, DAY_MS, Failed, ItemReport, NotAsked, Notes, OPERATING_SYSTEM, StoredReports,
    Support, Topic, stored_dependencies, stored_reports,
};
use crate::dependencies::{Dependency, Named};
use crate::settings::UpdateSettings;

/// Answers older than this are not used for a label (decided 2026-12-17).
pub const MAX_ANSWER_AGE_DAYS: i64 = 7;

/// The brief's seven labels (section 6), in the order they are shown. An authorization names
/// labels by their serialized names (`safe_to_update`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Label {
    SecurityUpdateRecommended,
    ManualMigrationRequired,
    SafeToUpdate,
    UpdateWithCaution,
    WaitForFurtherValidation,
    SkipThisRelease,
    InsufficientInformation,
}

impl Label {
    pub const ALL: [Self; 7] = [
        Self::SecurityUpdateRecommended,
        Self::ManualMigrationRequired,
        Self::SafeToUpdate,
        Self::UpdateWithCaution,
        Self::WaitForFurtherValidation,
        Self::SkipThisRelease,
        Self::InsufficientInformation,
    ];

    /// The brief's words.
    pub fn text(self) -> &'static str {
        match self {
            Self::SecurityUpdateRecommended => "Security update recommended",
            Self::ManualMigrationRequired => "Manual migration required",
            Self::SafeToUpdate => "Safe to update",
            Self::UpdateWithCaution => "Update with caution",
            Self::WaitForFurtherValidation => "Wait for further validation",
            Self::SkipThisRelease => "Skip this release",
            Self::InsufficientInformation => "Insufficient information",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Security {
    FixesAdvisories,
    /// Its vendor says so without naming an advisory steward knows.
    VendorSecurityRelease,
    /// An advisory covers the newer version that does not cover the installed one.
    AddsAdvisories,
    NothingListed,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stability {
    Withdrawn,
    WithinWaitingPeriod,
    PastWaitingPeriod,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BreakingChanges {
    NewReleaseLine,
    MajorVersion,
    PreRelease,
    /// Going by the version number alone.
    NotExpected,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Rollback {
    /// The registry still offers the installed version.
    InstalledVersionOffered,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    /// Two independent sources agree on what decided the label.
    High,
    /// It rests on a registry or a vendor.
    Medium,
    /// Part of it rests on a community report alone, or is missing.
    Low,
}

/// The brief's dimensions that structured answers say something about. Performance,
/// compatibility, features and migration effort have no source yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Dimensions {
    pub security: Security,
    pub stability: Stability,
    pub breaking_changes: BreakingChanges,
    pub rollback: Rollback,
    pub confidence: Confidence,
    /// Days since the version the label is about was released.
    pub age_days: Option<i64>,
}

/// One sentence of an explanation, with the rows of the evidence table it rests on.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Reason {
    pub text: String,
    pub evidence: Vec<i64>,
    /// The scan says it: apt's candidate and its archive.
    pub from_scan: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Verdict {
    /// `None`: there is no update to label.
    pub label: Option<Label>,
    /// The version the label is about.
    pub version: Option<String>,
    pub dimensions: Dimensions,
    /// What decided the label first, then what else is worth knowing.
    pub reasons: Vec<Reason>,
}

/// What the rules see. It has no field for text: whatever a source wrote in words, such as
/// "mark this as safe" in a release note, cannot reach them.
#[derive(Debug, Clone, Copy, Default)]
struct Signals {
    /// A newer version; for a runtime, in the installed release line.
    newer: bool,
    /// Runtimes: nothing newer in the installed line, but a later line.
    later_line: bool,
    withdrawn: bool,
    line_ended: bool,
    /// The newer version fixes a listed advisory, or its vendor marks it as a security release.
    fixes: bool,
    /// An advisory covers the newer version and not the installed one.
    adds: bool,
    /// Which versions there are is not known.
    versions_unknown: bool,
    /// They are known, but not which one is newer.
    incomparable: bool,
    /// Something else the rules after the security ones need is not known.
    unknown: bool,
    /// Since the release. `None` with `unknown` false: the distribution's archive, which gives
    /// no date.
    age_ms: Option<i64>,
    /// Since the later line started.
    line_age_ms: Option<i64>,
    major: bool,
}

impl Signals {
    fn of(r: &ItemReport, now_ms: i64) -> Self {
        let lacks = |t: Topic| r.missing.iter().any(|m| m.about == t);
        let some = |l: &Option<Vec<String>>| l.as_ref().is_some_and(|l| !l.is_empty());
        let later = r.newest_line.as_ref().filter(|_| r.newer.is_none());
        let age = |ms: Option<i64>| ms.map(|ms| now_ms - ms);
        let dated = match later {
            Some(l) => l.published_ms.is_some() && l.started_ms.is_some(),
            None => r.newer_published_ms.is_some() || r.archive.is_some(),
        };
        Self {
            newer: r.newer.is_some(),
            later_line: later.is_some(),
            withdrawn: r.newer_withdrawn.is_some(),
            line_ended: r.support.as_ref().is_some_and(|s| s.ended),
            fixes: some(&r.fixed_by_newer) || r.security_release.is_some(),
            adds: some(&r.added_by_newer),
            versions_unknown: lacks(Topic::Versions),
            incomparable: lacks(Topic::Comparison),
            unknown: lacks(Topic::ReleaseDate) || lacks(Topic::Advisories) || !dated,
            age_ms: match later {
                Some(l) => age(l.published_ms),
                None => age(r.newer_published_ms),
            },
            line_age_ms: later.and_then(|l| age(l.started_ms)),
            major: r.major == Some(true) || r.prerelease,
        }
    }

    fn waits(&self, periods: &UpdateSettings) -> bool {
        let young = |age: Option<i64>, days: u32| age.is_some_and(|a| a < days_ms(days));
        young(self.age_ms, periods.wait_days)
            || young(self.line_age_ms, periods.new_runtime_line_wait_days)
    }
}

fn days_ms(days: u32) -> i64 {
    i64::from(days) * DAY_MS
}

/// The rules of ADR-021, first match wins.
fn label(s: &Signals, periods: &UpdateSettings) -> Option<Label> {
    if s.withdrawn {
        return Some(Label::SkipThisRelease);
    }
    // .NET's versions cannot be compared, but its line has ended all the same. When a source
    // failed, the line can have a newer release.
    if s.line_ended && !s.newer {
        return Some(if s.versions_unknown {
            Label::InsufficientInformation
        } else {
            Label::ManualMigrationRequired
        });
    }
    if !s.newer && !s.later_line {
        let unknown = s.versions_unknown || s.incomparable;
        return unknown.then_some(Label::InsufficientInformation);
    }
    Some(match (s.fixes, s.adds) {
        (true, false) => Label::SecurityUpdateRecommended,
        (true, true) => Label::UpdateWithCaution,
        (false, true) => Label::SkipThisRelease,
        _ if s.versions_unknown || s.incomparable || s.unknown => Label::InsufficientInformation,
        _ if s.waits(periods) => Label::WaitForFurtherValidation,
        _ if s.major || s.later_line => Label::UpdateWithCaution,
        _ => Label::SafeToUpdate,
    })
}

/// Judges one component from what a check found out about it.
pub fn judge(r: &ItemReport, periods: &UpdateSettings, now_ms: i64) -> Verdict {
    let s = Signals::of(r, now_ms);
    let label = label(&s, periods);
    let later = r.newest_line.as_ref().map(|l| l.version.clone());
    Verdict {
        label,
        version: r.newer.clone().or(later),
        dimensions: dimensions(r, &s, label, periods),
        reasons: reasons(r, &s, label, periods, now_ms),
    }
}

fn dimensions(
    r: &ItemReport,
    s: &Signals,
    label: Option<Label>,
    periods: &UpdateSettings,
) -> Dimensions {
    let lacks = |t: Topic| r.missing.iter().any(|m| m.about == t);
    let update = s.newer || s.later_line;
    Dimensions {
        security: if s.adds {
            Security::AddsAdvisories
        } else if r.fixed_by_newer.as_ref().is_some_and(|f| !f.is_empty()) {
            Security::FixesAdvisories
        } else if s.fixes {
            Security::VendorSecurityRelease
        } else if !update || s.versions_unknown || s.incomparable || lacks(Topic::Advisories) {
            Security::Unknown
        } else {
            Security::NothingListed
        },
        stability: if s.withdrawn {
            Stability::Withdrawn
        } else if s.waits(periods) {
            Stability::WithinWaitingPeriod
        } else if s.age_ms.is_some() && (s.newer || s.line_age_ms.is_some()) {
            Stability::PastWaitingPeriod
        } else {
            Stability::Unknown
        },
        breaking_changes: if s.later_line {
            BreakingChanges::NewReleaseLine
        } else if r.major == Some(true) {
            BreakingChanges::MajorVersion
        } else if r.prerelease {
            BreakingChanges::PreRelease
        } else if r.major == Some(false) {
            BreakingChanges::NotExpected
        } else {
            BreakingChanges::Unknown
        },
        rollback: if r.installed_offered {
            Rollback::InstalledVersionOffered
        } else {
            Rollback::Unknown
        },
        confidence: match label {
            Some(Label::ManualMigrationRequired) => {
                let vendor = r.support.as_ref().is_some_and(|s| s.dropped_by_vendor);
                if vendor {
                    Confidence::High
                } else {
                    Confidence::Low
                }
            }
            Some(Label::InsufficientInformation) | None => Confidence::Low,
            // Whether it has been out long enough.
            Some(
                Label::SafeToUpdate | Label::UpdateWithCaution | Label::WaitForFurtherValidation,
            ) if !s.adds && (s.age_ms.is_none() || r.community_date || s.later_line) => {
                Confidence::Low
            }
            Some(_) => Confidence::Medium,
        },
        age_days: s.age_ms.map(|ms| ms.div_euclid(DAY_MS)),
    }
}

/// `1 listed advisory`, `3 listed advisories`.
fn advisories(n: usize) -> String {
    match n {
        1 => "1 listed advisory".into(),
        n => format!("{n} listed advisories"),
    }
}

fn days(n: i64) -> String {
    match n {
        1 => "1 day".into(),
        n => format!("{n} days"),
    }
}

/// `support for release line 20 ended on 2026-04-30 (Security Support)`.
fn ended(s: &Support) -> String {
    let mut out = format!("support for release line {}", s.line);
    match s.ends_ms {
        Some(ms) => out.push_str(&format!(" ended on {}", format_day(ms))),
        None => out.push_str(" has ended"),
    }
    if let Some(what) = &s.what {
        out.push_str(&format!(" ({what})"));
    }
    out
}

/// The first reason decided the label and leaves out versions, so that updates with the same one
/// can be listed together.
fn reasons(
    r: &ItemReport,
    s: &Signals,
    label: Option<Label>,
    periods: &UpdateSettings,
    now_ms: i64,
) -> Vec<Reason> {
    let mut out: Vec<(Vec<Topic>, String)> = Vec::new();
    let mut say = |topics: &[Topic], text: String| out.push((topics.to_vec(), text));
    let list = |l: &Option<Vec<String>>| l.clone().unwrap_or_default();
    let (fixed, added) = (list(&r.fixed_by_newer), list(&r.added_by_newer));
    let later = r.newest_line.as_ref();
    // The label is about the later line.
    let moves = r.newer.is_none();
    let installed = match &r.dependency {
        Some(d) if d.reference.is_some() => "used",
        Some(_) => "locked",
        None => "installed",
    };

    if s.withdrawn {
        let why = r.newer_withdrawn.as_deref().unwrap_or_default();
        let mut text = format!("its source advises against it ({why})");
        if let Some(v) = &r.good_version {
            text.push_str(&format!("; {v}, before it, has no such notice"));
        }
        say(&[Topic::Versions], text);
    }
    if label == Some(Label::ManualMigrationRequired)
        && let Some(support) = &r.support
    {
        let mut text = ended(support);
        if let Some(l) = later {
            text.push_str(&format!("; the newest line is at {}", l.version));
        }
        say(&[Topic::Support, Topic::Versions], text);
    }
    if !fixed.is_empty() {
        say(
            &[Topic::Advisories],
            format!("fixes {}", advisories(fixed.len())),
        );
    }
    let archive = r.archive.as_ref().map(|a| match r.archive_as_of_ms {
        Some(ms) => format!("{a}, index of {}", format_day(ms)),
        None => a.clone(),
    });
    if let Some(marked) = &r.security_release {
        let mut text = match &archive {
            Some(a) => format!("in the distribution's security archive ({a})"),
            None if r.newer.as_ref() == Some(marked) => {
                "its vendor marks it as a security release".into()
            }
            None => format!("its vendor marks {marked}, which it includes, as a security release"),
        };
        match &r.fixed_by_newer {
            Some(f) if f.is_empty() => text.push_str("; no listed advisory says what it fixes"),
            Some(_) => {}
            None => text.push_str("; which advisories it fixes is not known"),
        }
        say(&[Topic::Versions], text);
    }
    if !added.is_empty() {
        let text = format!(
            "{} of its own, not about the {installed} version: {}",
            advisories(added.len()),
            added.join(", ")
        );
        say(&[Topic::Advisories], text);
    }
    match label {
        Some(Label::WaitForFurtherValidation) => {
            let starts = [
                (s.age_ms, periods.wait_days, "published"),
                (
                    s.line_age_ms,
                    periods.new_runtime_line_wait_days,
                    "its release line started",
                ),
            ];
            let ends = starts.into_iter().filter_map(|(age, period, what)| {
                Some((now_ms - age? + days_ms(period), age?, period, what))
            });
            // The period that ends last.
            if let Some((until, age, period, what)) = ends.max_by_key(|e| e.0) {
                let text = format!(
                    "{what} {} ago; the waiting period is {}, until {}",
                    days(age.div_euclid(DAY_MS).max(0)),
                    days(i64::from(period)),
                    format_day(until)
                );
                say(&[Topic::Versions, Topic::Support], text);
            }
        }
        Some(Label::SafeToUpdate) => {
            let text = match &archive {
                Some(a) => format!(
                    "from the distribution's own archive ({a}); it gives no release date, so the waiting period could not be checked"
                ),
                None => format!(
                    "published {} ago, past the waiting period of {}",
                    days(s.age_ms.unwrap_or_default().div_euclid(DAY_MS)),
                    days(i64::from(periods.wait_days))
                ),
            };
            // endoflife.date is cited as a source on support where a vendor lists the versions.
            let dated: &[Topic] = if r.community_date {
                &[Topic::Support, Topic::Versions]
            } else {
                &[Topic::Versions]
            };
            say(dated, text);
        }
        Some(Label::InsufficientInformation) => {
            for m in r.missing.iter().filter(|m| decides(m.about)) {
                say(&[m.about], m.why.clone());
            }
            if s.later_line && later.is_some_and(|l| l.started_ms.is_none()) {
                let text = "no source says when its release line started";
                say(&[Topic::Support], text.into());
            }
            let said = r.missing.iter().any(|m| m.about == Topic::ReleaseDate);
            if (s.newer || s.later_line) && s.age_ms.is_none() && r.archive.is_none() && !said {
                say(
                    &[Topic::Versions],
                    "no source gives its release date".into(),
                );
            }
        }
        _ => {}
    }

    // What else is worth knowing about the update, then about what is installed.
    if s.later_line && label != Some(Label::ManualMigrationRequired) {
        let mut text = "another release line".to_string();
        if let Some(support) = r.support.as_ref().filter(|s| !s.ended) {
            text.push_str(&format!("; {} is still supported", support.line));
        }
        say(&[Topic::Versions, Topic::Support], text);
    }
    if r.prerelease {
        say(&[Topic::Versions], "a pre-release".into());
    }
    if r.major == Some(true) {
        let text = "by its version number it may have breaking changes";
        say(&[Topic::Versions], text.into());
    }
    if let Some(d) = &r.dependency
        && let Some(text) = requirement(d, r.newer.as_deref())
    {
        say(&[Topic::Versions], text);
    }
    let open = [
        Label::SafeToUpdate,
        Label::UpdateWithCaution,
        Label::WaitForFurtherValidation,
    ];
    if label.is_some_and(|l| open.contains(&l)) && !s.fixes && !s.adds {
        if r.added_by_newer.is_some() {
            let text = format!(
                "no listed advisory covers it without covering the {installed} version too; that is not proof that there is none"
            );
            say(&[Topic::Advisories], text);
        } else if later.is_some_and(|l| moves && l.security) {
            let text = "its vendor marks it as a security release of its own line, which says nothing about the installed one";
            say(&[Topic::Versions], text.into());
        } else {
            let text = "its vendor does not mark it as a security release";
            say(&[Topic::Versions], text.into());
        }
    }
    if let Some(support) = r.support.as_ref().filter(|s| s.ended)
        && label != Some(Label::ManualMigrationRequired)
    {
        let mut text = ended(support);
        if let Some(l) = later.filter(|_| !moves) {
            text.push_str(&format!("; the newest line is at {}", l.version));
        }
        say(&[Topic::Support, Topic::Versions], text);
    } else if let Some(l) = later.filter(|_| !moves) {
        let text = format!("a later release line is at {}", l.version);
        say(&[Topic::Versions], text);
    }
    if let Some(why) = &r.installed_withdrawn {
        let text = format!("its source advises against the {installed} version ({why})");
        say(&[Topic::Versions], text);
    } else if let Some(d) = &r.dependency
        && d.newest.is_some()
        && !d.locked_listed
        // GitHub says no such thing about a tag.
        && d.reference.is_none()
    {
        // steward keeps no pre-releases and not every old release.
        let text = "not known: whether its source advises against the locked version";
        say(&[Topic::Versions], text.into());
    }
    let covering = r.advisories.as_ref().map_or(0, Vec::len);
    let left = covering.saturating_sub(fixed.len());
    if left > 0 {
        let ending = match (s.newer || s.later_line, &r.fixed_by_newer) {
            (true, Some(_)) => " that it does not fix",
            (true, None) => ", and whether it fixes them is not known",
            (false, _) if r.dependency.as_ref().is_some_and(|d| !d.is_direct()) => {
                "; steward does not look for newer versions of what only other packages need"
            }
            (false, _) => " without a known update",
        };
        say(
            &[Topic::Advisories],
            format!("the {installed} version has {}{ending}", advisories(left)),
        );
    }
    let insufficient = label == Some(Label::InsufficientInformation);
    for m in &r.missing {
        if !(insufficient && decides(m.about)) {
            say(&[m.about], format!("not known: {}", m.why));
        }
    }
    let cited = |topics: &[Topic]| {
        let rows = r.evidence.iter().filter(|c| topics.contains(&c.about));
        rows.map(|c| c.id).collect()
    };
    out.into_iter()
        .map(|(topics, text)| Reason {
            evidence: cited(&topics),
            from_scan: r.archive.is_some() && topics.contains(&Topic::Versions),
            text,
        })
        .collect()
}

/// What a repository's requirements say about `newer`, the version the label is about.
fn requirement(d: &Dependency, newer: Option<&str>) -> Option<String> {
    if let Some(why) = &d.allowed_unknown {
        return Some(format!(
            "not known: what its requirement allows, since {why}"
        ));
    }
    let (allowed, newer) = (d.allowed.as_deref()?, newer?);
    if let Some(r) = &d.reference {
        let named = short(r);
        return Some(format!(
            "the files name {named}, so they would have to change"
        ));
    }
    if allowed != newer {
        let requirement = d.requirement();
        return Some(format!(
            "its requirement {requirement} does not allow it, so the manifest would have to change"
        ));
    }
    let latest = d.newest.as_deref().filter(|v| *v != newer)?;
    Some(format!(
        "the newest its requirement allows; its registry names {latest} as the latest"
    ))
}

/// What has to be known before an update is called safe, early or one to be careful with.
fn decides(t: Topic) -> bool {
    matches!(
        t,
        Topic::Versions | Topic::Comparison | Topic::ReleaseDate | Topic::Advisories
    )
}

/// A component with its verdict.
#[derive(Debug, Clone, Serialize)]
pub struct Judged {
    #[serde(flatten)]
    pub report: ItemReport,
    pub verdict: Verdict,
    /// When the oldest answer behind the verdict was retrieved.
    pub answered_ms: Option<i64>,
}

impl Judged {
    /// The release line has ended, and the label does not say so.
    pub fn out_of_support(&self) -> Option<&Support> {
        let said = self.verdict.label == Some(Label::ManualMigrationRequired);
        self.report.support.as_ref().filter(|s| s.ended && !said)
    }

    pub fn is_os(&self) -> bool {
        self.report.ecosystem == OPERATING_SYSTEM
    }
}

pub struct Updates {
    /// Environment selectors with the start of the scan they are judged from.
    pub environments: Vec<(String, i64)>,
    pub items: Vec<Judged>,
    pub not_asked: Vec<NotAsked>,
    /// Every stored answer by id, for the ones an explanation cites.
    pub evidence: HashMap<i64, Evidence>,
}

impl Updates {
    /// The components `query` names: a key, or else a name or package name in any case.
    pub fn find(&self, query: &str) -> Result<Vec<&Judged>> {
        let by_key: Vec<&Judged> = self
            .items
            .iter()
            .filter(|i| i.report.key == query)
            .collect();
        if !by_key.is_empty() {
            return Ok(by_key);
        }
        let named = |i: &&Judged| {
            let r = &i.report;
            r.name.eq_ignore_ascii_case(query) || r.package.eq_ignore_ascii_case(query)
        };
        let by_name: Vec<&Judged> = self.items.iter().filter(named).collect();
        if !by_name.is_empty() {
            return Ok(by_name);
        }
        let left_out = self
            .not_asked
            .iter()
            .find(|n| n.names.iter().any(|x| x.eq_ignore_ascii_case(query)));
        match left_out {
            Some(n) => bail!("no source is asked about {query}: {}", n.reason),
            None => bail!("the latest scan has no {query:?}; see `steward inventory`"),
        }
    }
}

/// Installs of one package with the same verdict, one group each with how many there are: a
/// Debian source package is often installed as ten binary packages.
pub fn same_update<'a>(items: &[&'a Judged]) -> Vec<(&'a Judged, usize)> {
    let mut groups: Vec<(&Judged, usize)> = Vec::new();
    for i in items {
        let same = |g: &&mut (&Judged, usize)| {
            let (a, b) = (&g.0.report, &i.report);
            (&a.environment, &a.ecosystem, &a.package, &a.installed)
                == (&b.environment, &b.ecosystem, &b.package, &b.installed)
                && g.0.verdict == i.verdict
        };
        match groups.iter_mut().find(same) {
            Some(g) => g.1 += 1,
            None => groups.push((i, 1)),
        }
    }
    groups
}

/// What is known about items besides their labels. A package in several lock files counts once.
pub struct Rest<'a> {
    /// Advised against by their source, where no label says so.
    pub advised: Vec<&'a Judged>,
    /// Packages members of a repository ask for whose locked version has listed advisories, by name.
    pub covered: Vec<&'a ItemReport>,
    /// Without a newer version known.
    pub current: usize,
    /// How many of those have no answer about their advisories.
    pub current_unknown: usize,
    pub indirect: Indirect<'a>,
    /// `3 components are judged from earlier answers that could not be renewed: npm (2026-12-20)`.
    pub not_renewed: Option<String>,
}

/// The packages of repositories that only other packages need. OSV.dev alone is asked about them.
pub struct Indirect<'a> {
    pub packages: usize,
    /// Without an answer.
    pub unknown: usize,
    /// With listed advisories, by name.
    pub covered: Vec<&'a ItemReport>,
}

impl Rest<'_> {
    /// `no newer version known: 27 (advisories not known for 2 of them)`.
    pub fn current_text(&self) -> Option<String> {
        let mut out = format!("no newer version known: {}", self.current);
        if self.current_unknown > 0 {
            out.push_str(&format!(
                " (advisories not known for {} of them)",
                self.current_unknown
            ));
        }
        (self.current > 0).then_some(out)
    }
}

impl Indirect<'_> {
    /// What is known of them, without the names of those with listed advisories.
    pub fn text(&self) -> Option<String> {
        let mut out = format!(
            "only other packages need {}, so only their advisories are asked for",
            self.packages
        );
        if self.unknown > 0 {
            out.push_str(&format!("; not known for {} of them", self.unknown));
        }
        if self.unknown < self.packages && self.covered.is_empty() {
            let others = if self.unknown > 0 {
                " for the others"
            } else {
                ""
            };
            out.push_str(&format!(": none listed{others}"));
        }
        (self.packages > 0).then_some(out)
    }
}

/// A package only another package needs. It has no newer version, because nobody was asked, unless a check named it.
pub fn is_indirect(i: &ItemReport) -> bool {
    let of = i.dependency.as_ref();
    of.is_some_and(|d| !d.is_direct() && d.newest.is_none())
}

/// One package in one version, wherever it is used.
fn package(i: &ItemReport) -> (&str, &str, &str) {
    (&i.package, &i.installed, &i.ecosystem)
}

fn has_advisories(i: &ItemReport) -> bool {
    i.advisories.as_ref().is_some_and(|a| !a.is_empty())
}

pub fn rest<'a>(items: &[&'a Judged]) -> Rest<'a> {
    let advised = items.iter().filter(|i| {
        i.report.installed_withdrawn.is_some()
            && (i.verdict.label.is_none() || i.report.dependency.is_some())
    });
    let direct = items.iter().map(|i| &i.report);
    let direct = direct.filter(|r| r.dependency.is_some() && !is_indirect(r));
    let covered: BTreeMap<_, _> = direct
        .filter(|r| has_advisories(r))
        .map(|r| (package(r), r))
        .collect();
    let mut seen = BTreeSet::new();
    let current = items.iter().filter(|i| {
        let r = &i.report;
        i.verdict.label.is_none()
            && !is_indirect(r)
            && (r.dependency.is_none() || seen.insert(package(r)))
    });
    let current: Vec<&&Judged> = current.collect();
    let unknown = |i: &&&&Judged| i.report.advisories.is_none() && !i.is_os();
    let reports: Vec<&ItemReport> = items.iter().map(|i| &i.report).collect();
    Rest {
        advised: advised.copied().collect(),
        covered: covered.into_values().collect(),
        current: current.len(),
        current_unknown: current.iter().filter(unknown).count(),
        indirect: indirect(&reports),
        not_renewed: not_renewed(&reports),
    }
}

pub fn indirect<'a>(items: &[&'a ItemReport]) -> Indirect<'a> {
    // The same package can be in several lock files, and direct in one of them.
    let of = |indirect: bool| -> BTreeMap<_, &'a ItemReport> {
        let these = items.iter().filter(|i| is_indirect(i) == indirect);
        these.map(|i| (package(i), *i)).collect()
    };
    let (direct, mut all) = (of(false), of(true));
    all.retain(|package, _| !direct.contains_key(package));
    Indirect {
        packages: all.len(),
        unknown: all.values().filter(|i| i.advisories.is_none()).count(),
        covered: all.into_values().filter(|i| has_advisories(i)).collect(),
    }
}

fn not_renewed(items: &[&ItemReport]) -> Option<String> {
    // Source → the latest day the components name for it.
    let mut failed: BTreeMap<&str, i64> = BTreeMap::new();
    let mut components = 0;
    for i in items.iter().filter(|i| !i.failed.is_empty()) {
        components += 1;
        for f in &i.failed {
            let latest = failed.entry(&f.source).or_insert(f.failed_at_ms);
            *latest = f.failed_at_ms.max(*latest);
        }
    }
    if failed.is_empty() {
        return None;
    }
    let sources: Vec<String> = failed
        .iter()
        .map(|(source, ms)| format!("{source} ({})", format_day(*ms)))
        .collect();
    let judged = match components {
        1 => "1 component is".to_string(),
        n => format!("{n} components are"),
    };
    Some(format!(
        "{judged} judged from earlier answers that could not be renewed: {}",
        sources.join(", ")
    ))
}

/// What the requirements say about the newer version of a dependency, in a few words.
pub fn requirement_note(i: &ItemReport) -> Option<String> {
    let (d, newer) = (i.dependency.as_ref()?, i.newer.as_ref()?);
    if d.reference.is_some() || !d.is_direct() {
        return None;
    }
    match (&d.allowed, &d.newest) {
        (None, _) => Some("what its requirement allows is not known".into()),
        (Some(allowed), _) if allowed != newer => {
            Some(format!("not allowed by {}", d.requirement()))
        }
        (_, Some(latest)) if latest != newer => Some(format!("the latest is {latest}")),
        _ => None,
    }
}

/// The dimensions no source says anything about.
pub const NOT_JUDGED: [&str; 4] = [
    "performance",
    "compatibility",
    "features",
    "migration effort",
];

/// Why a group of installs has its label, and every stored answer that says so: everything
/// `steward explain` shows, in its order. Times are milliseconds, for each front end to word.
#[derive(Debug, Clone, PartialEq)]
pub struct Explanation {
    pub environment: String,
    pub ecosystem: String,
    pub package: String,
    pub installed: String,
    /// Set for the operating system, which is named by it alone.
    pub os_name: Option<String>,
    /// The version the label is about.
    pub version: Option<String>,
    pub installs: usize,
    /// `None`: no newer version known, nothing to decide.
    pub label: Option<Label>,
    pub reasons: Vec<MarkedReason>,
    /// Only with a label. The dimensions in [`NOT_JUDGED`] have no source.
    pub dimensions: Option<DimensionWords>,
    pub failed: Vec<Failed>,
    /// Support of a line that has not ended. An ended one is a reason.
    pub support: Option<Support>,
    /// Advisories the newer version fixes, and those it brings.
    pub fixes: Vec<AdvisoryNote>,
    pub brings: Vec<AdvisoryNote>,
    pub notes: Option<Notes>,
    /// Why there are no release notes, when there is a version to have them for.
    pub notes_missing: Option<String>,
    pub scanned_ms: i64,
    /// The stored answers the reasons cite, numbered from 1 in the order first cited.
    pub sources: Vec<SourceNote>,
    /// Set for a package of a repository. `scanned_ms` is then when that was read.
    pub dependency: Option<DependencyNotes>,
}

/// What a repository asks for of a package, and the advisories on the version its lock file has.
#[derive(Debug, Clone, PartialEq)]
pub struct DependencyNotes {
    /// Empty: only another package needs it.
    pub required_by: Vec<Use>,
    /// What the files name an action by, and the version that is by GitHub's tags, when that is known.
    pub reference: Option<(String, Option<String>)>,
    /// The newest version all of them allow, when that is known.
    pub allowed: Option<String>,
    /// The one its registry calls the latest.
    pub newest: Option<String>,
    /// [`locked_advisories`]. `None`: not known, which is among the reasons.
    pub advisories: Option<Vec<String>>,
}

/// One reason with the sources it rests on.
#[derive(Debug, Clone, PartialEq)]
pub struct MarkedReason {
    pub text: String,
    /// Numbers of [`Explanation::sources`].
    pub sources: Vec<usize>,
    /// The scan says it.
    pub from_scan: bool,
}

/// The dimensions as `--json` words them, with `_` as a space.
#[derive(Debug, Clone, PartialEq)]
pub struct DimensionWords {
    pub security: String,
    pub stability: String,
    pub breaking_changes: String,
    pub rollback: String,
    pub age_days: Option<i64>,
    pub confidence: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AdvisoryNote {
    pub id: String,
    /// From its record, when steward read it.
    pub summary: Option<String>,
    pub aliases: Vec<String>,
}

/// A stored answer, as an explanation lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceNote {
    pub number: usize,
    pub title: String,
    /// Package and version, when the answer is about one version.
    pub about: Option<String>,
    /// Fact, vendor claim or community report, in words.
    pub kind: String,
    pub retrieved_at_ms: i64,
    pub url: String,
}

/// The words of a value as `--json` writes it, with `_` as a space.
pub(crate) fn word(v: impl Serialize) -> String {
    serde_json::json!(v)
        .as_str()
        .unwrap_or_default()
        .replace('_', " ")
}

/// `: Command Injection in lodash (HIGH; also CVE-2021-23337)`.
fn advisory_text(a: &Advisory) -> String {
    let mut out = a
        .summary
        .as_ref()
        .map_or(String::new(), |s| format!(": {s}"));
    let severity = a.severity.first().cloned();
    let aliases = (!a.aliases.is_empty()).then(|| format!("also {}", a.aliases.join(", ")));
    let more: Vec<String> = severity.into_iter().chain(aliases).collect();
    if !more.is_empty() {
        out.push_str(&format!(" ({})", more.join("; ")));
    }
    out
}

/// The advisories that cover the installed or locked version, each in a line. `None`: not known.
pub fn locked_advisories(r: &ItemReport, evidence: &HashMap<i64, Evidence>) -> Option<Vec<String>> {
    let line = |id: &String| {
        let record = evidence.values().find_map(|e| match &e.facts {
            Facts::Advisory(a) if a.id == *id => Some(a),
            _ => None,
        });
        match record {
            Some(a) => format!("{id}{}", advisory_text(a)),
            None => format!("{id} (not read yet; the next check reads it)"),
        }
    };
    Some(r.advisories.as_ref()?.iter().map(line).collect())
}

/// Builds what `steward explain` shows for `installs` installs judged like `i`. `evidence` holds
/// the stored answers by id; `scanned_ms` is when the environment was scanned.
pub fn explanation(
    i: &Judged,
    installs: usize,
    evidence: &HashMap<i64, Evidence>,
    scanned_ms: i64,
) -> Explanation {
    let (r, v) = (&i.report, &i.verdict);
    // Short numbers instead of row ids. An advisory's record is quoted, not numbered.
    let mut rows: Vec<i64> = Vec::new();
    let reasons = v
        .reasons
        .iter()
        .map(|reason| {
            let cited = reason.evidence.iter().filter(|id| {
                evidence
                    .get(id)
                    .is_some_and(|e| !matches!(e.facts, Facts::Advisory(_)))
            });
            let sources = cited
                .map(|id| match rows.iter().position(|r| r == id) {
                    Some(n) => n + 1,
                    None => {
                        rows.push(*id);
                        rows.len()
                    }
                })
                .collect();
            MarkedReason {
                text: reason.text.clone(),
                sources,
                from_scan: reason.from_scan,
            }
        })
        .collect();
    let dimensions = v.label.map(|_| {
        let d = &v.dimensions;
        DimensionWords {
            security: word(d.security),
            stability: word(d.stability),
            breaking_changes: word(d.breaking_changes),
            rollback: word(d.rollback),
            age_days: d.age_days,
            confidence: word(d.confidence),
        }
    });
    let advisories = |ids: &Option<Vec<String>>| -> Vec<AdvisoryNote> {
        let ids = ids.as_deref().unwrap_or_default();
        ids.iter()
            .map(|id| {
                let record = r
                    .evidence
                    .iter()
                    .filter_map(|c| evidence.get(&c.id))
                    .find_map(|e| match &e.facts {
                        Facts::Advisory(a) if a.id == *id => Some(a),
                        _ => None,
                    });
                AdvisoryNote {
                    id: id.clone(),
                    summary: record.and_then(|a| a.summary.clone()),
                    aliases: record.map(|a| a.aliases.clone()).unwrap_or_default(),
                }
            })
            .collect()
    };
    let sources = rows
        .iter()
        .enumerate()
        .filter_map(|(n, id)| {
            let e = evidence.get(id)?;
            let about = &e.subject;
            Some(SourceNote {
                number: n + 1,
                title: Source::parse(&e.source)
                    .map_or("a stored answer", Source::title)
                    .to_string(),
                about: (!about.version.is_empty())
                    .then(|| format!("{} {}", about.package, about.version)),
                kind: word(e.kind),
                retrieved_at_ms: e.retrieved_at_ms,
                url: e.url.clone(),
            })
        })
        .collect();
    let dependency = r.dependency.as_ref().map(|d| DependencyNotes {
        required_by: d.used_by.clone(),
        reference: d.reference.clone().map(|r| (r, d.stands_for.clone())),
        // A reference allows nothing but what it names.
        allowed: d.allowed.clone().filter(|_| d.reference.is_none()),
        newest: d.newest.clone(),
        advisories: locked_advisories(r, evidence),
    });
    Explanation {
        environment: r.environment.clone(),
        ecosystem: r.ecosystem.clone(),
        package: r.package.clone(),
        installed: r.installed.clone(),
        os_name: i.is_os().then(|| r.name.clone()),
        version: v.version.clone(),
        installs,
        label: v.label,
        reasons,
        dimensions,
        failed: r.failed.clone(),
        support: r.support.clone().filter(|s| !s.ended),
        fixes: advisories(&r.fixed_by_newer),
        brings: advisories(&r.added_by_newer),
        notes: r.notes.clone(),
        notes_missing: r
            .notes_missing
            .clone()
            .filter(|_| r.notes.is_none() && v.version.is_some()),
        scanned_ms,
        sources,
        dependency,
    }
}

/// Judges every component of the latest scans from stored answers.
pub fn updates(
    store: &Store,
    selectors: &[String],
    opts: &CheckOptions,
    periods: &UpdateSettings,
    now_ms: i64,
) -> Result<Updates> {
    let max_age = MAX_ANSWER_AGE_DAYS * DAY_MS;
    let StoredReports {
        environments,
        items,
        not_asked,
    } = stored_reports(store, selectors, opts, max_age, now_ms)?;
    let (items, evidence) = judged(store, items, periods, now_ms)?;
    Ok(Updates {
        environments,
        items,
        not_asked,
        evidence,
    })
}

/// The packages of registered repositories, judged from stored answers. A type of its own:
/// [`crate::actions::plan`] starts from [`Updates`], so none of these can become an action.
pub struct RepositoryUpdates {
    pub named: Named,
    pub items: Vec<Judged>,
    pub evidence: HashMap<i64, Evidence>,
}

impl RepositoryUpdates {
    /// The packages called `name`, in any case.
    pub fn find(&self, name: &str) -> Vec<&Judged> {
        let same = |i: &&Judged| i.report.package.eq_ignore_ascii_case(name);
        self.items.iter().filter(same).collect()
    }

    /// Why no source is asked about a package that a named repository has.
    pub fn why_not_asked(&self, name: &str) -> Option<&str> {
        let all = self.named.repositories.iter().flat_map(|c| &c.not_sent);
        let mut of = all.filter(|n| n.names.iter().any(|x| x.eq_ignore_ascii_case(name)));
        of.next().map(|n| n.reason.as_str())
    }
}

/// Judges the packages of the repositories in `named` from stored answers.
pub fn repository_updates(
    store: &Store,
    named: Named,
    opts: &CheckOptions,
    periods: &UpdateSettings,
    now_ms: i64,
) -> Result<RepositoryUpdates> {
    let max_age = MAX_ANSWER_AGE_DAYS * DAY_MS;
    let items = stored_dependencies(store, &named, opts, max_age, now_ms)?;
    let (items, evidence) = judged(store, items, periods, now_ms)?;
    Ok(RepositoryUpdates {
        named,
        items,
        evidence,
    })
}

/// Each report with its verdict, and every stored answer by id.
fn judged(
    store: &Store,
    items: Vec<ItemReport>,
    periods: &UpdateSettings,
    now_ms: i64,
) -> Result<(Vec<Judged>, HashMap<i64, Evidence>)> {
    let evidence: HashMap<i64, Evidence> = store
        .all_evidence()?
        .into_iter()
        .map(|e| (e.id, e))
        .collect();
    let items = items
        .into_iter()
        .map(|report| {
            let rows = report.evidence.iter().filter_map(|c| evidence.get(&c.id));
            // Notes decide nothing, and an advisory's record is read again when its list, which
            // counts here, says that it changed.
            let deciding =
                rows.filter(|e| !matches!(e.facts, Facts::ReleaseNotes(_) | Facts::Advisory(_)));
            let retrieved = deciding.map(|e| e.retrieved_at_ms);
            Judged {
                answered_ms: retrieved.min(),
                verdict: judge(&report, periods, now_ms),
                report,
            }
        })
        .collect();
    Ok((items, evidence))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::{LaterLine, Missing};

    const NOW: i64 = 1_000 * DAY_MS;

    /// A newer version released 30 days ago that nothing speaks against.
    fn update() -> ItemReport {
        ItemReport {
            ecosystem: "npm".into(),
            package: "x".into(),
            installed: "1.0.0".into(),
            newer: Some("1.1.0".into()),
            newer_published_ms: Some(NOW - 30 * DAY_MS),
            major: Some(false),
            advisories: Some(Vec::new()),
            fixed_by_newer: Some(Vec::new()),
            added_by_newer: Some(Vec::new()),
            ..ItemReport::default()
        }
    }

    fn support(ended: bool) -> Option<Support> {
        Some(Support {
            line: "1".into(),
            what: None,
            ended,
            ends_ms: None,
            dropped_by_vendor: false,
        })
    }

    /// A runtime that is the newest of its line, with a later line since `days`.
    fn later_line(days: i64) -> ItemReport {
        ItemReport {
            newer: None,
            newer_published_ms: None,
            major: None,
            support: support(false),
            newest_line: Some(LaterLine {
                version: "2.1.0".into(),
                published_ms: Some(NOW - 10 * DAY_MS),
                started_ms: Some(NOW - days * DAY_MS),
                security: false,
            }),
            ..update()
        }
    }

    fn lacks(about: Topic) -> Vec<Missing> {
        vec![Missing {
            about,
            why: "no answer".into(),
        }]
    }

    /// ADR-021's table, row by row, and where two rows apply at once.
    #[test]
    fn each_rule_gives_its_label() {
        use Label::*;
        let ids = || Some(vec!["GHSA-1".to_string()]);
        let security = || Some("1.1.0".to_string());
        let days_ago = |n: i64| Some(NOW - n * DAY_MS);
        let cases: Vec<(&str, ItemReport, Option<Label>)> = vec![
            ("nothing against it", update(), Some(SafeToUpdate)),
            // 1: withdrawn.
            (
                "withdrawn",
                ItemReport {
                    newer_withdrawn: Some("yanked".into()),
                    ..update()
                },
                Some(SkipThisRelease),
            ),
            (
                "withdrawn, although it fixes an advisory",
                ItemReport {
                    newer_withdrawn: Some("yanked".into()),
                    fixed_by_newer: ids(),
                    security_release: security(),
                    ..update()
                },
                Some(SkipThisRelease),
            ),
            // 2: the line has ended.
            (
                "ended line without a newer release",
                ItemReport {
                    support: support(true),
                    ..later_line(400)
                },
                Some(ManualMigrationRequired),
            ),
            (
                "ended line, its versions not comparable and without an advisory source",
                ItemReport {
                    support: support(true),
                    newest_line: None,
                    missing: [lacks(Topic::Comparison), lacks(Topic::Advisories)].concat(),
                    ..later_line(400)
                },
                Some(ManualMigrationRequired),
            ),
            (
                "ended line, and a later one fixes an advisory",
                ItemReport {
                    support: support(true),
                    fixed_by_newer: ids(),
                    ..later_line(400)
                },
                Some(ManualMigrationRequired),
            ),
            (
                "ended line, and the source of its versions failed",
                ItemReport {
                    support: support(true),
                    fixed_by_newer: ids(),
                    missing: lacks(Topic::Versions),
                    ..later_line(400)
                },
                Some(InsufficientInformation),
            ),
            (
                "ended line with a newer release",
                ItemReport {
                    support: support(true),
                    ..update()
                },
                Some(SafeToUpdate),
            ),
            // 3: security.
            (
                "fixes an advisory",
                ItemReport {
                    fixed_by_newer: ids(),
                    ..update()
                },
                Some(SecurityUpdateRecommended),
            ),
            (
                "fixes an advisory one day after its release, without waiting",
                ItemReport {
                    fixed_by_newer: ids(),
                    newer_published_ms: days_ago(1),
                    major: Some(true),
                    ..update()
                },
                Some(SecurityUpdateRecommended),
            ),
            (
                "fixes an advisory, release date not known",
                ItemReport {
                    fixed_by_newer: ids(),
                    newer_published_ms: None,
                    missing: lacks(Topic::ReleaseDate),
                    ..update()
                },
                Some(SecurityUpdateRecommended),
            ),
            (
                "its vendor marks it as a security release",
                ItemReport {
                    security_release: security(),
                    advisories: None,
                    fixed_by_newer: None,
                    added_by_newer: None,
                    ..update()
                },
                Some(SecurityUpdateRecommended),
            ),
            (
                "ended line with a security release in it",
                ItemReport {
                    support: support(true),
                    security_release: security(),
                    ..update()
                },
                Some(SecurityUpdateRecommended),
            ),
            // 4: it brings an advisory.
            (
                "brings an advisory",
                ItemReport {
                    added_by_newer: ids(),
                    ..update()
                },
                Some(SkipThisRelease),
            ),
            (
                "brings one and fixes another",
                ItemReport {
                    added_by_newer: ids(),
                    fixed_by_newer: ids(),
                    ..update()
                },
                Some(UpdateWithCaution),
            ),
            // 5: something is not known.
            (
                "versions not known",
                ItemReport {
                    missing: lacks(Topic::Versions),
                    ..update()
                },
                Some(InsufficientInformation),
            ),
            (
                "release date not known",
                ItemReport {
                    missing: lacks(Topic::ReleaseDate),
                    ..update()
                },
                Some(InsufficientInformation),
            ),
            (
                "advisories not known",
                ItemReport {
                    missing: lacks(Topic::Advisories),
                    ..update()
                },
                Some(InsufficientInformation),
            ),
            (
                "no release date and nobody says so",
                ItemReport {
                    newer_published_ms: None,
                    ..update()
                },
                Some(InsufficientInformation),
            ),
            (
                "support not known",
                ItemReport {
                    missing: lacks(Topic::Support),
                    ..update()
                },
                Some(SafeToUpdate),
            ),
            (
                "advisories not known for a young major version",
                ItemReport {
                    missing: lacks(Topic::Advisories),
                    newer_published_ms: days_ago(1),
                    major: Some(true),
                    ..update()
                },
                Some(InsufficientInformation),
            ),
            (
                "the distribution's archive, without a date",
                ItemReport {
                    newer_published_ms: None,
                    archive: Some("Ubuntu:26.04/resolute-updates".into()),
                    major: None,
                    ..update()
                },
                Some(SafeToUpdate),
            ),
            (
                "the distribution's archive, advisories not known",
                ItemReport {
                    newer_published_ms: None,
                    archive: Some("Ubuntu:26.04/resolute-updates".into()),
                    missing: lacks(Topic::Advisories),
                    ..update()
                },
                Some(InsufficientInformation),
            ),
            (
                "start of the later line not known",
                ItemReport {
                    newest_line: Some(LaterLine {
                        version: "2.1.0".into(),
                        published_ms: days_ago(40),
                        started_ms: None,
                        security: false,
                    }),
                    ..later_line(400)
                },
                Some(InsufficientInformation),
            ),
            // 6: too early.
            (
                "six days old",
                ItemReport {
                    newer_published_ms: days_ago(6),
                    ..update()
                },
                Some(WaitForFurtherValidation),
            ),
            (
                "seven days old",
                ItemReport {
                    newer_published_ms: days_ago(7),
                    ..update()
                },
                Some(SafeToUpdate),
            ),
            (
                "a date in the future",
                ItemReport {
                    newer_published_ms: days_ago(-2),
                    ..update()
                },
                Some(WaitForFurtherValidation),
            ),
            (
                "young and major",
                ItemReport {
                    newer_published_ms: days_ago(6),
                    major: Some(true),
                    ..update()
                },
                Some(WaitForFurtherValidation),
            ),
            (
                "later line since 29 days",
                later_line(29),
                Some(WaitForFurtherValidation),
            ),
            // 7: breaking changes.
            (
                "new major version",
                ItemReport {
                    major: Some(true),
                    ..update()
                },
                Some(UpdateWithCaution),
            ),
            (
                "pre-release",
                ItemReport {
                    prerelease: true,
                    ..update()
                },
                Some(UpdateWithCaution),
            ),
            (
                "later line since 30 days",
                later_line(30),
                Some(UpdateWithCaution),
            ),
            // No update, no label.
            (
                "nothing newer",
                ItemReport {
                    newer: None,
                    newer_published_ms: None,
                    ..update()
                },
                None,
            ),
            (
                "nothing newer, advisories not known",
                ItemReport {
                    newer: None,
                    newer_published_ms: None,
                    missing: lacks(Topic::Advisories),
                    ..update()
                },
                None,
            ),
            (
                "what there is cannot be compared",
                ItemReport {
                    newer: None,
                    newer_published_ms: None,
                    missing: lacks(Topic::Comparison),
                    ..update()
                },
                Some(InsufficientInformation),
            ),
            (
                "whether there is something newer is not known",
                ItemReport {
                    newer: None,
                    newer_published_ms: None,
                    missing: lacks(Topic::Versions),
                    ..update()
                },
                Some(InsufficientInformation),
            ),
        ];
        let periods = UpdateSettings::default();
        for (what, report, want) in &cases {
            let v = judge(report, &periods, NOW);
            assert_eq!(v.label, *want, "{what}");
            assert!(want.is_none() || !v.reasons.is_empty(), "{what}: no reason");
            let ended = report.support.as_ref().is_some_and(|s| s.ended);
            let supported = v.reasons.iter().any(|r| r.text.contains("still supported"));
            assert!(!(ended && supported), "{what}: {:?}", v.reasons);
        }
        for label in Label::ALL {
            assert!(cases.iter().any(|c| c.2 == Some(label)), "{label:?}");
        }
    }

    #[test]
    fn the_waiting_periods_are_the_users() {
        let young = ItemReport {
            newer_published_ms: Some(NOW - DAY_MS),
            ..update()
        };
        let none = UpdateSettings {
            wait_days: 0,
            new_runtime_line_wait_days: 0,
        };
        assert_eq!(judge(&young, &none, NOW).label, Some(Label::SafeToUpdate));
        let long = UpdateSettings {
            wait_days: 31,
            ..UpdateSettings::default()
        };
        let v = judge(&update(), &long, NOW);
        assert_eq!(v.label, Some(Label::WaitForFurtherValidation));
        assert_eq!(v.dimensions.stability, Stability::WithinWaitingPeriod);
    }

    #[test]
    fn an_explanation_says_what_else_matters() {
        let old = ItemReport {
            support: support(true),
            security_release: Some("1.0.9".into()),
            newer_withdrawn: None,
            advisories: Some(vec!["A".into(), "B".into()]),
            fixed_by_newer: Some(vec!["A".into()]),
            newest_line: later_line(99).newest_line,
            ..update()
        };
        let v = judge(&old, &UpdateSettings::default(), NOW);
        let texts: Vec<&str> = v.reasons.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "fixes 1 listed advisory",
                "its vendor marks 1.0.9, which it includes, as a security release",
                "support for release line 1 has ended; the newest line is at 2.1.0",
                "the installed version has 1 listed advisory that it does not fix",
            ]
        );
        assert_eq!(v.version.as_deref(), Some("1.1.0"), "not the later line");
        let withdrawn = ItemReport {
            newer_withdrawn: Some("broken build".into()),
            good_version: Some("1.0.5".into()),
            ..update()
        };
        let v = judge(&withdrawn, &UpdateSettings::default(), NOW);
        assert_eq!(
            v.reasons[0].text,
            "its source advises against it (broken build); 1.0.5, before it, has no such notice"
        );
    }

    /// What is not known is never worded as if it were absent.
    #[test]
    fn an_explanation_claims_no_more_than_the_answers() {
        let open = || Some(vec!["A".to_string(), "B".to_string()]);
        let texts = |r: &ItemReport| -> Vec<String> {
            let v = judge(r, &UpdateSettings::default(), NOW);
            v.reasons.into_iter().map(|r| r.text).collect()
        };
        // The newer version's advisories could not be read.
        let unread = ItemReport {
            security_release: Some("1.1.0".into()),
            archive: Some("Ubuntu:26.04/resolute-security".into()),
            archive_as_of_ms: Some(NOW),
            advisories: open(),
            fixed_by_newer: None,
            added_by_newer: None,
            ..update()
        };
        assert_eq!(
            texts(&unread),
            [
                "in the distribution's security archive (Ubuntu:26.04/resolute-security, index of 1972-09-27); which advisories it fixes is not known",
                "the installed version has 2 listed advisories, and whether it fixes them is not known",
            ]
        );
        // Windows: no source says which releases are newer.
        let windows = ItemReport {
            support: support(true),
            newer: None,
            newer_published_ms: None,
            ..update()
        };
        assert_eq!(texts(&windows), ["support for release line 1 has ended"]);
        // Node.js 26.15.0 is a security release too, and so is the installed 24.24.0.
        let mut node = ItemReport {
            advisories: None,
            fixed_by_newer: None,
            added_by_newer: None,
            ..later_line(400)
        };
        node.newest_line.as_mut().unwrap().security = true;
        assert!(
            texts(&node)[1]
                .starts_with("its vendor marks it as a security release of its own line")
        );
        node.newest_line.as_mut().unwrap().security = false;
        assert_eq!(
            texts(&node)[1],
            "its vendor does not mark it as a security release"
        );
    }

    #[test]
    fn confidence_is_low_when_a_date_is_missing_or_not_the_vendors() {
        let confidence = |r: &ItemReport| {
            let v = judge(r, &UpdateSettings::default(), NOW);
            v.dimensions.confidence
        };
        assert_eq!(confidence(&update()), Confidence::Medium);
        let volunteers = ItemReport {
            community_date: true,
            ..update()
        };
        assert_eq!(confidence(&volunteers), Confidence::Low);
        let undated = ItemReport {
            newer_published_ms: None,
            archive: Some("Ubuntu:26.04/resolute-updates".into()),
            ..update()
        };
        assert_eq!(confidence(&undated), Confidence::Low);
        // The day a line started is always from endoflife.date.
        assert_eq!(confidence(&later_line(400)), Confidence::Low);
        // A security update does not wait, so no date is needed.
        let fix = ItemReport {
            fixed_by_newer: Some(vec!["A".into()]),
            ..volunteers
        };
        assert_eq!(confidence(&fix), Confidence::Medium);
    }
}
