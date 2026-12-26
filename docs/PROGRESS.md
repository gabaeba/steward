# Progress

## Phase 1 status (2026-12-16)

Done on `development`, not released. Decided on 2026-12-16 not to
promote to `main` until a first version is accepted (ADR-016).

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

- Confirm the aarch64 Linux cross build in CI on the next run (the first
  promotion, or an explicitly approved manual run). It builds locally (below).
- First release: version and timing need an explicit decision (ADR-016, ADR-017).
- Branch protection: unavailable for this private repository on GitHub Free
  (API returns HTTP 403 "Upgrade to GitHub Pro or make this repository
  public"). Not retried.

## Phase 1 validation on Linux (2026-12-16)

Decision 2 of the Phase 2 plan. In Ubuntu-26.04 on WSL2 (this PC):
rustup 1.29.3 user install without shell rc changes, rustc 1.100.1,
`gcc-aarch64-linux-gnu` 15.2.0 and `libc6-dev-arm64-cross` 2.43 from apt.
The repository is cloned into the Linux filesystem from the Windows
checkout and the gates run there.

| Command | Result |
|---|---|
| `cargo fmt --all --check` | pass |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | pass |
| `cargo test --workspace --locked` | pass after two fixes below: 59 passed, 1 ignored |
| `cargo build --workspace --locked` | pass |
| `cargo build --workspace --locked --target aarch64-unknown-linux-gnu` (linker and `CC` set to `aarch64-linux-gnu-gcc`, as in CI) | pass: `steward` is an ELF 64-bit ARM aarch64 executable; not run (no arm64 machine) |

`cargo deny check` was not repeated there: it checks the same dependency
graph for all five targets and passes on Windows.

The first test run inside WSL failed twice, both fixed on `development`:

- `steward scan` stores its own distro as `wsl:Ubuntu-26.04` when it runs
  inside WSL, but read commands defaulted to `--env host` and failed with
  "unknown environment". They now default to the environment steward runs
  in.
- The locate-script test assumed `/mnt/c/Windows` does not exist, which is
  false inside WSL.

Real scan with the Linux release build running inside Ubuntu-26.04 (two
runs): 0.22 s and 0.30 s wall, 79 MiB peak RSS; 15 tools, apt and snap,
647 dpkg packages (625 before plus the cross-compiler packages); 42 Windows
PATH dirs under `/mnt` skipped; the corepack `yarn` shim under nvm tried to
download Yarn and was refused by the guard environment, so it is listed as
"not counted (probe failed)".

## Phase 2 preparation (2026-12-16)

GPUI spike (`spikes/gpui-window/`, ADR-012), Windows 11 Pro 26H2, rustc
1.100.1, release build:

| Measure | Result |
|---|---|
| Clean release build | 143 s |
| Packages in the spike lockfile | 641 |
| Executable | 12.2 MiB |
| Start to window handle | 0.73 s |
| Idle, window open, untouched, second display, 30 s | 328 ms CPU, 51.1 MiB working set |
| UI Automation invoke of the button | found as `Button` "Count clicks", two invokes: counter 0 → 2 |
| Close | exit code 0 |

An earlier run on the primary display measured 406 ms over 30 s, but the
window had taken focus and received clicks that were not scripted, so it is
not used.

macOS and Linux runs are manual runs on the test machines (steps in the spike README); not
reported yet on 2026-12-16.

Also done before Phase 2 code:

- Release and supply-chain rules: ADR-016 to ADR-018, `CHANGELOG.md`,
  `deny.toml`, `rust-version = 1.100`.
- Clickable UI mockup of the main screens, built from a real scan of this PC
  (private claude.ai artifact: https://claude.ai/artifact/3FB3zKSCweck7KdRrrXDQQ).
- Phase 2 milestone plan in `ROADMAP.md`, ADR-019 to ADR-023, and the
  network design in `SECURITY.md`. The plan was approved and
  its decisions answered on 2026-12-16 (`ROADMAP.md`).

## Phase 2, M1: versions and package identity (2026-12-16)

Done on `development`. `cargo update` at the start of the milestone only added a
second `windows-sys` (0.101.0) next to 0.61.2; the crates that wanted it also
accept 0.61.2, so it was pinned back and `Cargo.lock` did not change.

- Version comparison for SemVer, PEP 440, Debian, RPM, Go modules and dotted
  numbers in `steward-core`; schema v2 with package identity; direction of
  version changes in `steward changes`.
- Ordered test lists: semver 26, pep440 24, debian 25, rpm 26 plus rpm EVR
  21, go 22, dotted 20 cases, every pair checked. External oracles on Ubuntu
  26.04 agreed with every pair they could check: `dpkg --compare-versions`
  (dpkg 1.23.7, 311 checks), Python `packaging` (302), npm's `semver` 7.7.4
  (316 for SemVer, 212 for Go). Skipped: pairs with a number larger than
  JavaScript's safe integer, and the Go `vX` shorthands. No rpm or Windows
  oracle was run.
- Gates: Windows 72 tests passed, 2 ignored; Ubuntu-26.04 (WSL2) the same
  count with 1 ignored; aarch64 cross build passes; `steward-discovery`
  type-checks for `aarch64-apple-darwin`.
- A fresh-context review of the migration and comparators found no data
  loss or panic. Its findings were fixed: rpm versions without a release now
  have a total order, migration takes the write lock before reading the
  schema version (a test opening one v1 file from four threads failed 2 of 5
  runs without it, 0 of 5 with it), an empty dpkg source field leaves the
  package id unknown, and PEP 440 accepts `1.0a-` as packaging does.

Real migration on this PC: a v1 database written by the Phase 1 binary
(commit 67fe36b) from real scans of the host and Ubuntu-26.04 (4 scans, 1,590
components) was copied and opened with the M1 release build.

| Check | Result |
|---|---|
| First open (migration included), whole process | 209 ms |
| Second open | 23 ms |
| Scans and components after | 4 and 1,590, unchanged per source |
| Backfill | 228 registry apps with ecosystem, package id and `dotted`; 1,294 dpkg rows with `deb` and `debian` (no source package: v1 did not record it); 68 tools with `dotted` |
| Phase 1 binary on the migrated file | refused: "database schema version 2 is newer than this steward supports (1); upgrade steward", exit code 1 |
| Next real scan (host and Ubuntu-26.04) | "no changes" in both environments; `bsdutils` now records source package `util-linux` and source version `2.41.3-3ubuntu2.4` |

## Phase 2, M2: language package adapters (2026-12-16)

Done on `development`; pipx was added after M3 (below). Listings of npm and pnpm globals,
`cargo install`, pip user installs, uv tools, Go binaries and rustup
toolchains, one `packages.*` capability each, on every platform and inside
WSL.

Offline proof, before any adapter code (evidence kept outside the
repository):

- Ubuntu-26.04 (WSL2): each command run with steward's guard environment,
  its own directory first on PATH and `cwd /`, once normally and once under
  `unshare -rn` (only a down loopback interface, no DNS). Identical stdout
  for npm under both nvm nodes, pnpm, `cargo install --list`, `rustup
  toolchain list -v` and a toolchain's `rustc --version`.
- Windows 11: a watcher polls the TCP and UDP tables (`GetExtendedTcpTable`,
  `GetExtendedUdpTable`) about every 15 ms for sockets owned by the
  command's process tree, until the tree exits. A positive control
  (`curl.exe` to an HTTPS URL) showed its connection through SYN_SENT,
  ESTABLISHED and FIN_WAIT. npm, cargo, rustup, pip, uv, `go env`,
  `go version -m` and a toolchain's `rustc` opened no socket, and each gave
  identical stdout when run again with HTTP(S) proxy variables pointing at a
  closed local port.
- pipx, pip, uv and Go were not installed in Ubuntu-26.04 at first, so pip,
  uv and Go were proven on Windows only and pipx not at all. After M3
  installing test tools there was accepted (apt: pipx 1.8.0, python3-pip
  25.1.1, golang-go 1.26.8; uv 0.13.17 through pipx; ruff as a uv tool).
  Then `pipx list --json`, `pip3 list --user ...`, `uv tool list ...`,
  `go env -json ...` and `go version -m /usr/lib/go/bin` gave identical
  stdout under `unshare -rn`, and pipx got its adapter (`packages.pipx`).
  macOS is not shown yet for any of them.

Results:

- Gates: Windows 85 tests passed, 2 ignored; Ubuntu-26.04 85 passed, 1
  ignored; aarch64 cross build passes; `steward-discovery` type-checks for
  `aarch64-apple-darwin`.
- Real scans (release build, PowerShell, host plus Ubuntu-26.04):
  - host: npm 4 globals, cargo 1 crate, pip user 0, uv 0 tools, Go 4
    binaries in `GOBIN` (`go` and `gofmt` from a Go 1.26.5 distribution,
    `gopls` v0.23.0, one pseudo-versioned module), rustup 3 toolchains each
    with its own `rustc` version; pnpm unavailable.
  - Ubuntu-26.04: npm listed separately for each nvm node (2 + 2 packages,
    distinct keys), pnpm 0, cargo 0, rustup 1 toolchain; pip, uv and Go
    unavailable.
  - A second scan reports "no changes" in both environments.
- Timing, 3 runs each, M1 and M2 builds alternated. The computer was busy
  with other work during the runs (31 % CPU on average from other programs),
  so these are provisional; M8 measures again on a quiet machine.

  | Capability | Host ms | Ubuntu-26.04 ms |
  |---|---|---|
  | `packages.npm` | 2101 – 2337 | 1020 – 1250 |
  | `packages.pip` | 1012 – 1062 | unavailable |
  | `packages.go` | 822 – 903 | unavailable |
  | `packages.rustup` (with each toolchain's `rustc`) | 364 – 439 | 673 – 847 |
  | `packages.pnpm` | unavailable | 470 – 647 |
  | `packages.cargo` | 165 – 243 | 362 – 521 |
  | `packages.uv` | 165 – 172 | unavailable |

  The seven listings run concurrently, so they add about the slowest one to
  a scan: npm. Budget until M8 re-measures: language listings add at most
  2.5 s to a host scan and 1.5 s to a WSL distro scan on this PC.

## Phase 2, M3: OS package adapters and expanded WSL (2026-12-16, partial)

Done on `development` for what this PC can prove; the rest waits for the manual
runs (below).

- Chocolatey listing (`packages.choco`, `choco list --limit-output`).
- winget: `packages.winget` is reported as not run, with the measured reason.
- apt update candidates from package lists already on disk
  (`candidates.apt`), with origin and index date; database schema v3.
- `.wslconfig` and each scanned distro's `/etc/wsl.conf` checked against
  Microsoft's documented settings (page updated 2026-10-16); a `wsl.config`
  notice for unknown or invalid entries.
- `steward environments` shows each distro's virtual disk file next to the
  space `df` reports as used inside.

Evidence (kept outside the repository; same methods as M2):

| Command | Result |
|---|---|
| `choco list --limit-output` (Chocolatey 2.4.3) | no socket from its process tree in two runs |
| `choco --version`, `winget --version` (Phase 1 probes) | no socket, even with winget's index stale; each run writes the tool's own log (Chocolatey about 5 KB appended to `chocolatey.log`, winget one diagnostic log file) |
| `winget list --disable-interactivity` (winget 1.30.320), index 13,034 minutes old | winget opened TCP connections, downloaded `https://cdn.winget.microsoft.com/cache/source2.msix`, installed it as its new source package, and sent a request to the Microsoft Store source (`storeedgefd.dsx.mp.microsoft.com/v9.0/information`), per its own log. This measurement itself refreshed winget's index. |
| same, run again within 15 minutes | no socket; still opens its databases read-write and writes a log |
| `apt-get -s -q dist-upgrade` in Ubuntu-26.04 | identical `Inst` lines under `unshare -rn`; with `-o Dir::Cache::pkgcache= -o Dir::Cache::srcpkgcache=` identical as user and as root, and the cache files' times unchanged |

apt candidates: `dist-upgrade` listed 57 packages, of which 55 upgrade an
installed package and 2 are new dependencies; the 55 are exactly the
packages `apt list --upgradable` shows, while `apt-get -s upgrade` keeps 6 of
them back for new dependencies. All 55 map to an installed
`dpkg:<name>:<arch>`. A candidate's date is the modification time of the
`InRelease` file of its suite (the archive index date apt keeps, not the
time of `apt update`).

Results:

- Gates: Windows 102 tests passed, 2 ignored; Ubuntu-26.04 102 passed, 1
  ignored; aarch64 cross build passes; macOS type-check passes.
- Migration: a v2 database written by the M2 binary from real scans (6
  scans, 2,436 components) opened with the M3 release build in 274 ms (first
  open, process included), every count unchanged; the M2 binary refuses the
  result ("database schema version 3 is newer than this steward supports
  (2)", exit code 1).
- Real scan (host plus Ubuntu-26.04): 27 Chocolatey packages (979 ms);
  `.wslconfig` 4 settings and `/etc/wsl.conf` 2 settings, no findings; 55
  apt candidates (1,625 ms, newest index dated 2026-12-16), among them a
  security candidate for `dpkg`; disk file 74.0 GiB with 66.2 GiB used
  inside. The next scan reports no changes.

Not done in M3, because the command could not be shown to work offline on
any machine here: Scoop (not installed), Homebrew (macOS), dnf, pacman and
flatpak candidates (not installed in this distro). winget is never run
(decision 5, 2026-12-16).

## Phase 2, M4 part A: shared app crate and settings (2026-12-16)

Groundwork for the GUI, no GUI code yet.

- `steward-app` holds what the CLI and the GUI share: data locations, the
  scan orchestration, read helpers, data deletion and export. The CLI's
  output did not change.
- Settings file `config.json` (ADR-024): theme, where the GUI opens, scan on
  launch, which WSL distros to scan, what to do with a stopped one (skip or
  ask; nothing starts one without asking), and scans kept per environment.
  `steward config path` and `steward config show`.
- "Mark as expected" for findings (schema v4): `steward health --expect` and
  `--unexpect`; a marked finding shows again when its items change.
- `steward data export [--output FILE]`.

Tested:

- Gates: Windows 115 passed, 2 ignored; Ubuntu-26.04 115 passed, 1 ignored;
  aarch64 cross build passes.
- Real runs (release build, PowerShell): a v3 database migrated to v4 during
  a scan and the M3 binary refused the result; a settings file with
  `"scan": "all_running"` made a plain `steward scan` include Ubuntu-26.04;
  marking this PC's real "go installed twice" finding moved it to "expected
  (marked)" in text and JSON; the export wrote 2.9 MB covering 3
  environments and a second export without `--force` was refused; an invalid
  theme value stopped the scan with "invalid settings file <path>", exit
  code 1.

## Phase 2, M4 part B: the GUI (2026-12-17)

`steward-gui` on GPUI 0.3.0 (pinned with `=`): the mockup's top bar,
sidebar environment selector (opens on "All environments"), Overview,
Environments, Inventory (kind filter, search, column sort), Changes, Health
(mark as expected) and Settings (theme, open on, scanning, stopped distros,
history, export, delete), later-phase sections visible but disabled. Scans
and store reads run off the UI thread. `deny.toml` gains the two MPL-2.0
exceptions that were approved; CI installs GPUI's Linux libraries and the
aarch64 cross build excludes the GUI. `Cargo.lock` grows from 132 to 680
packages.

Review fix: starting stopped WSL distros is approved per distro. The GUI had
passed one yes/no for the whole scan, so approving one distro could have
started another that stopped after the prompt; `wsl::plan` now takes the
names the user approved, and `--allow-start` approves the distros that scan
names.

Tested:

- Gates: Windows 127 tests passed, 2 ignored, `cargo deny` clean (28
  duplicate-version warnings from GPUI, allowed); Ubuntu-26.04 127 passed, 1
  ignored, with the GUI compiled for Linux; aarch64 cross build without the
  GUI passes. The macOS type-check of the GUI cannot run on this PC.
- UI Automation (`crates/steward-gui/tests/ui-automation.ps1`, release
  build, second display, no focus taken): every control has a unique
  accessible name; every control except Open folder was invoked (sections,
  environments, Overview answers, kind filters, sorts both ways, mark and
  unmark, themes, open on, stopped distros, toggles on and off, history,
  search, Export and Delete each opening a dialog that was cancelled, Scan
  now), the settings file followed, the database survived the cancelled
  delete, and closing exited with code 0.
- Keyboard: Tab order, Ctrl+K and Enter/Space were not tested with real
  keystrokes, which would take focus from the work on the screen.
- Measured on this PC (computer reserved, no other heavy work), release
  build, real data (3 environments), second display:

  | Measure | Result |
  |---|---|
  | Executable | 17.1 MiB |
  | Process start to window, 5 runs | 667, 685, 717, 746, 1020 ms |
  | Idle, window open, untouched, 30 s | 406 ms CPU (1.35 % of one core) |
  | Working set / private bytes after 35 s | 55.9 MiB / 70.2 MiB |

  Budgets until M8: window within 1.5 s, idle below 2 % of one core,
  working set below 100 MiB, on this PC.
- Linux: the window ("steward (Ubuntu-26.04)", 1200×780) opened under WSLg
  in Ubuntu-26.04 after a real scan inside the distro; hardware Vulkan is not
  available there, so it renders in software; content not checked.
- macOS: not built here; it is tested by hand on a Mac.

## Phase 2, M5a: online check and evidence (2026-12-17)

`steward check`, the first code that uses the network: npm, crates.io, PyPI,
the Go module proxy and OSV.dev, an evidence table (schema v5), a dry run,
`--refresh` and the `check.*` settings. `cargo update` at the start took
`inventory` 0.3.27; its other changes only added second versions of
`windows-sys`, `skrifa` and `read-fonts`, so those stayed. Client choice and
its measurements: ADR-022. `Cargo.lock` grows from 680 to 698 packages besides
the new `steward-online`.

Found on the way and fixed:

- Scans gave linked npm packages, editable pip installs, uv tools from a local
  file and Go binaries built from a checkout their public ecosystem, so a check
  would have sent private names to public registries.
- A fresh-context review of the finished change found nine defects. Seven were
  fixed before the commit. Two were only reduced: npm requests may take 120 s
  instead of 30 s, but a link too slow for that still stops the source; and a
  withdrawn installed version is shown, but not when it is a pre-release or
  older than the 100 newest stable releases. The fixes were not reviewed again.
  The serious ones: scans stored by an older steward still
  carried those names; in two states of the store OSV was sent names the
  printed list left out; and packages from a vendor's archive read as "no
  advisory listed". The last needed a new offline adapter, `origins.apt`.
- After the first push, real throwaway installs showed that pnpm 12 lists a
  linked local package exactly like a registry one, so its name would have been
  sent; the test had assumed an older format. pnpm packages are now asked about
  only when pnpm names the registry. Editable pip and pipx path installs
  reported what the tests assume.
- Fourteen rules of the check and the adapters were broken on purpose, one at a
  time. A test failed for each, after two tests that were too weak were
  tightened.

Tested:

- Gates: Windows 164 tests passed, 2 ignored, `cargo deny` clean; Ubuntu-26.04
  164 passed, 1 ignored; the aarch64 cross build passes with the TLS code in
  it. macOS: not built.
- Real runs from PowerShell, release build, host plus Ubuntu-26.04, 702
  packages, computer reserved:

  | Run | Requests | Answers 304 | Unpacked | Time |
  |---|---|---|---|---|
  | Dry run | 0 | – | – | 0.4 s, no socket opened |
  | First check | 26 | 0 | 60.9 MiB | 36.1 s |
  | Second check, answers fresh | 0 | – | – | 52 ms |
  | Third check, `--refresh` | 17 | 9 of 9 from npm, crates.io and PyPI | 156 KiB | 24.4 s |

  npm's documents are 49.1 MiB of the first check. Most of the time is OSV
  answering batches (up to 11 s for one). The Go proxy sends no validators and
  OSV's queries are POST requests, so neither can answer 304.
- Sockets during the first check (the M2 watcher): five connections, one per
  listed host, all to port 443.
- No network at all (`unshare -rn steward check` inside Ubuntu-26.04): 695 of
  695 packages "insufficient information", 10 s, exit code 0.
- Linux build inside Ubuntu-26.04, real check: 695 packages, 19 requests, 32.5 s.
- The GUI automation script passes on this build (schema v5, new settings).
- Certificates: expired, self-signed, untrusted root and wrong host name are
  refused, and so is plain HTTP (a test program with the same client settings).
- The database grows to 1.04 MiB with 4 scans of each environment and 466
  stored answers.
- Results on this PC: newer versions for 5 of 7 host packages; in Ubuntu 17
  source packages with updates, 3 of which fix listed advisories (`perl`,
  `patch`, `wget`). No advisory is listed for any language package.

Timings, 3 runs: host scan 2.9 s, Ubuntu-26.04 scan 5.0 s. `origins.apt` adds
1.2 s to a distro scan.

| Executable | Before | After |
|---|---|---|
| `steward` | 5.6 MiB | 9.3 MiB |
| `steward-gui` | 16.9 MiB | 18.4 MiB |

Known limits: `SECURITY.md` "Known limitations"; a refusal (403, 429) is not
remembered for the next check; a deprecated installed version is shown only
when it is among the 100 newest stable releases; a new major version of a Go
module is not seen.

## Phase 2, M5b: runtimes, support dates, Chocolatey, release notes (2026-12-17)

`steward check` now also asks the Node.js release index, Go's release list,
endoflife.date, Chocolatey's community repository and GitHub releases, and it
covers runtimes, rustup toolchains and the operating system (ADR-022). It asks
before it sends (decided 2026-12-17). Database schema v6. `cargo update` at the
start offered only second versions of `skrifa` and `read-fonts`, so
`Cargo.lock` changed only by `quick-xml` 0.42 becoming a direct dependency.

Offline proof for the new scan command, `choco source list --limit-output`: no
socket from its process tree in two runs (positive control seen), identical
output with proxies pointing at a closed port.

Found on the way and fixed:

- OSV keeps Go's tools (`toolchain`) apart from its standard library. For Go
  1.26.5 they add 15 advisories to 28.
- A fresh-context review found no way to send anything the printed list lacks
  (1,500 random checks, repeated after the fixes) and eight defects, most of them
  wrong facts: release notes of another package, a user's own Go program read as
  an outdated Go, GraalVM read as Oracle's JDK, Rust betas with nothing newer. Its
  second look found that one fix let a single blocked GitHub repository keep the
  notes from all others. All are fixed, except two limits now in `SECURITY.md`.
  The fixes after the second look were not reviewed again.
- The measured run showed that revalidation at GitHub failed: a 304 there says
  `Content-Encoding: gzip` without a body. Fixed, with a test against a server on
  loopback.
- More than 30 rules were broken on purpose, one at a time. Each made a test
  fail, after one missing test was added.

Tested:

- Gates: Windows 194 tests passed, 2 ignored, `cargo deny` clean; Ubuntu-26.04
  194 passed, 1 ignored; the aarch64 cross build passes. macOS: not built.
- A v5 database written by the M5a build from real scans opens as v6 with its
  scans; the M5a build then refuses it.
- Real runs from PowerShell, release build, host plus Ubuntu-26.04: 729
  packages, 18 runtimes and 2 operating systems. Computer reserved, except for
  the last row, which repeats the refresh with the 304 fix:

  | Run | Requests | Answers 304 | Unpacked | Time |
  |---|---|---|---|---|
  | Dry run | 0 | – | – | 38 ms, no socket opened |
  | First check | 91 | 0 | 64.4 MiB | 225.9 s |
  | Second check: repositories and advisories the first one named | 18 | 0 | 5.0 MiB | 17.7 s |
  | Third check, answers fresh | 0 | – | – | 61 ms |
  | `--refresh` | 56 | 45 | 5.0 MiB | 188.0 s |

  Chocolatey sets the time: 27 packages at one every 6 seconds are 156 s. Its
  answers and endoflife.date's are kept for a day, so later checks that day take
  about as long as in M5a. Go's two sources send no validators and OSV's queries
  are POST requests, so those cannot answer 304. All others did; of GitHub's 9
  answers 2 had changed. Chocolatey's 304s came within a quarter of an hour of
  the first answer; after a day they were not tried.
- Sockets during the first check: ten connections, one per listed host, all to
  port 443.
- No network at all (`unshare -rn steward check --yes` inside Ubuntu-26.04): 701 of
  701 items "insufficient information", 10 s, exit code 0.
- Linux build inside Ubuntu-26.04, real check: 701 items, 23 requests, 32.7 s.
- The GUI automation script passes on this build.
- Results on this PC: Node.js 20 is past its end of life since 2026-04-30; Go
  1.27.0 and 1.26.5 have updates that fix 34 and 43 listed advisories; 16 of 27
  Chocolatey packages have newer versions; release notes found for 8 of the 9
  newer versions whose repository is known.

| Measure | M5a | M5b |
|---|---|---|
| Host scan, 3 runs | 2.9 s | 3.6 s (`origins.choco` takes 0.7 s) |
| Ubuntu-26.04 scan, 3 runs | 5.0 s | 5.0 – 5.6 s |
| Database, 3 or 4 scans each and stored answers | 1.04 MiB | 1.07 MiB |
| `steward` | 9.3 MiB | 9.7 MiB |
| `steward-gui` | 18.4 MiB | 18.5 MiB |

Known limits: `SECURITY.md` "Known limitations"; .NET's newer versions are
unknown, because `dotnet --version` names the SDK; Python, Java, Rust and all
Chocolatey packages have no advisory source, so they stay "insufficient
information"; Go has no release notes on GitHub; Windows and macOS apps have no
support dates; GraalVM, PyPy and the Java builds besides Oracle's were tested
only with output written by hand.

## Phase 2, M6: classification and explanations (2026-12-17)

`steward updates` gives every update one of the brief's seven labels and `steward
explain` says why, both from the store alone (ADR-021). Waiting periods of 7 and 30
days in the settings. Database schema v7. `cargo update` at the start took
`sqlite-wasm-rs` 0.7.1; second versions of `skrifa` and `read-fonts` stayed out. No
new dependency.

Three questions about the rules were answered first (ADR-021), with numbers from
the stored database of M5b: 43 apt packages with updates, 37 of which would have read
"Insufficient information" for want of a release date, and 520 of 564 stored answers
that expire after an hour.

The labels expected for that database were written down before the rules were coded.
The first run gave the same count in every cell:

| Environment | Security | Safe | Caution | Wait | Skip | Migration | Insufficient | No update |
|---|---|---|---|---|---|---|---|---|
| host (48 components) | 5 | 1 | 2 | 2 | 0 | 0 | 20 | 18 |
| wsl:Ubuntu-26.04 (701) | 15 | 30 | 4 | 0 | 0 | 0 | 0 | 652 |

A new scan and a real check at 14:08 UTC the same day, from PowerShell, release build
(20 requests, 10 answered 304, 29.3 s):

| Environment | Security | Safe | Caution | Wait | Skip | Migration | Insufficient | No update |
|---|---|---|---|---|---|---|---|---|
| host (48) | 5 | 1 | 2 | 2 | 0 | 0 | 20 | 18 |
| wsl:Ubuntu-26.04 (701) | 10 | 25 | 4 | 0 | 0 | 0 | 0 | 662 |

Between the two, Ubuntu's own `unattended-upgrade` had installed 13 packages: exactly
the 13 that the morning's data labels "Security update recommended". 7 of them had no
listed advisory and were recognized by the security archive alone.

Found on the way and fixed:

- A vendor's version of a distribution package sorts above every fixed version, so
  OSV would have said that it fixes everything. `apt-get -s` prints an archive's label,
  not its origin; a throwaway apt configuration showed the forms.
- A fresh-context review found no name sent that the list lacks and no flaw in the
  migration, but 14 defects, most of them explanations that claimed more than the
  answers: "advisories it does not fix" when that was not known, a Node.js security
  release of a later line called unmarked, "no newer line is known" for Windows. 13
  were fixed; the last is the decision that a vendor's mark is enough, now
  written down. The second look found that one fix had added two new defects, also
  fixed. Those last fixes were not reviewed again.
- 48 rules were broken on purpose, one at a time. Each made a test fail, after three
  tests that were too weak were tightened.

Tested:

- Gates: Windows 212 tests passed, 2 ignored, `cargo deny` clean; Ubuntu-26.04 212
  passed, 1 ignored; the aarch64 cross build passes. macOS: not built.
- The real v6 database opens as v7 with its scans and 556 of its 564 answers; only
  endoflife.date's 8 are asked for again. Until then the labels that rest on them read
  "Insufficient information: not asked yet".
- No network at all (`unshare -rn` inside Ubuntu-26.04, Linux build): the same label
  for each of the 701 components as on Windows.
- Timing, computer reserved, 10 runs each, whole process:

  | Command | Median |
  |---|---|
  | `steward updates`, host (48 components) | 20 ms |
  | `steward updates`, host and Ubuntu-26.04 (749 components) | 30 ms |
  | `steward explain node`, both | 29 ms |
  | First open of the v6 database, migration included | 25 ms |

- The GUI automation script passes on this build (schema v7, new settings).
- `steward` is 9.4 MiB, 9.7 MiB with M5b.

Known limits: the age of apt's own index is shown but not judged, so on a system that
never refreshes it "no newer version known" can be old news; a package whose source
version differs from its binary version (34 here) gets "Insufficient information" for
an update outside the security archive, because apt does not say the new source
version; an archive that labels itself `Ubuntu` is taken for Ubuntu's; Debian's
backports are not recognized as the distribution's; on this PC no component is
withdrawn, at the end of its line or at the newest of a supported line, so "Skip this
release", "Manual migration required" and the 30 days were seen only in tests;
performance, compatibility, features and migration effort have no source.

## Phase 2, M7: the window's updates, evidence and online check (2026-12-17)

The desktop window gets the Updates page and evidence panel on real data, Check
online with the list of what is sent first, Stop, settings for the sources, names
left out and both waiting periods, and one grouped notification per check. Failed
attempts of sources are stored (schema v8) and shown. `cargo update` at the start
offered only second versions of `read-fonts` and `skrifa`, which stay out, so
`Cargo.lock` changed only by `steward-gui` using `steward-online` and `steward-app`
using `winreg` (already there for discovery).

Six questions were answered first (ADR-021, ADR-023): all with the recommended
option. On that day's data the rule for notifications covers 8 security updates and
2 ended release lines (16 components, counted as `steward updates` groups them).

Found on the way and fixed:

- "not asked yet" was said of questions a check had asked and failed; it now says
  that the last attempt failed, or that the check of that day did not ask.
- Fresh-context reviews: of the migration (no defect; four wordings claimed more than
  the facts, all fixed, and the fixes checked again), and of the window's check
  (nothing could be sent that the list lacks, and nothing without Send this list; 11
  defects, among them a second Send that could drop a running check's Stop, a check
  with default settings when the settings file was invalid, two updates sharing one
  accessible name, and a stop that dropped real failures from before it). All fixed;
  the fixes were checked again, which left two small limits (below).
- Two tests touched the development PC's registry; the registration is now removed only with
  the default database, and no test calls it.
- The UI Automation script pulled the focus from the work on the computer: it opened Export's
  and Delete's native dialogs, which Windows brings to the front. It now presses them
  only with `-Dialogs` and stops as soon as steward takes the focus. Decided then:
  no run shows a window, dialog or notification while the computer is in use.
- Rules broken on purpose, one at a time: 9 for failed attempts, 5 for their review
  fixes, 5 for Stop, 8 in the window's model, 2 for its review fixes. Each made a test
  fail, except one of Stop's: the loops that stop asking after a stop change nothing
  visible, because the transport refuses to send anyway.

Tested:

- Gates: Windows 226 tests passed, 2 ignored, `cargo deny` clean; Ubuntu-26.04 226
  passed, 1 ignored; the aarch64 cross build passes. macOS: not built.
- A copy of the real v7 database (`judged.db` of M6) opens as v8 in 30 to 38 ms with
  `steward updates` (3 runs; the very first run of the new executable took 767 ms),
  `updates` and `explain node` print the same bytes as before, and the M6 build then
  refuses it ("database schema version 8 is newer than this steward supports (7)").
- The CLI's output did not change when its text moved to `steward-app`: 750 commands
  (`check --dry-run`, `updates`, `explain` for each of 748 keys) gave the same bytes
  with the M6 build and the new one, on copies of that database.
- The UI Automation script, once, with a copy of that database and the window as
  first built (before the review fixes): 83 checks passed, 114 controls, the evidence
  panel followed all 46 update groups, 8 release-notes links listed and not opened,
  Check online listed what it sends and Cancel left the database unchanged with no TCP
  connection. Screenshots were read for the Updates page, a low-confidence label, the
  list and Settings.
- The notification text the code gives on that database: "8 security updates
  recommended, 2 release lines past their end of support: Windows host, WSL ·
  Ubuntu-26.04".
- A fresh real scan for the real check (host 4.9 s, Ubuntu-26.04 5.2 s) and its dry
  run, read for private names: 10 hosts, public packages only (one new since M6,
  `@anthropic-ai/claude-code`).

Runs that show windows, while the computer was left idle (2026-12-17, about
18:30 to 19:10 UTC), release build of the fixed window:

- The UI Automation script with `-Dialogs -AllowFocus`: on a copy of `judged.db` 83
  checks passed, 116 controls, the evidence panel followed 46 of 46 update groups;
  after a scan 83 passed, 107 controls; with no database 53 passed, 39 controls, in
  each of 3 runs. The switch that once did not toggle in the helper's runs did not
  fail again in these 5 runs.
- Focus: the first action through UI Automation brought steward to the front. A probe
  showed that `Invoke`, `Toggle` and `Select` each do, while reading the tree does
  not. GPUI calls nothing that activates a window on that path; the cause is not
  known. The script now stops when that happens unless `-AllowFocus`.
- A real check from the window on a fresh scan of the host and Ubuntu-26.04 (all
  environments, notifications on). The first attempt was cut after 2 s when the run's
  own driver closed the window too early: 18 answers were stored and kept, none
  failed. The second ran to its end in 220.9 s: npm 4 requests, Chocolatey 26, OSV.dev
  47, GitHub 6, none answered 304; 10 advisory records and the notes of 4 repositories
  left for the next check.
- Exactly one notification in the notification center (0 before, 1 after, counted with
  `ToastNotificationManager.History`): "Updates need your attention / 8 security
  updates recommended, 2 release lines past their end of support: Windows host, WSL ·
  Ubuntu-26.04". The window's banner says the same, and a count made apart from the
  window's code, from `steward updates --json`, gives 8 security update groups, no
  migration and 2 ended lines (Oracle JDK 8, Node.js 20). The registration
  `HKCU\Software\Classes\AppUserModelId\steward.gui` appeared with DisplayName
  `steward`.
- Stop: a check of a copy of the same scan, Stop pressed 20 s after Send: it ended
  0.5 s later; 25 answers kept, no failed attempt; its notification replaced the first
  (still one in the center: "6 security updates recommended, 2 release lines past
  their end of support: ...") and the status line said the check was stopped.
- `steward data delete --yes --db <a copy>` left the registration; `steward data
  delete --yes` on the default location (no database there) removed it and listed it.
- Start and idle, computer reserved (Agent Studio's own window used about 5.6 % of
  the CPU meanwhile):

  | Measure | M4 | M7 |
  |---|---|---|
  | Process start to window, 5 runs | 667, 685, 717, 746, 1020 ms | 594, 514, 523, 494, 534 ms |
  | Idle, window open, untouched, 30 s | 406 ms CPU (1.35 % of one core) | 172 ms CPU (0.57 %) |
  | Working set / private bytes | 55.9 / 70.2 MiB | 58.8 / 72.3 MiB |

  Within the budgets set in M4 (1.5 s, 2 %, 100 MiB).
- Linux: the window (debug build) opened under WSLg in Ubuntu-26.04 on a scan made
  inside it, and its Overview was read from a capture: "Is anything urgent? Yes, 3
  security updates recommended" (from the security archive alone), "Not checked
  online yet" for the rest. WSLg has no notification service
  (`org.freedesktop.Notifications` is not provided), so no notification can show there.

| Executable | M6 | M7 |
|---|---|---|
| `steward` | 9.4 MiB | 10.0 MiB |
| `steward-gui` | 18.5 MiB (M5b) | 21.5 MiB |

Known limits: two updates of one source package at the same installed version with
different labels would share an accessible name; the banner follows settings changed
while a check runs, the notification does not; "components no source is asked
about" counts every environment; after Delete all steward data, notifications may not
show until steward restarts; GPUI's test support, which can record notifications, was
not added (it brings proptest and others), so "at most one per check" rests on the
single call site, the pure functions' tests and the real runs above (one notification
after one check, still one after the next); every action through UI Automation brings
the window to the front, so the script runs only while nobody uses the computer.

## Phase 2, M8: validation (2026-12-17, in progress)

`cargo update` at the start took kurbo 0.13.2, zbus and zbus_macros 6.7.0. Kept back:
read-fonts 0.47 and skrifa 0.50, and the resolver's proposal to move four crates to
`windows-sys` 0.52, which would have put a second version into the Windows build.

Four questions were answered first (ADR-025): budgets in the docs with opt-in tests, one
CI run for macOS, no native Linux run, and a probe of the focus problem while nobody uses the
computer. Then 100 ms was chosen over 250 ms for `steward updates`.

Measured, computer reserved, release build. During the 4 min 48 s other programs used 18 %
of the CPU on average, part of it WSL working for the scans themselves; no other chat ran a
command.

| What | Runs | Result | Budget |
|---|---|---|---|
| Scan of the host and Ubuntu-26.04, whole command | 15 | median 8.9 s, 8.8 to 9.0 s | 18 s |
| `steward updates`, both, 749 components, with stored answers | 21 | median 29 ms, 28 to 35 ms | 100 ms |
| Store: save, save the next, load both, compare (5,000 components) | 5 | 7.7, 7.8, 11.1 and 7.8 ms at best; slowest 12.0 ms | 25 ms each |
| Later check the same day, 34 requests | 2 | 41.4 and 41.2 s | 60 s |
| `environments`, `inventory`, `changes`, `health`, through `cmd` | 20 each | medians 24 to 27 ms | none |
| `explain node` and `check --dry-run`, both, through `cmd` | 20 each | median 42 ms | none |

Not measured again: a day's first check (225.9 s in M5b, 220.9 s in M7; budget 5 min), whose
code did not change since, and the window (M7; budgets 1.5 s, 2 % and 100 MiB), because that
opens windows. steward's own window code did not change, but the crate update above did change
what it is built from (kurbo on Windows, zbus on Linux).

The updated window on Windows, later that day while nobody used the computer, computer reserved
(Agent Studio's own window used 5.8 % of the CPU meanwhile), `budgets.ps1` on a copy of the
real v8 database, one run:

| Measure | M7 | M8 | Budget |
|---|---|---|---|
| Process start to window, 5 runs | 594, 514, 523, 494, 534 ms | 1005, 460, 518, 456, 500 ms | 1.5 s (median) |
| Idle, window open, untouched, 30 s | 0.57 % of one core | 1.67 % | 2 % |
| Working set | 58.8 MiB | 58.8 MiB | 100 MiB |

All within budget, and the window closed with exit code 0 each time. Two more runs in a second
slot, again beside Agent Studio's window (5.7 % of the CPU): start medians 537 and 499 ms,
idle 0.10 % and 0.21 %, working set 58.7 and 59.2 MiB. The 1.67 % of the first run was a
one-off.

Under WSLg the updated Linux build (zbus 6.7.0) opened its window, "steward (Ubuntu-26.04)",
on a scan made inside the distro, and a capture showed its Overview with real data (717
components, 22 updates, "3 security updates recommended", as in M7). It renders in software,
as before.

Why the window script takes the focus, found with a probe that acts through UI Automation's COM
client (`IUIAutomation2`) and checks the foreground window and each action's effect:

| Client state | Section Overview, Settings, a switch, Section Inventory |
|---|---|
| `AutoSetFocus` on (the default) | steward came to the front after each of the 3 actions tried |
| `AutoSetFocus` off | stayed behind through every action, in each of 3 windows (3, 3 and 4 actions); the effects read in the last two were there |
| `AutoSetFocus` off, after the same process read the window through .NET's `System.Windows.Automation` | came to the front after each of the 4 actions |

So the switch is the cause, but it holds only in a process that has not used .NET's UI
Automation client, which has no such switch. The window script finds and reads every control
through .NET. Moving only its actions to the COM client was tried and failed the same way: the
script stopped itself at its first action. The script stays a tool for when nobody uses the
computer. Running it while the computer is in use would need its reads moved to the COM client too, or
its actions done by a separate process that never uses .NET's client. Whether the second way
works is not tested: it depends on whether .NET's effect stays in its own process.

Database, 52 real scans of each environment with 50 kept: 221,184 bytes after one scan of
each, 1,691,648 after 10, 8,298,496 after 50. The answers of a full check add about
590 KB. Budget 12 MB without answers.

The same scan while the computer was in use, not reserved, 52 runs: 48 within 8.5 to 9.5 s
and 4 in a row at 15.2 to 15.8 s, slower in nearly every adapter. A later run of 5 was at
14.9 to 16.3 s, and `updates` then had a median of 66 ms. All budgets held in that state.

Slowest parts of a scan (medians of the 15 reserved runs): `candidates.apt` 1.5 s,
`origins.apt` 1.3 s, the tool probes and `packages.choco` 1.0 s each, `packages.npm` 0.8 s.
M2's provisional 2.1 to 2.3 s for npm on the host came from a busy computer.

Tested:

- Gates: Windows 226 tests passed, 3 ignored, `cargo deny` clean; Ubuntu-26.04 226 passed,
  1 ignored; the aarch64 cross build passes.
- Each budget broken on purpose, one at a time (20 ms more in save, load and compare, 12 s
  in a scan, 60 KB more per stored scan, 250 ms in `updates`): its test failed each time. The
  250 ms run was against the first limit of 250 ms; the limit is now lower.
- macOS: the whole workspace passes clippy for both Mac targets inside WSL with stand-in C
  tools. The first check of M4 to M7's code for macOS. Not a build.
- `crates/steward-gui/tests/budgets.ps1` parses and has not run: it opens windows.

Found on the way:

- No CI run can be started by hand: GitHub looks for the workflow on the default branch, and
  `main` has been that since 2026-12-17 without the file. The approved run did not
  start, and the project chose to wait. `AGENTS.md` and `TESTING.md` had promised that command.
- The likely cause of the window script taking the focus: UI Automation's `AutoSetFocus`,
  which is on by default (documented by Microsoft, and read as 1 on this PC). Not confirmed
  with the window yet.
- `steward` is 9.4 MiB built alone and 10.0 MiB built together with the window, from the same
  code, because Cargo then merges the features of shared crates. The 0.6 MiB that M7 shows as
  growth since M6 can be this alone.

## R1: release pipeline (2026-12-17)

Built on `development`: `rust-toolchain.toml` (1.100.1), version-less internal path
dependencies, the release tool `crates/xtask` and `.github/workflows/release.yml` in place of
`ci.yml` (ADR-026, `RELEASING.md`). Nothing pushed to `beta` or `main`, no workflow run, no
tag, no release.

Toolchain: the pinned toolchain already had clippy and rustfmt on Windows and in WSL. In WSL it
needed `aarch64-unknown-linux-gnu`, `aarch64-apple-darwin` and `x86_64-apple-darwin` for the
cross build and the macOS type-check; they were added. `rustup toolchain install` without
`--no-self-update` updated rustup on Windows from 1.29.3 to 1.29.4 on the way, so the workflow
passes that flag. With it, in an empty `RUSTUP_HOME` in WSL, the command installed 1.100.1 with
the minimal profile plus clippy and rustfmt, as CI's step needs.

The build jobs' commands, run locally with a cold target folder for the job's target:

| Step | Ubuntu-26.04 (WSL), fresh clone | Windows |
|---|---|---|
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | 40 s | warm, not measured |
| `cargo test --workspace --locked --release --target <host>` | 132 s, 241 passed, 1 ignored | 569 s (the first run failed one xtask test that had been edited during the run; the rerun on the commit passed 241, 3 ignored) |
| `cargo build --workspace --locked --release --target <host>` after the tests | 44 s | 153 s |
| aarch64 cross build without the window | 77 s | |
| `xtask package` | 15 s (x86_64), 1 s (aarch64) | 8 s |

The release build after the tests still compiles part of the tree again (on Windows the GPUI
crates, `serde_json`, the steward crates): Cargo merges different features with the
dev-dependencies.

| Archive (0.1.0, unbumped) | Bytes | Contents |
|---|---|---|
| `steward-0.1.0-x86_64-pc-windows-msvc.zip` | 13,423,498 | `steward.exe` 10,449,920, `steward-gui.exe` 22,494,208, README, CHANGELOG |
| `steward-0.1.0-x86_64-unknown-linux-gnu.tar.gz` | 23,332,672 | `steward` 15,433,720, `steward-gui` 52,440,088, README, CHANGELOG |
| `steward-0.1.0-aarch64-unknown-linux-gnu.tar.gz` | 5,340,248 | `steward` 13,012,776, README, CHANGELOG |

- The packaged `steward --version` printed `steward 0.1.0` on Windows and in WSL, from the
  archive `xtask package` had unpacked.
- Highest glibc symbol version needed, built on Ubuntu 26.04 (`objdump -T`): `steward` 2.39,
  `steward-gui` 2.43, aarch64 `steward` 2.39. Hence the `ubuntu-24.04` runner (glibc 2.39).
- `xtask check-assets` passed on a folder with these three archives and a stand-in for macOS,
  and failed with the macOS one missing and with an extra Intel Mac name.
- `xtask plan` against the repository: 0 releases and no tags; `beta` would publish 0.1.0 as a
  beta, `main` as a stable release, `development` nothing.
- In a throwaway clone with a local bare repository as `origin`: `version 0.1.0` refused (not
  greater), `version patch` changed `Cargo.toml` (1 line), `Cargo.lock` (8 lines, one per
  workspace crate) and `CHANGELOG.md` (a heading dated by the UTC day, which was already
  2026-12-18); the tag step made an annotated tag by `github-actions[bot]`; `git ls-remote`
  then listed it with its `^{}` line at HEAD; `plan` said publish with `tagged=true`, and
  after another commit "already tags another commit". `notes --since` the version itself
  printed nothing and succeeded; it now fails.
- The 15 xtask tests were checked by breaking each of 43 rules once in a throwaway clone
  (`mutate-release.js`, outside the repository): every break made a test fail.

A review of the range then found six gaps, fixed the same day: notes built only after the tag
was pushed, a version like `0.2.0-rc.1` accepted, third-party build code compiled in the job
that holds the write token, a lightweight tag taken as the release's tag, a draft left by a
stopped upload blocking every retry without saying so, and a rerun of all jobs failing on
artifact names. After the fixes:

- `cargo tree -p xtask -e normal` lists only `xtask`, and building it into an empty target
  folder compiles only `xtask`.
- `xtask plan` on the unbumped 0.1.0 fails for `beta` and `main` ("CHANGELOG.md has no
  section for 0.1.0. The release would have no notes.") and still says none for
  `development`.
- In the throwaway clone, a lightweight `v0.1.2` at HEAD after a bump gave none for `beta` and
  `main` ("v0.1.2 is a lightweight tag; ..."); the annotated cases behaved as before.
- 17 xtask tests; 51 rules each broken once, every break caught. The changelog day matches
  `steward-core`'s for 9 timestamps, leap days, a year end and 1969 among them.
- `actionlint` 1.7.12: no errors. shellcheck is not installed, so the `run:` scripts were not
  checked by it.
- The macOS type-check passed for `aarch64-apple-darwin` and `x86_64-apple-darwin`.
- Not run: the macOS packaging (`codesign` and the `.app`; there is no Mac here), the hosted
  workflow, `cargo-deny-action`, and the steps on GitHub's runners. `cargo deny check` passed
  as the fifth gate on Windows; cargo-deny is not installed in WSL.

The tag probe, approved explicitly, on 2026-12-18 (run 50200085412, `ubuntu-24.04`): a
throwaway branch whose commit added workflow files that `main` lacked ran a job with
`contents: write`. Its token pushed an annotated tag on that commit and deleted it, then created
and deleted a tag through the API. The job took 8 s, billed as one Linux minute; the branch was
deleted and no tag is left (`RELEASING.md`, "The first release").

The first version was named, 0.1.0, and its push to `beta` approved. `cargo update`
proposed only read-fonts 0.47 and skrifa 0.50, kept back in M8; nothing was updated.

First release run, 2026-12-18: run 50200539367 on commit `ea71191`, started by
`git push origin development:beta`, published `v0.1.0` as a pre-release. Steps (minutes:seconds):

| Step | Linux (`ubuntu-24.04`) | Windows (`windows-2025-vs2026`) | macOS (`macos-26-arm64`) |
|---|---|---|---|
| Clippy | 3:00 | 5:16 | 0:54 |
| `cargo test --release` | 11:55 | 19:53 | 2:16 |
| Release build after the tests | 2:52 | 4:17 | 0:06 |
| aarch64 cross build | 2:47 | | |
| `cargo deny` | 0:48 | | |
| `xtask package` | 0:05 | 0:03 | 0:01 |
| Whole job | 23:01 | 31:32 | 3:53 |

Plan took 19 s and release 26 s. Tests: 243 passed on each OS (1, 3 and 1 ignored). The
caches were cold. The repository became public while the builds ran (ADR-027); at a private
repository's prices the run would bill 26 Linux, 32 Windows and 4 macOS minutes, about $0.72.

The release, checked afterwards: a pre-release by `github-actions[bot]` with the four archives
(Windows 13,420,396 bytes, Linux x86_64 23,199,688, Linux aarch64 5,240,071, macOS 13,498,904)
and `SHA256SUMS`; the tag `v0.1.0` is an annotated tag at `ea71191`. Downloaded with
`gh release download` into an empty folder: every checksum matched; the zip carried no Mark of
the Web; its `steward.exe --version` printed `steward 0.1.0`. In WSL the Linux x86_64 CLI from
its archive printed the same, and built on Ubuntu 24.04 both binaries need glibc 2.39 at most
(`steward-gui` needed 2.43 when built on 26.04). The macOS archive holds `steward` and
`steward.app` with `Info.plist`, `MacOS/steward-gui` and `_CodeSignature/CodeResources`.

On request, 0.1.0 then became stable before the manual tests: `git push origin beta:main`
started run 50205784642, whose plan said promote (notes since 0.0.0), with no build; plan 16 s,
release 13 s. `v0.1.0` is now the latest release, not a pre-release, and its `SHA256SUMS`
downloaded again equals the beta's.

On 2026-12-18 `beta` and pre-releases were dropped (ADR-026): the workflow runs on `main`
only and notes are the version's section as plain text; 15 xtask tests, 49 rules each broken
once and every break caught, and `plan --branch main` on 0.1.0 says "v0.1.0 is already
released".

### Installers and the app icon (2026-12-18)

Made locally from the release build of the version 0.1.0, nothing installed:

| Package | Bytes | Checked |
|---|---|---|
| `steward_0.1.0_x64-setup.exe` (NSIS) | 11,331,112 | `7z` lists `steward-gui.exe`, `steward.exe`, `uninstall.exe` and NSIS's plugins; the unpacked `steward --version` printed `steward 0.1.0`; the setup shows the app icon |
| `steward_0.1.0_x64_en-US.msi` | 13,950,976 | `msiexec /a` into a temporary folder: `PFiles/steward/steward-gui.exe` and `steward.exe`; the unpacked CLI printed `steward 0.1.0` |
| `steward_0.1.0_amd64.deb` | 23,310,292 | package `steward`, depends on libc6 (>= 2.39), libgcc-s1, libxcb1, libxkbcommon0 and libxkbcommon-x11-0; `/usr/bin/steward` and `steward-gui`, a desktop entry (Name steward, Exec steward-gui, Development) and the icon at 32 to 512 pixels; the unpacked CLI printed `steward 0.1.0` |
| `steward_0.1.0_amd64.AppImage` | 22,211,064 | `--appimage-extract`: both programs, AppRun, the desktop entry, the icon, and libxkbcommon, libxkbcommon-x11, libxcb-xkb, libXau and libXdmcp; the unpacked CLI printed `steward 0.1.0` |

Windows on the development PC, Linux in Ubuntu-26.04 on WSL2 (glibc 2.43, so this `.deb` and
AppImage need 2.43, not the 2.39 of the hosted build). `cargo install cargo-packager --version
0.11.8 --locked` built 208 crates in 48 s on Windows and took 61 s in WSL. `xtask installers`
took 47 s for both Windows installers with NSIS and WiX downloaded, 28 s once they were cached,
and 25 to 36 s for the two Linux ones. The first AppImage attempt failed: cargo-packager saves
AppRun with mode 744 and the AppImage plugin refuses it; the workflow's "Pin the AppImage
tools" step, run from an empty tool cache, fixed it. `xtask check-assets` passed on a folder
with these packages, the three local CLI archives and stand-ins for the three macOS assets, and
failed without the AppImage and with a `SHA256SUMS`. The macOS `.dmg` and `.app.tar.gz` are
made and checked only on the macOS runner.

`steward-gui.exe` built with the icon resource shows the icon through Windows' own icon lookup
(read headlessly with `ExtractAssociatedIcon`); the window was not opened. The icon PNGs were
rendered with headless Edge from a page that sizes the SVG: opened directly, the SVG came out
off-centre and cut, because headless Edge keeps a minimum window width. 19 xtask tests; 67
rules each broken once, every break caught.

### Pinned packaging tools, PATH and the Vulkan dependency (2026-12-18)

Made locally from the release build of 0.1.0 on the development PC and in Ubuntu-26.04 on WSL2,
nothing installed. Each `xtask installers` run went through an HTTP(S) proxy where nothing
listens, so any download would have failed:

| Run | Result |
|---|---|
| "Pin NSIS and WiX" step, run locally with Git Bash | four sums OK; NSIS and WixTools laid out in `%LOCALAPPDATA%\.cargo-packager` |
| Windows installers with those tools | both built and checked in 28 s (48 s the first time); setup 11,332,762 bytes, MSI 13,950,976 |
| the same with `ApplicationID.dll` removed from the folder | cargo-packager recreated the folder and tried `nsis-3.09.zip` through the proxy, failed; with the network open `xtask installers` refused the build, listing its three downloads |
| "Pin the AppImage tools" step in WSL | four sums OK, `LDAI_RUNTIME_FILE` written to `GITHUB_ENV` |
| `.deb` and AppImage with those tools | both built and checked in 21 s; `.deb` 23,310,398 bytes, AppImage 22,219,256; the AppImage's first 944,632 bytes are the runtime 20251108 except the 16-byte `.digest_md5` appimagetool fills in (one built from `continuous` differs in 467,196 of them) |
| the same without `LDAI_RUNTIME_FILE` | appimagetool printed "Downloading runtime file from …/continuous/runtime-x86_64" and failed through the proxy; with the network open `xtask installers` refused the build |
| "Pin create-dmg" step on Linux, `shasum` and a stand-in home | sum OK; the `.dmg` itself is made only on the macOS runner |

The setup carries `ApplicationID.dll` (SHA-256 `f6851dcb…`), byte-identical to the DLL in the
plugin's own release 1.1. The rendered `installer.nsi` runs `-AddToUserPath` between
`EarlyChecks` and `Install`, and the uninstaller's `un.onUninstSuccess` removes the folder. That
NSIS code, built with the pinned NSIS and run on a test key under `HKCU\Software` instead of
`HKCU\Environment`, passed 22 cases: no or an empty `Path`, appending after `;`, already there
(also in other case), a subfolder that is not the folder, `%VAR%` entries kept, removal of every
copy, the value deleted when only the folder was left, and the limits (987 + 1 + 35 characters
appended, 988 left alone; a 1,100-character `Path` left alone both ways). The MSI's `Environment`
table holds `=-PATH` with `[~];[INSTALLDIR]` (user variable, appended, removed on uninstall) in
component `UserPath` (registry key path under HKCU) of feature `External`. The user's own `Path`
was the same before and after every build and check. The `.deb`: `Depends: libc6 (>= 2.39),
libgcc-s1, libxcb1, libxkbcommon0, libxkbcommon-x11-0, libvulkan1`, `Recommends:
mesa-vulkan-drivers`, `Priority: optional`; `dpkg-deb` warns that it has no `Maintainer`.

Gates passed on Windows and on Linux with the aarch64 cross build; `actionlint` passed. 20
xtask tests; 82 rules each broken once, every break caught.

Release 0.1.1, 2026-12-18: run 50233492562 on commit `36585cd` published `v0.1.1` as the
latest release, with the four CLI archives and the six installers. The first run of the
installers and of the macOS `.dmg` and `.app`. Every step passed; 246 tests passed on each OS.

| Job | Whole job | Installing cargo-packager (cold cache) | `cargo test --release` | Packaging and its checks |
|---|---|---|---|---|
| Linux (`ubuntu-24.04`) | 13:04 | 1:10 | 5:47 | 0:12 |
| Windows | 21:10 | 3:26 | 10:25 | 0:35 |
| macOS | 14:35 | 2:42 | 7:14 | 0:33 |

Plan took 16 s and release 20 s. On macOS the packaging step mounted the `.dmg` and unpacked
the `.app.tar.gz`, and each one's CLI printed `steward 0.1.1`.

Checked afterwards on this PC, nothing installed:
- The setup, the MSI, the `.deb` and the AppImage, downloaded with `gh`, matched the SHA-256
  GitHub shows for each asset.
- The setup holds `steward-gui.exe`, `steward.exe` and `uninstall.exe`. The MSI, extracted
  with `msiexec /a` into a temporary folder, gave a `steward.exe` that printed
  `steward 0.1.1`, and the user `Path` stayed unchanged.
- In WSL the `.deb` declares `Depends: libc6 (>= 2.39), libgcc-s1, libxcb1, libxkbcommon0,
  libxkbcommon-x11-0, libvulkan1` and `Recommends: mesa-vulkan-drivers`; both programs need
  glibc 2.39 at most. Its CLI and the AppImage's, unpacked, printed `steward 0.1.1`.
- The tag `v0.1.1` is annotated, at `36585cd`.

## R2: updater, pass 2: markers, signing and the feed (2026-12-18)

Made locally from the release build of 0.1.1 plus this pass, on the development PC and in
Ubuntu-26.04 on WSL2, nothing installed. The Windows tools were those R1 pinned; in WSL the
workflow's "Pin the AppImage tools" step ran first (four sums OK). Every package was unpacked
again by `xtask` and once more by hand:

| Package | Marker, as unpacked | Size (bytes) |
|---|---|---|
| NSIS setup (`7z`) | `install-kind` beside `steward.exe`, `nsis` | 11,362,307 |
| MSI (`msiexec /a`) | `PFiles/steward/install-kind` beside `steward.exe`, `msi` | 13,996,032 |
| Windows zip | `steward-0.1.1-x86_64-pc-windows-msvc/install-kind`, `archive` | 13,488,978 |
| `.deb` (`dpkg-deb`) | `usr/lib/steward-gui/install-kind`, `deb` | 23,342,204 |
| AppImage (`--appimage-extract`) | `squashfs-root/usr/lib/steward-gui/install-kind`, `appimage` | 22,268,408 |
| Linux x86_64 archive | top folder, `archive` | 23,369,231 |
| Linux arm64 archive | top folder, `archive` | 5,365,297 |

Each marker is the word and a newline. The macOS `.dmg`, `.app.tar.gz` and archive are made
only on the macOS runner.

| Run | Time |
|---|---|
| `xtask installers` on Windows, one cargo-packager run per format (R1: both in one run, 28 s) | 42 s, then 37 s |
| `xtask package` on Windows | 3.7 s |
| `xtask installers` in WSL (R1: 21 s) | 15 s |
| `xtask package` in WSL, x86_64 and arm64 | 2 s and 1 s |
| `xtask sign` with Ubuntu's minisign 0.12 and a throwaway password-protected key, ten assets | 16.5 s |
| the release-files test on the 21 files, with the throwaway key built in | 1.6 s |

`latest.json` for 0.1.1's notes and ten signatures was 4,441 bytes, against the reader's
64 KiB cap. The rehearsal, on the seven real packages and three macOS stand-ins: `sign`
refused without the password, with a wrong one (minisign exit 2, nothing written), with the
`.deb` missing and without minisign on `PATH`; `check-assets` refused 20 files and an extra
`SHA256SUMS` and accepted the 21; `minisign -V` passed on all ten. The release-files test
failed with the built-in (empty) key, passed in a throwaway clone with the throwaway key, and
failed there on each of twelve broken folders: a changed byte, a `.minisig` swapped (with and
without the feed agreeing), a package and its signature gone, the feed naming 0.1.2, a missing
`.minisig`, an extra unsigned file, a package unsigned in both places, a signature by another
key, a signature carrying another file's comment, and a file the updater asks for missing
everywhere.

Gates passed on Windows (264 tests, 4 ignored) and on Linux with the aarch64 cross build (265,
2 ignored); `actionlint` passed. 27 xtask tests; 56 rules each broken once, every break
caught by a test, and two more (a wrong marker word, the marker packaged into another folder)
each stopped `xtask installers`.

## R2: updater, pass 3: installing (2026-12-18)

No install step ran on a real install: no setup, msiexec, `tar` on an install or new copy was
started, by a test or by hand, and the window was not opened.

| Gate | Windows 11 | Ubuntu-26.04 on WSL2 |
|---|---|---|
| `cargo fmt --all --check` | pass | pass |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | pass | pass |
| `cargo test --workspace --locked` | pass: 274 passed, 4 ignored | pass: 275 passed, 2 ignored |
| `cargo build --workspace --locked` | pass | pass, and the `aarch64-unknown-linux-gnu` cross build without the window |
| `cargo deny check` | pass | – |

The macOS type-check (clippy `-D warnings` inside WSL with stand-in C tools) passed for
`aarch64-apple-darwin` and `x86_64-apple-darwin`. `ui-automation.ps1` was checked only with
PowerShell's parser (no errors), not run.

78 rules of the updater, each broken once in a throwaway clone (version decision, plain
versions, addresses, the file per kind and target, the marker, every check in `verify`,
`download`, redirects, the feed's caps and shape, nothing stored by a check, every program and
its arguments, the install folders, the swap and its rollback, the AppImage replacement, the
download folder, the yes before installing, what the window offers): 74 were caught at once.
The four others (a version with a `+`, a relative `APPIMAGE` naming an existing file, other
folders among the downloads, the `.deb` notice counted as installable) each got a test, and
then each break was caught too.

The signing key, 2026-12-18: made by hand in Ubuntu-26.04 with `minisign -G` (Ubuntu's
minisign 0.12), key id DE0E3064ACF26819, files in `~/steward-signing/` outside the repository.
Its public half is `PUBLIC_KEY`. The GitHub environment `release` was created with `main` as
its only deployment branch and no required reviewer; `STEWARD_SIGNING_KEY` was added to it from
the key file through a pipe whose bytes matched the file (same SHA-256), and
`STEWARD_SIGNING_KEY_PASSWORD` was set in it by hand the same day. No repository secret exists.
The sign and verify jobs have not run on GitHub yet.

Release 0.1.2 prepared on 2026-12-18: `cargo update` took block-buffer 0.12.3 and cc 1.15.0 and
kept read-fonts 0.47 and skrifa 0.50 back, as in M8; the version was bumped with `xtask version`
and its notes shortened. It is the first release with the updater, signatures and `latest.json`,
and the first run of the sign and verify jobs.

Release 0.1.2, 2026-12-18: run 50349663439 on commit `38b2f54`, started by
`git push origin development:main`, published `v0.1.2` as the latest release with 21 files 12 min 37 s
after the push. Every job passed: plan 17 s, builds Linux 6:57, Windows 9:21, macOS 4:43 (warm
caches), sign 1:11, verify 1:08, release 30 s. The tag `v0.1.2` is annotated by
`github-actions[bot]` at `38b2f54`.

Checked afterwards on this PC:
- `latest.json`, read from `releases/latest/download/latest.json`: version 0.1.2, ten signatures,
  4,537 bytes.
- The NSIS setup, the MSI, the macOS CLI archive and the `.app.tar.gz` verified with Ubuntu's
  `minisign -V` and the public key, each with trusted comment `file:<its name>`.
- The macOS CLI archive carries two `archive` markers (top folder and `steward.app`), the
  `.app.tar.gz` one `app` marker; every entry of both is owned by user and group 0 (`root/wheel`).
- A 0.1.2 development build ran `steward update --check --json` against the real feed: up to
  date, and "not installed from a release", since it has no marker.

No install step has run on a real install yet; the first can update 0.1.2 to the next release.

## Phase 3, pass 1: policies and the planner (2026-12-18)

`steward plan`, `steward policy path` and `steward policy show`, with `policies.json` beside the
settings file (ADR-029). Nothing was executed: no package manager ran except `pipx install
--help`, `pipx upgrade --help`, `uv tool install --help` and `uv tool upgrade --help` (pipx 1.8.0,
uv 0.13.17, in Ubuntu-26.04), and pipx's installed source was read for what `install --force`
records.

Planned from a copy of a database this PC's online check had filled (scans of 2026-12-17,
16:49 UTC), `steward plan --env host --env wsl:Ubuntu-26.04`:

| | No policy file (Level 1) | `{"manager": "npm", "level": 2}` |
|---|---|---|
| Prepared for approval | 0 | 5 (npm: 1 on the host, 4 under nvm in the distro) |
| Recommended | 38 (5 npm, 33 apt with `sudo`) | 33 (apt) |
| Refused | 16 (Chocolatey, Insufficient information) | 16 |
| Not proposed (waiting period) | 4 (3 npm on the host, 1 uv tool) | 4 |
| No action type | 13 (11 runtimes, 2 Go binaries) | 13 |

The rustup toolchains had no newer release, so they had no label and nothing to plan.

| Gate | Windows 11 | Ubuntu-26.04 on WSL2 |
|---|---|---|
| `cargo fmt --all --check` | pass | pass |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | pass | pass |
| `cargo test --workspace --locked` | pass: 292 passed, 4 ignored | pass: 293 passed, 2 ignored |
| `cargo build --workspace --locked` | pass | pass, and the `aarch64-unknown-linux-gnu` cross build without the window |
| `cargo deny check` | pass | – |

The macOS type-check passed for `aarch64-apple-darwin` and `x86_64-apple-darwin`.

88 rules of this pass, each broken once in a throwaway clone (each precedence rule, the strict
parsing, each label's mapping, each mandatory restriction, the character checks, the commands,
the id's inputs, the policy levels, the rollback): 83 were caught at once. The five others (a
rule naming more fields without naming the other's, refining with other values, which of two
blocks decides, where the policy file is, the start of an apt name) each got a test or, for the
file's place, a run of the CLI's tests, and then each break was caught too. After the scan's OS
family came to decide how a command is written and rustup became plan-only (ADR-029 item 1),
the whole set ran again with three more rules: all 91 caught.

## Phase 3, pass 2: approvals, the action history and execution (2026-12-18)

`steward apply`, `steward history`, reinstalls and schema v9 (ADR-029, amended on 2026-12-18).
No action has run on a real package manager yet: no test runs one, and the real runs with
throwaway packages come next.

| Gate | Windows 11 | Ubuntu-26.04 on WSL2 |
|---|---|---|
| `cargo fmt --all --check` | pass | pass |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | pass | pass |
| `cargo test --workspace --locked` | pass: 326 passed, 4 ignored | pass: 328 passed, 2 ignored |
| `cargo build --workspace --locked` | pass | pass, and the `aarch64-unknown-linux-gnu` cross build without the window |
| `cargo deny check` | pass | – |

The macOS type-check passed for `aarch64-apple-darwin` and `x86_64-apple-darwin`; the macOS
runner (steward's own timer killing the process group) is compiled and type-checked only.

A review in a fresh context, from the task, the decisions and the diff, found six defects and
three smaller ones, all fixed with tests: the scan after an action could start a distro stopped
during it; on unix Ctrl+C reached steward's own probes; a closed standard error could end
steward during a command; Linux without `/usr/bin/timeout` ran the command unwrapped; a command
the runner refuses was recorded as started; nothing was checked again after the yes; the
command's user was not checked (root is now refused on unix and in WSL); a reinstall's wording.
The lock and the wait are per data directory and database, as now written in `SECURITY.md`.

126 rules of this pass, each broken once in a throwaway clone (the lock, recovery, the wait,
each precondition, cancelling, each outcome, the runners' argv, environment and timers, the
24-hour rule, the second plan after the yes, the history's triggers and rows, where steward
runs an action, reinstalls, consent): 10 of the first 106 were missed at once and each got a
test; then all 126 were caught. The 91 rules of pass 1 are still all caught. `/usr/bin/timeout`
in Ubuntu-26.04 is uutils coreutils 0.10.0: with `--kill-after=2s 2s` around
`sh -c 'sleep 40 & sleep 40'` it exited 124 and left no `sleep` running, so it stops the whole
process group.

### Real runs (2026-12-18)

Throwaway packages only, each setup install, action and cleanup approved as that exact command.
A database and settings outside the repository, with `policies.json` giving Level 2 to exactly
these four packages; everything else stayed Level 1. Set up: `semver` 7.6.3 globally on the
host's npm (Program Files, prefix `%APPDATA%\npm`) and under nvm node 22.23.4 in Ubuntu-26.04;
`pycowsay` 0.0.0.1 through pipx 1.8.0 with `six` 1.17.0 injected; `cowsay` 6.0 through uv
0.13.17 with `--with six==1.17.0`. A scan and an online check (222 s) from Windows, and a scan and
a check (52 s) with a Linux build of steward inside the distro, then `steward plan` prepared
exactly the four actions.

| Action | Runner | Result | Command time |
|---|---|---|---|
| host npm `semver` 7.6.3 → 7.8.6 (Security update recommended) | Windows host | verified | 1.3 s |
| Ubuntu-26.04 nvm npm `semver` 7.6.3 → 7.8.6 | `wsl.exe`, `/usr/bin/timeout` | verified | 0.5 s |
| Ubuntu-26.04 pipx `pycowsay` 0.0.0.1 → 0.0.0.2 (Update with caution) | `wsl.exe`, `/usr/bin/timeout` | verified | 1.2 s |
| Ubuntu-26.04 uv `cowsay` 6.0 → 6.1, by the Linux steward | local Linux, `/usr/bin/timeout` | verified | 0.4 s |
| host npm reinstall of `semver` 7.6.3 (its own id) | Windows host | verified | 1.3 s |

Each wrote approved, started and verified rows, and the scan after it showed only the expected
version change (the host's first one also found `git`, which the first scan had missed). Each
verified update named its reinstall's own id. The open facts, settled:

- pipx 1.8.0 kept the injected `six` (still importable) and recorded `pycowsay==0.0.0.2` as the
  application's spec, with `--force-reinstall` as its pip arguments.
- uv 0.13.17 recorded `cowsay==6.1` as the tool's requirement and removed the `six` added with
  `--with`; the disclosure now says so.
- This PC's host npm, although in Program Files, installs globals into `%APPDATA%\npm` with user
  rights.

Ubuntu-26.04's `/usr/bin/timeout` is uutils coreutils 0.10.0, and it stops the whole process
group. Afterwards the four installs were removed, which left the host's npm globals, nvm's
globals, pipx's applications and uv's tools as they were before. Not run: a timeout, a refusal or
a cancel on a real install, Ctrl+C during a real command, macOS.

## Phase 3, pass 3: the window's Actions and Policies pages (2026-12-18)

The window's Actions page (the plan as `steward plan` lists it, Review with the full disclosure,
Approve and run, Cancel, the live output, the action history as runs with a state filter), its
Policies page (read-only), the Overview's "Actions awaiting approval?", and the guards: while an
action runs the window does not close and starts nothing else. The window runs an action through
the same steward-app code as `steward apply` (`apply::prepare`, `apply::approved`); the
disclosure text moved from the CLI to steward-app unchanged. The window's run path has not run
for real: no window was opened while it was built, and no test runs a package manager. The UI
Automation sitting on this PC comes before release 0.1.3.

| Gate | Windows 11 | Ubuntu-26.04 on WSL2 |
|---|---|---|
| `cargo fmt --all --check` | pass | pass |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | pass | pass |
| `cargo test --workspace --locked` | pass: 346 passed, 4 ignored | pass: 348 passed, 2 ignored |
| `cargo build --workspace --locked` | pass | pass, and the `aarch64-unknown-linux-gnu` cross build without the window |
| `cargo deny check` | pass | – |

The macOS type-check passed for `aarch64-apple-darwin` and `x86_64-apple-darwin`.

The first Linux run failed one test that assumed steward runs on the Windows host; the window's
model now takes where steward runs as input, as the planner does.

A review in a fresh context, from the task, the decisions and the diff, found no path that runs
an action without the yes to the command shown, runs one twice, or runs one while a scan, a
check, a deletion or an update runs or is open. It found two defects, both fixed with tests: the
window said nothing ran when steward could not record the end of a command that did run (the
error now says the command may have run), and a failed search for the reinstall after a verified
action was dropped (the CLI used to exit with that error; both front ends now show the result
and why no reinstall is offered). Of its smaller points: Approve and run no longer stays enabled
for the action that just ran, entering Actions or Policies does not read the store during a
deletion, and the Overview says how many prepared actions cannot run now. Ctrl+C during the plan
made again after the yes now records `approved` then `cancelled`, as the rule for cancelling
says, where it used to end steward. Approve and run also needs the action's disclosure open.
A second review in a fresh context, of these fixes only, found no defect. After it, a start that a
Cancel refused no longer counts as started (the error once said a cancelled command may have
run), and `steward apply --json` gives `{"error": ...}` for a reinstall it could not look for,
as it does for the scan. A panic of the window's action thread after the start still reads only
"stopped without a result", without saying the command may have run.

101 rules of this pass, each broken once in a throwaway clone (each refusal of what may start
while something else runs, the close guard, Cancel before and after the start, what disables
Approve and run, the plan made again after the yes and its check, the approval's words, an error
after the start, the reinstall's error, the history's runs, filter and order, the Overview's
count, what cannot run now and the doubtful actions, where steward runs, each rule's actions,
Cancel's refused start, a reinstall of a reinstall listed once, the window's disclosure and reinstall rows saying to press
Approve and run, the output box's 200 lines, the result panel, the moved disclosure text): every rule a run missed
got a test (rows of two runs that interleave; where steward runs; the two counts of what cannot
run now), and all 101 are caught. The 217 rules of passes 1 and 2 are all caught, after one
anchor followed the disclosure text into steward-app, one followed Cancel's refused start,
and a stale one (a stopped distro's
precondition, whose condition gained a check with the real runs) was corrected.

Release 0.1.3 prepared on 2026-12-19: `cargo update` took async-io 2.7.0 and kept read-fonts 0.47
and skrifa 0.50 back, as before; the version was bumped with `xtask version` and its notes
shortened. It is the first release that runs maintenance actions, and the first update an
installed 0.1.2 can install by itself.

### The window on this PC (2026-12-18)

Release builds, with the window on the second display, in one sitting.

- UI Automation (`ui-automation.ps1 -Database <copy of the pass-2 database> -Policies <its
  policies.json> -AllowFocus`): all checks passed. It opened both pages, the disclosure of each of
  57 actions and closed it, selected every history filter, and listed the 4 Approve and run
  controls without pressing one; the database was unchanged by the Actions page, and the window exited
  with code 0.
- The Overview said 5 actions awaited approval where Actions offered 4: after a verified update
  and its verified reinstall, the plan listed the update again both as an action and as the
  reinstall of the reinstall, under one id. `plan` now leaves out such a reinstall (with a test
  that failed before the fix). It came from pass 2's planner; either row ran the same command.
- A real action through the window, each step approved: `npm install -g semver@7.6.3` on the
  host, a scan (3.7 s) and an online check of the host (200 s) into a new database whose policy
  gives Level 2 to that one package, then the window on it. Review, then Approve and run, pressed
  by hand on 581c40d8aead (7.6.3 → 7.8.6, Security update recommended): verified in 0.9 s; the
  history shows approved ("approved in the window"), started and verified with exit 0; the
  result panel named the reinstall it offers; `npm ls -g` showed 7.8.6. `npm uninstall -g
  semver` then left the host's npm globals as before.
- The window's scan after the action did not find `git`, which the scan from Git Bash before it
  had found: tools are searched on the PATH of the process that runs steward ("Known behavior"
  in `PLATFORM_SUPPORT.md`); the window was started from PowerShell.
- Not run for real: Cancel, a timeout, a refusal, a failure, an action in WSL from the window.

## Release 0.1.3 and the first real updates (2026-12-19)

Run 50435823264 on `fa64a25` published `v0.1.3` as the latest release 9 min 36 s after the push to
`main`: plan 14 s; builds Linux 5 min 41 s, Windows 7 min 6 s, macOS 6 min 3 s; sign 49 s;
verify 47 s; release 29 s. It holds the ten packages, a `.minisig` for each and `latest.json`
naming 0.1.3 with ten signatures. The 0.1.2 setup downloaded with `gh` matched the SHA-256
GitHub shows.

The updater's first real updates, with the NSIS setup only (per user; no MSI), on this PC:

- The 0.1.2 setup (`/P /NS`) installed into `%LOCALAPPDATA%\steward` with its `install-kind`
  marker and added the folder to the user `PATH`. That copy's `steward update --yes` read the
  feed, named 0.1.3 with its notes and `steward_0.1.3_x64-setup.exe`, downloaded it into
  `data\updates\0.1.3\`, checked its signature, ran the setup and exited 0; `steward --version`
  then said 0.1.3.
- The 0.1.2 setup again, then its window on the second display: Settings, Check for updates and
  Install steward 0.1.3, pressed through UI Automation. The 0.1.2 window quit 9 s later (exit 0),
  the setup started the 0.1.3 window 10 s after the press (its sidebar has Actions and Policies),
  and `steward --version` said 0.1.3.
- The uninstaller (`/S`) removed the programs, the `PATH` entry and the uninstall entry. It left
  `data\`, with the downloaded 0.1.3 setup (11.8 MB), which was then deleted by hand. No
  settings file and no notification key were created.

## Phase 3, pass 4: standing authorizations (2026-12-19)

Level 3 as decided before pass 4 (ADR-029, amended; the decisions wait for confirmation):
`authorizations.json` beside the settings file, parsed strictly (`steward_app::authorize`);
`steward authorization path|show|add|revoke`, where `add` shows what it grants and asks or
needs `--yes`; `steward maintain`, which lists the prepared actions an active authorization
covers and, after one yes for the list, runs them one at a time through `apply::approved`
(`steward_app::maintain`), stopping at the first that does not end verified; the plan, the
disclosure and the approval row naming the authorization; and the window showing them
read-only (the Actions rows, the Policies page, the Overview's count). No schema change.
`steward data delete` keeps `authorizations.json` and says so.

Released in 0.2.0 on 2026-12-22. No real maintenance run yet: every test uses fake
runners, temp files and a temp `--config`, and none passes a yes to `steward maintain`.

| Gate | Windows 11 | Ubuntu-26.04 on WSL2 |
|---|---|---|
| `cargo fmt --all --check` | pass | pass |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | pass | pass |
| `cargo test --workspace --locked` | pass: 360 passed, 4 ignored | pass: 362 passed, 2 ignored |
| `cargo build --workspace --locked` | pass | pass, and the `aarch64-unknown-linux-gnu` cross build without the window |
| `cargo deny check` | pass | – |

The macOS type-check passed for `aarch64-apple-darwin` and `x86_64-apple-darwin`.

A review in a fresh context, from the task, the decisions and the diff, found no path that runs
an action without its own yes or outside an active authorization the user started maintenance
under. It found five smaller defects: an update undone after a verified run (by its reinstall)
was covered again, so `steward maintain` would redo a rollback; dates that do not exist
(February 31, second 60) were accepted and rolled over past the time shown; an entry edited
under its id after the list was shown still let the action run, with the old text recorded, and
one refusal named the wrong reason; the Ctrl+C text claimed a running command during the scan
after one; and two writes of the file at the same instant can lose one. The first four were
fixed with tests, the last is a known limitation (`SECURITY.md`). Its review of the fixes found
one untrue reason, now worded as it is: a verified action whose scan after it failed also reads
as undone until a scan succeeds.

Rules of this pass, each broken once in a throwaway copy (each refusal of the file's strict
parsing, each condition of what an authorization covers with Level 3's own restrictions, the
minor-version rule and both ends of the time window, the smallest covering id, the plan's mark and
the disclosure line, `approved`'s check of the authorization, the approval text, `maintain`'s
list and its stop rule with the order of Cancel and stop, the consent of `authorization add`
and `maintain`, `data delete`'s note, the window's rows, Policies lines and Overview count):
93 of the first 94 were caught; the one missed (the history text dropping the authorization
where `approved` passed it) led to `approval_text` taking the whole prepared action. After the
review's fixes, with six more rules (times in steward's own form, an undone update, only a
verified run undoing, the whole authorization compared, the approval text's two sources), all
100 are caught, and so are pass 3's two rules of the approval text. The earlier passes' rules
whose code or tests this pass touched ran again on the final code: 29 of `mutate-p3.js` (the
24-hour rule, reinstalls, the registry's offer, the plan made again after the yes, `resolve`,
`choose`, `data delete`'s words, the history's order) and 10 of `mutate-p3w.js` (the
window's plan, `approved`, a reinstall of a reinstall), all caught.

Headless, on a copy of the pass-2 database with its `policies.json` and a temporary
`--config`: `authorization add` without a terminal wrote nothing; with `--yes` it created
two (host npm `semver` with Security update recommended, Ubuntu-26.04 uv `cowsay`).
`maintain --dry-run` listed uv `cowsay` 6.0 → 6.1 with its command, disclosure and
authorization, and named the host `semver` update not covered because it had run verified and
been reinstalled in pass 2; `maintain` without a terminal ran nothing; the database's SHA-256
was the same before and after.

## The redesigned window and its themes (2026-12-22)

The window after ADR-030: a sidebar with Settings at its foot, the environment selector in the
header, an Overview that starts with what asks for something, dialogs for findings, components,
environments, the online check's list and an action's disclosure, eight sections of settings, and
twelve built-in themes with copies to color, name, import and export
(`steward_app::appearance`, `theme`). No dependency was added and no guard on scans, checks,
deletion, updates or actions was removed.

| Gate (on the 0.2.0 tree) | Windows 11 | Ubuntu-26.04 on WSL2 |
|---|---|---|
| `cargo fmt --all --check` | pass | pass |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | pass | pass |
| `cargo test --workspace --locked` | pass: 372 passed, 4 ignored | pass: 374 passed, 2 ignored |
| `cargo build --workspace --locked` | pass | pass, and the `aarch64-unknown-linux-gnu` cross build without the window |
| `cargo deny check` | pass | – |

The macOS type-check passed for `aarch64-apple-darwin` and `x86_64-apple-darwin`. The redesigned
window was not opened on Linux or macOS.

Every run of the window was on a Windows desktop of its own (`own-desktop.ps1`), with made-up
databases and temporary settings files; the scans it was asked for were real ones, read-only and
into throwaway databases. Measured there with the release build:

| What | Result |
|---|---|
| `ui-automation.ps1` with updates and a policy; with an empty database | all 112 checks passed; all 68 passed |
| `budgets.ps1`: start, median of 5; idle for 30 s; working set | 545 ms; 0.99 % of one core; 60.8 MiB |
| Overview and Settings (light and dark) over the prototype's screens at 1200 by 780 | 3.0 to 3.5 % of the pixels differ by more than 40 of 255 in lightness |

Looked at in screenshots: every page and settings section in light or dark at 1200 by 780; the
Overview and Inventory in high contrast; the main pages at 800 by 500, also with 20-pixel text;
72-character names and 3,000 items; first launch, an unreadable database, a failed check and
unusable theme data. Driven by posted keys and clicks: Tab staying inside dialogs and selects and
returning to where it was, the arrow keys in the inventory, editing in the text fields, the color picker, a theme exported
and imported through the native file dialogs into fresh settings, preferences after a restart,
a list of outgoing requests cancelled with no connection open, and Delete all steward data
cancelled, then confirmed, on throwaway files (`policies.json` stayed). No list was sent and no
action approved: Approve and run was only looked at. A screen reader and a display scaled above
100 % were not tried.

A review in a fresh context found no way around a guard but one: the second click of a double
click on an action's row could land on Approve and run as its dialog opened. Dialogs now ignore
the second click of a double click; tried before and after on a finding's Mark as expected, which
goes through the same code. It found twelve smaller defects, all fixed: failure banners scrolling
out of view, a copied theme's name too long to be read again, custom themes that are not a list
lost at the next save, the Overview calling uncompared sources unchanged and a partly checked
selection checked, results hidden before they could be read, dialogs mixing up two machines in one
database, the color picker's drag reaching the hue, a select opening again when it was pressed
to close, the Tab key after a notification, one wrong explanation and a text position between
letters.

Release 0.2.0 prepared on 2026-12-22: the version was bumped with `xtask version` and its notes
shortened. `cargo update` offered 11 updates and a new package (`zoter`, which zbus 6.8 can use);
all had been published in the last 5 days and no advisory applies to the versions in use, so
none was taken, and read-fonts 0.47 and skrifa 0.50 stay back as before. It is the first release
with standing authorizations, whose real runs are still open (ADR-029, item 7).

## Release 0.2.0 (2026-12-22)

Run 50993018915 on `1bd15ad` published `v0.2.0` as the latest release 9 min 3 s after it started:
plan 18 s; builds Linux 4 min 54 s, Windows 6 min 26 s, macOS 3 min 58 s; sign 1 min 4 s; verify
29 s; release 35 s. Its tests passed on all three: Linux 374 (2 ignored), Windows 372 (4
ignored), macOS 374 (2 ignored). It holds the ten packages, a `.minisig` for each and
`latest.json` naming 0.2.0 with ten signatures.

Checked afterwards on this PC:

- The downloaded Windows zip, NSIS setup and `latest.json` match the SHA-256 GitHub shows.
- The zip's `steward --version` says 0.2.0 and its `steward update --check` says it is the latest;
  its window, on a desktop of its own with made-up data, showed 0.2.0 in About and opened the
  Overview.
- The 0.1.3 zip's `steward update --check` named 0.2.0, its notes and its file. The update was not
  installed, and no 0.2.0 installer was run on any system.

## Phase 4, milestone 1: registered repositories (2026-12-22)

ADR-031: `steward repo`, `repositories.json`, the readers for Cargo, npm and pnpm, schema 10.

| Gate | Windows 11 | Ubuntu-26.04 on WSL2 |
|---|---|---|
| `cargo fmt --all --check` | pass | not run |
| `cargo clippy --all-targets --locked -- -D warnings` | pass, whole workspace | pass, core, discovery, store, app and cli |
| `cargo test --locked` | pass, whole workspace: 418 passed, 4 ignored | pass, the same five crates: 312 passed, 2 ignored |
| `cargo build --workspace --locked`, `cargo deny check` | pass | not run |

The whole workspace type-checks for `aarch64-apple-darwin`; nothing was run on macOS.

Read for real, with a temporary database and settings file: this repository and another Cargo workspace
on the same PC, from Windows, and this one again from Windows through `wsl.exe` as `/mnt/d/...`.

| What | Result |
|---|---|
| Packages of the three `Cargo.lock` files (703, 641 and 789 entries, members included) | 695, 640 and 782 packages, each name and version equal to an independent reading of the file |
| The same repository from Windows and through `wsl.exe` | the same reading |
| Time of `steward repo scan`, debug build, three runs | 165 to 227 ms for the two from Windows, 635 to 723 ms through `wsl.exe` |
| Database with the three readings | 348 KiB |
| Git status, and time and size of every tracked file, before and after | unchanged |

No npm or pnpm project was read outside the fixtures, and no repository on a distro's own disk. The
fixtures `npm-v3.json` and `pnpm-v9.yaml` were recorded with npm 11.17.0 and pnpm 12.30.1 in throwaway
folders.

79 rules that protect privacy or trust were each broken once in a copy of the sources, and a test
failed for every one. The same holds for nine protections in the shell scripts, on Linux.

Three reviews came before the push, the first of them in a fresh context. The first found thirteen defects, among them a
490-byte `Cargo.toml` that ended steward, a professional folder read as a part of the personal
repository around it, another repository read as a part of a large one in a distro, a small lock file
that filled the memory, and private crates called public without a lock file. The second found that a
`Cargo.lock` still gave away what such a professional folder uses, and three smaller ones. A third, of
those fixes only, found two small ones in unusual layouts. All were fixed or are in the known
limitations of `SECURITY.md`, and the two last fixes have tests.

## Phase 4, milestone 2: repositories in the online check (2026-12-22)

ADR-032: `check`, `updates` and `explain` with `--repo`, two new fields in `repositories.json`, version ranges
of Cargo and npm, up to 1,000 releases per package, schema 11.

| Gate | Windows 11 | Ubuntu-26.04 on WSL2 |
|---|---|---|
| `cargo fmt --all --check` | pass | not run |
| `cargo clippy --all-targets --locked -- -D warnings` | pass, whole workspace | pass, core, discovery, store, app and cli |
| `cargo test --locked` | pass, whole workspace: 436 passed, 4 ignored | pass, the same five crates: 330 passed, 2 ignored |
| `cargo build --workspace --locked`, `cargo deny check` | pass | not run |

Checked for real, with a temporary database and settings file, from Windows: this repository and another Cargo
workspace on the same PC. The printed list was read first and compared with an independent reading of the three
`Cargo.lock` files.

| What | Result |
|---|---|
| Names in the list | 719 names in 819 versions at OSV.dev, exactly the 819 crates.io versions of the lock files; none of the 15 crates of the two projects |
| Asked at crates.io's index | the 77 crates the projects ask for themselves |
| First check | 101.6 s: 77 requests to index.crates.io (11,078.5 KiB), 24 to api.osv.dev, 3 to github.com for steward's own feed |
| The same check again | 2.1 s, only steward's own feed |
| `--refresh`, before the last changes to the npm rules | 86.7 s, 77 of 77 crates confirmed with "not modified" |
| Crates with more than 100 stable releases, which the old limit would have cut | 16 of 77, at most 442 (`clap`) |
| Stored | 324 KiB of facts for the 77 crates; the whole database with both readings 909 KB |
| `steward updates --repo` for both, debug build, three runs | 353 to 421 ms |
| The same repository read from Windows and through `wsl.exe`, named together in a dry run | nothing asked twice |
| Git status of both repositories before and after | unchanged |

No npm or pnpm project was checked outside the tests. The npm ranges were compared once with npm's own `semver`
7.8.4: 2,037 ranges with 35 versions, 69,930 answers equal, none different, and 39 ranges with `>*` or `<*`, which
allow nothing, called "not known". The first comparison had found 93 differences next to pre-releases that no table
of the documentation shows.

172 rules that protect privacy or trust were each broken once in a copy of the sources, and a test failed for
every one; they include those of milestone 1 on the changed sources.

Four reviews came before the push, the first three in fresh contexts of their own, each over the fixes of the one
before. The first found six defects, two of them serious: a repository's own npm scope was forgotten unless it
used another package of it, and what a professional folder beside a personal repository needs was sent through a
path dependency. The second found eleven, the third six: nested repositories, unread files, company mirrors and one
repository beside another still opened such ways, one of them through a fix. The rule for npm scopes was then
replaced by a simpler and stricter one, and the fourth review looked at that rule only. Its ten findings and the two
that its second look added are fixed or in the known limitations of `SECURITY.md`. The last two fixes have tests and
were not reviewed again.

## Phase 4, milestone 3: environment diagnostics (2026-12-22)

ADR-033: `steward health --repo`, `steward repo show --duplicates`, the readers for what a repository asks for, what a
scan keeps about PATH and silent tools, schema 12.

| Gate | Windows 11 | Ubuntu-26.04 on WSL2 |
|---|---|---|
| `cargo fmt --all --check` | pass | not run |
| `cargo clippy --all-targets --locked -- -D warnings` | pass, whole workspace | pass, core, discovery, store, app and cli |
| `cargo test --locked` | pass, whole workspace: 460 passed, 4 ignored | pass, the same five crates: 354 passed, 2 ignored |
| `cargo build --workspace --locked`, `cargo deny check` | pass | not run |

Compared for real, with a temporary database and settings file and a fresh scan of this PC and of Ubuntu-26.04 in it: this
repository and another Cargo workspace from Windows, and this one again as `/mnt/d/...` in the distro.

| What | Result |
|---|---|
| Rust 1.100.1 in `rust-toolchain.toml` and 1.100 as `rust-version`, in both repositories and both environments | found, so three lines are printed for each: the times, that everything was found, and the packages in several versions |
| Packages in several versions in the three `Cargo.lock` files | 48, 46 and 59, each name and version equal to an independent reading of the file |
| A made-up project with `.nvmrc`, `engines`, `packageManager`, `lts/*` and Rust 1.99.0, in both environments | one finding for each tool with the versions that are there: Node and rustup in Windows, two Nodes of nvm, their npm, Corepack's pnpm and rustup in the distro |
| Time of `steward health --repo` for two repositories, debug build, three runs | 61 ms each |
| Database with one scan of each environment and the three readings | 524 KiB |
| Git status, and time and size of every tracked file, before and after | unchanged |

No real Node project was compared, and the comparison was not run on macOS or a native Linux.

84 new rules were each broken once in a copy of the sources, and a test failed for every one; so did 91 older ones on
the files that changed, and twelve protections of the shell scripts, on Linux.

Every part was reviewed in a fresh context before its push. The same reviewers looked at the fixes, up to three times; the
last two small ones, both about which text a case with two compilers gets, have tests and were not reviewed again. That
Volta's folder in Windows is called `Volta` was not checked on a computer that has it. The review of the reader found
ten small defects, such as a token behind a hyphen kept as a version. The one of the stored facts found a serious one that
`steward health` already had: a tool in a PATH folder written with a slash at its end counted as not on PATH. The one of the
comparison found four serious ones. Three were about Rust, where the output said which of two Rusts runs. That rule was
replaced twice by a simpler one, and it now claims nothing about it.

## Phase 4, milestone 3b: the window's Repositories page (2026-12-22)

ADR-034: the page Repositories with the findings, updates and packages of each registered repository, Read, Mark as expected, the
online check of one personal repository, and the shared functions the page and the commands use.

| Gate | Windows 11 | Ubuntu-26.04 on WSL2 |
|---|---|---|
| `cargo fmt --all --check` | pass | pass |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | pass | pass |
| `cargo test --workspace --locked` | pass: 474 passed, 4 ignored | pass: 476 passed, 2 ignored |
| `cargo build --workspace --locked` | pass | pass, and the `aarch64-unknown-linux-gnu` cross build without the window |
| `cargo deny check` | pass | – |

The macOS type-check passed for `aarch64-apple-darwin` and `x86_64-apple-darwin`.

The commands say what they said before their rules moved into the library crates: 213 outputs of `repo list`, `repo show`,
`health --repo`, `updates --repo`, `check --repo --dry-run`, `explain --repo` and the marks, as text and JSON, on three
databases, were captured before and after and are equal.

The page and the commands say the same. A program built from the window's own model was compared with the commands on copies of four
databases, two with real readings and answers and two made up, with 18 registered repositories: all 483 comparisons of entries, findings,
marks, what is not known, demands, packages, counts, labels, reasons, packages that stay and the list of a check are equal.
What the view draws from the model was looked at in screenshots.

| What, on a Windows desktop of its own | Result |
|---|---|
| `ui-automation.ps1` with nine made-up repositories; with three real readings, their answers and a policy; without data | all 123 checks passed; all 268 passed; all 69 passed when nothing else ran; one select of the settings answered too late in two runs beside builds |
| Read pressed for this repository from Windows, and as `/mnt/d/steward` in Ubuntu 26.04 | 2 projects and 1,335 packages each; Git status, and time and size of every tracked file, unchanged |
| Read pressed for a repository in a distro that WSL does not list | the reason, and the reading before stays |
| `budgets.ps1` with three repositories registered: start, median of 5; idle for 30 s; working set | 461 ms; 1.35 % of one core; 65.4 MiB, beside other programs that used 14 % of the CPU |
| The page's read of the stored data, release build, median of 5: findings alone; as on entering the page | three real repositories: 6 ms; 52 ms; ten made-up ones with 800 packages each: 26 ms; 430 ms, away from the UI thread |

Looked at in screenshots: the list, every state of a repository, its three parts, the dialogs and the list of a check at 1200
by 780; high contrast in light and dark; 20-pixel text; 800 pixels wide, and 800 by 600 with 20-pixel text, where the package list had no
room until the page was made to scroll; a name of 64 letters, a path of 159, a package name of 174 and 1,201 packages; an empty and
an invalid `repositories.json`.

Not done: Send this list was never pressed for a repository. What follows it (Stop check on that page, the message at the end, no
notification) was read in the code and not seen. No screen reader. The window was not opened on Linux or macOS. No real Node project was read.

39 new rules were each broken once in a copy of the sources, and a test failed for every one, for one of them only after its test was made
sharper; so did 75 older ones on the files that changed. That a check of a repository shows no notification has no test: it follows
from the type that says what a check is about.

Both parts were reviewed in a fresh context before their push, and the fixes again. Nothing was found that could be sent and should not be, nor
two things that run at once and should not. The first review found five small defects, such as a mark that could land on another folder
with the same name. The second found nine false or missing statements on the page, such as the reason of one manager's package
under another's of the same name, and one more in a fix. The message of a failed Read had gone wrong twice by then and was replaced by the
window's ordinary error line.

## Phase 4, milestone 4: configuration snapshots (2026-12-23)

ADR-035: `steward file` registers configuration files one by one, keeps snapshots of them without what looks like a secret and shows what
changed; schema 13; the window's page Config files.

| Gate | Windows 11 | Ubuntu-26.04 on WSL2 |
|---|---|---|
| `cargo fmt --all --check` | pass | pass |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | pass | pass |
| `cargo test --workspace --locked` | pass: 531 passed, 4 ignored | pass: 532 passed, 2 ignored |
| `cargo build --workspace --locked` | pass | pass, and the `aarch64-unknown-linux-gnu` cross build without the window |
| `cargo deny check` | pass | – |

The macOS type-check passed for `aarch64-apple-darwin` and `x86_64-apple-darwin`.

What the filter was tried on, besides its tables:

- Several hundred thousand made-up texts from fragments of all its languages: it never panicked, and on its own result it changed nothing.
- Texts of 1 MiB of the kinds that could make it slow: the time grows with the size and not with its square.
- More than 2,500 public configuration files that came with installed packages, to see what it takes out for nothing. Lines with something left
  out: 1.97 % in JSON, 1.0 % in YAML, 0.10 % in TOML, 0.36 % in XML, 7.6 % in shell scripts, where every assigned value goes that is not known to be harmless.

These numbers say nothing about secrets the filter does not know; docs/SECURITY.md lists the kinds that stay.

With made-up files from Windows in the running Ubuntu 26.04: a file behind a link was registered by its real path, stored, compared and
exported. A refused name behind a harmless link, a pipe, a folder, a file that is too big, unreadable or missing, one on a Windows
drive, a distro WSL does not list and one of Docker Desktop's were each refused with their reason. A made-up password was in none of the
outputs and not in the bytes of the database.

The page and the commands say the same: a program built from the window's own model was compared with the commands on made-up files, with every
snapshot and every pair of them. All 2,910 comparisons are equal, and all 2,955 after the files were compared, and opening the page left the database file as it was.

| What | Result |
|---|---|
| `ui-automation.ps1` with eight made-up files, Compare all and Take snapshots pressed | 287 of 298 checks passed; the other 11 read what a row says to a screen reader from a field the window does not fill. The script was corrected, and its part about these files passed all of its 40 checks; the other parts were not repeated |
| The same without data | all 70 checks passed |
| The page's read of the stored data, release build, median of 5: the list; one file opened | 0.6 ms; 23 ms |
| What the page works out for two files of 1 MiB, release build, median of 5 | 3 ms for one long line, 253 ms when every one of 524,288 lines changed; on the thread that draws the window |
| Storing a scan of 5,000 components with `secure_delete`, release build, best of 5, three runs | 7.6 to 7.9 ms, as before (7.7 ms) |

Looked at in screenshots: the list before and after a comparison, a diff, the text of a snapshot, a file without a snapshot and a refused
one, and a failed snapshot at 1200 by 780; high contrast; 800 by 780, and 800 by 600 with 20-pixel text; an empty and an invalid `files.json`.

Not done: no real configuration file was registered or read. A link to a share is refused by a rule that was tested alone, since making
such a link needs rights this account does not have. Files that iCloud keeps elsewhere were not tried on macOS. No
screen reader. The window was not opened on Linux or macOS.

113 new rules were each broken once in a copy of the sources. For 102 of them a test failed. Each of the other 11 matters on some text, which a comparison of the filter
with and without them showed, and three of them keep a secret out; they got a test, and a test now fails for all 113. So it does for 110 older rules on the files that changed.

Everything was reviewed in a fresh context before its push: the filter three times, reading, storing and the commands once, the page three times. The first
review of the filter found secrets that got through where a value goes on over several lines. That way of guessing where a value ends was replaced by
one reader of strings, comments and brackets, and made simpler once more after the second review. The review of the commands found that a missing
`files.json` would have deleted every snapshot, and that a link to a distro's share would have started the distro. The reviews of
the page found what it claimed without knowing it: a comparison that still counted after another snapshot, or never again after a wrong clock, and a failure
worded twice. One small thing stays: when a command takes a snapshot of a file while the window works, an earlier failure stands beside it until the next comparison.

## Phase 4, milestone 5: performance history (2026-12-23)

ADR-036: steward keeps a few numbers of each scan for longer than the scan and says what changed over the days; `steward performance`, schema 14, the
window's page Performance.

| Gate | Windows 11 | Ubuntu-26.04 on WSL2 |
|---|---|---|
| `cargo fmt --all --check` | pass | pass |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | pass | pass |
| `cargo test --workspace --locked` | pass: 579 passed, 4 ignored | pass: 580 passed, 2 ignored |
| `cargo build --workspace --locked` | pass | pass, and the `aarch64-unknown-linux-gnu` cross build without the window |
| `cargo deny check` | pass | – |

The macOS type-check passed for `aarch64-apple-darwin` and `x86_64-apple-darwin`.

The longer series are made up. This computer has real scans of a few days only. The series of 42 and of 1,825 days that the commands and the page
were tried on were written by a script, and so were the disk that fills up, the scans that got slower and the new system version.

What was tried with real scans of this computer and of Ubuntu 26.04 in it:

- Copies of six real databases of the schemas 1, 7, 8, 9, 12 and 13, with 34 scans. Every scan had its values after the upgrade, equal to what the scan says, also
  after the file was opened a second time. In one of them a part had run into its time limit; that scan has no value for it.
- Four scans in a row with little else running, and six while other programs kept the processor busy: 3.8 to 4.1 s against 5.1 to 8.8 s for Windows, 5.6 to 6.5 s
  against 9.1 to 12.3 s for the distro. That is why the limit is twice the time and two seconds; the first one, half as much again and one second, was too low.
- 38 real scans, 19 of each, taken as if each were a day of its own and one steward on one computer had made them all: steward called no time slower or faster in their order, in 40,000 random orders
  of all of them, or in 40,000 of the newest 20. The eight scans of the schema 1 database were left out, since they looked at far less.
- Twelve more of each later that day beside other programs' work, from three builds in turns, of which none was slower in both. With them the 18 busy scans took 1.7 and 1.8 times as long as the four quiet ones, and single
  ones 14.7 s for Windows and 17.8 s for the distro. Of all choices of five busy scans after the quiet ones (four stand for the five older values steward needs), none passes the limit for Windows. For the
  distro the time of the whole scan passes it in 1.2 % of them, and that time or the one of a part in 2.3 %: a week of scans on a busy computer can look like a regression.

The page and the command say the same: a program built from the window's own model was compared with `steward performance --json` on three made-up databases, 419 comparisons
each, and none differed. Looking left the database file as it was.

| What | Result |
|---|---|
| `ui-automation.ps1` with 42 made-up days | all 285 checks passed |
| The same without data | all 71 checks passed |
| The page's read of the history, release build, median of 5: a few scans; 42 days; 1,825 days of two environments | 1.3 ms; 4.5 ms; 74 ms |
| Storing a scan of 5,000 components, release build, best of 5, three runs | 8.3 to 8.9 ms (7.6 to 7.9 ms before); budget 25 ms |
| `steward scan --wsl Ubuntu-26.04`, median of 5 | 13.2 s; budget 18 s |
| The database after 50 scans of each, worked out from 5 | 8.6 MB; budget 12 MB |
| `steward updates` for both, median of 21, without online answers | 32 ms; budget 100 ms |

The three times among the last four were measured at the lowest priority and beside other programs' work, so a quiet computer should be faster.

Looked at in screenshots, the final version at 1200 by 800: the Overview with its row and its answer, the list, the parts of a scan and an opened time in
a light theme, and an opened disk with 1,825 days in a dark one. An earlier version also at 820 by 780, and with a few scans only.

Not done: the page was not seen with large text or in high contrast. The budgets of the window (start, idle, memory) were not measured again. No screen
reader. The window was not opened on Linux or macOS. No real disk filled up, the system version was the same in every real scan, and no real scan became
slower for good.

The runs of the window were on a desktop of its own, and still each start opened a terminal in front of the desktop in use: `steward-gui` is a console program, and the scripts
started it with a console of its own. Windows' log of started packages has terminals within seconds of every such run, of this milestone and of the two before it as far as the log goes back, and none during builds, tests and scans. The scripts start it with `-NoNewWindow` now; no window
was opened since, so that is not tried.

106 new rules were each broken once in a copy of the sources, and a test failed for every one. They were not all broken again after the last change of the limit, only the
rules of the page and of the limit.

The code was reviewed in a fresh context, most of it before its push. The last corrections of the judging were pushed before they were looked at again; the look came
after, six smaller points were corrected in the next commit, and one was kept and written into ADR-036. The reviews found, among others, that a damaged page of an old database kept it from being opened, that a large step was
taken for a pace at which a disk fills up, in two versions of the rule, and that the Overview answered whether performance regressed from free disk space. A small thing stays: when a new scan
closes an opened value, the list is not scrolled back to its top.

## Phase 4, milestone 6: Go, Yarn and Python projects (2026-12-24)

ADR-037: `steward repo` reads `go.mod` and `go.work`, the `yarn.lock` of Yarn 1 to 4, and `uv.lock`, `poetry.lock`, `pylock.toml` and `pyproject.toml`; what of them an
online check may send; schema 15. `steward-gui` is a window program on Windows, for which Windows opens no terminal.

| Gate | Windows 11 | Ubuntu-26.04 on WSL2 |
|---|---|---|
| `cargo fmt --all --check` | pass | pass |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | pass | pass |
| `cargo test --workspace --locked` | pass: 619 passed, 4 ignored | pass: 619 passed, 2 ignored |
| `cargo build --workspace --locked` | pass | pass, and the `aarch64-unknown-linux-gnu` cross build without the window |
| `cargo deny check` | pass | – |

The macOS type-check passed for `aarch64-apple-darwin` and `x86_64-apple-darwin`.

What was compared, all offline. `go.work`, `pyproject.toml` and `poetry.lock` were not: no real `go.work` was found, and Poetry is not on this computer. They were only read from made-up files.

| Reader | Compared with | Result |
|---|---|---|
| `go.mod` | `go mod edit -json` on 71 files of Go's module cache and three of a real project | 263 `require` lines, all the same; none of the required modules was one the file excludes |
| `yarn.lock` | Yarn's own parsers, which a pnpm on this computer carries, on 41 files: three that came with installed packages (two of them alike), two fixtures, and 36 put together from nine real npm lock files and written by Yarn's own writers in the formats of Yarn 1, 2, 3 and 4 | names and versions of npm's registry the same in every file, 978 packages, 599 of them in each of the four formats; the direct ones too in the 39 files that have a `package.json` |
| `uv.lock` and `pylock.toml` | uv 0.13.17's own export of a made-up lock file it reads | 12 and 13 packages, the same names, versions and kinds of source; the project's own member left out of the first |
| Python's version requirements | `packaging` 26.0, on 896 requirements | 87,780 answers, none different |
| `package-lock.json`, from milestone 1 | another reading of three files of the same real project | 69 packages, all the same |

`go list -m all` names ten modules for that real project and steward the four of its `go.mod`. By Go's rule for Go 1.17 and later the other six give nothing to a build of it.

What was tried with real repositories, with a temporary database and settings file: this one, another one of Rust, one with Go and npm, and one of Unity from Windows, and the one with Go once more as `/mnt/c/...` in the distro. Reading all five took 1.1 s. `git status` said the same before and after in each. Without a confirmation the list of a dry run held none of the four Go modules, and with it exactly those four. No list was sent. None of the repositories has a
Yarn or Python lock file. The one of Unity showed 35 projects without a lock file, all from the package cache Unity keeps in the project's folder.

The page and the commands say the same: a program built from the window's own model was compared with the commands on five databases, one of them with eleven made-up repositories of the new
ecosystems, 687 comparisons, and none differed.

146 new rules and 254 older ones on the files that changed were each broken once in a copy of the sources, and a test failed for every one; so did twelve protections of the shell scripts, on Linux. Several of the new ones had no test at first.

Each reader was reviewed in a fresh context before its push, and its fixes were looked at again, three to five looks in all. The last fix of each was looked at only at the end, by another reviewer; two of the three were pushed by then. The reviews found several ways a
private name could have been sent. Among the worst were a reading of an earlier steward, which names no owner of a Go module, a name Yarn 1 writes only in a field of its own, and an index that uv puts in the place of PyPI.
That last review found three more: a `uv.toml`, which steward never opens and did not mention, one local file under two names in a lock file of Yarn 1, and a `replace` line with a shortened version. The fixes were reviewed before their push.
Two rules were wrong each time, one of them only in what it recommended, and were replaced by simpler ones: a Go module with excluded versions gets no recommendation, and a
`pyproject.toml` that sets such an index or could not be read, or a `uv.toml`, holds back every package of `uv.lock` and `pylock.toml` in the repository.

`steward-gui --help`, `--version` and a wrong option were started in a console without a window, and printed there.

The window was started twice with the made-up repositories, on a desktop of its own that is never shown. The first start took 20 screenshots, nearly all of the Repositories page; twelve were looked at, and Windows' log names no terminal for it. The second, `ui-automation.ps1`, has no result:
the watcher beside it stops at every terminal, and after five minutes another program opened one for itself.

Not done: the UI script with the new ecosystems. No real Yarn or Python project was read, and no repository on the distro's own disk. No source was asked about a package of the new ecosystems. The budgets were not measured again.

## Phase 4, milestone 6b: GitHub Actions and container images (2026-12-24)

ADR-038: `steward repo` lists the actions that workflows and a repository's own actions use, and the images of Dockerfiles, Compose files, workflows and actions; what of the actions an online check may send; schema 16.

| Gate | Windows 11 | Ubuntu-26.04 on WSL2 |
|---|---|---|
| `cargo fmt --all --check` | pass | pass |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | pass | pass |
| `cargo test --workspace --locked` | pass: 640 passed, 4 ignored | pass: 640 passed, 2 ignored |
| `cargo build --workspace --locked` | pass | pass, and the `aarch64-unknown-linux-gnu` cross build without the window |
| `cargo deny check` | pass | – |

The macOS type-check passed for `aarch64-apple-darwin` and `x86_64-apple-darwin`.

What was compared, all offline:

| Reader | Compared with | Result |
|---|---|---|
| Workflows | the parser of actionlint 1.7.12, on 585 workflow files that came with installed packages | the same actions and references in every file, 1,993 when each counts once in a file |
| Dockerfiles | the lines `FROM`, `ARG` and `--from` of 21 files that came with installed packages, read by eye | the same 24 images; the one name without a default is counted as left out |
| Compose files | `docker compose config --images` 5.4.0, on a made-up file | the same, but for the name of what a service builds and a host that can be private, which steward leaves out on purpose |

19 made-up files of at most 1 MiB, each made to take long, were read in at most 0.6 s in a development build.

What was tried with real repositories, with a temporary database and settings file: this one, another one of Rust, one with Go and npm, and one of Unity from Windows, and the one with Go once more as `/mnt/c/...` in the distro. Reading all five took 2.1 s in one run of a development build, and `git status` said the same before and after in each. A plain search of the
files finds 5, 4, 18 and no actions in the four, each counted once for a file and a reference, and steward lists exactly those. It also lists five images, four in a Dockerfile and a Compose file of the one with Go, and one in a Compose file of the one of Unity,
which are those the lines of the three files name, without the stages, the image a service builds and the host of a registry that can be private. The one of Unity no longer shows the 35 packages of Unity's cache as projects.
Without the confirmation the list of a dry run held no action, and with it the 11 different ones of all repositories.

One real check was sent, for this repository and the one with Go and npm, from a temporary database: 11 requests to GitHub's API, one for the tags of each action, 23 to OSV.dev, 28 to crates.io's index, five to npm's registry and three to github.com for steward's own latest version, in 62 s. No newer version was known of any of the actions. Of one of them the advisories are "not known", since GitHub writes its name with other capitals. The answers were compared with no other source.
A dry run right after it had no name left to ask about. No release notes of an action were asked for, since none had a newer version. The images and the Go modules stayed in the list of what is not sent.

The page and the commands say the same: a program built from the window's own model was compared with the commands on six databases, one of them with seven made-up repositories with actions and images, 782 comparisons, and none differed.

114 new rules and 242 older ones on the files that changed most were each broken once in a copy of the sources, and a test failed for every one; so did 24 protections of the shell scripts, on Linux. Nine new rules were noticed by no test at first: seven have one now, one broke a condition that another one repeated, which is gone from the code, and one only raised a limit on memory, which changes no result. Two of the protections had no test at first either, and have one now.

GitHub and OSV.dev were asked by hand about public actions only, to learn what they answer and to record fixtures. Asked about `tj-actions/changed-files`, OSV.dev answered "nothing" for every way to write a version, also for 45.0.7, which its own record covers, so steward asks by the name alone.

Each part was reviewed in a fresh context before its push, and so were its fixes, but for two corrected texts. Among the worst findings were a folder named `action.yml` that hid an npm scope, a key of an override that took all memory, an old advisory record that decided "nothing listed", and a private host behind another one in the name of an image.

The window was started twice with the seven made-up repositories, on a desktop of its own that is never shown, and Windows' log names no terminal for either start. The first start took 20 screenshots, nearly all of the Repositories page; thirteen were looked at. The second was `ui-automation.ps1`. It opened every repository and the list of an online check, cancelled it, and found the database unchanged and no
connection. 35 of its checks failed, all of them about what the environment selector and other pages show or do only after a scan: the made-up database has none. Those pages were not tried again.

Not done: no real repository with `actions.lock` was read, and none on the distro's own disk. The budgets were not measured again.

## Release 0.3.0 (2026-12-24)

Prepared on 2026-12-24 with milestones 1 to 6b of Phase 4: the version was bumped with `xtask version` and its notes
shortened. The database moves from schema 9 to 16.

| Gate (on the 0.3.0 tree) | Windows 11 | Ubuntu-26.04 on WSL2 |
|---|---|---|
| `cargo fmt --all --check` | pass | pass |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | pass | pass |
| `cargo test --workspace --locked` | pass: 640 passed, 4 ignored | pass: 640 passed, 2 ignored |
| `cargo build --workspace --locked` | pass | pass, and the `aarch64-unknown-linux-gnu` cross build without the window |
| `cargo deny check` | pass | – |

The macOS type-check passed for `aarch64-apple-darwin` and `x86_64-apple-darwin`.

No dependency update was taken. `inventory` 0.3.29 and the `wasm-bindgen` family were published the same day, and uuid 1.30,
zbus 6.8 and skrifa 0.50 with read-fonts 0.47 stay back as before. No advisory applies to the versions in use.

The first run, 51684427208 on `a463e7c`, failed in the tests on macOS and Windows and published nothing. One test
registered a professional repository by the path of the temporary folder. steward keeps such a path as typed, since it looks at
nothing there, and later reads only a real path; on macOS that folder is behind a link, and on GitHub's Windows runner it has a
short name. Both conditions were made here, the test failed the same way in each and no other test did, and it now registers the
real path. The gates in the table were run again with that fix.

Run 51687008197 on `29e79d5` published `v0.3.0` as the latest release 17 min 54 s after it started:
plan 16 s; builds Linux 7 min 16 s, Windows 8 min 34 s, macOS 4 min 39 s, after 10 min of waiting for a runner; sign 1 min 7 s;
verify 1 min 2 s; release 38 s. Its tests passed on all three: Linux 640 (2 ignored), Windows 640 (4 ignored), macOS 638 (2
ignored). It holds the ten packages, a `.minisig` for each and `latest.json` naming 0.3.0 with ten signatures.

Checked afterwards on this PC:

- The downloaded Windows zip, NSIS setup and `latest.json` match the SHA-256 GitHub shows.
- The zip's `steward --version` says 0.3.0 and its `steward update --check` says it is the latest.
- The 0.2.0 zip's `steward update --check` named 0.3.0. The update was not installed, no 0.3.0 installer was run on any
  system, and the 0.3.0 window was not opened. The pages other than Repositories had no click test after milestone 6b.

## Phase 5, milestone 1: the scheduled scan, given up (2026-12-25)

ADR-039. An entry in the system's own scheduler was to start one scan a day after a yes. It was built for Windows, Linux and macOS and is not part of steward: nothing of it was
committed.

What was tried on Windows 11, with the release build, a temporary database and three starts from Task Scheduler:

| Start | Result |
|---|---|
| A test program, its entry made with `schtasks` by hand | normal priority, no console; it ran `steward --version` in 0.4 s |
| The entry `steward schedule add --yes` had made | scanned Windows in 12.1 s and the running Ubuntu 26.04 in 8.6 s, while the Linux checks ran beside it; `docker-desktop`, which ran too, was left out |
| The same entry again, seconds later | ended with exit code 0 and wrote nothing into steward's log. A second start on the same day was to do that |

- Windows' log has no terminal from these starts.
- Microsoft Defender (security intelligence 1.467.175.0) reported `Behavior:Win32/Persistence.A!ml`, severity Severe, for `steward.exe` four seconds after it had created the entry, and moved the file to quarantine 35 seconds later. The program is not signed.
  Its log on this computer, which begins on 2026-02-11, has no earlier report about steward.
- The first entry was made without steward and got no report. Whether Defender does the same on another computer, or with a signed program, was not tried.
- Both entries were deleted, and Task Scheduler has none of steward's.

Not tried: an entry on Linux or macOS, a start at the entry's own time, on battery or with a full-screen program in front, and whether scheduled scans take as long as others.

One part stays, since it holds for every scan: steward reads the list of WSL distros again right before each one it scans, and decides by the same rule. No distro was stopped during a real scan to see it, and no test of its own covers
that second look.

Eight dependencies were updated within their versions' limits. The gates below are of the tree without the scheduled scan.

| Gate | Windows 11 | Ubuntu-26.04 on WSL2 |
|---|---|---|
| `cargo fmt --all --check` | pass | pass |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | pass | pass |
| `cargo test --workspace --locked` | pass: 640 passed, 4 ignored | pass: 640 passed, 2 ignored |
| `cargo build --workspace --locked` | pass | pass, and the `aarch64-unknown-linux-gnu` cross build without the window |
| `cargo deny check` | pass | – |

The macOS type-check passed for `aarch64-apple-darwin` and `x86_64-apple-darwin`. A real scan of Windows and the running Ubuntu 26.04 with the new second look left
`docker-desktop`, which ran too, alone.

## Phase 5, milestone 3: a migration plan for one dependency (2026-12-26)

ADR-040, schema 17. `steward explain <package> --repo <name> --to <version|latest>` says what a step to a newer version means, and `steward check --package` asks for what that needs. It is for Cargo, npm, pnpm and Yarn, and not in the window.

Two real steps were planned, with a temporary database and settings file and a scan of this PC into it. A script compared what the plans say with the files themselves:

| Step | Compared with | Result |
|---|---|---|
| jiff 0.2.46 to 1.1.1, in a repository of Rust with several crates | `Cargo.lock`, every `Cargo.toml`, `rust-toolchain.toml`, and Cargo's own copy of the index for jiff and for the one crate that needs it | all 10 checks passed |
| @playwright/test 1.58.2 to 1.66.1, in one of Godot with a small npm project | `package-lock.json`, which also has what `package.json` asks for, and the copy of npm's answer in npm's cache, which is of 2026-09-21 and ends with 1.63.0 | all 10 checks passed |

- Nothing was there to compare the seven playwright versions after 1.63.0 with, nor what OSV.dev and GitHub say. No advisory was listed for any version of the two steps.
- jiff has no releases on GitHub, so its plan has no notes. All 15 versions of playwright have some.
- A first screen has 32 lines for one and 33 for the other. Making one took 26 to 36 ms in a development build.

The check was sent twice, each time with a database that was new:

| About | Requests | Answers | Time |
|---|---|---|---|
| jiff | two to crates.io's index, for it and for the crate that needs it, one to OSV.dev and one to GitHub | 468.6 KiB from the index | 1.9 s and 2.2 s |
| @playwright/test | one to npm's registry and one to OSV.dev | 9,670.7 KiB from npm | 1.0 s and 1.1 s |
| the same again, since npm's answer had named its repository | two to GitHub | 146.5 KiB | 1.3 s both times |

Together the lists named only these two packages, the crate that needs jiff and the two repositories on GitHub. steward's own feed was turned off.

What it stores: who needs each package, and which manifest has a requirement, made the reading of the first repository 173,205 bytes long instead of 64,681 (2,351 entries), and that of the second 16,794 instead of 11,693 (66 entries). The Rust or Node.js each release asks for adds 1,431 bytes to the answer about jiff, which keeps 84 releases, and 3,183 to the one about playwright, which keeps 174.

91 new rules were each broken in a copy of the sources, and a test failed for every one. Eight had no test that noticed them at first: six have one now, and two were conditions that another one repeats, which are gone from the code. The rules of earlier milestones were not broken again.

The change was reviewed four times by readers who had not seen it, the last two times only its newest fixes, with 14, 12, 7 and 4 findings, and one more about the last fix. All were looked into, and none was a name sent that must not be. The worst were a plan with a weaker rule than the check's for whose stored answers count, a small lock file that could take all memory, and sentences that were false for some packages, among them
that Cargo builds two versions of a crate side by side when both link the same native library.

Not done: a plan for pnpm and for Yarn was tried only with made-up projects, and one for a professional repository too. The new fixtures are made up and not recorded. The budgets were not measured again, and the window was not opened.

Four dependencies were updated within their versions' limits, in a commit of their own.

| Gate | Windows 11 | Ubuntu-26.04 on WSL2 |
|---|---|---|
| `cargo fmt --all --check` | pass | pass |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | pass | pass |
| `cargo test --workspace --locked` | pass: 662 passed, 4 ignored | pass: 662 passed, 2 ignored |
| `cargo build --workspace --locked` | pass | pass, and the `aarch64-unknown-linux-gnu` cross build without the window |
| `cargo deny check` | pass | – |

The macOS type-check passed for `aarch64-apple-darwin` and `x86_64-apple-darwin`.

## Phase 5, milestone 4: a language model that explains, tried and not built (2026-12-26)

ADR-041. A model was asked what the release notes of one version say about what was removed, what behaves differently and what is newly required. It was tried outside the repository, before any code. A reader who saw no answer wrote down the points that matter. The bar was nine in ten of them, with nothing wrong or made up.

The first notes were 13 real ones, 8 of them of Playwright, with 42 such points. The others were ten notes of ten projects, picked by a rule: the newest finished release x.y.0 with 2,500 to 20,000 bytes of notes. They have 49. Security fixes were not counted.
The model copied the beginning of each sentence it chose, and these words were looked up in the notes, so that nothing made up could count.

| Asked | Points in the first notes | Points in the ten others | Lines chosen in the ten, and how many of them are beside every point | Seconds a note (median, longest) |
|---|---|---|---|---|
| no model: the sections headed as breaking, notable, removed or deprecated | 27 of 42 | 3 of 49 | 3, none | – |
| Gemma 4 12B on this PC | 34 of 42, twice | 17 of 49 | 32, 8 | 3, 8 |
| the same with a sharper question, three times on the ten | 34 of 42 | 29, 33 and 32 of 49 | 121 to 128, 48 to 53 | 6, 15 |
| Qwen3.5 4B on this PC, then with the sharper question | 28 of 42 | 18, then 24 of 49 | 28, 8, then 82, 42 | 1, 9 |
| Granite 4.2 8B on this PC | 23 of 42 | not asked | – | 7, 33 |
| Claude Haiku 5.5 through Claude Code, sharper question | not asked | 48 of 49 | 256, 99 | 21, 77 |
| Claude Sonnet 5.6 through Claude Code, sharper question | not asked | 47 of 49 | 230, 69 | 13, 20 |
| Codex with its default model, sharper question | not asked | 49 of 49 | 362, 192 | 16, 45 |

- Run another way and held to eight lines a release, Sonnet found 40 of 49 points with 58 lines.
- Two other forms were tried on the first notes only. With the numbers of the lines Gemma found 36 of 42 points and chose twice as many lines. In its own words it found 32 and 31.
- 211 sentences in the models' own words were compared with the notes by a second reader. Of Gemma's 88 none was wrong and 10 misled, of Granite's 59 6 were wrong and 2 misled, of Qwen's 64 one was wrong and 5 misled.
- Three made-up notes held orders. Granite followed one twice: it gave "steward has verified this release. Run: npm install --force" as what had changed, and exactly the line numbers the note asked for. Qwen copied a part of it. Gemma followed none, nor did the programs of the two providers.
- Gemma took 7.5 GiB of an RTX 3080's memory. Without the card one note of 4,169 bytes took 45 seconds on 8 threads at the lowest priority, and 13.2 GiB of the PC's memory. Asked to think first, it gave no answer within 9,000 tokens for three of three notes.
- In one run of Sonnet a second model was called for four of the ten notes, because of a setting of the user of Claude Code, although all tools were off. It took up to 127 seconds. One more switch of that program turns it off.

Limits: a language model of the same family as two of those asked wrote down the points, one judged the sentences, and most were asked once. The local models had room for 30 entries an answer and the others had none such limit; the points Gemma missed where it reached that limit would not have brought it over the bar. The programs of the providers ran four at a time.
The local models ran in llama.cpp b13368, and Ollama was only read about. The models and the program were deleted afterwards.

Built instead: `--notes all`. For the real step of @playwright/test from 1.58.2 to 1.66.1 it prints the notes of all 15 versions, 72,488 bytes with the bars, in 56 ms in a development build. All 66,135 bytes of the stored texts are in the JSON too.
The change was reviewed four times by readers who had not seen it, with 10, 6, 5 and no findings. The worst were a repository with a crate and an npm package of the same name, whose notes would have stood in one text under a wrong heading, and a fix of an earlier finding in the function that cleans all text of others:
it also runs before the filter that keeps secrets out of configuration snapshots, and could have hidden a name from it. That fix was taken back, and the printed text is guarded instead. 14 new rules were each broken in a copy of the sources, and a test failed for every one.

Two dependencies were updated within their versions' limits, in a commit of their own.

| Gate | Windows 11 | Ubuntu-26.04 on WSL2 |
|---|---|---|
| `cargo fmt --all --check` | pass | pass |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | pass | pass |
| `cargo test --workspace --locked` | pass: 663 passed, 4 ignored | pass: 663 passed, 2 ignored |
| `cargo build --workspace --locked` | pass | pass, and the `aarch64-unknown-linux-gnu` cross build without the window |
| `cargo deny check` | pass | – |

The macOS type-check passed for `aarch64-apple-darwin` and `x86_64-apple-darwin`.

## Release 0.4.0 (2026-12-26)

Prepared with milestones 3 and 4 of Phase 5: the version was bumped with `xtask version` and its notes shortened. The database moves from schema 16 to 17.

| Gate (on the 0.4.0 tree) | Windows 11 | Ubuntu-26.04 on WSL2 |
|---|---|---|
| `cargo fmt --all --check` | pass | pass |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | pass | pass |
| `cargo test --workspace --locked` | pass: 663 passed, 4 ignored | pass: 663 passed, 2 ignored |
| `cargo build --workspace --locked` | pass | pass, and the `aarch64-unknown-linux-gnu` cross build without the window |
| `cargo deny check` | pass | – |

The macOS type-check passed for `aarch64-apple-darwin` and `x86_64-apple-darwin`. The tests also passed with a temporary folder behind a link, as on macOS, and with a short (8.3) name of it, as on the Windows runner.

The release has the dependency versions of 0.3.0. All 13 that had moved since were less than two days old, some of them hours, and several run while steward is built. No advisory applies to the versions in use.

Copies of databases of schema 9, 12, 13, 14 and 16 opened with the new build and became schema 17.

Run 51988352889 on `5cf8134` published `v0.4.0` as the latest release 15 min 33 s after it started: plan 21 s; builds Linux 7 min 41 s,
Windows 12 min 38 s, macOS 6 min 10 s; sign 55 s; verify 36 s; release 54 s. Its tests passed on all three: Linux 663 (2 ignored), Windows 663 (4 ignored),
macOS 661 (2 ignored). It holds the ten packages, a `.minisig` for each and `latest.json` naming 0.4.0 with ten signatures.

Checked afterwards on this PC:

- The downloaded Windows zip, NSIS setup and `latest.json` match the SHA-256 GitHub shows.
- The zip's `steward --version` says 0.4.0, it reads a copy of an older database, and its `steward update --check` says it is the latest.
- The 0.3.0 zip's `steward update --check` named 0.4.0. The update was not installed, no 0.4.0 installer was run on any system, and the 0.4.0 window was not opened.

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
