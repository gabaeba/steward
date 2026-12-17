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
