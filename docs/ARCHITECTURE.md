# Architecture

A modular monolith: one binary, four crates with one-way dependencies.

```
steward-cli ──► steward-discovery ──► steward-core
     │                                    ▲
     └────────► steward-store ────────────┘
```

| Crate | Owns | Must not |
|---|---|---|
| `steward-core` | Domain types (`Machine`, `Environment`, `ScanReport`, `Component`, `Capability`, `Finding`), `diff`, `findings` (diagnostics), `text` (sanitizing, version extraction, timestamps), `version` (comparison per version scheme) | do IO or depend on an OS |
| `steward-discovery` | `exec` (process runners), platform adapters (`windows`, `macos`, `unix`), `wsl`, `tools`, `identity`, `resources` | write files or settings, or start anything that keeps running |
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
  `HOMEBREW_NO_AUTO_UPDATE=1`, `DOTNET_CLI_TELEMETRY_OPTOUT=1`, ...).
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
| `packages.*` | – | – | dpkg, rpm, pacman, flatpak, snap | same |
| `wsl.distros` | `wsl.exe --list --verbose` + Lxss registry | unsupported | unsupported | – |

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

### Component keys

Keys identify an install across scans of one environment:

- tools: `tool:<id>:<discovered path>` (the unresolved path, because nvm,
  fnm and Homebrew Cellar targets embed versions and would turn an upgrade
  into remove + add)
- Windows apps: `reg:<HKLM|HKLM32|HKCU>:<subkey>`
- macOS apps: `bundle:<path>`
- packages: `dpkg:<name>:<arch>`, `rpm:<name>:<arch>`, `pacman:<name>`,
  `flatpak:<app>//<branch>`, `snap:<name>`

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
fields (`ecosystem`, `package_id`, ...) are not compared.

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

## Environments

- Host: `<machine>:host`.
- WSL: `<machine>:wsl:<distro>`; attributes hold state, WSL version, default
  flag, Docker Desktop flag and the Lxss GUID.
- steward running inside WSL reports its own distro as a `wsl` environment
  (machine id from the distro's `/etc/machine-id`) and marks WSL enumeration
  unsupported.
