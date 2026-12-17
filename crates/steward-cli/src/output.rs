//! Text and JSON rendering. Text is short and grouped; a healthy machine prints little.

use std::path::Path;

use serde_json::{Value, json};
use steward_app::{EnvironmentRow, ScanResult};
use steward_core::diff::{Changes, Direction};
use steward_core::text::format_utc;
use steward_core::{
    CandidateVersion, CapabilityStatus, Component, ComponentKind, Environment, Finding, OsInfo,
    ScanReport, Severity,
};
use steward_discovery::wsl::{Disposition, WslDistro};
use steward_store::StoredScan;

const KINDS: [ComponentKind; 4] = [
    ComponentKind::Tool,
    ComponentKind::PackageManager,
    ComponentKind::App,
    ComponentKind::Package,
];

fn print_json(v: &Value) {
    println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
}

fn secs(ms: u128) -> String {
    format!("{:.1} s", ms as f64 / 1000.0)
}

fn plural(kind: ComponentKind, n: usize) -> String {
    let word = match kind {
        ComponentKind::Tool => "tool",
        ComponentKind::PackageManager => "package manager",
        ComponentKind::App => "app",
        ComponentKind::Package => "package",
    };
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

fn counts(r: &ScanReport) -> Vec<(ComponentKind, usize)> {
    KINDS
        .iter()
        .map(|k| (*k, r.components.iter().filter(|c| c.kind == *k).count()))
        .filter(|(_, n)| *n > 0)
        .collect()
}

fn os_line(os: Option<&OsInfo>) -> String {
    os.map_or_else(|| "OS unknown".to_string(), OsInfo::display)
}

fn changes_summary(c: &Changes) -> String {
    if c.is_empty() {
        return "no changes".into();
    }
    let mut parts = Vec::new();
    if c.os.is_some() {
        parts.push("OS changed".to_string());
    }
    for (n, label) in [
        (c.added.len(), "added"),
        (c.removed.len(), "removed"),
        (c.changed.len(), "version changes"),
    ] {
        if n > 0 {
            parts.push(format!("{n} {label}"));
        }
    }
    parts.join(", ")
}

fn disposition_text(d: Option<&WslDistro>, disposition: Disposition) -> &'static str {
    match disposition {
        Disposition::Scan => "scanned",
        Disposition::SkippedStopped => "skipped: stopped (pass --allow-start to start it)",
        Disposition::SkippedBusy => {
            "skipped: busy (not Running or Stopped); not started, try again later"
        }
        Disposition::NotFound => "not found",
        Disposition::ListUnavailable => {
            "not scanned: the WSL distro list could not be read (see `steward capabilities`)"
        }
        Disposition::NotSelected if d.is_some_and(WslDistro::docker_desktop) => {
            "not selected (Docker Desktop distro)"
        }
        Disposition::NotSelected => "not selected (use --wsl NAME or --all-running-wsl)",
    }
}

pub fn print_scan(db: &Path, result: &ScanResult, json: bool) {
    let ScanResult {
        outcomes,
        distros,
        plan,
        total_ms,
    } = result;
    let total_ms = *total_ms;
    if json {
        let scans: Vec<Value> = outcomes
            .iter()
            .map(|o| {
                let r = &o.report;
                json!({
                    "scan_id": o.scan_id,
                    "environment": r.environment.selector(),
                    "environment_id": r.environment.id,
                    "started_at": format_utc(r.started_at_ms),
                    "duration_ms": r.duration_ms,
                    "os": r.os,
                    "counts": counts(r).iter().map(|(k, n)| (k.as_str().to_string(), json!(n))).collect::<serde_json::Map<_, _>>(),
                    "capabilities": r.capabilities,
                    "findings": r.findings,
                    "expected_findings": o.expected,
                    "changes": o.changes,
                })
            })
            .collect();
        let wsl: Vec<Value> = plan
            .iter()
            .map(|(name, disp)| {
                let d = distros.iter().find(|d| &d.name == name);
                json!({
                    "name": name,
                    "state": d.map(|d| d.state.clone()),
                    "wsl_version": d.and_then(|d| d.version),
                    "default": d.map(|d| d.default),
                    "docker_desktop": d.map(WslDistro::docker_desktop),
                    "vhdx_bytes": d.and_then(|d| d.vhdx_bytes),
                    "disposition": disp,
                })
            })
            .collect();
        print_json(
            &json!({ "database": db, "total_duration_ms": total_ms, "scans": scans, "wsl": wsl }),
        );
        return;
    }
    for o in outcomes {
        let r = &o.report;
        println!(
            "{}: {} — scanned in {}",
            r.environment.selector(),
            os_line(r.os.as_ref()),
            secs(u128::from(r.duration_ms))
        );
        let c: Vec<String> = counts(r).into_iter().map(|(k, n)| plural(k, n)).collect();
        if !c.is_empty() {
            println!("  {}", c.join(", "));
        }
        let not_ok: Vec<String> = r
            .capabilities
            .iter()
            .filter(|c| matches!(c.status, CapabilityStatus::Failed))
            .map(|c| c.id.clone())
            .collect();
        if !not_ok.is_empty() {
            println!(
                "  failed: {} (steward capabilities{})",
                not_ok.join(", "),
                env_flag(&r.environment)
            );
        }
        let open = r.findings.len().saturating_sub(o.expected.len());
        if open > 0 {
            println!(
                "  {open} finding(s) (steward health{})",
                env_flag(&r.environment)
            );
        }
        match &o.changes {
            Some(ch) => println!("  since previous scan: {}", changes_summary(ch)),
            None => println!("  first scan of this environment"),
        }
    }
    if !plan.is_empty() {
        println!("WSL distros:");
        for (name, disp) in plan {
            let d = distros.iter().find(|d| &d.name == name);
            let state = d.map_or("", |d| d.state.as_str());
            println!("  {name:<20} {state:<9} {}", disposition_text(d, *disp));
        }
    }
    println!("Done in {}. Database: {}", secs(total_ms), db.display());
}

fn env_flag(env: &Environment) -> String {
    if env.selector() == "host" {
        String::new()
    } else {
        format!(" --env {}", env.selector())
    }
}

fn gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / (1u64 << 30) as f64)
}

pub fn print_environments(rows: &[EnvironmentRow], json: bool) {
    if json {
        let v: Vec<Value> = rows
            .iter()
            .map(|(s, os, disk)| {
                json!({
                    "selector": s.environment.selector(),
                    "environment": s.environment,
                    "last_seen": format_utc(s.last_seen_ms),
                    "scan_count": s.scan_count,
                    "last_scan": s.last_scan_ms.map(format_utc),
                    "os": os,
                    "disk": disk.map(|(vhdx, used)| json!({"vhdx_bytes": vhdx, "used_bytes": used})),
                })
            })
            .collect();
        print_json(&json!({ "environments": v }));
        return;
    }
    for (s, os, disk) in rows {
        let a = &s.environment.attributes;
        let mut notes = Vec::new();
        if let Some(st) = a.get("state") {
            notes.push(st.clone());
        }
        if let Some(v) = a.get("wsl_version") {
            notes.push(format!("WSL {v}"));
        }
        if a.get("default").is_some_and(|d| d == "true") {
            notes.push("default".into());
        }
        if a.get("docker_desktop").is_some_and(|d| d == "true") {
            notes.push("Docker Desktop".into());
        }
        if let Some((vhdx, used)) = disk {
            notes.push(format!(
                "disk file {}, {} used inside",
                gib(*vhdx),
                gib(*used)
            ));
        }
        let scans = match s.last_scan_ms {
            Some(t) => format!("last scan {} ({} kept)", format_utc(t), s.scan_count),
            None => "never scanned".into(),
        };
        let what = os.as_ref().map(OsInfo::display).unwrap_or_default();
        println!(
            "{:<24} {:<40} {:<28} {}",
            s.environment.selector(),
            what,
            notes.join(", "),
            scans
        );
    }
}

/// `→ <version> (<origin>, index <date>)`, leaving out what is unknown.
fn candidate_text(c: &CandidateVersion) -> String {
    let mut about: Vec<String> = c.origin.iter().cloned().collect();
    if let Some(ms) = c.as_of_ms {
        let date = format_utc(ms);
        about.push(format!(
            "index {}",
            date.split('T').next().unwrap_or_default()
        ));
    }
    if about.is_empty() {
        format!("→ {}", c.version)
    } else {
        format!("→ {} ({})", c.version, about.join(", "))
    }
}

pub fn print_inventory(env: &Environment, scan: &StoredScan, items: &[&Component], json: bool) {
    if json {
        print_json(&json!({
            "environment": env.selector(),
            "scan_id": scan.id,
            "scanned_at": format_utc(scan.report.started_at_ms),
            "components": items,
        }));
        return;
    }
    println!(
        "{} — scan of {}",
        env.selector(),
        format_utc(scan.report.started_at_ms)
    );
    for kind in KINDS {
        let group: Vec<&&Component> = items.iter().filter(|c| c.kind == kind).collect();
        if group.is_empty() {
            continue;
        }
        println!("{}:", plural(kind, group.len()));
        for c in group {
            let version = c.version.as_deref().unwrap_or("?");
            let mut extra = Vec::new();
            if let Some(p) = &c.publisher {
                extra.push(p.clone());
            }
            if let Some(l) = &c.location {
                extra.push(l.clone());
            }
            if let Some(h) = &c.install_hint {
                extra.push(format!("via {h} (inferred)"));
            }
            if let Some(cand) = &c.candidate {
                extra.push(candidate_text(cand));
            }
            println!("  {:<28} {:<18} {}", c.name, version, extra.join("  "));
        }
    }
    if items.is_empty() {
        println!("No matching components.");
    }
}

pub fn print_changes(
    env: &Environment,
    scans: &[StoredScan],
    changes: Option<&Changes>,
    json: bool,
) {
    if json {
        print_json(&json!({
            "environment": env.selector(),
            "current_scan": scans.first().map(|s| json!({"id": s.id, "started_at": format_utc(s.report.started_at_ms)})),
            "previous_scan": scans.get(1).map(|s| json!({"id": s.id, "started_at": format_utc(s.report.started_at_ms)})),
            "changes": changes,
        }));
        return;
    }
    let Some(c) = changes else {
        println!(
            "{}: only one scan so far; run `steward scan` again to see changes.",
            env.selector()
        );
        return;
    };
    println!(
        "{}: {} → {}",
        env.selector(),
        format_utc(scans[1].report.started_at_ms),
        format_utc(scans[0].report.started_at_ms)
    );
    if let Some(os) = &c.os {
        println!("  OS: {} → {}", os.from, os.to);
    }
    let line = |c: &Component| {
        format!(
            "{} {} {}",
            c.kind.as_str(),
            c.name,
            c.version.as_deref().unwrap_or("?")
        )
    };
    for (label, list) in [("added", &c.added), ("removed", &c.removed)] {
        if !list.is_empty() {
            println!("  {label} ({}):", list.len());
            for x in list {
                println!("    {}", line(x));
            }
        }
    }
    if !c.changed.is_empty() {
        println!("  version changed ({}):", c.changed.len());
        for x in &c.changed {
            let direction = match x.direction {
                Direction::Unknown => String::new(),
                d => format!(" ({})", d.as_str()),
            };
            println!(
                "    {} {}: {} → {}{direction}",
                x.kind.as_str(),
                x.name,
                x.from.as_deref().unwrap_or("?"),
                x.to.as_deref().unwrap_or("?")
            );
        }
    }
    if c.is_empty() {
        println!("  no changes");
    }
    for n in &c.not_compared {
        println!("  not compared: {} ({})", n.source, n.reason);
    }
}

/// `findings` need attention; `expected` are the scan's findings the user marked as expected.
pub fn print_health(
    env: &Environment,
    scan: &StoredScan,
    findings: &[Finding],
    expected: &[Finding],
    json: bool,
) {
    let failed: Vec<_> = scan
        .report
        .capabilities
        .iter()
        .filter(|c| c.status == CapabilityStatus::Failed)
        .collect();
    if json {
        print_json(&json!({
            "environment": env.selector(),
            "scanned_at": format_utc(scan.report.started_at_ms),
            "findings": findings,
            "expected": expected,
            "failed_capabilities": failed,
        }));
        return;
    }
    if findings.is_empty() && failed.is_empty() {
        println!(
            "{}: nothing needs attention (scan of {}).",
            env.selector(),
            format_utc(scan.report.started_at_ms)
        );
    }
    let mut findings = findings.to_vec();
    findings.sort_by_key(|f| std::cmp::Reverse(f.severity));
    for f in findings {
        let tag = match f.severity {
            Severity::Warning => "WARNING",
            Severity::Notice => "notice",
            Severity::Info => "info",
        };
        println!("{tag}: {} [{}]", f.summary, f.id);
        for i in f.items {
            println!("  - {i}");
        }
    }
    if !failed.is_empty() {
        let ids: Vec<&str> = failed.iter().map(|c| c.id.as_str()).collect();
        println!(
            "notice: {} capability(ies) failed: {} (steward capabilities{})",
            ids.len(),
            ids.join(", "),
            env_flag(env)
        );
    }
    for f in expected {
        println!("expected (marked): {} [{}]", f.summary, f.id);
    }
}

pub fn print_capabilities(env: &Environment, scan: &StoredScan, json: bool) {
    if json {
        print_json(&json!({
            "environment": env.selector(),
            "scanned_at": format_utc(scan.report.started_at_ms),
            "scan_duration_ms": scan.report.duration_ms,
            "capabilities": scan.report.capabilities,
        }));
        return;
    }
    println!(
        "{} — scan of {} took {}",
        env.selector(),
        format_utc(scan.report.started_at_ms),
        secs(u128::from(scan.report.duration_ms))
    );
    for c in &scan.report.capabilities {
        let items = c.item_count.map(|n| n.to_string()).unwrap_or_default();
        println!(
            "  {:<18} {:<11} {:>5} {:>7}  {}",
            c.id,
            c.status.as_str(),
            items,
            format!("{} ms", c.duration_ms),
            c.detail.as_deref().unwrap_or("")
        );
    }
}

pub fn print_data_path(db: &Path, json: bool) {
    if json {
        print_json(&json!({ "database": db, "exists": db.exists() }));
    } else {
        println!("{}", db.display());
    }
}

pub fn print_config_path(path: &Path, json: bool) {
    let exists = path.exists();
    if json {
        print_json(&json!({ "config": path, "exists": exists }));
    } else if exists {
        println!("{}", path.display());
    } else {
        println!("{} (does not exist; defaults apply)", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_text_leaves_out_what_is_unknown() {
        let mut c = CandidateVersion {
            version: "1.23.7ubuntu1.1".into(),
            origin: Some("Ubuntu:26.04/resolute-security".into()),
            as_of_ms: Some(1_797_426_584_000),
        };
        assert_eq!(
            candidate_text(&c),
            "→ 1.23.7ubuntu1.1 (Ubuntu:26.04/resolute-security, index 2026-12-16)"
        );
        c.as_of_ms = None;
        assert_eq!(
            candidate_text(&c),
            "→ 1.23.7ubuntu1.1 (Ubuntu:26.04/resolute-security)"
        );
        c.origin = None;
        assert_eq!(candidate_text(&c), "→ 1.23.7ubuntu1.1");
        assert_eq!(gib(3 << 29), "1.5 GiB");
    }
}
