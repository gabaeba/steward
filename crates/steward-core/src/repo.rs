//! What reading a registered repository finds (ADR-031): its projects, their packages and where
//! each came from. Holds no address, token, integrity hash or path from a lock file.

use serde::{Deserialize, Serialize};

/// The last reading of one repository, stored as JSON.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reading {
    pub projects: Vec<Project>,
    pub left_out: Vec<LeftOut>,
    /// The npm scopes (`@acme` of `@acme/x`) of the repository's own packages, and of those from a local
    /// folder or another registry, in lower case. Their packages can be private wherever they are used.
    pub own_scopes: Vec<String>,
    /// Those may not be all: a file that could name one was not read.
    pub scopes_unknown: bool,
}

/// A file or folder steward did not read, or read only in part, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftOut {
    /// Relative to the repository, `.` for all of it.
    pub file: String,
    pub why: String,
}

impl LeftOut {
    pub fn new(file: impl Into<String>, why: impl Into<String>) -> Self {
        Self {
            file: file.into(),
            why: why.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Manager {
    Cargo,
    Npm,
    Pnpm,
}

impl Manager {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cargo => "cargo",
            Self::Npm => "npm",
            Self::Pnpm => "pnpm",
        }
    }
}

/// One lock file and the folders it covers, or one manifest that no lock file covers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub manager: Manager,
    /// `.` or `a/b`, relative to the repository.
    pub dir: String,
    /// `None`: only what the manifest declares, so no package has a version.
    pub lock: Option<Lock>,
    /// The project's own packages, by folder relative to the repository.
    pub members: Vec<String>,
    pub packages: Vec<Package>,
    /// The lock file also covers a package from a local folder or a folder outside the repository. What
    /// no member asks for can be what that one needs.
    pub covers_others: bool,
    /// Folders of the repository that npm's or pnpm's lock file covers and whose `package.json` was not
    /// read: another repository inside this one, for example. What they ask for is theirs.
    pub unread: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lock {
    /// Relative to the repository.
    pub file: String,
    /// The version of the lock file's format.
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Package {
    pub name: String,
    pub version: Option<String>,
    pub origin: Origin,
    /// The members that ask for it themselves. Empty: only another package needs it.
    pub used_by: Vec<Use>,
}

/// The scope of an npm package's name, `@acme`.
pub fn scope(name: &str) -> Option<&str> {
    let (scope, _) = name.split_once('/')?;
    scope.starts_with('@').then_some(scope)
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Use {
    /// The member's folder, as in [`Project::members`].
    pub member: String,
    pub kind: UseKind,
    /// The declared version range. `None` when there is none, or it is not a plain range.
    pub requirement: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UseKind {
    Normal,
    Dev,
    Build,
    Optional,
}

impl UseKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Dev => "dev",
            Self::Build => "build",
            Self::Optional => "optional",
        }
    }
}

/// Where a package came from. Only [`Origin::Public`] was proven to be the ecosystem's public
/// registry; whatever is unclear is something else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Public,
    Unnamed,
    Registry,
    Git,
    Url,
    Path,
}

impl Origin {
    pub fn text(self) -> &'static str {
        match self {
            Self::Public => "public registry",
            Self::Unnamed => "registry not known",
            Self::Registry => "another registry",
            Self::Git => "git",
            Self::Url => "a download address",
            Self::Path => "a local folder",
        }
    }
}
