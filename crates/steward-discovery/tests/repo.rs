#![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

//! Reading registered repositories: which files are opened, the parsers and the WSL path. Only
//! temporary folders and fixtures.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use steward_core::repo::{Demand, Manager, Needed, Origin, Package, Project, Reading};
use steward_discovery::exec::{CommandOutput, Exec, ExecError};
use steward_discovery::repo::{
    CHECK_SCRIPT, Entry, Kind, LIST_SCRIPT, READ_SCRIPT, Selection, check_path, hides_demands,
    host_folder, made_without, parse, read_file, read_host, read_wsl, select, wsl_folder,
};

fn fixture(name: &str) -> String {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/repo");
    std::fs::read_to_string(dir.join(name)).unwrap()
}

fn parsed(files: &[(&str, &str)]) -> Reading {
    let files: Vec<(String, Vec<u8>)> = files
        .iter()
        .map(|(p, t)| (p.to_string(), t.as_bytes().to_vec()))
        .collect();
    parse(&files)
}

/// `name version Origin member:kind:requirement ...` of each package.
fn lines(p: &Project) -> Vec<String> {
    p.packages
        .iter()
        .map(|p| {
            let mut line = format!("{} {} {:?}", p.name, p.named().unwrap_or("-"), p.origin);
            for u in &p.used_by {
                let wants = u.requirement.as_deref().unwrap_or("-");
                line.push_str(&format!(" {}:{}:{wants}", u.member, u.kind.as_str()));
            }
            line
        })
        .collect()
}

/// `name version <- who needs it, and what it asks for` of each package, `?` where that is not known.
fn needed(p: &Project) -> Vec<String> {
    let one = |n: &Needed| {
        let asks = n.requirement.as_deref().unwrap_or("-");
        format!(
            "{}: {asks}{}",
            n.text(),
            if n.peer { " (peer)" } else { "" }
        )
    };
    let of = |p: &Package| match &p.needed_by {
        None => "?".to_string(),
        Some(all) => all.iter().map(one).collect::<Vec<_>>().join(", "),
    };
    let line = |p: &Package| format!("{} {} <- {}", p.name, p.named().unwrap_or("-"), of(p));
    p.packages.iter().map(line).collect()
}

fn left_out(r: &Reading) -> Vec<String> {
    r.left_out
        .iter()
        .map(|l| format!("{}: {}", l.file, l.why))
        .collect()
}

/// `file: tool asks` of each demand, or why it is not known in brackets.
fn asks(demands: &[Demand]) -> Vec<String> {
    demands
        .iter()
        .map(|d| {
            let asks = d
                .asks()
                .unwrap_or_else(|| format!("({})", d.why.as_deref().unwrap()));
            format!("{}: {} {asks}", d.place(), d.tool)
        })
        .collect()
}

fn asked(files: &[(&str, &str)]) -> Vec<String> {
    asks(&parsed(files).demands.unwrap())
}

/// Nothing of the reading may hold an address, a token, a host or a hash.
fn holds_no_address(r: &Reading) {
    let json = serde_json::to_string(r).unwrap();
    for bad in [
        "hunter2",
        "://",
        "acme.example",
        "sha512",
        "github",
        "git@",
        ".tgz",
        "1111",
    ] {
        assert!(!json.contains(bad), "{bad} in {json}");
    }
}

const WORKSPACE: &str = r#"
[workspace]
members = ["crates/*"]
[workspace.package]
version = "0.1.0"
[workspace.dependencies]
serde = { version = "1", features = ["derive"] }
flags = { package = "bitflags", version = "2" }
"#;

const APP: &str = r#"
[package]
name = "demo-app"
version.workspace = true
[dependencies]
serde.workspace = true
flags = { workspace = true }
old-flags = { package = "bitflags", version = "1.3" }
acme-log = { version = "3", registry = "acme" }
gitdep = { git = "https://x-access-token:hunter2@git.acme.example/gitdep.git", branch = "main" }
outside = { path = "../../../outside" }
demo-lib = { path = "../lib" }
[target.'cfg(windows)'.dependencies]
itoa = "1"
[build-dependencies]
serde = "1.0.100"
[dev-dependencies]
tempfile = "3"
"#;

const LIB: &str = r#"
[package]
name = "demo-lib"
version = "0.1.0"
[dependencies]
serde = { workspace = true }
"#;

#[test]
fn a_cargo_workspace_package_by_package() {
    let r = parsed(&[
        ("Cargo.lock", &fixture("cargo-v4.lock.txt")),
        ("Cargo.toml", WORKSPACE),
        ("crates/app/Cargo.toml", APP),
        ("crates/lib/Cargo.toml", LIB),
    ]);
    assert_eq!(left_out(&r), [""; 0]);
    let [p] = r.projects.as_slice() else {
        panic!("one project: {:?}", r.projects)
    };
    assert_eq!((p.manager, p.dir.as_str()), (Manager::Cargo, "."));
    let lock = p.lock.as_ref().unwrap();
    assert_eq!(
        (lock.file.as_str(), lock.version.as_str()),
        ("Cargo.lock", "4")
    );
    assert_eq!(p.members, ["crates/app", "crates/lib"]);
    assert_eq!(
        lines(p),
        [
            "acme-log 3.1.0 Registry crates/app:normal:3",
            "bitflags 1.3.2 Public crates/app:normal:1.3",
            "bitflags 2.13.0 Public crates/app:normal:2",
            "gitdep 0.5.0 Git crates/app:normal:-",
            "itoa 1.0.18 Public crates/app:normal:1",
            // Locked for a member whose manifest does not declare it.
            "lookalike 1.0.0 Registry",
            "outside 1.2.0 Path crates/app:normal:-",
            "serde 1.0.230 Public crates/app:normal:1 crates/app:build:1.0.100 \
             crates/lib:normal:1",
            "serde_core 1.0.230 Public",
            "tempfile 3.27.0 Public crates/app:dev:3",
        ]
    );
    holds_no_address(&r);
}

/// Who needs a crate besides the repository's own, and in which file a requirement stands. Cargo.lock has no version ranges.
#[test]
fn who_else_needs_a_crate() {
    let files = [
        ("Cargo.lock", &*fixture("cargo-v4.lock.txt")),
        ("Cargo.toml", WORKSPACE),
        ("crates/app/Cargo.toml", APP),
        ("crates/lib/Cargo.toml", LIB),
    ];
    let r = parsed(&files);
    let p = &r.projects[0];
    let of = |name: &str| needed(p).into_iter().find(|l| l.starts_with(name)).unwrap();
    assert_eq!(of("serde_core "), "serde_core 1.0.230 <- serde 1.0.230: -");
    // Only the repository's own crates ask for it, which is told elsewhere.
    assert_eq!(of("tempfile "), "tempfile 3.27.0 <- ");
    let serde = p.packages.iter().find(|p| p.name == "serde").unwrap();
    let mut stands: Vec<_> = serde
        .used_by
        .iter()
        .map(|u| (u.member.as_str(), u.kind.as_str(), u.file.as_deref()))
        .collect();
    stands.sort();
    assert_eq!(
        stands,
        [
            ("crates/app", "build", None),
            ("crates/app", "normal", Some("Cargo.toml")),
            ("crates/lib", "normal", Some("Cargo.toml")),
        ]
    );

    // Which of two an entry means has to be clear, and a name that is none makes it unclear too.
    let lock = |more: &str| {
        let one = |name: &str, version: &str, source: &str, needs: &str| {
            format!(
                "[[package]]\nname = \"{name}\"\nversion = \"{version}\"\nsource = \"{source}\"\n\
                 dependencies = [{needs}]\n"
            )
        };
        let (io, git) = (
            "registry+https://github.com/rust-lang/crates.io-index",
            "git+https://git.example/x#0123",
        );
        [
            "version = 4\n".to_string(),
            one("a", "1.0.0", io, "\"twin 1.0.0\", \"b\""),
            one("b", "1.0.0", io, ""),
            one("b2", "1.0.0", io, more),
            one("twin", "1.0.0", io, ""),
            one("twin", "1.0.0", git, ""),
        ]
        .concat()
    };
    let read = |more: &str| {
        let r = parsed(&[("Cargo.lock", &lock(more))]);
        needed(&r.projects[0])
    };
    assert_eq!(
        read("\"b\""),
        [
            "a 1.0.0 <- ",
            "b 1.0.0 <- a 1.0.0: -, b2 1.0.0: -",
            "b2 1.0.0 <- ",
            "twin 1.0.0 <- ?",
            "twin 1.0.0 <- ?",
        ]
    );
    // One steward leaves out for its name needs `b` too, so not all of them are known.
    let odd = lock("").replace("name = \"a\"", "name = \"a b\"");
    let r = parsed(&[("Cargo.lock", &odd)]);
    assert!(needed(&r.projects[0]).contains(&"b 1.0.0 <- ?".to_string()));
    // Too many of them to keep.
    let many = vec!["\"b\""; 50_000].join(", ");
    assert!(read(&many).iter().all(|l| l.ends_with("<- ?")));
    // A name that is no name is not copied for each entry. With 8 MiB of name that would be 400 GB.
    let long = lock(&vec!["\"b\""; 49_000].join(", ")).replace("b2", &"n".repeat(4096));
    let r = parsed(&[("Cargo.lock", &long)]);
    assert!(needed(&r.projects[0]).contains(&"b 1.0.0 <- ?".to_string()));
}

/// npm's lock file has the range of each package that needs another one. A peer dependency of the repository's own manifest
/// stands in a file that may have to change, and makes the package no direct one.
#[test]
fn who_else_needs_an_npm_package() {
    let lock = r#"{"lockfileVersion": 3, "packages": {
        "": {"dependencies": {"app": "^1.0.0"}, "peerDependencies": {"base": "^2.0.0"}},
        "ui": {"name": "ui", "version": "1.0.0", "peerDependencies": {"base": ">=1"}},
        "node_modules/ui": {"resolved": "ui", "link": true},
        "node_modules/app": {"version": "1.0.0", "resolved": "https://registry.npmjs.org/app/-/app-1.0.0.tgz",
            "dependencies": {"base": "^2.1.0", "odd": "npm:base@^1"}, "optionalDependencies": {"gone": "1"}},
        "node_modules/plugin": {"version": "3.0.0", "resolved": "https://registry.npmjs.org/plugin/-/plugin-3.0.0.tgz",
            "dependencies": {"base": "~1.4.0"}, "peerDependencies": {"app": "0.x || 1.x"}},
        "node_modules/plugin/node_modules/base": {"version": "1.4.2",
            "resolved": "https://registry.npmjs.org/base/-/base-1.4.2.tgz"},
        "node_modules/odd": {"name": "base", "version": "1.4.2",
            "resolved": "https://registry.npmjs.org/base/-/base-1.4.2.tgz"},
        "node_modules/base": {"version": "2.1.0", "resolved": "https://registry.npmjs.org/base/-/base-2.1.0.tgz"}}}"#;
    let r = parsed(&[("web/package-lock.json", lock)]);
    let p = &r.projects[0];
    assert_eq!(
        needed(p),
        [
            "app 1.0.0 <- plugin 3.0.0: 0.x || 1.x (peer)",
            // Two copies of one version. Behind an alias stands no plain range.
            "base 1.4.2 <- app 1.0.0: -, plugin 3.0.0: ~1.4.0",
            "base 2.1.0 <- app 1.0.0: ^2.1.0, web/package.json: ^2.0.0 (peer), web/ui/package.json: >=1 (peer)",
            "plugin 3.0.0 <- ",
        ]
    );
    assert_eq!(p.direct(), 1, "a peer dependency makes none direct");
    let long = format!(
        r#""node_modules/plugin": {{"name": "{}", "#,
        "n".repeat(4096)
    );
    let r = parsed(&[(
        "web/package-lock.json",
        &lock.replace(r#""node_modules/plugin": {"#, &long),
    )]);
    assert!(needed(&r.projects[0]).contains(&"base 1.4.2 <- ?".to_string()));
    // A folder steward does not accept can hold one that needs any of them.
    let odd = lock.replace(
        r#""node_modules/plugin": {"#,
        r#""node_modules/a//b": {"version": "1.0.0"}, "node_modules/plugin": {"#,
    );
    let r = parsed(&[("web/package-lock.json", &odd)]);
    assert!(needed(&r.projects[0]).iter().all(|l| l.ends_with("<- ?")));
    let many: Vec<String> = (0..50_001).map(|n| format!("\"x{n}\": \"1\"")).collect();
    let many = lock.replace("\"base\": \"~1.4.0\"", &many.join(", "));
    let r = parsed(&[("web/package-lock.json", &many)]);
    assert!(needed(&r.projects[0]).iter().all(|l| l.ends_with("<- ?")));
    // pnpm's and Yarn's lock files are not read for it.
    let r = parsed(&[("pnpm-lock.yaml", &fixture("pnpm-v9.yaml"))]);
    assert!(needed(&r.projects[0]).iter().all(|l| l.ends_with("<- ?")));
}

#[test]
fn older_cargo_locks_and_one_crate_from_two_sources() {
    let r = parsed(&[
        ("a/Cargo.lock", &fixture("cargo-v3.lock.txt")),
        (
            "a/Cargo.toml",
            "[package]\nname = \"single\"\n[dependencies]\ntwin = \"1.0\"\n",
        ),
        ("b/Cargo.lock", &fixture("cargo-v1.lock.txt")),
        (
            "b/Cargo.toml",
            "[package]\nname = \"old\"\nversion = \"0.1.0\"\n[dependencies]\nlibc = \"0.2\"\n",
        ),
    ]);
    assert_eq!(left_out(&r), [""; 0]);
    assert_eq!(
        lines(&r.projects[0]),
        [
            "twin 1.0.0 Public a:normal:1.0",
            "twin 1.0.0 Git a:normal:1.0"
        ]
    );
    assert_eq!(r.projects[1].lock.as_ref().unwrap().version, "1 or 2");
    assert_eq!(r.projects[1].members, ["b"]);
    assert_eq!(
        lines(&r.projects[1]),
        ["cfg-if 1.0.4 Public", "libc 0.2.192 Public b:normal:0.2"]
    );
    holds_no_address(&r);
}

/// A library without a lock file: only what it declares, never a version and never public, since a
/// patch steward does not see can replace any of it. The workspace's own manifest declares nothing by
/// itself.
#[test]
fn cargo_manifests_without_a_lock_file() {
    let lost = "[package]\nname = \"p\"\n[dependencies]\nlost.workspace = true\n";
    let r = parsed(&[
        ("Cargo.toml", WORKSPACE),
        ("crates/app/Cargo.toml", APP),
        ("other/Cargo.toml", lost),
    ]);
    assert_eq!(left_out(&r), [""; 0]);
    assert!(r.projects.iter().all(|p| p.lock.is_none()));
    let dirs: Vec<&str> = r.projects.iter().map(|p| p.dir.as_str()).collect();
    assert_eq!(dirs, ["crates/app", "other"]);
    assert_eq!(
        lines(&r.projects[0]),
        [
            "acme-log - Registry crates/app:normal:3",
            "bitflags - Unnamed crates/app:normal:1.3 crates/app:normal:2",
            "demo-lib - Path crates/app:normal:-",
            "gitdep - Git crates/app:normal:-",
            "itoa - Unnamed crates/app:normal:1",
            "outside - Path crates/app:normal:-",
            "serde - Unnamed crates/app:normal:1 crates/app:build:1.0.100",
            "tempfile - Unnamed crates/app:dev:3",
        ]
    );
    assert_eq!(lines(&r.projects[1]), ["lost - Unnamed other:normal:-"]);
    holds_no_address(&r);
}

#[test]
fn the_recorded_npm_lock_package_by_package() {
    for version in ["3", "2"] {
        let text = fixture("npm-v3.json").replace(
            "\"lockfileVersion\": 3",
            &format!("\"lockfileVersion\": {version}"),
        );
        let r = parsed(&[
            ("package-lock.json", &text),
            (
                "package.json",
                r#"{"devDependencies": {"semver": "^7.6.0"}}"#,
            ),
        ]);
        assert_eq!(left_out(&r), [""; 0]);
        let [p] = r.projects.as_slice() else {
            panic!("the lock covers package.json: {:?}", r.projects)
        };
        assert_eq!(p.lock.as_ref().unwrap().version, version);
        assert_eq!(
            p.members,
            [".", "local-dir", "packages/app", "packages/util"]
        );
        assert_eq!(
            lines(p),
            [
                "@sindresorhus/is 4.6.0 Public packages/app:normal:^4.0.0",
                "fsevents 2.3.3 Public packages/app:optional:^2.3.3",
                "is-number 6.0.0 Public",
                "is-number 7.0.0 Git packages/app:normal:-",
                "is-odd 3.0.1 Public packages/app:normal:-",
                "ms 2.0.0 Public packages/app:normal:-",
                "ms 2.1.2 Public packages/util:normal:2.1.2",
                "ms 2.1.3 Public packages/app:normal:^2.1.3",
                "semver 7.8.6 Public .:dev:^7.6.0",
            ]
        );
        holds_no_address(&r);
    }
}

/// Only an address on registry.npmjs.org that names the package is public.
#[test]
fn npm_packages_that_may_be_private_are_never_public() {
    let r = parsed(&[("web/package-lock.json", &fixture("npm-private.json"))]);
    assert_eq!(
        left_out(&r),
        [
            "web/package-lock.json: entries left out for a name, a version or a folder steward does \
          not accept: 2"
        ]
    );
    assert_eq!(
        lines(&r.projects[0]),
        [
            "@acme/ui 2.1.0 Registry web:normal:^2.0.0",
            "@types/node 24.0.0 Public",
            "bundler 1.0.0 Public web:normal:1.0.0",
            "impostor 1.0.0 Url web:normal:1.0.0",
            "inside 5.0.0 Unnamed",
            "lookalike 1.0.0 Registry",
            "real 1.4.0 Public web:normal:-",
            "shared 0.4.0 Path web:normal:-",
            "tarball 1.0.0 Url web:normal:-",
            "unresolved 3.0.5 Unnamed web:normal:~3.0.0",
        ]
    );
    holds_no_address(&r);
}

#[test]
fn package_json_counts_only_without_a_lock_file_and_proves_nothing_public() {
    let manifest = r#"{
        "dependencies": {
            "plain": "^1.0.0", "tagged": "latest", "alias": "npm:@scope/real@^2.0.0",
            "short": "user/repo", "hub": "github:user/repo#semver:^1", "ssh": "git+ssh://git@x/y",
            "here": "file:../here", "ws": "workspace:*", "tar": "https://x.example/t.tgz?k=hunter2",
            "cat": "catalog:"
        },
        "devDependencies": {"plain": "1.x"},
        "peerDependencies": {"peer": "*"}
    }"#;
    let r = parsed(&[
        ("a/package.json", manifest),
        ("b/package.json", r#"{"name": "nothing-declared"}"#),
    ]);
    assert_eq!(left_out(&r), [""; 0]);
    let [p] = r.projects.as_slice() else {
        panic!("one declares something: {:?}", r.projects)
    };
    assert!(p.lock.is_none());
    assert_eq!(
        lines(p),
        [
            "@scope/real - Unnamed a:normal:-",
            "cat - Unnamed a:normal:-",
            "here - Path a:normal:-",
            "hub - Git a:normal:-",
            "plain - Unnamed a:normal:^1.0.0 a:dev:1.x",
            "short - Git a:normal:-",
            "ssh - Git a:normal:-",
            "tagged - Unnamed a:normal:latest",
            "tar - Url a:normal:-",
            "ws - Path a:normal:-",
        ]
    );
    holds_no_address(&r);
}

/// The private packages of an organization can be on npmjs.com, where their address looks like any
/// other, so the reading keeps the scopes of the repository's own packages, also of one that uses none.
#[test]
fn the_npm_scopes_of_the_repository_s_own_packages_are_kept() {
    let lock = |entries: &str| format!(r#"{{"lockfileVersion": 3, "packages": {{{entries}}}}}"#);
    let public = |name: &str| {
        let address = format!("https://registry.npmjs.org/{name}/-/x-1.0.0.tgz");
        format!(r#""node_modules/{name}": {{"version": "1.0.0", "resolved": "{address}"}}"#)
    };
    let types = public("@types/node");
    // The name of the top package, of a workspace, of its folder, of a link, and of a package from
    // another registry.
    for entries in [
        r#""": {"name": "@Acme/app"}"#,
        r#""": {}, "packages/a": {"name": "@acme/a"}"#,
        r#""": {}, "packages/@acme/a": {}"#,
        r#""": {}, "node_modules/@acme/a": {"resolved": "packages/a", "link": true}"#,
        r#""": {}, "node_modules/@acme/b": {"version": "1.0.0", "resolved": "https://npm.acme.example/@acme/b/-/b-1.0.0.tgz"}"#,
        r#""": {}, "../b": {"name": "@acme/b", "version": "1.0.0"}"#,
        r#""": {}, "../my_node_modules/b": {"name": "@acme/b", "version": "1.0.0"}"#,
        r#""": {}, "../b": {}, "../b/node_modules/@acme/c": {"version": "1.0.0", "resolved": "https://npm.acme.example/@acme/c/-/c-1.0.0.tgz"}"#,
        r#""": {}, "../..": {"name": "@acme/top"}"#,
    ] {
        let r = parsed(&[("package-lock.json", &lock(&format!("{entries}, {types}")))]);
        assert_eq!(r.own_scopes, ["@acme"], "{entries}");
        assert!(!r.scopes_unknown);
    }
    // Any package.json of the repository, with a lock file or not. What only looks like a scope is none.
    let r = parsed(&[
        (
            "a/package-lock.json",
            &lock(&format!(r#""": {{"name": "app"}}, {types}"#)),
        ),
        ("b/package.json", r#"{"name": "@Acme/b"}"#),
        ("c/package.json", r#"{"name": "@a b\u001b/c"}"#),
        ("d/package.json", r#"{"name": "plain"}"#),
    ]);
    assert_eq!(r.own_scopes, ["@acme"]);
    // A local folder that only the package.json names: yarn's lock file is not read.
    for folder in ["file:../ui", "D:/code/ui"] {
        let yarn =
            format!(r#"{{"dependencies": {{"@acme/ui": "{folder}", "@types/node": "^24.0.0"}}}}"#);
        assert_eq!(parsed(&[("package.json", &yarn)]).own_scopes, ["@acme"]);
    }
    // One that only stands in the place of another package, as Yarn, npm and pnpm write it.
    for exchanged in [
        r#""resolutions": {"**/@acme/ui": "file:../ui", "@types/node": "24.0.0"}"#,
        r#""overrides": {"web": {"@acme/ui": "file:../ui"}, "@types/node": "24.0.0"}"#,
        r#""overrides": {"@acme/ui@1": {".": "../ui", "@types/node": "24.0.0"}}"#,
        r#""pnpm": {"overrides": {"web@>1>@acme/ui@>=2": "link:../ui"}}"#,
        r#""overrides": {"@acme/ui@>=1.0.0": "exec:./ui.js"}"#,
        r#""resolutions": {"@acme/ui@npm:>=1.0.0": "C:ui"}"#,
        r#""devDependencies": {"ui": "file:../ui"}, "overrides": {"@acme/ui": "$ui"}"#,
    ] {
        let r = parsed(&[("package.json", &format!("{{{exchanged}}}"))]);
        assert_eq!(r.own_scopes, ["@acme"], "{exchanged}");
    }
    let hostile = format!(r#"{{"overrides": {{"{}/x": "."}}}}"#, "@".repeat(100_000));
    assert_eq!(parsed(&[("package.json", &hostile)]).own_scopes, [""; 0]);

    // pnpm's lock file has only the folders of the members.
    let pnpm = "lockfileVersion: '9.0'\nimporters:\n  .: {}\n  a: {}\n";
    let (top, a) = (
        ("package.json", r#"{"private": true}"#),
        ("a/package.json", "{}"),
    );
    let unknown = |files: &[(&str, &str)]| parsed(files).scopes_unknown;
    assert!(!unknown(&[("pnpm-lock.yaml", pnpm), top, a]));
    assert!(unknown(&[
        ("pnpm-lock.yaml", pnpm),
        top,
        ("a/package.json", "{damaged")
    ]));
    assert!(unknown(&[("pnpm-lock.yaml", pnpm), top]));
    let outside = format!("{pnpm}  ../b: {{}}\n");
    assert!(unknown(&[("pnpm-lock.yaml", &outside), top, a]));
    // A linked folder is named, a package of a named registry too.
    let linked = "lockfileVersion: '9.0'\nimporters:\n  .:\n    dependencies:\n      '@acme/x':\n        specifier: link:../x\n        version: link:../x\npackages:\n  '@work/y@work:1.0.0':\n    resolution: {integrity: sha512-AAAA, tarball: https://registry.npmjs.org/@work/y/-/y-1.0.0.tgz}\n";
    let r = parsed(&[("pnpm-lock.yaml", linked), top]);
    assert_eq!(
        (r.own_scopes, r.scopes_unknown),
        (vec!["@acme".into(), "@work".into()], false)
    );
    // A folder in the place of what only another package needs is under `overrides` alone.
    let exchanged =
        format!("{pnpm}overrides:\n  '@acme/ui': link:../ui\n  '@types/node': 24.0.0\n");
    assert_eq!(
        parsed(&[("pnpm-lock.yaml", &exchanged), top, a]).own_scopes,
        ["@acme"]
    );

    // A key that is an address names no registry: each is judged by where it leads.
    let entry = |address: &str, name: &str| {
        let address = format!("https://{address}/{name}/-/x-1.0.0.tgz");
        format!(
            "  '{name}@{address}':\n    resolution: {{tarball: {address}}}\n    version: 1.0.0\n"
        )
    };
    let (own, other) = (
        entry("npm.acme.example", "@acme/ui"),
        entry("files.example", "tool"),
    );
    let addresses = format!("lockfileVersion: '9.0'\npackages:\n{own}{other}");
    let r = parsed(&[("pnpm-lock.yaml", &addresses)]);
    assert_eq!(
        (r.own_scopes, r.scopes_unknown),
        (vec!["@acme".into()], false)
    );

    // Any file that could have named one, wherever it is.
    let good = lock(&format!(r#""": {{"name": "app"}}, {types}"#));
    let good = ("package-lock.json", good.as_str());
    assert!(!unknown(&[good]));
    for bad in [
        ("tools/package.json", "{damaged"),
        (
            "tools/package-lock.json",
            r#"{"lockfileVersion": 1, "dependencies": {}}"#,
        ),
        ("tools/pnpm-lock.yaml", "lockfileVersion: '6.0'"),
    ] {
        assert!(unknown(&[good, bad]), "{}", bad.0);
    }
    assert!(!unknown(&[good, ("tools/Cargo.toml", "damaged")]));
    let elsewhere = lock(r#""": {}, "D:/b": {}"#);
    assert!(unknown(&[("package-lock.json", &elsewhere)]));
}

/// A lock file lists what a folder beside the repository needs like what the repository needs itself.
#[test]
fn a_lock_file_that_covers_another_folder_says_so() {
    let covers = |files: &[(&str, &str)]| parsed(files).projects[0].covers_others;
    let public = "source = \"registry+https://github.com/rust-lang/crates.io-index\"";
    let cargo = |beside: &str| {
        format!(
            "version = 4\n[[package]]\nname = \"tool\"\nversion = \"0.1.0\"\n{beside}\
             [[package]]\nname = \"serde\"\nversion = \"1.0.0\"\n{public}\n"
        )
    };
    let beside = "[[package]]\nname = \"client-core\"\nversion = \"0.1.0\"\n";
    let tool = (
        "Cargo.toml",
        "[package]\nname = \"tool\"\nversion = \"0.1.0\"\n",
    );
    assert!(!covers(&[("Cargo.lock", &cargo("")), tool]));
    assert!(covers(&[("Cargo.lock", &cargo(beside)), tool]));
    // A crate of the repository with the same name and version is taken for it, but declares nothing of
    // what the lock file says it needs.
    let needs = format!("{beside}dependencies = [\"serde\"]\n");
    let twin = |declares: &str| {
        format!(
            "[package]\nname = \"client-core\"\nversion = \"0.1.0\"\n[dependencies]\n{declares}"
        )
    };
    let lock = cargo(&needs);
    let with = |twin: &str| covers(&[("Cargo.lock", &lock), tool, ("old/Cargo.toml", twin)]);
    assert!(with(&twin("")));
    assert!(!with(&twin("serde = \"1\"\n")));

    let npm = |entry: &str| {
        let entries = format!(r#""": {{}}, "node_modules/ms": {{"version": "2.0.0"}}{entry}"#);
        format!(r#"{{"lockfileVersion": 3, "packages": {{{entries}}}}}"#)
    };
    assert!(!covers(&[("package-lock.json", &npm(""))]));
    let tarball = r#", "node_modules/x": {"version": "1.0.0", "resolved": "file:../x-1.0.0.tgz"}"#;
    assert!(covers(&[("package-lock.json", &npm(tarball))]));
    for entry in [
        r#", "../client": {"version": "1.0.0"}"#,
        r#", "D:/client": {"version": "1.0.0"}"#,
        r#", "../client/node_modules/ms": {"version": "2.0.0", "resolved": "https://registry.npmjs.org/ms/-/ms-2.0.0.tgz"}"#,
    ] {
        let r = parsed(&[("package-lock.json", &npm(entry))]);
        assert!(r.projects[0].covers_others, "{entry}");
        assert!(
            !lines(&r.projects[0]).iter().any(|l| l.contains("Public")),
            "{entry}"
        );
    }

    let pnpm = |more: &str| format!("lockfileVersion: '9.0'\nimporters:\n  .: {{}}\n{more}");
    assert!(!covers(&[("pnpm-lock.yaml", &pnpm(""))]));
    assert!(covers(&[("pnpm-lock.yaml", &pnpm("  ../client: {}\n"))]));
    let file = "packages:\n  client@file:../client:\n    resolution: {directory: ../client, type: directory}\n    version: 1.0.0\n";
    assert!(covers(&[("pnpm-lock.yaml", &pnpm(file))]));
    // What a linked folder needs is not in the lock file.
    let linked = "    dependencies:\n      client:\n        specifier: link:../client\n        version: link:../client\n";
    let linked = format!("lockfileVersion: '9.0'\nimporters:\n  .:\n{linked}");
    assert!(!covers(&[("pnpm-lock.yaml", &linked)]));

    // Folders of the repository it covers, of which no package.json was read: another repository.
    let unread = |files: &[(&str, &str)]| parsed(files).projects[0].unread.clone();
    let lock =
        npm(r#", "libs/client": {}, "../shared": {}, "../shared/node_modules/@types/node": {}"#);
    let (web, client, shared) = (
        ("web/package.json", "{}"),
        ("web/libs/client/package.json", "{}"),
        ("shared/package.json", "{}"),
    );
    let lock = ("web/package-lock.json", lock.as_str());
    assert_eq!(unread(&[lock, web]), ["shared", "web/libs/client"]);
    let r = parsed(&[lock, web, client, shared]);
    assert!(r.projects[0].unread.is_empty() && !r.projects[0].covers_others);
    assert!(
        r.own_scopes.is_empty(),
        "a scope the folder uses is not its own"
    );
    let pnpm = pnpm("  libs/client: {}\n");
    let lock = ("pnpm-lock.yaml", pnpm.as_str());
    assert_eq!(unread(&[lock, ("package.json", "{}")]), ["libs/client"]);
}

/// A registry that serves packages without a scope too stands in for npm's, so a scope from there is not
/// the repository's own for that alone: `@types` would be private everywhere. Each is judged by itself.
#[test]
fn scopes_from_a_mirror_are_not_known_to_be_private() {
    let from = |registry: &str, name: &str| {
        let address = format!("{registry}/{name}/-/x-1.0.0.tgz");
        format!(r#""node_modules/{name}": {{"version": "1.0.0", "resolved": "{address}"}}"#)
    };
    let read = |entries: &[String]| {
        let lock = format!(
            r#"{{"lockfileVersion": 3, "packages": {{{}}}}}"#,
            entries.join(",")
        );
        let r = parsed(&[("package-lock.json", &lock), ("package.json", "{}")]);
        (r.own_scopes, r.scopes_unknown)
    };
    let (acme, types) = ("@acme/ui", "@types/node");
    let (own, npm) = ("https://npm.acme.example", "https://registry.npmjs.org");
    let learned = (vec!["@acme".to_string()], false);
    assert_eq!(read(&[from(own, acme), from(npm, types)]), learned);
    let mirror = ["ms", acme, types].map(|n| from("https://mirror.example/npm", n));
    assert_eq!(read(&mirror), (vec![], true));
    // GitHub's addresses have no `/-/`. npm's own, as old lock files have them, change nothing.
    let github = r#""node_modules/@acme/ui": {"version": "1.0.0", "resolved": "https://npm.pkg.github.com/download/@acme/ui/1.0.0/0a1b"}"#;
    for old in ["http://registry.npmjs.org", "https://registry.yarnpkg.com"] {
        let entries = [github.into(), from(old, "lodash"), from(old, types)];
        assert_eq!(read(&entries), learned, "{old}");
    }
    let encoded = r#""node_modules/@types/node": {"version": "1.0.0", "resolved": "http://registry.npmjs.org/@types%2fnode/-/node-1.0.0.tgz"}"#;
    assert_eq!(read(&[encoded.into()]), (vec![], false));
    // Two registries of one host, also when one has a package's name in its path.
    for (local, remote, name) in [
        (
            "https://acme.example/npm-local",
            "https://acme.example/npm-remote",
            "ms",
        ),
        ("https://acme.example", "https://acme.example/npm", "npm"),
    ] {
        let both = [from(local, acme), from(remote, name)];
        assert_eq!(read(&both), learned, "{remote}");
    }
}

/// pnpm does not say which registry a package came from, so none of these is public.
#[test]
fn the_recorded_pnpm_lock_package_by_package() {
    let r = parsed(&[
        ("pnpm-lock.yaml", &fixture("pnpm-v9.yaml")),
        (
            "packages/util/package.json",
            r#"{"dependencies": {"ms": "2.1.2"}}"#,
        ),
        ("tools/package.json", r#"{"dependencies": {"ms": "2.1.2"}}"#),
    ]);
    assert_eq!(left_out(&r), [""; 0]);
    let [p, tools] = r.projects.as_slice() else {
        panic!("the lock covers its importers only: {:?}", r.projects)
    };
    assert_eq!((tools.dir.as_str(), tools.manager), ("tools", Manager::Npm));
    assert_eq!(p.manager, Manager::Pnpm);
    assert_eq!(p.lock.as_ref().unwrap().version, "9.0");
    assert_eq!(p.members, [".", "packages/app", "packages/util"]);
    assert_eq!(
        lines(p),
        [
            "@sindresorhus/is 4.6.0 Unnamed packages/app:normal:^4.0.0",
            "fsevents 2.3.3 Unnamed packages/app:optional:^2.3.3",
            "is-number 6.0.0 Unnamed",
            "is-number 7.0.0 Git packages/app:normal:-",
            "is-odd 3.0.1 Unnamed packages/app:normal:-",
            "js-tokens 4.0.0 Unnamed",
            "local-dir - Path packages/app:normal:-",
            "loose-envify 1.4.0 Unnamed",
            "ms 2.0.0 Unnamed packages/app:normal:-",
            "ms 2.1.2 Unnamed packages/util:normal:2.1.2",
            "ms 2.1.3 Unnamed packages/app:normal:^2.1.3",
            "react 18.3.1 Unnamed packages/app:normal:18.3.1",
            "semver 7.8.6 Unnamed .:dev:-",
            "use-sync-external-store 1.2.0 Unnamed packages/app:normal:1.2.0",
            "uuid 3.4.0 Unnamed packages/app:normal:3.4.0",
        ]
    );
    holds_no_address(&r);
}

/// The project's document is the last one, and a key that names a registry, a tool or an address
/// is never public, whatever its tarball says.
#[test]
fn a_pnpm_lock_with_two_documents() {
    let r = parsed(&[("pnpm-lock.yaml", &fixture("pnpm-two-documents.yaml"))]);
    assert_eq!(left_out(&r), [""; 0]);
    assert_eq!(
        lines(&r.projects[0]),
        [
            "@acme/ui 2.1.0 Registry .:normal:^2.0.0",
            "address 1.0.0 Url .:normal:-",
            "elsewhere - Path .:normal:-",
            "internal 1.0.0 Registry .:normal:-",
            "node 24.0.0 Url .:normal:-",
            "shown 1.2.0 Public .:normal:^1.0.0",
        ]
    );
    holds_no_address(&r);
}

const PYPROJECT_LIB: &str = "[project]\nname = \"demo-lib\"\ndependencies = [\"certifi\"]\n";

#[test]
fn a_lock_file_of_uv_package_by_package() {
    let (lock, top) = (fixture("uv.lock.txt"), fixture("pyproject.toml.txt"));
    let files = [
        ("uv.lock", lock.as_str()),
        ("pyproject.toml", &top),
        ("packages/lib/pyproject.toml", PYPROJECT_LIB),
    ];
    let r = parsed(&files);
    let p = &r.projects[0];
    assert_eq!(
        (p.manager, p.lock_text()),
        (Manager::Uv, "uv.lock (format 1)".into())
    );
    assert_eq!(p.members, [".", "packages/lib"]);
    assert_eq!(
        lines(p),
        [
            "acme-secret 1.2.0 Registry .:normal:>=1",
            "certifi 2026.1.4 Public packages/lib:normal:*",
            "gitdep 1.0.0 Git .:normal:-",
            // Each version of a fork has the requirement that allows it.
            "numpy 2.0.2 Public .:normal:<2.1",
            "numpy 2.3.5 Public .:normal:>=2.1",
            "orjson 3.11.5 Public .:optional:~=3.10",
            "pysocks 1.7.1 Public",
            "pytest 8.4.2 Public .:dev:>=8,!=8.1.0",
            "requests 2.32.5 Public .:normal:>=2.31,<3",
            "ruff 0.14.10 Public .:dev:==0.14.*",
            "tarred 1.0.0 Url .:normal:-",
            "typing-extensions 4.15.0 Public .:normal:*",
        ]
    );
    assert!(!p.covers_others && p.unread.is_empty());
    assert_eq!((r.projects.len(), left_out(&r)), (1, vec![]));
    assert!(r.own_scopes.is_empty() && !r.scopes_unknown);
    holds_no_address(&r);
    let r = parsed(&files[..2]);
    assert_eq!(r.projects[0].unread, ["packages/lib"]);
}

/// What uv writes for folders and files, recorded for the first five.
#[test]
fn folders_in_a_lock_file_of_uv() {
    let one = |name: &str, source: &str| {
        format!("[[package]]\nname = \"{name}\"\nversion = \"1.0.0\"\nsource = {{ {source} }}\n")
    };
    let read = |source: &str| {
        let lock = format!(
            "version = 1\n{}{}",
            one("app", "virtual = \".\""),
            one("x", source)
        );
        parsed(&[
            ("a/uv.lock", &lock),
            ("a/pyproject.toml", ""),
            ("a/lib/pyproject.toml", ""),
        ])
    };
    for (source, members, covers, unread) in [
        ("editable = \"lib\"", &["a", "a/lib"][..], false, &[][..]),
        ("directory = \"lib\"", &["a", "a/lib"], false, &[]),
        (
            "virtual = \"other\"",
            &["a", "a/other"],
            false,
            &["a/other"],
        ),
        ("editable = \"../lib\"", &["a", "lib"], false, &["lib"]),
        ("editable = \"../../beside\"", &["a"], true, &[]),
        ("directory = \"/abs\"", &["a"], true, &[]),
        ("directory = \"C:\\\\x\"", &["a"], true, &[]),
        ("path = \"x-1.0.0.whl\"", &["a"], true, &[]),
    ] {
        let r = read(source);
        let p = &r.projects[0];
        assert_eq!(p.members, members, "{source}");
        assert_eq!(p.covers_others, covers, "{source}");
        assert_eq!(p.unread, unread, "{source}");
        let outside: &[&str] = if covers { &["x 1.0.0 Path"] } else { &[] };
        assert_eq!(lines(p), outside, "{source}");
        assert!(!format!("{r:?}").contains("beside"));
    }
}

/// uv names the index of every package, and only its own way to write PyPI counts.
#[test]
fn only_pypi_with_files_of_pypi_is_public_in_a_lock_file_of_uv() {
    let good = "sdist = { url = \"https://files.pythonhosted.org/packages/x-1.tar.gz\" }";
    for (source, files, origin) in [
        (
            "registry = \"https://pypi.org/simple\"",
            good,
            Origin::Public,
        ),
        ("registry = \"https://pypi.org/simple\"", "", Origin::Public),
        (
            "registry = \"https://pypi.org/simple/\"",
            good,
            Origin::Registry,
        ),
        (
            "registry = \"http://pypi.org/simple\"",
            good,
            Origin::Registry,
        ),
        (
            "registry = \"https://pypi.org.acme.example/simple\"",
            good,
            Origin::Registry,
        ),
        ("registry = \"../wheels\"", "", Origin::Registry),
        ("registry = 1", good, Origin::Registry),
        (
            "registry = \"https://pypi.org/simple\"",
            "wheels = [{ url = \"https://files.pythonhosted.org/x.whl\" }, { url = \"https://acme.example/x.whl\" }]",
            Origin::Url,
        ),
        (
            "registry = \"https://pypi.org/simple\"",
            "sdist = { url = \"https://files.pythonhosted.org.acme.example/x.tar.gz\" }",
            Origin::Url,
        ),
        (
            "registry = \"https://pypi.org/simple\"",
            "sdist = { path = \"x.tar.gz\" }",
            Origin::Url,
        ),
        (
            "registry = \"https://pypi.org/simple\"",
            "sdist = { url = \"https://files.pythonhosted.org/x\", path = \"x.tar.gz\" }",
            Origin::Url,
        ),
        (
            "registry = \"https://pypi.org/simple\"",
            "sdist = [{ url = \"https://acme.example/x.tar.gz\" }]",
            Origin::Url,
        ),
        (
            "registry = \"https://pypi.org/simple\"",
            "wheels = { url = \"https://acme.example/x.whl\" }",
            Origin::Url,
        ),
        (
            "registry = \"https://pypi.org/simple\"",
            "wheels = [\"https://files.pythonhosted.org/x.whl\"]",
            Origin::Url,
        ),
        (
            "registry = \"https://pypi.org/simple\", path = \"x.whl\"",
            good,
            Origin::Unnamed,
        ),
        (
            "registry = \"https://pypi.org/simple\", url = \"https://acme.example/x.whl\"",
            good,
            Origin::Unnamed,
        ),
        (
            "url = \"https://acme.example/x.zip\", subdirectory = \"x\"",
            "",
            Origin::Url,
        ),
        ("git = \"https://a.example/x?rev=1#1\"", "", Origin::Git),
        (
            "url = \"https://files.pythonhosted.org/x.whl\"",
            good,
            Origin::Url,
        ),
        ("something = \"new\"", good, Origin::Unnamed),
    ] {
        let lock = format!(
            "version = 1\n[[package]]\nname = \"x\"\nversion = \"1.0.0\"\nsource = {{ {source} }}\n{files}\n"
        );
        let r = parsed(&[("uv.lock", &lock), ("pyproject.toml", "")]);
        assert_eq!(r.projects[0].packages[0].origin, origin, "{source} {files}");
        // An index the project puts in the place of PyPI answers under its name.
        if origin == Origin::Public {
            let proxy =
                "[[tool.uv.proxy-index]]\nname = \"m\"\nproxy-for = \"https://pypi.org/simple\"\n";
            let r = parsed(&[("uv.lock", &lock), ("pyproject.toml", proxy)]);
            assert_eq!(r.projects[0].packages[0].origin, Origin::Unnamed);
        }
    }
}

#[test]
fn a_lock_file_of_poetry_package_by_package() {
    let lock = fixture("poetry.lock.txt");
    let top = r#"
[project]
name = "app"
dependencies = ["Typing.Extensions (>=4.1)", "tarred @ https://hunter2@acme.example/tarred.tar.gz"]
[project.optional-dependencies]
web = ["requests (>=2.31,<3)"]
[tool.poetry.dependencies]
python = "^3.9"
Jinja2 = "^3.1"
acme_secret = { version = "^1.2", source = "acme" }
beside = { path = "../../beside", develop = true }
gitdep = { git = "https://x:hunter2@git.acme.example/gitdep.git" }
[tool.poetry.group.dev.dependencies]
pytest = [{ version = "~8.4", python = ">=3.10" }, { version = "8.3.*", python = "<3.10" }]
"#;
    let r = parsed(&[("a/b/poetry.lock", &lock), ("a/b/pyproject.toml", top)]);
    let p = &r.projects[0];
    assert_eq!(
        (p.manager, p.lock_text()),
        (Manager::Poetry, "a/b/poetry.lock (format 2.1)".into())
    );
    assert_eq!(p.members, ["a/b"]);
    assert_eq!(
        lines(p),
        [
            "acme-secret 1.2.0 Registry a/b:normal:^1.2",
            "beside 0.1.0 Path a/b:normal:-",
            "certifi 2026.1.4 Unnamed",
            "gitdep 1.0.0 Git a/b:normal:-",
            "jinja2 3.1.6 Unnamed a/b:normal:^3.1",
            "pytest 8.4.2 Unnamed a/b:dev:~8.4",
            "requests 2.32.5 Unnamed a/b:optional:>=2.31,<3",
            "tarred 1.0.0 Url a/b:normal:-",
            "typing-extensions 4.15.0 Unnamed a/b:normal:>=4.1",
        ]
    );
    // `../../beside` is at the top of the repository.
    assert_eq!(
        (p.covers_others, &p.unread[..]),
        (false, &["beside".to_string()][..])
    );
    holds_no_address(&r);

    let r = parsed(&[("poetry.lock", &lock)]);
    let p = &r.projects[0];
    assert!(p.covers_others && p.unread == ["."] && p.direct() == 0);
    let note =
        "poetry.lock: what the project asks for itself, since no pyproject.toml beside it was read";
    assert_eq!(left_out(&r), [note]);
    assert!(!r.scopes_unknown && !r.module_owners_unknown);
}

/// Recorded from uv, which can write the standard's format too.
#[test]
fn a_pylock_file_package_by_package() {
    let (lock, top) = (fixture("pylock.toml.txt"), fixture("pyproject.toml.txt"));
    let files = [
        ("pylock.toml", lock.as_str()),
        ("pyproject.toml", &top),
        ("packages/lib/pyproject.toml", PYPROJECT_LIB),
    ];
    let r = parsed(&files);
    let p = &r.projects[0];
    assert_eq!(
        (p.manager, p.lock_text()),
        (Manager::Python, "pylock.toml (format 1.0)".into())
    );
    let all = lines(p);
    assert_eq!(all.len(), 13);
    for line in [
        "acme-secret 1.2.0 Registry .:normal:>=1",
        "certifi 2026.1.4 Public",
        "demo-lib - Path .:normal:*",
        "gitdep 1.0.0 Git .:normal:*",
        "numpy 2.0.2 Public .:normal:<2.1",
        "numpy 2.3.5 Public .:normal:>=2.1",
        "ruff 0.14.10 Public .:dev:==0.14.*",
        "tarred 1.0.0 Url .:normal:*",
        "typing-extensions 4.15.0 Public .:normal:*",
    ] {
        assert!(all.contains(&line.to_string()), "{line}: {all:?}");
    }
    assert!(!p.covers_others && p.unread.is_empty());
    holds_no_address(&r);
    // The member is a project of its own then, since this file does not say what it asks for.
    assert_eq!(
        lines(&r.projects[1]),
        ["certifi - Unnamed packages/lib:normal:*"]
    );

    for (fields, origin) in [
        ("index = \"https://pypi.org/simple/\"", Origin::Public),
        (
            "index = \"https://pypi.org/simple\"\nwheels = [{ path = \"x.whl\" }]",
            Origin::Url,
        ),
        ("index = \"https://pypi.org/simple//\"", Origin::Registry),
        (
            "index = \"https://test.pypi.org/simple/\"",
            Origin::Registry,
        ),
        (
            "wheels = [{ url = \"https://files.pythonhosted.org/x.whl\" }]",
            Origin::Unnamed,
        ),
        (
            "index = \"https://pypi.org/simple\"\nvcs = { type = \"git\" }",
            Origin::Git,
        ),
        (
            "index = \"https://pypi.org/simple\"\ndirectory = { path = \"x\" }",
            Origin::Path,
        ),
        (
            "index = \"https://pypi.org/simple\"\narchive = { url = \"https://a.example/x\" }",
            Origin::Url,
        ),
        (
            "index = \"https://pypi.org/simple\"\narchive = { path = \"x.zip\" }",
            Origin::Path,
        ),
    ] {
        let lock = format!(
            "lock-version = \"1.0\"\n[[packages]]\nname = \"x\"\nversion = \"1\"\n{fields}\n[[packages]]\nname = \"me\"\ndirectory = {{ path = \".\" }}\n"
        );
        let r = parsed(&[("pylock.toml", &lock), ("pyproject.toml", "")]);
        let all: Vec<_> = r.projects[0]
            .packages
            .iter()
            .map(|p| (p.name.as_str(), p.origin))
            .collect();
        assert_eq!(all, [("x", origin)], "{fields}");
        // A wheel on this computer brings what it needs along too.
        let other = origin == Origin::Path || fields.contains("path = \"x.whl\"");
        let p = &r.projects[0];
        assert_eq!(p.covers_others || !p.unread.is_empty(), other, "{fields}");
    }
}

/// What a `pyproject.toml` declares, without a lock file and as it counts for one.
#[test]
fn what_a_python_project_declares() {
    let top = r#"
[project]
dependencies = [
    "a", "B_b.C >= 1.0 , < 2 ; python_version < '3.9'", "d[x,y]==1.*", "e (~=1.4)", "f @ git+https://hunter2@x/f",
    "g @ file:///home/hunter2/g", "h @ https://hunter2@acme.example/h.whl ; sys_platform == 'win32'", "i>=1,<2,!=1.5",
    "", "@x", "j>=1 'hunter2'", 7,
]
[project.optional-dependencies]
z = ["k<3"]
[dependency-groups]
dev = ["l", { include-group = "z" }]
[tool.uv]
dev-dependencies = ["m===1.0"]
[tool.poetry.dependencies]
python = "^3.9"
n = "^1.2 || ^2"
o = { version = "~1", optional = true }
p = { url = "https://hunter2@acme.example/p.whl" }
q = {}
[tool.poetry.dev-dependencies]
r = "*"
"#;
    let r = parsed(&[("pyproject.toml", top)]);
    let p = &r.projects[0];
    assert_eq!((p.manager, p.lock.is_none()), (Manager::Python, true));
    assert_eq!(
        lines(p),
        [
            "a - Unnamed .:normal:*",
            "b-b-c - Unnamed .:normal:>= 1.0 , < 2",
            "d - Unnamed .:normal:==1.*",
            "e - Unnamed .:normal:~=1.4",
            "f - Git .:normal:-",
            "g - Path .:normal:-",
            "h - Url .:normal:-",
            "i - Unnamed .:normal:>=1,<2,!=1.5",
            // What is no requirement is not kept.
            "j - Unnamed .:normal:-",
            "k - Unnamed .:optional:<3",
            "l - Unnamed .:dev:*",
            "m - Unnamed .:dev:===1.0",
            "n - Unnamed .:normal:^1.2 || ^2",
            "o - Unnamed .:optional:~1",
            "p - Url .:normal:-",
            "q - Unnamed .:normal:*",
            "r - Unnamed .:dev:*",
        ]
    );
    assert!(!serde_json::to_string(&r).unwrap().contains("hunter2"));
    assert!(
        parsed(&[("pyproject.toml", "[tool.black]\n")])
            .projects
            .is_empty()
    );
}

/// A lock file and a manifest of different states: what is asked for is told, though the locked version is outside it.
#[test]
fn a_requirement_that_does_not_fit_the_locked_version_is_kept() {
    let lock = "[[package]]\nname = \"a\"\nversion = \"2.1\"\n[metadata]\nlock-version = \"2.1\"\n";
    let top = "[tool.poetry.dependencies]\na = \"^1.0\"\n";
    let r = parsed(&[("poetry.lock", lock), ("pyproject.toml", top)]);
    assert_eq!(lines(&r.projects[0]), ["a 2.1 Unnamed .:normal:^1.0"]);
}

/// Three lock files in one folder are three projects, each with its own packages.
#[test]
fn the_lock_files_of_several_python_tools_are_not_mixed() {
    let uv = "version = 1\n[[package]]\nname = \"a\"\nversion = \"1.1\"\nsource = { registry = \"https://pypi.org/simple\" }\n";
    let poetry =
        "[[package]]\nname = \"a\"\nversion = \"1.2\"\n[metadata]\nlock-version = \"1.1\"\n";
    let pylock = "lock-version = \"1.0\"\n[[packages]]\nname = \"a\"\nversion = \"1.3\"\n";
    let r = parsed(&[
        ("uv.lock", uv),
        ("poetry.lock", poetry),
        ("pylock.toml", pylock),
        ("pyproject.toml", "[project]\ndependencies = [\"a>=1\"]\n"),
    ]);
    let all: Vec<_> = r.projects.iter().map(|p| (p.manager, lines(p))).collect();
    assert_eq!(
        all,
        [
            (
                Manager::Poetry,
                vec!["a 1.2 Unnamed .:normal:>=1".to_string()]
            ),
            (
                Manager::Python,
                vec!["a 1.3 Unnamed .:normal:>=1".to_string()]
            ),
            // uv writes down what a project asks for itself, and here it is not in its file.
            (Manager::Uv, vec!["a 1.1 Public".to_string()]),
        ]
    );
}

const YARN_TOP: &str = r#"{"name": "@acme/app", "private": true,
    "workspaces": {"packages": ["packages/web", "./packages/ol*/", "!packages/web"], "nohoist": ["**/x"]},
    "dependencies": {"lodash": "^4.17.0", "left-pad2": "npm:left-pad@1.1.0", "@acme/priv": "^1.0.0",
        "gitdep": "git+https://hunter2@git.acme.example/gitdep.git#main", "hub": "acme/hub",
        "tarred": "https://hunter2:x@acme.example/tarred.tgz?token=hunter2", "mine": "file:../mine",
        "@acme/web": "1.0.0", "other-name": "^1.0.0", "similar": "^1.0.0", "mirrored": "^1.0.0"},
    "devDependencies": {"@types/node": "*"},
    "optionalDependencies": {"@ghub/pkg": "1.0.0"},
    "resolutions": {"**/lodash": "3.10.1"}}"#;
const YARN_WEB: &str = r#"{"name": "@acme/web", "version": "1.0.0", "dependencies": {"lodash": "^4.17.4",
    "@types/node": "^22.0.0", "js-tokens": "^3.0.0 || ^4.0.0"}, "peerDependencies": {"left-pad2": "1"}}"#;

#[test]
fn a_lock_file_of_yarn_1_package_by_package() {
    let lock = fixture("yarn-v1.lock.txt");
    let files = [
        ("yarn.lock", lock.as_str()),
        ("package.json", YARN_TOP),
        ("packages/web/package.json", YARN_WEB),
        (
            "packages/old/package.json",
            r#"{"dependencies": {"alone": "1"}}"#,
        ),
    ];
    let r = parsed(&files);
    let p = &r.projects[0];
    assert_eq!(
        (p.manager, p.lock_text()),
        (Manager::YarnClassic, "yarn.lock (format 1)".into())
    );
    // Yarn 1 has no pattern that leaves out.
    assert_eq!(p.members, [".", "packages/old", "packages/web"]);
    assert_eq!(
        lines(p),
        [
            "@acme/priv 1.2.0 Registry .:normal:^1.0.0",
            "@ghub/pkg 1.0.0 Registry .:optional:1.0.0",
            "@types/node 22.1.0 Public .:dev:* packages/web:normal:^22.0.0",
            "delayed-stream 1.0.0 Public",
            "gitdep 0.3.0 Git .:normal:-",
            "hub 2.0.0 Git .:normal:-",
            "js-tokens 4.0.0 Public packages/web:normal:^3.0.0 || ^4.0.0",
            "left-pad 1.1.0 Public .:normal:-",
            // Only the folder beside the repository and `resolutions` ask for it.
            "lodash 3.10.1 Public",
            "lodash 4.17.21 Public .:normal:^4.17.0 packages/web:normal:^4.17.4",
            "mine 0.0.0 Path .:normal:-",
            // A folder of files stands in for the registry.
            "mirrored 1.0.0 Unnamed .:normal:^1.0.0",
            "other-name 1.0.0 Url .:normal:^1.0.0",
            "similar 1.0.0 Registry .:normal:^1.0.0",
            "tarred 5.0.0 Url .:normal:-",
            "undici-types 6.13.0 Public",
        ]
    );
    assert!(
        p.covers_others,
        "what the local folder needs is in the file too"
    );
    assert_eq!(r.projects.len(), 1);
    assert_eq!(left_out(&r), [""; 0]);
    assert_eq!(r.own_scopes, ["@acme", "@ghub"]);
    assert!(
        !r.scopes_unknown,
        "everything in the file is asked for by somebody"
    );
    let json = serde_json::to_string(&r).unwrap();
    for bad in [
        "hunter2",
        "://",
        "acme.example",
        "secret-name",
        "sha512",
        "../",
    ] {
        assert!(!json.contains(bad), "{bad} in {json}");
    }

    // Without the package.json of a member nobody asks for js-tokens, so someone is missing.
    let r = parsed(&[files[0], files[1], files[3]]);
    assert!(r.projects[0].covers_others && r.scopes_unknown);
}

/// Yarn 1 does not write down which folders a lock file covers. One steward did not read shows by what only it
/// asks for.
#[test]
fn a_member_yarn_1_does_not_name_shows_by_what_it_asks_for() {
    let lock = |keys: &str| {
        let entry = |key: &str| {
            let name = &key[..key.rfind('@').unwrap()];
            let address = format!("https://registry.yarnpkg.com/{name}/-/{name}-1.0.0.tgz#11");
            format!("{key}:\n  version \"1.0.0\"\n  resolved \"{address}\"\n")
        };
        let entries: Vec<String> = keys.split(' ').map(entry).collect();
        format!("# yarn lockfile v1\n\n{}", entries.join("\n"))
    };
    let top = r#"{"workspaces": ["libs/**", "apps/*-web"], "dependencies": {"a": "^1"}}"#;
    let one = r#"{"dependencies": {"b": "^1"}}"#;
    for (keys, folder, complete) in [
        ("a@^1", None, true),
        ("a@^1 b@^1", Some("libs/x"), true),
        ("a@^1 b@^1", Some("libs/deep/x"), true),
        ("a@^1 b@^1", Some("apps/shop-web"), true),
        ("a@^1 b@^1", Some("apps/web"), false),
        ("a@^1 b@^1", Some("apps/x/shop-web"), false),
        ("a@^1 b@^1", None, false),
        // The same name, asked for in another way.
        ("a@^1 a@^2", None, false),
    ] {
        let file = format!("{}/package.json", folder.unwrap_or("none"));
        let lock = lock(keys);
        let mut files = vec![("yarn.lock", lock.as_str()), ("package.json", top)];
        if folder.is_some() {
            files.push((&file, one));
        }
        let r = parsed(&files);
        let p = r
            .projects
            .iter()
            .find(|p| p.manager == Manager::YarnClassic)
            .unwrap();
        assert_eq!(p.covers_others, !complete, "{keys} {folder:?}");
        assert_eq!(r.scopes_unknown, !complete, "{keys} {folder:?}");
    }
    // Two that need each other, and nobody else asks for them.
    let circle = "# yarn lockfile v1\n\na@^1:\n  version \"1.0.0\"\n\nx@^1:\n  version \"1.0.0\"\n  dependencies:\n    \
                  y \"^1\"\n\ny@^1:\n  version \"1.0.0\"\n  dependencies:\n    x \"^1\"\n";
    let r = parsed(&[("yarn.lock", circle), ("package.json", top)]);
    assert!(r.projects[0].covers_others && r.scopes_unknown);
    // Not even the lock file's own package.json.
    let r = parsed(&[("yarn.lock", &lock("a@^1"))]);
    assert!(r.projects[0].covers_others && r.projects[0].members.is_empty());
}

#[test]
fn a_lock_file_of_yarn_4_package_by_package() {
    let lock = fixture("yarn-v8.yaml");
    let top = r#"{"name": "@acme/app", "dependencies": {"typescript": "^5.4.0", "pem": "dexus/pem"},
        "devDependencies": {"@types/node": "^22.0.0", "got": "11.8.2"},
        "optionalDependencies": {"esbuild": "npm:esbuild-wasm@^0.23.0"}}"#;
    let files = [
        ("yarn.lock", lock.as_str()),
        ("package.json", top),
        ("packages/lib/package.json", r#"{"name": "@acme/lib"}"#),
    ];
    let r = parsed(&files);
    let p = &r.projects[0];
    assert_eq!(
        (p.manager, p.lock_text()),
        (Manager::Yarn, "yarn.lock (format 8)".into())
    );
    assert_eq!(p.members, [".", "packages/lib"]);
    assert_eq!(
        lines(p),
        [
            "@corp/ui 2.1.0 Registry .:normal:^2.0.0",
            "@types/node 22.1.0 Unnamed .:dev:^22.0.0",
            "beside 0.1.0 Path packages/lib:normal:-",
            "esbuild-wasm 0.23.0 Unnamed .:optional:-",
            // The patched one and the one it patches are one package.
            "got 11.8.2 Unnamed .:dev:-",
            "lodash 4.17.21 Unnamed packages/lib:normal:^4.17.0",
            "pem 1.14.5 Git .:normal:-",
            "tarred 5.0.0 Url .:normal:-",
            "typescript 5.4.5 Unnamed .:normal:^5.4.0",
            "undici-types 6.13.0 Unnamed",
        ]
    );
    assert!(p.covers_others, "the folder beside the repository");
    assert_eq!(p.unread, [""; 0]);
    assert_eq!(r.own_scopes, ["@acme", "@corp"]);
    // The package in that folder can have another name than the project gives it.
    assert!(r.scopes_unknown);
    assert_eq!((r.projects.len(), left_out(&r)), (1, vec![]));
    let json = serde_json::to_string(&r).unwrap();
    for bad in ["hunter2", "://", "acme.example", "github", "1111", "../"] {
        assert!(!json.contains(bad), "{bad} in {json}");
    }

    let r = parsed(&files[..2]);
    assert_eq!(r.projects[0].unread, ["packages/lib"]);
    // Up to format 6 only the keys have `npm:`.
    let old = "__metadata:\n  version: 6\n\n\"a@npm:^1.0.0\":\n  version: 1.2.0\n  resolution: \"a@npm:1.2.0\"\n\n\
               \"app@workspace:.\":\n  version: 0.0.0-use.local\n  resolution: \"app@workspace:.\"\n  \
               dependencies:\n    a: ^1.0.0\n";
    let r = parsed(&[("x/yarn.lock", old), ("x/package.json", "{}")]);
    assert_eq!(lines(&r.projects[0]), ["a 1.2.0 Unnamed x:normal:^1.0.0"]);
    assert!(!r.projects[0].covers_others);
}

/// The names and scopes a lock file of Yarn 1 gives away about folders and other registries.
#[test]
fn scopes_only_a_lock_file_of_yarn_1_knows() {
    let read = |entries: &str, wants: &str| {
        let lock = format!("# yarn lockfile v1\n\n{entries}");
        parsed(&[
            ("yarn.lock", &lock),
            (
                "package.json",
                &format!(r#"{{"dependencies": {{{wants}}}}}"#),
            ),
        ])
    };
    // The folder's own name, and the one the project gives it.
    let mine = "\"@app/mine@file:../mine\":\n  name \"@acme/mine\"\n  version \"0.0.0\"\n";
    let r = read(mine, r#""@app/mine": "file:../mine""#);
    assert_eq!(r.own_scopes, ["@acme", "@app"]);
    assert_eq!(lines(&r.projects[0]), ["@acme/mine 0.0.0 Path .:normal:-"]);
    assert!(!r.scopes_unknown);
    // One file under two names: Yarn 1 writes one entry for both.
    let two =
        "\"a@file:./m.tgz\", \"@app/b@file:./m.tgz\":\n  name \"@acme/m\"\n  version \"1.0.0\"\n";
    let r = read(two, r#""a": "file:./m.tgz", "@app/b": "file:./m.tgz""#);
    assert_eq!(r.own_scopes, ["@acme", "@app"]);
    // Only `resolutions` puts the folder there, and no `package.json` names its scope.
    let lock = format!("# yarn lockfile v1\n\n{mine}");
    let top = r#"{"resolutions": {"@app/mine": "file:../mine"}}"#;
    let r = parsed(&[("yarn.lock", &lock), ("package.json", top)]);
    assert_eq!(r.own_scopes, ["@acme", "@app"]);
    // Yarn 1 does not look at what a link leads to.
    let link = "\"mine@link:../mine\":\n  version \"0.0.0\"\n  uid \"\"\n";
    assert!(read(link, r#""mine": "link:../mine""#).scopes_unknown);
    // Another registry, whatever its addresses look like. One that serves names without a scope too stands in for npm's.
    let entry = |name: &str, address: &str| {
        format!("\"{name}@^1\":\n  version \"1.0.0\"\n  resolved \"{address}\"\n\n")
    };
    // `name` can be the alias of two names. The address and the pattern say what it is.
    let alias = "\"ui@npm:@corp/ui@^1\", \"@corp/ui@^1\":\n  name ui\n  version \"1.0.0\"\n  \
                 resolved \"https://npm.acme.example/@corp/ui/-/ui-1.0.0.tgz\"\n";
    let r = read(alias, r#""ui": "npm:@corp/ui@^1", "@corp/ui": "^1""#);
    assert_eq!(r.own_scopes, ["@corp"]);
    let alias = "\"width-cjs@npm:width@^4.2.0\", width@^4.1.0:\n  name width-cjs\n  version \"4.2.3\"\n  \
                 resolved \"https://registry.yarnpkg.com/width/-/width-4.2.3.tgz\"\n";
    let r = read(
        alias,
        r#""width": "^4.1.0", "width-cjs": "npm:width@^4.2.0""#,
    );
    assert_eq!(
        lines(&r.projects[0]),
        ["width 4.2.3 Public .:normal:- .:normal:^4.1.0"]
    );
    let odd = entry(
        "@corp/ui",
        "https://files.acme.example/ui.tgz?token=hunter2",
    );
    let r = read(&odd, r#""@corp/ui": "^1""#);
    assert_eq!(
        (&r.own_scopes[..], r.scopes_unknown),
        (&["@corp".to_string()][..], false)
    );
    assert_eq!(
        lines(&r.projects[0]),
        ["@corp/ui 1.0.0 Registry .:normal:^1"]
    );
    let both = odd + &entry("plain", "https://files.acme.example/plain.tgz");
    let r = read(&both, r#""@corp/ui": "^1", "plain": "^1""#);
    assert!(r.own_scopes.is_empty() && r.scopes_unknown);
    // One entry for two packages is nothing Yarn writes.
    let two = "a@^1, b@^1:\n  version \"1.0.0\"\n  resolved \"https://registry.yarnpkg.com/a/-/a-1.0.0.tgz\"\n";
    let r = read(two, r#""a": "^1", "b": "^1""#);
    assert!(r.projects[0].packages.is_empty() && r.projects[0].covers_others);
    assert!(r.scopes_unknown && left_out(&r)[0].ends_with("does not accept: 1"));
}

/// A key of Yarn 2 and later can differ from what the member writes. The package is a direct one all the same.
#[test]
fn a_direct_package_of_yarn_4_is_found_under_a_changed_key() {
    let lock = |needs: &str, entries: &[(&str, &str)]| {
        let entries: String = entries
            .iter()
            .map(|(k, r)| format!("\"{k}\":\n  version: 1.0.0\n  resolution: \"{r}\"\n\n"))
            .collect();
        format!(
            "__metadata:\n  version: 008\n\n{entries}\"app@workspace:.\":\n  version: 0.0.0-use.local\n  \
             resolution: \"app@workspace:.\"\n  dependencies:\n    {needs}\n"
        )
    };
    let direct = |needs: &str, entries: &[(&str, &str)]| -> Vec<String> {
        let r = parsed(&[("yarn.lock", &lock(needs, entries)), ("package.json", "{}")]);
        assert_eq!(
            r.projects[0].lock.as_ref().unwrap().version,
            "8",
            "as a number"
        );
        let used = r.projects[0]
            .packages
            .iter()
            .filter(|p| !p.used_by.is_empty());
        used.map(|p| format!("{} {}", p.name, p.version.as_deref().unwrap()))
            .collect()
    };
    // `resolutions`, a patch in the project's folder, a catalog.
    for (needs, key, resolution) in [
        ("got: \"npm:^11\"", "got@npm:11.8.0", "got@npm:11.8.0"),
        (
            "got: \"patch:got@npm%3A11.8.2#./got.patch\"",
            "got@patch:got@npm%3A11.8.2#./got.patch::locator=app%40workspace%3A.",
            "got@patch:got@npm%3A11.8.2#./got.patch::version=11.8.2&hash=1&locator=app%40workspace%3A.",
        ),
        ("got: \"catalog:\"", "got@npm:^11", "got@npm:11.8.0"),
    ] {
        assert_eq!(direct(needs, &[(key, resolution)]).len(), 1, "{needs}");
    }
    // The patched one and the one it patches are one package.
    let patched = [
        ("got@npm:11.8.2", "got@npm:11.8.2"),
        (
            "got@patch:got@npm%3A11.8.2#~/a.patch",
            "got@patch:got@npm%3A11.8.2#~/a.patch::version=11.8.2&hash=1",
        ),
    ];
    assert_eq!(direct("got: \"npm:^11\"", &patched), ["got 11.8.2"]);
    // A workspace, or an entry steward cannot use, can be the one that is meant.
    for other in ["got@workspace:packages/got", "got@npm:?"] {
        let two = [("got@npm:2.0.0", "got@npm:2.0.0"), (other, other)];
        assert_eq!(direct("got: \"npm:^1\"", &two), [""; 0], "{other}");
    }
    // The form of keys up to format 6, with two of the name.
    let old = [
        ("got@npm:^11.0.0", "got@npm:11.8.0"),
        ("got@npm:^10.0.0", "got@npm:10.0.0"),
    ];
    assert_eq!(direct("got: ^10.0.0", &old), ["got 10.0.0"]);
    // With two of the name nobody can say which.
    let two = [
        ("got@npm:11.8.0", "got@npm:11.8.0"),
        ("got@npm:^10", "got@npm:10.0.0"),
    ];
    assert_eq!(direct("got: \"npm:^11\"", &two), [""; 0]);
    assert_eq!(direct("got: \"npm:^10\"", &two), ["got 10.0.0"]);
}

/// Only `npm:` with a version and nothing behind it is a package of the registry that is set.
#[test]
fn what_yarn_4_writes_is_a_package_of_the_registry_in_one_form_only() {
    for (resolution, origin) in [
        ("x@npm:1.0.0", Some(Origin::Unnamed)),
        ("x@npm:1.0.0::", Some(Origin::Url)),
        ("x@npm:1.0.0::version=1.0.0", Some(Origin::Url)),
        (
            "x@npm:1.0.0::__archiveUrl=https%3A%2F%2Fregistry.npmjs.org%2Fx%2F-%2Fx-1.0.0.tgz",
            Some(Origin::Url),
        ),
        (
            "x@npm:1.0.0::__archiveUrl=https%3A%2F%2Fnpm.acme.example%2Fx%2F-%2Fx-1.0.0.tgz",
            Some(Origin::Registry),
        ),
        ("x@patch:x@npm%3A1.0.0#a.patch", Some(Origin::Unnamed)),
        ("x@patch:x@file%3A..%2Fx#a.patch", Some(Origin::Path)),
        ("x@patch:x@patch%3Ax@npm%3A1.0.0#a#b", None),
        ("x@npm:^1.0.0", None),
        ("x@npm:latest", None),
        ("x", Some(Origin::Url)),
        ("x@1.0.0", Some(Origin::Url)),
        ("x@jsr:1.0.0", Some(Origin::Url)),
        ("x@portal:../x", Some(Origin::Path)),
        ("x@link:./x", Some(Origin::Path)),
        ("x@exec:./x.js", Some(Origin::Path)),
        ("x@git@github.com:a/x.git#commit=1", Some(Origin::Git)),
        ("x@ssh://git@a.example/x.git#commit=1", Some(Origin::Git)),
    ] {
        let lock = format!(
            "__metadata:\n  version: 10\n\"x@k\":\n  version: 1.0.0\n  resolution: \"{resolution}\"\n"
        );
        let r = parsed(&[("yarn.lock", &lock)]);
        let p = &r.projects[0];
        let got = p.packages.first().map(|p| p.origin);
        assert_eq!(got, origin, "{resolution}");
        assert_eq!(
            p.covers_others,
            matches!(origin, None | Some(Origin::Path)),
            "{resolution}"
        );
    }
}

/// Two lock files in one folder are two projects, and neither has a package of the other.
#[test]
fn the_lock_files_of_two_managers_are_not_mixed() {
    let npm = r#"{"lockfileVersion": 3, "packages": {"": {"dependencies": {"a": "^1"}},
        "node_modules/a": {"version": "1.1.0", "resolved": "https://registry.npmjs.org/a/-/a-1.1.0.tgz"}}}"#;
    let yarn = "# yarn lockfile v1\n\na@^1:\n  version \"1.2.0\"\n  \
                resolved \"https://registry.yarnpkg.com/a/-/a-1.2.0.tgz#11\"\n";
    let r = parsed(&[
        ("package-lock.json", npm),
        ("yarn.lock", yarn),
        ("package.json", r#"{"dependencies": {"a": "^1"}}"#),
    ]);
    let projects: Vec<_> = r.projects.iter().map(|p| (p.manager, lines(p))).collect();
    assert_eq!(
        projects,
        [
            (Manager::Npm, vec!["a 1.1.0 Public .:normal:^1".to_string()]),
            (
                Manager::YarnClassic,
                vec!["a 1.2.0 Public .:normal:^1".to_string()]
            ),
        ]
    );
}

const GO_LIB: &str = "module github.com/inside/one\ngo 1.20\n";

#[test]
fn a_go_module_package_by_package() {
    let lock = fixture("go.mod.txt");
    let r = parsed(&[
        ("srv/go.mod", &lock),
        ("srv/libs/inside/go.mod", GO_LIB),
        ("srv/libs/local/go.mod", "module local\n"),
    ]);
    let p = &r.projects[0];
    assert_eq!((p.manager, p.dir.as_str()), (Manager::Go, "srv"));
    assert_eq!(p.lock_text(), "srv/go.mod (go 1.26.5)");
    assert_eq!(p.members, ["srv"]);
    assert_eq!(
        lines(p),
        [
            "github.com/Azure/azure-sdk-for-go v68.0.0+incompatible Unnamed srv:normal:>=v68.0.0+incompatible",
            "github.com/beside/one - Path srv:normal:-",
            "github.com/demo/lib v1.4.0 Unnamed srv:normal:>=v1.4.0",
            "github.com/early/one v1.0.0-rc.1 Unnamed srv:normal:>=v1.0.0-rc.1",
            // Another module is built in its place. That one's name is not kept.
            "github.com/forked/one - Replaced srv:normal:-",
            // Whatever version the line names.
            "github.com/forked/other - Replaced srv:normal:-",
            "github.com/inside/one - Path srv:normal:-",
            "github.com/quoted/one v1.2.3 Unnamed srv:normal:>=v1.2.3",
            "golang.org/x/crypto v0.54.0 Unnamed srv:normal:>=v0.54.0, some excluded",
            "golang.org/x/sys v0.40.0 Unnamed",
            "golang.org/x/text v0.33.0 Unnamed srv:normal:>=v0.33.0",
            "golang.org/x/tools v0.41.0 Unnamed srv:dev:>=v0.41.0",
            "gopkg.in/yaml.v3 v3.0.1 Unnamed srv:normal:>=v3.0.1",
            "local - Path srv:normal:-",
        ]
    );
    // The folder beside the repository can be what needs the others.
    assert!(p.covers_others);
    assert_eq!(p.unread, [""; 0], "each folder in it was read");
    // Its own owner, and those of the modules in folders.
    assert_eq!(
        r.own_scopes,
        ["github.com/beside", "github.com/demo", "github.com/inside"]
    );
    assert!(!r.module_owners_unknown && !r.scopes_unknown);
    assert_eq!(left_out(&r), [""; 0]);
    let json = serde_json::to_string(&r).unwrap();
    for bad in ["hunter2", "acme.example", "../"] {
        assert!(!json.contains(bad), "{bad} in {json}");
    }

    // Without the module in the folder, what needs the others is not known.
    let r = parsed(&[("srv/go.mod", &lock)]);
    assert_eq!(r.projects[0].unread, ["srv/libs/inside", "srv/libs/local"]);
}

/// Before Go 1.17 the file lists what the project asks for and little else.
#[test]
fn an_older_go_mod_says_that_it_does_not_list_everything() {
    let module = |go: &str| format!("module x.example/a\n{go}\nrequire golang.org/x/text v0.3.0\n");
    let note = "go.mod: what only other modules need, which a go.mod for a Go before 1.17 does not \
                list completely";
    for (go, version, complete) in [
        ("go 1.17", "1.17", true),
        ("go 1.26rc1", "1.26rc1", true),
        ("go 1.16", "1.16", false),
        ("go 1.9", "1.9", false),
        ("", "1.16", false),
        ("go hunter2", "1.16", false),
    ] {
        let r = parsed(&[("go.mod", &module(go))]);
        assert_eq!(r.projects[0].packages.len(), 1);
        assert_eq!(r.projects[0].lock.as_ref().unwrap().version, version);
        let says: &[&str] = if complete { &[] } else { &[note] };
        assert_eq!(left_out(&r), says, "{go}");
        assert!(!r.module_owners_unknown, "the file itself was read");
    }
}

/// The modules of a workspace are built together, and `go.work` alone can say that one is a local folder.
#[test]
fn a_go_workspace_replaces_in_all_of_its_modules() {
    let require = |module: &str, names: &[&str]| {
        let all: String = names
            .iter()
            .map(|n| format!("require {n} v1.0.0\n"))
            .collect();
        format!("module {module}\ngo 1.26\n{all}")
    };
    let names = ["a.example/x", "b.example/x", "c.example/x", "d.example/x"];
    let one = require("one.example/m", &names);
    let two =
        require("two.example/m", &names) + "replace a.example/x v1.0.0 => f.example/x v1.0.0\n";
    let work = "go 1.26\nuse (\n\t./one\n\ttwo\n)\nreplace b.example/x => ../out\n\
                replace c.example/x v9.9.9 => f.example/x v1.0.0\n";
    let files = [
        ("one/go.mod", one.as_str()),
        ("two/go.mod", &two),
        ("apart/go.mod", &one),
    ];
    let origins = |r: &Reading, dir: &str| -> Vec<Origin> {
        let p = r.projects.iter().find(|p| p.dir == dir).unwrap();
        p.packages.iter().map(|p| p.origin).collect()
    };
    use Origin::{Path, Replaced, Unnamed};
    let r = parsed(&[&files[..], &[("go.work", work)]].concat());
    for dir in ["one", "two"] {
        assert_eq!(
            origins(&r, dir),
            [Replaced, Path, Replaced, Unnamed],
            "{dir}"
        );
    }
    assert_eq!(origins(&r, "apart"), [Unnamed; 4]);
    assert!(!r.module_owners_unknown);
    assert_eq!(r.own_scopes, ["b.example", "one.example", "two.example"]);
    // What one module rules out is ruled out in all of its workspace.
    let ruled = two.clone() + "exclude d.example/x v1.4.0\n";
    let r2 = parsed(&[
        files[0],
        ("two/go.mod", &ruled),
        files[2],
        ("go.work", work),
    ]);
    let wants = |r: &Reading, dir: &str| {
        let p = r.projects.iter().find(|p| p.dir == dir).unwrap();
        p.packages[3].used_by[0].requirement.clone().unwrap()
    };
    assert_eq!(wants(&r2, "one"), ">=v1.0.0, some excluded");
    assert_eq!(wants(&r2, "apart"), ">=v1.0.0");
    // Both can need what only the folder outside asks for.
    let others =
        |r: &Reading| -> Vec<bool> { r.projects.iter().map(|p| p.covers_others).collect() };
    assert_eq!(others(&r), [false, true, true], "apart, one, two");
    let r = parsed(&files);
    assert_eq!(origins(&r, "one"), [Unnamed; 4]);
    assert_eq!(origins(&r, "two"), [Replaced, Unnamed, Unnamed, Unnamed]);

    // A folder that was not read can hold any of the required modules.
    for folder in ["../out", "/two", "C:\\x", "./gone", "./one/../../out"] {
        let work = format!(
            "go 1.26\nuse ./one\nuse \"{}\"\n",
            folder.replace('\\', "\\\\")
        );
        let r = parsed(&[&files[..], &[("go.work", &work)]].concat());
        assert!(r.module_owners_unknown && !r.scopes_unknown, "{folder}");
        assert!(!serde_json::to_string(&r).unwrap().contains("../"));
    }
    let r = parsed(&[&files[..], &[("go.work", "use ./one\nuse .\\two\n")]].concat());
    assert!(!r.module_owners_unknown, "Windows writes it so");
}

/// What names an owner and was not read, or names one steward cannot take.
#[test]
fn an_owner_of_go_modules_that_is_not_known_is_said_to_be() {
    let ok = "module github.com/me/x\ngo 1.26\n";
    for (file, text) in [
        ("b/go.mod", "go 1.26\n"),
        ("b/go.mod", "module\n"),
        ("b/go.mod", "module github.com/<hunter2>/x\n"),
        ("b/go.work", "use (\n"),
    ] {
        let r = parsed(&[("a/go.mod", ok), (file, text)]);
        assert!(r.module_owners_unknown, "{text}");
        assert_eq!(r.own_scopes, ["github.com/me"], "{text}");
        assert!(!format!("{r:?}").contains("hunter2"));
    }
    let r = parsed(&[("a/go.mod", ok), ("b/go.mod", "module mytool\ngo 1.26\n")]);
    assert!(!r.module_owners_unknown, "it has no owner");
}

/// Lines Go takes, and what they mean.
#[test]
fn odd_lines_of_go_mod_are_read_as_go_does() {
    let r = parsed(&[(
        "go.mod",
        "module m\ngo 1.26\nrequire ()\ntool ( )\nrequire a.example/x v1.0.0 //indirect\nrequire (\n\n// a\n\tb.example/y v1.0.0 //  indirect  \n) // end\n",
    )]);
    assert_eq!(left_out(&r), [""; 0]);
    let packages = lines(&r.projects[0]);
    assert_eq!(
        packages,
        ["a.example/x v1.0.0 Unnamed", "b.example/y v1.0.0 Unnamed"]
    );
}

/// What a repository's workflows and its own actions use, with the file that names it. A tag, a branch and a commit are no
/// version, and a comment behind one proves nothing.
#[test]
fn the_actions_that_workflows_and_own_actions_use() {
    let ci = fixture("workflow.yml");
    let setup = "name: setup\nruns:\n  using: composite\n  steps:\n    - uses: actions/cache@v5\n    \
                 - uses: actions/setup-node@v6\n    - run: true\n";
    let docker = "runs:\n  using: docker\n  image: Dockerfile\n";
    let r = parsed(&[
        (".github/workflows/ci.yml", &ci),
        (".github/actions/setup/action.yml", setup),
        ("tool/action.yaml", docker),
        (
            "other/action.yml",
            "runs: {using: docker, image: 'docker://shown/action:1'}",
        ),
        // The same name anywhere else is no workflow.
        ("docs/ci.yml", &ci),
    ]);
    let [images, p] = &r.projects[..] else {
        panic!("{:?}", r.projects)
    };
    // What a job runs in, beside it, and as a step. What is only known when it runs is counted.
    assert_eq!(images.manager, Manager::Docker);
    let ci = ".github/workflows/ci.yml:named there:-";
    let digest = "sha256:6ff07edce8775d0f64be7aba9197229407301bddf2054d62c27b541a6238a181";
    assert_eq!(
        lines(images),
        [
            format!("alpine 3.21 Unnamed {ci}"),
            format!("ghcr.io/shown/tool {digest} Registry {ci}"),
            format!("node 24 Unnamed {ci}"),
            format!("postgres 16-alpine Unnamed {ci}"),
            "shown/action 1 Unnamed other/action.yml:named there:-".into(),
        ]
    );
    assert_eq!((p.manager, p.dir.as_str()), (Manager::GithubActions, "."));
    assert_eq!(p.counted(), "6 actions in 2 files");
    let commit = "3d3c42e5aac5ba805825da76410c181273ba90b1";
    let ci = ".github/workflows/ci.yml:named there:-";
    let own = ".github/actions/setup/action.yml:named there:-";
    assert_eq!(
        lines(p),
        [
            format!("actions/aws main Unnamed {ci}"),
            format!("actions/cache v5 Unnamed {own}"),
            format!("actions/checkout {commit} Unnamed {ci}"),
            format!("actions/setup-node v6 Unnamed {own} {ci}"),
            format!("github/codeql-action v4.39.7 Unnamed {ci}"),
            format!("octo-org/.github release/v2 Unnamed {ci}"),
        ]
        .to_vec()
    );
    assert!(p.packages.iter().all(|p| p.version.is_none()));
    assert_eq!(p.packages[2].shown().unwrap(), "commit 3d3c42e5aac5");
    assert!(p.unread.is_empty());
    let missing = "actions of the repository's own that steward read no file of";
    let odd = "entries left out for a name, a version or a folder steward does not accept";
    assert_eq!(
        left_out(&r),
        [
            format!(".github/workflows/ci.yml: {odd}: 5"),
            format!(".github/workflows/ci.yml: {missing}: 2"),
        ]
    );
    // Inputs, scripts, comments, images and what is only known when it runs.
    let json = serde_json::to_string(&r).unwrap();
    for text in ["marker", "v7.0.1", "matrix", "docker:"] {
        assert!(!json.contains(text), "{text} in {json}");
    }
}

/// Each image a file asks for, one after another, as `name reference Origin`, and what was left out of it.
fn images(file: &str, text: &str) -> (Vec<String>, Vec<String>) {
    let r = parsed(&[(file, text)]);
    let all = r.projects.iter().flat_map(|p| &p.packages);
    let all = all.map(|p| {
        let reference = p.reference.as_deref().unwrap();
        format!("{} {reference} {:?}", p.name, p.origin)
    });
    (all.collect(), left_out(&r))
}

const NOT_KNOWN: &str = "images left out, for a name that is only known when it is built or runs, or that steward does not accept";

/// As BuildKit's parser and Docker's reference have it.
#[test]
fn the_images_a_dockerfile_asks_for() {
    let hash = "a".repeat(64);
    let of = |text: &str| images("Dockerfile", text);
    let good = |text: &str, want: &[&str]| {
        assert_eq!(
            of(text),
            (want.iter().map(|w| w.to_string()).collect(), vec![]),
            "{text}"
        );
    };
    good("FROM alpine", &["alpine latest Unnamed"]);
    good(
        "\u{feff}from --platform=$BUILDPLATFORM alpine:3.21 as Base\nFROM bAsE\nFROM scratch\n",
        &["alpine 3.21 Unnamed"],
    );
    good(
        &format!("FROM docker.io/library/alpine:3@sha256:{hash}\n"),
        &[&format!("alpine 3@sha256:{hash} Unnamed")],
    );
    // Arguments before the first FROM with their defaults, also one from another.
    good(
        "ARG V=1.27 X\nARG \"T=${V}-alpine\" # no comment\nFROM golang:${T} AS build\nARG V=9\nFROM node:${W:-24}\nFROM a:${V:+set}\nFROM b:${W:+set}1\nFROM c:$V\n",
        &[
            "a set Unnamed",
            "b 1 Unnamed",
            "c 1.27 Unnamed",
            "golang 1.27-alpine Unnamed",
            "node 24 Unnamed",
        ],
    );
    // Other stages by name and number, images, and the one that reads the file.
    good(
        "# syntax=docker/dockerfile:1\n# escape=`\n\n# syntax=docker/no:1\nFROM a:1 AS one\nFROM b:1\nCOPY --chown=x --from=ONE /x /y\n\
         COPY --from=0 /x /y\nCOPY --from=c:1 /x /y\nCOPY --from=7 x y\nCOPY --from=later x y\nCOPY --from=scratch x y\nRUN --mount=type=bind,from=d:1,target=/x --mount=type=cache,target=/y true --from=no:1\n\
         RUN \"--mount=type=bind,from=no:1\" true\nRUN --mount=\"type=bind,from=f:1\" true\nFROM b:1 AS LATER\nONBUILD COPY --from=e:1 x y\nRUN echo `\n  # FROM no:2\n\n  FROM no:3\n",
        &[
            "a 1 Unnamed",
            "b 1 Unnamed",
            "c 1 Unnamed",
            "d 1 Unnamed",
            "docker/dockerfile 1 Unnamed",
            "e 1 Unnamed",
            "f 1 Unnamed",
        ],
    );
    // The text of a heredoc is no instruction, and what only looks like the start of one begins none.
    good(
        "FROM a:1\nRUN <<EOF cat <<-\"END OF IT\" > x\nFROM no:1\nEOF\nFROM no:2\n\tEND OF IT\nFROM b:1\n\
         RUN cat <<< x && echo $((1<<2)) \"a <<NO b\"\nFROM c:1\nLABEL a=<<NO\nFROM d:1\n",
        &["a 1 Unnamed", "b 1 Unnamed", "c 1 Unnamed", "d 1 Unnamed"],
    );
    good(
        "FROM a:1\nRUN cat <<\\EOF\nFROM no:1\nEOF\n",
        &["a 1 Unnamed"],
    );
    good(
        "FROM a:1\nRUN echo \\\\\nFROM b:1\n",
        &["a 1 Unnamed", "b 1 Unnamed"],
    );
    // What is only known when it is built.
    let grown: String = (1..30)
        .map(|n| format!("ARG A{n}=$A{0}$A{0}\n", n - 1))
        .collect();
    let deep = format!("{}x{}", "${A:-".repeat(30), "}".repeat(30));
    for text in [
        "ARG BASE\nFROM $BASE\n".to_string(),
        "FROM a$BASE\n".into(),
        "FROM ${{ vars.REGISTRY }}/a:1\n".into(),
        "FROM a:${V}\n".into(),
        "FROM a:${V\n".into(),
        "FROM a:${V#x}\n".into(),
        "FROM a:${V:?needed}\n".into(),
        "FROM Upper\n".into(),
        "FROM a:1:2\n".into(),
        "FROM a@sha256:12\n".into(),
        "FROM https://x/y\n".into(),
        format!("ARG A0=xx\n{grown}FROM $A29\n"),
        format!("FROM {deep}\n"),
    ] {
        let (found, left) = of(&text);
        assert_eq!(
            (found.len(), left),
            (0, vec![format!("Dockerfile: {NOT_KNOWN}: 1")]),
            "{text}"
        );
    }
    let (found, left) = of("FROM a:1\nCOPY --from=$REG/x:1 x y\n");
    assert_eq!((found.concat(), left.len()), ("a 1 Unnamed".into(), 1));
    for (text, why) in [
        ("", "it has no FROM"),
        ("RUN echo hunter2\n", "it has no FROM"),
        ("FROM\n", "a FROM names nothing"),
        (
            "FROM a\nRUN <<EOF\nhunter2\n",
            "a heredoc stays open (line 2)",
        ),
        (
            "# escape=x\nFROM a\n",
            "an escape Docker does not know (line 1)",
        ),
    ] {
        assert_eq!(
            of(text),
            (vec![], vec![format!("Dockerfile: no Dockerfile: {why}")])
        );
    }
}

/// A host can be a private name, so only those anybody can use are kept.
#[test]
fn the_name_of_an_image_keeps_no_private_host() {
    let of = |image: &str| {
        images("a/x.Dockerfile", &format!("FROM {image}\n"))
            .0
            .concat()
    };
    for (image, want) in [
        ("a/b/c:1", "a/b/c 1 Unnamed"),
        ("library/redis", "redis latest Unnamed"),
        ("index.docker.io/me/x:1", "me/x 1 Unnamed"),
        ("ghcr.io/me/x:1", "ghcr.io/me/x 1 Registry"),
        ("GHCR.io/me/x:1", "ghcr.io/me/x 1 Registry"),
        (
            "mcr.microsoft.com/dotnet/sdk:10.0",
            "mcr.microsoft.com/dotnet/sdk 10.0 Registry",
        ),
        (
            "registry.hunter2.example:5000/team/x:1",
            "team/x 1 Registry",
        ),
        ("hunter2:5000/x", "x latest Registry"),
        ("localhost/x:1", "x 1 Registry"),
        ("Hunter2/x:1", "x 1 Registry"),
        ("me:hunter2@host.example/x:1", ""),
        ("ghcr.io.hunter2.example/x:1", "x 1 Registry"),
        ("[2001:db8::1]:5000/x:1", "x 1 Registry"),
        ("registry.hunter2.example:5000", ""),
        ("docker.io/registry.hunter2.example/x:1", ""),
        ("ghcr.io/registry.hunter2.example/x:1", ""),
        ("registry.hunter2.example/registry.hunter2.example/x:1", ""),
        ("harbor.example/proxy/registry.hunter2.example/x:1", ""),
        ("ghcr.io/me/registry.hunter2.example/x", ""),
        ("library/registry.hunter2.example/x", ""),
        ("me/registry.hunter2.example", ""),
        ("$HUNTER2/x:1", ""),
        ("-hunter2.example/x:1", ""),
        ("hunter2:port/x:1", ""),
    ] {
        assert_eq!(of(image), want, "{image}");
        assert!(!of(image).to_lowercase().contains("hunter2"));
    }
}

#[test]
fn the_images_a_compose_file_asks_for() {
    let text = "x-base: &base\n  image: base:1\n  environment: { PASSWORD: hunter2 }\nname: ${X}\nservices:\n  a:\n    <<: *base\n  \
                b:\n    <<: [{ command: x }, *base]\n    image: ${REG:-quay.io}/b:${TAG:-${NO-2}}\n  c:\n    image: mine:1\n    \
                build:\n      context: .\n      additional_contexts:\n        base: docker-image://ctx:1\n        other: ../x\n  \
                d:\n    build:\n      additional_contexts: [x=docker-image://list:1, y=./y]\n      dockerfile_inline: |\n        \
                ARG V=3\n        FROM inline:$${V}\n  e:\n    build: .\n    image: hunter2/built:1\n  \
                f: { image: \"${NEEDED:?no}\" }\n  g: { image: \"$UNSET\" }\n  h: { image: \"a$$b\" }\n  \
                i: { build: { dockerfile_inline: \"FROM x:$TAG\" } }\n  <<: { j: { image: merged:1 } }\n  k: { command: x }\n\
                volumes: { image: hunter2 }\n";
    let (found, left) = images("docker-compose.yml", text);
    assert_eq!(
        found,
        [
            "base 1 Unnamed",
            "ctx 1 Unnamed",
            "inline 3 Unnamed",
            "list 1 Unnamed",
            "merged 1 Unnamed",
            "quay.io/b 2 Registry",
        ]
    );
    assert_eq!(left, [format!("docker-compose.yml: {NOT_KNOWN}: 4")]);
    // A few lines that make 200,000 images: refused before anything is kept, here and in a workflow.
    let many = format!("x: &d \"{}\"\nservices:\n", "FROM a\\n".repeat(1_000));
    let services: String = (0..200)
        .map(|n| format!("  s{n}: {{build: {{dockerfile_inline: *d}}}}\n"))
        .collect();
    let (found, left) = images("compose.yaml", &(many + &services));
    assert!(
        found.is_empty() && left[0].contains("more than 100000 dependencies"),
        "{left:?}"
    );
    let services: String = (0..1_000).map(|n| format!("s{n}: a, ")).collect();
    let jobs: String = (0..110)
        .map(|n| format!("  j{n}: {{services: *s}}\n"))
        .collect();
    let many = format!("jobs:\n  a: {{services: &s {{{services}}}}}\n{jobs}");
    let (found, left) = images(".github/workflows/a.yml", &many);
    assert!(
        found.is_empty() && left[0].contains("more than 100000 dependencies"),
        "{left:?}"
    );
    assert_eq!(images("compose.yaml", ""), (vec![], vec![]));
    assert_eq!(images("compose.yaml", "services: {}\n"), (vec![], vec![]));
    let why = |text: &str| images("compose.yaml", text).1.concat();
    assert_eq!(
        why("hunter2\n"),
        "compose.yaml: no Compose file: it is no mapping"
    );
    assert_eq!(
        why("a: !reset null\n"),
        "compose.yaml: not valid YAML (line 1): steward reads no tag"
    );
    // What is wrong with one holds no package back.
    let r = parsed(&[
        ("compose.yml", "a: ["),
        ("Dockerfile", "x"),
        ("package.json", r#"{"name": "@acme/x"}"#),
    ]);
    assert!(r.left_out.len() == 2 && !r.scopes_unknown && !r.module_owners_unknown);
    assert!(!r.left_out.iter().any(hides_demands));
}

/// Nothing that is wrong with such a file says anything about a package, so none is held back for it.
#[test]
fn a_workflow_steward_cannot_use_is_named_and_holds_nothing_back() {
    let bomb: String = (1..18).fold("a0: &a0 [x, x]\n".into(), |t, i| {
        t + &format!("a{i}: &a{i} [*a{0}, *a{0}]\n", i - 1)
    });
    let deep = format!("jobs: {}1{}", "[".repeat(40), "]".repeat(40));
    let many = "- uses: a/b@v1\n".repeat(60_000);
    let files = [
        ("alias.yml", bomb.as_str()),
        ("deep.yml", &deep),
        ("empty.yml", ""),
        ("itself.yml", "jobs: &a\n  b: *a\n"),
        (
            "many.yml",
            &format!("jobs:\n  a:\n    steps:\n{}", many.replace("- ", "    - ")),
        ),
        ("no-jobs.yml", "on: push\n"),
        ("tag.yml", "jobs: !hunter2 {}\n"),
        ("text.yml", "hunter2: [\n"),
        ("twice.yml", "jobs: {}\njobs: {}\n"),
    ];
    let files = files.map(|(f, text)| (format!(".github/workflows/{f}"), text));
    let mut files: Vec<(&str, &str)> = files.iter().map(|(f, t)| (f.as_str(), *t)).collect();
    files.push(("x/action.yml", "name: hunter2\n"));
    let own = "jobs: {a: {steps: [{uses: ./x/package.json}, {uses: ./x/go.mod}, {uses: ./x/Cargo.toml}, {uses: ./}]}}";
    files.push((".github/workflows/own.yml", own));
    files.push(("package.json", r#"{"name": "@acme/x"}"#));
    let r = parsed(&files);
    let why = left_out(&r);
    for (n, says) in [
        "alias.yml: not valid YAML (line 14): its aliases make too much of it",
        "deep.yml: not valid YAML (line 1): nested too deep",
        "empty.yml: no workflow: it has no `jobs`",
        "itself.yml: not valid YAML (line 2): an alias of what it is in",
        "no-jobs.yml: no workflow: it has no `jobs`",
        "own.yml: actions of the repository's own that steward read no file of: 4",
        "tag.yml: not valid YAML (line 1): steward reads no tag",
        "text.yml: not valid YAML (line 2)",
        "twice.yml: not valid YAML (line 2): a repeated key",
        "x/action.yml: not the metadata of an action: it has no `runs`",
    ]
    .iter()
    .enumerate()
    {
        assert!(why[n].ends_with(says), "{says}: {why:?}");
    }
    assert_eq!((why.len(), r.projects.len()), (10, 1));
    assert_eq!(r.projects[0].packages.len(), 1);
    assert_eq!(r.own_scopes, ["@acme"]);
    assert!(!r.scopes_unknown && !r.module_owners_unknown);
    assert!(!r.left_out.iter().any(hides_demands));
}

/// Each names the file, the reason and at most a line, never what the file says there; the rest
/// is still read.
#[test]
fn files_steward_cannot_use_are_named_and_the_rest_is_read() {
    let good = "[package]\nname = \"good\"\n";
    let pnpm = |body: &str| format!("lockfileVersion: '9.0'\n{body}\n");
    let deep = "[".repeat(40);
    for (file, text, why) in [
        (
            "Cargo.lock",
            "version = 4\nhunter2 = = 1\n".to_string(),
            "not valid TOML (line 2)",
        ),
        (
            "Cargo.lock",
            "version = 5\n".into(),
            "lock file version 5, which steward does not read (it reads 1 to 4)",
        ),
        ("Cargo.toml", "[package\n".into(), "not valid TOML (line 1)"),
        (
            "package-lock.json",
            "{\n\"hunter2\" 1}".into(),
            "not valid JSON (line 2)",
        ),
        (
            "package-lock.json",
            r#"{"lockfileVersion": 1, "dependencies": {}}"#.into(),
            "lock file version 1, which steward does not read (it reads 2 and 3; npm 7 or later \
             writes a newer one)",
        ),
        (
            "package-lock.json",
            r#"{"lockfileVersion": 4, "packages": {}}"#.into(),
            "lock file version 4, which steward does not read (it reads 2 and 3)",
        ),
        (
            "pnpm-lock.yaml",
            "lockfileVersion: '6.0'\n".into(),
            "lock file version 6.0, which steward does not read (it reads 9)",
        ),
        (
            "pnpm-lock.yaml",
            "lockfileVersion: hunter2\n".into(),
            "a lock file without a version steward knows (it reads 9)",
        ),
        (
            "pnpm-lock.yaml",
            pnpm("a: [hunter2"),
            "not valid YAML (line ",
        ),
        (
            "pnpm-lock.yaml",
            pnpm("a: &hunter2 b"),
            "not valid YAML (line 2)",
        ),
        (
            "pnpm-lock.yaml",
            pnpm("a: &hunter2 {b: c}\nd: *hunter2"),
            "not valid YAML (line 2)",
        ),
        (
            "pnpm-lock.yaml",
            pnpm("a: !!str b"),
            "not valid YAML (line 2)",
        ),
        (
            "pnpm-lock.yaml",
            pnpm("a: b\na: c"),
            "not valid YAML (line 3)",
        ),
        (
            "pnpm-lock.yaml",
            pnpm("? [a]\n: b"),
            "not valid YAML (line 2)",
        ),
        (
            "pnpm-lock.yaml",
            pnpm(&format!("a: {deep}")),
            "not valid YAML (line 2)",
        ),
        (
            "uv.lock",
            "version = 2\n".into(),
            "lock file version 2, which steward does not read (it reads 1)",
        ),
        (
            "uv.lock",
            "version = 1\npackage = \"hunter2\"\n".into(),
            "package is not a list of tables",
        ),
        (
            "uv.lock",
            "version = 1\npackage = [\"hunter2\"]\n".into(),
            "package is not a list of tables",
        ),
        (
            "poetry.lock",
            "[metadata]\nlock-version = \"3.0\"\n".into(),
            "lock file version 3.0, which steward does not read (it reads 1 and 2)",
        ),
        (
            "poetry.lock",
            "[metadata]\nlock-version = \"hunter2\"\n".into(),
            "a lock file without a version steward knows (it reads 1 and 2)",
        ),
        (
            "pylock.toml",
            "lock-version = \"2.0\"\n".into(),
            "lock file version 2.0, which steward does not read (it reads 1)",
        ),
        (
            "pyproject.toml",
            "[project]\na = hunter2\n".into(),
            "not valid TOML (line 2)",
        ),
        ("go.mod", "go 1.26\n".into(), "no module is named"),
        (
            "go.mod",
            "module x\nrequire hunter2\n".into(),
            "not a file Go would read (line 2)",
        ),
        (
            "go.mod",
            "module x\nreplace a => b v1 hunter2\n".into(),
            "not a file Go would read (line 2)",
        ),
        (
            "go.mod",
            "module x\nreplace a v1 b => hunter2\n".into(),
            "not a file Go would read (line 2)",
        ),
        (
            "go.mod",
            "module x\nrequire \"hunter2 v1.0.0\n".into(),
            "not a file Go would read (line 2)",
        ),
        (
            "go.mod",
            "module x\n/* hunter2 */\n".into(),
            "not a file Go would read (line 2)",
        ),
        (
            "go.mod",
            "module x\ngo 1.26\nmodule hunter2\n".into(),
            "not a file Go would read (line 3)",
        ),
        (
            "go.mod",
            "module x\n<<<<<<< hunter2\n".into(),
            "not a file Go would read (line 2)",
        ),
        (
            "go.mod",
            "module x\nrequire `hunter2` v1.0.0\n".into(),
            "not a file Go would read (line 2)",
        ),
        (
            "go.mod",
            "module x\nrequire (\nhunter2 v1.0.0\n".into(),
            "not a file Go would read: a bracket stays open",
        ),
        (
            "yarn.lock",
            "# yarn lockfile v2\n".into(),
            "lock file version 2, which steward does not read (it reads 1 and 4 to 10, which Yarn 1 to 4 write)",
        ),
        (
            "yarn.lock",
            "{\"__metadata\": {\"version\": 13}, \"entries\": {}}".into(),
            "lock file version 13, which steward does not read (it reads 1 and 4 to 10, which Yarn 1 to 4 write)",
        ),
        (
            "yarn.lock",
            "__metadata:\n  version: 3\n".into(),
            "lock file version 3, which steward does not read (it reads 1 and 4 to 10, which Yarn 1 to 4 write)",
        ),
        (
            "yarn.lock",
            "hunter2: 1\n".into(),
            "a lock file without a version steward knows (it reads 1 and 4 to 10, which Yarn 1 to 4 write)",
        ),
        ("yarn.lock", "a: [hunter2".into(), "not valid YAML (line "),
        (
            "yarn.lock",
            "# yarn lockfile v1\n  version \"hunter2\"\n".into(),
            "not a file Yarn 1 would write (line 2)",
        ),
        (
            "yarn.lock",
            "# yarn lockfile v1\n<<<<<<< hunter2\n".into(),
            "not a file Yarn 1 would write (line 2)",
        ),
        (
            "yarn.lock",
            "# yarn lockfile v1\na@1:\n  resolved \"hunter2\n".into(),
            "not a file Yarn 1 would write (line 3)",
        ),
        (
            "yarn.lock",
            "# yarn lockfile v1\na@1:\n    b \"1\"\n".into(),
            "not a file Yarn 1 would write (line 3)",
        ),
        (
            "yarn.lock",
            "# yarn lockfile v1\na@1:\n   version \"1\"\n".into(),
            "not a file Yarn 1 would write (line 3)",
        ),
        (
            "go.work",
            "use a hunter2\n".into(),
            "not a file Go would read (line 1)",
        ),
        (
            "go.work",
            "require hunter2 v1.0.0\n".into(),
            "not a file Go would read (line 1)",
        ),
    ] {
        let r = parsed(&[(file, &text), ("ok/Cargo.toml", good)]);
        let [l] = r.left_out.as_slice() else {
            panic!("{text}: {:?}", r.left_out)
        };
        assert_eq!(l.file, file);
        assert!(l.why.starts_with(why), "{text}: {}", l.why);
        assert!(!l.why.contains("hunter2"), "{}", l.why);
        assert_eq!(r.projects.len(), 1, "{text}");
        assert_eq!(r.projects[0].dir, "ok");
    }
    let left = parse(&[("package.json".into(), b"{\"a\": \"\xff\"}".to_vec())]).left_out;
    assert_eq!(left[0].why, "not UTF-8 text");
    // Some editors write a byte order mark.
    let r = parsed(&[("package.json", "\u{feff}{\"dependencies\": {\"a\": \"1\"}}")]);
    assert_eq!(r.projects.len(), 1);
}

/// A member's folder in a lock file is untrusted too: none outside is stored, nor an address.
#[test]
fn folders_from_lock_files_are_checked() {
    let npm = r#"{"lockfileVersion": 3, "packages": {
        "": {}, "https://hunter2@x/y": {}, "a/../../b": {}, "/etc": {}, "C:/x": {}, "ok": {}}}"#;
    let pnpm = "lockfileVersion: '9.0'\nimporters:\n  ../out: {}\n  https://hunter2@x/y: {}\n  \
                in: {}\n";
    let r = parsed(&[("package-lock.json", npm), ("pnpm-lock.yaml", pnpm)]);
    assert_eq!(r.projects[0].members, [".", "ok"]);
    assert_eq!(r.projects[1].members, ["in"]);
    let bad = "entries left out for a name, a version or a folder steward does not accept";
    assert_eq!(
        left_out(&r),
        [
            format!("package-lock.json: {bad}: 4"),
            format!("pnpm-lock.yaml: {bad}: 2")
        ]
    );
    holds_no_address(&r);
}

/// Every fixture cut short and with single bytes changed: an answer or a reason, never a panic.
#[test]
fn damaged_files_never_panic() {
    for (file, name) in [
        ("Cargo.lock", "cargo-v4.lock.txt"),
        ("Cargo.lock", "cargo-v3.lock.txt"),
        ("Cargo.lock", "cargo-v1.lock.txt"),
        ("package-lock.json", "npm-v3.json"),
        ("package-lock.json", "npm-private.json"),
        ("pnpm-lock.yaml", "pnpm-v9.yaml"),
        ("pnpm-lock.yaml", "pnpm-two-documents.yaml"),
        ("package.json", "package-engines.json"),
        ("yarn.lock", "yarn-v1.lock.txt"),
        ("yarn.lock", "yarn-v8.yaml"),
        ("uv.lock", "uv.lock.txt"),
        ("poetry.lock", "poetry.lock.txt"),
        ("pylock.toml", "pylock.toml.txt"),
        ("pyproject.toml", "pyproject.toml.txt"),
        ("go.mod", "go.mod.txt"),
        ("go.work", "go.mod.txt"),
        (".nvmrc", "nvmrc-windows.txt"),
        ("rust-toolchain.toml", "rust-toolchain.toml.txt"),
        ("rust-toolchain", "rust-toolchain.toml.txt"),
        (".tool-versions", "tool-versions.txt"),
        (".github/workflows/a.yml", "workflow.yml"),
        ("action.yml", "workflow.yml"),
        ("Dockerfile", "Dockerfile.txt"),
        ("compose.yaml", "workflow.yml"),
    ] {
        let whole = fixture(name).into_bytes();
        let step = whole.len() / 120 + 1;
        for at in (0..whole.len()).step_by(step) {
            parse(&[
                (file.into(), whole[..at].to_vec()),
                ("Cargo.toml".into(), APP.as_bytes().to_vec()),
            ]);
            for byte in [b'"', b':', b'\n', b'{', b'@', 0, 0xff] {
                let mut damaged = whole.clone();
                damaged[at] = byte;
                parse(&[(file.into(), damaged)]);
            }
        }
    }
}

/// The most `toml` accepts: 80 names in a key, 80 tables or arrays in each other. A few hundred bytes
/// make about 6,500 levels, which end the process on a usual stack.
#[test]
fn the_deepest_toml_does_not_end_the_process() {
    let key = vec!["a"; 80].join(".");
    let open = format!("{key}={{");
    for (levels, accepted) in [(80, true), (81, false)] {
        let deep = format!(
            "[{key}]\n{}{key}=1{}\n",
            open.repeat(levels),
            "}".repeat(levels)
        );
        let own = format!("{deep}[package]\nname = \"deep\"\n");
        let r = parsed(&[
            ("Cargo.lock", &format!("version = 4\n{deep}")),
            ("deep/Cargo.toml", &own),
            ("ok/Cargo.toml", "[package]\nname = \"good\"\n"),
        ]);
        let dirs: Vec<&str> = r.projects.iter().map(|p| p.dir.as_str()).collect();
        if accepted {
            assert_eq!(left_out(&r), [""; 0]);
            assert_eq!(dirs, [".", "deep", "ok"]);
        } else {
            assert_eq!(left_out(&r).len(), 2, "the worst case above is the worst");
            assert_eq!(dirs, ["ok"]);
        }
    }
}

/// Files that are cheap to write and were not to read. Each is left out by its reason or read
/// quickly, and the good one beside it is read.
#[test]
fn hostile_sizes_are_bounded() {
    let read = |files: &[(&str, &str)]| {
        let good = ("ok/Cargo.toml", "[package]\nname = \"good\"\n");
        let r = parsed(&[files, &[good]].concat());
        assert_eq!(r.projects.last().unwrap().dir, "ok");
        r
    };
    let many = |n: usize, line: &dyn Fn(usize) -> String| -> String {
        (0..n).map(line).collect::<Vec<_>>().join(",")
    };

    // One long member name, which every use would repeat.
    let deps = many(1000, &|i| format!("\"p{i}\":\"1\""));
    let installed = many(1000, &|i| {
        format!("\"node_modules/p{i}\":{{\"version\":\"1.0.0\"}}")
    });
    let lock = |member: &str| {
        format!(
            "{{\"lockfileVersion\":3,\"packages\":{{\"{member}\":{{\"dependencies\":{{{deps}}}}},{installed}}}}}"
        )
    };
    let bad = "package-lock.json: entries left out for a name, a version or a folder steward does \
               not accept: 1";
    for member in ["x".repeat(513), vec!["x"; 33].join("/")] {
        let r = read(&[("package-lock.json", &lock(&member))]);
        assert_eq!(left_out(&r), [bad]);
        assert_eq!(r.projects[0].members, [""; 0]);
    }
    let r = read(&[("package-lock.json", &lock(&"x".repeat(512)))]);
    assert_eq!(left_out(&r), [""; 0]);
    let pnpm = format!(
        "lockfileVersion: '9.0'\nimporters:\n  {}: {{}}\n",
        "x".repeat(513)
    );
    assert_eq!(
        read(&[("pnpm-lock.yaml", &pnpm)]).projects[0].members,
        [""; 0]
    );

    // One package locked many times, and one entry repeated many times, times many declarations.
    let renamed: String = (0..2000)
        .map(|i| format!("r{i} = {{ package = \"dep\", version = \"1.{i}\" }}\n"))
        .collect();
    let own = format!("[package]\nname = \"x\"\nversion = \"1.0.0\"\n[dependencies]\n{renamed}");
    let entries = "\"dep\",".repeat(20_000);
    let me = format!("[[package]]\nname=\"x\"\nversion=\"1.0.0\"\ndependencies=[{entries}]\n");
    let same = "[[package]]\nname=\"x\"\nversion=\"1.0.0\"\ndependencies=[\"dep\"]\n".repeat(2_000);
    let dep = "[[package]]\nname=\"dep\"\nversion=\"1.0.0\"\n";
    let r = read(&[
        ("Cargo.lock", &format!("version=4\n{me}{same}{dep}")),
        ("Cargo.toml", &own),
    ]);
    assert_eq!(left_out(&r), [""; 0]);
    assert_eq!(r.projects[0].packages.len(), 1);
    assert_eq!(r.projects[0].packages[0].used_by.len(), 2000);

    // Different versions of it, each of which every declaration could mean.
    let versions: String = (0..60)
        .map(|i| format!("[[package]]\nname=\"dep\"\nversion=\"1.0.{i}\"\n"))
        .collect();
    let entries: String = (0..60).map(|i| format!("\"dep 1.0.{i}\",")).collect();
    let me = format!("[[package]]\nname=\"x\"\nversion=\"1.0.0\"\ndependencies=[{entries}]\n");
    let r = read(&[
        ("Cargo.lock", &format!("version=4\n{me}{versions}")),
        ("Cargo.toml", &own),
    ]);
    assert_eq!(
        left_out(&r),
        ["Cargo.lock: more than 100000 dependencies declared in one repository"]
    );
    assert!(r.projects[0].lock.is_none(), "its manifest still counts");

    let one_more = format!("{own}last = \"1\"\n");
    let json = format!(
        "{{\"dependencies\":{{{}}}}}",
        many(2001, &|i| format!("\"p{i}\":\"1\""))
    );
    let r = read(&[("a/Cargo.toml", &one_more), ("a/package.json", &json)]);
    let why = "more than 2000 dependencies declared";
    assert_eq!(
        left_out(&r),
        [
            format!("a/Cargo.toml: {why}"),
            format!("a/package.json: {why}")
        ]
    );

    let npm = format!(
        "{{\"lockfileVersion\":3,\"packages\":{{{}}}}}",
        many(100_001, &|i| format!("\"{i}\":0"))
    );
    let r = read(&[("package-lock.json", &npm)]);
    assert_eq!(
        left_out(&r),
        ["package-lock.json: more than 100000 packages"]
    );

    // A version of eight megabytes, compared with every requirement, and many members beside many packages.
    let long = "1.".repeat(4 << 20);
    let lock = format!(
        "[[package]]\nname = \"a\"\nversion = \"{long}1\"\n[metadata]\nlock-version = \"2.1\"\n"
    );
    let top = format!("[project]\ndependencies = [{}]\n", "\"a>=1\",".repeat(200));
    let started = std::time::Instant::now();
    let r = read(&[
        ("poetry.lock", &lock[..lock.len() - 1]),
        ("pyproject.toml", &top),
    ]);
    assert!(
        r.projects
            .iter()
            .all(|p| p.packages.iter().all(|p| p.version.is_none()))
    );
    let members: String = (0..20_000)
        .map(|i| {
            format!(
                "[[package]]\nname = \"m{i}\"\nversion = \"1\"\nsource = {{ editable = \"a/{i}\" }}\n\
                 [package.metadata]\nrequires-dist = [{{ name = \"none\" }}]\n\
                 [[package]]\nname = \"p{i}\"\nversion = \"1\"\nsource = {{ registry = \"x\" }}\n"
            )
        })
        .collect();
    let r = read(&[("uv.lock", &format!("version = 1\n{members}"))]);
    assert_eq!(r.projects[0].members.len(), 20_000);
    assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());

    // One package in many versions, asked for many times: each with every one of them.
    let versions: String = (0..200)
        .map(|i| format!("[[package]]\nname = \"a\"\nversion = \"1.{i}\"\n"))
        .collect();
    let lock = format!("{versions}[metadata]\nlock-version = \"2.1\"\n");
    let top = format!(
        "[project]\ndependencies = [{}]\n",
        "\"a>=1\",".repeat(1_900)
    );
    let r = read(&[("poetry.lock", &lock), ("pyproject.toml", &top)]);
    assert_eq!(
        left_out(&r),
        ["poetry.lock: more than 100000 dependencies declared in one repository"]
    );
    let top = format!(
        "[project]\ndependencies = [{}]\n",
        "\"a>=1\",".repeat(2_001)
    );
    let r = read(&[("pyproject.toml", &top)]);
    assert_eq!(
        left_out(&r),
        ["pyproject.toml: more than 2000 dependencies declared"]
    );

    // One entry of Yarn's with a hundred thousand patterns, a workspace pattern that could go back and forth, and a
    // key as long as Yarn's own writer never puts on one line.
    let patterns: Vec<String> = (0..100_000).map(|i| format!("a@{i}")).collect();
    let yarn = format!(
        "# yarn lockfile v1\n{}:\n  version \"1.0.0\"\n",
        patterns.join(", ")
    );
    let glob = format!("{}b", "*a".repeat(200));
    let top = format!(
        r#"{{"workspaces": ["{glob}", "{}/x"]}}"#,
        vec!["**"; 200].join("/")
    );
    let member = format!("{}/package.json", vec!["a".repeat(15); 8].join("/"));
    let started = std::time::Instant::now();
    let r = read(&[
        ("yarn.lock", &yarn),
        ("package.json", &top),
        (&member, "{}"),
    ]);
    assert_eq!((left_out(&r), r.projects[0].packages.len()), (vec![], 1));
    assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
    // An entry with many patterns and many needs, and many workspace patterns for many folders.
    let needs: String = (0..100_000).map(|i| format!("    a \"{i}\"\n")).collect();
    let yarn = format!(
        "# yarn lockfile v1\n{}:\n  version \"1.0.0\"\n  dependencies:\n{needs}",
        patterns.join(", ")
    );
    let started = std::time::Instant::now();
    let r = read(&[
        ("yarn.lock", &yarn),
        ("package.json", r#"{"dependencies": {"a": "0"}}"#),
    ]);
    assert!(!r.projects[0].covers_others, "each asks for the next");
    assert!(started.elapsed().as_secs() < 10, "{:?}", started.elapsed());
    // One pattern no folder can have, and many folders named one by one.
    let one = format!(r#"{{"workspaces": ["{}a"]}}"#, "**/".repeat(300_000));
    let named: Vec<String> = (0..500).map(|i| format!("\"w{i}\"")).collect();
    let named = format!(r#"{{"workspaces": [{}]}}"#, named.join(","));
    let paths: Vec<String> = (0..500).map(|i| format!("w{i}/package.json")).collect();
    for (top, members) in [(&one, 1), (&named, 501)] {
        let mut files: Vec<(&str, &str)> = paths.iter().map(|p| (p.as_str(), "{}")).collect();
        files.extend([("yarn.lock", "# yarn lockfile v1\n"), ("package.json", top)]);
        let started = std::time::Instant::now();
        assert_eq!(read(&files).projects[0].members.len(), members);
        assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
    }
    let top = format!(r#"{{"workspaces": [{}"a"]}}"#, "\"a*\",".repeat(2_000));
    let paths: Vec<String> = (0..60).map(|i| format!("w{i}/package.json")).collect();
    let mut files: Vec<(&str, &str)> = paths.iter().map(|p| (p.as_str(), "{}")).collect();
    files.extend([
        ("yarn.lock", "# yarn lockfile v1\n"),
        ("package.json", &top),
    ]);
    let r = read(&files);
    assert_eq!(
        left_out(&r),
        ["yarn.lock: more than 100000 dependencies declared in one repository"]
    );
    let keys: Vec<String> = (0..100).map(|i| format!("a@npm:^1.0.{i}")).collect();
    let yarn = format!(
        "__metadata:\n  version: 8\n\n? \"{}\"\n: version: 1.1.0\n  resolution: \"a@npm:1.1.0\"\n",
        keys.join(", ")
    );
    let r = read(&[("yarn.lock", &yarn)]);
    assert_eq!(lines(&r.projects[0]), ["a 1.1.0 Unnamed"]);

    // One module many times, with many versions of it ruled out and as many replaced as a file may have.
    let many = |n: usize, line: &str| line.repeat(n);
    let text = format!(
        "module m\ngo 1.26\n{}{}{}",
        many(90_000, "require a.example/x v1.0.0\n"),
        many(20_000, "exclude a.example/x v0.9.0\n"),
        many(2_000, "replace a.example/x v1.1.0 => ../x\n")
    );
    let started = std::time::Instant::now();
    let r = read(&[("go.mod", &text)]);
    assert_eq!((left_out(&r), r.projects[0].packages.len()), (vec![], 1));
    assert!(started.elapsed().as_secs() < 10, "{:?}", started.elapsed());
    let line = "replace a.example/x => ../x\n";
    let r = read(&[("go.mod", &format!("module m\n{}", many(2_001, line)))]);
    assert_eq!(
        left_out(&r),
        ["go.mod: more than 2000 dependencies declared"]
    );
    // A workspace of many modules that puts many folders in the place of others.
    let folders: String = (0..2_000)
        .map(|i| format!("replace r{i} => ./f{i}\n"))
        .collect();
    let uses: String = (0..200).map(|i| format!("use ./m{i}\n")).collect();
    let work = format!("go 1.26\n{uses}{folders}");
    let paths: Vec<String> = (0..200).map(|i| format!("m{i}/go.mod")).collect();
    let mut files: Vec<(&str, &str)> = paths.iter().map(|p| (p.as_str(), "module m\n")).collect();
    files.push(("go.work", &work));
    let r = read(&files);
    assert_eq!(
        r.projects.len(),
        51,
        "50 times 2,000 folders is the limit for all files"
    );
    assert!(r.module_owners_unknown);

    // A tool's path with many folders.
    let tool = format!("tool x.example{}\n", "/a".repeat(60_000));
    let started = std::time::Instant::now();
    let r = read(&[(
        "go.mod",
        &format!("module m\ngo 1.26\nrequire a.example/x v1.0.0\n{tool}"),
    )]);
    assert_eq!(left_out(&r), [""; 0]);
    assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
    let lines = "require a.example/x v1.0.0\n".repeat(100_001);
    let r = read(&[("go.mod", &format!("module m\ngo 1.26\n{lines}"))]);
    assert_eq!(left_out(&r), ["go.mod: more than 100000 packages"]);
}

/// Uses count in all files together: many small ones would add up otherwise.
#[test]
fn the_uses_of_many_files_are_bounded_together() {
    let deps: Vec<String> = (0..2000).map(|i| format!("\"p{i}\":\"1\"")).collect();
    let text = format!("{{\"dependencies\":{{{}}}}}", deps.join(","));
    let paths: Vec<String> = (10..61).map(|i| format!("{i}/package.json")).collect();
    let files: Vec<(&str, &str)> = paths.iter().map(|p| (p.as_str(), text.as_str())).collect();
    let r = parsed(&files);
    assert_eq!(r.projects.len(), 50);
    assert_eq!(
        left_out(&r),
        ["60/package.json: more than 100000 dependencies declared in one repository"]
    );
}

#[tokio::test]
async fn what_was_left_out_is_told_in_few_and_short_lines() {
    let mut list: Vec<u8> = (0..300)
        .flat_map(|i| format!("l 1 {i:03}/package.json\0").into_bytes())
        .collect();
    list.extend(format!("l 1 {}/package.json\0", "0".repeat(250)).into_bytes());
    list.extend(format!("f 1 {}/package.json\0", "0/".repeat(400)).into_bytes());
    let same = list.clone();
    let d = Distro::new(move |_, _| exit(0, &same));
    let r = read_wsl(&d, HOME_X, &[]).await.unwrap();
    assert!(r.scopes_unknown, "each could have named one");
    // A path that is not accepted is cut in the list, here before the name of the file.
    let long = format!("f 1 {}package.json\0", "0/".repeat(400));
    let d = Distro::new(move |_, _| exit(0, long.as_bytes()));
    let r = read_wsl(&d, HOME_X, &[]).await.unwrap();
    assert!(r.scopes_unknown && !left_out(&r)[0].contains("package.json"));
    let d = Distro::new(move |_, _| exit(0, &list));
    // Folders registered as professional keep their whole names, which tell them apart.
    let long = |end: &str| format!("{}/{end}", "p".repeat(220));
    let r = read_wsl(&d, HOME_X, &[long("a")]).await.unwrap();
    assert!(made_without(&r, &[long("a")]) && !made_without(&r, &[long("b")]));
    let r = read_wsl(&d, HOME_X, &["client".into()]).await.unwrap();
    assert_eq!(r.left_out.len(), 201);
    assert_eq!(
        r.left_out[0].file, "client",
        "what is not read on purpose comes first"
    );
    assert!(r.left_out.iter().all(|l| l.file.len() <= 200));
    assert!(r.left_out.iter().any(|l| l.file == "0".repeat(200)));
    assert_eq!(
        left_out(&r).last().unwrap(),
        ".: more that was left out: 103"
    );
}

const NOT_A_VERSION: &str = "(not a version, a range or a name steward knows)";

#[test]
fn the_versions_of_tools_a_repository_asks_for() {
    let r = parsed(&[
        ("rust-toolchain.toml", &fixture("rust-toolchain.toml.txt")),
        (".nvmrc", &fixture("nvmrc-windows.txt")),
        ("package.json", &fixture("package-engines.json")),
        ("a/.tool-versions", &fixture("tool-versions.txt")),
        ("a/.node-version", "v22.12.0\n"),
        // A virtual workspace, a member that inherits and one with its own.
        (
            "Cargo.toml",
            "[workspace]\n[workspace.package]\nrust-version = \"1.100\"\n",
        ),
        (
            "x/Cargo.toml",
            "[package]\nname = \"x\"\nrust-version.workspace = true\n",
        ),
        (
            "y/Cargo.toml",
            "[package]\nname = \"y\"\nrust-version = { workspace = true }\n",
        ),
        (
            "z/Cargo.toml",
            "[package]\nname = \"z\"\nrust-version = \"1.90.1\"\n",
        ),
        ("w/Cargo.toml", "[package]\nname = \"w\"\n"),
    ]);
    assert_eq!(
        asks(r.demands.as_ref().unwrap()),
        [
            ".nvmrc: node 24.19.0",
            "rust-version in Cargo.toml: rust at least 1.100",
            "a/.node-version: node 22.12.0",
            "a/.tool-versions: deno latest",
            "a/.tool-versions: go 1.27.0",
            &format!("a/.tool-versions: java {NOT_A_VERSION}"),
            "a/.tool-versions: node 22.12.0",
            &format!("a/.tool-versions: pnpm {NOT_A_VERSION}"),
            "a/.tool-versions: python 3.13.15 || 3.12.11",
            "a/.tool-versions: rust nightly-2026-12-01",
            &format!("a/.tool-versions: uv {NOT_A_VERSION}"),
            &format!("a/.tool-versions: yarn {NOT_A_VERSION}"),
            "engines in package.json: node >=22.12 <25",
            "engines in package.json: npm >=11",
            "packageManager in package.json: npm 11.17.0",
            "rust-toolchain.toml: rust 1.100.1",
            "rust-version in z/Cargo.toml: rust at least 1.90.1",
        ]
    );
    let json = serde_json::to_string(&r).unwrap();
    for bad in ["hunter2", "/home", "39cb398", "temurin", "ruby"] {
        assert!(!json.contains(bad), "{bad} in {json}");
    }
}

/// Each form one of the files can have, and what is no version: never shown, never stored.
#[tokio::test]
async fn only_versions_ranges_and_known_names_are_kept_of_the_files() {
    const NO: &str = "(not a version, a range or a name steward knows)";
    const NO_TOOLCHAIN: &str = "(a toolchain's name with a platform, or one steward does not know)";
    let long = "9".repeat(101);
    let deep = format!("a = {}", "[".repeat(5000));
    for (file, text, want) in [
        (".nvmrc", "22", "22"),
        (".nvmrc", "V22.11\n", "22.11"),
        (
            ".nvmrc",
            "# why\n\nlts/* # the newest\nkey=value\n",
            "lts/*",
        ),
        (".nvmrc", "lts/Jod", "lts/jod"),
        (".nvmrc", "node", "node"),
        (".nvmrc", "\u{feff}22.11.0\r\n", "22.11.0"),
        (".nvmrc", "", "(no version in it)"),
        (".nvmrc", "22\n20\n", "(more than one line)"),
        (".nvmrc", "lts/hunter2", NO),
        (".nvmrc", "hunter2", NO),
        (".nvmrc", "22.1.0+hunter2", NO),
        (".nvmrc", "22.1.0-hunter2", NO),
        (".nvmrc", "1234567890", NO),
        (".nvmrc", "22.1.2.3", NO),
        (".nvmrc", "24.0.0-rc.1", "24.0.0-rc.1"),
        (".nvmrc", "22.x", "22.x"),
        (".tool-versions", "rust 1.100.1-aarch64-apple-darwin", NO),
        (".tool-versions", "github-cli 2.60.0", "2.60.0"),
        (
            ".tool-versions",
            "dotnet-core 10.0.100-rc.2.25502.107",
            "10.0.100-rc.2.25502.107",
        ),
        (
            ".tool-versions",
            "dotnet 10.0.100-preview.7.25380.108",
            "10.0.100-preview.7.25380.108",
        ),
        (".nvmrc", "22 hunter2", NO),
        (".nvmrc", "https://hunter2@acme.example/node", NO),
        (".nvmrc", "22\u{1b}[31m", NO),
        (".nvmrc", &long, NO),
        (".node-version", "18.20.1", "18.20.1"),
        (".tool-versions", "nodejs", "(no version in it)"),
        (".tool-versions", "nodejs lts", "lts"),
        (".tool-versions", "node prefix:20\nnode 22", NO),
        (".tool-versions", "rust stable", "stable"),
        (".tool-versions", "rust 1.100.1", "1.100.1"),
        ("rust-toolchain", "nightly\n", "nightly"),
        ("rust-toolchain", "stable-2026-11-05", "stable-2026-11-05"),
        ("rust-toolchain", "/opt/hunter2", NO_TOOLCHAIN),
        ("rust-toolchain", "", NO_TOOLCHAIN),
        (
            "rust-toolchain",
            "[toolchain]\nchannel = \"1.99\"\n",
            "1.99",
        ),
        ("rust-toolchain.toml", "1.99", "(not valid TOML (line 1))"),
        ("rust-toolchain.toml", &deep, "(not valid TOML (line 1))"),
        (
            "rust-toolchain.toml",
            "toolchain.path = '/opt/hunter2'",
            "(a toolchain in a folder of its own)",
        ),
        (
            "rust-toolchain.toml",
            "toolchain.profile = 'minimal'",
            "(no channel)",
        ),
        (
            "rust-toolchain.toml",
            "toolchain.channel = 1.99",
            "(no channel)",
        ),
        (
            "rust-toolchain.toml",
            "toolchain.channel = 'stable-x86_64-pc-windows-gnu'",
            NO_TOOLCHAIN,
        ),
        (
            "rust-toolchain.toml",
            "toolchain.channel = 'hunter2'",
            NO_TOOLCHAIN,
        ),
        (
            "rust-toolchain.toml",
            "toolchain.channel = '1'",
            NO_TOOLCHAIN,
        ),
    ] {
        let demands = parsed(&[(file, text)]).demands.unwrap();
        let tools: Vec<&str> = demands.iter().map(|d| d.tool.as_str()).collect();
        assert_eq!(tools.len(), 1, "{file} {text:?}");
        let got = asks(&demands).remove(0);
        assert_eq!(got, format!("{file}: {} {want}", tools[0]), "{text:?}");
        assert!(!serde_json::to_string(&demands).unwrap().contains("hunter2"));
    }
    for (field, want) in [
        (
            r#""engines": {"node": ">=18 || ^16.3", "vscode": "^1"}"#,
            ">=18 || ^16.3",
        ),
        (
            r#""engines": {"node": "18.0.0 - 20.x || >=21.0.0-0"}"#,
            "18.0.0 - 20.x || >=21.0.0-0",
        ),
        (r#""engines": {"node": ">=22.1.0-hunter2"}"#, NO),
        (r#""engines": {"node": "latest hunter2"}"#, NO),
        (r#""engines": {"node": ["hunter2"]}"#, NO),
        (r#""packageManager": "yarn@4.5.0+sha512.hunter2""#, "4.5.0"),
        (
            r#""packageManager": "pnpm@https://hunter2@acme.example/pnpm.tgz""#,
            NO,
        ),
    ] {
        let demands = parsed(&[("package.json", &format!("{{{field}}}"))])
            .demands
            .unwrap();
        assert_eq!(demands.len(), 1, "{field}");
        assert_eq!(
            demands[0]
                .asks()
                .or(demands[0].why.as_ref().map(|w| format!("({w})"))),
            Some(want.into())
        );
        assert!(!serde_json::to_string(&demands).unwrap().contains("hunter2"));
    }
    for (version, want) in [
        ("\"1\"", "at least 1"),
        ("\">=1.80\"", NO),
        ("1.80", NO),
        ("\"1.80-beta\"", NO),
    ] {
        let text = format!("[package]\nname = \"x\"\nrust-version = {version}\n");
        assert_eq!(
            asked(&[("Cargo.toml", &text)]),
            [format!("rust-version in Cargo.toml: rust {want}")]
        );
    }
    let lost = "[package]\nname = \"x\"\nrust-version.workspace = true\n";
    let elsewhere = lost.replace("[package]", "[package]\nworkspace = '../b'");
    let top = ("Cargo.toml", "[workspace.package]\nrust-version = '1.70'\n");
    for files in [
        &[("a/Cargo.toml", lost)][..],
        &[("a/Cargo.toml", &elsewhere), top],
    ] {
        assert_eq!(
            asked(files),
            ["rust-version in a/Cargo.toml: rust (from a workspace steward did not read)"]
        );
    }
    let there = elsewhere.replace("../b", "..");
    assert_eq!(
        asked(&[("a/Cargo.toml", &there), top]),
        ["rust-version in Cargo.toml: rust at least 1.70"]
    );
    // More than 2,000 in 400 files: none is kept.
    let many: Vec<String> = (0..90).map(|i| format!("{i}/.tool-versions")).collect();
    let tools = "nodejs git gh docker podman cmake gcc clang uv pipx pip bun deno yarn pnpm npm go java psql \
                 rustup cargo rustc python";
    let text: String = tools.split(' ').map(|t| format!("{t} 1\n")).collect();
    let files: Vec<(&str, &str)> = many.iter().map(|f| (f.as_str(), text.as_str())).collect();
    assert_eq!(asked(&files[..80]).len(), 80 * 23);
    assert_eq!(
        asked(&files),
        [".:  (more than 2000 versions of tools are asked for)"]
    );
    // Then one that was not read adds nothing.
    let list: Vec<u8> = files
        .iter()
        .flat_map(|(f, t)| format!("f {} {f}\0", t.len()).into_bytes())
        .chain(*b"l 1 .nvmrc\0")
        .collect();
    let frames: Vec<u8> = files
        .iter()
        .flat_map(|(_, t)| format!("{}\0{t}", t.len()).into_bytes())
        .collect();
    let d = Distro::new(move |script, _| {
        exit(
            0,
            if script == LIST_SCRIPT {
                &list
            } else {
                &frames
            },
        )
    });
    let r = read_wsl(&d, HOME_X, &[]).await.unwrap();
    assert_eq!(r.demands.unwrap().len(), 1);
    // Neither a damaged manifest nor one that asks for nothing is a demand.
    assert_eq!(
        asked(&[("Cargo.toml", "damaged"), ("package.json", "{}")]),
        [""; 0]
    );
    let r = parse(&[(".tool-versions".into(), vec![0xff, 0xfe, b'2'])]);
    assert_eq!(
        asks(&r.demands.unwrap()),
        [".tool-versions:  (not UTF-8 text)"]
    );
}

/// Which lines about what was left out make a statement about versions of tools incomplete.
#[tokio::test]
async fn what_was_left_out_can_have_asked_for_a_tool() {
    let hides = |r: &Reading| -> Vec<String> {
        let left = r.left_out.iter().filter(|l| hides_demands(l));
        left.map(|l| l.file.clone()).collect()
    };
    let lock = "version = 4\n[[package]]\nname = \"a b\"\nversion = \"1.0.0\"\n";
    let r = parsed(&[
        ("Cargo.toml", "damaged"),
        ("a/package.json", "damaged"),
        ("b/package.json", "{\"dependencies\": {\"a b\": \"1\"}}"),
        ("Cargo.lock", lock),
        ("pnpm-lock.yaml", "damaged"),
    ]);
    assert_eq!(r.left_out.len(), 5);
    assert_eq!(hides(&r), ["Cargo.toml", "a/package.json"]);
    // Another repository is not a part of this one, and most have folders far down.
    let d = Distro::with(
        b"f 1 n/.git\0f 2 a:b/package.json\0d 0 1/2/3/4/5/6/7/8/9\0",
        b"",
    );
    let r = read_wsl(&d, HOME_X, &["client".into()]).await.unwrap();
    assert_eq!(r.left_out.len(), 4);
    assert_eq!(hides(&r), ["a:b/package.json"]);
}

/// rustup reads the old file where a folder has both.
#[test]
fn the_old_toolchain_file_counts_where_there_are_both() {
    let new = "toolchain.channel = 'stable'";
    let files = [
        ("rust-toolchain", "1.95.0"),
        ("rust-toolchain.toml", new),
        ("a/rust-toolchain.toml", new),
    ];
    assert_eq!(
        asked(&files),
        [
            "a/rust-toolchain.toml: rust stable",
            "rust-toolchain: rust 1.95.0"
        ]
    );
}

/// What is wrong with a file that names versions is told apart: as left out it would be in the printed
/// list of an online check, and hold back every scoped npm package.
#[tokio::test]
async fn files_with_versions_change_nothing_else_of_a_reading() {
    let read = async |list: Vec<u8>, frames: &'static [u8]| {
        let d = Distro::new(move |script, _| {
            exit(0, if script == LIST_SCRIPT { &list } else { frames })
        });
        let r = read_wsl(&d, HOME_X, &[]).await.unwrap();
        let demands = asks(r.demands.as_ref().unwrap());
        (Reading { demands: None, ..r }, demands)
    };
    // 400 manifests fill the limit of the others.
    let packages: Vec<u8> = (0..400)
        .flat_map(|i| format!("f 2 p/{i:03}/package.json\0").into_bytes())
        .collect();
    let frames: &[u8] = Box::leak(b"2\0{}".repeat(400).into_boxed_slice());
    let packages = [&packages[..], b"f 1 n/.git\0"].concat();
    let (plain, none) = read(packages.clone(), frames).await;
    assert!(none.is_empty() && plain.left_out.len() == 1 && !plain.scopes_unknown);

    let odd =
        b"f 3 a\nb/.nvmrc\0l 3 .nvmrc\0f 70000 x/.tool-versions\0f 1048576 y/rust-toolchain\0";
    // Also one that cannot be read, a folder with a listed name, and one in another repository.
    let deep = b"f 3 1/2/3/4/5/6/7/8/9/.node-version\0p 0 z/.nvmrc\0f 3 zz/.nvmrc\0\
        d 0 rust-toolchain\0f 3 n/a:b/.nvmrc\0";
    let one_fails: &[u8] = Box::leak([frames, b"-\0"].concat().into_boxed_slice());
    let (with, told) = read([&packages, &odd[..], deep].concat(), one_fails).await;
    assert_eq!(with, plain);
    assert_eq!(
        told,
        [
            ".: tools (files that name versions of tools are at paths steward does not accept: 1)",
            ".nvmrc: node (a link)",
            "1/2/3/4/5/6/7/8/9/.node-version: node (more than 8 folders down)",
            "x/.tool-versions:  (larger than 64 KiB)",
            "y/rust-toolchain: rust (larger than 64 KiB)",
            "z/.nvmrc: node (not a regular file on this disk)",
            "zz/.nvmrc: node (it could not be read, or changed while it was read)",
        ]
    );
    // One too many, readable or not, and none is read: a nearer one could be missing.
    let many = |n: usize| (0..n).flat_map(|i| format!("f 1 v/{i}/.nvmrc\0").into_bytes());
    let list: Vec<u8> = packages
        .iter()
        .copied()
        .chain(many(396))
        .chain(odd.iter().copied())
        .collect();
    let more = [&list[..], b"l 1 w/.nvmrc\0f 1 w/.node-version\0"].concat();
    let (with, told) = read(more, frames).await;
    assert_eq!(with, plain);
    assert_eq!(
        told,
        [
            ".:  (401 files name versions of tools; steward reads at most 400)",
            ".: tools (files that name versions of tools are at paths steward does not accept: 1)",
        ]
    );
    // 1 MiB of them together.
    let mut files: Vec<Entry> = (1..17)
        .map(|i| entry(&format!("a/{i:02}/.nvmrc"), Kind::File, 65536))
        .collect();
    files.push(entry("rust-toolchain", Kind::File, 65536));
    let s = selection(&files);
    assert_eq!((s.files.len(), s.left_out.len()), (16, 0));
    assert_eq!(
        asks(&s.unread),
        ["a/16/.nvmrc: node (all of its kind together are larger than 1 MiB)"]
    );
}

fn entry(path: &str, kind: Kind, size: u64) -> Entry {
    Entry {
        path: path.into(),
        kind,
        size,
    }
}

fn selection(entries: &[Entry]) -> Selection {
    select(entries, &[])
}

fn selected(entries: &[Entry]) -> Vec<String> {
    select(entries, &[])
        .files
        .into_iter()
        .map(|(f, _)| f)
        .collect()
}

/// The one decision about what is opened, on a listing that lies.
#[test]
fn only_listed_names_at_plain_paths_are_selected() {
    for path in [
        "../x/Cargo.lock",
        "/etc/Cargo.lock",
        "a//Cargo.lock",
        "a/../Cargo.lock",
        "./Cargo.lock",
        "C:\\x\\Cargo.lock",
        "C:/x/Cargo.lock",
        "a\\b/Cargo.lock",
        "a\nb/Cargo.lock",
        "a\tb/Cargo.lock",
        "a\u{202e}b/Cargo.lock",
        ".env",
        ".npmrc",
        "credentials.json",
        "cargo.lock",
        "Cargo.lock.bak",
        "go.sum",
        "vendor/x/go.mod",
        ".yarnrc.yml",
        ".yarnrc",
        ".yarn/yarn.lock",
        "uv.toml",
        "requirements.txt",
        "pylock.dev.toml",
        "venv/Lib/site-packages/x/yarn.lock",
        ".github/package.json",
        ".github/action.yml",
        ".github/x.yml",
        ".github/x/action.yml",
        ".github/workflows/a.json",
        ".github/workflows/a.YML",
        ".github/workflows/sub/a.yml",
        ".github/workflows/action.yml/a.yml",
        ".github/actions/a.yml",
        ".github/actions/x/package.json",
        ".github/actions/x/compose.yaml",
        ".github/Dockerfile",
        ".github/workflows/Dockerfile",
        ".github/actions/x/node_modules/y/action.yml",
        ".github/actions/.x/action.yml",
        "dockerfile",
        "x.dockerfile",
        ".Dockerfile",
        "Dockerfile.dev",
        "Containerfile",
        "compose.override.yaml",
        "vendor/x/Dockerfile",
        ".github/actions-old/action.yml",
        ".GitHub/workflows/a.yml",
        "a/.github/workflows/a.yml",
        "a/.github/actions/x/action.yml",
        "workflows/a.yml",
        ".gitea/workflows/a.yml",
        "Library/PackageCache/x/package.json",
        "game/library/packagecache/x/package.json",
        ".nvmrc.bak",
        ".cache/.nvmrc",
        "node_modules/x/.tool-versions",
        "node_modules/x/package.json",
        "a/target/package/x/Cargo.toml",
        "vendor/x/Cargo.toml",
        "dist/package.json",
        "tests/fixtures/x/package.json",
        "__fixtures__/package.json",
        "testdata/package.json",
        "Node_Modules/x/package.json",
        "TARGET/package.json",
        ".cache/x/package.json",
        "",
    ] {
        assert_eq!(selected(&[entry(path, Kind::File, 1)]), [""; 0], "{path:?}");
    }
    let good = [
        ".github/actions/a/Dockerfile",
        ".github/actions/a/b/action.yaml",
        ".github/actions/action.yml",
        ".github/workflows/a b.yaml",
        ".github/workflows/action.yml",
        "Cargo.lock",
        "Cargo.toml",
        "Dockerfile",
        "Library/x/package.json",
        "PackageCache/x/package.json",
        "a/Dockerfile",
        "a/action.yml",
        "a/api.Dockerfile",
        "a/b/package-lock.json",
        "a/package.json",
        "action.yaml",
        "compose.yaml",
        "compose.yml",
        "docker-compose.yaml",
        "docker-compose.yml",
        "go.mod",
        "go.work",
        "poetry.lock",
        "pylock.toml",
        "pyproject.toml",
        "uv.lock",
        "w x/pnpm-lock.yaml",
        "x/.node-version",
        "x/.nvmrc",
        "x/.tool-versions",
        "x/rust-toolchain",
        "x/rust-toolchain.toml",
        "x/yarn.lock",
    ];
    let entries: Vec<Entry> = good.iter().rev().map(|p| entry(p, Kind::File, 1)).collect();
    assert_eq!(selected(&entries), good, "sorted by path");
}

/// Of a file that only says which actions are used, everything that is wrong is told by its name, and never as something that
/// can have named an owner of the repository's own packages.
#[test]
fn files_that_name_actions_have_limits_of_their_own() {
    const MIB: u64 = 1024 * 1024;
    let over = "the first of those over the limits for workflows, actions and container files, 400 files and 4 MiB together";
    let why = |entries: &[Entry]| -> Vec<String> {
        let all = selection(entries).left_out.into_iter();
        all.map(|l| format!("{}: {}", l.file, l.why)).collect()
    };
    let workflow =
        |n: usize, size: u64| entry(&format!(".github/workflows/{n:03}.yml"), Kind::File, size);
    let mut many: Vec<Entry> = (0..700).map(|n| workflow(n, 1)).collect();
    many.extend((0..800).map(|n| entry(&format!("p/{n}/package.json"), Kind::File, 1)));
    assert_eq!(
        selection(&many).files.len(),
        1200,
        "no other file goes for one"
    );
    assert_eq!(
        why(&many),
        [format!(".github/workflows/400.yml: {over}: 300")]
    );
    // However many container files there are nearer the top.
    let mut many: Vec<Entry> = (0..400)
        .map(|n| entry(&format!("{n:03}/Dockerfile"), Kind::File, 1))
        .collect();
    many.push(workflow(1, 1));
    many.push(entry("a/b/c/action.yml", Kind::File, 1));
    let files = selected(&many);
    assert!(files.len() == 400 && files.contains(&"a/b/c/action.yml".to_string()));
    assert_eq!(files[0], ".github/workflows/001.yml");
    assert_eq!(why(&many), [format!("398/Dockerfile: {over}: 2")]);
    let large: Vec<Entry> = (0..5).map(|n| workflow(n, MIB)).collect();
    assert_eq!(
        why(&large),
        [format!(".github/workflows/004.yml: {over}: 1")]
    );
    assert_eq!(
        why(&[
            entry(".github/workflows/actions.lock", Kind::File, 1),
            entry(".github/workflows/a.yml", Kind::Link, 1),
            entry(".github/workflows/a\nb.yml", Kind::File, 1),
            entry(".github/workflows/big.yml", Kind::File, MIB + 1),
            entry(".github/workflows/f.yml", Kind::Other, 0),
            entry("a:b/Action.yml", Kind::File, 1),
            entry("a:b/Dockerfile", Kind::File, 1),
            entry("a:c/dockerfile", Kind::File, 1),
            entry("a:c/x.Dockerfile", Kind::File, 1),
            entry("x/actions.lock", Kind::File, 1),
            entry("x/Action.yml", Kind::File, 1),
        ]),
        [
            ".github/workflows/a.yml: a link",
            ".github/workflows/ab.yml: a name steward does not accept",
            ".github/workflows/actions.lock: GitHub's lock file: it pins the tags in the workflows to commits, and steward does not read it",
            ".github/workflows/big.yml: larger than 1 MiB",
            ".github/workflows/f.yml: not a regular file on this disk",
            "a:b/Action.yml: a name steward does not accept",
            "a:b/Dockerfile: a name steward does not accept",
            "a:c/dockerfile: a name steward does not accept",
            "a:c/x.Dockerfile: a name steward does not accept",
            "x/action.yml: its name is written with other capitals; steward reads it only when it is written like this",
        ]
    );
}

#[test]
fn links_other_kinds_and_nested_repositories_are_left_out_with_why() {
    let s = selection(&[
        entry(".git", Kind::Git, 0),
        entry("Cargo.toml", Kind::File, 1),
        entry("a/Cargo.toml", Kind::Link, 1),
        entry("b/Cargo.toml", Kind::Other, 1),
        entry("sub/.git", Kind::Git, 0),
        entry("sub/Cargo.toml", Kind::File, 1),
        entry("sub/deeper/Cargo.toml", Kind::File, 1),
        entry("subway/Cargo.toml", Kind::File, 1),
        entry("a\nb/.git", Kind::Git, 0),
    ]);
    let files: Vec<&str> = s.files.iter().map(|(f, _)| f.as_str()).collect();
    assert_eq!(files, ["Cargo.toml", "subway/Cargo.toml"]);
    let why: Vec<(&str, &str)> = s
        .left_out
        .iter()
        .map(|l| (l.file.as_str(), l.why.as_str()))
        .collect();
    assert_eq!(
        why,
        [
            ("a/Cargo.toml", "a link"),
            ("b/Cargo.toml", "not a regular file on this disk"),
            (
                "sub",
                "another repository; register it by itself to read it"
            ),
        ]
    );
}

/// Windows, macOS and WSL on a drive of Windows open such a file for the usual name.
#[test]
fn a_name_in_other_capitals_is_left_out_and_named() {
    let s = selection(&[
        entry("a\nb/PyProject.toml", Kind::File, 1),
        entry("n/.git", Kind::Git, 0),
        entry("n/Go.Mod", Kind::File, 1),
        entry("vendor/Package.json", Kind::File, 1),
        entry("x/Package.JSON", Kind::File, 1),
        entry("x/.NVMRC", Kind::File, 1),
    ]);
    assert!(s.files.is_empty() && s.unread.is_empty());
    let why: Vec<&str> = s.left_out.iter().map(|l| l.why.as_str()).collect();
    assert_eq!(
        why,
        [
            "a path steward does not accept",
            "another repository; register it by itself to read it",
            "its name is written with other capitals; steward reads it only when it is written like this",
        ]
    );
    assert_eq!(s.left_out[2].file, "x/package.json");
}

#[test]
fn what_is_over_a_limit_is_left_out_and_named() {
    const MIB: u64 = 1024 * 1024;
    let why = |entries: &[Entry]| {
        let s = select(entries, &[]);
        let left: Vec<String> = s
            .left_out
            .iter()
            .map(|l| format!("{}: {}", l.file, l.why))
            .collect();
        (s.files.len(), left)
    };
    assert_eq!(
        why(&[
            entry("Cargo.lock", Kind::File, 8 * MIB),
            entry("Cargo.toml", Kind::File, MIB),
            entry("a/Cargo.lock", Kind::File, 8 * MIB + 1),
            entry("a/package.json", Kind::File, MIB + 1),
        ]),
        (
            2,
            vec![
                "a/Cargo.lock: larger than 8 MiB".to_string(),
                "a/package.json: larger than 1 MiB".into()
            ]
        )
    );
    // 24 MiB together, then one byte more.
    let locks = |last: u64| {
        let mut e: Vec<Entry> = (0..3)
            .map(|i| entry(&format!("{i}/Cargo.lock"), Kind::File, 8 * MIB))
            .collect();
        e.push(entry("a/b/Cargo.lock", Kind::File, last));
        why(&e)
    };
    assert_eq!(locks(0), (4, vec![]));
    assert_eq!(
        locks(1),
        (
            3,
            vec!["a/b/Cargo.lock: all files together are larger than 24 MiB".to_string()]
        )
    );
    // 800 files; the lock file at the top is kept although it sorts last.
    let mut many: Vec<Entry> = (0..800)
        .map(|i| entry(&format!("p/{i}/package.json"), Kind::File, 1))
        .collect();
    many.push(entry("pnpm-lock.yaml", Kind::File, 1));
    assert_eq!(
        why(&many),
        (
            800,
            vec![".: files over the limit of 800 in one repository: 1".to_string()]
        )
    );
    assert!(selected(&many).contains(&"pnpm-lock.yaml".to_string()));
    assert_eq!(
        selected(&[entry("1/2/3/4/5/6/7/8/Cargo.toml", Kind::File, 1)]).len(),
        1
    );
    assert_eq!(
        why(&[entry("1/2/3/4/5/6/7/8/9/Cargo.toml", Kind::File, 1)]),
        (
            0,
            vec!["1/2/3/4/5/6/7/8/9/Cargo.toml: more than 8 folders down".to_string()]
        )
    );
}

/// A temporary folder with `.git`, deleted at the end.
struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("steward-repo-{}-{n}", std::process::id()));
        std::fs::create_dir_all(dir.join("repo/.git")).unwrap();
        Self(std::fs::canonicalize(dir).unwrap())
    }

    /// The repository's folder as `canonicalize` gives it.
    fn root(&self) -> PathBuf {
        self.0.join("repo")
    }

    /// The path to register.
    fn path(&self) -> String {
        host_folder(self.root().to_str().unwrap()).unwrap()
    }

    /// Writes a file beside or below the repository's folder.
    fn write(&self, file: &str, text: &str) {
        let path = self
            .0
            .join(file.replace('/', std::path::MAIN_SEPARATOR_STR));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A folder link that needs no privilege: a junction on Windows, a symbolic link elsewhere.
fn link_folder(to: &Path, link: &Path) {
    #[cfg(windows)]
    {
        let plain = |p: &Path| p.to_str().unwrap().replace(r"\\?\", "");
        let done = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J", &plain(link), &plain(to)])
            .output()
            .unwrap();
        assert!(done.status.success(), "{done:?}");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, link).unwrap();
}

const MARKER: &str = "marker-hunter2";

fn manifest(name: &str) -> String {
    format!("{{\"dependencies\": {{\"{name}\": \"1\"}}}}")
}

fn names(r: &Reading) -> Vec<&str> {
    let packages = r.projects.iter().flat_map(|p| &p.packages);
    packages.map(|p| p.name.as_str()).collect()
}

/// A workflow that uses one action.
fn workflow(action: &str) -> String {
    format!("jobs: {{a: {{steps: [{{uses: {action}@v1}}]}}}}")
}

/// Files in and around `.github`, those that may be read and those that may not, for the host's walk and the script's.
fn github(t: &Temp) {
    t.write("repo/.github/workflows/a.yml", &workflow("shown/a"));
    t.write("repo/.github/workflows/b.yaml", &workflow("shown/b"));
    t.write("repo/.github/workflows/broken.yml", "jobs: [");
    t.write("repo/.github/workflows/actions.lock", MARKER);
    let own = "runs: {steps: [{uses: shown/c@v1}]}";
    t.write("repo/.github/actions/x/action.yml", own);
    t.write("repo/.github/actions/y/action.yaml", own);
    t.write("repo/.github/actions/x/Dockerfile", "FROM shown:1\n");
    t.write("repo/.github/actions/x/y.Dockerfile", "FROM shown:2\n");
    for file in [
        "x.yml",
        "package.json",
        "action.yml",
        "other/action.yml",
        "workflows/a.json",
        "workflows/sub/a.yml",
        "workflows/dir.yml/a.yml",
        "actions/x/package.json",
        "actions/x/a.yml",
        "actions/x/compose.yaml",
        "Dockerfile",
        "actions/x/node_modules/y/action.yml",
        "actions/.x/action.yml",
    ] {
        t.write(&format!("repo/.github/{file}"), &workflow(MARKER));
    }
    t.write("repo/a/.github/workflows/a.yml", &workflow(MARKER));
    // Not even looked into, so it is no other repository to tell of.
    t.write("repo/.github/other/.git/config", MARKER);
}

/// What `github` gives: the workflow that is damaged is named, and holds nothing back.
fn has_github(r: &Reading) {
    let found: Vec<&Project> = r
        .projects
        .iter()
        .filter(|p| p.manager == Manager::GithubActions)
        .collect();
    let [p] = &found[..] else { panic!("{r:?}") };
    assert_eq!(
        lines(p),
        [
            "shown/a v1 Unnamed .github/workflows/a.yml:named there:-",
            "shown/b v1 Unnamed .github/workflows/b.yaml:named there:-",
            "shown/c v1 Unnamed .github/actions/x/action.yml:named there:- .github/actions/y/action.yaml:named there:-",
        ]
    );
    assert_eq!(p.unread, [".github/workflows/actions.lock"]);
    let images = r
        .projects
        .iter()
        .find(|p| p.manager == Manager::Docker)
        .unwrap();
    assert_eq!(
        lines(images),
        [
            "shown 1 Unnamed .github/actions/x/Dockerfile:named there:-",
            "shown 2 Unnamed .github/actions/x/y.Dockerfile:named there:-",
        ]
    );
    let left: Vec<String> = left_out(r)
        .into_iter()
        .filter(|l| l.starts_with(".github"))
        .collect();
    assert_eq!(
        left,
        [
            ".github/workflows/actions.lock: GitHub's lock file: it pins the tags in the workflows to commits, and steward does not read it",
            ".github/workflows/broken.yml: not valid YAML (line 2)",
        ]
    );
    assert!(!r.scopes_unknown && !r.module_owners_unknown);
    assert!(!serde_json::to_string(r).unwrap().contains(MARKER));
}

#[test]
fn of_github_only_workflows_and_own_actions_are_read() {
    let t = Temp::new();
    t.write("repo/.git/config", "");
    github(&t);
    has_github(&read_host(&t.path(), &[]).unwrap());
    // Whatever was selected, one file is refused by itself.
    for file in [
        "workflows/sub/a.yml",
        "package.json",
        "other/action.yml",
        "actions/x/a.yml",
    ] {
        assert!(
            read_file(&t.root(), &format!(".github/{file}")).is_err(),
            "{file}"
        );
    }

    // A link in the way is not followed.
    let t = Temp::new();
    t.write("repo/.git/config", "");
    t.write("outside/workflows/a.yml", &workflow(MARKER));
    link_folder(&t.0.join("outside"), &t.root().join(".github"));
    assert_eq!(read_host(&t.path(), &[]).unwrap().projects, []);
    std::fs::remove_dir(t.root().join(".github"))
        .or_else(|_| std::fs::remove_file(t.root().join(".github")))
        .unwrap();
    std::fs::create_dir(t.root().join(".github")).unwrap();
    link_folder(
        &t.0.join("outside/workflows"),
        &t.root().join(".github/workflows"),
    );
    assert_eq!(read_host(&t.path(), &[]).unwrap().projects, []);
}

/// Every other file and folder holds a marker, most of them as a package that would show.
#[test]
fn only_the_listed_files_of_the_repository_itself_are_read() {
    let t = Temp::new();
    t.write("repo/package.json", &manifest("shown"));
    t.write(
        "repo/sub dir/Cargo.toml",
        "[package]\nname = \"x\"\n[dependencies]\nalso-shown = \"1\"\n",
    );
    for file in [
        ".env",
        ".npmrc",
        "credentials.json",
        ".git/config",
        "README.md",
        "devEngines.json",
    ] {
        t.write(&format!("repo/{file}"), MARKER);
    }
    // A folder can have the name of a file with versions. What is in it counts.
    t.write("repo/rust-toolchain/package.json", "{\"name\": \"@own/x\"}");
    t.write("repo/rust-toolchain/.nvmrc", "22");
    t.write("repo/action.yml/package.json", "{\"name\": \"@own-too/x\"}");
    for folder in [
        ".git",
        "node_modules/x",
        "target",
        "vendor/x",
        "dist",
        "a/fixtures",
        "a/__fixtures__",
        "a/testdata",
        "a/Library/PackageCache/x",
        ".hidden",
        "nested",
        "nested/below",
    ] {
        t.write(&format!("repo/{folder}/package.json"), &manifest(MARKER));
        t.write(&format!("repo/{folder}/.nvmrc"), "18");
    }
    t.write("repo/nested/.git", "gitdir: elsewhere");
    t.write("repo/other/.Git/config", MARKER);
    t.write("repo/other/package.json", &manifest(MARKER));
    let r = read_host(&t.path(), &[]).unwrap();
    assert_eq!(names(&r), ["shown", "also-shown"]);
    assert_eq!(r.own_scopes, ["@own", "@own-too"]);
    assert!(!r.scopes_unknown);
    assert_eq!(
        asks(r.demands.as_ref().unwrap()),
        ["rust-toolchain/.nvmrc: node 22"]
    );
    assert_eq!(
        left_out(&r),
        [
            "nested: another repository; register it by itself to read it",
            "other: another repository; register it by itself to read it"
        ]
    );
    assert!(!serde_json::to_string(&r).unwrap().contains(MARKER));
}

#[test]
fn nothing_is_read_through_a_link() {
    let t = Temp::new();
    t.write("repo/package.json", &manifest("shown"));
    t.write("outside/package.json", &manifest(MARKER));
    t.write("repo/inside/Cargo.toml", "[package]\nname = \"x\"\n");
    t.write("outside/.nvmrc", "18");
    link_folder(&t.0.join("outside"), &t.root().join("linked"));
    link_folder(&t.0.join("outside"), &t.root().join("rust-toolchain"));
    // A link that has a listed name itself.
    std::fs::create_dir(t.root().join("odd")).unwrap();
    link_folder(
        &t.0.join("outside"),
        &t.root().join("odd").join("package.json"),
    );
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        t.0.join("outside/package.json"),
        t.root().join("inside/package.json"),
    )
    .unwrap();

    let r = read_host(&t.path(), &[]).unwrap();
    assert_eq!(names(&r), ["shown"]);
    let mut want = vec!["odd/package.json: a link"];
    if cfg!(unix) {
        want.insert(0, "inside/package.json: a link");
    }
    assert_eq!(left_out(&r), want);
    assert_eq!(asks(&r.demands.unwrap()), ["rust-toolchain: rust (a link)"]);

    // The reading step refuses by itself, whatever was selected.
    let read = |file: &str| read_file(&t.root(), file);
    assert_eq!(read("package.json").unwrap(), manifest("shown").as_bytes());
    assert_eq!(read("linked/package.json"), Err("a link".into()));
    assert_eq!(read("odd/package.json"), Err("a link".into()));
    if cfg!(unix) {
        assert_eq!(read("inside/package.json"), Err("a link".into()));
    }
    for file in [
        "../outside/package.json",
        "a/../package.json",
        ".git",
        "Cargo.toml.bak",
        "",
    ] {
        assert!(read(file).is_err(), "{file}");
    }
    let outside = t.0.join("outside").join("package.json");
    assert!(
        read(
            &outside
                .to_str()
                .unwrap()
                .replace(r"\\?\", "")
                .replace('\\', "/")
        )
        .is_err()
    );

    // The registered path is itself a link.
    link_folder(&t.root(), &t.0.join("alias"));
    let alias = t.0.join("alias").to_str().unwrap().replace(r"\\?\", "");
    assert_eq!(host_folder(&alias).unwrap(), t.path(), "adding resolves it");
    let why = read_host(&alias, &[]).unwrap_err();
    assert!(why.contains(&format!("is really {}", t.path())), "{why}");
}

#[test]
fn a_file_that_grew_or_is_not_a_file_is_refused_when_it_is_read() {
    let t = Temp::new();
    t.write("repo/package.json", &" ".repeat(1024 * 1024));
    assert_eq!(
        read_file(&t.root(), "package.json").unwrap().len(),
        1024 * 1024
    );
    t.write("repo/package.json", &" ".repeat(1024 * 1024 + 1));
    assert_eq!(
        read_file(&t.root(), "package.json"),
        Err("larger than 1 MiB".into())
    );
    std::fs::create_dir(t.root().join("Cargo.toml")).unwrap();
    assert_eq!(
        read_file(&t.root(), "Cargo.toml"),
        Err("not a regular file on this disk".into())
    );
    assert_eq!(
        left_out(&read_host(&t.path(), &[]).unwrap()),
        [
            "Cargo.toml: not a regular file on this disk",
            "package.json: larger than 1 MiB"
        ]
    );
}

/// It can lead to a network share, so that it is there is enough.
#[test]
fn a_git_folder_that_is_a_link_is_not_followed() {
    let t = Temp::new();
    std::fs::remove_dir(t.root().join(".git")).unwrap();
    link_folder(&t.0.join("nowhere"), &t.root().join(".git"));
    assert!(!t.root().join(".git").exists());
    assert_eq!(left_out(&read_host(&t.path(), &[]).unwrap()), [""; 0]);
}

#[tokio::test]
async fn a_folder_that_may_not_be_read_is_not_entered_nor_trusted_to_be_left_out() {
    let withheld = ["Client [x]*?", "a/work", r"b\c"].map(String::from);
    let d = Distro::with(
        b"f 2 client [x]*?/package.json\0f 2 A/Work/deep/package.json\0f 2 a/works/package.json\0",
        b"2\0{}",
    );
    let r = read_wsl(&d, HOME_X, &withheld).await.unwrap();
    let calls = d.calls.into_inner().unwrap();
    assert_eq!(
        calls[0].1,
        [
            HOME_X,
            "-ipath",
            r"./Client \[x]\*\?",
            "-prune",
            "-o",
            "-ipath",
            "./a/work",
            "-prune",
            "-o",
            "-ipath",
            r"./b\\c",
            "-prune",
            "-o"
        ]
    );
    assert_eq!(left_out(&r).len(), 3);
    let entries = [
        "a/work/package.json",
        "A/WORK/x/package.json",
        "a/works/package.json",
    ]
    .map(|p| entry(p, Kind::File, 1));
    let s = select(&entries, &withheld);
    assert_eq!(s.files, [("a/works/package.json".to_string(), 1)]);

    // The lock file above it lists it as a member, with what it asks for.
    let t = Temp::new();
    t.write(
        "repo/package-lock.json",
        r#"{"lockfileVersion": 3, "packages": {
            "": {"dependencies": {"shared": "1", "mine": "1", "@types/node": "1"}},
            "client": {"dependencies": {"shared": "2", "theirs": "1"}},
            "node_modules/shared": {"version": "1.0.0"},
            "node_modules/mine": {"version": "1.0.0"},
            "node_modules/@types/node": {"version": "1.0.0"},
            "node_modules/theirs": {"version": "1.0.0"}}}"#,
    );
    t.write("repo/client/package.json", &manifest(MARKER));
    // Entering it would show in a line about folders that are too deep.
    t.write("repo/client/2/3/4/5/6/7/8/9/x", "");
    let r = read_host(&t.path(), &["Client".into()]).unwrap();
    // Who needs a package can be the folder's own.
    let packages = r.projects.iter().flat_map(|p| &p.packages);
    assert!(packages.clone().count() > 0 && packages.clone().all(|p| p.needed_by.is_none()));
    let dropped = |n: usize| {
        format!(".: indirect packages, since a professional folder can be what needs them: {n}")
    };
    assert_eq!(
        left_out(&r),
        [
            "Client: registered as professional, not read".to_string(),
            dropped(1)
        ]
    );
    assert_eq!(r.projects.len(), 1);
    assert_eq!(r.projects[0].members, ["."]);
    assert_eq!(
        lines(&r.projects[0]),
        [
            "@types/node 1.0.0 Unnamed .:normal:1",
            "mine 1.0.0 Unnamed .:normal:1",
            "shared 1.0.0 Unnamed .:normal:1"
        ]
    );
    // The folder can have any scope, and the others can use its packages.
    assert!(r.scopes_unknown && r.module_owners_unknown && !r.outdated());

    // Cargo's lists the folder's own package too, and nothing in it says whose the others are.
    let t = Temp::new();
    let locked = |name: &str, source: &str, needs: &str| {
        format!(
            "[[package]]\nname = \"{name}\"\nversion = \"0.1.0\"\n{source}\ndependencies = [{needs}]\n"
        )
    };
    let public = "source = \"registry+https://github.com/rust-lang/crates.io-index\"";
    let lock = [
        locked("mine", "", "\"serde\""),
        locked("client", "", &format!("\"{MARKER}-a\", \"serde\"")),
        locked("serde", public, "\"serde_core\""),
        locked("serde_core", public, ""),
        locked(&format!("{MARKER}-a"), public, &format!("\"{MARKER}-b\"")),
        locked(&format!("{MARKER}-b"), public, ""),
    ];
    t.write(
        "repo/Cargo.lock",
        &format!("version = 4\n{}", lock.concat()),
    );
    t.write(
        "repo/mine/Cargo.toml",
        "[package]\nname = \"mine\"\nversion = \"0.1.0\"\n[dependencies]\nserde = \"0.1\"\n",
    );
    t.write(
        "repo/client/Cargo.toml",
        "[package]\nname = \"client\"\nversion = \"0.1.0\"\n",
    );
    let r = read_host(&t.path(), &["client".into()]).unwrap();
    assert_eq!(r.projects[0].members, ["mine"]);
    assert_eq!(
        lines(&r.projects[0]),
        ["serde 0.1.0 Public mine:normal:0.1"]
    );
    assert_eq!(left_out(&r)[1], dropped(4));
    let r = read_host(&t.path(), &[]).unwrap();
    assert_eq!(r.projects[0].packages.len(), 4, "all of it otherwise");
    // A copy with the same name and version does not take on what only the folder declares.
    t.write(
        "repo/client-old/Cargo.toml",
        "[package]\nname = \"client\"\nversion = \"0.1.0\"\n",
    );
    let r = read_host(&t.path(), &["client".into()]).unwrap();
    assert_eq!(r.projects[0].members, ["client-old", "mine"]);
    assert_eq!(
        lines(&r.projects[0]),
        ["serde 0.1.0 Public mine:normal:0.1"]
    );
}

/// The attribute a cloud folder's placeholder carries; opening it would download it.
#[cfg(windows)]
#[test]
fn a_file_that_is_only_in_the_cloud_is_not_opened() {
    let t = Temp::new();
    t.write("repo/package.json", &manifest(MARKER));
    let file = t
        .root()
        .join("package.json")
        .to_str()
        .unwrap()
        .replace(r"\\?\", "");
    let done = std::process::Command::new("attrib")
        .args(["+O", &file])
        .output()
        .unwrap();
    assert!(done.status.success(), "{done:?}");
    let r = read_host(&t.path(), &[]).unwrap();
    assert_eq!(
        left_out(&r),
        ["package.json: not a regular file on this disk"]
    );
    assert!(read_file(&t.root(), "package.json").is_err());

    t.write("repo/cloud/package.json", &manifest(MARKER));
    let folder = file.replace("package.json", "cloud");
    let done = std::process::Command::new("attrib")
        .args(["+O", &folder, "/D"])
        .output()
        .unwrap();
    assert!(done.status.success(), "{done:?}");
    assert_eq!(
        left_out(&read_host(&t.path(), &[]).unwrap()),
        [
            "cloud: a folder that is not on this disk",
            "package.json: not a regular file on this disk"
        ]
    );
    std::fs::remove_file(t.root().join("package.json")).unwrap();
    let r = read_host(&t.path(), &[]).unwrap();
    assert!(
        r.left_out.len() == 1 && r.scopes_unknown,
        "the folder can hold one"
    );
    // Only workflows are looked for there, and they name no owner.
    std::fs::remove_dir_all(t.root().join("cloud")).unwrap();
    t.write("repo/.github/workflows/a.yml", &workflow("a/b"));
    let folder = file.replace("package.json", ".github");
    let done = std::process::Command::new("attrib")
        .args(["+O", &folder, "/D"])
        .output()
        .unwrap();
    assert!(done.status.success(), "{done:?}");
    let r = read_host(&t.path(), &[]).unwrap();
    assert_eq!(left_out(&r), [".github: a folder that is not on this disk"]);
    assert!(!r.scopes_unknown && !r.module_owners_unknown);
    assert!(!r.left_out.iter().any(hides_demands));
}

/// uv can put another index in the place of PyPI, and a `pyproject.toml` anywhere in the repository can say so.
#[test]
fn a_pyproject_that_was_not_read_could_have_named_another_index() {
    let lock = "version = 1\n[[package]]\nname = \"a\"\nversion = \"1\"\nsource = { registry = \"https://pypi.org/simple\" }\n";
    let proxy = "[[tool.uv.proxy-index]]\nurl = \"https://index.acme.example\"\n";
    let large = format!("#{}", " ".repeat(1 << 20));
    for (other, content, origin, notes) in [
        ("pyproject.toml", "", Origin::Public, 0),
        ("pyproject.toml", proxy, Origin::Unnamed, 2),
        ("pyproject.toml", "<<<<<<< HEAD\n", Origin::Unnamed, 2),
        ("pyproject.toml", &large, Origin::Unnamed, 2),
        // `uv export -o` writes a pylock.toml to any other folder.
        ("y/pyproject.toml", proxy, Origin::Unnamed, 2),
        // Never opened, so nobody knows what it says.
        ("x/uv.toml", "", Origin::Unnamed, 2),
        ("vendor/uv.toml", "", Origin::Public, 0),
        ("y/z/pyproject.toml", &large, Origin::Unnamed, 2),
        ("1/2/3/4/5/6/7/8/9/pyproject.toml", proxy, Origin::Public, 1),
    ] {
        let t = Temp::new();
        t.write("repo/x/uv.lock", lock);
        t.write("repo/x/pyproject.toml", "");
        t.write(&format!("repo/{other}"), content);
        let r = read_host(&t.path(), &[]).unwrap();
        assert_eq!(r.projects[0].packages[0].origin, origin, "{other}");
        assert_eq!(r.left_out.len(), notes, "{:?}", r.left_out);
        assert_eq!(
            origin == Origin::Unnamed,
            left_out(&r)
                .iter()
                .any(|l| l.starts_with("x/uv.lock: which index")),
            "the list says why"
        );
        holds_no_address(&r);
    }
    // Nobody reads what a professional folder says.
    let t = Temp::new();
    let app = "[[package]]\nname = \"app\"\nversion = \"1\"\nsource = { virtual = \".\" }\n[package.metadata]\nrequires-dist = [{ name = \"a\" }]\n";
    t.write("repo/x/uv.lock", &format!("{lock}{app}"));
    t.write("repo/x/pyproject.toml", "");
    t.write("repo/work/pyproject.toml", "");
    for (withheld, origin) in [
        (vec![], Origin::Public),
        (vec!["work".into()], Origin::Unnamed),
    ] {
        let r = read_host(&t.path(), &withheld).unwrap();
        assert_eq!(r.projects[0].packages[0].origin, origin, "{withheld:?}");
    }
    // The standard's lock file, and none beside it.
    let alone = "lock-version = \"1.0\"\n[[packages]]\nname = \"a\"\nversion = \"1\"\nindex = \"https://pypi.org/simple\"\n";
    let r = parsed(&[("pylock.toml", alone)]);
    assert_eq!(r.projects[0].packages[0].origin, Origin::Unnamed);
    // Windows opens this one for `pyproject.toml`, macOS as a rule, and WSL on a drive of Windows.
    for (nested, origin) in [(false, Origin::Unnamed), (true, Origin::Public)] {
        let t = Temp::new();
        t.write("repo/x/uv.lock", lock);
        t.write("repo/x/pyproject.toml", "");
        t.write("repo/y/PyProject.toml", proxy);
        if nested {
            t.write("repo/y/.git/HEAD", "");
        }
        let r = read_host(&t.path(), &[]).unwrap();
        assert_eq!(r.projects[0].packages[0].origin, origin);
        let named = "y/pyproject.toml: its name is written with other capitals; steward reads it only when it is written like this";
        assert_eq!(left_out(&r).contains(&named.to_string()), !nested);
    }
}

#[test]
fn folders_too_deep_are_named() {
    let t = Temp::new();
    t.write("repo/1/2/3/4/5/6/7/8/package.json", &manifest("shown"));
    t.write("repo/1/2/3/4/5/6/7/8/9/package.json", &manifest(MARKER));
    let r = read_host(&t.path(), &[]).unwrap();
    assert_eq!(names(&r), ["shown"]);
    assert_eq!(
        left_out(&r),
        [".: folders more than 8 levels down were not searched"]
    );
    assert!(!r.scopes_unknown, "deep folders are common");
}

#[test]
fn a_folder_that_is_no_repository_is_refused() {
    let t = Temp::new();
    t.write("plain/package.json", &manifest(MARKER));
    t.write("file", "");
    let at = |p: &str| t.0.join(p).to_str().unwrap().replace(r"\\?\", "");
    for (path, says) in [
        (at("plain"), "has no .git at its top"),
        (at("file"), "is not a folder"),
        (at("gone"), "cannot be read"),
        (
            std::env::home_dir().unwrap().to_str().unwrap().to_string(),
            "is your home folder",
        ),
        (
            if cfg!(windows) { "C:\\" } else { "/" }.to_string(),
            "not a whole drive or file system",
        ),
    ] {
        for why in [
            host_folder(&path).unwrap_err(),
            read_host(&path, &[]).unwrap_err(),
        ] {
            assert!(why.contains(says), "{path}: {why}");
        }
    }
}

#[test]
fn the_text_of_a_path_is_checked_for_its_system() {
    for (path, windows) in [
        ("D:\\code\\x y", true),
        ("d:/code", true),
        ("/home/user/x:y", false),
    ] {
        assert_eq!(check_path(path, windows), Ok(()), "{path}");
    }
    for (path, windows, says) in [
        ("code", true, "must be absolute"),
        ("\\code", true, "must be absolute"),
        ("D:code", true, "must be absolute"),
        ("/home/user/x", true, "must be absolute"),
        ("D:\\", true, "whole drive"),
        ("D:\\a\\..\\b", true, "\"..\""),
        ("D:\\a\\\\b", true, "\"\""),
        ("D:\\a\\C:\\b", true, "colon"),
        ("\\\\server\\share\\x", true, "local drive"),
        ("//server/share/x", true, "local drive"),
        ("\\\\?\\D:\\x", true, "local drive"),
        (
            "\\\\wsl.localhost\\Ubuntu\\home\\x",
            true,
            "--env wsl:<distro>",
        ),
        ("\\\\WSL$\\Ubuntu\\home\\x", true, "--env wsl:<distro>"),
        ("D:\\a\nb", true, "control character"),
        ("D:\\client.\\x", true, "dot or a space"),
        ("D:\\client ", true, "dot or a space"),
        ("home/x", false, "must be absolute"),
        ("D:\\code", false, "must be absolute"),
        ("/", false, "whole drive or file system"),
        ("/home/./x", false, "\".\""),
        ("/home/../x", false, "\"..\""),
        ("/home//x", false, "\"\""),
        ("/home/x/", false, "\"\""),
        ("/home/\u{1b}[31mx", false, "control character"),
    ] {
        let why = check_path(path, windows).unwrap_err();
        assert!(why.contains(says), "{path}: {why}");
    }
}

type Answer = Result<CommandOutput, ExecError>;
type Handler = dyn Fn(&str, &[&str]) -> Answer + Sync;

/// Answers the scripts and records every call. Any program but `/bin/sh` fails the test.
struct Distro {
    answer: Box<Handler>,
    calls: Mutex<Vec<(String, Vec<String>)>>,
}

impl Distro {
    fn new(answer: impl Fn(&str, &[&str]) -> Answer + Sync + 'static) -> Self {
        Self {
            answer: Box::new(answer),
            calls: Mutex::new(Vec::new()),
        }
    }

    /// Lists `list` and prints `frames` for whatever is read.
    fn with(list: &'static [u8], frames: &'static [u8]) -> Self {
        Self::new(move |script, _| exit(0, if script == LIST_SCRIPT { list } else { frames }))
    }
}

impl Exec for Distro {
    async fn run(&self, program: &str, args: &[&str]) -> Answer {
        assert_eq!((program, args[0], args[2]), ("/bin/sh", "-c", "sh"));
        assert!([CHECK_SCRIPT, LIST_SCRIPT, READ_SCRIPT].contains(&args[1]));
        let data: Vec<String> = args[3..].iter().map(|a| a.to_string()).collect();
        self.calls.lock().unwrap().push((args[1].to_string(), data));
        (self.answer)(args[1], &args[3..])
    }
}

fn exit(code: i32, stdout: &[u8]) -> Answer {
    Ok(CommandOutput {
        code: Some(code),
        stdout: stdout.to_vec(),
        stderr: Vec::new(),
    })
}

const HOME_X: &str = "/home/user/x";

#[tokio::test]
async fn a_distro_is_read_with_the_two_scripts_and_nothing_else() {
    let d = Distro::with(
        b"d 4096 .git\0d 4096 a b\0f 31 a b/package.json\0l 9 linked/package.json\0\
          f 5 ../../etc/package.json\0f 5 node_modules/package.json\0f 9 package.json\0",
        b"31\0{\"dependencies\": {\"in-a\": \"1\"}}-\0",
    );
    let r = read_wsl(&d, HOME_X, &[]).await.unwrap();
    assert_eq!(names(&r), ["in-a"]);
    assert_eq!(
        left_out(&r),
        [
            "../../etc/package.json: a path steward does not accept",
            "linked/package.json: a link",
            "package.json: it could not be read, or changed while it was read"
        ]
    );
    let calls = d.calls.into_inner().unwrap();
    let want = |script: &str, args: &[&str]| {
        (
            script.to_string(),
            args.iter().map(|a| a.to_string()).collect::<Vec<_>>(),
        )
    };
    assert_eq!(
        calls,
        [
            want(LIST_SCRIPT, &[HOME_X]),
            want(READ_SCRIPT, &[HOME_X, "a b/package.json", "package.json"]),
        ]
    );
}

#[tokio::test]
async fn an_answer_that_does_not_add_up_is_refused() {
    let list = b"f 2 package.json\0";
    for frames in [
        &b""[..],
        b"2",
        b"2\0{",
        b"3\0{}",
        b"1\0{}",
        b"2\0{}2\0{}",
        b"+2\0{}",
        b"\0{}",
        b"two\0{}",
        b"99999999999999999999\0{}",
        b"-\0{}",
    ] {
        let d = Distro::with(list, frames);
        let why = read_wsl(&d, HOME_X, &[]).await.unwrap_err();
        assert!(why.contains("does not add up"), "{frames:?}: {why}");
    }
    for list in [
        &b"f 2 package.json"[..],
        b"f package.json\0",
        b"f x package.json\0",
        b"\0",
    ] {
        let d = Distro::with(list, b"");
        let why = read_wsl(&d, HOME_X, &[]).await.unwrap_err();
        assert!(
            why.contains("incomplete or unrecognized"),
            "{list:?}: {why}"
        );
        assert_eq!(d.calls.lock().unwrap().len(), 1, "nothing is read then");
    }
    // It grew after it was listed, past what steward reads of a manifest.
    let d = Distro::new(move |script, _| {
        if script == LIST_SCRIPT {
            return exit(0, b"f 2 package.json\0");
        }
        let mut frame = b"1048577\0".to_vec();
        frame.extend(vec![b' '; 1_048_577]);
        exit(0, &frame)
    });
    let r = read_wsl(&d, HOME_X, &[]).await.unwrap();
    assert_eq!(left_out(&r), ["package.json: larger than 1 MiB"]);
}

#[tokio::test]
async fn how_a_script_ends_decides_whether_the_folder_is_read() {
    for (code, stdout, says) in [
        (3, &b""[..], "is not a folder steward can enter"),
        (
            4,
            b"/data/x\x1b[31m",
            "is really /data/x[31m; register that path",
        ),
        (5, b"", "has no .git at its top"),
        (6, b"", "is your home folder"),
        (1, b"", "could not be listed"),
        (2, b"f 2 package.json\0", "could not be listed"),
    ] {
        let d = Distro::new(move |_, _| exit(code, stdout));
        let why = read_wsl(&d, HOME_X, &[]).await.unwrap_err();
        assert!(why.contains(says), "{code}: {why}");
        assert_eq!(d.calls.lock().unwrap().len(), 1);
        // The folder can change between the two scripts.
        let d = Distro::new(move |script, _| match script {
            LIST_SCRIPT => exit(0, b"f 2 package.json\0"),
            _ => exit(code, stdout),
        });
        assert!(read_wsl(&d, HOME_X, &[]).await.is_err(), "{code}");
    }
    // What a script printed can be a file's content; only what it complained about is told.
    for script in [LIST_SCRIPT, READ_SCRIPT] {
        for stderr in ["", "find: 'x': Input/output error\n"] {
            let d = Distro::new(move |s, _| {
                if s != script {
                    return exit(0, b"f 2 package.json\0");
                }
                Ok(CommandOutput {
                    code: Some(2),
                    stdout: MARKER.into(),
                    stderr: stderr.into(),
                })
            });
            let why = read_wsl(&d, HOME_X, &[]).await.unwrap_err();
            assert!(why.contains("exit 2") && !why.contains(MARKER), "{why}");
            assert!(why.ends_with(stderr.trim()), "{why}");
        }
    }
    // find could not enter some folder.
    let d = Distro::new(|script, _| match script {
        LIST_SCRIPT => exit(1, b"f 2 package.json\0"),
        _ => exit(0, b"2\0{}"),
    });
    let r = read_wsl(&d, HOME_X, &[]).await.unwrap();
    assert_eq!(left_out(&r), [".: some folders could not be read"]);
    let d = Distro::new(|_, _| Err(ExecError::NotFound));
    assert_eq!(
        read_wsl(&d, HOME_X, &[]).await,
        Err("program not found".into())
    );
    // A path that is not one of a distro runs nothing.
    let d = Distro::with(b"", b"");
    assert!(read_wsl(&d, "/", &[]).await.is_err() && read_wsl(&d, "-x", &[]).await.is_err());
    assert!(d.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn long_lists_of_files_are_read_in_parts() {
    // 300 paths of 100 characters: more than one command line holds.
    let path = |i: usize| format!("{i:03}{}/package.json", "x".repeat(84));
    let list: Vec<u8> = (0..300)
        .flat_map(|i| format!("f 2 {}\0", path(i)).into_bytes())
        .collect();
    let d = Distro::new(move |script, args| {
        if script == LIST_SCRIPT {
            return exit(0, &list);
        }
        exit(0, &b"2\0{}".repeat(args.len() - 1))
    });
    let r = read_wsl(&d, HOME_X, &[]).await.unwrap();
    assert_eq!(left_out(&r), [""; 0]);
    let calls = d.calls.into_inner().unwrap();
    let mut asked = Vec::new();
    for (_, args) in &calls[1..] {
        assert_eq!(args[0], HOME_X);
        assert!(args[1..].iter().map(String::len).sum::<usize>() <= 16_000);
        asked.extend_from_slice(&args[1..]);
    }
    assert_eq!(calls.len(), 3);
    assert_eq!(asked, (0..300).map(path).collect::<Vec<_>>(), "each once");
}

#[tokio::test]
async fn a_huge_listing_counts_as_a_whole_or_not_at_all() {
    // What says that `sub` is another repository comes last.
    let mut list = b"f 2 sub/package.json\0".to_vec();
    list.extend((0..20_001).flat_map(|i| format!("d 1 {i}\0").into_bytes()));
    list.extend(b"d 1 sub/.Git\0");
    let d = Distro::new(move |_, _| exit(0, &list));
    let r = read_wsl(&d, HOME_X, &[]).await.unwrap();
    assert_eq!(
        left_out(&r),
        ["sub: another repository; register it by itself to read it"]
    );
    // As much as steward takes of a command's output: the rest may be missing.
    let mut cut = b"f 2 sub/package.json\0d 1 ".to_vec();
    cut.resize(32 * 1024 * 1024 - 1, b'x');
    cut.push(0);
    let d = Distro::new(move |_, _| exit(0, &cut));
    let why = read_wsl(&d, HOME_X, &[]).await.unwrap_err();
    assert!(why.contains("too many files and folders"), "{why}");
    assert_eq!(d.calls.lock().unwrap().len(), 1);

    let d = Distro::with(b"d 1 1/2/3/4/5/6/7/8\0d 1 1/2/3/4/5/6/7/8/9\0", b"");
    let r = read_wsl(&d, HOME_X, &[]).await.unwrap();
    assert_eq!(
        left_out(&r),
        [".: folders more than 8 levels down were not searched"]
    );
}

#[tokio::test]
async fn adding_in_a_distro_gives_the_real_path() {
    let d = Distro::new(|_, args| match args[0] {
        "/home/user/link" => exit(4, b"/data/real"),
        "/data/real" => exit(0, b""),
        "/loop" => exit(4, b"/loop"),
        "/odd" => exit(4, b"/a\nb"),
        _ => exit(5, b""),
    });
    assert_eq!(
        wsl_folder(&d, "/home/user/link").await.unwrap(),
        "/data/real"
    );
    assert_eq!(wsl_folder(&d, "/data/real").await.unwrap(), "/data/real");
    for (path, says) in [
        ("/loop", "is really"),
        ("/odd", "control character"),
        ("/x", "no .git"),
        ("relative", "absolute"),
    ] {
        let why = wsl_folder(&d, path).await.unwrap_err();
        assert!(why.contains(says), "{path}: {why}");
    }
}

/// The paths the real listing script names, in order.
#[cfg(target_os = "linux")]
async fn listed(e: &steward_discovery::exec::HostExec, args: &[&str]) -> Vec<String> {
    let args = [&["-c", LIST_SCRIPT, "sh"], args].concat();
    let out = e.run("/bin/sh", &args).await.unwrap();
    assert!(out.success(), "{}", out.failure());
    let text = out.stdout_text();
    let entries = text.split_terminator('\0');
    let mut paths: Vec<String> = entries
        .map(|l| l.splitn(3, ' ').nth(2).unwrap().to_owned())
        .collect();
    paths.sort_unstable();
    paths
}

/// The real scripts with the real `/bin/sh` and GNU find, on a temporary folder.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_scripts_read_only_what_they_should() {
    use steward_discovery::exec::HostExec;

    let t = Temp::new();
    t.write("repo/package.json", &manifest("shown"));
    t.write("repo/-n $(x) 'q'/package.json", &manifest("oddly-named"));
    t.write("repo/new\nline/package.json", &manifest(MARKER));
    t.write("outside/package.json", &manifest(MARKER));
    for folder in ["node_modules/x", ".hidden", "nested", "a/fixtures", ".git"] {
        t.write(&format!("repo/{folder}/package.json"), &manifest(MARKER));
    }
    t.write("repo/nested/.git/config", MARKER);
    t.write("repo/.env", MARKER);
    t.write("repo/.npmrc", MARKER);
    t.write("repo/.nvmrc", "22");
    t.write("repo/.node-version", "22.1.0");
    t.write("repo/.tool-versions", "nodejs 22.1.0");
    t.write("repo/rust-toolchain.toml", "toolchain.channel = 'stable'");
    t.write("repo/rust-toolchain/.nvmrc", "20");
    t.write("repo/a/rust-toolchain", "1.99.0\n");
    t.write("repo/nested/.nvmrc", "18");
    t.write("repo/a/go.mod", "module a.example/x\ngo 1.26\n");
    t.write("repo/go.work", "use ./a\n");
    t.write("repo/go.sum", MARKER);
    t.write("repo/a/Dockerfile", "FROM from-dockerfile");
    t.write("repo/a/b.Dockerfile", "FROM from-dockerfile:2");
    t.write("repo/a/x.dockerfile", MARKER);
    t.write("repo/a/compose.yml", "services: {a: {image: from-compose}}");
    t.write("outside/rust-toolchain", "1.0.0");
    link_folder(&t.0.join("outside"), &t.root().join("linked"));
    std::fs::create_dir(t.root().join("inside")).unwrap();
    std::os::unix::fs::symlink(
        t.0.join("outside/package.json"),
        t.root().join("inside/package.json"),
    )
    .unwrap();
    let e = HostExec::new("/".into());
    let g = Temp::new();
    g.write("repo/.git/config", "");
    github(&g);
    let r = read_wsl(&e, &g.path(), &[]).await.unwrap();
    has_github(&r);
    assert_eq!(r, read_host(&g.path(), &[]).unwrap());
    assert_eq!(
        listed(&e, &[&g.path()]).await,
        [
            ".git",
            ".github",
            ".github/actions",
            ".github/actions/x",
            ".github/actions/x/Dockerfile",
            ".github/actions/x/action.yml",
            ".github/actions/x/y.Dockerfile",
            ".github/actions/y",
            ".github/actions/y/action.yaml",
            ".github/workflows",
            ".github/workflows/a.yml",
            ".github/workflows/actions.lock",
            ".github/workflows/b.yaml",
            ".github/workflows/broken.yml",
            ".github/workflows/dir.yml",
            "a",
        ]
    );

    // Every name steward looks for is one the script lists.
    let every = Temp::new();
    every.write("repo/.git/config", "");
    let names_of_files = [
        ".git",
        ".node-version",
        ".nvmrc",
        ".tool-versions",
        "Cargo.lock",
        "Cargo.toml",
        "Dockerfile",
        "action.yaml",
        "action.yml",
        "compose.yaml",
        "compose.yml",
        "docker-compose.yaml",
        "docker-compose.yml",
        "go.mod",
        "go.work",
        "package-lock.json",
        "package.json",
        "pnpm-lock.yaml",
        "poetry.lock",
        "pylock.toml",
        "pyproject.toml",
        "rust-toolchain",
        "rust-toolchain.toml",
        "uv.lock",
        "uv.toml",
        "x.Dockerfile",
        "yarn.lock",
    ];
    for name in &names_of_files[1..] {
        every.write(&format!("repo/{name}"), "");
    }
    assert_eq!(listed(&e, &[&every.path()]).await, names_of_files);

    let path = t.path();
    let r = read_wsl(&e, &path, &[]).await.unwrap();
    let all = [
        "oddly-named",
        "from-compose",
        "from-dockerfile",
        "from-dockerfile",
        "shown",
    ];
    assert_eq!(names(&r), all);
    assert_eq!(
        left_out(&r),
        [
            "inside/package.json: a link",
            "nested: another repository; register it by itself to read it",
            "newline/package.json: a path steward does not accept",
        ]
    );
    assert_eq!(
        r,
        read_host(&path, &[]).unwrap(),
        "the host's own walk agrees"
    );
    assert_eq!(
        asks(r.demands.as_ref().unwrap()),
        [
            ".node-version: node 22.1.0",
            ".nvmrc: node 22",
            ".tool-versions: node 22.1.0",
            "a/rust-toolchain: rust 1.99.0",
            "rust-toolchain.toml: rust stable",
            "rust-toolchain/.nvmrc: node 20",
        ]
    );

    // The listing script by itself, whatever is filtered later. Its patterns ignore case and take
    // the characters of a pattern as they are.
    for folder in [
        "Client [x]*?",
        "client xyz",
        "Node_Modules",
        "Sub/.Git",
        "library/PackageCache",
    ] {
        t.write(&format!("repo/{folder}/package.json"), &manifest(MARKER));
    }
    let withheld = ["client [X]*?".to_string()];
    let args = [&path, "-ipath", r"./client \[X]\*\?", "-prune", "-o"];
    assert_eq!(
        listed(&e, &args).await,
        [
            "-n $(x) 'q'",
            "-n $(x) 'q'/package.json",
            ".git",
            ".node-version",
            ".nvmrc",
            ".tool-versions",
            "Sub",
            "Sub/.Git",
            "a",
            "a/Dockerfile",
            "a/b.Dockerfile",
            "a/compose.yml",
            "a/go.mod",
            "a/rust-toolchain",
            "client xyz",
            "client xyz/package.json",
            "go.work",
            "inside",
            "inside/package.json",
            "library",
            "nested",
            "nested/.git",
            "nested/.nvmrc",
            "nested/package.json",
            "new\nline",
            "new\nline/package.json",
            "package.json",
            "rust-toolchain",
            "rust-toolchain.toml",
            "rust-toolchain/.nvmrc",
        ]
    );
    let r = read_wsl(&e, &path, &withheld).await.unwrap();
    assert_eq!(r, read_host(&path, &withheld).unwrap());
    assert!(left_out(&r).contains(&"client [X]*?: registered as professional, not read".into()));

    // The reading script refuses by itself.
    let out = e
        .run(
            "/bin/sh",
            &[
                "-c",
                READ_SCRIPT,
                "sh",
                &path,
                "inside/package.json",
                "linked/package.json",
                "../outside/package.json",
                "gone/package.json",
                "nested",
            ],
        )
        .await
        .unwrap();
    assert_eq!(out.stdout_text(), "-\0-\0-\0-\0-\0");

    // The registered path through a link, without .git, missing, and the home folder.
    link_folder(&t.root(), &t.0.join("alias"));
    let at = |p: &str| t.0.join(p).to_str().unwrap().to_string();
    assert_eq!(wsl_folder(&e, &at("alias")).await.unwrap(), path);
    for (p, says) in [
        (at("alias"), "is really"),
        (at("outside"), "no .git"),
        (at("gone"), "is not a folder steward can enter"),
    ] {
        let why = read_wsl(&e, &p, &[]).await.unwrap_err();
        assert!(why.contains(says), "{p}: {why}");
    }
    std::fs::remove_dir_all(t.root().join(".git")).unwrap();
    link_folder(&t.0.join("nowhere"), &t.root().join(".git"));
    assert_eq!(
        wsl_folder(&e, &path).await.unwrap(),
        path,
        "a link is not followed"
    );
    let home = std::process::Command::new("/bin/sh")
        .args(["-c", CHECK_SCRIPT, "sh", &path])
        .env("HOME", at("alias"))
        .output()
        .unwrap();
    assert_eq!(home.status.code(), Some(6), "home, even through a link");
}
