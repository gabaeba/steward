//! Host hardware and resource snapshot via sysinfo. Only memory, the CPU list and disks are
//! refreshed; processes are never enumerated.

use std::time::Instant;

use steward_core::{Capability, CapabilityStatus, DiskInfo, Hardware, Resources};
use sysinfo::{CpuRefreshKind, DiskRefreshKind, Disks, System};

pub fn host_hardware() -> (Option<String>, Hardware) {
    let hostname = System::host_name().ok().filter(|h| !h.is_empty());
    let mut hw = Hardware {
        physical_cores: System::physical_core_count().ok(),
        ..Default::default()
    };
    if let Ok(mut sys) = System::new() {
        sys.refresh_memory();
        sys.refresh_cpu_list(CpuRefreshKind::nothing());
        hw.cpu_brand = sys
            .cpus()
            .first()
            .map(|c| c.brand().trim().to_string())
            .filter(|b| !b.is_empty());
        hw.logical_cpus = Some(sys.cpus().len()).filter(|n| *n > 0);
        hw.total_memory_bytes = Some(sys.total_memory()).filter(|n| *n > 0);
    }
    (hostname, hw)
}

pub fn host_resources() -> (Resources, Capability) {
    let t = Instant::now();
    let mut r = Resources::default();
    let mut problems = Vec::new();
    match System::new() {
        Ok(mut sys) => {
            sys.refresh_memory();
            r.memory_available_bytes = Some(sys.available_memory());
            r.swap_total_bytes = Some(sys.total_swap());
            r.swap_used_bytes = Some(sys.used_swap());
        }
        Err(e) => problems.push(format!("memory: {e}")),
    }
    r.uptime_secs = System::uptime().ok();
    #[cfg(unix)]
    {
        r.load_average = System::load_average()
            .ok()
            .map(|l| [l.one, l.five, l.fifteen]);
    }
    match Disks::new_with_refreshed_list_specifics(DiskRefreshKind::nothing().with_storage()) {
        Ok(disks) => {
            r.disks = disks
                .iter()
                .map(|d| DiskInfo {
                    mount: d.mount_point().to_string_lossy().into_owned(),
                    fs: d.file_system().to_string_lossy().into_owned(),
                    total_bytes: d.total_space(),
                    available_bytes: d.available_space(),
                    removable: d.is_removable(),
                    used_bytes: None,
                })
                .collect();
        }
        Err(e) => problems.push(format!("disks: {e}")),
    }
    let cap = if problems.is_empty() {
        Capability::new("resources", CapabilityStatus::Available)
    } else {
        Capability::new("resources", CapabilityStatus::Failed).detail(problems.join("; "))
    };
    (r, cap.took(t))
}
