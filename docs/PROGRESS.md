# Progress

## Phase 1 status (2026-12-16)

Done on `develop`, not released. The owner decided on 2026-12-16 not to
promote to `main` until they accept a first version (ADR-016).

- Workspace with `steward-core`, `steward-discovery`, `steward-store`,
  `steward-cli`; `Cargo.lock` committed.
- Read-only discovery for Windows, macOS and Linux hosts and for WSL distros
  from Windows; capability report per adapter; diagnostics; change detection.
- SQLite store with migrations, retention and newer-schema refusal.
- CLI: `scan`, `environments`, `inventory`, `changes`, `health`,
  `capabilities`, `data path`, `data delete --yes`, all with `--json`.
- CI workflow: first run (49931117874, commit a059eca) passed fmt, clippy,
  59 tests and build on Ubuntu 26.04 x86_64, macOS 26 arm64 and Windows
  Server 2025, plus the macOS x86_64 check and the advisory check. The
  aarch64 Linux cross build failed (missing `libc6-dev-arm64-cross`); fixed
  in the workflow, not yet re-run.
- Docs in `README.md`, `AGENTS.md` and `docs/`.

Pending:

- Confirm the aarch64 Linux cross build on the next CI run (the first
  promotion, or a manual run the owner approves).
- First release: version and timing are the owner's call (ADR-016, ADR-017).
- Branch protection: unavailable for this private repository on GitHub Free
  (API returns HTTP 403 "Upgrade to GitHub Pro or make this repository
  public"). Not retried.

## Phase 2 preparation (2026-12-16)

GPUI spike (`spikes/gpui-window/`, ADR-012), Windows 11 Pro 26H2, rustc
1.100.1, release build:

| Measure | Result |
|---|---|
| Clean release build | 143 s |
| Packages in the spike lockfile | 641 |
| Executable | 12.2 MiB |
| Start to window handle | 0.73 s |
| Idle, window open, 30 s | 406 ms CPU, 51.5 MiB working set, 47 threads |
| UI Automation invoke of the button | found as `Button` "Count clicks", counter went 7 → 9 |
| Close | exit code 0 |

macOS and Linux runs are the owner's (steps in the spike README).

Also done before Phase 2 code:

- Release and supply-chain rules: ADR-016 to ADR-018, `CHANGELOG.md`,
  `deny.toml`, `rust-version = 1.100`.
- Clickable UI mockup of the main screens, built from a real scan of this PC
  (private claude.ai artifact: https://claude.ai/artifact/3FB3zKSCweck7KdRrrXDQQ).
- Phase 2 milestone plan in `ROADMAP.md`, proposed ADR-019 to ADR-023, and
  the network design in `SECURITY.md`. Waiting for the owner's approval and
  the decisions listed in the plan; no Phase 2 code yet.

Phase 1 issue seen in a fresh scan: `git` is reported as installed twice on
Windows, but `C:\Program Files\Git\cmd\git.exe` is Git for Windows' launcher
for `mingw64\bin\git.exe`, the same install. Fix planned in Phase 2, M1.

## Local validation on the development PC

Windows 11 Pro 26H2 (build 26300.10251), rustc 1.100.1, WSL2 with Ubuntu
26.04.1 LTS (running) and docker-desktop (stopped).

| Command | Result |
|---|---|
| `cargo fmt --all --check` | pass |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | pass |
| `cargo test --workspace --locked` | pass: 59 passed, 2 ignored |
| `cargo deny check` (cargo-deny 0.22.3, added 2026-12-16) | pass: advisories, bans, licenses, sources |
| `cargo clippy --workspace --all-targets --target x86_64-unknown-linux-gnu -- -D warnings` (SQLite unbundled) | pass (type-check only) |
| `cargo clippy --workspace --all-targets --target aarch64-apple-darwin -- -D warnings` (SQLite unbundled) | pass (type-check only) |
| `cargo check --target x86_64-unknown-linux-gnu` with bundled SQLite | not possible here: no `x86_64-linux-gnu-gcc` |
| Opt-in real WSL test against Ubuntu-26.04 | pass |
| Opt-in store timing test | pass (numbers below) |

## Real runs

Release build, run from PowerShell.

Host scan (Windows 11 Pro 26H2):

- 17 tools, 2 package managers, 114 apps (from 359 uninstall keys).
- `winget` 1.30.320 found through the WindowsApps app execution alias
  (hint `app-execution-alias`).
- The WindowsApps `python.exe` and `python3.exe` Store aliases are first on
  PATH; both exit 9009 and are listed as "not counted", not as installs. The
  real Python 3.13.15 is reported.
- Findings: 3 missing PATH entries (notice); `go` installed twice (info):
  `C:\Program Files\Go\bin\go.exe (1.27.0, first on PATH); C:\Users\<user>\go\bin\go.exe (1.26.5, on PATH)`.
- Second scan: no changes.

WSL scan (`scan --wsl Ubuntu-26.04`):

- Ubuntu 26.04.1 LTS: 10 tools, 2 package managers (apt, snap), 625 dpkg
  packages, kept as a separate `wsl:Ubuntu-26.04` environment.
- 42 Windows PATH dirs under `/mnt` skipped; no component with a `/mnt/`
  location (`inventory --search /mnt/` returns nothing).
- Two nvm node versions and their npm found in `~/.nvm` (not on the
  non-login PATH) and reported as a multiple-installation finding. Both are
  marked "not on PATH" and neither claims precedence, because which one a
  shell runs depends on nvm setup in rc files steward does not read.
- `docker-desktop` stayed Stopped: "not selected (Docker Desktop distro)"
  by default, "skipped: stopped" when named with `--wsl docker-desktop`, and
  excluded by `--all-running-wsl`. `wsl.exe --list --verbose` before and
  after shows the same states.

## Measured timings

Scan durations, release build, from `scan --json` (`duration_ms` per
capability):

| Environment | Capability | ms |
|---|---|---|
| Windows host | identity, resources, os | < 1 each |
| Windows host | tools (PATH walk + 21 version probes) | 991 – 1056 |
| Windows host | apps.registry | 7 |
| Windows host | wsl.distros | 36 – 40 |
| Windows host | **total scan** | 1040 – 1100 |
| WSL Ubuntu | os | 204 – 225 |
| WSL Ubuntu | resources (`df`) | 114 |
| WSL Ubuntu | tools (locate + 13 probes through `wsl.exe`) | 526 – 534 |
| WSL Ubuntu | packages.dpkg (625) | 107 – 114 |
| WSL Ubuntu | packages.snap | 100 – 114 |
| WSL Ubuntu | **total scan** | 1061 – 1096 |
| `scan --wsl Ubuntu-26.04` | **whole command** | 2146 |

Read commands (`changes`, `inventory`, `health`, `capabilities`,
`environments`) took 12–20 ms wall time each.

Store timing test (5,000 components, release, three runs):

| Step | ms |
|---|---|
| open + migrate | 5.0 – 6.4 |
| insert scan with 5,000 components | 6.8 – 7.3 |
| insert second scan | 6.7 – 7.3 |
| load two scans with components | 6.9 – 7.1 |
| diff (500 version changes) | 5.6 – 5.8 |

Debug build, one run: insert 13.8 ms, load 19.0 ms, diff 12.2 ms.
