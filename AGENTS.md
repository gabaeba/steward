# AGENTS.md

Rules for anyone (human or tool) changing this repository.

## Build, test, lint

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --workspace --locked
```

Opt-in tests (run locally, never in CI):

```sh
# Real WSL scan; the distro must already be running (the test refuses to start one).
STEWARD_TEST_WSL_DISTRO=Ubuntu-26.04 cargo test -p steward-discovery --test real_wsl -- --ignored --nocapture
# Store timing report.
cargo test -p steward-store --release --test store -- --ignored --nocapture timing
```

All four gates must pass before a commit. CI runs them on Linux, Windows and
macOS, plus `cargo check` for `x86_64-apple-darwin`, a cross build for
`aarch64-unknown-linux-gnu`, and a RustSec advisory check.

## Layout

- `crates/steward-core`: domain types, diff, diagnostics, text sanitizing. No IO.
- `crates/steward-discovery`: command execution and platform adapters.
- `crates/steward-store`: SQLite persistence and migrations.
- `crates/steward-cli`: the `steward` binary.

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Conventions

- Edition 2024, `cargo fmt` defaults. `clippy::unwrap_used` is on outside tests
  and CI denies warnings; never `unwrap()` data that came from outside the
  process.
- Add dependencies with `cargo add` and commit `Cargo.lock`.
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

## Docs and claims

- Keep `README.md` and `docs/` true to the code in the same change.
- Never claim a platform level that was not reached. Update
  `docs/PLATFORM_SUPPORT.md` only with evidence (a passing CI run or a real
  run you performed).
- Record measured numbers in `docs/PROGRESS.md`, not estimates.

## Git

- Follow the existing branch and commit style; small, logically grouped commits
  that each build.
- Do not mention assistants, AI or generated code in branch names, commit
  messages, PR text or authorship metadata. No co-author trailers.
- Never commit databases, logs, scan output or evidence files.
