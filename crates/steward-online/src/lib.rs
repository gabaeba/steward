//! The only crate with an HTTP client (docs/SECURITY.md, "Network access"). It knows the
//! online sources, how to ask them politely and how to read their answers. It decides nothing
//! about what is asked: `steward-app::check` does, when the user starts an online check, and
//! `steward-app::update`, when the user asks about steward's own releases.

use std::time::Duration;

use steward_core::ecosystem;
use steward_core::version::Scheme;

pub mod fetch;
pub mod github;
pub mod http;
pub mod lines;
pub mod parse;
pub mod steward;

/// A public data source: free, without an account, used through its documented API (ADR-022).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Source {
    Npm,
    CratesIo,
    PyPi,
    GoProxy,
    Chocolatey,
    NodeJs,
    GoReleases,
    EndOfLife,
    Osv,
    GitHub,
    /// steward's own latest release: the feed ([`steward::FEED`]).
    Steward,
    /// Files of steward's releases. Never part of an online check, so not in [`Self::ALL`].
    StewardPackage,
}

impl Source {
    /// The sources an online check may ask, each of which the settings can turn off.
    pub const ALL: [Self; 11] = [
        Self::Npm,
        Self::CratesIo,
        Self::PyPi,
        Self::GoProxy,
        Self::Chocolatey,
        Self::NodeJs,
        Self::GoReleases,
        Self::EndOfLife,
        Self::Osv,
        Self::GitHub,
        Self::Steward,
    ];

    /// Name in the settings file and in stored evidence.
    pub fn id(self) -> &'static str {
        match self {
            Self::Npm => "npm",
            Self::CratesIo => "crates.io",
            Self::PyPi => "pypi",
            Self::GoProxy => "go-proxy",
            Self::Chocolatey => "chocolatey",
            Self::NodeJs => "nodejs",
            Self::GoReleases => "go-releases",
            Self::EndOfLife => "endoflife",
            Self::Osv => "osv",
            Self::GitHub => "github",
            Self::Steward => "steward",
            Self::StewardPackage => "steward-package",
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
            Self::Chocolatey => "community.chocolatey.org",
            Self::NodeJs => "nodejs.org",
            Self::GoReleases => "go.dev",
            Self::EndOfLife => "endoflife.date",
            Self::Osv => "api.osv.dev",
            Self::GitHub => "api.github.com",
            Self::Steward | Self::StewardPackage => "github.com",
        }
    }

    /// Name for people.
    pub fn title(self) -> &'static str {
        match self {
            Self::Npm => "npm registry",
            Self::CratesIo => "crates.io index",
            Self::PyPi => "PyPI",
            Self::GoProxy => "Go module proxy",
            Self::Chocolatey => "Chocolatey community repository",
            Self::NodeJs => "Node.js release index",
            Self::GoReleases => "Go release list",
            Self::EndOfLife => "endoflife.date",
            Self::Osv => "OSV.dev",
            Self::GitHub => "GitHub releases",
            Self::Steward => "steward's own releases",
            Self::StewardPackage => "steward's release files",
        }
    }

    /// Hosts a redirect may lead to besides [`Self::host`]. GitHub serves release files from a
    /// host of their own (traced on 2026-12-18: `github.com/.../releases/latest/download/X` to
    /// `github.com/.../releases/download/vX.Y.Z/X` to `release-assets.githubusercontent.com`).
    pub fn redirect_hosts(self) -> &'static [&'static str] {
        match self {
            Self::Steward | Self::StewardPackage => &[steward::RELEASE_ASSETS],
            _ => &[],
        }
    }

    /// The registry that serves an ecosystem, with the scheme its versions use.
    pub fn registry(ecosystem: &str) -> Option<(Self, Scheme)> {
        match ecosystem {
            ecosystem::NPM => Some((Self::Npm, Scheme::Semver)),
            ecosystem::CRATES_IO => Some((Self::CratesIo, Scheme::Semver)),
            ecosystem::PYPI => Some((Self::PyPi, Scheme::Pep440)),
            ecosystem::GO => Some((Self::GoProxy, Scheme::Go)),
            ecosystem::CHOCOLATEY => Some((Self::Chocolatey, Scheme::Dotted)),
            _ => None,
        }
    }

    /// The one public document this source is, for the sources that are one. Asking for it
    /// names no package and no version: everybody gets the same answer.
    pub fn document(self) -> Option<&'static str> {
        match self {
            Self::NodeJs => Some("https://nodejs.org/dist/index.json"),
            Self::GoReleases => Some("https://go.dev/dl/?mode=json"),
            Self::EndOfLife => Some("https://endoflife.date/api/v1/products/full"),
            _ => None,
        }
    }

    /// Shortest time between the starts of two requests. Chocolatey's community repository
    /// gets at most 10 per minute (ADR-022).
    pub fn interval(self) -> Duration {
        Duration::from_secs(if self == Self::Chocolatey { 6 } else { 1 })
    }

    /// Requests one check may make, retries included. GitHub answers 60 per hour and address
    /// without an account, and other programs on the machine use them too.
    pub fn max_requests(self) -> u32 {
        if self == Self::GitHub { 30 } else { u32::MAX }
    }

    /// Largest accepted response body, after decompression. Measured on 2026-12-17: 26 MB for
    /// `npm` itself (npm states release dates only in its full package document) and 6.3 MB
    /// for `ruff` on PyPI, which grows with every release. steward's feed is a few KiB.
    pub fn max_body(self) -> usize {
        match self {
            Self::Npm => 64 << 20,
            Self::PyPi => 32 << 20,
            Self::Steward => 64 << 10,
            Self::StewardPackage => 128 << 20,
            _ => 8 << 20,
        }
    }

    /// Longest time for one request, body included. npm's documents are the largest: 6.6 MB
    /// compressed for `npm` itself. A release file of steward can take minutes on a slow line.
    pub fn timeout(self) -> Duration {
        Duration::from_secs(match self {
            Self::Npm => 120,
            Self::StewardPackage => 600,
            _ => 30,
        })
    }

    /// How long an answer is used without asking again, unless the server allows longer. A day
    /// where answers change slowly or requests are scarce.
    pub fn ttl(self) -> Duration {
        Duration::from_secs(match self {
            Self::EndOfLife | Self::Chocolatey | Self::GitHub => 24 * 3600,
            _ => 3600,
        })
    }

    /// Headers this source needs besides the common ones.
    fn headers(self) -> &'static [(&'static str, &'static str)] {
        match self {
            // Documented on proxy.golang.org. Without it the proxy asks the module's own host
            // about modules it has not cached.
            Self::GoProxy => &[("Disable-Module-Fetch", "true")],
            // https://docs.github.com/rest/about-the-rest-api/api-versions
            Self::GitHub => &[
                ("Accept", "application/vnd.github+json"),
                ("X-GitHub-Api-Version", "2022-11-28"),
            ],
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
    /// `x-ratelimit-remaining`: requests GitHub still answers in this hour.
    pub requests_left: Option<String>,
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
    /// The check was stopped, so the request was not sent.
    Stopped,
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
