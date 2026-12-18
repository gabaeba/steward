//! The release files, checked with the updater's own code before the release workflow publishes
//! them (docs/RELEASING.md, the verify job). Opt-in: it reads the folder `STEWARD_RELEASE_DIR`
//! names, with the packages, their `.minisig` files and `latest.json`.
//!
//! ```sh
//! STEWARD_RELEASE_DIR=/path/to/release cargo test -p steward-app --locked --test release_assets -- --ignored
//! ```
//!
//! It uses the public key built into steward, never one from the environment, so a release signed
//! with another key, or a build whose `update::PUBLIC_KEY` is empty, fails it and does not publish.

#![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use steward_app::update::{self, Asset, Kind};
use steward_online::steward;

#[test]
#[ignore = "reads the release files in STEWARD_RELEASE_DIR; the release workflow's verify job runs it"]
fn every_release_file_passes_the_updaters_checks() {
    let dir = PathBuf::from(
        std::env::var_os("STEWARD_RELEASE_DIR")
            .filter(|dir| !dir.is_empty())
            .expect("Set STEWARD_RELEASE_DIR to the folder with the release files, their .minisig files and latest.json."),
    );
    let feed = fs::read(dir.join("latest.json"))
        .unwrap_or_else(|e| panic!("{}: {e}", dir.join("latest.json").display()));
    let feed = steward::feed(&feed).unwrap();
    assert_eq!(
        feed.version,
        update::INSTALLED,
        "latest.json names another version"
    );

    let names: BTreeSet<String> = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    let assets: BTreeSet<&String> = names
        .iter()
        .filter(|name| !name.ends_with(".minisig") && *name != "latest.json")
        .collect();
    assert!(
        !assets.is_empty(),
        "{} holds no release file",
        dir.display()
    );
    // The feed signs exactly the files in the folder.
    assert_eq!(
        feed.signatures.keys().collect::<BTreeSet<_>>(),
        assets,
        "latest.json's signatures and the release files differ"
    );
    for asset in &assets {
        let signature = fs::read_to_string(dir.join(format!("{asset}.minisig")))
            .unwrap_or_else(|e| panic!("{asset}.minisig: {e}"));
        assert_eq!(
            feed.signatures.get(*asset),
            Some(&signature),
            "latest.json carries another signature for {asset}"
        );
        let bytes = fs::read(dir.join(asset)).unwrap();
        update::verify(&feed, asset, &bytes, update::PUBLIC_KEY)
            .unwrap_or_else(|e| panic!("{asset}: {e}"));
    }

    // Every file the updater would ask for is in the release: the release tool's names and the
    // updater's cannot drift apart.
    let targets = [
        "x86_64-pc-windows-msvc",
        "x86_64-unknown-linux-gnu",
        "aarch64-unknown-linux-gnu",
        "aarch64-apple-darwin",
    ];
    for kind in Kind::ALL {
        for target in targets {
            let name = match update::asset(kind, target, &feed.version) {
                Ok(Asset::Download { name } | Asset::Notice { name, .. }) => name,
                Err(_) => continue,
            };
            assert!(
                assets.contains(&name),
                "{kind:?} on {target} updates from {name}, which the release lacks"
            );
        }
    }
}
