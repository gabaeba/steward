# Changelog

All notable changes to steward are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/2.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
What counts as a breaking change is defined in `docs/DECISIONS.md` (ADR-017).

## [Unreleased]

### Added

- `steward apply <id>` runs one npm, pipx or uv update that `steward plan` prepared for
  approval under a Level 2 policy: it shows everything about it, asks, makes sure the plan
  still holds after your yes, checks the installed version and that the command would not run
  as root, runs the exact command with a timeout, checks the new version and scans the
  environment again (a WSL distro only if it is still running). It runs in the environment
  steward runs in, and from Windows in a running WSL distro.
- After a verified update, `steward plan` lists a reinstall of the version it replaced, as an
  action of its own that you approve on its own.
- `steward history` lists every approval, start and result of a maintenance action, which
  steward keeps and never changes or prunes.
- `steward data export` includes the action history under `actions`.
- The window has an Actions page: the plan of the selected environments as `steward plan` lists
  it, each action with its command and policy decision, its full disclosure under Review, and
  under an action prepared for approval an Approve and run button that runs it as
  `steward apply` does after a yes, with its output as it comes and Cancel until the command
  starts. Below it, the action history, one line per run, filtered by state.
- The window has a Policies page that shows `policies.json` as steward reads it, or why it is
  invalid: the rules, most specific first, and the actions each decides. It never writes the file.
- The Overview's "Actions awaiting approval?" counts what is prepared for approval per
  environment and names actions left open or interrupted.

### Changed

- The database moves to schema 9; an older steward refuses the upgraded file.
- An action prepared for approval now says how to run it (`steward apply <id> --env <env>`),
  and one steward cannot run where it runs says why.
- `steward apply` no longer fails after a verified action when the plan cannot be made again to
  look for its reinstall: it prints the result and then why no reinstall is offered.
- While an action runs, the window does not close and refuses to scan, check online, delete
  data, install a steward update or run a second action.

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
