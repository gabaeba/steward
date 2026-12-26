# Changelog

All notable changes to steward are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/2.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
What counts as a breaking change is defined in `docs/DECISIONS.md` (ADR-017).

## [Unreleased]

### Added

- `steward explain <package> --repo <name> --to <version>` says what a step to a newer version means
  for a repository: the versions between, the manifests that would have to change, the packages that
  hold it back, the Rust or Node.js it asks for, advisories, whether it is marked as given up, and
  release notes. For Cargo, npm, pnpm and Yarn; which packages hold it back is known for Cargo and
  npm only. It changes nothing.
- `steward check --repo <name> --package <package>` asks online for what that plan needs: about
  this package, and for a crate also about the crates that need it. `--notes-from OWNER/REPOSITORY`
  names the GitHub repository of a crate.
- `--notes <version>` prints the release notes of one version of such a step, and `--notes all`
  those of every version between as one text, to read or to hand on. It does not name your repository.

### Changed

- The database moves to schema 17; an older steward refuses the upgraded file. `steward repo scan`
  reads the repositories again, so that steward knows which packages need which.

### Fixed

- Before steward scans a WSL distro it looks again whether it still runs, so that a scan does not start
  one that stopped before its turn.
- When a command fails, the line steward shows of its output has no control characters any more.

## [0.3.0] - 2026-12-24

steward now follows the repositories and configuration files you register, and shows how this
computer's scans and disks changed over time.

### Added

- `steward repo` registers repositories and lists the packages they use, from the files of Cargo,
  npm, pnpm, Yarn, Go and Python (uv, Poetry and `pylock.toml`). It works offline, runs nothing
  from a repository and writes nothing into it, and reads a professional one only if you allow it.
- It also lists the GitHub Actions, container images and tool versions a repository asks for, and
  the packages locked in several versions.
- `steward health --repo <name>` compares the tool versions a repository asks for with the latest
  scan of its environment.
- `steward check --repo <name>` asks online about the packages and actions of a personal
  repository, after showing every name it would send. Names its files do not show to be public
  are sent only after you confirm them, and nothing about a professional repository ever is.
- `steward updates --repo` and `steward explain --repo` show the newest version a requirement
  allows, the newest of all, withdrawn versions and advisories. steward never runs these updates.
- `steward file` keeps snapshots of configuration files you register one by one and shows what
  changed. It never writes to a file or sends anything about one, and leaves out what looks like
  a secret.
- `steward performance` shows how scan times, free disk space, the size of WSL disk files and
  installed counts changed over the days, and says when scans likely got slower or a disk fills up.
- The window has pages for repositories, configuration files and performance. The Overview names
  repositories with a finding, likely slower scans and disks that fill up.
- `steward data export` includes the readings of registered repositories, the snapshots of
  registered files and the performance history.
- The setting `history.snapshots_per_file` says how many snapshots of a file are kept, 50 by default.

### Changed

- The database moves to schema 16; an older steward refuses the upgraded file. The next online
  check asks the package registries again.
- What is deleted from the database is overwritten instead of only marked as free space.
- On Windows the window no longer opens a terminal beside it.
- Two Windows drives with the same size and free space both count for the warning about low free
  space.
- `steward health` no longer says "not on PATH" for a tool in a PATH folder written with a slash at
  its end.
- `steward capabilities` says when the kernel version of Linux, macOS or a WSL distro could not be
  read.
- A scan records which tools are on PATH and which did not answer, and the export includes it.
- Deleting steward's data keeps the lists of registered repositories and files, and says so.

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
