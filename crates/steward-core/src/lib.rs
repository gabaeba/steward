//! Domain types shared by discovery, storage and the CLI. No OS or IO access.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub mod config;
pub mod diff;
pub mod evidence;
pub mod findings;
pub mod history;
pub mod linediff;
pub mod project;
pub mod range;
pub mod repo;
pub mod specifiers;
pub mod text;
pub mod version;
pub mod wslconf;

use text::{clean, clean_opt};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvKind {
    Host,
    Wsl,
}

/// A physical or virtual machine. `id` is a salted hash; the raw platform id is never stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Machine {
    pub id: String,
    /// False when the id was derived from the hostname because no platform id was readable.
    pub identity_stable: bool,
    pub hostname: Option<String>,
    pub hardware: Hardware,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Hardware {
    pub cpu_brand: Option<String>,
    pub physical_cores: Option<usize>,
    pub logical_cpus: Option<usize>,
    pub total_memory_bytes: Option<u64>,
}

/// A place software is installed into: the host OS or one WSL distro.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Environment {
    pub id: String,
    pub machine_id: String,
    pub kind: EnvKind,
    pub name: String,
    pub attributes: BTreeMap<String, String>,
}

impl Environment {
    pub fn host(machine_id: &str) -> Self {
        Self::new(machine_id, EnvKind::Host, "host")
    }

    pub fn wsl(machine_id: &str, distro: &str) -> Self {
        Self::new(machine_id, EnvKind::Wsl, distro)
    }

    fn new(machine_id: &str, kind: EnvKind, name: &str) -> Self {
        let id = match kind {
            EnvKind::Host => format!("{machine_id}:host"),
            EnvKind::Wsl => format!("{machine_id}:wsl:{name}"),
        };
        Self {
            id,
            machine_id: machine_id.to_string(),
            kind,
            name: name.to_string(),
            attributes: BTreeMap::new(),
        }
    }

    /// CLI selector: `host` or `wsl:<distro>`.
    pub fn selector(&self) -> String {
        match self.kind {
            EnvKind::Host => "host".to_string(),
            EnvKind::Wsl => format!("wsl:{}", self.name),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OsInfo {
    /// `windows`, `macos` or `linux`.
    pub family: String,
    pub name: String,
    pub version: Option<String>,
    pub build: Option<String>,
    pub kernel: Option<String>,
    pub arch: Option<String>,
    /// Linux: `ID` from os-release (`ubuntu`, `debian`), which decides whose security
    /// advisories apply. `None` elsewhere and in scans made before it was recorded.
    #[serde(default)]
    pub distro_id: Option<String>,
}

impl OsInfo {
    pub fn display(&self) -> String {
        let mut s = self.name.clone();
        if let Some(v) = &self.version
            && !s.contains(v.as_str())
        {
            s.push(' ');
            s.push_str(v);
        }
        if let Some(b) = &self.build {
            s.push_str(&format!(" (build {b})"));
        }
        s
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityStatus {
    Available,
    Unavailable,
    Unsupported,
    Failed,
    Skipped,
}

impl CapabilityStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Available => "available",
            Self::Unavailable => "unavailable",
            Self::Unsupported => "unsupported",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
        }
    }
}

/// What one adapter could and could not do during a scan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capability {
    pub id: String,
    pub status: CapabilityStatus,
    pub detail: Option<String>,
    /// Set for capabilities that produce components; such capabilities are diff sources.
    pub item_count: Option<usize>,
    pub duration_ms: u64,
}

impl Capability {
    pub fn new(id: impl Into<String>, status: CapabilityStatus) -> Self {
        Self {
            id: id.into(),
            status,
            detail: None,
            item_count: None,
            duration_ms: 0,
        }
    }

    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn items(mut self, count: usize) -> Self {
        self.item_count = Some(count);
        self
    }

    pub fn took(mut self, started: std::time::Instant) -> Self {
        self.duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComponentKind {
    Tool,
    PackageManager,
    App,
    Package,
}

impl ComponentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tool => "tool",
            Self::PackageManager => "package_manager",
            Self::App => "app",
            Self::Package => "package",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.replace('-', "_").as_str() {
            "tool" => Some(Self::Tool),
            "package_manager" => Some(Self::PackageManager),
            "app" => Some(Self::App),
            "package" => Some(Self::Package),
            _ => None,
        }
    }
}

/// Ecosystem ids stored with components (ADR-020).
pub mod ecosystem {
    /// dpkg packages (Debian, Ubuntu). The package id is the source package.
    pub const DEB: &str = "deb";
    pub const RPM: &str = "rpm";
    pub const PACMAN: &str = "pacman";
    pub const FLATPAK: &str = "flatpak";
    pub const SNAP: &str = "snap";
    /// The package id is the uninstall registry subkey.
    pub const WINDOWS_REGISTRY: &str = "windows-registry";
    /// The package id is `CFBundleIdentifier`.
    pub const MACOS_BUNDLE: &str = "macos-bundle";
    /// npm and pnpm globals. The package id is the package name.
    pub const NPM: &str = "npm";
    /// `cargo install` crates from the registry. The package id is the crate name.
    pub const CRATES_IO: &str = "crates.io";
    /// pip user installs and uv tools. The package id is the PEP 503 normalized name.
    pub const PYPI: &str = "pypi";
    /// Go binaries. The package id is the main module path.
    pub const GO: &str = "go";
    /// rustup toolchains. The package id is the toolchain name.
    pub const RUSTUP: &str = "rustup";
    /// Chocolatey packages. The package id is the package name.
    pub const CHOCOLATEY: &str = "chocolatey";
    /// Actions and reusable workflows of GitHub Actions, only in repositories. The package id is `owner/repository`.
    pub const GITHUB_ACTIONS: &str = "github-actions";
    /// Container images, only in repositories. No source is asked about them.
    pub const DOCKER: &str = "docker";
}

/// A newer version the environment's package manager already knows about, read from its
/// metadata on disk during a scan (ADR-019). Never fetched from the network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateVersion {
    pub version: String,
    /// Where the manager would install it from, such as `Ubuntu:26.04/resolute-updates`.
    pub origin: Option<String>,
    /// When the metadata that names this version was last refreshed.
    pub as_of_ms: Option<i64>,
}

/// One installed thing. `key` identifies the install across scans of the same environment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Component {
    pub key: String,
    pub kind: ComponentKind,
    pub name: String,
    pub version: Option<String>,
    /// Id of the capability that produced it.
    pub source: String,
    /// Inferred from the path, never confirmed with the package manager.
    pub install_hint: Option<String>,
    pub location: Option<String>,
    /// Path with links resolved, when it differs from `location`.
    pub canonical: Option<String>,
    pub publisher: Option<String>,
    /// One of [`ecosystem`]; `None` for tools found on the search path.
    pub ecosystem: Option<String>,
    /// The ecosystem's own id for the package (ADR-020).
    pub package_id: Option<String>,
    /// Version of `package_id` when it differs from `version`: the Debian source version,
    /// which advisories use. `None` means `version` applies.
    pub package_version: Option<String>,
    /// How versions compare; `None` means they are never compared.
    pub scheme: Option<version::Scheme>,
    /// Update candidate known offline; [`diff`] never compares it.
    pub candidate: Option<CandidateVersion>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Notice,
    Warning,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Notice => "notice",
            Self::Warning => "warning",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub id: String,
    pub severity: Severity,
    pub summary: String,
    pub items: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskInfo {
    pub mount: String,
    pub fs: String,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub removable: bool,
    /// Space in use as `df` reports it (WSL distros). Not total minus available, which also
    /// counts blocks reserved for root. `None` where not measured (host disks, older scans).
    #[serde(default)]
    pub used_bytes: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Resources {
    pub memory_available_bytes: Option<u64>,
    pub swap_total_bytes: Option<u64>,
    pub swap_used_bytes: Option<u64>,
    pub uptime_secs: Option<u64>,
    pub load_average: Option<[f64; 3]>,
    pub disks: Vec<DiskInfo>,
    /// Size of the WSL distro's virtual disk file on the Windows host.
    pub wsl_vhdx_bytes: Option<u64>,
}

/// A PATH (or search-order) entry as seen by discovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathEntry {
    pub dir: String,
    pub exists: bool,
}

/// How the tools of a scan were looked for: what comparing a project with it needs besides the tools.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSearch {
    /// Keys of the tools whose folder is on the search path. The others are in folders of version managers.
    pub on_path: Vec<String>,
    /// Names of tools of which one was found that did not answer its version probe.
    pub no_answer: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScanReport {
    pub environment: Environment,
    pub started_at_ms: i64,
    pub duration_ms: u64,
    pub os: Option<OsInfo>,
    pub resources: Resources,
    pub capabilities: Vec<Capability>,
    pub components: Vec<Component>,
    pub findings: Vec<Finding>,
    /// `None` when tools could not be looked for, and in scans made before it was recorded.
    #[serde(default)]
    pub tool_search: Option<ToolSearch>,
}

impl ScanReport {
    pub fn capability(&self, id: &str) -> Option<&Capability> {
        self.capabilities.iter().find(|c| c.id == id)
    }

    /// Strips control and bidi characters from every string that came from outside the process.
    pub fn sanitize(&mut self) {
        let env = &mut self.environment;
        env.name = clean(&env.name);
        env.attributes = std::mem::take(&mut env.attributes)
            .into_iter()
            .map(|(k, v)| (clean(&k), clean(&v)))
            .collect();
        if let Some(os) = &mut self.os {
            os.name = clean(&os.name);
            for f in [
                &mut os.version,
                &mut os.build,
                &mut os.kernel,
                &mut os.arch,
                &mut os.distro_id,
            ] {
                *f = clean_opt(f.take());
            }
        }
        for d in &mut self.resources.disks {
            d.mount = clean(&d.mount);
            d.fs = clean(&d.fs);
        }
        for c in &mut self.capabilities {
            c.detail = clean_opt(c.detail.take());
        }
        for c in &mut self.components {
            c.key = clean(&c.key);
            c.name = clean(&c.name);
            for f in [
                &mut c.version,
                &mut c.install_hint,
                &mut c.location,
                &mut c.canonical,
                &mut c.publisher,
                &mut c.ecosystem,
                &mut c.package_id,
                &mut c.package_version,
            ] {
                *f = clean_opt(f.take());
            }
            if let Some(cand) = &mut c.candidate {
                cand.version = clean(&cand.version);
                cand.origin = clean_opt(cand.origin.take());
            }
        }
        for f in &mut self.findings {
            f.summary = clean(&f.summary);
            f.items = f.items.iter().map(|i| clean(i)).collect();
        }
        if let Some(s) = &mut self.tool_search {
            for text in s.on_path.iter_mut().chain(&mut s.no_answer) {
                *text = clean(text);
            }
        }
    }
}

impl Machine {
    pub fn sanitize(&mut self) {
        self.hostname = clean_opt(self.hostname.take());
        self.hardware.cpu_brand = clean_opt(self.hardware.cpu_brand.take());
    }
}
