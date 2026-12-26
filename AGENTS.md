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
# Performance budgets (docs/TESTING.md), on the development PC and best with nothing else running.
cargo test -p steward-store --release --test store -- --ignored --nocapture timing
STEWARD_TEST_WSL_DISTRO=Ubuntu-26.04 cargo test -p steward-cli --release --test cli -- --ignored --nocapture budgets
```

All five gates must pass locally before a commit; run them without pipes
that hide the exit status. CI runs them only when a push to `main` publishes
a release (see "Branches, CI and releases"): clippy and the tests in
release mode on Linux, Windows and macOS, plus fmt, `cargo deny` and a cross
build for `aarch64-unknown-linux-gnu` on Linux.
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
- steward has no language model: it starts none, and nothing it has goes to one (ADR-041). `steward explain --notes all` only
  prints the notes of others, without the repository's name and behind the bar.
- Do not read private user files, browser data, keys or tokens. Store hashes,
  not raw machine ids.
- The one exception is a configuration file the user registered in `files.json` (ADR-035). Only
  `steward_discovery::file` opens one, only for a `steward file` command or a button on its page in the window, and its bytes go only to
  `steward_core::config::read`, which leaves out what looks like a secret. Whatever is stored, shown, compared or exported is a `config::Filtered`: never make a second way around it, and never quote a
  registered file in an error, a log or a test. steward never writes to one, never looks for one, and nothing about one
  is part of an online check. Tests and evidence use made-up files in temporary folders, never a real one.
- Strip control characters from external text before storing or printing
  (`ScanReport::sanitize`).
- Network access lives only in the explicit online check and in the updater
  (`steward check`, `steward update`, the window's Check for updates; all through
  `crates/steward-online`), never in discovery, and follows "Network access" in `docs/SECURITY.md`: HTTPS only,
  one shared client with caching and per-source rate limits, no user, host,
  machine or repository identifiers in requests, and every response treated
  as untrusted text that is never executed or turned into a command; the one
  exception is a steward release file that passed `update::verify`. Tests
  answer from recorded responses and never touch the network.
- Only `steward_app::dependencies::choose` decides what of a registered repository an online check may send, and
  only for a repository the check names, and with `--package` it only leaves things out (ADR-040). Nothing about a professional one is ever sent, whatever may be read;
  never use `Repository::readable` for that. A new ecosystem sends only what its lock file proves to be public; where its files
  cannot say it, nothing without a confirmation in the repository's entry (ADR-037).
- The updater (`steward_app::update`) replaces only steward's own files (the
  setup or MSI it downloaded, the AppImage file, the app bundle, the entries of
  the archive's own folder), only with a release file that passed `verify`
  with the built-in key, and never without the user's yes (the terminal's
  answer, `--yes`, or the window's Install). It runs programs by absolute path
  with argv, never through a shell, and never asks for administrator rights.
  Tests never start an installer, msiexec, or `tar` on a real install, and
  replace files only in temp folders.
- The planner (`steward_app::actions`) builds commands only as argv from its typed
  table of managers, after the name and version passed their character checks and
  never when either starts with `-`. Its mandatory restrictions stay in code, ahead of
  any policy.
- A migration plan (`steward_app::migration`) is made from the reading, the stored answers and the last scan. It never becomes an action, never contacts anything, and says "not known" instead of guessing. Only `dependencies::Gate` says whose public answers it may use, as for a check. What a source
  wrote in words is only quoted: no rule, order or count depends on it, steward names no successor of its own, and it calls no step breaking or safe.
- The user starts every scan, check and action; the setting `scan_on_launch` lets the window scan when the user opens it. Nothing makes
  steward start by itself: no entry in a scheduler, no autostart, no service, on no system (ADR-039).
- Only `steward_app::apply` executes an action, and only one the planner prepared for
  approval (npm, pipx or uv, user rights, in the environment steward runs in or from Windows
  in a running WSL distro), after the user's yes for that action's id (the terminal's answer,
  `--yes`, or the window's Approve and run under the action's disclosure) or, in `steward maintain`,
  after the user's one yes for the listed actions, each covered by an active standing authorization
  (`steward_app::authorize`) that the plan made again still shows, on answers from the last 24 hours. It runs the program by absolute path with
  argv, never through a shell, stdin closed, with `ACTION_ENV` and the manager's timeout,
  never as root on unix; it holds `actions.lock` in its data directory, recovers what a
  stopped steward left open, and records the approval, the start and the result in the
  append-only action history (schema v9), which is never updated, deleted or pruned. A
  reinstall is a new action with its own id and its own yes, and never covered by an authorization.
  No test runs a real package manager, or `steward apply` or `steward maintain` with a yes, and no
  test creates an authorization outside a temporary `--config`: execution tests use fake `Exec` runners,
  real-process tests run only harmless system programs, and CLI tests use a temp `--db` and
  `--config` with no policy that prepares a real action.
- Use only free sources that need no account. Anything paid or needing an
  account or key needs explicit approval first.

## Docs and claims

- `docs/PRODUCT_BRIEF.md` is the product requirements. Read the
  sections for a phase before starting it. Change the file only on an
  explicit request. Where a later decision in `docs/DECISIONS.md`
  differs (for example ADR-026, the release pipeline), the decision wins.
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
- Releases go `development` -> `main` by a plain fast-forward push,
  `git push origin development:main`; `main` holds released versions only.
  Push only on an explicit release request that names the version
  (ADR-016). Follow the checklist in
  [docs/RELEASING.md](docs/RELEASING.md): bump with
  `cargo run -p xtask --locked -- version <x.y.z>` on `development`, run the
  gates, the Linux gates with the cross build and the macOS type-check, then
  push.
- The workflow (`.github/workflows/release.yml`) runs only on pushes to `main`,
  because GitHub Actions minutes are limited, and builds and tests
  only when it publishes. It does not run on `development`, feature branches or
  pull requests. It tags the commit and publishes it as the latest release itself; never tag or
  publish by hand, and never build a release from `development`.
- A published version is never replaced: a fix gets the next patch number.
- Never commit directly to `main`, never force-push `main` or `development`.

## Git

- Small, logically grouped commits that each build.
- Do not mention assistants, AI or generated code in branch names, commit
  messages, PR text or authorship metadata. No co-author trailers. This is about
  who wrote the code.
- Never commit databases, logs, scan output or evidence files.
