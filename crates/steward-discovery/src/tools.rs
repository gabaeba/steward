//! Developer tools and package managers found on the search path, confirmed by a version probe.

use futures_util::{StreamExt, stream};
use steward_core::text::{extract_last_version_on_first_line, extract_version};
use steward_core::version::Scheme;
use steward_core::{Component, ComponentKind};

use crate::exec::{CommandOutput, Exec, sh};

/// Runs `$2 ARGS...` with its own directory (`$1`) first on PATH, the way a version manager
/// activates it, so `#!/usr/bin/env node` scripts such as nvm's npm find their runtime.
pub const OWN_DIR_FIRST_SCRIPT: &str = r#"# steward-probe
PATH="$1:$PATH"; export PATH; shift; exec "$@""#;

/// The directory of a unix path, the `$1` of [`OWN_DIR_FIRST_SCRIPT`].
pub fn own_dir(path: &str) -> &str {
    path.rsplit_once('/')
        .map_or("/", |(d, _)| if d.is_empty() { "/" } else { d })
}

pub const SOURCE: &str = "tools";
const PROBE_CONCURRENCY: usize = 8;

#[derive(Debug)]
pub struct ToolSpec {
    pub id: &'static str,
    pub args: &'static [&'static str],
    pub kind: ComponentKind,
    /// gcc prints the distro package version first and the compiler version last.
    pub last_on_first_line: bool,
}

const fn tool(id: &'static str, args: &'static [&'static str]) -> ToolSpec {
    ToolSpec {
        id,
        args,
        kind: ComponentKind::Tool,
        last_on_first_line: false,
    }
}

const fn pm(id: &'static str, args: &'static [&'static str]) -> ToolSpec {
    ToolSpec {
        id,
        args,
        kind: ComponentKind::PackageManager,
        last_on_first_line: false,
    }
}

const V: &[&str] = &["--version"];

pub static TOOLS: &[ToolSpec] = &[
    tool("rustc", V),
    tool("cargo", V),
    tool("rustup", V),
    tool("go", &["version"]),
    tool("node", V),
    tool("npm", V),
    tool("pnpm", V),
    tool("yarn", V),
    tool("deno", V),
    tool("bun", V),
    tool("python3", V),
    tool("python", V),
    tool("pip3", V),
    tool("pip", V),
    tool("pipx", V),
    tool("uv", V),
    tool("java", &["-version"]),
    tool("dotnet", V),
    tool("git", V),
    tool("gh", V),
    tool("docker", V),
    tool("podman", V),
    tool("psql", V),
    tool("cmake", V),
    ToolSpec {
        last_on_first_line: true,
        ..tool("gcc", V)
    },
    tool("clang", V),
    pm("winget", V),
    pm("scoop", V),
    pm("choco", V),
    pm("brew", V),
    pm("port", &["version"]),
    pm("apt", V),
    pm("dnf", V),
    pm("pacman", V),
    pm("zypper", V),
    pm("flatpak", V),
    pm("snap", V),
];

/// Executables located but not reported as tools: package listing back-ends.
pub const HELPERS: &[&str] = &["dpkg-query", "rpm", "apt-get"];

pub fn spec_for_name(name: &str) -> Option<&'static ToolSpec> {
    TOOLS.iter().find(|t| t.id == name)
}

/// Every base name the locate step should look for.
pub fn all_names() -> Vec<&'static str> {
    TOOLS
        .iter()
        .map(|t| t.id)
        .chain(HELPERS.iter().copied())
        .collect()
}

/// An executable found on the search path, in search order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub name: String,
    /// Path as discovered (not resolved). Probes run this path so argv[0]-dispatching
    /// proxies (rustup, asdf, mise shims) behave as they do for the user.
    pub path: String,
    /// Path with links resolved, or the discovered path when resolution failed.
    pub canonical: String,
}

/// Keeps the first candidate per (tool, canonical binary): the same binary reached through
/// two search dirs (`/bin` and `/usr/bin`) is one install.
pub fn dedupe(candidates: Vec<Candidate>) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = Vec::new();
    for c in candidates {
        if !out
            .iter()
            .any(|o| o.name == c.name && o.canonical == c.canonical)
        {
            out.push(c);
        }
    }
    out
}

#[derive(Debug, Default)]
pub struct Probed {
    pub components: Vec<Component>,
    /// Candidates that did not answer the version probe successfully (not counted as installed).
    pub failures: Vec<String>,
    /// The names of those tools, each once.
    pub no_answer: Vec<String>,
}

/// Runs each tool's version command, at most eight at a time, keeping discovery order.
/// A candidate counts as installed only when the probe exits 0 (this drops Windows Store
/// `python.exe` aliases, which exit 9009).
pub async fn probe<E: Exec>(exec: &E, candidates: Vec<Candidate>, own_dir_first: bool) -> Probed {
    let jobs: Vec<(&'static ToolSpec, Candidate)> = candidates
        .into_iter()
        .filter_map(|c| spec_for_name(&c.name).map(|s| (s, c)))
        .collect();
    let results: Vec<_> = stream::iter(jobs)
        .map(|(spec, c)| async move {
            let r = if own_dir_first {
                let mut args = vec![own_dir(&c.path), c.path.as_str()];
                args.extend_from_slice(spec.args);
                sh(exec, OWN_DIR_FIRST_SCRIPT, &args).await
            } else {
                exec.run(&c.path, spec.args).await
            };
            (spec, c, r)
        })
        .buffered(PROBE_CONCURRENCY)
        .collect()
        .await;

    let mut out = Probed::default();
    for (spec, c, r) in results {
        let answered = r.as_ref().is_ok_and(CommandOutput::success);
        if !answered && !out.no_answer.contains(&c.name) {
            out.no_answer.push(c.name.clone());
        }
        match r {
            Ok(o) if o.success() => {
                let text = format!("{}\n{}", o.stdout_text(), o.stderr_text());
                let version = if spec.last_on_first_line {
                    extract_last_version_on_first_line(&text)
                } else {
                    extract_version(&o.stdout_text()).or_else(|| extract_version(&o.stderr_text()))
                };
                out.components.push(Component {
                    key: format!("tool:{}:{}", spec.id, c.path),
                    kind: spec.kind,
                    name: spec.id.to_string(),
                    version,
                    source: SOURCE.to_string(),
                    install_hint: Some(install_hint(&c.path, &c.canonical))
                        .filter(|h| *h != "unknown")
                        .map(str::to_string),
                    canonical: (c.canonical != c.path).then(|| c.canonical.clone()),
                    location: Some(c.path),
                    publisher: vendor(spec.id, &text).map(str::to_string),
                    ecosystem: None,
                    package_id: None,
                    package_version: None,
                    // Suffixed outputs (`1.8.0_501`, `2.47.1.windows.2`) stay incomparable.
                    scheme: Some(Scheme::Dotted),
                    candidate: None,
                });
            }
            Ok(o) => out.failures.push(format!("{} ({})", c.path, o.failure())),
            Err(e) => out.failures.push(format!("{} ({e})", c.path)),
        }
    }
    out
}

/// Whose build of Java or Python this is, from its version output: the support dates of one are
/// not those of another. An unknown build of Java stays unknown; for Python only the
/// implementations besides CPython are named.
fn vendor(tool: &str, text: &str) -> Option<&'static str> {
    const PYTHONS: &[(&str, &str)] = &[("PyPy", "PyPy"), ("GraalPy", "GraalPy")];
    const JAVAS: &[(&str, &str)] = &[
        // Before Oracle's other one, whose first words it repeats.
        ("GraalVM", "GraalVM"),
        ("Java(TM) SE Runtime Environment", "Oracle"),
        ("Runtime Environment Temurin-", "Eclipse Temurin"),
        ("Runtime Environment Microsoft-", "Microsoft"),
        ("Runtime Environment Corretto-", "Amazon Corretto"),
        ("Runtime Environment Zulu", "Azul Zulu"),
    ];
    let marks = match tool {
        "java" => JAVAS,
        "python" | "python3" => PYTHONS,
        _ => return None,
    };
    let found = marks.iter().find(|(mark, _)| text.contains(mark))?;
    Some(found.1)
}

/// Install method inferred from the path alone. Checks the discovered path first (a snap or
/// cargo proxy resolves to a generic binary), then the resolved one (Homebrew symlinks into
/// its Cellar).
pub fn install_hint(path: &str, canonical: &str) -> &'static str {
    match hint_for(path) {
        "unknown" => hint_for(canonical),
        h => h,
    }
}

fn hint_for(path: &str) -> &'static str {
    let p = path.replace('\\', "/").to_ascii_lowercase();
    const RULES: &[(&str, &str)] = &[
        ("/.nvm/", "nvm"),
        ("/fnm/node-versions/", "fnm"),
        ("/.fnm/", "fnm"),
        ("/.volta/", "volta"),
        ("/volta/", "volta"),
        ("/.asdf/", "asdf"),
        ("/mise/", "mise"),
        ("/.pyenv/", "pyenv"),
        ("/.sdkman/", "sdkman"),
        ("/.rustup/", "rustup"),
        ("/.cargo/bin/", "cargo"),
        ("/opt/homebrew/", "homebrew"),
        ("/home/linuxbrew/", "homebrew"),
        ("/cellar/", "homebrew"),
        ("/scoop/", "scoop"),
        ("/chocolatey/", "chocolatey"),
        ("/microsoft/winget/packages/", "winget"),
        ("/microsoft/windowsapps/", "app-execution-alias"),
    ];
    if let Some((_, h)) = RULES.iter().find(|(needle, _)| p.contains(needle)) {
        return h;
    }
    if p.starts_with("/snap/") {
        return "snap";
    }
    let system = [
        "/usr/bin/",
        "/bin/",
        "/usr/sbin/",
        "/sbin/",
        "/usr/lib/",
        "/usr/libexec/",
    ];
    if system.iter().any(|s| p.starts_with(s)) {
        return "system-package";
    }
    "unknown"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_hints_from_paths() {
        let cases = [
            ("/home/u/.nvm/versions/node/v22.11.0/bin/node", "", "nvm"),
            (
                "/home/u/.local/share/fnm/node-versions/v22.0.0/installation/bin/node",
                "",
                "fnm",
            ),
            ("/home/u/.volta/bin/node", "", "volta"),
            ("C:\\Program Files\\Volta\\node.exe", "", "volta"),
            ("/home/u/.asdf/shims/python", "", "asdf"),
            ("/home/u/.local/share/mise/shims/node", "", "mise"),
            ("/home/u/.pyenv/shims/python3", "", "pyenv"),
            (
                "/home/u/.sdkman/candidates/java/current/bin/java",
                "",
                "sdkman",
            ),
            (
                "/home/u/.cargo/bin/cargo",
                "/home/u/.cargo/bin/rustup",
                "cargo",
            ),
            (
                "/opt/homebrew/bin/node",
                "/opt/homebrew/Cellar/node/23.4.0/bin/node",
                "homebrew",
            ),
            (
                "/usr/local/bin/node",
                "/usr/local/Cellar/node/23.4.0/bin/node",
                "homebrew",
            ),
            ("/snap/bin/firefox", "/usr/bin/snap", "snap"),
            ("/usr/bin/python3", "/usr/bin/python3.12", "system-package"),
            ("C:\\Users\\u\\scoop\\shims\\git.exe", "", "scoop"),
            (
                "C:\\ProgramData\\chocolatey\\bin\\choco.exe",
                "",
                "chocolatey",
            ),
            (
                "C:\\Users\\u\\AppData\\Local\\Microsoft\\WinGet\\Packages\\jq\\jq.exe",
                "",
                "winget",
            ),
            (
                "C:\\Users\\u\\AppData\\Local\\Microsoft\\WindowsApps\\winget.exe",
                "",
                "app-execution-alias",
            ),
            (
                "C:\\Program Files\\nodejs\\node.exe",
                "C:\\Program Files\\nodejs\\node.exe",
                "unknown",
            ),
        ];
        for (path, canonical, want) in cases {
            assert_eq!(install_hint(path, canonical), want, "{path}");
        }
    }

    #[test]
    fn dedupe_keeps_first_path_per_canonical_binary() {
        let c = |name: &str, path: &str, canonical: &str| Candidate {
            name: name.into(),
            path: path.into(),
            canonical: canonical.into(),
        };
        let out = dedupe(vec![
            c("python3", "/usr/bin/python3", "/usr/bin/python3.12"),
            c("python3", "/bin/python3", "/usr/bin/python3.12"),
            c("python", "/usr/bin/python", "/usr/bin/python3.12"),
            c(
                "python3",
                "/usr/local/bin/python3",
                "/usr/local/bin/python3.13",
            ),
        ]);
        let paths: Vec<_> = out.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "/usr/bin/python3",
                "/usr/bin/python",
                "/usr/local/bin/python3"
            ]
        );
    }

    #[test]
    fn tool_table_names_are_safe_for_positional_arguments() {
        for n in all_names() {
            assert!(
                n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
                "{n}"
            );
        }
    }

    fn fixture(name: &str) -> String {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/versions")
            .join(name);
        String::from_utf8_lossy(&std::fs::read(p).unwrap()).into_owned()
    }

    #[test]
    fn parses_recorded_version_outputs() {
        let cases = [
            ("java-openjdk.stderr.txt", "21.0.5"),
            ("java-oracle8.stderr.txt", "1.8.0_501"),
            ("go.stdout.txt", "1.27.0"),
            ("python.stdout.txt", "3.13.15"),
            ("node.stdout.txt", "24.19.0"),
        ];
        for (file, want) in cases {
            assert_eq!(
                extract_version(&fixture(file)).as_deref(),
                Some(want),
                "{file}"
            );
        }
        assert_eq!(
            vendor("java", &fixture("java-oracle8.stderr.txt")),
            Some("Oracle")
        );
        assert_eq!(
            vendor("java", &fixture("java-openjdk.stderr.txt")),
            Some("Eclipse Temurin")
        );
        let distro = "openjdk version \"21.0.5\" 2024-10-15\nOpenJDK Runtime Environment (build 21.0.5+11-Ubuntu-1)\n";
        assert_eq!(vendor("java", distro), None);
        let graal = "java version \"24.0.1\" 2025-04-15\nJava(TM) SE Runtime Environment Oracle GraalVM 24.0.1+9.1 (build 24.0.1+9-jvmci-b01)\n";
        assert_eq!(vendor("java", graal), Some("GraalVM"), "not Oracle's JDK");
        let pypy =
            "Python 3.11.13 (413c9b7f57f5, Jul 03 2025, 18:03:12)\n[PyPy 7.3.20 with GCC 13.3.1]\n";
        assert_eq!(vendor("python3", pypy), Some("PyPy"));
        assert_eq!(vendor("python", &fixture("python.stdout.txt")), None);
    }
}
