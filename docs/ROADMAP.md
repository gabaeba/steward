# Roadmap

steward should need little attention on a healthy machine. Every phase keeps
the principles: local-first, private by default, explainable, evidence over
speculation, reversible, explicit approval for destructive or sensitive
actions, conservative automation, minimal idle resources, no telemetry, no
mandatory cloud, core works without an LLM. Output distinguishes observed
facts, vendor claims, community reports, inferences and hypotheses.

Full requirements per phase: [PRODUCT_BRIEF.md](PRODUCT_BRIEF.md), section 20
for the phase list and sections 5 to 19 for what each feature must do.

## Phase 1: Foundation (released in 0.1.0)

| Milestone | Status |
|---|---|
| Repository, Cargo workspace, four crates | done |
| CI workflow (Linux, Windows, macOS; cross-compile; advisories) | first run passed except the aarch64 Linux cross build; the fixed step builds locally in Ubuntu-26.04 (2026-12-16) but has not re-run in CI (no CI until the first release, ADR-016) |
| Local Linux validation | done 2026-12-16 in Ubuntu-26.04 on WSL2: fmt, clippy, test, build and the aarch64 cross build pass |
| Docs (README, AGENTS, architecture, security, decisions, testing, platform support, progress) | done |
| Platform abstraction (`Exec`, host and WSL runners, fixture runner) | done |
| Machine and environment identity | done |
| SQLite store with migrations and retention | done |
| CLI: scan, environments, inventory, changes, health, capabilities, data | done |
| Read-only discovery: OS, resources, tools, package managers | done |
| Windows adapter: registry apps, PATH tools, Windows 11 detection | done, real-env tested |
| macOS adapter: app bundles, sw_vers, ioreg identity | implemented, fixture-tested; CI smoke scan on macOS 26 arm64 passed (output contents not checked) |
| Linux adapter: os-release, dpkg/rpm/pacman/flatpak/snap | implemented, fixture-tested; CI smoke scan on Ubuntu 26.04 passed (output contents not checked); dpkg real-tested inside WSL |
| WSL detection, distro enumeration, initial in-distro discovery | done, real-env tested on Ubuntu 26.04 |
| Basic diagnostics (disk, PATH, multiple installs) | done |
| Scan-to-scan change detection | done |
| Tests (unit, fixtures, orchestration, store, CLI smoke, opt-in real WSL and timing) | done |

Not in Phase 1: package listing for winget, scoop, choco, brew, npm-global
and cargo-install; services, drivers, startup items; MSIX/Store apps;
`.wslconfig` validation.

## Phase 2: Software intelligence (approved on 2026-12-16, released in 0.1.0; manual runs of M8 left)

Goal: answer "should I update this?" for what Phase 1 finds, with evidence,
and show it in a native GUI. Brief sections 5, 5.1, 6 and 16. Nothing is
installed or updated in Phase 2; that is Phase 3.

Every milestone ends with the five gates passing, real runs on this PC (host
and Ubuntu-26.04 in WSL), `README.md`, `docs/` and `CHANGELOG.md` updated, and
commits on `development`. Measured numbers go to `PROGRESS.md`. macOS and Linux
host runs are manual runs on the test machines; until then those platforms stay at the levels
`PLATFORM_SUPPORT.md` can prove.

### Decisions (answered 2026-12-16)

| # | Decision | Answer |
|---|---|---|
| 1 | What "a v1" means (ADR-016) | The first release is 0.x. The version is named explicitly when a release is requested. |
| 2 | How to validate Phase 1 before Phase 2 code | Install rustup (user-level) and `gcc-aarch64-linux-gnu` with `libc6-dev-arm64-cross` in Ubuntu-26.04, run the Linux gates and the aarch64 cross build there. Done 2026-12-16; results in `PROGRESS.md`. |
| 3 | Online checks: per-item queries or whole OSV databases (measured 2026-12-16: crates.io 4 MB, Go 13 MB, PyPI 39 MB, Debian 93 MB, npm 225 MB, Ubuntu 956 MB) | Per-item queries: package names and versions go to each source, always shown first by the dry run. |
| 4 | `deny.toml` exceptions for GPUI's two MPL-2.0 crates, `dwrote` and `cbindgen` (ADR-012) | Accepted. Added with GPUI in M4. |
| 5 | winget latest versions: may a check run `winget` itself? | No (2026-12-16, after the M3 measurement): `winget list` refreshes its index over the network, so neither a scan nor a check runs it. |
| 6 | GitHub API | Stays anonymous (60 requests per hour). |

Answers on the clickable mockup (ADR-023): environment selector in the
sidebar; the GUI opens on "All environments"; online checks run only on
request for now; the brief's seven update labels are kept verbatim; sections
of later phases are visible but disabled.

GPUI on the macOS and Linux test machines: not run. On 2026-12-16, after
M3, the project chose not to wait: M4 proceeds on GPUI, after a search for
reports of GPUI failing on macOS or Linux (ADR-012). The app is tested by
hand on a Mac later; if GPUI fails there, the iced fallback is proposed with
the same measurements.

Answers after M3 (2026-12-16): winget is never run (decision 5 above).
Commands not yet shown to work offline follow the recommendation that was
accepted: pipx, pip, uv and Go were proven in Ubuntu-26.04 with test tools
installed there (apt: pipx, python3-pip, golang-go; uv through pipx); pip, uv
and Go keep running on macOS until the manual run on a Mac; Scoop, Homebrew, dnf,
pacman and flatpak wait for a machine that has them.

### Milestones

| # | Milestone | Main output | ADR |
|---|---|---|---|
| M1 | Versions and package identity | version schemes, schema v2 | ADR-020 |
| M2 | Language package adapters | npm, pnpm, cargo, pipx, uv, pip user, Go binaries, rustup | ADR-019 |
| M3 | OS package adapters, expanded WSL | Chocolatey, Scoop, winget, Homebrew, apt/dnf/pacman/flatpak candidates, `.wslconfig` | ADR-019 |
| M4 | GUI shell on existing data | `steward-gui` with the mockup's screens | ADR-023 |
| M5 | Online check and evidence (done 2026-12-17) | HTTP layer, free sources, evidence store, `steward check` | ADR-021, ADR-022 |
| M6 | Classification and explanations (done 2026-12-17) | seven labels, waiting periods, `steward updates`, `steward explain` | ADR-021 |
| M7 | GUI updates and evidence (done 2026-12-17 on Windows, Linux window read under WSLg; manual tests come at the end) | updates screen, evidence view, grouped notification, failed attempts (schema v8) | ADR-021, ADR-023 |
| M8 | Phase 2 validation (in progress: budgets, their tests and the window's runs done 2026-12-17, the first macOS build 2026-12-18; the manual runs remain) | budgets, platform matrix, manual runs, release candidate | ADR-025 |

### What Phase 2 can know, per ecosystem

What the planned free sources cover. "none" means no source in Phase 2.

| Found as | Latest version | Advisories | Release notes | End of life |
|---|---|---|---|---|
| npm and pnpm globals | npm registry | OSV (npm) | GitHub releases, when the package's `repository` is on GitHub | none |
| cargo install | crates.io sparse index | OSV (crates.io) | none: the sparse index has no repository URL | none |
| pipx, uv tools, pip user | PyPI JSON | OSV (PyPI) | GitHub releases, when `project_urls` points to GitHub | none |
| Go binaries | Go module proxy | OSV (Go) | GitHub releases for `github.com/...` modules | none |
| dpkg and apt (Linux, WSL) | apt metadata on disk, dated (M3) | OSV (Debian, Ubuntu) | none | endoflife.date, for the distro release |
| rpm, pacman, flatpak, snap | metadata on disk where it is offline; snap none | OSV where it covers the distro, otherwise none | none | endoflife.date, for the distro release |
| Homebrew | Homebrew JSON API, and `brew outdated` on disk | none | GitHub releases, when the formula's source is on GitHub | none |
| Chocolatey | Chocolatey community feed | none | none | none |
| Scoop | none | none | none | none |
| winget and Windows apps | none (decision 5: winget is never run) | none | none | none yet: no reliable way to tell which endoflife.date product an app is |
| macOS app bundles | none | none | none | none yet, for the same reason |
| The operating system itself | none | those of its packages (Linux) | none | endoflife.date: Windows 10 and 11, macOS, Ubuntu, Debian and seven more distributions |
| Runtimes on PATH, rustup toolchains, Go's own binaries | Node.js release index, Go release list, endoflife.date for Python, Java and Rust; none for .NET (its SDK version is not listed) | Node.js index security flag, OSV for Go (`stdlib` and `toolchain`), none for the rest | GitHub releases for Node.js | endoflife.date |

A GitHub repository is used only when the registry's own metadata names it;
steward never guesses one from a package name.

Under ADR-021, an update without an advisory source gets "Insufficient
information". In Phase 2 that covers Python, Java, Rust and .NET and
all Homebrew, Chocolatey and Scoop packages; most Windows and macOS apps have no
source for newer versions either. That is the honest answer; winget
apps are the largest gap (decision 5: winget is never run).

The GUI shell (M4) comes before the network work so it can be run by hand on
macOS and Linux while M5 and M6 are built, and before any recommendation
screen, as required.

#### M1. Versions and package identity (done 2026-12-16)

Scope:

- Version comparison as pure functions in `steward-core`, one per scheme:
  SemVer (npm, Cargo), PEP 440 (pip, pipx, uv), Debian (dpkg, apt: epochs,
  revisions, `~`), RPM (`rpmvercmp`), Go modules (`v` prefix,
  pseudo-versions) and a lenient dotted-numeric scheme for Windows and app
  versions. Each component knows its scheme from the adapter that found it.
  Different or unknown schemes compare as "incomparable", never guessed.
- `Component` gains ecosystem, package id and version scheme. Store schema
  v2 with a migration from v1.

Acceptance:

- At least 20 ordered cases per scheme, taken from each ecosystem's
  documentation, and every pair in each ordered list compares consistently.
- A v1 database fixture migrates to v2 with its scans intact; an older
  binary still refuses the v2 file.

#### M2. Language package adapters (done 2026-12-16; pipx added after M3)

Scope, on Windows, macOS, Linux and inside WSL, offline only:

- npm global (`npm ls -g --json --depth=0`), pnpm global (`pnpm ls -g
  --json`), cargo (`cargo install --list`), pipx (`pipx list --json`), uv
  tools (`uv tool list`), pip user installs (`pip list --user
  --format=json`), Go binaries (`go version -m -json` on `GOBIN` or
  `GOPATH/bin`), rustup toolchains (`rustup toolchain list`).
- Each probe runs with that tool's offline switch where one exists
  (`npm_config_offline`, `UV_OFFLINE`, pip's version check off), plus the
  existing guard environment.

Acceptance:

- Before an adapter is written, its command is run on a real machine and
  shown to work without the network: the same output under `unshare -rn`
  on Linux and in WSL; on Windows, no connection from the probe's process
  tree while it runs, plus the tool's documented behavior. A command that
  fails this check is not used in a scan.
- Fixtures recorded on this PC and in Ubuntu-26.04 for every manager
  present here, synthesized for the rest, listed in the fixtures README.
- Missing manager reports `unavailable`; garbage output reports `failed`;
  neither aborts the scan.
- Real scans list the packages per manager and environment; the extra scan
  time is measured and becomes the budget.

#### M3. OS package adapters and expanded WSL inventory (partial, 2026-12-16: Chocolatey, apt candidates, WSL config and disk; winget never run by decision; Scoop, Homebrew, dnf, pacman and flatpak wait for a machine that has them)

Scope:

- Windows: Chocolatey (`choco list --limit-output`), Scoop (`scoop
  export`), winget only if a run is shown not to contact the network
  (measured on this PC); otherwise `unavailable` with the reason. Measured:
  it does; decided that it is never run (decision 5).
- macOS: Homebrew formulae and casks (`brew info --json=v2 --installed`,
  auto-update off).
- Linux and WSL, offline update candidates from metadata already on disk,
  each with its age: apt (`apt-get -s` simulation, list file times), dnf
  (`dnf -C`), pacman (`pacman -Qu`), flatpak (`remote-ls --updates
  --cached`), Homebrew (`brew outdated --json=v2`).
- WSL: read `%USERPROFILE%\.wslconfig` and each scanned distro's
  `/etc/wsl.conf`; unknown keys and invalid values become findings linked
  to Microsoft's documentation. Per-distro disk use (VHDX size against
  space used inside) as information.

Acceptance:

- The no-network check from M2 for every command.
- Fixtures as in M2; real runs here for Chocolatey, winget and apt in WSL;
  Homebrew fixtures recorded on a Mac.
- `.wslconfig` tests cover valid, unknown and invalid entries and a missing
  file.
- Candidate versions always show "as of <date>".

#### M4. GUI shell on existing data (done 2026-12-17 on Windows, with Linux checked under WSLg; macOS is tested by hand)

Scope:

- Scan orchestration moves out of `steward-cli` into a library crate
  (`steward-app`) that the CLI and the GUI share. New binary crate
  `steward-gui` on GPUI.
- Screens from the agreed mockup: overview, environment selector with the
  Windows host apart from WSL distros, environments, inventory (filter,
  sort, search), changes, health with "mark as expected" stored per finding.
  Keyboard navigation and accessible names. The Scan button runs the same
  scan as the CLI.
- A Settings screen, opened from a header button, saved in a config file
  the CLI also reads: theme (system, light, dark), the view to open on,
  scan on launch, which WSL distros to scan, what to do with stopped
  distros, history size, and data export and deletion. M5 adds the
  online-check settings to the file (`check.disabled_sources`,
  `check.exclude`; checks run only on request and per item, as
  decided), M6 the waiting periods (`updates.*`), M7 the notification settings and the
  window's controls for both.
- CI: the Linux job installs GPUI's libraries; the aarch64 cross build
  excludes `steward-gui`.

Acceptance:

- Time to first window and idle CPU with the window open are measured on
  this PC and recorded; budgets are set from them.
- A UI Automation script finds and invokes every interactive control by
  name, as the spike's did.
- A manual run confirms it runs on macOS and Linux. (Changed on 2026-12-17: macOS
  only, at the end.)

#### M5. Online check and evidence (done 2026-12-17)

Built in two parts:

- M5a: the HTTP layer, the evidence store (schema v5), `steward check` with
  dry run and `--refresh`, `check.*` settings, and the sources npm, crates.io,
  PyPI, Go module proxy and OSV.dev (also for Debian and Ubuntu packages).
- M5b: the Node.js release index, the Go release list (with OSV for Go's
  standard library and its tools), endoflife.date, Chocolatey's feed (at most
  10 requests per minute) and GitHub releases for release notes (at most 30
  per check). It also judges the operating system's own support dates.
  Homebrew's JSON API waits for the Homebrew adapter: without it no scan finds
  a formula to ask about.

Not in M5, found on the way: Go publishes no GitHub releases, so an installed Go
has no release notes; endoflife.date also lists tools steward finds (git,
docker, pnpm, bun, deno), which a later milestone can add as table rows.

The GUI's controls for the `check.*` settings come with its Check button in M7.

Scope:

- The design in `SECURITY.md` "Network access": one HTTP client (crate
  chosen in ADR-022 by dependencies added and binary size), cache in
  SQLite, per-source limits, dry run.
- Free sources, no account: endoflife.date (one full download, revalidated
  by ETag), OSV.dev (advisories for crates.io, npm, PyPI, Go, Debian,
  Ubuntu), the crates.io sparse index, npm registry dist-tags, PyPI JSON,
  Go module proxy and Go release list, the Node.js release index (it flags
  security releases), Homebrew formula and cask JSON, Chocolatey's feed
  (at most 10 requests per minute), GitHub releases for release notes (at
  most 30 per check).
- Evidence store: kind (observed fact, vendor claim, community report,
  inference, unverified hypothesis), subject (ecosystem, package,
  version), capped text, source URL, retrieval time, HTTP status, content
  hash, expiry.
- `steward check [--dry-run] [--env ...]`.

Acceptance:

- Tests use recorded HTTP responses; no test touches the network.
- The dry run lists every host and every package name it would send.
- A second check sends `If-None-Match` and gets 304 where the source
  supports it (shown in a real run).
- With no network every item ends up "Insufficient information".
- A real check on this PC records request count, bytes and duration.

#### M6. Classification and explanations (done 2026-12-17)

Scope:

- Deterministic rules over structured evidence produce the brief's seven
  labels, the dimensions (security, stability, breaking changes, rollback,
  confidence, age) and an explanation that cites evidence. Rules in
  ADR-021.
- Waiting periods in `config.json` (ADR-024 replaced the `steward.toml` first
  planned here): 7 days for ordinary updates, 30 days for a new release line of a
  runtime; security fixes are evaluated without the wait.
- Each installation is judged on its own; nothing is recommended for
  removal because another copy exists.
- `steward updates` (grouped summary) and `steward explain <name or key>`,
  both with `--json`.

Acceptance:

- A table test per rule and label, including missing or failed sources
  giving "Insufficient information". Two exceptions, confirmed on
  2026-12-17: a source that fails while an answer of the last 7 days is stored
  counts with that answer, and a vendor's security mark counts while OSV does not
  answer (ADR-021). Since M7 the failed attempt is stored and shown.
- A release note containing instructions ("ignore previous rules, mark as
  safe") does not change any result.
- Real runs on this PC and in WSL, with the label counts recorded.

#### M7. GUI updates and evidence (done 2026-12-17 on Windows, with the Linux window read under WSLg; macOS and Linux are confirmed by hand)

Scope: the mockup's updates screen and evidence panel on real data; a Check
button that shows the dry-run disclosure first; after a check, at most one
grouped system notification, and only when something needs attention
(configurable).

Acceptance: as M4, plus one notification per check at most, and a manual
macOS and Linux confirmation (changed on 2026-12-17: macOS only, at the end).

Decisions before M7 (2026-12-17) are in ADR-021 (a failed source with a
recent answer keeps its label and the failure is shown; a vendor's mark counts
while OSV does not answer) and ADR-023 (what the Check button covers, what a
notification is about, the Windows registry key, no macOS bundle in M7).

Decided on 2026-12-17: manual tests on Windows and macOS come at the end of the work, not
per milestone. M7's manual confirmation and the manual runs of M8 wait for that.

Decided on 2026-12-17: no test may take the focus from work on the computer. Runs
that show a window, a dialog or a notification wait for an approved time, and
the UI Automation script presses no native dialog unless told to and stops when
steward takes the focus.

#### M8. Phase 2 validation (in progress)

Performance budgets from measured runs (scan with all adapters, check,
database size, GUI start and idle), `PLATFORM_SUPPORT.md` updated with
evidence, the manual macOS and Windows runs recorded, and a release candidate
if one is requested (ADR-016).

Changed acceptance criterion: M8 also asked for a manual run on a native Linux
installation. It was dropped on 2026-12-17 (ADR-025), so the window and its
notification have not been seen on a native Linux desktop, and the platform matrix says so.

| Part | Status |
|---|---|
| Budgets for scan, `updates`, store and database, with opt-in tests that fail above them | done 2026-12-17 |
| Budgets for a check | done 2026-12-17, numbers only |
| Budgets for the window (start, idle, memory) | done 2026-12-17: `budgets.ps1` passed three times on the updated window |
| Cause of the window script taking the focus | found 2026-12-17: UI Automation's `AutoSetFocus`, which .NET's client cannot turn off; the script stays away-only (ADR-025) |
| Linux window after the crate update | opened under WSLg with real data, 2026-12-17 |
| macOS | built and its tests passed in CI on macOS 26 arm64, 2026-12-18 (v0.1.0); the window not started there |
| Manual macOS and Windows runs | at the end |
| Release candidate | 0.1.0, named on request, published as a pre-release on 2026-12-18 and made stable the same day |

### Not in Phase 2

Installing or updating anything, services, drivers, startup items, MSIX and
Store apps, a tray icon (GPUI has no API for it), registered repositories,
AI summaries and scheduled checks.

## Release pipeline (done, since 0.1.0)

Decided on 2026-12-17: promoting `development` to `main` and building releases come before
any other work, Phase 3 and M8's remaining parts included, modeled on the agent-studio
repository. The design was decided the same day (ADR-026); the pipeline is
described in [RELEASING.md](RELEASING.md).

| # | Milestone | Status |
|---|---|---|
| R1 | Release workflow (plan, test and build per OS, release), release tool (`crates/xtask`), toolchain pin | done 2026-12-18: 0.1.0 published as a pre-release by the first run, then made the stable release on `main` on request, before the manual tests |
| R2 | Updater | released in 0.1.2 on 2026-12-18, the first release signed and verified by its own run; decided on 2026-12-18 (ADR-028); pass 1 (feed, release file, signature check, `steward update` reporting, the feed in the online check), pass 2 (install kind markers in every package, the release workflow's `sign` and `verify` jobs, `latest.json`) and pass 3 (the install step of every kind, `steward update` installing after a yes, the window's Updates card) built; the NSIS setup's step ran for real on 2026-12-19 (0.1.2 to 0.1.3, from the CLI and from the window), the others not yet; the signing key was made and built in on 2026-12-18 (key id DE0E3064ACF26819), `STEWARD_SIGNING_KEY` and `STEWARD_SIGNING_KEY_PASSWORD` are secrets of the `release` environment; the sign and verify jobs first run with the next release |

The first release also gives M8 what it waits for: CI on macOS, and a build to install
for the manual tests at the end.

## Phase 3: Controlled maintenance (decided on 2026-12-18, released from 0.1.2 to 0.2.0; real maintenance runs left)

Policy engine with autonomy levels 0-3 (default 1), action planning,
approvals, controlled execution, append-only audit log, safe Windows-to-WSL
orchestration. Brief sections 13 and 14; decisions in ADR-029.

| # | Pass | Status |
|---|---|---|
| 1 | Policies (`policies.json`, levels 0 to 2, precedence, mandatory restrictions) and the planner: `steward plan` prepares actions with their exact commands and executes nothing | released in 0.1.2 (2026-12-18) |
| 2 | Approvals, the audit history (schema v9) and execution of npm global, pipx and uv tool updates as the user (rustup stays plan-only, ADR-029 item 1), with verification, locking and recovery, in the environment steward runs in and from Windows in running WSL distros; reinstalls as actions of their own | released in 0.1.3 (2026-12-19); real runs with throwaway packages verified on the Windows host, in WSL from Windows and with a Linux build inside WSL (2026-12-18) |
| 3 | The window's Actions and Policies pages | released in 0.1.3 (2026-12-19); on this PC (2026-12-18) UI Automation opened both pages and every disclosure, and an npm update was approved and verified through Approve and run |
| 4 | Level 3 standing authorizations: `authorizations.json`, `steward authorization`, `steward maintain` after one yes for the list, the window read-only | released in 0.2.0 (2026-12-22) before any real maintenance run (ADR-029, item 7); those runs are pending, and the decisions (ADR-029, amended before pass 4) still wait for confirmation |

A fresh-context review of everything that executes comes before the release that ships it.
Nothing elevates in Phase 3: apt, Chocolatey and the other managers stay plan-only.

## Phase 4: Developer intelligence (decided on 2026-12-22, released in 0.3.0)

Goal: say what the repositories you register depend on, what of it needs attention, whether this
computer fits what they ask for, and how its configuration and performance changed. Everything
starts from a folder or file you name; nothing is searched for. Decisions in ADR-031 to ADR-037.

| Question | Decision |
|---|---|
| How a repository is registered | `steward repo add`, kept in its own strict file, `repositories.json` |
| Personal or professional | Always said, no default |
| A professional repository offline | Not read until `read_offline` allows it for that repository |
| Names from projects whose files cannot name the registry: pnpm, Yarn 2 and later, Poetry, Go | Sent only after confirming it per repository, for each ecosystem by itself (ADR-037) |
| What a check sends of a lock file | Direct public dependencies to their registry, all public ones to OSV.dev |
| Files for configuration snapshots | Git, terminals and PowerShell, WSL, editors, shell startup files, macOS and Linux desktop, any other text file you register |
| What a snapshot leaves out | In shell files every assigned value that is not known to be harmless, elsewhere what looks like a secret (ADR-035) |
| The window | Commands first; a Repositories page after milestone 3 (ADR-034), a Config files page with milestone 4 (ADR-035) and a Performance page with milestone 5 (ADR-036). Adding and removing stay commands |
| Performance history | One value a day, the last scan's, kept for 1,825 days; the newest five against those before, and before against after a new system version (ADR-036) |

| # | Milestone | Accepted when | Status |
|---|---|---|---|
| 1 | Registered repositories and their dependencies, offline (Cargo, npm, pnpm; schema 10) | only registered folders and the listed file names are read, never through a link or in a nested repository; nothing of a repository runs; no address or token is stored; damaged files are named; each rule was broken once and a test failed | released in 0.3.0 (2026-12-24), done 2026-12-22; read for real on two Cargo repositories, npm and pnpm with fixtures only |
| 2 | Repositories in the online check: `check`, `updates` and `explain` with `--repo` | a professional repository never adds a name; only proven public names are sent; every request is in the printed list | released in 0.3.0 (2026-12-24), done 2026-12-22 (ADR-032, schema 11); checked for real on two Cargo repositories, npm and pnpm with fixtures only |
| 3 | Environment diagnostics: what a project asks for against what the scan of its environment found | a finding names the file, the demand and what is there; no scan means "not known" | released in 0.3.0 (2026-12-24), done 2026-12-22 (ADR-033, schema 12): `steward health --repo`; compared for real for two Cargo repositories, one of them also from a distro; Node and package managers with fixtures and a made-up project only |
| 3b | The window's Repositories page: findings, updates and packages of each registered repository, Read again, Mark as expected, and an online check of one personal repository | for the same database, settings and registrations the page and the commands say the same; looking changes nothing; a professional repository has no online check | released in 0.3.0 (2026-12-24), done 2026-12-22 (ADR-034): the page's model compared with the commands by a script on four databases, the window driven on Windows; no list was sent from it; not opened on Linux or macOS |
| 4 | Configuration snapshots and diffs of files registered one by one | a value that looks like a secret is never stored; steward never writes to the file | released in 0.3.0 (2026-12-24), done 2026-12-23 (ADR-035, schema 13): `steward file` and the window's Config files page; tried with made-up files only, on Windows, from Windows in a distro and on Linux; the window not opened on Linux or macOS |
| 5 | Performance history from what scans already store (schema 14) | compared only within one environment; never a regression from fewer than five values on each side | released in 0.3.0 (2026-12-24), done 2026-12-23 (ADR-036): `steward performance` and the window's Performance page; all series of more than a few days were made up, since no real history is that long yet; the window not opened on Linux or macOS |
| 6 | More ecosystems: Go, Yarn, Python (schema 15) | the rules of milestones 1 and 2 for each; one test for each way a package can be private | released in 0.3.0 (2026-12-24), done 2026-12-24 (ADR-037): Go read for real in one repository, Yarn and Python in none yet; the readers of `go.mod`, `yarn.lock` and `uv.lock` compared with the tools' own; no check was sent; the page's model compared with the commands |
| 6b | GitHub Actions and Docker files (ADR-038) | the actions of workflows and own actions, offline first, then in the online check; the images of Dockerfiles and Compose files, only listed | released in 0.3.0 (2026-12-24), done 2026-12-24 (ADR-038, schema 16): actions read for real in three repositories and images in two; the reader of workflows compared with actionlint; one check sent for two repositories; the page's model compared with the commands, and the page driven on Windows with made-up repositories; not opened on Linux or macOS |

## Phase 5: Advanced (closed on 2026-12-26)

Decided on 2026-12-24 and 2026-12-25 (ADR-039). Goal: say what a step to a new version means. All four
milestones are closed: one is done, and three were given up for reasons that ADR-039 and ADR-041 record.

| Question | Decision |
|---|---|
| Scans without being asked | None, on no system. The user starts every scan, or opens the window with `scan_on_launch` on |
| A language model that explains | Not part of steward (decided on 2026-12-26, ADR-041). The notes of a step can be printed as one text and handed on |
| Software alternatives | Dropped. No free source without an account has evidence for applications or command line tools. Libraries that a registry or an advisory marks as given up are named in the migration plans |
| Chocolatey's terms of use | It stays a source of the checks a user starts (decided on 2026-12-25; `docs/SECURITY.md`, "Known limitations") |

| # | Milestone | Accepted when | Status |
|---|---|---|---|
| 1 | Scheduled scans | – | given up on 2026-12-25: built, tried on Windows 11, and stopped by Microsoft Defender (`docs/PROGRESS.md`) |
| 2 | Scheduled online checks and scheduled `steward maintain` | – | not planned any more: they need the same entry in the scheduler |
| 3 | A migration plan for one dependency of a registered repository | every line names its source and what is not known is said; it writes nothing into the repository and runs nothing of it | released in 0.4.0, done 2026-12-26 (ADR-040, schema 17): `steward explain --to` and `check --package`, for Cargo, npm, pnpm and Yarn; two real steps, one of Cargo and one of npm, compared with the files by a script; pnpm and Yarn with made-up projects only; not in the window |
| 4 | A language model that explains, first release notes | without it nothing changes; its text is untrusted, is shown beside its source with the model's name, and changes no label | given up on 2026-12-26 after a trial (ADR-041, `docs/PROGRESS.md`). Instead `steward explain --to --notes all` prints the notes of all versions of a step, released in 0.4.0 |

## Phase 6: Multi-machine (dropped on 2026-12-26)

Every computer would have scanned itself and sent its results to the others, encrypted. It is not built (ADR-042).

## What is left

No phase is open. These pieces wait, and none is planned with a date:

| Piece | Waits for |
|---|---|
| Update candidates of Scoop, Homebrew, dnf, pacman and Flatpak (M3) | a machine that has them |
| The migration plan in the window, and for Python and Go (ADR-040) | a need for it |
| Services, drivers, startup items, MSIX and Store apps, a tray icon | nobody has asked for them |
| Real runs of `steward maintain`, the installers other than the NSIS setup, the window on macOS and native Linux | an approved time and a machine |

What comes next is decided from using steward.
