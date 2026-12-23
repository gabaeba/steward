//! What the Performance page shows (ADR-036): for each environment what the values of its past scans say, and one
//! of them day by day. The judgements come from `steward_core::history`, as in `steward performance`; this places them, and
//! words the chart and the Overview. Loading writes nothing.

use std::path::Path;

use steward_core::history::{
    Apart, Change, Gap, History, Id, Label, Point, Value, history, limits,
};
use steward_core::text::format_day;
use steward_core::{EnvKind, Environment};

use super::{Answer, Page, Selection, answer, capitalized, plural};

/// The history of one environment that was scanned.
pub struct Of {
    pub env: Environment,
    pub history: History,
}

#[derive(Default)]
pub struct Histories {
    pub list: Vec<Of>,
    /// Environments whose history cannot be read, and why.
    pub unread: Vec<(Environment, String)>,
}

/// Reads the history of every environment that was scanned. One that cannot be read hides no other.
pub fn load(db: &Path) -> std::result::Result<Histories, String> {
    let mut out = Histories::default();
    if !db.exists() {
        return Ok(out);
    }
    let read = || {
        let store = steward_app::open_existing(db)?;
        let all = store.environments()?;
        anyhow::Ok((store, all))
    };
    let (store, all) = read().map_err(|e| format!("{e:#}"))?;
    for s in all.into_iter().filter(|s| s.scan_count > 0) {
        let env = s.environment;
        match store.history(&env) {
            Ok(samples) => {
                let history = history(&samples);
                out.list.push(Of { env, history });
            }
            Err(e) => out.unread.push((env, e.to_string())),
        }
    }
    Ok(out)
}

pub fn pick<'a>(all: &'a [Of], sel: &Selection) -> Vec<&'a Of> {
    all.iter().filter(|o| sel.includes(&o.env)).collect()
}

/// What a value is called where parts and counts have a heading of their own.
pub fn name(id: &Id) -> String {
    match id {
        Id::Scan => "Whole scan".into(),
        Id::Free(mount) => format!("Free space on {mount}"),
        Id::DiskFile => "Disk file of the distro".into(),
        Id::Time(part) | Id::Count(part) => part.clone(),
    }
}

/// What it is called by itself.
pub fn long_name(id: &Id) -> String {
    match id {
        Id::Time(part) => format!("Time of {part}"),
        Id::Count(part) => format!("Items of {part}"),
        _ => name(id),
    }
}

/// The groups of an environment's values. One is shown at a time: they are many, and what changed in any of them
/// stands above.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Main,
    Parts,
    Counts,
}

impl Kind {
    pub const ALL: [Self; 3] = [Self::Main, Self::Parts, Self::Counts];

    pub fn name(self) -> &'static str {
        match self {
            Self::Main => "Scan and disks",
            Self::Parts => "Parts of the scan",
            Self::Counts => "Installed counts",
        }
    }
}

impl Of {
    pub fn values(&self, kind: Kind) -> Vec<&Value> {
        let of = |v: &&Value| {
            kind == match v.id {
                Id::Scan | Id::Free(_) | Id::DiskFile => Kind::Main,
                Id::Time(_) => Kind::Parts,
                Id::Count(_) => Kind::Counts,
            }
        };
        self.history.values.iter().filter(of).collect()
    }

    /// Why nothing is named as changed.
    pub fn nothing_named(&self) -> &'static str {
        if self.history.days == 0 {
            return "no scan is kept in its history yet.";
        }
        let compared = |v: &Value| v.newest.sides.is_some() && v.newest.label != Label::OtherWork;
        if self.history.values.iter().any(compared) {
            "of the values that can be compared, none changed enough to be named."
        } else {
            "nothing can be compared yet. Each value says why."
        }
    }

    pub fn limits(&self) -> Vec<&'static str> {
        limits(self.env.kind == EnvKind::Wsl)
    }
}

/// What a row says under a value's name: the label, and from how many values.
pub fn about(v: &Value) -> String {
    format!("{} · {}", v.newest.label.text(), v.counts())
}

/// What a row of changes is called. A value can have two: among its newest values, and since the system changed.
pub fn change_title(c: &Change) -> String {
    let since = match c.since_system {
        true => " since the system changed",
        false => "",
    };
    let label = c.judgement.label.text();
    format!("{}: {label}{since}", long_name(&c.value.id))
}

pub fn newest(v: &Value) -> String {
    v.latest().map_or("No value now".into(), |n| v.id.amount(n))
}

/// A line of the list under a value: a day, or what changed between two scans.
#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    Day {
        day: String,
        /// The value, or why there is none.
        value: std::result::Result<String, Gap>,
        apart: Option<Apart>,
    },
    Event {
        day: String,
        text: String,
    },
}

impl Line {
    /// For a screen reader, which sees no columns.
    pub fn said(&self) -> String {
        match self {
            Line::Day { day, value, apart } => {
                let value = match value {
                    Ok(v) => v.clone(),
                    Err(gap) => format!("no value, {}", gap.text()),
                };
                format!(
                    "{day}: {value}{}",
                    apart.map_or(String::new(), |a| format!(", {}", not_compared(a)))
                )
            }
            Line::Event { day, text } => format!("{day}: {text}"),
        }
    }
}

/// Why a value stands apart in the chart and in the list.
pub fn not_compared(why: Apart) -> String {
    format!("not compared: {}", why.text())
}

/// Every day of a value since its first, newest first. What changed since the scan before stands under a day.
pub fn lines(h: &History, v: &Value) -> Vec<Line> {
    let mut out = Vec::new();
    for p in v.points.iter().rev() {
        out.push(Line::Day {
            day: format_day(p.at_ms),
            value: p.value.map(|n| v.id.amount(n)),
            apart: p.apart,
        });
        let events = h.events.iter().filter(|e| e.at_ms == p.at_ms);
        out.extend(events.map(|e| Line::Event {
            day: format_day(e.at_ms),
            text: e.text(),
        }));
    }
    out
}

/// The most days a chart draws; the list has all of them.
pub const DRAWN: usize = 60;

/// One place in the chart.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Bar {
    /// Its height as a share of the highest, from zero, and whether it is compared.
    Value {
        share: f32,
        compared: bool,
    },
    Gap,
}

/// The newest days of a value as bars from zero, and what the chart says in words.
#[derive(Debug, Clone, PartialEq)]
pub struct Chart {
    pub bars: Vec<Bar>,
    /// The highest value: the top of the chart.
    pub top: String,
    pub first: String,
    pub last: String,
    /// What the kinds of bars mean, of those that are there.
    pub legend: String,
    /// The same for who does not see it.
    pub said: String,
}

pub fn chart(v: &Value, most: usize) -> Option<Chart> {
    let points = &v.points[v.points.len().saturating_sub(most)..];
    let (first, last) = (points.first()?, points.last()?);
    let known = || points.iter().filter_map(|p| p.value.ok());
    let (low, high) = (known().min()?, known().max()?);
    let bar = |p: &Point| match p.value {
        Ok(n) => Bar::Value {
            share: if high == 0 {
                0.
            } else {
                (n as f64 / high as f64) as f32
            },
            compared: p.apart.is_none(),
        },
        Err(_) => Bar::Gap,
    };
    let bars: Vec<Bar> = points.iter().map(bar).collect();
    let has = |f: fn(&Bar) -> bool| bars.iter().any(f);
    let mut legend = vec![
        "Each bar is a day with a scan, from zero. Days without one are left out.".to_string(),
    ];
    if has(|b| {
        matches!(
            b,
            Bar::Value {
                compared: false,
                ..
            }
        )
    }) {
        legend.push("Outlined ones are not compared with the newest.".into());
    }
    if has(|b| *b == Bar::Gap) {
        legend.push("× is a day without a value.".into());
    }
    if v.points.len() > points.len() {
        legend.push(format!(
            "Only the newest {} of {} are drawn.",
            points.len(),
            plural(v.points.len(), "day", "days")
        ));
    }
    let (first, last) = (format_day(first.at_ms), format_day(last.at_ms));
    let now = match v.latest() {
        Some(n) => format!("the newest {}", v.id.amount(n)),
        None => "none on the newest day".into(),
    };
    let legend = legend.join(" ");
    let said = format!(
        "Bars for {}, {first} to {last}, between {} and {}, {now}. {legend} The list below has all days.",
        plural(points.len(), "day", "days"),
        v.id.amount(low),
        v.id.amount(high),
    );
    Some(Chart {
        top: v.id.amount(high),
        legend,
        bars,
        first,
        last,
        said,
    })
}

/// What the one row on the Overview says, by the newest values: which times are a likely regression, and which disks
/// fill up. `None` when there is neither. `title` names an environment.
pub fn attention(
    all: &Histories,
    sel: &Selection,
    title: impl Fn(&Environment) -> String,
) -> Option<(String, String)> {
    let picked = pick(&all.list, sel);
    let named = |label: Label| {
        let of = |o: &&Of| {
            let found = o.history.values.iter().filter(|v| v.newest.label == label);
            let names: Vec<String> = found.map(|v| long_name(&v.id)).collect();
            (!names.is_empty()).then(|| format!("{}: {}", title(&o.env), names.join(", ")))
        };
        picked.iter().filter_map(of).collect::<Vec<String>>()
    };
    let (slower, full) = (named(Label::LikelyRegression), named(Label::FillsUp));
    let all = picked.iter().flat_map(|o| &o.history.values);
    let disks = match all.filter(|v| v.newest.label == Label::FillsUp).count() {
        1 => "a disk fills up at this pace",
        _ => "disks fill up at this pace",
    };
    let what = match (slower.is_empty(), full.is_empty()) {
        (true, true) => return None,
        (false, true) => "Likely regression".to_string(),
        (true, false) => capitalized(disks),
        (false, false) => format!("Likely regression, and {disks}"),
    };
    let which: Vec<String> = slower.into_iter().chain(full).collect();
    Some((what, which.join("; ")))
}

/// "Has performance regressed?", by the only thing steward times: its own scans. By the newest values, not by what is
/// said of a new system version, which stays until the next one. `title` names an environment.
pub fn regressed(
    all: &std::result::Result<Histories, String>,
    sel: &Selection,
    title: impl Fn(&Environment) -> String,
) -> Answer {
    const QUESTION: &str = "Has performance regressed?";
    const HOW: &str = "steward times only its own scans";
    let page = Some(Page::Performance);
    let all = match all {
        Ok(all) => all,
        Err(e) => return answer(QUESTION, "Not known", e, page),
    };
    let unread = all.unread.iter().filter(|(env, _)| sel.includes(env));
    let unread: Vec<String> = unread.map(|(env, _)| title(env)).collect();
    let all = pick(&all.list, sel);
    // The times with this label whose newest values are the longer ones, for each environment that has one.
    let with = |label: Label| {
        let slower = |v: &&Value| {
            let longer = v.newest.sides.is_some_and(|(b, a)| a.median > b.median);
            matches!(v.id, Id::Scan | Id::Time(_)) && v.newest.label == label && longer
        };
        let of = |o: &&Of| {
            let found = o.history.values.iter().filter(slower);
            let names: Vec<String> = found.map(|v| long_name(&v.id)).collect();
            (!names.is_empty()).then(|| format!("{}: {}", title(&o.env), names.join(", ")))
        };
        let list: Vec<String> = all.iter().filter_map(of).collect();
        (!list.is_empty()).then(|| list.join("; "))
    };
    if let Some(list) = with(Label::LikelyRegression) {
        return answer(QUESTION, "Likely", &format!("{HOW}. Slower: {list}"), page);
    }
    if !unread.is_empty() {
        let evidence = format!("The history of {} cannot be read", unread.join(", "));
        return answer(QUESTION, "Not known", &evidence, page);
    }
    if let Some(list) = with(Label::Unclear) {
        let evidence = format!("{HOW}. Longer, but not clearly: {list}");
        return answer(QUESTION, "Unclear", &evidence, page);
    }
    let compared = |o: &&&Of| {
        let scan = o.history.values.iter().find(|v| v.id == Id::Scan);
        scan.is_some_and(|v| {
            matches!(
                v.newest.label,
                Label::NoLargeChange | Label::Unclear | Label::LikelyFaster
            )
        })
    };
    let compared: Vec<String> = all.iter().filter(compared).map(|o| title(&o.env)).collect();
    if compared.is_empty() {
        let evidence = format!("{HOW}, and cannot compare them yet. The page says why");
        return answer(QUESTION, "Not known yet", &evidence, page);
    }
    let of = plural(all.len(), "environment", "environments");
    let evidence = format!("{HOW}. Compared: {}, of {of}", compared.join(", "));
    answer(QUESTION, "Nothing found", &evidence, page)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

    use super::*;
    use std::collections::HashSet;
    use std::path::PathBuf;
    use steward_core::{
        Capability, CapabilityStatus, DiskInfo, Hardware, Machine, OsInfo, Resources, ScanReport,
    };
    use steward_store::Store;

    const DAY: i64 = 86_400_000;
    /// 2026-12-01T12:00:00Z.
    const START: i64 = 1_796_126_400_000;

    struct Setup {
        _dir: tempfile::TempDir,
        db: PathBuf,
        store: Store,
    }

    fn setup() -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("steward.db");
        let store = Store::open(&db).unwrap();
        store
            .save_machine(&Machine {
                id: "m1".into(),
                identity_stable: true,
                hostname: None,
                hardware: Hardware {
                    logical_cpus: Some(4),
                    total_memory_bytes: Some(8 << 30),
                    ..Default::default()
                },
            })
            .unwrap();
        Setup {
            _dir: dir,
            db,
            store,
        }
    }

    impl Setup {
        /// A scan of the `n`th day.
        fn scan(&mut self, env: &Environment, n: i64, change: impl Fn(&mut ScanReport)) {
            let mut tools = Capability::new("tools", CapabilityStatus::Available).items(20);
            tools.duration_ms = 1000;
            let mut r = ScanReport {
                environment: env.clone(),
                started_at_ms: START + n * DAY,
                duration_ms: 3600,
                os: Some(OsInfo {
                    family: "windows".into(),
                    name: "Made-up OS".into(),
                    build: Some("1".into()),
                    ..Default::default()
                }),
                resources: Resources {
                    disks: vec![DiskInfo {
                        mount: "C:\\".into(),
                        fs: "NTFS".into(),
                        total_bytes: 1000 << 30,
                        available_bytes: 500 << 30,
                        removable: false,
                        used_bytes: None,
                    }],
                    ..Default::default()
                },
                capabilities: vec![tools],
                components: Vec::new(),
                findings: Vec::new(),
                tool_search: None,
            };
            change(&mut r);
            self.store.save_scan(&r).unwrap();
        }

        fn load(&self) -> Vec<Of> {
            load(&self.db).unwrap().list
        }
    }

    fn slow(r: &mut ScanReport) {
        r.duration_ms = 8600;
    }

    fn same(_: &mut ScanReport) {}

    fn title(e: &Environment) -> String {
        e.selector()
    }

    #[test]
    fn only_environments_with_scans_are_shown_and_looking_writes_nothing() {
        let mut s = setup();
        assert!(
            load(&s.db.with_file_name("none.db"))
                .unwrap()
                .list
                .is_empty()
        );
        let host = Environment::host("m1");
        s.store
            .save_environment(&Environment::wsl("m1", "Debian"))
            .unwrap();
        s.scan(&host, 0, same);
        let wal = s.db.with_file_name("steward.db-wal");
        let bytes = || (std::fs::read(&s.db).unwrap(), std::fs::read(&wal).unwrap());
        let before = bytes();
        let all = s.load();
        assert_eq!(all.len(), 1);
        assert_eq!(pick(&all, &Selection::Env("host".into())).len(), 1);
        assert!(pick(&all, &Selection::Env("wsl:Debian".into())).is_empty());
        assert_eq!(bytes(), before);
        assert_eq!(
            all[0].nothing_named(),
            "nothing can be compared yet. Each value says why."
        );
    }

    #[test]
    fn a_value_is_shown_with_its_label_its_count_and_every_day() {
        let mut s = setup();
        let host = Environment::host("m1");
        for n in 0..12 {
            s.scan(&host, n, |r| {
                r.duration_ms = if n < 7 { 3600 } else { 8600 };
                if n >= 6 {
                    r.os.as_mut().unwrap().build = Some("2".into());
                }
                if n == 1 {
                    r.capabilities[0].status = CapabilityStatus::Failed;
                }
            });
        }
        let all = s.load();
        let of = |id: &str| all[0].history.find(id).unwrap();
        let scan = of("scan");
        assert_eq!(about(scan), "Likely regression · 12 values, 11 compared");
        assert_eq!(newest(scan), "8.6 s");
        let day = |day: &str, value: std::result::Result<&str, Gap>, apart| Line::Day {
            day: day.into(),
            value: value.map(Into::into),
            apart,
        };
        let shown = lines(&all[0].history, scan);
        assert_eq!(shown.len(), 13, "twelve days and one event");
        assert_eq!(shown[0], day("2026-12-12", Ok("8.6 s"), None));
        assert_eq!(shown[5], day("2026-12-07", Ok("3.6 s"), None));
        assert_eq!(
            shown[6].said(),
            "2026-12-07: Another system version: Made-up OS (build 2) instead of Made-up OS (build 1)."
        );
        assert_eq!(
            shown[11],
            day("2026-12-02", Ok("3.6 s"), Some(Apart::Parts))
        );
        assert_eq!(
            shown[11].said(),
            "2026-12-02: 3.6 s, not compared: other parts of the scan ran, or one did not get to its end"
        );
        let tools = lines(&all[0].history, of("time:tools"));
        assert_eq!(tools[11].said(), "2026-12-02: no value, failed");

        // Every value and every change has a name of its own.
        let mut names = HashSet::new();
        assert!(
            all[0]
                .history
                .values
                .iter()
                .all(|v| names.insert(long_name(&v.id))),
            "{names:?}"
        );
        let kinds: usize = Kind::ALL.iter().map(|k| all[0].values(*k).len()).sum();
        assert_eq!(kinds, all[0].history.values.len());
        assert_eq!(
            attention(&load(&s.db).unwrap(), &Selection::All, title),
            Some(("Likely regression".into(), "host: Whole scan".into()))
        );
    }

    #[test]
    fn a_chart_starts_at_zero_and_says_what_it_shows() {
        let mut s = setup();
        let host = Environment::host("m1");
        for n in 0..5 {
            s.scan(&host, n, |r| {
                r.capabilities[0].duration_ms = [1000, 2000, 0, 4000, 3000][n as usize];
                if n == 1 {
                    r.capabilities[0].status = CapabilityStatus::Failed;
                }
            });
        }
        let all = s.load();
        let tools = all[0].history.find("time:tools").unwrap();
        let c = chart(tools, DRAWN).unwrap();
        let value = |share| Bar::Value {
            share,
            compared: true,
        };
        assert_eq!(
            c.bars,
            [value(0.25), Bar::Gap, value(0.), value(1.), value(0.75)]
        );
        assert_eq!(
            (c.top.as_str(), c.first.as_str(), c.last.as_str()),
            ("4.0 s", "2026-12-01", "2026-12-05")
        );
        assert_eq!(
            c.legend,
            "Each bar is a day with a scan, from zero. Days without one are left out. × is a day without a value."
        );
        assert_eq!(
            c.said,
            "Bars for 5 days, 2026-12-01 to 2026-12-05, between 0 ms and 4.0 s, the newest 3.0 s. Each bar is a day \
             with a scan, from zero. Days without one are left out. × is a day without a value. The list below has \
             all days."
        );
        let short = chart(tools, 2).unwrap();
        assert_eq!(short.bars.len(), 2);
        assert_eq!(
            short.legend,
            "Each bar is a day with a scan, from zero. Days without one are left out. Only the newest 2 of 5 days are drawn."
        );
        // The whole scan of the second day is another scan than the newest.
        let scan = chart(all[0].history.find("scan").unwrap(), DRAWN).unwrap();
        assert!(
            scan.legend
                .contains("Outlined ones are not compared with the newest."),
            "{}",
            scan.legend
        );
        assert_eq!(
            scan.bars[1],
            Bar::Value {
                share: 1.,
                compared: false
            }
        );
    }

    #[test]
    fn the_overview_answers_whether_performance_regressed() {
        let mut s = setup();
        let host = Environment::host("m1");
        let mut distro = Environment::wsl("m1", "Debian");
        distro.attributes.insert("lxss_guid".into(), "{1}".into());
        let ask = |s: &Setup, sel: &Selection| {
            let a = regressed(&load(&s.db), sel, title);
            assert_eq!(
                (a.question, a.page),
                ("Has performance regressed?", Some(Page::Performance))
            );
            (a.answer, a.evidence)
        };
        for n in 0..9 {
            s.scan(&host, n, same);
        }
        assert_eq!(
            ask(&s, &Selection::All),
            (
                "Not known yet".into(),
                "steward times only its own scans, and cannot compare them yet. The page says why"
                    .into()
            )
        );
        s.scan(&host, 9, same);
        s.scan(&distro, 0, same);
        assert_eq!(
            ask(&s, &Selection::All),
            (
                "Nothing found".into(),
                "steward times only its own scans. Compared: host, of 2 environments".into()
            )
        );
        for n in 10..15 {
            s.scan(&host, n, slow);
        }
        assert_eq!(
            ask(&s, &Selection::All),
            (
                "Likely".into(),
                "steward times only its own scans. Slower: host: Whole scan".into()
            )
        );
        assert_eq!(
            ask(&s, &Selection::Env("wsl:Debian".into())).0,
            "Not known yet"
        );
        // One fast scan among the newest: they overlap.
        s.scan(&host, 15, same);
        assert_eq!(ask(&s, &Selection::All).0, "Unclear");
        // Only slower ones are a question of a regression, and only times.
        for n in 16..21 {
            s.scan(&host, n, |r| {
                r.duration_ms = if n == 18 { 8600 } else { 1500 }
            });
        }
        let all = s.load();
        assert_eq!(
            all[0].history.find("scan").unwrap().newest.label,
            Label::Unclear
        );
        assert_eq!(ask(&s, &Selection::Env("host".into())).0, "Nothing found");
        let failed = regressed(&Err("no".into()), &Selection::All, title);
        assert_eq!(
            (failed.answer.as_str(), failed.evidence.as_str()),
            ("Not known", "no")
        );
    }

    /// Free space goes up and down all the time, and a new system version stays the newest for months.
    #[test]
    fn the_overview_takes_only_what_the_newest_values_say_of_times() {
        let mut s = setup();
        let host = Environment::host("m1");
        let free = [700, 775, 735, 722, 717, 578, 577, 953, 577, 578];
        for n in 0..35 {
            s.scan(&host, n, |r| {
                r.resources.disks[0].available_bytes = free[n as usize % 10] << 30;
                r.duration_ms = if n < 10 { 3600 } else { 8600 };
                r.os.as_mut().unwrap().build = Some(if n < 10 { "1" } else { "2" }.into());
            });
        }
        let all = s.load();
        let h = &all[0].history;
        let disk = &h.find("free:C:").unwrap().newest;
        assert_eq!(disk.label, Label::Unclear);
        assert!(disk.sides.is_some_and(|(b, a)| a.median > b.median));
        let titles: Vec<String> = h.changes().iter().map(change_title).collect();
        assert!(titles.contains(&"Whole scan: Likely regression since the system changed".into()));
        assert_eq!(titles.iter().collect::<HashSet<_>>().len(), titles.len());
        let named = |s: &Setup| attention(&load(&s.db).unwrap(), &Selection::All, title);
        assert_eq!(named(&s), None);
        let a = regressed(&load(&s.db), &Selection::All, title);
        // The scans of the newest days take as long as most before them.
        assert_eq!(a.answer, "Nothing found", "{}", a.evidence);
        assert!(!a.evidence.contains("Free space"), "{}", a.evidence);
        // A disk that fills up is named, and is no regression.
        for n in 35..45 {
            s.scan(&host, n, |r| {
                slow(r);
                r.resources.disks[0].available_bytes = (500 - 10 * n as u64) << 30;
                r.os.as_mut().unwrap().build = Some("2".into());
            });
        }
        let all = s.load();
        let disk = "host: Free space on C:\\".to_string();
        assert_eq!(
            named(&s),
            Some(("A disk fills up at this pace".into(), disk.clone()))
        );
        assert_eq!(
            regressed(&load(&s.db), &Selection::All, title).answer,
            "Nothing found"
        );
        // Both at once are one row.
        for n in 45..50 {
            s.scan(&host, n, |r| {
                r.duration_ms = 20_000;
                r.resources.disks[0].available_bytes = (500 - 10 * n as u64) << 30;
                r.os.as_mut().unwrap().build = Some("2".into());
            });
        }
        let both = "Likely regression, and a disk fills up at this pace".to_string();
        assert_eq!(named(&s), Some((both, format!("host: Whole scan; {disk}"))));
        let none = Selection::Env("wsl:Debian".into());
        assert_eq!(attention(&load(&s.db).unwrap(), &none, title), None);
        assert_eq!(
            all[0].nothing_named(),
            "of the values that can be compared, none changed enough to be named."
        );
        let main: Vec<String> = all[0]
            .values(Kind::Main)
            .iter()
            .map(|v| v.id.to_string())
            .collect();
        assert_eq!(main, ["scan", r"free:C:\"]);
        let limits = |distro| steward_core::history::limits(distro);
        assert_eq!(all[0].limits(), limits(false));
        assert_ne!(limits(false), limits(true));
    }

    #[test]
    fn a_history_that_cannot_be_read_hides_no_other() {
        let mut s = setup();
        let host = Environment::host("m1");
        let mut distro = Environment::wsl("m1", "Debian");
        distro.attributes.insert("lxss_guid".into(), "{1}".into());
        s.scan(&host, 0, same);
        for n in 0..60 {
            s.scan(&distro, n, same);
        }
        let Setup { _dir, db, store } = s;
        drop(store);
        // Closing it moved everything into the file. The disk loses a page of the distro's history.
        let mut bytes = std::fs::read(&db).unwrap();
        let mark = br#""installation":"{1} ?""#;
        let of_distro = |p: &&mut [u8]| p.windows(mark.len()).filter(|w| w == mark).count() > 3;
        bytes
            .chunks_mut(4096)
            .rev()
            .find(of_distro)
            .unwrap()
            .fill(0);
        std::fs::write(&db, bytes).unwrap();

        let all = load(&db);
        let read = all.as_ref().unwrap();
        assert_eq!(read.list.len(), 1);
        assert_eq!(read.unread[0].0.selector(), "wsl:Debian");
        assert_eq!(regressed(&all, &Selection::All, title).answer, "Not known");
        assert_eq!(
            regressed(&all, &Selection::Env("host".into()), title).answer,
            "Not known yet"
        );
        assert_eq!(
            regressed(&all, &Selection::All, title).evidence,
            "The history of wsl:Debian cannot be read"
        );
    }
}
