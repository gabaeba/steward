//! Globally installed language packages (npm, pnpm, cargo, pip, uv, Go, rustup), listed
//! offline by each manager the tools probe found. Parsers are pure functions over the
//! manager's output; one failed listing fails only its manager's capability.

use std::collections::{BTreeMap, HashSet};
use std::time::Instant;

use serde::Deserialize;
use serde::de::{DeserializeOwned, IgnoredAny};
use steward_core::text::extract_version;
use steward_core::version::Scheme;
use steward_core::{Capability, CapabilityStatus, Component, ComponentKind, ecosystem};

use crate::exec::{CommandOutput, Exec, sh};
use crate::tools::{self, OWN_DIR_FIRST_SCRIPT};

pub const NPM: &str = "packages.npm";
pub const PNPM: &str = "packages.pnpm";
pub const CARGO: &str = "packages.cargo";
pub const PIP: &str = "packages.pip";
pub const UV: &str = "packages.uv";
pub const PIPX: &str = "packages.pipx";
pub const GO: &str = "packages.go";
pub const RUSTUP: &str = "packages.rustup";

/// Every capability [`discover`] reports, in report order.
pub const CAPABILITIES: [&str; 8] = [NPM, PNPM, CARGO, PIP, UV, PIPX, GO, RUSTUP];

pub const NPM_ARGS: &[&str] = &["ls", "-g", "--json", "--depth=0"];
pub const PNPM_ARGS: &[&str] = &["ls", "-g", "--json"];
pub const CARGO_ARGS: &[&str] = &["install", "--list"];
pub const PIP_ARGS: &[&str] = &[
    "list",
    "--user",
    "--format=json",
    "--disable-pip-version-check",
    "--no-input",
];
pub const UV_ARGS: &[&str] = &["tool", "list", "--show-paths", "--show-version-specifiers"];
pub const PIPX_ARGS: &[&str] = &["list", "--json"];
pub const GO_ENV_ARGS: &[&str] = &[
    "env",
    "-json",
    "GOBIN",
    "GOPATH",
    "GOROOT",
    "GOPRIVATE",
    "GONOPROXY",
];
pub const RUSTUP_ARGS: &[&str] = &["toolchain", "list", "-v"];
/// Exits 0 when `$1` is a directory.
pub const DIR_EXISTS_SCRIPT: &str = r#"[ -d "$1" ]"#;

/// Lists the packages of every manager in `tools` (the tool components that probed
/// successfully, in search order). `unix` is true for Linux, macOS and WSL, where each
/// command runs with the manager's own directory first on PATH.
pub async fn discover<E: Exec>(
    exec: &E,
    tools: &[Component],
    unix: bool,
) -> (Vec<Capability>, Vec<Component>) {
    let (a, b, c, d, e, x, f, g) = tokio::join!(
        npm(exec, tools, unix),
        pnpm(exec, tools, unix),
        cargo(exec, tools, unix),
        pip(exec, tools, unix),
        uv(exec, tools, unix),
        pipx(exec, tools, unix),
        go(exec, tools, unix),
        rustup(exec, tools, unix),
    );
    let mut caps = Vec::new();
    let mut comps = Vec::new();
    for (cap, list) in [a, b, c, d, e, x, f, g] {
        caps.push(cap);
        comps.extend(list);
    }
    (caps, comps)
}

pub(crate) type Outcome = (Capability, Vec<Component>);

/// Locations of the probed tools named `name`, in search order.
pub(crate) fn installs<'a>(tools: &'a [Component], name: &str) -> Vec<&'a str> {
    tools
        .iter()
        .filter(|c| c.source == tools::SOURCE && c.name == name)
        .filter_map(|c| c.location.as_deref())
        .collect()
}

pub(crate) fn unavailable(id: &str, tool: &str) -> Outcome {
    (
        Capability::new(id, CapabilityStatus::Unavailable).detail(format!("{tool} not found")),
        vec![],
    )
}

async fn run<E: Exec>(
    exec: &E,
    unix: bool,
    program: &str,
    args: &[&str],
) -> Result<CommandOutput, String> {
    let r = if unix {
        let mut argv = vec![tools::own_dir(program), program];
        argv.extend_from_slice(args);
        sh(exec, OWN_DIR_FIRST_SCRIPT, &argv).await
    } else {
        exec.run(program, args).await
    };
    r.map_err(|e| e.to_string())
}

/// Stdout of a run that must exit 0.
pub(crate) async fn stdout<E: Exec>(
    exec: &E,
    unix: bool,
    program: &str,
    args: &[&str],
) -> Result<String, String> {
    let o = run(exec, unix, program, args).await?;
    if o.success() {
        Ok(o.stdout_text())
    } else {
        Err(o.failure())
    }
}

/// The packages one manager install lists, with the command, own-dir-first script and parser
/// the scan uses, so a check before and after a maintenance action reads exactly what a scan
/// reads. `manager` is `npm`, `pipx` or `uv`; `program` is the manager install the scan found.
pub async fn list<E: Exec>(
    exec: &E,
    unix: bool,
    manager: &str,
    program: &str,
) -> Result<Vec<Component>, String> {
    match manager {
        // npm exits 1 when it reports problems but still prints the listing.
        "npm" => {
            let o = run(exec, unix, program, NPM_ARGS).await?;
            match parse_npm(&o.stdout_text(), program) {
                Ok((comps, _)) => Ok(comps),
                Err(_) if !o.success() => Err(o.failure()),
                Err(e) => Err(e),
            }
        }
        "pipx" => parse_pipx(&stdout(exec, unix, program, PIPX_ARGS).await?),
        "uv" => parse_uv(&stdout(exec, unix, program, UV_ARGS).await?),
        other => Err(format!("no listing for {other}")),
    }
}

/// What one manager's listings produced.
#[derive(Default)]
pub(crate) struct Listing {
    components: Vec<Component>,
    notes: Vec<String>,
    failures: Vec<String>,
}

impl Listing {
    /// Records one listing by `manager`. Components without a location get the manager's.
    pub(crate) fn add(&mut self, manager: &str, result: Result<Vec<Component>, String>) {
        match result {
            Ok(mut comps) => {
                for c in &mut comps {
                    c.location.get_or_insert_with(|| manager.to_string());
                }
                self.notes
                    .push(format!("{manager}: {} listed", comps.len()));
                self.components.extend(comps);
            }
            Err(e) => self.failures.push(format!("{manager}: {e}")),
        }
    }

    /// `failed` when any listing failed; the components of the others are still returned.
    pub(crate) fn finish(self, id: &str, t: Instant) -> Outcome {
        let cap = if self.failures.is_empty() {
            Capability::new(id, CapabilityStatus::Available).items(self.components.len())
        } else {
            Capability::new(id, CapabilityStatus::Failed)
        };
        let detail: Vec<String> = self.failures.into_iter().chain(self.notes).collect();
        let cap = if detail.is_empty() {
            cap
        } else {
            cap.detail(detail.join("; "))
        };
        (cap.took(t), self.components)
    }
}

async fn npm<E: Exec>(exec: &E, tools: &[Component], unix: bool) -> Outcome {
    let t = Instant::now();
    let found = installs(tools, "npm");
    if found.is_empty() {
        return unavailable(NPM, "npm");
    }
    let mut l = Listing::default();
    for npm in found {
        // npm exits 1 when it reports problems but still prints the listing.
        let r = match run(exec, unix, npm, NPM_ARGS).await {
            Ok(o) => match parse_npm(&o.stdout_text(), npm) {
                Ok((comps, problems)) => {
                    if problems > 0 {
                        l.notes
                            .push(format!("{npm}: npm reported {problems} problem(s)"));
                    }
                    Ok(comps)
                }
                Err(_) if !o.success() => Err(o.failure()),
                Err(e) => Err(e),
            },
            Err(e) => Err(e),
        };
        l.add(npm, r);
    }
    l.finish(NPM, t)
}

async fn pnpm<E: Exec>(exec: &E, tools: &[Component], unix: bool) -> Outcome {
    let t = Instant::now();
    let found = installs(tools, "pnpm");
    if found.is_empty() {
        return unavailable(PNPM, "pnpm");
    }
    let mut l = Listing::default();
    let mut seen = HashSet::new();
    for pnpm in found {
        let r = stdout(exec, unix, pnpm, PNPM_ARGS)
            .await
            .and_then(|s| parse_pnpm(&s));
        // Two pnpm executables can share one global directory: keep its packages once.
        let r = r.map(|mut comps| {
            comps.retain(|c| seen.insert(c.key.clone()));
            comps
        });
        l.add(pnpm, r);
    }
    l.finish(PNPM, t)
}

async fn cargo<E: Exec>(exec: &E, tools: &[Component], unix: bool) -> Outcome {
    let t = Instant::now();
    // Every cargo binary of an environment reports the same CARGO_HOME.
    let Some(cargo) = installs(tools, "cargo").first().copied() else {
        return unavailable(CARGO, "cargo");
    };
    let mut l = Listing::default();
    let r = stdout(exec, unix, cargo, CARGO_ARGS)
        .await
        .and_then(|s| parse_cargo(&s));
    l.add(cargo, r);
    l.finish(CARGO, t)
}

async fn pip<E: Exec>(exec: &E, tools: &[Component], unix: bool) -> Outcome {
    let t = Instant::now();
    let parent = |p: &str| {
        p.rsplit_once(['/', '\\'])
            .map_or("", |(d, _)| d)
            .to_string()
    };
    let found: Vec<(&str, &str)> = tools
        .iter()
        .filter(|c| c.source == tools::SOURCE && (c.name == "pip" || c.name == "pip3"))
        .filter_map(|c| Some((c.name.as_str(), c.location.as_deref()?)))
        .collect();
    if found.is_empty() {
        return unavailable(PIP, "pip");
    }
    // One listing per directory: `pip` and `pip3` next to each other are one install.
    let mut dirs = Vec::new();
    let mut l = Listing::default();
    for &(_, loc) in &found {
        let dir = parent(loc);
        if dirs.contains(&dir) {
            continue;
        }
        let pip = found
            .iter()
            .find(|(n, p)| *n == "pip" && parent(p) == dir)
            .map_or(loc, |(_, p)| p);
        dirs.push(dir);
        let r = stdout(exec, unix, pip, PIP_ARGS)
            .await
            .and_then(|s| parse_pip(&s, pip));
        l.add(pip, r);
    }
    l.finish(PIP, t)
}

async fn uv<E: Exec>(exec: &E, tools: &[Component], unix: bool) -> Outcome {
    let t = Instant::now();
    // The tool directory is shared by every uv binary of an environment.
    let Some(uv) = installs(tools, "uv").first().copied() else {
        return unavailable(UV, "uv");
    };
    let mut l = Listing::default();
    let r = stdout(exec, unix, uv, UV_ARGS)
        .await
        .and_then(|s| parse_uv(&s));
    l.add(uv, r);
    l.finish(UV, t)
}

async fn pipx<E: Exec>(exec: &E, tools: &[Component], unix: bool) -> Outcome {
    let t = Instant::now();
    // PIPX_HOME is shared by every pipx binary of an environment.
    let Some(pipx) = installs(tools, "pipx").first().copied() else {
        return unavailable(PIPX, "pipx");
    };
    let mut l = Listing::default();
    let r = stdout(exec, unix, pipx, PIPX_ARGS)
        .await
        .and_then(|s| parse_pipx(&s));
    l.add(pipx, r);
    l.finish(PIPX, t)
}

async fn go<E: Exec>(exec: &E, tools: &[Component], unix: bool) -> Outcome {
    let t = Instant::now();
    let Some(go) = installs(tools, "go").first().copied() else {
        return unavailable(GO, "go");
    };
    let mut l = Listing::default();
    let (dir, private) = match stdout(exec, unix, go, GO_ENV_ARGS)
        .await
        .and_then(|s| Ok((go_bin_dir(&s, unix)?, go_private(&s)?)))
    {
        Ok(x) => x,
        Err(e) => {
            l.failures.push(format!("{go} env: {e}"));
            return l.finish(GO, t);
        }
    };
    let exists = if unix {
        match sh(exec, DIR_EXISTS_SCRIPT, &[&dir]).await {
            Ok(o) => match o.code {
                Some(0) => Ok(true),
                Some(1) => Ok(false),
                _ => Err(o.failure()),
            },
            Err(e) => Err(e.to_string()),
        }
    } else {
        Ok(std::path::Path::new(&dir).is_dir())
    };
    match exists {
        Ok(true) => {
            let r = stdout(exec, unix, go, &["version", "-m", &dir])
                .await
                .and_then(|s| parse_go_version_m(&s, &private));
            l.add(go, r);
        }
        Ok(false) => l.notes.push(format!("{dir} does not exist")),
        Err(e) => l.failures.push(format!("{dir}: {e}")),
    }
    l.finish(GO, t)
}

async fn rustup<E: Exec>(exec: &E, tools: &[Component], unix: bool) -> Outcome {
    let t = Instant::now();
    let Some(rustup) = installs(tools, "rustup").first().copied() else {
        return unavailable(RUSTUP, "rustup");
    };
    let mut l = Listing::default();
    let r = stdout(exec, unix, rustup, RUSTUP_ARGS)
        .await
        .and_then(|s| parse_rustup(&s));
    let r = match r {
        Ok(mut chains) => {
            // The toolchain's own compiler, not the rustup proxy.
            for c in &mut chains {
                let path = c.location.as_deref().unwrap_or_default();
                let rustc = if unix {
                    format!("{path}/bin/rustc")
                } else {
                    format!("{path}\\bin\\rustc.exe")
                };
                let v = stdout(exec, unix, &rustc, &["--version"])
                    .await
                    .and_then(|s| extract_version(&s).ok_or_else(|| "no version".to_string()));
                match v {
                    Ok(v) => c.version = Some(v),
                    Err(e) => l.notes.push(format!("{}: rustc failed ({e})", c.name)),
                }
            }
            Ok(chains)
        }
        Err(e) => Err(e),
    };
    l.add(rustup, r);
    l.finish(RUSTUP, t)
}

/// A package whose id is its name; callers set the key and anything that differs.
pub(crate) fn package(
    source: &str,
    ecosystem: Option<&str>,
    scheme: Scheme,
    name: &str,
    version: Option<&str>,
) -> Component {
    Component {
        key: String::new(),
        kind: ComponentKind::Package,
        name: name.to_string(),
        version: version.filter(|v| !v.is_empty()).map(str::to_string),
        source: source.to_string(),
        install_hint: None,
        location: None,
        canonical: None,
        publisher: None,
        ecosystem: ecosystem.map(str::to_string),
        package_id: Some(name.to_string()),
        package_version: None,
        scheme: Some(scheme),
        candidate: None,
    }
}

fn json<T: DeserializeOwned>(text: &str) -> Result<T, String> {
    serde_json::from_str(text).map_err(|e| format!("unrecognized output: {e}"))
}

pub(crate) fn unrecognized(line: &str) -> String {
    format!(
        "unrecognized line: {}",
        line.chars().take(80).collect::<String>()
    )
}

/// PEP 503 normalized name: lowercase, every run of `-`, `_` and `.` becomes one `-`.
pub fn pep503(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if matches!(c, '-' | '_' | '.') {
            if !out.ends_with('-') {
                out.push('-');
            }
        } else {
            out.extend(c.to_lowercase());
        }
    }
    out
}

#[derive(Deserialize)]
struct NpmDep {
    version: Option<String>,
    resolved: Option<String>,
}

impl NpmDep {
    /// `npm` unless the manager says the package came from somewhere else than the public
    /// registry: a linked directory, a file, a git URL or another registry. An online check
    /// must never send such a name out (docs/SECURITY.md).
    fn ecosystem(&self) -> Option<&'static str> {
        let public = |r: &str| r.starts_with("https://registry.npmjs.org/");
        let local = |v: &str| v.contains(':');
        (self.resolved.as_deref().is_none_or(public) && !self.version.as_deref().is_some_and(local))
            .then_some(ecosystem::NPM)
    }
}

#[derive(Deserialize)]
struct NpmLs {
    dependencies: Option<BTreeMap<String, NpmDep>>,
    #[serde(default)]
    problems: Vec<IgnoredAny>,
}

/// `npm ls -g --json --depth=0` → the packages of the npm at `npm`, and how many problems
/// npm reported.
pub fn parse_npm(text: &str, npm: &str) -> Result<(Vec<Component>, usize), String> {
    let ls: NpmLs = json(text)?;
    let comps = ls
        .dependencies
        .unwrap_or_default()
        .into_iter()
        .map(|(name, d)| Component {
            key: format!("npm:{npm}:{name}"),
            ..package(
                NPM,
                d.ecosystem(),
                Scheme::Semver,
                &name,
                d.version.as_deref(),
            )
        })
        .collect();
    Ok((comps, ls.problems.len()))
}

#[derive(Deserialize)]
struct PnpmRoot {
    path: String,
    dependencies: Option<BTreeMap<String, NpmDep>>,
}

/// `pnpm ls -g --json` → packages located at their global directory.
pub fn parse_pnpm(text: &str) -> Result<Vec<Component>, String> {
    let roots: Vec<PnpmRoot> = json(text)?;
    Ok(roots
        .into_iter()
        .flat_map(|r| {
            let path = r.path;
            r.dependencies
                .unwrap_or_default()
                .into_iter()
                .map(move |(name, d)| Component {
                    key: format!("pnpm:{path}:{name}"),
                    location: Some(path.clone()),
                    ..package(
                        PNPM,
                        // pnpm 12 lists linked, tarball and registry packages alike. Only a
                        // package it says is from the registry counts as public.
                        d.resolved.as_ref().and_then(|_| d.ecosystem()),
                        Scheme::Semver,
                        &name,
                        d.version.as_deref(),
                    )
                })
        })
        .collect())
}

/// `cargo install --list`: `<name> v<version>[ (<source>)]:` followed by indented binary
/// names. Only crates without a source (a path or git URL) come from crates.io.
pub fn parse_cargo(text: &str) -> Result<Vec<Component>, String> {
    let mut out = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        if line.starts_with(char::is_whitespace) {
            if out.is_empty() {
                return Err(unrecognized(line));
            }
            continue;
        }
        let row = line
            .strip_suffix(':')
            .and_then(|l| l.split_once(' '))
            .and_then(|(name, rest)| {
                let rest = rest.strip_prefix('v')?;
                let (version, source) = match rest.split_once(' ') {
                    Some((v, s)) => (v, Some(s.strip_prefix('(')?.strip_suffix(')')?)),
                    None => (rest, None),
                };
                (!name.is_empty() && !version.is_empty()).then_some((name, version, source))
            });
        let Some((name, version, source)) = row else {
            return Err(unrecognized(line));
        };
        out.push(Component {
            key: format!("cargo:{name}"),
            ..package(
                CARGO,
                source.is_none().then_some(ecosystem::CRATES_IO),
                Scheme::Semver,
                name,
                Some(version),
            )
        });
    }
    Ok(out)
}

#[derive(Deserialize)]
struct PipPackage {
    name: String,
    version: String,
    editable_project_location: Option<String>,
}

/// Whether a PEP 508 requirement without its name (`>=24`, `[extra]==1.0`, empty) asks an
/// index for the package. URLs and paths do not.
fn from_index(spec: &str) -> bool {
    let spec = spec.trim_start();
    (spec.is_empty() || spec.starts_with(['<', '>', '=', '!', '~', '[', ';']))
        && !spec.contains("://")
        && !spec.contains(" @ ")
}

/// `pip list --user --format=json` → packages of the pip at `pip`, ids PEP 503 normalized.
/// Editable installs get no ecosystem. pip does not say when a package came from a file, a
/// git URL or another index.
pub fn parse_pip(text: &str, pip: &str) -> Result<Vec<Component>, String> {
    let pkgs: Vec<PipPackage> = json(text)?;
    Ok(pkgs
        .into_iter()
        .map(|p| {
            let id = pep503(&p.name);
            Component {
                key: format!("pip:{pip}:{id}"),
                package_id: Some(id),
                ..package(
                    PIP,
                    p.editable_project_location
                        .is_none()
                        .then_some(ecosystem::PYPI),
                    Scheme::Pep440,
                    &p.name,
                    Some(&p.version),
                )
            }
        })
        .collect())
}

/// `uv tool list --show-paths --show-version-specifiers`: per tool
/// `<name> v<version>[ [required: <specifier>]][ (<path>)]`, then `- <exe> (<path>)` lines.
/// A tool installed from a URL or a path (`[required: file:///...]`) gets no ecosystem.
pub fn parse_uv(text: &str) -> Result<Vec<Component>, String> {
    let mut out = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        if line.trim() == "No tools installed" {
            continue;
        }
        if line.starts_with("- ") {
            if out.is_empty() {
                return Err(unrecognized(line));
            }
            continue;
        }
        let row = line.split_once(' ').and_then(|(name, rest)| {
            let rest = rest.strip_prefix('v')?;
            let (version, mut rest) = rest.split_once(' ').unwrap_or((rest, ""));
            let mut pypi = true;
            if let Some(r) = rest.strip_prefix("[required: ") {
                let (spec, r) = r.split_once(']')?;
                pypi = from_index(spec);
                rest = r.trim_start();
            }
            let path = if rest.is_empty() {
                None
            } else {
                Some(rest.strip_prefix('(')?.strip_suffix(')')?)
            };
            (!name.is_empty() && !version.is_empty()).then_some((name, version, path, pypi))
        });
        let Some((name, version, path, pypi)) = row else {
            return Err(unrecognized(line));
        };
        let id = pep503(name);
        out.push(Component {
            key: format!("uv:{id}"),
            location: path.map(str::to_string),
            package_id: Some(id),
            ..package(
                UV,
                pypi.then_some(ecosystem::PYPI),
                Scheme::Pep440,
                name,
                Some(version),
            )
        });
    }
    Ok(out)
}

#[derive(Deserialize)]
struct PipxMain {
    package: String,
    package_version: Option<String>,
    /// What the user asked pipx for: a requirement, a URL or a path.
    package_or_url: Option<String>,
    /// Arguments for pip, such as `--index-url` for another index.
    #[serde(default)]
    pip_args: Vec<String>,
}

impl PipxMain {
    fn is_on_pypi(&self) -> bool {
        let elsewhere = |a: &String| {
            a.contains("index")
                || a.contains("find-links")
                || a.starts_with("-i")
                || a.starts_with("-f")
        };
        !self.pip_args.iter().any(elsewhere)
            && self.package_or_url.as_deref().is_none_or(|asked| {
                let end = asked
                    .find(|c: char| !c.is_ascii_alphanumeric() && !"-_.".contains(c))
                    .unwrap_or(asked.len());
                let (name, spec) = asked.split_at(end);
                pep503(name) == pep503(&self.package) && from_index(spec)
            })
    }
}

#[derive(Deserialize)]
struct PipxMetadata {
    main_package: PipxMain,
}

#[derive(Deserialize)]
struct PipxVenv {
    metadata: PipxMetadata,
}

#[derive(Deserialize)]
struct PipxList {
    venvs: BTreeMap<String, PipxVenv>,
}

/// `pipx list --json`: one application per venv, from its main package. Injected packages
/// are not listed. An application installed from a URL, a path or another index gets no
/// ecosystem.
pub fn parse_pipx(text: &str) -> Result<Vec<Component>, String> {
    let list: PipxList = json(text)?;
    Ok(list
        .venvs
        .into_values()
        .map(|v| {
            let main = v.metadata.main_package;
            let id = pep503(&main.package);
            Component {
                key: format!("pipx:{id}"),
                package_id: Some(id),
                ..package(
                    PIPX,
                    main.is_on_pypi().then_some(ecosystem::PYPI),
                    Scheme::Pep440,
                    &main.package,
                    main.package_version.as_deref(),
                )
            }
        })
        .collect())
}

#[derive(Deserialize)]
struct GoEnv {
    #[serde(rename = "GOBIN", default)]
    gobin: String,
    #[serde(rename = "GOPATH", default)]
    gopath: String,
    #[serde(rename = "GOPRIVATE", default)]
    goprivate: String,
    #[serde(rename = "GONOPROXY", default)]
    gonoproxy: String,
}

/// `go env -json GOBIN GOPATH GOROOT` → where `go install` puts binaries: GOBIN, otherwise
/// `bin` under the first GOPATH entry.
pub fn go_bin_dir(text: &str, unix: bool) -> Result<String, String> {
    let env: GoEnv = json(text)?;
    if !env.gobin.is_empty() {
        return Ok(env.gobin);
    }
    let (list, sep) = if unix { (':', '/') } else { (';', '\\') };
    match env.gopath.split(list).next().filter(|p| !p.is_empty()) {
        Some(first) => Ok(format!("{first}{sep}bin")),
        None => Err("GOBIN and GOPATH are empty".into()),
    }
}

/// `go env -json ... GOPRIVATE GONOPROXY` → the module patterns the user keeps away from the
/// public proxy. Both lists count, even when GONOPROXY overrides GOPRIVATE for downloads.
pub fn go_private(text: &str) -> Result<Vec<String>, String> {
    let env: GoEnv = json(text)?;
    Ok([env.goprivate, env.gonoproxy]
        .iter()
        .flat_map(|list| list.split(','))
        .map(|p| p.trim().trim_end_matches('/').to_string())
        .filter(|p| !p.is_empty())
        .collect())
}

/// Go's `module.MatchPrefixPatterns` for one pattern: a glob matched against as many leading
/// path elements of `module` as the pattern has. A character class counts as a match, so a
/// pattern this does not read keeps a name in.
fn go_pattern_matches(pattern: &str, module: &str) -> bool {
    fn glob(p: &[u8], s: &[u8]) -> bool {
        match p.split_first() {
            None => s.is_empty(),
            Some((b'*', rest)) => (0..=s.len()).any(|i| glob(rest, &s[i..])),
            Some((b'?', rest)) => !s.is_empty() && glob(rest, &s[1..]),
            Some((c, rest)) => s.first() == Some(c) && glob(rest, &s[1..]),
        }
    }
    if pattern.contains(['[', '\\']) {
        return true;
    }
    let mut elements = module.split('/');
    pattern.split('/').all(|p| {
        elements
            .next()
            .is_some_and(|e| glob(p.as_bytes(), e.as_bytes()))
    })
}

/// `go version -m <dir>`: `<file>: <go version>` per binary, then tab-indented `path`,
/// `mod`, `dep`, `=>` and `build` lines. Binaries without a `mod` line belong to the Go
/// distribution and get its version. A module without a checksum was built from a local
/// checkout, and one matching `private` (see [`go_private`]) is the user's own business: both
/// get no ecosystem, so an online check never sends their path out.
pub fn parse_go_version_m(text: &str, private: &[String]) -> Result<Vec<Component>, String> {
    let mut out: Vec<Component> = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        if let Some(rest) = line.strip_prefix('\t') {
            let Some(c) = out.last_mut() else {
                return Err(unrecognized(line));
            };
            match rest.split('\t').collect::<Vec<_>>().as_slice() {
                ["path", p] if c.scheme == Some(Scheme::Dotted) => {
                    c.package_id = Some(p.to_string())
                }
                ["mod", module, version, sum @ ..] => {
                    let published = sum.first().is_some_and(|s| s.starts_with("h1:"))
                        && !private.iter().any(|p| go_pattern_matches(p, module));
                    c.ecosystem = published.then(|| ecosystem::GO.to_string());
                    c.package_id = Some(module.to_string());
                    c.version = Some(version.to_string());
                    c.scheme = Some(Scheme::Go);
                }
                _ => {}
            }
            continue;
        }
        // Split at the last ": ": Windows paths contain `C:`.
        let Some((file, go_version)) = line.rsplit_once(": ").filter(|(f, _)| !f.is_empty()) else {
            return Err(unrecognized(line));
        };
        let base = file.rsplit(['/', '\\']).next().unwrap_or(file);
        let name = base.strip_suffix(".exe").unwrap_or(base);
        let go_version = go_version.trim();
        out.push(Component {
            key: format!("go:{file}"),
            location: Some(file.to_string()),
            package_id: None,
            ..package(
                GO,
                Some(ecosystem::GO),
                Scheme::Dotted,
                name,
                Some(go_version.strip_prefix("go").unwrap_or(go_version)),
            )
        });
    }
    Ok(out)
}

fn absolute(path: &str) -> bool {
    path.starts_with('/') || path.starts_with(r"\\") || path.get(1..3) == Some(":\\")
}

/// `rustup toolchain list -v`: `<name>[ (<flags>)] <path>` per toolchain. Versions are
/// filled in later from each toolchain's own rustc.
pub fn parse_rustup(text: &str) -> Result<Vec<Component>, String> {
    if text.lines().any(|l| l.trim() == "no installed toolchains") {
        return Ok(vec![]);
    }
    let mut out = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let row = line.split_once(' ').and_then(|(name, rest)| {
            let path = match rest.strip_prefix('(') {
                Some(r) => r.split_once(") ")?.1,
                None => rest,
            };
            (!name.is_empty() && absolute(path)).then_some((name, path))
        });
        let Some((name, path)) = row else {
            return Err(unrecognized(line));
        };
        out.push(Component {
            key: format!("rustup:{name}"),
            location: Some(path.to_string()),
            ..package(RUSTUP, Some(ecosystem::RUSTUP), Scheme::Semver, name, None)
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/lang")
            .join(name);
        String::from_utf8(std::fs::read(p).unwrap()).unwrap()
    }

    fn find<'a>(comps: &'a [Component], name: &str) -> &'a Component {
        comps.iter().find(|c| c.name == name).unwrap()
    }

    #[test]
    fn parses_npm_listings() {
        let npm = r"C:\Program Files\nodejs\npm.cmd";
        let (comps, problems) = parse_npm(&fixture("npm-ls-windows.json"), npm).unwrap();
        assert_eq!((comps.len(), problems), (4, 0));
        let codex = find(&comps, "@openai/codex");
        assert_eq!(
            codex.key,
            r"npm:C:\Program Files\nodejs\npm.cmd:@openai/codex"
        );
        assert_eq!(codex.version.as_deref(), Some("0.175.0"));
        assert_eq!(codex.package_id.as_deref(), Some("@openai/codex"));
        assert!(comps.iter().all(|c| c.kind == ComponentKind::Package
            && c.source == NPM
            && c.ecosystem.as_deref() == Some("npm")
            && c.scheme == Some(Scheme::Semver)));

        let (comps, _) = parse_npm(&fixture("npm-ls-nvm22.json"), "/n/npm").unwrap();
        let names: Vec<_> = comps.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["corepack", "npm"]);

        let (comps, problems) = parse_npm(&fixture("npm-ls-problems.json"), "/n/npm").unwrap();
        assert_eq!((comps.len(), problems), (4, 2));
        assert_eq!(find(&comps, "typescript").version, None);
        assert_eq!(find(&comps, "eslint").version.as_deref(), Some("8.57.0"));

        let (comps, _) = parse_npm(&fixture("npm-ls-linked.json"), "/n/npm").unwrap();
        assert_eq!(find(&comps, "@private/linked-tool").ecosystem, None);
        assert_eq!(find(&comps, "npm").ecosystem.as_deref(), Some("npm"));
        let other = r#"{"dependencies": {"a": {"version": "1.0.0", "resolved": "https://npm.example.com/a.tgz"}}}"#;
        assert_eq!(parse_npm(other, "/n/npm").unwrap().0[0].ecosystem, None);

        assert_eq!(parse_npm("{}", "/n/npm").unwrap().0, vec![]);
        for bad in [
            "",
            "[]",
            "<html>proxy error</html>",
            "{\"dependencies\": 3}",
        ] {
            assert!(parse_npm(bad, "/n/npm").is_err(), "{bad}");
        }
    }

    #[test]
    fn parses_pnpm_listings() {
        let comps = parse_pnpm(&fixture("pnpm-ls.json")).unwrap();
        assert_eq!(comps.len(), 2);
        let biome = find(&comps, "@biomejs/biome");
        assert_eq!(
            biome.key,
            "pnpm:/home/user/.local/share/pnpm/global/5:@biomejs/biome"
        );
        assert_eq!(
            biome.location.as_deref(),
            Some("/home/user/.local/share/pnpm/global/5")
        );
        assert_eq!(biome.version.as_deref(), Some("2.1.2"));
        assert_eq!(biome.ecosystem.as_deref(), Some("npm"));
        let v12 = parse_pnpm(&fixture("pnpm-ls-v12-wsl.json")).unwrap();
        assert_eq!(v12.len(), 3);
        assert!(
            v12.iter().all(|c| c.ecosystem.is_none()),
            "origin not stated"
        );
        let linked =
            r#"[{"path": "/g", "dependencies": {"mine": {"version": "link:../../src/mine"}}}]"#;
        assert_eq!(parse_pnpm(linked).unwrap()[0].ecosystem, None);
        assert_eq!(parse_pnpm(&fixture("pnpm-ls-empty.json")).unwrap(), vec![]);
        assert_eq!(parse_pnpm("[{\"path\": \"/g\"}]").unwrap(), vec![]);
        for bad in ["", "{}", "garbage", "[{\"dependencies\": {}}]"] {
            assert!(parse_pnpm(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn parses_cargo_install_list() {
        let comps = parse_cargo(&fixture("cargo-install-list.txt")).unwrap();
        let keys: Vec<_> = comps.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(
            keys,
            [
                "cargo:cargo-deny",
                "cargo:mytool",
                "cargo:ripgrep",
                "cargo:sccache",
                "cargo:wasm-bindgen-cli"
            ]
        );
        let registry = |n: &str| find(&comps, n).ecosystem.as_deref() == Some("crates.io");
        assert!(registry("cargo-deny") && registry("ripgrep") && registry("wasm-bindgen-cli"));
        assert_eq!(find(&comps, "mytool").ecosystem, None, "path source");
        assert_eq!(find(&comps, "sccache").ecosystem, None, "git source");
        assert_eq!(find(&comps, "sccache").version.as_deref(), Some("0.10.0"));
        assert!(comps.iter().all(|c| c.scheme == Some(Scheme::Semver)));

        let win = parse_cargo(&fixture("cargo-install-list-windows.txt")).unwrap();
        assert_eq!(win.len(), 1);
        assert_eq!(win[0].version.as_deref(), Some("0.22.3"));
        assert_eq!(parse_cargo("").unwrap(), vec![]);
        for bad in [
            "<html>\n",
            "    orphan-binary\n",
            "name 1.0.0:\n",
            "name v1.0.0\n",
            "name v1.0.0 [x]:\n",
        ] {
            assert!(parse_cargo(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn normalizes_pypi_names() {
        assert_eq!(pep503("Django"), "django");
        assert_eq!(pep503("zope.interface"), "zope-interface");
        assert_eq!(pep503("A.-_b__C"), "a-b-c");
    }

    #[test]
    fn parses_pip_listings() {
        let comps = parse_pip(&fixture("pip-list-user.json"), "/u/bin/pip").unwrap();
        let ids: Vec<_> = comps
            .iter()
            .map(|c| c.package_id.as_deref().unwrap())
            .collect();
        assert_eq!(
            ids,
            [
                "django",
                "flask-sqlalchemy",
                "ruamel-yaml-clib",
                "typing-extensions",
                "zope-interface",
                "mytool"
            ]
        );
        let zope = find(&comps, "zope.interface");
        assert_eq!(zope.key, "pip:/u/bin/pip:zope-interface");
        assert_eq!(zope.version.as_deref(), Some("7.2"));
        assert!(comps.iter().all(|c| c.scheme == Some(Scheme::Pep440)));
        assert_eq!(zope.ecosystem.as_deref(), Some("pypi"));
        assert_eq!(find(&comps, "mytool").ecosystem, None, "editable install");
        assert_eq!(
            parse_pip(&fixture("pip-list-user-empty.json"), "/p").unwrap(),
            vec![]
        );
        for bad in ["", "{}", "Package Version\n------- -------\n"] {
            assert!(parse_pip(bad, "/p").is_err(), "{bad}");
        }
    }

    #[test]
    fn parses_uv_tool_list() {
        let comps = parse_uv(&fixture("uv-tool-list-windows.txt")).unwrap();
        assert_eq!(comps.len(), 2);
        let black = find(&comps, "black");
        assert_eq!(black.key, "uv:black");
        assert_eq!(black.version.as_deref(), Some("25.1.0"));
        assert_eq!(
            black.location.as_deref(),
            Some(r"C:\Users\user\AppData\Roaming\uv\tools\black")
        );
        assert_eq!(
            find(&comps, "ruff").location.as_deref(),
            Some(r"C:\Users\user\AppData\Roaming\uv\tools\ruff")
        );
        assert!(comps.iter().all(|c| c.ecosystem.as_deref() == Some("pypi")));
        let plain = parse_uv("Typing_Ext v1.0\n- t (/x)\n").unwrap();
        assert_eq!(
            (plain[0].key.as_str(), plain[0].location.as_deref()),
            ("uv:typing-ext", None)
        );
        let wsl = parse_uv(&fixture("uv-tool-list-wsl.txt")).unwrap();
        assert_eq!(
            (
                wsl[0].key.as_str(),
                wsl[0].version.as_deref(),
                wsl[0].location.as_deref()
            ),
            (
                "uv:ruff",
                Some("0.17.7"),
                Some("/home/user/.local/share/uv/tools/ruff")
            )
        );
        let local = parse_uv(&fixture("uv-tool-list-local-wsl.txt")).unwrap();
        assert_eq!(
            (local[0].key.as_str(), &local[0].ecosystem),
            ("uv:stewpriv", &None)
        );
        let git = "mine v1.0 [required:  git+https://example.com/mine] (/t/mine)\n";
        assert_eq!(parse_uv(git).unwrap()[0].ecosystem, None);
        assert_eq!(parse_uv("").unwrap(), vec![]);
        assert_eq!(parse_uv("No tools installed\n").unwrap(), vec![]);
        for bad in [
            "garbage here\n",
            "- black (/x)\n",
            "black v1.0 /no/parens\n",
            "black v1.0 [required: >=1\n",
        ] {
            assert!(parse_uv(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn parses_pipx_list() {
        let comps = parse_pipx(&fixture("pipx-list-wsl.json")).unwrap();
        assert_eq!(comps.len(), 1);
        let uv = &comps[0];
        assert_eq!(
            (
                uv.key.as_str(),
                uv.name.as_str(),
                uv.version.as_deref(),
                uv.source.as_str()
            ),
            ("pipx:uv", "uv", Some("0.13.17"), PIPX)
        );
        assert_eq!(
            (uv.ecosystem.as_deref(), uv.scheme),
            (Some("pypi"), Some(Scheme::Pep440))
        );
        let named = parse_pipx(
            r#"{"venvs": {"x": {"metadata": {"main_package": {"package": "Zope.Interface", "package_version": "7.2"}}}}}"#,
        )
        .unwrap();
        assert_eq!(named[0].key, "pipx:zope-interface");
        for (asked, pypi) in [
            ("black", true),
            ("Black[d]>=24", true),
            ("black @ git+https://example.com/black", false),
            ("git+https://example.com/black", false),
            ("/home/user/src/black", false),
            ("./black", false),
        ] {
            let list = format!(
                r#"{{"venvs": {{"x": {{"metadata": {{"main_package": {{"package": "black", "package_or_url": "{asked}"}}}}}}}}}}"#
            );
            let got = parse_pipx(&list).unwrap();
            assert_eq!(got[0].ecosystem.is_some(), pypi, "{asked}");
        }
        for arg in [
            "--index-url",
            "--extra-index-url=https://x",
            "-i",
            "-fhttps://x",
        ] {
            let list = format!(
                r#"{{"venvs": {{"x": {{"metadata": {{"main_package": {{"package": "black", "pip_args": ["{arg}"]}}}}}}}}}}"#
            );
            assert_eq!(parse_pipx(&list).unwrap()[0].ecosystem, None, "{arg}");
        }
        assert_eq!(parse_pipx(r#"{"venvs": {}}"#).unwrap(), vec![]);
        for bad in ["", "[]", "{}", "garbage", r#"{"venvs": {"x": {}}}"#] {
            assert!(parse_pipx(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn finds_the_go_binary_directory() {
        assert_eq!(
            go_bin_dir(&fixture("go-env-windows.json"), false).unwrap(),
            r"C:\Users\user\go\bin"
        );
        let unix = r#"{"GOBIN": "", "GOPATH": "/home/user/go:/opt/go", "GOROOT": "/usr/local/go"}"#;
        assert_eq!(go_bin_dir(unix, true).unwrap(), "/home/user/go/bin");
        let win = r#"{"GOBIN": "", "GOPATH": "C:\\a;D:\\b"}"#;
        assert_eq!(go_bin_dir(win, false).unwrap(), r"C:\a\bin");
        assert!(go_bin_dir(r#"{"GOBIN": "", "GOPATH": ""}"#, true).is_err());
        assert!(go_bin_dir("garbage", true).is_err());
        assert!(go_private("garbage").is_err());
        assert!(
            go_private(&fixture("go-env-windows.json"))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn parses_go_version_m() {
        let comps = parse_go_version_m(&fixture("go-version-m-windows.txt"), &[]).unwrap();
        let names: Vec<_> = comps.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["go", "gofmt", "gopls"]);
        let go = find(&comps, "go");
        assert_eq!(go.key, r"go:C:\Users\user\go\bin\go.exe");
        assert_eq!(go.location.as_deref(), Some(r"C:\Users\user\go\bin\go.exe"));
        assert_eq!(
            (go.package_id.as_deref(), go.version.as_deref(), go.scheme),
            (Some("cmd/go"), Some("1.26.5"), Some(Scheme::Dotted))
        );
        let gopls = find(&comps, "gopls");
        assert_eq!(
            (
                gopls.package_id.as_deref(),
                gopls.version.as_deref(),
                gopls.scheme
            ),
            (
                Some("golang.org/x/tools/gopls"),
                Some("v0.23.0"),
                Some(Scheme::Go)
            )
        );
        assert!(comps.iter().all(|c| c.ecosystem.as_deref() == Some("go")));

        let devel = "/home/user/go/bin/hello: go1.22.0\n\tpath\texample.com/hello/cmd/hello\n\tmod\texample.com/hello\t(devel)\t\n";
        let comps = parse_go_version_m(devel, &[]).unwrap();
        assert_eq!(
            (
                comps[0].name.as_str(),
                comps[0].package_id.as_deref(),
                comps[0].version.as_deref()
            ),
            ("hello", Some("example.com/hello"), Some("(devel)"))
        );
        assert_eq!(comps[0].ecosystem, None, "no checksum: a local build");
        let local = parse_go_version_m(&fixture("go-version-m-local-wsl.txt"), &[]).unwrap();
        assert_eq!(
            local[0].version.as_deref(),
            Some("v0.0.0-20261217035428-bcad6bcb8ec2")
        );
        assert_eq!(local[0].ecosystem, None, "no checksum: a local build");
        assert_eq!(parse_go_version_m("", &[]).unwrap(), vec![]);
        for bad in ["garbage\n", "\tpath\tcmd/go\n", ": go1.22\n"] {
            assert!(parse_go_version_m(bad, &[]).is_err(), "{bad}");
        }
    }

    /// Expectations from `go help private`.
    #[test]
    fn private_go_modules_get_no_ecosystem() {
        let env = r#"{"GOBIN": "/b", "GOPRIVATE": "*.corp.example.com,rsc.io/private", "GONOPROXY": "github.com/acme/"}"#;
        let private = go_private(env).unwrap();
        for (module, public) in [
            ("git.corp.example.com/xyzzy", false),
            ("corp.example.com/x", true),
            ("rsc.io/private", false),
            ("rsc.io/private/quux", false),
            ("rsc.io/privateer", true),
            ("github.com/acme/tool", false),
            ("github.com/acmes/tool", true),
        ] {
            let text =
                format!("/b/x: go1.26.0\n\tpath\t{module}\n\tmod\t{module}\tv1.0.0\th1:abc=\n");
            let got = parse_go_version_m(&text, &private).unwrap();
            assert_eq!(got[0].ecosystem.is_some(), public, "{module}");
        }
        assert!(go_pattern_matches(
            "[a-z].example.com",
            "golang.org/x/tools"
        ));
    }

    #[test]
    fn parses_rustup_toolchain_list() {
        let win = parse_rustup(&fixture("rustup-toolchain-list-windows.txt")).unwrap();
        assert_eq!(win.len(), 2);
        assert_eq!(win[0].key, "rustup:stable-x86_64-pc-windows-msvc");
        assert_eq!(
            win[0].location.as_deref(),
            Some(r"C:\Users\user\.rustup\toolchains\stable-x86_64-pc-windows-msvc")
        );
        assert_eq!(win[1].name, "1.100-x86_64-pc-windows-msvc");
        assert_eq!(
            win[1].location.as_deref(),
            Some(r"C:\Users\user\.rustup\toolchains\1.100-x86_64-pc-windows-msvc")
        );
        let wsl = parse_rustup(&fixture("rustup-toolchain-list-wsl.txt")).unwrap();
        assert_eq!(
            wsl[0].location.as_deref(),
            Some("/home/user/.rustup/toolchains/stable-x86_64-unknown-linux-gnu")
        );
        assert!(
            wsl.iter()
                .all(|c| c.ecosystem.as_deref() == Some("rustup") && c.version.is_none())
        );
        let spaced = parse_rustup("nightly (default) /home/my user/.rustup/t/nightly\n").unwrap();
        assert_eq!(
            spaced[0].location.as_deref(),
            Some("/home/my user/.rustup/t/nightly")
        );
        assert_eq!(parse_rustup("no installed toolchains\n").unwrap(), vec![]);
        assert_eq!(parse_rustup("").unwrap(), vec![]);
        for bad in ["error: rustup is not installed\n", "stable\n", "<html>\n"] {
            assert!(parse_rustup(bad).is_err(), "{bad}");
        }
        assert_eq!(
            extract_version(&fixture("rustc-version.txt")).as_deref(),
            Some("1.100.1")
        );
    }
}
