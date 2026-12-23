#![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

//! Discovery orchestration against recorded and simulated command output. No real processes.

use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use steward_core::version::Scheme;
use steward_core::{CapabilityStatus, Component, ComponentKind, EnvKind, Environment, ScanReport};
use steward_discovery::exec::{CommandOutput, Exec, ExecError};
use steward_discovery::langpkg::{self, DIR_EXISTS_SCRIPT};
use steward_discovery::tools::OWN_DIR_FIRST_SCRIPT;
use steward_discovery::unix::{APT_LISTS_SCRIPT, APT_ORIGINS_SCRIPT, APT_SIMULATE_SCRIPT};
use steward_discovery::wsl::WSL_CONF_SCRIPT;
use steward_discovery::{scan_wsl_distro, windows};

type Handler = dyn Fn(&str, &[&str]) -> Result<CommandOutput, ExecError> + Sync;

/// Answers commands from fixtures and records every call.
struct FixtureExec {
    handler: Box<Handler>,
    calls: Mutex<Vec<Vec<String>>>,
}

impl FixtureExec {
    fn new(
        handler: impl Fn(&str, &[&str]) -> Result<CommandOutput, ExecError> + Sync + 'static,
    ) -> Self {
        Self {
            handler: Box::new(handler),
            calls: Mutex::new(Vec::new()),
        }
    }
}

impl Exec for FixtureExec {
    async fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput, ExecError> {
        let mut call = vec![program.to_string()];
        call.extend(args.iter().map(|s| s.to_string()));
        self.calls.lock().unwrap().push(call);
        // Version probes arrive wrapped: `/bin/sh -c PROBE sh <dir> <program> <args...>`.
        if program == "/bin/sh" && args.get(1) == Some(&OWN_DIR_FIRST_SCRIPT) {
            assert!(
                args[4].starts_with(args[3]),
                "probe dir must be the program's own dir"
            );
            return (self.handler)(args[4], &args[5..]);
        }
        (self.handler)(program, args)
    }
}

fn fixture(path: &str) -> Vec<u8> {
    std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(path),
    )
    .unwrap()
}

fn ok(stdout: impl Into<Vec<u8>>) -> Result<CommandOutput, ExecError> {
    Ok(CommandOutput {
        code: Some(0),
        stdout: stdout.into(),
        stderr: vec![],
    })
}

fn exit(code: i32, stderr: &str) -> Result<CommandOutput, ExecError> {
    Ok(CommandOutput {
        code: Some(code),
        stdout: vec![],
        stderr: stderr.as_bytes().to_vec(),
    })
}

const NPM20: &str = "/home/user/.nvm/versions/node/v20.10.0/bin/npm";
const NPM22: &str = "/home/user/.nvm/versions/node/v22.23.4/bin/npm";
const CARGO: &str = "/home/user/.cargo/bin/cargo";
const RUSTUP: &str = "/home/user/.cargo/bin/rustup";
const TOOLCHAIN: &str = "/home/user/.rustup/toolchains/stable-x86_64-unknown-linux-gnu";
const GO: &str = "/usr/local/go/bin/go";

/// A WSL Ubuntu with system node plus two nvm nodes (each with npm, pnpm failing its probe),
/// rustup with cargo, Go without installed binaries, dpkg only, no other package managers.
fn ubuntu(program: &str, args: &[&str]) -> Result<CommandOutput, ExecError> {
    if program == "/bin/sh" {
        let script = args.get(1).copied().unwrap_or_default();
        return if script.starts_with("# steward-locate") {
            ok(fixture("sim/locate-ubuntu-nvm.txt"))
        } else if script.contains("os-release") {
            ok(fixture("unix/os-release-ubuntu-26.04.txt"))
        } else if script.contains("uname") {
            ok(fixture("unix/uname-wsl.txt"))
        } else if script.contains("df -kP") {
            ok(fixture("unix/df-root-wsl.txt"))
        } else if script == APT_SIMULATE_SCRIPT && args[3..] == ["/usr/bin/apt-get"] {
            ok(fixture("unix/apt-get-s-dist-upgrade.txt"))
        } else if script == APT_ORIGINS_SCRIPT && args[3..] == ["/usr/bin/apt-get"] {
            ok(fixture("unix/apt-cache-policy.txt"))
        } else if script == APT_LISTS_SCRIPT {
            ok(fixture("unix/apt-lists-stat.txt"))
        } else if script == WSL_CONF_SCRIPT {
            ok("[boot]\nsystemd=true\n\n[user]\ndefault=user\n")
        } else if script == DIR_EXISTS_SCRIPT {
            exit(1, "") // No `go install` has created GOPATH/bin yet.
        } else {
            exit(2, "unexpected script")
        };
    }
    let nvm = "/home/user/.nvm/versions/node";
    match (program, args) {
        ("/usr/bin/python3", _) => ok("Python 3.14.2\n"),
        ("/usr/bin/git", _) => ok("git version 2.53.0\n"),
        ("/usr/bin/node", _) => ok("v18.19.1\n"),
        (p, _) if p == format!("{nvm}/v20.10.0/bin/node") => ok("v20.10.0\n"),
        (p, _) if p == format!("{nvm}/v22.23.4/bin/node") => ok("v22.23.4\n"),
        // npm exits 1 when it reports problems, and still prints the listing.
        (NPM20, ["ls", ..]) => Ok(CommandOutput {
            code: Some(1),
            stdout: fixture("lang/npm-ls-problems.json"),
            stderr: b"npm error code ELSPROBLEMS\n".to_vec(),
        }),
        (NPM20, _) => ok("10.2.3\n"),
        (NPM22, ["ls", ..]) => ok(fixture("lang/npm-ls-nvm22.json")),
        (NPM22, _) => ok("10.9.9\n"),
        // Corepack with network disabled cannot fetch pnpm.
        (p, _) if p == format!("{nvm}/v22.23.4/bin/pnpm") => {
            exit(1, "Error: Network access disabled by the environment")
        }
        (CARGO, ["install", "--list"]) => ok(fixture("lang/cargo-install-list.txt")),
        (CARGO, _) => ok("cargo 1.100.1 (840b83a10 2026-11-20)\n"),
        (RUSTUP, ["toolchain", "list", "-v"]) => ok(fixture("lang/rustup-toolchain-list-wsl.txt")),
        (RUSTUP, _) => ok("rustup 1.29.0 (28d1352db 2026-03-05)\n"),
        (p, ["--version"]) if p == format!("{TOOLCHAIN}/bin/rustc") => {
            ok(fixture("lang/rustc-version.txt"))
        }
        (GO, ["env", ..]) => {
            ok(r#"{"GOBIN": "", "GOPATH": "/home/user/go:/opt/go", "GOROOT": "/usr/local/go"}"#)
        }
        (GO, ["version"]) => ok("go version go1.27.0 linux/amd64\n"),
        ("/usr/bin/dpkg-query", _) => ok(fixture("unix/dpkg-query.txt")),
        _ => Err(ExecError::NotFound),
    }
}

fn status(r: &ScanReport, id: &str) -> CapabilityStatus {
    r.capability(id)
        .unwrap_or_else(|| panic!("capability {id} missing"))
        .status
}

async fn scan(exec: &FixtureExec) -> ScanReport {
    scan_wsl_distro(exec, Environment::wsl("m1", "Ubuntu-26.04"), Some(42 << 30)).await
}

#[tokio::test]
async fn simulated_wsl_ubuntu_with_nvm_and_system_node() {
    let exec = FixtureExec::new(ubuntu);
    let r = scan(&exec).await;

    // The caller (WSL) decides to skip Windows drive mounts: flag "1" is the first positional.
    let calls = exec.calls.lock().unwrap();
    let locate = calls
        .iter()
        .find(|c| c.get(2).is_some_and(|s| s.starts_with("# steward-locate")))
        .unwrap();
    assert_eq!(&locate[..2], ["/bin/sh", "-c"]);
    assert_eq!(locate[3..5], ["sh", "1"]);
    assert!(locate.contains(&"dpkg-query".to_string()));
    drop(calls);

    assert_eq!(r.environment.kind, EnvKind::Wsl);
    assert_eq!(r.os.as_ref().unwrap().name, "Ubuntu 26.04.1 LTS");
    assert!(
        r.os.as_ref()
            .unwrap()
            .kernel
            .as_deref()
            .unwrap()
            .contains("microsoft-standard-WSL2")
    );

    let nodes: Vec<_> = r.components.iter().filter(|c| c.name == "node").collect();
    let versions: Vec<_> = nodes
        .iter()
        .map(|c| c.version.as_deref().unwrap())
        .collect();
    assert_eq!(versions, ["18.19.1", "20.10.0", "22.23.4"]);
    let hints: Vec<_> = nodes
        .iter()
        .map(|c| c.install_hint.as_deref().unwrap())
        .collect();
    assert_eq!(hints, ["system-package", "nvm", "nvm"]);
    assert!(nodes.iter().all(|c| c.key.starts_with("tool:node:/")));

    // /usr/bin/python3 and /bin/python3 are the same binary: one install.
    assert_eq!(
        r.components
            .iter()
            .filter(|c| c.name == "python3" && c.kind == ComponentKind::Tool)
            .count(),
        1
    );
    assert!(
        r.components
            .iter()
            .all(|c| !c.location.as_deref().unwrap_or("").starts_with("/mnt/"))
    );
    assert!(
        r.components.iter().all(|c| c.name != "pnpm"),
        "failed probe is not an install"
    );
    // What a comparison with a project needs: which are on PATH, and which did not answer.
    let search = r.tool_search.as_ref().unwrap();
    assert!(search.on_path.contains(&"tool:node:/usr/bin/node".into()));
    assert!(!search.on_path.iter().any(|k| k.contains("/.nvm/")));
    assert_eq!(search.no_answer, ["pnpm"]);

    let tools = r.capability("tools").unwrap();
    assert_eq!(tools.status, CapabilityStatus::Available);
    let detail = tools.detail.as_deref().unwrap();
    assert!(
        detail.contains("skipped 48 Windows host dirs under /mnt"),
        "{detail}"
    );
    assert!(
        detail.contains("pnpm (exit 1: Error: Network access disabled"),
        "{detail}"
    );

    assert_eq!(status(&r, "packages.dpkg"), CapabilityStatus::Available);
    let pkgs = r
        .components
        .iter()
        .filter(|c| c.source == "packages.dpkg")
        .count();
    assert_eq!(
        r.capability("packages.dpkg").unwrap().item_count,
        Some(pkgs)
    );
    for missing in [
        "packages.rpm",
        "packages.pacman",
        "packages.flatpak",
        "packages.snap",
    ] {
        assert_eq!(
            status(&r, missing),
            CapabilityStatus::Unavailable,
            "{missing}"
        );
    }

    let multi = r
        .findings
        .iter()
        .find(|f| f.id == "tools.multiple_installations")
        .unwrap();
    assert_eq!(
        multi.items[0],
        "node: /usr/bin/node (18.19.1, first on PATH); \
         /home/user/.nvm/versions/node/v20.10.0/bin/node (20.10.0, not on PATH); \
         /home/user/.nvm/versions/node/v22.23.4/bin/node (22.23.4, not on PATH)"
    );
    let path = r
        .findings
        .iter()
        .find(|f| f.id == "path.missing_entries")
        .unwrap();
    assert_eq!(path.items, ["/home/user/.missing/bin (missing)"]);

    assert_eq!(r.resources.disks.len(), 1);
    assert_eq!(r.resources.wsl_vhdx_bytes, Some(42 << 30));
    assert_eq!(
        r.resources.memory_available_bytes, None,
        "WSL memory is not double counted"
    );
    assert!(r.capabilities.iter().all(|c| c.duration_ms < 60_000));
}

fn by_key<'a>(r: &'a ScanReport, key: &str) -> &'a Component {
    r.components
        .iter()
        .find(|c| c.key == key)
        .unwrap_or_else(|| panic!("component {key} missing"))
}

fn detail(r: &ScanReport, id: &str) -> String {
    r.capability(id).unwrap().detail.clone().unwrap_or_default()
}

#[tokio::test]
async fn simulated_wsl_ubuntu_lists_language_packages() {
    let exec = FixtureExec::new(ubuntu);
    let r = scan(&exec).await;

    for id in langpkg::CAPABILITIES {
        assert!(r.capability(id).is_some(), "{id}");
    }
    // Each nvm node has its own globals: the same package under two npm installs is two keys.
    assert_eq!(status(&r, "packages.npm"), CapabilityStatus::Available);
    assert_eq!(r.capability("packages.npm").unwrap().item_count, Some(6));
    let old = by_key(&r, &format!("npm:{NPM20}:npm"));
    let new = by_key(&r, &format!("npm:{NPM22}:npm"));
    assert_eq!(
        (old.version.as_deref(), new.version.as_deref()),
        (Some("10.2.3"), Some("10.9.9"))
    );
    assert_eq!(
        (old.location.as_deref(), new.location.as_deref()),
        (Some(NPM20), Some(NPM22))
    );
    assert_eq!(by_key(&r, &format!("npm:{NPM20}:typescript")).version, None);
    assert!(
        detail(&r, "packages.npm").contains("npm reported 2 problem(s)"),
        "{}",
        detail(&r, "packages.npm")
    );

    // pnpm failed its version probe, so it is not an install.
    assert_eq!(status(&r, "packages.pnpm"), CapabilityStatus::Unavailable);
    assert_eq!(detail(&r, "packages.pnpm"), "pnpm not found");
    for id in ["packages.pip", "packages.uv"] {
        assert_eq!(status(&r, id), CapabilityStatus::Unavailable, "{id}");
    }

    assert_eq!(status(&r, "packages.cargo"), CapabilityStatus::Available);
    assert_eq!(r.capability("packages.cargo").unwrap().item_count, Some(5));
    let rg = by_key(&r, "cargo:ripgrep");
    assert_eq!(rg.location.as_deref(), Some(CARGO));
    assert_eq!(rg.ecosystem.as_deref(), Some("crates.io"));

    let stable = by_key(&r, "rustup:stable-x86_64-unknown-linux-gnu");
    assert_eq!(stable.version.as_deref(), Some("1.100.1"));
    assert_eq!(stable.location.as_deref(), Some(TOOLCHAIN));
    assert_eq!(stable.scheme, Some(Scheme::Semver));
    assert_eq!(status(&r, "packages.rustup"), CapabilityStatus::Available);

    // GOBIN is empty: the first GOPATH entry's bin, checked before `go version -m` runs.
    assert_eq!(status(&r, "packages.go"), CapabilityStatus::Available);
    assert_eq!(r.capability("packages.go").unwrap().item_count, Some(0));
    assert_eq!(
        detail(&r, "packages.go"),
        "/home/user/go/bin does not exist"
    );

    let calls = exec.calls.lock().unwrap();
    let dir_check = calls
        .iter()
        .find(|c| c.get(2).map(String::as_str) == Some(DIR_EXISTS_SCRIPT))
        .unwrap();
    assert_eq!(dir_check[3..], ["sh", "/home/user/go/bin"]);
    assert!(
        !calls.iter().any(|c| c.iter().any(|a| a == "-m")),
        "no listing for a missing directory"
    );
    // Listings run like probes: through the own-dir-first script, never the bare program.
    assert!(
        calls
            .iter()
            .all(|c| ![NPM20, NPM22, CARGO, RUSTUP, GO].contains(&c[0].as_str()))
    );
    drop(calls);

    for c in r
        .components
        .iter()
        .filter(|c| c.kind == ComponentKind::Package)
    {
        assert!(c.source.starts_with("packages."), "{c:?}");
        assert!(c.location.is_some() || c.source == "packages.dpkg", "{c:?}");
    }
}

#[tokio::test]
async fn garbage_from_one_language_listing_fails_only_that_manager() {
    let exec = FixtureExec::new(|program, args| match (program, args) {
        (CARGO, ["install", ..]) => ok("<html>\u{1b}[31mproxy error</html>\n"),
        _ => ubuntu(program, args),
    });
    let r = scan(&exec).await;
    assert_eq!(status(&r, "packages.cargo"), CapabilityStatus::Failed);
    assert!(
        detail(&r, "packages.cargo").starts_with(&format!("{CARGO}: unrecognized line")),
        "{}",
        detail(&r, "packages.cargo")
    );
    assert!(r.components.iter().all(|c| c.source != "packages.cargo"));
    for id in ["tools", "packages.dpkg", "packages.npm", "packages.rustup"] {
        assert_eq!(status(&r, id), CapabilityStatus::Available, "{id}");
    }
}

#[tokio::test]
async fn a_timed_out_install_fails_the_manager_but_keeps_the_others() {
    let exec = FixtureExec::new(|program, args| match (program, args) {
        (NPM22, ["ls", ..]) => Err(ExecError::Timeout(Duration::from_secs(15))),
        (p, ["--version"]) if p.ends_with("/bin/rustc") => {
            Err(ExecError::Timeout(Duration::from_secs(15)))
        }
        _ => ubuntu(program, args),
    });
    let r = scan(&exec).await;

    // A failed source is not compared (ADR-005): the v22 globals cannot read as removed.
    assert_eq!(status(&r, "packages.npm"), CapabilityStatus::Failed);
    let npm = detail(&r, "packages.npm");
    assert!(
        npm.contains(&format!("{NPM22}: timed out after 15s")),
        "{npm}"
    );
    let listed: Vec<_> = r
        .components
        .iter()
        .filter(|c| c.source == "packages.npm")
        .map(|c| c.location.as_deref().unwrap())
        .collect();
    assert_eq!(listed, [NPM20; 4]);

    // A toolchain whose rustc does not answer is still listed, without a version.
    assert_eq!(status(&r, "packages.rustup"), CapabilityStatus::Available);
    assert_eq!(
        by_key(&r, "rustup:stable-x86_64-unknown-linux-gnu").version,
        None
    );
    assert!(
        detail(&r, "packages.rustup")
            .contains("stable-x86_64-unknown-linux-gnu: rustc failed (timed out after 15s)"),
        "{}",
        detail(&r, "packages.rustup")
    );
    assert_eq!(status(&r, "packages.cargo"), CapabilityStatus::Available);
}

fn tool(name: &str, path: &str) -> Component {
    Component {
        key: format!("tool:{name}:{path}"),
        kind: ComponentKind::Tool,
        name: name.to_string(),
        version: None,
        source: "tools".to_string(),
        install_hint: None,
        location: Some(path.to_string()),
        canonical: None,
        publisher: None,
        ecosystem: None,
        package_id: None,
        package_version: None,
        scheme: None,
        candidate: None,
    }
}

/// Windows mode: managers run directly, pip and pip3 in one directory are one install, two
/// pnpm executables sharing a global directory list it once.
#[tokio::test]
async fn windows_language_packages_run_managers_directly() {
    let stable = r"C:\Users\user\.rustup\toolchains\stable-x86_64-pc-windows-msvc";
    let exec = FixtureExec::new(move |program, args| match (program, args) {
        (r"C:\nodejs\npm.cmd", ["ls", ..]) => ok(fixture("lang/npm-ls-windows.json")),
        (r"C:\a\pnpm.exe" | r"C:\b\pnpm.cmd", ["ls", ..]) => ok(fixture("lang/pnpm-ls.json")),
        (r"C:\Py\Scripts\pip.exe", ["list", ..]) => ok(fixture("lang/pip-list-user.json")),
        (r"C:\Other\pip3.exe", ["list", ..]) => ok(fixture("lang/pip-list-user-empty.json")),
        (r"C:\uv\uv.exe", ["tool", ..]) => ok(fixture("lang/uv-tool-list-windows.txt")),
        (r"C:\Go\bin\go.exe", ["env", ..]) => {
            ok(r#"{"GOBIN": "C:\\steward-test-no-such-dir\\bin", "GOPATH": "", "GOROOT": ""}"#)
        }
        (r"C:\Users\user\.cargo\bin\rustup.exe", ["toolchain", ..]) => {
            ok(fixture("lang/rustup-toolchain-list-windows.txt"))
        }
        (p, ["--version"]) if p == format!(r"{stable}\bin\rustc.exe") => {
            ok(fixture("lang/rustc-version.txt"))
        }
        (p, ["--version"]) if p.ends_with(r"\bin\rustc.exe") => exit(1, "error: broken"),
        _ => exit(2, "unexpected command"),
    });
    let tools = [
        tool("npm", r"C:\nodejs\npm.cmd"),
        tool("pnpm", r"C:\a\pnpm.exe"),
        tool("pnpm", r"C:\b\pnpm.cmd"),
        tool("pip3", r"C:\Py\Scripts\pip3.exe"),
        tool("pip", r"C:\Py\Scripts\pip.exe"),
        tool("pip3", r"C:\Other\pip3.exe"),
        tool("uv", r"C:\uv\uv.exe"),
        tool("go", r"C:\Go\bin\go.exe"),
        tool("rustup", r"C:\Users\user\.cargo\bin\rustup.exe"),
    ];
    let (caps, comps) = langpkg::discover(&exec, &tools, false).await;

    let ids: Vec<_> = caps.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, langpkg::CAPABILITIES);
    let cap = |id: &str| caps.iter().find(|c| c.id == id).unwrap();
    let count = |id: &str| comps.iter().filter(|c| c.source == id).count();

    let calls = exec.calls.lock().unwrap();
    assert!(
        calls.iter().all(|c| c[0] != "/bin/sh"),
        "no shell on Windows"
    );
    let pips: Vec<_> = calls
        .iter()
        .filter(|c| c[1] == "list")
        .map(|c| c[0].as_str())
        .collect();
    assert_eq!(pips, [r"C:\Py\Scripts\pip.exe", r"C:\Other\pip3.exe"]);
    drop(calls);

    assert_eq!(cap("packages.npm").item_count, Some(4));
    assert_eq!(cap("packages.pnpm").status, CapabilityStatus::Available);
    assert_eq!(
        count("packages.pnpm"),
        2,
        "one global directory, listed once"
    );
    assert!(
        cap("packages.pnpm")
            .detail
            .as_deref()
            .unwrap()
            .contains(r"C:\b\pnpm.cmd: 0 listed")
    );
    assert_eq!(cap("packages.cargo").status, CapabilityStatus::Unavailable);
    assert_eq!(cap("packages.pip").item_count, Some(6));
    let zope = comps
        .iter()
        .find(|c| c.key == r"pip:C:\Py\Scripts\pip.exe:zope-interface")
        .unwrap();
    assert_eq!(zope.location.as_deref(), Some(r"C:\Py\Scripts\pip.exe"));
    assert_eq!(cap("packages.uv").item_count, Some(2));
    assert_eq!(cap("packages.go").status, CapabilityStatus::Available);
    assert_eq!(cap("packages.go").item_count, Some(0));
    assert!(
        cap("packages.go")
            .detail
            .as_deref()
            .unwrap()
            .ends_with("does not exist")
    );

    assert_eq!(cap("packages.rustup").status, CapabilityStatus::Available);
    let versions: Vec<_> = comps
        .iter()
        .filter(|c| c.source == "packages.rustup")
        .map(|c| c.version.as_deref())
        .collect();
    assert_eq!(versions, [Some("1.100.1"), None]);
    assert!(
        cap("packages.rustup")
            .detail
            .as_deref()
            .unwrap()
            .contains("1.100-x86_64-pc-windows-msvc: rustc failed (exit 1: error: broken)")
    );
    assert!(
        comps
            .iter()
            .all(|c| c.kind == ComponentKind::Package && c.location.is_some())
    );
}

#[tokio::test]
async fn timeouts_and_nonzero_exits_become_notes_not_installs() {
    let exec = FixtureExec::new(|program, args| match program {
        "/usr/bin/git" => Err(ExecError::Timeout(Duration::from_secs(15))),
        "/usr/bin/python3" => exit(127, "python3: cannot execute"),
        "/usr/bin/dpkg-query" => Err(ExecError::Timeout(Duration::from_secs(15))),
        _ => ubuntu(program, args),
    });
    let r = scan(&exec).await;
    assert_eq!(status(&r, "tools"), CapabilityStatus::Available);
    assert!(
        r.components
            .iter()
            .all(|c| c.name != "git" && c.name != "python3")
    );
    assert_eq!(r.components.iter().filter(|c| c.name == "node").count(), 3);
    let detail = r.capability("tools").unwrap().detail.clone().unwrap();
    assert!(
        detail.contains("/usr/bin/git (timed out after 15s)"),
        "{detail}"
    );
    assert!(
        detail.contains("/usr/bin/python3 (exit 127: python3: cannot execute)"),
        "{detail}"
    );
    assert_eq!(status(&r, "packages.dpkg"), CapabilityStatus::Failed);
    assert!(r.components.iter().all(|c| c.source != "packages.dpkg"));
    let mut no_answer = r.tool_search.unwrap().no_answer;
    no_answer.sort();
    assert_eq!(no_answer, ["git", "pnpm", "python3"]);
}

#[tokio::test]
async fn garbage_output_fails_capabilities_without_panicking() {
    let exec = FixtureExec::new(|_, _| {
        Ok(CommandOutput {
            code: Some(0),
            stdout: vec![0xff, 0xfe, 0x1b, b'[', b'2', b'J', 0, b'\n', 0x80],
            stderr: vec![0xc3],
        })
    });
    let r = scan(&exec).await;
    assert_eq!(status(&r, "os"), CapabilityStatus::Failed);
    assert_eq!(status(&r, "tools"), CapabilityStatus::Failed);
    assert_eq!(status(&r, "packages.dpkg"), CapabilityStatus::Skipped);
    for id in langpkg::CAPABILITIES {
        assert_eq!(status(&r, id), CapabilityStatus::Skipped, "{id}");
    }
    assert!(r.components.is_empty());
    assert!(r.os.is_none());
    assert_eq!(
        r.tool_search, None,
        "nothing is known, which is not nothing found"
    );
}

#[tokio::test]
async fn garbage_from_one_package_manager_fails_only_that_source() {
    let exec = FixtureExec::new(|program, args| match program {
        "/usr/bin/dpkg-query" => ok("<html>\u{1b}[31mproxy error</html>\n"),
        _ => ubuntu(program, args),
    });
    let r = scan(&exec).await;
    assert_eq!(status(&r, "packages.dpkg"), CapabilityStatus::Failed);
    assert_eq!(status(&r, "tools"), CapabilityStatus::Available);
    assert!(!r.components.is_empty());
}

#[tokio::test]
async fn unreachable_distro_reports_failures() {
    let exec = FixtureExec::new(|_, _| {
        Err(ExecError::Io(
            "wsl.exe: The system cannot find the file specified".into(),
        ))
    });
    let r = scan(&exec).await;
    for id in ["os", "tools", "resources"] {
        assert_eq!(status(&r, id), CapabilityStatus::Failed, "{id}");
    }
}

#[tokio::test]
async fn control_characters_in_tool_output_are_stripped() {
    let exec = FixtureExec::new(|program, args| match (program, args) {
        ("/usr/bin/dpkg-query", _) => {
            ok("ev\u{1b}[2Jil\t1.0\u{9b}31m\u{202e}\tamd64\tii \tsr\u{1b}c\t0.9\u{7}\n")
        }
        // JSON escapes decode to real control characters.
        (NPM22, ["ls", ..]) => {
            ok(r#"{"dependencies": {"ev\u001b[2Jil": {"version": "1.0\u009b31m\u202e"}}}"#)
        }
        (CARGO, ["install", ..]) => ok("cr\u{1b}]0;x\u{7}ate v1.0.0\u{202e}:\n    bin\n"),
        ("/bin/sh", ["-c", script, ..]) if script.starts_with("# steward-locate") => {
            let found = String::from_utf8(fixture("sim/locate-ubuntu-nvm.txt")).unwrap();
            let dir = "/opt/ev\u{1b}il";
            ok(format!("P\t1\t{dir}\nC\tuv\t{dir}/uv\t{dir}/uv\n{found}"))
        }
        ("/opt/ev\u{1b}il/uv", ["--version"]) => ok("uv 0.11.2\n"),
        _ => ubuntu(program, args),
    });
    let r = scan(&exec).await;
    // The key of the tool and the one that says it is on PATH are cleaned alike.
    let uv = "tool:uv:/opt/evil/uv".to_string();
    assert_eq!(by_key(&r, &uv).version.as_deref(), Some("0.11.2"));
    assert!(r.tool_search.as_ref().unwrap().on_path.contains(&uv));
    let npm = by_key(&r, &format!("npm:{NPM22}:ev[2Jil"));
    assert_eq!(
        (npm.name.as_str(), npm.version.as_deref()),
        ("ev[2Jil", Some("1.031m"))
    );
    let cargo = by_key(&r, "cargo:cr]0;xate");
    assert_eq!(cargo.version.as_deref(), Some("1.0.0"));
    let pkg = r
        .components
        .iter()
        .find(|c| c.source == "packages.dpkg")
        .unwrap();
    assert_eq!(
        (pkg.key.as_str(), pkg.name.as_str()),
        ("dpkg:ev[2Jil:amd64", "ev[2Jil")
    );
    assert_eq!(pkg.version.as_deref(), Some("1.031m"));
    assert_eq!(
        (pkg.package_id.as_deref(), pkg.package_version.as_deref()),
        (Some("src"), Some("0.9"))
    );
    for c in &r.components {
        for s in [
            &c.version,
            &c.location,
            &c.publisher,
            &c.package_id,
            &c.package_version,
        ]
        .into_iter()
        .flatten()
        .chain([&c.key, &c.name])
        {
            assert!(!s.chars().any(char::is_control), "{s:?}");
        }
    }
}

#[tokio::test]
async fn apt_candidates_attach_to_dpkg_packages() {
    let exec = FixtureExec::new(|program, args| match program {
        "/usr/bin/dpkg-query" => ok(fixture("unix/dpkg-query-upgradable.txt")),
        _ => ubuntu(program, args),
    });
    let r = scan(&exec).await;
    let cap = r.capability("candidates.apt").unwrap();
    assert_eq!(cap.status, CapabilityStatus::Available);
    assert_eq!(cap.item_count, None, "not a diff source");
    assert_eq!(
        cap.detail.as_deref(),
        Some(
            "55 candidates from package lists on disk, newest index dated 2026-12-16; \
             2 new dependencies not counted"
        )
    );
    let dpkg: Vec<_> = r
        .components
        .iter()
        .filter(|c| c.source == "packages.dpkg")
        .collect();
    assert_eq!(dpkg.len(), 55);
    assert!(dpkg.iter().all(|c| c.candidate.is_some()));
    assert!(
        r.components
            .iter()
            .filter(|c| c.source != "packages.dpkg")
            .all(|c| c.candidate.is_none())
    );
    let wget = by_key(&r, "dpkg:wget:amd64").candidate.as_ref().unwrap();
    assert_eq!(
        (wget.version.as_str(), wget.origin.as_deref()),
        ("1.25.0-2ubuntu4.5", Some("Ubuntu:26.04/resolute-security"))
    );

    // The simulated distro lists 13 base packages: three have candidates, the rest are counted.
    let r = scan(&FixtureExec::new(ubuntu)).await;
    assert!(
        detail(&r, "candidates.apt").ends_with("; 52 not among the installed packages"),
        "{}",
        detail(&r, "candidates.apt")
    );
}

#[tokio::test]
async fn packages_from_elsewhere_lose_the_distribution_ecosystem() {
    let exec = FixtureExec::new(|program, args| match program {
        "/usr/bin/dpkg-query" => {
            let row = |n: &str, v: &str, a: &str| format!("{n}\t{v}\t{a}\tii \t{n}\t{v}\n");
            ok(row("libc6", "2.43-2ubuntu2.8", "amd64")
                + &row("patch", "2.8-2ubuntu0.26.04.1", "amd64")
                + &row("docker-ce", "5:29.0.0-1~ubuntu.26.04~resolute", "amd64")
                + &row("acme-internal", "1.0", "all")
                + &row("unheard-of", "1.0", "all"))
        }
        _ => ubuntu(program, args),
    });
    let r = scan(&exec).await;
    assert_eq!(
        detail(&r, "origins.apt"),
        "2 packages from the distribution; from elsewhere: docker-ce, acme-internal, unheard-of"
    );
    for (key, ecosystem) in [
        ("dpkg:libc6:amd64", Some("deb")),
        ("dpkg:patch:amd64", Some("deb")),
        ("dpkg:docker-ce:amd64", None),
        ("dpkg:acme-internal:all", None),
        ("dpkg:unheard-of:all", None),
    ] {
        assert_eq!(by_key(&r, key).ecosystem.as_deref(), ecosystem, "{key}");
    }

    let broken = FixtureExec::new(|program, args| {
        if program == "/bin/sh" && args[1] == APT_ORIGINS_SCRIPT {
            return exit(
                100,
                "E: The package lists or status file could not be parsed",
            );
        }
        ubuntu(program, args)
    });
    let r = scan(&broken).await;
    let cap = r.capability("origins.apt").unwrap();
    assert_eq!(cap.status, CapabilityStatus::Failed);
}

#[tokio::test]
async fn apt_candidates_report_why_they_are_missing() {
    // apt-get fails: the dpkg packages stay, without candidates.
    let exec = FixtureExec::new(|program, args| {
        if program == "/bin/sh" && args[1] == APT_SIMULATE_SCRIPT {
            return exit(100, "E: Unable to lock directory /var/lib/apt/lists/");
        }
        ubuntu(program, args)
    });
    let r = scan(&exec).await;
    assert_eq!(status(&r, "candidates.apt"), CapabilityStatus::Failed);
    assert_eq!(
        detail(&r, "candidates.apt"),
        "/usr/bin/apt-get: exit 100: E: Unable to lock directory /var/lib/apt/lists/"
    );
    assert_eq!(status(&r, "packages.dpkg"), CapabilityStatus::Available);
    assert!(r.components.iter().all(|c| c.candidate.is_none()));

    // Output that is not an apt simulation.
    let exec = FixtureExec::new(|program, args| {
        if program == "/bin/sh" && args[1] == APT_SIMULATE_SCRIPT {
            return ok("<html>proxy</html>\n");
        }
        ubuntu(program, args)
    });
    let r = scan(&exec).await;
    assert_eq!(status(&r, "candidates.apt"), CapabilityStatus::Failed);
    assert!(detail(&r, "candidates.apt").contains("unrecognized output"));

    // dpkg failed: nothing to attach to, apt-get is not run.
    let exec = FixtureExec::new(|program, args| match program {
        "/usr/bin/dpkg-query" => exit(2, "dpkg-query: error"),
        _ => ubuntu(program, args),
    });
    let r = scan(&exec).await;
    assert_eq!(status(&r, "candidates.apt"), CapabilityStatus::Skipped);
    assert_eq!(detail(&r, "candidates.apt"), "no dpkg packages");
    assert!(
        !exec
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.get(2).is_some_and(|s| s == APT_SIMULATE_SCRIPT))
    );

    // No apt-get on the search path.
    let exec = FixtureExec::new(|program, args| {
        if program == "/bin/sh" && args[1].starts_with("# steward-locate") {
            let text = String::from_utf8(fixture("sim/locate-ubuntu-nvm.txt")).unwrap();
            return ok(text.replace("C\tapt-get\t/usr/bin/apt-get\t/usr/bin/apt-get\n", ""));
        }
        ubuntu(program, args)
    });
    let r = scan(&exec).await;
    assert_eq!(status(&r, "candidates.apt"), CapabilityStatus::Unavailable);
    assert_eq!(detail(&r, "candidates.apt"), "apt-get not found");
}

#[tokio::test]
async fn wsl_conf_is_checked_inside_the_distro() {
    let r = scan(&FixtureExec::new(ubuntu)).await;
    assert_eq!(status(&r, "wsl.config"), CapabilityStatus::Available);
    assert_eq!(detail(&r, "wsl.config"), "/etc/wsl.conf: 2 setting(s)");
    assert!(r.findings.iter().all(|f| f.id != "wsl.config"));

    let exec = FixtureExec::new(|program, args| {
        if program == "/bin/sh" && args[1] == WSL_CONF_SCRIPT {
            return ok("[boot]\nsystemd=yes\n[wsl2]\nmemory=8GB\n");
        }
        ubuntu(program, args)
    });
    let r = scan(&exec).await;
    let f = r.findings.iter().find(|f| f.id == "wsl.config").unwrap();
    assert_eq!(
        f.items[..2],
        [
            "[boot] systemd=yes: expected true or false",
            "[wsl2]: unknown section"
        ]
    );
    assert!(f.summary.starts_with("2 /etc/wsl.conf entr(ies)"));

    let exec = FixtureExec::new(|program, args| {
        if program == "/bin/sh" && args[1] == WSL_CONF_SCRIPT {
            return exit(3, "");
        }
        ubuntu(program, args)
    });
    let r = scan(&exec).await;
    assert_eq!(status(&r, "wsl.config"), CapabilityStatus::Available);
    assert_eq!(detail(&r, "wsl.config"), "no /etc/wsl.conf");

    let exec = FixtureExec::new(|program, args| {
        if program == "/bin/sh" && args[1] == WSL_CONF_SCRIPT {
            return exit(1, "cat: /etc/wsl.conf: Permission denied");
        }
        ubuntu(program, args)
    });
    let r = scan(&exec).await;
    assert_eq!(status(&r, "wsl.config"), CapabilityStatus::Failed);
    assert_eq!(
        detail(&r, "wsl.config"),
        "exit 1: cat: /etc/wsl.conf: Permission denied"
    );
}

#[tokio::test]
async fn choco_lists_packages_through_the_probed_choco() {
    const CHOCO: &str = r"C:\ProgramData\chocolatey\bin\choco.exe";
    let tools = [tool("choco", CHOCO)];
    let exec = FixtureExec::new(|program, args| match (program, args) {
        (CHOCO, ["list", "--limit-output"]) => ok(fixture("windows/choco-list.txt")),
        _ => Err(ExecError::NotFound),
    });
    let (cap, comps) = windows::list_choco(&exec, &tools).await;
    assert_eq!(
        (cap.id.as_str(), cap.status, cap.item_count),
        ("packages.choco", CapabilityStatus::Available, Some(27))
    );
    assert_eq!(comps.len(), 27);
    assert!(comps.iter().all(|c| c.location.as_deref() == Some(CHOCO)));
    let vscode = comps.iter().find(|c| c.key == "choco:vscode").unwrap();
    assert_eq!(vscode.version.as_deref(), Some("1.101.2"));

    let failing = FixtureExec::new(|_, _| exit(1, "Chocolatey is not installed correctly"));
    let (cap, comps) = windows::list_choco(&failing, &tools).await;
    assert_eq!(cap.status, CapabilityStatus::Failed);
    assert!(comps.is_empty());

    let (cap, _) = windows::list_choco(&exec, &[]).await;
    assert_eq!(
        (cap.status, cap.detail.as_deref()),
        (CapabilityStatus::Unavailable, Some("choco not found"))
    );
}

/// With any source besides the community repository a package may be a company's own, and
/// Chocolatey does not say which.
#[tokio::test]
async fn choco_packages_are_public_only_when_every_source_is() {
    const CHOCO: &str = r"C:\ProgramData\chocolatey\bin\choco.exe";
    let tools = [tool("choco", CHOCO)];
    let community = fixture("windows/choco-source-list.txt");
    let with = |more: &str| [community.clone(), more.as_bytes().to_vec()].concat();
    for (sources, status, public) in [
        (community.clone(), CapabilityStatus::Available, true),
        (
            with("corp|https://nuget.example.corp/|False|svc|||False|False|False\r\n"),
            CapabilityStatus::Available,
            false,
        ),
        (
            with("old|\\\\fileserver\\choco|True|||0|False|False|False\r\n"),
            CapabilityStatus::Available,
            false,
        ),
        (
            b"evil|https://community.chocolatey.org.example.com/api/v2/|False|||0|False|False|False"
                .to_vec(),
            CapabilityStatus::Available,
            false,
        ),
        (Vec::new(), CapabilityStatus::Available, false),
        (with("svc-user:secret"), CapabilityStatus::Failed, true),
    ] {
        let shown = String::from_utf8_lossy(&sources).into_owned();
        let exec = FixtureExec::new(move |_, args| match args {
            ["list", ..] => ok(fixture("windows/choco-list.txt")),
            ["source", "list", "--limit-output"] => ok(sources.clone()),
            _ => Err(ExecError::NotFound),
        });
        let (_, mut comps) = windows::list_choco(&exec, &tools).await;
        let cap = windows::choco_origins(&exec, &tools, &mut comps).await;
        assert_eq!((cap.id.as_str(), cap.status), ("origins.choco", status));
        assert!(
            comps.iter().all(|c| c.ecosystem.is_some() == public),
            "{shown}"
        );
        let detail = cap.detail.unwrap();
        for private in ["example", "svc", "fileserver"] {
            assert!(!detail.contains(private), "{detail}");
        }
    }
}

/// The listing a maintenance action checks before and after it runs reads exactly what the scan
/// reads: the same keys and versions, through the own-dir-first script on unix.
#[tokio::test]
async fn one_managers_listing_matches_the_scan() {
    let exec = FixtureExec::new(ubuntu);
    let r = scan(&exec).await;
    let scanned = |prefix: &str| -> Vec<(String, Option<String>)> {
        r.components
            .iter()
            .filter(|c| c.key.starts_with(prefix))
            .map(|c| (c.key.clone(), c.version.clone()))
            .collect()
    };
    for npm in [NPM20, NPM22] {
        let listed: Vec<(String, Option<String>)> = langpkg::list(&exec, true, "npm", npm)
            .await
            .unwrap()
            .into_iter()
            .map(|c| (c.key, c.version))
            .collect();
        assert!(!listed.is_empty());
        assert_eq!(listed, scanned(&format!("npm:{npm}:")), "{npm}");
    }
    let windows = FixtureExec::new(|program, args| match (program, args) {
        (r"C:\uv\uv.exe", ["tool", "list", ..]) => ok(fixture("lang/uv-tool-list-windows.txt")),
        ("/usr/bin/pipx", ["list", "--json"]) => ok(fixture("lang/pipx-list-wsl.json")),
        _ => exit(2, "error: unexpected command"),
    });
    let uv = langpkg::list(&windows, false, "uv", r"C:\uv\uv.exe").await;
    assert_eq!(
        uv.unwrap(),
        langpkg::parse_uv(&String::from_utf8(fixture("lang/uv-tool-list-windows.txt")).unwrap())
            .unwrap()
    );
    let pipx = langpkg::list(&windows, true, "pipx", "/usr/bin/pipx").await;
    assert!(pipx.unwrap().iter().all(|c| c.key.starts_with("pipx:")));
    // A failed listing is an error with the manager's first line, never an empty list.
    assert_eq!(
        langpkg::list(&windows, false, "uv", r"C:\other\uv.exe").await,
        Err("exit 2: error: unexpected command".to_string())
    );
    assert!(
        langpkg::list(&windows, false, "pip", r"C:\p\pip.exe")
            .await
            .is_err()
    );
}

/// `uname` says which kernel runs. Without an answer the scan says so, since its time limit is in the time the
/// part took.
#[tokio::test]
async fn a_uname_that_gives_no_answer_is_told() {
    let exec = FixtureExec::new(|program, args| {
        if args.get(1).is_some_and(|script| script.contains("uname")) {
            return Err(ExecError::Timeout(Duration::from_secs(15)));
        }
        ubuntu(program, args)
    });
    let report = scan_wsl_distro(&exec, Environment::wsl("m1", "Ubuntu"), None).await;
    let os = report.capability("os").unwrap();
    assert_eq!(os.detail.as_deref(), Some("uname: timed out after 15s"));
    assert_eq!(report.os.unwrap().kernel, None);
}
