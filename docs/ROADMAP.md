# Roadmap

steward should need little attention on a healthy machine. Every phase keeps
the principles: local-first, private by default, explainable, evidence over
speculation, reversible, explicit approval for destructive or sensitive
actions, conservative automation, minimal idle resources, no telemetry, no
mandatory cloud, core works without an LLM. Output distinguishes observed
facts, vendor claims, community reports, inferences and hypotheses.

Full requirements per phase: [PRODUCT_BRIEF.md](PRODUCT_BRIEF.md), section 20
for the phase list and sections 5 to 19 for what each feature must do.

## Phase 1: Foundation (in progress)

| Milestone | Status |
|---|---|
| Repository, Cargo workspace, four crates | done |
| CI workflow (Linux, Windows, macOS; cross-compile; advisories) | first run passed except the aarch64 Linux cross build; fix not yet re-run |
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

## Phase 2: Software intelligence

Package manager adapters, version comparison, release notes, security
advisories, update recommendations with explicit classifications ("Safe to
update", "Wait for further validation", "Insufficient information", ...),
evidence storage, expanded WSL inventory, native GUI (see ADR-012).

## Phase 3: Controlled maintenance

Policy engine with autonomy levels 0-3 (default 1), action planning,
approvals, controlled execution, append-only audit log, safe Windows-to-WSL
orchestration.

## Phase 4: Developer intelligence

Registered repositories, dependency intelligence, configuration snapshots
and diffs, performance history, development environment diagnostics.

## Phase 5: Advanced

Optional provider-agnostic AI, alternatives discovery, migration planning,
scheduling.

## Phase 6: Multi-machine

Selective encrypted sync without a central cloud; isolation between personal
and professional machines.
