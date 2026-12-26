<p align="center">
  <img src="crates/steward-gui/icons/png/steward-128.png" width="96" alt="">
</p>

<h1 align="center">steward</h1>

<p align="center">
  See what is installed on your computer, what changed,<br>
  and which updates are worth installing.
</p>

<p align="center">
  <a href="https://github.com/gabaeba/steward/releases/latest"><b>Download</b></a> ·
  <a href="#install">Install</a> ·
  <a href="#get-started">Get started</a> ·
  <a href="#features-by-system">Systems</a> ·
  <a href="docs/COMMAND_LINE.md">Command line</a>
</p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/overview-dark.png">
  <img src="docs/images/overview-light.png" alt="The Overview page: a missing PATH folder, an update of prettier awaiting approval, and the disk use and number of items of a Windows computer and its Ubuntu distro">
</picture>

Software reaches a computer through installers, npm, pip, apt and many other
ways, and each keeps its own list. steward puts them in one place. With it you
can:

- **Search everything installed**: apps, developer tools, and system and
  language packages, with their versions and where they came from. On Windows
  that includes your WSL distros.
- **See what changed** since the last scan.
- **Find problems** such as a disk that is almost full, PATH folders that do not
  exist, or a tool installed twice.
- **Decide on updates.** Each one gets a label, such as *Safe to update* or
  *Security update recommended*, with the reasons and their sources.
- **Install updates from npm, pipx and uv** after you approve the exact command.
- **See what changed over time.** steward keeps a few numbers of each scan and says when its scans likely take longer
  or a disk fills up, from how many days, and [what it cannot know](docs/COMMAND_LINE.md#changes-over-time).
- **Follow your configuration files.** `steward file` keeps snapshots of the ones you
  [register](docs/COMMAND_LINE.md#configuration-files) and shows what changed, without passwords and tokens.
- **See which packages your projects use** (Rust, Node, Python and Go), from the
  lock files and `go.mod` files of the repositories you register, and which of them
  have updates or security advisories. The same for the actions of GitHub Actions, and a list of the
  container images. steward also says whether the versions of Rust, Node or a package
  manager a project asks for are there, and what a [step to a newer
  version](docs/COMMAND_LINE.md#plan-a-step-to-a-newer-version) of one package means. Register a repository with `steward repo
  add` on the [command line](docs/COMMAND_LINE.md#registered-repositories); the
  window's Repositories page shows the rest.

steward has a window and a command line for Windows, macOS and Linux. It keeps
its data on your computer. There is no account and no telemetry, and it goes
online only when you ask it to.

## Install

All downloads are on the
[latest release](https://github.com/gabaeba/steward/releases/latest) page. Each
installer holds the app and the `steward` command.

### Windows

1. Download `steward_<version>_x64-setup.exe` and run it. It does not need
   administrator rights.
2. The app is not signed by a publisher, so Windows may show a SmartScreen
   warning. Choose **More info**, then **Run anyway**.

The `steward` command works in terminals you open after installing. To install in
Program Files instead, use the `.msi`, which asks for administrator rights.

### macOS

Needs a Mac with Apple silicon and macOS 11 or later.

1. Download `steward_<version>_aarch64.dmg`, open it and drag **steward** to
   Applications.
2. Open the app. macOS blocks the first start because the app is not notarized
   by Apple. Go to **System Settings > Privacy & Security** and choose
   **Open Anyway**.

The command is inside the app, at
`/Applications/steward.app/Contents/MacOS/steward`.

### Linux

Needs an x86_64 computer with Ubuntu 24.04, Debian 13 or another distribution
with glibc 2.39 or later.

On Debian and Ubuntu, download the `.deb` and install it:

```bash
sudo apt install ./steward_*_amd64.deb
```

On other distributions, download the `.AppImage`. It needs the Vulkan loader
(`libvulkan1` or `vulkan-icd-loader`):

```bash
chmod +x steward_*_amd64.AppImage
./steward_*_amd64.AppImage
```

The AppImage opens the window. For the `steward` command on those distributions,
or on ARM Linux, download the `.tar.gz` for your processor.

## Get started

### 1. Scan the computer

Open steward and choose **Scan this computer**. A scan is offline and changes
nothing. Later, **Scan now** at the top runs it again.

On Windows, steward scans only Windows at first. To add your WSL distros, open
**Settings > Scanning and environments** and set **Include Linux distributions**
to **All running**.

### 2. Look around

- **Overview** lists what needs your attention.
- **Inventory** has everything steward found. Search it with **Ctrl+K**, and open
  an item to see its details.
- **Changes** compares the last two scans.
- **Health** shows problems and disk space. If a finding is fine for you, open it
  and choose **Mark as expected**.

The list at the top switches between all environments, this computer and
each WSL distro.

### 3. Check for updates

1. Open **Updates** and choose **Check online…**.
2. steward shows every package name and version it would send, and to which site.
   Nothing has been sent yet.
3. Choose **Send this list**, or **Cancel**.

If the list has names that should stay private, cancel and add them in
**Settings > Online checks > Excluded packages**.

Each update then gets one of these labels. Open it to read the reasons, the
sources and links to release notes.

| Label | What it means |
|---|---|
| Security update recommended | It fixes a known vulnerability in the version you have, or its vendor calls it a security release |
| Safe to update | Nothing known speaks against it, and it has been out for at least 7 days |
| Update with caution | A new major version or a pre-release, which may break something |
| Wait for further validation | It came out less than 7 days ago |
| Skip this release | It was withdrawn, or it has a known vulnerability that your version does not |
| Manual migration required | Your version is no longer supported and needs a move to a newer one |
| Insufficient information | No source could tell enough about it |

### 4. Install updates

**Actions** has the exact command for each update. Out of the box steward only
recommends: you run the command yourself.

To let steward run updates from npm, pipx or uv, create a file named
`policies.json`. The **Policies** page shows where it goes. This one allows npm:

```json
{
  "rules": [
    { "manager": "npm", "level": 2 }
  ]
}
```

Open **Actions** again, choose **Review action** on an update, and then **Approve
and run**. steward runs that one command, checks that the new version is there
and scans again. If the update causes trouble, **Actions** offers to reinstall
the version you had, when the registry still has it.

steward never asks for administrator rights. Run updates from apt and Chocolatey
yourself, with the command it shows.

[Command line](docs/COMMAND_LINE.md#policies) explains what else a policy can do,
and how to approve routine updates in advance.

### In a terminal

```bash
steward scan                 # scan this computer
steward inventory --search python
steward changes              # what changed since the previous scan
steward health               # problems found
steward check                # ask online about newer versions; shows the list first
steward updates              # the labels
steward explain prettier     # why an update has its label
steward plan                 # the command for each update
steward apply <id>           # run one prepared update after your yes
```

The app and the command share the same data. [Command line](docs/COMMAND_LINE.md)
has every command, the settings file and the policies.

## Features by system

| | Windows | macOS | Linux and WSL |
|---|---|---|---|
| Installed apps | Yes | Yes | Flatpak and Snap |
| System packages | Chocolatey | No | dpkg, rpm, pacman |
| npm, pnpm, cargo, pip, pipx, uv, Go and rustup | Yes | Yes | Yes |
| Developer tools on the PATH | Yes | Yes | Yes |
| Scans WSL distros | Yes | | |
| Finds newer versions of language packages | Yes | Yes | Yes |
| Finds newer versions of Node.js, Go, Python, Java and Rust | Yes | Yes | Yes |
| Finds newer versions of system packages | Chocolatey | No | apt |
| Runs npm, pipx and uv updates you approve | Yes | Yes | Yes |

steward does not look for newer versions of desktop apps, and it does not list
winget or Homebrew packages.

[Platform support](docs/PLATFORM_SUPPORT.md) has the details of each system.

## Your data

Scans, answers and the history of updates are in one file on your computer.
**Settings > Privacy and data** shows where it is, exports it and deletes it.

An online check sends package names and versions to the public registry each
package comes from and to [OSV.dev](https://osv.dev), which lists
vulnerabilities, and gets release notes from GitHub. It sends no user name,
computer name or other identifier. [Security](docs/SECURITY.md) describes all of
it.

## Update steward

Open **Settings > About and app updates** and choose **Check for updates**, or run
`steward update`. If you installed the `.deb`, it shows the `apt` command to run
instead.

## Uninstall

Uninstalling leaves your data in place. To remove it too, first choose
**Settings > Privacy and data > Delete all steward data**. Files you made
yourself, such as `policies.json`, stay in the settings folder.

- **Windows:** remove steward in Settings > Apps.
- **macOS:** move the app from Applications to the Trash.
- **Debian and Ubuntu:** run `sudo apt remove steward`.
- **AppImage:** delete the file.

## Troubleshooting

- **A tool is missing from the inventory.** steward looks for tools on the PATH it
  was started with. Start it again after you change the PATH.
- **A WSL distro is not scanned.** Check **Include Linux distributions** in
  **Settings > Scanning and environments**. steward skips distros that are not
  running.
- **An update says "Insufficient information".** Run an online check first.
  Chocolatey packages and Python, Java, Rust and .NET themselves keep this label,
  because no free source lists their vulnerabilities.
- **An update has no Approve and run.** steward runs only npm, pipx and uv, and
  only when `policies.json` allows it. It also refuses answers older than 24
  hours, so check online again.
- **Something else.** Open an [issue](https://github.com/gabaeba/steward/issues).

## Build from source

You need [Rust](https://rustup.rs), which picks the right version from
`rust-toolchain.toml`, and the build tools of your system:

- **Windows:** Visual Studio Build Tools with "Desktop development with C++" and a
  Windows SDK.
- **macOS:** the full Xcode. Without it, add
  `--features steward-gui/runtime_shaders` to the build command.
- **Debian and Ubuntu:**

  ```bash
  sudo apt install build-essential pkg-config libfontconfig-dev libwayland-dev libxkbcommon-dev libxcb1-dev libxkbcommon-x11-dev libvulkan1 mesa-vulkan-drivers
  ```

- **Fedora:**

  ```bash
  sudo dnf install gcc gcc-c++ pkgconf-pkg-config fontconfig-devel wayland-devel libxkbcommon-devel libxcb-devel libxkbcommon-x11-devel vulkan-loader mesa-vulkan-drivers
  ```

- **Arch:**

  ```bash
  sudo pacman -S --needed base-devel pkgconf fontconfig wayland libxkbcommon libxcb libxkbcommon-x11 vulkan-icd-loader
  ```

Then, on any system:

```bash
git clone https://github.com/gabaeba/steward.git
cd steward
cargo build --release
```

The app is `target/release/steward-gui` and the command is
`target/release/steward`. To build only the command, which needs none of the
window's libraries, use `cargo build --release -p steward-cli`.

## Contributing

Pull requests go to the `development` branch. [AGENTS.md](AGENTS.md) has the
rules and the checks to run. To learn how it works, start with the
[architecture](docs/ARCHITECTURE.md) and the [security model](docs/SECURITY.md).
The [roadmap](docs/ROADMAP.md) lists what comes next.

## License

No license has been chosen yet. You can read the code, but no right to reuse it
is granted.
