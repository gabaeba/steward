//! The version requirements of Cargo, npm, Go and Python (ADR-032, ADR-037): only whether one allows a version.
//! Which of two versions is newer stays [`crate::version::compare`]'s answer.
//!
//! Python's have a module of their own, [`crate::specifiers`]. //! Go's is a least version: a newer one of the same module path always fits. Cargo's are read by `semver`, the crate Cargo itself uses. npm's are translated into its
//! comparators: the operators on a whole version mean the same, and so does the rule for pre-releases.
//! A text that is no range (`latest`, an address) gives `None`: what it allows is not known.

use std::cmp::Ordering;

use semver::{Comparator, Op, Prerelease, Version, VersionReq};

use crate::specifiers::Specifiers;
use crate::version::{Scheme, compare};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Range {
    /// Sets of comparators. A version is allowed when all of one set allow it.
    Semver(Vec<VersionReq>),
    /// This version of a Go module or a newer one. `gaps`: the project rules some of them out.
    Go {
        least: String,
        gaps: bool,
    },
    Python(Specifiers),
}

impl Range {
    /// <https://doc.rust-lang.org/cargo/reference/specifying-dependencies.html>
    pub fn cargo(text: &str) -> Option<Self> {
        Some(Self::Semver(vec![VersionReq::parse(text).ok()?]))
    }

    pub fn python(text: &str) -> Option<Self> {
        Specifiers::parse(text).map(Self::Python)
    }

    /// What a `require` line of `go.mod` means, as [`go_requirement`] writes it:
    /// <https://go.dev/ref/mod#minimal-version-selection>
    pub fn go(text: &str) -> Option<Self> {
        let whole = text.strip_suffix(SOME_EXCLUDED);
        let least = whole.unwrap_or(text).strip_prefix(">=")?;
        compare(Scheme::Go, least, least)?;
        Some(Self::Go {
            least: least.into(),
            gaps: whole.is_some(),
        })
    }

    /// <https://github.com/npm/node-semver#ranges>
    pub fn npm(text: &str) -> Option<Self> {
        let sets: Vec<VersionReq> = text.split("||").map(npm_set).collect::<Option<_>>()?;
        // As npm does: beside a set that allows every release, the others say nothing, also not about
        // pre-releases.
        let zero = Comparator::parse(">=0.0.0").ok()?;
        let any = |set: &VersionReq| set.comparators.iter().all(|c| *c == zero);
        if sets.iter().any(any) {
            return Some(Self::Semver(vec![VersionReq::STAR]));
        }
        Some(Self::Semver(sets))
    }

    /// `None` when `version` is not one of its scheme, or the project rules out versions and it can be one.
    pub fn allows(&self, version: &str) -> Option<bool> {
        match self {
            Self::Semver(sets) => {
                let version = Version::parse(version).ok()?;
                Some(sets.iter().any(|set| set.matches(&version)))
            }
            Self::Go { least, gaps } => match compare(Scheme::Go, version, least)? {
                Ordering::Less => Some(false),
                Ordering::Equal => Some(true),
                Ordering::Greater => (!gaps).then_some(true),
            },
            Self::Python(specifiers) => specifiers.allows(version),
        }
    }
}

const SOME_EXCLUDED: &str = ", some excluded";

/// What a `require` line of `go.mod` asks for. `gaps`: `exclude` lines rule out versions of the module. Which ones is not
/// kept: Go's proxy names only the latest version, so there is nothing else to choose from.
pub fn go_requirement(least: &str, gaps: bool) -> String {
    format!(">={least}{}", if gaps { SOME_EXCLUDED } else { "" })
}

/// Comparators with a space between them, or `a - b`.
fn npm_set(text: &str) -> Option<VersionReq> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut comparators = Vec::new();
    if let [from, "-", to] = words[..] {
        for (operator, version) in [(">=", from), ("<=", to)] {
            comparators.extend(npm_comparators(operator, version)?);
        }
        return Some(VersionReq { comparators });
    }
    let mut words = words.into_iter();
    while let Some(word) = words.next() {
        let operator = ["~>", ">=", "<=", ">", "<", "=", "~", "^"]
            .into_iter()
            .find(|o| word.starts_with(o))
            .unwrap_or_default();
        // The version can follow after a space.
        let version = match &word[operator.len()..] {
            "" => words.next()?,
            v => v,
        };
        comparators.extend(npm_comparators(operator, version)?);
    }
    Some(VersionReq { comparators })
}

/// What one comparator means. None in the list: any release. `None`: it is not a comparator.
fn npm_comparators(operator: &str, version: &str) -> Option<Vec<Comparator>> {
    let version = version.strip_prefix('v').unwrap_or(version);
    if version.split('.').all(|n| matches!(n, "x" | "X" | "*")) {
        // Nothing is above or below every version.
        return (!matches!(operator, ">" | "<")).then(Vec::new);
    }
    if !version.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let mut c = Comparator::parse(&format!("={version}")).ok()?;
    let given = (c.minor, c.patch);
    let (minor, patch) = (c.minor.unwrap_or(0), c.patch.unwrap_or(0));
    (c.minor, c.patch) = (Some(minor), Some(patch));
    let with = |op: Op| Comparator { op, ..c.clone() };
    if given.1.is_some() {
        let op = match operator {
            // Without one, Cargo means `^` and npm this very version.
            "" | "=" => Op::Exact,
            ">" => Op::Greater,
            ">=" => Op::GreaterEq,
            "<" => Op::Less,
            "<=" => Op::LessEq,
            "~" | "~>" => Op::Tilde,
            _ => Op::Caret,
        };
        return Some(vec![with(op)]);
    }
    // With parts missing it stands for all versions that start with the given ones, from the first,
    // where the missing parts are 0, to the one after them, written `<1.3.0-0` as npm does.
    let zero = Prerelease::new("0").ok()?;
    let below = |major: u64, minor: u64| Comparator {
        op: Op::Less,
        major,
        minor: Some(minor),
        patch: Some(0),
        pre: zero.clone(),
    };
    let next = match given.0 {
        None => below(c.major.checked_add(1)?, 0),
        Some(_) if operator == "^" && c.major > 0 => below(c.major.checked_add(1)?, 0),
        Some(minor) => below(c.major, minor.checked_add(1)?),
    };
    Some(match operator {
        ">=" => vec![with(Op::GreaterEq)],
        "<" => vec![below(c.major, minor)],
        "<=" => vec![next],
        ">" => vec![Comparator {
            op: Op::GreaterEq,
            pre: Prerelease::EMPTY,
            ..next
        }],
        _ => vec![with(Op::GreaterEq), next],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    type Row<'a> = (&'a str, &'a [&'a str], &'a [&'a str]);

    fn check(read: fn(&str) -> Option<Range>, rows: &[Row]) {
        for (text, allowed, not_allowed) in rows {
            let range = read(text).unwrap_or_else(|| panic!("{text:?} is a range"));
            for v in *allowed {
                assert_eq!(range.allows(v), Some(true), "{text:?} allows {v}");
            }
            for v in *not_allowed {
                assert_eq!(range.allows(v), Some(false), "{text:?} does not allow {v}");
            }
        }
    }

    /// The tables of "Version requirement syntax" in Cargo's documentation (read on 2026-12-22): the
    /// first version each allows, the last ones, and the ones next to them.
    #[test]
    fn cargo_requirements_allow_what_its_documentation_says() {
        check(
            Range::cargo,
            &[
                ("1.2.3", &["1.2.3", "1.99.0"], &["1.2.2", "2.0.0"]),
                ("1.2", &["1.2.0", "1.99.0"], &["1.1.9", "2.0.0"]),
                ("1", &["1.0.0", "1.99.0"], &["0.9.9", "2.0.0"]),
                ("0.2.3", &["0.2.3", "0.2.99"], &["0.2.2", "0.3.0"]),
                ("0.2", &["0.2.0", "0.2.99"], &["0.1.9", "0.3.0"]),
                ("0.0.3", &["0.0.3"], &["0.0.2", "0.0.4"]),
                ("0.0", &["0.0.0", "0.0.99"], &["0.1.0"]),
                ("0", &["0.0.0", "0.99.0"], &["1.0.0"]),
                ("^1.2.3", &["1.2.3", "1.99.0"], &["1.2.2", "2.0.0"]),
                ("~1.2.3", &["1.2.3", "1.2.99"], &["1.2.2", "1.3.0"]),
                ("~1.2", &["1.2.0", "1.2.99"], &["1.1.9", "1.3.0"]),
                ("~1", &["1.0.0", "1.99.0"], &["0.9.9", "2.0.0"]),
                ("*", &["0.0.0", "99.0.0"], &["1.0.0-alpha"]),
                ("1.*", &["1.0.0", "1.99.0"], &["0.9.9", "2.0.0"]),
                ("1.2.*", &["1.2.0", "1.2.99"], &["1.1.9", "1.3.0"]),
                (">= 1.2.0", &["1.2.0", "9.0.0"], &["1.1.9"]),
                ("> 1", &["2.0.0"], &["1.0.0", "1.99.0"]),
                ("< 2", &["1.99.0"], &["2.0.0", "2.0.0-alpha"]),
                ("= 1.2.3", &["1.2.3", "1.2.3+build"], &["1.2.4", "1.2.2"]),
                (">= 1.2, < 1.5", &["1.2.0", "1.4.99"], &["1.1.9", "1.5.0"]),
                ("<1.2, ^1.2.2", &[], &["1.1.9", "1.2.2", "1.3.0"]),
                ("1.0", &["1.0.0"], &["1.0.0-alpha"]),
                (
                    "1.0.0-alpha",
                    &["1.0.0-alpha", "1.0.0-beta", "1.0.0", "1.2.0"],
                    &["1.0.1-alpha", "1.0.1-beta", "2.0.0"],
                ),
            ],
        );
        for text in ["latest", "", "1.2.3 1.2.4", "v1.2.3", "1 || 2", "01.2.3"] {
            assert_eq!(Range::cargo(text), None, "{text:?}");
        }
    }

    /// The tables of "Ranges" in the README of npm's `semver` (read on 2026-12-22), the same way.
    #[test]
    fn npm_ranges_allow_what_its_documentation_says() {
        check(
            Range::npm,
            &[
                (
                    ">=1.2.7",
                    &["1.2.7", "1.2.8", "2.5.3", "1.3.9"],
                    &["1.2.6", "1.1.0"],
                ),
                (">1", &["2.0.0", "3.1.0"], &["1.0.1", "1.1.0"]),
                (
                    ">=1.2.7 <1.3.0",
                    &["1.2.7", "1.2.8", "1.2.99"],
                    &["1.2.6", "1.3.0", "1.1.0"],
                ),
                (
                    "1.2.7 || >=1.2.9 <2.0.0",
                    &["1.2.7", "1.2.9", "1.4.6"],
                    &["1.2.8", "2.0.0"],
                ),
                // Pre-releases.
                (
                    ">1.2.3-alpha.3",
                    &["1.2.3-alpha.7", "3.4.5"],
                    &["3.4.5-alpha.9", "1.2.3-alpha.3"],
                ),
                (
                    "^1.0.0 || ^2.0.0-rc.1",
                    &["1.5.0", "2.0.0-rc.2", "2.0.0"],
                    &["1.5.0-rc.1", "2.1.0-rc.1", "3.0.0"],
                ),
                // Hyphens.
                ("1.2.3 - 2.3.4", &["1.2.3", "2.3.4"], &["1.2.2", "2.3.5"]),
                ("1.2 - 2.3.4", &["1.2.0", "2.3.4"], &["1.1.9", "2.3.5"]),
                (
                    "1.2.3 - 2.3",
                    &["1.2.3", "2.3.99"],
                    &["1.2.2", "2.4.0", "2.4.0-0"],
                ),
                ("1.2.3 - 2", &["1.2.3", "2.99.0"], &["1.2.2", "3.0.0"]),
                // X-ranges.
                ("*", &["0.0.0", "99.0.0"], &["1.0.0-alpha"]),
                ("", &["0.0.0", "99.0.0"], &["1.0.0-alpha"]),
                ("x", &["0.0.0", "99.0.0"], &[]),
                ("1.x", &["1.0.0", "1.99.0"], &["0.9.9", "2.0.0", "2.0.0-0"]),
                ("1.X", &["1.0.0", "1.99.0"], &["2.0.0"]),
                ("1.x.x", &["1.0.0", "1.99.0"], &["2.0.0"]),
                ("1.2.x", &["1.2.0", "1.2.99"], &["1.1.9", "1.3.0"]),
                ("1.2.*", &["1.2.0", "1.2.99"], &["1.1.9", "1.3.0"]),
                ("1", &["1.0.0", "1.99.0"], &["0.9.9", "2.0.0"]),
                ("1.2", &["1.2.0", "1.2.99"], &["1.1.9", "1.3.0"]),
                // Where Cargo means `^1.2.3`.
                ("1.2.3", &["1.2.3"], &["1.2.4", "1.3.0"]),
                // Tildes.
                ("~1.2.3", &["1.2.3", "1.2.99"], &["1.2.2", "1.3.0"]),
                ("~1.2", &["1.2.0", "1.2.99"], &["1.1.9", "1.3.0"]),
                ("~1", &["1.0.0", "1.99.0"], &["0.9.9", "2.0.0"]),
                ("~0.2.3", &["0.2.3", "0.2.99"], &["0.2.2", "0.3.0"]),
                ("~0.2", &["0.2.0", "0.2.99"], &["0.1.9", "0.3.0"]),
                ("~0", &["0.0.0", "0.99.0"], &["1.0.0"]),
                (
                    "~1.2.3-beta.2",
                    &["1.2.3-beta.2", "1.2.3-beta.4", "1.2.3", "1.2.4"],
                    &["1.2.3-beta.1", "1.2.4-beta.2", "1.3.0"],
                ),
                // Carets.
                ("^1.2.3", &["1.2.3", "1.99.0"], &["1.2.2", "2.0.0"]),
                ("^0.2.3", &["0.2.3", "0.2.99"], &["0.2.2", "0.3.0"]),
                ("^0.0.3", &["0.0.3"], &["0.0.2", "0.0.4"]),
                (
                    "^1.2.3-beta.2",
                    &["1.2.3-beta.4", "1.2.3", "1.99.0"],
                    &["1.2.4-beta.2", "2.0.0"],
                ),
                (
                    "^0.0.3-beta",
                    &["0.0.3-pr.2", "0.0.3"],
                    &["0.0.3-alpha", "0.0.4"],
                ),
                ("^1.2.x", &["1.2.0", "1.99.0"], &["1.1.9", "2.0.0"]),
                ("^0.0.x", &["0.0.0", "0.0.99"], &["0.1.0"]),
                ("^0.0", &["0.0.0", "0.0.99"], &["0.1.0"]),
                ("^1.x", &["1.0.0", "1.99.0"], &["2.0.0"]),
                ("^0.x", &["0.0.0", "0.99.0"], &["1.0.0"]),
                // Other ways to write them, and versions with missing parts.
                (">= 1.2.3 < 2", &["1.2.3", "1.99.0"], &["1.2.2", "2.0.0"]),
                ("~ 1.2", &["1.2.99"], &["1.3.0"]),
                ("~> 1.2", &["1.2.99"], &["1.3.0"]),
                ("=v1.2.3", &["1.2.3"], &["1.2.4"]),
                ("v1.2.3", &["1.2.3"], &["1.2.4"]),
                ("<=1.2", &["1.2.99", "0.1.0"], &["1.3.0"]),
                (">1.2", &["1.3.0"], &["1.2.0", "1.2.99"]),
                ("^1.2 ^1.5", &["1.5.0"], &["1.2.0"]),
                ("^1||^3", &["1.0.0", "3.1.0"], &["2.0.0"]),
                ("^2.0.0-rc.1 || *", &["1.0.0", "2.0.0"], &["2.0.0-rc.1"]),
                // npm fills in the missing parts before it looks at pre-releases (checked against its
                // semver 7.8.4).
                (
                    "1.2 - 1.2.3-beta.2",
                    &["1.2.0", "1.2.3-beta.1", "1.2.3-beta.2"],
                    &["1.2.3-beta.4", "1.2.3", "1.2.0-0"],
                ),
                (
                    "1.2.3-beta.2 - 1.2",
                    &["1.2.3-beta.2", "1.2.3-beta.4", "1.2.99"],
                    &["1.2.3-beta.1", "1.3.0"],
                ),
            ],
        );
        for text in [
            "latest",
            "next",
            "1.2.3, 1.2.4",
            "1.2-beta",
            ">*",
            ">=",
            "^",
            "a - b",
            "1.2.3 -",
            "npm:x@1",
            "^1 || latest",
            "01.2.3",
            "1.2.3.4",
        ] {
            assert_eq!(Range::npm(text), None, "{text:?}");
        }
    }

    #[test]
    fn a_go_module_asks_for_a_least_version() {
        check(
            Range::go,
            &[
                (
                    ">=v1.2.3",
                    &["v1.2.3", "v1.10.0", "v2.0.0+incompatible"],
                    &["v1.2.2", "v1.2.3-rc.1"],
                ),
                (
                    ">=v0.0.0-20240102030405-abcdefabcdef",
                    &["v0.0.0-20250102030405-abcdefabcdef", "v0.1.0"],
                    &["v0.0.0-20230102030405-abcdefabcdef"],
                ),
                (">=v1.2.0, some excluded", &["v1.2.0"], &["v1.1.0"]),
            ],
        );
        for text in [
            "v1.2.3",
            ">=1.2.3",
            ">=",
            "",
            ">=v1.2.3, <v2",
            ">=v1.2.3, some",
        ] {
            assert_eq!(Range::go(text), None, "{text:?}");
        }
        let least = Range::go(">=v1.2.3").unwrap_or_else(|| panic!("a range"));
        assert_eq!(least.allows("1.3.0"), None);
        let gaps = Range::go(&go_requirement("v1.2.3", true)).unwrap_or_else(|| panic!("a range"));
        assert_eq!(gaps.allows("v1.3.0"), None, "it can be one of the excluded");
    }

    #[test]
    fn a_version_that_cannot_be_read_is_neither_allowed_nor_not() {
        let any = Range::npm("*").unwrap_or_else(|| panic!("a range"));
        for v in ["", "1.2", "v1.2.3", "99999999999999999999.0.0"] {
            assert_eq!(any.allows(v), None, "{v:?}");
        }
    }
}
