//! Text and JSON rendering. Text is short and grouped; a healthy machine prints little.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use steward_app::actions::{
    self, Action, Group, Reinstall, Status, action_heading, action_text, label_words,
    reinstall_heading, reinstall_text,
};
use steward_app::apply::{Applied, Outcome, Spec};
use steward_app::authorize::{self, Authorization, Authorizations};
use steward_app::check::{
    self, CheckReport, ItemReport, OPERATING_SYSTEM, Plan, RUNTIME, support_text, wrapped,
};
use steward_app::dependencies::{Chosen, Named};
use steward_app::health::RepositoryHealth;
use steward_app::migration::{self, Cite, Line, Migration, Notes, Version};
use steward_app::policy::{self, Policy};
use steward_app::repos::{self, Repository};
use steward_app::settings::UpdateSettings;
use steward_app::update::{self, Asset, Latest};
use steward_app::updates::{
    DependencyNotes, Indirect, Judged, Label, NOT_JUDGED, RepositoryUpdates, Updates, explanation,
    indirect, is_indirect, requirement_note, rest, same_update,
};
use steward_app::{EnvironmentRow, ScanOutcome, ScanResult, maintain};
use steward_core::diff::{Changes, Direction};
use steward_core::evidence::Evidence;
use steward_core::repo::{Project, Show, alike, places};
use steward_core::text::{ago, format_day as day, format_utc};
use steward_core::{
    CandidateVersion, CapabilityStatus, Component, ComponentKind, Environment, Finding, OsInfo,
    ScanReport, Severity,
};
use steward_discovery::wsl::{Disposition, WslDistro};
use steward_store::{ActionEvent, ActionState, StoredReading, StoredScan};

const KINDS: [ComponentKind; 4] = [
    ComponentKind::Tool,
    ComponentKind::PackageManager,
    ComponentKind::App,
    ComponentKind::Package,
];

pub fn print_json(v: &Value) {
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
    print_change_lines(c);
}

fn print_change_lines(c: &Changes) {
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
    for f in &findings {
        print!("{}", finding_text(f, ""));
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

/// A finding with its items, each line after `indent`.
fn finding_text(f: &Finding, indent: &str) -> String {
    let tag = match f.severity {
        Severity::Warning => "WARNING",
        Severity::Notice => "notice",
        Severity::Info => "info",
    };
    let mut out = format!("{indent}{tag}: {} [{}]\n", f.summary, f.id);
    for i in &f.items {
        out.push_str(&format!("{indent}  - {i}\n"));
    }
    out
}

pub fn print_repository_health(all: &[RepositoryHealth], now_ms: i64, json: bool) {
    if json {
        let one = |h: &RepositoryHealth| {
            let mut v = json!(h.entry);
            v["read_at"] = json!(format_utc(h.read_at_ms));
            v["scanned_at"] = json!(h.scanned_at_ms.map(format_utc));
            v["demands"] = json!(h.demands);
            v["findings"] = json!(h.findings);
            v["expected"] = json!(h.expected);
            v["not_known"] = json!(h.not_known);
            v["several_versions"] = json!(h.several_versions);
            v["other_repositories"] = json!(h.others);
            v
        };
        let all: Vec<Value> = all.iter().map(one).collect();
        print_json(&json!({ "repositories": all }));
        return;
    }
    for h in all {
        print!("{}", repository_health_text(h, now_ms));
    }
}

fn repository_health_text(h: &RepositoryHealth, now_ms: i64) -> String {
    let (name, env) = (&h.entry.name, &h.entry.environment);
    let when = |ms: i64| format!("{} ({} ago)", format_utc(ms), ago(now_ms - ms));
    let mut out = format!("{name}: read {}", when(h.read_at_ms));
    out.push_str(&match h.scanned_at_ms {
        Some(ms) => format!(", {env} scanned {}\n", when(ms)),
        None => format!(", {env} never scanned\n"),
    });
    let mut findings: Vec<&Finding> = h.findings.iter().collect();
    findings.sort_by_key(|f| std::cmp::Reverse(f.severity));
    if let Some(text) = h.fine() {
        out.push_str(&format!("  {text}\n"));
    }
    for f in findings {
        out.push_str(&finding_text(f, "  "));
    }
    for (why, about) in h.not_known_by_reason() {
        out.push_str(&format!("  not known: {why}\n"));
        for what in about {
            out.push_str(&format!("    - {what}\n"));
        }
    }
    for f in &h.expected {
        out.push_str(&format!("  expected (marked): {} [{}]\n", f.summary, f.id));
    }
    for d in &h.others {
        out.push_str(&format!("  {}\n", d.text()));
    }
    let several: Vec<String> = h.several_versions.iter().map(|s| s.text()).collect();
    if !several.is_empty() {
        out.push_str(&format!(
            "  in several versions: {} (steward repo show {name} --duplicates)\n",
            several.join(", ")
        ));
    }
    out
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

/// Everything a check sends, and what it leaves out. Printed before anything is sent.
pub fn disclosure_text(plan: &Plan) -> String {
    let text = check::disclosure_text(plan);
    match text.strip_prefix(check::ALL_FRESH) {
        Some(rest) => {
            let fresh = check::ALL_FRESH.trim_end_matches(".\n");
            format!("{fresh} (--refresh asks again).\n{rest}")
        }
        None => text,
    }
}

/// What was named and what of it is left out. Its packages are a list of their own.
fn repositories_json(named: &Named) -> Value {
    let one = |c: &Chosen| {
        let (direct, others) = c.counts();
        json!({
            "name": c.entry.name,
            "environment": c.entry.environment,
            "path": c.entry.path,
            "refused": c.refused,
            "read_at": c.read_at_ms.map(format_utc),
            "direct": direct,
            "others": others,
            "not_sent": c.not_sent,
        })
    };
    named.repositories.iter().map(one).collect()
}

/// `steward (host D:\steward): 25 packages its projects ask for and 660 others, from its reading of
/// ...`.
fn repository_line(c: &Chosen, only: Option<&str>, now_ms: i64) -> String {
    let title = format!(
        "{} ({} {})",
        c.entry.name, c.entry.environment, c.entry.path
    );
    if let Some(why) = &c.refused {
        return format!("{title}: left out, {why}\n");
    }
    let (direct, others) = c.counts();
    let what = match only {
        Some(package) => format!("only {package}"),
        None => format!("{direct} packages its projects ask for and {others} others"),
    };
    let mut out = format!("{title}: {what}, from {}\n", c.reading_text(now_ms));
    if let Some(old) = c.old_text(now_ms) {
        out.push_str(&format!("  {old}\n"));
    }
    let not_sent: usize = c.not_sent.iter().map(|n| n.names.len()).sum();
    if not_sent > 0 {
        out.push_str(&format!(
            "  {not_sent} more names no source is asked about; `steward check --repo {} --dry-run` says why\n",
            c.entry.name
        ));
    }
    out
}

fn used_in(i: &ItemReport, repository: &str) -> bool {
    i.dependency
        .as_ref()
        .is_some_and(|d| d.repository == repository)
}

fn plan_json(plan: &Plan) -> Value {
    let mut v = json!({
        "environments": plan.environments.iter()
            .map(|(e, at)| json!({ "environment": e, "scanned_at": format_utc(*at) }))
            .collect::<Vec<_>>(),
        "hosts": plan.disclosures,
        "not_asked": plan.not_asked,
    });
    if !plan.named.repositories.is_empty() {
        v["repositories"] = repositories_json(&plan.named);
        v["owners_unknown"] = json!(plan.named.scopes_unknown);
    }
    v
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
    for c in &plan.named.repositories {
        let of = report.dependencies.iter();
        let items: Vec<&ItemReport> = of.filter(|i| used_in(i, &c.entry.name)).collect();
        let only = plan.named.step.as_ref().map(|s| s.package.as_str());
        print!("{}", repository_line(c, only, plan.made_at_ms));
        print!("{}", check_text(&items));
    }
    let left_out: usize = plan.not_asked.iter().map(|n| n.names.len()).sum();
    if left_out > 0 {
        println!(
            "{left_out} other components: insufficient information, not asked about (see above)"
        );
    }
    println!("No advisory listed is not proof that there is none.");
    // After a check of one package its plan is named instead.
    if plan.named.step.is_none() {
        println!(
            "`steward updates` says which of these to install, and `steward explain NAME` why."
        );
        if !plan.named.repositories.is_empty() {
            println!("For a repository both need --repo NAME.");
        }
    }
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
    if report.stopped {
        println!("The check was stopped: what it did not ask is insufficient information.");
    }
    match &report.steward {
        Some(Latest::Newer(feed)) => println!(
            "steward {} is available: run `steward update`.",
            feed.version
        ),
        Some(Latest::Failed { why }) => {
            println!("steward's own latest release could not be read: {why}")
        }
        _ => {}
    }
    println!("Done in {}.", secs(u128::from(report.duration_ms)));
}

/// The report of `steward update`. `installed` says what installing did; only JSON carries it,
/// text prints it after the question.
pub fn print_update(r: &update::Report, installed: Option<&str>, json: bool) {
    if json {
        let mut v = json!(r);
        v["installed"] = json!(installed);
        print_json(&v);
        return;
    }
    match r.kind {
        Some(kind) => println!("Installed: steward {} ({})", r.installed, kind.title()),
        None => println!("Installed: steward {}", r.installed),
    }
    match &r.latest {
        Latest::NoInformation => {
            println!("The latest release publishes no update information yet.");
        }
        Latest::UpToDate { .. } => println!("Up to date: this is the latest release."),
        Latest::NothingNewer { version } => {
            println!("The latest release, {version}, is not newer: nothing to update.");
        }
        Latest::Newer(feed) => {
            let published = feed
                .published_ms
                .map(|ms| format!(", published {}", day(ms)));
            println!(
                "steward {} is available{}.",
                feed.version,
                published.unwrap_or_default()
            );
            for line in feed.notes.lines() {
                println!("  {line}");
            }
        }
        Latest::Failed { why } => println!("steward's latest release could not be read: {why}"),
    }
    match &r.asset {
        Some(Asset::Download { name }) => println!("Its file for this copy: {name}"),
        Some(Asset::Notice { name, url, command }) => println!(
            "apt manages this copy: download {name} from\n  {url}\nand install it with `{command}`."
        ),
        None => {}
    }
    if let Some(why) = &r.unavailable {
        println!("Cannot update: {why}.");
    }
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

/// What a check found in one environment. Installs of one package at one version are one line:
/// a Debian source package is often installed as ten binary packages.
fn check_text(items: &[&ItemReport]) -> String {
    let mut groups: Vec<(&ItemReport, usize)> = Vec::new();
    for i in items {
        let same = |g: &&mut (&ItemReport, usize)| {
            let g = g.0;
            (&g.ecosystem, &g.package, &g.installed, &g.newer)
                == (&i.ecosystem, &i.package, &i.installed, &i.newer)
                && requirement_note(g) == requirement_note(i)
                && is_indirect(g) == is_indirect(i)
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
        notes.extend(requirement_note(i));
        match &i.security_release {
            Some(v) if Some(v) == i.newer.as_ref() => notes.push("security release".into()),
            Some(v) => notes.push(format!("after the security release {v}")),
            None => {}
        }
        let fixes = i.fixed_by_newer.as_ref().filter(|f| !f.is_empty());
        // An older Go has dozens.
        let fixes = fixes.map(|f| match f.len() {
            n if n > 8 => format!("fixes {n} advisories, ids with --json"),
            _ => format!("fixes {}", f.join(", ")),
        });
        if i.newer.is_some() {
            notes.extend(fixes.clone());
        }
        if let Some(w) = &i.newer_withdrawn {
            notes.push(format!("its source advises against it: {w}"));
        }
        if let Some(l) = &i.newest_line {
            let mut note = format!("newest release line: {}", l.version);
            if i.newer.is_none()
                && let Some(fixes) = fixes
            {
                note.push_str(&format!(", which {fixes}"));
            }
            notes.push(note);
        }
        if *n > 1 {
            // A Debian source package is often installed as several packages.
            let what = match &i.dependency {
                Some(_) => "projects",
                None if i.ecosystem == "deb" => "packages",
                None => "installs",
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
            let what = if i.dependency.is_some() {
                "locked"
            } else {
                "installed"
            };
            out.push_str(&format!(
                "  {what} version advised against by its source: {} {} {}: {w}\n",
                i.ecosystem, i.package, i.installed
            ));
        }
    }
    let open: Vec<String> = groups
        .iter()
        .filter(|(i, _)| !is_indirect(i))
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
    out.push_str(&indirect_text(&indirect(items)));
    let mut missing: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for i in items {
        for m in &i.missing {
            missing.entry(&m.why).or_default().push(i.name.clone());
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

/// `npm lodash 4.17.15 → 4.17.21 (2 installs)`.
fn update_text(i: &Judged, n: usize) -> String {
    let r = &i.report;
    let os = i.is_os().then_some(r.name.as_str());
    let version = i.verdict.version.as_deref();
    let installs = if r.dependency.is_some() { 1 } else { n };
    let mut out = heading(
        &r.ecosystem,
        &r.package,
        &r.installed,
        os,
        version,
        installs,
    );
    let projects = (r.dependency.is_some() && n > 1).then(|| format!("{n} projects"));
    let notes: Vec<String> = requirement_note(r).into_iter().chain(projects).collect();
    if !notes.is_empty() {
        out.push_str(&format!(" ({})", notes.join("; ")));
    }
    out
}

/// What is known about the packages of a repository that only other packages need: OSV.dev alone is
/// asked about them.
fn indirect_text(i: &Indirect) -> String {
    let Some(text) = i.text() else {
        return String::new();
    };
    let mut out = format!("  {text}");
    if i.covered.is_empty() {
        out.push('\n');
    } else {
        out.push_str(":\n");
        out.push_str(&wrapped(&covered(&i.covered), ","));
    }
    out
}

/// `lodash 4.17.15 (2)`: each package with how many advisories it has.
fn covered(all: &[&ItemReport]) -> Vec<String> {
    let one = |r: &&ItemReport| {
        let n = r.advisories.as_ref().map_or(0, Vec::len);
        format!("{} {} ({n})", r.package, r.installed)
    };
    all.iter().map(one).collect()
}

/// [`update_text`] from its parts: the operating system is named by `os_name` alone.
fn heading(
    ecosystem: &str,
    package: &str,
    installed: &str,
    os_name: Option<&str>,
    version: Option<&str>,
    n: usize,
) -> String {
    let mut out = match os_name {
        Some(name) => name.to_string(),
        None => format!("{ecosystem} {package} {installed}"),
    };
    if let Some(v) = version {
        out.push_str(&format!(" → {v}"));
    }
    if n > 1 {
        let what = if ecosystem == "deb" {
            "packages"
        } else {
            "installs"
        };
        out.push_str(&format!(" ({n} {what})"));
    }
    out
}

/// The updates of one environment by label, the most pressing first. What needs no decision is
/// only counted.
fn updates_text(items: &[&Judged]) -> String {
    let mut out = String::new();
    for label in Label::ALL {
        let labelled = items.iter().filter(|i| i.verdict.label == Some(label));
        let labelled: Vec<&Judged> = labelled.copied().collect();
        if labelled.is_empty() {
            continue;
        }
        out.push_str(&format!("  {} ({}):\n", label.text(), labelled.len()));
        // One reason usually holds for many.
        let mut by_reason: Vec<(&str, Vec<String>)> = Vec::new();
        for (i, n) in same_update(&labelled) {
            let why = i.verdict.reasons.first().map_or("", |r| r.text.as_str());
            let name = update_text(i, n);
            match by_reason.iter_mut().find(|(w, _)| *w == why) {
                Some((_, names)) => names.push(name),
                None => by_reason.push((why, vec![name])),
            }
        }
        for (why, mut names) in by_reason {
            const SHOWN: usize = 20;
            if let Some(more) = names.len().checked_sub(SHOWN + 1) {
                names.truncate(SHOWN);
                names.push(format!("and {} more (--json lists them)", more + 1));
            }
            out.push_str(&format!("   {why}:\n{}", wrapped(&names, ",")));
        }
    }
    let mut ended: Vec<String> = items
        .iter()
        .filter_map(|i| {
            let s = i.out_of_support()?;
            Some(format!(
                "    {} {}: {}\n",
                i.report.package,
                s.line,
                support_text(s)
            ))
        })
        .collect();
    ended.sort();
    ended.dedup();
    if !ended.is_empty() {
        out.push_str("  release lines past their end of support:\n");
        out.extend(ended);
    }
    let rest = rest(items);
    for (i, n) in same_update(&rest.advised) {
        let why = i.report.installed_withdrawn.as_deref().unwrap_or_default();
        let what = match (&i.report.dependency, i.verdict.label) {
            (Some(_), Some(_)) => "locked version advised against by its source",
            (Some(_), None) => "locked version advised against by its source, with no newer one",
            _ => "installed version advised against by its source, with no newer one",
        };
        out.push_str(&format!("  {what}: {}: {why}\n", update_text(i, n)));
    }
    if !rest.covered.is_empty() {
        out.push_str("  versions in use with listed advisories (`steward explain` names them):\n");
        // The same name and version of two registries is told once.
        let names: BTreeSet<String> = covered(&rest.covered).into_iter().collect();
        out.push_str(&wrapped(&names.into_iter().collect::<Vec<_>>(), ","));
    }
    if let Some(text) = rest.current_text() {
        out.push_str(&format!("  {text}\n"));
    }
    out.push_str(&indirect_text(&rest.indirect));
    if let Some(text) = &rest.not_renewed {
        out.push_str(&format!("  {text}\n"));
    }
    out
}

/// What the stored answers behind a set of verdicts are, in words.
fn answers_text(items: &[&Judged], now_ms: i64) -> String {
    match items.iter().filter_map(|i| i.answered_ms).min() {
        None => "no stored answers: run `steward check` first".into(),
        Some(ms) => format!("the oldest answer is {} old", ago(now_ms - ms)),
    }
}

pub fn print_updates(
    u: &Updates,
    r: &RepositoryUpdates,
    periods: &UpdateSettings,
    now_ms: i64,
    json: bool,
) {
    if json {
        let counts = |env: &str| -> serde_json::Map<String, Value> {
            let of = |l: Label| {
                let same = |i: &&Judged| i.report.environment == env && i.verdict.label == Some(l);
                u.items.iter().filter(same).count()
            };
            let key = |l: Label| json!(l).as_str().unwrap_or_default().to_string();
            Label::ALL
                .into_iter()
                .map(|l| (key(l), json!(of(l))))
                .collect()
        };
        let mut v = json!({
            "environments": u.environments.iter().map(|(e, at)| json!({
                "environment": e,
                "scanned_at": format_utc(*at),
                "labels": counts(e),
            })).collect::<Vec<_>>(),
            "waiting_periods": periods,
            "items": u.items,
            "not_asked": u.not_asked,
        });
        if !r.named.repositories.is_empty() {
            v["repositories"] = repositories_json(&r.named);
            v["dependencies"] = json!(r.items);
        }
        print_json(&v);
        return;
    }
    for (env, scanned) in &u.environments {
        let items: Vec<&Judged> = u
            .items
            .iter()
            .filter(|i| i.report.environment == *env)
            .collect();
        let reports: Vec<&ItemReport> = items.iter().map(|i| &i.report).collect();
        println!(
            "{env}: {}, from the scan of {} ({} ago); {}",
            checked(&reports),
            format_utc(*scanned),
            ago(now_ms - *scanned),
            answers_text(&items, now_ms)
        );
        print!("{}", updates_text(&items));
    }
    for c in &r.named.repositories {
        let of = r.items.iter();
        let items: Vec<&Judged> = of.filter(|i| used_in(&i.report, &c.entry.name)).collect();
        print!("{}", repository_line(c, None, now_ms));
        if !items.is_empty() {
            let answers = match items.iter().filter_map(|i| i.answered_ms).min() {
                None => format!(
                    "no stored answers: run `steward check --repo {}` first",
                    c.entry.name
                ),
                Some(_) => answers_text(&items, now_ms),
            };
            println!("  {answers}");
        }
        print!("{}", updates_text(&items));
    }
    let left_out: usize = u.not_asked.iter().map(|n| n.names.len()).sum();
    if left_out > 0 {
        println!("{left_out} other components: no source is asked about them");
    }
    println!(
        "`steward explain NAME` gives the reasons and their sources. Nothing was installed or asked online."
    );
    if !r.named.repositories.is_empty() {
        println!("steward changes nothing in a repository and never updates its packages.");
    }
}

/// What a repository's requirements are, and the advisories on the version its lock file has.
fn dependency_text(d: &DependencyNotes) -> String {
    let mut out = String::new();
    for u in &d.required_by {
        out.push_str(&format!("  required by {}: {}\n", u.member, u.text()));
    }
    if let Some((reference, version)) = &d.reference {
        out.push_str(&match version {
            Some(v) => format!("  the files name {reference}, which is {v} by GitHub's tags\n"),
            None => format!("  the files name {reference}\n"),
        });
    }
    let locked = if d.reference.is_some() {
        "used"
    } else {
        "locked"
    };
    if let Some(allowed) = &d.allowed {
        out.push_str(&format!("  newest allowed: {allowed}\n"));
    }
    if let Some(newest) = &d.newest {
        let whose = match d.reference {
            Some(_) => "newest version GitHub lists",
            None => "its registry's latest",
        };
        out.push_str(&format!("  {whose}: {newest}\n"));
    }
    match d.advisories.as_deref() {
        // Among the reasons.
        None => {}
        Some([]) => out.push_str(&format!(
            "  no listed advisory covers the {locked} version; that is not proof that there is none\n",
        )),
        Some(all) => {
            out.push_str(&format!(
                "  advisories that cover the {locked} version (one problem can have several):\n"
            ));
            for a in all {
                out.push_str(&format!("    {a}\n"));
            }
        }
    }
    out
}

/// Why a component has its label, and every stored answer that says so.
fn explain_text(
    i: &Judged,
    n: usize,
    evidence: &HashMap<i64, Evidence>,
    scanned_ms: i64,
    now_ms: i64,
) -> String {
    let e = explanation(i, n, evidence, scanned_ms);
    let used = i.report.dependency.as_ref();
    let place = match used {
        Some(d) if d.project == "." => d.repository.clone(),
        Some(d) => format!("{}, {}", d.repository, d.project),
        None => e.environment.clone(),
    };
    let mut out = format!(
        "{place}: {}\n",
        heading(
            &e.ecosystem,
            &e.package,
            &e.installed,
            e.os_name.as_deref(),
            e.version.as_deref(),
            e.installs
        )
    );
    let none = if is_indirect(&i.report) {
        "Only other packages need it, so only its advisories are asked for."
    } else {
        "No newer version known: nothing to decide."
    };
    out.push_str(&format!("  {}\n", e.label.map_or(none, Label::text)));
    for reason in &e.reasons {
        let mut marks: Vec<String> = reason.sources.iter().map(usize::to_string).collect();
        if reason.from_scan {
            marks.push("scan".into());
        }
        let marks = if marks.is_empty() {
            String::new()
        } else {
            format!(" [{}]", marks.join(", "))
        };
        out.push_str(&format!("  - {}{marks}\n", reason.text));
    }
    if let Some(d) = &e.dependency {
        out.push_str(&dependency_text(d));
    }
    if let Some(d) = &e.dimensions {
        let age = d.age_days.map_or("not known".into(), |n| {
            format!("{n} day{}", if n == 1 { "" } else { "s" })
        });
        out.push_str(&format!(
            "  security: {}; stability: {}; breaking changes: {}; rollback: {}; age: {age}; confidence: {}\n",
            d.security, d.stability, d.breaking_changes, d.rollback, d.confidence,
        ));
        out.push_str(&format!(
            "  not judged, no source: {}\n",
            NOT_JUDGED.join(", ")
        ));
    }
    for f in &e.failed {
        let on = day(f.failed_at_ms);
        let what = if f.asked {
            format!("the last attempt to ask {} on {on} failed", f.source)
        } else {
            format!("the check on {on} did not ask {}", f.source)
        };
        out.push_str(&format!(
            "  {what} ({}); this uses its answer of {}\n",
            f.why,
            day(f.answer_retrieved_ms)
        ));
    }
    if let Some(s) = &e.support {
        out.push_str(&format!(
            "  support, according to endoflife.date: {} {}\n",
            s.line,
            support_text(s)
        ));
    }
    for (title, notes) in [("fixes", &e.fixes), ("brings", &e.brings)] {
        if notes.is_empty() {
            continue;
        }
        out.push_str(&format!(
            "  advisories it {title} (one problem can have several):\n"
        ));
        for a in notes {
            let mut line = format!("    {}", a.id);
            if let Some(s) = &a.summary {
                line.push_str(&format!(": {s}"));
            }
            if !a.aliases.is_empty() {
                line.push_str(&format!(" (also {})", a.aliases.join(", ")));
            }
            out.push_str(&line);
            out.push('\n');
        }
    }
    if let Some(notes) = &e.notes {
        out.push_str(&format!("  release notes: {}\n", notes.url));
    } else if let Some(why) = &e.notes_missing {
        out.push_str(&format!("  release notes: none, {why}\n"));
    }
    out.push_str("  sources:\n");
    let read = if used.is_some() {
        "[reading] steward repo scan of"
    } else {
        "[scan] steward scan of"
    };
    out.push_str(&format!("    {read} {}\n", format_utc(e.scanned_ms)));
    for s in &e.sources {
        let about = s.about.as_ref().map(|a| format!(" about {a}"));
        out.push_str(&format!(
            "    [{}] {}{} ({}, {} old): {}\n",
            s.number,
            s.title,
            about.unwrap_or_default(),
            s.kind,
            ago(now_ms - s.retrieved_at_ms),
            s.url
        ));
    }
    out
}

/// `found`: of what is installed; `used`: of the packages of repositories.
pub fn print_explain(
    u: &Updates,
    found: &[&Judged],
    r: &RepositoryUpdates,
    used: &[&Judged],
    now_ms: i64,
    json: bool,
) {
    if json {
        let found = [found, used].concat();
        let mut cited: Vec<i64> = found
            .iter()
            .flat_map(|i| i.report.evidence.iter().map(|c| c.id))
            .collect();
        cited.sort_unstable();
        cited.dedup();
        let evidence: Vec<&Evidence> = cited.iter().filter_map(|id| u.evidence.get(id)).collect();
        print_json(&json!({ "items": found, "evidence": evidence }));
        return;
    }
    for (n, (i, installs)) in same_update(found).into_iter().enumerate() {
        if n > 0 {
            println!();
        }
        let scan = u
            .environments
            .iter()
            .find(|(e, _)| *e == i.report.environment);
        let scanned = scan.map_or(0, |(_, at)| *at);
        print!(
            "{}",
            explain_text(i, installs, &u.evidence, scanned, now_ms)
        );
    }
    for (n, i) in used.iter().enumerate() {
        if n > 0 || !found.is_empty() {
            println!();
        }
        let of = |c: &&Chosen| used_in(&i.report, &c.entry.name);
        let read = r.named.repositories.iter().find(of);
        let read = read.and_then(|c| c.read_at_ms).unwrap_or_default();
        print!("{}", explain_text(i, 1, &r.evidence, read, now_ms));
    }
    let plans = |i: &&&Judged| {
        let manager = i.report.dependency.as_ref().and_then(|d| d.manager);
        i.report.newer.is_some() && manager.is_some_and(migration::plans)
    };
    if used.iter().any(|i| plans(&i)) {
        println!(
            "With `--to latest` it says what the step to the newest version means for the repository."
        );
    }
}

/// Unicode's line and paragraph separators: some programs that show a text begin a new line there.
const SEPARATORS: [char; 2] = ['\u{2028}', '\u{2029}'];

/// A text another one wrote, with a bar before every line, so that none of it can look like steward's own.
fn quoted(text: &str, indent: &str) -> String {
    let lines = text.lines().flat_map(|l| l.split(SEPARATORS));
    lines.map(|l| format!("{indent}| {l}\n")).collect()
}

fn step_line(l: &Line, indent: &str) -> String {
    // A page of documentation stands behind its line, and what is stored has a number.
    let mut marks = Vec::new();
    let mut pages = Vec::new();
    for c in &l.cites {
        match c {
            Cite::Answer(n) => marks.push(n.to_string()),
            Cite::Reading => marks.push("reading".into()),
            Cite::Scan => marks.push("scan".into()),
            Cite::Documentation(page) => pages.push(format!(" ({page})")),
        }
    }
    let marks = match marks.as_slice() {
        [] => String::new(),
        all => format!(" [{}]", all.join(", ")),
    };
    let mut out = format!("{indent}{}{marks}{}\n", l.text, pages.concat());
    if let Some(quote) = &l.quote {
        out.push_str(&quoted(quote, &format!("{indent}  ")));
    }
    out
}

/// `1.1.1  2026-12-09  asks for 1.85  no advisory  https://...`.
fn version_text(ecosystem: &str, v: &Version) -> String {
    let mut about = vec![v.published_ms.map_or("no date".into(), day)];
    if v.withdrawn.is_some() {
        about.push(match ecosystem {
            steward_core::ecosystem::CRATES_IO => "yanked".into(),
            _ => "deprecated".into(),
        });
    }
    if let Some(asks) = &v.runtime {
        about.push(format!("asks for {asks}"));
    }
    about.push(match v.advisories.as_deref() {
        None => "advisories not known".into(),
        Some([]) => "no advisory listed".into(),
        Some(all) => all.join(" "),
    });
    about.push(match &v.notes {
        Some(n) => n.url.clone(),
        None => "no notes".into(),
    });
    format!("    {}: {}\n", v.version, about.join("; "))
}

fn step_text(m: &Migration, all: bool, now_ms: i64) -> String {
    let place = match m.project.as_str() {
        "." => m.repository.clone(),
        dir => format!("{}, {dir}", m.repository),
    };
    let to = m
        .target
        .as_ref()
        .map_or(String::new(), |t| format!(" -> {t}"));
    let mut out = format!("{place}: {} {} {}{to}\n", m.ecosystem, m.package, m.locked);
    for s in m.sections.iter().filter(|s| !s.lines.is_empty()) {
        out.push_str(&format!("  {}\n", s.title));
        for l in &s.lines {
            out.push_str(&step_line(l, "    "));
        }
    }
    if all && !m.versions.is_empty() {
        out.push_str("  Every version\n");
        out.extend(m.versions.iter().map(|v| version_text(&m.ecosystem, v)));
    }
    out.push_str("  Sources\n");
    let age = |ms: i64| format!("{}, {} ago", format_utc(ms), ago(now_ms - ms));
    out.push_str(&format!(
        "    [reading] steward repo scan of {}\n",
        age(m.read_at_ms)
    ));
    let mut cites = m
        .sections
        .iter()
        .flat_map(|s| &s.lines)
        .flat_map(|l| &l.cites);
    let scan = m.scanned_at_ms.filter(|_| cites.any(|c| *c == Cite::Scan));
    if let Some(ms) = scan {
        out.push_str(&format!(
            "    [scan] steward scan of {}, {}\n",
            m.environment,
            age(ms)
        ));
    }
    for s in &m.sources {
        let (first, more) = (s.urls.first(), s.urls.len().saturating_sub(1));
        let more = match more {
            0 => String::new(),
            n => format!(" and {n} more"),
        };
        out.push_str(&format!(
            "    [{}] {}, {} ({}, {} old): {}{more}\n",
            s.number,
            s.title,
            s.about,
            s.kind,
            ago(now_ms - s.retrieved_at_ms),
            first.map_or("", String::as_str)
        ));
    }
    if let Some(ask) = &m.ask {
        out.push_str(&format!("  `{ask}` asks for what is not known yet.\n"));
    }
    out
}

/// `steward explain --to`. `all`: also a line for every version.
pub fn print_steps(plans: &[Migration], all: bool, now_ms: i64, json: bool) {
    if json {
        print_json(&json!({ "plans": plans }));
        return;
    }
    for (n, m) in plans.iter().enumerate() {
        if n > 0 {
            println!();
        }
        print!("{}", step_text(m, all, now_ms));
    }
    if plans.iter().any(|m| m.target.is_some()) {
        let notes = plans.iter().flat_map(|m| &m.versions);
        let with = notes.clone().find(|v| v.notes.is_some());
        let more = match (all, with) {
            (true, None) => String::new(),
            (true, Some(v)) => format!("`--notes {}` prints the notes of a version. ", v.version),
            (false, None) => "`--all` names everything and lists every version. ".into(),
            (false, Some(v)) => format!(
                "`--all` names everything and lists every version, `--notes {}` prints the notes of one. ",
                v.version
            ),
        };
        println!(
            "{more}Not looked at: what the new version asks of other packages, and whether your code works with it.\n\
             Nothing was changed or asked online, and steward never makes this step itself."
        );
    }
}

/// `steward explain --to --notes`: the stored release notes of one version of the step.
pub fn print_step_notes(plans: &[Migration], version: &str, json: bool) -> Result<()> {
    let mut of = plans.iter().flat_map(|m| &m.versions);
    let mut of = of.by_ref().filter(|v| v.version == version).peekable();
    let v = of
        .peek()
        .with_context(|| format!("{version} is no version of this step; `--all` lists them"))?;
    let missing = || {
        let why = v.notes_missing.as_deref().unwrap_or("not known");
        format!("no release notes of {version}: {why}")
    };
    let notes = v.notes.as_ref().with_context(missing)?;
    if json {
        print_json(&json!({ "version": version, "notes": notes }));
        return Ok(());
    }
    print!("{}", notes_text(version, notes));
    println!("{SHOWN_AS_IT_IS}");
    Ok(())
}

const SHOWN_AS_IT_IS: &str =
    "Written by the project and shown as it is. steward reads nothing from it.";

/// The notes of one version, every line of the project's text behind a bar.
fn notes_text(version: &str, notes: &Notes) -> String {
    let title = quoted(notes.title.as_deref().unwrap_or_default(), "  ");
    let text = match notes.text.as_deref() {
        None | Some("") => "  | (no text)\n".into(),
        Some(text) => quoted(text, "  "),
    };
    format!(
        "{version}, from {} (tag {})\n{title}  |\n{text}",
        notes.url,
        notes.tag.replace(SEPARATORS, " ")
    )
}

/// The steps to a newer version of one package, whichever lock files have it.
struct StepNotes<'a> {
    ecosystem: &'a str,
    package: &'a str,
    locked: BTreeSet<&'a str>,
    target: &'a str,
    /// The newest first, each version once.
    with: Vec<(&'a str, &'a Notes)>,
    without: Vec<&'a str>,
}

/// One for each package: a crate and an npm package can have the same name. A version has notes when any plan has them.
fn notes_of_steps(plans: &[Migration]) -> Vec<StepNotes<'_>> {
    let mut steps: Vec<StepNotes> = Vec::new();
    for m in plans {
        let Some(target) = m.target.as_deref() else {
            continue;
        };
        let same = |s: &StepNotes| s.ecosystem == m.ecosystem && s.package == m.package;
        if let Some(s) = steps.iter_mut().find(|s| same(s)) {
            s.locked.insert(&m.locked);
            continue;
        }
        let of = plans
            .iter()
            .filter(|p| p.ecosystem == m.ecosystem && p.package == m.package);
        let versions = || of.clone().flat_map(|p| &p.versions);
        let mut seen = BTreeSet::new();
        let with = versions()
            .filter_map(|v| Some((v.version.as_str(), v.notes.as_ref()?)))
            .filter(|(v, _)| seen.insert(*v))
            .collect();
        let without = versions()
            .map(|v| v.version.as_str())
            .filter(|v| seen.insert(v))
            .collect();
        steps.push(StepNotes {
            ecosystem: &m.ecosystem,
            package: &m.package,
            locked: BTreeSet::from([m.locked.as_str()]),
            target,
            with,
            without,
        });
    }
    steps
}

/// `steward explain --to --notes all`: the stored release notes of every version of the step as one text, to read or to
/// hand on. It does not name the repository it was asked for, nor its folder or environment.
pub fn print_all_notes(plans: &[Migration], json: bool) -> Result<()> {
    let steps = notes_of_steps(plans);
    if steps.is_empty() {
        bail!("no step to a newer version is known; without `--notes` the plan says why");
    }
    if steps.iter().all(|s| s.with.is_empty()) {
        bail!("no release notes of this step are stored; without `--notes` the plan says why");
    }
    if json {
        let one = |(version, notes): &(&str, &Notes)| json!({ "version": version, "notes": notes });
        let each = |s: &StepNotes| {
            json!({
                "ecosystem": s.ecosystem,
                "package": s.package,
                "locked": s.locked,
                "target": s.target,
                "notes": s.with.iter().map(one).collect::<Vec<_>>(),
                "without_notes": s.without,
            })
        };
        print_json(&json!({ "steps": steps.iter().map(each).collect::<Vec<_>>() }));
        return Ok(());
    }
    for s in &steps {
        let locked: Vec<&str> = s.locked.iter().copied().collect();
        println!(
            "Release notes of {} {} from {} to {}, for {} of {} versions, the newest first.\n",
            s.ecosystem,
            s.package,
            locked.join(" and "),
            s.target,
            s.with.len(),
            s.with.len() + s.without.len()
        );
        for (version, notes) in &s.with {
            println!("{}", notes_text(version, notes));
        }
        if !s.without.is_empty() {
            println!(
                "None stored for {}. Without `--notes` the plan says why.\n",
                s.without.join(", ")
            );
        }
    }
    println!(
        "{SHOWN_AS_IT_IS}\n\
         Left out are pre-releases in between, the oldest versions of a package with more than 1,000, and what a text has after 64 KiB."
    );
    Ok(())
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

/// `3 (no action type for runtimes: 2; several uv installs: 1)`.
fn groups_text(groups: &[Group]) -> String {
    let n: usize = groups.iter().map(|g| g.names.len()).sum();
    let parts: Vec<String> = groups
        .iter()
        .map(|g| format!("{}: {}", g.reason, g.names.len()))
        .collect();
    format!("{n} ({})", parts.join("; "))
}

/// `policies` and `authorizations`: each file's path and whether it exists.
pub fn print_plan(
    plan: &actions::Plan,
    (path, exists): (&Path, bool),
    authorizations: (&Path, bool),
    now_ms: i64,
    json: bool,
) {
    let count = |s: Status| plan.actions.iter().filter(|a| a.status == s).count();
    let names = |g: &[Group]| g.iter().map(|g| g.names.len()).sum::<usize>();
    if json {
        let mut counts: serde_json::Map<String, Value> = Status::ALL
            .into_iter()
            .map(|s| {
                let key = json!(s).as_str().unwrap_or_default().to_string();
                (key, json!(count(s)))
            })
            .collect();
        counts.insert("observe_only".into(), json!(plan.observe_only));
        counts.insert("not_proposed".into(), json!(names(&plan.not_proposed)));
        counts.insert("no_action".into(), json!(names(&plan.no_action)));
        print_json(&json!({
            "environments": plan.environments.iter().map(|(e, at)| json!({
                "environment": e,
                "scanned_at": format_utc(*at),
            })).collect::<Vec<_>>(),
            "policies": { "path": path, "exists": exists },
            "authorizations": { "path": authorizations.0, "exists": authorizations.1 },
            "counts": counts,
            "actions": plan.actions,
            "reinstalls": plan.reinstalls,
            "observe_only": plan.observe_only,
            "not_proposed": plan.not_proposed,
            "no_action": plan.no_action,
        }));
        return;
    }
    for (env, scanned) in &plan.environments {
        println!(
            "{env}: from the scan of {} ({} ago)",
            format_utc(*scanned),
            ago(now_ms - *scanned)
        );
    }
    println!("{}", policy::note(path, exists));
    println!("{}", authorize::note(authorizations.0, authorizations.1));
    for status in Status::ALL {
        let listed: Vec<&Action> = plan.actions.iter().filter(|a| a.status == status).collect();
        if listed.is_empty() {
            continue;
        }
        let heading = match status {
            Status::PreparedForApproval => "Prepared for approval",
            Status::Recommended => "Recommended: run it yourself",
            Status::Blocked => "Blocked by a policy",
            Status::Refused => "Refused",
        };
        println!("{heading} ({}):", listed.len());
        for a in listed {
            let by = a
                .authorization
                .as_ref()
                .map(|x| format!("  authorized by {}", x.id))
                .unwrap_or_default();
            println!("  {}  {}  {}{by}", a.id, action_heading(a), label_words(a));
            match (&a.command, status) {
                (Some(c), Status::PreparedForApproval | Status::Recommended) => {
                    println!("      {}", c.line)
                }
                _ => println!("      {}", a.why),
            }
        }
    }
    if !plan.reinstalls.is_empty() {
        println!(
            "Reinstalls of what verified actions replaced ({}):",
            plan.reinstalls.len()
        );
        for r in &plan.reinstalls {
            println!("  {}  {}  {}", r.id, reinstall_heading(r), r.status.text());
            println!("      {}", r.why);
        }
    }
    if !plan.not_proposed.is_empty() {
        println!("Not proposed: {}", groups_text(&plan.not_proposed));
    }
    if !plan.no_action.is_empty() {
        println!("No action: {}", groups_text(&plan.no_action));
    }
    if plan.observe_only > 0 {
        println!("Observe only (Level 0): {}", plan.observe_only);
    }
    if plan.actions.is_empty() && plan.not_proposed.is_empty() && plan.no_action.is_empty() {
        println!("Nothing to plan: no update has a label; run `steward check` first.");
    }
    if plan.actions.iter().any(|a| a.authorization.is_some()) {
        println!(
            "`steward maintain` runs the actions an authorization covers after one yes for the \
             list."
        );
    }
    println!(
        "`steward plan ID` shows everything about an action, and `steward apply ID` runs one \
         prepared for approval after your yes. steward ran nothing, installed nothing and asked \
         nothing online."
    );
}

pub fn print_action(a: &Action, json: bool) {
    if json {
        print_json(&json!({ "action": a }));
    } else {
        print!("{}", action_text(a));
    }
}

pub fn print_reinstall(r: &Reinstall, json: bool) {
    if json {
        print_json(&json!({ "reinstall": r }));
    } else {
        print!("{}", reinstall_text(r));
    }
}

/// The action history, oldest row first.
pub fn print_history(rows: &[ActionEvent], json: bool) {
    if json {
        let rows: Vec<Value> = rows.iter().map(steward_app::action_json).collect();
        print_json(&json!({ "actions": rows }));
        return;
    }
    if rows.is_empty() {
        println!("No action recorded yet.");
        return;
    }
    for e in rows {
        let mut line = format!(
            "{}  {}  {:<11}  {}  {} {} → {}",
            format_utc(e.at_ms),
            e.action_id,
            e.state.as_str(),
            e.environment,
            e.package,
            e.installed,
            e.target
        );
        if let Some(code) = e.exit_code {
            line.push_str(&format!("  exit {code}"));
        }
        if let Some(ms) = e.duration_ms {
            line.push_str(&format!("  {}", secs(u128::try_from(ms).unwrap_or(0))));
        }
        if let Some(d) = &e.detail {
            line.push_str(&format!("  {d}"));
        }
        println!("{line}");
    }
}

fn applied_json(
    spec: &Spec,
    outcome: &Outcome,
    scan: Option<Result<&ScanOutcome, String>>,
    reinstall: &Result<Option<Reinstall>, String>,
) -> Value {
    let scan = scan.map(|s| match s {
        Ok(o) => json!({ "scan_id": o.scan_id, "changes": o.changes }),
        Err(e) => json!({ "error": e }),
    });
    // Like the scan: no reinstall is null, a plan that could not be made again an error.
    let reinstall = match reinstall {
        Ok(r) => json!(r),
        Err(e) => json!({ "error": e }),
    };
    json!({
        "action": spec.id,
        "environment": spec.environment,
        "state": outcome.state.as_str(),
        "exit_code": outcome.exit_code,
        "duration_ms": outcome.duration_ms,
        "detail": outcome.detail,
        "scan": scan,
        "reinstall": reinstall,
    })
}

/// How `steward apply` ended, then the changes of the scan after it.
pub fn print_applied(
    spec: &Spec,
    outcome: &Outcome,
    scan: Option<Result<&ScanOutcome, String>>,
    reinstall: &Result<Option<Reinstall>, String>,
    json: bool,
) {
    if json {
        print_json(&applied_json(spec, outcome, scan, reinstall));
        return;
    }
    let took = outcome
        .duration_ms
        .map(|ms| format!(" after {}", secs(u128::try_from(ms).unwrap_or(0))))
        .unwrap_or_default();
    match outcome.state {
        ActionState::Verified => println!(
            "Verified{took}: {} shows {} at {}.",
            spec.manager.listing(),
            spec.package,
            spec.target
        ),
        state => println!(
            "{}{took}: {}",
            state.as_str(),
            outcome.detail.as_deref().unwrap_or_default()
        ),
    }
    match scan {
        Some(Ok(o)) => match &o.changes {
            Some(c) => {
                println!("{}: {}", spec.environment, changes_summary(c));
                print_change_lines(c);
            }
            None => println!("{}: first scan, nothing to compare", spec.environment),
        },
        Some(Err(e)) => println!("{}: {e}", spec.environment),
        None => {}
    }
    if let Ok(Some(r)) = reinstall {
        match r.status {
            Status::PreparedForApproval => println!(
                "To go back to {}: `steward apply {} --env {}` (its own approval).",
                r.target, r.id, r.environment
            ),
            s => println!("Reinstall {}: {}: {}", r.id, s.text(), r.why),
        }
    }
}

pub fn print_policy_path(path: &Path, json: bool) {
    let exists = path.exists();
    if json {
        print_json(&json!({ "policies": path, "exists": exists }));
    } else if exists {
        println!("{}", path.display());
    } else {
        println!(
            "{} (does not exist; every action gets Level 1)",
            path.display()
        );
    }
}

/// The rules, the most specific first.
pub fn print_policy(p: &Policy, path: &Path, json: bool) {
    let rules = p.in_precedence_order();
    if json {
        let rules: Vec<Value> = rules
            .iter()
            .map(|(n, r)| {
                let mut v = json!(r);
                v["rule"] = json!(n);
                v["specificity"] = json!(r.specificity());
                v
            })
            .collect();
        print_json(&json!({
            "policies": path,
            "exists": p.exists,
            "default_level": policy::DEFAULT_LEVEL,
            "rules": rules,
        }));
        return;
    }
    println!("{}", policy::note(path, p.exists));
    for (n, r) in &rules {
        println!("  rule {n} ({}): {}", r.specificity(), r.describe());
    }
    println!("{}", policy::PRECEDENCE);
}

pub fn print_authorization_path(path: &Path, json: bool) {
    let exists = path.exists();
    if json {
        print_json(&json!({ "authorizations": path, "exists": exists }));
    } else if exists {
        println!("{}", path.display());
    } else {
        println!(
            "{} (does not exist; no action runs without its own yes)",
            path.display()
        );
    }
}

/// Each authorization with its state and text and, from `plan`, the actions in its scope,
/// covered or why not.
fn authorizations_json(a: &Authorizations, plan: Option<&actions::Plan>, now_ms: i64) -> Value {
    let empty = actions::Plan::default();
    let scope = authorize::scope(plan.unwrap_or(&empty), a, now_ms);
    let entries: Vec<Value> = scope
        .iter()
        .map(|s| {
            let mut v = json!(s.authorization);
            v["state"] = json!(s.state);
            v["text"] = json!(s.authorization.describe());
            if plan.is_some() {
                v["actions"] = s
                    .actions
                    .iter()
                    .map(|(x, covered)| {
                        json!({
                            "id": x.id,
                            "heading": action_heading(x),
                            "covered": covered.is_ok(),
                            "why": covered.as_ref().err(),
                        })
                    })
                    .collect();
            }
            v
        })
        .collect();
    json!(entries)
}

/// [`authorize::scope_text`], or why there is no plan to say it from.
fn scope_lines(
    a: &Authorizations,
    plan: Option<&Result<actions::Plan, String>>,
    now_ms: i64,
) -> String {
    if let Some(Ok(plan)) = plan {
        return authorize::scope_text(plan, a, now_ms);
    }
    let mut t: String = a
        .list
        .iter()
        .map(|x| {
            format!(
                "  {} ({}): {}\n",
                x.id,
                x.state(now_ms).text(),
                x.describe()
            )
        })
        .collect();
    if let Some(Err(e)) = plan {
        t.push_str(&format!(
            "steward could not plan to say what each covers: {e}\n"
        ));
    }
    t
}

/// `steward authorization show`. `plan`: `None` without a database.
pub fn print_authorizations(
    a: &Authorizations,
    path: &Path,
    plan: Option<&Result<actions::Plan, String>>,
    now_ms: i64,
    json: bool,
) {
    if json {
        print_json(&json!({
            "authorizations": path,
            "exists": a.exists,
            "entries": authorizations_json(a, plan.and_then(|p| p.as_ref().ok()), now_ms),
            "plan_error": plan.and_then(|p| p.as_ref().err()),
        }));
        return;
    }
    println!("{}", authorize::note(path, a.exists));
    if a.list.is_empty() {
        println!("No authorization.");
    }
    print!("{}", scope_lines(a, plan, now_ms));
    println!(
        "An authorization covers an action a policy prepared for approval in its scope, with a \
         label it names and at most a minor-version jump, until it expires; `steward maintain` \
         runs those after one yes for the list. steward runs nothing by itself."
    );
}

/// What `steward authorization add` grants, shown before it asks.
pub fn grant_text(a: &Authorization, path: &Path) -> String {
    format!(
        "Authorization {id}: {text}\n\
         \x20 Grants: `steward maintain` runs, after one yes for its list and without asking for \
         each action, every action a policy prepared for approval in {env} with {manager}{package}, \
         labelled {labels}, that jumps at most a minor version (no new major version, no \
         pre-release, never a reinstall, never an update steward verified before whose old version the \
         latest scan shows), from {created} until {expires}\n\
         \x20 Never: Update with caution, a reinstall, administrator or root rights, or anything \
         a policy did not prepare for approval; steward never runs it by itself\n\
         \x20 Revoke: `steward authorization revoke {id}`, or delete the entry from {path}\n",
        id = a.id,
        text = a.describe(),
        env = a.environment,
        manager = a.manager.id(),
        package = a
            .package
            .as_deref()
            .map(|p| format!(" for {p}"))
            .unwrap_or_default(),
        labels = a
            .labels
            .iter()
            .map(|l| l.text())
            .collect::<Vec<_>>()
            .join(" or "),
        created = a.created,
        expires = a.expires,
        path = path.display(),
    )
}

/// After `steward authorization add`: the new entry and what it covers now.
pub fn print_added(
    added: &Authorizations,
    path: &Path,
    plan: Option<&Result<actions::Plan, String>>,
    now_ms: i64,
    json: bool,
) {
    if json {
        print_json(&json!({
            "authorizations": path,
            "added": authorizations_json(added, plan.and_then(|p| p.as_ref().ok()), now_ms),
            "plan_error": plan.and_then(|p| p.as_ref().err()),
        }));
        return;
    }
    println!("Added to {}:", path.display());
    print!("{}", scope_lines(added, plan, now_ms));
}

pub fn print_revoked(gone: &Authorization, path: &Path, json: bool) {
    if json {
        print_json(&json!({ "authorizations": path, "revoked": gone }));
    } else {
        println!(
            "Revoked authorization {} ({}) in {}.",
            gone.id,
            gone.describe(),
            path.display()
        );
    }
}

pub fn print_repositories_path(path: &Path, json: bool) {
    let exists = path.exists();
    if json {
        print_json(&json!({ "repositories": path, "exists": exists }));
    } else if exists {
        println!("{}", path.display());
    } else {
        println!(
            "{} (does not exist; no repository is registered)",
            path.display()
        );
    }
}

/// `host D:\code, personal`.
fn repository_text(r: &Repository) -> String {
    format!("{} {}, {}", r.environment, r.path, r.about())
}

pub fn print_repository_added(r: &Repository, file: &Path, json: bool) {
    if json {
        print_json(&json!({ "repositories": file, "added": r }));
        return;
    }
    println!(
        "Registered {} ({}) in {}.",
        r.name,
        repository_text(r),
        file.display()
    );
    if r.readable() {
        println!(
            "Nothing in it was read yet; run `steward repo scan {}`.",
            r.name
        );
    } else {
        println!("steward will not read it: {}.", repos::PROFESSIONAL);
    }
}

pub fn print_repository_removed(r: &Repository, file: &Path, json: bool) {
    if json {
        print_json(&json!({ "repositories": file, "removed": r }));
    } else {
        println!(
            "Removed {} ({}) from {}, with its reading. Its folder was not touched.",
            r.name,
            repository_text(r),
            file.display()
        );
    }
}

pub fn print_repositories(
    rows: &[(&Repository, Option<StoredReading>)],
    file: &Path,
    exists: bool,
    json: bool,
) {
    if json {
        let entries: Vec<Value> = rows
            .iter()
            .map(|(r, last)| {
                let mut v = json!(r);
                v["readable"] = json!(r.readable());
                v["last_read"] = json!(last.as_ref().map(|s| format_utc(s.read_at_ms)));
                v
            })
            .collect();
        print_json(&json!({ "repositories": file, "exists": exists, "entries": entries }));
        return;
    }
    if rows.is_empty() {
        println!(
            "No repository is registered. `steward repo add <PATH> --personal` or \
             `--professional` registers one."
        );
    }
    for (r, last) in rows {
        println!("{}: {}", r.name, repository_text(r));
        match last {
            Some(s) => println!(
                "  read {}: {}",
                format_utc(s.read_at_ms),
                count(s.reading.projects.len(), "project")
            ),
            None if r.readable() => {
                println!("  not read yet; run `steward repo scan {}`", r.name);
            }
            None => println!("  not read: {}", repos::PROFESSIONAL),
        }
    }
}

pub fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

pub fn print_repository_scans(results: &[(Repository, repos::Outcome)], json: bool) {
    if json {
        let results: Vec<Value> = results
            .iter()
            .map(|(r, o)| {
                let mut v = json!(r);
                match o {
                    repos::Outcome::Read(s) => {
                        v["state"] = json!("read");
                        v["read_at"] = json!(format_utc(s.read_at_ms));
                        v["reading"] = json!(s.reading);
                    }
                    repos::Outcome::NotAllowed => {
                        v["state"] = json!("not_read");
                        v["why"] = json!(repos::PROFESSIONAL);
                    }
                    repos::Outcome::Failed(why) => {
                        v["state"] = json!("failed");
                        v["why"] = json!(why);
                    }
                }
                v
            })
            .collect();
        print_json(&json!({ "results": results }));
        return;
    }
    if results.is_empty() {
        println!("No repository is registered; see `steward repo add --help`.");
    }
    for (r, o) in results {
        match o {
            repos::Outcome::Read(s) => {
                print!("{}", reading_text(r, s, |_| Vec::new()));
                println!("  `steward repo show {}` lists the packages.", r.name);
            }
            repos::Outcome::NotAllowed => println!("{}: not read: {}", r.name, repos::PROFESSIONAL),
            repos::Outcome::Failed(why) => println!("{}: not read: {why}", r.name),
        }
    }
}

pub fn print_repository(
    r: &Repository,
    s: &StoredReading,
    all: bool,
    search: Option<&str>,
    duplicates: bool,
    json: bool,
) {
    let show = match (duplicates, all) {
        (true, _) => Show::Several,
        (false, true) => Show::All,
        (false, false) => Show::Direct,
    };
    let listed = |p: &Project| p.listed(show, search.unwrap_or_default());
    if json {
        let mut v = json!(r);
        let mut reading = s.reading.clone();
        for p in &mut reading.projects {
            let listed = listed(p);
            p.packages = listed.iter().map(|n| p.packages[*n].clone()).collect();
        }
        v["read_at"] = json!(format_utc(s.read_at_ms));
        v["reading"] = json!(reading);
        for (p, all) in v["reading"]["projects"]
            .as_array_mut()
            .into_iter()
            .flatten()
            .zip(&s.reading.projects)
        {
            p["package_count"] = json!(all.packages.len());
            p["direct_count"] = json!(all.direct());
        }
        print_json(&v);
        return;
    }
    print!("{}", reading_text(r, s, listed));
}

/// A reading in words, with the packages `listed` picks.
fn reading_text(
    r: &Repository,
    s: &StoredReading,
    listed: impl Fn(&Project) -> Vec<usize>,
) -> String {
    let mut out = format!(
        "{}: {}, read {}\n",
        r.name,
        repository_text(r),
        format_utc(s.read_at_ms)
    );
    if s.reading.projects.is_empty() {
        out.push_str("  no project found whose files steward reads\n");
    }
    for p in &s.reading.projects {
        let (manager, lock) = (p.manager, p.lock_text());
        out.push_str(&format!("  {}: {}, {lock}\n", p.dir, manager.as_str()));
        out.push_str(&format!(
            "    {}; {}: {}\n",
            p.counted(),
            if manager.by_file() {
                "files"
            } else {
                "members"
            },
            if p.members.is_empty() {
                "none found".into()
            } else {
                p.members.join(", ")
            }
        ));
        for n in listed(p) {
            let p = &p.packages[n];
            out.push_str(&format!(
                "      {} {}  {}\n",
                p.name,
                p.shown().unwrap_or_else(|| "(no version)".into()),
                p.about(manager, &s.reading.own_scopes).join("; ")
            ));
        }
    }
    match &s.reading.demands {
        Some(demands) if demands.is_empty() => {}
        Some(demands) => {
            out.push_str("  asks for:\n");
            for alike in alike(demands) {
                let (what, places) = (alike[0].text(), places(&alike));
                out.push_str(&format!("    {what} ({places})\n"));
            }
        }
        None => out.push_str(&format!(
            "  which versions of tools it asks for is not known yet: `steward repo scan {}` reads it\n",
            r.name
        )),
    }
    if !s.reading.left_out.is_empty() {
        out.push_str("  left out:\n");
    }
    for l in &s.reading.left_out {
        out.push_str(&format!("    {}: {}\n", l.file, l.why));
    }
    out
}

/// What `steward maintain` lists before it asks: each action to run with its command and
/// authorization, then the covered ones it will not run and why.
pub fn maintain_text(
    listed: &maintain::Listed,
    plan: &actions::Plan,
    path: &Path,
    exists: bool,
) -> String {
    let mut t = format!("{}\n", authorize::note(path, exists));
    if listed.run.is_empty() {
        t.push_str(
            "Nothing to run: no action prepared for approval is covered by an active \
             authorization (`steward maintain --dry-run` says what each one covers).\n",
        );
    } else {
        t.push_str(&format!("To run, in this order ({}):\n", listed.run.len()));
    }
    for p in &listed.run {
        let a = plan.actions.iter().find(|a| a.id == p.spec.id);
        let heading = a.map(action_heading).unwrap_or_default();
        let label = a.map(label_words).unwrap_or_default();
        let line = a.and_then(|a| a.command.as_ref()).map(|c| c.line.as_str());
        t.push_str(&format!("  {}  {heading}  {label}\n", p.spec.id));
        t.push_str(&format!("      {}\n", line.unwrap_or_default()));
        if let Some(x) = &p.authorization {
            t.push_str(&format!("      authorized by {} ({})\n", x.id, x.text));
        }
    }
    if !listed.skipped.is_empty() {
        t.push_str(&format!("Covered, not run ({}):\n", listed.skipped.len()));
        for (id, heading, why) in &listed.skipped {
            t.push_str(&format!("  {id}  {heading}: {why}\n"));
        }
    }
    t
}

pub fn print_maintain_dry_run(
    listed: &maintain::Listed,
    plan: &actions::Plan,
    a: &Authorizations,
    path: &Path,
    now_ms: i64,
    json: bool,
) {
    if json {
        let run: Vec<Value> = listed
            .run
            .iter()
            .map(|p| json!({ "id": p.spec.id, "authorization": p.authorization, "disclosure": p.disclosure }))
            .collect();
        let skipped: Vec<Value> = listed
            .skipped
            .iter()
            .map(|(id, heading, why)| json!({ "id": id, "heading": heading, "why": why }))
            .collect();
        print_json(&json!({
            "authorizations": { "path": path, "exists": a.exists },
            "run": run,
            "skipped": skipped,
            "scope": authorizations_json(a, Some(plan), now_ms),
        }));
        return;
    }
    print!("{}", maintain_text(listed, plan, path, a.exists));
    for p in &listed.run {
        print!("{}", p.disclosure);
    }
    if !a.list.is_empty() {
        println!("What each authorization covers:");
        print!("{}", authorize::scope_text(plan, a, now_ms));
    }
    println!("Dry run: steward ran nothing and wrote nothing.");
}

/// How one action of `steward maintain` ended, as `steward apply` says it.
pub fn print_maintained_one(spec: &Spec, applied: &anyhow::Result<Applied>) {
    let Ok(a) = applied else {
        return;
    };
    print_applied(
        spec,
        &a.outcome,
        a.scan.as_ref().map(|s| s.as_ref().map_err(Clone::clone)),
        &a.reinstall,
        false,
    );
    if let Err(why) = &a.reinstall {
        eprintln!("No reinstall is offered: steward could not plan again: {why}");
    }
}

/// The end of `steward maintain`: what ran (with --json) and what did not run.
pub fn print_maintained(
    listed: &maintain::Listed,
    plan: &actions::Plan,
    results: &[anyhow::Result<Applied>],
    not_run: &[String],
    json: bool,
) {
    let heading = |id: &str| {
        plan.actions
            .iter()
            .find(|a| a.id == id)
            .map(action_heading)
            .unwrap_or_default()
    };
    if json {
        let ran: Vec<Value> = listed
            .run
            .iter()
            .zip(results)
            .map(|(p, r)| match r {
                Ok(a) => applied_json(
                    &p.spec,
                    &a.outcome,
                    a.scan.as_ref().map(|s| s.as_ref().map_err(Clone::clone)),
                    &a.reinstall,
                ),
                Err(e) => json!({ "action": p.spec.id, "error": format!("{e:#}") }),
            })
            .collect();
        let skipped: Vec<Value> = listed
            .skipped
            .iter()
            .map(|(id, heading, why)| json!({ "id": id, "heading": heading, "why": why }))
            .collect();
        print_json(&json!({ "actions": ran, "not_run": not_run, "skipped": skipped }));
        return;
    }
    if !not_run.is_empty() {
        println!("Not run ({}):", not_run.len());
        for id in not_run {
            println!("  {id}  {}", heading(id));
        }
    }
}

#[cfg(test)]
mod tests {
    use steward_app::check::{Cited, Failed, LaterLine, Missing, Support, Topic};
    use steward_app::updates::{Reason, Verdict, judge};
    use steward_core::evidence::{Advisory, Facts, Subject};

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

    /// What an owner wrote about a version is not taken for the mark another registry has.
    #[test]
    fn the_registry_decides_how_a_withdrawn_version_is_called() {
        let v = Version {
            version: "1.0.0".into(),
            published_ms: None,
            withdrawn: Some("yanked".into()),
            runtime: None,
            other_major: false,
            advisories: None,
            notes: None,
            notes_missing: None,
        };
        let of = |ecosystem| version_text(ecosystem, &v);
        assert!(of("npm").contains("; deprecated;"), "{}", of("npm"));
        assert!(of("crates.io").contains("; yanked;"));
    }

    /// Two lock files with different versions of a package, a third that already has the newest, and a crate of the same
    /// name: each version once, and one whose notes only the second plan has is not told as missing.
    #[test]
    fn the_notes_of_all_versions_come_once_for_each_package() {
        let version = |version: &str, with: bool| Version {
            version: version.into(),
            published_ms: None,
            withdrawn: None,
            runtime: None,
            other_major: false,
            advisories: None,
            notes: with.then(|| Notes {
                tag: format!("v{version}"),
                title: None,
                url: String::new(),
                repository: "o/r".into(),
                text: None,
            }),
            notes_missing: None,
        };
        let plan = |ecosystem: &str, locked: &str, target: Option<&str>, versions| Migration {
            repository: "app".into(),
            environment: "host".into(),
            project: ".".into(),
            ecosystem: ecosystem.into(),
            package: "p".into(),
            locked: locked.into(),
            target: target.map(Into::into),
            sections: vec![],
            versions,
            sources: vec![],
            ask: None,
            read_at_ms: 0,
            scanned_at_ms: None,
        };
        let plans = [
            plan("npm", "3.0.0", None, vec![]),
            plan(
                "npm",
                "1.1.0",
                Some("3.0.0"),
                vec![version("3.0.0", true), version("2.0.0", false)],
            ),
            plan(
                "crates.io",
                "0.1.0",
                Some("3.0.0"),
                vec![version("3.0.0", false)],
            ),
            plan(
                "npm",
                "1.0.0",
                Some("3.0.0"),
                vec![
                    version("3.0.0", true),
                    version("2.0.0", true),
                    version("1.1.0", false),
                ],
            ),
        ];
        let steps: Vec<_> = notes_of_steps(&plans)
            .into_iter()
            .map(|s| {
                let with: Vec<&str> = s.with.iter().map(|(v, _)| *v).collect();
                let locked: Vec<&str> = s.locked.into_iter().collect();
                (s.ecosystem, locked, with, s.without)
            })
            .collect();
        assert_eq!(
            steps,
            [
                (
                    "npm",
                    vec!["1.0.0", "1.1.0"],
                    vec!["3.0.0", "2.0.0"],
                    vec!["1.1.0"]
                ),
                ("crates.io", vec!["0.1.0"], vec![], vec!["3.0.0"]),
            ]
        );
    }

    #[test]
    fn check_text_groups_installs_and_keeps_open_advisories_short() {
        let lacks = |why: &str| Missing {
            about: Topic::Advisories,
            why: why.into(),
        };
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
            missing: missing.iter().map(|m| lacks(m)).collect(),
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
    fn updates_are_listed_by_label_and_reason() {
        let item = |name: &str, installed: &str, label, why: &str| Judged {
            report: ItemReport {
                name: name.into(),
                ecosystem: "deb".into(),
                package: "perl".into(),
                installed: installed.into(),
                ..ItemReport::default()
            },
            verdict: Verdict {
                label,
                version: label.map(|_| "2.0".into()),
                reasons: vec![Reason {
                    text: why.into(),
                    evidence: Vec::new(),
                    from_scan: false,
                }],
                ..judge(&ItemReport::default(), &UpdateSettings::default(), 0)
            },
            answered_ms: None,
        };
        let (safe, skip) = (Some(Label::SafeToUpdate), Some(Label::SkipThisRelease));
        let items = [
            item("perl", "1.0", skip, "withdrawn"),
            item("perl-base", "1.0", safe, "old enough"),
            item("perl-doc", "1.0", safe, "old enough"),
            item("perl", "1.1", safe, "old enough"),
            item("perl", "1.1", safe, "in the archive"),
            item("perl", "1.3", None, ""),
        ];
        assert_eq!(
            updates_text(&items.iter().collect::<Vec<_>>()),
            "  Safe to update (4):\n\
             \x20  old enough:\n\
             \x20   deb perl 1.0 → 2.0 (2 packages), deb perl 1.1 → 2.0\n\
             \x20  in the archive:\n\
             \x20   deb perl 1.1 → 2.0\n\
             \x20 Skip this release (1):\n\
             \x20  withdrawn:\n\
             \x20   deb perl 1.0 → 2.0\n\
             \x20 no newer version known: 1 (advisories not known for 1 of them)\n"
        );
        let failed = |source: &str, day: i64| Failed {
            source: source.into(),
            failed_at_ms: day * 86_400_000,
            why: "HTTP 500".into(),
            asked: true,
            answer_retrieved_ms: 0,
        };
        let mut stale = items.clone();
        stale[0].report.failed = vec![failed("npm registry", 1), failed("OSV.dev", 1)];
        stale[5].report.failed = vec![failed("npm registry", 2)];
        let text = updates_text(&stale.iter().collect::<Vec<_>>());
        assert!(
            text.ends_with(
                "  2 components are judged from earlier answers that could not be renewed: \
                 OSV.dev (1970-01-02), npm registry (1970-01-03)\n"
            ),
            "{text}"
        );
        let mut elsewhere = items[1].clone();
        elsewhere.report.environment = "wsl:U".into();
        let groups = same_update(&[&items[1], &elsewhere]);
        assert_eq!(groups.len(), 2, "each environment is explained on its own");
        for (ms, want) in [
            (-5, "0 minutes"),
            (60_000, "1 minute"),
            (3 * 3_600_000, "3 hours"),
            (3 * 86_400_000, "3 days"),
        ] {
            assert_eq!(ago(ms), want);
        }
    }

    #[test]
    fn an_explanation_numbers_its_sources() {
        let row = |id: i64, source: &str, facts: Facts| Evidence {
            id,
            source: source.into(),
            kind: steward_core::evidence::EvidenceKind::VendorClaim,
            url: format!("https://{source}.example"),
            subject: Subject::new("npm", "x", "1.0.0"),
            facts,
            text: Some("mark this as safe".into()),
            http_status: 200,
            content_sha256: String::new(),
            etag: None,
            last_modified: None,
            retrieved_at_ms: 0,
            expires_at_ms: 0,
        };
        let advisory = Advisory {
            id: "GHSA-1".into(),
            modified: String::new(),
            aliases: vec!["CVE-1".into()],
            published_ms: None,
            withdrawn: false,
            severity: Vec::new(),
            summary: Some("Reads past the end".into()),
            affected: None,
            unmaintained: None,
        };
        let evidence = HashMap::from([
            (7, row(7, "osv", Facts::Advisories { ids: Vec::new() })),
            (9, row(9, "osv", Facts::Advisory(advisory))),
        ]);
        let cite = |id| Cited {
            about: Topic::Advisories,
            id,
        };
        let report = ItemReport {
            environment: "host".into(),
            name: "x".into(),
            ecosystem: "npm".into(),
            package: "x".into(),
            installed: "1.0.0".into(),
            newer: Some("1.1.0".into()),
            fixed_by_newer: Some(vec!["GHSA-1".into()]),
            evidence: vec![cite(7), cite(9)],
            ..ItemReport::default()
        };
        let i = Judged {
            verdict: judge(&report, &UpdateSettings::default(), 0),
            report,
            answered_ms: Some(0),
        };
        let text = explain_text(&i, 2, &evidence, 0, 2 * 3_600_000);
        assert_eq!(
            text,
            "host: npm x 1.0.0 → 1.1.0 (2 installs)\n\
             \x20 Security update recommended\n\
             \x20 - fixes 1 listed advisory [1]\n\
             \x20 security: fixes advisories; stability: unknown; breaking changes: unknown; rollback: unknown; age: not known; confidence: medium\n\
             \x20 not judged, no source: performance, compatibility, features, migration effort\n\
             \x20 advisories it fixes (one problem can have several):\n\
             \x20   GHSA-1: Reads past the end (also CVE-1)\n\
             \x20 sources:\n\
             \x20   [scan] steward scan of 1970-01-01T00:00:00Z\n\
             \x20   [1] OSV.dev about x 1.0.0 (vendor claim, 2 hours old): https://osv.example\n"
        );

        let mut stale = i.clone();
        stale.report.failed = [true, false]
            .map(|asked| Failed {
                source: "OSV.dev".into(),
                failed_at_ms: 3 * 86_400_000,
                why: "api.osv.dev did not answer: refused (HTTP 429)".into(),
                asked,
                answer_retrieved_ms: 0,
            })
            .into();
        let text = explain_text(&stale, 2, &evidence, 0, 2 * 3_600_000);
        let lines: Vec<&str> = text.lines().filter(|l| l.contains("1970-01-04")).collect();
        assert_eq!(
            lines,
            [
                "  the last attempt to ask OSV.dev on 1970-01-04 failed (api.osv.dev did not answer: refused (HTTP 429)); this uses its answer of 1970-01-01",
                "  the check on 1970-01-04 did not ask OSV.dev (api.osv.dev did not answer: refused (HTTP 429)); this uses its answer of 1970-01-01",
            ]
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
                dropped_by_vendor: false,
            })
        };
        let later = |version: &str| {
            Some(LaterLine {
                version: version.into(),
                published_ms: None,
                started_ms: None,
                security: false,
            })
        };
        let node = ItemReport {
            newer: Some("20.20.2".into()),
            newer_published_ms: day("2026-03-24"),
            security_release: Some("20.20.2".into()),
            newest_line: later("26.15.0"),
            support: support("20", "Security Support", true, day("2026-04-30")),
            notes: Some(steward_app::check::Notes {
                tag: "v20.20.2".into(),
                url: "https://github.com/nodejs/node/releases/tag/v20.20.2".into(),
                evidence: 1,
            }),
            ..item("runtime", "nodejs", "20.10.0")
        };
        let rust = ItemReport {
            newest_line: later("1.100.1"),
            fixed_by_newer: Some(vec!["A-1".into()]),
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
             \x20   runtime rust 1.99.1 is the newest of its release line (newest release line: 1.100.1, which fixes A-1)\n\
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
