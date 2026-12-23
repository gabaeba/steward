//! Compares two texts line by line (ADR-035). Pure, with bounds on time and memory: two large files with
//! little in common count as replaced instead of being compared to the end.

use std::collections::HashMap;

use serde::Serialize;

use crate::config::{Filtered, has_gap};

/// Lines around a change that are shown with it.
const CONTEXT: usize = 3;
/// Removed and added lines together, after which the rest counts as replaced.
const MAX_CHANGES: usize = 1_500;
/// Comparisons of two lines, after which it does too.
const MAX_STEPS: usize = 100_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Same,
    Removed,
    Added,
}

/// Changes that stand together, with the lines around them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    /// The number of its first line in the old text and in the new one, from 1.
    pub old_line: usize,
    pub new_line: usize,
    /// Lines of [`Filtered`].
    pub lines: Vec<(Kind, String)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Diff {
    pub hunks: Vec<Hunk>,
    /// The numbers in the new text of the lines that both have and where something is left out: nobody can
    /// tell whether that changed.
    pub not_known: Vec<usize>,
}

pub fn diff(old: &Filtered, new: &Filtered) -> Diff {
    let (old, new) = (old.lines(), new.lines());
    let mut ids = HashMap::new();
    let mut number = |line: &'_ String| -> usize {
        let next = ids.len();
        *ids.entry(line.clone()).or_insert(next)
    };
    let a: Vec<usize> = old.iter().map(&mut number).collect();
    let b: Vec<usize> = new.iter().map(&mut number).collect();
    let kinds = compare(&a, &b);

    let mut out = Diff::default();
    // The places of the next lines, and since when nothing changed.
    let (mut x, mut y, mut same) = (0, 0, CONTEXT + 1);
    for (n, kind) in kinds.iter().enumerate() {
        if *kind == Kind::Same {
            same += 1;
        } else {
            // Close enough to go on with the last one, or a new one with the lines before it.
            let before = same.min(CONTEXT).min(n);
            let joined = same <= 2 * CONTEXT && !out.hunks.is_empty();
            if !joined {
                out.hunks.push(Hunk {
                    old_line: x + 1 - before.min(x),
                    new_line: y + 1 - before.min(y),
                    lines: Vec::new(),
                });
            }
            let missing = if joined {
                same.saturating_sub(CONTEXT)
            } else {
                before
            };
            if let Some(h) = out.hunks.last_mut() {
                let lines = &old[x - missing..x];
                h.lines
                    .extend(lines.iter().map(|l| (Kind::Same, l.clone())));
            }
            same = 0;
        }
        let line = if *kind == Kind::Added {
            &new[y]
        } else {
            &old[x]
        };
        if *kind == Kind::Same && has_gap(line) {
            out.not_known.push(y + 1);
        }
        if let Some(h) = out.hunks.last_mut().filter(|_| same <= CONTEXT) {
            h.lines.push((*kind, line.clone()));
        }
        x += usize::from(*kind != Kind::Added);
        y += usize::from(*kind != Kind::Removed);
    }
    out
}

/// What happens to each line, in order.
fn compare(a: &[usize], b: &[usize]) -> Vec<Kind> {
    let start = std::iter::zip(a, b).take_while(|(a, b)| a == b).count();
    let (a, b) = (&a[start..], &b[start..]);
    let both = std::iter::zip(a.iter().rev(), b.iter().rev());
    let end = both.take_while(|(a, b)| a == b).count();
    let (a, b) = (&a[..a.len() - end], &b[..b.len() - end]);
    let middle = shortest(a, b).unwrap_or_else(|| {
        let mut all = vec![Kind::Removed; a.len()];
        all.resize(a.len() + b.len(), Kind::Added);
        all
    });
    let mut out = vec![Kind::Same; start];
    out.extend(middle);
    out.resize(out.len() + end, Kind::Same);
    // Of lines that change together, the old ones come first.
    for run in out.chunk_by_mut(|a, b| (*a == Kind::Same) == (*b == Kind::Same)) {
        run.sort_by_key(|k| *k == Kind::Added);
    }
    out
}

/// The fewest changes that make `b` of `a` (Myers, "An O(ND) Difference Algorithm"). `None` over a bound.
fn shortest(a: &[usize], b: &[usize]) -> Option<Vec<Kind>> {
    // For each number of changes, how far into `a` one gets on each diagonal: -d, -d + 2, ..., d.
    let mut reached: Vec<Vec<usize>> = Vec::new();
    let mut steps = 0;
    for d in 0..=(a.len() + b.len()).min(MAX_CHANGES) {
        let mut row = Vec::with_capacity(d + 1);
        for i in 0..=d {
            let mut x = match reached.last() {
                None => 0,
                Some(last) => start_of(last, i),
            };
            // On the diagonal `k = 2i - d`, where y = x - k.
            let mut y = x + d - 2 * i;
            while x < a.len() && y < b.len() && a[x] == b[y] {
                x += 1;
                y += 1;
                steps += 1;
            }
            row.push(x);
            if x >= a.len() && y >= b.len() {
                reached.push(row);
                return Some(walk_back(&reached, a.len(), b.len()));
            }
        }
        steps += d;
        if steps > MAX_STEPS {
            return None;
        }
        reached.push(row);
    }
    None
}

/// Where the `i`th diagonal begins: one step from the better of its neighbors with one change less.
fn start_of(last: &[usize], i: usize) -> usize {
    let down = last.get(i).copied();
    let right = i.checked_sub(1).map(|i| last[i] + 1);
    match (down, right) {
        (Some(down), Some(right)) => down.max(right),
        (down, right) => down.or(right).unwrap_or(0),
    }
}

fn walk_back(reached: &[Vec<usize>], mut x: usize, mut y: usize) -> Vec<Kind> {
    let mut out = Vec::new();
    for d in (1..reached.len()).rev() {
        // k = x - y = 2i - d
        let i = (x + d - y) / 2;
        let last = &reached[d - 1];
        let from = start_of(last, i);
        while x > from {
            out.push(Kind::Same);
            x -= 1;
            y -= 1;
        }
        let right = i.checked_sub(1).is_some_and(|i| last[i] + 1 == from);
        if right {
            out.push(Kind::Removed);
            x -= 1;
        } else {
            out.push(Kind::Added);
            y -= 1;
        }
    }
    out.resize(out.len() + x, Kind::Same);
    out.reverse();
    out
}
