//! What a history of scans says, with made-up series: nobody has a long real one yet.
#![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

use steward_core::history::{
    Apart, Changed, Disk, Gap, History, Label, Missing, Part, SIDE, Sample, Value, history,
    one_a_day,
};
use steward_core::{
    Capability, CapabilityStatus, DiskInfo, Environment, Hardware, OsInfo, Resources, ScanReport,
};

const DAY: i64 = 86_400_000;
/// 2026-12-01T12:00:00Z.
const START: i64 = 1_796_083_200_000 + DAY / 2;
const GIB: u64 = 1 << 30;

/// A scan on the `n`th day that took `ms`, on the same computer and by the same steward as all others.
fn scan(n: i64, ms: u64) -> Sample {
    let some = |s: &str| Some(s.to_string());
    Sample {
        at_ms: START + n * DAY,
        took_ms: ms,
        steward: some("0.3.0"),
        system: some("Windows 11 (build 1)"),
        hardware: some("CPU"),
        installation: some("host"),
        parts: [
            ("tools".to_string(), Part::Ran(ms / 2, Some(20))),
            ("packages.npm".to_string(), Part::Ran(ms / 4, Some(4))),
            ("wsl.distros".to_string(), Part::Ran(40, None)),
        ]
        .into(),
        started: false,
        disks: Vec::new(),
        disk_file: None,
    }
}

/// One scan a day.
fn days(ms: &[u64]) -> Vec<Sample> {
    std::iter::zip(0.., ms)
        .map(|(n, ms)| scan(n, *ms))
        .collect()
}

/// `f` changes the scans from the `from`th on.
fn from(from: usize, mut s: Vec<Sample>, f: impl Fn(&mut Sample)) -> Vec<Sample> {
    s[from..].iter_mut().for_each(f);
    s
}

fn judged(samples: &[Sample]) -> History {
    history(samples)
}

fn value(samples: &[Sample], id: &str) -> Value {
    let h = judged(samples);
    h.find(id)
        .unwrap_or_else(|| panic!("no {id} in {:?}", h.values))
        .clone()
}

/// What the newest values say against the ones before them.
fn says(samples: &[Sample], id: &str) -> (Label, String) {
    let v = value(samples, id);
    (v.newest.label, v.newest.text)
}

const FAST: [u64; 7] = [3600, 3400, 4100, 3700, 3500, 3600, 3900];
const SLOW: [u64; 5] = [8600, 8300, 9100, 8500, 8900];

fn fast_then_slow() -> Vec<Sample> {
    days(&[&FAST[..], &SLOW[..]].concat())
}

/// One time for each case, with the exact sentence.
#[test]
fn what_is_said_of_a_time() {
    let one_day: Vec<Sample> = (0..12)
        .map(|n| Sample {
            at_ms: START + n * 60_000,
            ..scan(0, if n < 6 { 3600 } else { 9000 })
        })
        .collect();
    let with = |n: usize, ms: u64| {
        let mut s = fast_then_slow();
        s[n].took_ms = ms;
        s
    };
    let cases: Vec<(&str, Vec<Sample>, Label, &str)> = vec![
        (
            "one",
            days(&[3600]),
            Label::OneMeasurement,
            "3.6 s on 2026-12-01. One value says nothing about a change.",
        ),
        (
            "many on one day are one: the last",
            one_day,
            Label::OneMeasurement,
            "9.0 s on 2026-12-01. One value says nothing about a change.",
        ),
        (
            "five slow ones after four",
            days(&[3600, 3400, 3700, 3500, 8600, 8300, 9100, 8500, 8900]),
            Label::NotEnough,
            "9 values, 3.4 to 9.1 s, the newest 8.9 s. A comparison needs 5 on each side.",
        ),
        (
            "they only swing",
            days(&[3600, 5400, 3700, 4900, 3500, 4400, 5400, 3600, 4800, 3700]),
            Label::NoLargeChange,
            "Median 4.4 s in the newest 5 values (3.6 to 5.4 s), 3.7 s in the 5 before them (3.5 to 5.4 s).",
        ),
        (
            "one far off among the newest",
            days(&[3600, 3400, 3700, 3500, 3600, 3500, 16_000, 3600, 3400, 3700]),
            Label::NoLargeChange,
            "Median 3.6 s in the newest 5 values (3.4 to 16.0 s), 3.6 s in the 5 before them (3.4 to 3.7 s).",
        ),
        (
            "every one of the newest is slower",
            fast_then_slow(),
            Label::LikelyRegression,
            "Median 8.6 s in the newest 5 values (8.3 to 9.1 s), 3.6 s in the 7 before them (3.4 to 4.1 s).",
        ),
        (
            "with one far off before, of seven",
            with(2, 16_000),
            Label::LikelyRegression,
            "Median 8.6 s in the newest 5 values (8.3 to 9.1 s), 3.6 s in the 7 before them (3.4 to 16.0 s). \
             They overlap by at most one in five values of a side.",
        ),
        (
            "with one far off before, of five",
            with(2, 16_000).split_off(2),
            Label::Unclear,
            "Median 8.6 s in the newest 5 values (8.3 to 9.1 s), 3.7 s in the 5 before them (3.5 to 16.0 s). \
             The two overlap, so steward does not call it a change.",
        ),
        (
            "one of the newest is as fast as before",
            with(9, 3500),
            Label::Unclear,
            "Median 8.5 s in the newest 5 values (3.5 to 8.9 s), 3.6 s in the 7 before them (3.4 to 4.1 s). \
             The two overlap, so steward does not call it a change.",
        ),
        (
            "not more than half as much again",
            days(&[3600, 3600, 3600, 3600, 3600, 5400, 5400, 5400, 5400, 5400]),
            Label::NoLargeChange,
            "Median 5.4 s in the newest 5 values (5.4 s), 3.6 s in the 5 before them (3.6 s).",
        ),
        (
            "less than a second",
            days(&[800, 800, 800, 800, 800, 1799, 1799, 1799, 1799, 1799]),
            Label::NoLargeChange,
            "Median 1.8 s in the newest 5 values (1.8 s), 800 ms in the 5 before them (800 ms). The difference is \
             under a second, which steward does not name.",
        ),
        (
            "real scans of a quiet and of a busy computer, as if each were a day",
            days(&[4083, 4054, 3836, 3925, 4861, 8784, 6681, 6522, 5851, 5126]),
            Label::Unclear,
            "Median 6.5 s in the newest 5 values (5.1 to 8.8 s), 4.1 s in the 5 before them (3.8 to 4.9 s). \
             steward calls it a change only when one side is more than twice the other and two seconds more.",
        ),
        (
            "every one of the newest is faster",
            days(&[&SLOW[..], &FAST[..5]].concat()),
            Label::LikelyFaster,
            "Median 3.6 s in the newest 5 values (3.4 to 4.1 s), 8.6 s in the 5 before them (8.3 to 9.1 s).",
        ),
    ];
    for (name, samples, label, sentence) in cases {
        assert_eq!(says(&samples, "scan"), (label, sentence.into()), "{name}");
    }
}

#[test]
fn more_than_twice_and_two_seconds_more_is_enough_and_nothing_less() {
    let five_each = |a: u64, b: u64| says(&days(&[[a; 5], [b; 5]].concat()), "scan").0;
    assert_eq!(five_each(3600, 7201), Label::LikelyRegression);
    assert_eq!(five_each(3600, 7200), Label::Unclear);
    assert_eq!(five_each(1500, 3500), Label::LikelyRegression);
    assert_eq!(five_each(1500, 3499), Label::Unclear);
    assert_eq!(five_each(7201, 3600), Label::LikelyFaster);
    // Noticed from more than half as much again and a second more on.
    assert_eq!(five_each(3600, 5401), Label::Unclear);
    assert_eq!(five_each(3600, 5400), Label::NoLargeChange);
    assert_eq!(five_each(1000, 2000), Label::Unclear);
    assert_eq!(five_each(1000, 1999), Label::NoLargeChange);
}

/// Twenty fast days, then twenty slow ones. What was new becomes the usual level, and in between the
/// sentence says why it is not called a change any more.
#[test]
fn a_lasting_step_day_by_day() {
    let all = days(&[[3600; 20], [8600; 20]].concat());
    let label = |n: usize| says(&all[..n], "scan").0;
    let labels: Vec<Label> = (21..=40).map(label).collect();
    let slow = |n: usize| labels[n - 1];
    // Up to the second slow day the median of the newest five is a fast one.
    assert!(
        (1..=2).all(|n| slow(n) == Label::NoLargeChange),
        "{labels:?}"
    );
    assert!((3..=4).all(|n| slow(n) == Label::Unclear), "{labels:?}");
    assert!(
        (5..=9).all(|n| slow(n) == Label::LikelyRegression),
        "{labels:?}"
    );
    assert!((10..=20).all(|n| slow(n) == Label::Unclear), "{labels:?}");
    assert_eq!(
        says(&all[..30], "scan").1,
        "Median 8.6 s in the newest 5 values (8.6 s), 3.6 s in the 25 before them (3.6 to 8.6 s). The two \
         overlap, so steward does not call it a change."
    );
    let longer = days(&[&[3600; 20][..], &[8600; 30][..]].concat());
    assert_eq!(says(&longer, "scan").0, Label::NoLargeChange);
}

/// Values that must not be compared are counted out, whatever they would show.
#[test]
fn only_values_with_the_same_basis_are_compared() {
    let text = |s: &str| Some(s.to_string());
    let slow = || days(&[&FAST[..], &SLOW[..]].concat());
    let cases: Vec<(&str, Vec<Sample>, &str)> = vec![
        (
            "a new steward version",
            from(7, slow(), |s| s.steward = text("0.4.0")),
            "Not compared with the newest: 7 values (another version of steward, which may look at other things).",
        ),
        (
            "scans that do not say which steward made them",
            from(7, from(0, slow(), |s| s.steward = None), |s| {
                s.steward = text("0.3.0")
            }),
            "Not compared with the newest: 7 values (one of the two scans does not say which steward made it).",
        ),
        (
            "other hardware",
            from(7, slow(), |s| s.hardware = text("CPU 2")),
            "Not compared with the newest: 7 values (other hardware).",
        ),
        (
            "a distro installed again",
            from(7, slow(), |s| s.installation = text("{2} 2")),
            "Not compared with the newest: 7 values (another registration of the distro or another WSL version).",
        ),
        (
            "one more part",
            from(7, slow(), |s| {
                s.parts
                    .insert("packages.pnpm".into(), Part::Ran(5, Some(1)));
            }),
            "Not compared with the newest: 7 values (other parts of the scan ran, or one did not get to its end).",
        ),
        (
            "a part that failed",
            from(7, slow(), |s| {
                s.parts
                    .insert("wsl.distros".into(), Part::Not(Missing::Failed));
            }),
            "Not compared with the newest: 7 values (other parts of the scan ran, or one did not get to its end).",
        ),
    ];
    for (name, samples, left_out) in cases {
        let v = value(&samples, "scan");
        assert_eq!(v.newest.label, Label::NotEnough, "{name}");
        assert_eq!(v.left_out().as_deref(), Some(left_out), "{name}");
        assert_eq!(v.counted(), (12, 5), "{name}");
        assert_eq!(
            v.newest.text,
            "5 of 12 values can be compared, 8.3 to 9.1 s, the newest 8.9 s. A comparison needs 5 on each side."
        );
    }
    // It does not have to be one stretch: a build tried in between hides nothing.
    let mut tried = fast_then_slow();
    tried[3].steward = text("0.4.0-beta");
    assert_eq!(says(&tried, "scan").0, Label::LikelyRegression);
    // The same holds for a part: the others run beside it, or it works on what they list.
    let one_day = |s: &mut Sample| {
        s.parts
            .insert("packages.pnpm".into(), Part::Ran(5, Some(1)));
    };
    let mut s = fast_then_slow();
    one_day(&mut s[3]);
    s.iter_mut().for_each(|s| {
        s.parts
            .insert("tools".into(), Part::Ran(s.took_ms, Some(20)));
    });
    let v = value(&s, "time:tools");
    assert_eq!(
        (v.newest.label, v.counted()),
        (Label::LikelyRegression, (12, 11))
    );
}

#[test]
fn nothing_is_compared_when_the_newest_scan_does_not_say_who_made_it() {
    let s = from(0, fast_then_slow(), |s| s.steward = None);
    let v = value(&s, "scan");
    assert_eq!(v.newest.label, Label::NotCompared);
    assert_eq!(
        v.newest.text,
        "12 values, 3.4 to 9.1 s. Nothing is compared: the newest scan does not say which steward \
         made it."
    );
    assert_eq!(v.counted(), (12, 0));
    assert_eq!(value(&s, "count:tools").newest.label, Label::NotCompared);
}

#[test]
fn a_part_stopped_by_a_time_limit_is_a_gap_and_no_slow_part() {
    let mut s = fast_then_slow();
    for n in [4, 9] {
        s[n].took_ms = 16_000;
        s[n].parts
            .insert("wsl.distros".into(), Part::Not(Missing::TimedOut));
    }
    let whole = value(&s, "scan");
    assert_eq!(whole.counted(), (10, 10));
    assert_eq!(whole.points[4].value, Err(Gap::Not(Missing::TimedOut)));
    assert_eq!(whole.newest.sides.unwrap().1.high, 8900);
    let part = value(&s, "time:wsl.distros");
    assert_eq!(part.points.len(), 12, "a gap is a day of its own");
    assert_eq!(part.counted().0, 10);

    // In the newest scan: nothing is judged, and the last value is named with its day.
    s.push(scan_with(12, "wsl.distros", Part::Not(Missing::TimedOut)));
    assert_eq!(
        says(&s, "scan"),
        (
            Label::NoValue,
            "The newest scan has none: stopped by a time limit. The last one was 8.9 s on 2026-12-12.".into()
        )
    );
    let mut gone = fast_then_slow();
    gone.push(scan(12, 5000));
    gone[12].parts.remove("packages.npm");
    assert_eq!(
        says(&gone, "count:packages.npm").1,
        "The newest scan has none: not part of that scan. The last one was 4 on 2026-12-12."
    );
}

fn scan_with(n: i64, part: &str, p: Part) -> Sample {
    let mut s = scan(n, 4000);
    s.parts.insert(part.into(), p);
    s
}

#[test]
fn a_scan_that_lists_much_more_does_other_work() {
    let list = |n: usize| {
        move |s: &mut Sample| {
            s.parts
                .insert("packages.npm".into(), Part::Ran(300, Some(n)));
        }
    };
    let s = from(7, fast_then_slow(), list(40));
    let other = "packages.npm lists 40 items in the newest 5 values and 4 in the 7 before them (medians), so \
                 the scans did other work and their times are not compared.";
    assert_eq!(says(&s, "scan"), (Label::OtherWork, other.into()));
    // The parts slow each other down, and some have no count of their own.
    assert_eq!(value(&s, "time:tools").newest.label, Label::OtherWork);
    // A few more change nothing.
    let s = from(7, fast_then_slow(), list(13));
    assert_eq!(says(&s, "scan").0, Label::LikelyRegression);
    // A quarter more of many does not either.
    let s = from(7, from(0, fast_then_slow(), list(1000)), list(1250));
    assert_eq!(says(&s, "scan").0, Label::LikelyRegression);
    let s = from(7, from(0, fast_then_slow(), list(1000)), list(1251));
    assert_eq!(says(&s, "scan").0, Label::OtherWork);
}

#[test]
fn before_and_after_a_new_system_version() {
    let system = |v: &'static str| move |s: &mut Sample| s.system = Some(v.into());
    // Nothing changed: no pair.
    assert_eq!(value(&fast_then_slow(), "scan").system, None);

    // Six slow ones since, after nine: the newest five alone would not say when.
    let ms = [&FAST[..], &[3700, 3500], &SLOW[..], &[8700]].concat();
    let s = from(9, days(&ms), system("Windows 11 (build 2)"));
    let v = value(&s, "scan");
    let pair = v.system.unwrap();
    assert_eq!(pair.at_ms, START + 9 * DAY);
    assert_eq!(pair.judgement.label, Label::LikelyRegression);
    assert_eq!(
        pair.judgement.text,
        "The system version changed from Windows 11 (build 1) to Windows 11 (build 2), first seen on \
         2026-12-10. Median 8.7 s in the 6 values since then (8.3 to 9.1 s), 3.6 s in the 9 with the version \
         before (3.4 to 4.1 s)."
    );
    // Two changes: only the newest is judged, and its other side is the version directly before.
    let s = from(4, days(&ms), system("Windows 11 (build 2)"));
    let s = from(9, s, system("Windows 11 (build 3)"));
    let pair = value(&s, "scan").system.unwrap();
    assert_eq!(pair.from, "Windows 11 (build 2)");
    let (before, after) = pair.judgement.sides.unwrap();
    assert_eq!((before.values, after.values), (5, 6));

    // Four on one side are not enough, on either.
    for at in [4, 11] {
        let s = from(at, days(&ms), system("Windows 11 (build 2)"));
        let pair = value(&s, "scan").system.unwrap();
        assert_eq!(pair.judgement.label, Label::NotEnough, "{at}");
        assert_eq!(pair.judgement.sides, None);
    }
    let s = from(11, days(&ms), system("Windows 11 (build 2)"));
    assert_eq!(
        value(&s, "scan").system.unwrap().judgement.text,
        "The system version changed from Windows 11 (build 1) to Windows 11 (build 2), first seen on \
         2026-12-12. 4 values since then and 11 with the version before can be compared, and a comparison needs 5 on each \
         side."
    );

    // A steward version in between: what was before it is on no side.
    let s = from(9, days(&ms), system("Windows 11 (build 2)"));
    let s = from(6, s, |s| s.steward = Some("0.4.0".into()));
    let pair = value(&s, "scan").system.unwrap();
    assert_eq!(pair.judgement.label, Label::NotEnough);
    // Free space is changed by its user all the time: no pair for it.
    let s = from(9, disks(&[900; 15], 1000), system("Windows 11 (build 2)"));
    assert_eq!(value(&s, "free:C:").system, None);
}

/// One scan a day with this much free, in GiB.
fn disks(free: &[u64], total: u64) -> Vec<Sample> {
    let with = |(n, free): (i64, &u64)| Sample {
        disks: vec![Disk {
            mount: "C:\\".into(),
            total: total * GIB,
            free: free * GIB,
        }],
        ..scan(n, 3600)
    };
    std::iter::zip(0.., free).map(with).collect()
}

#[test]
fn what_is_said_of_free_space() {
    let cases: Vec<(&str, Vec<Sample>, Label, &str)> = vec![
        (
            "few",
            disks(&[900, 700], 1000),
            Label::NotEnough,
            "2 values, 700.0 to 900.0 GiB, the newest 700.0 GiB. A comparison needs 5 on each side.",
        ),
        (
            "few, and all the same",
            disks(&[888, 888, 888], 1000),
            Label::NotEnough,
            "3 values, all 888.0 GiB. A comparison needs 5 on each side.",
        ),
        (
            "it falls and is full in 60 days",
            disks(&[700, 690, 680, 670, 660, 650, 640, 630, 620, 610], 1000),
            Label::FillsUp,
            "Median 630.0 GiB in the newest 5 values (610.0 to 650.0 GiB), 680.0 GiB in the 5 before them (660.0 \
             to 700.0 GiB). Among the newest 5 it went down at every step. At the slowest of them, the 610.0 GiB free now would last about 61 days. steward cannot know whether it goes on.",
        ),
        (
            "it falls, and lasts longer than anybody can say",
            disks(&[905, 904, 903, 902, 901, 880, 879, 878, 877, 876], 1000),
            Label::LessFree,
            "Median 878.0 GiB in the newest 5 values (876.0 to 880.0 GiB), 903.0 GiB in the 5 before them (901.0 \
             to 905.0 GiB).",
        ),
        (
            "it falls by less than one percent of the disk",
            disks(&[905, 904, 903, 902, 901, 900, 899, 898, 897, 896], 1000),
            Label::NoLargeChange,
            "Median 898.0 GiB in the newest 5 values (896.0 to 900.0 GiB), 903.0 GiB in the 5 before them (901.0 \
             to 905.0 GiB).",
        ),
        (
            "little, but there is little left",
            disks(&[20, 19, 18, 17, 16, 15, 14, 13, 12, 11], 4000),
            Label::FillsUp,
            "Median 13.0 GiB in the newest 5 values (11.0 to 15.0 GiB), 18.0 GiB in the 5 before them (16.0 to \
             20.0 GiB). Among the newest 5 it went down at every step. At the slowest of them, the 11.0 GiB free now would last about 11 days. steward cannot know whether it goes on.",
        ),
        (
            "one step stood still",
            disks(&[90, 90, 90, 90, 90, 80, 78, 70, 70, 66], 1000),
            Label::LessFree,
            "Median 70.0 GiB in the newest 5 values (66.0 to 80.0 GiB), 90.0 GiB in the 5 before them (90.0 GiB).",
        ),
        (
            "some of it came back",
            disks(&[700, 700, 700, 700, 700, 650, 640, 690, 680, 670], 1000),
            Label::LessFree,
            "Median 670.0 GiB in the newest 5 values (640.0 to 690.0 GiB), 700.0 GiB in the 5 before them (700.0 GiB).",
        ),
        (
            "a large step among small ones, and the slowest counts",
            disks(&[900, 900, 900, 900, 900, 899, 600, 599, 598, 597], 1000),
            Label::LessFree,
            "Median 599.0 GiB in the newest 5 values (597.0 to 899.0 GiB), 900.0 GiB in the 5 before them (900.0 GiB).",
        ),
        (
            "nothing is left",
            disks(&[9, 8, 7, 6, 5, 4, 3, 2, 1, 0], 100),
            Label::FillsUp,
            "Median 2.0 GiB in the newest 5 values (0.0 to 4.0 GiB), 7.0 GiB in the 5 before them (5.0 to 9.0 \
             GiB). Among the newest 5 it went down at every step. At the slowest of them, the 0.0 GiB free now would last less than a day. steward cannot know whether it goes on.",
        ),
        (
            "it falls, but was as low before",
            disks(&[700, 690, 680, 670, 600, 650, 640, 630, 620, 610], 1000),
            Label::Unclear,
            "Median 630.0 GiB in the newest 5 values (610.0 to 650.0 GiB), 680.0 GiB in the 5 before them (600.0 \
             to 700.0 GiB). The two overlap, so steward does not call it a change.",
        ),
        (
            "what was before the five before them does not count",
            disks(
                &[
                    100, 990, 120, 700, 690, 680, 670, 660, 600, 590, 590, 590, 590,
                ],
                1000,
            ),
            Label::LessFree,
            "Median 590.0 GiB in the newest 5 values (590.0 to 600.0 GiB), 680.0 GiB in the 5 before them (660.0 \
             to 700.0 GiB).",
        ),
        (
            "one large step is no pace",
            disks(&[900, 900, 900, 900, 900, 899, 600, 600, 600, 600], 1000),
            Label::LessFree,
            "Median 600.0 GiB in the newest 5 values (600.0 to 899.0 GiB), 900.0 GiB in the 5 before them (900.0 \
             GiB).",
        ),
        (
            "two steps are none either",
            disks(&[900, 900, 900, 900, 900, 700, 699, 699, 500, 500], 1000),
            Label::LessFree,
            "Median 699.0 GiB in the newest 5 values (500.0 to 700.0 GiB), 900.0 GiB in the 5 before them (900.0 \
             GiB).",
        ),
        (
            "it grows again after a large step",
            disks(&[900, 900, 900, 900, 900, 899, 500, 550, 600, 650], 1000),
            Label::LessFree,
            "Median 600.0 GiB in the newest 5 values (500.0 to 899.0 GiB), 900.0 GiB in the 5 before them (900.0 \
             GiB).",
        ),
        (
            "it goes up and down",
            disks(&[700, 775, 735, 722, 717, 578, 577, 953, 577, 578], 1862),
            Label::Unclear,
            "Median 578.0 GiB in the newest 5 values (577.0 to 953.0 GiB), 722.0 GiB in the 5 before them (700.0 \
             to 775.0 GiB). The two overlap, so steward does not call it a change.",
        ),
        (
            "more of it",
            disks(&[500, 500, 500, 500, 500, 600, 600, 600, 600, 600], 1000),
            Label::MoreFree,
            "Median 600.0 GiB in the newest 5 values (600.0 GiB), 500.0 GiB in the 5 before them (500.0 GiB).",
        ),
    ];
    for (name, samples, label, sentence) in cases {
        assert_eq!(
            says(&samples, "free:c:"),
            (label, sentence.into()),
            "{name}"
        );
    }

    // Behind the same letter there is another disk.
    let mut other = disks(&[700, 690, 680, 670, 660, 650, 640, 630, 620, 610], 1000);
    other[5..].iter_mut().for_each(|s| s.disks[0].total += GIB);
    let v = value(&other, r"free:C:\");
    assert_eq!(v.newest.label, Label::NotEnough);
    assert_eq!(v.points[4].apart, Some(Apart::DiskSize));
    // In the distro there is another installation of it.
    let s = disks(&[700, 690, 680, 670, 660, 650, 640, 630, 620, 610], 1000);
    let s = from(5, s, |s| s.installation = Some("{2} 2".into()));
    assert_eq!(value(&s, "free:C:").counted(), (10, 5));
    // Free space does not depend on who measured it.
    let s = disks(&[700, 690, 680, 670, 660, 650, 640, 630, 620, 610], 1000);
    let s = from(5, s, |s| s.steward = Some("0.4.0".into()));
    assert_eq!(says(&s, "free:C:").0, Label::FillsUp);
    // A disk that is unplugged is not judged any more.
    let mut s = disks(&[700, 690, 680, 670, 660, 650, 640, 630, 620, 610], 1000);
    s.push(scan(10, 3600));
    assert_eq!(says(&s, "free:C:").0, Label::NoValue);
}

#[test]
fn a_disk_with_a_day_stored_out_of_order_has_no_wrong_pace() {
    let mut s = disks(&[700, 690, 680, 670, 660, 650, 640, 630, 620, 610], 1000);
    // Each of the newest was stored with an earlier day than the one before it.
    for (n, s) in s[5..].iter_mut().enumerate() {
        s.at_ms = START - (400 + n as i64) * DAY;
    }
    let v = value(&s, "free:C:");
    assert_eq!(
        (v.newest.label, v.newest.days_left),
        (Label::LessFree, None)
    );
}

#[test]
fn what_is_said_of_a_disk_file_and_of_counts() {
    let mut s = days(&[3600; 10]);
    for (n, s) in s.iter_mut().enumerate() {
        s.disk_file = Some(if n < 5 { 73 * GIB } else { 102 * GIB });
        s.installation = Some("{1} 2".into());
        s.parts
            .insert("tools".into(), Part::Ran(9, Some(19 + n % 4)));
    }
    assert_eq!(
        says(&s, "disk-file"),
        (
            Label::Larger,
            "Median 102.0 GiB in the newest 5 values (102.0 GiB), 73.0 GiB in the 5 before them (73.0 GiB)."
                .into()
        )
    );
    let mut back: Vec<Sample> = s.iter().rev().cloned().collect();
    back.iter_mut().enumerate().for_each(|(n, s)| {
        s.at_ms = START + n as i64 * DAY;
        s.disk_file = Some((100 - 2 * n as u64) * GIB);
    });
    assert_eq!(
        says(&back, "disk-file"),
        (
            Label::Smaller,
            "Median 86.0 GiB in the newest 5 values (82.0 to 90.0 GiB), 96.0 GiB in the 5 before them (92.0 to \
             100.0 GiB)."
                .into()
        ),
        "a file that shrinks does not run out"
    );
    assert_eq!(
        says(&s, "count:tools"),
        (
            Label::Changed,
            "20 on 2026-12-10, between 19 and 22 in 10 values since 2026-12-01.".into()
        )
    );
    assert_eq!(
        says(&s, "count:packages.npm"),
        (
            Label::Same,
            "4 on 2026-12-10, the same in 10 values since 2026-12-01.".into()
        )
    );
    // The distro was removed and installed again under its name.
    let s = from(5, s, |s| s.installation = Some("{2} 2".into()));
    for id in ["disk-file", "count:tools", "scan"] {
        assert_eq!(value(&s, id).counted(), (10, 5), "{id}");
    }
    let h = judged(&s);
    assert_eq!(h.events.len(), 1);
    assert_eq!(h.events[0].what, Changed::Installation);
}

#[test]
fn a_clock_that_was_wrong_hides_nothing() {
    for wrong in [START + 3000 * DAY, START - 3000 * DAY] {
        let mut s = fast_then_slow();
        s[3].at_ms = wrong;
        let v = value(&s, "scan");
        assert_eq!(v.newest.label, Label::LikelyRegression);
        assert_eq!(v.counted(), (12, 12));
        assert_eq!(judged(&s).last_ms, START + 11 * DAY, "the one stored last");
    }
}

/// The day's last scan counts, and what is thinned out later is only what did not count.
#[test]
fn leaving_out_all_but_the_last_of_each_day_changes_nothing() {
    let mut rng = Rng(7);
    for _ in 0..300 {
        let all = random_series(&mut rng);
        let kept: Vec<Sample> = one_a_day(&all).into_iter().cloned().collect();
        assert_eq!(judged(&all), judged(&kept));
    }
}

/// A small generator: the standard library has none.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

/// Scans with everything that can happen between them, and two levels of time far apart.
fn random_series(rng: &mut Rng) -> Vec<Sample> {
    let mut now = scan(0, 3600);
    let mut out = Vec::new();
    for _ in 0..rng.below(40) {
        now.at_ms += match rng.below(12) {
            0 => 60_000,
            1 => -(rng.below(5) as i64) * DAY,
            _ => DAY,
        };
        let changed = Some(format!("{}", rng.below(3)));
        match rng.below(150) {
            0 => now.steward = changed,
            1 => now.steward = None,
            2 => now.hardware = changed,
            3 => now.installation = changed,
            4 | 5 => now.system = changed,
            6 => {
                now.parts.insert(
                    "packages.npm".into(),
                    Part::Ran(9, Some(rng.below(60) as usize)),
                );
            }
            _ => {}
        }
        let slow = rng.below(2) == 1 && rng.below(4) != 0 || out.len() > 15;
        now.took_ms = if slow { 9000 } else { 3600 } + rng.below(900);
        let mut s = now.clone();
        s.parts
            .insert("tools".into(), Part::Ran(now.took_ms / 2, Some(20)));
        if rng.below(12) == 0 {
            s.parts
                .insert("wsl.distros".into(), Part::Not(Missing::TimedOut));
        }
        out.push(s);
    }
    out
}

/// Every way there: few days, many scans on one day, gaps, limits, another steward, hardware,
/// installation or parts, a wrong clock, and both pairs of sides. The five days are counted here again.
#[test]
fn never_a_regression_from_fewer_than_five_values_on_a_side() {
    let mut rng = Rng(42);
    let (mut regressions, mut pairs) = (0, 0);
    for _ in 0..20_000 {
        let all = random_series(&mut rng);
        for v in judged(&all).values {
            let system = v.system.as_ref();
            let both = [Some(&v.newest), system.map(|p| &p.judgement)];
            for (n, j) in both.into_iter().enumerate() {
                let Some(j) =
                    j.filter(|j| matches!(j.label, Label::LikelyRegression | Label::LikelyFaster))
                else {
                    continue;
                };
                *(if n == 0 { &mut regressions } else { &mut pairs }) += 1;
                let newest = all.last().unwrap();
                let mut days: Vec<(i64, bool)> = Vec::new();
                for s in all.iter().rev() {
                    let day = s.at_ms.div_euclid(DAY);
                    if days.iter().any(|(d, _)| *d == day) {
                        continue;
                    }
                    let same = s.steward.is_some()
                        && (&s.steward, &s.hardware, &s.installation)
                            == (&newest.steward, &newest.hardware, &newest.installation);
                    let limit = s.parts["wsl.distros"] == Part::Not(Missing::TimedOut);
                    let gap =
                        limit && matches!(v.id.to_string().as_str(), "scan" | "time:wsl.distros");
                    let after = system.is_none_or(|p| s.system.as_ref() == Some(&p.to));
                    days.push((
                        day,
                        same && !gap
                            && (n == 0 || after || s.system.as_ref() == system.map(|p| &p.from)),
                    ));
                }
                let counted = days.iter().filter(|(_, counts)| *counts).count();
                assert!(counted >= 2 * SIDE, "{} from {counted} days", v.id);
                let (before, after) = j.sides.unwrap();
                assert!(before.values >= SIDE && after.values >= SIDE, "{}", v.id);
                assert!(before.values + after.values <= counted, "{}", v.id);
            }
        }
    }
    assert!(regressions > 100 && pairs > 100, "{regressions} {pairs}");
}

#[test]
fn no_sentence_names_a_cause_and_the_events_say_what_changed() {
    let s = from(7, fast_then_slow(), |s| {
        s.steward = Some("0.4.0".into());
        s.system = Some("Windows 11 (build 2)".into());
    });
    let s = from(0, s, |s| {
        if s.at_ms < START + 2 * DAY {
            s.steward = None;
        }
    });
    let h = judged(&s);
    let texts: Vec<String> = h.events.iter().map(|e| e.text()).collect();
    assert_eq!(
        texts,
        [
            "The first scan that says which steward made it: 0.3.0.",
            "steward 0.4.0 instead of 0.3.0. It may look at other things, so times and counts are not compared \
             across this.",
            "Another system version: Windows 11 (build 2) instead of Windows 11 (build 1).",
        ]
    );
    assert_eq!(
        (h.days, h.first_ms, h.last_ms),
        (12, START, START + 11 * DAY)
    );
    let ids: Vec<String> = h.values.iter().map(|v| v.id.to_string()).collect();
    let first = [
        "scan",
        "time:tools",
        "time:packages.npm",
        "time:wsl.distros",
    ];
    assert_eq!(ids[..4], first, "the slowest part first");
}

#[test]
fn a_sample_keeps_what_a_comparison_needs() {
    let gib = |mount: &str, fs: &str, total: u64, free: u64, removable| DiskInfo {
        mount: mount.into(),
        fs: fs.into(),
        total_bytes: total * GIB,
        available_bytes: free * GIB,
        removable,
        used_bytes: None,
    };
    let mut environment = Environment::wsl("m1", "Ubuntu");
    let a = &mut environment.attributes;
    a.insert("lxss_guid".into(), "{1}".into());
    a.insert("wsl_version".into(), "2".into());
    let took = |mut c: Capability, ms| {
        c.duration_ms = ms;
        c
    };
    let available = CapabilityStatus::Available;
    let mut r = ScanReport {
        environment,
        started_at_ms: START,
        duration_ms: 5000,
        os: Some(OsInfo {
            name: "Ubuntu 26.04.1 LTS".into(),
            version: Some("26.04".into()),
            kernel: Some("Linux 6.18".into()),
            ..Default::default()
        }),
        resources: Resources {
            disks: vec![
                gib("/", "/dev/sdd", 1000, 900, false),
                gib("/same", "/dev/sdd", 1000, 900, false),
                gib("/snap/core", "squashfs", 2, 0, false),
                gib("/media/stick", "vfat", 60, 50, true),
            ],
            wsl_vhdx_bytes: Some(73 * GIB),
            ..Default::default()
        },
        capabilities: vec![
            took(Capability::new("os", available), 190),
            took(Capability::new("packages.dpkg", available).items(690), 96),
            took(
                Capability::new("packages.npm", CapabilityStatus::Failed)
                    .detail("npm: timed out after 15s"),
                15_003,
            ),
            took(
                Capability::new("packages.rpm", CapabilityStatus::Unavailable),
                0,
            ),
        ],
        components: Vec::new(),
        findings: Vec::new(),
        tool_search: None,
    };
    let hardware = Hardware {
        cpu_brand: Some("CPU".into()),
        physical_cores: Some(12),
        logical_cpus: Some(20),
        total_memory_bytes: Some(64 * GIB - 300_000_000),
    };
    let s = Sample::of(&r, Some("0.3.0"), Some(&hardware));
    // As it is stored: small, since it is kept for years.
    assert_eq!(
        serde_json::to_string(&s).unwrap(),
        r#"{"took_ms":5000,"steward":"0.3.0","system":"Ubuntu 26.04.1 LTS, Linux 6.18","hardware":"CPU, 20 threads, 64 GiB","installation":"{1} 2","parts":{"os":[190,null],"packages.dpkg":[96,690],"packages.npm":"timed_out","packages.rpm":"unavailable"},"disks":[{"mount":"/","total":1073741824000,"free":966367641600}],"disk_file":78383153152}"#
    );
    let back: Sample = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
    assert_eq!(
        Sample {
            at_ms: START,
            ..back
        },
        s
    );

    // One program of `tools` ran into its limit: the part is available all the same.
    r.capabilities = vec![took(
        Capability::new("tools", available).items(19).detail(
            "search order: PATH; not counted (probe failed): C:\\x.exe (timed out after 15s)",
        ),
        15_100,
    )];
    let s = Sample::of(&r, None, None);
    assert_eq!(s.parts["tools"], Part::Not(Missing::TimedOut));
    assert_eq!((s.steward, s.hardware), (None, None));
    // Windows' list did not name the registration: nobody can say which installation it is.
    r.environment.attributes.remove("lxss_guid");
    assert_eq!(Sample::of(&r, None, None).installation, None);
    // The list was read before steward started the distro.
    for (state, started) in [("Running", false), ("Stopped", true)] {
        let a = &mut r.environment.attributes;
        a.insert("state".into(), state.into());
        assert_eq!(Sample::of(&r, None, None).started, started, "{state}");
    }
    // `uname` gave no answer: that is no other system.
    r.os.as_mut().unwrap().kernel = None;
    assert_eq!(Sample::of(&r, None, None).system, None);
    r.os.as_mut().unwrap().family = "windows".into();
    assert!(Sample::of(&r, None, None).system.is_some());
    // The processors could not be read, or the processor has no name.
    let named = |cpu_brand, logical_cpus| Hardware {
        cpu_brand,
        logical_cpus,
        ..hardware.clone()
    };
    let of = |h: Hardware| Sample::of(&r, None, Some(&h)).hardware;
    assert_eq!(of(named(None, None)), None);
    assert_eq!(
        of(named(None, Some(4))).as_deref(),
        Some("?, 4 threads, 64 GiB")
    );
    // Two new disks of one size.
    r.resources.disks = vec![
        gib("D:\\", "NTFS", 1000, 900, false),
        gib("E:\\", "NTFS", 1000, 900, false),
    ];
    assert_eq!(Sample::of(&r, None, None).disks.len(), 2);
    // One volume that is also mounted into a folder.
    r.resources.disks[1].mount = "C:\\mnt\\data".into();
    assert_eq!(Sample::of(&r, None, None).disks.len(), 1);
    r.resources.disks.reverse();
    assert_eq!(Sample::of(&r, None, None).disks[0].mount, "D:\\");
    assert_eq!(Sample::of(&r, None, None).disks.len(), 1);
}

/// Whether a manager was not there, failed or ran into its limit: the scans did other work then, and it is never
/// said to have listed nothing.
#[test]
fn scans_without_a_part_are_not_compared_with_scans_that_had_it() {
    let npm = |part: Part| {
        move |s: &mut Sample| {
            s.parts.insert("packages.npm".into(), part.clone());
        }
    };
    for why in [Missing::Failed, Missing::Unavailable, Missing::TimedOut] {
        for s in [
            from(7, fast_then_slow(), npm(Part::Not(why))),
            from(
                7,
                from(0, fast_then_slow(), npm(Part::Not(why))),
                npm(Part::Ran(300, Some(4))),
            ),
        ] {
            let v = value(&s, "time:tools");
            assert_eq!(
                (v.newest.label, v.counted()),
                (Label::NotEnough, (12, 5)),
                "{why:?}"
            );
            assert_eq!(v.points[0].apart, Some(Apart::Parts));
        }
    }
}

#[test]
fn a_scan_that_started_the_distro_is_compared_only_with_others_that_did() {
    let s = from(7, fast_then_slow(), |s| s.started = true);
    let v = value(&s, "scan");
    assert_eq!(v.counted(), (12, 5));
    assert_eq!(v.points[0].apart, Some(Apart::Started));
    let s = from(0, s, |s| s.started = true);
    assert_eq!(says(&s, "scan").0, Label::LikelyRegression);
}

#[test]
fn what_is_unknown_is_equal_to_nothing_and_called_by_its_name() {
    type Forget = fn(&mut Sample);
    let unknown: [(&str, Forget, &str); 3] = [
        (
            "time:tools",
            |s| s.hardware = None,
            "does not say on which hardware it ran",
        ),
        (
            "disk-file",
            |s| s.installation = None,
            "does not say which registration of the distro it saw",
        ),
        (
            "count:tools",
            |s| s.steward = None,
            "does not say which steward made it",
        ),
    ];
    for (id, forget, words) in unknown {
        let s = from(0, fast_then_slow(), |s| s.disk_file = Some(GIB));
        // Neither all of them nor the older ones alone are compared.
        let v = value(&from(0, s.clone(), forget), id);
        assert_eq!((v.newest.label, v.counted().1), (Label::NotCompared, 0));
        assert!(v.newest.text.contains(words), "{}", v.newest.text);
        let mut older = s;
        older[..7].iter_mut().for_each(forget);
        assert_eq!(value(&older, id).counted(), (12, 5), "{id}");
    }
}

#[test]
fn the_day_a_system_version_was_first_seen_is_not_the_first_day_that_can_be_compared() {
    let ms = [&FAST[..], &SLOW[..], &[8700]].concat();
    let system = |s: &mut Sample| s.system = Some("Windows 11 (build 2)".into());
    let mut s = from(7, days(&ms), system);
    s[7].parts
        .insert("wsl.distros".into(), Part::Not(Missing::TimedOut));
    let pair = value(&s, "scan").system.unwrap();
    assert_eq!(pair.at_ms, START + 7 * DAY);
    assert_eq!(pair.at_ms, judged(&s).events[0].at_ms);
    assert_eq!(pair.judgement.sides.unwrap().1.values, 5);
    // Only a scan of another steward saw the version directly before: nothing stands on that side.
    s[6].steward = Some("0.2.0".into());
    s[6].system = Some("Windows 11 (build 1.5)".into());
    assert_eq!(value(&s, "scan").system, None);
}

#[test]
fn sides_that_overlap_by_values_far_off_are_said_to() {
    let system = |s: &mut Sample| s.system = Some("Windows 11 (build 2)".into());
    let ms = [
        3500, 3500, 3500, 3600, 3700, 5000, 4000, 8400, 8500, 8600, 8700, 8800,
    ];
    let pair = value(&from(6, days(&ms), system), "scan").system.unwrap();
    assert_eq!(pair.judgement.label, Label::LikelyRegression);
    assert!(
        pair.judgement
            .text
            .ends_with("(3.5 to 5.0 s). They overlap by at most one in five values of a side."),
        "{}",
        pair.judgement.text
    );
}

/// The numbers come from a file, so any can be there.
#[test]
fn numbers_near_the_end_of_64_bits_are_read_right() {
    let huge = u64::MAX - 10_000;
    let s = days(&[
        huge,
        huge,
        huge,
        huge,
        huge,
        huge + 5000,
        huge + 5000,
        huge + 5000,
        huge + 5000,
        huge + 5000,
    ]);
    assert_eq!(says(&s, "scan").0, Label::NoLargeChange);
    let mut s = fast_then_slow();
    for (n, s) in s.iter_mut().enumerate() {
        let n = n as u64;
        s.parts.insert(
            "packages.npm".into(),
            Part::Ran(u64::MAX, Some(usize::MAX - n as usize)),
        );
        s.disks = vec![Disk {
            mount: "/".into(),
            total: u64::MAX,
            free: u64::MAX - n * (u64::MAX / 12),
        }];
        s.disk_file = Some(u64::MAX - n);
    }
    // Every one of them is judged: the time beside the huge lists, the disk with its pace, the file.
    assert_eq!(says(&s, "time:tools").0, Label::LikelyRegression);
    assert_eq!(value(&s, "free:/").newest.days_left, Some(1));
    assert_eq!(says(&s, "free:/").0, Label::FillsUp);
    assert_eq!(says(&s, "disk-file").0, Label::NoLargeChange);
    s[3].at_ms = i64::MAX;
    s[10].at_ms = i64::MIN;
    judged(&s);
}

#[test]
fn the_scan_stored_last_counts_for_its_day_and_not_the_one_with_the_latest_time() {
    let mut s = days(&[3600, 9000]);
    s[0].at_ms += 1000;
    s[1].at_ms = START;
    assert_eq!(value(&s, "scan").latest(), Some(9000));
}

#[test]
fn the_overview_names_a_regression_and_a_disk_that_fills_up_and_nothing_else() {
    use Label::*;
    let all = [
        NoValue,
        NotCompared,
        OneMeasurement,
        NotEnough,
        OtherWork,
        NoLargeChange,
        Unclear,
        LikelyRegression,
        LikelyFaster,
        FillsUp,
        LessFree,
        MoreFree,
        Larger,
        Smaller,
        Same,
        Changed,
    ];
    let of = |f: fn(Label) -> bool| all.into_iter().filter(|l| f(*l)).collect::<Vec<_>>();
    assert_eq!(of(Label::stands_out), [LikelyRegression, FillsUp]);
    assert_eq!(
        of(Label::is_change),
        [
            Unclear,
            LikelyRegression,
            LikelyFaster,
            FillsUp,
            LessFree,
            MoreFree,
            Larger,
            Smaller
        ]
    );
}

#[test]
fn older_scans_are_not_blamed_for_what_the_newest_does_not_say() {
    let mut s = fast_then_slow();
    s[11].installation = None;
    let v = value(&s, "scan");
    assert_eq!(
        v.newest.text,
        "12 values, 3.4 to 9.1 s. Nothing is compared: the newest scan does not say which registration of the \
         distro it saw."
    );
    assert_eq!(
        v.points[0].apart.unwrap().text(),
        "one of the two scans does not say which registration of the distro it saw"
    );
    // Nothing on either side can be compared, so nothing is said of a new system version.
    let s = from(7, s, |s| s.system = Some("Windows 11 (build 2)".into()));
    assert_eq!(value(&s, "scan").system, None);
    assert_eq!(judged(&s).events.len(), 1);
}

/// JSON has the projection only where the sentence has it.
#[test]
fn a_disk_that_lasts_for_long_has_no_projection() {
    let s = disks(&[905, 904, 903, 902, 901, 880, 879, 878, 877, 876], 1000);
    assert_eq!(value(&s, "free:C:").newest.days_left, None);
    let s = disks(&[700, 690, 680, 670, 660, 650, 640, 630, 620, 610], 1000);
    assert_eq!(value(&s, "free:C:").newest.days_left, Some(61));
    // Ninety days and not one more.
    let s = disks(&[99, 98, 97, 96, 95, 94, 93, 92, 91, 90], 1000);
    assert_eq!(says(&s, "free:C:").0, Label::FillsUp);
    let s = disks(&[100, 99, 98, 97, 96, 95, 94, 93, 92, 91], 1000);
    assert_eq!(says(&s, "free:C:").0, Label::NoLargeChange);
}

/// A clock that was set back onto a day that has a scan already: that day has a new last scan.
#[test]
fn a_scan_with_the_date_of_an_earlier_day_takes_its_place() {
    let mut s = fast_then_slow();
    s.push(Sample {
        at_ms: START + 2 * DAY,
        ..scan(0, 8700)
    });
    let v = value(&s, "scan");
    assert_eq!(v.counted(), (12, 12));
    assert_eq!(
        (v.latest(), judged(&s).last_ms),
        (Some(8700), START + 2 * DAY)
    );
}

/// One bad day leaves the values of the others out. They were measured all the same, and that is said.
#[test]
fn a_day_that_compares_with_no_other_does_not_hide_that_there_are_others() {
    // The first day of a new steward. Counts are told and have no sides.
    let s = from(11, fast_then_slow(), |s| s.steward = Some("0.4.0".into()));
    assert_eq!(
        says(&s, "count:tools").1,
        "20 on 2026-12-12, the only one of 12 values that can be compared."
    );
    let mut s = fast_then_slow();
    s.push(scan_with(12, "packages.npm", Part::Not(Missing::Failed)));
    assert_eq!(
        says(&s, "scan"),
        (
            Label::NotEnough,
            "4.0 s on 2026-12-13, the only one of 13 values that can be compared. A comparison needs 5 on each \
             side."
                .into()
        )
    );
}
