#![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

//! Discovery orchestration against recorded and simulated command output. No real processes.

use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use steward_core::{CapabilityStatus, ComponentKind, EnvKind, Environment, ScanReport};
use steward_discovery::exec::{CommandOutput, Exec, ExecError};
use steward_discovery::scan_wsl_distro;
use steward_discovery::tools::OWN_DIR_FIRST_SCRIPT;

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

/// A WSL Ubuntu with system node plus two nvm nodes, dpkg only, no other package managers.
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
        } else {
            exit(2, "unexpected script")
        };
    }
    let nvm = "/home/user/.nvm/versions/node";
    match program {
        "/usr/bin/python3" => ok("Python 3.14.2\n"),
        "/usr/bin/git" => ok("git version 2.53.0\n"),
        "/usr/bin/node" => ok("v18.19.1\n"),
        p if p == format!("{nvm}/v20.10.0/bin/node") => ok("v20.10.0\n"),
        p if p == format!("{nvm}/v20.10.0/bin/npm") => ok("10.2.3\n"),
        p if p == format!("{nvm}/v22.23.4/bin/node") => ok("v22.23.4\n"),
        // Corepack with network disabled cannot fetch pnpm.
        p if p == format!("{nvm}/v22.23.4/bin/pnpm") => {
            exit(1, "Error: Network access disabled by the environment")
        }
        "/usr/bin/dpkg-query" => ok(fixture("unix/dpkg-query.txt")),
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
        .filter(|c| c.kind == ComponentKind::Package)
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
    assert!(
        r.components
            .iter()
            .all(|c| c.kind != ComponentKind::Package)
    );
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
    assert!(r.components.is_empty());
    assert!(r.os.is_none());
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
    let exec = FixtureExec::new(|program, args| match program {
        "/usr/bin/dpkg-query" => {
            ok("ev\u{1b}[2Jil\t1.0\u{9b}31m\u{202e}\tamd64\tii \tsr\u{1b}c\t0.9\u{7}\n")
        }
        _ => ubuntu(program, args),
    });
    let r = scan(&exec).await;
    let pkg = r
        .components
        .iter()
        .find(|c| c.kind == ComponentKind::Package)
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
