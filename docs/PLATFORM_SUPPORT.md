# Platform support

Levels, lowest to highest. A capability is listed at the highest level it
has actually reached; nothing is claimed ahead of evidence.

1. **Implemented**: code exists.
2. **Compiled**: builds for that target.
3. **Tested with fixtures**: parser or orchestration tests pass on recorded
   or synthesized output (see `crates/steward-discovery/tests/fixtures/README.md`).
4. **Tested on a real environment**: a real scan ran on that OS and the
   output was checked.
5. **Fully validated**: real-environment tested across the OS versions
   the project claims, with CI covering it continuously.

Evidence so far (2026-12-16):

- Windows 11 Pro 26H2 (build 26300) host: `cargo fmt`, `clippy -D warnings`,
  `cargo test` and real scans run locally.
- Ubuntu 26.04.1 LTS on WSL2 (from that host): real scans and the opt-in
  real-WSL test run locally.
- First CI run, 2026-12-16, run 49931117874 on commit a059eca (the code now
  on `development`): fmt, clippy `-D warnings`, 59 tests and build passed on
  GitHub runners `ubuntu-26.04` (x86_64), `macos-26-arm64` and
  `windows-2025-vs2026`. `cargo check --target x86_64-apple-darwin` passed.
  The `aarch64-unknown-linux-gnu` cross build failed: the step installed
  `gcc-aarch64-linux-gnu` without `libc6-dev-arm64-cross`, so bundled SQLite
  had no target headers. The workflow now installs that package; the fix has
  not run in CI yet.
- Ubuntu 26.04.1 LTS on WSL2, Linux build of steward (2026-12-16): fmt,
  clippy `-D warnings`, 59 tests (1 ignored) and build pass locally, and a
  real scan with steward running inside the distro reports it as
  `wsl:Ubuntu-26.04` with 647 dpkg packages. This is a Linux userland on
  Microsoft's WSL kernel, not native Linux hardware.
- `aarch64-unknown-linux-gnu`: compiled locally in that distro with the CI
  workflow's cross toolchain (2026-12-16), and in CI on Ubuntu 24.04 for the v0.1.0 release
  (2026-12-18); never run. Level 2.
- GPUI spike (ADR-012): passed on Windows 11; not run on macOS or Linux. It was
  decided on 2026-12-16 to build the GUI on GPUI without those runs and
  to test it by hand on a Mac.
- `steward-gui` M7 (2026-12-17): the Updates page and a real check with its
  notification on Windows 11; the Linux window read under WSLg (no notification
  service there). macOS not built.
- `steward-gui` (M4, 2026-12-17): Windows 11 real env (UI Automation script
  invoking every control except Open folder; startup and idle measured).
  Linux: compiled, clippy and tests in Ubuntu-26.04, and the window opened
  under WSLg (Wayland, software rendering) after a real scan inside the
  distro; its content was not checked there. macOS: not compiled on this PC
  (GPUI's build script needs Apple's `metal` tool and bundled SQLite a macOS
  C compiler); it is tested by hand on a Mac.
- macOS since M8 (2026-12-17): clippy `-D warnings` passes for the whole workspace, window
  included, for `aarch64-apple-darwin` and `x86_64-apple-darwin`, inside WSL with stand-in C
  tools (`TESTING.md`). That is a type-check of the Rust code, not a build, so it raises no
  level below. Since 2026-12-18 macOS has been built and tested in CI (the release run below).
- Native Linux: none of Phase 2 has run there. Level 4 for Linux below rests on WSL2
  Ubuntu 26.04, and on Phase 1's CI run where a cell says "CI smoke". Decided on
  2026-12-17: this is enough (ADR-025), so the window is claimed under WSLg only. Since
  2026-12-18 the test suite, with the CLI smoke scan, also passed on a native Ubuntu 24.04
  runner (the release run below).
- First release run, 2026-12-18, run 50200539367 on commit ea71191 (v0.1.0, a pre-release):
  clippy `-D warnings` and `cargo test --release` (243 passed) on GitHub's `ubuntu-24.04`
  (x86_64), `windows-2025-vs2026` and `macos-26-arm64` images, then release builds of the whole
  workspace on each, window included, and the `aarch64-unknown-linux-gnu` cross build without
  the window. Each job unpacked its archive and ran the unpacked `steward --version` on its own
  OS; on macOS the window's `steward.app` was signed ad hoc and passed `codesign --verify
  --strict`. The archives downloaded afterwards matched `SHA256SUMS`, and the Windows and
  Linux x86_64 CLIs from them ran (the latter in WSL). The window was not started anywhere.
  The first macOS build of M1 to M7.
- On each CI runner the CLI smoke test scans the real host twice and asserts
  that `identity`, `resources`, `os` and `tools` report `available`, that an
  OS name was read, and that every command returns valid JSON. It does not
  check inventory contents, so package and app adapters that ran there stay at
  level 3 below.

Fixture tests are platform-independent and passed on all three CI runners.

## By capability

| Capability | Windows host | WSL distro (from Windows) | Linux host | macOS host |
|---|---|---|---|---|
| `identity` | 4 Real env | uses host id | 4 Real env (CI smoke: `available`) | 4 Real env (CI smoke: `available`, via `ioreg`) |
| `resources` (sysinfo) | 4 Real env | 4 Real env (`df` + VHDX size) | 4 Real env (CI smoke: `available`) | 4 Real env (CI smoke: `available`) |
| `os` | 4 Real env (Windows 11 from build ≥ 22000) | 4 Real env | 4 Real env (CI smoke: name read) | 4 Real env (CI smoke: name read via `sw_vers`) |
| `tools` | 4 Real env (PATH walk, WindowsApps aliases) | 4 Real env (locate script, `/mnt` skipped, nvm) | 4 Real env (CI smoke: `available`; script test passed) | 4 Real env (CI smoke: `available`; script test passed) |
| `apps.registry` | 4 Real env (114 apps of 359 keys) | – | – | – |
| `apps.bundles` | – | – | – | 3 Fixtures (ran in CI smoke, output not checked) |
| `packages.dpkg` | – | 4 Real env (625 packages; source package and version since M1) | 4 Real env, Linux build inside WSL2 Ubuntu 26.04 only (647 packages); native Linux: ran in CI smoke, output not checked | – |
| `packages.snap` | – | 4 Real env (0 snaps) | 4 Real env, Linux build inside WSL2 Ubuntu 26.04 only (0 snaps) | – |
| `packages.rpm`, `.pacman`, `.flatpak` | – | 4 Real env as "unavailable" only | 3 Fixtures (synthesized; the M1 rpm query format with the epoch has not run on a real rpm system) | – |
| Language packages: `packages.npm`, `.cargo`, `.rustup` | 4 Real env (4 npm globals, 1 crate, 3 toolchains) | 4 Real env (npm per nvm node, 0 crates, 1 toolchain) | 3 Fixtures (ran in the CLI smoke test inside WSL, output not checked) | 3 Fixtures (tests passed on macOS 26 arm64 in CI, 2026-12-18) |
| `packages.go`, `.pip`, `.uv` | 4 Real env (4 Go binaries; pip and uv with 0 items) | 4 Real env (pip 0, uv 1 tool, Go with no `~/go/bin`; test tools installed for this) | 3 Fixtures (proven offline in WSL with `unshare -rn`) | 3 Fixtures (tests passed on macOS 26 arm64 in CI, 2026-12-18; not shown offline on macOS yet) |
| `packages.pnpm` | 4 Real env as "unavailable" only | 4 Real env (empty global dir) | 3 Fixtures | 3 Fixtures (tests passed on macOS 26 arm64 in CI, 2026-12-18) |
| `packages.pipx` | 4 Real env as "unavailable" only | 4 Real env (1 application; test tools installed for this) | 3 Fixtures (recorded in WSL) | 3 Fixtures (tests passed on macOS 26 arm64 in CI, 2026-12-18; not shown offline on macOS yet) |
| Origin of language packages (no ecosystem for local and private ones, M5) | 4 Real env (nothing local installed; every package kept its ecosystem) | 4 Real env (same); throwaway linked npm, pnpm, editable pip, uv, pipx and Go installs lose it, as recorded | 3 Fixtures | 3 Fixtures (tests passed on macOS 26 arm64 in CI, 2026-12-18) |
| `packages.choco` | 4 Real env (27 packages) | – | – | – |
| `origins.choco` | 4 Real env (the community repository only; other sources only in synthesized output) | – | – | – |
| `packages.winget` | reported as not run, by design (decision 5) | – | – | – |
| `candidates.apt` | – | 4 Real env (55 candidates, dated) | 3 Fixtures (recorded in WSL; ran in the CLI smoke test inside WSL, output not checked) | – |
| `origins.apt` | – | 4 Real env (689 of 689 packages from the distribution; a vendor archive and a local package only in a recorded, simulated apt configuration) | 4 Real env, Linux build inside WSL2 Ubuntu 26.04 only | – |
| `wsl.config` | 4 Real env (`.wslconfig`, 4 settings) | 4 Real env (`/etc/wsl.conf`, 2 settings) | – | – |
| Scoop, Homebrew, dnf/pacman/flatpak candidates | – (no adapter: not proven offline, M3) | – | – | – |
| `wsl.distros` | 4 Real env (UTF-16LE output, Lxss registry) | – | 2 Compiled, reports unsupported | 2 Compiled, reports unsupported |
| Online check (`steward check`): packages | 4 Real env (2026-12-17: npm, crates.io, PyPI, Go proxy, Chocolatey, OSV and GitHub answered; 304 from all that send validators) | 4 Real env (checked from Windows: 695 packages, dpkg through OSV's Ubuntu data) | 4 Real env, Linux build inside WSL2 Ubuntu 26.04 only: a real check, and one with no network at all ("insufficient information" for every item) | 3 Fixtures (built, and its tests on recorded answers passed, on macOS 26 arm64 in CI, 2026-12-18; no real check there) |
| Online check: runtimes and support dates | 4 Real env (Node.js, Go, Python, Rust, .NET, Oracle Java 8, Windows 11 Pro) | 4 Real env (Node.js under nvm, rustup toolchains, Ubuntu 26.04; the distribution's own Go and Python left out) | 4 Real env, Linux build inside WSL2 Ubuntu 26.04 only; other distributions 3 Fixtures (their names and lines on endoflife.date checked, no scan) | 3 Fixtures (macOS release line only) |
| `steward updates`, `steward explain` | 4 Real env (2026-12-17: 48 components of this PC) | 4 Real env (judged from Windows: 701 components) | 4 Real env, Linux build inside WSL2 Ubuntu 26.04 only | 3 Fixtures (macOS release line only) |
| Failed attempts of sources (schema v8) | 4 Real env as migration only (a real v7 database opened as v8; no real source failed yet) | same | 3 Fixtures | 3 Fixtures |
| Window: Updates page, evidence panel, Check online up to Cancel | 4 Real env (2026-12-17: UI Automation on a copy of a real database, after a scan and with none) | – | 4 Real env, under WSLg only (window opened, Overview read from a capture) | 2 Compiled (release build in CI, 2026-12-18, inside an ad-hoc signed `steward.app`; never started) |
| Window: Send this list, Stop check, notification | 4 Real env (2026-12-17: one real check to its end, one stopped; one notification counted, replaced by the next) | – | 2 Compiled; WSLg has no notification service, so notify-rust was not tried | 2 Compiled (CI, 2026-12-18); the release puts the window in an app bundle, but no notification has been tried |
| Updater decisions (R2): version, release file name per kind and target, `install-kind` marker lookup, signature check, the feed, `steward update` reporting | 4 Real env for reading the feed (2026-12-18: a 0.1.2 build read the 0.1.2 release's feed through GitHub's redirects and reported it up to date); the rest 3 Fixtures (signatures made with minisign 0.12 and synthesized feeds). The real 0.1.2 files passed the updater's signature check in the release's verify job (ubuntu-24.04) | – | 3 Fixtures (Linux build in WSL2 Ubuntu 26.04) | 1 Implemented (type-checked in WSL for both Mac targets; its tests have not run on macOS) |
| Updater install step: NSIS setup, MSI, AppImage, macOS app, archives (`steward update` installing, the window's Install) | NSIS setup: 4 Real env (2026-12-19: an installed 0.1.2 updated itself to the released 0.1.3 with `steward update --yes`, and again from the window's Install steward 0.1.3, which started the new window). MSI and the archive: 2 Compiled (never run) | – | 2 Compiled (same; AppImage and archives) | 1 Implemented (type-checked only; app and archive) |
| Planner and policies (`steward plan`, `steward policy`) | 3 Fixtures; also planned once from a copy of a checked database of this PC (2026-12-18), which runs nothing | 3 Fixtures (planned from Windows, same copy) | 3 Fixtures (Linux build in WSL2 Ubuntu 26.04) | 1 Implemented (type-checked only) |
| Executing actions (`steward apply`, `steward history`, reinstalls, schema v9) | 4 Real env (2026-12-18: npm global `semver` 7.6.3 → 7.8.6 verified, then its reinstall back to 7.6.3 verified, through `npm.cmd` in Program Files with the global prefix in `%APPDATA%`) | 4 Real env (2026-12-18, from Windows through `wsl.exe` and uutils `/usr/bin/timeout`: `semver` under nvm node 22 and `pycowsay` through pipx 1.8.0 verified) | 4 Real env, Linux build inside WSL2 Ubuntu 26.04 only (2026-12-18: `cowsay` through uv 0.13.17 verified with the local runner); native Linux not run | 1 Implemented (type-checked in WSL for both Mac targets; never run) |
| Standing authorizations and `steward maintain` (`steward authorization`, Level 3, pass 4; released in 0.2.0) | 3 Fixtures (2026-12-19: unit tests with fake runners and temp files, and the real binary on a made-up npm package in a temp database and temp `--config`, never with a yes to `steward maintain`; a headless `maintain --dry-run` on a copy of a real database; no real maintenance run yet) | 3 Fixtures (the same tests on Windows cover `wsl:` environments; nothing run in a distro) | 3 Fixtures (the same tests passed in a Linux build inside WSL2 Ubuntu 26.04) | 1 Implemented (type-checked in WSL for both Mac targets) |
| Window: Actions and Policies pages, Approve and run, Cancel, the action history and the Overview's count (pass 3) | 4 Real env (2026-12-18: UI Automation opened both pages and the disclosure of each of 57 actions on a copy of the pass-2 database and pressed every control but Approve and run; on a fresh database npm `semver` 7.6.3 → 7.8.6 was approved with Approve and run and verified in 0.9 s; Cancel, a timeout and a refusal not run for real) | – | 3 Fixtures (Linux build in WSL2 Ubuntu 26.04: the same tests; the window not opened) | 1 Implemented (type-checked in WSL for both Mac targets) |
| Registered repositories (`steward repo`): Cargo, npm, pnpm, Yarn, Python and Go files, GitHub Actions and container images | 4 Real env for Cargo (2026-12-22: three lock files of two repositories, every name and version equal to the file's), npm and Go (2026-12-24: three `package-lock.json` equal to an own reading of them and three `go.mod`, one of them with requirements, equal to what `go mod edit -json` says, in one repository), GitHub Actions (2026-12-24: 27 in three repositories, each counted once for a file and a reference, equal to a plain search of the files) and container images (2026-12-24: five, in a Dockerfile and two Compose files of two repositories); pnpm, Yarn and Python 3 Fixtures (Yarn compared with Yarn's own parsers, uv's files with uv; `poetry.lock` made up) | 4 Real env for Cargo (2026-12-22, from Windows through `wsl.exe`: a repository on a Windows drive under `/mnt/d`, the same result as from Windows), npm and Go (2026-12-24, the same way, under `/mnt/c`, with the same counts), GitHub Actions and container images (2026-12-24, the same repository, with the same counts); none on the distro's own disk; pnpm, Yarn and Python 3 Fixtures | 3 Fixtures (Linux build in WSL2 Ubuntu 26.04, the scripts run for real on temporary folders) | 1 Implemented (type-checked in WSL for both Macs) |
| Repositories in the online check (`check`, `updates`, `explain` with `--repo`, schema v11) | 4 Real env for Cargo (2026-12-22: 77 crates at crates.io's index and 719 names at OSV.dev, for two repositories), npm and GitHub Actions (2026-12-24: five packages at npm's registry and the tags of 11 actions at GitHub, for two repositories, one of them with both); every other ecosystem 3 Fixtures, for Go also the list of a dry run (2026-12-24); container images are never asked about | – | 3 Fixtures (Linux build in WSL2 Ubuntu 26.04) | 1 Implemented |
| Window: Repositories page (findings, updates, packages, Read, Mark as expected, the list of a check up to Cancel) | 4 Real env (2026-12-22: UI Automation and screenshots on copies of a database with real readings and answers, and on made-up ones; Read pressed for this repository; no list sent from it; 2026-12-24: screenshots with made-up Go, Yarn and Python projects, and screenshots and UI Automation with made-up actions and images) | 4 Real env (2026-12-22, from Windows: Read pressed for this repository under `/mnt/d` in Ubuntu 26.04) | 3 Fixtures for what it shows (unit tests in WSL2 Ubuntu 26.04); the window itself 2 Compiled, not opened there | 1 Implemented (type-checked in WSL for both Macs) |
| Migration plans (`steward explain --to`, `steward check --package`, schema v17) | 4 Real env for Cargo and npm (2026-12-26: one step each in two repositories, compared with the lock files, the manifests of the one of Cargo, Cargo's own copy of the index and, for 8 of 15 versions, npm's cache; the check asked four hosts); pnpm and Yarn 3 Fixtures | – | 3 Fixtures (Linux build in WSL2 Ubuntu 26.04) | 1 Implemented (type-checked in WSL for both Macs) |
| What a repository asks for against its environment (`steward health --repo`, schema v12) | 4 Real env (2026-12-22: the Rust versions of two repositories against a real scan); Node and package managers with a made-up project against the same scan | 4 Real env (2026-12-22, from Windows: one of them, under `/mnt/d`, against the scan of Ubuntu 26.04, and the made-up project with nvm, Corepack's pnpm and rustup there) | 3 Fixtures (Linux build in WSL2 Ubuntu 26.04) | 1 Implemented |
| Snapshots of registered configuration files (`steward file`, schema v13) | 4 Real env with made-up files only (2026-12-23): eight files and their snapshots, no real configuration file; a link to a share only by its rule | 4 Real env with made-up files only (2026-12-23, from Windows in the running Ubuntu 26.04: links, a pipe, a folder, files too big, unreadable, missing or on a Windows drive) | 3 Fixtures (Linux build in WSL2 Ubuntu 26.04, on temporary files) | 1 Implemented (type-checked in WSL for both Macs; a file iCloud keeps elsewhere not tried) |
| Window: Config files page (the list, Compare, Take a snapshot, what changed, the text) | 4 Real env with made-up files only (2026-12-23: UI Automation, screenshots, and 2,955 comparisons of its model with the commands) | – | 3 Fixtures for what it shows (unit tests in WSL2 Ubuntu 26.04); the window itself 2 Compiled, not opened there | 1 Implemented (type-checked in WSL for both Macs) |
| Performance history (`steward performance`, schema v14) | 4 Real env for keeping the values and for the upgrade (2026-12-23: real scans of this PC, and copies of six real databases of older versions); what is said over many days 3 Fixtures (made-up series, no real one is that long) | 4 Real env for the same (2026-12-23, from Windows: real scans of Ubuntu 26.04, and the same copies), 3 Fixtures for many days | 3 Fixtures (Linux build in WSL2 Ubuntu 26.04) | 1 Implemented (type-checked in WSL for both Macs) |
| Window: Performance page (what changed, the values by kind, an opened value with its chart and days, the Overview's row and answer) | 4 Real env with made-up series only (2026-12-23: UI Automation, screenshots, and 1,257 comparisons of its model with the command) | – | 3 Fixtures for what it shows (unit tests in WSL2 Ubuntu 26.04); the window itself 2 Compiled, not opened there | 1 Implemented (type-checked in WSL for both Macs) |
| Store, diff, findings, CLI | 4 Real env (schema v2 migration of a real v1 database, M1; v7 of a real v6 one, M6) | 4 Real env | 4 Real env (CI smoke) | 4 Real env (CI smoke) |
| Version comparison (`core::version`) | 3 Fixtures (pure code, no OS dependency; checked against dpkg, Python `packaging` and npm `semver` on Ubuntu 26.04) | same | same | same |

"Script test" is `locate_script_skips_drive_mounts_only_when_asked`, which
runs the real locate script with `/bin/sh`; it is compiled only on unix and
passed on the Ubuntu and macOS CI runners.

No capability is at level 5 yet.

## Known behavior

- Tools are searched on the PATH of the process that runs steward, so results
  depend on the shell. Seen on 2026-12-16: from PowerShell a host scan finds
  17 tools and one tool installed twice (`go`); from Git Bash, which adds
  `~/bin`, `/mingw64/bin` and `/usr/local/bin`, it finds 18 tools, two more
  missing PATH entries, and `git` twice (Git for Windows' `cmd\git.exe`
  launcher and `mingw64\bin\git.exe`, one install).
- `wsl.exe --list --verbose` can take 10 s or more, and sometimes exceeds the
  15 s probe timeout, while WSL compacts a distro's virtual disk (state
  `Compacting`). The `wsl.distros` capability then reports `failed` and
  selected distros are reported as not scanned; nothing is started.
- `--allow-start` starts only a `Stopped` distro. A distro in a transitional
  state (`Compacting`, `Installing`, `Converting`) is skipped as busy.
- Distro states are matched as English words (`Running`, `Stopped`). Where
  `wsl.exe` localizes them, distros read as busy and are skipped: safe, but
  not scanned. Not tested on a non-English Windows.

## Not supported yet

- Online answers for winget, Windows and macOS apps, Homebrew, rpm, pacman,
  flatpak and snap packages, and tools on PATH that are not runtimes.
  `steward check` lists them as not asked about.
- Package listings from winget (never run, by decision), Scoop, Homebrew
  and MacPorts (the managers themselves are detected as tools). npm, pnpm,
  cargo, pip, pipx, uv, Go and rustup listings arrived in Phase 2 M2,
  Chocolatey in M3.
- MSIX/Store apps, services, drivers, startup items.
- Running steward inside WSL to enumerate other distros (reported as
  unsupported; run it from Windows).
- Other OS families (BSDs) and 32-bit targets.
