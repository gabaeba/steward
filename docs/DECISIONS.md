# Decisions

Short architecture decision records. Newest last. Status is `accepted` unless
noted.

## ADR-001: Rust modular monolith in four crates

One binary; crates `steward-core` (no IO), `steward-discovery`,
`steward-store`, `steward-cli`. Crate boundaries keep OS code out of the
domain and storage, and make parsers testable on every OS. More crates only
when a second binary or a plugin boundary needs them.

## ADR-002: All discovery runs through an `Exec` trait with argv only

`HostExec`, `WslExec` and a test fixture runner implement
`Exec::run(program, args)`. No shell strings are ever built from data; unix
scripts are constants with data in positional arguments. Probes get a
timeout, closed stdin, a neutral working directory and a guard environment
that disables auto-install, downloads and update notifiers. The same unix
discovery code serves Linux hosts, macOS tool probing and WSL distros.

## ADR-003: A tool counts as installed only when its version probe exits 0

Presence on PATH is not enough: Windows Store `python.exe` aliases exist on
PATH and exit 9009. Failed probes are listed in the capability detail.

## ADR-004: Component keys use the discovered path, not the resolved one

nvm, fnm and Homebrew Cellar resolve to versioned paths; keying on them
would turn every upgrade into remove + add. The resolved path is kept as
data and used to deduplicate the same binary reached through two dirs.

## ADR-005: Compare a source only when it was available in both scans

Otherwise a timeout or a missing package manager would read as mass
removal. Such sources are reported as "not compared" with both statuses.

## ADR-006: SQLite with ordered migrations and JSON columns

rusqlite with bundled SQLite (no system dependency). Schema version in
`PRAGMA user_version`; newer databases are refused. Components are rows
(queried and diffed); OS, resources, capabilities and findings are JSON
text per scan because they are read whole. Retention: 50 scans per
environment.

## ADR-007: WSL is enumerated always, scanned only on request, never started implicitly

`steward scan` on Windows lists distros (`wsl.exe --list --verbose`, plus the
Lxss registry for GUID and VHDX size) without starting any. Inventory inside
a distro only for `--wsl NAME` or `--all-running-wsl`; stopped distros are
skipped unless `--allow-start`, which starts only a `Stopped` distro;
transitional states (`Compacting`, `Installing`, ...) are always skipped. If
the distro list cannot be read, nothing is scanned. `--all-running-wsl` excludes
`docker-desktop*`. WSL is never shut down. Inside a distro, `/mnt/<drive>`
dirs are skipped (the caller decides, not the script) so Windows binaries
are never attributed to Linux.

## ADR-008: Probe unix tools with their own directory first on PATH

Accepted during implementation. nvm's `npm` is a `#!/usr/bin/env node`
script; under the non-login `wsl.exe --exec` PATH there is no `node`, so the
probe failed with exit 127. Probes now run as
`sh -c 'PATH="$1:$PATH"; export PATH; shift; exec "$@"' sh <dir> <program> <args>`,
which is how a version manager activates that bin dir. Measured on Ubuntu
26.04 in WSL: npm and pnpm under nvm went from "probe failed" to reported.

## ADR-009: Machine identity is a salted hash

`sha256("steward-machine-v1:" + platform id)`, first 32 hex chars. Platform
ids: Windows `MachineGuid`, macOS `IOPlatformUUID`, Linux `/etc/machine-id`.
The raw id is never stored. Fallback: hostname hash, flagged unstable.

## ADR-010: Tokio for subprocess timeouts and bounded concurrency

`tokio::process` with `kill_on_drop` and `tokio::time::timeout`; probes run
eight at a time with `futures-util` `buffered` (keeps search order). The CLI
starts a multi-thread runtime only for `scan`.

## ADR-011: `Info.plist` parsing is target-gated in production, tested everywhere

The `plist` crate is a macOS-only dependency for the binary and a
dev-dependency for tests, so the XML and binary plist fixtures run on every
CI OS.

## ADR-012: GUI toolkit (Phase 2)

Status: accepted for Windows; macOS and Linux pending the owner's runs.

GPUI 0.3.0 (crates.io, 2026-12-09, Apache-2.0, pre-1.0, no MSRV promise: it
tracks the latest stable Rust) is the GUI toolkit, pinned with `=`. The
spike in `spikes/gpui-window/` (outside the workspace) opens one window with
text and an accessible button.

Measured on 2026-12-16, Windows 11 Pro 26H2, i7-12700K, RTX 3080, rustc
1.100.1, release build:

| Check | Result |
|---|---|
| Clean release build, all dependencies | 143 s |
| Packages in the spike's `Cargo.lock` (all targets) | 641 |
| Executable size | 12.2 MiB |
| Process start to window handle | 0.73 s |
| Idle with the window open, 30 s | 406 ms CPU (about 1.4 % of one core), 51.5 MiB working set, 47 threads |
| Renders text and a styled button | yes (screenshot, not committed) |
| Input | button clicks counted |
| Accessibility | Windows UI Automation finds the button as a focusable `Button` named "Count clicks" and invokes it (AccessKit) |
| Close window | process exits with code 0 |
| `cargo deny` (repo `deny.toml`) | sources and bans pass; licenses fail only on two MPL-2.0 crates, `dwrote` and `cbindgen` |

GPUI documents AccessKit accessibility (UI Automation, macOS accessibility,
AT-SPI) and has a system-notification API. It has no tray or menu-bar icon
API; that needs a separate crate when the brief's tray integration is
scheduled. Linux needs the `wayland` and/or `x11` features (neither is a
default), `libxkbcommon`, a C++ compiler and a Vulkan driver; macOS needs
full Xcode for the `metal` shader compiler (or the `runtime_shaders`
feature) and the `font-kit` feature for text.

Not yet verified: macOS and Linux builds and rendering (steps in
`spikes/gpui-window/README.md`), the idle CPU of a real screen, and screen
readers. Fallback stays iced (MIT); it would be measured the same way if
GPUI fails on macOS or Linux.

## ADR-013: No license yet

The owner has not chosen a license. No `LICENSE` file until they do.

## ADR-014: CI budget

Private repository on GitHub Free: branch protection is unavailable (HTTP
403) and Actions minutes bill Windows x2 and macOS x10. One job per OS, fmt
only on Linux, cross-target steps folded into existing jobs (`x86_64-apple-darwin`
is `cargo check` only, `aarch64-unknown-linux-gnu` is a full cross build),
advisories in a separate small Linux job.

## ADR-015: develop and main, CI on main only

Decided by the owner on 2026-12-16 to save Actions minutes. `develop` is the
perpetual integration branch and the GitHub default branch; all work targets
it. `main` changes only when `develop` is promoted, and every promotion bumps
the workspace version. CI runs only on pushes to `main` (plus manual
`workflow_dispatch`), never on `develop`, feature branches or pull requests.
Release builds come from `main` after CI passes.

Tradeoff: a cross-platform break (macOS or Linux only) is found after the
promotion rather than before it. It is fixed on `develop` and promoted again;
a manual CI run on `develop` before promoting avoids that at the cost of one
extra run.

