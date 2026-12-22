# Changelog

All notable changes to steward are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/2.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
What counts as a breaking change is defined in `docs/DECISIONS.md` (ADR-017).

## [Unreleased]

### Added

- Themes in the window: twelve built-in ones, a preferred one for light and for dark mode, and
  your own copies, which you can color, name, duplicate, delete, export and import. Settings >
  Appearance also sets the interface font, text size, row height, corners, more contrast and
  reduced motion.
- The window's Overview previews an online check in one click, opens each finding directly, and
  marking a finding as expected can be undone.
- Settings > Scanning and environments can include every running WSL distro, as
  `--all-running-wsl` does.
- The settings file has an `appearance` part. A value in it that cannot be used falls back to its
  default instead of making the file invalid.
- In the window, text fields have a caret and a selection, the arrow keys move through the
  inventory and scroll the pages, and long pages show where they are scrolled to.
- Standing authorizations: `steward authorization add` creates one for an environment, npm,
  pipx or uv, optionally one package, the labels Safe to update and Security update
  recommended, and at most a minor-version jump, for up to 90 days, after showing what it
  grants and your yes; `show` and `revoke` list and remove them. They live in
  `authorizations.json` beside the settings file.
- `steward maintain` runs, after one yes for the whole list, the actions prepared for approval
  that an authorization covers, one at a time as `steward apply` runs one, and stops at the
  first that does not end verified; `--dry-run` shows what it would run.
- `steward plan`, an action's details and the window's Actions page name the authorization that
  covers an action; the window's Policies page lists the authorizations and what each covers,
  and the Overview says how many prepared actions they cover.

### Changed

- The window has a new design. The Overview starts with what needs attention, then the
  environments and the versions that changed; the environment selector moved to the top; Settings
  has eight sections; findings, inventory items, environments and actions open as dialogs. In a
  narrow window the pages move into a menu.
- Dark mode uses the Catppuccin Mocha theme and light mode the new Lookout theme until you choose
  others.
- The Environments page is gone: an environment's row on the Overview opens everything it showed.
  Sections of later phases are no longer listed.
- A policy rule with `"level": 3` is still refused, now pointing to `steward authorization add`.
- `steward data delete` says that `authorizations.json` stays, and the window's Delete all steward
  data names both `policies.json` and `authorizations.json` as staying.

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
