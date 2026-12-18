//! steward's release tool: version bumps, release notes, the release plan and the archives.
//! `docs/RELEASING.md` describes how the release workflow uses it. The functions here decide;
//! `main.rs` reads the arguments and runs `gh`, `git`, `tar` and `codesign`.

use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};

pub type Result<T> = std::result::Result<T, String>;

const BUMP: &str = "Bump the version with `cargo run -p xtask -- version patch`.";

/// `x.y.z` with plain numbers: digits only, no leading zeros.
pub fn parse_version(text: &str) -> Option<[u64; 3]> {
    let mut parts = text.split('.');
    let mut version = [0; 3];
    for slot in &mut version {
        let part = parts.next()?;
        if part.is_empty()
            || !part.bytes().all(|b| b.is_ascii_digit())
            || (part.len() > 1 && part.starts_with('0'))
        {
            return None;
        }
        *slot = part.parse().ok()?;
    }
    parts.next().is_none().then_some(version)
}

/// Orders two versions; anything that is not x.y.z sorts below every version.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    parse_version(a).cmp(&parse_version(b))
}

/// The version `request` (`patch`, `minor`, `major` or x.y.z) names after `current`.
pub fn next_version(current: &str, request: &str) -> Result<String> {
    let [major, minor, patch] = parse_version(current)
        .ok_or_else(|| format!("The current version {current} is not x.y.z."))?;
    let next = match request {
        "major" => format!("{}.0.0", major + 1),
        "minor" => format!("{major}.{}.0", minor + 1),
        "patch" => format!("{major}.{minor}.{}", patch + 1),
        _ if parse_version(request).is_some() => request.to_string(),
        _ => return Err(format!("Use x.y.z, patch, minor or major, not {request}.")),
    };
    if compare_versions(&next, current) != Ordering::Greater {
        return Err(format!(
            "The new version {next} must be greater than {current}."
        ));
    }
    Ok(next)
}

/// The quoted value of `key = "value"`, a line of Cargo.toml or Cargo.lock.
fn quoted<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let rest = line
        .trim()
        .strip_prefix(key)?
        .trim_start()
        .strip_prefix('=')?;
    rest.trim().strip_prefix('"')?.strip_suffix('"')
}

/// Line index and value of `version` in `[workspace.package]`.
fn manifest_version(cargo_toml: &str) -> Result<(usize, String)> {
    let mut section = "";
    for (index, line) in cargo_toml.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            section = trimmed;
        } else if section == "[workspace.package]"
            && let Some(version) = quoted(line, "version")
        {
            return Ok((index, version.to_string()));
        }
    }
    Err("Cargo.toml has no version in [workspace.package].".to_string())
}

/// Name, version and the version's line index of each `[[package]]` in Cargo.lock without a
/// `source`: the workspace's own crates.
fn lock_members(cargo_lock: &str) -> Vec<(String, String, usize)> {
    #[derive(Default)]
    struct Block {
        name: String,
        version: Option<(String, usize)>,
        source: bool,
    }
    let mut members = Vec::new();
    let mut finish = |block: Option<Block>| {
        if let Some(Block {
            name,
            version: Some((version, index)),
            source: false,
        }) = block
        {
            members.push((name, version, index));
        }
    };
    let mut block: Option<Block> = None;
    for (index, line) in cargo_lock.lines().enumerate() {
        if line.trim().starts_with('[') {
            finish(block.take());
            block = (line.trim() == "[[package]]").then(Block::default);
        } else if let Some(block) = &mut block {
            if let Some(name) = quoted(line, "name") {
                block.name = name.to_string();
            } else if let Some(version) = quoted(line, "version") {
                block.version = Some((version.to_string(), index));
            } else if quoted(line, "source").is_some() {
                block.source = true;
            }
        }
    }
    finish(block);
    members
}

/// The workspace version; fails when Cargo.toml and the workspace crates in Cargo.lock differ.
pub fn current_version(cargo_toml: &str, cargo_lock: &str) -> Result<String> {
    let (_, version) = manifest_version(cargo_toml)?;
    let members = lock_members(cargo_lock);
    if members.is_empty() {
        return Err("Cargo.lock lists no workspace crate.".to_string());
    }
    let other: Vec<String> = members
        .iter()
        .filter(|(_, member, _)| *member != version)
        .map(|(name, member, _)| format!("{name} {member}"))
        .collect();
    if !other.is_empty() {
        return Err(format!(
            "Versions disagree: Cargo.toml has {version}, Cargo.lock has {}. Run `cargo check` to update Cargo.lock, or undo the partial bump.",
            other.join(", ")
        ));
    }
    Ok(version)
}

/// Replaces the quoted value on the given lines, keeping everything else byte for byte.
fn replace_on_lines(text: &str, lines: &[usize], old: &str, new: &str) -> String {
    text.split_inclusive('\n')
        .enumerate()
        .map(|(index, line)| {
            if lines.contains(&index) {
                line.replacen(&format!("\"{old}\""), &format!("\"{new}\""), 1)
            } else {
                line.to_string()
            }
        })
        .collect()
}

/// Cargo.toml and Cargo.lock with every workspace version set to `version`.
pub fn set_version(cargo_toml: &str, cargo_lock: &str, version: &str) -> Result<(String, String)> {
    let current = current_version(cargo_toml, cargo_lock)?;
    if parse_version(version).is_none() {
        return Err(format!("{version} is not x.y.z."));
    }
    let (line, _) = manifest_version(cargo_toml)?;
    let members: Vec<usize> = lock_members(cargo_lock)
        .into_iter()
        .map(|(_, _, index)| index)
        .collect();
    Ok((
        replace_on_lines(cargo_toml, &[line], &current, version),
        replace_on_lines(cargo_lock, &members, &current, version),
    ))
}

const UNRELEASED: &str = "## [Unreleased]";

/// CHANGELOG.md with `Unreleased` renamed to `[version] - day` under a new empty `Unreleased`.
pub fn release_changelog(text: &str, version: &str, day: &str) -> Result<String> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let start = lines
        .iter()
        .position(|line| line.trim_end() == UNRELEASED)
        .ok_or("CHANGELOG.md has no `## [Unreleased]` section.")?;
    if lines
        .iter()
        .any(|line| line.starts_with(&format!("## [{version}]")))
    {
        return Err(format!("CHANGELOG.md already has a section for {version}."));
    }
    let listed = lines[start + 1..]
        .iter()
        .take_while(|line| !line.starts_with("## "))
        .any(|line| line.starts_with("- "));
    if !listed {
        return Err("Nothing is listed under Unreleased in CHANGELOG.md.".to_string());
    }
    let end = if lines[start].ends_with("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut updated = String::with_capacity(text.len() + 32);
    for (index, line) in lines.iter().enumerate() {
        if index == start {
            updated.push_str(&format!(
                "{UNRELEASED}{end}{end}## [{version}] - {day}{end}"
            ));
        } else {
            updated.push_str(line);
        }
    }
    Ok(updated)
}

/// The UTC day of `seconds` since 1970, `2026-12-17`.
pub fn utc_day(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    // Civil date from days (Howard Hinnant), proleptic Gregorian calendar.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// Sets the version in Cargo.toml, Cargo.lock and CHANGELOG.md under `root`, and returns it.
/// Every file is prepared before any is written, so a failure changes nothing.
pub fn bump_version(root: &Path, request: &str, day: &str) -> Result<String> {
    let read = |name: &str| {
        fs::read_to_string(root.join(name)).map_err(|error| format!("Cannot read {name}: {error}"))
    };
    let (cargo_toml, cargo_lock, changelog) = (
        read("Cargo.toml")?,
        read("Cargo.lock")?,
        read("CHANGELOG.md")?,
    );
    let next = next_version(&current_version(&cargo_toml, &cargo_lock)?, request)?;
    let changelog = release_changelog(&changelog, &next, day)?;
    let (cargo_toml, cargo_lock) = set_version(&cargo_toml, &cargo_lock, &next)?;
    for (name, text) in [
        ("Cargo.toml", cargo_toml),
        ("Cargo.lock", cargo_lock),
        ("CHANGELOG.md", changelog),
    ] {
        fs::write(root.join(name), text)
            .map_err(|error| format!("Cannot write {name}: {error}"))?;
    }
    Ok(next)
}

/// The release notes of `version` from CHANGELOG.md: its section's text or, with `since`, every
/// section newer than `since` up to `version`, newest first, each under its heading.
pub fn release_notes(text: &str, version: &str, since: Option<&str>) -> Result<String> {
    // (version, heading, body) of each released section.
    let mut sections: Vec<(&str, &str, String)> = Vec::new();
    for line in text.lines() {
        if line.starts_with("## ") {
            let named = line
                .strip_prefix("## [")
                .and_then(|rest| rest.split_once(']'))
                .map(|(name, _)| name)
                .filter(|name| parse_version(name).is_some());
            if let Some(name) = named {
                sections.push((name, line, String::new()));
            } else {
                sections.push(("", line, String::new()));
            }
        } else if let Some((_, _, body)) = sections.last_mut() {
            body.push_str(line);
            body.push('\n');
        }
    }
    let body = |(_, _, body): &(&str, &str, String)| body.trim().to_string();
    let current = sections
        .iter()
        .find(|(name, _, _)| *name == version)
        .ok_or_else(|| format!("CHANGELOG.md has no section for {version}."))?;
    if body(current).is_empty() {
        return Err(format!("The {version} section of CHANGELOG.md is empty."));
    }
    let Some(since) = since else {
        return Ok(body(current));
    };
    if compare_versions(since, version) != Ordering::Less {
        return Err(format!("--since {since} must be older than {version}."));
    }
    let mut included: Vec<&(&str, &str, String)> = sections
        .iter()
        .filter(|(name, _, _)| {
            !name.is_empty()
                && compare_versions(name, since) == Ordering::Greater
                && compare_versions(name, version) != Ordering::Greater
        })
        .collect();
    included.sort_by(|a, b| compare_versions(b.0, a.0));
    Ok(included
        .iter()
        .map(|section| format!("{}\n\n{}", section.1, body(section)))
        .collect::<Vec<_>>()
        .join("\n\n"))
}

/// A GitHub release, as `gh api repos/{repo}/releases` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub prerelease: bool,
    pub draft: bool,
}

/// Releases from lines of `tag<TAB>prerelease<TAB>draft`.
pub fn parse_releases(tsv: &str) -> Vec<Release> {
    tsv.lines()
        .filter_map(|line| {
            let mut fields = line.trim_end_matches('\r').split('\t');
            let tag = fields.next().filter(|tag| !tag.is_empty())?;
            Some(Release {
                tag: tag.to_string(),
                prerelease: fields.next() == Some("true"),
                draft: fields.next() == Some("true"),
            })
        })
        .collect()
}

/// Tag `v{version}` on the remote, as `git ls-remote` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteTag {
    /// An annotated tag, with the commit it tags (its `^{}` line).
    Annotated(String),
    /// A tag without a `^{}` line, which the workflow never makes.
    Lightweight,
}

/// Tag `tag` from `git ls-remote` output; `None` when it does not exist.
pub fn remote_tag(ls_remote: &str, tag: &str) -> Option<RemoteTag> {
    let name = format!("refs/tags/{tag}");
    let find = |wanted: &str| {
        ls_remote.lines().find_map(|line| {
            let (commit, reference) = line.split_once('\t')?;
            (reference.trim() == wanted).then(|| commit.trim().to_string())
        })
    };
    match find(&format!("{name}^{{}}")) {
        Some(commit) => Some(RemoteTag::Annotated(commit)),
        None => find(&name).map(|_| RemoteTag::Lightweight),
    }
}

/// What the plan reads from GitHub and git.
pub struct Facts<'a> {
    pub branch: &'a str,
    pub version: &'a str,
    pub releases: &'a [Release],
    /// Tag `v{version}` on the remote, if it exists.
    pub remote_tag: Option<&'a RemoteTag>,
    pub head: &'a str,
}

/// What a push to a release branch does.
#[derive(Debug, PartialEq, Eq)]
pub enum Plan {
    /// Build and publish a new release. `channel` is `beta` (a pre-release) or `stable`;
    /// `since` is empty for a beta; `tagged` says the tag already exists at this commit.
    Publish {
        channel: &'static str,
        since: String,
        tagged: bool,
    },
    /// Make the published beta of this version the stable release, without building.
    Promote {
        since: String,
    },
    None(String),
}

fn newest(releases: &[Release], keep: impl Fn(&Release) -> bool) -> Option<&str> {
    releases
        .iter()
        .filter(|release| keep(release))
        .filter_map(|release| release.tag.strip_prefix('v'))
        .filter(|version| parse_version(version).is_some())
        .max_by(|a, b| compare_versions(a, b))
}

/// What a push to `branch` at `version` does. `beta` publishes a new version as a pre-release;
/// `main` publishes a new stable release or makes the beta of this very commit stable. Versions
/// only go up: a beta must be newer than every release, a stable release newer than every
/// stable one. `since` is the newest stable release older than `version`, or 0.0.0.
pub fn release_plan(facts: &Facts) -> Plan {
    let Facts {
        branch,
        version,
        releases,
        remote_tag,
        head,
    } = *facts;
    let tag = format!("v{version}");
    if branch != "main" && branch != "beta" {
        return Plan::None("Only main and beta publish releases.".to_string());
    }
    if parse_version(version).is_none() {
        return Plan::None(format!(
            "The version {version} is not plain x.y.z, the only kind steward publishes."
        ));
    }
    let existing = releases.iter().find(|release| release.tag == tag);
    // Only a token that can write sees drafts: the release job's second plan.
    if existing.is_some_and(|release| release.draft) {
        return Plan::None(format!(
            "{tag} is a draft on GitHub, as a release creation stopped during its uploads leaves behind: delete the draft on GitHub, then run the workflow again."
        ));
    }
    let tag_commit = match remote_tag {
        Some(RemoteTag::Lightweight) => {
            return Plan::None(format!(
                "{tag} is a lightweight tag; delete it on GitHub, the workflow creates an annotated one."
            ));
        }
        Some(RemoteTag::Annotated(commit)) => Some(commit.as_str()),
        None => None,
    };
    let tagged = tag_commit == Some(head);
    if existing.is_none() && tag_commit.is_some() && !tagged {
        return Plan::None(format!(
            "{tag} already tags another commit; delete it on GitHub or bump the version."
        ));
    }
    let stable = newest(releases, |release| !release.draft && !release.prerelease);
    // Main publishes or promotes only a version newer than `stable`, so `stable` is older.
    let since = stable.unwrap_or("0.0.0").to_string();
    let not_newer_than_stable = stable
        .filter(|stable| compare_versions(version, stable) != Ordering::Greater)
        .map(|stable| format!("{version} is not newer than the stable {stable}. {BUMP}"));
    if branch == "beta" {
        if existing.is_some() {
            return Plan::None(format!("{tag} is already published. {BUMP}"));
        }
        if let Some(newest) = newest(releases, |release| !release.draft)
            && compare_versions(version, newest) != Ordering::Greater
        {
            return Plan::None(format!("{version} is not newer than {newest}. {BUMP}"));
        }
        return Plan::Publish {
            channel: "beta",
            since: String::new(),
            tagged,
        };
    }
    match existing {
        Some(release) if release.prerelease => {
            if let Some(reason) = not_newer_than_stable {
                return Plan::None(reason);
            }
            if !tagged {
                return Plan::None(format!(
                    "The {version} beta was built from another commit. Push beta to main as it is, or bump the version."
                ));
            }
            Plan::Promote { since }
        }
        Some(_) => Plan::None(format!("{tag} is already released. {BUMP}")),
        None => match not_newer_than_stable {
            Some(reason) => Plan::None(reason),
            None => Plan::Publish {
                channel: "stable",
                since,
                tagged,
            },
        },
    }
}

/// The notes the release of `plan` will carry: a beta's own section, a stable release's every
/// section since `since`. `None` when nothing is released; an error when the notes would be
/// missing or empty, so the plan fails before anything is built or tagged.
pub fn plan_notes(changelog: &str, version: &str, plan: &Plan) -> Result<Option<String>> {
    let since = match plan {
        Plan::None(_) => return Ok(None),
        Plan::Publish {
            channel: "beta", ..
        } => None,
        Plan::Publish { since, .. } | Plan::Promote { since } => Some(since.as_str()),
    };
    release_notes(changelog, version, since).map(Some)
}

/// A platform steward publishes an archive for.
pub struct Target {
    pub triple: &'static str,
    /// (file in `target/{triple}/release/`, path in the archive)
    pub binaries: &'static [(&'static str, &'static str)],
    /// A `.zip` instead of a `.tar.gz`.
    pub zip: bool,
    /// The window goes in `steward.app`, which `package` signs ad hoc.
    pub app: bool,
}

pub const TARGETS: [Target; 4] = [
    Target {
        triple: "x86_64-pc-windows-msvc",
        binaries: &[
            ("steward.exe", "steward.exe"),
            ("steward-gui.exe", "steward-gui.exe"),
        ],
        zip: true,
        app: false,
    },
    Target {
        triple: "x86_64-unknown-linux-gnu",
        binaries: &[("steward", "steward"), ("steward-gui", "steward-gui")],
        zip: false,
        app: false,
    },
    // The window would need arm64 builds of GPUI's system libraries (ADR-023).
    Target {
        triple: "aarch64-unknown-linux-gnu",
        binaries: &[("steward", "steward")],
        zip: false,
        app: false,
    },
    Target {
        triple: "aarch64-apple-darwin",
        binaries: &[
            ("steward", "steward"),
            ("steward-gui", "steward.app/Contents/MacOS/steward-gui"),
        ],
        zip: false,
        app: true,
    },
];

/// The target this tool runs on, the only one whose binaries it can start.
pub const HOST: &str = if cfg!(all(
    target_os = "windows",
    target_env = "msvc",
    target_arch = "x86_64"
)) {
    "x86_64-pc-windows-msvc"
} else if cfg!(all(
    target_os = "linux",
    target_env = "gnu",
    target_arch = "x86_64"
)) {
    "x86_64-unknown-linux-gnu"
} else if cfg!(all(
    target_os = "linux",
    target_env = "gnu",
    target_arch = "aarch64"
)) {
    "aarch64-unknown-linux-gnu"
} else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    "aarch64-apple-darwin"
} else {
    ""
};

pub fn target(triple: &str) -> Result<&'static Target> {
    TARGETS
        .iter()
        .find(|target| target.triple == triple)
        .ok_or_else(|| {
            let known: Vec<&str> = TARGETS.iter().map(|target| target.triple).collect();
            format!("Unknown target {triple}; use one of {}.", known.join(", "))
        })
}

/// `steward-{version}-{triple}`, the archive's top folder.
pub fn package_name(version: &str, target: &Target) -> String {
    format!("steward-{version}-{}", target.triple)
}

pub fn archive_name(version: &str, target: &Target) -> String {
    let extension = if target.zip { "zip" } else { "tar.gz" };
    format!("{}.{extension}", package_name(version, target))
}

/// Every archive a release of `version` publishes, besides SHA256SUMS.
pub fn asset_names(version: &str) -> Vec<String> {
    TARGETS
        .iter()
        .map(|target| archive_name(version, target))
        .collect()
}

/// Fails unless `names` are exactly the archives of `version`.
pub fn check_assets(names: &[String], version: &str) -> Result<()> {
    let expected = asset_names(version);
    let missing: Vec<&String> = expected
        .iter()
        .filter(|name| !names.contains(name))
        .collect();
    let extra: Vec<&String> = names
        .iter()
        .filter(|name| !expected.contains(name))
        .collect();
    if missing.is_empty() && extra.is_empty() {
        return Ok(());
    }
    Err(format!(
        "Release assets for {version}: missing {missing:?}, unexpected {extra:?}."
    ))
}

/// `Info.plist` of the minimal `steward.app` that holds the window on macOS.
pub fn info_plist(version: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleExecutable</key>
	<string>steward-gui</string>
	<key>CFBundleIdentifier</key>
	<string>steward.gui</string>
	<key>CFBundleName</key>
	<string>steward</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>{version}</string>
	<key>CFBundleVersion</key>
	<string>{version}</string>
	<key>LSMinimumSystemVersion</key>
	<string>11.0</string>
	<key>NSHighResolutionCapable</key>
	<true/>
</dict>
</plist>
"#
    )
}

/// The files `stage` puts in the archive, sorted, with `/` separators.
pub fn archive_files(version: &str, target: &Target) -> Vec<String> {
    let top = package_name(version, target);
    let mut files: Vec<String> = target
        .binaries
        .iter()
        .map(|(_, path)| *path)
        .chain(["README.md", "CHANGELOG.md"])
        .chain(target.app.then_some("steward.app/Contents/Info.plist"))
        .map(|path| format!("{top}/{path}"))
        .collect();
    files.sort();
    files
}

/// Every file under `dir`, relative to it, sorted, with `/` separators.
pub fn list_files(dir: &Path) -> Result<Vec<String>> {
    fn walk(dir: &Path, prefix: &str, files: &mut Vec<String>) -> Result<()> {
        let entries =
            fs::read_dir(dir).map_err(|error| format!("Cannot list {}: {error}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|error| format!("Cannot list {}: {error}", dir.display()))?;
            let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
            if entry.path().is_dir() {
                walk(&entry.path(), &format!("{name}/"), files)?;
            } else {
                files.push(name);
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    walk(dir, "", &mut files)?;
    files.sort();
    Ok(files)
}

/// Copies the release binaries of `target` from `root/target/{triple}/release`, README.md and
/// CHANGELOG.md into a fresh `out/steward-{version}-{triple}/`, with `steward.app` on macOS.
pub fn stage(root: &Path, out: &Path, target: &Target, version: &str) -> Result<PathBuf> {
    let dir = out.join(package_name(version, target));
    let fail = |what: &Path, error: std::io::Error| format!("{}: {error}", what.display());
    if dir.exists() {
        fs::remove_dir_all(&dir).map_err(|error| fail(&dir, error))?;
    }
    let release = root.join("target").join(target.triple).join("release");
    let copies = target
        .binaries
        .iter()
        .map(|(from, to)| (release.join(from), dir.join(to)))
        .chain(
            ["README.md", "CHANGELOG.md"]
                .into_iter()
                .map(|name| (root.join(name), dir.join(name))),
        );
    for (from, to) in copies {
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(|error| fail(parent, error))?;
        }
        fs::copy(&from, &to).map_err(|error| fail(&from, error))?;
    }
    if target.app {
        let plist = dir.join("steward.app/Contents/Info.plist");
        fs::write(&plist, info_plist(version)).map_err(|error| fail(&plist, error))?;
    }
    Ok(dir)
}
