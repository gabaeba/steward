# AGENTS.md

Rules for anyone (human or tool) changing this repository.

## Build, test, lint

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --workspace --locked
cargo deny check
```

`cargo deny` is a separate tool: `cargo install --locked cargo-deny`. Its
advisory check downloads the RustSec database.

Opt-in tests (run locally, never in CI):

```sh
# Real WSL scan; the distro must already be running (the test refuses to start one).
STEWARD_TEST_WSL_DISTRO=Ubuntu-26.04 cargo test -p steward-discovery --test real_wsl -- --ignored --nocapture
# Performance budgets (docs/TESTING.md), on the owner's PC and best with nothing else running.
cargo test -p steward-store --release --test store -- --ignored --nocapture timing
STEWARD_TEST_WSL_DISTRO=Ubuntu-26.04 cargo test -p steward-cli --release --test cli -- --ignored --nocapture budgets
```

All five gates must pass locally before a commit; run them without pipes
that hide the exit status. CI runs them only on pushes to `main` (see
"Branches, CI and releases"), on Linux, Windows and macOS, plus `cargo check`
for `x86_64-apple-darwin` and a cross build for `aarch64-unknown-linux-gnu`.
If you move the checkout, run `cargo clean` once: test binaries keep the old
path to the `steward` binary.

## Layout

- `crates/steward-core`: domain types, diff, diagnostics, text sanitizing. No IO.
- `crates/steward-discovery`: command execution and platform adapters.
- `crates/steward-store`: SQLite persistence and migrations.
- `crates/steward-online`: online sources and the only HTTP client.
- `crates/steward-app`: what the CLI and the GUI share: scan, online check,
  settings, export.
- `crates/steward-cli`: the `steward` binary.
- `crates/steward-gui`: the `steward-gui` desktop window.
- `crates/xtask`: the release tool (`cargo run -p xtask -- ...`), not shipped;
  see [docs/RELEASING.md](docs/RELEASING.md).

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Conventions

- Edition 2024, `cargo fmt` defaults. `clippy::unwrap_used` is on outside tests
  and CI denies warnings; never `unwrap()` data that came from outside the
  process.
- Add dependencies with `cargo add` and commit `Cargo.lock`. Follow the
  dependency rules in ADR-018: a reason in the commit message, an allowed
  license (`deny.toml`), `cargo update` as its own commit at the start of a
  milestone and before a release, `=` pins only for churning pre-1.0 crates.
- `rust-toolchain.toml` pins the toolchain every build and gate uses; rustup
  installs it on first use. `rust-version` in the root `Cargo.toml` names
  its release. Raising the pin is a changelog entry (ADR-018).
- The version lives only in `[workspace.package]` in the root `Cargo.toml`:
  workspace crates depend on each other by `path` alone.
- Experiments go in `spikes/<name>/` with their own `[workspace]` and
  lockfile, never in `crates/`.
- Prefer the standard library and existing helpers. No abstraction without a
  second user.
- Parsers are pure functions over bytes or strings and get fixture tests under
  `crates/<crate>/tests/fixtures/`. Record real output when you can, scrub it
  (user names, hostnames, employer software) and list it in that folder's
  `README.md` as `recorded` or `synthesized`.
- Every adapter reports a `Capability`. Bad output becomes `failed` with a
  detail; it never panics or aborts the scan.
- English only in code, comments, docs, fixtures and commit messages.

## Safety rules

- Discovery is read-only. Do not add commands that install, update, remove,
  start services, write config or contact the network. Version probes run
  with the guard environment in `exec.rs`, stdin closed, a timeout and a
  neutral working directory.
- Never build a shell string from data. Run argv arrays; unix scripts are
  constants and take data only as positional arguments.
- Never start a stopped WSL distro without `--allow-start`, never shut WSL
  down, never touch `docker-desktop*` distros implicitly.
- Do not read private user files, browser data, keys or tokens. Store hashes,
  not raw machine ids.
- Strip control characters from external text before storing or printing
  (`ScanReport::sanitize`).
- Network access lives only in the explicit online check (`steward check`,
  `crates/steward-online`), never in discovery, and follows "Network access" in `docs/SECURITY.md`: HTTPS only,
  one shared client with caching and per-source rate limits, no user, host,
  machine or repository identifiers in requests, and every response treated
  as untrusted text that is never executed or turned into a command. Tests
  answer from recorded responses and never touch the network.
- Use only free sources that need no account. Anything paid or needing an
  account or key needs the owner's approval first.

## Docs and claims

- `docs/PRODUCT_BRIEF.md` is the owner's requirements, verbatim. Read the
  sections for a phase before starting it. Change the file only at the
  owner's request. Where a later owner decision in `docs/DECISIONS.md`
  differs (for example ADR-015, CI on `main` only), the decision wins.
- Keep `README.md` and `docs/` true to the code in the same change.
- Add a line under `Unreleased` in `CHANGELOG.md` for every user-visible
  change, in the same commit (ADR-017).
- Never claim a platform level that was not reached. Update
  `docs/PLATFORM_SUPPORT.md` only with evidence (a passing CI run or a real
  run you performed).
- Record measured numbers in `docs/PROGRESS.md`, not estimates.

## Branches, CI and releases

- `main` is the GitHub default branch, but development never targets it.
  `development` is the perpetual integration branch, and all work targets it:
  start every change from `development`, commit there directly for small
  changes, or use a short-lived feature branch created from `development` and
  merged back into it for larger ones. A pull request's base is always
  `development` (`gh pr create --base development`, since GitHub proposes
  `main`). Clones check out `main` by default: switch to `development` before
  working.
- `main` holds released versions only. It changes only by promoting `development`
  to `main`, and a promotion always bumps the version.
- Promote only when the owner asks for a release (ADR-016).
- To release: on `development`, bump `version` under `[workspace.package]` in the
  root `Cargo.toml`, rename `Unreleased` in `CHANGELOG.md` to the version and
  date, update `docs/PROGRESS.md`, check `rust-version` (ADR-018), run the
  five gates locally, then promote `development` to `main` (fast-forward when
  possible). After CI passes on `main`, tag that commit with an annotated
  `vX.Y.Z` tag and push the tag (ADR-017). A version whose CI failed is never
  tagged; fix on `development` and promote the next patch version.
- CI (`.github/workflows/ci.yml`) runs only on pushes to `main`, because
  GitHub Actions minutes are limited. It does not run on `development`, feature
  branches or pull requests. To check `development` before promoting, start the
  workflow manually (`gh workflow run CI --ref development`); this costs minutes, and works
  only after the first promotion, because GitHub looks for the workflow on `main`.
- Release builds are made from `main` only, after CI passes on the promoted
  commit. Never build or publish a release from `development`.
- Never commit directly to `main`, never force-push `main` or `development`.

## Git

- Small, logically grouped commits that each build.
- Do not mention assistants, AI or generated code in branch names, commit
  messages, PR text or authorship metadata. No co-author trailers.
- Never commit databases, logs, scan output or evidence files.
