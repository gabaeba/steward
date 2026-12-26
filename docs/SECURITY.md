# Security

steward inspects a personal machine, so it is built to collect little, run
nothing it does not have to, and keep what it learns local.

## Principles

- Local-first: no telemetry, no account, no cloud. steward has no
  language model and asks none (ADR-041). It contacts public data sources only in an online check you
  start: `steward check`, or Check online in the desktop window followed by Send
  this list (see "Network access"), and asks for its own latest release only
  in such a check, when you run `steward update` or when you press Check for
  updates or Install in the window (see "Updates"). Scans, every other command
  and the rest of the desktop window stay offline. steward itself contacts nothing
  in `steward apply` or `steward maintain`; the package manager it runs contacts its
  registry, as the action's disclosure says.
- Least privilege: run as the normal user. steward never asks for or needs
  administrator or root rights and has no code path that elevates. The one
  elevation is Windows Installer's own administrator prompt when an MSI copy
  of steward updates itself: msiexec asks for it, steward never does.
- Read-only discovery: no install, update, removal, service start or config
  write. Discovery stays read-only in Phase 3 too: actions are planned and run
  apart from it (see "Maintenance actions"). steward runs an approved action
  only after a yes for that action's id, or, in `steward maintain`, after one
  yes for a list of actions that a standing authorization you created covers
  (see "Standing authorizations"), and records the approval, the start and the
  result in an append-only history. Nothing runs by itself: there is no
  schedule.
- Minimal collection: steward does not read browser data, cookies, SSH or GPG
  keys, tokens, shell history or documents. The one exception is a configuration
  file you register by its path, and only when you ask for it (see "Registered
  configuration files"). steward lists directory entries on
  PATH and known tool dirs, reads app metadata (`Info.plist`, uninstall
  registry values), runs version commands, and runs package managers' own
  offline listing commands (see "Language packages" in `ARCHITECTURE.md`).
- A few numbers of each scan stay longer than the scan, for the newest 1,825 days with a scan of each environment (ADR-036). That is five years with a scan
  a day and longer with fewer, and an environment that is scanned no more keeps them until you delete the data. They are: when it ran, how long it and its parts took, how many
  items each part listed, size and free space of the disks with their mount points, the size of a distro's disk file, steward's version, the system's
  name and version, the processor's name with its cores and the memory, and the registration id of a WSL distro. No package names, no paths of programs and nothing of a repository
  or a configuration file. They show on which days you scanned. Nothing of it is ever sent; it is part of an export, and deleting the data deletes it. steward has no
  command that deletes only this.
- Your data is inspectable (plain SQLite), exportable (`--json`, `steward
  data export`) and deletable (`steward data delete --yes`). An export file
  holds what the database holds: install paths (which contain your user
  name), the hostname and a hardware summary. steward writes it only where
  you ask and never overwrites a file without `--force`; treat it as you
  would the database.
- Settings (`config.json`, ADR-024) cannot make steward start a stopped WSL
  distro on its own. `wsl.stopped` is `skip` or `ask`: the GUI asks first,
  the CLI skips the distro. Starting one always needs an explicit request
  (`--allow-start`, or the user's answer in the GUI), as ADR-007 requires,
  and the approval names each distro: approving one never starts another.

## Trust boundaries

| Boundary | Phase 1 handling |
|---|---|
| steward core ↔ external tools | Output is untrusted: parsed by pure functions, control and bidi characters stripped before storage or display, parse failures become `failed` capabilities. |
| Windows host ↔ WSL distro | Only `wsl.exe -d <validated name> --exec` with argv; distro content is untrusted like any tool output. Stopped distros are not started unless `--allow-start` (or, in the GUI, the user says yes when asked); no setting starts one. Distro names from the settings file are validated like `--wsl` names. |
| steward ↔ local database | Parameterized SQL only; newer schema versions refused. The action history refuses updates, deletes and replacing inserts by trigger. |
| steward ↔ the package managers it runs | Only `steward apply`, the window's Approve and run and `steward maintain`, all through `steward_app::apply`, only an npm, pipx or uv action prepared for approval, only after the user's yes for its id, or in `steward maintain` after one yes for the listed actions, each covered by an active standing authorization that the plan made again right before it still shows (`authorizations.json`, created only by `steward authorization add` after its own yes, or by hand). The program is the manager install the scan listed, run by absolute path with argv from the typed table, never through a shell, stdin closed, with `ACTION_ENV`, off steward's console and under the manager's timeout. Its output is untrusted text: each line is cleaned before it is shown, and only the first error line (cleaned, then cut to 120 characters) is stored. Its exit code alone never makes an action verified: the manager's own offline listing must show the new version. See "Maintenance actions". |
| Desktop window (`steward-gui`) ↔ the user and the OS | The same data and the same code paths as the CLI, through `steward-app`: it reads the store, runs the same read-only scan, marks findings, runs the online check, exports and deletes. It contacts public sources only after Check online has shown the full list of what the check sends (`check::disclosure_text` of the plan) and the user pressed Send this list; the check then runs that same plan, with the options it was built with, and nothing else. It asks for steward's own feed only when the user presses Check for updates, and downloads and installs a newer steward only when the user presses Install steward X (see "Updates"). It loads no remote content. A release-notes link opens in the default browser only on a click, and only for an address starting with `https://github.com/` without spaces or control characters; every other address from a source, API endpoints included, is plain text. It runs a package manager only after the user pressed Approve and run under an action's full disclosure, through `steward_app::apply::approved` with the same rules as `steward apply` (the plan made again, the lock, the preconditions, the runner, the history; see "Maintenance actions"); the command's output is drawn as cleaned plain text and never stored. While an action runs the window refuses to close and to start anything else. It runs no other command of its own besides the scan's probes and, after Install steward X, the update's own steps (the setup, msiexec, `tar`, and the new copy it starts before quitting): "Open folder" asks the platform to show the database in its file manager (Explorer through the shell API on Windows, Finder on macOS, the desktop's file manager on Linux), and Export writes only to the file the user picks in the save dialog. Text from scans and sources, release notes included, is drawn as plain text, never interpreted. On Windows the first system notification writes `HKCU\Software\Classes\AppUserModelId\steward.gui` (value `DisplayName`, GPUI does this so the notification shows the name steward); "Delete all steward data" and `steward data delete` remove that key when they delete the default database, and only when its `DisplayName` is `steward`; another database (tests, `--db`) leaves the registry alone, so no test writes to or deletes from it. |
| Desktop window ↔ a theme file the user imports | Untrusted. At most 64 KiB is read and parsed as JSON; it must have steward's marker, a name (control and direction characters removed, 60 characters at most) and nine `#rrggbb` colors, and nothing else in it is used (`steward_app::appearance::import_theme`). It names no file, address or font, so it can change only colors, and text stays readable whatever they are. The same checks apply to custom themes in the settings file. An export goes only where the save dialog says. |
| steward ↔ public data sources over HTTPS | Only in an online check the user starts. All of it is in one crate, `steward-online`, the only one with an HTTP client. Responses are untrusted text; see "Network access". |
| steward ↔ a registered repository | Only a folder in `repositories.json`, a professional one only with `read_offline`, only in `steward repo scan`, offline. Its contents are untrusted: a fixed list of file names, size limits, no links, no nested repositories, pure parsers, nothing in it is run and nothing is written into it (see "Registered repositories"). |
| steward ↔ a registered configuration file | Only a file in `files.json`, only in `steward file status`, `snapshot` and `diff` and with the buttons on its page in the window, offline. Refused by name when it usually holds secrets. Its content goes through one filter before anything else sees it, and only what the filter lets through is stored, shown or exported. Nothing is ever written into it (see "Registered configuration files"). |
| steward ↔ its own releases | Only in an online check (unless the settings turn the `steward` source off), in `steward update` and after Check for updates or Install in the window, through the same client in `steward-online`. steward builds every address from fixed parts and a checked version; the feed's content never supplies one. A release file counts only once its signature verified with the public key built into steward, and only such a file is written, unpacked or run, after the user said yes (see "Updates"). It replaces only steward's own files: the setup or MSI, the AppImage file, the app bundle, or the entries of the archive's own folder. |
| Privileged execution, managed environments, language models | Do not exist; steward runs no action that needs administrator or root rights, and it neither starts a language model nor sends one anything (ADR-041). Each would be a separate boundary with its own review. |

## Threats

| Threat | Mitigation now | Later |
|---|---|---|
| Command injection | No shell strings built from data. Unix scripts are constants; data goes in positional args. Tool names are a fixed table (tested to be `[A-Za-z0-9-]`). `WslExec` rejects non-absolute programs, programs containing `=` and invalid distro names. The planner builds each command as argv from a fixed table per manager, after the name and version passed their character checks and never when either starts with `-` (see "Maintenance actions"). `steward apply` runs exactly that argv; in a distro the `wsl.exe` argv is built by a pure, tested function that validates the distro name and the program the same way. | |
| Malicious tool output / package metadata | Treated as data. Size capped (32 MiB), timeouts (15 s), control/bidi characters stripped (prevents terminal escape injection), no output ever executed or interpolated. | Signed metadata checks, provenance. |
| Malicious release notes, prompt injection | Stored as capped, sanitized plain text with its source. The rules that label updates take a type without a text field, so no text reaches them (tested with release notes and advisories that give orders; see "Untrusted text"). | None planned: no language model reads them in steward (ADR-041). Whoever hands the text of `--notes all` to one gives it text of others, which can hold orders. |
| Compromised repositories / packages | A withdrawn release is "Skip this release"; a new release waits 7 days before it is called safe, time for a compromise to be noticed, unless it fixes a listed advisory or its vendor marks it as a security release. Besides a newer steward, signed with its key, steward installs only the exact version an action names, after a Level 2 policy and your yes for that action (or your yes for a `steward maintain` list your standing authorization covers: at most a minor-version jump, never Update with caution), on answers from the last 24 hours; a changed or unsigned steward file is refused before it is written ("Updates"). Installing a package runs its code, as the disclosure says. | Never auto-update without policy approval. |
| Running an action twice, or two at once | One lock per data directory (`actions.lock`) for actions; recovery marks what a stopped steward left open as interrupted and never retries it; no action starts while an interrupted command may still run (its start, its timeout and 90 s). | |
| A history rewritten to hide an action | Triggers refuse `UPDATE`, `DELETE` and an insert onto an existing id; nothing prunes it. Anyone who can write the file can still delete it, as with the database itself. | |
| Side effects of version probes and package listings | Guard environment (`RUSTUP_AUTO_INSTALL=0`, `GOTOOLCHAIN=local`, `COREPACK_ENABLE_NETWORK=0`, `MISE_NOT_FOUND_AUTO_INSTALL=false`, update notifiers off, `HOMEBREW_NO_AUTO_UPDATE=1`, .NET telemetry off, `npm_config_offline=true`, `UV_OFFLINE=1`, `PIP_DISABLE_PIP_VERSION_CHECK=1`, `PIP_NO_INPUT=1`), stdin closed, empty working directory so project files (`rust-toolchain.toml`, `global.json`, `.tool-versions`) cannot switch toolchains. On Windows that directory is always `%LOCALAPPDATA%\steward\data\probe-cwd`, never next to a `--db` file; on unix it is `/`. | Best effort: a tool may still write its own cache (corepack, for example). |
| Path traversal / symlink attacks | Discovery only lists fixed directories and resolves links for display (`readlink -f`, `canonicalize`); it never follows a link to write. macOS bundle scan reads only `<bundle>/Contents/Info.plist`. | Action execution will resolve and validate targets. |
| Privilege escalation | No elevation code. Programs run with the user's rights. An MSI update runs msiexec, whose Windows Installer asks for administrator rights itself; steward never does. Windows `.bat/.cmd` probes use Rust's argument escaping; only `.com/.exe/.bat/.cmd` from PATHEXT are run, never script hosts (`.js`, `.vbs`). | Privileged execution will be a separate, approved component. |
| Unauthenticated remote commands | No listener, no IPC. The online check only sends requests; nothing it receives starts an action. The one thing steward runs from a download is a newer steward, and only a file whose signature verified with the key built into steward, after the user's yes; the feed can name a version and signatures, never a command, a path or an address. | None planned: steward does not connect to other computers (ADR-042). |
| Sensitive data in logs | Logging is off by default (`STEWARD_LOG`), goes to stderr only, and logs commands steward itself built. Raw machine ids are hashed before storage. | Redaction for any future log export. |
| Scope creep into private files | Discovery reads only the paths listed in `docs/ARCHITECTURE.md`. A repository is read only when the user registered it, and in it only files with one of five names (see "Registered repositories"). `.env`, `.npmrc` and every other file are never opened. | A configuration file is read only when the user registered it by its path (see "Registered configuration files"). |

## Maintenance actions (Phase 3)

Decided in ADR-029. `steward plan` plans and shows; only `steward apply`, the window's Approve and
run and `steward maintain` run an action, all through `steward_app::apply`.

What `steward plan` does: it reads the latest scans, the stored answers as `steward updates`
does, the action history and `policies.json`; it turns each labelled update of a known manager
into an action with its exact command and disclosure, and lists the reinstalls of verified
actions. It contacts nothing, writes nothing (no database row, no file), starts no process and
asks for no rights. `steward policy path` and `steward policy show` only read the policy file;
`steward authorization path` and `show` only read the authorization file.

Mandatory restrictions, in code, applied before any policy, each with its own reason and test:

- "Skip this release", "Insufficient information" and "Manual migration required" are refused;
  "Wait for further validation" is not proposed.
- A name or version becomes an argument only after the ecosystem's character check (the
  registry name check for npm, crates.io, PyPI and Chocolatey; Debian Policy for apt;
  `[A-Za-z0-9._-]` for rustup toolchains; versions `[0-9A-Za-z.+~:-]`, at most 64 characters),
  and never when it starts with `-`, so `--registry=x` or `-g` cannot become an option.
- Commands come only from the typed table of managers; nothing from a website, a release note,
  a document or a model reaches them. The target is the version the label judged, never
  "latest".
- Docker Desktop's distros are refused. A distro not running at its last listing keeps its
  action with the precondition that it must be running; steward never starts one for an action.
- Kernel, driver and firmware packages are refused by name (`linux-image-*`,
  `linux-headers-*`, `linux-modules*`, `linux-generic*`, `linux-firmware*`, `nvidia-*`,
  Chocolatey ids containing `driver`); the operating system has no action type. The list is
  a heuristic: a driver package named otherwise is not caught.
- apt and Chocolatey need root or administrator rights, and an npm under `/usr/` is taken to
  need root: those are never executable. Only npm, pipx and uv with user rights may be
  prepared for approval; rustup, cargo, pip, pnpm, apt and Chocolatey are always for the user
  to run.

The policy file is parsed strictly, unlike the settings: an unknown field, manager or value, a
Level 3 (a standing authorization instead), a rule with both or neither of a level and a block, or a package without its manager
makes `steward plan` refuse and name the file, because an ignored block would fail open. A
policy can lower or block what the restrictions allow; it cannot lift a restriction.

An action's disclosure says that the manager contacts the registry it is configured for, which
steward does not read, and that installing runs code from the package and its dependencies
(apt's and Chocolatey's scripts with root or administrator rights). Running such a command
yourself has those effects, whatever steward checked.

### Running an action (pass 2)

- Approval: `steward apply <id>` runs only an action or a reinstall the plan prepared for
  approval, and only after the disclosure was shown and the user said yes on the terminal or
  passed `--yes`; `--json` and a missing terminal never ask. In the window the yes is pressing
  Approve and run under the action's disclosure (no system dialog), which the history records as
  "approved in the window"; it is offered only for an id `apply::prepare` accepted, and refused
  while a scan, an online check, a deletion, an update or another action runs or is open. After the yes the plan is made
  again, with the settings and policies as they are then: unless it still prepares the same
  command on fresh answers, nothing runs. A reinstall is a new action with
  its own id and its own yes, never the original's. The answers behind an action must be from
  the last 24 hours; a reinstall needs the registry's answer from the last 24 hours to list the
  old version and not withdraw it.
- What runs where: in the environment steward runs in (the Windows host, a Linux or macOS
  host, or the distro when steward runs inside WSL) and, from Windows, in a running WSL distro
  through `wsl.exe`. Anything else stays for the user to run. steward never starts a distro for
  an action: the host's `wsl.exe --list --verbose`, which starts none, must list it as
  `Running` right before the command, and again right before the scan after it (a distro
  stopped meanwhile is not scanned). A unix command (Linux, macOS, a distro) must not run as
  root: `/usr/bin/id -u` answering `0`, or failing, refuses it.
- Runner: the manager install the scan listed, by absolute path, argv only, stdin closed,
  `ACTION_ENV` (the probe guards without `npm_config_offline` and `UV_OFFLINE`, plus
  `UV_PYTHON_DOWNLOADS=never` so uv cannot fetch a Python the disclosure does not name), off
  steward's console (`CREATE_NO_WINDOW`, or its own process group on unix) so Ctrl+C reaches
  only steward. On the Windows host it runs in the empty probe directory, and a timeout kills
  the whole process tree with `%SystemRoot%\System32\taskkill.exe /T /F /PID`. In a distro and
  on Linux it runs under `/usr/bin/timeout --kill-after=30s <N>s` (refused without it), with
  steward's own timer at N + 60 s as a backstop; on macOS, which has no `timeout`, steward's
  timer at N kills the process group. The runner's rules (an absolute program, no `=`, a valid
  distro name) are checked before `started` is recorded. steward's own probes for the action
  and its scan after run in their own process group on unix, so the terminal's Ctrl+C cannot
  end them halfway; output written to a closed terminal is dropped, never a reason to stop.
- Lock and recovery: one action at a time per steward data directory, through `actions.lock`
  there (never beside `--db`); scans and checks do not take it. An action left `approved` or
  `started` by a stopped steward becomes `interrupted` and is never retried, and no other
  action recorded in the same database starts until the interrupted command's start, its
  timeout and 90 s have passed.
- Ctrl+C, or the window's Cancel, cancels until the command starts (`cancelled`); after that
  steward says the command cannot be stopped and when its timeout ends it.
- Verification: `verified` only when the command exited 0 and the manager's listing (the
  scan's own command and parser) shows the new version; then only that environment is scanned.
- What is recorded: every step as a row of `action_history` with the action's full identity
  (machine, environment, key, manager, package, versions, argv), its state, time, exit code,
  duration and, on failure, one cleaned line (the manager's first error line, at most 120
  characters). The full output is shown live, each line cleaned, and never stored.

### Standing authorizations (pass 4)

- What one is: an entry of `authorizations.json` beside the settings file, with an environment,
  npm, pipx or uv, optionally a package, the labels it allows (Safe to update, Security update
  recommended; never Update with caution) and an expiry at most 90 days after its creation. It
  covers an action only while it is active, and only when the policy prepared that action for
  approval (Level 2, executable, user rights, where steward runs it), the label is one it names
  and the update is at most a minor-version jump (no new major version under the caret rule, no
  pre-release, an upgrade, a version that parses). These restrictions are code of their own,
  ahead of the planner's, so a later widening of Level 2 does not widen Level 3; a block, Level
  0 or Level 1 keeps an authorization from applying, and a reinstall is never covered, nor an
  update that already ran and was verified once and was then undone (a reinstall, or a change
  outside steward, put the old version back; or no scan succeeded since): it needs `steward apply`
  and its own yes. It only
  removes the per-action yes: it never prepares an action, and no policy level gives Level 3.
- The file is parsed strictly, like `policies.json`: an unknown field or value, a bad time, a
  repeated id, more than 90 days or a refused label makes `steward plan`, `apply`, `maintain`,
  `steward authorization add|revoke` and the window's plan refuse and name the file and the
  entry, since an ignored restriction would fail open. `add` and `revoke` never rewrite a file
  they cannot parse, and write atomically.
- Creating one needs its own yes: `steward authorization add` shows what it grants and asks
  "Create this authorization?" on a terminal, or needs `--yes`; `--json` never asks.
  `revoke` only takes permission away, so it does not ask. The window only reads the file.
- Running: only `steward maintain`, started by the user; nothing runs in the background. It lists
  each covered action with its exact command and authorization (`--dry-run` stops there and
  prints every disclosure and what each authorization covers), then needs one yes for the list
  ("Run these N actions now?", or `--yes`; refused without a terminal and with `--json`). Each
  action then goes through `apply::approved` as with `steward apply`, after its disclosure is
  shown: the plan is made again, must give the same command and must still show the same
  authorization covering it, else nothing runs and nothing is recorded; then the lock, recovery,
  the crash wait, the preconditions and the history. It stops at the first action that does not
  end verified. Ctrl+C sets the stop first, then cancels the current action if its command has
  not started; no further action starts.
- What is recorded: the approval row's detail starts with `authorized by <id> (<what it allows>)`
  and says how maintenance was started. Creating and revoking an authorization are not recorded
  in the database; the file's `created` and the approval rows are the record.

## Registered repositories (Phase 4)

What is read:

- Only a folder the user registered with `steward repo add` or in `repositories.json`, and only when
  `steward repo scan` is run or Read is pressed for that repository in the window. `steward scan` and `steward check`
  never look at repositories; `steward check --repo` works from the stored reading, and so does the window's Repositories
  page. Opening that page looks at no repository.
- A professional repository is not read, and its folder not even looked at, unless its entry says
  `"read_offline": true`. There is no default kind, and an invalid file stops every command that uses
  it.
- When a professional folder lies inside a personal repository, reading that one leaves it out, also when
  `read_offline` allows reading it by itself: steward does not enter it, and keeps only the packages that
  the other members ask for themselves, since a lock file of the repository can list the folder's own
  package and what it needs. A personal repository inside a professional folder is read, because its own
  entry says so, but nothing about it is ever sent.
- The folder needs `.git` at its top. A drive or file system root, the home folder and a network path
  are refused, when adding and at every reading. `steward repo add` follows a link once, to store the
  real path; a registered path that leads through a link is refused at every reading.
- In the folder only files named `Cargo.toml`, `Cargo.lock`, `package.json`, `package-lock.json`,
  `pnpm-lock.yaml`, `yarn.lock`, `go.mod`, `go.work`, `pyproject.toml`, `uv.lock`, `poetry.lock` and
  `pylock.toml` are opened, and those that name the versions of tools: `rust-toolchain.toml`,
  `rust-toolchain`, `.nvmrc`, `.node-version` and `.tool-versions`. So are `action.yml` and `action.yaml`, `Dockerfile` and `*.Dockerfile`, `compose.yaml`, `compose.yml`, `docker-compose.yaml` and `docker-compose.yml`, and the workflows of GitHub Actions: `*.yml` and `*.yaml` directly in
  `.github/workflows` at the top of the repository. Of `.github` steward looks at nothing else but the action files and Dockerfiles below `.github/actions`. All other hidden folders, `node_modules`, `site-packages`,
  `target`, `vendor`, `dist`, Unity's `Library/PackageCache` and folders of test data are skipped, other repositories inside it are skipped
  and named, links are never followed, and a file or folder that would first be downloaded from a cloud
  folder is left alone.
- In a WSL distro steward runs only `/bin/sh` with its own fixed scripts, which use `find`, `readlink`,
  `stat` and `head`, and only while `wsl.exe --list` says the distro is running. Paths travel as
  positional arguments. Docker Desktop's distros are refused.

A hostile file cannot end steward or fill the memory: sizes, counts and names are bounded, and a file
over a limit is left out by name.

What is stored, in the local database and in an export: the repository's path, and of its last reading
the project folders, the package names, versions and requirements, which packages of `Cargo.lock` and `package-lock.json` need which others and in which versions, for an action or an image the tag, branch, commit or digest its file names and that file, a word for where each package
came from, the npm scopes and owners of Go modules of the repository's own packages and whether there can be more, whether a lock file
covers another folder, and which of the repository's folders were not read. Never an address, a token, a hash or a path that
leads out of the repository. The name of an image keeps its registry only when that is one of six anybody can use, since another host can be a private name; one with anything else in it that looks like a host is only counted. Nothing else of a Compose file is kept, which often holds passwords. A name or a version the ecosystem does not allow is left out and counted. Error texts name a file and a line and never quote it.

Of what the repository asks for (`rust-version`, `engines`, `packageManager` and the files with versions of
tools) steward keeps the file, the tool and a version, a range or a name from a fixed list such as `stable` or
`lts/*`, for tools a scan looks for. Those files can hold anything: a folder (`path:`), the hash of a download,
any text in `.nvmrc`. What is not a version is not kept and not shown, only that it is none. These files say
nothing about packages, so nothing about them changes what a check may send, and none of it is sent.

`steward health --repo` compares this with the last scan. It starts no program and looks at no repository: no tool is
asked for its version inside a project, where the project could decide which program answers.
The findings a user marked as expected are stored with the repository's reading and deleted with it. They hold what the
finding said: files of the repository, versions, and where a tool was found.

An export leaves out a reading that `repositories.json` does not allow any more, with its marks, and stops when that file
is invalid.

A package counts as public only when its lock file names the public registry for it, or, where the files cannot say it (pnpm, Yarn 2 and later, Poetry, Go, GitHub Actions),
when the repository's entry confirms it. Whatever is unclear counts as private, and so does
everything in a project without a usable lock file.

What is sent (ADR-032):

- Nothing, unless `steward check --repo <name>` names the repository, or its own Check online is pressed on its page in the
  window, which is about that one alone, and then Send this list. The window's Check online on Updates, Preview online check
  and a plain `steward check` cannot name one.
- Nothing about a professional repository, whatever may be read of it, nor about a personal one whose folder lies
  inside a professional one. `repositories.json` decides at that moment: it is read when the list is made and
  again right before the first request. When it is invalid or changed in between, nothing is sent, nor when
  the settings changed. The check itself compares them, whoever started it.
- Names of direct packages to crates.io's index, the npm registry, PyPI or the Go module proxy. Names and locked versions of the
  direct and indirect packages to OSV.dev, and for a direct one the newer version its registry named. GitHub gets only the names of actions, and with `--package` one repository.
- With `steward check --repo <name> --package <package>` nothing but what the plan for that one package needs (ADR-040), and only when the rules here let its name be sent: its name to its registry, also when only other packages need it; its name with the locked and every newer
  version to OSV.dev; for a crate the names of at most 30 crates of the lock file that need it to crates.io's index, each of which these rules let through too; and to api.github.com the name of the repository its registry or `--notes-from` names, for up to five pages of releases.
  The list names all of them. The option only leaves things out: `choose_for` does what `choose` does and then narrows it.
- No name from a project with pnpm or with Yarn 2 or later without `"public_npm_registry": true` in the repository's entry, because their lock
  files do not say which registry was used. `.yarnrc.yml` would, and is never opened, since it can hold a token.
- No name from a Poetry project without `"public_pypi": true` in the repository's entry, because poetry.lock names an index only when it is another one, and then none with
  a source. From `uv.lock` and `pylock.toml` only packages whose index is `https://pypi.org/simple` and whose files are all on files.pythonhosted.org, and none when a `pyproject.toml` of the repository sets a proxy index of uv, was not read or could be in what was left out, there is a `uv.toml`, which steward never opens, or no `pyproject.toml` is beside the lock file.
- No Go module without `"public_go_modules": true` in the repository's entry, because no file of Go's says whether a module is public. With it
  still none that a `replace` line exchanges, for a folder or another module, and none in a repository with a `go.mod` or `go.work` that was not read, or whose
  `go.work` uses a folder that was not, unless `"public_scopes"` names the module's owner. What a `replace` line puts in the place of a module is not kept at all.
- No Go module of the owner of the repository's own modules, or of those of another registered repository, by the same rules as an npm scope. The owner is the first two
  parts of the path on github.com, gitlab.com and bitbucket.org, and the host everywhere else.
- No Go module and no scoped npm package of any repository while an earlier steward made the reading of a registered one: it did not look for all
  owners and does not say so. An owner that `"public_scopes"` of the checked repository names is the exception. The list names the command that reads the other one again.
- No npm package in a scope that is the repository's own, or the own one of another registered repository steward has
  read, unless `"public_scopes"` in the entry of the repository that is checked, or of the one that owns the
  scope, names it. The scope of a package from a local folder or another registry counts as own, also the one only a lock file of Yarn names, except where that
  registry stands in for npm's own by serving packages without a scope too.
- No npm package in any scope when steward found a file that could name an own one and did not read it, unless
  `"public_scopes"` names it: a `package.json` or lock file that is damaged, too large, a link or in the cloud, a folder that pnpm's lock file lists and steward did not read, a line in Yarn 1's lock file that nobody steward read asks for, a folder in Yarn's lock file whose package can have another name, or a repository over the limits. The same when a professional folder is inside, or a registry stands in for npm's. For
  the other registered repositories the list only names those whose scopes are not, or not all, known.
- No package that only other packages need when the lock file also covers another folder or one that was not read: a
  path dependency on a folder beside it, another repository inside it, a local tarball. Such a folder can be a
  professional project, and a lock file does not say whose the packages are.
- No name in `check.exclude`.
- No action of GitHub Actions without `"public_github_actions": true` in the repository's entry, because no file says whether one is public. With it the name `owner/repository` goes to api.github.com, which is asked for its tags and
  releases, and then to OSV.dev, but only when GitHub answered without an account under exactly that name. Never the tag, branch or commit that is used, the path of the action, or the file.
- No action of the owner of the repository's own Go modules, or of those of another registered repository (`github.com/me` for `me/tool`), by the same rules as a module.
- Nothing about a container image. steward asks no source about them, and no file says whether one is public.
- Never the repository's name, path, address, project folders or requirements.

Everything that stays is in the printed list with its reason. Entries with a name or version that is not valid, and
what a professional folder inside can need, are counted instead of named. These lines are about the repository: with
`--env` the same name can be sent because it is installed too. The list also says why it is worth
reading: what a lock file cannot tell is under "Known limitations".

A repository's packages are never updated by steward: `plan`, `apply` and `maintain` do not see them, and the window offers no
action for them. After a check of a repository the window shows no system notification, so neither its name nor its packages
appear outside the window.

## Registered configuration files (Phase 4)

steward keeps snapshots of configuration files you name and shows what changed (ADR-035). Such files can hold passwords and
tokens, so this part has rules of its own.

What is read:

- Only a file you registered with `steward file add` or in `files.json`, one by one. steward never looks for
  configuration files.
- Only when you ask: `steward file status`, `snapshot` and `diff`, or a button on the page in the window. Nothing
  runs in the background, and opening the page reads no registered file.
- Only a regular file on this disk of at most 1 MiB, at its registered real path. `steward file add` follows a
  link once and stores where it leads; a path that leads through a link later is refused. A link to a network share, which is
  also what a distro's files are for Windows, is refused without following it, since following it would start the distro. A folder, a device, a pipe,
  `/proc`, `/sys`, `/dev`, a network path and a file that is only in the cloud are refused.
- Never a file whose name says that it holds secrets: `.env*`, `.npmrc`, `.netrc`, `.pypirc`, names with
  `credential`, `secret`, `password`, `token`, `cookie` or `history`, key files, Docker's `config.json`, and files in
  `.aws`, `.kube` and `.ssh` (except its `config`), among others (`config::refused_name`). The name is checked as you typed it, at the end of a
  link, and again before every reading.
- Never a file inside a repository that is registered as professional and may not be read.
- In a WSL distro with one fixed script, which uses `readlink`, `stat` and `head`, and only while `wsl.exe --list` says the distro is
  running. Docker Desktop's distros are refused, and so is a file on a Windows drive (`/mnt/c`), which is
  registered with its Windows path instead.

What is left out, before anything is stored or shown:

1. Behind a name that says secret (password, token, API key, authorization and others) the rest of the line,
   whatever format the file has, and the lines after it up to the end of the value: quotes, brackets, here-documents,
   lines that continue, YAML blocks. When the end of a value is unclear, everything up to the end of the file.
2. By its form: key blocks, user and password in an address, the beginnings of known tokens, and long mixtures of
   letters and digits as only a machine writes them.
3. In shell files (sh, zsh, fish, csh, cmd, PowerShell) every assigned value, unless its name is known to be harmless,
   such as `PATH` or `EDITOR`, or the value is `true` or the like, a number of one or two digits, a path or another
   variable. What a here-document holds is left out too.

A file where that is most of the lines, a private key and anything that is not text is refused as a whole.

In place of each one stands the same mark, shown as `[left out]`, so nothing says how long it was, how it began or
whether two are equal. No hash of it is kept, so steward cannot tell whether a value that is left out changed, and says so.
Error texts and logs name a file and never quote it.

What is stored: the path, the time, the encoding, the kind of line ends and the text without what was left out. At most 50 snapshots
of each file by default (`history.snapshots_per_file`). They are part of an export, which has only what is still registered and
stops when `files.json` is invalid.

The filter of today runs again on every stored snapshot before it is shown, compared or exported, so text that an earlier
steward let through is not repeated. Every `steward file` command, and Compare and Take a snapshot in the
window, also write such text again without it.

Deleting: `steward file remove` deletes the snapshots of a file. SQLite overwrites deleted text (`secure_delete`), and
steward then moves its write-ahead log into the database and empties it. When another program has the database open that is not
possible, and the command says so; the next `steward file` command clears it. Every `file` command, and the window's two
buttons, delete the snapshots of files that are not in `files.json` any more, and say so. Without a `files.json` it deletes nothing: the list can be lost, or
`--config` can name another folder. If a secret did get into a snapshot, remove the file from steward this way, and change the secret.

Nothing about these files is ever sent. They have no part in an online check. steward never writes to one: there is no restore and
no synchronization.

## Network access (Phase 2)

Status: approved with the Phase 2 plan on 2026-12-16 (ADR-019,
ADR-022), built in M5. The sources are the npm registry, the crates.io sparse
index, PyPI, the Go module proxy, Chocolatey's community repository, the
Node.js release index, the Go release list, endoflife.date, OSV.dev and GitHub
releases. Homebrew's JSON API, also in ADR-022, waits for a Homebrew adapter.
steward's own releases on GitHub were added with the updater (ADR-028,
2026-12-18).

### When steward goes online

- Only during an online check the user starts: `steward check`, or Check
  online in the desktop window, which shows the same list in the window and
  sends it only after Send this list (Cancel sends nothing; Stop check sends
  nothing more). Never during `scan`, never at startup, never in the background.
  There are no scheduled checks (ADR-039).
- `steward check --dry-run` prints every host it would contact and what it
  would send, and contacts nothing. `steward check` prints the same list, asks
  on the terminal whether to send it, and sends no name and contacts no host that is not in it
  (tested: every request of simulated checks is compared with the list, also
  when part of the answers is already stored). Without a terminal to ask on it sends
  nothing unless `--yes` is passed (decided 2026-12-17).
- A registered repository takes part only when `--repo` or the button on its own page in the window names it, and a
  professional one never does:
  "Registered repositories" above has the rules. The same comparison of requests and list is tested for them.
- With no network, or a source down, the check reports that source as
  unavailable and its items as "insufficient information".
- `steward updates` and `steward explain` contact nothing. They use stored answers
  for 7 days (decided 2026-12-17) and show how old they are, and when the last attempt
  to renew one failed. Without an answer an
  update is "Insufficient information", never "Safe to update". Only an update in the
  distribution's security archive, which the scan knows, is recommended without one.
- steward's own feed (ADR-028) is one more listed question of every online
  check, unless `check.disabled_sources` has `steward`, the first request of
  `steward update` and what Check for updates in the window's Settings asks.
  Those go online without asking first: running the command or pressing the
  button is the request, and the help and the card name the hosts. Installing
  downloads one release file from the same hosts, only after the user's yes.
  Nothing about the feed or the download is stored in the database.
- Discovery keeps its Phase 1 rule: no command that contacts the network.
  Package-manager commands that refresh their own indexes (`winget upgrade`,
  `scoop status` without `--local`, `choco outdated`, `npm outdated`,
  `snap refresh --list`) are not run by a scan or a check (ADR-019). `winget
  list` is not run either: M3 measured that it refreshes its index over the
  network, and it was decided that it is never run (decision 5).

### What is sent

- Package names, versions and ecosystems, to the source that serves that
  ecosystem: for example npm package names to the npm registry and crate
  names to the crates.io index. The dry run always lists them first. These
  per-item queries were chosen over downloading whole advisory
  databases (4 MB to 956 MB per ecosystem) on 2026-12-16.
- OSV.dev also gets the newer version a registry or the distribution's own archive
  named, to see which advisories an update fixes, and the ids of advisory records
  steward reads. For an installed Go it gets Go's version and the newer one, also that
  of a later release line when the installed one has none. A version from another
  apt archive is not sent.
- nodejs.org, go.dev and endoflife.date get no name and no version: each is one
  public document, the same for everybody, at a constant address. The dry run
  says so and names the installed products it is read for. That a computer asks
  nodejs.org at all still suggests it has Node.js.
- api.github.com gets names of repositories, to read the release notes of newer
  versions. A repository comes only from the registry's own metadata, from a
  `github.com/...` module path, is Node.js's own, is an action of a repository the check names, or was named with `--notes-from`; steward never guesses one.
  The list names each repository, so one that a registry names for the first time
  during a check is not asked until the next check, whose list has it.
- Of a repository that `--repo` or its page in the window names, the packages that count as public under the rules in "Registered
  repositories".
- Names that stay here: packages the manager says did not come from its public
  registry (linked npm packages, every pnpm package pnpm does not say is from
  the registry, editable pip installs, cargo, uv and
  pipx installs from a path or URL, pipx installs with another index, Go
  binaries built from a local checkout and modules matching `GOPRIVATE` or
  `GONOPROXY`), Debian packages whose installed version is not from the
  distribution's own archive, every Chocolatey package when any source besides
  the community repository is configured, even a disabled one (`origins.choco`:
  Chocolatey does not record where a package came from), and every name matching
  `check.exclude` in the settings. A scan stored before steward knew the difference (schema v5) is
  refused until the next scan. What a manager does not say, steward cannot
  know: see "Known limitations".
- github.com gets no name for steward's own feed
  (`releases/latest/download/latest.json`), the same file for everybody, nor for
  a release file; like every request, their User-Agent names steward's version.
  That a computer asks for them says that it runs steward and which version.
  GitHub redirects the request to release-assets.githubusercontent.com, which
  the dry run names too.
- The Go module proxy is asked with `Disable-Module-Fetch: true`. Without it
  the proxy contacts the module's own host when it has not cached the module.
- A generic `User-Agent: steward/<version>`. No user name, host name,
  machine id, repository URL, e-mail address, token or cookie. Sources whose
  terms require contact details in the User-Agent (the crates.io web API,
  Repology bulk use) are avoided in favour of ones that do not (the
  crates.io sparse index).
- No accounts, no API keys, no paid tiers. Anything that needs one requires
  explicit approval first.

### Transport

- HTTPS only, through rustls with certificate validation against the OS trust
  store; plain HTTP and invalid certificates fail. steward does not check
  revocation: the OS verifier that does may contact certificate authorities,
  hosts the dry run could not list (ADR-022). Proxy variables in the
  environment are ignored; an explicit proxy setting may come later.
- Redirects: at most 3, HTTPS only, and only within the same host. A redirect
  to another host fails, naming that host, because the dry run did not list it.
  The exception is steward's own releases: their requests may also follow
  GitHub's redirects to release-assets.githubusercontent.com (traced on
  2026-12-18: `releases/latest/download/X` to `releases/download/vX.Y.Z/X` on
  github.com, then to that host), and to no other host.
- Timeouts: 10 s to connect, 30 s per request, 120 s for npm. Response bodies
  are capped per source after decompression: 8 MiB, 32 MiB for PyPI and 64 MiB
  for npm, whose full package documents are the only ones with release dates
  (measured on 2026-12-17: 26 MB for `npm`, 6.3 MB for `ruff` on PyPI). These
  limits, and no revocation check, were approved on 2026-12-17.
  steward's feed is capped at 64 KiB and 30 s, a release file at 128 MiB and
  10 minutes (ADR-028).
  Reading stops at the cap and the answer is not used.

### Caching and rate limits

- The facts steward read from a response are stored in the SQLite database
  with its `ETag` and `Last-Modified` (never the response itself), and
  revalidated with `If-None-Match` and `If-Modified-Since`. A stored answer
  is reused until the later of the server's `max-age` (at most 24 h) and
  steward's TTL: 1 h, or 24 h for endoflife.date, Chocolatey and GitHub, whose
  answers change slowly or whose requests are scarce. `--refresh` asks at once.
  OSV's batch queries are POST requests without validators, so they are asked
  again after the TTL. Go's module proxy and release list send no validators
  either.
- A document that describes several products is confirmed with `If-None-Match`
  only when the answers for all of them are stored; otherwise "not modified"
  would hide a runtime installed since.
- One request at a time per host, at most 1 per second by default. Tighter
  per-source budgets where the source asks for them: GitHub's anonymous
  limit is 60 requests per hour per IP, so a check spends at most 30, retries
  included, for release notes and the tags of actions together, about 20 of them for tags and at most five for the package a check names; Chocolatey's community feed gets at most 10 per minute.
- `Retry-After` is honoured: up to 30 s by waiting, longer by leaving the
  source alone for the rest of the check. So does a 403 or 429, and a source
  that still fails after 2 retries with growing pauses. The exception is
  GitHub: a 403 while its own header says requests are left, and one question
  that ends in a server error, concern that repository only; two server errors
  in a row stop it. A refusal does not keep the next check from asking.
- The pace also holds between two checks, counted from the last stored answer.
  Requests that failed do not count for it, so checks repeated by hand while a
  source is down can exceed it.
- A check reads at most 40 advisory records; the next one reads the rest. A repository's direct packages come
  before the others.
- Answers not asked for again within 90 days after they expired are deleted.
- A question that got no answer is stored as a failed attempt: the source, the
  question, the error text (the source's or steward's own, cleaned and cut to 500
  bytes), the time and whether the request was sent. Nothing else of the response
  is kept. An answer to the question deletes it, and so does the same 90-day rule.
- `steward data delete --yes` removes answers and failed attempts with everything
  else, and `steward data export` includes them.

### Untrusted text

Release notes, advisory summaries, package descriptions and any other
fetched text are data:

- parsed into typed structs with size limits; unknown fields are ignored;
- stripped of control and bidi characters and capped in length (64 KiB per
  document, 500 bytes for names, versions and summaries) before storage, with
  the same `steward_core::text::clean` used for scan output;
- shown as plain text. The GUI does not render HTML and does not load
  images or links from fetched text; a link opens only when the user clicks
  it;
- never executed, never turned into a command or a path, and never followed
  automatically: steward fetches only URLs it builds itself from a fixed
  list of source endpoints, and puts a package name or advisory id into one
  only when it has the characters that source allows;
- stored with its source URL, retrieval time, HTTP status and content hash,
  so every classification can cite where its evidence came from.

The notes in steward's own feed are cleaned the same way and cut at 8 KiB;
they are shown, never stored. Each signature in it is capped at 1 KiB, and
its version must be plain `x.y.z`, or the feed is refused.

### Updates

ADR-028. `steward update`, Check for updates in the window and the online
check read steward's feed. The rules a release file must pass before steward
uses it:

- Only a plain `x.y.z` strictly greater than the running version is an update.
  The same version is "up to date"; an older one means the feed offers nothing
  newer and nothing is downloaded. A 404 for the feed means the latest release
  publishes no update information yet (0.1.1 has none).
- The file is chosen by a pure function of the install kind (the
  `install-kind` marker every release package carries, beside the executable,
  in `usr/lib/steward-gui` or in the app bundle's `Resources`), the
  target steward was built for and the version, with the release's own file
  names. A copy without a marker, or with an unknown one, is "not installed
  from a release" and never updates itself. A `.deb` gets a notice with the
  download address and `sudo apt install ./steward_X_amd64.deb`: apt owns it.
- Its signature is the feed's entry for that file name. It must verify with
  minisign's Ed25519 (prehashed; legacy signatures are refused) over the
  complete downloaded bytes, with the public key built into steward (another
  key id is refused), and its trusted comment, which the signature covers too,
  must be exactly `file:<name>`. So a signature for another file, version or
  format, by another key, a missing one, changed bytes and a changed comment
  are all refused. No bytes are returned before that check passed.
- The release key (key id DE0E3064ACF26819) is built in since 2026-12-18. A build with an
  empty key refuses every file ("no signing key is built into this steward").

Installing (`steward_app::update::install`) needs the user's yes: the answer
to "Install steward X now? [y/N]" on a terminal, `steward update --yes` (which
`--json` and a run without a terminal need; without it they install nothing and exit
non-zero, as `steward check` does, decided on 2026-12-18), or the window's Install steward X.
Nothing is written, unpacked or run before the download passed the checks
above on its complete bytes. Downloads go to `updates/<version>/` in steward's
data directory (mode 0700 on unix), never beside a `--db` file; the version
folders of earlier updates are removed first. Programs run by absolute path
with argument lists, never through a shell, with no standard input. steward
never asks for administrator rights. What each kind replaces:

- NSIS setup: the setup runs detached with `/P` (passive: a progress bar, no
  questions) and `/NS`, plus `/R` (start the window again) only when the window
  asked; the CLI never passes `/R`. Read in cargo-packager 0.11.8's
  `installer.nsi`: in passive mode it closes a running `steward-gui.exe`
  without asking and skips the old uninstaller, so `%LOCALAPPDATA%\steward\data`
  inside the install folder survives; without `/NS` a passive install would
  create the desktop shortcut again even after the user removed it. steward
  exits at once, so its files are free.
- MSI: `%SystemRoot%\System32\msiexec.exe /i <msi> /passive /norestart`,
  detached. Windows Installer shows its own administrator prompt; steward does
  not start again.
- For both setups `steward update` says first, in one line on standard error
  before the question (or before installing with `--yes`), that other steward
  commands must end first: for the NSIS setup, that it closes a running steward
  window; for the MSI, to close every window, since what Windows Installer does
  with a running one has not been tried.
- AppImage: the file `APPIMAGE` names, which must be an existing regular file
  given by its absolute path. Every program started from an AppImage inherits
  its `APPIMAGE`, so it counts only when the running program lies under an
  absolute `APPDIR`, the folder the AppImage's runtime mounted it on; a
  steward that does not (extracted, or started from another AppImage's
  terminal) refuses and says to run steward from its own AppImage. The new file
  is written beside it as a new hidden file (a file or link already at that
  name is removed first, never followed), gets the old one's permissions and
  is renamed over it.
- macOS app: the `.app` bundle the program runs from
  (`<bundle>/Contents/MacOS/<program>`). The `.app.tar.gz` is unpacked with
  `/usr/bin/tar` into a new hidden folder beside the bundle (same volume),
  which must hold `steward.app/Contents/MacOS/steward` and `steward-gui`; the
  old bundle is renamed aside, the new one renamed in, the old one deleted. A
  folder the user cannot write gets a message, never an administrator prompt.
- Archives: the folder holding the archive's `install-kind` marker (the
  program's folder, or for the window of the macOS archive the folder holding
  `steward.app`). The archive is unpacked with the system's `tar`
  (`%SystemRoot%\System32\tar.exe` on Windows, `/usr/bin/tar` or `/bin/tar` on
  unix) with `--no-same-owner`, so the files belong to whoever runs steward,
  into a new hidden folder inside it, whose top folder
  `steward-<version>-<target>/` must hold the target's programs and marker.
  Then for each of its entries: a `<name>.old` left by the last update is
  removed, the current `<name>` is renamed to `<name>.old` (Windows allows that
  for a running program) and the new one moved in. Any failure undoes the steps
  done, in reverse. Files of the user's own in that folder are not touched.
  Windows cannot remove a `<name>.old` while a steward from before the last
  update still runs from it; steward then says it is in use and to close every
  steward window and command and try again. The release tool writes every
  `.tar.gz` with its entries owned by user and group 0.
- `.deb`: never installed by steward; apt and dpkg own it. steward shows the
  download address and `sudo apt install ./steward_X_amd64.deb`.

After an in-place replacement the window starts the new copy (the AppImage,
`/usr/bin/open -n <bundle>` on macOS, the new `steward-gui` otherwise) and
quits; the CLI says to run steward again. While it installs, the window refuses
to close and says to wait for the update to finish; ending its process (Task
Manager, `kill`, logging off) can still stop a replacement midway. There is no
lock against two updates at once (two windows, or the window and the CLI): the
later one wins or fails.

The release side (`RELEASING.md`, "The updater's signing key"): only the
release workflow's `sign` job gets the password-protected secret key and its
password, as secrets of the GitHub environment `release`, which only `main` may use, each only
in the step that uses it; it signs
every file with Ubuntu's `minisign` and deletes the key in a step that always
runs. The build jobs, which compile and run third-party code, never see the
key. A `verify` job without secrets and with read-only permission then runs
the updater's own feed parser and signature check, with the key built into
steward, on every file and on `latest.json`; the release job publishes only
after it passed, so a release whose files the installed copies would refuse
is never published, and none can be published by a build without the key.

What a signature does not protect against: it proves that a file came from
steward's release pipeline, not that the code in it is good. Anyone who can
push to `main` or start the release workflow can get anything signed. The
signature guards against a changed file on GitHub's hosts or on the way, not
against a compromised repository or account.

Instructions inside fetched text have no effect: the classification rules
(`steward_app::updates`) are deterministic code over structured fields (advisory
lists, end-of-life dates, version numbers, release dates, yanked or deprecated
flags). A registry's own deprecation message is quoted in an explanation; only
that there is one counts. steward
has no language model that reads fetched text (ADR-041).

### Network threats

| Threat | Mitigation |
|---|---|
| Man in the middle | HTTPS only, certificate validation, no downgrade on redirect. |
| Malicious or compromised source says "safe" | A classification never runs anything; installing updates needs Phase 3 approvals. Evidence shows its source so a wrong claim can be traced. |
| Oversized or endless response | Per-source size caps after decompression, timeouts, streaming parse that stops at the cap. |
| Tracking through requests | Generic User-Agent, no identifiers, no cookies, dry run before sending, only on user request. The list of installed packages is itself recognizable: OSV.dev receives all of it in one check. |
| Private package names sent to public registries | Kept in when the manager says where a package came from, and by `check.exclude`; the dry run shows the rest. |
| Getting the user's IP blocked | Per-source rate limits, `Retry-After`, stop on 403/429, cache revalidation. |
| Terms-of-service violations | Documented APIs only, no HTML scraping, sources and budgets listed in an ADR. |

## Known limitations

- On Windows GPUI registers the window's notification name only once per run. After
  "Delete all steward data" removed the registry key, the same window's later
  notifications may not show until steward is restarted, which registers it again.

- Some managers do not say where a package came from, so an online check would
  send its name unless `check.exclude` lists it: npm packages installed from a
  tarball or a private registry, pip packages installed from a file, a URL or
  another index, uv tools and pipx applications when the other index is set in
  a configuration file, a local `.deb` with the name of a distribution
  package, and a Chocolatey package installed once with `--source` from a folder
  or another feed that is not configured. Read `steward check --dry-run` before the first check.
- Release notes are matched by tag and date. In a repository with several packages
  steward can still show a sibling's notes when the 15 newest releases are all
  the sibling's, under one prefix, and it reached the same version number within
  3 days. The tag and the link are shown with them.
- An apt archive is recognized as the distribution's by its label (`Ubuntu`,
  `Debian-Security`), because that is what `apt-get -s` prints. A vendor's archive
  that labels itself `Ubuntu` would be taken for the distribution's.
- Windows adds some root certificates to its store only when a program that
  uses its own TLS needs them. steward reads the store as it is, so on a new
  Windows installation a source can fail with "UnknownIssuer" until then.
- Behind a network that requires a proxy, every online source is unreachable.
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
  process may finish on its own. For an action steward's backstop does the same: stopping the
  command inside the distro is left to `/usr/bin/timeout`.
- A distro that stops between the check that it is running and the command is started again
  by `wsl.exe` to run that command. A scan asks a distro one thing after the other and looks only before the first
  whether it runs: one that somebody stops in these seconds is started again.
- Chocolatey's terms of use, as changed on 2026-06-03, forbid to use its site "in any product" without written permission, and do not say whether that means the
  package feed an online check asks (read on 2026-12-24). It stays a source of a check you start (decided on 2026-12-25), and `check.disabled_sources` turns it off.
- Closing the terminal kills steward but not a command it started off its console: the command
  runs on with the lock free. The history then shows it `started`, recovery marks it
  `interrupted`, and no action starts until its timeout and 90 s have passed.
- The window refuses to close while an action runs, but ending its process (Task Manager, a
  shutdown) does what closing the terminal does: the command may run on, the history keeps it
  open until the next action's recovery, and the window, opened again, names it as open.
- A repository's file is checked and then opened by its path: a program that swaps it for a link in
  between, while steward reads, can make steward read another file of the user. Only
  package names, versions and folder names that parse out of it would be kept.
- A distro that stops between the check that it is running and the reading of a repository is started
  again by `wsl.exe`. A drive letter mapped to a distro's share can start
  the distro too: steward sees where it leads only by asking Windows for the real path, and refuses it
  then. A link that leads there is refused without following it.
- Any program running as the user can write `repositories.json` and so allow a professional repository
  to be read, offline, or call it personal. A check still asks with the whole list before it sends anything,
  unless `--yes` is passed.
- When an entry was removed, moved or withdrawn, the window shows nothing of its reading any more, but the reading stays in the
  database until the next Read in the window or the next `repo` command that opens the database.
- To leave a professional folder out of a personal repository steward compares the text of their paths,
  because it does not look at a professional folder. A professional entry whose path leads through a
  link or uses a short Windows name (`CLIENT~1`), and a distro that mounts Windows drives somewhere other
  than `/mnt`, are not recognized as the same folder. Its packages are then part of the personal one's
  reading, and `steward check --repo` lists and sends those that look public.
- The other members of a personal repository can name a professional folder's package in their own
  manifests. That name stays, as a local folder's.
- uv writes PyPI's addresses into `uv.lock` also when a proxy index answers in its place. steward sees one that a `pyproject.toml` of the repository sets, and not one in the settings of the user, in the environment, in a folder above the registered one, or in one steward does not search: another repository, more than 8 levels down, or with a name such as `vendor`. The last matters only for a `pylock.toml` written from there to another folder. A private
  package only such a proxy has would look public. With `public_pypi` the same holds for whatever stands in for PyPI in a Poetry project.
- With `public_npm_registry` a package of Yarn 2 or later is sent when it is asked of the registry that is set. When `.yarnrc.yml` sets another one for a
  scope and its addresses look like npm's, the lock file does not show it. Yarn 1's address can come from a registry that hands on npm's addresses, as with npm.
- npm's documentation calls `registry.npmjs.org` in a lock file a stand-in for the registry that is
  configured. When a project uses another registry that hands such addresses on, a private package can
  look public, and `steward check --repo` would send its name.
- A cloud folder that is only filled when it is opened is left alone when its provider marks it so. One
  without the mark is not recognized, and listing it can download it.
- A crate or npm package counts as public by where its lock file says it came from. A private package on
  npmjs.com has the same address as a public one. steward keeps those in the scopes of your own packages here,
  and cannot tell one without a scope or in another organization's. A crate from a registry that
  `.cargo/config.toml` puts in the place of crates.io looks public too, since Cargo still writes crates.io
  into the lock file and steward does not read that file. Read the list of `steward check --repo <name>
  --dry-run` first and add such names to `check.exclude`.
- Go's files do not say which modules are private, and steward does not read `GOPRIVATE` for a repository. With `public_go_modules` a private module of another owner than your own is sent, to the
  Go module proxy and to OSV.dev. The go command sends its path to the same proxy unless `GOPRIVATE` excludes it. Under a name of your own (`go.me.example/x`), or one without a host (`module myapp`), steward does not see that
  `github.com/me` is yours too. A `go.work` in a folder above the repository is not seen, nor what it replaces. Read the list first.
- No file says that an action is private, or whose the repository itself is. With `public_github_actions` a private action is sent to GitHub, which answers that there is none, and not to OSV.dev. Only the owner of the repository's own Go modules is known and stays.
  On a GitHub Enterprise Server a name means a repository there, and steward asks github.com about it. Read the list first, and add such names to `check.exclude`.
- A tag can be moved to other contents. steward compares what GitHub says it is on at the time of the check, not what it was when a workflow ran.
- steward knows the npm scopes and the owners of Go modules of a registered repository only from its reading. Until a repository is read,
  always for a professional one without `read_offline`, and where a registry stands in for npm's own, its private
  packages on npmjs.com are not recognized where another repository uses them. The list names such repositories.
- An own npm scope is not known when only a folder steward does not enter has it: a hidden one, `vendor`, `dist`, test
  data, another repository inside, a linked folder, or one more than 8 levels down. Nor when the only sign of it is a package from git or a download address, or a local folder that only `pnpm-workspace.yaml` names, without a lock file.
- What a dependency from git or from another registry needs is in the lock file like everything else and is sent
  when it is public, also when that dependency is a private project. Its own name stays.
- The answers about a repository's packages stay in the database when the repository is removed or becomes
  professional, up to 90 days after they expired. They name public packages, not the repository.
- `steward health --repo` does not see what decides inside the project's folder: a `rustup override`, `RUSTUP_TOOLCHAIN`,
  files in folders above the repository, a shell's setup, or a version manager that switches there. It compares with what
  the last scan found and says so. In Windows a scan looks only on PATH, so a version that nvm, fnm or Volta keeps elsewhere
  is not found. That rustup installs a missing toolchain by itself is its default; steward does not read whether it is off.
- Programs of Windows on a distro's PATH do not count as found in that distro.
- Any program running as the user can write `authorizations.json`, as it can `policies.json`
  and the settings: a valid entry it adds is honoured by the next `steward maintain`, which
  still lists each action with its authorization and asks before it runs anything.
- In `steward maintain` the action lock is taken and released per action, so between two actions
  of one run another steward can take it and run an action of its own.
- `steward authorization add` and `revoke` each read the file, change it and rename a new file
  over it, without a lock: two of them writing within the same few milliseconds can lose one
  change, so a revocation could be undone by an add that finished at the same instant. Run them
  one at a time and check with `steward authorization show`.
- Creating and revoking an authorization are not recorded in the database: a hand-made entry
  could never be, so only the file's `created` and the approval rows that name an
  authorization say what it allowed.
- A steward on Windows and a steward inside a WSL distro do not share a lock: each has its own
  data directory, so both could run an action in that distro at once.
- The wait for an interrupted command reads only the history of the database in use: a steward
  started with another `--db` does not wait for it.
- The Windows host's command runs with the rights of the console steward runs in: in an
  elevated console it has administrator rights. steward checks the user only on unix.
- On macOS no `timeout` wraps the command; only steward's own timer stops it, and only while
  steward runs.
- The filter for registered configuration files looks for names and forms. It cannot recognize:
  - a password under a name that says nothing, outside of shell files, when it is an ordinary word or shorter than 12 characters
    (`x = tulip`), and some longer ones: about one in four of 24 random letters, and a few in a hundred of 16 letters and digits;
  - a sentence used as a password, and a UUID used as a key;
  - a secret in front of the word that says so (`tulip # the password`);
  - in shell files, one that is neither assigned nor behind such a name (`echo tulip`), a number of one or two digits, and one that
    looks like a path or a variable;
  - names in languages other than English, apart from a few words.

  Look at the first snapshot of a file (`steward file show`) before you keep it.
- It also leaves out harmless text: the end of a comment that mentions a password, long hashes, and values it cannot
  tell from secrets. When it finds no end of a value, the rest of the file is missing from the snapshot.
- Control characters of a registered file are not kept, so a change of only those is not seen.
- A registered configuration file is checked and then opened by its path, like a file of a repository: a program that
  swaps it in between can make steward read another file of the user, which then goes through the same filter. A hard link
  to a refused file under a harmless name is not recognized.
- When a registered link is pointed at another file, steward goes on reading the one it led to when it was registered.
- A file inside a professional repository is recognized by the text of the two paths, as for repositories: not when the repository was
  registered through a link or a short Windows name. Inside WSL, a file on a Windows drive is recognized only below `/mnt`.
- A drive letter mapped to a distro's share can start the distro when a file on it is registered or read, as for repositories.
- `steward file add` and `remove` each read `files.json`, change it and rename a new file over it, without a lock: two of them within the
  same few milliseconds can lose one change.
- Of a file that mixes line ends steward does not compare which line has which, and says so.
- Text deleted from the database can still be in the file system's free space, on an SSD in blocks that only the drive can reach, in backups, and in
  exports you made.
- When an entry of `files.json` was removed by hand, the window shows nothing of its snapshots any more, but they stay in the
  database until the next `steward file` command, or until Compare or Take a snapshot is pressed there for any file.
- `snap --version` and `snap list` talk to snapd, which may be
  socket-activated.
- Chocolatey appends to `C:\ProgramData\chocolatey\logs\chocolatey.log` on
  every run (about 5 KB), and winget writes one diagnostic log file per run.
  Both happen for the Phase 1 version probes (`choco --version`,
  `winget --version`) and for the Chocolatey listing alike. steward never
  runs `winget list`.
- The desktop window is exposed to the platform's accessibility API, as any
  desktop app is: a program running as the same user can read it and press
  its buttons. Deleting data still needs the native confirmation prompt.
- `apt-get` runs only as a simulation (`-s`) and `apt-cache` only as `policy`,
  which reads. Both run with apt's binary caches disabled
  (`-o Dir::Cache::pkgcache= -o Dir::Cache::srcpkgcache=`), so nothing is
  installed and no cache is written, even when the distro's default user is
  root. They read the package lists already on disk and never refresh them.
- An MSI update is saved in `updates/<version>/` in the user's data directory,
  which the user can write, before Windows Installer asks for administrator
  rights. Malware already running as the same user could swap the file in
  between. This is accepted (confirmed on 2026-12-18): such malware already
  controls the user's account, and the NSIS setup, the AppImage, the macOS app
  and the archives install with the user's own rights anyway.
- Uninstalling the NSIS setup leaves steward's data folder (`%LOCALAPPDATA%\steward\data`), and with it
  the setup the last update downloaded into `updates\<version>\` (about 12 MB), until it is deleted by hand
  or by the next update of a reinstalled steward (seen on 2026-12-19).
- A window started with `--db` or `--config` comes back after an update on the
  default database and settings: the new window starts without arguments.
- What a history of scans says rests on few and rough numbers (ADR-036). steward does not see what else ran during a scan, so a busy week can
  look like "Likely regression". Another disk of the same size behind the same drive letter looks like the same disk, and of two disks with the same size and the same free
  space only one counts when they are mounted into folders. A part that fails slowly makes the whole scan slower, and what is kept does not say how long it took to fail. Development builds between two releases carry
  the same version and are compared. A scan made before schema 14 does not say which steward made it, so its times are never compared, and one that an older
  steward stores after a newer one upgraded the database leaves no values. A part of the database file that the disk lost costs the values of the scans on it; when it held the history itself, `steward performance` and
  the export say so, and storing scans can fail later, when a row on it is due to go. Deleting the data is the way out then. Inside a distro steward cannot read its
  registration, so an export and import under the same name goes unseen there. A scan made with a wrong clock counts for the day the clock said, and takes the place of that day's scan if there was one.
- A settings file with `steward` in `check.disabled_sources` is refused as
  invalid by steward 0.1.0 and 0.1.1, which do not know that source.

## Reporting

The repository is public since 2026-12-17 (ADR-027). Report security issues privately to the
repository's maintainers on GitHub rather than in a public issue.
