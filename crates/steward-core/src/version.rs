//! Version comparison, one pure function per version scheme (ADR-020).
//!
//! [`compare`] returns `None` when a version does not parse under the scheme: such a pair is
//! incomparable and must never produce an update. Digit runs are compared by length after
//! stripping leading zeros, so arbitrarily long numbers (date stamps) never overflow.

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scheme {
    /// Semantic Versioning 2.0.0 (npm, Cargo).
    Semver,
    /// PEP 440 (pip, pipx, uv).
    Pep440,
    /// dpkg (Debian, Ubuntu): epoch, upstream version, revision, `~`.
    Debian,
    /// `rpmvercmp` on `[epoch:]version[-release]`, with `~` and `^`.
    Rpm,
    /// Go modules: SemVer with a `v` prefix, `vX` and `vX.Y` shorthands, pseudo-versions.
    Go,
    /// Numeric parts separated by dots (Windows and app versions); missing parts are 0.
    Dotted,
    /// Git tags of GitHub Actions: as Go, and the `v` can be missing. Whether a tag is a version at all says
    /// [`is_release_tag`]: `v4` is a name that moves.
    Tag,
}

impl Scheme {
    pub const ALL: [Self; 7] = [
        Self::Semver,
        Self::Pep440,
        Self::Debian,
        Self::Rpm,
        Self::Go,
        Self::Dotted,
        Self::Tag,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Semver => "semver",
            Self::Pep440 => "pep440",
            Self::Debian => "debian",
            Self::Rpm => "rpm",
            Self::Go => "go",
            Self::Dotted => "dotted",
            Self::Tag => "tag",
        }
    }

    /// `None` for names this steward does not know (for example a newer steward's scheme).
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|x| x.as_str() == s)
    }
}

/// Orders `a` against `b` under `scheme`; `None` when either does not parse.
pub fn compare(scheme: Scheme, a: &str, b: &str) -> Option<Ordering> {
    match scheme {
        Scheme::Semver => Some(cmp_semver(&parse_semver(a)?, &parse_semver(b)?)),
        Scheme::Go => Some(cmp_semver(&parse_go(a)?, &parse_go(b)?)),
        Scheme::Tag => Some(cmp_semver(&parse_tag(a)?, &parse_tag(b)?)),
        Scheme::Pep440 => Some(parse_pep440(a)?.cmp(&parse_pep440(b)?)),
        Scheme::Debian => {
            let (a, b) = (parse_debian(a)?, parse_debian(b)?);
            Some(
                cmp_digits(a.0, b.0)
                    .then_with(|| verrevcmp(a.1, b.1))
                    .then_with(|| verrevcmp(a.2, b.2)),
            )
        }
        Scheme::Rpm => {
            let (a, b) = (parse_evr(a)?, parse_evr(b)?);
            let release = match (a.2, b.2) {
                (Some(x), Some(y)) => rpmvercmp(x, y),
                // rpm's dependency matching lets a missing release match any release; that
                // is not a total order, so here a missing release sorts first.
                (x, y) => x.is_some().cmp(&y.is_some()),
            };
            Some(
                cmp_digits(a.0, b.0)
                    .then_with(|| rpmvercmp(a.1, b.1))
                    .then(release),
            )
        }
        Scheme::Dotted => {
            let (a, b) = (parse_dotted(a)?, parse_dotted(b)?);
            let n = a.len().max(b.len());
            Some(
                (0..n)
                    .map(|i| cmp_digits(a.get(i).unwrap_or(&"0"), b.get(i).unwrap_or(&"0")))
                    .find(|o| o.is_ne())
                    .unwrap_or(Ordering::Equal),
            )
        }
    }
}

/// Whether `v` is a pre-release or development version; `None` when it does not parse or the
/// scheme has no such notion. Dotted numbers have no way to write one, so none of them is.
pub fn is_prerelease(scheme: Scheme, v: &str) -> Option<bool> {
    match scheme {
        Scheme::Semver => Some(!parse_semver(v)?.pre.is_empty()),
        Scheme::Go => Some(!parse_go(v)?.pre.is_empty()),
        Scheme::Tag => Some(!parse_tag(v)?.pre.is_empty()),
        Scheme::Pep440 => {
            let v = parse_pep440(v)?;
            Some(v.pre != Pre::Final || v.dev != Dev::None)
        }
        Scheme::Dotted => parse_dotted(v).map(|_| false),
        Scheme::Debian | Scheme::Rpm => None,
    }
}

/// Whether `to` is a new major version after `from`: the first number of `from` that is not
/// zero, or one before it, changed (Cargo's caret rule, so 0.22 to 0.37 counts). `None` where a
/// scheme's numbers do not say, or one does not parse.
pub fn is_major(scheme: Scheme, from: &str, to: &str) -> Option<bool> {
    let differ = |a: &[&str], b: &[&str]| {
        let at = |v: &[&str], i: usize| {
            v.get(i)
                .map_or("", |n| n.trim_start_matches('0'))
                .to_string()
        };
        let first = (0..a.len()).find(|i| !at(a, *i).is_empty());
        // Nothing but zeros promises nothing, so any other version counts.
        first.is_none_or(|first| (0..=first).any(|i| at(a, i) != at(b, i)))
    };
    match scheme {
        Scheme::Semver => Some(differ(&parse_semver(from)?.core, &parse_semver(to)?.core)),
        Scheme::Go => Some(differ(&parse_go(from)?.core, &parse_go(to)?.core)),
        Scheme::Tag => Some(differ(&parse_tag(from)?.core, &parse_tag(to)?.core)),
        Scheme::Pep440 => {
            let (a, b) = (parse_pep440(from)?, parse_pep440(to)?);
            let numbers = |v: &Pep440| v.release.iter().map(|n| n.0.clone()).collect::<Vec<_>>();
            let (x, y) = (numbers(&a), numbers(&b));
            let (x, y): (Vec<&str>, Vec<&str>) = (
                x.iter().map(|n| n.as_str()).collect(),
                y.iter().map(|n| n.as_str()).collect(),
            );
            Some(a.epoch != b.epoch || differ(&x, &y))
        }
        Scheme::Debian | Scheme::Rpm | Scheme::Dotted => None,
    }
}

/// Compares two ASCII digit strings as unbounded integers.
fn cmp_digits(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.trim_start_matches('0'), b.trim_start_matches('0'));
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

// ---------------------------------------------------------------- SemVer and Go

struct Semver<'a> {
    core: [&'a str; 3],
    pre: Vec<&'a str>,
}

/// A numeric identifier: digits without leading zeros (`0` itself is fine).
fn semver_number(s: &str) -> bool {
    all_digits(s) && (s == "0" || !s.starts_with('0'))
}

fn identifier(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn parse_semver(s: &str) -> Option<Semver<'_>> {
    let s = match s.split_once('+') {
        Some((v, build)) => build.split('.').all(identifier).then_some(v)?,
        None => s,
    };
    let (core, pre) = match s.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (s, None),
    };
    let mut parts = core.split('.');
    let core = [parts.next()?, parts.next()?, parts.next()?];
    if parts.next().is_some() || !core.iter().all(|p| semver_number(p)) {
        return None;
    }
    let pre: Vec<&str> = match pre {
        Some(p) => p.split('.').collect(),
        None => Vec::new(),
    };
    let valid = |id: &&str| identifier(id) && (!all_digits(id) || semver_number(id));
    pre.iter().all(valid).then_some(Semver { core, pre })
}

fn cmp_semver(a: &Semver, b: &Semver) -> Ordering {
    let core = (0..3)
        .map(|i| cmp_digits(a.core[i], b.core[i]))
        .find(|o| o.is_ne())
        .unwrap_or(Ordering::Equal);
    core.then_with(|| match (a.pre.is_empty(), b.pre.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => {
            for (x, y) in a.pre.iter().zip(&b.pre) {
                let o = match (all_digits(x), all_digits(y)) {
                    (true, true) => cmp_digits(x, y),
                    (true, false) => Ordering::Less,
                    (false, true) => Ordering::Greater,
                    (false, false) => x.cmp(y),
                };
                if o.is_ne() {
                    return o;
                }
            }
            a.pre.len().cmp(&b.pre.len())
        }
    })
}

/// Go module versions (`golang.org/x/mod/semver`): a required `v`, and `vX` or `vX.Y`
/// shorthands for `vX.0.0` and `vX.Y.0` when there is no pre-release or build suffix.
fn parse_go(s: &str) -> Option<Semver<'_>> {
    parse_short(s.strip_prefix('v')?)
}

fn parse_tag(s: &str) -> Option<Semver<'_>> {
    parse_short(s.strip_prefix('v').unwrap_or(s))
}

/// Whether a tag names one version, with all three numbers. `v4` and `v4.1` move from one to the next.
pub fn is_release_tag(tag: &str) -> bool {
    parse_semver(tag.strip_prefix('v').unwrap_or(tag)).is_some()
}

fn parse_short(rest: &str) -> Option<Semver<'_>> {
    parse_semver(rest).or_else(|| {
        let parts: Vec<&str> = rest.split('.').collect();
        let short = parts.len() < 3 && parts.iter().all(|p| semver_number(p));
        short.then(|| Semver {
            core: [parts[0], parts.get(1).copied().unwrap_or("0"), "0"],
            pre: Vec::new(),
        })
    })
}

// ---------------------------------------------------------------- PEP 440

/// An unbounded non-negative integer kept as digits without leading zeros.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Num(String);

impl Num {
    pub(crate) fn new(digits: &str) -> Self {
        Self(digits.trim_start_matches('0').to_string())
    }

    pub(crate) fn is_zero(&self) -> bool {
        self.0.is_empty()
    }

    /// The number after it. `None` for one no version has.
    pub(crate) fn next(&self) -> Option<Self> {
        let n: u64 = if self.is_zero() {
            0
        } else {
            self.0.parse().ok()?
        };
        Some(Self(n.checked_add(1)?.to_string()))
    }
}

impl Ord for Num {
    fn cmp(&self, other: &Self) -> Ordering {
        cmp_digits(&self.0, &other.0)
    }
}

impl PartialOrd for Num {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Variant order is the sort order (packaging's `_cmpkey`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Pre {
    /// A dev release of a final version (`1.0.dev1`) sorts before its pre-releases.
    DevOfFinal,
    /// `a` = 0, `b` = 1, `rc` = 2.
    Labelled(u8, Num),
    Final,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Dev {
    Number(Num),
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum LocalPart {
    Text(String),
    Number(Num),
}

/// Field order is the comparison order.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Pep440 {
    pub epoch: Num,
    /// Trailing zeros removed, so `1.0` equals `1`.
    pub release: Vec<Num>,
    pub pre: Pre,
    pub post: Option<Num>,
    pub dev: Dev,
    pub local: Option<Vec<LocalPart>>,
}

impl Pep440 {
    /// The final release with these numbers.
    pub fn of(epoch: Num, release: &[Num]) -> Self {
        let end = release.iter().rposition(|n| !n.is_zero());
        Self {
            epoch,
            release: release[..end.map_or(0, |i| i + 1)].to_vec(),
            pre: Pre::Final,
            post: None,
            dev: Dev::None,
            local: None,
        }
    }

    pub fn without_local(&self) -> Self {
        Self {
            local: None,
            ..self.clone()
        }
    }
}

/// A byte cursor for the PEP 440 grammar (packaging's `VERSION_PATTERN`).
struct Cursor<'a> {
    s: &'a [u8],
    i: usize,
}

impl<'a> Cursor<'a> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }

    fn eat(&mut self, word: &str) -> bool {
        let ok = self.s[self.i..].starts_with(word.as_bytes());
        if ok {
            self.i += word.len();
        }
        ok
    }

    fn eat_sep(&mut self) {
        if matches!(self.peek(), Some(b'.' | b'-' | b'_')) {
            self.i += 1;
        }
    }

    fn digits(&mut self) -> Option<&'a str> {
        let start = self.i;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.i += 1;
        }
        if self.i == start {
            return None;
        }
        std::str::from_utf8(&self.s[start..self.i]).ok()
    }

    /// `[sep] label [sep] [number]`, the first matching label wins; restores on no match.
    /// A separator after the label is consumed even without a number (`1.0a-` is `1.0a0`).
    fn labelled(&mut self, labels: &[&str]) -> Option<(usize, Num)> {
        let start = self.i;
        self.eat_sep();
        let Some(which) = labels.iter().position(|l| self.eat(l)) else {
            self.i = start;
            return None;
        };
        self.eat_sep();
        Some((which, Num::new(self.digits().unwrap_or(""))))
    }
}

pub(crate) fn parse_pep440(s: &str) -> Option<Pep440> {
    let lower = s.trim().to_ascii_lowercase();
    let mut c = Cursor {
        s: lower.as_bytes(),
        i: 0,
    };
    c.eat("v");
    let first = c.digits()?;
    let (epoch, first) = if c.eat("!") {
        (Num::new(first), c.digits()?)
    } else {
        (Num::new(""), first)
    };
    let mut release = vec![Num::new(first)];
    while c.peek() == Some(b'.') && c.s.get(c.i + 1).is_some_and(u8::is_ascii_digit) {
        c.i += 1;
        release.push(Num::new(c.digits()?));
    }
    while release.last().is_some_and(|n| n.0.is_empty()) {
        release.pop();
    }

    // Longer spellings first: "alpha" before "a", "preview" before "pre".
    const PRE: &[&str] = &["alpha", "a", "beta", "b", "preview", "pre", "c", "rc"];
    const PRE_RANK: [u8; 8] = [0, 0, 1, 1, 2, 2, 2, 2];
    let pre = c.labelled(PRE).map(|(i, n)| (PRE_RANK[i], n));

    let post = if c.peek() == Some(b'-') && c.s.get(c.i + 1).is_some_and(u8::is_ascii_digit) {
        c.i += 1;
        Some(Num::new(c.digits()?))
    } else {
        c.labelled(&["post", "rev", "r"]).map(|(_, n)| n)
    };
    let dev = c.labelled(&["dev"]).map(|(_, n)| n);

    let local = if c.eat("+") {
        let rest = std::str::from_utf8(&c.s[c.i..]).ok()?;
        c.i = c.s.len();
        let parts: Vec<&str> = rest.split(['.', '-', '_']).collect();
        if parts
            .iter()
            .any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_alphanumeric()))
        {
            return None;
        }
        Some(
            parts
                .into_iter()
                .map(|p| {
                    if all_digits(p) {
                        LocalPart::Number(Num::new(p))
                    } else {
                        LocalPart::Text(p.to_string())
                    }
                })
                .collect(),
        )
    } else {
        None
    };
    if c.i != c.s.len() {
        return None;
    }
    Some(Pep440 {
        epoch,
        release,
        pre: match (pre, &post, &dev) {
            (Some((rank, n)), _, _) => Pre::Labelled(rank, n),
            (None, None, Some(_)) => Pre::DevOfFinal,
            (None, _, _) => Pre::Final,
        },
        post,
        dev: dev.map_or(Dev::None, Dev::Number),
        local,
    })
}

// ---------------------------------------------------------------- Debian

/// `[epoch:]upstream[-revision]` → (epoch, upstream, revision), following dpkg's
/// `parseversion`: numeric epoch, upstream starting with a digit, non-empty revision.
fn parse_debian(s: &str) -> Option<(&str, &str, &str)> {
    let (epoch, rest) = match s.split_once(':') {
        Some((e, r)) => (all_digits(e).then_some(e)?, r),
        None => ("0", s),
    };
    let (upstream, revision) = match rest.rsplit_once('-') {
        Some((u, r)) if !r.is_empty() => (u, r),
        Some(_) => return None,
        None => (rest, ""),
    };
    let ok_upstream = upstream.bytes().next().is_some_and(|b| b.is_ascii_digit())
        && upstream
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".+~-:".contains(&b));
    let ok_revision = revision
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b".+~".contains(&b));
    (ok_upstream && ok_revision).then_some((epoch, upstream, revision))
}

/// dpkg's `order`: `~` sorts before the end of the string, letters before other characters.
fn deb_order(c: Option<u8>) -> i32 {
    match c {
        None => 0,
        Some(c) if c.is_ascii_digit() => 0,
        Some(c) if c.is_ascii_alphabetic() => i32::from(c),
        Some(b'~') => -1,
        Some(c) => i32::from(c) + 256,
    }
}

/// dpkg's `verrevcmp`.
fn verrevcmp(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0, 0);
    let non_digit = |s: &[u8], k: usize| s.get(k).is_some_and(|c| !c.is_ascii_digit());
    while i < a.len() || j < b.len() {
        while non_digit(a, i) || non_digit(b, j) {
            let (x, y) = (deb_order(a.get(i).copied()), deb_order(b.get(j).copied()));
            if x != y {
                return x.cmp(&y);
            }
            i += 1;
            j += 1;
        }
        let o = cmp_digits(run(a, &mut i, true), run(b, &mut j, true));
        if o.is_ne() {
            return o;
        }
    }
    Ordering::Equal
}

/// Advances `k` over a run of ASCII digits (or letters) in `s` and returns the run.
fn run<'s>(s: &'s [u8], k: &mut usize, digits: bool) -> &'s str {
    let start = *k;
    while s.get(*k).is_some_and(|c| {
        if digits {
            c.is_ascii_digit()
        } else {
            c.is_ascii_alphabetic()
        }
    }) {
        *k += 1;
    }
    std::str::from_utf8(&s[start..*k]).unwrap_or("")
}

// ---------------------------------------------------------------- RPM

/// `[epoch:]version[-release]` → (epoch, version, release).
fn parse_evr(s: &str) -> Option<(&str, &str, Option<&str>)> {
    let (epoch, rest) = match s.split_once(':') {
        Some((e, r)) => (all_digits(e).then_some(e)?, r),
        None => ("0", s),
    };
    let (version, release) = match rest.rsplit_once('-') {
        Some((v, r)) => (v, Some(r)),
        None => (rest, None),
    };
    let printable = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_graphic());
    (printable(version) && release.is_none_or(printable)).then_some((epoch, version, release))
}

/// rpm's `rpmvercmp` (rpm 4.15+, with `~` and `^`).
fn rpmvercmp(a: &str, b: &str) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0, 0);
    let sep = |c: u8| !c.is_ascii_alphanumeric() && c != b'~' && c != b'^';
    loop {
        while a.get(i).is_some_and(|&c| sep(c)) {
            i += 1;
        }
        while b.get(j).is_some_and(|&c| sep(c)) {
            j += 1;
        }
        let (x, y) = (a.get(i).copied(), b.get(j).copied());
        if x == Some(b'~') || y == Some(b'~') {
            if x != Some(b'~') {
                return Ordering::Greater;
            }
            if y != Some(b'~') {
                return Ordering::Less;
            }
            i += 1;
            j += 1;
            continue;
        }
        if x == Some(b'^') || y == Some(b'^') {
            if x.is_none() {
                return Ordering::Less;
            }
            if y.is_none() {
                return Ordering::Greater;
            }
            if x != Some(b'^') {
                return Ordering::Greater;
            }
            if y != Some(b'^') {
                return Ordering::Less;
            }
            i += 1;
            j += 1;
            continue;
        }
        let (Some(x), Some(_)) = (x, y) else { break };
        let numeric = x.is_ascii_digit();
        let (sa, sb) = (run(a, &mut i, numeric), run(b, &mut j, numeric));
        if sb.is_empty() {
            // Different segment types: numeric is newer than alphabetic.
            return if numeric {
                Ordering::Greater
            } else {
                Ordering::Less
            };
        }
        let o = if numeric {
            cmp_digits(sa, sb)
        } else {
            sa.cmp(sb)
        };
        if o.is_ne() {
            return o;
        }
    }
    match (i < a.len(), j < b.len()) {
        (false, false) => Ordering::Equal,
        (true, _) => Ordering::Greater,
        (false, true) => Ordering::Less,
    }
}

// ---------------------------------------------------------------- Dotted

fn parse_dotted(s: &str) -> Option<Vec<&str>> {
    let parts: Vec<&str> = s.split('.').collect();
    parts.iter().all(|p| all_digits(p)).then_some(parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads `tests/fixtures/versions/<name>.txt`: ordered lines (strictly increasing),
    /// `a = b` lines (equal), `! x` lines (rejected; a lone `!` is the empty string).
    fn fixture(name: &str) -> (Vec<String>, Vec<(String, String)>, Vec<String>) {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/versions")
            .join(format!("{name}.txt"));
        let text = std::fs::read_to_string(&path).unwrap();
        let (mut ordered, mut equal, mut rejected) = (Vec::new(), Vec::new(), Vec::new());
        for line in text.lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(r) = line.strip_prefix('!') {
                rejected.push(r.strip_prefix(' ').unwrap_or(r).to_string());
            } else if let Some((a, b)) = line.split_once(" = ") {
                equal.push((a.to_string(), b.to_string()));
            } else {
                ordered.push(line.to_string());
            }
        }
        (ordered, equal, rejected)
    }

    fn check(scheme: Scheme, file: &str) {
        let (ordered, equal, rejected) = fixture(file);
        assert!(
            ordered.len() >= 20,
            "{file}: only {} ordered cases",
            ordered.len()
        );
        for (i, a) in ordered.iter().enumerate() {
            assert_eq!(
                compare(scheme, a, a),
                Some(Ordering::Equal),
                "{file}: {a} = {a}"
            );
            for b in &ordered[i + 1..] {
                assert_eq!(
                    compare(scheme, a, b),
                    Some(Ordering::Less),
                    "{file}: {a} < {b}"
                );
                assert_eq!(
                    compare(scheme, b, a),
                    Some(Ordering::Greater),
                    "{file}: {b} > {a}"
                );
            }
        }
        for (a, b) in &equal {
            assert_eq!(
                compare(scheme, a, b),
                Some(Ordering::Equal),
                "{file}: {a} = {b}"
            );
            assert_eq!(
                compare(scheme, b, a),
                Some(Ordering::Equal),
                "{file}: {b} = {a}"
            );
        }
        for r in &rejected {
            assert_eq!(
                compare(scheme, r, &ordered[0]),
                None,
                "{file}: rejects {r:?}"
            );
            assert_eq!(
                compare(scheme, &ordered[0], r),
                None,
                "{file}: rejects {r:?}"
            );
        }
    }

    #[test]
    fn semver_order() {
        check(Scheme::Semver, "semver");
    }

    #[test]
    fn pep440_order() {
        check(Scheme::Pep440, "pep440");
    }

    #[test]
    fn debian_order() {
        check(Scheme::Debian, "debian");
    }

    #[test]
    fn rpm_order() {
        check(Scheme::Rpm, "rpm");
        check(Scheme::Rpm, "rpm-evr");
    }

    #[test]
    fn go_order() {
        check(Scheme::Go, "go");
    }

    #[test]
    fn dotted_order() {
        check(Scheme::Dotted, "dotted");
    }

    /// The `v` of a tag can be missing, and only three numbers name one version.
    #[test]
    fn tags_of_actions() {
        let order = |a, b| compare(Scheme::Tag, a, b);
        assert_eq!(order("v4.10.0", "v4.9.1"), Some(Ordering::Greater));
        assert_eq!(order("1.0.0", "v1.0.0"), Some(Ordering::Equal));
        assert_eq!(order("41", "v41.0.0"), Some(Ordering::Equal));
        assert_eq!(order("v2.0.0-beta.1", "v2.0.0"), Some(Ordering::Less));
        for no in [
            "main",
            "v6-beta",
            "release/v2",
            "",
            "v",
            "v1.2.3.4",
            "V1.2.3",
        ] {
            assert_eq!(order(no, "v1.0.0"), None, "{no}");
        }
        for (tag, is) in [
            ("v7.0.1", true),
            ("7.0.1", true),
            ("v7.0.1-rc.1", true),
            ("v7", false),
            ("v7.0", false),
            ("nextest", false),
        ] {
            assert_eq!(is_release_tag(tag), is, "{tag}");
        }
        assert_eq!(is_major(Scheme::Tag, "v6.1.0", "v7.0.1"), Some(true));
        assert_eq!(is_major(Scheme::Tag, "6.1.0", "v6.2.0"), Some(false));
    }

    #[test]
    fn tells_prereleases_from_releases() {
        for (scheme, v, want) in [
            (Scheme::Semver, "1.2.3", Some(false)),
            (Scheme::Semver, "1.2.3+build-1", Some(false)),
            (Scheme::Semver, "0.175.0-alpha.1", Some(true)),
            (Scheme::Pep440, "1.0", Some(false)),
            (Scheme::Pep440, "1.0.post1", Some(false)),
            (Scheme::Pep440, "1.0rc1", Some(true)),
            (Scheme::Pep440, "1.0.dev3", Some(true)),
            (Scheme::Pep440, "1.0.post1.dev3", Some(true)),
            (Scheme::Go, "v0.0.0-20261217035428-bcad6bcb8ec2", Some(true)),
            (Scheme::Semver, "latest", None),
            (Scheme::Debian, "1.0~rc1", None),
        ] {
            assert_eq!(is_prerelease(scheme, v), want, "{v}");
        }
    }

    #[test]
    fn a_major_version_changes_the_first_number_that_is_not_zero() {
        for (scheme, from, to, want) in [
            (Scheme::Semver, "10.2.3", "12.2.3", Some(true)),
            (Scheme::Semver, "4.1.0", "4.3.0", Some(false)),
            (Scheme::Semver, "0.22.0", "0.37.0", Some(true)),
            (Scheme::Semver, "0.5.2", "0.5.9", Some(false)),
            (Scheme::Semver, "0.5.2", "1.0.0", Some(true)),
            (Scheme::Semver, "0.0.3", "0.0.4", Some(true)),
            (Scheme::Pep440, "2.31", "2.32.5", Some(false)),
            (Scheme::Pep440, "25.1", "26.0", Some(true)),
            (Scheme::Pep440, "0.17.7", "0.18", Some(true)),
            (Scheme::Pep440, "1.0", "1!1.0", Some(true)),
            (Scheme::Go, "v0.23.0", "v0.25.0", Some(true)),
            (
                Scheme::Go,
                "v0.0.0-20260421061609-735122571a9d",
                "v0.0.0-20261201054837-595392bec4fc",
                Some(true),
            ),
            (Scheme::Debian, "2.6.10+dfsg-1", "3.0-1", None),
            (Scheme::Dotted, "24.9.0", "26.6.0", None),
            (Scheme::Semver, "latest", "1.0.0", None),
        ] {
            assert_eq!(is_major(scheme, from, to), want, "{from} to {to}");
        }
    }

    #[test]
    fn scheme_names_roundtrip_and_unknown_names_are_none() {
        for s in Scheme::ALL {
            assert_eq!(Scheme::parse(s.as_str()), Some(s));
            let json = serde_json::to_string(&s).unwrap();
            assert_eq!(json, format!("\"{}\"", s.as_str()));
        }
        assert_eq!(Scheme::parse("pacman"), None);
    }

    #[test]
    fn digit_runs_longer_than_u64_compare_without_overflow() {
        let big = "18446744073709551616";
        let bigger = "18446744073709551617";
        assert_eq!(cmp_digits(big, bigger), Ordering::Less);
        assert_eq!(cmp_digits("0007", "7"), Ordering::Equal);
        assert_eq!(
            compare(Scheme::Debian, &format!("1.{big}"), &format!("1.{bigger}")),
            Some(Ordering::Less)
        );
        assert_eq!(
            compare(Scheme::Rpm, &format!("{big}a"), &format!("{bigger}a")),
            Some(Ordering::Less)
        );
    }
}
