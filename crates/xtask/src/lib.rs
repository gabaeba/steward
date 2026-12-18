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

/// The UTC time of `seconds` since 1970 in RFC 3339 to the second, `2026-12-17T09:05:00Z`.
pub fn utc_time(seconds: i64) -> String {
    let second = seconds.rem_euclid(86_400);
    format!(
        "{}T{:02}:{:02}:{:02}Z",
        utc_day(seconds),
        second / 3600,
        second / 60 % 60,
        second % 60
    )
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

/// The release notes of `version`: its CHANGELOG.md section as plain text, the way
/// agent-studio renders them. A summary paragraph if the section has one, then each group as
/// its title line (`Added`, no `###`) followed by its items as `- item`, each on one line;
/// a blank line between them, and no version heading.
pub fn release_notes(text: &str, version: &str) -> Result<String> {
    let heading = format!("## [{version}]");
    let mut lines = text.lines();
    if !lines.any(|line| line.starts_with(&heading)) {
        return Err(format!("CHANGELOG.md has no section for {version}."));
    }
    let mut summary: Vec<&str> = Vec::new();
    // (title, items) of each group.
    let mut groups: Vec<(&str, Vec<String>)> = Vec::new();
    for line in lines.take_while(|line| !line.starts_with("## ")) {
        if let Some(title) = line.strip_prefix("### ") {
            groups.push((title.trim(), Vec::new()));
        } else if line.trim().is_empty() {
            continue;
        } else if let Some((_, items)) = groups.last_mut() {
            if let Some(item) = line.strip_prefix("- ") {
                items.push(item.trim().to_string());
            } else if let Some(item) = items.last_mut().filter(|_| line.starts_with(' ')) {
                // A wrapped item continues on an indented line.
                item.push(' ');
                item.push_str(line.trim());
            } else {
                return Err(format!(
                    "CHANGELOG.md, {version}: write changes as `- ` items, not {line:?}."
                ));
            }
        } else {
            summary.push(line.trim());
        }
    }
    let mut parts: Vec<String> = Vec::new();
    if !summary.is_empty() {
        parts.push(summary.join(" "));
    }
    for (title, items) in groups.iter().filter(|(_, items)| !items.is_empty()) {
        let items: Vec<String> = items.iter().map(|item| format!("- {item}")).collect();
        parts.push(format!("{title}\n{}", items.join("\n")));
    }
    if groups.iter().all(|(_, items)| items.is_empty()) {
        return Err(format!(
            "The {version} section of CHANGELOG.md lists no changes."
        ));
    }
    Ok(parts.join("\n\n"))
}

/// A GitHub release, as `gh api repos/{repo}/releases` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub draft: bool,
}

/// Releases from lines of `tag<TAB>draft`.
pub fn parse_releases(tsv: &str) -> Vec<Release> {
    tsv.lines()
        .filter_map(|line| {
            let mut fields = line.trim_end_matches('\r').split('\t');
            let tag = fields.next().filter(|tag| !tag.is_empty())?;
            Some(Release {
                tag: tag.to_string(),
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

/// What a push to `main` does.
#[derive(Debug, PartialEq, Eq)]
pub enum Plan {
    /// Build and publish the version as the latest release; `tagged` says its tag already
    /// exists at this commit.
    Publish {
        tagged: bool,
    },
    None(String),
}

/// What a push to `branch` at `version` does: `main` publishes a version newer than every
/// release; everything else publishes nothing.
pub fn release_plan(facts: &Facts) -> Plan {
    let Facts {
        branch,
        version,
        releases,
        remote_tag,
        head,
    } = *facts;
    let tag = format!("v{version}");
    if branch != "main" {
        return Plan::None("Only main publishes releases.".to_string());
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
    if existing.is_some() {
        return Plan::None(format!("{tag} is already released. {BUMP}"));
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
    // A tag without a release at this commit: a run stopped between tagging and releasing.
    let tagged = tag_commit == Some(head);
    if tag_commit.is_some() && !tagged {
        return Plan::None(format!(
            "{tag} already tags another commit; delete it on GitHub or bump the version."
        ));
    }
    let newest = releases
        .iter()
        .filter(|release| !release.draft)
        .filter_map(|release| release.tag.strip_prefix('v'))
        .filter(|version| parse_version(version).is_some())
        .max_by(|a, b| compare_versions(a, b));
    if let Some(newest) = newest
        && compare_versions(version, newest) != Ordering::Greater
    {
        return Plan::None(format!("{version} is not newer than {newest}. {BUMP}"));
    }
    Plan::Publish { tagged }
}

/// The notes the release of `plan` will carry, `None` when nothing is released; an error when
/// they would be missing or empty, so the plan fails before anything is built or tagged.
pub fn plan_notes(changelog: &str, version: &str, plan: &Plan) -> Result<Option<String>> {
    match plan {
        Plan::None(_) => Ok(None),
        Plan::Publish { .. } => release_notes(changelog, version).map(Some),
    }
}

/// Width and height of a PNG, from its IHDR chunk.
pub fn png_size(png: &[u8]) -> Result<(u32, u32)> {
    let field = |at: usize| png.get(at..at + 4).and_then(|b| b.try_into().ok());
    match (png.get(..8), png.get(12..16), field(16), field(20)) {
        (Some(b"\x89PNG\r\n\x1a\n"), Some(b"IHDR"), Some(w), Some(h)) => {
            Ok((u32::from_be_bytes(w), u32::from_be_bytes(h)))
        }
        _ => Err("Not a PNG file.".to_string()),
    }
}

/// A Windows `.ico` holding each square PNG of at most 256 pixels as it is, smallest first;
/// Windows reads PNG entries since Vista.
pub fn ico(pngs: &[Vec<u8>]) -> Result<Vec<u8>> {
    let mut images = Vec::new();
    for png in pngs {
        let (w, h) = png_size(png)?;
        if w != h || w > 256 {
            return Err(format!(
                "An icon image must be square and at most 256 pixels, not {w}x{h}."
            ));
        }
        images.push((w, png));
    }
    images.sort_by_key(|(size, _)| *size);
    let count = u16::try_from(images.len()).map_err(|_| "Too many icon images.")?;
    let mut out = [0u16, 1, count]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect::<Vec<u8>>();
    let mut offset = 6 + 16 * images.len();
    for (size, png) in &images {
        // 0 stands for 256 in the one-byte width and height.
        let side = u8::try_from(*size).unwrap_or(0);
        out.extend([side, side, 0, 0]);
        out.extend(1u16.to_le_bytes());
        out.extend(32u16.to_le_bytes());
        for value in [png.len(), offset] {
            out.extend(
                u32::try_from(value)
                    .map_err(|_| "Icon too large.")?
                    .to_le_bytes(),
            );
        }
        offset += png.len();
    }
    for (_, png) in images {
        out.extend(png);
    }
    Ok(out)
}

/// Apple's `.icns` types that hold a PNG of each side: the plain size and the double-density
/// size it also serves.
const ICNS_TYPES: [(u32, &[&[u8; 4]]); 7] = [
    (16, &[b"icp4"]),
    (32, &[b"icp5", b"ic11"]),
    (64, &[b"icp6", b"ic12"]),
    (128, &[b"ic07"]),
    (256, &[b"ic08", b"ic13"]),
    (512, &[b"ic09", b"ic14"]),
    (1024, &[b"ic10"]),
];

/// A macOS `.icns` holding the square PNGs of 16 to 1024 pixels under Apple's types for them.
pub fn icns(pngs: &[Vec<u8>]) -> Result<Vec<u8>> {
    let mut entries = Vec::new();
    for png in pngs {
        let (w, h) = png_size(png)?;
        let types = ICNS_TYPES
            .iter()
            .find(|(side, _)| *side == w && w == h)
            .ok_or_else(|| format!("No .icns type holds a {w}x{h} image."))?
            .1;
        for kind in types {
            entries.push((**kind, png));
        }
    }
    entries.sort_by_key(|(kind, _)| *kind);
    let mut body = Vec::new();
    for (kind, png) in entries {
        body.extend(kind);
        let length = u32::try_from(png.len() + 8).map_err(|_| "Icon too large.")?;
        body.extend(length.to_be_bytes());
        body.extend(png);
    }
    let total = u32::try_from(body.len() + 8).map_err(|_| "Icon too large.")?;
    let mut out = b"icns".to_vec();
    out.extend(total.to_be_bytes());
    out.extend(body);
    Ok(out)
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
    /// The installers cargo-packager makes for the target, holding the window and the CLI.
    pub installers: &'static [Installer],
}

/// An installer cargo-packager makes.
#[derive(Debug, PartialEq, Eq)]
pub struct Installer {
    /// cargo-packager's name for the format.
    pub format: &'static str,
    /// The word its `install-kind` marker holds, which tells steward's updater how this copy
    /// was installed.
    pub kind: &'static str,
    /// How cargo-packager's output name ends; for `app` it is a folder, which `installers`
    /// archives.
    pub output: &'static str,
    /// The asset name, with `{version}` for the version.
    pub asset: &'static str,
    /// Paths, relative to where the installer unpacks, that must exist: each found as the last
    /// whole components of an unpacked file's path (`find_file`). The first is the CLI, the last
    /// the `install-kind` marker.
    pub required: &'static [&'static str],
}

/// The file that tells steward's updater how a copy was installed (`steward_app::update`). It
/// holds the kind's word and a newline.
pub const MARKER: &str = "install-kind";

const WINDOWS_INSTALLED: &[&str] = &["steward.exe", "steward-gui.exe", "install-kind"];
const MAC_APP: &[&str] = &[
    "steward.app/Contents/MacOS/steward",
    "steward.app/Contents/MacOS/steward-gui",
    "steward.app/Contents/Info.plist",
    "steward.app/Contents/Resources/steward.icns",
    "steward.app/Contents/_CodeSignature/CodeResources",
    "steward.app/Contents/Resources/install-kind",
];

pub const TARGETS: [Target; 4] = [
    Target {
        triple: "x86_64-pc-windows-msvc",
        binaries: &[
            ("steward.exe", "steward.exe"),
            ("steward-gui.exe", "steward-gui.exe"),
        ],
        zip: true,
        app: false,
        installers: &[
            Installer {
                format: "nsis",
                kind: "nsis",
                output: "-setup.exe",
                asset: "steward_{version}_x64-setup.exe",
                required: WINDOWS_INSTALLED,
            },
            Installer {
                format: "wix",
                kind: "msi",
                output: ".msi",
                asset: "steward_{version}_x64_en-US.msi",
                required: WINDOWS_INSTALLED,
            },
        ],
    },
    Target {
        triple: "x86_64-unknown-linux-gnu",
        binaries: &[("steward", "steward"), ("steward-gui", "steward-gui")],
        zip: false,
        app: false,
        installers: &[
            Installer {
                format: "deb",
                kind: "deb",
                output: ".deb",
                asset: "steward_{version}_amd64.deb",
                required: &[
                    "usr/bin/steward",
                    "usr/bin/steward-gui",
                    "usr/share/applications/steward-gui.desktop",
                    "usr/share/icons/hicolor/256x256/apps/steward-gui.png",
                    "usr/lib/steward-gui/install-kind",
                ],
            },
            Installer {
                format: "appimage",
                kind: "appimage",
                output: ".AppImage",
                asset: "steward_{version}_amd64.AppImage",
                required: &[
                    "squashfs-root/usr/bin/steward",
                    "squashfs-root/usr/bin/steward-gui",
                    "squashfs-root/steward-gui.desktop",
                    "squashfs-root/AppRun",
                    "squashfs-root/usr/lib/steward-gui/install-kind",
                ],
            },
        ],
    },
    // The window would need arm64 builds of GPUI's system libraries (ADR-023).
    Target {
        triple: "aarch64-unknown-linux-gnu",
        binaries: &[("steward", "steward")],
        zip: false,
        app: false,
        installers: &[],
    },
    Target {
        triple: "aarch64-apple-darwin",
        binaries: &[
            ("steward", "steward"),
            ("steward-gui", "steward.app/Contents/MacOS/steward-gui"),
        ],
        zip: false,
        app: true,
        installers: &[
            Installer {
                format: "dmg",
                kind: "app",
                output: ".dmg",
                asset: "steward_{version}_aarch64.dmg",
                required: MAC_APP,
            },
            Installer {
                format: "app",
                kind: "app",
                output: ".app",
                asset: "steward_{version}_aarch64.app.tar.gz",
                required: MAC_APP,
            },
        ],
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

/// Every asset a release of `version` publishes: the CLI archives and the installers.
pub fn asset_names(version: &str) -> Vec<String> {
    TARGETS
        .iter()
        .flat_map(|target| {
            std::iter::once(archive_name(version, target)).chain(
                target
                    .installers
                    .iter()
                    .map(|installer| installer_name(version, installer)),
            )
        })
        .collect()
}

/// The release's feed for steward's updater: the version, its notes and every asset's signature.
pub const FEED: &str = "latest.json";

/// Every file a release of `version` publishes: its assets, a minisign signature
/// `<asset>.minisig` for each, and the feed.
pub fn release_files(version: &str) -> Vec<String> {
    let assets = asset_names(version);
    let signatures: Vec<String> = assets
        .iter()
        .map(|asset| format!("{asset}.minisig"))
        .collect();
    assets
        .into_iter()
        .chain(signatures)
        .chain([FEED.to_string()])
        .collect()
}

/// minisign's arguments that sign `dir/asset` with the secret key `key` into
/// `dir/asset.minisig`, with the trusted comment `file:<asset>` that steward's updater requires.
/// minisign reads the key's password from its standard input.
pub fn sign_args(dir: &Path, key: &Path, asset: &str) -> Vec<String> {
    let file = dir.join(asset).to_string_lossy().into_owned();
    vec![
        "-S".to_string(),
        "-s".to_string(),
        key.to_string_lossy().into_owned(),
        "-m".to_string(),
        file.clone(),
        "-t".to_string(),
        format!("file:{asset}"),
        "-x".to_string(),
        format!("{file}.minisig"),
    ]
}

/// `latest.json`: the version, when it was published (`utc_time`), its release notes and each
/// asset's signature file as text, in the order given.
pub fn feed_json(
    version: &str,
    pub_date: &str,
    notes: &str,
    signatures: &[(String, String)],
) -> String {
    let entries: Vec<String> = signatures
        .iter()
        .map(|(asset, text)| format!("    {}: {}", json(asset), json(text)))
        .collect();
    format!(
        "{{\n  \"version\": {},\n  \"pub_date\": {},\n  \"notes\": {},\n  \"signatures\": {{\n{}\n  }}\n}}\n",
        json(version),
        json(pub_date),
        json(notes),
        entries.join(",\n")
    )
}

/// Fails unless `text`, a marker's content, is `kind` and a newline, as `stage` and
/// `installers` write it.
pub fn check_marker(text: &str, kind: &str) -> Result<()> {
    if text != format!("{kind}\n") {
        return Err(format!("The {MARKER} marker holds {text:?}, not {kind:?}."));
    }
    Ok(())
}

/// The marker among `files` (an unpacked installer) that its CLI finds: the last required path,
/// unpacked under the same folder as the first, the CLI.
pub fn marker_file<'a>(installer: &Installer, files: &'a [String]) -> Option<&'a String> {
    let (cli, marker) = (installer.required.first()?, installer.required.last()?);
    let root = find_file(files, cli)?.strip_suffix(cli)?;
    files
        .iter()
        .find(|file| file.strip_suffix(marker) == Some(root))
}

/// The asset name of an installer of `version`.
pub fn installer_name(version: &str, installer: &Installer) -> String {
    installer.asset.replace("{version}", version)
}

/// The first of `files` that is `path` or ends with `/` and `path`: whole path components, so
/// `notsteward.app/...` is not `steward.app/...`.
pub fn find_file<'a>(files: &'a [String], path: &str) -> Option<&'a String> {
    files.iter().find(|file| {
        file.strip_suffix(path)
            .is_some_and(|rest| rest.is_empty() || rest.ends_with('/'))
    })
}

/// The required paths of `installer` that no file of `files` ends with (`find_file`).
pub fn missing_files<'a>(installer: &'a Installer, files: &[String]) -> Vec<&'a str> {
    installer
        .required
        .iter()
        .filter(|path| find_file(files, path).is_none())
        .copied()
        .collect()
}

/// The lines of cargo-packager's verbose log (`-v`, which also relays its tools' output) that
/// report a download: its own (`Downloading https://...`) and appimagetool's runtime
/// (`Downloading runtime file from ...`). The release job pins every tool beforehand, so a
/// release build downloads nothing.
pub fn downloads(log: &str) -> Vec<&str> {
    log.lines()
        .filter(|line| line.contains("Downloading "))
        .map(str::trim)
        .collect()
}

/// A JSON string literal.
fn json(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// NSIS code cargo-packager puts before the setup's install section (`preinstallSection`): it
/// appends the install folder to the current user's `Path` (HKCU, no administrator rights
/// needed) unless it is there, and the uninstaller removes it after a successful uninstall.
/// NSIS strings hold at most 1023 characters, so a longer `Path` is never rewritten.
const NSIS_USER_PATH: &str = r#"!include WinMessages.nsh

Section -AddToUserPath
  ClearErrors
  ReadRegStr $0 HKCU "Environment" "Path"
  IfErrors 0 path_read
  ; No Path value, or one too long to read: only a missing one is created.
  StrCpy $1 0
  path_find:
    EnumRegValue $2 HKCU "Environment" $1
    StrCmp $2 "" path_none
    StrCmp $2 "Path" path_skip
    IntOp $1 $1 + 1
    Goto path_find
  path_none:
    WriteRegExpandStr HKCU "Environment" "Path" "$INSTDIR"
    Goto path_changed
  path_read:
    StrCpy $1 ";$0;"
    StrLen $2 ";$INSTDIR;"
    StrCpy $3 0
  path_scan:
    StrCpy $4 $1 $2 $3
    StrCmp $4 "" path_add
    StrCmp $4 ";$INSTDIR;" path_done
    IntOp $3 $3 + 1
    Goto path_scan
  path_add:
    StrLen $3 $0
    StrLen $4 $INSTDIR
    IntOp $3 $3 + $4
    IntOp $3 $3 + 1
    IntCmp $3 ${NSIS_MAX_STRLEN} path_skip 0 path_skip
    StrCpy $4 $0 1 -1
    StrCmp $4 ";" 0 +2
    StrCpy $0 $0 -1
    StrCmp $0 "" 0 +3
    StrCpy $0 "$INSTDIR"
    Goto +2
    StrCpy $0 "$0;$INSTDIR"
    WriteRegExpandStr HKCU "Environment" "Path" $0
  path_changed:
    SendMessage ${HWND_BROADCAST} ${WM_SETTINGCHANGE} 0 "STR:Environment" /TIMEOUT=5000
    Goto path_done
  path_skip:
    DetailPrint "Path is too long to change; add $INSTDIR to it yourself."
  path_done:
SectionEnd

Function un.onUninstSuccess
  ClearErrors
  ReadRegStr $0 HKCU "Environment" "Path"
  IfErrors path_done
  StrLen $1 $0
  IntCmp $1 1021 0 0 path_done
  StrCpy $1 ";$0;"
  StrLen $2 ";$INSTDIR;"
  StrCpy $3 0
  path_scan:
    StrCpy $4 $1 $2 $3
    StrCmp $4 "" path_scanned
    StrCmp $4 ";$INSTDIR;" 0 path_next
    StrCpy $4 $1 $3
    IntOp $5 $3 + $2
    StrCpy $5 $1 "" $5
    StrCpy $1 "$4;$5"
    Goto path_scan
  path_next:
    IntOp $3 $3 + 1
    Goto path_scan
  path_scanned:
    StrCpy $1 $1 "" 1
    StrCpy $1 $1 -1
    StrCmp $1 $0 path_done
    StrCmp $1 "" 0 +3
    DeleteRegValue HKCU "Environment" "Path"
    Goto +2
    WriteRegExpandStr HKCU "Environment" "Path" $1
    SendMessage ${HWND_BROADCAST} ${WM_SETTINGCHANGE} 0 "STR:Environment" /TIMEOUT=5000
  path_done:
FunctionEnd
"#;

/// A WiX fragment for the MSI: the install folder appended to the current user's `PATH`
/// (`System="no"`), removed again on uninstall (`Permanent="no"`).
const WIX_USER_PATH: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<Wix xmlns="http://schemas.microsoft.com/wix/2006/wi">
  <Fragment>
    <DirectoryRef Id="INSTALLDIR">
      <Component Id="UserPath" Guid="*">
        <RegistryValue Root="HKCU" Key="Software\steward\steward" Name="User Path" Type="integer" Value="1" KeyPath="yes" />
        <Environment Id="UserPath" Name="PATH" Value="[INSTALLDIR]" Part="last" Action="set" Permanent="no" System="no" />
      </Component>
    </DirectoryRef>
  </Fragment>
</Wix>
"#;

/// The `.deb`'s `Depends`: what `steward-gui` links to, glibc as the Ubuntu 24.04 build needs
/// it, and the Vulkan loader, which GPUI loads at run time to draw (decided on 2026-12-18).
pub const DEB_DEPENDS: &str =
    "libc6 (>= 2.39), libgcc-s1, libxcb1, libxkbcommon0, libxkbcommon-x11-0, libvulkan1";
/// The `.deb`'s `Recommends`: Mesa's Vulkan drivers, the software fallback for a GPU without
/// one of its own (decided on 2026-12-18).
pub const DEB_RECOMMENDS: &str = "mesa-vulkan-drivers";

/// cargo-packager's configuration for one installer of `target`: the window as the main
/// binary with the CLI beside it, from `binaries` (the release folder), into `out`, with the
/// icons in `icons` (`crates/steward-gui/icons`) and the file `marker` as the package's
/// `install-kind` resource. The Windows installers add the install folder to the current user's
/// `PATH` (decided on 2026-12-18).
pub fn packager_config(
    target: &Target,
    installer: &Installer,
    version: &str,
    binaries: &Path,
    out: &Path,
    icons: &Path,
    marker: &Path,
) -> String {
    let path = |p: &Path| json(&p.to_string_lossy());
    let mut pngs: Vec<String> = [32, 64, 128, 256, 512]
        .iter()
        .map(|side| path(&icons.join("png").join(format!("steward-{side}.png"))))
        .collect();
    pngs.push(path(&icons.join("steward.ico")));
    pngs.push(path(&icons.join("steward.icns")));
    format!(
        r#"{{
  "name": "steward",
  "productName": "steward",
  "version": {version},
  "identifier": "steward.gui",
  "publisher": "steward",
  "description": "Local, read-only inventory of installed software, its changes and its updates",
  "category": "DeveloperTool",
  "targetTriple": {triple},
  "binariesDir": {binaries},
  "outDir": {out},
  "formats": [{format}],
  "binaries": [{{ "path": "steward-gui", "main": true }}, {{ "path": "steward" }}],
  "icons": [{icons}],
  "resources": [{{ "src": {marker}, "target": {marker_name} }}],
  "deb": {{
    "packageName": "steward",
    "section": "utils",
    "priority": {priority},
    "depends": [{depends}]
  }},
  "nsis": {{ "installerIcon": {ico}, "preinstallSection": {nsis_path} }},
  "wix": {{ "fragments": [{wix_path}], "componentRefs": ["UserPath"] }},
  "macos": {{ "minimumSystemVersion": "11.0", "signingIdentity": "-" }}
}}
"#,
        // cargo-packager 0.11.8 has no field for Recommends and writes the priority as the
        // control file's `Priority:` line as it is, so Recommends follows it on its own line.
        // `xtask installers` reads both fields back from the built package.
        priority = json(&format!("optional\nRecommends: {DEB_RECOMMENDS}")),
        depends = DEB_DEPENDS
            .split(", ")
            .map(json)
            .collect::<Vec<_>>()
            .join(", "),
        nsis_path = json(NSIS_USER_PATH),
        wix_path = json(WIX_USER_PATH),
        version = json(version),
        triple = json(target.triple),
        binaries = path(binaries),
        out = path(out),
        format = json(installer.format),
        icons = pngs.join(", "),
        marker = path(marker),
        marker_name = json(MARKER),
        ico = path(&icons.join("steward.ico")),
    )
}

/// Fails unless `names` are exactly the files a release of `version` publishes
/// (`release_files`).
pub fn check_assets(names: &[String], version: &str) -> Result<()> {
    let expected = release_files(version);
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
        .chain(["README.md", "CHANGELOG.md", MARKER])
        .chain(target.app.then_some("steward.app/Contents/Info.plist"))
        .chain(target.app.then_some(APP_MARKER))
        .map(|path| format!("{top}/{path}"))
        .collect();
    files.sort();
    files
}

/// Every file under `dir`, relative to it, sorted, with `/` separators. A link to a folder (the
/// `Applications` link in a disk image) counts as a file and is not followed.
pub fn list_files(dir: &Path) -> Result<Vec<String>> {
    fn walk(dir: &Path, prefix: &str, files: &mut Vec<String>) -> Result<()> {
        let entries =
            fs::read_dir(dir).map_err(|error| format!("Cannot list {}: {error}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|error| format!("Cannot list {}: {error}", dir.display()))?;
            let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
            let folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
            if folder {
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

/// The archive's marker for the window in its `steward.app`.
const APP_MARKER: &str = "steward.app/Contents/Resources/install-kind";

/// Copies the release binaries of `target` from `root/target/{triple}/release`, README.md and
/// CHANGELOG.md into a fresh `out/steward-{version}-{triple}/`, with `steward.app` on macOS,
/// and writes the `install-kind` marker `archive` beside the CLI and in the app's `Resources`,
/// before `package` signs the app.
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
    let mut written = vec![(dir.join(MARKER), "archive\n".to_string())];
    if target.app {
        written.push((dir.join(APP_MARKER), "archive\n".to_string()));
        written.push((
            dir.join("steward.app/Contents/Info.plist"),
            info_plist(version),
        ));
    }
    for (path, text) in written {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| fail(parent, error))?;
        }
        fs::write(&path, text).map_err(|error| fail(&path, error))?;
    }
    Ok(dir)
}
