# Security

steward inspects a personal machine, so it is built to collect little, run
nothing it does not have to, and keep what it learns local.

## Principles

- Local-first: no telemetry, no network calls, no account, no cloud. The
  core works without any LLM.
- Least privilege: run as the normal user. steward never asks for or needs
  administrator or root rights, and Phase 1 has no code path that elevates.
- Read-only discovery: no install, update, removal, service start or config
  write. Destructive or sensitive actions (later phases) will require
  explicit approval and an audit trail.
- Minimal collection: steward does not read browser data, cookies, SSH or GPG
  keys, tokens, shell history or documents. It lists directory entries on
  PATH and known tool dirs, reads app metadata (`Info.plist`, uninstall
  registry values), and runs version commands.
- Your data is inspectable (plain SQLite), exportable (`--json`) and
  deletable (`steward data delete --yes`).

## Trust boundaries

| Boundary | Phase 1 handling |
|---|---|
| steward core ↔ external tools | Output is untrusted: parsed by pure functions, control and bidi characters stripped before storage or display, parse failures become `failed` capabilities. |
| Windows host ↔ WSL distro | Only `wsl.exe -d <validated name> --exec` with argv; distro content is untrusted like any tool output. Stopped distros are not started unless `--allow-start`. |
| steward ↔ local database | Parameterized SQL only; newer schema versions refused. |
| External integrations, AI providers, privileged execution, registered repos, managed environments | Do not exist in Phase 1. Each will be a separate boundary with its own review. |

## Threats

| Threat | Mitigation now | Later |
|---|---|---|
| Command injection | No shell strings built from data. Unix scripts are constants; data goes in positional args. Tool names are a fixed table (tested to be `[A-Za-z0-9-]`). `WslExec` rejects non-absolute programs, programs containing `=` and invalid distro names. | Same rule for action execution. |
| Malicious tool output / package metadata | Treated as data. Size capped (32 MiB), timeouts (15 s), control/bidi characters stripped (prevents terminal escape injection), no output ever executed or interpolated. | Signed metadata checks, provenance. |
| Malicious release notes, prompt injection | Not fetched in Phase 1. | Release notes and advisories will be stored as untrusted evidence; an optional LLM may summarize them but never act on instructions inside them. |
| Compromised repositories / packages | Not fetched in Phase 1. | Evidence-based update classification; never auto-update without policy approval. |
| Side effects of version probes | Guard environment (`RUSTUP_AUTO_INSTALL=0`, `GOTOOLCHAIN=local`, `COREPACK_ENABLE_NETWORK=0`, `MISE_NOT_FOUND_AUTO_INSTALL=false`, update notifiers off, `HOMEBREW_NO_AUTO_UPDATE=1`, .NET telemetry off), stdin closed, empty working directory so project files (`rust-toolchain.toml`, `global.json`, `.tool-versions`) cannot switch toolchains. On Windows that directory is always `%LOCALAPPDATA%\steward\data\probe-cwd`, never next to a `--db` file; on unix it is `/`. | Best effort: a tool may still write its own cache (corepack, for example). |
| Path traversal / symlink attacks | Discovery only lists fixed directories and resolves links for display (`readlink -f`, `canonicalize`); it never follows a link to write. macOS bundle scan reads only `<bundle>/Contents/Info.plist`. | Action execution will resolve and validate targets. |
| Privilege escalation | No elevation code. Programs run with the user's rights. Windows `.bat/.cmd` probes use Rust's argument escaping; only `.com/.exe/.bat/.cmd` from PATHEXT are run, never script hosts (`.js`, `.vbs`). | Privileged execution will be a separate, approved component. |
| Unauthenticated remote commands | No listener, no IPC, no network. | Multi-machine sync (Phase 6) will be encrypted and opt-in. |
| Sensitive data in logs | Logging is off by default (`STEWARD_LOG`), goes to stderr only, and logs commands steward itself built. Raw machine ids are hashed before storage. | Redaction for any future log export. |
| Scope creep into private files | Discovery reads only the paths listed in `docs/ARCHITECTURE.md`. | Registered repos (Phase 4) only when the user registers them. |

## Known limitations

- rustup, dotnet, corepack and go also search parent directories of the
  working directory. On Windows those parents are `AppData\Local\steward\data`,
  the user profile and `C:\`; a `rust-toolchain.toml`, `global.json`,
  `package.json` or `go.mod` placed there would still affect probes.
- The database is not encrypted; it relies on file permissions. On unix the
  data directory is created with mode 0700. On Windows it lives in the
  user's `%LOCALAPPDATA%`.
- The database contains paths under the user's home and the hostname.
- A version probe executes the binary found on PATH. A malicious binary
  placed on PATH would run with the user's rights; that is the same exposure
  as typing its name in a shell, but steward does it automatically. Use
  `steward capabilities` and `STEWARD_LOG=debug` to see what ran.
- Killing `wsl.exe` on timeout stops the Windows-side client; the Linux
  process may finish on its own.
- `snap --version` and `snap list` talk to snapd, which may be
  socket-activated.

## Reporting

This is a private personal project. Report issues to the repository owner.
