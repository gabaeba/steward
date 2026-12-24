# Changelog

All notable changes to steward are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/2.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
What counts as a breaking change is defined in `docs/DECISIONS.md` (ADR-017).

## [Unreleased]

### Added

- `steward repo` registers repositories and lists the packages they use, from the lock files and
  manifests of Cargo, npm and pnpm, with versions, requirements and where each package came from.
  It is offline, runs nothing from a repository and writes nothing into it. You say for each one
  whether it is personal or professional, and a professional one is not read unless you allow it.
- `steward repo show` also lists the versions of tools a repository asks for: `rust-toolchain.toml`, `rust-version`,
  `engines`, `packageManager`, `.nvmrc`, `.node-version` and `.tool-versions`. Read a repository again to see them.
- `steward health --repo <name>` compares those versions with what the latest scan of the repository's own environment
  found. A finding names the file, what it asks for and what is there, and can be marked as expected. Without a scan the
  answer is "not known". It also says which other registered repositories pin other versions of a tool.
- `steward repo show --duplicates` lists the packages a lock file has in several versions.
- `steward data export` includes the last reading of each registered repository that may still be read.
- `steward check --repo <name>` asks about the packages of a registered personal repository, after printing
  every name it would send and what stays and why. Packages its projects ask for themselves go to their
  registry, and those and the public ones they need to OSV.dev. A professional repository is never part of it. pnpm projects need
  `steward repo add --public-npm-registry`, and npm packages in your own scopes stay unless `--public-scope`
  says they are public.
- `steward repo` also reads Python projects: `uv.lock`, `poetry.lock`, `pylock.toml` and `pyproject.toml`. uv's file names the index of a package and the standard's can. A package stays when it is missing, or when a `pyproject.toml` puts another index in the place of PyPI or was not read, or when there is a `uv.toml`, which steward does not open. For Poetry `steward check --repo` needs a confirmation, `steward repo add --public-pypi`, since `poetry.lock` names an index only when it is not PyPI.
- `steward repo` also reads the `yarn.lock` of Yarn 1 to 4. For Yarn 1 the addresses in it say what is public. For the later ones `steward check --repo` needs the
  same confirmation as for pnpm, `--public-npm-registry`: a repository that has it already is covered for Yarn too.
- `steward repo` also reads Go projects (`go.mod` and `go.work`). `steward check --repo` asks about their modules after you confirm with
  `steward repo add --public-go-modules` or in the file that they are public, since no file of Go's says it. Modules of your own owner, such as
  `github.com/me`, stay unless `--public-scope` names it. Modules that a `replace` line of the same `go.mod` or its workspace names always stay.
- `steward repo` also lists the actions and reusable workflows that a repository's GitHub Actions workflows, and its own actions, use: each with the tag, branch or commit
  and the files that name it. Read a repository again to see them. `steward check --repo` asks about them after you confirm with `steward repo add --public-github-actions` or in the file that they are public.
  Then `steward updates --repo` says which version a tag or a commit is, by GitHub's tags, which one is the newest, and which advisories cover it. `Library/PackageCache`, which Unity fills itself, is skipped.
- `steward repo` also lists the container images that Dockerfiles, Compose files and GitHub Actions workflows use, with their tag or digest. No source is asked about them.
- `steward updates --repo` and `steward explain --repo` show the newest version a requirement allows, the newest
  of all, withdrawn locked versions (not for Go, whose proxy does not name them) and the advisories, also for packages only other packages need. They never
  become updates steward runs.

- A Repositories page in the window. It lists the registered repositories with what needs attention, and opens each with
  its findings, the updates of its packages with reasons and sources, the packages no source is asked about and why, and a
  list of all packages you can search. You can read a repository again, mark a finding as expected with Undo, and check
  one personal repository online after seeing everything that would be sent. The Overview shows a row when a repository
  has a finding. Adding and removing repositories stays in `steward repo`.
- `steward file` keeps snapshots of configuration files you register one by one, for Git, terminals, shells, WSL, editors, the
  desktop or any other text file, and shows what changed: against the file as it is now, or between two snapshots. It reads a
  file only when you ask, never writes to one and never sends anything about one. What looks like a secret is left out before
  anything is stored, and files that usually hold secrets are refused. `docs/SECURITY.md` says what the filter cannot recognize.
- A Config files page in the window. It lists the registered files, compares them with their newest snapshots when you ask, takes new
  snapshots, and shows what changed between two of them or since the last one, and the text of each. Adding and removing files stays in
  `steward file`.
- `steward performance` shows how scan times, free disk space, the size of WSL disk files and installed counts changed over time, from
  the scans you make anyway. Each day counts once. With at least five days on each side it says when scans likely got slower or faster, also since a new
  system version, and when a disk fills up at its pace. It says how many values it compared and why it left others out, and names no cause.
  The values stay for up to 1,825 days with a scan, longer than the scans, and are part of `steward data export`.
- A Performance page in the window. It shows what `steward performance` says for each environment, draws the days of a value as bars and lists every one of them.
  The Overview names a likely regression and a disk that fills up, and answers "Has performance regressed?" again.
- `history.snapshots_per_file` sets how many snapshots of a file are kept, 50 by default. `steward data export` includes the
  snapshots of the files that are registered.

### Changed

- The database moves to schema 15; an older steward refuses the upgraded file. It keeps a few numbers of each scan, first of those that are stored already. It overwrites what is deleted from it instead
  of only marking the space as free. The stored answers of the package
  registries are deleted, so the next check asks them again.
- Two Windows drives with the same size and the same free space both count for the warning about low free space, not only the first.
- A scan of Linux, macOS or a WSL distro says in `steward capabilities` when the kernel version could not be read.
- A scan also records which tools are on PATH and which were found and did not answer, and the export has it.
- `steward health` no longer says "not on PATH" for a tool in a PATH folder that is written with a slash at its end.
- Repositories that were read by an earlier steward have to be read once more (`steward repo scan`). Until then no scoped npm package and no Go module is part of an online check of a repository, unless `public_scopes` names its owner.
- `steward data delete` keeps `repositories.json` and `files.json` and says so.
- On Windows `steward-gui` is a window program and no longer a console program, so Windows opens no terminal beside it.

## [0.2.0] - 2026-12-22

The window has a new design with themes, and steward can run updates you authorized in advance.

### Added

- Themes for the window: twelve built in, one for light and one for dark mode, and your own
  copies to color, name, export and import. Settings > Appearance also sets the font, text size,
  spacing, corners, contrast and motion.
- The Overview opens each finding directly, previews an online check in one click, and lets you
  undo marking a finding as expected.
- Settings can include every running WSL distro in a scan.
- The window adapts to narrow sizes and larger text, and the arrow keys move through the
  inventory and scroll the pages.
- Standing authorizations: `steward authorization add` approves certain npm, pipx or uv updates
  in advance, for at most 90 days and never a major version. `steward maintain` then runs them
  one at a time after one yes for the list; `--dry-run` shows what it would run.
- `steward plan` and the window's Actions and Policies pages show which authorization covers an
  action.

### Changed

- The Overview starts with what needs attention, the environment selector is at the top,
  Settings has eight sections, and findings, inventory items, environments and actions open as
  dialogs. An environment's row on the Overview opens what the Environments page showed.
- Light mode uses the new Lookout theme and dark mode Catppuccin Mocha until you choose others.
- Settings for how the window looks that cannot be used fall back to their defaults instead of
  making the settings file invalid.
- A policy rule with level 3 is still refused, now pointing to `steward authorization add`.
- Deleting steward's data says that your policies and authorizations stay.

## [0.1.3] - 2026-12-19

steward can now run the updates it prepared for approval, after your yes, from the terminal or
the window.

### Added

- `steward apply <id>` runs an npm, pipx or uv update that `steward plan` prepared for approval:
  it shows everything about it, asks, installs the exact version under a time limit and checks
  the result, on this computer or, from Windows, in a running WSL distro.
- After a verified update, `steward plan` offers a reinstall of the previous version, which you
  approve on its own.
- `steward history` lists every approval, start and result of an action; steward never changes
  or removes them, and `steward data export` includes them.
- The window has an Actions page: the plan, everything about each action, Approve and run for
  one prepared for approval with its output as it comes, and the history of actions.
- The window has a read-only Policies page, and the Overview counts the actions awaiting
  approval.

### Changed

- The database moves to schema 9; an older steward refuses the upgraded file.
- `steward plan` says how to run an action prepared for approval, or why steward cannot run it.
- While an action runs, the window stays open and starts nothing else.

## [0.1.2] - 2026-12-18

From this version on, steward can update itself; earlier versions are updated by hand once.

### Added

- `steward update` and Check for updates in the window's Settings show a newer release and,
  after you say yes, install it once its signature checks out. `steward check` mentions a
  newer steward too.
- Every release file is signed, and each release carries `latest.json`, the update
  information steward reads.
- `steward plan` turns recommended updates into actions, each with the exact command to run,
  what it contacts and how to undo it. It runs nothing, and refuses updates steward must never
  make.
- `policies.json` sets how far steward may go, or blocks updates, per environment, package
  manager or package; `steward policy show` lists the rules.

## [0.1.1] - 2026-12-18

### Added

- Installers with the window and the command line: a Windows setup and MSI, a Linux `.deb`
  and AppImage, and a macOS disk image and app archive. The command-line archives stay.
- The Windows setup and MSI add steward to your `PATH`, and uninstalling takes it out again.
- The `.deb` installs the Vulkan loader the window draws with, and recommends Mesa's Vulkan
  drivers for graphics cards without their own.
- An app icon, the lowercase s drawn as a bowing butler. On Windows `steward-gui.exe`
  carries it, so Explorer and the window show it.

### Changed

- Releases no longer carry a `SHA256SUMS` file: GitHub shows the SHA-256 of every download.

## [0.1.0] - 2026-12-18

steward keeps track of what is installed on a Windows, macOS or Linux computer and inside its
WSL distros, where it came from and what changed since the last look, and says which updates
are worth installing. It works locally, keeps its history on the computer, contacts public
sources only during an online check the user starts, and never installs or removes anything.

### Added

- A read-only, offline scan of the operating system, hardware, disks, developer tools, package
  managers, installed apps and packages, language packages included. From Windows it also
  scans running WSL distros on request, and never starts a stopped one unless asked.
- A history of scans that shows what changed since the previous one, upgrades and downgrades
  told apart, and health warnings such as low disk space or a tool installed twice, which can
  be marked as expected.
- An online check that first lists everything it would send and asks, then finds newer
  versions, security advisories and how long each release line is supported.
- A label for every available update, from "Security update recommended" to "Wait for
  further validation", with an explanation that cites its sources.
- A desktop window over the same data: overview, inventory, changes, health, updates with
  their evidence, and settings, with one notification after a check when something needs
  attention.
- Downloads for Windows, Linux (x86_64, and the command line for arm64) and macOS on Apple
  silicon. Every command can also print JSON, and all data can be exported or deleted.
