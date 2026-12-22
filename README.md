# steward

Local-first personal software maintenance and workstation intelligence for
Windows, macOS, Linux and WSL, written in Rust.

steward answers "what is installed on this machine, where did it come from,
and what changed since last time?" It runs locally, stores its history in a
local SQLite file and needs no account or LLM. It uses the network only when
you run `steward check`, which shows what it sends first, or `steward update`,
or press Check online, Check for updates or Install in the window. An action you
approve with `steward apply`, or with Approve and run in the window, runs a package manager,
which contacts its registry.

## Status

Phase 1 (foundation) is on `development`, not yet released to `main`: a
**read-only** discovery CLI with local history and scan-to-scan change
detection. Phase 2 is in progress and adds a desktop window, `steward-gui`,
over the same data (see [Desktop window](#desktop-window)) and an online
check for newer versions and security advisories (see
[Online check](#online-check)). Nothing updates or removes anything, except that
steward can replace itself with a newer steward, signed with its key, after you
said yes ([Updating steward](#updating-steward)). Phase 3 has started: `steward plan`
prepares updates with their exact commands, under your policies, and runs nothing
([Planning updates](#planning-updates)); `steward apply` runs one npm, pipx or uv update
prepared for approval after your yes, and records it in an append-only history
([Running an action](#running-an-action)); `steward maintain` runs, after one yes for the list,
the prepared actions a standing authorization you created covers
([Standing authorizations](#standing-authorizations)); the window shows the same actions,
policies, authorizations and history, and runs an action the same way
([Desktop window](#desktop-window)). See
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
  each with the date of the list it comes from. Packages from a vendor's
  archive or a local file are told apart from the distribution's own.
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

Builds with Rust 1.100.1, pinned in `rust-toolchain.toml`; rustup installs it
on first use.
`cargo build --release` also builds the desktop window, which needs the
platform tools listed under [Desktop window](#desktop-window); to build only
the CLI, use `cargo build --release -p steward-cli`.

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
./target/release/steward check --dry-run            # what an online check would send
./target/release/steward check                      # ask about newer versions and advisories
./target/release/steward updates                    # which updates to install, from the stored answers
./target/release/steward explain node               # why, with every source
./target/release/steward plan                       # the commands that install them; runs nothing
./target/release/steward apply 1a2b3c4d5e6f         # run one prepared action after your yes
./target/release/steward history                    # every approval, start and result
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

### Install

Download from the repository's Releases page, or with `gh release download vX.Y.Z --repo
gabaeba/steward --pattern <name>`. Each installer holds the desktop window and the `steward`
command line beside it:

- Windows x64: `steward_X.Y.Z_x64-setup.exe` (installs for the current user, without
  administrator rights) or `steward_X.Y.Z_x64_en-US.msi` (installs in Program Files). Both add
  the install folder to your user `PATH`, so `steward` runs from a new terminal, and
  uninstalling takes it out again.
- Linux x86_64: `steward_X.Y.Z_amd64.deb` (`sudo apt install ./steward_X.Y.Z_amd64.deb` puts
  `steward` and `steward-gui` in `/usr/bin` with a menu entry), or
  `steward_X.Y.Z_amd64.AppImage`, which runs without installing (the window needs the system's
  Vulkan loader, `libvulkan1`, which desktop distributions have).
- macOS on Apple silicon: `steward_X.Y.Z_aarch64.dmg` (drag `steward.app` to Applications;
  the command line is `steward.app/Contents/MacOS/steward`), or the same app as
  `steward_X.Y.Z_aarch64.app.tar.gz`.

For the command line alone there are archives: Windows x86_64 (`.zip`), Linux x86_64 and arm64
(`.tar.gz`, arm64 without the window) and macOS on Apple silicon (`.tar.gz`). The Linux
programs need glibc 2.39 or newer. Nothing is signed by a publisher (the macOS app only ad hoc),
so Windows SmartScreen and macOS Gatekeeper ask before the first start of a file a browser
downloaded; see [docs/RELEASING.md](docs/RELEASING.md), "Getting a release".

## Online check

`steward check` asks public sources about the packages of the latest scan. With
`steward update` it is the only command that uses the network, it needs no
account, and it runs only when you start it.

```sh
./target/release/steward check --dry-run                  # list every host, name and version; contact nothing
./target/release/steward check                            # print the same list and ask before sending it
./target/release/steward check --yes                      # send it without asking (scripts, --json without a terminal)
./target/release/steward check --env host --env wsl:Ubuntu-24.04
./target/release/steward check --refresh                  # ask again before the stored answers expire
```

| Source | Asked about |
|---|---|
| npm registry, crates.io index, PyPI, Go module proxy | newest version, its release date, yanked or deprecated releases |
| Chocolatey community repository | newest version and its release date; one package every 6 seconds |
| Node.js release index, Go release list, [endoflife.date](https://endoflife.date) | newest releases of the installed runtimes (Node.js, Go, Python, Java, Rust) and how long those, .NET and the operating system are supported; whole public lists, so no name is sent |
| [OSV.dev](https://osv.dev) | security advisories for npm, crates.io, PyPI and Go packages, for Go itself and for Ubuntu and Debian packages |
| GitHub releases | release notes of newer versions, from repositories the registries name; at most 30 requests per check |
| steward's own releases (github.com) | whether a newer steward exists; one public file, so no name is sent (like every request, its User-Agent names steward's version) |

For each package it reports a newer version, the advisories listed for the
installed version and which of them the newer version fixes. For apt packages
the newer version comes from the scan. Runtimes are compared within their release
line (Node.js 24, Python 3.13), and the newest later line is named apart.
Runtimes the distribution installed are left to its packages. What to do about
it is the next section.
When a source does not answer, or none covers a package, it says "insufficient
information". No advisory listed is not proof that there is none.

Package names and versions go to the source of their ecosystem, and nothing
else does: no host name, user name or machine id. Names stay here when the
package manager says they did not come from its public registry (linked,
editable and local installs, `GOPRIVATE` modules, Debian packages that are not
the distribution's, Chocolatey packages when another source is configured). It cannot say so for every
private package, so read the dry run first and list those names in
`check.exclude` (see [Settings](#settings)). Answers are stored in the
database and reused for an hour, or a day for Chocolatey, endoflife.date and
GitHub. A repository has to be in the printed list before it is asked, so most
release notes arrive with the second check. [docs/SECURITY.md](docs/SECURITY.md) has the
full rules.

## Should I update?

`steward updates` answers from the latest scan and the stored answers. It contacts
nothing, so run `steward check` first.

```sh
./target/release/steward updates --env host --env wsl:Ubuntu-24.04
./target/release/steward explain "@openai/codex"          # a name, a package name, or a key from --json
```

Every update gets one of seven labels, by fixed rules
([ADR-021](docs/DECISIONS.md)) over version numbers, dates, advisories and flags:

| Label | When |
|---|---|
| Security update recommended | it fixes a listed advisory, or its vendor marks it as a security release; no waiting period |
| Manual migration required | the installed release line is past its end of support and has no newer release |
| Safe to update | none of the other labels applies |
| Update with caution | a new major version (also 0.x to 0.y), a pre-release, or a new release line of a runtime |
| Wait for further validation | released less than 7 days ago, or a runtime's release line that started less than 30 days ago |
| Skip this release | its source withdrew it, or an advisory covers it that does not cover the installed version (with caution, if it also fixes others) |
| Insufficient information | its versions, release date or advisories are not known |

`steward explain` lists the reasons, each with the stored answers it rests on, their
age, and whether they are a fact, a vendor's claim or a community report. Release notes
are linked for you to read; their text never decides anything. Answers older than 7
days are not used. When a check could not renew an answer of the last 7 days, the
label still uses it. `steward updates` names the source and the day; `steward explain`
and `--json` also say why, and whether the request was sent at all. "Safe to update"
means that nothing listed speaks against it. It is not proof that nothing will.

What it cannot judge: Chocolatey packages, Python, Java, Rust and .NET have no
advisory source, so their updates stay "Insufficient information". A Python, Java
or .NET release line that has ended still reads "Manual migration required". An
update from Ubuntu's or Debian's own archive can be safe although apt gives no
release date; the explanation says so. None of these updates is ever installed.

## Planning updates

`steward plan` turns the labelled updates into actions, each with the exact command that
installs the version its label judged. It contacts nothing, writes nothing and runs nothing:
you run a recommended command yourself, and `steward apply` runs one prepared for approval
([Running an action](#running-an-action)).

```sh
steward plan --env host --env wsl:Ubuntu-26.04     # actions by status, then what is left out
steward plan 1a2b3c4d5e6f                          # everything about one action, by its id
steward policy path                                # where policies.json is, and whether it exists
steward policy show                                # its rules, the most specific first
steward authorization show                         # standing authorizations and what each covers
```

An action shows its command, where to run it and with which rights, what must still be true
before it runs, what it contacts (the registry the manager is configured for, which steward
does not read), that it runs code from the package, how its result is checked, the rollback
(a reinstall of the installed version when the registry still offers it, or none) and its
timeout. Its id changes when the command, the installed or the target version changes.
After a verified update the plan also lists its reinstall: an action of its own, with its own
id, that installs the version the update replaced.

Planned: npm and pnpm globals, pipx applications, uv tools, stable rustup toolchains,
`cargo install` crates, pip user packages, apt packages and Chocolatey packages. Runtimes, Go
binaries, apps and the operating system have no action type and are only counted.

Restrictions no policy lifts: "Skip this release", "Insufficient information" and "Manual
migration required" are refused; "Wait for further validation" is not proposed until its
waiting period has passed; a name or version that fails its ecosystem's character check or
starts with `-` is refused; Docker Desktop's distros are never touched; kernel, driver and
firmware packages (`linux-image-*`, `linux-headers-*`, `linux-modules*`, `linux-generic*`,
`linux-firmware*`, `nvidia-*`, Chocolatey ids with `driver`) are refused; an action in a
distro that was not running at the last scan says that the distro must be running, and steward
never starts it for an action; apt, Chocolatey and an npm under `/usr/` need root or
administrator rights, which steward never asks for, so you run those yourself.

### Policies

`policies.json` sits beside the settings file. Without it every action gets Level 1. Unlike
the settings it is read strictly: an unknown field, manager or value makes `steward plan` stop
and name the file, because an ignored restriction would allow more than you meant. Scans,
checks and labels keep working.

```json
{
  "rules": [
    { "manager": "npm", "level": 2 },
    { "environment": "wsl:Ubuntu-26.04", "block": "work machine: updates go through IT" },
    { "environment": "wsl:Ubuntu-26.04", "manager": "npm", "level": 2 },
    { "manager": "pipx", "package": "black", "level": 0 }
  ]
}
```

A rule may name an `environment` (`host` or `wsl:<distro>`), a `manager` (`npm`, `pipx`, `uv`,
`rustup`, `cargo`, `pip`, `pnpm`, `apt`, `choco`) and a `package` (only with its manager), and
gives exactly one of `level` or `block` (with its reason):

| Level | What `steward plan` does |
|---|---|
| 0 | observe only: the action is counted, not listed |
| 1 | recommend it: run the command yourself (the default) |
| 2 | prepare it for approval: `steward apply` runs it after your yes; steward never runs rustup, apt, Chocolatey, cargo, pip or pnpm |

`"level": 3` is refused: Level 3 is a standing authorization instead
([Standing authorizations](#standing-authorizations)). A rule overrides another only when it names
everything the other names, with the same values, and more. Of the rules that match an action
and are not overridden, a block beats a level and the lower level beats the higher, so the
order of the file never matters. In the example, the block for the distro beats the npm rule
for every environment, and the third rule, which names both, lifts it for npm there.

## Running an action

```sh
steward apply 1a2b3c4d5e6f --env wsl:Ubuntu-26.04   # shows everything, asks, runs, checks, scans
steward apply 1a2b3c4d5e6f --yes                    # without asking (needed without a terminal, and with --json)
steward history                                     # the action history, oldest first
steward history --json
```

`steward apply` runs one action from `steward plan` (same `--env` and default) whose status is
"prepared for approval": Level 2, an npm, pipx or uv package that needs no administrator or
root rights, in the environment steward runs in (the Windows host, a Linux or macOS host, or the
distro when steward runs inside WSL) or, from Windows, in a running WSL distro. Anything else
it refuses with the reason. It also refuses when the answers behind the action are older than
24 hours (run `steward check` first). It shows everything `steward plan ID` shows, then asks
`Run this action now? [y/N]`; without a terminal, and with `--json`, it runs nothing unless you
pass `--yes`.

After a yes it:

1. makes the plan again and runs nothing unless the same action is still prepared, on fresh
   answers (a question can stay open for days);
2. takes the action lock in steward's data directory (one action at a time per data directory;
   scans and checks keep working), and refuses while an earlier interrupted command recorded in
   this database may still run;
3. checks that a WSL distro is listed and running (it never starts one), that
   `/usr/bin/timeout` exists in a distro and on Linux, that a command on Linux, macOS or in a
   distro would not run as root, and that the manager's own listing still shows the installed
   version;
4. runs the exact command by absolute path, as separate arguments, never through a shell, with
   stdin closed and the manager's timeout (10 minutes). Its output is shown as it comes, each
   line cleaned, and never stored;
5. checks the listing again: the action is verified only when the command exited 0 and the
   listing shows the new version;
6. scans the environment it changed and shows the changes; a distro only if it is still
   running, since scanning a stopped one would start it.

Ctrl+C cancels until the command starts; once it runs, only its timeout stops it. steward's
own checks and the scan after run apart from the terminal's Ctrl+C too. The history
keeps every approval, start and result with its exit code, duration and, on failure, the
manager's first error line; it is append-only and never pruned. A verified update offers its
reinstall in the plan, which you approve on its own id.

## Standing authorizations

A standing authorization (Level 3) lets `steward maintain` run, after one yes for the whole
list instead of one per action, the actions a policy already prepared for approval in its
scope. Policies still decide what may be prepared; an authorization only removes the
per-action question. steward runs nothing by itself: there is no schedule yet.

```sh
steward authorization add --manager npm --package semver         # shows what it grants, then asks
steward authorization add --env wsl:Ubuntu-26.04 --manager uv --label safe-to-update \
    --label security-update-recommended --days 7 --yes
steward authorization show                                       # each one, its state and what it covers
steward authorization revoke 3f2a1b0c9d8e                        # takes it away, without asking
steward authorization path
steward maintain --dry-run                                       # what would run, every disclosure, what each covers
steward maintain                                                 # lists, asks "Run these N actions now?", runs them
```

An authorization names one environment (`--env`, default the one steward runs in), one manager
steward runs (npm, pipx or uv), optionally one package, the labels it allows (Safe to update by
default, Security update recommended when you add it; Update with caution is never allowed) and
how long it lasts (`--days`, 1 to 90, default 30). It always allows at most a minor-version
jump: no new major version (for 0.x, a new minor counts as one), no pre-release, never a
downgrade, never a reinstall, and never an update it ran and verified before while the latest
scan still shows the old version (undone, or not scanned since). `steward authorization add` shows what it grants and asks
"Create this authorization?" (or needs `--yes`); `revoke` takes it away without asking.

They live in `authorizations.json` beside the settings file, read as strictly as
`policies.json`: an invalid file makes `steward plan`, `apply` and `maintain` stop and name
the file and the entry. You can also edit it by hand:

```json
{
  "authorizations": [
    {
      "id": "3f2a1b0c9d8e",
      "created": "2026-12-19T10:00:00Z",
      "expires": "2027-01-18T10:00:00Z",
      "environment": "host",
      "manager": "npm",
      "package": "semver",
      "labels": ["safe_to_update"]
    }
  ]
}
```

`steward plan` marks each covered action `authorized by <id>`, and its disclosure names the
authorization. `steward maintain` (same `--env` and default as `steward plan`) lists every
covered action with its exact command and authorization, and the covered ones it will not run
and why (such as answers older than 24 hours). After one yes ("Run these N actions now?", or
`--yes`; never without a terminal or with `--json` unless you pass `--yes`) it runs them one
at a time, in plan order, exactly as `steward apply` runs one, after showing each one's
disclosure; the plan is made again before each and must still give the same command, covered by
the same authorization. It stops at the first action that does not end verified. Ctrl+C cancels
the current action until its command starts, and no further action starts. The history records
each approval as "authorized by <id> (<what it allows>); maintenance started on the terminal".
The desktop window shows the authorizations and what each covers on its Policies page, and the
covered actions on Actions, but never creates one or starts maintenance. `steward data delete`
keeps `authorizations.json` and says so.

## Updating steward

```sh
steward update                  # installed version, newest release and its notes; asks before installing
steward update --check          # only report
steward update --yes            # install without asking (needed without a terminal, and with --json)
steward update --json --check
```

`steward update` asks github.com, which redirects to
release-assets.githubusercontent.com, for one public file that names steward's
latest release. It sends no name; like every request, its User-Agent names
steward's version. It says whether a newer steward exists, with its notes, and
which release file would replace this copy. When
this copy can update itself it asks `Install steward X now? [y/N]`; on yes it
downloads that file from the same hosts, checks its signature against the key
built into steward, and only then installs it:

- the Windows setup runs on its own with a progress bar, closes a running
  window and replaces steward; your data in the install folder stays, and a
  desktop shortcut you removed stays removed;
- the MSI runs through Windows Installer, which asks for administrator rights
  (steward itself never does) and does not start steward again;
- before either of those, `steward update` says that a running steward window
  will be closed and that other running steward commands must end first;
- an AppImage, the macOS app and the archives replace their own files in place;
  run steward again afterwards. An archive keeps the old files as `<name>.old`
  until the next update.

A `.deb` install gets the download address and
`sudo apt install ./steward_X_amd64.deb` instead, and a copy built from source
or not installed from a release cannot update itself. Without a terminal, and
with `--json`, nothing is installed unless you pass `--yes`. The exit code is 0
when steward is up to date, when there is nothing to do, with `--check` once
the feed was read, when you said no and when the install started or finished.
It is not 0 when the feed could not be read, when the download, its check or the
install failed, and when there is an update this copy could install but steward
could not ask (no terminal, or `--json`) and `--yes` was not passed. Every file
must pass the
signature check first ([docs/SECURITY.md](docs/SECURITY.md), "Updates"); until
the release key is built in, every file is refused. `steward check` also says
when a newer steward exists, or that steward's feed could not be read.

In the window, Settings > About and app updates shows the running version and how it was
installed, and has Check for updates, which asks the same feed. When this copy can
update itself it offers Install steward X, which downloads, checks and installs
the release while the page shows how long it has been running, then starts the
new window (or lets the setup start it) and closes. While it installs, the
window does not close and says to wait for the update. Install waits while a scan,
an online check or a deletion runs, and those wait for the update. After an
online check that found a newer steward, the window's message says so.

## Desktop window

`steward-gui` shows the same local data as the CLI in one window. It reads the database
through the same library as the CLI and runs the same scan (Scan now). Its pages:

- Overview: what asks for something (findings, checks that failed, actions awaiting approval,
  updates that need attention, whether an online check ran), the environments with their disk
  use, inventory and scan age, and the versions the latest scan found changed. Each row opens
  what it is about. "No local warnings" shows only when every environment was scanned and every
  check ran. More answers from this scan has the longer answers: is the machine healthy, is
  anything urgent, which updates are worth installing or best left for now.
- Inventory, with search, a filter by kind and sorting by any column; an item opens everything
  known about it.
- Changes since the previous scan, and Health: open findings, the ones marked as expected and
  every volume. A finding opens with its evidence and Mark as expected, which Undo takes back.
- Updates, Actions and Policies, described below, and Settings.

The environment selector at the top filters every page: everything, this computer, or one WSL
distro. An environment's row on Overview opens its system, scans, volumes and what each check
found. In a narrow window the pages move into the menu at the top left.

Updates shows what `steward updates` and `steward explain` show: the updates of the selected
environments grouped by label, each with its first reason and versions, then the installed
release lines past their end of support, and under the open one every reason with its sources, the
dimensions, failed attempts, support dates, advisories, release notes and the
numbered sources. A label with low confidence has a dashed chip and a "low
confidence" tag. A release-notes link opens in the browser only when you click it,
and only for a `https://github.com/` address; every other address shows as
text. Check online, on Updates, and Preview online check, on Overview, are the window's only way
onto the network besides Settings > About and app updates (see
[Updating steward](#updating-steward)): they first show the full list of what the check would send, from the same plan as
`steward check --dry-run`, and sends nothing until you press Send this list
(Cancel sends nothing). While the settings file is invalid it checks nothing,
as `steward check` refuses to run then. With one environment selected it checks that one; with
All environments it checks every environment with a usable scan and names the
ones it leaves out. Stop check ends it between requests. Afterwards a line on
Updates and Overview says how many security updates, manual migrations and ended
release lines of the checked environments need attention, worked out again from the
current data after each scan or settings change, and with Settings > Notifications on (the default)
one grouped system notification says the same; it is shown only when something
needs attention, and a click on it opens Updates. Windows and Linux show it;
macOS shows none until steward has an app bundle.

Actions shows what `steward plan` shows for the selected environments, grouped the same way, each
action with its command (or why there is none) and its policy decision. Review opens everything
`steward plan ID` prints; under an action prepared for approval, Approve and run is your yes to
exactly that command, and runs it as `steward apply` does after a yes: the plan is made again
first and nothing runs if it changed, then the same checks, the command with its timeout, the
check of the new version and a scan of that environment. Its output shows as it comes (the last
200 lines, never stored) with the elapsed seconds; Cancel works until the command starts, and
afterwards the window says when its timeout ends it. While an action runs the window does not
close and starts nothing else, and an action does not start while a scan, an online check, a
deletion or an update runs or is open. The action history below lists every run, newest first,
filtered by state, and Overview lists what is
prepared and names actions left open or interrupted; its "Actions awaiting approval?" says how
many of the prepared ones an authorization covers.
Policies shows `policies.json` as steward reads it, or why it is invalid: the rules, most
specific first, and the actions each decides; then `authorizations.json`: each standing
authorization with its state and the actions it covers, or why not. Each covered action on
Actions names its authorization. The window never writes either file and never starts
`steward maintain`; edit them (or use `steward authorization`), and Actions and Policies read
them again when you open them.

```sh
cargo run --release -p steward-gui
./target/release/steward-gui --db steward.db --config config.json   # same flags and variables as the CLI
./target/release/steward-gui --display 1 --no-activate              # second display, without taking focus
```

`--display N` opens the window on display N of the platform's list (0 is the
first; an index that does not exist is ignored with a warning).
`--no-activate` opens it without taking keyboard focus. Ctrl+K moves to the
search field; Tab and Shift+Tab move between controls, and Enter or Space
activates the focused one. The arrow keys move through the inventory and an open
list of choices, and scroll the page otherwise. Escape closes an open list or
dialog, or clears the search.

### Themes

Settings > Appearance has a light, a dark and a system mode, with a theme of its own for light and
for dark: Lookout, Catppuccin Latte, Rosé Pine Dawn and High contrast; Lookout Night, Catppuccin
Mocha, Nord, Dracula, Tokyo Night, Gruvbox Dark, Rosé Pine and High contrast dark. Built-in themes
never change: changing a color makes a copy, which you can name, change further, duplicate, export
to a file, import on another computer and delete. Text colors that would be hard to read on the
theme's own backgrounds are adjusted on screen, and the page says which; the theme keeps the
colors you chose. The page also sets the interface font, the text size, the height of rows, the
corners, more contrast and reduced motion. Everything shows at once and is saved with the
settings.

Building it needs, per platform (GPUI 0.3.0, ADR-012):

- Windows: Visual Studio Build Tools with "Desktop development with C++" and
  a Windows SDK.
- macOS: full Xcode, for the `metal` shader compiler (`xcrun --sdk macosx
  metal --version` should print a version). Without it, build with
  `--features runtime_shaders`, which compiles the shaders when the window
  opens.
- Linux: the build and runtime libraries from
  <https://gpui.rs/docs/platforms/linux/> and a Vulkan driver for your GPU.
  Debian or Ubuntu:

  ```bash
  sudo apt install build-essential pkg-config libfontconfig-dev libwayland-dev libxkbcommon-dev libxcb1-dev libxkbcommon-x11-dev libvulkan1 mesa-vulkan-drivers
  ```

  Fedora:

  ```bash
  sudo dnf install gcc gcc-c++ pkgconf-pkg-config fontconfig-devel wayland-devel libxkbcommon-devel libxcb-devel libxkbcommon-x11-devel vulkan-loader mesa-vulkan-drivers
  ```

  Arch:

  ```bash
  sudo pacman -S --needed base-devel pkgconf fontconfig wayland libxkbcommon libxcb libxkbcommon-x11 vulkan-icd-loader
  ```

  NVIDIA's proprietary driver ships its own Vulkan driver; skip
  `mesa-vulkan-drivers` there. GPUI uses Wayland when `WAYLAND_DISPLAY` is
  set and X11 otherwise.

## Settings

steward reads an optional JSON settings file; the desktop window edits it
(Settings) and saves each change right away. `steward config path` prints where it is and whether it exists, and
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
  "appearance": {
    "light_theme": "Lookout",
    "dark_theme": "Catppuccin Mocha",
    "custom_themes": [],
    "increase_contrast": false,
    "font": null,
    "text_size": 15,
    "rows": "default",
    "corners": "subtle",
    "reduce_motion": false
  },
  "open_on": "all",
  "last_environment": null,
  "scan_on_launch": false,
  "wsl": { "scan": "none", "distros": [], "stopped": "skip" },
  "history": { "scans_per_environment": 50 },
  "check": { "disabled_sources": [], "exclude": [] },
  "updates": { "wait_days": 7, "new_runtime_line_wait_days": 30 },
  "notifications": { "enabled": true }
}
```

- `wsl.scan`: which distros `steward scan` scans without `--wsl` or
  `--all-running-wsl`: `none`, `all_running` (as `--all-running-wsl`) or
  `selected` (each name in `wsl.distros`, as `--wsl`). Flags on the command
  line replace this choice.
- `wsl.stopped`: `skip` or `ask`. Neither starts a stopped distro by itself:
  with `ask` the window asks "Start <distro> to scan it?" before a scan, and
  the CLI, which never asks, skips it and says to pass `--allow-start`.
- `history.scans_per_environment`: scans kept per environment, 2 to 1000.
- `check.disabled_sources`: sources `steward check` never contacts: `npm`,
  `crates.io`, `pypi`, `go-proxy`, `chocolatey`, `nodejs`, `go-releases`,
  `endoflife`, `osv`, `github`, `steward` (steward's own latest release).
- `check.exclude`: package names it never sends, each an exact name or a
  prefix ending in `*`, such as `@your-company/*`.
- `updates.wait_days`: days after its release before `steward updates` calls an
  update safe, 0 to 365. `updates.new_runtime_line_wait_days`: the same for a new
  release line of a runtime (Node.js 26, Python 3.15), from the day the line
  started. Security updates do not wait.
- `notifications.enabled`: whether the window shows a system notification after
  a check that finds something needing attention (at most one per check).
- `theme` is `system`, `light` or `dark`; `appearance` names the theme of each mode, holds the
  custom themes and says how the window looks (`text_size` 13 to 20, `rows` `default` or
  `compact`, `corners` `square`, `subtle` or `round`). A value in `appearance` that cannot be used
  does not make the file invalid: its default applies and Settings > Appearance says which one,
  and a custom theme that cannot be read stays in the file as it is.
- `theme`, `appearance`, `open_on` (`all`, `host` or `last`), `last_environment`,
  `scan_on_launch` and `notifications` are for the GUI; the CLI ignores them.
  The window's Settings have a control for every field.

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
`steward apply` keeps an empty `actions.lock` file in that same data folder, on every
platform, so that only one action runs at a time for that data folder.

A newer steward upgrades the database file the first time it opens it; an
older steward refuses a file a newer one has upgraded. The 50 most recent
scans per environment are kept (`history.scans_per_environment` in the
settings); the history of maintenance actions is never pruned. To export or
delete everything:

```sh
steward data export --output steward-export.json   # one JSON document; stdout without --output
steward data delete --yes
```

The export holds every environment with its retained scans (components,
findings, paths) and expected findings, the machine's hostname and hardware
summary, the stored answers of online checks with their failed attempts, and the
history of maintenance actions (`actions`). It refuses to overwrite a file unless
you pass `--force`. `data delete` deletes the action history with the database.
`data delete` leaves the settings file, `policies.json` and `authorizations.json` in place, and
says so for `authorizations.json`, which still lets `steward maintain` run what it covers. The
window's deletion also leaves both files. In the window, Settings >
Privacy and data has the same export (with a save dialog) and "Delete all
steward data", which asks to confirm and then deletes the database and the
settings file with its custom themes.

On Windows the window's first system notification registers it with Windows
under `HKCU\Software\Classes\AppUserModelId\steward.gui` (the name shown on the
notification). Both `data delete --yes` and "Delete all steward data" remove that
key when they delete the default database, and only when it names steward. Another
database (`--db`, `STEWARD_DB`) leaves the registry alone. GPUI registers the name only
once per run of the window, so after the window deleted the key its later notifications
may not show until steward is restarted; the delete message says so.

The database is a plain SQLite file you can open with any SQLite client.
Machine identity is stored only as a salted hash.

## Documentation

- [AGENTS.md](AGENTS.md): build, test, release and contribution rules
- [CHANGELOG.md](CHANGELOG.md)
- [docs/PRODUCT_BRIEF.md](docs/PRODUCT_BRIEF.md) (the product requirements)
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)
- [docs/SECURITY.md](docs/SECURITY.md)
- [docs/DECISIONS.md](docs/DECISIONS.md)
- [docs/TESTING.md](docs/TESTING.md)
- [docs/RELEASING.md](docs/RELEASING.md): branches, the release workflow and checklist

## Repository notes

`main` is the default branch and holds released versions; all development
happens on `development` and targets it (branch from it, open pull requests
against it). A release is a fast-forward push of `development` to `main`. The
release workflow tags `vX.Y.Z` itself and runs only on pushes to `main`, where
it tests and builds only a version it will publish. Details in
[docs/RELEASING.md](docs/RELEASING.md).

The repository is public since 2026-12-17 (ADR-027). Branch protection is
available but not set up.

No license has been chosen yet: the code is visible, but no right to reuse it
is granted.
