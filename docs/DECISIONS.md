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
environment by default; from M4 the settings file can set 2 to 1000
(ADR-024).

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

M4 adds a settings file (ADR-024). `wsl.scan` can select distros the way
`--wsl` and `--all-running-wsl` do, and command-line flags replace it. No
setting starts a stopped distro by itself: `wsl.stopped` is `skip` or `ask`.
With `ask` the GUI asks the user before starting the distro, and that answer
is the explicit request; the CLI never prompts, so it skips the distro and
says to pass `--allow-start`, which stays the CLI's only way to start one.
Approval is per distro: the scan carries the names the user approved
(`--allow-start` approves the distros that scan names; the GUI, each one the
user said yes to), and `wsl::plan` starts a stopped distro only when its name
is on that list. A distro that stopped after the GUI asked is skipped, not
started.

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

Status: accepted on 2026-12-16 without macOS and Linux spike runs. The Windows spike
passed. The MPL-2.0 exceptions were accepted (decision 4 of the Phase 2 plan) and, after M3,
the project chose not to wait for the spike on macOS and Linux: if a search of the web finds
no one reporting that it does not work at all, it is assumed to work, since GPUI comes from
Zed and current Zed works on the Mac. The app is tested on a Mac by hand.

A web search on 2026-12-16 found no report of GPUI 0.3.0 not working on
macOS or Linux. Reported problems all had a known fix: on macOS a missing
Metal toolchain at build time (install it, or the `runtime_shaders` feature)
and, with GPUI 0.2.2, runtime shader failures after a macOS update
(github.com/zed-industries/zed/issues/46486); on Linux no window unless the
`wayland` and/or `x11` features are enabled on `gpui_platform`
(github.com/diegoleteliers10/corvo/issues/20). One project reports CI
passing on Linux and macOS after moving to 0.3.0, with the app running on
Linux (Wayland) and macOS (github.com/Letdown2491/orchard/issues/41). These
come from search summaries; the pages were not all read in full. steward
enables `font-kit`, `wayland` and `x11`, as the spike does.

GPUI 0.3.0 (crates.io, 2026-12-09, Apache-2.0, pre-1.0, no MSRV promise: it
tracks the latest stable Rust) is the proposed GUI toolkit, pinned with `=`. The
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
| Idle with the window open, untouched, on the second display, 30 s | 328 ms CPU (about 1.1 % of one core), 51.1 MiB working set |
| Renders text and a styled button | yes (screenshot, not committed) |
| Accessibility and input | Windows UI Automation finds the button as a focusable `Button` named "Count clicks"; two invokes take the counter from 0 to 2 (AccessKit). Mouse input was not scripted. |
| Close window | process exits with code 0 |
| `cargo deny` (repo `deny.toml`) | advisories, sources and bans pass; licenses fail only on two MPL-2.0 crates (below) |

The two MPL-2.0 crates are not linked into a steward binary. `cbindgen` is a
build tool that runs only when building on a macOS host. `dwrote` is a
Windows dependency of `zed-font-kit`, which GPUI uses only on Linux, so it is
not compiled for any steward target; cargo-deny reports it because it merges
the graphs of all five targets. Both still need `deny.toml` exceptions.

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

No license has been chosen. No `LICENSE` file until one is. Since 2026-12-17 the
repository is public (ADR-027); without a license, its code is visible but no right to reuse
it is granted.

## ADR-014: CI budget

Private repository on GitHub Free: branch protection is unavailable (HTTP
403) and Actions cost more on Windows and macOS. GitHub states the price in dollars (read
2026-12-17): Linux $0.006, Windows $0.010 and macOS $0.062 a minute, with $12 a month
included and usage blocked after that without a payment method. One job per OS, fmt
only on Linux, cross-target steps folded into existing jobs (`x86_64-apple-darwin`
is `cargo check` only, `aarch64-unknown-linux-gnu` is a full cross build),
advisories in a separate small Linux job.

Changed on 2026-12-17 by ADR-026: the hosted jobs run only when a version is published, and
each OS's tests run inside its build job. Estimated per published version: Linux about $0.18,
Windows $0.30, macOS $1.24, plan and release $0.01, about $1.73 in all; a promotion about
$0.01. The `x86_64-apple-darwin` check moved to the local release checklist, and `cargo deny`
into the Linux build job (`RELEASING.md`, "Cost").

Changed on 2026-12-17 by ADR-027: the repository is public. GitHub's standard hosted runners
cost nothing for a public repository, so these prices no longer apply, and branch protection
is available (not set up).

## ADR-015: development and main, CI on main only

Decided on 2026-12-16 to save Actions minutes. `development` is the
perpetual integration branch; all work targets it (`main` is the GitHub default
branch since 2026-12-17, see below). `main` changes only when `development` is promoted, and every promotion bumps
the workspace version. CI runs only on pushes to `main` (plus manual
`workflow_dispatch`), never on `development`, feature branches or pull requests.
Release builds come from `main` after CI passes.

Tradeoff: a cross-platform break (macOS or Linux only) is found after the
promotion rather than before it. It is fixed on `development` and promoted again;
a manual CI run on `development` before promoting avoids that at the cost of one
extra run. It is possible only after the first promotion (ADR-025).

The integration branch was named `develop` until 2026-12-17, when it was
renamed `development` (on GitHub with its history). The same day `main`
became the GitHub default branch, with the rule that all
development still targets `development`: work starts from it and pull
requests use it as their base (AGENTS.md, "Branches, CI and releases").

Changed on 2026-12-17 by ADR-026: `beta` sits between `development` and `main`. A push to
`beta` publishes a pre-release and a push of `beta` to `main` makes it stable. The workflow
runs on pushes to `main` and `beta` and tests only when it publishes; nothing runs on
`development`. A promotion to `beta` bumps the version; `beta` to `main` does not, since it
releases the same version.

Changed on 2026-12-18 (ADR-026): no `beta`. `development` is pushed to `main`
(a fast-forward), which publishes the version as the latest release; the workflow runs on pushes
to `main` only, and every push that publishes bumps the version.

## ADR-016: No release until a first version is accepted

Decided on 2026-12-16, when promoting `development` to `main` as v0.1.0 was
proposed: no promotion until a first version is judged good enough.
`main` stays at the bootstrap commit, so CI does not run and the aarch64
Linux cross-build fix from ADR-014 stays unverified until the first
promotion. The first version is named explicitly when a release is requested
(see ADR-017); on 2026-12-16 it was decided that it will be a 0.x version, not
1.0.0. Until the first promotion the local gates are the only check, plus
manual CI runs, each approved explicitly. The aarch64 cross build was
confirmed locally in Ubuntu-26.04 on 2026-12-16, but not yet in CI.

On 2026-12-17, with the release pipeline built (ADR-026), the first version was named, 0.1.0,
and its push to `beta` as a release candidate was approved.

## ADR-017: Versioning, changelog and tags

- Semantic Versioning 2.0.0. steward's public interface is its CLI (commands,
  flags, exit codes), its `--json` output and its database file: a newer
  steward migrates an older database, an older steward refuses a newer one.
- While the version is 0.y.z, a breaking change to that interface bumps y
  and anything else bumps z. 1.0.0 needs an explicit decision (ADR-016).
- `CHANGELOG.md` follows Keep a Changelog 2.0.0. Every user-visible change
  adds a line under `Unreleased` in the same commit. A release renames
  `Unreleased` to `[X.Y.Z] - YYYY-MM-DD` and starts a new empty one.
- A version is released when its tag exists. After `development` is promoted
  and CI passes on `main`, tag that commit with an annotated tag,
  `git tag -a vX.Y.Z -m "steward X.Y.Z"`, and push the tag. Release builds
  come from the tag. If CI fails, the version is never tagged: fix on
  `development` and promote again with the next patch version.
- Tags are not signed yet; signing arrives with signed distributions
  (brief section 23).
- Changed on 2026-12-17 by ADR-026: the release job creates and pushes the annotated tag, at
  the built commit and only after every build passed, then the release; nobody tags by hand.
  `cargo run -p xtask -- version <x.y.z>` sets the version and renames `Unreleased`. A
  version whose build failed is not tagged and may be pushed again; a published one is never
  replaced.

## ADR-018: Supply chain, MSRV and dependency updates

- `cargo deny check` runs locally as the fifth gate and in CI (all checks,
  not only advisories). `deny.toml` (cargo-deny 0.22) sets:
  - advisories: RustSec vulnerabilities fail; unsound crates fail anywhere
    in the tree; unmaintained crates fail when steward depends on them
    directly; yanked crates warn; an ignore needs an id, a reason and a
    revisit date;
  - licenses: a permissive allow list; any other license needs explicit
    approval and a per-crate exception (today: `option-ext`, MPL-2.0,
    through `directories`);
  - bans: wildcard versions denied; `openssl-sys` and `native-tls` denied so
    TLS uses rustls and needs no system OpenSSL; duplicate versions warn;
  - sources: crates.io only; a git dependency needs an ADR, a pinned `rev`
    and an `allow-git` entry.
- MSRV: `rust-version` in `[workspace.package]` is the stable toolchain the
  gates last passed on (1.100 today). Cargo's resolver 3 then prefers
  dependency versions that build with it. Raising it is a `Changed` line in
  the changelog. Before a release, if the local toolchain is newer, run
  `cargo +<rust-version> check --workspace --all-targets --locked`. GPUI
  tracks the latest stable, so once the GUI lands `rust-version` follows
  stable closely.
- Changed on 2026-12-17 by ADR-026: `rust-toolchain.toml` pins the toolchain
  (1.100.1 with clippy and rustfmt), so the gates, CI and release builds all
  run on it, and the pinned toolchain is the MSRV. The `cargo +<rust-version>`
  check is now implicit. `rust-version` names the pinned release; raising the
  pin is a `Changed` line in the changelog. Workspace crates depend on each
  other by `path` alone, so the version is written only in
  `[workspace.package]`.
- Updates: `Cargo.lock` is committed and every gate uses `--locked`. Run
  `cargo update` at the start of each milestone and before each release, as
  its own commit, after reading which crates changed. Semver-incompatible
  upgrades go one crate per commit. A new dependency needs a reason in the
  commit message, an allowed license, signs of maintenance and a look at
  how many crates it adds (`cargo tree`). Pre-1.0 crates with frequent
  breaking releases (GPUI) are pinned with `=`.
- No Dependabot or Renovate pull requests: CI does not run on pull requests
  (ADR-015).
- Spikes live in `spikes/<name>/` with their own `[workspace]` and lockfile,
  outside the gates and CI. Check one with
  `cargo deny --config ../../deny.toml check` from its folder.

## ADR-019: Offline scans, explicit online checks

Status: accepted with the Phase 2 plan (2026-12-16).

steward learns "latest version" in two separate ways:

1. During `scan`, offline: what each package manager already knows on disk,
   with its age (apt lists, `dnf -C`, `pacman -Qu`, `flatpak --cached`,
   `brew outdated` with auto-update off). No command that contacts the
   network or refreshes an index runs in a scan, so a scan stays read-only
   and offline as in Phase 1.
2. During `steward check`, online and only when the user asks: steward's own
   HTTPS requests to documented public APIs, under the rules in
   `SECURITY.md` "Network access".

Neither a scan nor a check runs package-manager commands that refresh their
own indexes (`winget upgrade`, `scoop status`, `choco outdated`, `npm outdated`,
`snap refresh --list`), because they write the manager's state and give
steward no control over rate limits, caching or what is disclosed. That
includes winget: no documented public API answers "latest version of a
winget package", M3 measured that `winget list` refreshes its index over the
network, and it was decided on 2026-12-16 that neither a scan nor a check
runs it (decision 5 in the Phase 2 plan).

Package listing uses structured output where the manager has it (`--json`,
`--format=json`, `--json=v2`, `--limit-output`) and documented commands in
preference to reading undocumented files.

Decided while building M2 (2026-12-16):

- "Shown to work without the network" means: on Linux and in WSL, identical
  output under `unshare -rn`; on Windows, no socket owned by the command's
  process tree while it runs (the TCP and UDP tables polled about every
  15 ms, with a positive control that does connect) plus identical output
  with HTTP(S) proxies pointing at a closed port. A command that cannot
  run on the development PC (Scoop, Homebrew, dnf, pacman, flatpak) gets no adapter until it
  is shown on a real machine. pipx, pip, uv and Go were shown in Ubuntu-26.04
  after test tools were allowed there; macOS waits for the manual run on a Mac.
- Go binaries are listed with the text form of `go version -m <dir>`: its
  `-json` form leaves out each binary's file name, and older Go versions do
  not have it.
- Managers that keep one shared store per environment (cargo, uv, Go,
  rustup) are listed once, through the first install found; npm and pip are
  listed once per install, because each node or Python install has its own
  globals.

Decided while building M3 (2026-12-16):

- winget is not run for listing. Measured: `winget list` downloads and
  installs a new source index when its copy is older than 15 minutes, and
  queries the Microsoft Store source; it also writes its databases and logs
  on every run. Decided on 2026-12-16: steward never runs it,
  in scans or checks (decision 5); `packages.winget` reports why.
- An apt candidate is a package `apt-get -s dist-upgrade` would upgrade from
  the lists on disk (the same set `apt list --upgradable` shows; plain
  `upgrade` keeps some back). apt runs with its binary caches disabled so it
  writes nothing, and its date is the `InRelease` index date of its suite.
  Candidates are stored on the component (schema v3) and never compared by
  the diff.
- `.wslconfig` and `wsl.conf` are checked against Microsoft's documentation
  page as of 2026-10-16, keys and enum values case-insensitively. An entry
  outside that page is reported as "not in Microsoft's documented settings",
  never as ignored or wrong, because the page does not say what WSL does
  with it.

## ADR-020: Package identity and version schemes

Status: accepted with the Phase 2 plan (2026-12-16); built in M1.

A package is identified by environment, ecosystem (npm, crates.io, PyPI, Go,
Debian, RPM, Homebrew, Chocolatey, Scoop, winget, Windows registry, macOS
bundle, ...) and the ecosystem's package id. Each installed version carries
its version scheme (SemVer, PEP 440, Debian, RPM, Go module, dotted
numeric). Comparison is a pure function per scheme; versions from different
or unknown schemes are "incomparable", and an incomparable pair never
produces an update. Version comparison is deterministic code, never an AI
judgment (brief section 15).

Decided while building M1 (2026-12-16):

- The comparators are written in `steward-core` without new dependencies.
  Each follows its reference: semver.org section 11, PEP 440 with
  packaging's sort key, dpkg's `verrevcmp`, rpm's `rpmvercmp` (with `~` and
  `^`), and `golang.org/x/mod/semver`. Their ordered test lists were
  checked pairwise against `dpkg --compare-versions`, Python `packaging`
  and npm's `semver` on Ubuntu 26.04 (all agreed). No rpm was available, so
  the rpm list comes from rpm's own test table.
- Ecosystem ids are strings (`deb`, `rpm`, `pacman`, `flatpak`, `snap`,
  `windows-registry`, `macos-bundle`; M2 adds the language ecosystems), so an
  older steward can read a row with a newer id. Schemes are a closed enum; an
  unknown stored scheme reads as none.
- For dpkg the package id is the source package and `package_version` holds
  the source version when it differs, because Debian and Ubuntu advisories
  name source packages and source versions. Measured on Ubuntu 26.04 in WSL:
  513 of 647 installed packages have a different source name and 34 a
  different source version (for example `bsdutils 1:2.41.3-3ubuntu2.4` from
  `util-linux 2.41.3-3ubuntu2.4`).
- rpm versions are printed with their epoch (`%|EPOCH?{%{EPOCH}:}|`) so they
  compare correctly with candidates. The rpm query format has not run on a
  real rpm system yet.
- Pacman (alpm's `vercmp` differs from rpm: `1.0a` sorts before `1.0`),
  flatpak and snap get no scheme in M1. Tools, Windows apps and macOS
  bundles use `dotted`; a version with a suffix (`1.8.0_501`,
  `2.47.1.windows.2`) stays incomparable rather than guessed.

## ADR-021: Evidence and update classification

Status: accepted with the Phase 2 plan (2026-12-16); built in M5 and
M6. The seven labels are the brief's, verbatim (decided 2026-12-16). The rules
below are the ones M6 built; what it changed in the draft, and why, is at the end.

Evidence rows record kind (observed fact, vendor claim, community report,
inference, unverified hypothesis), subject (ecosystem, package, version),
sanitized text capped at 64 KiB, source URL, retrieval time, HTTP status,
content hash and expiry.

Classification uses only structured fields: advisory affected ranges,
end-of-life dates, version numbers and schemes, release dates, yanked or
deprecated flags, and which sources answered. Free text is shown, never
interpreted. Rules, first match wins:

| # | Condition | Label |
|---|---|---|
| 1 | The source of the newer version advises against it (yanked, deprecated) | Skip this release, naming the newest good version if there is one |
| 2 | The installed release line is past its end of support, and every source that lists its versions answered without naming a newer one | Manual migration required |
| 3 | The newer version fixes a listed advisory, or its vendor marks it as a security release, and no advisory is known to cover it that does not cover the installed version | Security update recommended (no waiting period) |
| 4 | An advisory covers the newer version that does not cover the installed one | Skip this release; Update with caution when it also fixes others |
| 5 | Which versions there are, which is newer, the release date or the advisories are not known | Insufficient information |
| 6 | The newer version is younger than its waiting period (7 days; a new release line of a runtime, 30 days after the line started) | Wait for further validation |
| 7 | It is a new major version (also 0.x to 0.y), a pre-release, or a new release line of a runtime | Update with caution |
| 8 | Otherwise | Safe to update, stating that no listed advisory is not proof that there is none |

A label is about an update. A component without a newer version has none, unless
rule 2 applies or the versions are not known (rule 5). "No newer version known" and
"cannot tell" are counted apart.

Confidence is high when two independent sources agree on what decided the label,
medium when it rests on a registry or a vendor, and low when part of it rests on a
community report alone or is missing: an apt update without a release date, a Go
release whose day only endoflife.date gives, a new release line whose first day only
it gives. Where no date decided the label (rules 1 to 4), dates do not lower it. Every label comes with the evidence
ids it used. Each installation is judged on its own.

Decided while building M5 (2026-12-17):

- Evidence and cache are one table (schema v5). A row is the answer to one
  question, an address and a subject, and a newer answer replaces it under the
  same id. It holds the facts steward read, typed and cleaned, never the
  response: npm's document for `npm` is 26 MB and gives 100 releases in
  7 KB. The cost: when a later version reads more from a response, its
  migration must empty the table, or a 304 would keep the old facts.
- Registry answers are observed facts; advisories are vendor claims.
- "The update fixes it" is a comparison of two OSV answers: the advisories
  listed for the installed version minus those listed for the newer one. It
  needs no advisory record and no range evaluation in steward.
- Records are read (at one per second) only where they explain something: for
  language packages every advisory on the installed version, for distribution
  packages those the update fixes. Ubuntu 26.04 lists more than 2,000 open
  advisories for the packages of one WSL distro, 1,895 of them for the kernel
  headers, and most have no fix yet.
- During a check, an answer that expired and could not be confirmed does not
  count. The item says which source did not answer. (`steward updates`, which asks
  nobody, uses stored answers for 7 days: below.)
- OSV's "nothing listed" is an answer only where OSV can know. It answers the
  same for a package it has never heard of (`docker-ce`) and for an Ubuntu
  release it does not cover, and for a version it cannot read it lists
  advisories of other versions. So steward asks only about dpkg packages from
  the distribution's own archive (`origins.apt`, from `apt-cache policy`,
  shown to work offline) and versions its own comparison can read, and treats
  a distribution without a single listed advisory as not covered.

Decisions on 2026-12-17, before M6, with the numbers they were based on:

- An update from the distribution's own archive can be "Safe to update" without a
  release date. apt names only its index's date, and of this PC's 17 source
  packages with updates 14 would otherwise read "Insufficient information". The
  explanation says that the waiting period could not be checked.
- A vendor's own mark is enough for "Security update recommended": Node.js's
  `security` flag and the distribution's security archive
  (`resolute-security`, 3 of those 14 packages). The explanation says when no
  advisory is named.
- Labels use stored answers for 7 days and show how old they are. 520 of the 564
  answers of a full check expire after an hour, which decides only when a check
  asks again.

Decided while building M6 (2026-12-17):

- Withdrawal comes before the advisory rule: a release its source withdrew is
  never recommended, whatever it fixes.
- The draft had no rule for a newer version that brings an advisory of its own
  (rule 4).
- The rules see numbers, dates and flags, in a type without a text field. What a
  source wrote in words is quoted in the explanation and cannot reach them.
- Without a newer version there is nothing to label. 646 of the 689 dpkg packages
  here have none.
- A runtime's label is about the installed line (`newer`). Only when that line has
  nothing newer is it about the newest later line, and then OSV is asked about that
  version. A later line is always a new major version, and its 30 days count from
  the day the line started.
- Rust is one line. endoflife.date lists each minor version as a line that ends
  when the next is out, but `rustup update` is not a migration.
- Node.js 20.10.0 is past its end of support and also has a security release in its
  line. It gets "Security update recommended" (rule 2 needs a line without a newer
  version), and the explanation says that the line has ended.
- "Major" is the first number that is not zero, as Cargo's caret has it: 0.22 to
  0.37 counts, and so does one Go pseudo-version `v0.0.0-...` to another, because a
  commit without a release number promises nothing. Debian and dotted versions do
  not say what is major, so rule 7 never applies to them.
- An apt candidate counts as the distribution's only when every archive that has it
  carries the distribution's label (`apt-get -s` prints an archive's label, not its
  origin; shown with a throwaway configuration). A vendor's version of a package is
  no longer sent to OSV: it sorts above every fixed version and would read as "fixes
  everything".
- An advisory counts as fixed only when it does not cover the newer version under an
  alias either. Aliases are known only for records steward has read.
- A vendor's mark counts also while OSV does not answer. The explanation then says
  that the advisories are not known. Confirmed on 2026-12-17.
- When a source fails during a check, `steward check` says "insufficient information",
  but `steward updates` uses that source's stored answer if it is at most 7 days old.
  Confirmed on 2026-12-17, with the requirement that it also show that the last
  attempt failed (M7).
- The mark of a later release line (Node.js 26.15.0) says nothing about the installed
  one, which often got the same fixes that day: it does not count.
- .NET's versions cannot be compared, but an ended line of it still needs a migration.
  When a source of the versions failed, the label is "Insufficient information": the
  line may have a newer release.
- A candidate apt proposes because an archive is pinned can be older than what is
  installed. It is no update.

Decided while building M7 (2026-12-17):

- Failed attempts are stored (schema v8): one row per question, like the evidence,
  with the source's error text, the time, and whether the request was sent at all. A
  question is not sent when the check already gave up on its source (403, 429,
  unreachable) or used GitHub's share of requests. An answer to the question deletes
  the row; otherwise it goes after 90 days, like expired answers.
- `steward updates` and `steward explain` name each source whose last attempt is newer
  than the answer still used, once per component: a failure whose request was sent
  before one that was not, then the latest, with the oldest answer still used. Release
  notes and advisory records decide no label and are not named, and neither are OSV's
  answers when they are not used (a list missing, or a release OSV does not cover).
  Without an answer they say that the last attempt failed, or that the check of that
  day did not ask, never "not asked yet". The labels do not change.

## ADR-022: Online sources, budgets and the HTTP client

Status: accepted with the Phase 2 plan (2026-12-16); built in M5.

Sources are free, need no account, and are used through documented APIs:
endoflife.date, OSV.dev, the crates.io sparse index, the npm registry, PyPI's
JSON API, the Go module proxy and Go release list, the Node.js release index
(`nodejs.org/dist/index.json`, which flags security releases), Homebrew's formula and cask JSON, Chocolatey's
community feed and GitHub releases (anonymous, at most 30 requests per
check). Budgets and caching are in `SECURITY.md`. The HTTP client crate is
chosen in M5 by the number of crates it adds and the binary size, with
rustls and no OpenSSL (ADR-018). Checks send per-item queries: package names
and versions go to the source that serves their ecosystem, and the dry run
always lists them first (decision 3, 2026-12-16). GitHub stays
anonymous (decision 6).

Decided while building M5 (2026-12-17):

- The network code is a crate of its own, `steward-online`, so the rule "no
  network outside the online check" is visible in `Cargo.toml`: discovery and
  the store cannot reach an HTTP client. `steward-app::check` decides what is
  asked and stores the answers.
- HTTP client: ureq 3.6 with rustls 0.23, the `aws-lc-rs` provider and
  `rustls-native-certs`. Packages added to `Cargo.lock` (680 before):

  | Option | Added |
  |---|---|
  | ureq, rustls with `ring`, `rustls-native-certs` | 15 |
  | ureq, rustls with `aws-lc-rs`, `rustls-native-certs` (chosen) | 18 |
  | ureq, rustls with `ring`, `rustls-platform-verifier` | 22 |
  | reqwest 0.12, rustls with `ring`, native roots | 31 |

  `ring` is smaller (by 0.9 MiB in a test program), but rustls 0.23.48
  deprecated it as a provider ("no support for post-quantum algorithms").
  `aws-lc-rs` is rustls's default, passes `cargo deny`, and cross-builds for
  aarch64 Linux without extra tools. Not built on macOS yet.
- `rustls-platform-verifier` was not chosen because on Windows it asks the OS
  to check revocation, and the OS may then contact certificate authorities over
  plain HTTP: hosts the dry run could not list. The cost is no revocation
  check, and on Windows only the roots already in the store.
- npm: the full package document, one request per package. It is the only npm
  answer that states when the versions of an exactly named package were
  published. The abbreviated document has only `modified`, which nightly
  releases keep recent (TypeScript: `modified` on 2026-12-16, latest release
  on 2026-07-08), `/<package>/latest` has no date, and the search endpoint has
  one but matches text. Measured for this PC's 6 packages: 49 MiB unpacked on
  the first check, nothing on the next (304).
- Go: `@latest` of the module as installed. A new major version has another
  module path and is not seen.
- Redirects are followed only within the same host, and `Retry-After` is
  honoured within one check (`SECURITY.md`).
- Name filters: adapters give a package no ecosystem when its manager says it
  did not come from the public registry, as cargo's already did, and
  `check.exclude` covers what managers do not say.

Decisions on 2026-12-17, after the first part of M5: a check asks on the
terminal before it sends the list it printed, and without a terminal it needs
`--yes`; `aws-lc-rs` stays; the limits looser than the plan's are approved
(64 MiB and 120 s for npm, 32 MiB for PyPI, no certificate revocation check).

Decided while building the second part of M5 (2026-12-17):

- The printed list names every GitHub repository. Registries name a project's
  repository only in their answers, so on a first check the release notes of npm
  and PyPI packages wait for the next one; `github.com/...` Go modules and
  Node.js are asked at once. The alternative, a list that says "and the
  repositories these registries will name", would have asked for consent to
  names nobody has seen.
- endoflife.date is one full download (285 KB compressed, 3.1 MB unpacked), as
  planned: its per-product addresses would name every installed runtime. Its
  statements are community reports, because volunteers keep it, not the vendors.
  steward keeps each product's own word for what ends: Oracle's "Premier
  Support" and Debian's "LTS" are different promises.
- A runtime is judged inside its release line. `newer` is the newest release of
  the installed line, `newest_line` the newest release of a later one; which of
  the two to recommend is M6's decision.
- Runtimes under the operating system's own directories (`/usr/bin/python3`) are
  not compared with upstream releases: the distribution fixes them without
  changing the version, and its packages are checked instead.
- What cannot be compared is not: `dotnet --version` is an SDK version and the
  listed ones are runtimes; Corretto and Zulu number their builds differently.
  These get support dates only. Java's dates depend on the vendor, which scans
  now record from `java -version`; Windows's on the edition. GraalVM, PyPy and
  GraalPy repeat the version lines of Oracle's JDK and CPython, so they are told
  apart and left out (by their known output; none is installed here to record).
  Of Java versions four numbers are compared: Oracle's fifth
  (`21.0.13.0.3`) counts later builds of one release.
- OSV lists Go as two packages, `stdlib` and `toolchain`. For Go 1.26.5 the
  second adds 15 advisories to the first one's 28.
- Chocolatey: `FindPackagesById()` cannot be narrowed to the latest version and
  a filter with two ids is refused, so steward sends one `Packages()` query per
  package. The answer is XML: `quick-xml` 0.42, already in `Cargo.lock` for
  macOS, is now a direct dependency of `steward-online`.
- GitHub is asked for a repository's 15 newest releases, because tag names differ
  (`v12.2.3`, `rust-v0.178.0`, `godot-mcp-v4.3.0`). Notes of another package in
  the same repository must not be shown, so a tag counts only when it names this
  package, or is the version alone and no other tag names the package. Another
  word before the version counts only when every tag of the answer has it. A Go
  module's tag follows exactly from its path. The notes must also be from within
  3 days of the package's version, and two matching tags give none. 15 releases of `openai/codex`, the
  largest seen, unpack to about 5 MB, inside the 8 MiB limit. Release notes are
  shown as text and never decide anything; without them nothing is "missing".

Decisions on 2026-12-17, after M5: the printed list keeps naming every
repository, so most release notes arrive with the second check; runtimes the
distribution installed stay out of the comparison with upstream; Chocolatey stays on
by default, although its pace sets the time of a day's first check.

## ADR-023: GUI crates

Status: accepted with the Phase 2 plan (2026-12-16); built in M4 and M7.

Scan orchestration moves from `steward-cli` into a library crate
(`steward-app`): open the store, scan, save, diff. `steward-cli` and a new
`steward-gui` binary both use it, so the GUI never shells out to the CLI.
`steward-gui` depends on GPUI pinned with `=` (ADR-012). In CI the Linux job
installs GPUI's system libraries, and the aarch64 cross build excludes
`steward-gui` because it would need arm64 builds of those libraries.
GPUI's MPL-2.0 dependencies were accepted on 2026-12-16 (decision 4).

Decisions on the mockup (2026-12-16): the environment selector lives in
the sidebar; the GUI opens on "All environments"; online checks run only on
request for now; the brief's seven labels are kept verbatim; sections of
later phases are visible but disabled.

Built in M4 part A: `steward-app` holds data locations, the settings file
(ADR-024), the scan, reads of the store, export and deletion, and never
prints. `steward-cli` keeps argument parsing, the tokio runtime and all
output. `steward_discovery::local_selector` stays in discovery.

Decisions on 2026-12-17, before M7:

- The Check button follows the environment selector: the selected environment, or
  with "All environments" every environment whose latest scan an online check can
  use, in one list and one check (about 4 minutes for a day's first check of the host
  and Ubuntu, Chocolatey's pace).
- After a check, at most one grouped system notification, only when something needs
  attention: security updates recommended, manual migrations required, or installed
  release lines past their end of support (on that day's data 8 security updates and
  2 ended lines, counted as `steward updates` groups them). The setting is on or off,
  on by default. Checks run only on request, so it repeats after each check until the
  updates are installed.
- On Windows GPUI writes `HKCU\Software\Classes\AppUserModelId\<app id>` the
  first time a notification is shown. Allowed; the Settings card names the key and
  data deletion removes it.
- No macOS app bundle in M7: GPUI shows no notification on macOS without one, so
  notifications come on Windows and Linux, and the same text always shows in the
  window.

Decided while building M7 (2026-12-17):

- The window depends on `steward-online` for the one HTTP client. Check online shows
  the full list from `check::disclosure_text` of the plan; Send this list moves that
  plan, with the options it was built with, into the check thread whole, so the yes is
  for exactly what runs. With an invalid settings file the window refuses to check,
  as the CLI does.
- Stop check, decided here because a day's first check takes minutes: the check
  stops before its next request, a request already sent finishes, and what the stop
  kept from being asked is not stored as a failure of its source.
- The app id is `steward.gui`. The registration is removed only when the default
  database is deleted, and only when its `DisplayName` is `steward`, so tests and
  copies never touch the registry. GPUI registers the id once per process, so after
  Delete all steward data, notifications may not show until steward restarts.
- The banner in the window is worked out from the current data for the environments
  of the last check; the notification is computed once, when the check ends.
- Not built in M7, from the mockup: Remind me in 7 days, Ignore this version, a
  "Notify about" choice, "When to check", "How advisories are checked", a separate
  preview, Clear cached responses, Show beta and nightly, and a way to ask again
  before answers expire (the CLI's `--refresh`).

Changed on 2026-12-24: on Windows `steward-gui` is built as a window program (`windows_subsystem`). Windows gives a
console program a terminal of its own whenever something else than a terminal starts it, such as Explorer or
the Start menu. For what it prints (`--help`, `--version`, an error) it attaches to the console of the terminal that started
it (`AttachConsole`) and lets go of it right after, since closing that terminal would close the window too. Those two
calls are declared by hand, which needs no crate. The programs steward starts were started without a window before, so none of them opens one now.

## ADR-024: Settings file

Status: accepted with M4 (2026-12-16).

The CLI and the GUI share one settings file, `config.json`, in the
platform's configuration directory (`ProjectDirs::from("", "", "steward")`:
`%APPDATA%\steward\config` on Windows, `~/Library/Application Support/steward`
on macOS, `$XDG_CONFIG_HOME/steward` on Linux), overridable with `--config`
or `STEWARD_CONFIG`. It is JSON rather than the `steward.toml` the roadmap
named: `serde_json` is already a dependency, so the file adds no crate, and
the GUI is its main editor, so hand-editing comfort matters less. A missing
file or field means the default; unknown fields are ignored so an older
steward still opens a newer one's file; an invalid file or value is an
error naming the file, never a silent fallback. Writes replace the whole
file atomically (temporary file in the same directory, then rename). The
CLI only reads it in M4 (`config path`, `config show`); settings are edited
in the GUI. A stopped WSL distro is never started from a setting (ADR-007).

## ADR-025: Performance budgets and what Phase 2 claims per platform

Status: accepted on 2026-12-17, before M8.

- Budgets come from measured runs on the development PC and are listed in `TESTING.md`. Opt-in
  tests fail when a scan, `steward updates`, the database or the store exceeds its budget.
  They never run in CI, whose computers are other ones. The window has a script of its own.
  The online check's budgets are numbers in the docs only, because no test uses the network.
- The database budget counts bytes after 50 scans worked out from the growth of 5. 50 real
  scans of the host and Ubuntu-26.04 gave 8,298,496 bytes; the test worked out 8,289,475 and
  8,458,240 in two runs.
- macOS: one CI run started by hand on `development` was approved, but GitHub starts a
  workflow by hand only when its file is on the default branch, and `main` has been that
  since 2026-12-17 without the file. The project chose to wait for the first release or the
  test Mac rather than switch the default branch or push a temporary one. Until
  then macOS is type-checked only (`TESTING.md`, "macOS type-check from Windows").
- Linux: the manual run on a native installation, which M4, M7 and M8 asked for, was
  dropped. The evidence is WSL2 (Ubuntu-26.04) and, once it runs again, CI's Linux job, and
  `PLATFORM_SUPPORT.md` says so wherever it counts: the window was seen only under WSLg, and
  its notification on Linux stays at level 2.
- The window's UI Automation script brings steward to the front. The cause, measured while
  nobody used the computer: UI Automation's own `AutoSetFocus`, on by default, which sets the focus
  before most actions (Microsoft's documentation of `IUIAutomation2`). The COM client can turn
  it off, but that holds only in a process that has not used .NET's client, and the script
  reads through .NET. The script stays a tool for when nobody uses the computer.

## ADR-026: Release pipeline

Status: accepted on 2026-12-17; decision 1 changed on 2026-12-18. Promotion and release
builds were put before any other work, modeled on the agent-studio repository.
`RELEASING.md` describes the pipeline as built; this records what was decided.

1. Changed on 2026-12-18: branches `development` and `main` only, no `beta` and
   no pre-releases. A plain fast-forward push of `development` to `main` publishes `vX.Y.Z` as
   the latest release. Versions are plain x.y.z and never replaced: a fix gets a new patch
   number. The reason: upstream agent-studio has only `development` and `main` on GitHub, and
   only 1 of its last 40 releases was a pre-release. Decided first, on 2026-12-17: `development`
   to `beta`, published as a pre-release, then `beta` to `main` as it is, made stable without
   building again. 0.1.0 went that way (`RELEASING.md`, "The first release").
2. Assets: a `.zip` for Windows x86_64 (`steward.exe`, `steward-gui.exe`), `.tar.gz` for Linux
   x86_64 (both binaries), Linux aarch64 (CLI only) and macOS arm64 (`steward` and a minimal,
   ad-hoc signed `steward.app` holding `steward-gui`). Each holds `README.md` and
   `CHANGELOG.md`; one `SHA256SUMS` asset covers every archive. No installers.
   Changed on 2026-12-18: releases also ship installers made with cargo-packager, each holding
   the window as the main program and the CLI beside it: a Windows x64 NSIS setup and MSI, a
   Linux x86_64 `.deb` (both programs in `/usr/bin`, a desktop entry) and AppImage, and a macOS
   arm64 `.dmg` and `.app.tar.gz`. The CLI archives stay. `SHA256SUMS` is dropped, since
   GitHub shows each asset's SHA-256. Every package carries the app icon chosen that day, the
   lowercase s drawn as a bowing butler, which `steward-gui.exe` also embeds. Updater
   signatures come with the updater (R2).
3. No signing that costs money: macOS ad-hoc only, Windows unsigned. The paid and free routes
   found are in `RELEASING.md`.
4. No Intel Mac build. The hosted `x86_64-apple-darwin` check is dropped; the local release
   checklist type-checks both Mac targets.
5. Linux archives are built on `ubuntu-24.04` (glibc 2.39): built on Ubuntu 26.04, `steward-gui`
   needs glibc 2.43.
6. The release job creates the annotated tag `vX.Y.Z` at the built commit, then the release.
   This replaces the manual tag of ADR-017.
7. Hosted tests run inside each build job, only when a version is published: clippy and
   `cargo test --release` on each OS, then the release build from most of the same
   compiled dependencies; on Linux also fmt, `cargo deny` and the aarch64 cross build. Since
   2026-12-18 each job also makes its installers and checks every package before upload.
8. The release tool is `crates/xtask`, a Rust crate in the workspace run with
   `cargo run -p xtask --locked -- ...`.
9. `rust-toolchain.toml` pins the toolchain (ADR-018).

An updater comes next (R2), with its own decisions (ADR-028).

## ADR-027: Public repository

Decided on 2026-12-17, while the first release candidate was building: the repository can be
public, since it is not expected to make money anyway. Brief section 21.1 keeps the repository
private unless a visibility change is requested explicitly; this is that request.

Before the change, every version of every file on every branch was searched for keys and
tokens, the employer, any work identity, the computer's name and user paths, and
the list of every path ever committed for databases, logs, keys and environment files:
nothing was found. All commits carry a personal address, not a work one. On GitHub there was one
closed pull request, no issue, no secret and no release.

- Anyone can read the code, its history, the docs, the recorded fixtures (scrubbed as
  `AGENTS.md` requires), the Actions logs and the releases, and download releases without a
  sign-in.
- Still no license (ADR-013): the code is visible, but no right to reuse it is granted. An
  OSI license would make SignPath Foundation's free Windows signing possible (`RELEASING.md`,
  "Signing"); choosing one needs an explicit decision.
- GitHub's standard hosted runners cost nothing for a public repository (ADR-014), and branch
  protection and artifact attestations become available; none is set up.
- The updater (R2) can read the public releases without a token, as agent-studio's does.

## ADR-028: Updater

Status: accepted on 2026-12-18. Decided on 2026-12-18: steward updates itself, in three
passes, all three built. The first reads the feed, chooses the file and checks signatures, and
`steward update` reports. The second marks every package with its install kind, signs every
release file in a `sign` job, writes `latest.json` and checks them all in a `verify` job
before the release job may publish (`RELEASING.md`). The third installs: `steward update`
asks before installing (or takes `--yes`), the window's Settings has an Updates card with
Check for updates and Install, and each install kind has its step. A release waited for the
signing key until 2026-12-18, when it was made and built in (key id DE0E3064ACF26819); until
then every file was refused and no release could publish.
`SECURITY.md`, "Updates", holds the verification rules and the install steps as built.

1. Mechanism: an updater of steward's own on `steward-online`'s HTTPS client, which stays the
   only one, plus `minisign-verify` 0.3.2 for signatures (one crate, MIT, no dependencies, by
   minisign's author). Not cargo-packager-updater 0.2.3: measured, it adds 44 crates and a
   second HTTP client that follows any redirect, reads proxy variables and caps no body; it
   never checks the signed comment, builds PowerShell and osascript command strings from paths
   and calls `exit()` inside the library.
2. Formats that update themselves: the Windows NSIS setup, the Windows MSI (through msiexec,
   whose own administrator prompt Windows Installer shows; steward itself never elevates), the
   Linux AppImage, the macOS `steward.app` and the four CLI archives. The `.deb` gets a notice
   only, since apt and dpkg own it: the download address and
   `sudo apt install ./steward_X_amd64.deb`.
3. When: on request (`steward update`, a Check for updates button in the window's settings)
   and in every online check, which asks for steward's feed as one more listed question unless
   `check.disabled_sources` has `steward`. Installing always needs an explicit yes. Never at
   startup, never in the background.
4. Key: minisign (Ed25519), the secret key protected by a password. Repository secrets
   `STEWARD_SIGNING_KEY` and `STEWARD_SIGNING_KEY_PASSWORD`; adding them needs explicit
   approval each time. Only a `sign` job gets them, and it signs with Ubuntu's own `minisign`
   package; build jobs never see the key. A backup lives in a password manager, never in the
   repository. Changing the key: one release signed by the old key that trusts both, then the
   secret switches; trusting both needs a code change first, since `PUBLIC_KEY` holds one key.
   A lost key means reinstalling every copy by hand. The public key is built into steward.
5. Feed: a `latest.json` asset on every release, read from
   `https://github.com/gabaeba/steward/releases/latest/download/latest.json`:
   `{"version", "pub_date", "notes", "signatures": {asset name: minisig text}}`.
6. Proof in CI: a `verify` job with read-only permission and no secrets runs steward's own
   verification code on every package and on `latest.json` before the release job may publish.

Trust rules, each with a unit test:

- The running version is `CARGO_PKG_VERSION`. Only a plain `x.y.z` strictly greater is an
  update; the same is up to date; older or not plain offers nothing, and nothing is downloaded.
- steward builds every address itself from fixed parts and the checked version
  (`https://github.com/gabaeba/steward/releases/download/v{version}/{asset}`). The feed carries
  no address; anything else in it is ignored.
- The file is chosen from the install kind (an `install-kind` marker in each package), the
  target steward was built for and the version, by a pure function with the release's own file
  names. A kind the target has no package of means updates are unavailable.
- The signature is the feed's entry for that file name. It must verify with the built-in key
  (same key id, prehashed, not legacy), and its trusted comment must be exactly `file:<asset>`,
  checked only after minisign-verify checked the global signature over it.
- Nothing is written, extracted or run before the signature check passed on the complete bytes.
- Until the real key exists the built-in key is empty and every file is refused: fail closed.
- Requests for steward's releases may follow at most 3 HTTPS redirects, only to `github.com`
  and `release-assets.githubusercontent.com`. The feed is capped at 64 KiB and 30 s, a release
  file at 128 MiB and 10 minutes.

A signature proves that a file came from the release pipeline. It does not protect against
anyone who can push to `main` or start the release workflow: they can get anything signed.

Decided on 2026-12-18, before the key was made:

- The two secrets live in a GitHub environment, `release`, whose deployment branches are `main`
  only, and only the sign job names it. Plain repository secrets would be readable by a workflow
  edited on any branch, which could copy the key out unnoticed. No required reviewer: a push to
  `main` still gets its build signed, as before.
- `steward update` without `--yes` and without a terminal installs nothing and exits non-zero,
  like `steward check` and `steward data delete`; `steward update --check` is the form that only
  reports.
- The MSI's wait in the user's data folder before Windows Installer elevates stays an accepted
  risk (`SECURITY.md`, "Known limitations").

## ADR-029: Controlled maintenance (Phase 3)

Status: accepted on 2026-12-18, before any Phase 3 code. Phase 3 is the first code that changes
the user's system; the updater (ADR-028) is the precedent for its rules.

1. First slice. Pass 1 executes nothing: policies, the planner and `steward plan`, which
   prepares actions and shows each one's exact command (Level 2 at most). Pass 2 executes, after
   a yes per action, updates of npm global packages, pipx applications, uv tools and rustup
   toolchains, on Windows and in running WSL distros, as the user steward runs as (in WSL the
   distro's default user). Approvals and the audit history come with that pass, since without
   execution they would record nothing. Everything else that has an update (cargo install, pip
   user packages, pnpm globals, apt, Chocolatey) is planned and shown with its command for the
   user to run. winget is never run (Phase 2 decision 5). The window's pages for actions and
   policies come after the CLI. Decided on 2026-12-18, after the stored labels showed every Rust
   toolchain as "Insufficient information": rustup stays plan-only.
2. Autonomy levels 0 (observe), 1 (observe and recommend, the default) and 2 (prepare actions
   for approval) now. Level 3 comes later, after the executor has real runs, as standing
   authorizations the user creates: a scope (environment, manager, allowed labels, at most a
   minor-version jump), an expiry, revoked by deleting it. They run only when the user starts
   maintenance. A policy file that asks for Level 3
   is refused.
3. Policies live in `policies.json` beside `config.json`, written atomically like the settings.
   Unlike the settings (ADR-024), it is parsed strictly: an unknown field, rule or value makes
   steward refuse to plan or execute and name the file, because an ignored restriction fails
   open; scans, checks and labels keep working. `steward data delete` does not remove it.
4. Policy levels: global, environment (the host or one WSL distro), manager and package (a
   package rule names its manager). A rule overrides another only when it refines it: it names
   everything the other names, with the same values, and more. Of the rules that match an
   action, those no other matching rule refines decide, and among them a block beats a level and
   the lower level beats the higher, so the order of the file never matters. So a block for one
   environment is not lifted by an allow for a manager everywhere, only by a rule naming that
   environment too (decided on 2026-12-18, when the first wording, package before manager before
   environment, would have let it). Machine and operating-system levels were to come with multi-machine
   sync (Phase 6, dropped by ADR-042), registered repositories with Phase 4.
5. Mandatory restrictions are code, and no policy can lift them:
   - never start a stopped WSL distro without that action's own yes; never touch
     `docker-desktop*` distros; never shut WSL down (ADR-007);
   - never run anything outside the typed allowlist of managers and commands; no shell string,
     no command from a website, release note, document or model; a name or version becomes an
     argument only after the ecosystem's character check, and never when it starts with `-`;
   - never install a release labelled "Skip this release";
   - never act on "Insufficient information" or "Manual migration required";
   - never elevate without that action's yes, and never at Level 3;
   - never update kernels, drivers, the operating system or WSL itself; no distribution upgrade,
     restart or shutdown.
   Only "Security update recommended", "Safe to update" and "Update with caution" (marked as
   the higher risk) become actions. "Wait for further validation" does not; the waiting periods
   are settings (`updates.*`).
6. Approval is per action and bound to what the user saw: `steward apply <id>` shows the action
   again and asks on a terminal, or needs `--yes` without one, as `steward check` does. The yes
   is recorded against a hash of the exact command, target and versions, so a plan that changed
   since needs a new yes.
7. The audit history is a table in steward's database: every state change of an action is a new
   row, and triggers refuse updates and deletes, so steward's own code cannot rewrite it. No
   links to scans, which retention prunes. `steward data export` includes it; `steward data
   delete` removes it with everything else and says so. No hash chain: whoever can edit the
   file could recompute one.
8. Execution: the action installs the exact version its label judged (`name@version`, never
   "latest"), after probing the installed version again; a change refuses it. It is verified by
   the manager's own offline listing showing the target version, then a scan. A rollback is
   offered only as a new action, when the registry still lists the previous version, and is
   called a reinstall; a rustup channel has none. One action at a time on the machine, under a
   lock file. Cancelling is possible only before the command starts; a timeout per manager stops
   it and records it as interrupted, state unknown. An action a crash left running is marked
   interrupted at the next start and never retried by itself. Execution has its own runner: the
   scan's forces npm and uv offline and stops at 15 s.
9. No elevation in Phase 3. steward still never asks for administrator or root rights. Actions
   that need them (Chocolatey, apt, Program Files) are only planned, with the command to run.
10. Network and third-party code: an approved action runs a package manager that contacts its
    own configured registry, which steward neither reads nor controls, and runs code from the
    package and its dependencies while installing. steward's own HTTP rules do not change. Each
    action's disclosure says so before it runs: environment and user, the manager's absolute
    path, the exact command, the package with installed and target versions, the label and its
    reasons, the registry contact, that package code runs, how it is verified, the rollback or
    none, the timeout and what the audit history records.
11. The manual tests (M8's remaining part) stay at the end, with one exception: once 0.1.2
    carries the signing key, the next release, the first with Phase 3, is the update 0.1.2
    installs, so the updater's first real Windows updates run then.

Decided on 2026-12-18, before pass 2:

- Real runs use throwaway packages only: npm `semver` 7.6.3 on the Windows host (prefix
  `%APPDATA%\npm`, user rights) and under nvm's node 22 in Ubuntu-26.04; `pycowsay` 0.0.0.1
  through pipx with `six` injected; `cowsay` 6.0 through uv with `--with six`. Every setup
  install, action and cleanup needs its own yes to that exact command.
- The audit history keeps the exit code, the duration and, on failure only, one cleaned line:
  `CommandOutput::failure()`, the manager's first output line cut to 120 characters. The full
  output is shown live, each line cleaned, and never stored.
- Execution runs in the environment steward runs in (the Windows host, a Linux or macOS host,
  or the distro when steward runs inside WSL) and, from steward on Windows, in a running WSL
  distro through `wsl.exe`. Anything else stays recommended, with the reason. The planner
  takes these two facts (the local selector and whether steward runs on Windows) as input and
  stays pure.
- In a distro, and on Linux, the command runs under `/usr/bin/timeout --kill-after=30s <N>s`;
  steward's own timer at N + 60 s is the backstop (it kills `wsl.exe`, or the command's process
  group). A distro or a Linux host without `/usr/bin/timeout` is refused. macOS has no
  `timeout`: there steward's own timer at N kills the process group. On the Windows host a timeout kills the
  whole process tree with `%SystemRoot%\System32\taskkill.exe /T /F /PID <pid>` (npm.cmd runs
  cmd.exe, which runs node; killing cmd.exe alone leaves node running).
- The command runs off steward's console (`CREATE_NO_WINDOW`, or its own process group), so
  Ctrl+C reaches only steward. Ctrl+C before the command starts cancels (recorded
  `cancelled`); once started, steward ignores it and says that the action cannot be stopped
  and when its timeout ends it.
- The lock file (`actions.lock` in steward's data directory, never beside `--db`) covers
  actions only, one at a time per data directory; scans and checks keep working. A steward on
  Windows and one inside a WSL distro have separate data directories and do not share it.
  `steward apply` needs the answers behind the action from the last 24 hours (`steward plan`
  keeps using 7 days).
- No action starts while an action whose newest row is `interrupted` may still run: until its
  `started` time plus its manager's timeout plus 90 s. This covers a steward killed during the
  command, which kept running with the lock free, and `timeout`'s 30 s after its TERM. The
  refusal records nothing. It reads the history of the database in use only, so a steward
  started with another `--db` does not wait.
- States: `approved`, `cancelled`, `refused`, `started`, `verified`, `failed`, `interrupted`.
  Every approval ends with one of the last five, or stays open until recovery marks it
  `interrupted`. An insert onto an existing id is refused too, since `INSERT OR REPLACE`
  deletes without firing delete triggers.
- After an action only the environment it changed is scanned, and a WSL distro only when the
  host's list, read again right then, says it is running.
- After the yes the plan is made again; unless it gives the same command, nothing runs.
- A unix command (local or in a distro) that would run as root (`id -u` is 0) is refused, since
  steward runs actions only with user rights; on the Windows host an elevated console is not
  detected (`SECURITY.md`, "Known limitations").
- The yes is recorded against the action's id, which is the hash of item 6. A reinstall (item
  8) is a new action with its own id, offered after a verified update while the scan shows its
  target, at Level 2 only, and only when the registry's answer from the last 24 hours lists the
  old version and does not withdraw it; the user approves its id, never the original's.
- The execution environment is discovery's guard list without `npm_config_offline` and
  `UV_OFFLINE`, plus `UV_PYTHON_DOWNLOADS=never` (uv 0.13.17), so uv cannot download a Python
  from a host the disclosure never names.
- Pass 2 is not released by itself: the next release comes after pass 3.

Decided on 2026-12-18, before pass 3:

- The window's Actions page runs an action the plan prepared for approval. Review on a row shows
  its full disclosure (the text `steward plan <id>` and `steward apply` print, saying to press
  Approve and run where they name `steward apply`) and under it an
  in-window Approve and run button, with no system dialog: pressing it is the yes, recorded as
  "approved in the window" (a reinstall adds "; reinstall of action <id>", as the CLI does). It
  runs the same steward-app code as `steward apply` (`apply::approved`): the plan made again after
  the yes, from the settings and policy files as they are then, refused unless the same command;
  `apply::run`; a scan of the environment it changed; the reinstall a verified action offers. The
  output shows each cleaned line as it comes, the last 200 lines, never stored, with the elapsed
  seconds and, once the command started, when its timeout ends it at the latest. While an action
  runs the window refuses to close, Scan now, Check online (listing or sending), Delete all
  steward data, Install steward X and a second action; Approve and run is refused while a scan,
  an online check (listed or running), a deletion or an update install runs or is open. Cancel
  works until the command starts (recorded `cancelled`); afterwards the window says the command
  cannot be stopped and when its timeout ends it. Every such guard is one call into the window's
  model (`model::refused`), so each is unit-tested. `apply::approved` fails before the command's
  start, running nothing, for a busy lock, the wait for an interrupted command, a changed plan or
  invalid settings or policies; a failure after the start (a row that could not be recorded) says
  that the command may have run and that the history keeps it open until the next action's
  recovery. The window shows either as "Not completed" with the error. A verified action whose
  plan cannot be made again to look for its reinstall stays verified; the CLI and the window say
  that no reinstall is offered and why.
- The Policies page is read-only: the file's path, whether it exists, the strict parse error
  naming the file and the rule when it is invalid, every rule in precedence order with the
  actions it decides, the precedence explanation and the default level. Each action on the
  Actions page shows its policy decision and why. Nothing in the window writes `policies.json`;
  entering Actions or Policies reads it again, since it is edited by hand and nothing polls.
- The action history is a section of the Actions page: one line per run (an id recurs, so each
  approval starts a new run of its id), newest first, with its states in order, the exit code,
  the duration and the failure line, filtered by the environment selector and by the run's
  newest state (All, Verified, Failed, Interrupted, Refused, Cancelled, Open).
- The Overview's "Actions awaiting approval?" counts the actions and reinstalls prepared for
  approval in the selected environments, per environment, and opens Actions. It also names
  actions left open (running in another steward, or left by one that stopped; only while the
  window runs none of its own) and interrupted actions whose environment has not been scanned
  since (their state is unknown until the next scan). No new system notification of any kind.
- The window's run path is first tried on this PC in one sitting, after all headless work: the
  UI Automation script with `-AllowFocus` (no `-Dialogs`) and screenshots, on a copy of the pass-2
  database with a copy of its `policies.json`. The script lists every Approve and run control and
  never presses one.
- After pass 3: release 0.1.3 (asked again before the push to `main`), then the updater's first
  real Windows update with the per-user NSIS setup only (0.1.2 to 0.1.3 with `steward update`, and
  again with the window's Install steward 0.1.3). No MSI.

Decided on 2026-12-19, before pass 4 (Level 3, item 2), each revisable until 0.1.4 ships:

1. Where and what. Standing authorizations live in their own file, `authorizations.json` beside
   `policies.json` (`authorize::path`), not as Level 3 rules in `policies.json`: steward never
   rewrites the file edited by hand, and each authorization keeps a stable id for the history.
   An entry has `id` (12 lowercase hex digits, unique in the file; `steward authorization add`
   makes it from SHA-256 of the content), `created` and `expires` (RFC 3339 in UTC in exactly the form steward
   writes, so a date that does not exist cannot roll over; expires after created and at most 90 days later; 30 by default), `environment` (`host` or
   `wsl:<distro>`, never `docker-desktop*`), `manager` (npm, pipx or uv, the managers steward
   runs), an optional `package` (the manager's name check) and `labels` (`safe_to_update`,
   `security_update_recommended` or both; `update_with_caution` is refused as the higher risk;
   `add` defaults to Safe to update only). "At most a minor-version jump" is fixed, not a field:
   under the manager's scheme (npm SemVer, pipx and uv PEP 440) the target must be newer, not a
   pre-release, and not a new major version as `is_major` says (Cargo's caret rule, so a 0.y.z
   whose y changes is a major jump); what does not parse is not covered. An expired entry stays
   in the file and covers nothing; one whose `created` is ahead covers nothing yet. The file is
   parsed as strictly as `policies.json`: an error names the file and the entry, makes `plan`,
   `apply`, `maintain`, `authorization add|revoke` and the window's plan refuse, and `add` and
   `revoke` never rewrite a file they cannot parse. A missing file means no authorizations.
2. What Level 3 is: an action a policy prepared for approval (Level 2: executable, npm, pipx or
   uv, user rights, where steward runs) that an active authorization covers. Policies cap what
   may be prepared; an authorization only removes the per-action yes. A block, Level 0 or Level
   1 keeps an authorization from applying, and `"level": 3` in `policies.json` stays refused,
   pointing to `steward authorization add`. Reinstalls are never covered, nor an update whose
   very id already ran and was verified while the latest scan shows its old version (a reinstall
   or a change outside steward undid it, or no scan succeeded since): only `steward apply` runs
   it again. After the yes the
   plan made again must show the same authorization, id and text, on each action, so an entry
   edited under its id stops the run as a revoked one does. Level 3's own
   restrictions (a manager steward runs, user rights, executable) are code of their own, ahead of
   the planner's, so a later widening of Level 2 cannot widen Level 3. When several cover an
   action, the one with the smallest id names it, so the order of the file never decides.
3. Creating and revoking: from the CLI only, `steward authorization path|show|add|revoke`. `add`
   shows exactly what it grants and asks "Create this authorization?" on a terminal, or needs
   `--yes` (refused without a terminal; `--json` never asks). `revoke <id>` deletes the entry
   without asking, since it only takes permission away. The window only reads the file in this
   pass.
4. Starting maintenance: `steward maintain [--env ...] [--dry-run] [--yes]`, with the same `--env`
   default as `plan` and `apply`. It lists every covered action with its id, heading, label,
   exact command and authorization, and the covered ones it will not run with why (what
   `apply::prepare` refuses, such as answers older than 24 hours). `--dry-run` stops there,
   printing every action's full disclosure and what each authorization covers or why not, and
   writes nothing. Otherwise one yes for the list ("Run these N actions now?" on a terminal, or
   `--yes`; refused without a terminal, and with `--json` without `--yes`); then each action in
   plan order, one at a time, through `apply::approved`, its disclosure printed first: the plan
   made again must give the same command, and the same authorization must still cover it, or
   nothing runs and nothing is recorded. It stops at the first action that does not end verified
   (or an error) and lists the rest as not run. Ctrl+C sets the run's stop, then cancels the
   current action until its command starts; no further action starts. For each action
   `maintain::run_all` puts a new Cancel in the shared slot before it reads the stop, so a Ctrl+C
   after that read reaches the action about to run. No window button in this pass.
5. History: no schema change. The approval row's detail starts with the authorization (the
   stored detail is cut to 500 bytes): `authorized by <id> (<what it allows>); maintenance
   started on the terminal` or `... with --yes`. Creating and revoking are not recorded in the
   database: a hand-made entry could never be, so a creation log would be incomplete; the file's
   `created` and the approval rows are the record.
6. Window and notifications: read-only. Actions rows and disclosures name the authorization; the
   Policies page lists the authorizations with their state, their text and the actions each
   covers or why not (`authorize::scope`, which `steward authorization show|add` and
   `steward maintain --dry-run` print too, so an authorization that covers nothing says why);
   the Overview's "Actions awaiting approval?" says how many prepared actions an authorization
   covers. No new notification of any kind: nothing runs in the background.
7. Real runs: an authorization for a real run on this PC is created at the terminal on purpose,
   and every setup install, action and cleanup needs its own yes, with throwaway packages as
   before (npm `semver` 7.6.3 on the host; uv `cowsay` 6.0 in Ubuntu-26.04 from Windows). No test
   creates an authorization outside a temporary `--config` or passes a yes to `steward maintain`.
   The 0.1.4 release waits for those runs and its own release request. Changed on 2026-12-22: the
   release that ships it, 0.2.0, does not wait. It does nothing without an authorization created
   on purpose, and runs through `apply::approved`, which has had real runs. The runs stay open.
8. `steward data delete` keeps `authorizations.json`, as it keeps `policies.json`, and says so,
   naming the file, since it still lets `steward maintain` run what it covers.

## ADR-030: The redesigned window and its themes

Decided on 2026-12-22, after a design study with an interactive prototype. It replaces the layout
decided for the mockup in ADR-023: the environment selector moves from the sidebar to the header,
and sections of later phases are no longer shown until they are built.

1. The sidebar has Overview, Inventory, Changes and Health, then Updates, Actions and Policies,
   with Settings at its bottom. Machines and environments is no longer a page: an environment's
   row opens everything the page showed, and its volumes and checks besides.
2. The Overview starts with what asks for something instead of eight equal cards. The brief's
   questions keep their answers (`model::overview`), folded under the page. "Has performance
   regressed?" returns with performance history (Phase 4).
3. Preview online check on the Overview opens the list of what a check would send in one click.
   Sending stays a decision of its own, Send this list, with the same plan moved into the check.
4. An action's disclosure is a dialog. It shows every line of `actions::action_text`, taken apart
   into rows, with the command first; ADR-029's order holds for the rest. Approve and run, its
   guards and what is recorded are unchanged.
5. Twelve built-in themes, four light and eight dark, and one preferred theme for each mode, so
   `theme` (`system`, `light`, `dark`) keeps its meaning and older settings files work as they are.
   The community palettes are adapted: their colors are used for steward's roles.
6. Built-in themes never change. Changing a color makes a named copy in the settings file, so
   Delete all steward data and `--config` cover custom themes without another file.
7. `appearance` is read leniently, an exception to ADR-024: a wrong color must not put the window
   on defaults, stop it from saving or keep an online check from running, as an invalid settings
   file does. Nothing is dropped silently: the Appearance page names what it could not use, and an
   unreadable theme stays in the file. An unusable scalar is replaced by its default at the next
   save.
8. Contrast protection is always on. The theme keeps the colors that were chosen; only what is
   drawn changes, and the page says so.
9. No dependency was added. GPUI draws the controls, the color picker and the previews.

## ADR-031: Registered repositories (Phase 4)

Decided on 2026-12-22, before milestone 1 (repositories and their dependencies, offline). Items 1
to 10 are built; item 11 records what the same day decided for the later milestones.

1. A repository is read only after it was registered by name. steward never looks for
   repositories. Registrations live in `repositories.json` beside `config.json`, parsed strictly
   like `policies.json` (ADR-029 item 3): an ignored field could turn a professional repository
   into a personal one, so an unknown field and a field given twice are errors, and every error
   names the file and the entry's number. `steward repo add` and `remove` write the file
   atomically and never rewrite one they cannot parse. `steward data delete` keeps it and says so.
2. An entry has a `name` (unique without case), an `environment` (`host` or `wsl:<distro>`, never
   `docker-desktop*`), a `path` and a `kind`, `personal` or `professional`. There is no default
   kind: adding without one is refused, and so is a file without one. The same folder cannot be
   registered twice in one environment. On Windows `/mnt/d/code` of a distro and `D:\code` of the
   host are the same folder, and both can be registered only when both may be read or neither may, and
   when both have the same kind (ADR-032 item 5). When they differ in one of these, their paths are
   compared without case on every system, since a path that is never looked at can be written otherwise
   than on the disk.
3. A professional repository is not read until `read_offline` is `true` in its entry
   (`--read-offline` when adding). Until then steward does not even check that its folder exists.
   `read_offline` on a personal entry is an error, since it would say nothing. One function
   decides (`Repository::readable`). A professional folder inside a personal repository is
   left out when that one is read, since ADR-032 also when `read_offline` allows reading it by itself: it
   is not entered, and since a lock file can cover it too, only the packages that the other members ask
   for themselves are kept, not the indirect ones. A reading made
   without leaving it out is deleted. steward compares the text of the paths for this, since it does
   not look at the folder. The other way round, a personal repository inside a professional folder is
   read, because its own entry says so.
4. The folder must have `.git` at its top, which steward never opens, and its real path must be the
   registered one. A root, the home folder, a network path and a path through a link are refused at
   every reading. `steward repo add` resolves the path it is given and stores the real one.
5. Reading is offline and read-only. It has two steps: a listing of names, kinds and sizes, and
   then the files one pure function (`repo::select`) picks from it. It picks only `Cargo.toml`,
   `Cargo.lock`, `package.json`, `package-lock.json` and `pnpm-lock.yaml`, below size limits,
   never through a link, never in a nested repository, never in a folder item 3 withholds and never in
   hidden folders or folders of copies, build output and test data. Each file's real path is checked again right before it is
   opened. steward runs no package manager and nothing of the repository. In a WSL distro it runs
   its own fixed scripts through `wsl.exe`, only while the host's list, read right before, says the
   distro is running.
6. Repository contents are untrusted. The parsers are pure functions. A file that cannot be used is
   named with its reason and never stops the rest. Error texts never quote the file. Memory and time
   are bounded by fixed limits far above real projects, and the parsers run on a thread with a large
   stack, since `toml` reads deep nesting recursively.
7. What is stored is the last reading (schema 10): projects, members, and packages with version,
   requirement and origin. Since schema 11 also the npm scopes of the repository's own packages, and for
   each lock file whether it covers a folder that is not the repository's and which folders were not read
   (ADR-032 items 8 and 17). There is no history of readings, since the repository's own Git history
   has it. An export leaves out what no entry allows any more, and needs a valid file to know. The
   origin is a word, never the address, because addresses can carry tokens and private
   host names. A name, a version or a member's folder that is not a valid one is left out and
   counted, and a requirement with characters no plain range has is dropped. Removing the entry,
   changing its path or withdrawing the permission deletes the reading with the next `repo` command
   that opens the database.
8. A package counts as public only when its lock file says so: one of crates.io's two own sources in
   `Cargo.lock`, or an address on registry.npmjs.org that names this very package. For npm that is
   strong evidence and not proof: its documentation calls registry.npmjs.org in a lock file a stand-in
   for the registry that is configured, so a project that uses another registry can have such
   addresses. pnpm's lock file usually says nothing about the registry, so its packages are "registry
   not known". Only a recorded tarball address on registry.npmjs.org counts, and never for a key that
   names a registry, a tool or an address. Without a usable lock file nothing is public: a patch that
   replaces a crate can be in a file steward does not read, and a `package.json` names no registry.
9. steward resolves nothing itself. A project without a lock file shows what it declares, without
   versions.
10. Two parsers were added: `toml` (already in the tree) and `saphyr-parser`, an event reader, so
    that anchors, aliases and tags are refused before anything is built from them.
    `serde-saphyr` would have added about ten crates, and `yaml-rust2` builds the whole tree first.
11. For the later milestones of Phase 4:
    - Nothing about a repository is part of an online check unless the check names it, and a
      professional repository never adds a name to one (milestone 2).
    - Names from pnpm projects are sent only after confirming it for that repository.
    - A check asks the package registry about the direct public dependencies only, and OSV.dev about
      all public ones. ADR-040 adds the package a check names, and the crates that need it.
    - Configuration snapshots (milestone 4) may cover Git, Windows Terminal and PowerShell, WSL,
      editors, shell startup files, the macOS and Linux desktop, and any other text file the user
      registers. Its plan starts with how secrets are kept out.
    - Commands come first. Repositories, their updates and the diagnostics get their page in the
      window after milestone 3; milestones 4 and 5 bring their own.

## ADR-032: Repositories in the online check (Phase 4, milestone 2)

Decided and built on 2026-12-22. It completes item 11 of ADR-031 for milestone 2 and changes its items
2, 3 and 7 where they say so.

1. A repository takes part in an online check only when `steward check --repo <name>` names it, or since ADR-034
   the button for it on its own page in the window. A plain check cannot name one, nor can the window's Check
   online and Preview online check: `check::plan`, which they use, takes none, and `check::plan_with` takes
   what `dependencies::choose` returns. `--repo` alone asks about the repositories only, with `--env`
   about both. The list, the question, `--dry-run`, `--yes`, `--refresh` and `--json` are the ones of
   every check.
2. One function decides what of a repository may be sent, `dependencies::choose`, from
   `repositories.json` as it is at that moment and the stored reading. An invalid file is an error and
   nothing at all is sent, not even about an environment named beside the repository. Right before the
   first request the file is loaded again and compared with the one the list was made from. When it
   differs in anything nothing is sent, because the question "Send this?" can stay open for hours. The
   settings are compared the same way, since the list itself advises to exclude names there. `check::run` does
   both, from what `choose` kept, so no front end can leave it out.
3. Only a repository of `kind` `personal` can be sent. `Repository::readable` says what may be read and has
   no part in this. A personal repository whose folder lies inside a professional one is not sent either,
   although it may be read (ADR-031 item 3): a name that was sent cannot be taken back.
4. A professional folder is never a part of a personal repository, also when `read_offline` allows reading it.
   Reading the personal one leaves it out, so its packages never get into that reading, and a stored
   reading that has them is not used and is deleted. Before, `read_offline` made such a folder a part of
   the outer repository. The price is that a personal repository with a professional folder inside shows only
   the packages its other members ask for, not the indirect ones.
5. Two entries for one folder, seen from the host and from a distro, must have the same kind. A file that calls
   one folder personal and professional is invalid.
6. Sent are packages whose lock file names the public registry (ADR-031 item 8). These stay, each listed with
   its reason: git, a local folder, a download address, another registry, "registry not known", a project
   without a lock file, a private npm scope (item 8), what a folder that is not the repository's can need
   (item 17), a name or version its registry could not have, and names in `check.exclude`. When a name is sent for
   another lock file, also one of another repository of the same check, its line says which version or project
   stays, or that another use of the same version is sent.
7. pnpm's lock file does not name the registry. Every name from a pnpm project needs
   `"public_npm_registry": true` in the repository's entry, also where the lock file happens to record an
   address on registry.npmjs.org. It says nothing about npm projects, whose lock file has to prove it.
8. The private packages of an organization can be on npmjs.com, where their address looks like any other. So an
   npm package counts as private when its scope is the one of the repository's own packages: of any
   `package.json` in it, of a workspace or link in npm's lock file, or of a package from a local folder or
   another registry, since npm sets registries by scope. The scopes are stored with the reading, also when the
   repository uses no other package of them. A scope that is private in one registered repository is private in
   all: the readings of all of them count, named in the check or not. `"public_scopes": ["@me"]` in an entry says
   that a scope is public: this repository may have its packages sent, and being this one's own does not make
   it private for the others.
   When steward found a file that could name an own scope and did not read it, the scopes are not all known, and
   every scoped package of the whole repository stays unless `public_scopes` names its scope. That is so for any
   `package.json`, `package-lock.json` or `pnpm-lock.yaml` that was left out, for a folder in the cloud, for a
   limit on files or folders, for a professional folder inside, and for a folder that pnpm's lock file lists and
   steward did not read, or that npm's names in a way steward does not accept. It is not so for other folders
   steward never enters (ADR-031 item 5) and those more than 8 levels down, which most repositories have. The scope of a
   package from git or a download address says nothing: it is often a fork of a public one.
   A registry that serves packages without a scope too stands in for npm's own. Its scopes are not taken for
   private, because `@types` would then be private everywhere, and count as not all known. Each registry is
   judged by its own address. For another repository, scopes that are not known are only a warning in the list:
   holding back its scoped packages too would keep `@types` here as soon as one repository was not read.
9. Direct packages, those a member asks for itself, are asked about at crates.io's index or npm. Direct and
   indirect ones are asked about at OSV.dev: the locked version, and for a direct one also the version its
   label is about. npm's peer dependencies do not make a package direct.
   GitHub is not asked about them: npm would name a repository for most, and a check has 30 requests there. ADR-038 item 12 changes this for actions of GitHub Actions, and ADR-040 for one package that a check names.
   A package that several repositories use, or that is installed too, is one question.
10. "The newest version the requirement allows" is worked out per lock file, from the requirements of all members
    that use the locked version. As npm and pnpm do, steward takes the version the registry calls the latest when
    it is allowed and not older than the locked one, else the highest. For crates.io both are the same. A
    deprecated npm version counts only when there is no other, and a yanked crate never does. It is not known when a requirement is not a version range (`latest`, `workspace:`, an
    address), when the locked version is outside it, when the locked version is a pre-release without a
    newer release, or when the releases are older than the ones steward keeps. It is never guessed.
11. Ranges are read by `semver`, the crate Cargo itself uses. It was in `Cargo.lock` already, through GPUI, so it
    adds none. `core::range` translates npm's syntax into the same comparators (a version alone is exact, a
    space is "and", `||` is "or", `a - b`, `v1.2.3`, `~>`, missing parts filled in as npm does). An npm crate
    would have been a second implementation of the same comparison and several new packages. The tests are the
    tables of both documentations. The translation was also compared with npm's own `semver` 7.8.4 once: 69,930
    answers equal, none different, and 39 ranges with `>*` or `<*`, which allow nothing, called "not known". Which of two versions is newer stays `core::version`'s answer.
12. A registry's answer keeps up to 1,000 stable releases instead of 100 and says when older ones were left out
    (`older_left_out`): a project can require an old line of a package with many releases. The kept ones are the
    highest, so an allowed one among them is the right answer. Schema 11 deletes the stored answers of the five
    registries, since a "not modified" would keep the short lists, and the stored readings, since one without
    the facts of items 8 and 17 would let private names through.
13. The labels are those of ADR-021, unchanged. A direct package's label is about the newest allowed version when
    that is newer than the locked one, else about the newest of all, and the reasons say whether the manifest
    would have to change. A package only other packages need has no label: nobody asked for its versions.
14. A repository's packages never become actions. Their results have a type of their own
    (`updates::RepositoryUpdates`); `plan`, `apply` and `maintain` start from `updates::Updates`, which has none
    of them, and have no `--repo`. steward runs no package manager in a repository in this phase.
15. A check works from the stored reading and looks at no repository. The reading's time and age are always shown.
    From 24 hours on the list adds that the lock files may have changed and names the command that reads
    them again. Only the age decides: comparing file times would start commands in a distro.
16. A check still reads at most 40 advisory records, those of direct packages first, and says how many are left for
    the next one. The list says how long a registry takes when it is a minute or more.
17. A lock file lists what every folder it covers needs, and not for whom. A path dependency on a folder beside the
    repository, a workspace member that is another repository, or a local tarball can be a professional project.
    When a lock file covers one (`Project::covers_others`), or a folder of the repository whose `package.json` was
    not read (`Project::unread`), only the packages that a member steward read asks for itself are sent, and the
    others stay with that reason. That is more than necessary: a crate in `vendor/` keeps the indirect packages of
    its whole workspace here, and so does `path = ".."` those of `fuzz/`, since for Cargo every folder outside the
    lock file's own counts. Following the lock file's own graph would be exact, and can come when a project
    needs it. What a dependency from git or another registry needs is sent, since most of those are public
    projects; it is in "Known limitations".

## ADR-033: Environment diagnostics for registered repositories (Phase 4, milestone 3)

Decided and built on 2026-12-22. It adds to items 5 and 7 of ADR-031 what is opened and stored, and changes
nothing in ADR-032: nothing of this is ever sent.

1. steward also opens files that name the versions of tools: `rust-toolchain.toml`, `rust-toolchain`, `.nvmrc`,
   `.node-version` and `.tool-versions`. From files it opened already it now reads `rust-version` in `Cargo.toml`
   (inherited, it stands under the workspace's manifest), and `engines` and `packageManager` in `package.json`.
2. The old `rust-toolchain` without an ending is read, in its one-line form and as TOML. rustup still reads it, and where a
   folder has both files it takes the old one, so a steward that knew only the new one would compare with a file that
   does not count.
3. Of these files only a version, a version range or a name from a fixed list is kept (`stable`, `nightly-2026-12-01`,
   `lts/*`, `lts/jod`, `node`), and only for tools a scan looks for. They can hold a local folder, the hash of a download
   or any text. The rest is "not known" with a reason in steward's words. So is a toolchain whose name has a platform,
   since telling a platform from any other text would need rustup's lists.
4. These files never change what an online check sends or lists. `select` still decides alone what is opened, with a
   second set of limits for them, so they cannot push out a manifest. What is wrong with one is kept with its demand and
   never in `left_out`: lines there are part of the printed list and hold back every scoped npm package. With more than 400
   of them none is read. The nearest one counts, and one that is missing would make another look like it.
5. Not read: `devEngines` and `volta` in `package.json`, `.mise.toml`, `global.json`, the `go` line of `go.mod`, a yarn
   release in the repository, and files in folders above the repository, which rustup, nvm and mise also look at.
6. A scan also keeps which of the tools it found are on PATH and the names of those that were found and did not answer
   (`ScanReport::tool_search`). Before, a stored scan said neither, so a comparison would have called a tool missing
   that was there and did not answer. In a scan made before that, or one that could not look for tools, everything is
   "not known"; nothing is guessed from it.
7. Schema 12 adds the column for item 6 and the table for item 8, and keeps the stored readings. What an older reading
   does not say reads as "not known: read the repository again". Deleting them, as schema 11 did, would also have
   deleted what they say about private npm scopes, which holds back packages in the checks of all other
   repositories (ADR-032 item 8), until every repository was read again.
8. A repository's finding can be marked as expected. The marks are kept with the repository's reading and not with an
   environment, since an environment that was never scanned has no row. The database deletes them with the reading: when the
   repository is removed or moved, or may not be read any more. A new reading keeps them.
9. `steward health --repo <name>` compares the last reading with the latest stored scan of the environment the
   repository's entry names, and shows when both were made. A repository in a distro is compared with that distro, never
   with Windows. It starts nothing, looks at no repository and contacts nothing. `steward health` alone is unchanged.
10. It says "found", never "installed" or "missing". A scan looks on PATH and in the usual folders of version managers, in
    Windows only on PATH. No finding is a warning: what an override, a shell's setup or a version manager does in the
    project's folder is not seen, so steward is never certain that something is broken.
    - Notice: nothing that was found fits, nothing was found, `rust-version` is newer than what the toolchain file gives, or
      each demand of one folder fits something and nothing fits all of them.
    - Info: one that fits was found and another comes first on PATH; none is on PATH, not all fit, and no version file says
      which one a version manager picks (for npm, pnpm and yarn the one for Node counts, since they come with it); rustup
      does not have the toolchain, which it installs by itself at the next build unless that is turned off; rustup has one
      that fits and it is not the default; rustup and another Rust that comes first on PATH were found and only one of them
      fits; the version is one that Corepack, pnpm, yarn, Volta, asdf, mise or pyenv can pick inside the project, while a
      scan runs outside of it.
    - Not known, and not a finding: no scan, a part of it that failed, a tool that did not answer, a version that cannot be
      compared, and names whose version is not known offline (`lts/*`, `node`, and `stable` without rustup).
11. There is at most one finding for each tool, with a line for each demand, the ones that fit too, and then what was found.
    So `engines` and `.nvmrc` stand together. Everything that fits prints nothing.
12. When rustup was found, demands for Rust are compared with rustup: a toolchain by its name, and `rust-version` with the
    toolchain file nearest to its folder, without one with the default toolchain. `stable` that is 1.100.1 is not the
    toolchain `1.100.1`, and rustup would install that one. `rust-version` is a least version, not a requirement of Cargo's
    (`^1.85` would refuse 2.0). When another Rust comes first on PATH, both are asked: when both fit nothing is printed,
    when one does that is one info, and when none does it is what rustup says. Which one runs is not claimed: only rustup
    reads a toolchain file, and a shell's setup usually puts it first, which a scan does not see. Two earlier versions of
    this rule tried to say it and were wrong in one case or another. Without rustup the compilers are compared.
13. Packages in several versions, and tools that other registered repositories of the environment pin to other versions, are
    information and not findings: one line each, and `steward repo show NAME --duplicates` for the packages. They cannot be
    marked as expected, since a mark would keep the name of another repository after that one was removed or withdrawn. Only
    toolchain files, version files and `packageManager` count as pinned: one version can fit two ranges.

## ADR-034: The window's Repositories page (Phase 4, milestone 3b)

Decided and built on 2026-12-22. It completes item 11 of ADR-031 for the first three milestones and changes item 1 of
ADR-032. The page shows what `steward repo`, `steward updates --repo` and `steward health --repo` show.

1. Repositories is the last entry of the sidebar's Workspace, beside Health: it says how things are. Its number counts the
   open findings of the repositories the environment selector shows, and the Overview gets one row in Review when there is
   one. A security update of a package is told in the repository's row on the page and does not count there. Packages behind
   their newest version, in several versions or not asked about are only told in the opened repository: a healthy project
   stays quiet.
2. The page and the commands use the same functions. What only the command line had, its counts, its words and which finding
   a mark is about, moved into `steward-app` and `steward-core`.
3. Adding and removing a repository stays on the command line, and the page names the commands. Whether a folder is
   personal decides what can be sent, so it is said where it is read and written whole.
4. Opening the page reads no repository, contacts nothing and writes nothing. The window opens the database without
   deleting the readings that no entry allows any more, which the commands do, so `Repositories::last` itself gives none of
   them out. They are deleted by the next Read or `repo` command.
5. A repository opens as a page of its own with three parts, Findings, Updates and Packages, and not as a dialog or a
   fold: the packages need a list that draws only what shows, with a search of its own, and a list of ten repositories has to
   stay a list.
6. `repositories.json` is read again on entering the page. An invalid file is an error of this page alone. The other pages,
   the sidebar's number and the Overview say nothing about repositories then.
7. The findings are read after everything else the window shows, so the start does not wait for them. The updates are judged
   only with the page open, for each repository by itself, since `dependencies::choose` fails for all it is asked about
   when one was not read. The packages are kept in memory only for the repository that is open.
8. Read is `steward repo scan` for one repository, on a thread of its own, and starts no stopped distro. A reading
   that fails stores nothing and says why on every page, as a failed scan does. It runs alone, as a scan does: not during a scan, a check or its open
   list, a deletion, an action or an update of steward, and none of those starts while it reads. The window can be closed
   meanwhile, since a reading is stored in one step at its end.
9. Mark as expected and its Undo are about the entry and the finding that were shown. When `repositories.json` has another
   entry by then, or the comparison gives another finding, nothing is marked.
10. The window may ask online about one personal repository, with a button on that repository's page. The list, Cancel, Send
    this list and Stop check are the ones of every check, and no environment is part of it. A professional repository has no such
    button, nor has a personal one inside a professional folder; the page says why. The list is made with the settings as their
    file has them, not with those in the window's memory, and `check::run` compares both files before the first request.
11. After it there is no system notification and no banner, and the banner of the last check of environments stays. A
    notification can be read by whoever sees the screen, and nobody asked for the names of projects or their packages there.
    What came of the check is on the repository's page.
12. A package of a repository leads to no action: its evidence looks for none in the plan, and its results have a type that
    the planner does not take (ADR-032 item 14).

## ADR-035: Configuration snapshots (Phase 4, milestone 4)

Decided on 2026-12-23, before it was built. It completes item 11 of ADR-031 for milestone 4. The brief also asks for restoring, synchronizing, checking
and proposing changes to configuration files; none of it is part of this milestone.

1. A file is registered by its path, one by one, in `files.json`, parsed strictly like `repositories.json`. steward never looks for
   configuration files, reads one only on request, and never writes to one. There is no list of kinds: Git, terminals, WSL, editors,
   shells, the desktop and any other text file are all just files. The commands are under `steward file`, since
   `steward config` is about steward's own settings.
2. An entry has no personal or professional mark, unlike a repository. Nothing about these files is ever sent, and registering one
   file by its path is the permission to read it; a mark that changes nothing would only look like a protection. But a file inside a
   repository that is registered as professional and may not be read is refused, because steward promised not to look there.
3. Secrets are kept out before anything else happens. The filter is pure, and `Filtered`, a type only it can make, is what the store
   takes and what is shown, compared and exported.
4. In shell files every assigned value is left out unless its name or its form is known to be harmless, because tokens live there
   under any name. In other files only what looks like a secret is, by its name or its form: a window manager's file is almost only
   assignments, and a snapshot of gaps would be useless. Going from strict to loose later is cheap; the other way the values are stored already.
5. Behind a name that says secret the whole rest of the line goes, not only the value. So no quoting has to be understood to get a line right, and
   where a value goes on is the only thing that needs a lexer. An earlier version guessed the end of a value from the value alone; a review
   showed that it lost whole files and, after that, ended too early. The lexer replaced it, and reads a file once from its start, since a
   string can have begun further up. Without an end the rest of the file goes.
6. One mark stands for everything left out: no length, no first letters, not whether two are equal. No hash is kept either, so
   steward cannot say whether such a value changed, and says that it cannot. A hash of a short password can be guessed back.
7. The filter will get better and old snapshots will not. It runs again on everything that comes out of the store, and
   every `file` command writes again what it would change today. A name that is refused today hides and deletes the snapshots of
   its file. A `files.json` that is missing deletes nothing: snapshots cannot be made again.
8. Files that usually hold secrets are refused by name, as typed and behind a link. A file that is mostly secrets is refused whole.
9. A link is followed once, when the file is registered, and its real path stored, as for repositories (ADR-031 item 4). A link that is changed later is not
   followed; that keeps a changed link from leading steward to a file nobody named.
10. Schema 13 keeps up to 50 snapshots of each file (`history.snapshots_per_file`). An unchanged file makes none, so they are 50
    different versions.
11. `secure_delete` is on for every connection, and deleting a snapshot empties the write-ahead log. `steward file remove` says when another
    steward made that impossible. What the disk, backups and exports still hold is out of reach, and the docs say so.
12. The diff is steward's own code. The crate `similar` (Apache-2.0, no dependencies, maintained) would have done, but about 100 lines, checked against
    a plain table of the longest common subsequence, need no version to follow.
13. The other commands do not read `files.json`, so an invalid one is an error of the `file` commands and the export only.
14. The window has a page of its own, Config files, last in the sidebar's Workspace. It has no number there and no row on the Overview: a changed
    configuration file asks for nothing, and steward does not know that one changed before somebody asks. Opening the page reads no registered
    file. Adding and removing stay commands, as for repositories (ADR-034 item 3).

## ADR-036: Performance history (Phase 4, milestone 5)

Decided on 2026-12-23, before it was built. The brief (section 10) also asks for start-up times, memory and CPU of programs, build and
boot times and controlled benchmarks; none of it is part of this milestone. steward measures nothing new, runs nothing in the background,
and says only what past scans already show.

1. What is kept of a scan: how long it took, each part with its time and its number of items, free space and size of the disks, the
   size of a distro's disk file, and what these can be compared by. It is stored with the scan, in the same transaction, and only then.
2. Two pairs of sides. The newest five values against the ones before them, for times all of them, for disks the five before. And for times
   the values with the system version directly before the newest change of it against those since. A new version of steward is never a side: it may look at
   other things, and steward would report its own growth as the computer's.
3. One value a day, the one of the day's last scan. Scans close together share the same conditions. The value was measured, it is no
   average. Days are UTC days, as everywhere in steward. The order is the one the scans were stored in, and the day only a label, so a scan
   with a wrong clock hides no other day than the one it names. If that day has a scan already, the later one takes its place.
4. A version, a registration or hardware that a scan does not say is equal to nothing, not even to another one it does not say. A processor that
   never names itself is told by its threads and the memory, which is counted in whole GiB. Times are compared within one version of steward, one hardware, one registration of a distro, and only
   among scans that all had to start the distro or all did not, and in which the same parts ran to their end. Counts need the same steward and registration.
   Free space needs the same registration and total size, the disk file the same registration; neither depends on who measured it. Scans from before schema
   14 do not say who made them, on what, or which registration they saw: the scan that comes next overwrites all three.
5. A part that ran into a time limit has no value, and neither has the whole scan then. `tools` is available also when one of its programs
   did; only its detail says so. A gap is shown as one and never counted as zero.
6. "Likely regression" needs five values on each side, all of the newer ones above all of the older ones, more than twice the median, and two seconds
   more. From six values on a side one in five may be far off. The rule is strict because real scans swing with nothing wrong: 3.6 s on one day and 5.4 s
   on the next, and with other work on the computer the same scans took 5.1 to 8.8 s instead of about 4, in a distro 9.1 to 12.3 s instead of 5.7. A first
   limit of half as much again and one second called five such scans after quiet ones a regression, taken as if each were a day. Medians more than that apart are "Unclear" when they do not reach the
   strict limit or when the values overlap, and the sentence says which. The margin is thin: against scans of other days the busy ones took 1.9 times as long. Of all choices of five busy scans
   after the quiet ones of the same day, 2.3 % pass the limit in the distro with the whole scan or a part, and none on Windows; single busy scans took up to 3.7 times as long. No limit is safe against a computer that is busy at every scan for days.
7. When a part lists clearly more or fewer items on one side (ten, and more than a quarter), no time is judged: the scans did other work.
   One rule for all
   times, though not every part depends on every other. It rather says nothing.
8. Free space and the disk file are exact, so they need only a direction, all of the newest five on one side of the five before, and one percent. "Fills up at this
   pace" is the one projection: the space went down at every one of the last four steps, and at the slowest of them the disk would be full within 90 days, however small
   the percentage. A single day without a loss silences it. Two earlier versions of this rule took a large step for a pace.
9. Counts are told and never judged. What came and went is on the Changes page.
10. No sentence names a cause. What the numbers cannot say stands under every list: what else ran, a computer that had just started, that
    the times are steward's own.
11. Among the newest values a lasting change stops being called one when enough of the earlier values are like it; it is the usual level then. What is said of a
    new system version stays until the next one, on the page and in the command and not on the Overview. Looking for the best place to split the
    values would keep it longer, and would try so many comparisons that chance finds one.
12. Schema 14. The values stay as long as the scan, then those of each day's last scan for 1,825 days with a scan, about five years. Because only the last
    scan of a day counts, thinning changes no judgement. About 0.8 KB for each kept scan. No foreign key: retention deletes scans and must not reach the history.
    Filled once from the scans that are stored; a damaged one is left out. They are read before the migration's transaction, since SQLite writes nothing more in one
    that met a damaged page, and again when another steward stored a scan meanwhile.
13. `steward performance`, since `steward history` shows maintenance actions. Without a value it lists all, with one it shows that one day by day.
14. The window has a page of its own, Performance, after Health. The Overview gets one row while there is a likely regression or a disk that fills up, by the newest values, and its question
    "Has performance regressed?" back (ADR-030 item 2), which only times answer. Not under Health: its findings are about the newest scan and can be marked as expected.
15. Nothing of it is ever sent. It is part of the export, and deleting the data deletes it.

## ADR-037: More ecosystems for registered repositories (Phase 4, milestone 6)

Decided on 2026-12-24, before it was built. It completes ADR-031 and ADR-032 for Go, Yarn and Python; GitHub Actions and Docker files are a milestone
of their own, 6b, since they need rules of their own for what a version is. The rules of both records hold as they are: only registered folders and listed file names, nothing of a
repository runs, no address and no token is stored, and only `dependencies::choose` decides what a check may send.

1. There are two kinds of lock file, and the kind is a property of the manager (`dependencies::confirmation`), never of one package. One kind names the registry of each package: then only what
   it names as the public one is sent, and nothing in the repository's entry changes that. The other kind cannot name it: then nothing of the project is sent without a confirmation in
   the entry, also where an address in it looks public. For each file there is one form that counts, and everything else stays, also a form nobody has seen yet.
2. Go is of the second kind. Nothing in `go.mod`, `go.sum` or `go.work` says whether a module is public; the patterns for private ones are in the environment of whoever builds it, which steward does not read.
   The confirmation is `"public_go_modules": true`. A module's path often is the address of a repository, so a private one says more than the name of an npm package does. The go command sends every path to the same proxy
   by default, unless `GOPRIVATE` excludes it.
3. Three things stay in spite of the confirmation. The owner of the repository's own modules counts as private, as an npm scope does (ADR-032 item 8): on github.com, gitlab.com and bitbucket.org the first two parts of a path, on any other host
   the whole host, since whoever has it has all of it. The owner of a module that a local folder replaces counts the same. The owners are kept beside the npm scopes in `own_scopes`, are private for every other registered repository too, and `public_scopes`
   frees one (`"github.com/me"`). When a `go.mod` or `go.work` was not read, or a `go.work` uses a folder that was not, not all owners are known and every module stays whose owner
   `public_scopes` does not name: any of them can be the one in that folder. This is told apart from npm scopes that are not all known (`module_owners_unknown`), so that a file of one ecosystem holds back nothing of the other.
4. A module on the left of a `replace` in its own `go.mod` or workspace stays, whatever version the line names, since one that is not written in full can mean the required one. What stands on its right is never a package: the version that is required is not what is built, and the right side can be a private fork. In a workspace the `replace` lines of all its modules and of
   `go.work` count for each of them, and so do the folders outside the repository they lead to (ADR-032 item 17).
5. A `require` line gives a least version, kept as `>=v1.2.3`. A newer version of the same path fits by Go's own rule, so the newest allowed one is what the proxy calls the latest. When an `exclude` line of the project or its workspace rules out any version of the module, the requirement is `>=v1.2.3, some excluded` and
   nothing newer is recommended: the label is "Insufficient information". The proxy names only the latest version, and keeping and comparing the excluded ones went wrong three times for a line that hardly any project has. A new major version has another path and is not seen, as in ADR-022.
   Without `// indirect` the project asks for a module itself, and so it does for the module of a `tool` line. A `go.mod` for a Go before 1.17 does not list everything other modules need, and the reading says so.
6. `go.sum` is not read. It lists versions that are not used and proves nothing.
7. Schema 15 changes no table. An earlier steward cannot read a reading with a new manager, and now says "upgrade steward" instead of an error about JSON. Readings that are stored already know no owner of a Go module, and do not say so. A reading now has the number of
   the reader that made it (`repo::READER`), which counts up when a reader learns to see owners. While the reading of any registered repository is older, no package with an owner is sent for any repository, unless `public_scopes` of the checked one names the owner. The reason names the command that reads that one
   again, and the one that forgets a repository that is gone. A warning is not enough here, unlike for a repository that was never read (ADR-032 item 8): that one is a state that can last, this one ends with a command. Deleting old readings, as schema 11 did, would lose the npm scopes they know.
8. A `go.mod` or `go.work` that Go would refuse is not read: a word it does not know, two `module` lines, a line of another shape. A file in the middle of a merge names two owners, and nobody can say which one counts.
9. At most 800 files are read in a repository, 400 before, since there are more names now.
10. A `go.mod` or `go.work` with more than 2,000 `replace` lines is not read, so that no file can make the reader compare everything with everything.
11. Yarn's lock file has two formats with one name, and they are of different kinds, so they are two managers in steward (`YarnClassic` and `Yarn`). Yarn 1 writes the address of each package. It counts as public when it is on registry.yarnpkg.com, which Yarn's
    own source calls another name of npm's registry, or on registry.npmjs.org, and names this very package, and when the project asks a registry for it and not an address, a folder or Git. An offline mirror writes no address, and nothing makes up for that.
12. Yarn 2 to 4 write `name@npm:1.2.3`, which stands for whatever registry `.yarnrc.yml` names. steward never opens that file, since it can hold a token. So these projects need `public_npm_registry`, as those of pnpm do: it is the same statement about the same registry. Exactly this form counts, with a version and nothing behind it. When `resolutions` or a catalog changed the key a member's dependency has, and the lock file has one package only under that name, it is what the member asks for. A `patch:` counts as the package it patches. Formats 4 to 10 are read. Yarn 6, a preview, writes JSON that still changes, and is named as a format steward does not read.
13. Yarn 1 does not write down which folders its lock file covers. steward takes them from `workspaces` in the `package.json` beside it, and follows what they and `resolutions` ask for through the lock file. When a line is not reached, somebody is missing:
    then the npm scopes are not all known, and what no member asks for stays (ADR-032 items 8 and 17).
    The scopes are not all known either when a lock file of Yarn names a folder whose package can have another name: a `link:` of Yarn 1, and any folder of Yarn 2 and later. Where a registry was asked and the address is not npm's, it is another registry and its scopes are private, whatever the address looks like.
14. Of Python's files steward reads `uv.lock`, `poetry.lock` and `pylock.toml`, and `pyproject.toml` for what a project asks for itself, by the standard's tables, uv's and Poetry's. Not `Pipfile.lock`, `pdm.lock` and `requirements.txt`: the last one proves nothing, can hold
    addresses with passwords, and includes other files. Only the exact name `pylock.toml` is read, not `pylock.<name>.toml`. Names are kept as PyPI compares them (`Typing_Extensions` is `typing-extensions`), in lock files and manifests alike, so that both mean the same package.
15. `uv.lock` and `pylock.toml` are of the first kind. uv writes the index of every package, and only `https://pypi.org/simple` counts, together with files that are all on files.pythonhosted.org. `pylock.toml` may leave the index out, and then the package stays. This is strong evidence and no proof, as with npm (ADR-031 item 8):
    uv writes PyPI's addresses also when a proxy index answers in its place. The rule is one for the whole repository: when any `pyproject.toml` steward finds in it sets one, one was not read or could be in what was left out, there is a `uv.toml`, or no `pyproject.toml` is beside the lock file, no package of these two files counts as public, and the list says so. Rules by folder were wrong twice, since uv also reads the setting of folders above and can write a `pylock.toml` anywhere. steward looks only for the name `uv.toml` and never opens it, since it can hold passwords. In the settings of the user, in the environment, above the registered folder and in folders steward does not search an index is not seen.
16. `poetry.lock` is of the second kind. Poetry writes a source only for another index, so its silence means PyPI or what stands in for it. The confirmation is `"public_pypi": true`. With it a package without a source is sent, and one with any source stays, also when that source is PyPI's own address.
17. Python has no scopes and no owners: nothing in a name says whose it is. A private package that was published nowhere has another index, a folder or an address in the lock file, and stays by that.
18. Python's requirements are read by `core::specifiers`: PEP 440's specifiers and Poetry's `^`, `~`, `||` and a version alone, in about 200 lines instead of a crate. Neither kind is valid as the other. The specifiers were compared once with `packaging` 26.0, the reference: 896 requirements with 108 versions, no answer different. A pre-release counts only when the requirement names one. Where a lock file has a package in several versions for different
    Pythons, each version gets the requirements that allow it. What a newer version needs from Python itself is not looked at, as with Rust: a package locked for an older Python can be told of a version that one cannot use. Neither are uv's `constraint-dependencies` and `override-dependencies`: they are in the lock file, but nobody asks for a package by them.
19. Folders named `site-packages` are skipped, as `node_modules` is: installed packages bring lock files of their own.
20. Two lock files in one folder are two projects, each with its manager's name. steward does not say which one the project uses, and never judges a package of one by the other.
21. A file whose name differs only in capitals from one that names packages, such as `PyProject.toml`, is named as left out and not read. Windows, macOS and WSL on a drive of Windows open it for the usual name, so it can hold what steward would have to know: an own scope, an owner, an index. It counts like any file that was not read. On a disk that tells capitals apart it so holds packages back without need, which is rare.

## ADR-038: GitHub Actions and Docker files of registered repositories (Phase 4, milestone 6b)

Decided on 2026-12-24, before it was built. It completes ADR-031, ADR-032 and ADR-037, whose rules hold as they are: only registered folders and listed names,
nothing of a repository runs, no address and no token is stored, and only `dependencies::choose` decides what a check may send.

The files:

1. steward reads the workflows, which are `*.yml` and `*.yaml` directly in `.github/workflows` at the top of a repository, where GitHub looks for them, and `action.yml` and `action.yaml`, since an action of the repository's own uses others.
   `.github` is the one hidden folder steward enters, and of what is in it only the workflows and what is below `.github/actions` are looked at. Of these folders only the files named here are opened: a `package.json` there stays unread, as in any hidden folder.
2. What stands behind the `@` of an action, a tag, a branch or a commit, is no version. It is kept as `Package::reference`, and the version stays "not known". A comment behind a commit (`# v7`) proves nothing and is not kept.
   The path of an action inside its repository is not kept either: `github/codeql-action/init` and `/analyze` are one package, as they are for OSV.dev and in GitHub's advisories.
3. Only the documented places are read: `jobs.<id>.uses`, `jobs.<id>.steps[].uses` and `runs.steps[].uses`. An input can be called `uses` too. What GitHub does not document, and what is only known when it runs (`${{ }}`), is counted, and so are actions of the repository's own that steward read no file of.
4. All of it is one project in the top folder. Its members are the files that name an action, not folders. There is none when no file names one.
5. These files say nothing about whose packages are in a repository. So they have limits of their own (400 files, 4 MiB together, 1 MiB each), as those with versions of tools have, and nothing that is wrong with such a file holds back a package.
6. GitHub's documentation allows anchors and aliases in workflows. They are read as copies, up to about 8 MiB for one file, since aliases of aliases double with every line. Tags stay refused, and the files package managers write are read as strictly as before.
7. GitHub's lock file `.github/workflows/actions.lock` (since 2026-10-28) says which commit a tag stands for. steward names it and does not read it: no repository it was built for has one, and its format is still called v0.0.3. It does not say whether an action is public.
8. An action has the owner a Go module on github.com has: `github.com/me` for `me/tool`. So the rules of ADR-037 item 3 hold for it, and an owner that is private for modules is for actions.
9. Schema 16 changes no table. An earlier steward cannot read a reading with the new manager, and now says "upgrade steward".
10. Unity's `Library/PackageCache` is skipped, and no other folder named `Library`: Unity fills it with the packages it downloads, and each showed up as an npm project without a lock file.

The online check:

11. No file proves that an action is public: a workflow can use one of a private repository when that one's settings allow it, and it looks like any other. So actions are of the second kind (ADR-037 item 1), and nothing is sent without
    `"public_github_actions": true` in the repository's entry. That holds for `actions/checkout` too: one rule, and no list of owners that could be wrong on a GitHub Enterprise Server. With it the name `owner/repository` is sent, and never the path behind it, the tag, branch or commit, or the file.
    steward knows the owner of a repository's own actions only from its Go modules (item 8). Without any, the confirmation speaks for them too.
12. GitHub is asked for the tags of an action's repository, one question for each. This changes ADR-032 item 9, which kept GitHub out of a repository's packages: it is the only source, and the names are repositories. A check still makes at most 30 requests to GitHub, for these tags and for release notes together. The tags come first and get about 20 of them: with more actions than that, and one check a day, no release would ever be asked for. What was never asked comes first in the next check.
13. Only a tag with three numbers is a version. What a file names is the highest version on the same commit: `v4` can be v4.4.0 today, and a commit is what the tags say it is. A branch, a commit without a version and a tag that is gone are "not known". Where `actions.lock` is there, a tag is not known either, since that file decides.
    The newest version is the highest one GitHub lists that is no pre-release. Its date is that of the release with the same name; without one the label is "Insufficient information" (ADR-021 rule 5).
14. GitHub gives 100 tags at once, and does not say in which order. In every answer seen the highest came first. With 100 of them only what was found counts: a tag, a commit or a newer version that is there. That something is not there means "not known".
15. OSV.dev lists advisories for actions and cannot compare their versions: asked about tj-actions/changed-files 45.0.7, which its own record covers, it answers that there is nothing (tried on 2026-12-24, with every way to write the version). So steward asks by name alone and compares the ranges of the records itself, as the OSV schema describes. That is the one exception to ADR-021's rule that steward evaluates no ranges.
    A range without an end takes the bound GitHub writes beside it (`last_known_affected_version_range`), or every later version of github/codeql-action would look covered. A record that is older than OSV.dev's list says, or that steward cannot read whole, makes it "not known". An advisory about a tag that moves (`["1"]`) does not say which commit it was, so it is "not known" for whoever uses that tag.
16. OSV.dev is asked about an action only after GitHub has answered, without an account, under exactly the name the file has. A private or mistyped name so never reaches it. It also tells capitals apart (`azure/setup-kubectl` lists nothing, `Azure/setup-kubectl` one advisory), and a renamed repository can have its advisories under either name: under another name its silence would mean nothing. Without GitHub, in an answer or in the settings, advisories are "not known".
17. An action's reference allows one version. So the label is always about the newest one, and the reason says that the files would have to change. steward changes none.

Container images:

18. steward reads `Dockerfile` and `*.Dockerfile`, which Docker's documentation calls the common convention, also below `.github/actions`, and the four names Compose looks for: `compose.yaml`, `compose.yml`, `docker-compose.yaml` and `docker-compose.yml`. Images also stand in
    workflows (`container`, `services` and steps with `docker://`) and in an action's `runs.image`. All of them are one project in the top folder, as the actions are, with the files as its members and the limits of item 5, in which workflows and action files come first.
19. Images are only listed. No file says whether one is public: a name without a registry is Docker Hub's or that of a mirror the Docker service has, and one on a public registry can be private. Docker's documentation says that most endpoints of Docker Hub need a login and describes no way to list tags without one,
    its terms allow automated access only in documented ways, and OSV.dev does not know images. So there is no source, no confirmation field that would do nothing, and nothing about an image is ever sent. Docker Hub can become a source with a record of its own.
20. A tag and a digest are no versions and are kept as the reference. Without either Docker takes `latest`, and so does the list.
21. A name can begin with the host of a registry, and that can be private. Only six that anybody can use stay in the name: `gcr.io`, `ghcr.io`, `mcr.microsoft.com`, `public.ecr.aws`, `quay.io` and `registry.k8s.io`. Any other host is dropped, and "another registry" stays. The first part of a name is a host when it has a dot, a colon or
    a capital or is `localhost`, as in Docker's own code (`distribution/reference`). A name with a dot or a colon in any part behind that is only counted, since it can be a second host. That leaves out a few public ones, such as `gcr.io/google.com/...` and names like `me/node.js`. Looking at single parts of the path was wrong twice.
22. A Dockerfile is read as BuildKit's parser reads it: comments, directives, continued lines, stages by name without case and by number, and heredocs, whose text is no instruction. Images are what `FROM`, `COPY --from`, `RUN --mount` with `from` and `# syntax=` name. An `ARG` before the first `FROM` gives its default, which a build can replace;
    without one the name is not known and is counted. A build can also put a folder or another image in the place of a name (`--build-context`, `additional_contexts` in a Compose file); the list shows what the Dockerfile names.
23. In a Compose file `image` beside `build` is the name of what is built, and is left out. `${X:-y}` gives `y`, and a variable without a default is not known: its value can be in `.env`, which can hold passwords and is never opened. Files named under `include` and `extends` are not followed.

## ADR-039: Phase 5, and no scan by itself

Decided on 2026-12-24, and items 1 to 3 and 8 on 2026-12-25, after a scheduled scan was built and tried. The brief names four topics for Phase 5: scheduling, optional AI, software alternatives and migration planning.

1. The user starts every scan, in the terminal or in the window, which scans when it is opened only if the setting `scan_on_launch` says so. steward makes no entry in a scheduler, no autostart and no service, on Windows, Linux or macOS.
2. A version was built in which the system's own scheduler (Task Scheduler, a systemd user timer, a launchd agent) started one scan a day, after a yes to the whole text of the entry. On Windows 11 the scan did what it should and opened no terminal. But four
   seconds after `steward.exe`, which is not signed, had created the entry, Microsoft Defender reported it as `Behavior:Win32/Persistence.A!ml`, a severe threat, and moved it to quarantine (`PROGRESS.md`). A feature for convenience must not cost somebody their steward. Not taken: another way to create the entry until Defender is
   silent, which would be a way around a protection; an exception in Defender, which steward must not ask for; an entry the user creates from a file steward writes; and a signature, which needs a license and an account (`RELEASING.md`, "Signing") and does not promise that Defender is silent.
3. Scheduled online checks and scheduled maintenance need the same entry, so neither is planned any more.
4. What is left, in this order: migration plans for one dependency of a registered repository, then a language model that explains (tried and not built: ADR-041). The plans come first: they need no provider and no consent, and they collect the texts
   that are worth a summary, the release notes of all versions of a step.
5. Software alternatives are dropped as a topic. 22 sources were looked at on 2026-12-24. No free one without an account that a program may use has evidence for alternatives to applications or command line tools, only votes and opinions, and nobody measures them.
   What has evidence is that a library is given up (RustSec's unmaintained advisories, the messages of npm and Go, PyPI's status). It becomes part of the migration plans.
6. Changed by ADR-041, which has no model. The model is a local one first, behind an address on the computer itself. It gets public release notes, the name of a package and two versions. The details belong to that milestone, with everything about providers looked up again.
7. The rule that commits name no assistant is about who wrote the code. A feature with a language model is named by what it does.
8. One part of the scheduled scan stays, since it holds for every scan: the list of WSL distros is read again right before each distro, and the same rule decides once more. One that stopped meanwhile would be started by `wsl.exe`.

## ADR-040: A migration plan for one dependency (Phase 5, milestone 3)

Decided on 2026-12-25, before it was built. It changes item 9 of ADR-032 and item 11 of ADR-031 for one package that somebody names, and nothing else about what a check sends.
`steward explain --repo` says what is newer. The plan says what the step to a newer version means.

The plan:

1. It is `steward explain <package> --repo <name> --to <version|latest>`, not a command of its own: it answers the same question in more depth, and `plan` already means maintenance. It contacts nothing, starts nothing and writes nothing, and its type (`migration::Migration`) is none that the planner of
   actions takes. steward never makes the step.
2. `latest` is the version the registry calls the latest. The newest one the requirements allow is one line of the plan and not its target: such a step changes only the lock file, and for a pinned version there is none.
3. It answers seven questions, each with at least one line, also when the answer is "not known": the versions between with their dates and which are withdrawn, the manifests, who else needs the package, Rust or Node.js, advisories, whether it is marked as given up, and release notes. A line names what it rests on: a stored answer with its age, the
   reading, the scan, or the page of Cargo's or npm's documentation that says what these tools do with two versions. One that says "not known" has the reason in its place. When there is nothing newer there is no step, and only the first, the advisories and the mark are told. A package that several lock files have, or one in several versions, gets a plan for each, and none at all above 50.
4. A first screen names five entries of a list and says how many more there are. `--all` names everything and lists every version, `--notes <version>` prints the notes of one, `--json` has all of it. The two real steps it was tried with (`PROGRESS.md`) gave 32 and 33 lines.
5. A stored answer counts whatever its age, unlike in `steward updates`, where seven days are the limit: what was between two versions does not change. From seven days on a line says what is missing since: releases and withdrawals for the registry's answer, advisories for the oldest answer of OSV.dev.
6. steward never calls a step breaking or safe. Another first number that is not 0 is told as a convention that proves nothing. What the plan does not look at stands below it: what the new version asks of other packages, and whether the code works with it.
7. It is for Cargo and the packages of npm's registry (Cargo, npm, pnpm, Yarn) first. Python needs a second kind of request for a project's status, since PyPI has it only in its Index API, and Go one request for each version, since its proxy names only the newest with a date.

Who holds it back:

8. A reading now keeps who needs each package (`Package::needed_by`), from `Cargo.lock` and `package-lock.json`. `None` means "not known" and an empty list "nobody else". pnpm's and Yarn's lock files are not read for it. With more than 50,000 such entries in one lock file none is kept. With a professional folder inside a personal repository none is kept either,
   since the entries could name the folder's packages, and none when npm's lock file has an entry in a folder steward does not accept, since that one can need any of them. `READER` is 5 now: a reading made before that does not say where an inherited requirement stands, and the plan says so. It still counts for whose packages are private, since it saw every owner.
9. npm's lock file has the range each package asks for. Cargo.lock has only names. The range is in crates.io's index, under the name of the crate that needs the other one. So a check about one crate also asks for the index files of the crates that need it: at most 30 crates in one check, each in one version, those that were never asked first. OSV.dev gets these names in every check of the repository; crates.io did not.
   Without that answer the plan says "not known", and never that nothing holds it back.
10. Cargo takes one version among compatible ones and builds two that are not compatible side by side, npm installs a second copy, and a peer dependency gets none. The plan says which of these applies and links the page. Of two versions that link the same native library Cargo takes only one whatever their numbers are, and the line about two says so as a condition: steward does not store what a crate links. A package that asks for another range so holds a step back in some cases and only leaves a second version in others.
11. A peer dependency in the repository's own `package.json` can have to change, so it is among the manifests. It still makes a package no direct one (ADR-032 item 9). `Use::file` names the workspace's manifest for a requirement that `workspace = true` takes from there.

What a check asks:

12. `steward check --repo <name> --package <package>` asks about that package and nothing else of the repository. `dependencies::choose_for` decides it: it does what `choose` does and then only leaves things out. The plan uses the same decision (`dependencies::Gate`): what a check may not ask about has no public answers, also when an answer about a public package of
    that name is stored. A plan with a rule of its own for this was wrong in the first review. The registry is asked also when only other packages need the package, OSV.dev about the locked version and every newer one, 100 in a request.
13. GitHub is asked for the package's releases, which changes ADR-032 item 9: up to five pages of 15, part of the 30 requests of a check. 15, because a page of the largest repository seen has 5 MB and the limit is 8 MiB. It stops when a page goes back beyond the oldest version that has no answer of the last day yet. GitHub documents no order, so a version without a release is "none of the newest 45 is clearly of it".
    The rules for whose a tag is stay those of ADR-022, over the tags of all pages together, and a release counts only within three days of the registry's date.
14. npm's answer names the repository. crates.io's index has no field for it, and steward guesses none, so `--notes-from OWNER/REPOSITORY` names it, for npm too when its own is not the right one. It is part of the printed list. One that npm names for the first time is asked in the next check, as for installed packages.

What is stored:

15. A release keeps what it asks for (`rust_version` of crates.io's index, `engines.node` of npm), an advisory for which crates it says `unmaintained`, and there are two new kinds of answer: what one version of a crate asks of others, and how far the search for notes went.
16. Schema 17 changes no table, so that an earlier steward says "upgrade steward". Nothing is deleted: answers of an earlier steward lack the new facts and count for everything else. When a plan needs one, a check asks for it whole, since a "not modified" would keep it as it is.

Given up:

17. For a crate it is RustSec's field `informational = "unmaintained"` in a record of OSV.dev, for any version of the step. For npm it is the owner's deprecation of the version npm calls the latest. crates.io has no mark of its own. A mark is an advisory too and stands among them. It says so when it is not listed for the locked version or for the new one: RustSec can end it with a version.
18. The text is quoted, with who wrote it, and names successors when it does. steward names none, sorts none, and picks none out of the text.

Text of others:

19. Notes, messages, records and the summaries of advisories are cleaned and capped as in ADR-022 and shown behind a bar on every line, so that a heading in them cannot pass for one of steward's. What a release asks of Rust or Node.js is shown only when it is a version or a range without a word in it, and of a parser's error not the part it quotes from an answer. No rule, no order and no count depends on such a text: which reasons a first screen shows is decided by the versions.

Not taken: a text for the manifest, since the plan says what does not allow the version and not what to write; the peer dependencies of the new version, which would have to be stored for every release of every npm package; crates.io's web API, which names a crate's repository and asks for contact details (ADR-022); and a place in the window, which can come later from the same function.

## ADR-041: No language model in steward (Phase 5, milestone 4)

Decided on 2026-12-26, after a trial and before anything was built. It changes items 4 and 6 of ADR-039, and leaves item 7 nothing to name: summaries of release notes by a language model were planned, and are not made. The numbers are in `PROGRESS.md`.

What was tried: a model gets the release notes of one version and says what was removed, what behaves differently and what is newly required. The points that matter had been written down before. The bar was nine in ten of them, with nothing wrong or made up.

1. The three models that were tried on a PC with a graphics card of 10 GB are not good enough. The best one found 31 to 36 of 42 points in the notes the question was written with, depending on the form of the answer, and 17 of 49 in ten notes of other projects, or 29 to 33 with a sharper question. In its own words it said nothing wrong, but one sentence in nine misled, mostly because a
   condition was missing. One of the others followed an order in a made-up note. They are downloads of 3 to 7 GB and need a program that somebody starts.
2. Models of two providers find enough, 47 to 49 of 49 with one question, asked through the command line programs that people sign in to with their own subscription. They only copied the beginning of sentences, which steward would have looked up, so nothing could be made up. But they chose 230 to 362 lines in ten notes, a third to a half of them beside every point, and one that was held to
   eight lines a release found 40.
3. They are not built in, for these reasons. Whoever has such a program can ask it inside the repository, where it can read the code too, while steward would know only the notes. steward would have to start programs of others and keep up with their options and settings: in the trial a setting of the user brought in a second model although all tools were off. What leaves the computer would be a
   new boundary. And what a model leaves out does not show, in a program whose lines say what they rest on and what is not known.
4. Showing only the sections a project itself heads "Breaking Changes" or the like needs no model, but found 27 of 42 points in the first notes and 3 of 49 in the others. Nothing on the screen for most projects would read as "nothing breaks".

What is there instead:

5. `steward explain <package> --repo <name> --to <version> --notes all` prints the stored notes of every version of the step as one text, the newest first. It names the package, the versions and which of them have no notes, and not the repository, its folder or its environment, so that the text can be handed on. A crate and an npm package of the same name are told apart.
   In the text each line of a project stands behind the bar of ADR-040, item 19, since it can hold orders and headings; the JSON has it as it is. steward gives it to nobody and starts nothing.

It can be looked at again when people use steward who do not work with such a program, for a button in the window. Then these hold: off until it is turned on, its own list and yes for what is sent, nothing about a professional repository, only lines that occur in the notes, and no rule that reads any of it.

Not taken: an API key of the user, which somebody with only a subscription does not have, and which would need a safe place.

## ADR-042: No sync between computers (Phase 6)

Decided on 2026-12-26, before anything of it was planned. The brief asks for one place that shows all machines of a person, kept up to date by selective encrypted sync without a central cloud.

1. steward knows a computer only by running on it. So each machine would have to scan itself and send its results to the others. steward shows there already what it found, and the distros of a Windows computer stand beside it as environments of their own.
2. The cost is high: keys and pairing, a connection between machines, and rules for what may leave a professional one. steward has no listener and no channel to another computer today, and that is part of what makes it safe to run.
3. Should somebody look after several machines with it, comparing two files of `steward data export` comes first. That needs no network.

With it no phase of the brief is open. `ROADMAP.md`, "What is left", has the pieces that wait.
