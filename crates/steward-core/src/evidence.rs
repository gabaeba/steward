//! What online sources said about packages (ADR-021): plain data the online check stores and
//! classification reads. Every string in it was stripped of control characters and capped.

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::version::{Scheme, compare, is_release_tag};

/// The brief's five kinds of statement (section 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceKind {
    ObservedFact,
    VendorClaim,
    CommunityReport,
    Inference,
    UnverifiedHypothesis,
}

impl EvidenceKind {
    pub const ALL: [Self; 5] = [
        Self::ObservedFact,
        Self::VendorClaim,
        Self::CommunityReport,
        Self::Inference,
        Self::UnverifiedHypothesis,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ObservedFact => "observed_fact",
            Self::VendorClaim => "vendor_claim",
            Self::CommunityReport => "community_report",
            Self::Inference => "inference",
            Self::UnverifiedHypothesis => "unverified_hypothesis",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// What a statement is about, in the source's own terms. A field is empty when the statement
/// is not about one: a registry answer covers every version, an advisory record covers
/// whatever it lists.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Subject {
    pub ecosystem: String,
    pub package: String,
    pub version: String,
}

impl Subject {
    pub fn new(ecosystem: &str, package: &str, version: &str) -> Self {
        Self {
            ecosystem: ecosystem.to_string(),
            package: package.to_string(),
            version: version.to_string(),
        }
    }
}

/// One answer of one source, kept until a newer answer to the same question replaces it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Evidence {
    /// Row id in the store; 0 before it is saved.
    pub id: i64,
    pub source: String,
    pub kind: EvidenceKind,
    /// The address asked. With `subject` it identifies the question.
    pub url: String,
    pub subject: Subject,
    pub facts: Facts,
    /// Free text from the source. Shown, never interpreted.
    pub text: Option<String>,
    /// Status of the last answer: 304 means the source confirmed what was already stored.
    pub http_status: u16,
    /// SHA-256 of the response body the facts were read from.
    pub content_sha256: String,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub retrieved_at_ms: i64,
    /// Until then the answer is used without asking again.
    pub expires_at_ms: i64,
}

impl Evidence {
    /// Whether the answer may be used at `now_ms` without asking again. One from the future was
    /// stored while the clock was wrong.
    pub fn is_fresh(&self, now_ms: i64) -> bool {
        self.retrieved_at_ms <= now_ms && now_ms < self.expires_at_ms
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Facts {
    /// What a registry says about a package.
    Releases(Releases),
    /// What a source says about the release lines of a runtime or an operating system.
    Lines(Lines),
    /// What a project published about one release. The notes themselves are [`Evidence::text`].
    ReleaseNotes(ReleaseNotes),
    /// Ids of the advisories that cover the subject's version. Empty means the source lists
    /// none, which is not proof that there are none.
    Advisories {
        ids: Vec<AdvisoryRef>,
    },
    Advisory(Advisory),
    /// What one version of a package asks of others.
    Needs {
        needs: Vec<Need>,
    },
    /// How many releases of a repository were looked at for the notes of a package, the newest first, and whether that was
    /// all of them.
    Searched {
        releases: usize,
        all: bool,
    },
    /// The source does not know the subject: HTTP 404 or 410, or an answer without it.
    NotFound,
}

/// A package another one needs, and the versions it accepts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Need {
    pub name: String,
    pub requirement: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Releases {
    /// The version the source offers by default.
    pub latest: Option<String>,
    /// `latest` and the newest stable releases, newest first.
    pub releases: Vec<Release>,
    /// `releases` is not all: older stable ones were left out, or the source gives only the latest.
    pub older_left_out: bool,
    /// The GitHub repository the registry's own metadata names, as `owner/name`. For an action the way GitHub itself writes
    /// its name, which can be another one than was asked for.
    pub repository: Option<String>,
    /// Only for an action: all tags of the answer, also those that are no version.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<Tag>,
    /// steward looked for [`Release::runtime`]. An earlier one did not, and what is missing then says nothing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub runtime_read: bool,
}

/// A tag of a Git repository and the commit it is on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tag {
    pub name: String,
    pub commit: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Release {
    pub version: String,
    pub published_ms: Option<i64>,
    /// Why the source advises against it: yanked, or the deprecation message.
    pub withdrawn: Option<String>,
    /// The least Rust (crates.io's `rust_version`) or the range of Node.js (npm's `engines`) it names, as it writes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Lines {
    /// What ends with a line, in the source's words (`Security Support`, `Premier Support`).
    /// It is not the same thing for every product.
    pub support: Option<String>,
    pub lines: Vec<ReleaseLine>,
}

/// Releases that get fixes together: Node.js 24, Python 3.13, Ubuntu 26.04.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReleaseLine {
    pub name: String,
    /// The day of its first release.
    pub started_ms: Option<i64>,
    pub latest: Option<String>,
    pub latest_published_ms: Option<i64>,
    /// The newest release of the line that the source marks as a security release.
    pub security: Option<String>,
    /// Whether support has ended. `None`: the source does not say.
    pub ended: Option<bool>,
    /// The day support ends or ended, when it is known.
    pub ends_ms: Option<i64>,
}

impl Lines {
    /// The line a version belongs to: the longest name that is the version or its start up to
    /// a dot, so `3.1` is not the line of `3.13.2`.
    pub fn line_of(&self, version: &str) -> Option<&ReleaseLine> {
        self.lines
            .iter()
            .filter(|l| {
                version
                    .strip_prefix(l.name.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
            })
            .max_by_key(|l| l.name.len())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseNotes {
    pub tag: String,
    pub title: Option<String>,
    pub published_ms: Option<i64>,
    /// The page for people.
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdvisoryRef {
    pub id: String,
    /// When the record last changed, as the source writes it.
    pub modified: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Advisory {
    pub id: String,
    pub modified: String,
    pub aliases: Vec<String>,
    pub published_ms: Option<i64>,
    pub withdrawn: bool,
    /// Severities as the source writes them (`HIGH`, `CVSS_V3 CVSS:3.1/AV:N/...`).
    pub severity: Vec<String>,
    pub summary: Option<String>,
    /// What it covers of GitHub Actions, whose versions OSV.dev cannot compare. Of other ecosystems nothing is kept:
    /// OSV.dev answers for them. `None`: an earlier steward read the record and did not look.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub affected: Option<Vec<Affected>>,
    /// The crates it calls unmaintained, in the field RustSec has for that. `None`: an earlier steward read the record and
    /// did not look.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unmaintained: Option<Vec<String>>,
}

/// The versions of one action that an advisory covers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Affected {
    pub package: String,
    pub ranges: Vec<Vec<Change>>,
    /// Single ones.
    pub versions: Vec<String>,
    /// It has more, which steward cannot read.
    pub unreadable: bool,
}

/// Where a range of an advisory begins or ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Introduced(String),
    Fixed(String),
    LastAffected(String),
}

impl Affected {
    /// Whether it covers `version`. `names`: the other tags of the same commit, and the reference that was used.
    /// `None`: that cannot be told. <https://ossf.github.io/osv-schema/#evaluation>
    pub fn covers(&self, version: &str, names: &[&str]) -> Option<bool> {
        let mut known = !self.unreadable;
        let same = |a: &str, b: &str| compare(Scheme::Tag, a, b) == Some(Ordering::Equal);
        for listed in &self.versions {
            if is_release_tag(listed) {
                if same(listed, version) {
                    return Some(true);
                }
            } else if names.iter().any(|n| !is_release_tag(n) && same(listed, n)) {
                // `1` is about the tag `v1` as it was then, and it moves.
                known = false;
            } else {
                known &= compare(Scheme::Tag, listed, version).is_some();
            }
        }
        for range in &self.ranges {
            match in_range(range, version) {
                Some(true) => return Some(true),
                Some(false) => {}
                None => known = false,
            }
        }
        known.then_some(false)
    }
}

fn in_range(range: &[Change], version: &str) -> Option<bool> {
    let at = |c: &'_ Change| match c {
        Change::Introduced(v) | Change::Fixed(v) | Change::LastAffected(v) => v.clone(),
    };
    // Each with how the version compares to it. From the lowest on, the last one it has reached decides.
    let mut changes = Vec::new();
    for c in range {
        // The schema's `0` comes before every version, also before 0.0.0-beta.
        let order = match c {
            Change::Introduced(v) if v == "0" => Ordering::Greater,
            _ => compare(Scheme::Tag, version, &at(c))?,
        };
        changes.push((c, order));
    }
    changes
        .sort_by(|(a, _), (b, _)| compare(Scheme::Tag, &at(a), &at(b)).unwrap_or(Ordering::Equal));
    let mut inside = false;
    for (change, order) in changes {
        match change {
            Change::Introduced(_) if order.is_ge() => inside = true,
            Change::Fixed(_) if order.is_ge() => inside = false,
            Change::LastAffected(_) if order.is_gt() => inside = false,
            _ => {}
        }
    }
    Some(inside)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As the schema evaluates a record, and "not known" wherever a part of it cannot be read.
    #[test]
    fn what_an_advisory_covers_of_an_action() {
        use Change::{Fixed, Introduced, LastAffected};
        let from = |v: &str| Introduced(v.into());
        let ranges = |ranges: Vec<Vec<Change>>| Affected {
            ranges,
            ..Affected::default()
        };
        let fixed = ranges(vec![vec![from("0"), Fixed("46.0.1".into())]]);
        let last = ranges(vec![vec![from("4.0.0"), LastAffected("4.1.2".into())]]);
        // Written in no order, with two parts.
        let two = ranges(vec![vec![
            from("5"),
            Fixed("3.28.3".into()),
            from("3.26.11"),
        ]]);
        let open = ranges(vec![vec![from("2.26.11")]]);
        let odd = ranges(vec![vec![from("0"), Fixed("next".into())]]);
        let listed = |v: &str| Affected {
            versions: vec![v.into()],
            ..Affected::default()
        };
        let more = Affected {
            unreadable: true,
            ..fixed.clone()
        };
        for (affected, version, names, want) in [
            (&fixed, "v45.0.9", &[][..], Some(true)),
            (&fixed, "v46.0.1", &[], Some(false)),
            (&fixed, "46.0.0", &[], Some(true)),
            (&fixed, "v0.0.0-beta", &[], Some(true)),
            (&last, "v3.9.0", &[], Some(false)),
            (&last, "v4.0.0", &[], Some(true)),
            (&last, "v4.1.2", &[], Some(true)),
            (&last, "v4.1.3", &[], Some(false)),
            (&two, "v3.27.0", &[], Some(true)),
            (&two, "v4.0.0", &[], Some(false)),
            (&two, "v5.0.0", &[], Some(true)),
            (&open, "v9.0.0", &[], Some(true)),
            (&odd, "v1.0.0", &[], None),
            (&more, "v45.0.0", &[], Some(true)),
            (&more, "v47.0.0", &[], None),
            (&listed("1.2.3"), "v1.2.3", &[], Some(true)),
            (&listed("1.2.3"), "v1.2.4", &["v1"], Some(false)),
            // The tag that moves, as it was then. Which commit that was the record does not say.
            (&listed("1"), "v1.5.0", &["v1", "v1.5"], None),
            (&listed("1"), "v1.0.0", &[], Some(false)),
            (&listed("newest"), "v1.0.0", &[], None),
        ] {
            assert_eq!(
                affected.covers(version, names),
                want,
                "{affected:?} {version}"
            );
        }
    }

    #[test]
    fn a_version_belongs_to_the_longest_matching_line() {
        let lines = Lines {
            support: None,
            lines: ["3.13", "3.1", "3", "11-26h2-w"]
                .map(|name| ReleaseLine {
                    name: name.into(),
                    ..ReleaseLine::default()
                })
                .into(),
        };
        let line = |v: &str| lines.line_of(v).map(|l| l.name.as_str());
        assert_eq!(line("3.13.2"), Some("3.13"));
        assert_eq!(line("3.1"), Some("3.1"));
        assert_eq!(line("3.14.0"), Some("3"), "not 3.1");
        assert_eq!(line("11-26h2-w"), Some("11-26h2-w"));
        assert_eq!(line("30.1"), None);
        assert_eq!(line(""), None);
    }
}
