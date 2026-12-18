# Releasing

How steward versions are released. The design was decided on 2026-12-17 (ADR-026), after the
agent-studio repository. Its first runs, on 2026-12-18, published 0.1.0 as a pre-release
and then made it the stable release ("The first release"). The same day the project dropped the
`beta` branch and pre-releases: releases go from `development` to `main` only.

## Branches

- `development`: all work. Pushes to it start nothing on GitHub.
- `main`: releases. `git push origin development:main`, a fast-forward, publishes the version
  in `Cargo.toml` as the latest GitHub release, `vX.Y.Z`.

Every move is a plain push, never a force push. Versions are plain x.y.z and only go up. A
published release is never replaced: a fix gets a new patch number.

## The workflow

`.github/workflows/release.yml` runs on pushes to `main`, and by hand (`workflow_dispatch`),
which publishes nothing on another branch. It has five jobs.

- **plan** (Linux, 10 min): `cargo run -p xtask --locked -- plan` reads the version, the
  repository's releases (`gh api`) and the tag `vX.Y.Z` (`git ls-remote`), and decides:
  - **publish**: the version is newer than every release that is not a draft, and nothing
    else below stops it;
  - **none**, with the reason as a warning: a branch other than `main`; a version that is not
    plain x.y.z; a draft release of the version; a release of the version that already exists;
    a lightweight tag `vX.Y.Z` (the workflow makes only annotated ones); an annotated tag at
    another commit; a version not newer than the newest release.
  An annotated tag at this commit without a release is a run that stopped after tagging: the
  plan publishes and skips the tag step. The plan fails, before anything is built, when the
  release would have no notes: no `CHANGELOG.md` section for the version, or one that lists no
  change. This job's token cannot see draft releases; the release job's second plan stops on
  one.
- **build** (only for publish): one job per OS, each testing before building:
  - Linux (`ubuntu-24.04`, 60 min): fmt, clippy, `cargo test --release`, the release build,
    the aarch64 cross build without the window, `cargo deny check`, two archives, the `.deb`
    and the AppImage;
  - Windows (`windows-latest`, 60 min): clippy, `cargo test --release`, the release build, the
    zip, the NSIS setup and the MSI;
  - macOS (`macos-latest`, 45 min): clippy, `cargo test --release`, the release build, the
    archive with `steward.app`, the `.dmg` and the `.app.tar.gz`.
  `cargo test --release` compiles most of the dependencies the release build then reuses. The
  installers come from cargo-packager 0.11.8 (`xtask installers`), installed with
  `cargo install --locked` and kept by the job's cache. Every archive and installer is
  unpacked again and checked before upload ("The release tool"). Each job uploads only its
  archives and installers, kept 7 days, as the artifact `steward-<target>-<commit>`.
- **sign** (Linux, 15 min, `contents: read`), only when every build succeeded: the only job
  that gets the signing key ("The updater's signing key"). It builds the release tool before
  the key exists, installs Ubuntu's `minisign` package and prints its version, and downloads
  the build jobs' artifacts (`steward-*-<commit>`, never its own). It fails, naming both
  secrets and this file, when `STEWARD_SIGNING_KEY` or `STEWARD_SIGNING_KEY_PASSWORD` is empty.
  It writes the key to `$RUNNER_TEMP` with `umask 077`, signs every asset (`xtask sign`, the
  password only in that step), deletes the key in a step that always runs, writes
  `latest.json` (`xtask feed`), and uploads the ten `.minisig` files and `latest.json` as
  `signatures-<commit>`.
- **verify** (Linux, 30 min, `contents: read`, no secrets): downloads the packages and the
  signatures and runs steward's own update checks on them, the opt-in test
  `cargo test -p steward-app --locked --test release_assets -- --ignored` with
  `STEWARD_RELEASE_DIR` set ("The updater's signing key" says what it proves).
- **release** (Linux, 20 min, `contents: write`, one at a time): plans again,
  since another run may have published meanwhile, and stops on a draft of the version. It
  writes the notes before anything else. To publish it downloads every archive and installer,
  their signatures and `latest.json`, requires exactly the release's 21 files
  (`xtask check-assets`), creates the annotated
  tag `git tag -a vX.Y.Z -m "steward X.Y.Z"` at the built commit as `github-actions[bot]`,
  pushes it, and creates the latest release with `gh release create --verify-tag --latest`.

The release job runs only when the plan said publish and every build, the signing and the
verification succeeded; its condition names each of them. A failed job publishes and tags
nothing: fix it on `development` and push to `main` again, with the same version, since none
was published.

## Release notes

A release's notes are its version's `CHANGELOG.md` section as plain text, rendered as
agent-studio renders them: the summary paragraph if the section has one (text between the
version heading and the first group), then each group as its bare title line (`Added`,
`Changed`, ...) followed by its items as `- item`, each item on one line with its wrapped
lines joined by single spaces. A blank line separates the parts; there is no version heading.
Each release carries only its own section.

Notes are brief (decided 2026-12-18): one or two sentences per change, about what the user
sees, without internal names, ADR numbers or file paths. When a version is bumped, its renamed
`Unreleased` section is shortened to that before the release commit. The 0.1.0 section was
rewritten this way after its release: a summary paragraph and six items under Added.

A release creation stopped during its uploads (a cancelled or timed-out run) leaves a draft
release, and every later run stops on it with "delete the draft on GitHub, then run the
workflow again". Do that: the tag at the built commit stays, and the retry publishes without
tagging again. Nothing deletes a draft by itself.

Actions are pinned by commit SHA with the tag in a comment. Only the release job may write.
The release tool has no third-party dependencies (`cargo tree -p xtask -e normal` lists only
itself), so nothing but its own code, git and gh runs next to the release job's write token.
Keep it that way: its tests may use other crates, as dev-dependencies, which `cargo run` does
not compile.
The toolchain is the one `rust-toolchain.toml` pins, installed with
`rustup toolchain install --no-self-update`.

## The release tool

`crates/xtask`, run as `cargo run -p xtask --locked -- <command>`:

| Command | Does |
|---|---|
| `version` | Prints the version; fails when `Cargo.toml` and the workspace crates in `Cargo.lock` differ. |
| `version <x.y.z\|patch\|minor\|major>` | Sets the version in `Cargo.toml` and `Cargo.lock`, and renames `Unreleased` in `CHANGELOG.md` to `[X.Y.Z] - YYYY-MM-DD` (UTC) under a new empty `Unreleased`. The new version must be greater, and `Unreleased` must list a change. Every file is prepared before any is written; a write failing halfway shows as `Cargo.toml` and `Cargo.lock` disagreeing, and `git restore` undoes it. |
| `notes` | Prints the version's release notes ("Release notes" above). |
| `plan --repo <owner/name> --branch <name>` | The plan above, which also requires the release's notes; writes `action`, `version` and `tagged` to `$GITHUB_OUTPUT` when set. |
| `package --target <triple> --out <dir>` | Stages and archives one target with its `install-kind` markers, then unpacks the archive into a fresh folder and checks its file list and that each marker holds `archive`, runs the unpacked `steward --version` when the target is the machine's own, and on macOS verifies the app's signature. |
| `installers --target <triple> --out <dir>` | Makes the target's installers with cargo-packager from the release build, one run per format, each with its own `install-kind` marker as a resource ("Install kind markers"), failing if it downloads a tool ("Tools downloaded during the build"), names them as published, and checks each without installing it: unpacks it (`7z` for the NSIS setup, an administrative `msiexec /a` for the MSI, `dpkg-deb -x` and its `Package`, `Depends` and `Recommends` fields for the `.deb`, `--appimage-extract` for the AppImage, `hdiutil attach` read-only for the `.dmg`, `tar` for the `.app.tar.gz`), requires its files, requires the marker with the format's word where the unpacked CLI looks for it, runs its `steward --version` when the target is the machine's own, and on macOS verifies the app's signature. |
| `sign --dir <dir> --key <file>` | Signs each of the version's ten assets in `<dir>` with minisign and the secret key `<file>`: `minisign -S -s <file> -m <dir>/<asset> -t file:<asset> -x <dir>/<asset>.minisig`, run without a shell, with `STEWARD_SIGNING_KEY_PASSWORD` and a newline on its standard input. Fails before signing anything when the variable is unset or empty, an asset or the key is missing, and fails when minisign is missing or refuses. |
| `feed --dir <dir>` | Writes `<dir>/latest.json`: the version, `pub_date` (now, UTC, to the second), the version's release notes as `notes` prints them, and each asset's `.minisig` text under its name. |
| `check-assets --dir <dir>` | Requires exactly the version's 21 files in `<dir>`: the four CLI archives, the six installers, a `.minisig` for each of the ten, and `latest.json`. |
| `icons --dir <dir>` | Packs the icon PNGs into `steward.ico` and `steward.icns` (`crates/steward-gui/icons/README.md`). |

## What a release holds

Installers, each holding the window (`steward-gui`, the main program) and the CLI (`steward`)
beside it, made by cargo-packager:

| Asset | What it is |
|---|---|
| `steward_X.Y.Z_x64-setup.exe` | Windows x64 NSIS setup; installs for the current user, without administrator rights, in `%LOCALAPPDATA%\steward` |
| `steward_X.Y.Z_x64_en-US.msi` | Windows x64 MSI; installs for all users in Program Files |

Both Windows installers append the install folder to the installing user's `PATH` (the `Path`
value under `HKCU\Environment`) and take it out on uninstall, as decided on 2026-12-18. The setup
does it with NSIS code cargo-packager puts before its install section (`preinstallSection`),
removing it in the uninstaller's `un.onUninstSuccess`; it leaves a `Path` longer than NSIS's
1023 characters alone and says so. The MSI uses a WiX fragment with an `Environment` element
(`System="no"`, `Part="last"`, `Permanent="no"`). The macOS and Linux packages put nothing on
`PATH`: the `.deb` installs into `/usr/bin` already.
| `steward_X.Y.Z_amd64.deb` | Debian and Ubuntu x86_64: both programs in `/usr/bin`, a desktop entry and the icon; needs glibc 2.39, libxcb, libxkbcommon and the Vulkan loader (`libvulkan1`), through which the window draws, and recommends Mesa's Vulkan drivers (`mesa-vulkan-drivers`) for a GPU without its own |
| `steward_X.Y.Z_amd64.AppImage` | Linux x86_64, one file that runs without installing; it carries libxkbcommon and the X libraries it needs, but not the Vulkan loader the window draws with, so the system needs `libvulkan1` |
| `steward_X.Y.Z_aarch64.dmg` | macOS on Apple silicon: `steward.app` to drag to Applications |
| `steward_X.Y.Z_aarch64.app.tar.gz` | the same `steward.app`, archived |

The CLI archives, for the command line alone:

| Asset | Contents |
|---|---|
| `steward-X.Y.Z-x86_64-pc-windows-msvc.zip` | `steward.exe`, `steward-gui.exe` |
| `steward-X.Y.Z-x86_64-unknown-linux-gnu.tar.gz` | `steward`, `steward-gui` |
| `steward-X.Y.Z-aarch64-unknown-linux-gnu.tar.gz` | `steward` (the window would need arm64 builds of GPUI's libraries, ADR-023) |
| `steward-X.Y.Z-aarch64-apple-darwin.tar.gz` | `steward` and `steward.app`, which holds `steward-gui`; GPUI shows notifications on macOS only from an app bundle (ADR-023) |

Each archive has one folder, `steward-X.Y.Z-<target>/`, with the binaries, `README.md` and
`CHANGELOG.md`. The archive's `steward.app` is minimal: `Contents/Info.plist` (identifier
`steward.gui`, the window's id, macOS 11 or later) and `Contents/MacOS/steward-gui`, signed ad
hoc. The installers' `steward.app` has the same identifier and minimum, both programs, and the
icon. No Intel Mac build. There is no `SHA256SUMS` since 2026-12-18: GitHub shows the SHA-256
of every asset on the release page and in its API.

Every package carries the app icon (`crates/steward-gui/icons`): `steward-gui.exe` embeds it, the
setup and the MSI use it, the `.deb` and the AppImage install it as a hicolor icon, and the app
holds it as `steward.icns`.

For steward's updater (ADR-028) every asset has its minisign signature beside it,
`<asset>.minisig`, and the release carries `latest.json`, the feed an installed steward reads
from `releases/latest/download/latest.json`:

```json
{
  "version": "X.Y.Z",
  "pub_date": "2026-12-20T10:00:00Z",
  "notes": "the release notes as plain text",
  "signatures": { "<asset>": "<the text of <asset>.minisig>", ...one per asset }
}
```

Each signature's trusted comment is `file:<asset>`, so it vouches for that one file name.
Releases before the updater (0.1.0 and 0.1.1) have neither.

### Install kind markers

Each package carries a one-line file `install-kind` that tells the updater how the copy was
installed, and so which asset replaces it. The Windows and Linux places were confirmed by
unpacking local builds on 2026-12-18 (`PROGRESS.md`); the macOS ones are checked only on the
macOS runner, which has not built them yet:

| Package | Word | Where, relative to the unpacked package |
|---|---|---|
| NSIS setup | `nsis` | beside `steward.exe` in the install folder |
| MSI | `msi` | beside `steward.exe` in the install folder |
| `.deb` | `deb` | `usr/lib/steward-gui/install-kind` |
| AppImage | `appimage` | `usr/lib/steward-gui/install-kind` inside the image |
| `.dmg` and `.app.tar.gz` | `app` | `steward.app/Contents/Resources/install-kind` |
| CLI archives | `archive` | in the top folder, and in the macOS archive also in `steward.app/Contents/Resources` |

cargo-packager puts resources beside the executable for NSIS and WiX, in
`usr/lib/<main binary>` for the `.deb` and the AppImage, and in `Contents/Resources` of the
app before it signs the bundle; `stage` writes the archive's markers before `package` signs the
archive's app, so `codesign --verify --strict` passes. A copy without a marker, a development
build for one, never updates itself.

### Tools downloaded during the build

cargo-packager 0.11.8 downloads its packaging tools when they are missing from its cache folder
(`.cargo-packager` in `%LOCALAPPDATA%` on Windows, `$XDG_CACHE_HOME` or `~/.cache` on Linux,
`~/Library/Caches` on macOS), and uses a complete folder it finds there as it is. It checks some
downloads and not others, and appimagetool, run by the AppImage plugin, downloads the AppImage
runtime by itself. So each build job first puts fixed releases into that folder, each checked
against a SHA-256 sum written in the workflow ("Pin the AppImage tools", "Pin NSIS and WiX",
"Pin create-dmg"); a wrong sum stops the job. `xtask installers` then runs cargo-packager with
`-v` and fails when its log shows any download, cargo-packager's or appimagetool's. The `.deb`
and the `.app` need no tool.

| Tool | Downloaded from | cargo-packager checks it | In the release | Our SHA-256, and where it comes from |
|---|---|---|---|---|
| NSIS 3.09 | `tauri-apps/binary-releases`, `nsis-3.9/nsis-3.09.zip` | SHA-1 | `makensis` runs; its stubs and the System, nsDialogs and StartMenu plugins are in the setup | `f5dc52ee…`, of the file whose SHA-1 equals cargo-packager's |
| ApplicationID plugin | `tauri-apps/binary-releases`, `nsis-plugins-v0/NSIS-ApplicationID.zip` | no | `ApplicationID.dll` is in the setup | `1c2772b0…`, first download (2026-12-18); its DLLs equal those of the plugin's own release 1.1 (`connectiblutz/NSIS-ApplicationID`) |
| nsis_tauri_utils 0.2.1 | `tauri-apps/nsis-tauri-utils`, release `nsis_tauri_utils-v0.2.1` | SHA-1 | in the setup | `0eed4831…`, of the file whose SHA-1 equals cargo-packager's |
| WiX Toolset 3.11.2 | `wixtoolset/wix3`, `wix3112rtm/wix311-binaries.zip` | SHA-256 | `candle` and `light` run; WiX's dialogs are in the MSI | `2c1888d5…`, cargo-packager's own sum |
| AppRun | `tauri-apps/binary-releases`, `apprun-old/AppRun-x86_64` | no | in the AppImage | `f30140a4…`, equal to the digest GitHub shows for the asset |
| linuxdeploy | `tauri-apps/binary-releases`, `linuxdeploy/linuxdeploy-x86_64.AppImage` | no | runs | `e762bea8…`, first download (2026-12-18); GitHub shows no digest |
| linuxdeploy's AppImage plugin, with appimagetool | `linuxdeploy/linuxdeploy-plugin-appimage`; cargo-packager takes `continuous`, the job release `1-alpha-20250213-1` | no | runs | `992d502a…`, first download (2026-12-18); GitHub shows no digest |
| AppImage runtime | appimagetool takes `AppImage/type2-runtime`, `continuous/runtime-x86_64`; the job release `20251108`, passed as `LDAI_RUNTIME_FILE` | not cargo-packager's | the start of the AppImage | `2fca8b44…`, equal to the digest GitHub shows for the asset |
| create-dmg | `create-dmg/create-dmg` at commit `28867ba`, from `raw.githubusercontent.com` | no | runs | `d4be6253…`, first download (2026-12-18); its git blob `6af8b58` is the file in that commit |

The full sums are in `.github/workflows/release.yml`. cargo-packager also saves AppRun without
read and execute permission for others, which the plugin refuses; the job sets mode 755 on the
Linux tools.

The Linux archives are built on Ubuntu 24.04, so they need glibc 2.39 or newer. Built on
Ubuntu 26.04, `steward` needed glibc 2.39 but `steward-gui` needed 2.43.

## Getting a release

The repository is public (ADR-027): the assets download from its Releases page without a
sign-in, or with `gh`:

```sh
gh release download vX.Y.Z --repo gabaeba/steward --pattern '*_x64-setup.exe'
```

The release page shows each asset's SHA-256 to compare with `Get-FileHash` or `sha256sum`.

The binaries are not signed by a publisher. A file downloaded with a browser carries a mark
that makes Windows SmartScreen or macOS Gatekeeper ask before the first start. `gh release
download` does not set it on Windows (checked 2026-12-18; on the Mac still to confirm). Otherwise
clear it once:
`Unblock-File` on Windows, `xattr -dr com.apple.quarantine steward.app steward` on macOS.

## The updater's signing key

The sign job signs with a minisign (Ed25519) key whose secret half is protected by a password
(ADR-028). Its public half is built into steward as `steward_app::update::PUBLIC_KEY`, the
second line of minisign's `.pub` file.

- Made once, by hand, in WSL with Ubuntu's `minisign`, the tool the sign job uses:
  `minisign -G -p steward.pub -s steward.key`, typing the password when it asks. Never
  generated by a script or by cargo-packager's signer.
- Two secrets of the GitHub environment `release`, each added only with explicit approval:
  `STEWARD_SIGNING_KEY`, the whole text of the secret key file `steward.key`, and
  `STEWARD_SIGNING_KEY_PASSWORD`, its password. Only the sign job names the environment and reads
  them, each only in the step that needs it; the build jobs, the verify job and the release job
  never see them. The environment's deployment branches are `main` only (decided on 2026-12-18),
  so a workflow edited on another branch cannot read the key; plain repository secrets would be
  readable from any branch. A push to `main` can still get a build signed. The environment must
  exist with that branch rule before the first run that signs: GitHub creates a missing
  environment on its first use, without any rule.
- A backup of `steward.key` and its password lives in a password manager, never in the
  repository or a file in it.
- Changing the key: one release built with both public keys trusted and signed by the old
  key, so every installed copy learns the new one; then the secret switches to the new key and
  later releases trust only it. That needs a code change first: `PUBLIC_KEY` holds one key
  today, and the updater and the verify job must accept a signature by either of two
  built-in keys.
- A lost key or password cannot be recovered: copies that trust only that key never accept
  another release, and each must be reinstalled by hand.
- The key was made on 2026-12-18 in Ubuntu-26.04 (key id DE0E3064ACF26819) and its public half
  is built in. The verify job's test checks with the key built into steward and never with one
  from the environment, so a build with an empty or another key fails it and nothing publishes.
  The first release that carries the key is also the first with signatures.

What the verify job proves: with the code an installed steward runs (`steward_online::steward::
feed` and `steward_app::update::verify`) and the built-in key, `latest.json` parses and names
the workspace version; it signs exactly the release's files, each entry equal to that file's
`.minisig`; every file verifies over its complete bytes with trusted comment `file:<name>`;
and every file the updater would choose for an install kind and target is in the release. It
cannot tell whether the code in a file is good: anyone who can push to `main` or start the
workflow gets anything signed (`SECURITY.md`, "Updates").

## Signing

Nothing that costs money (decided 2026-12-17): macOS ad hoc only, Windows
unsigned. What was found:

- Apple: Developer ID signing and notarization need the Apple Developer Program, $99 a year.
- Windows: Microsoft Artifact Signing costs $9.99 a month and is open to individuals only in
  the USA and Canada; certificates from a CA cost more.
- SignPath Foundation signs Windows binaries for free, but only for a public repository with an
  OSI license, and shows "SignPath Foundation" as the publisher. The repository is public since
  2026-12-17 (ADR-027) but has no license (ADR-013), so this waits for a license to be
  chosen. macOS stays paid either way.
- GitHub artifact attestations and Sigstore's keyless signing are free for a public repository.
  They prove which workflow built a file, not who published it, and the OS prompts stay; not set
  up.
- agent-studio pays nothing either: it is not Authenticode-signed and is ad hoc on macOS. Its
  updater downloads carry no Mark of the Web, so only the first manual install asks (its
  `docs/UPDATES.md`, "Security").

## Cost

Since 2026-12-17 the repository is public (ADR-027), and GitHub's standard hosted runners cost
nothing for a public repository. The first run started while it was still private. Should it
become private again, GitHub bills per minute (ADR-014): Linux $0.006, Windows $0.010, macOS
$0.062, with $12 included a month, rounding each job up to whole minutes. Estimates per
published version at those prices: Linux about 30 min ($0.18), Windows about 30 min ($0.30), macOS about 20 min
($1.24), plan and release $0.01, so about $1.73. The sign and verify jobs (R2) add a few
Linux minutes, not measured yet. The anchor measured so far: a cold `cargo build --release --locked --workspace -j 4` in
WSL on the development PC's i7-12700K took 6 min 09 s. Measured times of the local dry runs are in
`PROGRESS.md`.

## Release checklist

On `development`, on an explicit release request that names the version (ADR-016):

1. `cargo update` as its own commit, after reading what changed (ADR-018). The first release
   with the updater needs the real public key in `steward_app::update::PUBLIC_KEY` and both
   secrets ("The updater's signing key"); without them the sign or verify job stops it.
2. `cargo run -p xtask --locked -- version <x.y.z>`; shorten the renamed section of
   `CHANGELOG.md` to brief notes ("Release notes"), update `docs/PROGRESS.md`, and commit.
3. Run the five gates, the Linux gates with the aarch64 cross build, and the macOS type-check
   for `aarch64-apple-darwin` and `x86_64-apple-darwin` (`TESTING.md`). The toolchain is the
   pinned one, so no separate MSRV check is needed.
4. `git push origin development`, then `git push origin development:main` (a fast-forward).
   The workflow publishes the release.
5. A fix goes to `development` with the next patch number, and back to step 2.

## Local dry run

Everything but the hosted run can be rehearsed locally:

- `cargo run -p xtask --locked -- plan --repo gabaeba/steward --branch main`: only reads GitHub
  and the remote's tags.
- `cargo run -p xtask --locked -- notes` after a bump, in a throwaway clone.
- Each build job's commands with `--target`, `xtask package --out dist` and `xtask installers
  --out dist` on Windows and in WSL (also `package --target aarch64-unknown-linux-gnu` there).
  Run the job's pin step first, "Pin NSIS and WiX" with `RUNNER_TEMP` set or "Pin the AppImage
  tools" with `GITHUB_ENV` set, then export the `LDAI_RUNTIME_FILE` it wrote: `xtask
  installers` refuses a build that downloads a tool. The macOS packages are checked only on
  the macOS runner.
- Signing and the feed in WSL, where Ubuntu's `minisign` is installed, never with the real
  key: stand-ins named as the ten assets (or the packages above), a throwaway key made with
  `printf 'pw\npw\n' | minisign -G -f -p k.pub -s k.key -c test`, then
  `STEWARD_SIGNING_KEY_PASSWORD=pw xtask sign --dir <dir> --key k.key`, `xtask feed --dir
  <dir>` and `xtask check-assets --dir <dir>` on the 21 files. To run the verify job's test on
  them, put the throwaway public key into `PUBLIC_KEY` in a throwaway clone only, and run it
  there with `STEWARD_RELEASE_DIR=<dir>`; never commit that key or a secret key.
- The tag step in a throwaway clone, never pushed.
- `actionlint .github/workflows/release.yml`.

## The first release

- The first version was named on 2026-12-17: 0.1.0, the version `Cargo.toml` already
  had. The tool only moves the version up, so that once `Unreleased` was renamed by hand.
  `cargo update` then proposed only read-fonts 0.47 and skrifa 0.50, which M8 kept back
  because they add a second version of each; nothing was updated.
- `main` held only the bootstrap commit, with no workflow at all, and `beta` did not exist; the
  first `git push origin development:beta` created it and started the first run.
- Users report that GitHub refuses a push by the workflow's token ("refusing to allow a GitHub
  App to create or update workflow ... without `workflows` permission") when tags land on a
  commit whose workflow files differ from the default branch's; GitHub does not document it. A
  probe settled it for this flow on 2026-12-18 (run 50200085412, approved explicitly): on a
  throwaway branch whose commit added workflow files `main` lacked, the job's token pushed and
  deleted an annotated tag, and created and deleted a tag through the API. The branch was
  deleted afterwards; it cost one Linux minute. The reports concern tags on older commits after
  the default branch changed its workflows, which this flow never does: the release job tags
  the commit just pushed to `beta` or `main`, and `main` only ever moves to `beta`'s commit.
- The first run, 50200539367 on commit `ea71191`, published `v0.1.0` as a pre-release on
  2026-12-18, 32 minutes after the push. Job times: plan 19 s; builds Linux 23 min 1 s, Windows
  31 min 32 s, macOS 3 min 53 s; release 26 s. At the prices of a private repository that is
  26 Linux, 32 Windows and 4 macOS minutes, about $0.72, against the $1.73 estimated: the
  macOS runner was five times faster than estimated. The repository became public while the
  builds ran (ADR-027); what GitHub bills for this run is not known yet. The release holds the
  four archives and `SHA256SUMS`, its tag is annotated by `github-actions[bot]` at `ea71191`,
  and a download matched every checksum.
- On request, 0.1.0 became stable before the manual tests. `git push origin beta:main`
  fast-forwarded `main` to `ea71191` and run 50205784642 (plan 16 s, release 13 s, no build)
  made `v0.1.0` the stable, latest release on 2026-12-18, with the same archives and
  `SHA256SUMS` and notes listing every version since 0.0.0.
- On 2026-12-18, after these runs, the project dropped `beta` and pre-releases: agent-studio
  itself has only `development` and `main` on GitHub, and its beta support goes unused. The
  remote `beta` branch was deleted, and the workflow now runs on `main` only (ADR-026). The
  tag probe above still covers it: the release job tags the commit just pushed to `main`.
