# Platform support

Levels, lowest to highest. A capability is listed at the highest level it
has actually reached; nothing is claimed ahead of evidence.

1. **Implemented**: code exists.
2. **Compiled**: builds for that target.
3. **Tested with fixtures**: parser or orchestration tests pass on recorded
   or synthesized output (see `crates/steward-discovery/tests/fixtures/README.md`).
4. **Tested on a real environment**: a real scan ran on that OS and the
   output was checked.
5. **Fully validated**: real-environment tested across the OS versions we
   claim, with CI covering it continuously.

Evidence so far (2026-12-16):

- Windows 11 Pro 26H2 (build 26300) host: `cargo fmt`, `clippy -D warnings`,
  `cargo test` and real scans run locally.
- Ubuntu 26.04.1 LTS on WSL2 (from that host): real scans and the opt-in
  real-WSL test run locally.
- Linux x86_64 and macOS aarch64: `cargo clippy --workspace --all-targets -D warnings`
  type-checks locally for `x86_64-unknown-linux-gnu` and `aarch64-apple-darwin`
  (with SQLite unbundled, because this Windows machine has no C cross
  compiler). Full builds, tests and real-host smoke tests run in CI; **the
  first CI run has not happened yet**, so nothing below is marked real-tested
  on native Linux or macOS.

Pure parsers are platform-independent and their fixture tests run on every
OS, so "tested with fixtures" below means those tests pass on Windows today
and are expected to pass in CI.

## By capability

| Capability | Windows host | WSL distro (from Windows) | Linux host | macOS host |
|---|---|---|---|---|
| `identity` | 4 Real env | uses host id | 2 Compiled (CI pending) | 3 Fixtures (`ioreg` parser) |
| `resources` (sysinfo) | 4 Real env | 4 Real env (`df` + VHDX size) | 2 Compiled (CI pending) | 2 Compiled (CI pending) |
| `os` | 4 Real env (Windows 11 from build ≥ 22000) | 4 Real env | 3 Fixtures (os-release, uname) | 3 Fixtures (`sw_vers`) |
| `tools` | 4 Real env (PATH walk, WindowsApps aliases) | 4 Real env (locate script, `/mnt` skipped, nvm) | 3 Fixtures + script test (CI pending) | 3 Fixtures + script test (CI pending) |
| `apps.registry` | 4 Real env (114 apps of 359 keys) | – | – | – |
| `apps.bundles` | – | – | – | 3 Fixtures (XML and binary `Info.plist`) |
| `packages.dpkg` | – | 4 Real env (625 packages) | 3 Fixtures (recorded) | – |
| `packages.snap` | – | 4 Real env (0 snaps) | 3 Fixtures (synthesized) | – |
| `packages.rpm`, `.pacman`, `.flatpak` | – | 4 Real env as "unavailable" only | 3 Fixtures (synthesized) | – |
| `wsl.distros` | 4 Real env (UTF-16LE output, Lxss registry) | – | 2 Compiled, reports unsupported | 2 Compiled, reports unsupported |
| Store, diff, findings, CLI | 4 Real env | 4 Real env | 2 Compiled (CI pending) | 2 Compiled (CI pending) |

"Script test" is `locate_script_skips_drive_mounts_only_when_asked`, which
runs the real locate script with `/bin/sh`; it is compiled only on unix and
has not run yet (the same script was exercised manually inside Ubuntu on
WSL with flags `1` and `0`).

No capability is at level 5 yet.

## Known behavior

- `wsl.exe --list --verbose` can take 10 s or more, and sometimes exceeds the
  15 s probe timeout, while WSL compacts a distro's virtual disk (state
  `Compacting`). The `wsl.distros` capability then reports `failed` and
  selected distros are reported as not scanned; nothing is started.
- `--allow-start` starts only a `Stopped` distro. A distro in a transitional
  state (`Compacting`, `Installing`, `Converting`) is skipped as busy.
- Distro states are matched as English words (`Running`, `Stopped`). Where
  `wsl.exe` localizes them, distros read as busy and are skipped: safe, but
  not scanned. Not tested on a non-English Windows.

## Not supported in Phase 1

- Package listings from winget, scoop, Chocolatey, Homebrew, MacPorts, npm
  global, cargo install (the managers themselves are detected as tools).
- MSIX/Store apps, services, drivers, startup items.
- Running steward inside WSL to enumerate other distros (reported as
  unsupported; run it from Windows).
- Other OS families (BSDs) and 32-bit targets.
