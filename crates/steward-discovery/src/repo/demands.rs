//! The versions of tools a repository's files ask for (ADR-033). Of a file only a version, a range or a
//! name on the lists here is kept: anything else in it can be a path, a hash or a secret.

use serde_json::{Map, Value as Json};
use steward_core::range::Range;
use steward_core::repo::{Demand, DemandKind};
use toml::{Table, Value};

use super::cargo::from_toml;
use super::{dir_of, file_name, join, requirement, text};
use crate::tools;

pub const RUST: &str = "rust";
const NOT_A_VERSION: &str = "not a version, a range or a name steward knows";

/// The files that hold nothing but versions of tools.
pub const FILES: [&str; 5] = [
    "rust-toolchain.toml",
    OLD_TOOLCHAIN,
    ".nvmrc",
    ".node-version",
    ".tool-versions",
];
const OLD_TOOLCHAIN: &str = "rust-toolchain";
/// In all files of one repository, far above real projects.
const MAX_DEMANDS: usize = 2_000;

/// Names of versions that change with every release, as nvm, fnm, asdf and mise have them.
const NAMES: [&str; 9] = [
    "node", "stable", "unstable", "latest", "current", "default", "system", "lts", "lts/*",
];
/// Node's release lines with long-term support, for `lts/jod`.
const LTS: [&str; 12] = [
    "argon", "boron", "carbon", "dubnium", "erbium", "fermium", "gallium", "hydrogen", "iron",
    "jod", "krypton", "lithium",
];

type Asked = Result<String, String>;

fn demand(file: &str, kind: DemandKind, tool: &str, asked: Asked) -> Demand {
    let (version, why) = match asked {
        Ok(v) => (Some(v), None),
        Err(why) => (None, Some(why)),
    };
    Demand {
        file: file.into(),
        kind,
        tool: tool.into(),
        version,
        why,
    }
}

/// One of [`FILES`] that was not read, and why.
pub fn unread(file: &str, why: &str) -> Demand {
    let (kind, tool) = match file_name(file) {
        ".nvmrc" | ".node-version" => (DemandKind::VersionFile, "node"),
        "rust-toolchain.toml" | OLD_TOOLCHAIN => (DemandKind::Toolchain, RUST),
        _ => (DemandKind::VersionFile, ""),
    };
    demand(file, kind, tool, Err(why.into()))
}

/// Files of [`FILES`] at paths steward does not accept: how many there are, and no name, since a name that was
/// cleaned can be the one of another file.
pub fn at_odd_paths(count: usize) -> Demand {
    let why =
        format!("files that name versions of tools are at paths steward does not accept: {count}");
    demand(".", DemandKind::VersionFile, "tools", Err(why))
}

/// What the files of [`FILES`] among `files` ask for.
pub fn version_files(files: &[(String, Vec<u8>)]) -> Vec<Demand> {
    let mut out = Vec::new();
    for (path, bytes) in files {
        let name = file_name(path);
        if !FILES.contains(&name) {
            continue;
        }
        let one = |kind, tool, read: fn(&str) -> Asked| {
            vec![demand(path, kind, tool, text(bytes).and_then(read))]
        };
        out.extend(match name {
            OLD_TOOLCHAIN => one(DemandKind::Toolchain, RUST, |t| match t.lines().count() {
                0 | 1 => channel(t.trim()),
                _ => toolchain(t),
            }),
            "rust-toolchain.toml" => one(DemandKind::Toolchain, RUST, toolchain),
            ".tool-versions" => match text(bytes) {
                Ok(t) => tool_versions(path, t),
                Err(why) => vec![unread(path, &why)],
            },
            _ => one(DemandKind::VersionFile, "node", node_version),
        });
    }
    out
}

/// Sorts what was found and leaves out what does not count: where a folder has both, rustup reads the
/// old `rust-toolchain` and not `rust-toolchain.toml`. All or none, as in [`super::select`].
pub fn settle(demands: &mut Vec<Demand>) {
    let old = |d: &Demand| file_name(&d.file) == OLD_TOOLCHAIN;
    let with_old: Vec<String> = demands
        .iter()
        .filter(|d| old(d))
        .map(|d| d.dir().into())
        .collect();
    demands.retain(|d| {
        d.kind != DemandKind::Toolchain || old(d) || !with_old.iter().any(|o| o == d.dir())
    });
    demands.sort();
    demands.dedup();
    if demands.len() > MAX_DEMANDS {
        let why = format!("more than {MAX_DEMANDS} versions of tools are asked for");
        *demands = vec![unread(".", &why)];
    }
}

/// <https://rust-lang.github.io/rustup/overrides.html#the-toolchain-file>
fn toolchain(text: &str) -> Asked {
    let file: Table = from_toml(text)?;
    let toolchain = file.get("toolchain").and_then(Value::as_table);
    let field = |name: &str| toolchain.and_then(|t| t.get(name));
    match field("channel").and_then(Value::as_str) {
        Some(c) => channel(c),
        None if field("path").is_some() => Err("a toolchain in a folder of its own".into()),
        None => Err("no channel".into()),
    }
}

/// `1.100.1`, `stable`, `nightly-2026-12-01`: rustup's name of a toolchain, without a platform.
fn channel(text: &str) -> Asked {
    let (name, date) = match text.split_once('-') {
        Some((name, date)) => (name, Some(date)),
        None => (text, None),
    };
    let known = matches!(name, "stable" | "beta" | "nightly") || numbers(name, 2);
    let widths = |d: &str| d.split('-').map(str::len).eq([4, 2, 2]);
    let dated = |d: &str| widths(d) && d.bytes().all(|b| b.is_ascii_digit() || b == b'-');
    if known && date.is_none_or(dated) {
        Ok(text.into())
    } else {
        Err("a toolchain's name with a platform, or one steward does not know".into())
    }
}

/// `least` to three numbers with dots between them.
fn numbers(text: &str, least: usize) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    (least..=3).contains(&parts.len())
        && parts
            .iter()
            .all(|p| (1..=6).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
}

/// The one line of `.nvmrc` or `.node-version`. As nvm does, without comments and `key=value` lines.
fn node_version(text: &str) -> Asked {
    let lines = text
        .lines()
        .map(|l| l.split('#').next().unwrap_or(l).trim());
    let mut lines = lines.filter(|l| !l.is_empty() && !l.contains('='));
    match (lines.next(), lines.next()) {
        (Some(line), None) => named(line).map_or_else(|| version(line), Ok),
        (None, _) => Err("no version in it".into()),
        _ => Err("more than one line".into()),
    }
}

/// One of the names whose version changes.
fn named(text: &str) -> Option<String> {
    let name = text.to_ascii_lowercase();
    let line = name.strip_prefix("lts/").is_some_and(|l| LTS.contains(&l));
    (line || NAMES.contains(&name.as_str())).then_some(name)
}

/// A version or the start of one, `22`, without the `v` it can have.
fn version(text: &str) -> Asked {
    let number = text.strip_prefix(['v', 'V']).unwrap_or(text);
    let one = number.starts_with(|c: char| c.is_ascii_digit()) && !number.contains([' ', '|']);
    if one {
        range(number)
    } else {
        Err(NOT_A_VERSION.into())
    }
}

/// A version range of npm, made of nothing but what versions are made of.
fn range(text: &str) -> Asked {
    requirement(text)
        .filter(|r| r.split(|c| " |<>=~^.-".contains(c)).all(part_of_a_version))
        .filter(|r| Range::npm(r).is_some())
        .ok_or_else(|| NOT_A_VERSION.into())
}

/// A number, `x`, or the name of a pre-release such as `rc1`: SemVer allows any text there, and a hash or
/// a platform is not a version.
fn part_of_a_version(part: &str) -> bool {
    const PRE_RELEASES: [&str; 9] = [
        "alpha", "beta", "rc", "pre", "preview", "dev", "canary", "nightly", "next",
    ];
    let name = part.trim_end_matches(|c: char| c.is_ascii_digit());
    // 8 for a date.
    part.len() - name.len() <= 8
        && (matches!(name, "" | "x" | "X" | "*" | "v") || PRE_RELEASES.contains(&name))
}

/// The lines of `.tool-versions` for tools a scan looks for: a name, then versions of which the first that
/// is there is used. <https://asdf-vm.com/manage/configuration.html#tool-versions>
fn tool_versions(path: &str, text: &str) -> Vec<Demand> {
    let mut out: Vec<Demand> = Vec::new();
    for line in text.lines() {
        let mut words = line.split('#').next().unwrap_or(line).split_whitespace();
        let Some(tool) = words.next().and_then(plugin) else {
            continue;
        };
        if out.iter().any(|d| d.tool == tool) {
            continue;
        }
        let words: Vec<&str> = words.collect();
        let asked = match words[..] {
            [] => Err("no version in it".into()),
            [one] if tool == RUST && channel(one).is_ok() => Ok(one.into()),
            [one] if named(one).is_some() => Ok(named(one).unwrap_or_default()),
            _ => {
                let all: Result<Vec<String>, String> = words.iter().map(|w| version(w)).collect();
                // Within the limit that one version has.
                all.and_then(|all| range(&all.join(" || ")))
            }
        };
        out.push(demand(path, DemandKind::VersionFile, tool, asked));
    }
    out
}

/// What a scan calls the tool that asdf or mise names.
fn plugin(name: &str) -> Option<&'static str> {
    match name {
        "rust" => Some(RUST),
        "nodejs" => Some("node"),
        "golang" => Some("go"),
        "dotnet-core" => Some("dotnet"),
        "github-cli" => Some("gh"),
        _ => tool(name),
    }
}

/// The tool of this name, when a scan looks for it.
fn tool(name: &str) -> Option<&'static str> {
    tools::spec_for_name(name).map(|t| t.id)
}

/// `engines` and `packageManager` of the `package.json` at `path`.
pub fn package_json(path: &str, manifest: &Map<String, Json>) -> Vec<Demand> {
    let mut out = Vec::new();
    let engines = manifest.get("engines").and_then(Json::as_object);
    for (name, asked) in engines.into_iter().flatten() {
        if let Some(tool) = tool(name) {
            let asked = range(asked.as_str().unwrap_or_default().trim());
            out.push(demand(path, DemandKind::Engines, tool, asked));
        }
    }
    let manager = manifest.get("packageManager").and_then(Json::as_str);
    if let Some((name, asked)) = manager.and_then(|m| m.split_once('@'))
        && let Some(tool) = tool(name)
    {
        // The hash of the download follows a `+`.
        let asked = version(asked.split('+').next().unwrap_or(asked));
        out.push(demand(path, DemandKind::PackageManager, tool, asked));
    }
    out
}

/// `rust-version` of the `Cargo.toml` at `path`. Inherited, it is the one of its workspace among `manifests`
/// and stands there.
pub fn cargo_toml(path: &str, manifest: &Table, manifests: &[(&str, Table)]) -> Option<Demand> {
    let package = manifest.get("package")?;
    let asked = package.get("rust-version")?;
    let workspace = match package.get("workspace").and_then(Value::as_str) {
        Some(elsewhere) => join(dir_of(path), elsewhere).and_then(|dir| {
            let found = manifests.iter().find(|(m, _)| dir_of(m) == dir);
            found.map(|(m, t)| (*m, t))
        }),
        None => workspace_of(path, manifests),
    };
    let (file, asked) = match asked {
        Value::Table(_) => {
            let shared = workspace.and_then(|(file, w)| {
                let package = w.get("workspace")?.get("package")?;
                Some((file, package.get("rust-version")?))
            });
            match shared {
                Some(s) => s,
                None => {
                    let why = "from a workspace steward did not read";
                    return Some(demand(path, DemandKind::Minimum, RUST, Err(why.into())));
                }
            }
        }
        own => (path, own),
    };
    let asked = asked.as_str().filter(|v| numbers(v, 1));
    let asked = asked.map(String::from).ok_or_else(|| NOT_A_VERSION.into());
    Some(demand(file, DemandKind::Minimum, RUST, asked))
}

/// The nearest manifest with a `[workspace]` at or above the folder of `path`, as Cargo finds it.
pub fn workspace_of<'a>(
    path: &str,
    manifests: &'a [(&str, Table)],
) -> Option<(&'a str, &'a Table)> {
    let dir = dir_of(path);
    let above = manifests
        .iter()
        .filter(|(m, t)| super::cargo::inside(dir_of(m), dir) && t.contains_key("workspace"));
    above.max_by_key(|(m, _)| m.len()).map(|(m, t)| (*m, t))
}
