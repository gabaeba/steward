# Architecture

A modular monolith: one binary, four crates with one-way dependencies.

```
steward-cli ──► steward-discovery ──► steward-core
     │                                    ▲
     └────────► steward-store ────────────┘
```

| Crate | Owns | Must not |
|---|---|---|
| `steward-core` | Domain types (`Machine`, `Environment`, `ScanReport`, `Component`, `Capability`, `Finding`), `diff`, `findings` (diagnostics), `text` (sanitizing, version extraction, timestamps), `version` (comparison per version scheme), `wslconf` (WSL configuration checks) | do IO or depend on an OS |
| `steward-discovery` | `exec` (process runners), platform adapters (`windows`, `macos`, `unix`), `wsl`, `tools`, `langpkg` (language packages), `identity`, `resources` | write files or settings, or start anything that keeps running |
| `steward-store` | SQLite schema, migrations, retention, queries | know about platforms |
| `steward-cli` | argument parsing, runtime, orchestration of a scan, text/JSON output | contain discovery logic |

## Scan flow

1. `steward scan` opens the store (creating it and applying migrations).
2. `scan_host` runs on a multi-thread tokio runtime:
   - identity: platform machine id hashed with `sha256("steward-machine-v1:" + id)`,
     first 32 hex chars; falls back to a hostname hash flagged as unstable;
   - hardware and resources from sysinfo (memory, CPU list, disks only;
     processes are never enumerated);
   - the platform adapter (below).
3. Findings are computed from the scan data, every external string is
   sanitized (`ScanReport::sanitize`), and the report is saved with its
   components in one transaction. Retention keeps 50 scans per environment.
4. On Windows the WSL distro list is stored as environments. Distros selected
   with `--wsl` or `--all-running-wsl` are scanned through `WslExec` and saved
   as their own environments.
5. The CLI diffs each saved scan with the previous scan of the same
   environment and prints a short summary.

Each adapter returns a `Capability { id, status, detail, item_count, duration_ms }`
with status `available | unavailable | unsupported | failed | skipped`.
Adapter errors become capability details; nothing aborts a scan.

## Execution (`exec.rs`)

`trait Exec { fn run(&self, program, args) -> impl Future<Output = Result<CommandOutput, ExecError>> + Send }`

- `HostExec`: absolute program paths only, argv (no shell), stdin closed,
  stdout/stderr capped at 32 MiB, 15 s timeout with kill-on-drop, a neutral
  working directory (`/` on unix; on Windows `probe-cwd` under the default
  data dir, independent of `--db`), and the guard environment (`RUSTUP_AUTO_INSTALL=0`,
  `GOTOOLCHAIN=local`, `COREPACK_ENABLE_NETWORK=0`, `NO_UPDATE_NOTIFIER=1`,
  `HOMEBREW_NO_AUTO_UPDATE=1`, `DOTNET_CLI_TELEMETRY_OPTOUT=1`,
  `npm_config_offline=true`, `UV_OFFLINE=1`, `PIP_DISABLE_PIP_VERSION_CHECK=1`,
  `PIP_NO_INPUT=1`, ...).
- `WslExec`: `wsl.exe -d <distro> --cd / --exec /usr/bin/env <GUARDS> <program> <args...>`
  with `WSL_UTF8=1`. Distro names are validated; programs must be absolute
  and contain no `=`. Measured on Windows 11: argv passes through byte-exact.
- Tests implement `Exec` with a fixture runner.

Unix scripts are constants passed as `sh -c SCRIPT sh ARGS...`; data travels
only as positional arguments.

## Platform adapters

| Capability id | Windows host | macOS host | Linux host | WSL distro (from Windows) |
|---|---|---|---|---|
| `identity` | registry `MachineGuid` | `ioreg` `IOPlatformUUID` | `/etc/machine-id` | host machine |
| `resources` | sysinfo | sysinfo | sysinfo | `df -kP /` + VHDX file size; no memory (shared VM) |
| `os` | registry `CurrentVersion`; build ≥ 22000 reported as Windows 11 | `sw_vers` + `uname` | `/etc/os-release` + `uname -srm` | same as Linux |
| `tools` | PATH walk in Rust (PATHEXT `.com/.exe/.bat/.cmd` only) | locate script | locate script | locate script, `/mnt/<drive>` skipped |
| `apps.registry` | HKLM 64-bit, HKLM WOW6432Node, HKCU Uninstall keys | – | – | – |
| `apps.bundles` | – | `/Applications` (+1 level), `~/Applications` | – | – |
| `packages.dpkg`, `.rpm`, `.pacman`, `.flatpak`, `.snap` | – | – | dpkg, rpm, pacman, flatpak, snap | same |
| `packages.npm`, `.pnpm`, `.cargo`, `.pip`, `.uv`, `.go`, `.rustup` | manager run directly | manager run with its own dir first on PATH | same as macOS | same as macOS |
| `packages.choco` | first probed `choco`: `choco list --limit-output` | – | – | – |
| `packages.winget` | never run; `unavailable` with the reason (or "winget not found") | – | – | – |
| `candidates.apt` | – | – | `apt-get -s` simulation + list file dates, when dpkg listed packages | same |
| `wsl.distros` | `wsl.exe --list --verbose` + Lxss registry | unsupported | unsupported | – |
| `wsl.config` | `%USERPROFILE%\.wslconfig` read in Rust | – | – | `/etc/wsl.conf` |

### Tools

The locate script prints each PATH entry (with existence), then known
version-manager and package-manager dirs (`~/.cargo/bin`, `~/.nvm/versions/node/*/bin`,
fnm, volta, asdf, mise, pyenv, Homebrew, ...), then every candidate executable
with its `readlink -f` target. Search order is "non-login PATH, then known
dirs": steward never sources shell rc files. The caller decides whether
`/mnt/<drive>` dirs are skipped (WSL yes, native Linux no).

Candidates are deduplicated per (tool, resolved binary) and probed with the
tool's version command, eight at a time. On unix the probe runs as
`sh -c 'PATH="$1:$PATH"; ... exec "$@"'` so `#!/usr/bin/env node` scripts
(npm, pnpm under nvm) find their own runtime. A candidate is installed only if
the probe exits 0; failures are listed in the capability detail. This is what
filters the Windows Store `python.exe` aliases (exit 9009).

`install_hint` (nvm, fnm, volta, asdf, mise, pyenv, sdkman, rustup, cargo,
homebrew, scoop, chocolatey, winget, app-execution-alias, snap,
system-package) is inferred from the path only and always shown as inferred.

### Language packages (`langpkg.rs`)

Globally installed language packages are listed by the managers the tools
probe confirmed, in every environment (Windows, macOS, Linux, WSL). Each
command was shown to work without the network before it was added (ROADMAP
M2). On unix each command runs through the same own-dir-first script as the
version probe, so nvm's npm finds its node; on Windows the manager runs
directly. The seven managers run concurrently; one manager's listings run one
after another.

| Capability | Which installs | Command | Key |
|---|---|---|---|
| `packages.npm` | every `npm` (each node install has its own globals) | `npm ls -g --json --depth=0` | `npm:<npm path>:<name>` |
| `packages.pnpm` | every `pnpm`; a global directory reported twice is listed once | `pnpm ls -g --json` | `pnpm:<global dir>:<name>` |
| `packages.cargo` | the first `cargo` (all share `CARGO_HOME`) | `cargo install --list` | `cargo:<name>` |
| `packages.pip` | `pip` and `pip3`, one per directory, `pip` preferred | `pip list --user --format=json --disable-pip-version-check --no-input` | `pip:<pip path>:<normalized name>` |
| `packages.uv` | the first `uv` (the tool directory is shared) | `uv tool list --show-paths --show-version-specifiers` | `uv:<normalized name>` |
| `packages.pipx` | the first `pipx` (PIPX_HOME is shared) | `pipx list --json` | `pipx:<normalized name>` |
| `packages.go` | the first `go` | `go env -json GOBIN GOPATH GOROOT`, then `go version -m <dir>` | `go:<binary path>` |
| `packages.rustup` | the first `rustup` | `rustup toolchain list -v`, then `<toolchain>/bin/rustc --version` | `rustup:<toolchain>` |

- For Go the binary directory is `GOBIN`, otherwise `bin` under the first
  `GOPATH` entry. When it does not exist (checked with `[ -d "$1" ]` on unix,
  in Rust on Windows) the source is available with no items.
- Each rustup toolchain's version comes from its own `rustc`, not the rustup
  proxy. A `rustc` that fails leaves that toolchain without a version and is
  named in the detail; the source stays available.
- npm exits 1 when it reports problems; its listing is still used when the
  output parses, and the detail says how many problems npm reported.
- Missing manager: `unavailable` ("npm not found"). A listing that fails
  (non-zero exit, timeout, unparseable output) makes the source `failed`
  with the install that failed in the detail; the components of the other
  installs are still stored. A failed source is not compared (ADR-005), so
  one broken install never reads as mass removal.
- `location` of a language package is the manager install that lists it,
  except pnpm (the global directory), uv (the tool's directory, when uv
  prints it), Go (the binary) and rustup (the toolchain directory).
- pipx: the first `pipx`, `pipx list --json`, one package per venv (its main
  package; injected packages are not listed), key `pipx:<normalized name>`.

### Windows package managers

- `packages.choco` runs the first probed `choco` with `list --limit-output`
  (Chocolatey 2.x lists local packages only) and parses `name|version`
  lines. Empty output is zero packages; a line without exactly one `|`, or a
  non-zero exit, fails the source. Each run appends to Chocolatey's own log
  (see `SECURITY.md`).
- `packages.winget` never runs winget. Measured on 2026-12-16, `winget list`
  refreshes its source index over the network when the index is older than
  15 minutes, so the capability is `unavailable` with that reason: the owner
  decided on 2026-12-16 that steward never runs it (Phase 2 decision 5).

### Update candidates (`candidates.apt`)

A candidate is a newer version the environment's package manager already
knows from metadata on disk (ADR-019). It is stored on the installed
component as `candidate { version, origin, as_of_ms }` and is never
compared by `diff`. Only apt has an adapter so far.

- Runs when `packages.dpkg` listed packages and the locate step found
  `apt-get`, as `sh -c 'LC_ALL=C; export LC_ALL; exec "$1" -s -q -o
  Dir::Cache::pkgcache= -o Dir::Cache::srcpkgcache= dist-upgrade'`: a
  simulation that installs nothing and, with both caches set empty, does not
  write apt's binary caches even as root. It reads only the lists already
  downloaded; nothing refreshes them.
- Each `Inst <pkg>[:<arch>] [<old>] (<new> <origins> [<arch>])` line becomes
  the candidate of `dpkg:<pkg>:<arch>`. Lines without `[<old>]` are new
  dependencies, counted in the detail but attached to nothing. Output
  without the `<n> upgraded, <n> newly installed` summary fails the source.
- `as_of_ms` is the newest modification time of `/var/lib/apt/lists/*Release`
  files whose name contains `_dists_<suite>_` for one of the candidate's
  suites (the part of each origin after the last `/`), read with
  `stat -c '%Y %n'`. The detail names the newest list date overall.
- The capability has no item count, so it is not a diff source. Missing
  `apt-get`: `unavailable`; no dpkg packages: `skipped`; not on macOS.

### WSL configuration (`core::wslconf`)

`.wslconfig` (host, read with `std::fs`) and `/etc/wsl.conf` (each scanned
distro, `[ -e /etc/wsl.conf ] || exit 3; exec cat /etc/wsl.conf`) are
parsed as INI: `[section]`, `key = value`, `#` and `;` comment lines, blank
lines. Inline comments are not stripped. Sections, keys and enum values
match case-insensitively; a value in double quotes is checked without them.
The tables follow Microsoft's page
<https://learn.microsoft.com/windows/wsl/wsl-config> as updated 2026-10-16,
with value types boolean, size (digits with B, KB, MB, GB or TB), whole
number, enum, string and path. A missing file is `available` ("WSL defaults
apply" on the host, "no /etc/wsl.conf" in a distro); an unreadable one is
`failed`.

### Component keys

Keys identify an install across scans of one environment:

- tools: `tool:<id>:<discovered path>` (the unresolved path, because nvm,
  fnm and Homebrew Cellar targets embed versions and would turn an upgrade
  into remove + add)
- Windows apps: `reg:<HKLM|HKLM32|HKCU>:<subkey>`
- macOS apps: `bundle:<path>`
- packages: `dpkg:<name>:<arch>`, `rpm:<name>:<arch>`, `pacman:<name>`,
  `flatpak:<app>//<branch>`, `snap:<name>`
- language packages: see the table in "Language packages"
- Chocolatey packages: `choco:<name>`

### Package identity and version schemes (ADR-020)

Besides its key, each component carries:

| Source | `ecosystem` | `package_id` | `package_version` | `scheme` |
|---|---|---|---|---|
| `tools` | – | – | – | `dotted` |
| `apps.registry` | `windows-registry` | uninstall subkey | – | `dotted` |
| `apps.bundles` | `macos-bundle` | `CFBundleIdentifier` | – | `dotted` |
| `packages.dpkg` | `deb` | source package | source version, when it differs from the binary version | `debian` |
| `packages.rpm` | `rpm` | name | – | `rpm` (version printed with the epoch when there is one) |
| `packages.pacman`, `.flatpak`, `.snap` | `pacman`, `flatpak`, `snap` | name or app id | – | none yet |
| `packages.npm`, `.pnpm` | `npm` | package name | – | `semver` |
| `packages.cargo` | `crates.io` for registry crates; none for path and git installs | crate name | – | `semver` |
| `packages.pip`, `.pipx`, `.uv` | `pypi` | PEP 503 normalized name | – | `pep440` |
| `packages.go` | `go` | main module path; for Go distribution binaries (no module) the package path, such as `cmd/go` | – | `go` for module versions; `dotted` with the Go version for distribution binaries |
| `packages.rustup` | `rustup` | toolchain name | – | `semver` |
| `packages.choco` | `chocolatey` | package name | – | `dotted` |

`core::version::compare(scheme, a, b)` orders two versions of one scheme
(`semver`, `pep440`, `debian`, `rpm`, `go`, `dotted`) and returns `None` when
either does not parse. A component without a scheme, or two components with
different schemes, are never compared. Digit runs compare by length after
leading zeros are stripped, so long date-stamped versions cannot overflow.

## Change detection (`core::diff`)

Per environment, latest vs previous scan. A source (capability with an item
count) is compared only when it was `available` in both scans; otherwise it
is reported as "not compared" with both statuses, so a failed adapter never
looks like everything was uninstalled. Reports added, removed, version
changes and OS display-string changes. Each version change has a direction:
`upgrade`, `downgrade`, `equivalent` (same version, different spelling) or
`unknown` (no shared scheme, or a version that does not parse). Identity
fields (`ecosystem`, `package_id`, ...) and update candidates are not
compared.

## Diagnostics (`core::findings`)

At most one finding per check:

- `disk.low_free_space` (warning): free < 10 % and < 100 GiB; volumes under
  1 GiB and image filesystems (squashfs, iso9660, udf, erofs) ignored;
  identical (total, free) pairs counted once.
- `path.missing_entries` (notice): PATH entries that do not exist or contain
  `%`, `$` or a leading `~`.
- `tools.multiple_installations` (info): tools found more than once, listing
  paths and versions. Each install is marked "on PATH" when its directory is
  an existing PATH entry (the earliest one is "first on PATH") or "not on
  PATH" when it came from a known version-manager dir. Known-dir installs
  never claim precedence: which one a shell runs depends on rc files steward
  does not read.
- `wsl.config` (notice, one per environment): lines of `.wslconfig` (host)
  or `/etc/wsl.conf` (distro) that are not in Microsoft's documented
  settings or have an invalid value: unknown section, unknown key, invalid
  value, unrecognized line, setting before any section. The last item links
  the documentation. It does not say what WSL does with such lines, because
  Microsoft does not document that.

## Storage (`steward-store`)

Tables `machines`, `environments`, `scans` (OS, resources, capabilities and
findings as JSON text) and `components` (`PRIMARY KEY (scan_id, key)`,
`ON DELETE CASCADE`). Migrations are an ordered SQL list tracked with
`PRAGMA user_version`, one transaction each; a database with a newer version
is refused. WAL journal, foreign keys on, 5 s busy timeout, parameterized SQL
only.

| Version | Change |
|---|---|
| 1 | Phase 1 tables. |
| 2 | `components` gains `ecosystem`, `package_id`, `package_version` and `scheme`. Existing rows are filled from their source; Debian source packages and macOS bundle ids were not recorded in v1 and stay empty until the next scan. A stored scheme this steward does not know reads as none. |
| 3 | `components` gains `candidate_version`, `candidate_origin` and `candidate_as_of`. No backfill; a component has a candidate only when `candidate_version` is set. |

## Environments

- Host: `<machine>:host`.
- WSL: `<machine>:wsl:<distro>`; attributes hold state, WSL version, default
  flag, Docker Desktop flag and the Lxss GUID.
- steward running inside WSL reports its own distro as a `wsl` environment
  (machine id from the distro's `/etc/machine-id`) and marks WSL enumeration
  unsupported.
