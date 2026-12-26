//! What a repository asks for against what the latest scan of its environment found (ADR-033). Pure.
//!
//! It says "found" and never "installed": a scan looks on the search path and in the usual folders of
//! version managers, in Windows only on the path. Nothing here is a warning, since what a version manager,
//! a shell's setup or an override does inside the project's folder is not known.

use std::cmp::{Ordering, Reverse};
use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::range::Range;
use crate::repo::{Demand, DemandKind, places};
use crate::version::{Scheme, compare};
use crate::{CapabilityStatus, Component, Finding, ScanReport, Severity, ToolSearch};

/// The capabilities of a scan that find tools and rustup's toolchains, which are also their sources.
const TOOLS: &str = "tools";
const TOOLCHAINS: &str = "packages.rustup";
const RUST: &str = "rust";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Compared {
    /// At most one for each tool, `project.<tool>`.
    pub findings: Vec<Finding>,
    pub not_known: Vec<NotKnown>,
}

/// What is asked for and cannot be compared, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NotKnown {
    /// `.nvmrc`, or `engines in a/package.json, b/package.json and 3 more`.
    pub places: String,
    /// Empty when the file can name any.
    pub tool: String,
    pub asks: Option<String>,
    pub why: String,
}

/// What a scan says to one demand.
#[derive(Debug, Clone, PartialEq)]
enum Answer {
    Fits(String),
    Problem(Problem),
    NotKnown(String),
}

#[derive(Debug, Clone, PartialEq)]
struct Problem {
    severity: Severity,
    /// About the tool: `nothing the scan found fits`.
    summary: &'static str,
    /// About this demand.
    line: String,
    /// What to know besides.
    hint: Option<&'static str>,
}

const NONE_FOUND: &str = "asked for, and the scan found none";
const NONE_FITS: &str = "nothing the scan found fits";
const NOT_TOGETHER: &str = "nothing the scan found fits all that is asked for";
const OLDER: &str = "a crate needs a newer Rust than the toolchain file gives";
const NOT_DEFAULT: &str = "rustup has a toolchain that fits, and it is not the default";
const ONE_OF_TWO: &str = "rustup and another Rust were found, and only one of them fits";
const NOT_FIRST: &str = "one that fits was found, and another comes first on PATH";
const NOT_CLEAR: &str = "one that fits was found, and others that do not";
const OUTSIDE: &str = "outside the project the scan found another version";
const TO_COME: &str = "rustup does not have the toolchain yet";

const PICKED_INSIDE: &str = "inside the project Corepack, the tool itself or a version manager can pick another \
                             version, and a scan runs outside of it";
const RUSTUP_INSTALLS: &str =
    "by default rustup installs a missing toolchain at the next build in the project";
const NO_RUSTUP: &str = "the scan found no rustup, and only rustup reads this file";
const WHICH_RUNS: &str = "only rustup reads a toolchain file, and which of the two runs depends on PATH and the \
                          setup of your shell";
const SHELL_DECIDES: &str =
    "none of them is on PATH, so the setup of your shell decides which one runs";
const WINDOWS_PATH_ONLY: &str =
    "in Windows a scan looks only on PATH, not in the folders of version managers";
const WITHOUT_SETUP: &str =
    "a scan can see PATH without the setup of your shell, which can put another one first";

const NOTHING_FITS: &str = "nothing found fits";
const NOT_FOUND: &str = "not found";
const CHANGES: &str = "which version that name means is not known offline";
const OWN_RUST: &str = "asdf or mise can pick another Rust, which a scan does not see";

fn problem(severity: Severity, summary: &'static str, line: impl Into<String>) -> Answer {
    Answer::Problem(Problem {
        severity,
        summary,
        line: line.into(),
        hint: None,
    })
}

/// Everything `demands` ask for as not known, for one reason that holds for all.
pub fn unknown(demands: &[Demand], why: &str) -> Compared {
    let mut out = Sorted::default();
    for d in demands {
        let why = d.why.clone().unwrap_or_else(|| why.into());
        out.add(d, Answer::NotKnown(why));
    }
    out.compared(|_, _| Vec::new())
}

/// Compares each demand with the scan of the repository's environment.
pub fn compared(demands: &[Demand], scan: &ScanReport) -> Compared {
    let looked = scan.capability(TOOLS).map(|c| c.status) == Some(CapabilityStatus::Available);
    let Some(search) = scan.tool_search.as_ref() else {
        return unknown(
            demands,
            if looked {
                "the last scan is from an earlier steward that did not keep what this needs; scan again"
            } else {
                "the last scan could not look for tools"
            },
        );
    };
    let env = Env {
        scan,
        search,
        demands,
    };
    let mut out = Sorted::default();
    for d in demands {
        out.add(d, env.answer(d));
    }
    env.together(&mut out);
    out.compared(|tool, summary| env.facts(tool, summary))
}

/// What a scan says to a version that something else than the repository asks for: a newer version of a package it uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    Fits(String),
    /// One that fits was found, and another one can be the one that runs.
    InPart(String),
    Not(String),
    NotKnown(String),
}

/// Compares `demand` with a scan as [`compared`] does. `own`: what the repository's files ask for. They decide which Rust
/// counts in the folder of `demand.file`.
pub fn says(demand: &Demand, own: &[Demand], scan: &ScanReport) -> Said {
    let Some(search) = scan.tool_search.as_ref() else {
        return Said::NotKnown("the last scan does not say which tools it found".into());
    };
    let env = Env {
        scan,
        search,
        demands: own,
    };
    match env.answer(demand) {
        Answer::Fits(found) => Said::Fits(found),
        Answer::NotKnown(why) => Said::NotKnown(why),
        Answer::Problem(p) => {
            let mut text = p.summary.to_string();
            if ![NOTHING_FITS, NOT_FOUND].contains(&p.line.as_str()) {
                text.push_str(&format!(", {}", p.line));
            }
            if p.severity != Severity::Info {
                let found = env.facts(&demand.tool, p.summary);
                found.iter().for_each(|f| text.push_str(&format!("; {f}")));
            }
            match p.severity {
                Severity::Info => Said::InPart(text),
                _ => Said::Not(text),
            }
        }
    }
}

/// The demand for which `which` holds in the folder nearest to `dir`, at it or above it. rustup's own file comes before
/// others in the same folder.
pub fn nearest<'a>(
    demands: &'a [Demand],
    dir: &str,
    which: impl Fn(&Demand) -> bool,
) -> Option<&'a Demand> {
    let above = |top: &str| {
        let below = dir.strip_prefix(top);
        top == "." || below.is_some_and(|r| r.is_empty() || r.starts_with('/'))
    };
    let depth = |d: &str| {
        if d == "." {
            0
        } else {
            1 + d.matches('/').count()
        }
    };
    let all = demands.iter().filter(|d| above(d.dir()) && which(d));
    all.max_by_key(|d| (depth(d.dir()), Reverse(d.kind)))
}

/// The versions somebody pinned, by tool. Ranges and least versions are none: one version can fit two.
pub fn pins(demands: &[Demand]) -> BTreeMap<&str, BTreeSet<&str>> {
    let mut out: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for d in demands {
        if let Some(version) = &d.version
            && !matches!(d.kind, DemandKind::Engines | DemandKind::Minimum)
        {
            out.entry(&d.tool).or_default().insert(version);
        }
    }
    out
}

/// Demands with their answers, those that ask for the same and got the same together.
#[derive(Default)]
struct Sorted<'a> {
    answers: Vec<(Vec<&'a Demand>, Answer)>,
    /// Lines about several demands of one tool.
    more: Vec<(&'a str, Problem)>,
}

impl<'a> Sorted<'a> {
    fn add(&mut self, d: &'a Demand, answer: Answer) {
        let same = |(with, a): &&mut (Vec<&Demand>, Answer)| {
            let w = with[0];
            (w.kind, &w.tool, &w.version) == (d.kind, &d.tool, &d.version) && *a == answer
        };
        match self.answers.iter_mut().find(same) {
            Some((with, _)) => with.push(d),
            None => self.answers.push((vec![d], answer)),
        }
    }

    fn fits(&self, d: &Demand) -> bool {
        self.answers.iter().any(|(with, a)| {
            with.contains(&d)
                && (matches!(a, Answer::Fits(_))
                    || matches!(a, Answer::Problem(p) if [NOT_FIRST, NOT_CLEAR].contains(&p.summary)))
        })
    }

    /// The findings and what is not known. `facts` gives the lines about a tool as a whole.
    fn compared(self, facts: impl Fn(&str, &str) -> Vec<String>) -> Compared {
        let mut out = Compared::default();
        let mut tools: BTreeMap<&str, (Vec<String>, Vec<Problem>)> = BTreeMap::new();
        for (with, answer) in self.answers {
            let d = with[0];
            let asks = d.asks();
            let line = |says: &str| {
                format!(
                    "{} ({}): {says}",
                    asks.as_deref().unwrap_or("?"),
                    places(&with)
                )
            };
            match answer {
                Answer::NotKnown(why) => out.not_known.push(NotKnown {
                    places: places(&with),
                    tool: d.tool.clone(),
                    asks,
                    why,
                }),
                Answer::Fits(found) => tools.entry(&d.tool).or_default().0.push(line(&found)),
                Answer::Problem(p) => {
                    let (lines, problems) = tools.entry(&d.tool).or_default();
                    lines.push(line(&p.line));
                    problems.push(p);
                }
            }
        }
        for (tool, p) in self.more {
            let (lines, problems) = tools.entry(tool).or_default();
            lines.push(p.line.clone());
            problems.push(p);
        }
        for (tool, (mut items, problems)) in tools {
            // The first of the worst names it.
            let Some(worst) = problems.iter().max_by_key(|p| p.severity) else {
                continue;
            };
            let worst = problems
                .iter()
                .find(|p| p.severity == worst.severity)
                .unwrap_or(worst);
            items.extend(facts(tool, worst.summary));
            let hints: BTreeSet<&str> = problems.iter().filter_map(|p| p.hint).collect();
            items.extend(hints.into_iter().map(String::from));
            out.findings.push(Finding {
                id: format!("project.{tool}"),
                severity: worst.severity,
                summary: format!("{tool}: {}", worst.summary),
                items,
            });
        }
        out
    }
}

struct Env<'a> {
    scan: &'a ScanReport,
    search: &'a ToolSearch,
    demands: &'a [Demand],
}

impl<'a> Env<'a> {
    fn answer(&self, d: &Demand) -> Answer {
        let Some(version) = &d.version else {
            return Answer::NotKnown(d.why.clone().unwrap_or_else(|| "it was not read".into()));
        };
        if d.tool == RUST {
            return self.rust(d, version);
        }
        match Range::npm(version) {
            Some(range) => self.install(d, &d.tool, |v| in_range(&range, v)),
            None => Answer::NotKnown(CHANGES.into()),
        }
    }

    /// The tools a scan found with this name, in the order of the search.
    fn installs(&self, tool: &str) -> Vec<&'a Component> {
        let named = |c: &&Component| c.name == tool || tool == "python" && c.name == "python3";
        let tools = self.scan.components.iter().filter(|c| c.source == TOOLS);
        tools.filter(named).collect()
    }

    fn on_windows(&self) -> bool {
        let os = self.scan.os.as_ref();
        os.is_some_and(|os| os.family == "windows")
    }

    fn on_path(&self, c: &Component) -> bool {
        self.search.on_path.contains(&c.key)
    }

    /// The install that a shell without setup runs, for each name.
    fn first<'b>(&self, installs: &[&'b Component]) -> Vec<&'b Component> {
        let mut out: Vec<&Component> = Vec::new();
        for c in installs.iter().filter(|c| self.on_path(c)) {
            if !out.iter().any(|o| o.name == c.name) {
                out.push(c);
            }
        }
        out
    }

    /// Whether one was found that did not say its version. It can be the one that comes first.
    fn silent(&self, tool: &str) -> bool {
        let named = |n: &String| n == tool || tool == "python" && n == "python3";
        self.search.no_answer.iter().any(named)
    }

    fn install(&self, d: &Demand, tool: &str, allows: impl Fn(&str) -> Option<bool>) -> Answer {
        let installs = self.installs(tool);
        let fits = |c: &&Component| c.version.as_deref().and_then(&allows);
        let first = self.first(&installs);
        if let Some(c) = first.iter().find(|c| fits(c) == Some(true)) {
            return Answer::Fits(found(c));
        }
        if let Some(c) = installs.iter().find(|c| fits(c) == Some(true)) {
            let others = |list: &[&Component]| list.iter().any(|c| fits(c) == Some(false));
            if !first.is_empty()
                && first.iter().all(|c| fits(c) == Some(false))
                && !self.silent(tool)
            {
                return Answer::Problem(Problem {
                    severity: Severity::Info,
                    summary: NOT_FIRST,
                    line: found(c),
                    hint: (!self.on_windows()).then_some(WITHOUT_SETUP),
                });
            }
            if first.is_empty() && others(&installs) {
                match self.picked(d, |c| fits(&c) == Some(true)) {
                    Ok(true) => {}
                    Ok(false) => {
                        return Answer::Problem(Problem {
                            severity: Severity::Info,
                            summary: NOT_CLEAR,
                            line: found(c),
                            hint: Some(SHELL_DECIDES),
                        });
                    }
                    Err(why) => return Answer::NotKnown(why),
                }
            }
            return Answer::Fits(found(c));
        }
        if self.silent(tool) {
            return Answer::NotKnown(format!(
                "the scan found a {tool} that did not say its version"
            ));
        }
        if installs.iter().any(|c| fits(c).is_none()) {
            return Answer::NotKnown(format!(
                "the version of the {tool} that the scan found cannot be compared"
            ));
        }
        if installs.is_empty() {
            return problem(Severity::Notice, NONE_FOUND, NOT_FOUND);
        }
        // Their version depends on the folder they run in.
        let shim = |c: &&Component| {
            let hint = c.install_hint.as_deref();
            hint.is_some_and(|h| ["volta", "asdf", "mise", "pyenv"].contains(&h))
        };
        if d.kind == DemandKind::PackageManager
            || matches!(tool, "pnpm" | "yarn")
            || installs.iter().any(shim)
        {
            return Answer::Problem(Problem {
                severity: Severity::Info,
                summary: OUTSIDE,
                line: NOT_FOUND.into(),
                hint: Some(PICKED_INSIDE),
            });
        }
        problem(Severity::Notice, NONE_FITS, NOTHING_FITS)
    }

    /// Rust, by rustup when there is one. Another Rust that comes first on PATH reads no toolchain file, and a
    /// shell's setup can put rustup before it: which one runs is not claimed. When both fit that is fine, when one
    /// does it is told, and when none does it is what rustup says.
    fn rust(&self, d: &Demand, version: &str) -> Answer {
        let range = Range::npm(version);
        let allows = |v: &str| match d.kind {
            DemandKind::Minimum => at_least(v, version),
            _ => in_range(range.as_ref()?, v),
        };
        let rustup = self.installs("rustup");
        let ours = |c: &Component| {
            rustup
                .iter()
                .any(|r| folder(r) == folder(c) || real(r) == real(c))
        };
        let compilers = self.installs("rustc");
        let toolchains = match self.scan.capability(TOOLCHAINS).map(|c| c.status) {
            Some(CapabilityStatus::Available) => self.toolchains(),
            Some(CapabilityStatus::Unavailable) if !self.silent("rustup") => {
                return self.without_rustup(d, range.is_some(), allows);
            }
            Some(CapabilityStatus::Unavailable) => {
                return Answer::NotKnown("the scan found a rustup that did not answer".into());
            }
            _ => return Answer::NotKnown("the scan could not list rustup's toolchains".into()),
        };
        if self.silent("rustc") && !compilers.is_empty() {
            return Answer::NotKnown("the scan found a rustc that did not say its version".into());
        }
        let answer = match d.kind {
            DemandKind::Minimum => {
                let default = compilers.iter().find(|c| ours(c)).copied();
                self.least(d, version, default, &toolchains, &compilers)
            }
            _ => toolchain(version, &toolchains),
        };
        let answer = match answer {
            Answer::Problem(_) if d.kind == DemandKind::VersionFile => {
                return Answer::NotKnown(OWN_RUST.into());
            }
            a => a,
        };
        let Some(other) = self.first(&compilers).into_iter().find(|c| !ours(c)) else {
            return answer;
        };
        let its = other.version.as_deref();
        // A name is the version that rustup's toolchain has.
        let named = toolchains.iter().find(|c| is_toolchain(&c.name, version));
        let fits = match (d.kind, &range) {
            (DemandKind::Minimum, _) | (_, Some(_)) => its.and_then(allows) == Some(true),
            _ => its.is_some() && its == named.and_then(|c| c.version.as_deref()),
        };
        let (summary, line) = match answer {
            Answer::Fits(line) if !fits => (ONE_OF_TWO, line),
            // rustup has one that fits too.
            Answer::Problem(p) if fits && p.summary != NOT_DEFAULT => (ONE_OF_TWO, p.line),
            Answer::Problem(p) => {
                let hint = Some(WHICH_RUNS);
                return Answer::Problem(Problem { hint, ..p });
            }
            a => return a,
        };
        Answer::Problem(Problem {
            severity: Severity::Info,
            summary,
            line,
            hint: Some(WHICH_RUNS),
        })
    }

    fn without_rustup(
        &self,
        d: &Demand,
        is_number: bool,
        allows: impl Fn(&str) -> Option<bool>,
    ) -> Answer {
        if d.kind == DemandKind::Minimum {
            return self.install(d, "rustc", allows);
        }
        if !is_number && !self.installs("rustc").is_empty() {
            let why = "the scan found no rustup, and only rustup knows which version that is";
            return Answer::NotKnown(why.into());
        }
        match self.install(d, "rustc", allows) {
            Answer::Problem(_) if d.kind == DemandKind::VersionFile => {
                Answer::NotKnown(OWN_RUST.into())
            }
            Answer::Problem(p) => Answer::Problem(Problem {
                hint: p.hint.or(Some(NO_RUSTUP)),
                ..p
            }),
            a => a,
        }
    }

    fn toolchains(&self) -> Vec<&'a Component> {
        let all = self.scan.components.iter();
        all.filter(|c| c.source == TOOLCHAINS).collect()
    }

    /// `rust-version` against what rustup runs in its folder: the toolchain of the file that counts there, else
    /// `default`.
    fn least(
        &self,
        d: &Demand,
        least: &str,
        default: Option<&Component>,
        toolchains: &[&Component],
        compilers: &[&Component],
    ) -> Answer {
        let named = self.nearest(d.dir(), |x| {
            x.tool.is_empty() || x.tool == RUST && x.kind != DemandKind::Minimum
        });
        let Some(t) = named else {
            let version = |c: &Component| at_least(c.version.as_deref()?, least);
            let fits = |c: &&&Component| version(c) == Some(true);
            return match (default.and_then(version), default) {
                (Some(true), Some(c)) => Answer::Fits(found(c)),
                (Some(false), _) => {
                    if let Some(c) = toolchains.iter().find(fits) {
                        problem(
                            Severity::Info,
                            NOT_DEFAULT,
                            format!("rustup has {}", c.name),
                        )
                    } else if let Some(c) = compilers.iter().find(fits) {
                        let none_on_path = self.first(compilers).is_empty();
                        Answer::Problem(Problem {
                            severity: Severity::Info,
                            summary: if none_on_path { NOT_CLEAR } else { NOT_FIRST },
                            line: found(c),
                            hint: none_on_path.then_some(SHELL_DECIDES),
                        })
                    } else {
                        problem(Severity::Notice, NONE_FITS, NOTHING_FITS)
                    }
                }
                _ => Answer::NotKnown("which toolchain is rustup's default is not known".into()),
            };
        };
        let Some(channel) = &t.version else {
            let file = match t.file.as_str() {
                "." => "the files that name versions of tools",
                file => file,
            };
            return Answer::NotKnown(format!("it depends on {file}, and that is not known"));
        };
        let mut has = toolchains.iter().filter(|c| is_toolchain(&c.name, channel));
        let version = has.next().and_then(|c| c.version.as_deref());
        let version = version.unwrap_or(channel);
        let names = if version == channel {
            format!("{} names {channel}", t.place())
        } else {
            format!("{} names {channel}, which is {version} here", t.place())
        };
        // `1.100` is any 1.100.x, so both ends have to agree.
        let last = match version.matches('.').count() {
            0 | 1 => format!("{version}.999999"),
            _ => version.to_string(),
        };
        match (at_least(version, least), at_least(&last, least)) {
            (Some(true), _) => Answer::Fits(names),
            (_, Some(false)) => problem(Severity::Notice, OLDER, format!("{names}: older")),
            _ => Answer::NotKnown(format!("{names}, and which version that is, is not known")),
        }
    }

    fn nearest(&self, dir: &str, which: impl Fn(&Demand) -> bool) -> Option<&'a Demand> {
        nearest(self.demands, dir, which)
    }

    /// Whether a version file decides which install runs, and that one fits: the tool's own, or for what comes
    /// with Node the one for Node. `engines` alone picks nothing.
    fn picked(&self, d: &Demand, fits: impl Fn(&Component) -> bool) -> Result<bool, String> {
        let file = |tool: &str| {
            self.nearest(d.dir(), |x| {
                x.tool == tool && x.kind == DemandKind::VersionFile && x.version.is_some()
            })
        };
        if file(&d.tool).is_some() {
            return Ok(true);
        }
        let Some(x) = file("node") else {
            return Ok(false);
        };
        let Some(node) = x.version.as_deref().and_then(Range::npm) else {
            return Err(format!("which Node {} picks is not known offline", x.file));
        };
        let mut nodes = self.installs("node");
        nodes.retain(|n| {
            let version = n.version.as_deref();
            version.and_then(|v| in_range(&node, v)) == Some(true)
        });
        let mut beside = self.installs(&d.tool);
        beside.retain(|c| nodes.iter().any(|n| folder(n) == folder(c)));
        Ok(!beside.is_empty() && beside.into_iter().all(fits))
    }

    /// Adds a line for each folder whose demands for one tool each fit something that was found, but nothing
    /// fits them all: a version file and `engines` that exclude each other, for example.
    fn together(&self, out: &mut Sorted<'a>) {
        let own = |d: &&Demand| matches!(d.kind, DemandKind::Engines | DemandKind::PackageManager);
        let tools = self.demands.iter();
        for d in tools.filter(|d| d.tool != RUST && !d.tool.is_empty()) {
            let installs = self.installs(&d.tool);
            // One of those can be what fits all.
            let compared = |c: &&Component| {
                let any = Range::npm("*");
                let version = c.version.as_deref();
                version.and_then(|v| in_range(any.as_ref()?, v)).is_some()
            };
            if self.silent(&d.tool) || !installs.iter().all(compared) {
                continue;
            }
            // The folder's own, and those of the nearest folder with a version file.
            let version_file = |x: &Demand| x.kind == DemandKind::VersionFile && x.tool == d.tool;
            let nearest = self.nearest(d.dir(), version_file).map(Demand::dir);
            let counts = |x: &&Demand| {
                x.tool == d.tool && own(x) && x.dir() == d.dir()
                    || version_file(x) && Some(x.dir()) == nearest
            };
            let all: Vec<&Demand> = self.demands.iter().filter(counts).collect();
            if all.len() < 2 || !all.iter().all(|x| out.fits(x)) {
                continue;
            }
            let ranges = all.iter().map(|x| Range::npm(x.version.as_deref()?));
            let ranges: Vec<Range> = ranges.flatten().collect();
            let fits = |c: &&Component| {
                let version = c.version.as_deref().unwrap_or_default();
                ranges.iter().all(|r| in_range(r, version) == Some(true))
            };
            if installs.iter().any(fits) {
                continue;
            }
            let asks = all
                .iter()
                .map(|x| format!("{} ({})", x.asks().unwrap_or_default(), x.place()));
            let asks: Vec<String> = asks.collect();
            let line = format!("nothing found fits all of {}", asks.join(" and "));
            if !out.more.iter().any(|(_, p)| p.line == line) {
                let problem = Problem {
                    severity: Severity::Notice,
                    summary: NOT_TOGETHER,
                    line,
                    hint: None,
                };
                out.more.push((&d.tool, problem));
            }
        }
    }

    /// What was found of a tool, for a finding about it.
    fn facts(&self, tool: &str, summary: &str) -> Vec<String> {
        let name = if tool == RUST { "rustc" } else { tool };
        let mut out: Vec<String> = Vec::new();
        let toolchains = self.toolchains();
        if tool == RUST && !toolchains.is_empty() {
            let all: Vec<&str> = toolchains.iter().map(|c| c.name.as_str()).collect();
            out.push(format!("rustup has: {}", all.join(", ")));
        }
        let installs = self.installs(name);
        // With rustup alone its compiler says nothing about these two.
        if ![OLDER, TO_COME].contains(&summary) || installs.len() > 1 {
            let first = self.first(&installs);
            for c in &installs {
                let place = if first.iter().any(|f| f.key == c.key) {
                    "first on PATH"
                } else if self.on_path(c) {
                    "on PATH"
                } else {
                    "not on PATH"
                };
                out.push(format!("found: {} ({place})", found(c)));
            }
            if self.on_windows() && [NONE_FOUND, NONE_FITS].contains(&summary) {
                out.push(WINDOWS_PATH_ONLY.into());
            }
        }
        out
    }
}

/// A toolchain by its name. `stable` that is 1.100.1 is not the toolchain `1.100.1`: rustup would install it.
fn toolchain(channel: &str, toolchains: &[&Component]) -> Answer {
    match toolchains.iter().find(|c| is_toolchain(&c.name, channel)) {
        Some(c) if c.version.is_none() => {
            Answer::NotKnown("rustup has it, and its rustc did not answer".into())
        }
        Some(c) => Answer::Fits(format!("rustup has {}", c.name)),
        None => Answer::Problem(Problem {
            severity: Severity::Info,
            summary: TO_COME,
            line: "rustup does not have it".into(),
            hint: Some(RUSTUP_INSTALLS),
        }),
    }
}

/// `22.23.4 at /usr/bin/node`.
fn found(c: &Component) -> String {
    let version = c.version.as_deref().unwrap_or("unknown version");
    format!("{version} at {}", c.location.as_deref().unwrap_or("?"))
}

/// The program an install is, behind links: rustup's `rustc` is a link to rustup.
fn real(c: &Component) -> Option<&str> {
    c.canonical.as_deref().or(c.location.as_deref())
}

/// The folder an install is in.
fn folder(c: &Component) -> Option<&str> {
    let (folder, _) = c.location.as_deref()?.rsplit_once(['/', '\\'])?;
    Some(folder)
}

/// Whether a range allows a version that was found. A pre-release is not compared: the tools do not agree
/// on them.
fn in_range(range: &Range, version: &str) -> Option<bool> {
    range.allows(version).filter(|_| !version.contains('-'))
}

/// Whether `version` is `least` or newer. As Cargo does, without what a pre-release adds.
pub fn at_least(version: &str, least: &str) -> Option<bool> {
    let numbers = version.split(['-', '+']).next().unwrap_or(version);
    compare(Scheme::Dotted, numbers, least).map(Ordering::is_ge)
}

/// Whether rustup's toolchain `name` is the one it takes for `channel` on this computer: the same name, or
/// with a platform (`-x86_64-pc-windows-msvc`) after it.
fn is_toolchain(name: &str, channel: &str) -> bool {
    let Some(rest) = name.strip_prefix(channel) else {
        return false;
    };
    let platform = |p: &str| {
        p.starts_with(|c: char| c.is_ascii_alphabetic())
            && !p.starts_with("beta")
            && !p.contains('.')
            && p.matches('-').count() >= 2
    };
    rest.is_empty() || rest.strip_prefix('-').is_some_and(platform)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Capability, ComponentKind, Environment, OsInfo};

    /// A demand from its place: `engines in a/package.json`, `.nvmrc`. `?` as version: not known.
    fn demand(place: &str, tool: &str, version: &str) -> Demand {
        let (field, file) = place.split_once(" in ").unwrap_or(("", place));
        let kind = match field {
            "engines" => DemandKind::Engines,
            "packageManager" => DemandKind::PackageManager,
            "rust-version" => DemandKind::Minimum,
            _ if file.contains("rust-toolchain") => DemandKind::Toolchain,
            _ => DemandKind::VersionFile,
        };
        Demand {
            file: file.into(),
            kind,
            tool: tool.into(),
            version: (version != "?").then(|| version.into()),
            why: (version == "?").then(|| "a link".into()),
        }
    }

    /// A scan that found `installs`, written `name version location`, with `*` after those on PATH and then what
    /// a link leads to.
    fn scan(installs: &[&str], no_answer: &[&str]) -> ScanReport {
        let mut components = Vec::new();
        let mut on_path = Vec::new();
        for i in installs {
            let words: Vec<&str> = i.split(' ').collect();
            let toolchain = words[0] == "toolchain";
            let key = format!("tool:{}:{}", words[0], words[2]);
            if words.get(3) == Some(&"*") {
                on_path.push(key.clone());
            }
            let hints = ["volta", "nvm", "cargo", "asdf", "mise", "pyenv"];
            components.push(Component {
                key,
                kind: if toolchain {
                    ComponentKind::Package
                } else {
                    ComponentKind::Tool
                },
                name: if toolchain { words[2] } else { words[0] }.into(),
                version: (words[1] != "-").then(|| words[1].into()),
                source: if toolchain { TOOLCHAINS } else { TOOLS }.into(),
                install_hint: hints
                    .iter()
                    .find(|h| words[2].contains(*h))
                    .map(|h| h.to_string()),
                location: Some(words[2].into()),
                canonical: words.get(4).map(|c| c.to_string()),
                publisher: None,
                ecosystem: None,
                package_id: None,
                package_version: None,
                scheme: None,
                candidate: None,
            });
        }
        let rustup = if installs.iter().any(|i| i.starts_with("rustup ")) {
            CapabilityStatus::Available
        } else {
            CapabilityStatus::Unavailable
        };
        ScanReport {
            environment: Environment::host("m"),
            started_at_ms: 0,
            duration_ms: 0,
            os: Some(OsInfo {
                family: "linux".into(),
                ..Default::default()
            }),
            resources: Default::default(),
            capabilities: vec![
                Capability::new(TOOLS, CapabilityStatus::Available),
                Capability::new(TOOLCHAINS, rustup),
            ],
            components,
            findings: Vec::new(),
            tool_search: Some(ToolSearch {
                on_path,
                no_answer: no_answer.iter().map(|n| n.to_string()).collect(),
            }),
        }
    }

    /// `severity summary`, then the items; `not known` lines after the findings.
    fn told(c: &Compared) -> Vec<String> {
        let mut out = Vec::new();
        for f in &c.findings {
            out.push(format!("{} {}", f.severity.as_str(), f.summary));
            assert_eq!(
                f.id,
                format!("project.{}", f.summary.split(':').next().unwrap_or(""))
            );
            out.extend(f.items.iter().map(|i| format!("  {i}")));
        }
        for n in &c.not_known {
            let asks = n.asks.as_deref().unwrap_or("?");
            out.push(format!(
                "not known: {} {asks} ({}): {}",
                n.tool, n.places, n.why
            ));
        }
        out
    }

    fn compare_all(demands: &[Demand], s: &ScanReport) -> Vec<String> {
        told(&compared(demands, s))
    }

    const NVM22: &str = "node 22.23.4 /home/u/.nvm/v22/bin/node";
    const NVM20: &str = "node 20.10.0 /home/u/.nvm/v20/bin/node";
    const NODE18: &str = "node 18.19.1 /usr/bin/node *";
    const RUSTUP: &str = "rustup 1.29.3 /home/u/.cargo/bin/rustup *";
    const RUSTC: &str = "rustc 1.100.1 /home/u/.cargo/bin/rustc *";
    const PINNED: &str = "toolchain 1.100.1 1.100.1-x86_64-unknown-linux-gnu";
    const STABLE: &str = "toolchain 1.100.1 stable-x86_64-unknown-linux-gnu";

    #[test]
    fn a_healthy_project_gives_nothing() {
        let rust = [
            demand("rust-toolchain.toml", "rust", "1.100.1"),
            demand("rust-version in Cargo.toml", "rust", "1.100"),
            demand("rust-version in a/Cargo.toml", "rust", "1.85"),
        ];
        assert_eq!(
            compare_all(&rust, &scan(&[RUSTUP, RUSTC, PINNED], &[])),
            [""; 0]
        );
        // Without a toolchain file the compiler counts, also a nightly one for its own version.
        let nightly = "rustc 1.100.0-nightly /home/u/.cargo/bin/rustc *";
        assert_eq!(
            compare_all(&rust[1..], &scan(&[RUSTUP, nightly], &[])),
            [""; 0]
        );
        let node = [
            demand(".nvmrc", "node", "22"),
            demand("engines in package.json", "node", ">=20 <25"),
            demand("engines in package.json", "npm", ">=10"),
            demand(".tool-versions", "python", "3.12 || 3.13.15"),
        ];
        let tools = [
            "npm 11.17.0 /usr/bin/npm *",
            "python3 3.13.15 /usr/bin/python3 *",
        ];
        for nodes in [&["node 22.1.0 /usr/bin/node *", NVM20][..], &[NVM20, NVM22]] {
            let s = scan(&[nodes, &tools].concat(), &["node", "python"]);
            assert_eq!(compare_all(&node, &s), [""; 0], "{nodes:?}");
        }
        assert_eq!(compare_all(&[], &scan(&[], &[])), [""; 0]);
    }

    /// What a scan did not find, or found and could not tell, is never called missing.
    #[test]
    fn what_a_scan_does_not_know_is_not_known() {
        let all = [
            demand(".nvmrc", "node", "20"),
            demand("rust-toolchain.toml", "rust", "1.99.0"),
        ];
        let not_known = |s: &ScanReport, why: &str| {
            let want = [
                format!("not known: node 20 (.nvmrc): {why}"),
                format!("not known: rust 1.99.0 (rust-toolchain.toml): {why}"),
            ];
            assert_eq!(compare_all(&all, s), want);
        };
        let mut s = scan(&[], &[]);
        s.tool_search = None;
        not_known(
            &s,
            "the last scan is from an earlier steward that did not keep what this needs; scan again",
        );
        s.capabilities[0].status = CapabilityStatus::Failed;
        not_known(&s, "the last scan could not look for tools");
        assert_eq!(
            told(&unknown(&all, "no scan"))[0],
            "not known: node 20 (.nvmrc): no scan"
        );

        let mut s = scan(&[NODE18, RUSTUP, STABLE], &["node"]);
        s.capabilities[1].status = CapabilityStatus::Failed;
        assert_eq!(
            compare_all(&all, &s),
            [
                "not known: node 20 (.nvmrc): the scan found a node that did not say its version",
                "not known: rust 1.99.0 (rust-toolchain.toml): the scan could not list rustup's toolchains",
            ]
        );
        assert_eq!(
            compare_all(&all, &scan(&["node - /usr/bin/node *"], &["rustup"])),
            [
                "not known: node 20 (.nvmrc): the version of the node that the scan found cannot be compared",
                "not known: rust 1.99.0 (rust-toolchain.toml): the scan found a rustup that did not answer",
            ]
        );
        // Names whose version changes, and a file that was not read.
        let names = [
            demand(".nvmrc", "node", "lts/*"),
            demand("a/.nvmrc", "node", "?"),
            demand("rust-toolchain", "rust", "stable"),
            demand("b/.tool-versions", "", "?"),
        ];
        let distro = "rustc 1.95.0 /usr/bin/rustc *";
        assert_eq!(
            compare_all(&names, &scan(&[NODE18, distro], &[])),
            [
                "not known: node lts/* (.nvmrc): which version that name means is not known offline",
                "not known: node ? (a/.nvmrc): a link",
                "not known: rust stable (rust-toolchain): the scan found no rustup, and only rustup knows which \
                 version that is",
                "not known:  ? (b/.tool-versions): a link",
            ]
        );
    }

    #[test]
    fn what_fits_and_what_comes_first_are_told_apart() {
        let nvmrc = demand(".nvmrc", "node", "22");
        let engines = demand("engines in package.json", "node", ">=22");
        assert_eq!(
            compare_all(
                &[nvmrc.clone(), engines.clone()],
                &scan(&[NODE18, NVM20, NVM22], &[])
            ),
            [
                "info node: one that fits was found, and another comes first on PATH",
                "  22 (.nvmrc): 22.23.4 at /home/u/.nvm/v22/bin/node",
                "  >=22 (engines in package.json): 22.23.4 at /home/u/.nvm/v22/bin/node",
                "  found: 18.19.1 at /usr/bin/node (first on PATH)",
                "  found: 20.10.0 at /home/u/.nvm/v20/bin/node (not on PATH)",
                "  found: 22.23.4 at /home/u/.nvm/v22/bin/node (not on PATH)",
                &format!("  {WITHOUT_SETUP}"),
            ]
        );
        // The one that did not answer can be the first.
        assert_eq!(
            compare_all(
                std::slice::from_ref(&nvmrc),
                &scan(&[NODE18, NVM22], &["node"])
            ),
            [""; 0]
        );
        // npm comes with the Node that the version file picks.
        let npms = [
            NVM20,
            NVM22,
            "npm 9.8.1 /home/u/.nvm/v20/bin/npm",
            "npm 10.9.9 /home/u/.nvm/v22/bin/npm",
        ];
        let npm = |node: &str| {
            let all = [
                demand(".nvmrc", "node", node),
                demand("engines in a/package.json", "npm", ">=10"),
            ];
            compare_all(&all, &scan(&npms, &[]))
        };
        assert_eq!(npm("22"), [""; 0]);
        let pnpms = ["pnpm 9.1.0 /a/pnpm", "pnpm 10.2.0 /b/pnpm"];
        let pnpm = [demand(".tool-versions", "pnpm", "9")];
        assert_eq!(compare_all(&pnpm, &scan(&pnpms, &[])), [""; 0]);
        assert_eq!(
            npm("lts/*")[1],
            "not known: npm >=10 (engines in a/package.json): which Node .nvmrc picks is not known offline"
        );
        assert_eq!(
            npm("20")[0],
            "info npm: one that fits was found, and others that do not"
        );
        // Only a version file tells a version manager which one to take.
        assert_eq!(
            compare_all(std::slice::from_ref(&engines), &scan(&[NVM20, NVM22], &[]))[..2],
            [
                "info node: one that fits was found, and others that do not",
                "  >=22 (engines in package.json): 22.23.4 at /home/u/.nvm/v22/bin/node",
            ]
        );
        assert_eq!(
            compare_all(&[nvmrc, engines.clone()], &scan(&[NVM20, NVM22], &[])),
            [""; 0]
        );
        assert_eq!(compare_all(&[engines], &scan(&[NVM22], &[])), [""; 0]);
    }

    #[test]
    fn what_was_not_found_names_the_file_and_what_was() {
        let files = [
            "package.json",
            "a/package.json",
            "b/package.json",
            "c/package.json",
        ];
        let mut all: Vec<Demand> = files
            .iter()
            .map(|f| demand(&format!("engines in {f}"), "node", ">=24"))
            .collect();
        all.push(demand("a/.nvmrc", "node", "18"));
        all.push(demand("engines in package.json", "npm", ">=10"));
        let mut s = scan(&[NODE18, NVM20], &[]);
        assert_eq!(
            compare_all(&all, &s),
            [
                "notice node: nothing the scan found fits",
                "  >=24 (engines in package.json, a/package.json, b/package.json and 1 more): nothing found fits",
                "  18 (a/.nvmrc): 18.19.1 at /usr/bin/node",
                "  found: 18.19.1 at /usr/bin/node (first on PATH)",
                "  found: 20.10.0 at /home/u/.nvm/v20/bin/node (not on PATH)",
                "notice npm: asked for, and the scan found none",
                "  >=10 (engines in package.json): not found",
            ]
        );
        if let Some(os) = &mut s.os {
            os.family = "windows".into();
        }
        let told = compare_all(&all, &s);
        assert_eq!(told[5], format!("  {WINDOWS_PATH_ONLY}"));
        assert_eq!(told[8], format!("  {WINDOWS_PATH_ONLY}"));
    }

    /// Corepack, pnpm, yarn and shims of version managers pick a version by the folder they run in.
    #[test]
    fn a_tool_that_picks_its_version_inside_the_project_is_not_called_wrong() {
        for (place, tool, install) in [
            (
                "packageManager in package.json",
                "pnpm",
                "pnpm 10.2.0 /usr/bin/pnpm *",
            ),
            (
                "packageManager in package.json",
                "npm",
                "npm 11.17.0 /usr/bin/npm *",
            ),
            (
                "engines in package.json",
                "yarn",
                "yarn 1.22.22 /usr/bin/yarn *",
            ),
            (".nvmrc", "node", "node 18.1.0 /home/u/.volta/bin/node"),
            (".nvmrc", "node", "node 18.1.0 /home/u/.asdf/shims/node"),
            (".nvmrc", "node", "node 18.1.0 /home/u/mise/shims/node *"),
            (
                ".tool-versions",
                "python",
                "python3 3.12.1 /home/u/.pyenv/shims/python3",
            ),
        ] {
            let told = compare_all(&[demand(place, tool, "9.1.0")], &scan(&[install], &[]));
            let want = format!("info {tool}: outside the project the scan found another version");
            assert_eq!(
                (told[0].as_str(), told.len()),
                (want.as_str(), 4),
                "{told:?}"
            );
            assert_eq!(told[3], format!("  {PICKED_INSIDE}"));
        }
        let none = compare_all(
            &[demand("packageManager in package.json", "pnpm", "9.1.0")],
            &scan(&[], &[]),
        );
        assert_eq!(none[0], "notice pnpm: asked for, and the scan found none");
    }

    #[test]
    fn demands_of_one_folder_that_exclude_each_other() {
        let all = [
            demand(".nvmrc", "node", "20"),
            demand("engines in package.json", "node", ">=22"),
            // Its own version file counts here, and the one at the top does not.
            demand("a/.nvmrc", "node", "22"),
            demand("engines in a/package.json", "node", ">=22"),
        ];
        let both = scan(&["node 22.1.0 /usr/bin/node *", NVM20], &[]);
        let told = compare_all(&all, &both);
        assert_eq!(
            told[0],
            "notice node: nothing the scan found fits all that is asked for"
        );
        let line = "  nothing found fits all of 20 (.nvmrc) and >=22 (engines in package.json)";
        assert_eq!(
            told.iter()
                .filter(|l| l.contains("fits all of"))
                .collect::<Vec<_>>(),
            [line]
        );
        assert_eq!(compare_all(&all[2..], &both), [""; 0]);
        // Two version files do too, each read by its own version manager.
        let files = [
            demand(".nvmrc", "node", "20"),
            demand(".tool-versions", "node", "22"),
        ];
        assert_eq!(compare_all(&files, &both)[0], told[0]);
        // One that did not answer, or that cannot be compared, can be what fits all.
        for (more, silent) in [
            (None, &["node"][..]),
            (Some("node 23.0.0-rc.1 /x/node"), &[]),
        ] {
            let installs: Vec<&str> = [NVM20, NVM22].into_iter().chain(more).collect();
            let told = compare_all(&all[..2], &scan(&installs, silent));
            assert!(!told.iter().any(|l| l.contains("fits all of")), "{told:?}");
        }
    }

    #[test]
    fn toolchains_are_compared_by_rustups_names() {
        let asks = |channel: &str| [demand("rust-toolchain.toml", "rust", channel)];
        assert_eq!(
            compare_all(&asks("1.100.1"), &scan(&[RUSTUP, RUSTC, STABLE], &[])),
            [
                "info rust: rustup does not have the toolchain yet",
                "  1.100.1 (rust-toolchain.toml): rustup does not have it",
                "  rustup has: stable-x86_64-unknown-linux-gnu",
                "  by default rustup installs a missing toolchain at the next build in the project",
            ]
        );
        for (channel, name, has) in [
            ("stable", "stable-x86_64-pc-windows-msvc", true),
            ("stable", "stable", true),
            ("1.100", "1.100-aarch64-apple-darwin", true),
            ("1.100", "1.100.1-aarch64-apple-darwin", false),
            (
                "nightly",
                "nightly-2026-12-01-x86_64-unknown-linux-gnu",
                false,
            ),
            (
                "nightly-2026-12-01",
                "nightly-2026-12-01-x86_64-unknown-linux-gnu",
                true,
            ),
            ("1.100.0", "1.100.0-beta.2-x86_64-unknown-linux-gnu", false),
            ("1.100.0", "1.100.0-beta-x86_64-unknown-linux-gnu", false),
            ("stable", "stable-mine", false),
        ] {
            let toolchain = format!("toolchain 1.100.1 {name}");
            let told = compare_all(&asks(channel), &scan(&[RUSTUP, RUSTC, &toolchain], &[]));
            assert_eq!(told.is_empty(), has, "{channel} {name}: {told:?}");
        }
    }

    /// rustup is asked when there is one. A distribution's Rust that comes first on PATH is told, and which of
    /// the two runs is not claimed: a shell's setup usually puts rustup before it.
    #[test]
    fn another_rust_beside_rustup_is_told_when_the_two_do_not_agree() {
        const DISTRO: &str = "rustc 1.95.0 /usr/bin/rustc *";
        let asks = |channel: &str| [demand("rust-toolchain.toml", "rust", channel)];
        let [rustup, rustc] = [RUSTUP, RUSTC].map(|i| i.trim_end_matches(" *"));
        assert_eq!(
            compare_all(
                &asks("1.100.1"),
                &scan(&[DISTRO, rustup, rustc, PINNED], &[])
            ),
            [
                "info rust: rustup and another Rust were found, and only one of them fits",
                "  1.100.1 (rust-toolchain.toml): rustup has 1.100.1-x86_64-unknown-linux-gnu",
                "  rustup has: 1.100.1-x86_64-unknown-linux-gnu",
                "  found: 1.95.0 at /usr/bin/rustc (first on PATH)",
                "  found: 1.100.1 at /home/u/.cargo/bin/rustc (not on PATH)",
                &format!("  {WHICH_RUNS}"),
            ]
        );
        // Which one runs is not known, so no install is promised.
        let told = compare_all(
            &asks("1.99.0"),
            &scan(&[DISTRO, RUSTUP, RUSTC, STABLE], &[]),
        );
        assert_eq!(
            told[..2],
            [
                format!("info rust: {TO_COME}"),
                "  1.99.0 (rust-toolchain.toml): rustup does not have it".into()
            ]
        );
        assert!(told.contains(&"  found: 1.95.0 at /usr/bin/rustc (first on PATH)".into()));
        assert_eq!(told.last(), Some(&format!("  {WHICH_RUNS}")));
        // The other one has it, and a name is the version of rustup's toolchain.
        for (channel, says) in [
            ("1.95.0", "rustup does not have it"),
            ("stable", "rustup has stable"),
        ] {
            let told = compare_all(&asks(channel), &scan(&[DISTRO, RUSTUP, RUSTC, STABLE], &[]));
            assert_eq!(told[0], format!("info rust: {ONE_OF_TWO}"));
            assert!(told[1].contains(says), "{told:?}");
        }
        let same = "rustc 1.100.1 /usr/bin/rustc *";
        assert_eq!(
            compare_all(&asks("stable"), &scan(&[same, RUSTUP, RUSTC, STABLE], &[])),
            [""; 0]
        );
        // Both have it.
        let old = "toolchain 1.95.0 1.95-x86_64-unknown-linux-gnu";
        assert_eq!(
            compare_all(&asks("1.95"), &scan(&[DISTRO, RUSTUP, RUSTC, old], &[])),
            [""; 0]
        );
        // rustup's own compiler, through a link in another folder, or in no folder of PATH.
        let linked = "rustc 1.90.0 /usr/local/bin/rustc * /home/u/.cargo/bin/rustup";
        for ours in [&[linked, rustup][..], &[rustup, rustc]] {
            let installs = [ours, &[PINNED]].concat();
            assert_eq!(
                compare_all(&asks("1.100.1"), &scan(&installs, &[])),
                [""; 0]
            );
        }
        // It says nothing without a default toolchain. Beside another one that could be the silent one.
        assert_eq!(
            compare_all(&asks("1.100.1"), &scan(&[RUSTUP, PINNED], &["rustc"])),
            [""; 0]
        );
        let not_known = |all: &[Demand], installs: &[&str], silent: &[&str]| {
            let told = compare_all(all, &scan(installs, silent));
            assert!(
                told.len() == 1 && told[0].starts_with("not known: rust"),
                "{told:?}"
            );
            told[0].split("): ").nth(1).unwrap_or_default().to_string()
        };
        let why = not_known(&asks("1.100.1"), &[DISTRO, RUSTUP, PINNED], &["rustc"]);
        assert_eq!(why, "the scan found a rustc that did not say its version");
        let why = not_known(&asks("1.100.1"), &[RUSTUP, RUSTC, PINNED], &["rustc"]);
        assert_eq!(
            why, "the scan found a rustc that did not say its version",
            "another one"
        );
        let broken = "toolchain - 1.100.1-x86_64-unknown-linux-gnu";
        let why = not_known(&asks("1.100.1"), &[RUSTUP, RUSTC, broken], &[]);
        assert_eq!(why, "rustup has it, and its rustc did not answer");

        // The least version: the default toolchain, and the other one.
        let least = |version: &str| [demand("rust-version in Cargo.toml", "rust", version)];
        let default = "rustc 1.90.0 /home/u/.cargo/bin/rustc *";
        assert_eq!(
            compare_all(&least("1.96"), &scan(&[RUSTUP, default, STABLE], &[]))[..2],
            [
                "info rust: rustup has a toolchain that fits, and it is not the default",
                "  at least 1.96 (rust-version in Cargo.toml): rustup has stable-x86_64-unknown-linux-gnu",
            ]
        );
        let told = compare_all(&least("1.96"), &scan(&[RUSTUP, default], &[]));
        assert_eq!(told[0], "notice rust: nothing the scan found fits");
        let later = "rustc 1.100.1 /opt/homebrew/bin/rustc *";
        let told = compare_all(&least("1.96"), &scan(&[RUSTUP, default, later], &[]));
        assert_eq!(told[0], format!("info rust: {NOT_FIRST}"));
        let off_path = [rustup, default, later].map(|i| i.trim_end_matches(" *"));
        let told = compare_all(&least("1.96"), &scan(&off_path, &[]));
        assert_eq!(told[0], format!("info rust: {NOT_CLEAR}"));
        // rustup has one too, which is not its default.
        let first = "rustc 1.100.1 /usr/bin/rustc *";
        let told = compare_all(
            &least("1.96"),
            &scan(&[first, RUSTUP, default, STABLE], &[]),
        );
        assert_eq!(told[0], format!("info rust: {NOT_DEFAULT}"));
        let told = compare_all(&least("1.96"), &scan(&[DISTRO, RUSTUP, RUSTC], &[]));
        assert_eq!(told[0], format!("info rust: {ONE_OF_TWO}"));
        // Too old, whichever runs.
        let told = compare_all(&least("1.96"), &scan(&[DISTRO, RUSTUP, default], &[]));
        assert_eq!(told[0], "notice rust: nothing the scan found fits");
        let file = [&asks("1.90")[..], &least("1.96")].concat();
        let old = "toolchain 1.90.0 1.90-x86_64-unknown-linux-gnu";
        let told = compare_all(&file, &scan(&[DISTRO, RUSTUP, default, old], &[]));
        assert_eq!(told[0], format!("notice rust: {OLDER}"));
        assert_eq!(
            compare_all(&least("1.95"), &scan(&[DISTRO, RUSTUP, RUSTC], &[])),
            [""; 0]
        );
        let why = not_known(&least("1.96"), &[RUSTUP, STABLE], &["rustc"]);
        assert_eq!(why, "which toolchain is rustup's default is not known");

        // Without rustup a number can still be compared, and a name cannot.
        let told = compare_all(&asks("1.100.1"), &scan(&[DISTRO], &[]));
        assert_eq!(told[0], "notice rust: nothing the scan found fits");
        assert_eq!(told[3], format!("  {NO_RUSTUP}"));
        assert_eq!(compare_all(&asks("1.95"), &scan(&[DISTRO], &[])), [""; 0]);
        let with_file = [&asks("stable")[..], &least("1.96")].concat();
        let told = compare_all(&with_file, &scan(&[DISTRO], &[]));
        assert_eq!(told[0], "notice rust: nothing the scan found fits");
        assert!(
            told.last()
                .is_some_and(|l| l.ends_with("only rustup knows which version that is"))
        );
        let told = compare_all(&asks("stable"), &scan(&[], &[]));
        assert_eq!(told[0], "notice rust: asked for, and the scan found none");
        // asdf and mise can have it.
        let own = [demand(".tool-versions", "rust", "1.99.0")];
        for s in [scan(&[RUSTUP, RUSTC, STABLE], &[]), scan(&[DISTRO], &[])] {
            let want = format!("not known: rust 1.99.0 (.tool-versions): {OWN_RUST}");
            assert_eq!(compare_all(&own, &s), [want]);
        }
    }

    /// `rust-version` is a minimum, and the toolchain file nearest to its folder says which compiler counts.
    #[test]
    fn the_least_rust_version_is_compared_with_the_toolchain_that_counts() {
        let least =
            |file: &str, version: &str| demand(&format!("rust-version in {file}"), "rust", version);
        let distro = "rustc 1.95.0 /usr/bin/rustc *";
        assert_eq!(
            compare_all(&[least("Cargo.toml", "1.96")], &scan(&[distro], &[])),
            [
                "notice rust: nothing the scan found fits",
                "  at least 1.96 (rust-version in Cargo.toml): nothing found fits",
                "  found: 1.95.0 at /usr/bin/rustc (first on PATH)",
            ]
        );
        for enough in ["1.95.0", "1.95", "1.80.1", "1"] {
            assert_eq!(
                compare_all(
                    &[least("Cargo.toml", enough)],
                    &scan(&["rustc 2.1.0 /usr/bin/rustc *"], &[])
                ),
                [""; 0],
                "not a Cargo requirement: the next major version is newer too"
            );
            assert_eq!(
                compare_all(&[least("Cargo.toml", enough)], &scan(&[distro], &[])),
                [""; 0]
            );
        }
        let all = [
            demand("rust-toolchain.toml", "rust", "1.100.1"),
            demand("fuzz/rust-toolchain", "rust", "1.90"),
            least("Cargo.toml", "1.100"),
            least("a/Cargo.toml", "1.100.1"),
            least("fuzz/x/Cargo.toml", "1.91"),
            least("fuzzy/Cargo.toml", "1.100"),
        ];
        let old = "toolchain 1.90.0 1.90-x86_64-unknown-linux-gnu";
        assert_eq!(
            compare_all(
                &all,
                &scan(
                    &[
                        RUSTUP,
                        "rustc 1.80.0 /home/u/.cargo/bin/rustc *",
                        PINNED,
                        old
                    ],
                    &[]
                )
            ),
            [
                "notice rust: a crate needs a newer Rust than the toolchain file gives",
                "  1.100.1 (rust-toolchain.toml): rustup has 1.100.1-x86_64-unknown-linux-gnu",
                "  1.90 (fuzz/rust-toolchain): rustup has 1.90-x86_64-unknown-linux-gnu",
                "  at least 1.100 (rust-version in Cargo.toml, fuzzy/Cargo.toml): rust-toolchain.toml names 1.100.1",
                "  at least 1.100.1 (rust-version in a/Cargo.toml): rust-toolchain.toml names 1.100.1",
                "  at least 1.91 (rust-version in fuzz/x/Cargo.toml): fuzz/rust-toolchain names 1.90, which is \
                 1.90.0 here: older",
                "  rustup has: 1.100.1-x86_64-unknown-linux-gnu, 1.90-x86_64-unknown-linux-gnu",
            ]
        );
        // Not installed: `1.100` is any 1.100.x, and `stable` any version.
        let rust = |channel: &str, version: &str| {
            let all = [
                demand("rust-toolchain.toml", "rust", channel),
                least("Cargo.toml", version),
            ];
            let told = compared(&all, &scan(&[RUSTUP, RUSTC], &[]));
            (told.findings[0].severity, told.not_known.len())
        };
        assert_eq!(rust("1.100", "1.100"), (Severity::Info, 0));
        assert_eq!(rust("1.100", "1.100.2"), (Severity::Info, 1));
        assert_eq!(rust("1.100", "1.101"), (Severity::Notice, 0));
        assert_eq!(rust("stable", "1.80"), (Severity::Info, 1));
        // `1` in .tool-versions is any 1.x.
        let one = [
            demand(".tool-versions", "rust", "1"),
            least("Cargo.toml", "1.85"),
        ];
        assert_eq!(compared(&one, &scan(&[RUSTUP, RUSTC], &[])).findings, []);
        // A file that was not read counts too.
        let unread = [
            demand("a/.tool-versions", "", "?"),
            least("a/Cargo.toml", "1.99"),
        ];
        let told = compare_all(&unread, &scan(&[RUSTUP, RUSTC], &[]));
        assert_eq!(told[0], "not known:  ? (a/.tool-versions): a link");
        assert!(
            told[1].ends_with("it depends on a/.tool-versions, and that is not known"),
            "{told:?}"
        );
    }

    /// A version that a package asks for is compared like one of the repository's own, by the toolchain file of its folder.
    #[test]
    fn what_a_package_asks_for_is_compared_like_what_the_repository_asks_for() {
        let own = [
            demand("rust-toolchain.toml", RUST, "1.80.0"),
            demand("new/rust-toolchain.toml", RUST, "1.90.0"),
        ];
        let s = scan(
            &[
                "rustup 1.29.3 /h/.cargo/bin/rustup *",
                "rustc 1.90.0 /h/.cargo/bin/rustc *",
                "toolchain 1.80.0 1.80.0-x86_64-unknown-linux-gnu",
                "toolchain 1.90.0 1.90.0-x86_64-unknown-linux-gnu",
                "node 22.23.4 /usr/bin/node *",
                "node 24.1.0 /h/.nvm/versions/node/v24.1.0/bin/node",
            ],
            &[],
        );
        let says =
            |place: &str, tool: &str, version: &str| says(&demand(place, tool, version), &own, &s);
        let named = |f: &str, v: &str| format!("{f}rust-toolchain.toml names {v}");
        assert_eq!(
            says("rust-version in new/a/Cargo.toml", RUST, "1.85"),
            Said::Fits(named("new/", "1.90.0"))
        );
        let Said::Not(why) = says("rust-version in a/Cargo.toml", RUST, "1.85") else {
            panic!("the file at the top counts there")
        };
        assert!(why.contains(&named("", "1.80.0")), "{why}");
        let node = |v: &str| says("engines in package.json", "node", v);
        assert_eq!(node(">=20"), Said::Fits("22.23.4 at /usr/bin/node".into()));
        assert!(matches!(node(">=24"), Said::InPart(why) if why.contains("24.1.0")));
        assert!(matches!(node(">=26"), Said::Not(_)));
        let mut older = s.clone();
        older.tool_search = None;
        let node = demand("engines in package.json", "node", ">=20");
        assert!(matches!(
            super::says(&node, &own, &older),
            Said::NotKnown(_)
        ));
    }

    #[test]
    fn only_what_is_pinned_can_differ_between_projects() {
        let all = [
            demand(".nvmrc", "node", "22"),
            demand("a/.nvmrc", "node", "20"),
            demand("engines in package.json", "node", ">=18"),
            demand("rust-version in Cargo.toml", "rust", "1.85"),
            demand("packageManager in package.json", "pnpm", "9.1.0"),
            demand("b/.nvmrc", "node", "?"),
        ];
        let pins = pins(&all);
        assert_eq!(pins.keys().copied().collect::<Vec<_>>(), ["node", "pnpm"]);
        assert_eq!(
            pins["node"].iter().copied().collect::<Vec<_>>(),
            ["20", "22"]
        );
    }
}
