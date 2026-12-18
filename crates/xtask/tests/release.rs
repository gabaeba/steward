//! The release tool's rules, checked through its public functions. Expected values come from the
//! rules in docs/RELEASING.md, not from the code.

#![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use xtask::{
    Facts, Plan, Release, RemoteTag, TARGETS, archive_files, archive_name, asset_names,
    bump_version, check_assets, current_version, info_plist, list_files, next_version,
    parse_releases, parse_version, plan_notes, release_changelog, release_notes, release_plan,
    remote_tag, set_version, stage, target, utc_day,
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

#[test]
fn notes_are_the_versions_section_or_every_section_since_a_stable_release() {
    assert_eq!(
        release_notes(CHANGELOG, "0.2.1", None).unwrap(),
        "### Fixed\n\n- A fix."
    );
    assert_eq!(
        release_notes(CHANGELOG, "0.2.1", Some("0.1.0")).unwrap(),
        "## [0.2.1] - 2026-12-10\n\n### Fixed\n\n- A fix.\n\n## [0.2.0] - 2026-12-01\n\n### Added\n\n- Feature two."
    );
    // The first stable release lists every section.
    let all = release_notes(CHANGELOG, "0.2.1", Some("0.0.0")).unwrap();
    assert!(all.starts_with("## [0.2.1]"), "{all}");
    assert!(
        all.ends_with("## [0.1.0] - 2026-11-20\n\n### Added\n\n- First."),
        "{all}"
    );
    assert!(!all.contains("A new thing"), "{all}");
    // Nothing since the version itself or a later one: empty notes are refused.
    for since in ["0.2.1", "0.3.0"] {
        let message = release_notes(CHANGELOG, "0.2.1", Some(since)).unwrap_err();
        assert!(message.contains("must be older"), "{message}");
    }
    // Sections newer than the version are not its notes.
    assert_eq!(
        release_notes(CHANGELOG, "0.2.0", Some("0.0.0")).unwrap(),
        "## [0.2.0] - 2026-12-01\n\n### Added\n\n- Feature two.\n\n## [0.1.0] - 2026-11-20\n\n### Added\n\n- First."
    );
    let message = release_notes(CHANGELOG, "0.3.0", None).unwrap_err();
    assert!(message.contains("no section for 0.3.0"), "{message}");
    let empty = CHANGELOG.replace("### Fixed\n\n- A fix.\n", "");
    let message = release_notes(&empty, "0.2.1", Some("0.1.0")).unwrap_err();
    assert!(message.contains("empty"), "{message}");
}

fn release(tag: &str, prerelease: bool, draft: bool) -> Release {
    Release {
        tag: tag.to_string(),
        prerelease,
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

fn beta(tagged: bool) -> Plan {
    Plan::Publish {
        channel: "beta",
        since: String::new(),
        tagged,
    }
}

fn stable(since: &str, tagged: bool) -> Plan {
    Plan::Publish {
        channel: "stable",
        since: since.to_string(),
        tagged,
    }
}

#[test]
fn only_main_and_beta_publish_plain_versions_and_drafts_stop_both() {
    for branch in ["development", "feature", "Main"] {
        let p = plan(branch, "0.2.0", &[], None);
        assert!(is_none(&p, "Only main and beta"), "{branch}: {p:?}");
    }
    for branch in ["beta", "main"] {
        for version in ["0.2.0-rc.1", "0.2", "v0.2.0", "02.0.0"] {
            let p = plan(branch, version, &[], None);
            assert!(is_none(&p, "not plain x.y.z"), "{branch} {version}: {p:?}");
        }
    }
    // A stopped `gh release create` leaves a draft: the reason says what to do.
    let draft = [release("v0.2.0", true, true)];
    for branch in ["beta", "main"] {
        let p = plan(branch, "0.2.0", &draft, Some(HEAD));
        assert!(
            is_none(
                &p,
                "delete the draft on GitHub, then run the workflow again"
            ),
            "{branch}: {p:?}"
        );
    }
}

#[test]
fn a_tag_without_a_release_is_finished_at_this_commit_or_refused_elsewhere() {
    // A run stopped between pushing the tag and creating the release: the retry publishes.
    assert_eq!(plan("beta", "0.2.0", &[], Some(HEAD)), beta(true));
    assert_eq!(
        plan("main", "0.2.0", &[], Some(HEAD)),
        stable("0.0.0", true)
    );
    for branch in ["beta", "main"] {
        let p = plan(branch, "0.2.0", &[], Some(OTHER));
        assert!(
            is_none(&p, "already tags another commit"),
            "{branch}: {p:?}"
        );
    }
    // The workflow only makes annotated tags; a lightweight one is never published on.
    let lightweight = [
        (vec![], "beta"),
        (vec![], "main"),
        (vec![release("v0.2.0", true, false)], "main"),
    ];
    for (releases, branch) in lightweight {
        let p = release_plan(&Facts {
            branch,
            version: "0.2.0",
            releases: &releases,
            remote_tag: Some(&RemoteTag::Lightweight),
            head: HEAD,
        });
        assert!(
            is_none(&p, "v0.2.0 is a lightweight tag; delete it on GitHub"),
            "{branch}: {p:?}"
        );
    }
}

#[test]
fn beta_publishes_only_a_version_newer_than_every_release() {
    assert_eq!(plan("beta", "0.1.0", &[], None), beta(false));
    let releases = [
        release("v0.1.0", false, false),
        release("v0.2.0", true, false),
        release("v0.9.0", true, true),
        release("nightly", true, false),
    ];
    assert_eq!(plan("beta", "0.2.1", &releases, None), beta(false));
    // A newer beta is a release too; a draft is not.
    let p = plan("beta", "0.1.5", &releases, None);
    assert!(is_none(&p, "not newer than 0.2.0"), "{p:?}");
    let p = plan("beta", "0.2.0", &releases, Some(HEAD));
    assert!(is_none(&p, "already published"), "{p:?}");
    let stable_only = [release("v0.3.0", false, false)];
    let p = plan("beta", "0.3.0", &stable_only, Some(HEAD));
    assert!(is_none(&p, "already published"), "{p:?}");
    let p = plan("beta", "0.2.9", &stable_only, None);
    assert!(is_none(&p, "not newer than 0.3.0"), "{p:?}");
}

#[test]
fn main_promotes_the_beta_of_this_commit() {
    // steward's first release: a beta and no stable release yet.
    let first = [release("v0.1.0", true, false)];
    assert_eq!(
        plan("main", "0.1.0", &first, Some(HEAD)),
        Plan::Promote {
            since: "0.0.0".to_string()
        }
    );
    let releases = [
        release("v0.1.0", false, false),
        release("v0.2.0", false, false),
        release("v0.2.1", true, false),
        release("v0.3.0", true, false),
        release("v0.4.0", false, true),
    ];
    assert_eq!(
        plan("main", "0.3.0", &releases, Some(HEAD)),
        Plan::Promote {
            since: "0.2.0".to_string()
        }
    );
    let p = plan("main", "0.3.0", &releases, Some(OTHER));
    assert!(is_none(&p, "Push beta to main as it is"), "{p:?}");
    let p = plan("main", "0.3.0", &releases, None);
    assert!(is_none(&p, "Push beta to main as it is"), "{p:?}");
    // A beta older than the stable release is never made stable.
    let behind = [
        release("v0.2.0", true, false),
        release("v0.3.0", false, false),
    ];
    let p = plan("main", "0.2.0", &behind, Some(HEAD));
    assert!(is_none(&p, "not newer than the stable 0.3.0"), "{p:?}");
}

#[test]
fn main_publishes_only_a_version_newer_than_every_stable_release() {
    assert_eq!(plan("main", "0.1.0", &[], None), stable("0.0.0", false));
    let releases = [
        release("v0.1.0", false, false),
        release("v0.2.0", false, false),
        release("v0.5.0", true, false),
        release("v0.9.0", false, true),
    ];
    // Betas and drafts do not count: since is the newest stable release.
    assert_eq!(
        plan("main", "0.3.0", &releases, None),
        stable("0.2.0", false)
    );
    let p = plan("main", "0.2.0", &releases, Some(HEAD));
    assert!(is_none(&p, "already released"), "{p:?}");
    let p = plan("main", "0.1.5", &releases, None);
    assert!(is_none(&p, "not newer than the stable 0.2.0"), "{p:?}");
}

#[test]
fn github_and_git_answers_are_read_exactly() {
    assert_eq!(
        parse_releases("v0.2.0\ttrue\tfalse\nv0.1.0\tfalse\tfalse\r\n\nv0.3.0\tfalse\ttrue\n"),
        [
            release("v0.2.0", true, false),
            release("v0.1.0", false, false),
            release("v0.3.0", false, true),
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
    // Every section since the stable 0.1.0 for a stable release, the beta's own for a beta.
    let promote = Plan::Promote {
        since: "0.1.0".to_string(),
    };
    let notes = plan_notes(CHANGELOG, "0.2.1", &promote).unwrap().unwrap();
    assert!(
        notes.starts_with("## [0.2.1]") && notes.contains("## [0.2.0]"),
        "{notes}"
    );
    assert_eq!(
        plan_notes(CHANGELOG, "0.2.1", &stable("0.1.0", false)).unwrap(),
        Some(notes)
    );
    assert_eq!(
        plan_notes(CHANGELOG, "0.2.1", &beta(false))
            .unwrap()
            .as_deref(),
        Some("### Fixed\n\n- A fix.")
    );
    assert_eq!(
        plan_notes(CHANGELOG, "0.2.1", &Plan::None("x".to_string())).unwrap(),
        None
    );
    // The version was not bumped, or its section is empty: no build, no tag.
    for plan in [beta(false), stable("0.0.0", false), promote] {
        assert!(plan_notes(CHANGELOG, "0.3.0", &plan).is_err(), "{plan:?}");
        let empty = CHANGELOG.replace("### Fixed\n\n- A fix.\n", "");
        assert!(plan_notes(&empty, "0.2.1", &plan).is_err(), "{plan:?}");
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
    }
}

#[test]
fn four_archives_one_per_target() {
    assert_eq!(
        asset_names("1.2.3"),
        [
            "steward-1.2.3-x86_64-pc-windows-msvc.zip",
            "steward-1.2.3-x86_64-unknown-linux-gnu.tar.gz",
            "steward-1.2.3-aarch64-unknown-linux-gnu.tar.gz",
            "steward-1.2.3-aarch64-apple-darwin.tar.gz",
        ]
    );
    let message = target("x86_64-apple-darwin").err().unwrap();
    assert!(message.contains("Unknown target"), "{message}");
    assert_eq!(
        archive_name("1.2.3", target("x86_64-pc-windows-msvc").unwrap()),
        "steward-1.2.3-x86_64-pc-windows-msvc.zip"
    );
    let all = asset_names("1.2.3");
    assert!(check_assets(&all, "1.2.3").is_ok());
    let message = check_assets(&all[1..], "1.2.3").unwrap_err();
    assert!(message.contains("x86_64-pc-windows-msvc.zip"), "{message}");
    let mut extra = all.clone();
    extra.push("steward-1.2.3-x86_64-apple-darwin.tar.gz".to_string());
    let message = check_assets(&extra, "1.2.3").unwrap_err();
    assert!(message.contains("x86_64-apple-darwin"), "{message}");
    assert!(check_assets(&asset_names("1.2.4"), "1.2.3").is_err());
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
                "steward-gui.exe",
                "steward.exe",
            ],
        ),
        (
            "x86_64-unknown-linux-gnu",
            &["CHANGELOG.md", "README.md", "steward", "steward-gui"],
        ),
        (
            "aarch64-unknown-linux-gnu",
            &["CHANGELOG.md", "README.md", "steward"],
        ),
        (
            "aarch64-apple-darwin",
            &[
                "CHANGELOG.md",
                "README.md",
                "steward",
                "steward.app/Contents/Info.plist",
                "steward.app/Contents/MacOS/steward-gui",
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
        // Staging again starts from an empty folder.
        fs::write(staged.join("left-over"), "").unwrap();
        stage(&root.0, &out.0, target, "1.2.3").unwrap();
        assert_eq!(list_files(&out.0).unwrap(), wanted, "{triple}");
    }
}
