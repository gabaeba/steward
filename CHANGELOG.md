# Changelog

All notable changes to steward are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/2.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
What counts as a breaking change is defined in `docs/DECISIONS.md` (ADR-017).

## [Unreleased]

## [0.1.0] - 2026-12-18

### Added

- `steward` CLI with `scan`, `environments`, `inventory`, `changes`,
  `health`, `capabilities`, `data path` and `data delete`, all with `--json`.
  Read commands default to the environment steward runs in, which is the
  distro itself when steward runs inside WSL.
- Read-only discovery on Windows, macOS and Linux: OS, hardware summary,
  memory and disks, developer tools confirmed by their version command,
  package managers, installed apps (Windows uninstall registry, macOS app
  bundles) and Linux packages (dpkg, rpm, pacman, flatpak, snap).
- WSL from Windows: distro list with state, WSL version and disk size, and
  inventory inside a running distro on request (`--wsl`,
  `--all-running-wsl`). Stopped distros start only with `--allow-start`.
- Local SQLite history with migrations, 50 scans kept per environment, and
  scan-to-scan change detection.
- Diagnostics for low disk space, missing PATH entries and tools installed
  more than once.
- `steward changes` marks each version change as an upgrade, a downgrade or
  an equivalent spelling, using the version rules of the component's
  ecosystem (SemVer, PEP 440, Debian, RPM, Go modules, dotted numbers).
  Versions those rules cannot read are never compared.
- Scans list globally installed language packages offline on Windows,
  macOS, Linux and inside WSL: npm and pnpm globals, `cargo install` crates,
  pip user installs, pipx applications, uv tools, Go binaries and rustup
  toolchains, each as its own `packages.*` capability.
- Components carry `ecosystem`, `package_id`, `package_version` and `scheme`
  in `--json` output. Debian and Ubuntu packages record their source package
  and source version, which security advisories use.
- Scans list Chocolatey packages on Windows (`packages.choco`). winget is
  reported as not run (`packages.winget`): `winget list` refreshes its index
  over the network.
- Scans of Linux hosts and WSL distros record, for each dpkg package, the
  version apt would upgrade it to from the package lists already on disk,
  with its origin and the date of the list (`candidates.apt`). apt-get runs
  only as a simulation. `steward inventory` shows it after the installed
  version; `--json` output carries it as `candidate`.
- `.wslconfig` on the Windows host and `/etc/wsl.conf` in each scanned distro
  are checked against Microsoft's documented WSL settings; unknown sections
  or keys and invalid values are reported as a `wsl.config` notice.
- `steward environments` shows, for scanned WSL distros, the size of the
  virtual disk file and the space `df` reports as used inside it.
- A JSON settings file shared with the coming GUI (`config.json` in the
  platform's configuration directory, or `--config` / `STEWARD_CONFIG`).
  `steward scan` without `--wsl` or `--all-running-wsl` scans the distros
  `wsl.scan` selects, and `history.scans_per_environment` sets how many scans
  are kept (default 50). No setting starts a stopped distro.
- `steward config path` and `steward config show` print the settings file's
  location and the settings in effect.
- `steward health --expect <finding-id>` marks a finding as expected for an
  environment and `--unexpect` removes the mark. Expected findings are listed
  apart (`"expected"` in `--json`) and show again when their items change;
  `steward scan` counts only the others and lists their ids under
  `"expected_findings"` in `--json`.
- `steward data export [--output FILE] [--force]` writes every environment,
  its retained scans and its expected findings as one JSON document.
- `steward-gui`, a desktop window over the same local data (GPUI 0.3.0):
  overview answers and "Needs your attention", environments with the host
  apart from its WSL distros, inventory with kind filter, column sort and
  search, changes since the previous scan, health with "Mark as expected",
  Scan now, and settings (theme, the view to open on, scan on launch, WSL
  distros to scan, stopped distros, history to keep, export and deletion of
  all data). Keyboard and screen-reader accessible; light and dark themes.
  Flags `--db`, `--config`, `--display N` and `--no-activate`. It never uses
  the network.
- `steward check [--dry-run] [--refresh] [--yes] [--env ...]`, the first command that
  uses the network: it asks the npm registry, the crates.io index, PyPI, the
  Go module proxy and OSV.dev about the packages of the latest scan and
  reports newer versions with their release dates, security advisories, and
  which advisories a newer version fixes. It prints every host, name and
  version it sends and asks before the first request; `--dry-run` stops there,
  and `--yes` sends without asking, as scripts need.
- `steward check` also covers runtimes (Node.js, Go, Python, Java, Rust, .NET),
  rustup toolchains and the operating system: the newest release of the
  installed line and of a later one, security releases, and how long the line is
  supported, from the Node.js release index, Go's release list and
  endoflife.date. These are whole public lists, so no name is sent.
- `steward check` asks Chocolatey's community repository about newer versions, at
  most 10 packages per minute, and GitHub for the release notes of newer
  versions, at most 30 requests per check.
- Scans record whose build of Java is installed (`publisher`) and whether
  Chocolatey uses any source besides its community repository
  (`origins.choco`). If it does, no Chocolatey package name is ever sent.
- Answers of online checks are stored with their source, time and content
  hash, reused for an hour or, for slow or scarce sources, a day, revalidated afterwards, and included in `steward
  data export` under `"evidence"`.
- Scans of Linux hosts and WSL distros tell the distribution's own dpkg
  packages from a vendor's or local ones, from the package lists already on
  disk (`origins.apt`).
- `steward updates [--env ...]` gives every available update one of seven labels
  (security update recommended, manual migration required, safe to update, update
  with caution, wait for further validation, skip this release, insufficient
  information), and `steward explain <name or key>` says why, citing each stored
  answer. Both work offline from the latest scan and the answers of `steward
  check`, for 7 days.
- When a source fails during `steward check`, `steward updates` and `steward
  explain` keep labelling from its answer of the last 7 days. `updates` names the
  source and the day; `explain` and `--json` (`"failed"`) also give the reason and
  whether the request was sent. A component without an answer says that the last
  attempt failed, or that the check did not ask, instead of "not asked yet".
  `steward data export` lists the failed attempts under `"failed_attempts"`.
- Settings `updates.wait_days` (7) and `updates.new_runtime_line_wait_days` (30):
  how long a release has to be out before it is called safe. Security updates do
  not wait.
- Settings `check.disabled_sources` and `check.exclude` turn sources off and
  keep package names from being sent.
- The desktop window has an Updates and recommendations page: the updates of
  the selected environments by label, with low-confidence labels drawn dashed
  and tagged, the installed release lines past their end of support, and an
  evidence panel with everything `steward explain` shows.
  A GitHub release-notes link opens in the browser only when clicked.
- Check online in the window shows the full list of what a check sends and
  sends it only after Send this list; Stop check ends it between requests.
  Afterwards a line on Updates and Overview, and at most one grouped system
  notification, say which security updates, manual migrations and ended
  release lines need attention. A click on the notification opens Updates.
  While the settings file is invalid, Check online sends nothing.
- Setting `notifications.enabled` (on by default) and window controls for the
  online sources, Exclude names, both waiting periods and notifications.
- On Windows, `steward data delete` and the window's "Delete all steward data"
  also remove the notification registration
  `HKCU\Software\Classes\AppUserModelId\steward.gui` when they delete the default
  database and the key names steward.
- Release archives on GitHub: Windows x86_64 (`.zip` with `steward.exe` and
  `steward-gui.exe`), Linux x86_64 (both binaries) and aarch64 (CLI only),
  and macOS on Apple silicon (`steward` and an ad-hoc signed `steward.app`
  for the window), each with `README.md` and `CHANGELOG.md`, plus a
  `SHA256SUMS` file. Candidates are published as pre-releases first. The
  binaries are not signed by a publisher, and the Linux ones need glibc 2.39
  or newer.

### Changed

- The desktop window contacts public sources, but only for an online check the
  user started and confirmed; its Overview now answers "Is anything urgent?",
  "Updates worth installing?" and "Updates to avoid for now?" from the stored
  answers.
- Building the whole workspace also builds `steward-gui`, which needs
  GPUI's platform tools: Linux libraries and a Vulkan driver, full Xcode on
  macOS (or `--features runtime_shaders`). `cargo build -p steward-cli`
  builds the CLI alone, as before.
- The database moves to schema version 2. steward upgrades an older database
  automatically the first time it opens it; a steward built before this
  change refuses the upgraded file.
- The database moves to schema version 3 (update candidates). steward
  upgrades an older database automatically the first time it opens it; a
  steward built before this change refuses the upgraded file.
- The database moves to schema version 4 (expected findings). steward
  upgrades an older database automatically the first time it opens it; a
  steward built before this change refuses the upgraded file.
- The database moves to schema version 5 (answers of online sources). steward
  upgrades an older database automatically the first time it opens it; a
  steward built before this change refuses the upgraded file.
- The database moves to schema version 6, which empties the stored answers of
  online sources. steward upgrades an older database automatically the first
  time it opens it; a steward built before this change refuses the upgraded
  file.
- The database moves to schema version 7, which deletes the stored answers of
  endoflife.date; the next check asks for them again. steward upgrades an older
  database automatically the first time it opens it; a steward built before this
  change refuses the upgraded file.
- The database moves to schema version 8 (failed attempts of online sources).
  steward upgrades an older database automatically the first time it opens it; a
  steward built before this change refuses the upgraded file.
- `steward check --json`: entries of `missing` and `evidence` say what they are about
  (`versions`, `comparison`, `release_date`, `advisories`, `support`, `release_notes`), and
  `newest_line` is an object with the version and its dates. Newer Rust releases are
  reported as `newer`, not as a later release line.
- `steward check --json` says whether the check was stopped before it ended
  (`"stopped"`). Nothing stops it from the command line; the window's Stop check
  does. A request that failed before the stop keeps its failed attempt; what the
  stop kept from being asked does not count as a failure of its source.
- `steward check` no longer asks OSV.dev about an apt candidate from an archive that
  is not the distribution's. When a runtime is the newest of its release line, it
  asks about the newest later release.
- Packages that did not come from their public registry or distribution have
  no `ecosystem` in `--json` output: linked npm packages, pnpm packages when
  pnpm does not name the registry (pnpm 12 never does), editable pip installs, uv tools and pipx applications installed from a path, a URL or
  another index, Go binaries built from a local checkout, modules matching
  `GOPRIVATE` or `GONOPROXY`, and dpkg packages from a vendor's archive or a
  local file. `steward check` asks for a new scan when the latest one is older
  than this change.
- `steward health --json` lists findings marked as expected under
  `"expected"` instead of `"findings"`.
- rpm package versions include the epoch when the package has one. On rpm
  systems the first scan after this change reports a version change, marked
  as an upgrade, for those packages, although nothing was installed.
