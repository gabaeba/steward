//! Text and JSON rendering. Text is short and grouped; a healthy machine prints little.

use std::path::Path;

use serde_json::{Value, json};
use steward_app::check::{
    CheckReport, Disclosure, ItemReport, OPERATING_SYSTEM, Plan, RUNTIME, Support,
};
use steward_app::{EnvironmentRow, ScanResult};
use steward_core::diff::{Changes, Direction};
use steward_core::text::format_utc;
use steward_core::{
    CandidateVersion, CapabilityStatus, Component, ComponentKind, Environment, Finding, OsInfo,
    ScanReport, Severity,
};
use steward_discovery::wsl::{Disposition, WslDistro};
use steward_online::Source;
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
        about.push(format!("index {}", day(ms)));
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

fn day(ms: i64) -> String {
    let date = format_utc(ms);
    date.split('T').next().unwrap_or_default().to_string()
}

/// `items` joined with `sep`, wrapped at about 100 columns and indented.
fn wrapped(items: &[String], sep: &str) -> String {
    let mut out = String::new();
    let mut width = 0;
    for (n, i) in items.iter().enumerate() {
        let last = n + 1 == items.len();
        let word = format!("{i}{}", if last { "" } else { sep });
        if width > 0 && width + word.len() > 96 {
            out.push('\n');
            width = 0;
        }
        out.push_str(if width == 0 { "    " } else { " " });
        out.push_str(&word);
        width += word.len() + 1;
    }
    out.push('\n');
    out
}

/// What one host is sent, in a few words.
fn sent_to(d: &Disclosure) -> String {
    if d.document.is_some() {
        return "one public list, the same for everybody, so no name is sent; read for".into();
    }
    let n = d.asks.iter().filter(|a| !a.fresh).count();
    let s = if n == 1 { "" } else { "s" };
    let mut out = match d.source {
        "osv" if n == 0 => "ids of advisories to read".to_string(),
        "osv" => format!(
            "{n} package name{s} with versions, newer versions the\n    registries report, and ids of advisories to read"
        ),
        "github" => {
            let y = if n == 1 { "y" } else { "ies" };
            format!("{n} repositor{y}, for the release notes of newer versions")
        }
        _ => format!("{n} package name{s}"),
    };
    let source = Source::parse(d.source);
    if let Some(max) = source.map(Source::max_requests).filter(|m| *m < u32::MAX) {
        out.push_str(&format!(" (at most {max} requests)"));
    }
    let interval = source.map_or(0, |s| s.interval().as_secs());
    if interval > 1 && n > 1 {
        let minutes = (n as u64 * interval).div_ceil(60);
        out.push_str(&format!(
            ", one every {interval} seconds: up to {minutes} min"
        ));
    }
    let fresh = d.asks.len() - n;
    if fresh > 0 {
        out.push_str(&format!("; {fresh} answered recently, not asked again"));
    }
    out
}

/// Everything a check sends, and what it leaves out. Printed before anything is sent.
pub fn disclosure_text(plan: &Plan) -> String {
    let mut out = String::new();
    let contacted: Vec<_> = plan.disclosures.iter().filter(|d| d.contacted).collect();
    match contacted.len() {
        0 if plan.disclosures.is_empty() => out.push_str("Nothing to ask online.\n"),
        0 => out.push_str(
            "Nothing is sent: every stored answer is still fresh (--refresh asks again).\n",
        ),
        n => out.push_str(&format!(
            "An online check contacts {n} host{} over HTTPS and sends only this:\n",
            if n == 1 { "" } else { "s" }
        )),
    }
    for d in contacted {
        let title = if d.title == d.host {
            String::new()
        } else {
            format!(" ({})", d.title)
        };
        out.push_str(&format!("  {}{title}: {}\n", d.host, sent_to(d)));
        if let Some(doc) = &d.document {
            let products: Vec<String> = doc.used_for.iter().map(|p| p.to_string()).collect();
            out.push_str(&wrapped(&products, ","));
        }
        let osv = d.source == "osv";
        let ask: Vec<_> = d.asks.iter().filter(|a| !a.fresh).collect();
        let mut ecosystems: Vec<&str> = ask.iter().map(|a| a.ecosystem.as_str()).collect();
        ecosystems.dedup();
        for e in ecosystems {
            let names: Vec<String> = ask
                .iter()
                .filter(|a| a.ecosystem == e)
                .map(|a| {
                    let versions = a.versions.join(" and ");
                    format!("{} {versions}", a.package).trim_end().to_string()
                })
                .collect();
            if osv {
                out.push_str(&format!("   {e}:\n"));
            }
            out.push_str(&wrapped(&names, ","));
        }
    }
    if !plan.not_asked.is_empty() {
        out.push_str("Not sent:\n");
        for n in &plan.not_asked {
            out.push_str(&format!("  {} {}\n", n.names.len(), n.reason));
            if !n.reason.starts_with("no online source") {
                out.push_str(&wrapped(&n.names, ","));
            }
        }
    }
    out
}

fn plan_json(plan: &Plan) -> Value {
    json!({
        "environments": plan.environments.iter()
            .map(|(e, at)| json!({ "environment": e, "scanned_at": format_utc(*at) }))
            .collect::<Vec<_>>(),
        "hosts": plan.disclosures,
        "not_asked": plan.not_asked,
    })
}

pub fn print_dry_run(plan: &Plan, disclosure: &str, json: bool) {
    if json {
        let mut v = plan_json(plan);
        v["dry_run"] = json!(true);
        print_json(&v);
        return;
    }
    print!("{disclosure}");
    println!("Nothing was sent.");
}

pub fn print_check(plan: &Plan, report: &CheckReport, json: bool) {
    if json {
        let mut v = plan_json(plan);
        v["dry_run"] = json!(false);
        v["result"] = json!(report);
        print_json(&v);
        return;
    }
    for (env, scanned) in &plan.environments {
        let items: Vec<&ItemReport> = report
            .items
            .iter()
            .filter(|i| i.environment == *env)
            .collect();
        println!(
            "{env}: {} checked, from the scan of {}",
            checked(&items),
            format_utc(*scanned)
        );
        print!("{}", check_text(&items));
    }
    let left_out: usize = plan.not_asked.iter().map(|n| n.names.len()).sum();
    if left_out > 0 {
        println!(
            "{left_out} other components: insufficient information, not asked about (see above)"
        );
    }
    println!("No advisory listed is not proof that there is none.");
    for u in &report.usage {
        println!(
            "{}: {} request(s), {} unchanged (304), {:.1} KiB{}",
            u.host,
            u.requests,
            u.not_modified,
            u.bytes as f64 / 1024.0,
            u.stopped
                .as_ref()
                .map(|s| format!("; stopped: {s}"))
                .unwrap_or_default()
        );
    }
    if report.advisories_unread > 0 {
        println!(
            "{} advisory records are left for the next check.",
            report.advisories_unread
        );
    }
    if report.notes_unread > 0 {
        println!(
            "Release notes from {} more GitHub repositories can be asked for by the next check.",
            report.notes_unread
        );
    }
    println!("Done in {}.", secs(u128::from(report.duration_ms)));
}

/// `37 packages, 12 runtimes and the operating system`.
fn checked(items: &[&ItemReport]) -> String {
    let count = |e: &str| items.iter().filter(|i| i.ecosystem == e).count();
    let (runtimes, os) = (count(RUNTIME), count(OPERATING_SYSTEM));
    let mut parts = vec![plural(ComponentKind::Package, items.len() - runtimes - os)];
    if runtimes > 0 {
        let s = if runtimes == 1 { "" } else { "s" };
        parts.push(format!("{runtimes} runtime{s}"));
    }
    if os > 0 {
        parts.push("the operating system".into());
    }
    match parts.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => parts.concat(),
    }
}

/// `ends 2028-04-30 (Security Support)`.
fn support_text(s: &Support) -> String {
    let mut out = match (s.ended, s.ends_ms) {
        (true, Some(ms)) => format!("ended {}", day(ms)),
        (true, None) => "ended".to_string(),
        (false, Some(ms)) => format!("ends {}", day(ms)),
        (false, None) => "supported, no end date known".to_string(),
    };
    // Labels that name no particular kind of support say nothing more.
    const PLAIN: [&str; 4] = [
        "Supported",
        "Support Status",
        "Service Status",
        "End of Life",
    ];
    if let Some(what) = s.what.as_deref().filter(|w| !PLAIN.contains(w)) {
        out.push_str(&format!(" ({what})"));
    }
    out
}

/// What a check found in one environment. Installs of one package at one version are one line:
/// a Debian source package is often installed as ten binary packages.
fn check_text(items: &[&ItemReport]) -> String {
    let mut groups: Vec<(&ItemReport, usize)> = Vec::new();
    for i in items {
        let same = |g: &&mut (&ItemReport, usize)| {
            let g = g.0;
            (&g.ecosystem, &g.package, &g.installed, &g.newer)
                == (&i.ecosystem, &i.package, &i.installed, &i.newer)
        };
        match groups.iter_mut().find(same) {
            Some(g) => g.1 += 1,
            None => groups.push((i, 1)),
        }
    }
    let mut out = String::new();
    let newer: Vec<_> = groups
        .iter()
        .filter(|(i, _)| i.newer.is_some() || i.newest_line.is_some())
        .collect();
    if !newer.is_empty() {
        out.push_str("  newer version available:\n");
    }
    for (i, n) in newer {
        let mut notes = Vec::new();
        if let Some(ms) = i.newer_published_ms {
            notes.push(format!("published {}", day(ms)));
        }
        match &i.security_release {
            Some(v) if Some(v) == i.newer.as_ref() => notes.push("security release".into()),
            Some(v) => notes.push(format!("after the security release {v}")),
            None => {}
        }
        if let Some(f) = i.fixed_by_newer.as_ref().filter(|f| !f.is_empty()) {
            // An older Go has dozens.
            notes.push(if f.len() > 8 {
                format!("fixes {} advisories, ids with --json", f.len())
            } else {
                format!("fixes {}", f.join(", "))
            });
        }
        if let Some(w) = &i.newer_withdrawn {
            notes.push(format!("its source advises against it: {w}"));
        }
        if let Some(v) = &i.newest_line {
            notes.push(format!("newest release line: {v}"));
        }
        if *n > 1 {
            // A Debian source package is often installed as several packages.
            let what = if i.ecosystem == "deb" {
                "packages"
            } else {
                "installs"
            };
            notes.push(format!("{n} {what}"));
        }
        let notes = if notes.is_empty() {
            String::new()
        } else {
            format!(" ({})", notes.join("; "))
        };
        let to = match &i.newer {
            Some(v) => format!("→ {v}"),
            None => "is the newest of its release line".into(),
        };
        out.push_str(&format!(
            "    {} {} {} {to}{notes}\n",
            i.ecosystem, i.package, i.installed
        ));
        if let Some(n) = &i.notes {
            out.push_str(&format!("      {}\n", n.url));
        }
    }
    // One line per release line, those that ended first.
    let mut support: Vec<(bool, String)> = Vec::new();
    for (i, _) in &groups {
        let Some(s) = &i.support else { continue };
        let name = if i.ecosystem == OPERATING_SYSTEM {
            i.name.clone()
        } else {
            format!("{} {}", i.package, s.line)
        };
        let line = (!s.ended, format!("    {name}: {}\n", support_text(s)));
        if !support.contains(&line) {
            support.push(line);
        }
    }
    support.sort();
    if !support.is_empty() {
        out.push_str("  support, according to endoflife.date:\n");
        out.extend(support.into_iter().map(|(_, line)| line));
    }
    for (i, _) in &groups {
        if let Some(w) = &i.installed_withdrawn {
            out.push_str(&format!(
                "  installed version advised against by its source: {} {} {}: {w}\n",
                i.ecosystem, i.package, i.installed
            ));
        }
    }
    let open: Vec<String> = groups
        .iter()
        .filter_map(|(i, _)| {
            let fixed = i.fixed_by_newer.as_ref().map_or(0, Vec::len);
            let left = i.advisories.as_ref()?.len().saturating_sub(fixed);
            (left > 0).then(|| format!("{} {} ({left})", i.package, i.installed))
        })
        .collect();
    if !open.is_empty() {
        out.push_str(
            "  advisories listed that no newer version is known to fix (ids with --json):\n",
        );
        out.push_str(&wrapped(&open, ","));
    }
    let mut missing: std::collections::BTreeMap<&str, Vec<String>> = Default::default();
    for i in items {
        for m in &i.missing {
            missing.entry(m).or_default().push(i.name.clone());
        }
    }
    let lacking = items.iter().filter(|i| !i.missing.is_empty()).count();
    if lacking > 0 {
        out.push_str(&format!("  insufficient information ({lacking}):\n"));
    }
    for (why, mut names) in missing {
        // A source that did not answer affects every package it serves.
        const SHOWN: usize = 20;
        if let Some(more) = names.len().checked_sub(SHOWN + 1) {
            names.truncate(SHOWN);
            names.push(format!("and {} more (--json lists them)", more + 1));
        }
        out.push_str(&format!("   {why}:\n{}", wrapped(&names, ",")));
    }
    out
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

    #[test]
    fn check_text_groups_installs_and_keeps_open_advisories_short() {
        let item = |name: &str, missing: &[&str]| ItemReport {
            environment: "wsl:U".into(),
            key: name.into(),
            name: name.into(),
            ecosystem: "deb".into(),
            package: "perl".into(),
            installed: "5.40.1-7ubuntu0.5".into(),
            newer: Some("5.40.1-7ubuntu0.6".into()),
            advisories: Some(vec!["USN-1-1".into(), "CVE-1".into(), "CVE-2".into()]),
            fixed_by_newer: Some(vec!["USN-1-1".into()]),
            missing: missing.iter().map(|m| m.to_string()).collect(),
            ..ItemReport::default()
        };
        let (a, b) = (item("perl", &[]), item("perl-base", &[]));
        assert_eq!(
            check_text(&[&a, &b]),
            "  newer version available:\n\
             \x20   deb perl 5.40.1-7ubuntu0.5 → 5.40.1-7ubuntu0.6 (fixes USN-1-1; 2 packages)\n\
             \x20 advisories listed that no newer version is known to fix (ids with --json):\n\
             \x20   perl 5.40.1-7ubuntu0.5 (2)\n"
        );
        let mut c = item("perl", &["OSV.dev did not answer"]);
        (c.newer, c.advisories, c.fixed_by_newer) = (None, None, None);
        assert_eq!(
            check_text(&[&c]),
            "  insufficient information (1):\n   OSV.dev did not answer:\n    perl\n"
        );
    }

    #[test]
    fn check_text_says_how_runtimes_stand() {
        let day = |d: &str| steward_core::text::parse_utc(&format!("{d}T00:00:00Z"));
        let item = |ecosystem: &str, package: &str, installed: &str| ItemReport {
            name: package.into(),
            ecosystem: ecosystem.into(),
            package: package.into(),
            installed: installed.into(),
            ..ItemReport::default()
        };
        let support = |line: &str, what: &str, ended, ends| {
            Some(Support {
                line: line.into(),
                what: Some(what.into()),
                ended,
                ends_ms: ends,
            })
        };
        let node = ItemReport {
            newer: Some("20.20.2".into()),
            newer_published_ms: day("2026-03-24"),
            security_release: Some("20.20.2".into()),
            newest_line: Some("26.15.0".into()),
            support: support("20", "Security Support", true, day("2026-04-30")),
            notes: Some(steward_app::check::Notes {
                tag: "v20.20.2".into(),
                url: "https://github.com/nodejs/node/releases/tag/v20.20.2".into(),
                evidence: 1,
            }),
            ..item("runtime", "nodejs", "20.10.0")
        };
        let rust = ItemReport {
            newest_line: Some("1.100.1".into()),
            support: support("1.99", "Supported", true, day("2026-11-12")),
            ..item("runtime", "rust", "1.99.1")
        };
        let os = ItemReport {
            name: "Windows 11 Pro 26H2".into(),
            support: support("11-26h2-w", "Security Support", false, day("2028-10-10")),
            ..item("os", "windows", "26H2")
        };
        assert_eq!(
            check_text(&[&os, &node, &node, &rust]),
            "  newer version available:\n\
             \x20   runtime nodejs 20.10.0 → 20.20.2 (published 2026-03-24; security release; newest release line: 26.15.0; 2 installs)\n\
             \x20     https://github.com/nodejs/node/releases/tag/v20.20.2\n\
             \x20   runtime rust 1.99.1 is the newest of its release line (newest release line: 1.100.1)\n\
             \x20 support, according to endoflife.date:\n\
             \x20   nodejs 20: ended 2026-04-30 (Security Support)\n\
             \x20   rust 1.99: ended 2026-11-12\n\
             \x20   Windows 11 Pro 26H2: ends 2028-10-10 (Security Support)\n"
        );
        assert_eq!(
            checked(&[&os, &node, &rust]),
            "0 packages, 2 runtimes and the operating system"
        );
    }
}
