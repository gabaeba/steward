//! `steward performance [VALUE]`: what the values of past scans say over time (ADR-036).

use std::path::Path;

use anyhow::{Result, bail};
use serde_json::{Value as Json, json};
use steward_core::history::{Event, History, Id, Judgement, Point, Side, Value, limits};
use steward_core::text::{format_day, format_utc};
use steward_core::{EnvKind, Environment};

use crate::output::print_json;

pub fn run(db: &Path, selector: &str, value: Option<&str>, json: bool) -> Result<()> {
    let store = steward_app::open_existing(db)?;
    let (env, h) = steward_app::performance(&store, selector)?;
    match value {
        None if json => print_json(&history_json(&env, &h)),
        None => print(&env, &h),
        Some(name) => {
            let Some(v) = h.find(name) else {
                let known: Vec<String> = h.values.iter().map(|v| v.id.to_string()).collect();
                bail!(
                    "no value {name:?} for {}; it has {}",
                    env.selector(),
                    known.join(", ")
                );
            };
            if json {
                let mut out = json!({ "environment": env.selector(), "events": events_json(&h) });
                out["value"] = value_json(v);
                out["value"]["points"] = v.points.iter().map(point_json).collect();
                print_json(&out);
            } else {
                print_value(&env, &h, v);
            }
        }
    }
    Ok(())
}

fn print(env: &Environment, h: &History) {
    println!("{}: {}", env.selector(), h.about());
    println!();
    let rows: Vec<(String, String, String)> = h
        .values
        .iter()
        .map(|v| {
            let newest = v.latest().map_or("-".into(), |n| v.id.amount(n));
            let says = format!("{} ({})", v.newest.label.text(), v.counts());
            (v.id.to_string(), newest, says)
        })
        .collect();
    let width = |of: fn(&(String, String, String)) -> &String| {
        rows.iter()
            .map(|r| of(r).chars().count())
            .max()
            .unwrap_or(0)
    };
    let (ids, newest) = (width(|r| &r.0), width(|r| &r.1));
    for (id, n, says) in &rows {
        println!("  {id:<ids$}  {n:>newest$}  {says}");
    }
    let changes = h.changes();
    if !changes.is_empty() {
        println!("\nWhat changed, or may have:");
        for c in changes {
            let j = c.judgement;
            println!("  {}: {}. {}", c.value.id, j.label.text(), j.text);
        }
    }
    print_events(h);
    println!("\nWhat these numbers cannot say:");
    for l in limits(env.kind == EnvKind::Wsl) {
        println!("  {l}");
    }
    println!("\n`steward performance <VALUE>` shows one of them day by day.");
}

fn print_value(env: &Environment, h: &History, v: &Value) {
    let newest = v.latest().map_or("no value now".into(), |n| v.id.amount(n));
    println!("{}, {}: {newest}", env.selector(), v.id);
    for line in v.sentences() {
        println!("  {line}");
    }
    println!();
    for p in v.points.iter().rev() {
        let day = format_day(p.at_ms);
        match (p.value, p.apart) {
            (Err(gap), _) => println!("  {day}  none: {}", gap.text()),
            (Ok(n), None) => println!("  {day}  {}", v.id.amount(n)),
            (Ok(n), Some(why)) => {
                let amount = v.id.amount(n);
                println!("  {day}  {amount}  not compared: {}", why.text());
            }
        }
    }
    print_events(h);
}

fn print_events(h: &History) {
    if !h.events.is_empty() {
        println!("\nWhat changed between the scans:");
        for e in h.events.iter().rev() {
            println!("  {}  {}", format_day(e.at_ms), e.text());
        }
    }
}

fn history_json(env: &Environment, h: &History) -> Json {
    json!({
        "environment": env.selector(),
        "days": h.days,
        "first": format_utc(h.first_ms),
        "last": format_utc(h.last_ms),
        "values": h.values.iter().map(value_json).collect::<Vec<_>>(),
        "events": events_json(h),
        "limits": limits(env.kind == EnvKind::Wsl),
    })
}

fn events_json(h: &History) -> Vec<Json> {
    let one = |e: &Event| {
        json!({
            "at": format_utc(e.at_ms),
            "what": e.what.as_str(),
            "from": e.from,
            "to": e.to,
            "text": e.text(),
        })
    };
    h.events.iter().map(one).collect()
}

fn value_json(v: &Value) -> Json {
    let (values, compared) = v.counted();
    let mut out = judgement_json(&v.newest);
    out["id"] = json!(v.id.to_string());
    out["unit"] = json!(match v.id {
        Id::Scan | Id::Time(_) => "ms",
        Id::Free(_) | Id::DiskFile => "bytes",
        Id::Count(_) => "items",
    });
    out["newest"] = json!(v.latest());
    out["values"] = json!(values);
    out["compared"] = json!(compared);
    out["not_compared"] = json!(v.left_out());
    out["since_system_change"] = json!(v.system.as_ref().map(|s| {
        let mut out = judgement_json(&s.judgement);
        out["from"] = json!(s.from);
        out["to"] = json!(s.to);
        out["first_seen"] = json!(format_utc(s.at_ms));
        out
    }));
    out
}

fn judgement_json(j: &Judgement) -> Json {
    let side = |s: &Side| {
        json!({
            "values": s.values,
            "median": s.median,
            "low": s.low,
            "high": s.high,
            "first": format_utc(s.first_ms),
            "last": format_utc(s.last_ms),
        })
    };
    json!({
        "label": j.label.as_str(),
        "text": j.text,
        "before": j.sides.as_ref().map(|(b, _)| side(b)),
        "after": j.sides.as_ref().map(|(_, a)| side(a)),
        "days_left": j.days_left,
    })
}

fn point_json(p: &Point) -> Json {
    json!({
        "day": format_day(p.at_ms),
        "at": format_utc(p.at_ms),
        "value": p.value.ok(),
        "gap": p.value.err().map(|g| g.text()),
        "not_compared": p.apart.map(|a| json!({ "why": a.as_str(), "text": a.text() })),
    })
}
