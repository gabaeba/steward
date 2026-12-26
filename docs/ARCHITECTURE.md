# Architecture

A modular monolith: seven crates with one-way dependencies. `steward-cli`
builds the `steward` binary and `steward-gui` the `steward-gui` binary; both
go through `steward-app`.

```
steward-cli ─┐
             ├─► steward-app ──► steward-discovery ──► steward-core
steward-gui ─┘        │                                    ▲
                      ├────────► steward-store ────────────┤
                      └────────► steward-online ───────────┘
```

`steward-online` is the only crate with an HTTP client. `steward-cli` creates
the client (`steward_online::http::Https`) for `steward check` and
`steward update`, and `steward-gui` for its check after Send this list and for
Check for updates and Install; nothing else does. Both
front ends depend on `steward-online` for that type and for `Source`.

`steward-cli` also uses `steward-core` and `steward-store` types and
`steward_discovery::local_selector` directly, for printing and the default
`--env`. `steward-gui` uses the same types, and
`steward_discovery::wsl::Disposition` to say which distros a scan skipped.

| Crate | Owns | Must not |
|---|---|---|
| `steward-core` | Domain types (`Machine`, `Environment`, `ScanReport`, `Component`, `Capability`, `Finding`), `diff`, `findings` (diagnostics), `evidence` (what online sources said), `text` (sanitizing, version extraction, timestamps), `version` (comparison per version scheme), `wslconf` (WSL configuration checks), `repo` (what reading a repository finds), `project` (what a repository asks for against a scan), `config` (what is kept of a registered configuration file, and what is left out as a secret), `linediff` (two texts compared), `history` (what is kept of each scan, and what the values say over time) | do IO or depend on an OS |
| `steward-discovery` | `exec` (process runners), platform adapters (`windows`, `macos`, `unix`), `wsl`, `tools`, `langpkg` (language packages), `identity`, `resources`, `repo` (reading a registered repository: which files, and a parser for each kind of lock file), `file` (reading one registered configuration file) | write files or settings, or start anything that keeps running |
| `steward-store` | SQLite schema, migrations, retention, queries, expected-finding marks, evidence, the append-only action history, the last reading of each repository, the snapshots of configuration files, the values of past scans | know about platforms |
| `steward-online` | the online sources (hosts, limits, addresses), the HTTPS client, polite fetching (pace, retries, redirects), parsers for the answers, steward's own feed and release addresses (`steward`) | read the store or the machine, or decide what is asked |
| `steward-app` | what every front end shares: data locations (database, probe directory), `settings` (the settings file), `appearance` (how the window looks, custom themes and theme files), the scan (open the store, scan, save, diff), the online `check` (plan, the list of what it sends in words, run, report), `updates` (the rules that label updates, and what an explanation shows), `policy` (the policy file and which rule decides an action), `authorize` (standing authorizations: the authorization file and which actions an active one covers), `actions` (the planner: labelled updates as typed actions with their commands, and the reinstalls the action history allows), `apply` (running an approved action: lock, recovery, history rows, preconditions, the action runner, verification), `maintain` (the covered actions after one yes for the list, one at a time), `repos` (registered repositories: the registration file, which may be read, and reading them), `files` (registered configuration files: the list, which may be read, snapshots, comparing them), `migration` (what a step of one package to a newer version means for a repository), `update` (steward's own updater: feed, release file, signature check, install steps), reads of the store, data export and deletion | print, or contain discovery logic |
| `steward-cli` | argument parsing, the tokio runtime, text/JSON output | contain discovery logic or orchestrate a scan |
| `steward-gui` | the desktop window on GPUI 0.3.0 (ADR-012, ADR-023): `model` (what each view shows, no GPUI types), `theme` (the built-in themes, contrast, colors and sizes by role), `view` (the window's state and frame, with `ui` for the shared controls and `pages`, `dialogs`, `prefs` and `editor` for what it shows), `assets` (icons and the lookout drawing), `input` (a one-line text field) | contain discovery logic, run the CLI, or use the network outside `check::run` after the user pressed Send this list, and `update::report` and `update::install` after Check for updates and Install steward X |

`crates/xtask` is the release tool (`docs/RELEASING.md`), run with `cargo run -p xtask`: tooling
outside the diagram, never shipped and used by no other crate.

## Scan flow

1. `steward scan` reads the settings file and builds `ScanOptions` from it;
   `--wsl` or `--all-running-wsl` replace the WSL choice, and only
   `--allow-start` allows starting a stopped distro. `steward_app::scan`
   opens the store (creating it and applying migrations) with the
   settings' retention.
2. `scan_host` runs on a multi-thread tokio runtime the CLI builds:
   - identity: platform machine id hashed with `sha256("steward-machine-v1:" + id)`,
     first 32 hex chars; falls back to a hostname hash flagged as unstable;
   - hardware and resources from sysinfo (memory, CPU list, disks only;
     processes are never enumerated);
   - the platform adapter (below).
3. Findings are computed from the scan data, every external string is
   sanitized (`ScanReport::sanitize`), and the report is saved with its
   components in one transaction. Retention keeps 50 scans per environment
   by default (`history.scans_per_environment`, 2 to 1000). The same transaction stores what the history keeps of the scan
   ("Performance history" below).
4. On Windows the WSL distro list is stored as environments. Distros selected
   with `--wsl`, `--all-running-wsl` or the settings are scanned through
   `WslExec` and saved as their own environments. The list is read again right
   before each of them, and the same rule (`wsl::plan`) decides once more, so that one that stopped meanwhile is left out.
5. `steward_app::scan` diffs each saved scan with the previous scan of the
   same environment and notes which findings are marked as expected; the CLI
   prints a short summary.

## Online check (`steward_app::check`)

`steward check` works from the latest stored scan of each environment named
with `--env` (default: the one steward runs in). It runs no discovery.

1. `plan` turns components into questions and contacts nothing. Each component
   gets a registry from its `ecosystem` (npm, crates.io, PyPI, Go, Chocolatey) or, for
   dpkg packages, the candidate the scan recorded, and an OSV ecosystem
   (`npm`, `crates.io`, `PyPI`, `Go`, `Ubuntu:26.04:LTS`, `Debian:13`; a
   derivative distribution has none, decided by `ID` in os-release).
   Runtimes and the operating system get a product instead
   (`steward_app::products`, below).
   Components left out are listed with the reason, also those whose installed
   version steward cannot read. The plan holds one
   `Disclosure` per host: every package name and version that would be sent,
   which of them have a fresh answer, and whether the host is contacted at
   all. An OSV name counts as fresh only when its registry is not asked either,
   because the registry can name a version OSV is then asked about. For a source
   that is one whole document the disclosure holds its address and the products it
   is read for. For GitHub it holds the repositories known from stored answers.
2. `run` obeys the plan. Registries and documents are asked first, one thread per host; only
   the main thread writes to the store, and it stores each answer as it
   arrives, so an interrupted check keeps what it has. Then GitHub is asked for the tags of a repository's actions, since they
   decide what OSV may be asked about them. Then OSV is asked in
   batches of 100 for the installed and the newer version of each package,
   following every page, and up to 40 advisory records are read
   (`DECISIONS.md`, ADR-021). Last, GitHub is asked for the release notes of newer
   versions, only from repositories in the list.
3. `Reader` turns the stored answers into one `ItemReport` per component: newer
   version and release date, advisories on the installed version, those the newer
   version fixes and those it brings, what is missing, and the ids of the evidence
   rows used, the last two with the topic they are about. An advisory that covers the
   other version under an alias counts as neither fixed nor brought. Runtimes also get
   the newest later release line with the day it started, a newer security release of
   their line, and how long the line is supported; release notes are a link and an
   evidence row.

`run` can be stopped between requests (the window's Stop check button): it
wraps the transport so that once the flag is set nothing more is sent
(`TransportError::Stopped`, which `Session` does not count as a request) and waits end
within 200 ms, while a request already sent finishes and its answer is stored. Questions
not asked by then are missing from its report ("not asked: the check was stopped") but
are no failure of their source: no failed attempt is stored for them (only an error that is
the stop itself, `fetch::STOPPED`, is left out; a request that failed before the stop keeps
its failed attempt).
`CheckReport::stopped` says so.

A repository's packages come in through `plan_with`, which takes a `dependencies::Named`; `plan` calls it with
none. `dependencies::choose` makes it from the registration file and the stored readings, and alone decides
what may be sent ("Registered repositories" below). In `check` they are items like the others with `used` set:
only direct ones have a registry, GitHub is skipped (but for the one package of `Named::step`, below), their advisory records are read as those of installed
language packages are, and none counts as a distribution's package. The maps that hold the questions merge the
same package from several places. `run` first calls `Named::unchanged`, which loads the registration file again
and stops when it differs; the command compares the settings the same way. The report has them apart, in `CheckReport::dependencies`.

`Reader` needs only the store. `run` gives it the questions that failed, so an
expired answer its source did not confirm does not count; `stored_reports` gives it a
time window instead.

`run` also stores in `failed_attempts` every question that failed and needed an answer
(its stored answer was not fresh, or `--refresh`), with the error text
and whether the request was sent (`Session::requests` before and after: a source given
up on earlier in the check, or GitHub past its share, is not asked). An answer to the
question deletes the row.

## Updater (`steward_app::update`)

ADR-028. It reads steward's feed, picks the release file, checks its signature and, after the
user's yes, installs it.

- `steward_online::steward` holds the feed address, `package_url` (the address of one
  release file, built only from a plain `x.y.z` and a plain file name) and `feed`, the parser
  of `latest.json`. `Source::Steward` (the feed: 64 KiB, 30 s, in `Source::ALL`, so the
  settings can turn it off for checks) and `Source::StewardPackage` (release files: 128 MiB,
  10 minutes, never part of a check) may follow redirects to
  `release-assets.githubusercontent.com` (`Source::redirect_hosts`); every other source stays
  on its own host.
- `install_kind` reads the `install-kind` marker from the running executable's folder D:
  `D/install-kind`, `D/../lib/steward-gui/install-kind`, `D/../Resources/install-kind`, the
  first found decides. `asset` maps (kind, `TARGET`, version) to the release's file name, or
  to the `.deb` notice. `latest` asks the feed through a `Session` and compares versions;
  `verify` checks a file against the feed's signature with a given public key; `download`
  fetches a file and returns it only verified. `report` puts them together for
  `steward update`. `PUBLIC_KEY` is the release key (key id DE0E3064ACF26819, built in on
  2026-12-18); with an empty key every file would be refused. The release tool writes each package's marker, signs every release file and writes
  `latest.json`; the release workflow's verify job checks them with this module
  (`RELEASING.md`).
- The online check adds a disclosure for `steward` (unless turned off) and, after GitHub,
  asks the feed once. `CheckReport::steward` carries the result; nothing about it is stored,
  neither an answer nor a failed attempt.
- `Report::installable` says when this copy can install the newer release (a file for it,
  nothing making updates unavailable). `install` takes the copy (`Installed`: kind, running
  executable, `APPIMAGE` and `APPDIR`, the download folder `downloads()`, which is `updates`
  in the data directory) and whether the window asked. It finds where the kind installs
  before downloading (`appimage_file`, `app_bundle`, `archive_root`), gets the bytes from
  `download`, which returns them only verified, saves them in `updates/<version>/` and runs
  the kind's step: the NSIS setup (`setup_command`: `/P /NS`, and `/R` only for the window)
  or msiexec (`msi_command`) started detached, the AppImage replaced by `replace_file`, the
  macOS bundle or the archive's entries unpacked by the system's `tar` (`tar_command`, with
  `--no-same-owner`) beside them and moved in by `swap`, which sets each current entry aside
  as `<name>.old` and undoes every step on a failure. For the window it then starts the new copy (`relaunch_command`) and says
  the window may quit (`Done::exit`). Every program runs by absolute path with argv; `run` and
  `start` refuse anything else.

Install flow (`steward update`, or the window's Install steward X):

```
report ──► installable? ──► yes from the user ──► install
                                                   ├─ place: setup / AppImage / bundle / archive root
                                                   ├─ download ──► verify (key, signature, file:<asset>)
                                                   ├─ save in updates/<version>/
                                                   └─ setup or msiexec (detached; caller exits)
                                                      or tar ──► swap ──► relaunch (window only)
```

## Updates (`steward_app::updates`)

`steward updates` and `steward explain` contact nothing and write nothing:

1. `stored_reports` builds the same items and `ItemReport`s as a check from the latest
   scans and the stored answers of the last 7 days. An older one reads as missing. A
   question without a usable answer whose last attempt failed says so, with the day.
   An answer that counts although a later attempt to renew it failed stays in use, and
   `ItemReport::failed` names the source, once per component, with the failure and the
   answer's day, preferring a failure whose request was sent. Release notes and advisory
   records decide nothing and are left out, and so are OSV's answers when the report does
   not use them (`advisories` is `None`).
2. `Signals::of` reduces a report to flags and ages. The type has no text field, so
   nothing a source wrote in words reaches the rules.
3. `label` applies ADR-021's rules in order, first match wins. A component without a
   newer version has no label, unless its line has ended or the versions are not known.
4. `judge` adds the dimensions and the reasons. The first reason decided the label; the
   others are worth knowing, such as a release line that has ended. Each names the
   evidence rows it rests on, or the scan.
5. `same_update` groups installs of one package with the same verdict, and `explanation`
   gathers everything `steward explain` shows about one group, in its order: reasons
   with their sources numbered in the order first cited (advisory records are quoted,
   not numbered), dimensions in words, failed attempts, support, advisories fixed and
   brought, release notes or why none, and the numbered sources with their times in
   milliseconds. The CLI and the window word the times and lay it out themselves.

`repository_updates` does steps 1 to 4 for the packages of named repositories (`stored_dependencies`). Its result is
a type of its own, so the planner, which takes `Updates`, cannot see them. `ItemReport::newer` is the newest
version the requirements allow when that is newer than the locked one, else the newest of all, and
`ItemReport::dependency` says who requires what, what is allowed and why that may not be known
(`dependencies::newest_allowed` over `core::range`).

`steward_app::check::disclosure_text` words what a check sends, the same list for every
front end; it names no CLI flag, so the CLI adds "(--refresh asks again)" itself.

The waiting periods come from the settings (`updates.*`). The label of an update from
the distribution's archive (`ItemReport::archive`) does not need a release date.

| Installed | endoflife.date product | Newer versions from |
|---|---|---|
| `node` | `nodejs` | Node.js release index |
| `go`, and Go's own programs in `GOBIN` (package path `cmd/...`) | `go` | Go release list, then endoflife.date |
| `python`, `python3`, except PyPy and GraalPy | `python` | endoflife.date |
| `rustc`, rustup toolchains | `rust` | endoflife.date |
| `java`, by the vendor in `java -version` | `oracle-jdk`, `eclipse-temurin`, `microsoft-build-of-openjdk`; `amazon-corretto` and `azul-zulu` for support dates only | endoflife.date |
| `dotnet` | `dotnet`, support dates only | none |
| Windows 10 and 11 | `windows`, by release and edition (`11-26h2-w` for Home and Pro, `-e` for Enterprise and Education; none for LTSC, IoT and Server) | none |
| macOS | `macos` | endoflife.date |
| Linux, by `ID` in os-release | `ubuntu`, `debian`, `fedora`, `linuxmint`, `rhel`, `almalinux`, `rocky-linux`, `alpine-linux`, `opensuse` | none |

A release line is the longest listed name that is the version or its start up to
a dot. Runtimes found in the system's own directories (hint `system-package`) are
left out. A runtime with nothing newer in its line is compared with the newest later
line. Rust is one line: each release ends the one before.

`steward_online::fetch::Session` is one source during one check: at most one
request per second (Chocolatey: one every 6 seconds), also after the last answer
of an earlier check, at most 30 to GitHub, two retries, `Retry-After`, redirects within the host, and
a full stop on 403, 429 or when the source stays unreachable. Everything
outside goes through `trait Transport` (one request in, one answer out, and
the clock), which tests replace with recorded answers.

| Source | Request | Read from the answer |
|---|---|---|
| npm registry | `GET registry.npmjs.org/<name>` (full document) | `dist-tags.latest`, `time`, `deprecated` |
| crates.io index | `GET index.crates.io/<prefix>/<name>` | `vers`, `pubtime`, `yanked`; latest is the highest version not yanked, stable if possible |
| PyPI | `GET pypi.org/pypi/<name>/json` | `info.version`, first `upload_time_iso_8601` per release, `yanked` with its reason |
| Go module proxy | `GET proxy.golang.org/<module>/@latest` | `Version`, `Time` |
| Chocolatey | `GET community.chocolatey.org/api/v2/Packages()?$filter=(tolower(Id) eq '<name>') and IsLatestVersion&$select=Id,Version,Published` | `Version`, `Published` (Atom feed; an empty one means no such package) |
| Node.js index | `GET nodejs.org/dist/index.json` | per major version the newest release, its date, and the newest one flagged `security` |
| Go list | `GET go.dev/dl/?mode=json` | the newest stable release of each supported line; no dates |
| endoflife.date | `GET endoflife.date/api/v1/products/full` | per product `labels.eol`; per line `name`, `releaseDate`, `isEol`, `eolFrom`, `latest` |
| GitHub | `GET api.github.com/repos/<owner>/<name>/releases?per_page=15`; for Node.js `/releases/tags/v<version>` | `tag_name`, `name`, `published_at`, `html_url`, `body` as text |
| OSV.dev | `POST api.osv.dev/v1/querybatch`, `GET /v1/vulns/<id>` | advisory ids and `modified`; aliases, severity, summary, dates, `withdrawn`, details as text |

Of a registry's releases the latest and the 1,000 newest stable ones are kept, with a mark when there are
older ones, and the GitHub repository it names (npm `repository`; PyPI `project_urls` labelled as
source code or home page).

## Policies (`steward_app::policy`)

`policies.json` sits beside the resolved settings file (`policy::path(config)`), so
`--config` and tests isolate it too. A missing file means no rules. `Policy::load` reads it
strictly (ADR-029 item 3): `deny_unknown_fields` on the file and on each rule, a BOM
tolerated; each rule names any of `environment` (`host` or `wsl:<valid distro name>`),
`manager` (a `Manager` id) and `package` (only with `manager`), and gives exactly one of
`level` (0 to 2; 3 is refused with a pointer to `steward authorization add`) or `block` (a
non-empty reason). Any error names the file and the rule's number. Nothing writes the file.

`Policy::evaluate(environment, manager, package)` applies ADR-029 item 4 as amended: of the
rules that match, a rule is left out when another matching one refines it (names everything it
names, with the same values, and more); of the rest a block beats a level and the lower level
beats the higher, and rules with the same outcome are ordered by their content, so the order
of the file never changes the decision. Without a matching rule the default is Level 1. The
`Decision` names the deciding rule by its number in the file, and in `why` the rule it
refined, beat or tied with. Environments compare without case, PyPI names by PEP 503 and
Chocolatey ids without case, so a rule cannot miss by spelling. `in_precedence_order` lists
the rules for `steward policy show`: most fields named first, then blocks, then the lower
level.

## Standing authorizations (`steward_app::authorize`)

Level 3 (ADR-029 item 2 as amended before pass 4). `authorizations.json` sits beside the
resolved settings file (`authorize::path(config)`), like `policies.json`, so `--config` and
tests isolate it. A missing file means no authorizations. `Authorizations::load` reads it
strictly: `deny_unknown_fields` on the file and on each entry, a BOM tolerated, and each entry
checked: `id` 12 lowercase hex digits, unique in the file; `created` and `expires` RFC 3339
in UTC in exactly the form steward writes (`parse_utc`, then `format_utc` gives the same text, so February 31 or second 60 cannot roll over to a later time than the one shown), `expires` after `created` and at most 90 days later; `environment`
`host` or `wsl:<valid distro name>`, never a `docker-desktop*` distro; `manager` npm, pipx
or uv (a `Manager`, so another name is a parse error and rustup or pip is refused); `package`
optional, through `Manager::accepts`; `labels` not empty, each `safe_to_update` or
`security_update_recommended` (`update_with_caution` is refused with its own reason). Any
error names the file and the entry's number; an invalid file makes `plan`, `apply`,
`maintain`, `authorization add|revoke` and the window's plan refuse.

`Authorization::explain(action, now)` gives the first reason an authorization does not cover
an action, in words, and `covers` is `explain(..).is_ok()`: the environment (without case),
the manager, the package when named (`Manager::same_package`, so PEP 503 for PyPI names), the
time (`state`: not yet before `created`, active until `expires`, expired from then on), the
status (prepared for approval; below Level 2 the reason quotes the policy's decision), then
Level 3's own checks, kept in code ahead of the planner's so a later widening of Level 2 cannot
widen Level 3: a manager steward runs, user rights, `executable`; then not `undone` (`plan`
sets it when the history has a verified run of this very id: the latest scan showing the old
version means a reinstall or a change outside steward undid it, or that no scan succeeded since,
and only `steward apply` runs it again); then a label it names, and at most a minor-version jump under the manager's scheme (npm SemVer, pipx and uv PEP 440): the
target compares greater than the installed version, is not a pre-release, and `is_major` says
no (Cargo's caret rule, so 0.22 to 0.23 is a major jump). A version that does not parse is not
covered. `Authorizations::covering` picks, of those that cover an action, the one with the
smallest id, so the order of the file never decides; `authorize::mark` sets each action's
`authorization` (`Authorized`: the id and `describe`). `authorize::scope` lists, per
authorization, the plan's actions in its scope (environment, manager, package) with covered or
why not, which `steward authorization show|add`, `steward maintain --dry-run` and the
window's Policies page print.

`Authorization::new` makes a valid entry from now (whole seconds), 1 to 90 days, its id the
first 12 hex digits of SHA-256 over its content. `authorize::add` and `authorize::revoke` load
the file strictly (they never rewrite a file they cannot parse), change it and write it with
`settings::write_atomic`, the temporary file renamed over it that `Settings::save` uses too.

## Planner (`steward_app::actions`)

`actions::plan` takes what `updates::updates` judged (the same environments and default as
`steward updates`), each environment's latest scan, the policy and the authorizations, and
returns the actions, each covered one naming its authorization (`authorize::mark`); the pure core,
`actions::actions`, takes the scans as `Scanned` (machine, WSL state, components) and `Here`
(the environment steward runs in, from `local_selector()`, and whether it runs on Windows). It
contacts nothing, writes nothing and runs nothing. For every item with a label:

1. The manager comes from the component key's prefix (`npm`, `pnpm`, `cargo`, `pip`,
   `pipx`, `uv`, `rustup`, `dpkg` for apt, `choco`). Anything else (runtimes, Go
   binaries, apps, the operating system, rpm, pacman, flatpak, snap) is counted under "no
   action type", as are rustup toolchains other than `stable` (the label is about Rust's
   stable releases, and `rustup update` moves only a channel).
2. "Wait for further validation" is counted as not proposed.
3. Package, versions and program: the name the manager takes (apt: the binary package from
   `dpkg:<pkg>:<arch>`, since the report names the source package; rustup: the toolchain from
   `rustup:<toolchain>`; otherwise the report's package), the installed version from the
   scan's component (apt: the binary version; the report has the source version where the two
   differ), the target from `verdict.version` (apt: the binary candidate). The program is the
   component's `location` for npm, pip, cargo and pipx, the manager install that listed it;
   for uv and rustup, whose `location` is the tool or toolchain directory, the environment's
   one `tool:uv:` or `tool:rustup:` install, and "no action" when there are several; for
   pnpm (located at its global directory), apt and Chocolatey the bare program name, since
   the user runs those.
4. `argv(manager, program, package, version)` builds the command from a fixed table, after
   the character checks: the name through `steward_online::parse::package_url` for npm,
   crates.io, PyPI and Chocolatey, Debian Policy's rule for apt, `[A-Za-z0-9._-]` for rustup
   toolchains; the version `[0-9A-Za-z.+~:-]`, 1 to 64 characters; neither may start with
   `-`. A failure is the refusal "name or version steward will not pass to <manager>".
5. Mandatory restrictions, in order: the three refused labels, Docker Desktop's distros,
   kernel, driver and firmware packages by name, an unknown program, the character checks.
   A refused action keeps its id and reason but has no command and no policy decision.
   A distro not running at its last listing keeps its action with the precondition that it
   must be running. Rights come from the manager (apt root, Chocolatey administrator), and an
   npm under `/usr/` is taken to need root; such commands get `sudo` in WSL and Linux. Only a
   manager steward runs (npm, pipx, uv; rustup stays plan-only, ADR-029 item 1), with user
   rights, in an environment `Here::runs_in` accepts (the one steward runs in, or from Windows
   a WSL distro) is `executable`.
6. The policy decides the rest: Level 0 is counted, Level 1 is recommended, Level 2 is
   prepared for approval when executable (why: "run `steward apply <id> --env <env>`") and
   otherwise recommended with why (another manager, root rights, or "steward runs actions only
   in the environment it runs in, or from Windows in a WSL distro"), and a block is listed with
   its rule.

The action id is the first 12 hex digits of SHA-256 over the environment, the key, the argv,
the installed and the target version. Each action carries what ADR-029 item 10 discloses: the
machine, the command as argv and as a line to type (POSIX quoting where the scan's OS family is
`linux` or `macos`, WSL distros included, with nvm's npm prefixed `PATH=<its dir>:"$PATH"` as
discovery runs it; Command Prompt quoting on Windows; only a scan without an OS falls back to
the environment's name and the program's path),
where to type it, the label and its first reason, the risk ("higher" for Update with caution),
rights, preconditions, the registry contact, that package code runs, what else changes
(pipx's injected packages, which stay; uv's recorded requirement, and its `--with` packages, which it removes), the manager's offline listing that
verifies it, the rollback (a reinstall of the installed version when `installed_offered`, none
for rustup), and the timeout steward uses (10 minutes for npm, pnpm, pipx, uv and pip, 30
for rustup, apt and Chocolatey, 60 for cargo). `action_text` adds, after the policy line, the
authorization that covers it and that `steward maintain` runs it without asking for this
action. A reinstall is never covered: it is a type of its own, and `mark` sees only actions.

`actions::reinstalls` (pure; `plan` passes the history and a lookup of stored registry
answers) lists a reinstall for every action whose newest history row is `verified` while its
environment's latest scan shows the key at that action's target: same environment, key,
manager, program and package, installed and target swapped, argv from the manager table with
the character checks again, and its own id from `action_id`. It is prepared for approval only
when the policy still gives Level 2 for (environment, manager, package), steward runs there,
and the registry's stored answer, retrieved within the last 24 hours, lists the old version
and does not withdraw it; otherwise it is recommended or blocked with why. At Level 0 it is not
listed. `plan` leaves out a reinstall whose id an action of the plan already has: the reinstall of
a reinstall is the update again, which its label already lists.

## Executing actions (`steward_app::apply`)

Discovery stays read-only: the runner that changes things lives in steward-app and implements
discovery's `Exec`, so every path is tested with fakes. `apply::choose` finds the id among the
plan's actions and reinstalls and accepts only one prepared for approval; `answers_fresh`
refuses an action whose judged item's `answered_ms` is missing or older than 24 hours.
`apply::prepare` is `resolve` plus the disclosure (`actions::action_text` or
`actions::reinstall_text`, what `steward plan <id>` prints) and, for a reinstall, the action it
goes back from. Both front ends show that disclosure (the window's `model::disclosure` says to
press Approve and run where `steward plan` names `steward apply`) and get the yes their own way (the
terminal's answer or `--yes`; the window's Approve and run), then call `apply::approved`, which
does everything after the yes: it makes the plan again with the caller's `planned` closure (the
settings, policies and authorizations as they are at that moment), requires, when
`Prepared::authorization` stands in for the yes (set by `maintain::list` only), that the plan
made again still shows that same authorization, id and text, on the action (otherwise one of
"authorization <id> no longer covers action <id>", "authorization <id> changed since the list
was shown" or "action <id> is now named by authorization <id>", each "; nothing was run",
recording nothing), requires the same `Spec` from
`apply::resolve` (`apply::unchanged`), records the yes as `apply::approval_text` ("authorized
by <id> (<text>); " first when an authorization stands in, since the stored detail is cut to 500
bytes, then how it was given, plus "; reinstall of action <id>"), runs `apply::run`, scans the environment when the
command started, and looks for the reinstall a verified action offers. It returns `Applied`
(outcome, scan, and the reinstall or the error that kept the plan from being made again to look
for it). An `Err` before the command's start ran nothing (a changed plan, invalid settings or
policies, a busy lock, the wait for an interrupted command; recovery may already have marked older
runs interrupted); one after it (a row that could not be recorded) says that the command may have
run and that the history keeps it open until the next action's recovery
(`apply::after_run_error`). Each output line goes to
an `apply::Echo` (`Arc<dyn Fn(&str) + Send + Sync>`): the CLI prints it to stderr, the window
sends it through a channel. `apply::run` picks the runners and calls `apply::execute`, the core,
generic over a listing `Exec` and an `ActionRunner` (an `Exec` that can also say whether it
would refuse a command), with a clock and a `Cancel` (`Cancel::started` reads when the command
started; `apply::ends_by_ms` is when its timeout and steward's backstop end it at the latest). `Spec` is what both kinds of action share (environment, key, manager, program,
package, installed, target, argv, unix, own-dir-first, timeout). Steps, each recorded with the
action's full identity:

1. Lock: `actions.lock` in `data_dir()` (never beside `--db`), taken with `File::try_lock`;
   busy is "another steward action is running" and records nothing. The OS releases it when
   steward ends, also in a crash. It covers one data directory: a steward on Windows and one
   inside a WSL distro each have their own.
2. Recovery: every action whose newest row is `approved` or `started` gets `interrupted`
   ("steward stopped before the command started; nothing ran", or "... while the command ran;
   state unknown"). Never retried.
3. Crash wait: while an action whose newest row is `interrupted` has its `started` time plus
   its manager's timeout plus 90 s in the future, nothing else starts and nothing is recorded.
   It reads the history of the database in use only: another `--db` does not wait.
4. `approved`, with "approved on the terminal", "approved with --yes" or "approved in the window"
   (a reinstall adds the original action's id), or for `steward maintain` "authorized by <id>
   (<text>); maintenance started on the terminal" or "... with --yes".
5. Preconditions, each failure `refused` without running anything: for a distro reached
   through `wsl.exe`, the host's `wsl.exe --list --verbose` lists it as `Running`; for a
   command under `timeout` (a distro, Linux), `[ -x /usr/bin/timeout ]` succeeds; for a unix
   command (Linux, macOS, a distro), `/usr/bin/id -u` is not `0`; `langpkg::list` (the scan's
   own command, own-dir-first script and parser) shows the key at exactly `installed`; and the
   runner's own rules (`ActionRunner::check`: an absolute program, the `/usr/bin/env` tail's
   and the distro name's checks) accept the command. A Ctrl+C before the start records
   `cancelled`. The probes go through the listing runner; locally it starts each in its own
   process group (`HostExec::in_own_group`), so the terminal's Ctrl+C does not reach them.
6. `started`, then the command. A spawn failure is `failed` ("could not start: ..."), a timeout
   `interrupted` ("timed out after N s; state unknown"), a non-zero exit `failed` with
   `CommandOutput::failure()` (exit code and the first output line, at most 120 characters),
   and exit 0 is `verified` only when the listing shows the key at `target`.
7. After any run that started, `steward_app::rescan` scans only that environment (`scan_host`
   for the local one, its probes in their own process group; for a distro, `scan_wsl_distro`
   with its stored machine id) and diffs it like a scan. A distro is scanned only when the
   host's list, read again right then, says it is `Running` (`running_distro`); otherwise
   nothing is saved and the reason is shown. A failing scan is reported, not recorded.

Runners (`ActionExec`), all with stdin null, both pipes read line by line (each line cleaned,
sent to the `Echo`, the first 1 MiB of each pipe kept), and the manager's timeout:

| Where | Command | Stopped by |
|---|---|---|
| Windows host | the program by absolute path, argv, `ACTION_ENV`, the empty probe directory, `CREATE_NO_WINDOW` | steward's timer: `taskkill.exe /T /F /PID` by absolute path, then wait |
| WSL distro from Windows | `wsl.exe -d <distro> --cd / --exec /usr/bin/env ACTION_ENV... /usr/bin/timeout --kill-after=30s <N>s [/bin/sh -c OWN_DIR_FIRST sh <dir>] <program> <args>` (own-dir-first only for npm), `WSL_UTF8=1`, `CREATE_NO_WINDOW` | `timeout` inside the distro (exit 124 or 137 after at least N counts as a timeout); steward's timer at N + 60 s kills `wsl.exe` |
| Linux, macOS, or the distro steward runs in | the same `/usr/bin/env ...` tail, in `/`, in its own process group | on Linux `timeout` (refused without `/usr/bin/timeout`), steward's timer at N + 60 s; on macOS, which has none, steward's timer at N; the timer kills the process group |

`ACTION_ENV` is discovery's `GUARD_ENV` without `npm_config_offline` and `UV_OFFLINE` (the
command installs from the registry), plus `UV_PYTHON_DOWNLOADS=never`; a test pins that
derivation. The child runs off steward's console (`CREATE_NO_WINDOW`, or its own process
group), so Ctrl+C reaches only steward: the CLI listens for it, cancels before the start, and
afterwards says when the timeout ends the command. The window's Cancel does the same.

## Maintenance (`steward_app::maintain`)

`maintain::list(plan, updates, now)` takes every action of the plan that names an
authorization, in plan order, through `apply::prepare`: what it accepts goes to `run` with
`Prepared::authorization` set, what it refuses (such as answers older than 24 hours) to
`skipped` with the reason. `maintain::run_all(items, stop, slot, one)` runs them in order
with `one` (the CLI's closure prints the disclosure and calls `apply::approved`), which gets
the item and its own `Cancel`. For each item it first puts a new `Cancel` in `slot` (a
`Mutex<Arc<Cancel>>`), then reads `stop`, so a Ctrl+C handled after that read reaches the item
about to run; `maintain::interrupt` (the CLI's Ctrl+C handler) sets `stop` first, then
requests the slot's `Cancel`. It stops before the next item once `stop` is set, and after the
first result that is an error or does not end verified, and returns the results and the ids not
run. `one` is synchronous (the CLI blocks on its runtime inside it), and every action goes
through `apply::approved`, so the lock, recovery, the crash wait and the history are the same
as for `steward apply`; the lock is taken and released per action.

## Registered repositories (`steward_app::repos`, `steward_discovery::repo`)

`repositories.json` sits beside the resolved settings file (`repos::path(config)`). A missing file
means none. `Repositories::load` is strict: `deny_unknown_fields` on the file and on each entry, a
field given twice refused, a BOM tolerated, and each entry checked (name, environment, the text of
the path with `check_path`, `read_offline` only on a professional one, no name or folder twice). Every
error names the file and the entry's number. `add` and `remove` load the file first and write it
with `settings::write_atomic`. `public_npm_registry`, `public_pypi`, `public_go_modules`, `public_github_actions` and `public_scopes` are for sending, and refused on a
professional entry.

`Repository::readable` is the one decision about whether steward may look into a folder: personal, or
professional with `read_offline`. `add` of a readable one checks the folder and stores its real path;
of another it only makes the path absolute as text. Every `repo` command that opens the database
first deletes the readings no entry allows any more (`Repositories::allows`, which the export uses
too). `Repositories::last`, the only way to a stored reading for what shows or sends one, asks `allows` again. `add` loads the file again after looking at the folder, so a change made meanwhile is kept.

`Repository::place` is where an entry's folder is, from its text: environment and path parts, with
`/mnt/<letter>` of a distro as the host's drive on Windows. It finds the same folder registered twice,
which needs the same kind, and the folders inside a repository that are not a part of it (`withheld`):
those that may not be read, and inside a personal repository every professional one. Those are not entered, and `select` drops whatever a listing still has of them. With one,
only the packages that the members read ask for themselves are kept, because a lock file does not say
which indirect ones are the folder's. The reading names each folder it left out, and a stored one that
does not name all of today's is deleted (`made_without`).

A reading (`repos::scan`, `steward repo scan`):

1. Where. The environment steward runs in is read with `read_host`. On Windows a `wsl:` entry is read
   with `read_wsl` through `WslExec`, only when `wsl.exe --list --verbose`, read right before, says the
   distro is running. Any other environment is refused with its reason.
2. The folder. Its real path must be the registered one, not a root, not the home folder, on a local
   disk, with `.git` at its top (`host_folder`, and the start of each script).
3. The listing. The host walks with `read_dir` and never enters a link or a junction; a distro runs
   `LIST_SCRIPT` (`find` with `-printf`, NUL-separated, on one file system, kept out of withheld folders
   by `-ipath` arguments). Both give entries of path, kind (file, link, `.git`, other) and size. A
   Windows file that is only in the cloud is "other", and such a folder is not entered. Both also list a file whose name differs only in capitals, such as `PyProject.toml`, and `uv.toml`. Both enter `.github` at the top and no other hidden folder (`closed`), and there only `workflows` and `actions`. The host's walk
   stops after 20,000 folders and says so; `find` is bounded by the 15 s timeout, and a listing as long
   as the output `exec` takes is refused, since its end may be missing.
4. The choice. `select` is pure and alone decides what is opened. It checks every path again
   before it does anything else with it (at most 512 bytes and 32 parts, relative, no empty, `.` or `..`
   part, no control character, backslash or colon), takes only the names in `FILES` and the workflows (`limit`, which looks at the whole path), names a file whose name differs in capitals without opening it, since Windows, macOS and WSL on a drive of Windows open it for the usual name, and a `uv.toml`, which can hold passwords, leaves out skipped and withheld folders, links, other kinds and everything below a nested `.git`, and applies the limits:
   8 folder levels, 800 files, 8 MiB per lock file, 1 MiB per
   manifest, 24 MiB together. Files nearest the top are kept first. The five names that only give versions of
   tools have limits of their own (400 files, 64 KiB each, 1 MiB together), so they never take a manifest's
   place. What is wrong with one goes into its `Demand` and never into `left_out`, which is part of the printed
   list of an online check and decides `scopes_unknown`. With more than 400 of them none is read, because the
   nearest one counts. Those at a path that is not accepted are only counted: a cleaned path can be the one of
   another file. A folder named `rust-toolchain` is searched like any other. The workflows, action files, Dockerfiles and Compose files (`names_others`) have limits of their own too, 400 files
   and 4 MiB together. What is wrong with one is in `left_out`, under its own name and with reasons that `hides` does not take for a file with an owner.
5. The reading. On the host `read_file` requires that the file's real path is its listed one, then
   reads at most the limit and one byte. In a distro `READ_SCRIPT` gets the paths as positional
   arguments, at most 16,000 characters of them per call, checks each the same way and prints
   `<size>`, a NUL and the content. The answer is refused as a whole when its sizes do not add up.
6. The parsers. `parse(files)` gives the projects and what was left out, from bytes alone.
   `Cargo.lock` 1 to 4, `package-lock.json` 2 and 3, `pnpm-lock.yaml` 9 (its last YAML document), `yarn.lock` (`repo::yarn`: Yarn 1's own
   format line by line, formats 4 to 10 of the later ones as YAML), `uv.lock` 1, `poetry.lock` 1 and 2 and
   `pylock.toml` 1 (`repo::python`), and `go.mod` with `go.work` (`repo::go`, line by line as Go's own lexer reads them), and workflows and action files (`repo::actions`, YAML with aliases: `yaml::documents`), which also give the images they name, and Dockerfiles and Compose files (`repo::docker`). Members' declarations give kind and requirement. A manifest no lock file lists as a member is a
   project without a lock file, and its packages have no version. The parsers run on a thread with a
   64 MiB stack: `toml` accepts about 6,600 levels from a few hundred bytes and reads and drops them
   recursively. At most 100,000 packages in a lock file, 2,000 declared dependencies in a manifest and
   100,000 declared dependencies in all files of a repository that are kept; a file over one of these is left out. At
   most 200 lines say what was left out.
7. What it asks for (`repo::demands`). One `Demand` per file and tool: the kind (`toolchain`, `minimum`,
   `engines`, `package_manager`, `version_file`), the tool by its name in a scan, and a version or why there is
   none. An inherited `rust-version` stands under the workspace's manifest. Where a folder has `rust-toolchain`
   and `rust-toolchain.toml` the old one counts, as for rustup. Several versions on one line of
   `.tool-versions` are alternatives (`a || b`). A version is numbers, `x` and the usual names of pre-releases:
   any other text behind a hyphen can be a hash or a platform. More than 2,000 demands count as too many files do. `Reading::demands` is `None` in readings of an earlier steward.

What may be sent (`steward_app::dependencies`):

1. `Repositories::never_online` refuses a professional repository and one whose folder lies inside a professional
   one. Its reading is then not even loaded. It does not use `readable`.
2. The stored reading counts only when `Repositories::allows` it.
   `Named` keeps the settings file, the entries and the options it was made from. `check::run` compares them with
   both files and with the options it is given before the first request (`Named::unchanged`).
3. `sendable` goes through each package: origin, lock file, the confirmation where a manager's files cannot name the registry
   (`confirmation`: pnpm, Yarn 2 and later, Poetry, Go, GitHub Actions), the owner (`Manager::owner`: npm scope, owner of a Go module), folders that are not the
   repository's, `check.exclude`, a name and a version the registry can have. It gives the package or the
   reason it stays.
4. The owners that are private in any allowed reading are private for all (`known_owners`), except those an entry's
   `public_scopes` frees. While one of these readings is outdated, everything with an owner stays. The repositories without such a reading, or with one that does not tell all owners, are
   named in the list (`Named::scopes_unknown`).

The readers give the facts for it, completed when every file was parsed (`Parsed::complete`). `Reading::own_scopes`:
the owners of every module in a `go.mod` and of those a local folder replaces, the scopes of every `package.json` and of the local folders it asks for, of the workspaces in npm's and Yarn's lock files, the links in npm's, and of packages from a local folder or another registry (`npm::foreign_scopes`). `Reading::scopes_unknown`:
there can be more npm scopes, because one of npm's, pnpm's or Yarn's files, a folder in the cloud or something over a limit was left out (`hides`), npm's lock file has a folder steward does not accept, a pnpm member's `package.json` was not read or lies outside, Yarn 1's lock file has a line nobody asks for (`yarn::classic_project`), Yarn's lock file names a folder whose package can have another name, a folder was withheld, or packages come from a registry that stands in for npm's.
`Reading::module_owners_unknown`: the same for Go, from its own files, and when a `go.work` uses a folder whose `go.mod` was not read. `Reading::reader`: which reader made it; an older one can lack owners (`Reading::outdated`). `Project::covers_others`:
for Cargo a crate from outside the lock file's folder, or one whose needs its manifest does not declare (a twin of
the same name and version elsewhere); for npm, pnpm and Yarn a folder outside the repository, a package from a local
folder or tarball, or an entry steward cannot use, but not a pnpm link, which brings nothing into the lock file; for Python a folder outside, any file or Git folder on this computer, or a source steward does not know, for Go a `replace` with a folder outside the repository, also one of another module in its workspace. `Project::unread`: folders of the repository in the lock file of npm, pnpm or
Yarn 2 and later whose `package.json` was not read, folders in Python's lock files whose `pyproject.toml` was not, and folders a `replace` names whose `go.mod` was not.

`Origin` says where a package came from. `Public` needs a lock file that names exactly one of
crates.io's two sources, or an address on registry.npmjs.org, for Yarn 1 also on registry.yarnpkg.com, with this very name, or PyPI's index with files on
files.pythonhosted.org. Another registry,
git, a download address, a local folder and "registry not known" are told apart, and no address, hash or path
from a lock file is kept. Names must be ones the ecosystem accepts, versions of its scheme (`Manager::scheme`), requirements
plain ranges.

Where single files name the packages (`Manager::by_file`: GitHub Actions and Docker), there is one project in the top folder, its members are those files, `Use::kind` is `named`, and what a file names in the place of a version is
`Package::reference`. `Package::named` is the version or that, and tells the packages of one name apart. `Project::unread` then has GitHub's lock file when there is one.

In a check an action's registry is GitHub (`parse::package_url` gives the address of its tags) and its `Item::version` the reference. `Run::tags` asks for the tags before OSV.dev is asked, in the session that asks for the releases at the end.
`Reader::is_known` lets a name go to OSV.dev only when GitHub writes it the same way. `workflows::stands_for` works out the version from the tags, and `workflows::covers` with `evidence::Affected::covers` which advisories are about it:
the record of an advisory keeps what it covers of GitHub Actions (`Advisory::affected`), and one without that, which an earlier steward read, is asked for again. `Reader::read_action` puts it together. `Dependency` then has the reference and the version it stands for.

## Migration plans (`steward_app::migration`)

`steward explain PACKAGE --repo NAME --to VERSION` (`migration::plan`) works from the last reading, the stored answers and the last scan of the environment the entry names, like `health::of_repository`, and never through `choose`: so it also works for a professional repository that may be read.

1. `migration::of` finds the package in the reading: the versions a member asks for, or, when no member does, those other packages need. One plan for each of them and each lock file.
2. `dependencies::Gate` says whether a check may ask about the package, which is `sendable` for the packages of one lock file. When it may not, no stored answer counts.
3. `Maker` answers one question after the other, each a `Section` of `Line`s. A line has its `Cite`s, and what a source wrote only in `Line::quote`. `Maker::answer` gives a stored answer or why there is none, and `Maker::cite` numbers the sources, one number for all answers of a source about the same.
4. Ranges are read by `dependencies::range` (`core::range`), the newest allowed version by `newest_allowed`, and Rust and Node.js are compared by `core::project::says`, which takes the toolchain file nearest to the manifest as `compared` does.
5. Versions, dates, flags and ranges decide. What makes a crate "given up" is `Advisory::unmaintained`, from `affected[].database_specific.informational` of a record.

The front end prints the sections. `output::quoted` puts a bar before each line of a text of others. `output::print_all_notes` (`--notes all`) prints the notes of all versions as one text without the repository's name: one block for each package of an ecosystem, each version once when several lock files have it.

The facts for it:

- `Package::needed_by`: who else needs the package, from `Cargo.lock` (`cargo::needed_by`, without ranges) and `package-lock.json` (`npm::needed_by`, with ranges and peer dependencies). A `Needed` without a version is a manifest of the repository with a peer dependency. `None`: not known, also when an entry can mean two packages, and for all packages when a folder was withheld or npm's lock file has an entry in a folder steward does not accept.
- `Use::file`: the workspace's manifest, for `workspace = true`.
- `Reading::has_places`: a reader made it that kept both. `Release::runtime` and `Releases::runtime_read`, which says whether steward looked for it; `Facts::Needs`, what one version of a crate asks of others, at the address of its index file with that version as the subject; `Facts::Searched`, how many releases of a repository were looked at.

A check with `--package` (`dependencies::choose_for`, `Named::step`):

1. `choose_for` does what `choose` does. Then `Chosen::narrow` keeps the package itself, and the crates that need it in `Chosen::needing`, both out of what `sendable` let through, at most 30 of the latter in one check, each a crate in one version.
2. In `check` the item has `Item::step`, and `Reader::with_newer` fills `Item::between` with every newer version of the registry's answer. `versions_for_advisories` and `notes_questions` go over them. An address of crates.io's index can have several questions: about the crate itself and about what versions of it need.
3. `Run::step_notes` reads the pages of releases (`github::page`), before the release notes of others and in the same session. `github::notes_of` sees the tags of all pages. When a page fails, what was found is stored and the other versions keep a failed attempt.
4. `lacks_runtime` and an `Advisory::unmaintained` of `None` mark what an earlier steward read. Such an answer is asked for without validators.

## Environment diagnostics (`steward_app::health`, `core::project`)

`steward health --repo NAME` (`health::of_repository`):

1. The entry must be readable, and its last reading one that `Repositories::allows`. The scan is the latest of the environment
   the entry names (`Store::find_environment`). Without one every demand is "not known".
2. `project::compared(demands, scan)` is pure. Without `ScanReport::tool_search`, or with a tools capability that is not
   available, it answers "not known" for all. Else each demand gets one answer: fits, a problem (notice or info) or not known.
   The rules are in ADR-033 items 10 to 12.
3. `Env::install` is the comparison for every tool: the installs of that name in the order of the search, which of them is
   first on PATH, and whether one did not answer. A version with a pre-release is not compared with a range.
4. `Env::rust` asks rustup when there is one: `toolchain` compares names in `packages.rustup`, with an optional platform after
   them, and `Env::least` takes the nearest demand for Rust at or above the manifest's folder, else the default toolchain. A
   file that was not read counts there and makes the answer "not known". A `rustc` that is neither beside a `rustup` nor a
   link to one is another Rust. When it comes first on PATH both have to fit; one that fits gives an info, and otherwise it
   is rustup's answer.
5. `Env::together` looks at each folder that asks for a tool: its own `engines` and `packageManager`, and the version files of the
   nearest folder that has one for the tool. When each fits something and nothing fits all, that is a line of its own.
6. Lines of `left_out` that can have hidden a demand (`repo::hides_demands`: a manifest, a folder in the cloud, a limit) are
   listed as not known.

The items of a finding hold no time and no scan number, so a mark stays valid until a version, a path or a demand changes.
`Project::several_versions` and `project::pins` give the two kinds of information.

## Registered configuration files (`steward_app::files`, `core::config`, `steward_discovery::file`)

`files.json` sits beside the settings file: `{"files": [{"name", "environment", "path"}]}`, parsed as strictly as
`repositories.json` with the same helper (`settings::numbered`). `Files::load` reads both lists, because a file inside a
professional repository that may not be read is refused; an invalid one of the two is an error of the `file` commands and the
export.

`Files::refused` is the one decision about whether anything of an entry is read or shown, from its text alone: its name
(`config::refused_name`), a distro's `/mnt/<letter>`, a closed repository around it. `Files::now`, `Files::snapshots` and
`Files::tidy` ask it.

The way of a file's content:

1. `file::read_host` or `file::read_wsl`. The real path must be the registered one, a regular file on this disk of at most
   1 MiB, looked at right before it is opened. `FILE_SCRIPT` checks the same in a distro and prints `<size>`, a NUL and the content;
   a size that does not add up refuses all of it.
2. `config::read(path, bytes)`, pure. Bytes to lines (UTF-8, or UTF-16 with or without a byte order mark) with a `Format`
   beside them: encoding, line ends, whether the last line ends. Control characters go before the filter runs, so that none
   can split a word it looks for.
3. The filter (`config::filter`). `style` says how the file is written (plain text, Lisp, Vim, sh, fish, cmd, PowerShell) from its name, its
   first line, or a line that exports a variable. For each line `token::without` takes out what is written like a token (rule 2), then `find`
   gives the first thing that ends what is kept of the rest: a name (rule 1, `words`), a command with a password option, a key block
   or, in shell files, an assignment (rule 3). `lexer` says how many more lines belong to it. It reads a line from its start,
   because the quote that closes a string looks like one that opens another, and what has no end goes on to the end of the file. Lines that
   continue each other are also looked at joined (`first_in_group`), and lines beside a name such as `name: API_TOKEN` count
   as its value (`beside_names`). The filter runs until nothing changes any more, so on its own result it changes nothing.
4. `Filtered`, a type only `read` and `again` make. What was left out is one control character in it, which no file can bring
   along. `parts` tells it from the text, `shown` writes `[left out]`.

`Store::save_snapshot` takes only a `Filtered`, and `Store::snapshots` gives one: it runs `config::again` on what the database has. In one
transaction it compares with the newest snapshot and stores a new one only when the format or the text differs, so two stewards never
store the same twice. A file is stored under `File::key`, its path without case on Windows. `Files::store`, which every `file` command and the two buttons of the
window's page use to open the database and nothing else does, deletes the snapshots no entry allows (none when there is no `files.json`), writes those again that went
through another filter (`Store::filter_snapshots`; `config::version` is a hash of the filter's source, stored with each), and empties the write-ahead log
(`Store::erase`). It returns what it deleted or changed, for the user. `files::snapshot` reads both lists again right before it stores, since reading can
take seconds.

The window's page has its own module, `model::files`: `load` reads `files.json` and the store without `Files::store`, so opening the page reads
no registered file and writes nothing. Compare and Take a snapshot run `files::look` and `files::snapshot` on a thread of their own as
`Op::Read`, one at a time with everything else that runs. `Looked` keeps what a file held when it was compared, so that it can be a side of the
diff; it counts only while the entry and its newest snapshot are the same (`Known::is_about`) and is forgotten when the page is entered again.

`files::compare` gives the changes of the format in words and `linediff::diff`: Myers' algorithm on the lines between the common start and
end, given up after 1,500 changed lines or 100 million comparisons, when all lines between count as replaced. `Diff::not_known` has the
lines that are equal on both sides and have something left out.

## Performance history (`core::history`)

What past scans say about time, free disk space, disk files and installed counts (ADR-036). `Sample::of` takes from a scan
what is kept of it: how long it took, for each part its time and number of items or why it has none (`Part`), the disks that
`findings::volumes` counts and that are not removable, at most 16, the size of the distro's disk file, and what the values can be compared by: steward's version (with
" (debug)" for a debug build), the system with its kernel outside Windows, the hardware, the registration of the distro in Windows with its WSL version, and whether steward had
to start it. `Store::save_scan` stores it with the scan, `Store::history` gives it back in the order it was stored.

`history(&samples)` is pure and decides everything that is said: `one_a_day` keeps the last stored scan of each UTC day; `Id::read` gives the
value or the gap; `Id::apart` says why a value is not compared with the newest; `times` and `level` judge two sides of at least five
values. The result has for each value its days, its `Label` and its sentence, and for the environment the events between the scans: another steward, system,
hardware or registration. Front ends only place these words. `steward_app::performance` joins the store and the rules.

A part that ran into a time limit is recognized by the text `ExecError::Timeout` writes into the part's detail, since `tools` stays available when one of its programs does;
a test ties the two together. The times of the parts are never added up: some run at the same time.

## Settings (`steward_app::settings`)

One JSON file, `config.json` in the platform's configuration directory
(`directories::ProjectDirs::from("", "", "steward").config_dir()`), or the
path given with `--config` or `STEWARD_CONFIG` (ADR-024). Every field has a
default, so a missing file or a missing field means the default; unknown
fields are ignored, so a newer steward's file still opens. Invalid JSON, an
unknown enum value or a number in `history` outside 2 to 1000 is
an error naming the file; steward never falls back to defaults silently.
`Settings::save` validates, writes a temporary file in the same directory
and renames it over the old one. Fields: `theme`, `open_on`,
`last_environment`, `scan_on_launch` (GUI only), `wsl.scan`, `wsl.distros`,
`wsl.stopped`, `history.scans_per_environment`, `history.snapshots_per_file`, `check.disabled_sources`,
`check.exclude`, `updates.wait_days`, `updates.new_runtime_line_wait_days` and
`notifications.enabled` (GUI only); see `COMMAND_LINE.md`. `Settings::validate` is public,
so the window checks a value with the same rules before it saves it.

`appearance` (`steward_app::appearance`, GUI only) is the exception to the strict rules
(ADR-030). Each of its fields is read on its own: one that cannot be used falls back to its
default and is named in `Appearance::unusable`, which the Appearance page shows and which is
never saved. A custom theme that cannot be read is kept as raw JSON and written back unchanged.
A theme file is the same entry with a `steward_theme: 1` marker; `import_theme` reads at most
64 KiB, needs a name (at most 60 characters, control characters removed) and nine `#rrggbb`
colors, and ignores the rest.

## Expected findings

`steward health --expect <id>` stores the finding's id and its items, sorted,
for that environment (`expected_findings`). A finding counts as expected only
while its current sorted items equal the stored ones
(`steward_store::is_expected`); any change shows it again. `health` lists
expected findings apart, and `scan` counts only the others.

`steward health --repo NAME --expect <id>` does the same for a repository's finding, in
`expected_repository_findings`. The database deletes those marks with the repository's reading.

## Export

`steward_app::export` builds one JSON document: `steward_version`,
`schema_version`, `exported_at`, the machines (hostname and hardware
summary), and per environment its summary, every retained scan newest first
(OS, resources, capabilities, components, findings), its expected
findings and what the history keeps of its scans, oldest first (`history`), plus every evidence row, every failed attempt, the action history in the order it
was recorded (`actions`) and the last reading of each repository that `repositories.json` still
allows (`repositories`), and each registered configuration file with its snapshots (`config_files`). There a line is a
list of its parts, with `null` for what was left out. An invalid `repositories.json` or `files.json` stops the export. `steward data export` prints it or writes it to `--output`
(refusing to overwrite without `--force`).

## Desktop window (`steward-gui`)

One GPUI window, one root view (`view::Root`). Every control sends a `Msg`
to `Root::handle`, from a click, Enter or Space on the focused control, or
the accessibility "click" action (UI Automation Invoke, Toggle or Select).
What the pages show is computed in `model`, which has no GPUI types and is
unit-tested: the overview answers and the summary under its heading (`health_summary`), the
attention list, findings in words (`finding_words`), inventory filtering, sorting and kind
counts, the change groups, the environment rows and cards, the disclosures taken apart for a
dialog without losing a word (`facts`), the
mapping from the per-distro scan toggles to `wsl.scan` and `wsl.distros`, the
environments a check covers (`checkable`), the update groups by label
(`label_groups`, with low confidence marked), the attention summary and the
notification decision, which links may open (`openable`), the settings fields
(`with_exclude`, `with_wait`, which validate with `Settings::validate`), steward's own
updates (`running_copy`, `update_result`), what may start while something else runs
(`refused`, `close_refused`, `approve_refused`, `cancel_text`), and the actions, policies and
history (`planned`, `action_groups`, `plan_counts`, `disclosure`, `awaiting`, `action_notes`,
`history_lines`, `policy_rules`, `authorization_lines`, `push_line`, `applied_lines`).

The Repositories page has a module of its own there (`model::repositories`): each entry with its state, findings, updates
and words (`load`, `Row::status`), the lines of its packages (`lines`), what a dialog says about one, the list of its
online check (`check_list`) and its marks (`set_expected`).

Threads and data flow:

- The UI thread renders and handles input. It reads the settings file once
  before the window opens and saves it on each change (`Settings::save`, a
  few hundred bytes; while a color is dragged or a name typed, 0.4 s after the last change, and
  when the window closes); everything else runs elsewhere.
- Store reads (`model::load`: every environment, its two latest scans, the
  diff, the expected marks, and `updates::updates` for every environment whose
  latest scan the store can answer for, with the `check.*` and `updates.*`
  settings, then the policies, the plan and the action history), mark/unmark, building a check's plan, export and data deletion run
  on GPUI's background executor. Results come back to the view through
  `cx.spawn_in`, which updates the view on the UI thread.
- A scan runs `steward_app::scan` on a new `steward-scan` thread with its
  own multi-thread tokio runtime, like the CLI, and sends the result back
  through a oneshot channel. Scan now is disabled while it runs, and the
  Overview shows the elapsed seconds over the saved results.
- The window reads the store when it opens and after each scan, mark,
  unmark, deletion, check and action, after a change to the `check.*` or
  `updates.*` settings, which the labels depend on, and on entering Actions or
  Policies. Entering Repositories reads what that page shows. Only the newest read is shown. Nothing polls.
- Repositories: after each `model::load`, and on entering the page, a second read on the background executor makes
  `model::repositories::load`: `repositories.json`, and for each entry `health::of_repository`. With the page open it also judges
  the packages of each (`dependencies::choose` and `updates::repository_updates`, one repository at a time) and keeps the
  reading and the updates of the one that is opened. It opens the store without `repos::store`, so it deletes nothing;
  `Repositories::last` leaves out what no entry allows. It does not run during a deletion. Only the newest read is shown.
- Read runs `repos::scan` for one name on a new `steward-repository` thread with its own tokio runtime
  (`Op::Read`, `Busy::reading`). Mark as expected runs `health::expect` with the entry and the finding as shown.
- Check online on a repository's page (`Root::check_repository`) shows its list in the same dialog as every check. The list
  comes from `model::repositories::check_list`: the settings from their file, `choose` for the one name, `check::plan_with`
  without an environment. `About` tells the two kinds of check apart: after one of a repository no attention
  summary is made, so there is no notification, and the banner of the last check of environments stays.
- Check online works out the environments (the selected one, or every one with a
  usable scan, naming those left out), builds `check::plan` on the background
  executor with `CheckOptions::from_settings` and shows `check::disclosure_text`
  in a dialog, on the page it was asked for (Preview online check on Overview, Check online on
  Updates and Settings). Nothing is sent before Send this list. The pending value (plan,
  options, and the environments with the waiting periods or the repository) is built once, when Check online is
  pressed, and Send moves it whole into a new `steward-check` thread, which opens
  its own store, creates `Https`, runs `check::run` with an `AtomicBool` that Stop
  check sets, then judges the checked environments again (`updates::updates`) and
  computes the attention summary. The result comes back through a oneshot channel.
  Settings changed while the list is open do not change what is sent; for a repository they stop it (`Named::unchanged`). While a
  check is listed or running, Scan and Delete are refused; while a scan or a
  deletion runs, Check online is.
- Settings, About and app updates: the running version and the install kind, read once when the window
  opens (`update::install_kind` of the running executable). Check for updates runs
  `update::report` on a new `steward-update` thread; the page shows what
  `model::update_result` makes of it (the newer version, its date, its notes as plain text
  in a box of bounded height, and Install steward X when `Report::installable` holds, or the
  `.deb` notice, or why this copy cannot update itself, or the error). Install steward X runs
  `update::install` on another `steward-update` thread, with a status text and the elapsed
  seconds; when the setup started or the files were replaced and the new window started,
  the window quits (`cx.quit`). Install is refused while a scan, a check, a deletion or an
  action runs or is open, and Scan, Check online and Delete are refused while an update
  installs (`model::refused`). After an online check whose `CheckReport::steward` is newer, the
  message names it and points to Settings, About and app updates (`model::check_summary`).
- While the settings file is invalid, Check online builds no plan and sends
  nothing, as `steward check` refuses: defaults would drop `check.exclude` and
  `check.disabled_sources`.
- After a check: a message like the end of `steward check`; the attention
  summary (security updates, manual migrations and ended release lines, counted
  as `same_update` groups, with their environments) as a banner on Updates and
  Overview until the next check, worked out on each render from the current data
  of the environments the check covered (`model::attention_now`), so a new scan or
  a settings change shows at once; and, when `notifications.enabled` is on and the
  summary is not empty, one system notification with the fixed tag `check`, so a
  newer one replaces the older. It is the only call to
  `show_system_notification`; a click on it opens Updates. At startup the window
  sets its identity (`steward.gui`, `steward`); on Windows GPUI registers it under
  `HKCU\Software\Classes\AppUserModelId\steward.gui` at the first notification,
  and `steward_app::delete_notification_registration` removes that key for both
  front ends when they delete the default database and its `DisplayName` is `steward`. macOS shows no notification
  without an app bundle.
- Actions: `model::load` also reads `policies.json` and `authorizations.json` beside the
  settings file (`policy::path`, `authorize::path`), the action history and the open actions
  (`Store::unfinished_actions`), and makes the plan with `model::planned`: the settings, policy
  and authorization files as they are at that moment, the environments `checkable` gives,
  `actions::plan` with `Here::current()`; invalid settings, policies or authorizations make it
  "steward refuses to plan" with the file's error. The window only reads `authorizations.json`:
  no control writes it or starts `steward maintain`. For every action
  and reinstall prepared for approval it keeps `apply::prepare`'s result by id, so Approve and
  run is enabled only under the disclosure that is open, when that is `Ok` and
  `model::refused(Op::Action, ...)` is `None` (`model::approve_refused`); its reason shows
  otherwise. Entering Actions or Policies reads everything again, except while a deletion runs
  (`model::reload_on_entry`). `model::load` and `model::planned` take where steward runs
  (`Here`) from the view. A row opens its
  disclosure in a dialog: the command first, then every other line of `model::disclosure`, and
  only an action prepared for approval has Approve and run at its foot, which carries the
  action's id. Pressing it closes the dialog, shows Actions and starts a `steward-action` thread with its own
  multi-thread tokio runtime and store, which calls `apply::approved` with "approved in the
  window" and `model::planned` as the plan after the yes; the `Echo` sends each cleaned line
  through a `tokio::sync::mpsc::unbounded_channel` to a task on the UI side, which keeps the last
  200 (`model::push_line`) and redraws. The page shows the elapsed seconds, Cancel until
  `Cancel::started` is set, and afterwards when the timeout ends the command
  (`model::cancel_text`). When it ends, `model::applied_lines` makes the result panel (verified
  with the listing and the version, or the state and its detail; the scan's changes, its error or
  why nothing was scanned; the reinstall's id, or why none is offered; or "Not completed" with
  the error, which says itself whether the command started), drops the action from what Approve
  and run offers and from the open actions, closes its disclosure, and reads the store again. The output and the result stay until the next action starts.
  While an action runs the window refuses Scan, Check online, Delete, Install steward X, a second
  action and closing (`model::close_refused`, which names when the timeout ends the command
  once it started); Approve and run is refused while a scan, a check, a deletion or an update
  runs or is open.
- Before a scan, when `wsl.stopped` is `ask` and `wsl.scan` is `selected`,
  each selected distro the store last saw as Stopped gets a native prompt
  ("Start <distro> to scan it?"). Declined distros are left out of the scan;
  `allow_start` is set only when the user answered yes.

- Performance: after each `model::load`, and on entering the page, `model::performance::load` reads the history of every scanned environment on the
  background executor (`Store::history`, `core::history::history`), for the page and for the Overview. One that cannot be read is named and hides no other. Every label and
  judgement comes from the core; the model places them and words the rest: the rows by kind, the lines of an opened value (its days with what changed between them), the bars of a
  chart, and the Overview's one row and its answer, which go by the newest values; only times answer whether performance regressed. Nothing on the page starts anything.

Views: Overview (what asks for something, the environments, the recent changes and, folded, the
brief's questions with their answers), Inventory (a virtualized `uniform_list`, so
only the visible rows are built), Changes, Health, Repositories (the registered ones, and one of them opened with its findings,
the labelled updates of its packages, and its projects and packages in a `uniform_list` too; in a low window the page
scrolls and that list keeps a fixed height), Performance (what changed enough to be named, the values of past scans by kind with small bars, and one of them opened with its chart, its sentences and a `uniform_list` of its days),
Updates (the labelled update groups, the open
one with its evidence from `updates::explanation`), Actions (the plan grouped as `steward
plan` lists it, each row with its policy decision and the authorization that covers it,
the running or last action, the doubtful actions and the action history as runs with a state
filter), Policies (read-only: the file, its error, the rules in precedence order with the actions
each decides, the precedence and the default level; then `authorizations.json`, its error, and
each authorization with its state, its text and the plan's actions in its scope, covered or why
not, `model::authorization_lines`) and Settings with its eight sections, plus an empty state when
there is no database. The Overview lists what is prepared for approval; "Actions awaiting
approval?" counts it per environment (`model::awaiting`), says how many of those an authorization
covers, and names open and interrupted actions (`model::action_notes`). The environment selector
in the header ("All environments", the host, then the WSL distributions) filters
every page. Searching switches to Inventory.

Findings, components, environments, a repository's projects and packages, the online check's list and an action's disclosure open as
dialogs over the page. `Root::dialog_open` says whether one is open: from `Root::dialog`, from
`Root::review` (an action's id) and from the check's state, so the guards on what may run read the
same state as before. The keyboard focus moves into a dialog or an open select, stays there and
returns to where it was (`follow_dialog`, `focus_step`); each control keeps one focus handle for
its element id.

Looks: `theme::Palette` is the one place colors, radii and row padding come from. It is worked out
from a theme's nine colors (`theme::protect`, then `Palette::of`), as a GPUI global set when the
settings or the system's mode change. `protect` moves a text color towards white or black until it
has 4.5 to 1 on every surface text is drawn on (7 to 1 with more contrast), and puts back a
background that is too close to the text. Sizes are in rems, and the text size of the settings is
the rem, so everything grows together; the layout steps (narrower sidebar, then the menu in its
place) follow the window's width in rems. GPUI has no letter spacing, so `ui::Spaced` draws
headings glyph by glyph. The lookout (`art/lookout.svg`) is drawn as an image in the theme's
colors, because GPUI darkens faint alpha in one-color drawings.

The chart on Performance is a row of boxes from zero, at most the newest 60 days: filled ones are compared with the newest, outlined ones are not, and × is a day without a value.
Its accessible name says the same, and the list under it has every day.

Accessibility: each control is focusable, in Tab order, with an AccessKit
role and a unique accessible name ("Section Inventory", "Environment
wsl:Ubuntu-26.04", "Theme Dark", "Use theme Nord", "Mark tools.multiple_installations as
expected (host)", "Repository shop", "Mark project.node as expected (shop)", "Update npm vue 3.5.1 in shop, docs",
"Review action <id>", "Approve and run action <id>", "History state Open").
Sections are tabs, short choices are radio buttons, longer ones are combo boxes with a list,
toggles are switches, what opens in place can be expanded and collapsed, and the text fields
expose their value. The inventory is one stop of the Tab key with the arrow keys inside it.
Text without a role does not reach a screen reader; on Performance the sentences have one (`texts`).
GPUI 0.3.0 has no way to mark a dialog as modal or a control as disabled: an unavailable control
says why in its description.
`crates/steward-gui/tests/ui-automation.ps1` drives them on Windows
(`docs/TESTING.md`).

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
| `origins.choco` | `choco source list --limit-output` | – | – | – |
| `packages.winget` | never run; `unavailable` with the reason (or "winget not found") | – | – | – |
| `candidates.apt` | – | – | `apt-get -s` simulation + list file dates, when dpkg listed packages | same |
| `origins.apt` | – | – | `apt-cache policy`, when dpkg listed packages | same |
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

`ScanReport::tool_search` keeps which installs are in a folder of PATH (`on_path`) and the names of tools with a
candidate that did not answer (`no_answer`). It is `None` when the locate step failed.

`install_hint` (nvm, fnm, volta, asdf, mise, pyenv, sdkman, rustup, cargo,
homebrew, scoop, chocolatey, winget, app-execution-alias, snap,
system-package) is inferred from the path only and always shown as inferred.

### Language packages (`langpkg.rs`)

Globally installed language packages are listed by the managers the tools
probe confirmed, in every environment (Windows, macOS, Linux, WSL).
`langpkg::list` runs one npm, pipx or uv install's listing with the same command, script and
parser, for the checks before and after a maintenance action. Each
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
| `packages.go` | the first `go` | `go env -json GOBIN GOPATH GOROOT GOPRIVATE GONOPROXY`, then `go version -m <dir>` | `go:<binary path>` |
| `packages.rustup` | the first `rustup` | `rustup toolchain list -v`, then `<toolchain>/bin/rustc --version` | `rustup:<toolchain>` |

- A package gets its ecosystem only when nothing says it came from elsewhere
  than the public registry, because an online check sends names by ecosystem.
  No ecosystem: npm packages whose `resolved` is not on `registry.npmjs.org`;
  pnpm packages unless `resolved` is there (pnpm 12 leaves it out and lists
  local, tarball and registry packages alike, so none of them is asked about);
  cargo crates with a path or git source; editable pip installs; uv tools and
  pipx applications asked for by path or URL, or with another index; Go modules
  without a checksum on their `mod` line (built from a local checkout) or
  matching `GOPRIVATE` or `GONOPROXY`.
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
- `origins.choco` runs `choco source list --limit-output`, which reads
  Chocolatey's configuration (no socket from its process tree in two runs,
  identical output with dead proxies, 2026-12-17). When any source besides the
  community repository is configured, disabled ones included, Chocolatey packages
  get no `ecosystem`: Chocolatey does not record where a package came from. The
  detail counts the other sources and never names them. Until a scan has this
  capability, `steward check` does not ask about Chocolatey packages.
- `packages.winget` never runs winget. Measured on 2026-12-16, `winget list`
  refreshes its source index over the network when the index is older than
  15 minutes, so the capability is `unavailable` with that reason: it was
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

### Distribution packages (`origins.apt`)

Says which dpkg packages are the distribution's own. The others (a vendor's
archive, a PPA, a local `.deb`) get no `ecosystem`: the distribution's
security advisories do not cover them, and an online check must not send their
names.

- Runs next to `candidates.apt`: `apt-cache policy`, then `apt-cache policy`
  with every package `dpkg-query` names, in one script with both binary caches
  set empty. Offline: identical output under `unshare -rn` on Ubuntu 26.04.
- An archive is the distribution's when its `o=` (origin) starts with `Ubuntu`
  or `Debian`. A package is when one of those archives has the installed
  version, or when no archive has it any more (an update replaced it) and every
  archive with another version is the distribution's.
- The detail counts them and names the others. Without `apt-get`, or when the
  output is not recognized, dpkg packages keep their ecosystem but
  `steward check` does not ask about them.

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
| `packages.dpkg` | `deb`; none for packages that are not the distribution's | source package | source version, when it differs from the binary version | `debian` |
| `packages.rpm` | `rpm` | name | – | `rpm` (version printed with the epoch when there is one) |
| `packages.pacman`, `.flatpak`, `.snap` | `pacman`, `flatpak`, `snap` | name or app id | – | none yet |
| `packages.npm`, `.pnpm` | `npm`; none for linked packages and other registries | package name | – | `semver` |
| `packages.cargo` | `crates.io` for registry crates; none for path and git installs | crate name | – | `semver` |
| `packages.pip`, `.pipx`, `.uv` | `pypi`; none for editable installs, paths and URLs | PEP 503 normalized name | – | `pep440` |
| `packages.go` | `go`; none for local builds and private modules | main module path; for Go distribution binaries (no module) the package path, such as `cmd/go` | – | `go` for module versions; `dotted` with the Go version for distribution binaries |
| `packages.rustup` | `rustup` | toolchain name | – | `semver` |
| `packages.choco` | `chocolatey`; none when another source is configured | package name | – | `dotted` |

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
findings as JSON text), `components` (`PRIMARY KEY (scan_id, key)`,
`ON DELETE CASCADE`), `expected_findings`, `evidence`, `failed_attempts`, `action_history`, `repository_readings`,
`expected_repository_findings`, `config_snapshots` and `scan_history`. Migrations are an ordered SQL list tracked with
`PRAGMA user_version`, one transaction each; a database with a newer version
is refused. WAL journal, foreign keys on, deleted content overwritten
(`secure_delete`), 5 s busy timeout, parameterized SQL only.

| Version | Change |
|---|---|
| 1 | Phase 1 tables. |
| 2 | `components` gains `ecosystem`, `package_id`, `package_version` and `scheme`. Existing rows are filled from their source; Debian source packages and macOS bundle ids were not recorded in v1 and stay empty until the next scan. A stored scheme this steward does not know reads as none. |
| 3 | `components` gains `candidate_version`, `candidate_origin` and `candidate_as_of`. No backfill; a component has a candidate only when `candidate_version` is set. |
| 4 | New table `expected_findings (environment_id, finding_id, items, created_at)`, primary key `(environment_id, finding_id)`, deleted with its environment. `items` is the finding's items, sorted, as a JSON array. |
| 5 | New table `evidence`: one row per question (`url`, `ecosystem`, `package`, `version`, unique together) with `source`, `kind`, `facts` (JSON), `text`, `http_status`, `content_sha256`, `etag`, `last_modified`, `retrieved_at` and `expires_at`. Not tied to an environment: it says nothing about where a package is installed. `scans` gains `origins_known`: 0 for scans made before private packages lost their public ecosystem, which `steward check` refuses. |
| 6 | Empties `evidence`: registry answers now also hold the project's repository, and a 304 would have kept stored ones without it. |
| 7 | Deletes the `evidence` rows of endoflife.date, which now also say when a release line started. The facts of the other sources did not change, so their answers stay. |
| 8 | New table `failed_attempts`: one row per question of a check that got no answer (`url`, `ecosystem`, `package`, `version`, the primary key) with `source`, `why` (cleaned, at most 500 bytes), `failed_at` and `asked` (whether the request was sent). A later failure replaces the row, an answer to the question deletes it, and it is deleted 90 days after it failed. |
| 9 | New table `action_history`: one row per step of a maintenance action (`action_id`, `state` checked against `approved`, `cancelled`, `refused`, `started`, `verified`, `failed`, `interrupted`, `at`, `machine`, `environment`, `key`, `manager`, `package`, `installed`, `target`, `argv` as JSON, `exit_code`, `duration_ms`, `detail` cleaned and at most 500 bytes), indexed by `action_id`. Append-only: triggers refuse `UPDATE`, `DELETE` and an insert onto an existing id (which `INSERT OR REPLACE` would otherwise turn into a silent delete). No foreign key, never pruned; `steward data delete` removes it with the file. |
| 10 | New table `repository_readings (environment, path, read_at, report)`, primary key `(environment, path)`: the last reading of each registered repository, `report` as JSON (`steward_core::repo::Reading`). Replaced by the next reading, deleted when no entry of `repositories.json` allows it any more. |
| 11 | Deletes the `evidence` rows of npm, crates.io, PyPI, the Go module proxy and Chocolatey, whose facts now hold up to 1,000 releases and say when older ones were left out, and all `repository_readings`, which now hold the npm scopes of the own packages and say which folders a lock file also covers. No table changes. |
| 12 | `scans` gains `tool_search` (JSON, `ScanReport::tool_search`), NULL for older scans: which tools are on PATH and which did not answer. New table `expected_repository_findings (environment, path, finding_id, items, created_at)`, primary key `(environment, path, finding_id)`, with a foreign key to `repository_readings` that deletes the marks with the reading. A new reading therefore updates its row instead of replacing it. The readings of an earlier steward stay, without `demands`. |
| 13 | New table `config_snapshots (id, environment, path, taken_at, format, text, filter)`, indexed by `(environment, path, id)`: the snapshots of registered configuration files, `text` without what looked like a secret, `format` as JSON (`config::Format`), `filter` the filter it went through. The oldest over the limit are deleted when one is stored. |
| 14 | New table `scan_history (id, environment_id, scan_id, started_at, day, sample)`, indexed by `(environment_id, day, id, scan_id)`, so that thinning reads only the rows it deletes: what is kept of each scan, `sample` as JSON (`history::Sample`), `day` the UTC day. No foreign key, since deleting scans must not reach it. A row stays while its scan does; then only the last one of each day does, for the newest 1,825 days of an environment. The migration fills it from the stored scans (`fill_history`), without steward's version, hardware and registration, which they do not say, and leaves out one that is damaged. It reads them before its transaction, since SQLite writes nothing more in one that met a damaged page, and starts again when a scan was stored meanwhile. |
| 15 | No change of a table. Stored readings can name managers an earlier steward cannot read, which now refuses the file. A reading without `reader` was made before that and counts as outdated (`Reading::outdated`) |
| 16 | No change of a table, for the same reason: stored readings can name GitHub Actions and Docker |
| 17 | No change of a table, for the same reason: stored answers can say what a crate asks of others and how far a search for release notes went |

## Environments

- Host: `<machine>:host`.
- WSL: `<machine>:wsl:<distro>`; attributes hold state, WSL version, default
  flag, Docker Desktop flag and the Lxss GUID.
- steward running inside WSL reports its own distro as a `wsl` environment
  (machine id from the distro's `/etc/machine-id`) and marks WSL enumeration
  unsupported.
