# Changelog

All notable changes to steward are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/2.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
What counts as a breaking change is defined in `docs/DECISIONS.md` (ADR-017).

## [Unreleased]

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
  pip user installs, uv tools, Go binaries and rustup toolchains, each as its
  own `packages.*` capability.
- Components carry `ecosystem`, `package_id`, `package_version` and `scheme`
  in `--json` output. Debian and Ubuntu packages record their source package
  and source version, which security advisories use.

### Changed

- The database moves to schema version 2. steward upgrades an older database
  automatically the first time it opens it; a steward built before this
  change refuses the upgraded file.
- rpm package versions include the epoch when the package has one. On rpm
  systems the first scan after this change reports a version change, marked
  as an upgrade, for those packages, although nothing was installed.
