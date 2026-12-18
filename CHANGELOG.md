# Changelog

All notable changes to steward are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/2.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
What counts as a breaking change is defined in `docs/DECISIONS.md` (ADR-017).

## [Unreleased]

### Added

- `steward update` and Check for updates in the window's Settings say whether a newer steward
  exists and, after you say yes, install it once its signature checks out. `steward check` says
  when one exists. The window stays open until its install is done, and `steward update` says
  first when the Windows setup will close a running window.
- Every release file comes with a minisign signature (`.minisig`), and each release carries
  `latest.json`, which tells steward about the newest version.
- `steward plan` lists the labelled updates as actions with the exact command that installs
  the judged version, what it contacts and how to undo it; it runs nothing. Updates steward
  must never make (skipped or unclear releases, kernels and drivers, Docker Desktop's distros)
  are refused.
- Policies in `policies.json` beside the settings file set levels 0 to 2 or block updates by
  environment, manager or package; `steward policy path` and `steward policy show` read them.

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
