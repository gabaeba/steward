//! Real WSL scan, opt-in: `STEWARD_TEST_WSL_DISTRO=<running distro> cargo test -- --ignored`.
//! Read-only. Refuses to run against a stopped distro so it never starts one.
#![cfg(windows)]
#![allow(clippy::unwrap_used)]

use steward_core::{CapabilityStatus, EnvKind, Environment};
use steward_discovery::exec::{HostExec, WslExec};
use steward_discovery::{scan_wsl_distro, windows::enumerate_wsl};

#[tokio::test]
#[ignore = "needs a running WSL distro named in STEWARD_TEST_WSL_DISTRO"]
async fn scans_a_real_running_distro() {
    let Ok(name) = std::env::var("STEWARD_TEST_WSL_DISTRO") else {
        panic!("set STEWARD_TEST_WSL_DISTRO to a running distro name");
    };
    let cwd = std::env::temp_dir();
    let (cap, distros) = enumerate_wsl(&HostExec::new(cwd.clone())).await;
    assert_eq!(cap.status, CapabilityStatus::Available, "{cap:?}");
    let distro = distros
        .unwrap()
        .into_iter()
        .find(|d| d.name.eq_ignore_ascii_case(&name))
        .expect("distro listed");
    assert!(
        distro.running(),
        "{name} is not running; this test never starts distros"
    );

    let started = std::time::Instant::now();
    let r = scan_wsl_distro(
        &WslExec::new(&distro.name, cwd),
        Environment::wsl("test", &distro.name),
        distro.vhdx_bytes,
    )
    .await;
    println!("scan of {name} took {} ms", started.elapsed().as_millis());
    for c in &r.capabilities {
        println!(
            "{:<18} {:<11} {:>6} ms  {}",
            c.id,
            c.status.as_str(),
            c.duration_ms,
            c.detail.as_deref().unwrap_or("")
        );
    }

    assert_eq!(r.environment.kind, EnvKind::Wsl);
    assert_eq!(r.os.as_ref().map(|o| o.family.as_str()), Some("linux"));
    let tools = r.capability("tools").unwrap();
    assert_eq!(tools.status, CapabilityStatus::Available, "{tools:?}");
    assert!(
        tools
            .detail
            .as_deref()
            .unwrap_or("")
            .contains("Windows host dirs under /mnt"),
        "{tools:?}"
    );
    assert!(
        r.components
            .iter()
            .all(|c| !c.location.as_deref().unwrap_or("").starts_with("/mnt/"))
    );
    assert!(
        r.components
            .iter()
            .all(|c| !c.location.as_deref().unwrap_or("").contains(":\\"))
    );
    assert_eq!(
        r.capability("resources").map(|c| c.status),
        Some(CapabilityStatus::Available)
    );
}
