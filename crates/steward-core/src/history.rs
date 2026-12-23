//! What is kept of a scan beyond the scan itself, and what those values say over time (ADR-036). Pure.
//!
//! The numbers are few and rough: one scan a day, and scans swing a lot with nothing wrong. So the rules
//! rather say nothing than something the numbers do not prove, and no sentence names a cause.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::text::format_day;
use crate::{Capability, CapabilityStatus, EnvKind, Environment, Hardware, ScanReport, findings};

/// Values a comparison needs on each side.
pub const SIDE: usize = 5;
/// How much larger a median must be to be noticed: tenths of the smaller one, and milliseconds. Parts that take about
/// a second swing by half a second from day to day.
const NOTICED: (u128, u64) = (15, 1000);
/// And to be called slower or faster. With other work on the computer the median of real scans was up to 1.8 times
/// as long, and that of a part up to 2.2 times, or 1.5 s more, with nothing wrong (development PC, 2026-12-23).
/// Against scans of other days it was 1.9 times: the margin is thin, and no limit is safe.
const CLEAR: (u128, u64) = (20, 2000);
/// A disk that would be full within this many days "fills up".
const SOON_DAYS: i64 = 90;
/// Two scans did other work when a part lists this many items more, and more than a quarter more.
const OTHER_ITEMS: u64 = 10;
/// Disks kept of one scan. A Linux host can list a mount for every container.
const MAX_DISKS: usize = 16;
/// How `steward_discovery::exec` says that a program ran into its time limit. `tools` is available also
/// when one of its programs did, and then only its detail says so.
pub const TIMED_OUT: &str = "timed out after ";
const GIB: u64 = 1 << 30;

/// What is kept of one scan.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    /// When the scan started. The store has a column for it.
    #[serde(skip)]
    pub at_ms: i64,
    pub took_ms: u64,
    /// What a value can be compared by. Unknown (`None`) is equal to nothing, not even to another unknown.
    /// Scans from before schema 14 do not say which steward made them, on which hardware, or which
    /// installation of a distro they saw.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steward: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hardware: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installation: Option<String>,
    /// steward had to start the distro for this scan, and the start is in its times.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub started: bool,
    pub parts: BTreeMap<String, Part>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disks: Vec<Disk>,
    /// Size of a WSL distro's virtual disk file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_file: Option<u64>,
}

/// One part of a scan: `[ms, items]`, or why it has no value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Part {
    /// How many milliseconds it took, and how many items it listed, when it lists any.
    Ran(u64, Option<usize>),
    Not(Missing),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Missing {
    Unavailable,
    Unsupported,
    Failed,
    Skipped,
    /// It, or a program it runs, was stopped by a time limit. That is no slow part.
    TimedOut,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Disk {
    pub mount: String,
    pub total: u64,
    pub free: u64,
}

impl Sample {
    /// `steward`: the version that made the scan; `hardware`: of the machine then.
    pub fn of(r: &ScanReport, steward: Option<&str>, hardware: Option<&Hardware>) -> Self {
        let parts = r.capabilities.iter().map(|c| (c.id.clone(), Part::of(c)));
        let disks = findings::volumes(&r.resources.disks).into_iter();
        let disks = disks.filter(|d| !d.removable).take(MAX_DISKS);
        Self {
            at_ms: r.started_at_ms,
            took_ms: r.duration_ms,
            steward: steward.map(Into::into),
            // Outside Windows the kernel belongs to it, and one that could not be read makes no other system.
            system: r.os.as_ref().and_then(|os| match &os.kernel {
                Some(k) => Some(format!("{}, {k}", os.display())),
                None => (os.family == "windows").then(|| os.display()),
            }),
            hardware: hardware.and_then(hardware_text),
            installation: installation(&r.environment),
            started: r
                .environment
                .attributes
                .get("state")
                .is_some_and(|s| !s.eq_ignore_ascii_case("running")),
            parts: parts.collect(),
            disks: disks
                .map(|d| Disk {
                    mount: d.mount.clone(),
                    total: d.total_bytes,
                    free: d.available_bytes,
                })
                .collect(),
            disk_file: r.resources.wsl_vhdx_bytes,
        }
    }

    /// Whether the same parts ran, and the others did not for the same reasons.
    fn same_parts(&self, other: &Self) -> bool {
        self.parts.len() == other.parts.len()
            && std::iter::zip(&self.parts, &other.parts).all(|((a, x), (b, y))| {
                a == b
                    && match (x, y) {
                        (Part::Ran(..), Part::Ran(..)) => true,
                        (x, y) => x == y,
                    }
            })
    }
}

impl Part {
    fn of(c: &Capability) -> Self {
        let timed_out = c.detail.as_deref().is_some_and(|d| d.contains(TIMED_OUT));
        match c.status {
            _ if timed_out => Self::Not(Missing::TimedOut),
            CapabilityStatus::Available => Self::Ran(c.duration_ms, c.item_count),
            CapabilityStatus::Unavailable => Self::Not(Missing::Unavailable),
            CapabilityStatus::Unsupported => Self::Not(Missing::Unsupported),
            CapabilityStatus::Failed => Self::Not(Missing::Failed),
            CapabilityStatus::Skipped => Self::Not(Missing::Skipped),
        }
    }
}

/// Unknown without the number of processors or the memory, which are read together. Some systems never name the
/// processor. Its cores are read apart and can be missing once, so they are no part of it. Memory in whole GiB:
/// what the firmware keeps for itself changes with its version.
fn hardware_text(h: &Hardware) -> Option<String> {
    let (threads, memory) = (h.logical_cpus?, h.total_memory_bytes?);
    Some(format!(
        "{}, {threads} threads, {} GiB",
        h.cpu_brand.as_deref().unwrap_or("?"),
        memory.saturating_add(GIB / 2) / GIB
    ))
}

/// Which installation of the environment it is. A distro that was removed and installed again under its
/// old name keeps the environment's id and gets another registration in Windows. Seen from inside there is
/// none to read: an export and import goes unseen there, since the distro keeps its machine id too.
fn installation(env: &Environment) -> Option<String> {
    let a = |key: &str| env.attributes.get(key).map(String::as_str);
    match env.kind {
        EnvKind::Host => Some("host".into()),
        EnvKind::Wsl if a("scanned_from") == Some("inside") => Some("inside".into()),
        EnvKind::Wsl => a("lxss_guid").map(|g| format!("{g} {}", a("wsl_version").unwrap_or("?"))),
    }
}

/// The UTC day of a scan. The only place where a day is worked out.
pub fn day(at_ms: i64) -> i64 {
    at_ms.div_euclid(86_400_000)
}

/// The last scan of each day, in the order the scans were stored, which `samples` are in. The day is only a
/// label: the newest is the one stored last, also when the clock was once ahead.
pub fn one_a_day(samples: &[Sample]) -> Vec<&Sample> {
    let mut seen = HashSet::new();
    let last = samples.iter().rev().filter(|s| seen.insert(day(s.at_ms)));
    let mut out: Vec<&Sample> = last.collect();
    out.reverse();
    out
}

/// What is measured.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Id {
    /// How long steward's whole scan took.
    Scan,
    /// Free space of a disk, by its mount point.
    Free(String),
    /// The size of a distro's virtual disk file.
    DiskFile,
    /// How long one part of the scan took.
    Time(String),
    /// How many items a part listed.
    Count(String),
}

/// As the commands take it: `scan`, `free:C:\`, `disk-file`, `time:tools`, `count:apps.registry`.
impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Id::Scan => f.write_str("scan"),
            Id::Free(mount) => write!(f, "free:{mount}"),
            Id::DiskFile => f.write_str("disk-file"),
            Id::Time(part) => write!(f, "time:{part}"),
            Id::Count(part) => write!(f, "count:{part}"),
        }
    }
}

impl Id {
    fn is_time(&self) -> bool {
        matches!(self, Id::Scan | Id::Time(_))
    }

    /// The value in this scan, or why it has none.
    fn read(&self, s: &Sample) -> Result<u64, Gap> {
        let part = |id: &str| s.parts.get(id).ok_or(Gap::Absent);
        match self {
            Id::Scan => match s.parts.values().any(|p| *p == Part::Not(Missing::TimedOut)) {
                true => Err(Gap::Not(Missing::TimedOut)),
                false => Ok(s.took_ms),
            },
            Id::Free(mount) => s.disk(mount).map(|d| d.free).ok_or(Gap::Absent),
            Id::DiskFile => s.disk_file.ok_or(Gap::Absent),
            Id::Time(id) => match part(id)? {
                Part::Ran(ms, _) => Ok(*ms),
                Part::Not(why) => Err(Gap::Not(*why)),
            },
            Id::Count(id) => match part(id)? {
                Part::Ran(_, Some(n)) => Ok(*n as u64),
                Part::Ran(_, None) => Err(Gap::Absent),
                Part::Not(why) => Err(Gap::Not(*why)),
            },
        }
    }

    /// Why the value of `s` must not be compared with that of `newest`, the first reason that holds.
    fn apart(&self, newest: &Sample, s: &Sample) -> Option<Apart> {
        let same = |a: &Option<String>, b: &Option<String>, other, unknown| match (a, b) {
            (Some(a), Some(b)) if a == b => None,
            (Some(_), Some(_)) => Some(other),
            _ => Some(unknown),
        };
        use Apart::*;
        let steward = || same(&newest.steward, &s.steward, Steward, StewardUnknown);
        let hardware = || same(&newest.hardware, &s.hardware, Hardware, HardwareUnknown);
        let (new, old) = (&newest.installation, &s.installation);
        let installation = || same(new, old, Installation, InstallationUnknown);
        // A scan in which another part ran, or did not get to its end, did other work.
        let parts = || (!newest.same_parts(s)).then_some(Parts);
        match self {
            Id::Scan | Id::Time(_) => steward()
                .or_else(hardware)
                .or_else(installation)
                .or((newest.started != s.started).then_some(Started))
                .or_else(parts),
            Id::Count(_) => steward().or_else(installation),
            Id::DiskFile => installation(),
            Id::Free(mount) => installation().or_else(|| {
                let total = |s: &Sample| s.disk(mount).map(|d| d.total);
                (total(newest) != total(s)).then_some(DiskSize)
            }),
        }
    }

    /// The value in words: `3.6 s`, `954.0 GiB`, `22`.
    pub fn amount(&self, n: u64) -> String {
        let (number, unit) = self.number(n);
        format!("{number}{unit}")
    }

    fn number(&self, n: u64) -> (String, &'static str) {
        match self {
            Id::Scan | Id::Time(_) if n < 1000 => (n.to_string(), " ms"),
            Id::Scan | Id::Time(_) => (format!("{:.1}", n as f64 / 1000.0), " s"),
            Id::Free(_) | Id::DiskFile => (format!("{:.1}", n as f64 / GIB as f64), " GiB"),
            Id::Count(_) => (n.to_string(), ""),
        }
    }

    /// `3.4 to 4.1 s`, or one amount when both read the same.
    fn range(&self, low: u64, high: u64) -> String {
        let ((a, x), (b, y)) = (self.number(low), self.number(high));
        match (a == b, x == y) {
            (true, true) => format!("{a}{x}"),
            (false, true) => format!("{a} to {b}{y}"),
            _ => format!("{a}{x} to {b}{y}"),
        }
    }
}

impl Sample {
    fn disk(&self, mount: &str) -> Option<&Disk> {
        self.disks.iter().find(|d| d.mount == mount)
    }
}

/// Why a day has no value. It is a gap, never a zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gap {
    /// The part did not run, or not to its end.
    Not(Missing),
    /// The scan has no such part or disk.
    Absent,
}

impl Gap {
    pub fn text(self) -> &'static str {
        match self {
            Gap::Not(Missing::Unavailable) => "not available then",
            Gap::Not(Missing::Unsupported) => "not supported there",
            Gap::Not(Missing::Failed) => "failed",
            Gap::Not(Missing::Skipped) => "skipped",
            Gap::Not(Missing::TimedOut) => "stopped by a time limit",
            Gap::Absent => "not part of that scan",
        }
    }
}

/// Why a value is not compared with the newest one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Apart {
    Steward,
    /// One of the two scans does not say it.
    StewardUnknown,
    Hardware,
    HardwareUnknown,
    Installation,
    InstallationUnknown,
    /// Only one of the two had to start the distro.
    Started,
    Parts,
    DiskSize,
}

impl Apart {
    pub fn as_str(self) -> &'static str {
        match self {
            Apart::Steward => "steward",
            Apart::StewardUnknown => "steward_unknown",
            Apart::Hardware => "hardware",
            Apart::HardwareUnknown => "hardware_unknown",
            Apart::Installation => "installation",
            Apart::InstallationUnknown => "installation_unknown",
            Apart::Started => "started",
            Apart::Parts => "parts",
            Apart::DiskSize => "disk_size",
        }
    }

    /// What one of the two scans does not say.
    fn unsaid(self) -> Option<&'static str> {
        Some(match self {
            Apart::StewardUnknown => "which steward made it",
            Apart::HardwareUnknown => "on which hardware it ran",
            Apart::InstallationUnknown => "which registration of the distro it saw",
            _ => return None,
        })
    }

    pub fn text(self) -> String {
        match self {
            Apart::Steward => "another version of steward, which may look at other things",
            Apart::Hardware => "other hardware",
            Apart::Installation => "another registration of the distro or another WSL version",
            Apart::Started => "only one of the two scans had to start the distro",
            Apart::Parts => "other parts of the scan ran, or one did not get to its end",
            Apart::DiskSize => "a disk of another size",
            Apart::StewardUnknown | Apart::HardwareUnknown | Apart::InstallationUnknown => {
                let what = self.unsaid().unwrap_or_default();
                return format!("one of the two scans does not say {what}");
            }
        }
        .into()
    }
}

/// One day of a value.
#[derive(Debug, Clone, PartialEq)]
pub struct Point {
    pub at_ms: i64,
    pub value: Result<u64, Gap>,
    /// Why it is not compared with the newest value. `None` for a gap too.
    pub apart: Option<Apart>,
}

/// What a value's history says, in a word or two.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Label {
    /// The newest day has no value.
    NoValue,
    /// The newest scan does not say what a comparison needs.
    NotCompared,
    OneMeasurement,
    /// Repeated measurements, but fewer than [`SIDE`] on a side.
    NotEnough,
    /// The parts listed clearly more or fewer items, so the times are of other work.
    OtherWork,
    /// The medians differ by less than is named.
    NoLargeChange,
    /// The medians differ, and the values overlap or the limit is not reached.
    Unclear,
    LikelyRegression,
    LikelyFaster,
    FillsUp,
    LessFree,
    MoreFree,
    Larger,
    Smaller,
    /// Counts say what they were and are not judged.
    Same,
    Changed,
}

impl Label {
    /// For JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            Label::NoValue => "no_value",
            Label::NotCompared => "not_compared",
            Label::OneMeasurement => "one_measurement",
            Label::NotEnough => "not_enough_values",
            Label::OtherWork => "other_work",
            Label::NoLargeChange => "no_large_change",
            Label::Unclear => "unclear",
            Label::LikelyRegression => "likely_regression",
            Label::LikelyFaster => "likely_faster",
            Label::FillsUp => "fills_up",
            Label::LessFree => "less_free_space",
            Label::MoreFree => "more_free_space",
            Label::Larger => "larger",
            Label::Smaller => "smaller",
            Label::Same => "same",
            Label::Changed => "changed",
        }
    }

    pub fn text(self) -> &'static str {
        match self {
            Label::NoValue => "No value now",
            Label::NotCompared => "Not compared",
            Label::OneMeasurement => "One measurement",
            Label::NotEnough => "Not enough values yet",
            Label::OtherWork => "Other work",
            Label::NoLargeChange => "No large change",
            Label::Unclear => "Unclear",
            Label::LikelyRegression => "Likely regression",
            Label::LikelyFaster => "Likely faster",
            Label::FillsUp => "Fills up at this pace",
            Label::LessFree => "Less free space",
            Label::MoreFree => "More free space",
            Label::Larger => "Larger",
            Label::Smaller => "Smaller",
            Label::Same => "Same",
            Label::Changed => "Changed",
        }
    }

    /// Asks for a look: the Overview names it.
    pub fn stands_out(self) -> bool {
        matches!(self, Label::LikelyRegression | Label::FillsUp)
    }

    /// The two sides differ enough to be named, or may.
    pub fn is_change(self) -> bool {
        use Label::*;
        matches!(
            self,
            Unclear
                | LikelyRegression
                | LikelyFaster
                | FillsUp
                | LessFree
                | MoreFree
                | Larger
                | Smaller
        )
    }
}

/// One side of a comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Side {
    pub values: usize,
    pub median: u64,
    pub low: u64,
    pub high: u64,
    pub first_ms: i64,
    pub last_ms: i64,
}

/// What two sides say, with the numbers behind it.
#[derive(Debug, Clone, PartialEq)]
pub struct Judgement {
    pub label: Label,
    /// Set when there were enough values.
    pub sides: Option<(Side, Side)>,
    /// How long the free space would last, when it fills up.
    pub days_left: Option<i64>,
    pub text: String,
}

impl Judgement {
    fn new(label: Label, text: String) -> Self {
        Self {
            label,
            sides: None,
            days_left: None,
            text,
        }
    }
}

/// The values before the newest change of the system version against those after it.
#[derive(Debug, Clone, PartialEq)]
pub struct SystemPair {
    pub from: String,
    pub to: String,
    /// The first scan with the new version, also when its value cannot be compared.
    pub at_ms: i64,
    pub judgement: Judgement,
}

/// One value over time.
#[derive(Debug, Clone, PartialEq)]
pub struct Value {
    pub id: Id,
    /// Each day since the first value, oldest first.
    pub points: Vec<Point>,
    /// The newest values against the ones before them.
    pub newest: Judgement,
    /// Only for times, and only with values that can be compared on both sides.
    pub system: Option<SystemPair>,
}

impl Value {
    /// Days with a value, and how many of them can be compared with the newest.
    pub fn counted(&self) -> (usize, usize) {
        let with = self.points.iter().filter(|p| p.value.is_ok());
        let compared = with.clone().filter(|p| p.apart.is_none()).count();
        (with.count(), compared)
    }

    pub fn latest(&self) -> Option<u64> {
        self.points.last()?.value.ok()
    }

    /// `12 values`, or `12 values, 5 compared`.
    pub fn counts(&self) -> String {
        match self.counted() {
            (all, compared) if all == compared => values(all),
            (all, compared) => format!("{}, {compared} compared", values(all)),
        }
    }

    /// Everything that is said of it, a line each.
    pub fn sentences(&self) -> Vec<String> {
        let mut out = vec![format!(
            "{}. {}",
            self.newest.label.text(),
            self.newest.text
        )];
        out.extend(self.system.as_ref().map(|s| {
            let j = &s.judgement;
            format!("{}. {}", j.label.text(), j.text)
        }));
        out.extend(self.left_out());
        out
    }

    /// `Not compared with the newest: 3 values (other hardware).`
    pub fn left_out(&self) -> Option<String> {
        let mut by: BTreeMap<Apart, usize> = BTreeMap::new();
        for why in self.points.iter().filter_map(|p| p.apart) {
            *by.entry(why).or_default() += 1;
        }
        let of = |(why, n): (Apart, usize)| format!("{} ({})", values(n), why.text());
        let list: Vec<String> = by.into_iter().map(of).collect();
        (!list.is_empty()).then(|| format!("Not compared with the newest: {}.", list.join("; ")))
    }
}

/// Something about the scans changed from one day to the next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// The first scan that has it.
    pub at_ms: i64,
    pub what: Changed,
    /// `None`: no scan before says it.
    pub from: Option<String>,
    pub to: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Changed {
    Steward,
    System,
    Hardware,
    Installation,
}

impl Changed {
    pub fn as_str(self) -> &'static str {
        match self {
            Changed::Steward => "steward",
            Changed::System => "system",
            Changed::Hardware => "hardware",
            Changed::Installation => "installation",
        }
    }
}

impl Event {
    pub fn text(&self) -> String {
        let to = &self.to;
        match (self.what, &self.from) {
            (Changed::Steward, None) => {
                format!("The first scan that says which steward made it: {to}.")
            }
            (Changed::Steward, Some(from)) => format!(
                "steward {to} instead of {from}. It may look at other things, so times and counts are not \
                 compared across this."
            ),
            (Changed::System, _) => format!(
                "Another system version: {to}{}.",
                self.from.as_ref().map_or(String::new(), |f| format!(" instead of {f}"))
            ),
            (Changed::Hardware, _) => {
                format!("Other hardware: {to}. Times are not compared across this.")
            }
            (Changed::Installation, _) => {
                "Another registration of the distro in Windows, or another WSL version. Nothing of the distro is \
                 compared across this."
                    .into()
            }
        }
    }
}

/// A judgement that names a change, or may.
pub struct Change<'a> {
    pub value: &'a Value,
    pub judgement: &'a Judgement,
    /// It is about a new version of the system, not about the newest values.
    pub since_system: bool,
}

/// The history of one environment.
#[derive(Debug, Clone, PartialEq)]
pub struct History {
    /// The whole scan, the disks, the disk file, the parts by their newest time, the counts.
    pub values: Vec<Value>,
    pub events: Vec<Event>,
    /// Days with a scan, and the first and the newest of them.
    pub days: usize,
    pub first_ms: i64,
    pub last_ms: i64,
}

impl History {
    /// `9 days with a scan, 2026-12-16 to 2026-12-24.`
    pub fn about(&self) -> String {
        let day = format_day;
        match self.days {
            0 => "no scan is kept in the history yet.".into(),
            1 => format!("1 day with a scan, {}.", day(self.last_ms)),
            n => format!(
                "{n} days with a scan, {} to {}.",
                day(self.first_ms),
                day(self.last_ms)
            ),
        }
    }

    /// What changed enough to be named, or may have.
    pub fn changes(&self) -> Vec<Change<'_>> {
        self.values
            .iter()
            .flat_map(|value| {
                let system = value.system.as_ref().map(|s| &s.judgement);
                let both = [(false, Some(&value.newest)), (true, system)];
                both.into_iter().filter_map(move |(since_system, j)| {
                    let judgement = j.filter(|j| j.label.is_change())?;
                    Some(Change {
                        value,
                        judgement,
                        since_system,
                    })
                })
            })
            .collect()
    }

    /// The value called `name`: without case, and a mount point also without its last separator.
    pub fn find(&self, name: &str) -> Option<&Value> {
        let plain = |s: &str| s.trim_end_matches(['\\', '/']).to_lowercase();
        let mut all = self.values.iter().map(|v| (v.id.to_string(), v));
        let same = all.clone().find(|(id, _)| id == name);
        same.or_else(|| all.find(|(id, _)| plain(id) == plain(name)))
            .map(|(_, v)| v)
    }
}

/// What the numbers cannot say. `distro`: whether the values are of a WSL distro.
pub fn limits(distro: bool) -> Vec<&'static str> {
    let mut out = vec![
        "One value a day: that of the day's last scan (UTC).",
        "The times are those of steward's own scans. They do not say how fast the computer is.",
        "A scan can also take longer when something else runs or the computer has just started. The history \
         does not keep that, and steward names no cause.",
        "Some parts of a scan run at the same time. Their times do not add up to the scan's.",
        "A part that fails has no time of its own. The whole scan has the time it took to fail, unless a time \
         limit stopped it.",
    ];
    out.push(if distro {
        "Free space inside the distro, its disk file and the Windows disk that holds the file are three \
         different numbers. The file does not shrink when files are deleted inside."
    } else {
        "A disk is known by its mount point and its size. Another disk of the same size looks the same."
    });
    out
}

/// What the scans of one environment say over time, given in the order they were stored. One counts for each
/// day ([`one_a_day`]).
pub fn history(samples: &[Sample]) -> History {
    let days = &one_a_day(samples)[..];
    let mut ids = BTreeSet::from([Id::Scan]);
    for s in days {
        ids.extend(s.disks.iter().map(|d| Id::Free(d.mount.clone())));
        ids.extend(s.disk_file.map(|_| Id::DiskFile));
        for (id, part) in &s.parts {
            if let Part::Ran(_, items) = part {
                ids.insert(Id::Time(id.clone()));
                ids.extend(items.map(|_| Id::Count(id.clone())));
            }
        }
    }
    let mut values: Vec<Value> = ids.into_iter().filter_map(|id| value(id, days)).collect();
    // They are in the order of `Id`; among the parts the slowest comes first.
    values.sort_by_key(|v| match v.id {
        Id::Time(_) => (1, Reverse(v.latest())),
        Id::Count(_) => (2, Reverse(None)),
        _ => (0, Reverse(None)),
    });
    History {
        values,
        events: events(days),
        days: days.len(),
        first_ms: days.first().map_or(0, |s| s.at_ms),
        last_ms: days.last().map_or(0, |s| s.at_ms),
    }
}

fn events(days: &[&Sample]) -> Vec<Event> {
    let mut out = Vec::new();
    let mut of = |what, read: fn(&Sample) -> &Option<String>| {
        let mut last: Option<&String> = None;
        for (n, s) in days.iter().enumerate() {
            let Some(now) = read(s) else { continue };
            let first_known = last.is_none() && n > 0 && what == Changed::Steward;
            if last.is_some_and(|l| l != now) || first_known {
                out.push((
                    n,
                    Event {
                        at_ms: s.at_ms,
                        what,
                        from: last.cloned(),
                        to: now.clone(),
                    },
                ));
            }
            last = Some(now);
        }
    };
    of(Changed::Steward, |s| &s.steward);
    of(Changed::System, |s| &s.system);
    of(Changed::Hardware, |s| &s.hardware);
    of(Changed::Installation, |s| &s.installation);
    out.sort_by_key(|(n, _)| *n);
    out.into_iter().map(|(_, e)| e).collect()
}

/// A day that can be compared: its scan and its value.
type Known<'a> = (&'a Sample, u64);

fn value(id: Id, days: &[&Sample]) -> Option<Value> {
    let first = days.iter().position(|s| id.read(s).is_ok())?;
    let days = &days[first..];
    // The newest value decides what the others are compared by.
    let newest = *days.iter().rev().find(|s| id.read(s).is_ok())?;
    let point = |s: &&Sample| {
        let value = id.read(s);
        Point {
            at_ms: s.at_ms,
            apart: value.ok().and_then(|_| id.apart(newest, s)),
            value,
        }
    };
    let points: Vec<Point> = days.iter().map(point).collect();
    let known: Vec<Known> = std::iter::zip(days, &points)
        .filter(|(_, p)| p.apart.is_none())
        .filter_map(|(s, p)| Some((*s, p.value.ok()?)))
        .collect();
    let judged = judge(&id, &points, newest, &known);
    let system = match judged.label {
        Label::NoValue => None,
        _ if id.is_time() => system_pair(&id, days, &known),
        _ => None,
    };
    Some(Value {
        points,
        newest: judged,
        system,
        id,
    })
}

/// `1 value`, `7 values`.
fn values(n: usize) -> String {
    format!("{n} value{}", if n == 1 { "" } else { "s" })
}

fn judge(id: &Id, points: &[Point], newest: &Sample, known: &[Known]) -> Judgement {
    let on = |s: &Sample| format_day(s.at_ms);
    let last = id.read(newest).unwrap_or_default();
    if let Some(Err(gap)) = points.last().map(|p| p.value) {
        let text = format!(
            "The newest scan has none: {}. The last one was {} on {}.",
            gap.text(),
            id.amount(last),
            on(newest)
        );
        return Judgement::new(Label::NoValue, text);
    }
    let (Some((oldest, _)), Some(all)) = (known.first(), side(known)) else {
        // Not even the newest can be compared with itself: it does not say what a comparison needs.
        let every = points.iter().filter_map(|p| p.value.ok());
        let (low, high) = (every.clone().min(), every.clone().max());
        let why = points.last().and_then(|p| p.apart).and_then(Apart::unsaid);
        let text = format!(
            "{}, {}. Nothing is compared: the newest scan does not say {}.",
            values(every.count()),
            id.range(low.unwrap_or(last), high.unwrap_or(last)),
            why.unwrap_or("enough")
        );
        return Judgement::new(Label::NotCompared, text);
    };
    let every = points.iter().filter(|p| p.value.is_ok()).count();
    if every == 1 {
        let text = format!(
            "{} on {}. One value says nothing about a change.",
            id.amount(last),
            on(newest)
        );
        return Judgement::new(Label::OneMeasurement, text);
    }
    if known.len() == 1 {
        let mut text = format!(
            "{} on {}, the only one of {} that can be compared.",
            id.amount(last),
            on(newest),
            values(every)
        );
        if !matches!(id, Id::Count(_)) {
            text.push_str(&format!(" A comparison needs {SIDE} on each side."));
        }
        return Judgement::new(Label::NotEnough, text);
    }
    if let Id::Count(_) = id {
        let (label, was) = if all.low == all.high {
            (Label::Same, "the same".to_string())
        } else {
            let between = format!("between {} and {}", all.low, all.high);
            (Label::Changed, between)
        };
        let text = format!(
            "{last} on {}, {was} in {} since {}.",
            on(newest),
            values(all.values),
            on(oldest)
        );
        return Judgement::new(label, text);
    }
    if known.len() < 2 * SIDE {
        let of = match known.len() == every {
            true => values(every),
            false => format!("{} of {} can be compared", known.len(), values(every)),
        };
        let (range, newest) = (id.range(all.low, all.high), id.amount(last));
        let numbers = match range == newest {
            true => format!("all {newest}"),
            false => format!("{range}, the newest {newest}"),
        };
        let text = format!("{of}, {numbers}. A comparison needs {SIDE} on each side.");
        return Judgement::new(Label::NotEnough, text);
    }
    let (before, after) = known.split_at(known.len() - SIDE);
    if !id.is_time() {
        return level(id, &before[before.len() - SIDE..], after);
    }
    let where_ = (
        format!("in the newest {SIDE} values"),
        format!("in the {} before them", before.len()),
    );
    times(id, before, after, where_)
}

/// The newest change of the system version, and the values on both sides of it: those with the version
/// directly before, and all since. Both are looked for among all `days`; the values are the ones that can be
/// compared.
fn system_pair(id: &Id, days: &[&Sample], known: &[Known]) -> Option<SystemPair> {
    let say = |s: &&&Sample| s.system.is_some();
    let of: Vec<&Sample> = days.iter().filter(say).copied().collect();
    let to = &of.last()?.system;
    let since = of.iter().rposition(|s| s.system != *to)? + 1;
    let from = &of[since - 1].system;
    let start = of[..since].iter().rposition(|s| s.system != *from);
    let start = start.map_or(0, |n| n + 1);
    let values_of = |range: &[&Sample]| -> Vec<Known> {
        let within = |k: &&Known| range.iter().any(|s| std::ptr::eq(*s, k.0));
        known.iter().filter(within).copied().collect()
    };
    let (before, after) = (values_of(&of[start..since]), values_of(&of[since..]));
    if before.is_empty() || after.is_empty() {
        return None;
    }
    let at_ms = of[since].at_ms;
    let (from, to) = (from.clone()?, to.clone()?);
    let intro = format!(
        "The system version changed from {from} to {to}, first seen on {}.",
        format_day(at_ms)
    );
    let judgement = if before.len() < SIDE || after.len() < SIDE {
        let text = format!(
            "{intro} {} since then and {} with the version before can be compared, and a comparison needs {SIDE} on \
             each side.",
            values(after.len()),
            before.len()
        );
        Judgement::new(Label::NotEnough, text)
    } else {
        let where_ = (
            format!("in the {} since then", values(after.len())),
            format!("in the {} with the version before", before.len()),
        );
        let mut j = times(id, &before, &after, where_);
        j.text = format!("{intro} {}", j.text);
        j
    };
    Some(SystemPair {
        from,
        to,
        at_ms,
        judgement,
    })
}

fn side(known: &[Known]) -> Option<Side> {
    let sorted = sorted(known);
    Some(Side {
        values: known.len(),
        median: median(&sorted),
        low: *sorted.first()?,
        high: *sorted.last()?,
        first_ms: known.first()?.0.at_ms,
        last_ms: known.last()?.0.at_ms,
    })
}

fn sorted(known: &[Known]) -> Vec<u64> {
    let mut v: Vec<u64> = known.iter().map(|(_, n)| *n).collect();
    v.sort_unstable();
    v
}

/// The middle one, or the mean of the two in the middle.
fn median(sorted: &[u64]) -> u64 {
    let n = sorted.len();
    match n {
        0 => 0,
        _ if n % 2 == 1 => sorted[n / 2],
        _ => sorted[n / 2 - 1].midpoint(sorted[n / 2]),
    }
}

/// How many values of a side may be far off: one in five, from six values on.
fn off(n: usize) -> usize {
    n.saturating_sub(1) / SIDE
}

/// Compares the times of two sides with at least [`SIDE`] values each. `where_`: how the sentence calls the
/// after and the before side.
fn times(id: &Id, before: &[Known], after: &[Known], where_: (String, String)) -> Judgement {
    let (Some(b), Some(a)) = (side(before), side(after)) else {
        return Judgement::new(Label::NotEnough, String::new());
    };
    if let Some(what) = other_work(before, after, &where_) {
        let text = format!("{what}, so the scans did other work and their times are not compared.");
        return Judgement {
            sides: Some((b, a)),
            ..Judgement::new(Label::OtherWork, text)
        };
    }
    // Every value of one side above every value of the other, but for the ones that may be far off.
    let above = |high: &[Known], low: &[Known]| {
        let (high, low) = (sorted(high), sorted(low));
        high[off(high.len())] > low[low.len() - 1 - off(low.len())]
    };
    let slower = a.median > b.median;
    let (more, less) = (a.median.max(b.median), a.median.min(b.median));
    let ratio = |tenths: u128| u128::from(more) * 10 > u128::from(less) * tenths;
    let by = |(tenths, ms): (u128, u64)| ratio(tenths) && more - less >= ms;
    let apart = match slower {
        true => above(after, before),
        false => above(before, after),
    };
    let mut text = two_sides(id, &b, &a, where_);
    let label = if !by(NOTICED) {
        if ratio(NOTICED.0) {
            text.push_str(" The difference is under a second, which steward does not name.");
        }
        Label::NoLargeChange
    } else if !apart {
        text.push_str(OVERLAP);
        Label::Unclear
    } else if !by(CLEAR) {
        text.push_str(
            " steward calls it a change only when one side is more than twice the other and two seconds more.",
        );
        Label::Unclear
    } else {
        if a.low <= b.high && b.low <= a.high {
            text.push_str(" They overlap by at most one in five values of a side.");
        }
        match slower {
            true => Label::LikelyRegression,
            false => Label::LikelyFaster,
        }
    };
    Judgement {
        label,
        sides: Some((b, a)),
        days_left: None,
        text,
    }
}

const OVERLAP: &str = " The two overlap, so steward does not call it a change.";

fn two_sides(id: &Id, b: &Side, a: &Side, where_: (String, String)) -> String {
    format!(
        "Median {} {} ({}), {} {} ({}).",
        id.amount(a.median),
        where_.0,
        id.range(a.low, a.high),
        id.amount(b.median),
        where_.1,
        id.range(b.low, b.high)
    )
}

/// The first part that lists clearly another number of items on the two sides, in words. `where_` as in [`times`].
fn other_work(before: &[Known], after: &[Known], where_: &(String, String)) -> Option<String> {
    // The same parts ran in all of them.
    let parts = after.last()?.0.parts.keys();
    let items = |side: &[Known], part: &String| {
        let listed = side.iter().filter_map(|(s, _)| match s.parts.get(part) {
            Some(Part::Ran(_, items)) => items.map(|n| n as u64),
            _ => None,
        });
        let mut n: Vec<u64> = listed.collect();
        n.sort_unstable();
        median(&n)
    };
    let (new, old) = where_;
    parts.into_iter().find_map(|part| {
        let (was, now) = (items(before, part), items(after, part));
        let (less, more) = (was.min(now), was.max(now));
        let other = more - less >= OTHER_ITEMS && u128::from(more) * 4 > u128::from(less) * 5;
        other.then(|| format!("{part} lists {now} items {new} and {was} {old} (medians)"))
    })
}

/// Free space and the disk file are exact, so a direction needs only that the newest are all below, or all
/// above, the ones before them, and that the medians differ by one percent of the disk, or of the file.
fn level(id: &Id, before: &[Known], after: &[Known]) -> Judgement {
    let (Some(b), Some(a), Some((newest, now))) = (side(before), side(after), after.last()) else {
        return Judgement::new(Label::NotEnough, String::new());
    };
    let whole = match id {
        Id::Free(mount) => newest.disk(mount).map_or(u64::MAX, |d| d.total),
        _ => *now,
    };
    let named = u128::from(a.median.abs_diff(b.median)) * 100 >= u128::from(whole);
    let (falls, rises) = (a.high < b.low, a.low > b.high);
    let soon = match id {
        Id::Free(_) if falls => days_left(after).filter(|d| *d <= SOON_DAYS),
        _ => None,
    };
    let label = match id {
        _ if soon.is_some() => Label::FillsUp,
        _ if !named => Label::NoLargeChange,
        _ if !falls && !rises => Label::Unclear,
        Id::DiskFile if rises => Label::Larger,
        Id::DiskFile => Label::Smaller,
        _ if rises => Label::MoreFree,
        _ => Label::LessFree,
    };
    let where_ = (
        format!("in the newest {SIDE} values"),
        format!("in the {SIDE} before them"),
    );
    let mut text = two_sides(id, &b, &a, where_);
    if label == Label::Unclear {
        text.push_str(OVERLAP);
    }
    if let Some(d) = soon {
        let lasts = match d {
            0 => "less than a day".into(),
            1 => "about 1 day".into(),
            d => format!("about {d} days"),
        };
        text.push_str(&format!(
            " Among the newest {SIDE} it went down at every step. At the slowest of them, the {} free now \
             would last {lasts}. steward cannot know whether it goes on.",
            id.amount(*now)
        ));
    }
    Judgement {
        label,
        sides: Some((b, a)),
        days_left: soon,
        text,
    }
}

/// How many days the newest free space lasts at the slowest pace between two of `values`. None when it did not go
/// down at every step: a large step alone is no pace, and what came back is none either.
fn days_left(values: &[Known]) -> Option<i64> {
    let now = u128::from(values.last()?.1);
    let step = |w: &[Known]| {
        let lost = w[0].1.checked_sub(w[1].1).filter(|l| *l > 0)?;
        let days = day(w[1].0.at_ms).checked_sub(day(w[0].0.at_ms))?;
        let days = u128::from(u64::try_from(days).ok().filter(|d| *d > 0)?);
        Some(i64::try_from(now * days / u128::from(lost)).unwrap_or(i64::MAX))
    };
    let lasts: Option<Vec<i64>> = values.windows(2).map(step).collect();
    lasts?.into_iter().max()
}
