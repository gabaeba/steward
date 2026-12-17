# steward

Local-first personal software maintenance and workstation intelligence for
Windows, macOS, Linux and WSL, written in Rust.

steward answers "what is installed on this machine, where did it come from,
and what changed since last time?" It runs locally, stores its history in a
local SQLite file, sends nothing anywhere and needs no account or LLM.

## Status

Phase 1 (foundation) is on `develop`, not yet released to `main`: a
**read-only** discovery CLI with local history and scan-to-scan change
detection. It never installs, updates or removes anything. See
[docs/ROADMAP.md](docs/ROADMAP.md), [docs/PROGRESS.md](docs/PROGRESS.md) and
[CHANGELOG.md](CHANGELOG.md).

What a scan collects today:

- OS name, version and build; hardware summary; memory, swap, uptime, disks.
- Developer tools and package managers on the search path (rustc, cargo, go,
  node, npm, python, java, git, docker, winget, brew, apt, ...), each
  confirmed by running its version command.
- Installed apps: Windows uninstall registry keys, macOS `.app` bundles.
- Linux packages: dpkg (with each package's source package, which security
  advisories use), rpm, pacman, flatpak, snap.
- Update candidates for dpkg packages, offline: what apt would upgrade to
  from the package lists already on disk (a simulation, nothing installed),
  each with the date of the list it comes from.
- Chocolatey packages on Windows (`choco list --limit-output`). winget is not
  run: `winget list` refreshes its index over the network, so the scan
  reports it as not run.
- Language packages, on every platform and inside WSL, listed offline by
  their own manager: npm and pnpm globals (per node install), `cargo
  install` crates, pip user installs, pipx applications, uv tools, Go
  binaries in `GOBIN` or `GOPATH/bin`, and rustup toolchains.
- WSL (from Windows): distro list with state and disk size, and, only when
  you ask, the tools and packages inside a running distro.
- WSL configuration: `%USERPROFILE%\.wslconfig` on the host and each scanned
  distro's `/etc/wsl.conf`, checked against the settings Microsoft documents.
  Unknown sections or keys and invalid values become a notice.
- Basic diagnostics: low disk space, missing PATH entries, tools installed
  more than once.

`steward changes` marks version changes as upgrades or downgrades using each
ecosystem's own version rules (SemVer, PEP 440, Debian, RPM, Go modules,
dotted numbers); a version those rules cannot read is never compared.

Platform coverage differs by OS; [docs/PLATFORM_SUPPORT.md](docs/PLATFORM_SUPPORT.md)
says exactly what has been tested where.

## Quickstart

Requires Rust 1.100 or newer (`rust-version` in `Cargo.toml`).

```sh
cargo build --release
./target/release/steward scan                       # scan this machine
./target/release/steward scan --wsl Ubuntu-24.04    # Windows: also scan one running distro
./target/release/steward changes                    # what changed since the previous scan
./target/release/steward inventory --kind tool      # tool | package-manager | app | package
./target/release/steward inventory --search python
./target/release/steward health                     # diagnostics; prints little when healthy
./target/release/steward health --expect path.missing_entries   # mark a finding as expected
./target/release/steward capabilities               # what each adapter could and could not do
./target/release/steward environments               # host and WSL distros
```

Every command accepts `--json`. Read commands take `--env host` or
`--env wsl:<distro>`; without it they show the environment steward runs in
(the distro itself when steward runs inside WSL). `scan` never starts a stopped WSL distro unless you pass
`--allow-start`, and never touches one in a transitional state such as
`Compacting`; `--all-running-wsl` scans running distros except Docker
Desktop's. Set `STEWARD_LOG=debug` to log each command steward runs to stderr.

`health --expect <finding-id>` marks a finding of the latest scan as expected
for that environment: `health` then lists it apart, as "expected (marked)",
and says nothing needs attention when only expected findings remain. The mark
holds only while the finding's items stay the same; a new item (another
duplicate install, another missing PATH entry, a changed version) shows the
finding again. `health --unexpect <finding-id>` removes the mark.

## Settings

steward reads an optional JSON settings file; the GUI (in progress) will edit
it. `steward config path` prints where it is and whether it exists, and
`steward config show` prints the settings in effect, defaults included.

| OS | Default location |
|---|---|
| Windows | `%APPDATA%\steward\config\config.json` |
| macOS | `~/Library/Application Support/steward/config.json` |
| Linux | `$XDG_CONFIG_HOME/steward/config.json` (usually `~/.config/steward/config.json`) |

Override with `--config <path>` or `STEWARD_CONFIG`. A missing file means the
defaults; a file that is not valid JSON or has an invalid value stops steward
with an error naming the file. Fields steward does not know are ignored.

```json
{
  "theme": "system",
  "open_on": "all",
  "last_environment": null,
  "scan_on_launch": false,
  "wsl": { "scan": "none", "distros": [], "stopped": "skip" },
  "history": { "scans_per_environment": 50 }
}
```

- `wsl.scan`: which distros `steward scan` scans without `--wsl` or
  `--all-running-wsl`: `none`, `all_running` (as `--all-running-wsl`) or
  `selected` (each name in `wsl.distros`, as `--wsl`). Flags on the command
  line replace this choice.
- `wsl.stopped`: `skip` or `ask`. Neither starts a stopped distro by itself:
  the GUI will ask first, and the CLI, which never asks, skips it and says to
  pass `--allow-start`.
- `history.scans_per_environment`: scans kept per environment, 2 to 1000.
- `theme`, `open_on` (`all`, `host` or `last`), `last_environment` and
  `scan_on_launch` are for the GUI; the CLI ignores them.

## Your data

Everything stays in one SQLite file. `steward data path` prints it:

| OS | Default location |
|---|---|
| Windows | `%LOCALAPPDATA%\steward\data\steward.db` |
| macOS | `~/Library/Application Support/steward/steward.db` |
| Linux | `$XDG_DATA_HOME/steward/steward.db` (usually `~/.local/share/steward/steward.db`) |

Override with `--db <path>` or `STEWARD_DB`. On Windows steward also creates
an empty `probe-cwd` folder in the default data folder above (even when
`--db` points elsewhere); version probes run there so project files cannot
change their behaviour. `data delete --yes` removes it if it is empty.

A newer steward upgrades the database file the first time it opens it; an
older steward refuses a file a newer one has upgraded. The 50 most recent
scans per environment are kept (`history.scans_per_environment` in the
settings). To export or delete everything:

```sh
steward data export --output steward-export.json   # one JSON document; stdout without --output
steward data delete --yes
```

The export holds every environment with its retained scans (components,
findings, paths) and expected findings, plus the machine's hostname and
hardware summary. It refuses to overwrite a file unless you pass `--force`.
`data delete` leaves the settings file in place.

The database is a plain SQLite file you can open with any SQLite client.
Machine identity is stored only as a salted hash.

## Documentation

- [AGENTS.md](AGENTS.md): build, test, release and contribution rules
- [CHANGELOG.md](CHANGELOG.md)
- [docs/PRODUCT_BRIEF.md](docs/PRODUCT_BRIEF.md) (the owner's requirements)
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)
- [docs/SECURITY.md](docs/SECURITY.md)
- [docs/DECISIONS.md](docs/DECISIONS.md)
- [docs/TESTING.md](docs/TESTING.md)

## Repository notes

Work happens on `develop`, the default branch. `main` holds released versions
and changes only when `develop` is promoted with a version bump; nothing has
been released yet. Releases are tagged `vX.Y.Z` (ADR-017). CI runs only
on pushes to `main`, on Linux, Windows and macOS, because private-repo
minutes are limited and billed with multipliers (Windows x2, macOS x10).
Release builds come from `main`. Details in `AGENTS.md`.

The repository is private on a GitHub Free account, so branch protection is
not available (the API returns HTTP 403).

No license has been chosen yet.
