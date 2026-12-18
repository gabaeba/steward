//! The release tool's rules, checked through its public functions. Expected values come from the
//! rules in docs/RELEASING.md, not from the code.

#![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use steward_app::update::{Kind, install_kind};
use xtask::{
    Facts, Plan, Release, RemoteTag, TARGETS, archive_files, archive_name, asset_names,
    bump_version, check_assets, check_marker, current_version, downloads, feed_json, find_file,
    icns, ico, info_plist, list_files, marker_file, missing_files, next_version, packager_config,
    parse_releases, parse_version, plan_notes, png_size, release_changelog, release_files,
    release_notes, release_plan, remote_tag, set_version, sign_args, stage, target, utc_day,
    utc_time,
};

/// A fresh directory, removed when dropped.
struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "xtask-test-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .to_path_buf()
}

#[test]
fn versions_are_plain_numbers_and_only_go_up() {
    assert_eq!(parse_version("0.10.2"), Some([0, 10, 2]));
    for bad in [
        "1.2",
        "01.2.3",
        "1.02.3",
        "1.2.03",
        "1.2.3-beta",
        "v1.2.3",
        "1.2.3.4",
        "1..3",
        "",
        "beta",
    ] {
        assert_eq!(parse_version(bad), None, "{bad}");
    }
    assert_eq!(next_version("0.2.9", "patch").unwrap(), "0.2.10");
    assert_eq!(next_version("0.2.9", "minor").unwrap(), "0.3.0");
    assert_eq!(next_version("0.2.9", "major").unwrap(), "1.0.0");
    assert_eq!(next_version("0.2.9", "0.10.0").unwrap(), "0.10.0");
    for (request, error) in [
        ("0.2.9", "greater"),
        ("0.2.1", "greater"),
        ("0.1.10", "greater"),
        ("0.02.10", "x.y.z"),
        ("beta", "x.y.z"),
        ("0.3", "x.y.z"),
    ] {
        let message = next_version("0.2.9", request).unwrap_err();
        assert!(message.contains(error), "{request}: {message}");
    }
}

const CHANGELOG: &str = "# Changelog

Intro.

## [Unreleased]

### Added

- A new thing.

## [0.2.1] - 2026-12-10

### Fixed

- A fix.

## [0.2.0] - 2026-12-01

### Added

- Feature two.

## [0.1.0] - 2026-11-20

### Added

- First.
";

/// The real Cargo.toml and Cargo.lock, with a synthetic changelog.
fn workspace_copy() -> Temp {
    let temp = Temp::new();
    for name in ["Cargo.toml", "Cargo.lock"] {
        fs::copy(repository().join(name), temp.0.join(name)).unwrap();
    }
    fs::write(
        temp.0.join("CHANGELOG.md"),
        "# Changelog\n\n## [Unreleased]\n\n### Added\n\n- A new thing.\n\n## [0.0.1] - 2026-01-01\n\n### Added\n\n- First.\n",
    )
    .unwrap();
    temp
}

fn read(dir: &Path, name: &str) -> String {
    fs::read_to_string(dir.join(name)).unwrap()
}

fn changed_lines(before: &str, after: &str) -> Vec<String> {
    assert_eq!(before.lines().count(), after.lines().count());
    before
        .lines()
        .zip(after.lines())
        .filter(|(a, b)| a != b)
        .map(|(_, b)| b.to_string())
        .collect()
}

#[test]
fn a_bump_sets_every_workspace_version_and_nothing_else() {
    let temp = workspace_copy();
    let dir = &temp.0;
    let (toml, lock) = (read(dir, "Cargo.toml"), read(dir, "Cargo.lock"));
    let before = current_version(&toml, &lock).unwrap();
    let next = next_version(&before, "minor").unwrap();
    assert_eq!(bump_version(dir, "minor", "2026-12-17").unwrap(), next);

    let (new_toml, new_lock) = (read(dir, "Cargo.toml"), read(dir, "Cargo.lock"));
    assert_eq!(current_version(&new_toml, &new_lock).unwrap(), next);
    assert_eq!(
        changed_lines(&toml, &new_toml),
        [format!("version = \"{next}\"")]
    );
    // One version line per workspace crate, each a folder under crates/.
    let crates = fs::read_dir(repository().join("crates"))
        .unwrap()
        .filter(|entry| entry.as_ref().unwrap().path().join("Cargo.toml").exists())
        .count();
    assert_eq!(
        changed_lines(&lock, &new_lock),
        vec![format!("version = \"{next}\""); crates]
    );
    assert!(read(dir, "CHANGELOG.md").contains(&format!(
        "## [Unreleased]\n\n## [{next}] - 2026-12-17\n\n### Added"
    )));
}

#[test]
fn a_failed_bump_writes_nothing() {
    let temp = workspace_copy();
    let dir = &temp.0;
    let files =
        |dir: &Path| ["Cargo.toml", "Cargo.lock", "CHANGELOG.md"].map(|name| read(dir, name));
    let original = files(dir);
    let version = current_version(&original[0], &original[1]).unwrap();

    // Not greater.
    assert!(bump_version(dir, &version, "2026-12-17").is_err());
    assert_eq!(files(dir), original);

    // Nothing listed under Unreleased.
    fs::write(
        dir.join("CHANGELOG.md"),
        original[2].replace("- A new thing.\n", ""),
    )
    .unwrap();
    let message = bump_version(dir, "patch", "2026-12-17").unwrap_err();
    assert!(message.contains("Nothing is listed"), "{message}");
    assert_eq!(read(dir, "Cargo.toml"), original[0]);
    assert_eq!(read(dir, "Cargo.lock"), original[1]);

    // The next version's section exists already.
    let next = next_version(&version, "patch").unwrap();
    let existing = original[2].replace("## [0.0.1]", &format!("## [{next}]"));
    fs::write(dir.join("CHANGELOG.md"), &existing).unwrap();
    let message = bump_version(dir, "patch", "2026-12-17").unwrap_err();
    assert!(message.contains("already has a section"), "{message}");
    assert_eq!(read(dir, "Cargo.toml"), original[0]);
    assert_eq!(read(dir, "CHANGELOG.md"), existing);

    // Cargo.lock disagrees with Cargo.toml: a partial bump is reported, not guessed.
    fs::write(dir.join("CHANGELOG.md"), &original[2]).unwrap();
    let lock = original[1].replacen(
        &format!("name = \"steward-cli\"\nversion = \"{version}\""),
        "name = \"steward-cli\"\nversion = \"9.9.9\"",
        1,
    );
    assert_ne!(lock, original[1]);
    fs::write(dir.join("Cargo.lock"), &lock).unwrap();
    let message = current_version(&original[0], &lock).unwrap_err();
    assert!(message.contains("steward-cli 9.9.9"), "{message}");
    assert!(bump_version(dir, "patch", "2026-12-17").is_err());
    assert_eq!(read(dir, "Cargo.toml"), original[0]);
    assert_eq!(read(dir, "Cargo.lock"), lock);
    assert_eq!(read(dir, "CHANGELOG.md"), original[2]);
}

#[test]
fn versions_are_read_from_the_workspace_and_the_lock_members_only() {
    let toml = "[workspace]\nmembers = [\"crates/*\"]\n\n[workspace.package]\nversion = \"0.4.0\"\nedition = \"2024\"\n\n[workspace.dependencies]\nserde = { version = \"1.0.0\" }\n";
    let lock = "version = 4\n\n[[package]]\nname = \"serde\"\nversion = \"1.0.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n\n[[package]]\nname = \"steward-cli\"\nversion = \"0.4.0\"\ndependencies = [\n \"serde\",\n]\n\n[[package]]\nname = \"zzz\"\nversion = \"0.4.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n";
    assert_eq!(current_version(toml, lock).unwrap(), "0.4.0");
    let (toml, lock) = set_version(toml, lock, "0.5.0").unwrap();
    assert!(toml.contains("[workspace.package]\nversion = \"0.5.0\""));
    assert!(toml.contains("serde = { version = \"1.0.0\" }"));
    assert!(lock.contains("name = \"steward-cli\"\nversion = \"0.5.0\""));
    // A registry crate that happens to share the version keeps it.
    assert!(lock.contains("name = \"zzz\"\nversion = \"0.4.0\""));
    assert!(lock.starts_with("version = 4\n"));
    // Only the version in [workspace.package] counts.
    assert!(current_version("[package]\nversion = \"0.5.0\"\n", &lock).is_err());
    assert!(current_version(&toml, "version = 4\n").is_err());
}

#[test]
fn a_release_renames_unreleased_under_a_new_empty_one() {
    let renamed = release_changelog(CHANGELOG, "0.3.0", "2026-12-17").unwrap();
    assert_eq!(
        renamed,
        CHANGELOG.replace(
            "## [Unreleased]\n",
            "## [Unreleased]\n\n## [0.3.0] - 2026-12-17\n"
        )
    );
    let crlf = CHANGELOG.replace('\n', "\r\n");
    assert_eq!(
        release_changelog(&crlf, "0.3.0", "2026-12-17").unwrap(),
        renamed.replace('\n', "\r\n")
    );
    let message = release_changelog(CHANGELOG, "0.2.0", "2026-12-17").unwrap_err();
    assert!(message.contains("already has a section"), "{message}");
    let message = release_changelog(
        &CHANGELOG.replace("## [Unreleased]", "## Unreleased"),
        "0.3.0",
        "2026-12-17",
    )
    .unwrap_err();
    assert!(message.contains("no `## [Unreleased]`"), "{message}");
    // Group headings alone are not changes.
    let empty = CHANGELOG.replace("- A new thing.\n", "");
    let message = release_changelog(&empty, "0.3.0", "2026-12-17").unwrap_err();
    assert!(message.contains("Nothing is listed"), "{message}");
}

/// A section with a summary and wrapped items in two groups.
const WRAPPED: &str = "## [Unreleased]

## [0.3.0] - 2026-12-18

A summary that
wraps.

### Added

- A first change that
  wraps onto two lines.
- A second change.

### Fixed

- A fix that wraps
  over three
  lines.

## [0.2.0] - 2026-12-01

### Added

- Older.
";

#[test]
fn notes_are_the_versions_section_as_plain_text() {
    // Summary, then each group's bare title and its items, one line each; no version heading.
    let expected = "A summary that wraps.\n\nAdded\n- A first change that wraps onto two lines.\n- A second change.\n\nFixed\n- A fix that wraps over three lines.";
    assert_eq!(release_notes(WRAPPED, "0.3.0").unwrap(), expected);
    assert_eq!(
        release_notes(&WRAPPED.replace('\n', "\r\n"), "0.3.0").unwrap(),
        expected
    );
    assert_eq!(release_notes(WRAPPED, "0.2.0").unwrap(), "Added\n- Older.");
    let message = release_notes(WRAPPED, "0.4.0").unwrap_err();
    assert!(message.contains("no section for 0.4.0"), "{message}");
    // Group headings alone are not changes.
    let empty = WRAPPED.replace("- Older.\n", "");
    let message = release_notes(&empty, "0.2.0").unwrap_err();
    assert!(message.contains("lists no changes"), "{message}");
    let stray = WRAPPED.replace("- A second change.", "A second change.");
    let message = release_notes(&stray, "0.3.0").unwrap_err();
    assert!(message.contains("`- ` items"), "{message}");
}

fn release(tag: &str, draft: bool) -> Release {
    Release {
        tag: tag.to_string(),
        draft,
    }
}

const HEAD: &str = "1111111111111111111111111111111111111111";
const OTHER: &str = "2222222222222222222222222222222222222222";

/// The plan with an annotated tag `v{version}` at `tag_at`, if given.
fn plan(branch: &str, version: &str, releases: &[Release], tag_at: Option<&str>) -> Plan {
    let tag = tag_at.map(|commit| RemoteTag::Annotated(commit.to_string()));
    release_plan(&Facts {
        branch,
        version,
        releases,
        remote_tag: tag.as_ref(),
        head: HEAD,
    })
}

fn is_none(plan: &Plan, words: &str) -> bool {
    matches!(plan, Plan::None(reason) if reason.contains(words))
}

fn publish(tagged: bool) -> Plan {
    Plan::Publish { tagged }
}

#[test]
fn only_main_publishes_plain_versions_and_a_draft_stops_it() {
    for branch in ["development", "beta", "feature", "Main"] {
        let p = plan(branch, "0.2.0", &[], None);
        assert!(is_none(&p, "Only main"), "{branch}: {p:?}");
    }
    for version in ["0.2.0-rc.1", "0.2", "v0.2.0", "02.0.0"] {
        let p = plan("main", version, &[], None);
        assert!(is_none(&p, "not plain x.y.z"), "{version}: {p:?}");
    }
    // A stopped `gh release create` leaves a draft: the reason says what to do.
    let draft = [release("v0.2.0", true)];
    for tag_at in [None, Some(HEAD)] {
        let p = plan("main", "0.2.0", &draft, tag_at);
        assert!(
            is_none(
                &p,
                "delete the draft on GitHub, then run the workflow again"
            ),
            "{p:?}"
        );
    }
}

#[test]
fn a_tag_without_a_release_is_finished_at_this_commit_or_refused_elsewhere() {
    // A run stopped between pushing the tag and creating the release: the retry publishes.
    assert_eq!(plan("main", "0.2.0", &[], Some(HEAD)), publish(true));
    let older = [release("v0.1.0", false)];
    assert_eq!(plan("main", "0.2.0", &older, Some(HEAD)), publish(true));
    let p = plan("main", "0.2.0", &older, Some(OTHER));
    assert!(is_none(&p, "already tags another commit"), "{p:?}");
    // The workflow only makes annotated tags; a lightweight one is never published on.
    for releases in [vec![], older.to_vec()] {
        let p = release_plan(&Facts {
            branch: "main",
            version: "0.2.0",
            releases: &releases,
            remote_tag: Some(&RemoteTag::Lightweight),
            head: HEAD,
        });
        assert!(
            is_none(&p, "v0.2.0 is a lightweight tag; delete it on GitHub"),
            "{p:?}"
        );
    }
}

#[test]
fn main_publishes_only_a_version_newer_than_every_release() {
    assert_eq!(plan("main", "0.1.0", &[], None), publish(false));
    let releases = [
        release("v0.1.0", false),
        release("v0.2.0", false),
        release("v0.9.0", true),
        release("nightly", false),
    ];
    // A draft does not count as released.
    assert_eq!(plan("main", "0.2.1", &releases, None), publish(false));
    assert_eq!(plan("main", "0.3.0", &releases, None), publish(false));
    for tag_at in [None, Some(HEAD), Some(OTHER)] {
        let p = plan("main", "0.2.0", &releases, tag_at);
        assert!(is_none(&p, "v0.2.0 is already released"), "{p:?}");
    }
    let p = plan("main", "0.1.5", &releases, None);
    assert!(is_none(&p, "not newer than 0.2.0"), "{p:?}");
}

#[test]
fn github_and_git_answers_are_read_exactly() {
    assert_eq!(
        parse_releases("v0.2.0\tfalse\nv0.1.0\tfalse\r\n\nv0.3.0\ttrue\n"),
        [
            release("v0.2.0", false),
            release("v0.1.0", false),
            release("v0.3.0", true),
        ]
    );
    assert_eq!(parse_releases(""), []);
    let annotated = format!("{OTHER}\trefs/tags/v0.2.0\n{HEAD}\trefs/tags/v0.2.0^{{}}\n");
    assert_eq!(
        remote_tag(&annotated, "v0.2.0"),
        Some(RemoteTag::Annotated(HEAD.to_string()))
    );
    let lightweight = format!("{HEAD}\trefs/tags/v0.2.0\n");
    assert_eq!(
        remote_tag(&lightweight, "v0.2.0"),
        Some(RemoteTag::Lightweight)
    );
    let others = format!(
        "{HEAD}\trefs/tags/v0.2.0.1\n{HEAD}\trefs/tags/x/v0.2.0\n{HEAD}\trefs/tags/v0.2.0.1^{{}}\n"
    );
    assert_eq!(remote_tag(&others, "v0.2.0"), None);
    assert_eq!(remote_tag("", "v0.2.0"), None);
}

#[test]
fn a_release_carries_notes_or_the_plan_fails() {
    assert_eq!(
        plan_notes(WRAPPED, "0.3.0", &publish(false)).unwrap(),
        Some(release_notes(WRAPPED, "0.3.0").unwrap())
    );
    assert_eq!(
        plan_notes(WRAPPED, "0.4.0", &Plan::None("x".to_string())).unwrap(),
        None
    );
    // The version was not bumped, or its section is empty: no build, no tag.
    for tagged in [false, true] {
        assert!(plan_notes(WRAPPED, "0.4.0", &publish(tagged)).is_err());
        let empty = WRAPPED.replace("- Older.\n", "");
        assert!(plan_notes(&empty, "0.2.0", &publish(tagged)).is_err());
    }
}

#[test]
fn the_changelog_day_is_the_utc_day() {
    // The day steward-core writes everywhere else, from midnight to the last second.
    for (seconds, day) in [
        (0, "1970-01-01"),
        (-1, "1969-12-31"),
        (951_782_400, "2000-02-29"),
        (951_868_799, "2000-02-29"),
        (951_868_800, "2000-03-01"),
        (1_709_164_800, "2024-02-29"),
        (1_798_761_599, "2026-12-31"),
        (1_798_761_600, "2027-01-01"),
        (4_107_542_400, "2100-03-01"),
    ] {
        assert_eq!(utc_day(seconds), day, "{seconds}");
        assert_eq!(
            steward_core::text::format_day(seconds * 1000),
            day,
            "{seconds}"
        );
        // The feed's time, to the second, as steward reads it back.
        assert!(
            utc_time(seconds).starts_with(&format!("{day}T")),
            "{seconds}"
        );
        if seconds >= 0 {
            assert_eq!(
                steward_core::text::parse_utc(&utc_time(seconds)),
                Some(seconds * 1000),
                "{seconds}"
            );
        }
    }
    assert_eq!(utc_time(1_798_761_599), "2026-12-31T23:59:59Z");
    assert_eq!(utc_time(1_798_794_301), "2027-01-01T09:05:01Z");
    assert_eq!(utc_time(-1), "1969-12-31T23:59:59Z");
}

#[test]
fn a_release_holds_the_cli_archives_and_the_installers() {
    let mut names = asset_names("1.2.3");
    names.sort();
    let mut expected = [
        // The CLI archives, one per target.
        "steward-1.2.3-x86_64-pc-windows-msvc.zip",
        "steward-1.2.3-x86_64-unknown-linux-gnu.tar.gz",
        "steward-1.2.3-aarch64-unknown-linux-gnu.tar.gz",
        "steward-1.2.3-aarch64-apple-darwin.tar.gz",
        // The installers: Windows x64, Linux x86_64, macOS arm64; none for Linux arm64.
        "steward_1.2.3_x64-setup.exe",
        "steward_1.2.3_x64_en-US.msi",
        "steward_1.2.3_amd64.deb",
        "steward_1.2.3_amd64.AppImage",
        "steward_1.2.3_aarch64.dmg",
        "steward_1.2.3_aarch64.app.tar.gz",
    ];
    expected.sort();
    assert_eq!(names, expected);
    assert!(
        target("aarch64-unknown-linux-gnu")
            .unwrap()
            .installers
            .is_empty()
    );
    let message = target("x86_64-apple-darwin").err().unwrap();
    assert!(message.contains("Unknown target"), "{message}");
    assert_eq!(
        archive_name("1.2.3", target("x86_64-pc-windows-msvc").unwrap()),
        "steward-1.2.3-x86_64-pc-windows-msvc.zip"
    );
    // Each asset with its minisign signature beside it, and the updater's feed: 21 files.
    let mut all: Vec<String> = expected
        .iter()
        .flat_map(|asset| [asset.to_string(), format!("{asset}.minisig")])
        .chain(["latest.json".to_string()])
        .collect();
    all.sort();
    assert_eq!(all.len(), 21);
    let mut files = release_files("1.2.3");
    files.sort();
    assert_eq!(files, all);
    assert!(check_assets(&all, "1.2.3").is_ok());
    for gone in [
        "steward-1.2.3-x86_64-pc-windows-msvc.zip",
        "steward_1.2.3_x64_en-US.msi",
        "steward_1.2.3_amd64.deb.minisig",
        "steward_1.2.3_aarch64.dmg.minisig",
        "latest.json",
    ] {
        let fewer: Vec<String> = all.iter().filter(|n| *n != gone).cloned().collect();
        let message = check_assets(&fewer, "1.2.3").unwrap_err();
        assert!(message.contains(gone), "{message}");
    }
    for stray in [
        "steward-1.2.3-x86_64-apple-darwin.tar.gz",
        "steward-1.2.3-x86_64-apple-darwin.tar.gz.minisig",
        "latest.json.minisig",
        "steward_1.2.3_amd64.deb.sig",
        "SHA256SUMS",
    ] {
        let mut extra = all.clone();
        extra.push(stray.to_string());
        let message = check_assets(&extra, "1.2.3").unwrap_err();
        assert!(message.contains(stray), "{message}");
    }
    // The packages alone are not a release, nor another version's files.
    assert!(check_assets(&asset_names("1.2.3"), "1.2.3").is_err());
    assert!(check_assets(&release_files("1.2.4"), "1.2.3").is_err());
}

#[test]
fn each_asset_is_signed_for_its_own_name() {
    let dir = Path::new("release");
    let key = Path::new("/run/key");
    for asset in asset_names("1.2.3") {
        let file = dir.join(&asset).to_string_lossy().into_owned();
        // The trusted comment names the file: steward's updater accepts nothing else.
        assert_eq!(
            sign_args(dir, key, &asset),
            [
                "-S",
                "-s",
                "/run/key",
                "-m",
                &file,
                "-t",
                &format!("file:{asset}"),
                "-x",
                &format!("{file}.minisig"),
            ]
        );
    }
}

#[test]
fn the_feed_reads_back_as_steward_reads_it() {
    // A signature file as minisign 0.12 writes it, about 330 bytes.
    let signature = |asset: &str| {
        format!(
            "untrusted comment: signature from minisign secret key\nRUQ{}\ntrusted comment: file:{asset}\n{}==\n",
            "A".repeat(100),
            "B".repeat(86)
        )
    };
    let signatures: Vec<(String, String)> = asset_names("1.2.3")
        .into_iter()
        .map(|asset| {
            let text = signature(&asset);
            (asset, text)
        })
        .collect();
    let notes = "A \"quoted\" summary with a back\\slash and é.\n\nAdded\n- One.\n- Two.";
    let text = feed_json("1.2.3", &utc_time(1_798_794_301), notes, &signatures);
    let feed = steward_online::steward::feed(text.as_bytes()).unwrap();
    assert_eq!(feed.version, "1.2.3");
    assert_eq!(feed.published_ms, Some(1_798_794_301_000));
    assert_eq!(feed.notes, notes);
    assert_eq!(feed.signatures.len(), 10);
    for (asset, text) in &signatures {
        assert_eq!(feed.signatures.get(asset), Some(text), "{asset}");
    }
    // Notes at steward's 8 KiB limit still leave the feed far below its 64 KiB cap.
    let long = feed_json(
        "1.2.3",
        "2027-01-01T09:05:01Z",
        &"é".repeat(4096),
        &signatures,
    );
    assert!(long.len() < 16 << 10, "{}", long.len());
    assert!(steward_online::steward::feed(long.as_bytes()).is_ok());
}

#[test]
fn each_installer_must_hold_the_window_and_the_cli() {
    let windows = target("x86_64-pc-windows-msvc").unwrap();
    let linux = target("x86_64-unknown-linux-gnu").unwrap();
    let mac = target("aarch64-apple-darwin").unwrap();
    let formats = |t: &xtask::Target| t.installers.iter().map(|i| i.format).collect::<Vec<_>>();
    assert_eq!(formats(windows), ["nsis", "wix"]);
    assert_eq!(formats(linux), ["deb", "appimage"]);
    assert_eq!(formats(mac), ["dmg", "app"]);
    let files = |list: &[&str]| list.iter().map(|f| f.to_string()).collect::<Vec<_>>();
    // Unpacked NSIS: both programs and the marker at the top, beside NSIS's own files.
    let nsis = &windows.installers[0];
    assert!(
        missing_files(
            nsis,
            &files(&[
                "install-kind",
                "steward-gui.exe",
                "steward.exe",
                "uninstall.exe"
            ])
        )
        .is_empty()
    );
    assert_eq!(
        missing_files(nsis, &files(&["steward-gui.exe", "my-steward.exe"])),
        ["steward.exe", "install-kind"]
    );
    // The .deb: both programs in /usr/bin, a desktop entry, the icon and the marker.
    let deb = &linux.installers[0];
    let unpacked = [
        "usr/bin/steward",
        "usr/bin/steward-gui",
        "usr/share/applications/steward-gui.desktop",
        "usr/share/icons/hicolor/256x256/apps/steward-gui.png",
        "usr/lib/steward-gui/install-kind",
    ];
    assert!(missing_files(deb, &files(&unpacked)).is_empty());
    assert_eq!(
        missing_files(deb, &files(&unpacked[1..])),
        ["usr/bin/steward"]
    );
    assert_eq!(
        missing_files(deb, &files(&unpacked[..2])),
        [unpacked[2], unpacked[3], unpacked[4]]
    );
    // Whole path components only, anywhere a required path is matched.
    let mut other = unpacked.map(String::from).to_vec();
    other[0] = "xusr/bin/steward".to_string();
    assert_eq!(missing_files(deb, &other), ["usr/bin/steward"]);
    // The macOS app: both programs, its Info.plist, its icon, its ad-hoc signature and the
    // marker.
    let app = [
        "Applications",
        "steward.app/Contents/Info.plist",
        "steward.app/Contents/MacOS/steward",
        "steward.app/Contents/MacOS/steward-gui",
        "steward.app/Contents/Resources/steward.icns",
        "steward.app/Contents/Resources/install-kind",
        "steward.app/Contents/_CodeSignature/CodeResources",
    ];
    for installer in mac.installers {
        assert!(missing_files(installer, &files(&app)).is_empty());
        assert_eq!(
            missing_files(installer, &files(&app[..5])),
            [
                "steward.app/Contents/_CodeSignature/CodeResources",
                "steward.app/Contents/Resources/install-kind"
            ]
        );
        // Another bundle whose name ends the same does not hold steward's CLI.
        let mut other = files(&app);
        other[2] = "notsteward.app/Contents/MacOS/steward".to_string();
        assert_eq!(
            missing_files(installer, &other),
            ["steward.app/Contents/MacOS/steward"]
        );
        assert_eq!(
            find_file(&other, "steward.app/Contents/MacOS/steward-gui"),
            Some(&other[3])
        );
    }
    // The first required path is the CLI, which the check runs.
    for t in [windows, linux, mac] {
        for installer in t.installers {
            let cli = Path::new(installer.required[0]).file_name().unwrap();
            assert!(cli == "steward" || cli == "steward.exe", "{installer:?}");
        }
    }
}

/// The workspace version, as the release tool reads it.
fn workspace_version() -> String {
    let root = repository();
    current_version(&read(&root, "Cargo.toml"), &read(&root, "Cargo.lock")).unwrap()
}

/// Runs the release tool with `args`, `password` as STEWARD_SIGNING_KEY_PASSWORD and `path` as
/// PATH; returns whether it succeeded and what it said on standard error.
fn xtask(args: &[&Path], password: Option<&str>, path: &Path) -> (bool, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_xtask"));
    command
        .args(args)
        .env("PATH", path)
        .env_remove("STEWARD_SIGNING_KEY_PASSWORD");
    if let Some(password) = password {
        command.env("STEWARD_SIGNING_KEY_PASSWORD", password);
    }
    let output = command.output().unwrap();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn signing_needs_the_password_the_key_every_asset_and_minisign() {
    let version = workspace_version();
    let release = Temp::new();
    let elsewhere = Temp::new();
    let key = elsewhere.0.join("steward.key");
    // A PATH without minisign.
    let path = &elsewhere.0;
    let sign = [
        Path::new("sign"),
        Path::new("--dir"),
        &release.0,
        Path::new("--key"),
        &key,
    ];
    for password in [None, Some("")] {
        let (ok, said) = xtask(&sign, password, path);
        assert!(
            !ok && said.contains("STEWARD_SIGNING_KEY_PASSWORD"),
            "{said}"
        );
    }
    // Every missing asset is named, and nothing is signed.
    let assets = asset_names(&version);
    for asset in &assets[1..] {
        fs::write(release.0.join(asset), "package").unwrap();
    }
    let (ok, said) = xtask(&sign, Some("pw"), path);
    assert!(
        !ok && said.contains(&assets[0]) && said.contains("nothing was signed"),
        "{said}"
    );
    fs::write(release.0.join(&assets[0]), "package").unwrap();
    let (ok, said) = xtask(&sign, Some("pw"), path);
    assert!(!ok && said.contains("No signing key"), "{said}");
    fs::write(&key, "key").unwrap();
    let (ok, said) = xtask(&sign, Some("pw"), path);
    assert!(!ok && said.contains("Cannot run minisign"), "{said}");
    assert_eq!(list_files(&release.0).unwrap().len(), 10);
}

/// Signing through a stand-in `minisign` script that records its arguments and standard input
/// and exits with `FAKE_EXIT`.
#[cfg(unix)]
#[test]
fn signing_runs_minisign_per_asset_with_the_password_and_stops_when_it_fails() {
    use std::os::unix::fs::PermissionsExt as _;
    let version = workspace_version();
    let release = Temp::new();
    let bin = Temp::new();
    let record = Temp::new();
    let key = bin.0.join("steward.key");
    fs::write(&key, "key").unwrap();
    let assets = asset_names(&version);
    for asset in &assets {
        fs::write(release.0.join(asset), "package").unwrap();
    }
    let script = bin.0.join("minisign");
    fs::write(
        &script,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" >> \"$FAKE_RECORD/args\"\ncat >> \"$FAKE_RECORD/stdin\"\nexit \"$FAKE_EXIT\"\n",
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let sign = |exit: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
            .args([
                Path::new("sign"),
                Path::new("--dir"),
                &release.0,
                Path::new("--key"),
                &key,
            ])
            // The stand-in first, the system's tools for the script after it.
            .env("PATH", format!("{}:/usr/bin:/bin", bin.0.display()))
            .env("STEWARD_SIGNING_KEY_PASSWORD", "pass word")
            .env("FAKE_RECORD", &record.0)
            .env("FAKE_EXIT", exit)
            .output()
            .unwrap();
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };
    let (ok, said) = sign("0");
    assert!(ok, "{said}");
    let expected: Vec<String> = assets
        .iter()
        .flat_map(|asset| sign_args(&release.0, &key, asset))
        .collect();
    assert_eq!(
        read(&record.0, "args").lines().collect::<Vec<_>>(),
        expected
    );
    assert_eq!(read(&record.0, "stdin"), "pass word\n".repeat(10));
    // A refusal stops at the first asset.
    fs::remove_file(record.0.join("args")).unwrap();
    let (ok, said) = sign("2");
    assert!(
        !ok && said.contains(&format!("could not sign {}", assets[0])),
        "{said}"
    );
    assert_eq!(read(&record.0, "args").lines().count(), 9);
}

#[test]
fn the_feed_carries_the_versions_notes_and_every_signature() {
    let version = workspace_version();
    let release = Temp::new();
    let empty = Temp::new();
    let assets = asset_names(&version);
    for (index, asset) in assets.iter().enumerate() {
        let text = format!(
            "untrusted comment: x\nRUQ{index}\ntrusted comment: file:{asset}\nsig{index}\n"
        );
        fs::write(release.0.join(format!("{asset}.minisig")), text).unwrap();
    }
    let feed = [Path::new("feed"), Path::new("--dir"), &release.0];
    let before = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let (ok, said) = xtask(&feed, None, &empty.0);
    assert!(ok, "{said}");
    let read_back =
        steward_online::steward::feed(&fs::read(release.0.join("latest.json")).unwrap()).unwrap();
    assert_eq!(read_back.version, version);
    let published = read_back.published_ms.unwrap() / 1000;
    let before = i64::try_from(before).unwrap();
    assert!((before..before + 60).contains(&published), "{published}");
    let notes = release_notes(&read(&repository(), "CHANGELOG.md"), &version).unwrap();
    assert_eq!(
        read_back.notes,
        steward_core::text::clean_lines(&notes, 8 << 10)
    );
    assert_eq!(read_back.signatures.len(), 10);
    for asset in &assets {
        let file = read(&release.0, &format!("{asset}.minisig"));
        assert_eq!(read_back.signatures.get(asset), Some(&file), "{asset}");
    }
    // A missing signature: no feed.
    fs::remove_file(release.0.join("latest.json")).unwrap();
    fs::remove_file(release.0.join(format!("{}.minisig", assets[3]))).unwrap();
    let (ok, said) = xtask(&feed, None, &empty.0);
    assert!(!ok && said.contains(&assets[3]), "{said}");
    assert!(!release.0.join("latest.json").exists());
}

#[test]
fn a_marker_holds_exactly_its_word() {
    assert!(check_marker("nsis\n", "nsis").is_ok());
    for wrong in ["msi\n", "nsis", "nsis\r\n", " nsis\n", "nsis\n\n", ""] {
        assert!(check_marker(wrong, "nsis").is_err(), "{wrong:?}");
    }
}

#[test]
fn each_installer_carries_its_install_kind_where_steward_looks() {
    let kinds: Vec<(&str, &str)> = TARGETS
        .iter()
        .flat_map(|t| t.installers)
        .map(|i| (i.format, i.kind))
        .collect();
    // Both macOS formats carry the same bundle.
    assert_eq!(
        kinds,
        [
            ("nsis", "nsis"),
            ("wix", "msi"),
            ("deb", "deb"),
            ("appimage", "appimage"),
            ("dmg", "app"),
            ("app", "app"),
        ]
    );
    for installer in TARGETS.iter().flat_map(|t| t.installers) {
        let marker = installer.required.last().unwrap();
        assert!(marker.ends_with("install-kind"), "{installer:?}");
        // The unpacked files, under a folder as an administrative MSI install puts them.
        let temp = Temp::new();
        for path in installer.required {
            let path = temp.0.join("root").join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, format!("{}\n", installer.kind)).unwrap();
        }
        // steward's own lookup finds the kind from the CLI and from the window, the first two.
        for exe in &installer.required[..2] {
            let found = install_kind(&temp.0.join("root").join(exe));
            assert_eq!(found.map(Kind::id), Ok(installer.kind), "{exe}");
        }
        let files = list_files(&temp.0).unwrap();
        assert_eq!(
            marker_file(installer, &files),
            Some(&format!("root/{marker}"))
        );
        // A marker under another folder than the CLI's is not the one it finds.
        let moved: Vec<String> = files
            .iter()
            .map(|f| f.replace(&format!("root/{marker}"), marker))
            .collect();
        assert_eq!(marker_file(installer, &moved), None, "{installer:?}");
        let nested: Vec<String> = files
            .iter()
            .map(|f| f.replace(&format!("root/{marker}"), &format!("root/x/{marker}")))
            .collect();
        assert_eq!(marker_file(installer, &nested), None, "{installer:?}");
    }
}

#[test]
fn a_release_build_downloads_no_tool() {
    // Lines recorded from `cargo packager -v` 0.11.8 on Windows and Ubuntu 26.04: a tool it
    // fetched itself, and the runtime appimagetool fetches when LDAI_RUNTIME_FILE is unset.
    let fetched = "DEBUG cargo_packager::util: Downloading https://github.com/tauri-apps/binary-releases/releases/download/nsis-plugins-v0/NSIS-ApplicationID.zip";
    let runtime = "[appimage/stderr] Downloading runtime file from https://github.com/AppImage/type2-runtime/releases/download/continuous/runtime-x86_64";
    let log = [
        "WARN cargo_packager::package::nsis: NSIS directory is missing some files. Recreating it...",
        fetched,
        "+ dd if=/dev/zero bs=1 count=3 seek=8 conv=notrunc of=/home/user/.cache/.cargo-packager/AppImage/linuxdeploy-x86_64.AppImage",
        "linuxdeploy version 1-alpha (git commit ID 659c9db), GitHub actions build 10 built on 2024-07-26 15:40:22 UTC",
        &format!("  {runtime}\r"),
    ]
    .join("\n");
    assert_eq!(downloads(&log), [fetched, runtime]);
    assert!(downloads(&log.replace(fetched, "").replace(runtime, "")).is_empty());
}

#[test]
fn cargo_packager_gets_the_window_as_main_binary_and_the_icons() {
    let mac = target("aarch64-apple-darwin").unwrap();
    let config = packager_config(
        mac,
        &mac.installers[0],
        "1.2.3",
        Path::new("C:\\b\\release"),
        Path::new("/o\"x"),
        Path::new("/i"),
        Path::new("/m/install-kind"),
    );
    for expected in [
        r#""productName": "steward""#,
        r#""version": "1.2.3""#,
        r#""identifier": "steward.gui""#,
        r#""targetTriple": "aarch64-apple-darwin""#,
        r#""binariesDir": "C:\\b\\release""#,
        r#""outDir": "/o\"x""#,
        // One format per run, each with its own install-kind marker.
        r#""formats": ["dmg"]"#,
        r#""resources": [{ "src": "/m/install-kind", "target": "install-kind" }]"#,
        r#"[{ "path": "steward-gui", "main": true }, { "path": "steward" }]"#,
        r#""packageName": "steward""#,
        // What steward-gui links to, glibc from the Ubuntu 24.04 build, and the Vulkan loader
        // GPUI draws through; Mesa's drivers recommended as the fallback (decided 2026-12-18).
        r#""depends": ["libc6 (>= 2.39)", "libgcc-s1", "libxcb1", "libxkbcommon0", "libxkbcommon-x11-0", "libvulkan1"]"#,
        r#""priority": "optional\u000aRecommends: mesa-vulkan-drivers""#,
        r#""signingIdentity": "-""#,
        r#""minimumSystemVersion": "11.0""#,
    ] {
        assert!(config.contains(expected), "{expected} in {config}");
    }
    let icons = Path::new("/i");
    for icon in [
        icons.join("steward.ico"),
        icons.join("steward.icns"),
        icons.join("png").join("steward-256.png"),
    ] {
        let quoted = format!("\"{}\"", icon.to_string_lossy().replace('\\', "\\\\"));
        assert!(config.contains(&quoted), "{quoted} in {config}");
    }
    // The identifier is the window's, which notifications use.
    assert!(config.contains(&format!("\"{}\"", steward_app::APP_ID)));

    // Both Windows installers append the install folder to the current user's PATH, without
    // administrator rights, and take it out again on uninstall (decided on 2026-12-18). The NSIS
    // code and the WiX fragment are JSON strings, so their quotes read \".
    let windows = target("x86_64-pc-windows-msvc").unwrap();
    let config = packager_config(
        windows,
        &windows.installers[1],
        "1.2.3",
        Path::new("b"),
        Path::new("o"),
        icons,
        Path::new("m"),
    );
    assert!(config.contains(r#""formats": ["wix"]"#), "{config}");
    for expected in [
        // NSIS, before the install section: the user's Path, the folder appended after a ";".
        r#""preinstallSection": "#,
        r#"ReadRegStr $0 HKCU \"Environment\" \"Path\""#,
        r#"StrCpy $0 \"$0;$INSTDIR\""#,
        r#"WriteRegExpandStr HKCU \"Environment\" \"Path\" $0"#,
        // Only after a successful uninstall: the folder taken out, the rest written back.
        "Function un.onUninstSuccess",
        r#"WriteRegExpandStr HKCU \"Environment\" \"Path\" $1"#,
        // WiX: the user's PATH, appended, removed on uninstall, in the installed features.
        r#"Name=\"PATH\" Value=\"[INSTALLDIR]\" Part=\"last\" Action=\"set\" Permanent=\"no\" System=\"no\""#,
        r#"Root=\"HKCU\""#,
        r#""componentRefs": ["UserPath"]"#,
        r#"<Component Id=\"UserPath\""#,
    ] {
        assert!(config.contains(expected), "{expected} in {config}");
    }
    assert!(!config.contains("HKLM"), "{config}");
}

#[test]
fn the_mac_app_bundle_names_the_window_and_the_version() {
    let plist = info_plist("1.2.3");
    for pair in [
        ("CFBundleExecutable", "steward-gui"),
        ("CFBundleIdentifier", steward_app::APP_ID),
        ("CFBundleName", steward_app::APP_NAME),
        ("CFBundlePackageType", "APPL"),
        ("CFBundleShortVersionString", "1.2.3"),
        ("CFBundleVersion", "1.2.3"),
        ("LSMinimumSystemVersion", "11.0"),
    ] {
        let entry = format!("<key>{}</key>\n\t<string>{}</string>", pair.0, pair.1);
        assert!(plist.contains(&entry), "{entry}");
    }
    assert!(plist.contains("<key>NSHighResolutionCapable</key>\n\t<true/>"));
    assert!(plist.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"));
    assert!(plist.trim_end().ends_with("</plist>"));
}

#[test]
fn each_archive_holds_its_binaries_readme_and_changelog() {
    let expected: [(&str, &[&str]); 4] = [
        (
            "x86_64-pc-windows-msvc",
            &[
                "CHANGELOG.md",
                "README.md",
                "install-kind",
                "steward-gui.exe",
                "steward.exe",
            ],
        ),
        (
            "x86_64-unknown-linux-gnu",
            &[
                "CHANGELOG.md",
                "README.md",
                "install-kind",
                "steward",
                "steward-gui",
            ],
        ),
        (
            "aarch64-unknown-linux-gnu",
            &["CHANGELOG.md", "README.md", "install-kind", "steward"],
        ),
        (
            "aarch64-apple-darwin",
            &[
                "CHANGELOG.md",
                "README.md",
                "install-kind",
                "steward",
                "steward.app/Contents/Info.plist",
                "steward.app/Contents/MacOS/steward-gui",
                "steward.app/Contents/Resources/install-kind",
            ],
        ),
    ];
    assert_eq!(TARGETS.len(), expected.len());
    for (triple, files) in expected {
        let root = Temp::new();
        let out = Temp::new();
        let release = root.0.join("target").join(triple).join("release");
        fs::create_dir_all(&release).unwrap();
        // Every binary a build makes, including ones the archive leaves out.
        for name in [
            "steward",
            "steward-gui",
            "steward.exe",
            "steward-gui.exe",
            "xtask",
        ] {
            fs::write(release.join(name), name).unwrap();
        }
        fs::write(root.0.join("README.md"), "readme").unwrap();
        fs::write(root.0.join("CHANGELOG.md"), "changelog").unwrap();
        let target = target(triple).unwrap();
        let staged = stage(&root.0, &out.0, target, "1.2.3").unwrap();
        assert_eq!(
            staged,
            out.0.join(format!("steward-1.2.3-{triple}")),
            "{triple}"
        );
        let mut wanted: Vec<String> = files
            .iter()
            .map(|file| format!("steward-1.2.3-{triple}/{file}"))
            .collect();
        wanted.sort();
        assert_eq!(list_files(&out.0).unwrap(), wanted, "{triple}");
        assert_eq!(archive_files("1.2.3", target), wanted, "{triple}");
        if triple.contains("apple") {
            let plist = staged.join("steward.app/Contents/Info.plist");
            assert_eq!(fs::read_to_string(plist).unwrap(), info_plist("1.2.3"));
            let gui = staged.join("steward.app/Contents/MacOS/steward-gui");
            assert_eq!(fs::read_to_string(gui).unwrap(), "steward-gui");
        }
        // Every program in the archive finds the marker `archive`, as steward looks for it.
        for (_, path) in target.binaries {
            assert_eq!(
                install_kind(&staged.join(path)),
                Ok(Kind::Archive),
                "{triple} {path}"
            );
        }
        assert_eq!(
            fs::read_to_string(staged.join("install-kind")).unwrap(),
            "archive\n"
        );
        // Staging again starts from an empty folder.
        fs::write(staged.join("left-over"), "").unwrap();
        stage(&root.0, &out.0, target, "1.2.3").unwrap();
        assert_eq!(list_files(&out.0).unwrap(), wanted, "{triple}");
    }
}

/// The start of a PNG whose header says `side` by `side`, and `fill` after it.
fn png(side: u32, fill: u8) -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    bytes.extend(side.to_be_bytes());
    bytes.extend(side.to_be_bytes());
    bytes.extend([fill; 9]);
    bytes
}

#[test]
fn the_windows_icon_holds_each_png_smallest_first() {
    assert_eq!(png_size(&png(48, 0)).unwrap(), (48, 48));
    assert!(png_size(b"GIF89a").is_err());
    let mut jpeg_named_png = png(48, 0);
    jpeg_named_png[1] = b'J';
    assert!(png_size(&jpeg_named_png).is_err());
    let (small, large) = (png(16, 1), png(256, 2));
    let file = ico(&[large.clone(), small.clone()]).unwrap();
    // ICONDIR: reserved 0, type 1 (icon), 2 images.
    assert_eq!(file[..6], [0, 0, 1, 0, 2, 0]);
    // Each entry: width, height (0 means 256), no palette, 1 plane, 32 bits, size, offset.
    let entry = |side: u8, size: usize, offset: usize| {
        let mut e = vec![side, side, 0, 0, 1, 0, 32, 0];
        e.extend(u32::try_from(size).unwrap().to_le_bytes());
        e.extend(u32::try_from(offset).unwrap().to_le_bytes());
        e
    };
    assert_eq!(file[6..22], entry(16, small.len(), 38));
    assert_eq!(file[22..38], entry(0, large.len(), 38 + small.len()));
    assert_eq!(file[38..], [small, large].concat());
    for wrong in [png(512, 0), {
        let mut p = png(32, 0);
        p[23] = 16;
        p
    }] {
        assert!(ico(&[wrong]).is_err());
    }
}

#[test]
fn the_mac_icon_holds_each_png_under_apples_types() {
    let (p16, p32, p1024) = (png(16, 1), png(32, 2), png(1024, 3));
    let file = icns(&[p1024.clone(), p16.clone(), p32.clone()]).unwrap();
    let mut expected = Vec::new();
    // 32 pixels serve both 32 (icp5) and 16 at double density (ic11); entries by type name.
    for (kind, data) in [
        (b"ic10", &p1024),
        (b"ic11", &p32),
        (b"icp4", &p16),
        (b"icp5", &p32),
    ] {
        expected.extend(kind);
        expected.extend(u32::try_from(data.len() + 8).unwrap().to_be_bytes());
        expected.extend(data);
    }
    assert_eq!(file[..4], *b"icns");
    assert_eq!(
        file[4..8],
        u32::try_from(expected.len() + 8).unwrap().to_be_bytes()
    );
    assert_eq!(file[8..], expected);
    assert!(icns(&[png(48, 0)]).is_err());
}
