//! Read-only discovery of the host and of WSL distros. Every adapter reports a capability;
//! no adapter failure aborts a scan.

use std::time::Instant;

use steward_core::text::now_ms;
use steward_core::{
    Capability, CapabilityStatus, Component, Environment, Finding, Machine, OsInfo, PathEntry,
    Resources, ScanReport, ToolSearch, findings,
};

pub mod exec;
pub mod file;
pub mod identity;
pub mod langpkg;
pub mod macos;
pub mod repo;
pub mod resources;
pub mod tools;
pub mod unix;
pub mod windows;
pub mod wsl;

use exec::{Exec, HostExec};
use wsl::WslDistro;

/// Platform-specific scan output before findings are computed.
#[derive(Debug, Default)]
pub(crate) struct Parts {
    pub os: Option<OsInfo>,
    pub capabilities: Vec<Capability>,
    pub components: Vec<Component>,
    pub path_entries: Vec<PathEntry>,
    /// Tools that were found and did not answer; `None` when none could be looked for.
    pub no_answer: Option<Vec<String>>,
    /// Set when steward itself runs inside a WSL distro (the "host" is then that distro).
    pub inside_wsl: Option<String>,
    /// WSL distros seen from a Windows host.
    pub wsl: Option<Vec<WslDistro>>,
    /// Findings an adapter computed itself (the host `.wslconfig` check).
    pub findings: Vec<Finding>,
}

#[derive(Debug)]
pub struct HostScan {
    pub machine: Machine,
    pub report: ScanReport,
    /// `None` when enumeration was not possible (not Windows, WSL missing or failing).
    pub wsl_distros: Option<Vec<WslDistro>>,
}

/// Scans the machine steward runs on. Never starts WSL distros.
pub async fn scan_host(exec: &HostExec) -> HostScan {
    let started_at_ms = now_ms();
    let t0 = Instant::now();

    let t = Instant::now();
    let (hostname, hardware) = resources::host_hardware();
    let (id, identity_stable, id_cap) = match identity::raw_machine_id(exec).await {
        Ok(raw) => (
            identity::hash_machine_id(&raw),
            true,
            Capability::new("identity", CapabilityStatus::Available),
        ),
        Err(e) => (
            identity::hash_machine_id(&format!(
                "hostname:{}",
                hostname.as_deref().unwrap_or("unknown")
            )),
            false,
            Capability::new("identity", CapabilityStatus::Available)
                .detail(format!("unstable identity derived from the hostname ({e})")),
        ),
    };
    let id_cap = id_cap.took(t);
    let mut machine = Machine {
        id,
        identity_stable,
        hostname,
        hardware,
    };
    machine.sanitize();

    let (resources, res_cap) = resources::host_resources();
    let parts = platform_scan(exec).await;

    let mut environment = match &parts.inside_wsl {
        Some(distro) => Environment::wsl(&machine.id, distro),
        None => Environment::host(&machine.id),
    };
    if parts.inside_wsl.is_some() {
        environment
            .attributes
            .insert("scanned_from".into(), "inside".into());
    }
    let mut capabilities = vec![id_cap, res_cap];
    capabilities.extend(parts.capabilities);
    let report = finish(
        environment,
        started_at_ms,
        t0,
        parts.os,
        resources,
        capabilities,
        parts.components,
        &parts.path_entries,
        parts.no_answer,
        parts.findings,
    );
    HostScan {
        machine,
        report,
        wsl_distros: parts.wsl,
    }
}

/// Scans one WSL distro from the Windows host through `exec` (a [`exec::WslExec`] in
/// production). The caller must have checked that the distro is running or that starting it
/// was allowed.
pub async fn scan_wsl_distro<E: Exec>(
    exec: &E,
    environment: Environment,
    vhdx_bytes: Option<u64>,
) -> ScanReport {
    let started_at_ms = now_ms();
    let t0 = Instant::now();
    let opts = unix::UnixOptions {
        skip_host_mounts: true,
        macos: false,
        root_disk: true,
    };
    let mut u = unix::discover(exec, opts).await;
    let (wsl_conf_cap, wsl_conf) = wsl::check_wsl_conf(exec).await;
    u.capabilities.push(wsl_conf_cap);
    // Memory is shared with the host VM and not reported per distro (avoids double counting).
    let resources = Resources {
        disks: u.root_disk.into_iter().collect(),
        wsl_vhdx_bytes: vhdx_bytes,
        ..Default::default()
    };
    finish(
        environment,
        started_at_ms,
        t0,
        u.os,
        resources,
        u.capabilities,
        u.components,
        &u.path_entries,
        u.no_answer,
        wsl_conf.into_iter().collect(),
    )
}

#[allow(clippy::too_many_arguments)]
fn finish(
    environment: Environment,
    started_at_ms: i64,
    t0: Instant,
    os: Option<OsInfo>,
    resources: Resources,
    capabilities: Vec<Capability>,
    components: Vec<Component>,
    path_entries: &[PathEntry],
    no_answer: Option<Vec<String>>,
    extra_findings: Vec<Finding>,
) -> ScanReport {
    let findings = [
        findings::low_disk_space(&resources.disks),
        findings::missing_path_entries(path_entries),
        findings::multiple_installations(&components, path_entries),
    ]
    .into_iter()
    .flatten()
    .chain(extra_findings)
    .collect();
    let tool_search = no_answer.map(|no_answer| ToolSearch {
        on_path: findings::on_path(&components, path_entries),
        no_answer,
    });
    let mut report = ScanReport {
        environment,
        started_at_ms,
        duration_ms: u64::try_from(t0.elapsed().as_millis()).unwrap_or(u64::MAX),
        os,
        resources,
        capabilities,
        components,
        findings,
        tool_search,
    };
    report.sanitize();
    report
}

/// The WSL distro steward itself runs in (`unknown` when WSL hides the name), or `None`.
pub fn running_inside_wsl() -> Option<String> {
    if !cfg!(all(unix, not(target_os = "macos"))) {
        return None;
    }
    let name = std::env::var("WSL_DISTRO_NAME")
        .ok()
        .filter(|n| !n.is_empty());
    let interop = std::path::Path::new("/proc/sys/fs/binfmt_misc/WSLInterop").exists();
    name.or_else(|| interop.then(|| "unknown".to_string()))
}

/// Selector of the environment steward runs in: `host`, or `wsl:<distro>` inside WSL.
pub fn local_selector() -> String {
    running_inside_wsl().map_or_else(|| "host".to_string(), |d| format!("wsl:{d}"))
}

#[cfg(unix)]
fn unsupported_wsl(detail: &str) -> Capability {
    Capability::new("wsl.distros", CapabilityStatus::Unsupported).detail(detail)
}

#[cfg(windows)]
async fn platform_scan(exec: &HostExec) -> Parts {
    windows::scan(exec).await
}

#[cfg(target_os = "macos")]
async fn platform_scan(exec: &HostExec) -> Parts {
    let opts = unix::UnixOptions {
        skip_host_mounts: false,
        macos: true,
        root_disk: false,
    };
    let u = unix::discover(exec, opts).await;
    let (apps, apps_cap) = macos::scan_bundles();
    let mut p = Parts {
        os: u.os,
        capabilities: u.capabilities,
        components: u.components,
        path_entries: u.path_entries,
        no_answer: u.no_answer,
        ..Default::default()
    };
    p.capabilities.push(apps_cap);
    p.capabilities
        .push(unsupported_wsl("WSL is a Windows feature"));
    p.components.extend(apps);
    p
}

#[cfg(all(unix, not(target_os = "macos")))]
async fn platform_scan(exec: &HostExec) -> Parts {
    let distro_name = std::env::var("WSL_DISTRO_NAME")
        .ok()
        .filter(|n| !n.is_empty());
    let osrelease = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    let opts = unix::UnixOptions {
        skip_host_mounts: unix::linux_host_skips_mounts(&osrelease, distro_name.as_deref()),
        macos: false,
        root_disk: false,
    };
    let u = unix::discover(exec, opts).await;
    let inside_wsl = running_inside_wsl();
    let mut p = Parts {
        os: u.os,
        capabilities: u.capabilities,
        components: u.components,
        path_entries: u.path_entries,
        no_answer: u.no_answer,
        ..Default::default()
    };
    p.capabilities
        .push(unsupported_wsl(if inside_wsl.is_some() {
            "running inside WSL; run steward from the Windows host to enumerate distros"
        } else {
            "WSL is a Windows feature"
        }));
    p.inside_wsl = inside_wsl;
    p
}
