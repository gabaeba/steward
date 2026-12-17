//! What online sources said about packages (ADR-021): plain data the online check stores and
//! classification reads. Every string in it was stripped of control characters and capped.

use serde::{Deserialize, Serialize};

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
    /// Ids of the advisories that cover the subject's version. Empty means the source lists
    /// none, which is not proof that there are none.
    Advisories {
        ids: Vec<AdvisoryRef>,
    },
    Advisory(Advisory),
    /// The source does not know the subject (HTTP 404 or 410).
    NotFound,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Releases {
    /// The version the source offers by default.
    pub latest: Option<String>,
    /// `latest` and the newest stable releases, newest first.
    pub releases: Vec<Release>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Release {
    pub version: String,
    pub published_ms: Option<i64>,
    /// Why the source advises against it: yanked, or the deprecation message.
    pub withdrawn: Option<String>,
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
}
