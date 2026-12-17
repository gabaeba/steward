# Releasing

Status: plan, not built yet. The owner asked on 2026-12-17 that promoting `development` to `main`
and building releases come before any other work, modeled on the owner's agent-studio repository
and adapted to steward. This file holds what was found there, the proposed design, and the
decisions the owner has not made yet. It becomes the release documentation once the pipeline
exists. Until then the rules in `AGENTS.md` ("Branches, CI and releases") and ADR-015 to ADR-017
apply as they are.

## What agent-studio does

Read on 2026-12-17 from its `development` branch: `.github/workflows/desktop-build.yml`,
`scripts/release.ts`, `docs/UPDATES.md` ("Betas", "Publishing a release") and
`docs/DEVELOPMENT.md`. It is a Tauri app with a Node front end.

- Branches: `development` for work, `beta` for release candidates, `main` for stable releases.
  Each change moves by a plain push, never a force push: `git push origin development:beta`,
  then `git push origin beta:main`.
- One workflow runs on pushes to `main` and `beta`, plus by hand on those two branches. Pushes
  to `development` start nothing hosted.
- **Plan job** (Linux, 10 min): `release.ts plan` reads the version from the manifests and the
  releases on GitHub (`gh`), then decides on one of three actions:
  - **publish:** a new version, from `beta` as a pre-release or from `main` as a stable release;
  - **promote:** `main` holds exactly the files of a published beta (same git tree as its tag),
    so that beta becomes the stable release without being built again;
  - **none:** with the reason as a warning.
  Versions only go up, and a published release is never replaced.
- **Build job:** one runner per platform (Windows, Linux, macOS universal), only for
  **publish**. It builds the installers and signs the update packages with a key held in
  repository secrets. The job fails with an explanation if the secret is missing.
- **Release job:** runs only after every build succeeded, one run at a time across branches.
  It plans again (another run may have published meanwhile) and verifies every signature
  against the public key. Then it creates the release, with tag `v<version>`, at the built
  commit with `gh release create`. The notes are the version's `CHANGELOG.md` section, or for a
  stable release every section since the last stable one.
- **Version bump:** `npm run release:version -- patch|minor|major|x.y.z` sets the version in
  every manifest at once and fails when they disagree. It also adds a `CHANGELOG.md` section
  drafted from commit subjects, edited by hand before committing.
- **Tests:** hosted runs build and publish but test nothing. The full local pipeline runs on
  the exact commit that is released, and only affected checks run on ordinary pushes.
- **Safety details:** actions are pinned by commit SHA, the `contents: write` permission is
  given only to the release job, a missing tag or a draft release stops the plan with a reason,
  and installers are kept as workflow artifacts for 30 days.
- **Not relevant to steward:** the self-updater and its `latest.json` feeds, the signing key for
  updates, the beta update channel, and the server that installs each stable release.

## What differs for steward

- steward is a Cargo workspace with two binaries, `steward` and `steward-gui`, and no updater,
  so there are no update packages to sign. Windows Authenticode and Apple notarization cost
  money, which needs the owner's approval first (`AGENTS.md`).
- The repository is private. Release downloads need a GitHub sign-in, which suits the owner's
  own machines.
- macOS cannot be tested on this PC, so CI's test job on macOS is worth its cost. agent-studio
  drops hosted tests because its local pipeline covers its platforms; steward's does not.
- `CHANGELOG.md` is written by hand in every commit under `Unreleased` (ADR-017). A release
  renames that section; nothing is drafted from commit subjects, whose style here is free text.
- The version lives in one place, `[workspace.package] version` in the root `Cargo.toml`, plus
  the workspace crates' entries in `Cargo.lock`.
- Until `main` holds a workflow, GitHub cannot run one by hand (ADR-025). The first promotion
  brings it, and its push starts the first run.
- GitHub bills a private repository per minute: Linux $0.006, Windows $0.010, macOS $0.062,
  with $12 included per month (ADR-014). Today's CI on `main` is three test jobs, one per OS,
  plus `cargo deny`.

## Proposed design

1. **Branches.** `development` (work) to `beta` (release candidate) to `main` (stable release),
   by plain pushes, as in agent-studio. A release candidate is what the owner installs on their
   Mac and Windows machines for the tests planned for the end of Phase 2 (ROADMAP, M8).
2. **One workflow on pushes to `main` and `beta`.** It replaces today's CI-on-`main` workflow
   and has four parts:
   - **Plan:** decides between publish, promote and none, as in agent-studio.
   - **Gates:** today's jobs (fmt, clippy, test, build, `cargo deny`, the aarch64 cross build,
     the x86_64 macOS check). They run only when something will be published.
   - **Build:** one job per target, after the gates pass, with `cargo build --release --locked`.
   - **Release:** creates `v<version>` at the built commit as a pre-release from `beta`, or as
     the stable release from `main`. A beta promoted to `main` keeps its files and is not
     rebuilt or tested again.
3. **Tag.** The tag is created by the release job, so it exists only when every gate and build
   passed. This replaces the manual tag of ADR-017 and keeps its rule: a version whose CI failed
   is never tagged.
4. **Assets.** Per target, one archive with the binaries, `README.md`, `CHANGELOG.md` and a
   `SHA256SUMS` file covering every asset:
   - `.zip` for Windows x86_64 (`steward.exe`, `steward-gui.exe`);
   - `.tar.gz` for Linux x86_64 (both binaries);
   - `.tar.gz` for Linux aarch64 (CLI only, since the window needs arm64 builds of GPUI's
     libraries; ADR-023);
   - `.tar.gz` for macOS arm64, with `steward` and a minimal, ad-hoc signed
     `steward.app` for the window. GPUI shows no notification on macOS without an app
     bundle (ADR-023).
   No installers yet.
5. **Version bump.** A small tool sets the version, checks that `Cargo.lock` agrees, renames
   `Unreleased` to `[X.Y.Z] - YYYY-MM-DD` and opens a new empty `Unreleased`. The same tool
   prints a version's section as release notes and makes the publish, promote or none decision.
   It has unit tests for each. Where it lives is a decision below.
6. **Supply chain.** Actions are pinned by commit SHA, as agent-studio does.
   `contents: write` is given to the release job only, and release jobs run one at a time.
7. **Local release checklist** (replaces the steps in `AGENTS.md`):
   - bump the version on `development`;
   - run the five gates, the Linux gates with the cross build, the macOS type-check and the
     MSRV check;
   - promote to `beta`, and let the owner test the candidate;
   - promote `beta` to `main`.

## Decisions for the owner (not asked yet)

1. Release candidates through a `beta` branch and GitHub pre-releases, or straight from
   `development` to `main`?
2. Assets: archives with a minimal macOS app bundle as proposed, or installers (MSI or NSIS,
   `.dmg`, `.deb` or AppImage), which need new build tools?
3. Targets: Windows x86_64, Linux x86_64, Linux aarch64 (CLI only) and macOS arm64. Also macOS
   x86_64 (Intel Macs)? The brief calls it "where practical"; it adds a build and minutes.
4. The release job creates the tag (replacing the manual step of ADR-017)?
5. Hosted tests before each release, including macOS (about ten times Linux's price per
   minute), or local checks only as in agent-studio?
6. Where the release tool lives: a Rust `xtask` crate in the workspace, tested by `cargo test`,
   or a script in another language? The repository has only Rust today.
7. Which toolchain builds releases: `stable` at the time of the run, or a version pinned with
   `rust-toolchain.toml`?

The first version number stays the owner's to name (ADR-016).
