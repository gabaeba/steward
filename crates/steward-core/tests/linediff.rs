//! The diff of two snapshots (ADR-035), through its public interface.

#![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

use std::time::{Duration, Instant};

use steward_core::config::{Filtered, read};
use steward_core::linediff::{Diff, Kind, diff};

fn kept(text: &str) -> Filtered {
    read("/x.conf", text.as_bytes()).unwrap().1
}

fn between(old: &str, new: &str) -> Diff {
    diff(&kept(old), &kept(new))
}

/// The hunks as `diff -u` writes them.
fn text(d: &Diff) -> String {
    let mut out = String::new();
    for h in &d.hunks {
        out += &format!("@{},{}\n", h.old_line, h.new_line);
        for (kind, line) in &h.lines {
            let sign = match kind {
                Kind::Same => ' ',
                Kind::Removed => '-',
                Kind::Added => '+',
            };
            out += &format!("{sign}{line}\n");
        }
    }
    out
}

fn lines(range: std::ops::RangeInclusive<usize>) -> String {
    range.map(|n| format!("{n}\n")).collect()
}

#[test]
fn a_change_is_shown_with_three_lines_around_it() {
    let old = lines(1..=20);
    assert_eq!(between(&old, &old), Diff::default());
    let d = between(&old, &old.replace("\n10\n", "\nten\nand more\n"));
    assert_eq!(
        text(&d),
        "@7,7\n 7\n 8\n 9\n-10\n+ten\n+and more\n 11\n 12\n 13\n"
    );
    let d = between(
        &old,
        &old.replace("1\n2\n", "2\n")
            .replace("19\n20\n", "19\n20\n21\n"),
    );
    assert_eq!(
        text(&d),
        "@1,1\n-1\n 2\n 3\n 4\n@18,17\n 18\n 19\n 20\n+21\n"
    );
    // Changes close to each other stand together, and each line once.
    let d = between(
        &old,
        &old.replace("\n5\n", "\nfive\n")
            .replace("\n12\n", "\ntwelve\n"),
    );
    let want =
        "@2,2\n 2\n 3\n 4\n-5\n+five\n 6\n 7\n 8\n 9\n 10\n 11\n-12\n+twelve\n 13\n 14\n 15\n";
    assert_eq!(text(&d), want);
    let d = between(
        &old,
        &old.replace("\n5\n", "\nfive\n")
            .replace("\n13\n", "\nthirteen\n"),
    );
    assert_eq!(d.hunks.len(), 2);
    assert_eq!(text(&between("", "a\n")), "@1,1\n+a\n");
    assert_eq!(text(&between("a\n", "")), "@1,1\n-a\n");
}

#[test]
fn what_is_left_out_on_both_sides_is_not_called_unchanged() {
    let around = "a\nb\nc\nd\n";
    let old = format!("token = one\n{around}password = x\n");
    let d = between(&old, &format!("new\ntoken = two\n{around}secret = x\n"));
    assert_eq!(d.not_known, [2], "the numbers are those of the new text");
}

/// The old lines of the hunks are in the old text at their places, the new ones in the new text, and what is in
/// no hunk is the same.
fn assert_true(old: &Filtered, new: &Filtered, d: &Diff) -> usize {
    let (mut x, mut y, mut changes) = (0, 0, 0);
    for h in &d.hunks {
        let gap = h.old_line - 1 - x;
        assert_eq!(gap, h.new_line - 1 - y);
        assert_eq!(old.lines()[x..x + gap], new.lines()[y..y + gap]);
        (x, y) = (x + gap, y + gap);
        for (kind, line) in &h.lines {
            if *kind != Kind::Added {
                assert_eq!(&old.lines()[x], line);
                x += 1;
            }
            if *kind != Kind::Removed {
                assert_eq!(&new.lines()[y], line);
                y += 1;
            }
            changes += usize::from(*kind != Kind::Same);
        }
    }
    assert_eq!(old.lines()[x..], new.lines()[y..]);
    changes
}

/// Against a plain table of the longest common subsequence.
#[test]
fn it_is_true_and_the_shortest_on_random_texts() {
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut random = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    for _ in 0..3_000 {
        let mut make = || -> Filtered {
            let n = random(14);
            kept(
                &(0..n)
                    .map(|_| format!("{}\n", random(4)))
                    .collect::<String>(),
            )
        };
        let (old, new) = (make(), make());
        let (a, b) = (old.lines(), new.lines());
        let mut common = vec![vec![0; b.len() + 1]; a.len() + 1];
        for i in 0..a.len() {
            for j in 0..b.len() {
                common[i + 1][j + 1] = if a[i] == b[j] {
                    common[i][j] + 1
                } else {
                    common[i][j + 1].max(common[i + 1][j])
                };
            }
        }
        let fewest = a.len() + b.len() - 2 * common[a.len()][b.len()];
        assert_eq!(
            assert_true(&old, &new, &diff(&old, &new)),
            fewest,
            "{old:?} {new:?}"
        );
    }
}

/// Every line changed, and equal short lines with scattered changes: over the bound the middle is replaced as a
/// whole, and that is true too.
#[test]
fn large_files_end_in_time() {
    let every = |c: char| format!("{c} b\n").repeat(20_000);
    let scattered = |n: usize| -> String {
        let line = |i: usize| if i.is_multiple_of(n) { "x\n" } else { "}\n" };
        (0..40_000).map(line).collect()
    };
    for (old, new) in [
        (every('a'), every('c')),
        (scattered(97), scattered(101)),
        (scattered(2), scattered(3)),
        (scattered(40_001), every('a')),
    ] {
        let (old, new) = (kept(&old), kept(&new));
        let started = Instant::now();
        let d = diff(&old, &new);
        let took = started.elapsed();
        assert_true(&old, &new, &d);
        assert!(took < Duration::from_secs(10), "{took:?}");
    }
}
