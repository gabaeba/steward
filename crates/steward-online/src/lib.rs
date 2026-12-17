//! The only crate with an HTTP client (docs/SECURITY.md, "Network access"). It knows the
//! online sources, how to ask them politely and how to read their answers. It decides nothing
//! about what is asked: `steward-app::check` does, when the user starts an online check.

use std::time::Duration;

use steward_core::ecosystem;
use steward_core::version::Scheme;

pub mod fetch;
pub mod http;
pub mod parse;

/// A public data source: free, without an account, used through its documented API (ADR-022).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Source {
    Npm,
    CratesIo,
    PyPi,
    GoProxy,
    Osv,
}

impl Source {
    pub const ALL: [Self; 5] = [
        Self::Npm,
        Self::CratesIo,
        Self::PyPi,
        Self::GoProxy,
        Self::Osv,
    ];

    /// Name in the settings file and in stored evidence.
    pub fn id(self) -> &'static str {
        match self {
            Self::Npm => "npm",
            Self::CratesIo => "crates.io",
            Self::PyPi => "pypi",
            Self::GoProxy => "go-proxy",
            Self::Osv => "osv",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|x| x.id() == s)
    }

    pub fn host(self) -> &'static str {
        match self {
            Self::Npm => "registry.npmjs.org",
            Self::CratesIo => "index.crates.io",
            Self::PyPi => "pypi.org",
            Self::GoProxy => "proxy.golang.org",
            Self::Osv => "api.osv.dev",
        }
    }

    /// Name for people.
    pub fn title(self) -> &'static str {
        match self {
            Self::Npm => "npm registry",
            Self::CratesIo => "crates.io index",
            Self::PyPi => "PyPI",
            Self::GoProxy => "Go module proxy",
            Self::Osv => "OSV.dev",
        }
    }

    /// The registry that serves an ecosystem, with the scheme its versions use.
    pub fn registry(ecosystem: &str) -> Option<(Self, Scheme)> {
        match ecosystem {
            ecosystem::NPM => Some((Self::Npm, Scheme::Semver)),
            ecosystem::CRATES_IO => Some((Self::CratesIo, Scheme::Semver)),
            ecosystem::PYPI => Some((Self::PyPi, Scheme::Pep440)),
            ecosystem::GO => Some((Self::GoProxy, Scheme::Go)),
            _ => None,
        }
    }

    /// Largest accepted response body, after decompression. Measured on 2026-12-17: 26 MB for
    /// `npm` itself (npm states release dates only in its full package document) and 6.3 MB
    /// for `ruff` on PyPI, which grows with every release.
    pub fn max_body(self) -> usize {
        match self {
            Self::Npm => 64 << 20,
            Self::PyPi => 32 << 20,
            _ => 8 << 20,
        }
    }

    /// Longest time for one request, body included. npm's documents are the largest: 6.6 MB
    /// compressed for `npm` itself.
    pub fn timeout(self) -> Duration {
        Duration::from_secs(if self == Self::Npm { 120 } else { 30 })
    }

    /// How long an answer is used without asking again, unless the server allows longer.
    pub fn ttl(self) -> Duration {
        Duration::from_secs(3600)
    }

    /// Headers this source needs besides the common ones.
    fn headers(self) -> &'static [(&'static str, &'static str)] {
        match self {
            // Documented on proxy.golang.org. Without it the proxy asks the module's own host
            // about modules it has not cached.
            Self::GoProxy => &[("Disable-Module-Fetch", "true")],
            _ => &[],
        }
    }
}

/// One HTTPS request. `body` makes it a JSON POST.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub source: Source,
    pub url: String,
    pub body: Option<String>,
    pub if_none_match: Option<String>,
    pub if_modified_since: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Response {
    pub status: u16,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub cache_control: Option<String>,
    pub retry_after: Option<String>,
    pub location: Option<String>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn body_sha256(&self) -> String {
        use sha2::{Digest, Sha256};
        Sha256::digest(&self.body)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TransportError {
    /// The body is larger than [`Source::max_body`].
    TooLarge,
    /// No usable answer: DNS, connection, TLS or timeout.
    Network(String),
}

/// One request in, one answer out, plus the clock: everything a check needs from outside.
/// Tests answer from recorded responses.
pub trait Transport: Sync {
    fn send(&self, request: &Request) -> Result<Response, TransportError>;

    fn now_ms(&self) -> i64 {
        steward_core::text::now_ms()
    }

    fn wait(&self, time: Duration) {
        std::thread::sleep(time);
    }
}
