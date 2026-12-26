# Command line

`steward` scans, checks for updates and runs them, as the window does. Standing
authorizations are only here, and themes are only in the window. Both use the same
data and settings.

| System | Where `steward` is |
|---|---|
| Windows setup and MSI | On your `PATH`; open a new terminal after installing |
| `.deb` | `/usr/bin/steward` |
| macOS app | `/Applications/steward.app/Contents/MacOS/steward` |
| Archives | In the unpacked folder |

`steward --help` lists the commands and `steward <command> --help` explains one.

| Command | What it does | Network |
|---|---|---|
| `scan` | Scans this computer | No |
| `environments` | Lists the host and the WSL distros | No |
| `inventory` | Shows what the latest scan found | No |
| `changes` | Compares the latest scan with the previous one | No |
| `health` | Shows problems from the latest scan, and with `--repo` what a registered repository asks for and the scan did not find | No |
| `performance` | Shows how scan times, free disk space and installed counts changed over time | No |
| `capabilities` | Shows what each part of the scan could and could not do | No |
| `check` | Asks about newer versions and security advisories | Yes |
| `updates`, `explain` | Label the updates and give the reasons. `explain --to` says what a step to a newer version means for a repository | No |
| `plan` | Shows the exact command of each update | No |
| `apply`, `maintain` | Run updates you approve | The package manager's |
| `history` | Shows every approval, start and result | No |
| `policy`, `authorization` | Show what may be prepared, and approve routine updates in advance | No |
| `update` | Updates steward itself | Yes |
| `file` | Keeps snapshots of configuration files you register and shows what changed | No |
| `repo` | Registers repositories and shows which packages they use. `check`, `updates` and `explain` take them with `--repo` | No |
| `config`, `data` | Locate the settings and the data; export or delete the data | No |

These options work with most commands:

| Option | Effect |
|---|---|
| `--json` | Prints JSON |
| `--env host`, `--env wsl:<distro>` | Picks the environment. The default is the one steward runs in, which is the distro when it runs inside WSL. `check`, `updates`, `explain`, `plan`, `apply` and `maintain` accept it more than once |
| `--db <path>` | Uses another database; `STEWARD_DB` does the same |
| `--config <path>` | Uses another settings file; `STEWARD_CONFIG` does the same |

Set `STEWARD_LOG=debug` to print each command steward runs to stderr.

## Scan

```bash
steward scan                        # this computer
steward scan --wsl Ubuntu-24.04     # Windows: also one running distro
steward scan --all-running-wsl      # Windows: also every running distro except Docker Desktop's
```

A scan is offline and read-only. It never starts a stopped WSL distro unless you
pass `--allow-start`, and it skips one that is busy, for example `Compacting`.

It collects:

- the system's name, version and build, its hardware, memory, uptime and disks
- developer tools and package managers on the `PATH`, each confirmed by running its
  version command
- installed apps: the Windows uninstall entries and macOS `.app` bundles
- system packages: dpkg, rpm, pacman, Flatpak and Snap on Linux, Chocolatey on
  Windows
- language packages: npm and pnpm globals, `cargo install` crates, pip user
  installs, pipx applications, uv tools, Go binaries and rustup toolchains
- the updates apt would install, from the package lists already on disk
- WSL distros with their state and disk size, and any setting in `.wslconfig`
  or `/etc/wsl.conf` that is unknown or invalid

It does not run winget, because `winget list` goes online.

## Look at the results

```bash
steward inventory --kind tool       # tool, package-manager, app or package
steward inventory --search python
steward changes
steward health
```

`changes` marks a version change as an upgrade or a downgrade by the version rules
of its ecosystem. It does not compare versions those rules cannot read.

`steward health --expect <finding-id>` marks a finding as expected. It then shows
apart, until its items change: another missing folder, for example, brings it back.
`--unexpect <finding-id>` removes the mark.

### Changes over time

```bash
steward performance                 # every value, and what may have changed
steward performance scan            # how long the scans took, day by day
steward performance free:C:         # free space of a disk
steward performance time:tools --env wsl:Ubuntu-24.04
```

Every scan leaves a few numbers behind that stay longer than the scan: how long it and each of its parts took, the free space of
each disk, the size of a WSL distro's disk file, and how many items each part listed. steward measures nothing else and never in the
background. The names are `scan`, `free:<disk>`, `disk-file`, `time:<part>` and `count:<part>`.

Each day counts once, with the scan stored last on it (UTC). For times the newest five days are compared with all days before them, and the days with the
version of the system directly before the newest one with those since. Free space and disk files are compared with the five days before. So it takes ten days with a scan until
something is judged; counts are only told.

| Label | Meaning |
|---|---|
| One measurement, Not enough values yet | Fewer than five days on one side. The numbers are shown, and nothing is concluded |
| No large change | The middle values are at most half as much again apart, or less than a second; for disks less than 1 % |
| Unclear | The middle values are further apart, but the two sides overlap, or it is less than twice as long or less than two seconds |
| Likely regression, Likely faster | All of the newest took longer, or less, than those before, in the middle more than twice as long and at least two seconds; from six days on, one in five may be far off |
| Other work | A part lists clearly more or fewer items, so the scans did not do the same |
| Fills up at this pace | All of the newest five are below the five before, the space went down at every one of the last four steps, and at the slowest of them it would last at most 90 days |
| Less free space, More free space, Larger, Smaller | All of the newest five are below, or above, the five before, by 1 % of the disk or file |
| Same, Changed | A count: what it was, without a judgement |
| Not compared | The scan does not say what a comparison needs, as those from before this version of steward |
| No value now | The newest scan has none: a part failed, ran into its time limit or is gone |

Values are compared only within one environment, and times and counts only within one version of steward, since a new one may look at other
things. Times also need the same hardware and scans in which the same parts ran and the distro was running already, or was started in
both; disks need the same size, and everything in a distro the same registration in Windows. The list
says how many values were compared, and `steward performance <value>` why the others were not.

The times are those of steward's own scans. They do not say how fast the computer is, and steward names no cause: a scan
can also take longer when something else runs.

The window shows the same on its Performance page, and names a likely regression or a disk that fills up on the Overview.

## Check online

```bash
steward check --dry-run             # lists every host, name and version; contacts nothing
steward check                       # prints the same list and asks before sending it
steward check --yes                 # sends it without asking, for scripts
steward check --refresh             # asks again before the stored answers expire
```

| Source | Asked about |
|---|---|
| npm, crates.io, PyPI, Go module proxy | The newest version, its release date and withdrawn releases (Go's proxy names none) |
| Chocolatey community repository | The newest version and its release date, one package every 6 seconds |
| Node.js, Go and [endoflife.date](https://endoflife.date) | New releases and support dates of Node.js, Go, Python, Java, Rust, .NET and the operating system. These are whole public lists, so no name is sent |
| [OSV.dev](https://osv.dev) | Security advisories for npm, crates.io, PyPI, Go, Ubuntu and Debian packages, and for actions of GitHub Actions |
| GitHub releases | Release notes, from repositories the registries name, and the tags and releases of actions; at most 30 requests per check |
| steward's releases | Whether a newer steward exists |

Names of packages that did not come from a public registry stay on the computer
when the package manager says so. It cannot say so for every private package, so
read the dry run first and add those names to `check.exclude` in the
[settings](#settings).

steward reuses answers for an hour, or a day for Chocolatey, endoflife.date and
GitHub. A GitHub repository must be in the printed list before steward asks it, so
most release notes arrive with the second check. [SECURITY.md](SECURITY.md) has the
full rules.

## Decide on updates

```bash
steward updates
steward explain "@openai/codex"     # a name, a package name, or a key from --json
```

Both answer from the latest scan and the stored answers, and contact nothing. They
do not use answers older than 7 days. Fixed rules give each update one of seven
labels:

| Label | When |
|---|---|
| Security update recommended | It fixes a listed advisory, or its vendor marks it as a security release. There is no waiting period |
| Manual migration required | The installed release line is past its end of support and has no newer release |
| Safe to update | None of the other labels applies |
| Update with caution | It is a new major version (also 0.x to 0.y), a pre-release, or a new release line of a runtime |
| Wait for further validation | It was released less than 7 days ago, or its runtime's release line started less than 30 days ago |
| Skip this release | Its source withdrew it, or an advisory covers it and not the installed version |
| Insufficient information | Its versions, release date or advisories are not known |

"Safe to update" means that nothing listed speaks against it, not that nothing can
go wrong. `explain` lists the reasons with their sources, their age, and whether
each is a fact, a vendor's claim or a community report.

Chocolatey packages, Python, Java, Rust and .NET have no source of advisories, so
their updates stay "Insufficient information".

## Plan updates

```bash
steward plan                        # every action, grouped by status
steward plan <id>                   # everything about one action
```

`plan` turns the labels into actions with the exact command of each. It runs
nothing. An action's id changes when its command or versions change.

It plans npm and pnpm globals, pipx applications, uv tools, stable rustup
toolchains, `cargo install` crates, pip user packages, and apt and Chocolatey
packages. No policy can make it propose:

- an update labelled "Skip this release", "Insufficient information", "Manual
  migration required" or "Wait for further validation"
- kernel, driver and firmware packages
- anything in Docker Desktop's distros

apt, Chocolatey and an npm under `/usr/` need administrator or root rights. steward
never asks for them, so you run those commands yourself.

### Policies

`policies.json` sits beside the settings file. `steward policy path` prints where,
and `steward policy show` prints its rules. Without the file, steward recommends
every action and runs none.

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

A rule can name an `environment` (`host` or `wsl:<distro>`), a `manager` (`npm`,
`pipx`, `uv`, `rustup`, `cargo`, `pip`, `pnpm`, `apt`, `choco`) and, with its
manager, a `package`. It gives either a `block` with its reason or a `level`:

| Level | Effect |
|---|---|
| 0 | Counts the action and does not list it |
| 1 | Recommends it, and you run the command yourself. This is the default |
| 2 | Prepares it, so that `steward apply` can run it after your yes. Only npm, pipx and uv can run |

The order of the rules does not matter. A rule that names everything another one
names, and more, overrides it. Of the rules left, a block beats a level and the
lower level wins. In the example, npm is allowed in every environment, everything
else is blocked in Ubuntu, and `black` from pipx is never proposed.

steward reads the file strictly. An unknown field or value stops `plan`, `apply` and
`maintain` with an error, because an ignored rule could allow more than you meant.

## Run an update

```bash
steward apply <id> --env wsl:Ubuntu-26.04
steward history
```

`apply` runs one action that a policy prepared, on this computer or, from Windows,
in a running WSL distro. It shows everything about the action and asks `Run this
action now? [y/N]`. Without a terminal, and with `--json`, it needs `--yes`.

After your yes, steward plans again and stops if anything changed. It then runs the
command with your user's rights, checks that the new version is installed and scans
that environment. Ctrl+C cancels until the command starts. After that only the
10-minute timeout stops it.

It refuses when the online answers are older than 24 hours, while another action
runs, or when the command would run as root.

`history` keeps every approval, start and result. steward never changes or shortens
it. After a verified update, `plan` also offers a reinstall of the version it
replaced, with an id of its own.

## Approve routine updates in advance

A standing authorization lets `steward maintain` run several prepared updates after
one yes for the whole list. A policy must still allow each of them at level 2.
Nothing runs by itself, because steward has no schedule.

```bash
steward authorization add --manager npm --package semver
steward authorization add --env wsl:Ubuntu-26.04 --manager uv --label safe-to-update --label security-update-recommended --days 7
steward authorization show
steward authorization revoke <id>
steward maintain --dry-run          # lists what would run
steward maintain                    # lists it, asks once, then runs it
```

An authorization covers one environment and one of npm, pipx or uv, and one package
if you name it. It lasts 30 days unless you give `--days`, from 1 to 90. It allows
only "Safe to update" unless you add `security-update-recommended`.

It never covers a new major version, a pre-release, a downgrade, a reinstall or an
update you undid. For 0.x versions, a new minor version counts as major.

`maintain` runs the updates one at a time, each as `apply` does, and stops at the
first one that does not end verified.

Authorizations are in `authorizations.json` beside the settings file, which you can
also edit. steward reads it as strictly as `policies.json`. `steward authorization
path` prints where it is.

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

## Registered repositories

steward can list the packages your projects use, from the lock files and manifests of Cargo, npm, pnpm,
Yarn, Go, uv and Poetry, the actions their GitHub Actions workflows use, and the images of Dockerfiles and Compose files. It reads only the repositories you register, offline, and runs and writes nothing in them.
`steward scan` leaves them out, and `steward check` too unless you [name one](#check-a-repository-online).

```bash
steward repo add D:\code\my-app --personal
steward repo add ~/code/client --professional           # listed, but not read
steward repo add /home/user/api --personal --env wsl:Ubuntu-26.04
steward repo list
steward repo scan                   # reads all of them, or the ones you name
steward repo show my-app            # the packages its projects ask for themselves
steward repo show my-app --all --search react
steward repo show my-app --duplicates   # packages in several versions in one lock file
steward repo remove my-app          # forgets it; the folder is not touched
```

You always say whether a repository is `--personal` or `--professional`. A professional one is not
read, and steward does not even check that its folder exists, unless you pass `--read-offline` or
allow it later in the file. The folder must have `.git` at its top. `--name` gives a repository
another name than its folder's.

A professional folder inside a personal repository is always left out when that one is read. Its packages can
be in a lock file of the personal one, so steward then keeps only the packages the other members ask
for themselves.

In a repository steward opens only files named `Cargo.toml`, `Cargo.lock`, `package.json`,
`package-lock.json`, `pnpm-lock.yaml`, `yarn.lock`, `go.mod`, `go.work`, `pyproject.toml`, `uv.lock`,
`poetry.lock` and `pylock.toml`, and those that name the versions of tools:
`rust-toolchain.toml`, the old `rust-toolchain`, `.nvmrc`, `.node-version` and `.tool-versions`. For GitHub Actions it opens `action.yml` and
`action.yaml`, also below `.github/actions`, and the workflows in `.github/workflows`. For container images it opens `Dockerfile`, `*.Dockerfile`, `compose.yaml`, `compose.yml`, `docker-compose.yaml` and `docker-compose.yml`. It skips
other hidden folders, `node_modules`, `site-packages`, `target`, `vendor`, `dist`, Unity's `Library/PackageCache`, folders of test data, links and other
repositories inside. It reads `Cargo.lock` versions 1 to 4, `package-lock.json` versions 2 and 3,
`pnpm-lock.yaml` version 9, the `yarn.lock` of Yarn 1 to 4, `uv.lock` version 1, `poetry.lock` versions 1 and 2 and `pylock.toml` version 1. Other Python files, such as
`requirements.txt`, are not read. It never opens `.yarnrc.yml` and `uv.toml`, which can hold a token, and only says that a `uv.toml` is there. What it left out is listed with the reason, also a file such as `PyProject.toml`, whose name is right but for its capitals. A project without a lock file
shows what its manifest declares, without versions. For Go, `go.mod` is both: it names the modules a build needs with their versions, before Go 1.17 not all of them. `go.sum` is not read, since it also lists versions that are not used.

`show` also lists the versions of tools the repository asks for, with the file that says so. They come from the
files with versions of tools, `rust-version` in `Cargo.toml`, and `engines` and `packageManager` in
`package.json`. Tools a scan does not look for are left out.

The actions of GitHub Actions are one project, `github-actions`, with the files that name each one. A tag, a branch or a commit is no version, so steward shows what the
file names and says that the version is not known. The comment people write behind a commit is left out, since nothing checks it. In `--json` the field is `reference`, and
`members` are files. Actions a workflow takes from a folder of the repository (`./.github/actions/setup`) are counted as left out when steward read no file there.
GitHub's lock file `actions.lock` is named and not read.

After an online check steward says which version a tag or a commit is, `v4 (v4.4.0)` or `commit 3d3c42e5aac5 (v7.0.1)`: the highest version GitHub's tags have on that commit. A branch is no version.
The newest version, its date and the advisories follow, and "not known" where a source does not say it: where the repository has more than the 100 tags GitHub gives at once,
where a version has no release, where `actions.lock` decides what a tag is, or where GitHub writes the name in another way than the file, since OSV.dev lists advisories only under the exact name.

Images are the project `docker`: those of Dockerfiles and Compose files, and those workflows and actions run in. Each has its tag or digest, `latest` when there is none. They are only listed: no source is asked about them, and none is ever sent. An image of any registry but Docker Hub says "another registry". Its host stays in the name only for the well-known public ones
(`ghcr.io`, `quay.io` and four more), since any other can be a private name. Of a variable the default in the file counts, `${TAG:-16}` or `ARG TAG=16`; without one the image is counted as left out. An `image` beside `build` in a Compose file names what is built and is not listed. Files under `include` and `extends` are not followed.

`scan` keeps the last reading of each repository in the database. It ends with an error when a
repository could not be read, after reading the others. From Windows it reads a repository in a WSL
distro only while the distro is running.

A package's origin is shown when it is not the public registry: another registry, git, a download
address, a local folder, or "registry not known", which is what most pnpm packages, the packages of Yarn 2 and later and of Poetry, every Go module and every package of a project without a lock file get, and those of `uv.lock` and `pylock.toml` when another index can stand in for PyPI. A Go module that a `replace` line names is shown as such, without a version.

The registrations are in `repositories.json` beside the settings file, which you can also edit.
`steward repo path` prints where it is. An unknown field, a missing `kind` or an invalid value stops
the `repo` commands, `--repo` and the export with an error that names the entry.

```json
{
  "repositories": [
    { "name": "my-app", "environment": "host", "path": "D:\\code\\my-app", "kind": "personal" },
    {
      "name": "client",
      "environment": "wsl:Ubuntu-26.04",
      "path": "/home/user/client",
      "kind": "professional",
      "read_offline": true
    }
  ]
}
```

| Field | Values |
|---|---|
| `name` | 1 to 64 letters, digits, `.`, `_` and `-`, different for each repository |
| `environment` | `host` or `wsl:<distro>` |
| `path` | The folder's real, absolute path in that environment |
| `kind` | `personal` or `professional` |
| `read_offline` | `true` lets steward read a professional repository. Not allowed on a personal one |
| `public_npm_registry` | `true` confirms that its projects with pnpm or with Yarn 2 or later use npm's public registry. Only on a personal one |
| `public_pypi` | `true` confirms that its Poetry projects use PyPI. Only on a personal one |
| `public_go_modules` | `true` confirms that the modules its Go projects require are public. Only on a personal one |
| `public_github_actions` | `true` confirms that the actions and reusable workflows its GitHub Actions workflows use are public. Only on a personal one |
| `public_scopes` | npm scopes and owners of Go modules and actions whose packages are public, such as `["@me", "github.com/me"]` for its own. On a host that is not github.com, gitlab.com or bitbucket.org the owner is the host. Only on a personal one |

When you remove an entry, change its path or take `read_offline` away, its last reading and its marks are deleted by
the next `repo` command.

The Repositories page of the window shows what `repo`, `health --repo` and `updates --repo` show. It can read a repository again,
mark a finding as expected, and check one personal repository online after showing the same list as `check --repo`. Adding
and removing stay here.

### Compare a repository with its environment

```bash
steward scan                                # what is there; for a distro: steward scan --wsl Ubuntu-26.04
steward repo scan my-app                    # what the project asks for
steward health --repo my-app
steward health --repo my-app --expect project.node
steward repo show my-app --duplicates
```

`health --repo` compares the versions of tools a repository asks for with what the latest scan of its own environment
found, and shows when both were made. A repository in a WSL distro is compared with that distro, never with Windows. It
runs nothing and contacts nothing. `--repo` can be repeated.

When everything fits it says so in one line below the times. Otherwise there is one finding for each tool, with every file
that asks for it:

```text
my-app: read 2026-12-22T20:10:04Z (3 minutes ago), host scanned 2026-12-22T20:05:51Z (7 minutes ago)
  notice: node: nothing the scan found fits [project.node]
    - 20 (.nvmrc): nothing found fits
    - >=18 (engines in package.json): 24.19.0 at C:\Program Files\nodejs\node.exe
    - found: 24.19.0 at C:\Program Files\nodejs\node.exe (first on PATH)
    - in Windows a scan looks only on PATH, not in the folders of version managers
```

| It says | It means |
|---|---|
| notice | Nothing the scan found fits, the tool was not found, `rust-version` is newer than what the toolchain file gives, or two files of one folder each fit something and nothing fits both |
| info | It works by itself or depends on something a scan does not see: rustup installs a missing toolchain at the next build, another install comes first on PATH, or Corepack, pnpm, yarn or a version manager can pick the version inside the project |
| not known | There is no scan, a part of it failed, a tool did not answer, a file could not be read, or the file has a name such as `lts/*`, whose version is not known offline |

`--expect` marks a finding as expected until one of its lines changes, and `--unexpect` takes that back. Removing the
repository deletes its marks. Two more things are shown as information: tools that other registered repositories of the same
environment pin to other versions, and how many packages a lock file has in several versions, which `repo show --duplicates`
lists.

### Check a repository online

```bash
steward repo scan my-app                    # the check works from this reading
steward check --repo my-app --dry-run       # lists every name it would send, and what stays and why
steward check --repo my-app                 # prints the same list and asks before sending it
steward updates --repo my-app
steward explain serde --repo my-app
steward explain serde --repo my-app --to latest   # what the step means, see below
```

`--repo` can be repeated. Alone it asks about the repositories only; add `--env` to ask about an environment
too. `updates` and `explain` contact nothing.

For a package your projects ask for themselves steward shows the newest version their requirements allow, the
newest of all, whether the locked version was withdrawn or deprecated (not for Go, whose proxy does not say it), and the advisories that cover it. For the
packages that only other packages need it asks OSV.dev alone, for their advisories. npm's peer dependencies
count as such. For Python and Go projects steward does not look at which Python or Go a newer version needs, nor at uv's constraints and overrides. For Rust and Node.js the [plan for one package](#plan-a-step-to-a-newer-version) does. steward never changes a
repository and never updates its packages.

A professional repository is never sent, also when it may be read. Of a personal one these stay, and the list
says why:

- every action of GitHub Actions, until you confirm with `steward repo add --public-github-actions` or in the file that they are public, since no file says it. Also then these stay:
  actions of the owner of your own Go modules, by the same rules as modules;
- every container image: no source is asked about them;
- packages from git, a local folder, a download address or another registry;
- packages of a project without a lock file;
- every package of a project with pnpm or with Yarn 2 or later, until you confirm with `steward repo add --public-npm-registry` or in the file
  that it uses npm's public registry, since their lock files do not say it;
- every package of a Poetry project, until you confirm with `steward repo add --public-pypi` or in the file that it uses PyPI: `poetry.lock` names an index
  only when it is another one. `uv.lock` names it for each package and `pylock.toml` can, and there no confirmation makes up for a missing one;
- every package of a `uv.lock` or `pylock.toml`, when a `pyproject.toml` of the repository sets `proxy-index` for uv or could not be read, when there can be one in what was left out (a folder that could not be read, a repository over the limits, a professional folder inside; folders more than 8 levels down do not count), when there is a `uv.toml`, or when no `pyproject.toml` is beside the lock file: another index can then have answered in the place of PyPI, and uv still writes PyPI's address;
- every module of a Go project, until you confirm with `steward repo add --public-go-modules` or in the file that they are
  public, since no file of Go's says it. Also then these stay: modules of the owner of your own ones, also of another registered repository
  (`github.com/me/app` keeps `github.com/me/lib` here), unless `--public-scope github.com/me` says that the owner's are public, and modules
  that a `replace` line of the same `go.mod` or its workspace names, whatever version it names;
- npm packages in the scope of your own packages (`@me/app` keeps `@me/lib` here), also of another registered
  repository, unless `--public-scope @me` or the file says that the scope is public;
- npm packages in any scope, when one of your own could be hidden: a `package.json` or a lock file of npm, pnpm or Yarn could
  not be read, a line of Yarn 1's lock file is asked for by nobody steward read,
  Yarn's lock file names a folder whose package can have another name, a lock file lists a folder steward did not read or does not accept, the repository is over the limits (folders more than 8 levels down do not count) or has a professional folder inside, or a registry stands in for
  npm's; `public_scopes` can name the public ones, such as `@types`;
- every Go module, when a `go.mod` or `go.work` could not be read, a `go.work` uses a folder that was not, or the repository is over the limits or has a professional folder inside, unless
  `public_scopes` names its owner;
- every Go module and scoped npm package, while one of your registered repositories was last read by an earlier steward, unless
  `public_scopes` names its owner; the list names the command that reads that one again;
- packages that only other packages need, when the lock file also covers another folder or one that was not read,
  such as a path dependency on the folder beside it: they can be that project's;
- names in `check.exclude`.

Read the dry run before the first check. A lock file can make a private package look public, for example one on
npmjs.com. [SECURITY.md](SECURITY.md#known-limitations) lists the cases.

A reading older than a day gets a note, because the lock files may have changed since.

### Plan a step to a newer version

```bash
steward repo scan my-app                    # also keeps who needs each package
steward check --repo my-app --package jiff --notes-from BurntSushi/jiff
steward explain jiff --repo my-app --to latest
steward explain jiff --repo my-app --to 1.0.3 --all
steward explain vite --repo my-app --to latest --notes 9.0.0
steward explain vite --repo my-app --to latest --notes all > notes.txt
```

`explain --to` says what it means for the repository to move one package to another version. It works for Cargo, npm, pnpm and Yarn, contacts
nothing and changes nothing. steward never makes the step itself. The plan has these parts, and each says "not known" and why when it cannot tell:

| Part | What it says |
|---|---|
| Step | When both versions were published, how many are between them, which are yanked or deprecated, and where another major number begins. That number is a convention and proves nothing |
| Manifests | Which `Cargo.toml` or `package.json` asks for something that does not allow the version, and the newest one that is allowed without a change |
| Other packages | Which packages of the lock file ask for something that does not allow the version, and what Cargo or npm does then, which can be a second version beside the new one. pnpm's and Yarn's lock files are not read for this |
| Rust or Node.js | What the version asks for, and whether the last scan of the repository's environment found it |
| Advisories | Those listed for the version, those listed for the locked one and not for the version, and those listed only for versions between |
| Given up | Whether RustSec calls the crate unmaintained, or npm's latest version is deprecated, with the text that says so. That text can name a successor; steward recommends none |
| Release notes | Links to the notes of the versions between |

A line ends with what it rests on: a number of the list of sources below, which has the age of each, `reading`, `scan`, or a page of the
package manager's documentation. One that says "not known" gives the reason instead. Text that somebody else wrote has a bar in front of every line.

`--to` takes a version or `latest`, the one the registry calls the latest. `--all` names everything the first screen shortens and lists every
version. `--notes <version>` prints the stored notes of one version. `--json` has all of it.

`--notes all` prints the notes of every version of the step as one text, the newest first, and names the versions that have none. It has the package, the versions
and the notes, and does not say which repository it is about. So you can give it to whoever or whatever reads long texts for you. steward sends it nowhere. `--json` without
`--notes` does name the repository, its folder and its environment. Left out are pre-releases in between, the oldest versions of a package with more than 1,000, and what a text has after 64 KiB.

`check --package` asks for what the plan needs, and for nothing else of the repository: the package's registry, OSV.dev about the locked and every newer
version, crates.io about up to 30 crates that need the package, since `Cargo.lock` does not say which versions they accept, and GitHub for up to 75
releases. It prints the list and asks first, like every check. npm names the repository of a package, and a repository that is new in its answer is asked
in the next check. crates.io names none: `--notes-from` tells steward which one it is. Many crates publish no releases on GitHub, and the plan says that too.

The plan does not look at what the new version asks of other packages, at pre-releases, or at whether your code works with it. For a professional
repository it uses what is already on this computer, and nothing is asked.

## Configuration files

`steward file` keeps snapshots of configuration files and shows what changed. It reads only the files you register, one by
one, and only when you run one of these commands or press a button for it in the window. It never writes to a file and never sends anything about one.

```sh
steward file add ~/.gitconfig
steward file add C:\Users\me\.wslconfig --name wsl
steward file add /etc/wsl.conf --env wsl:Ubuntu-26.04
steward file snapshot               # all of them, or the ones you name
steward file list
steward file status                 # which ones changed since their newest snapshot
steward file diff gitconfig         # the newest snapshot against the file as it is now
steward file diff gitconfig 3       # snapshot 3 against the file as it is now
steward file diff gitconfig 3 5     # snapshot 3 against snapshot 5
steward file history gitconfig
steward file show gitconfig 3
steward file remove gitconfig       # deletes its snapshots too; the file is not touched
```

Files for Git, Windows Terminal, PowerShell, WSL, editors, shells and the desktop all work, and so does any other text file of up to 1 MiB in UTF-8 or
UTF-16. `add` looks at the file and does not open it. It follows a link once and registers the real file. `--name` gives the file another name than its own.

What looks like a secret is left out before anything is stored or shown, and `[left out]` stands in its place. In shell
files that is every assigned value, except for names such as `PATH` and `EDITOR` and values such as `true` or a path. steward
keeps no trace of what it left out, so it cannot tell whether such a value changed, and says that. Files that usually
hold secrets, such as `.env`, `.npmrc` and key files, are refused by their name, and a file that is mostly secrets as a whole.

The filter cannot know every secret. Look at `steward file show` after the first snapshot of a file. [SECURITY.md](SECURITY.md#registered-configuration-files-phase-4)
says what it looks for, and under "Known limitations" what it cannot recognize. If a secret got into a snapshot, run `steward file remove` and change the secret.

Line numbers are those of the snapshot, where a value of several lines that is left out counts as one line.

An unchanged file gets no new snapshot. steward keeps the newest 50 of each file (`history.snapshots_per_file`). `snapshot`, `status` and `diff` end with an error when
a file could not be read, after doing the others. A change of line ends or encoding is one line of the diff.

The list is `files.json` beside the settings file; `steward file path` prints where it is. An unknown field or an invalid
value stops the `file` commands and the export with an error that names the entry. So does an invalid `repositories.json`, because
steward does not read a file inside a professional repository that it may not read.

```json
{
  "files": [
    { "name": "gitconfig", "environment": "host", "path": "/home/me/.gitconfig" }
  ]
}
```

When you remove an entry or change its path in the file, its snapshots are deleted by the next `file` command, or by the next Compare or Take a snapshot in
the window, which say so.
Without a `files.json` nothing is deleted.

The Config files page of the window shows the same files, snapshots and changes. It can compare the files with their newest snapshots
and take new ones. Adding and removing stay here.

## Update steward

```bash
steward update                      # shows the newest release and asks before installing it
steward update --check              # only reports
steward update --yes                # installs without asking
```

steward asks github.com for its latest release, downloads the file that matches how
you installed it, and installs it only if its signature is valid.

| Installed with | What happens |
|---|---|
| Windows setup | The setup closes a running window and replaces steward |
| MSI | Windows Installer asks for administrator rights and does not start steward again |
| AppImage, macOS app, archive | steward replaces its own files; run it again afterwards. An archive keeps the old files as `<name>.old` until the next update |
| `.deb` | steward shows the download address and the `apt` command |
| Built from source | It cannot update itself |

The exit code is not 0 when the check, the download or the install failed, and when
there is an update but steward could not ask and `--yes` was not passed.

## Settings

The window's **Settings** edit this file and save each change right away. The file is
optional. `steward config path` prints where it is, and `steward config show` prints
the settings in effect.

| System | Default location |
|---|---|
| Windows | `%APPDATA%\steward\config\config.json` |
| macOS | `~/Library/Application Support/steward/config.json` |
| Linux | `$XDG_CONFIG_HOME/steward/config.json`, usually `~/.config/steward/config.json` |

A file that is not valid JSON or has an invalid value stops steward with an error.
steward ignores fields it does not know. These are the defaults:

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
  "history": { "scans_per_environment": 50, "snapshots_per_file": 50 },
  "check": { "disabled_sources": [], "exclude": [] },
  "updates": { "wait_days": 7, "new_runtime_line_wait_days": 30 },
  "notifications": { "enabled": true }
}
```

| Field | Values |
|---|---|
| `wsl.scan` | Distros to scan without `--wsl` or `--all-running-wsl`: `none`, `all_running` or `selected`, which takes the names in `wsl.distros` |
| `wsl.stopped` | `skip`, or `ask` to have the window ask before starting a stopped distro. The command line never asks; pass `--allow-start` |
| `history.scans_per_environment` | Scans to keep per environment, 2 to 1000 |
| `history.snapshots_per_file` | Snapshots to keep of each registered configuration file, 2 to 1000 |
| `check.disabled_sources` | Sources never contacted: `npm`, `crates.io`, `pypi`, `go-proxy`, `chocolatey`, `nodejs`, `go-releases`, `endoflife`, `osv`, `github`, `steward` |
| `check.exclude` | Package names never sent, each an exact name or a prefix ending in `*`, such as `@your-company/*` |
| `updates.wait_days` | Days after its release before an update can be safe, 0 to 365. Security updates do not wait |
| `updates.new_runtime_line_wait_days` | The same for a new release line of a runtime, such as Node.js 26 |

The other fields are for the window only:

| Field | Values |
|---|---|
| `theme` | `system`, `light` or `dark` |
| `appearance` | The theme of each mode, your own themes, `text_size` 13 to 20, `rows` `default` or `compact`, and `corners` `square`, `subtle` or `round`. A value that cannot be used falls back to its default instead of stopping steward |
| `open_on` | The environment to open on: `all`, `host` or `last` |
| `scan_on_launch` | Whether to scan when the window opens |
| `notifications.enabled` | Whether to show a system notification when an online check finds something that needs attention |

## Data

Everything steward finds and records is in one SQLite file. `steward data path`
prints where it is.

| System | Default location |
|---|---|
| Windows | `%LOCALAPPDATA%\steward\data\steward.db` |
| macOS | `~/Library/Application Support/steward/steward.db` |
| Linux | `$XDG_DATA_HOME/steward/steward.db`, usually `~/.local/share/steward/steward.db` |

```bash
steward data export --output steward-export.json
steward data delete --yes
```

The export is one JSON document with every environment, its kept scans, the values kept of its past scans, the stored
answers, the update history, the last reading of each registered repository that may still be read, and
the computer's name and hardware. An invalid `repositories.json` stops it. It does not
overwrite a file unless you pass `--force`.

`data delete` deletes the database with the update history and the readings of repositories. It keeps
the settings, `policies.json`, `authorizations.json` and `repositories.json`. **Delete all steward data** in the window
also deletes the settings.

The same folder holds an empty `actions.lock`, which keeps two updates from running
at once, and on Windows an empty `probe-cwd` folder, where steward runs version
commands. On Windows, steward's first notification adds the registry key
`HKCU\Software\Classes\AppUserModelId\steward.gui`, and deleting the default
database removes it.

A newer steward upgrades the file when it opens it. An older steward then refuses to
open it.

## Start the window from a terminal

```bash
steward-gui
steward-gui --display 1 --no-activate
```

It accepts `--db` and `--config` like `steward`. `--display <n>` picks the monitor,
counted from 0, and `--no-activate` opens the window without taking the focus.

On Windows a terminal does not wait for the window, so what `--help`, `--version` or a wrong option
prints stands after the next prompt. Press Enter to get a new one.
