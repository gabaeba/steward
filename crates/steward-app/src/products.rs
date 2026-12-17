//! Which installed components are runtimes whose release lines online sources describe, and
//! under which name. Pure tables; nothing here is guessed from a package name.

use std::cmp::Ordering;

use steward_core::evidence::{Lines, ReleaseLine};
use steward_core::version::{Scheme, compare};
use steward_core::{Component, OsInfo, ecosystem};
use steward_discovery::tools;
use steward_online::Source;

use crate::check::Topic;

/// An installed runtime or operating system as endoflife.date knows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Product {
    /// endoflife.date's id.
    pub name: &'static str,
    /// The installed version as release lines are named: `8.0.501` for Java's `1.8.0_501`.
    pub version: String,
    /// The vendor's own list of releases, where steward reads one.
    pub releases: Option<Source>,
    /// How its versions compare. `None`: the listed releases are numbered differently from the
    /// installed version.
    pub scheme: Option<Scheme>,
    /// Every release ends the one before, so a later line is an ordinary update. True for
    /// Rust, whose lines are its minor versions.
    pub one_line: bool,
}

impl Product {
    fn new(name: &'static str, version: &str) -> Self {
        Self {
            name,
            version: version.to_string(),
            releases: None,
            scheme: Some(Scheme::Dotted),
            one_line: false,
        }
    }

    /// What a source is asked for: its versions, or only how long they are supported.
    pub fn topic(&self, source: Source) -> Topic {
        let only_support = self.releases.is_some() || self.scheme.is_none();
        if source == Source::EndOfLife && only_support {
            Topic::Support
        } else {
            Topic::Versions
        }
    }

    /// Where its release lines are described, the vendor's list first.
    pub fn sources(&self) -> impl Iterator<Item = Source> {
        self.releases.into_iter().chain([Source::EndOfLife])
    }

    /// Its release line. Windows releases that ended for every edition at once have no edition
    /// in their name (`10-22h2`).
    pub fn line<'a>(&self, lines: &'a Lines) -> Option<&'a ReleaseLine> {
        lines.line_of(&self.version).or_else(|| {
            let release = self.version.strip_suffix(['w', 'e'])?.strip_suffix('-')?;
            lines.line_of(release)
        })
    }

    /// Compares two versions, listed or installed.
    pub fn compare(&self, a: &str, b: &str) -> Option<Ordering> {
        compare(self.scheme?, &self.read(a), &self.read(b))
    }

    /// A listed version in the form of [`Product::version`].
    fn read(&self, listed: &str) -> String {
        if self.name.contains("jdk") || self.name == "eclipse-temurin" {
            java(listed)
        } else {
            listed.to_string()
        }
    }
}

/// The runtime a component is, or why it is not asked about. `None`: not a runtime steward
/// knows.
pub fn runtime(c: &Component) -> Option<Result<Product, String>> {
    let version = c.version.as_deref().unwrap_or_default();
    let product = |name| Some(Ok(Product::new(name, version)));
    // Betas and nightlies have SemVer pre-releases.
    let rust = || {
        Some(Ok(Product {
            scheme: Some(Scheme::Semver),
            one_line: true,
            ..Product::new("rust", version)
        }))
    };
    let go = || {
        Some(Ok(Product {
            releases: Some(Source::GoReleases),
            ..Product::new("go", version)
        }))
    };
    match c.ecosystem.as_deref() {
        Some(ecosystem::RUSTUP) => return rust(),
        // `go` and `gofmt` themselves. A user's own program built without a module is listed
        // with the version of the Go that built it too.
        Some(ecosystem::GO)
            if c.scheme == Some(Scheme::Dotted)
                && c.package_id
                    .as_deref()
                    .is_some_and(|p| p.starts_with("cmd/")) =>
        {
            return go();
        }
        None if c.source == tools::SOURCE => {}
        _ => return None,
    }
    if !matches!(
        c.name.as_str(),
        "node" | "go" | "python" | "python3" | "rustc" | "dotnet" | "java"
    ) {
        return None;
    }
    // A distribution fixes its own builds without changing to a newer upstream release.
    if c.install_hint.as_deref() == Some("system-package") {
        return Some(Err(
            "runtimes the operating system maintains itself: its own packages are checked instead"
                .into(),
        ));
    }
    match c.name.as_str() {
        "node" => Some(Ok(Product {
            releases: Some(Source::NodeJs),
            ..Product::new("nodejs", version)
        })),
        "go" => go(),
        "rustc" => rust(),
        // `dotnet --version` is the SDK's version; the listed ones are the runtime's.
        "dotnet" => Some(Ok(Product {
            scheme: None,
            ..Product::new("dotnet", version)
        })),
        "java" => Some(java_build(c.publisher.as_deref(), version)),
        _ if c.publisher.is_some() => Some(Err("implementations of Python besides CPython".into())),
        _ => product("python"),
    }
}

/// Every vendor supports its builds of Java for its own time.
fn java_build(vendor: Option<&str>, version: &str) -> Result<Product, String> {
    // Corretto and Zulu are listed under version numbers of their own.
    let (name, numbered_alike) = match vendor {
        Some("Oracle") => ("oracle-jdk", true),
        Some("Eclipse Temurin") => ("eclipse-temurin", true),
        Some("Microsoft") => ("microsoft-build-of-openjdk", true),
        Some("Amazon Corretto") => ("amazon-corretto", false),
        Some("Azul Zulu") => ("azul-zulu", false),
        _ => return Err("Java builds whose vendor the scan does not know".into()),
    };
    Ok(Product {
        scheme: numbered_alike.then_some(Scheme::Dotted),
        ..Product::new(name, &java(version))
    })
}

/// `1.8.0_501`, `8u511b33` and `8u514-b01` as `8.0.501`, `8.0.511` and `8.0.514`. Of a later
/// Java the four numbers every vendor shares, without the build: `21.0.13.1` of `21.0.13.1+2`,
/// `21.0.13.0` of Oracle's `21.0.13.0.3`, a later build of the same release.
fn java(v: &str) -> String {
    let update = v.strip_prefix("1.8.0_").or_else(|| v.strip_prefix("8u"));
    if let Some(u) = update {
        let digits = u.find(|c: char| !c.is_ascii_digit()).unwrap_or(u.len());
        return format!("8.0.{}", &u[..digits]);
    }
    let v = v.split('+').next().unwrap_or(v);
    v.split('.').take(4).collect::<Vec<_>>().join(".")
}

/// The operating system's product and release line. `None` when steward cannot tell which
/// line it is: a wrong one would give a wrong date.
pub fn os(os: &OsInfo) -> Option<Product> {
    let version = os.version.as_deref()?;
    let unnumbered = |name, version: &str| {
        Some(Product {
            scheme: None,
            ..Product::new(name, version)
        })
    };
    match os.family.as_str() {
        "macos" => Some(Product::new("macos", version)),
        "windows" => {
            let (major, edition) = os.name.strip_prefix("Windows ")?.split_once(' ')?;
            // Microsoft supports Home and Pro for a shorter time than Enterprise and
            // Education. Long-term and IoT editions have dates of their own.
            let is = |words: &[&str]| edition.split(' ').any(|w| words.contains(&w));
            let line = if !matches!(major, "10" | "11") || is(&["LTSC", "LTSB", "IoT"]) {
                return None;
            } else if is(&["Home", "Pro"]) {
                "w"
            } else if is(&["Enterprise", "Education"]) {
                "e"
            } else {
                return None;
            };
            let release = version.to_ascii_lowercase();
            unnumbered("windows", &format!("{major}-{release}-{line}"))
        }
        // Distributions whose `VERSION_ID` is a line on endoflife.date or starts with one.
        "linux" => {
            let name = match os.distro_id.as_deref()? {
                "ubuntu" => "ubuntu",
                "debian" => "debian",
                "fedora" => "fedora",
                "linuxmint" => "linuxmint",
                "rhel" => "rhel",
                "almalinux" => "almalinux",
                "rocky" => "rocky-linux",
                "alpine" => "alpine-linux",
                "opensuse-leap" => "opensuse",
                _ => return None,
            };
            unnumbered(name, version)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

    use super::*;
    use steward_core::ComponentKind;

    fn tool(name: &str, version: &str) -> Component {
        Component {
            key: format!("tool:{name}"),
            kind: ComponentKind::Tool,
            name: name.into(),
            version: Some(version.into()),
            source: tools::SOURCE.into(),
            install_hint: None,
            location: None,
            canonical: None,
            publisher: None,
            ecosystem: None,
            package_id: None,
            package_version: None,
            scheme: Some(Scheme::Dotted),
            candidate: None,
        }
    }

    #[test]
    fn java_versions_compare_across_their_spellings() {
        let mut c = tool("java", "1.8.0_501");
        assert!(
            runtime(&c).unwrap().is_err(),
            "not guessed without a vendor"
        );
        for (vendor, installed, listed, newer) in [
            ("Oracle", "1.8.0_501", "8u511b33", true),
            ("Oracle", "1.8.0_511", "8u511b33", false),
            ("Oracle", "21.0.5", "21.0.13.0.3", true),
            ("Oracle", "21.0.13", "21.0.13.0.3", false),
            ("Oracle", "26.0.2", "26.0.2.1", true),
            ("Eclipse Temurin", "1.8.0_472", "8u514-b01", true),
            ("Eclipse Temurin", "21.0.13.1", "21.0.13.1+2", false),
        ] {
            (c.publisher, c.version) = (Some(vendor.into()), Some(installed.into()));
            let p = runtime(&c).unwrap().unwrap();
            let order = p.compare(listed, &p.version).unwrap();
            assert_eq!(order.is_gt(), newer, "{vendor} {installed} {listed}");
        }
        (c.publisher, c.version) = (Some("Amazon Corretto".into()), Some("21.0.13.1".into()));
        let corretto = runtime(&c).unwrap().unwrap();
        assert_eq!(
            corretto.compare("21.0.13.1.2", &corretto.version),
            None,
            "the same Java, not a newer one"
        );
    }

    #[test]
    fn only_runtimes_the_user_maintains_are_asked_about() {
        let name = |c: &Component| runtime(c).map(|r| r.map(|p| p.name));
        assert_eq!(name(&tool("node", "24.19.0")), Some(Ok("nodejs")));
        assert_eq!(name(&tool("python3", "3.13.15")), Some(Ok("python")));
        assert_eq!(name(&tool("git", "2.55.0")), None);
        let mut distro = tool("go", "1.26.8");
        distro.install_hint = Some("system-package".into());
        assert!(matches!(name(&distro), Some(Err(_))));
        // A package called like a runtime is not the runtime.
        let mut npm = tool("node", "24.0.0");
        (npm.source, npm.ecosystem) = ("packages.npm".into(), Some("npm".into()));
        assert_eq!(name(&npm), None);
        let mut gopls = tool("gopls", "v0.23.0");
        (gopls.ecosystem, gopls.scheme) = (Some("go".into()), Some(Scheme::Go));
        assert_eq!(name(&gopls), None);
        let mut own = gopls.clone();
        (own.scheme, own.version) = (Some(Scheme::Dotted), Some("1.22.0".into()));
        own.package_id = Some("command-line-arguments".into());
        assert_eq!(name(&own), None, "a program somebody built with Go 1.22");
        own.package_id = Some("cmd/gofmt".into());
        assert_eq!(name(&own), Some(Ok("go")), "a program of Go itself");
        let mut pypy = tool("python3", "3.11.13");
        pypy.publisher = Some("PyPy".into());
        assert!(matches!(name(&pypy), Some(Err(_))));

        let beta = runtime(&tool("rustc", "1.100.0-beta.3")).unwrap().unwrap();
        assert_eq!(
            beta.compare("1.100.1", &beta.version),
            Some(Ordering::Greater)
        );
    }

    #[test]
    fn operating_systems_map_to_one_line_or_none() {
        let info = |family: &str, name: &str, version: &str, id: Option<&str>| OsInfo {
            family: family.into(),
            name: name.into(),
            version: Some(version.into()),
            distro_id: id.map(str::to_string),
            ..OsInfo::default()
        };
        for (os_info, want) in [
            (
                info("windows", "Windows 11 Pro", "26H2", None),
                Some(("windows", "11-26h2-w")),
            ),
            (
                info("windows", "Windows 11 Home", "24H2", None),
                Some(("windows", "11-24h2-w")),
            ),
            (
                info("windows", "Windows 11 Pro Education", "26H2", None),
                Some(("windows", "11-26h2-w")),
            ),
            (
                info("windows", "Windows 11 Enterprise", "26H2", None),
                Some(("windows", "11-26h2-e")),
            ),
            (
                info("windows", "Windows 11 IoT Enterprise LTSC", "24H2", None),
                None,
            ),
            (
                info("windows", "Windows 11 Enterprise LTSC", "24H2", None),
                None,
            ),
            (
                info("windows", "Windows Server 2025 Datacenter", "24H2", None),
                None,
            ),
            (
                info("macos", "macOS", "26.7.3", None),
                Some(("macos", "26.7.3")),
            ),
            (
                info("linux", "Ubuntu 26.04.1 LTS", "26.04", Some("ubuntu")),
                Some(("ubuntu", "26.04")),
            ),
            (info("linux", "Ubuntu 26.04.1 LTS", "26.04", None), None),
            (info("linux", "Arch Linux", "20261201", Some("arch")), None),
        ] {
            let got = os(&os_info);
            let got = got.as_ref().map(|p| (p.name, p.version.as_str()));
            assert_eq!(got, want, "{}", os_info.name);
        }
    }
}
