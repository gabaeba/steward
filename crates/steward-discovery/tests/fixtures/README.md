# Discovery fixtures

Command output used by parser and orchestration tests. Files are byte-exact
(`.gitattributes` marks this tree `-text`; some files are UTF-16LE).

`recorded` = captured from a real tool, then scrubbed (user name replaced with
`user`, no hostnames, small excerpts only). `synthesized` = written by hand or
generated in the documented format, because no such system was available.

| File | Provenance |
|---|---|
| `versions/go.stdout.txt` | recorded: `go version`, Go 1.27.0, Windows 11 |
| `versions/node.stdout.txt` | recorded: `node --version`, Node 24.19.0, Windows 11 |
| `versions/python.stdout.txt` | recorded: `python --version`, CPython 3.13.15, Windows 11 |
| `versions/java-oracle8.stderr.txt` | recorded: `java -version`, Oracle Java 8u501, Windows 11 |
| `versions/python-store-alias.stderr.txt` | recorded: stderr of the WindowsApps `python.exe --version` Store alias (exit 9009) |
| `versions/java-openjdk.stderr.txt` | synthesized: Temurin 21 `java -version` format |
| `wsl/list-verbose-utf16le.bin` | recorded: `wsl.exe --list --verbose` (default UTF-16LE, no BOM), WSL on Windows 11 |
| `wsl/list-verbose-utf8.txt` | recorded: same with `WSL_UTF8=1` |
| `wsl/list-verbose-no-distros-utf16le.bin` | synthesized: "no installed distributions" message, UTF-16LE |
| `wsl/not-installed.txt` | synthesized: "WSL is not installed" message |
| `unix/locate-wsl-ubuntu.txt` | recorded: steward locate script inside Ubuntu 26.04 on WSL2, scrubbed |
| `unix/os-release-ubuntu-26.04.txt` | recorded: `/etc/os-release`, Ubuntu 26.04.1 LTS (WSL2) |
| `unix/uname-wsl.txt` | recorded: `uname -srm`, WSL2 kernel 6.18 |
| `unix/df-root-wsl.txt` | recorded: `df -kP /`, Ubuntu 26.04 on WSL2 |
| `unix/dpkg-query.txt` | recorded: `dpkg-query -W -f ...` with the source package and source version fields (M1), 13 base packages, Ubuntu 26.04 |
| `unix/rpm-qa.txt` | synthesized: `rpm -qa --queryformat` format, Fedora-style versions, one with an epoch |
| `unix/pacman-Q.txt` | synthesized: `pacman -Q` format |
| `unix/flatpak-list.txt` | synthesized: `flatpak list --app --columns=...` format |
| `unix/snap-list.txt` | synthesized: `snap list` format |
| `sim/locate-ubuntu-nvm.txt` | synthesized: locate output for a simulated Ubuntu with system node, two nvm nodes (npm in each, pnpm in one), cargo and rustup in `~/.cargo/bin`, Go in `/usr/local/go/bin`, dpkg-query and apt-get |
| `macos/sw_vers.txt` | synthesized: `sw_vers` format |
| `macos/ioreg-platform.txt` | synthesized: `ioreg -rd1 -c IOPlatformExpertDevice` excerpt, fake UUID and serial |
| `macos/Info-xml.plist`, `macos/Info-binary.plist` | synthesized: generated with Python `plistlib` (XML and binary) |
| `windows/uninstall-entries.json` | mixed: 7-Zip, Git, AddressBook, Connection Manager and VC++ runtime entries recorded from a Windows 11 registry (values only); update/hotfix and HKCU entries synthesized |
| `lang/npm-ls-windows.json` | recorded: `npm ls -g --json --depth=0`, npm 11.17.0 (Node 24.19.0), Windows 11 |
| `lang/npm-ls-nvm22.json` | recorded: same command, npm 10.9.9 under nvm Node 22, Ubuntu 26.04 on WSL2 |
| `lang/npm-ls-problems.json` | synthesized: npm listing with a top-level `problems` array, an invalid and a missing (versionless) dependency |
| `lang/npm-ls-linked.json` | recorded: same command, npm 10.9.9, Ubuntu 26.04 on WSL2, in a throwaway prefix where `npm install -g <directory>` linked a local package; the `npm` entry is added by hand |
| `lang/pnpm-ls-empty.json` | recorded: `pnpm ls -g --json`, pnpm under nvm Node 22 with an empty global dir, Ubuntu 26.04 on WSL2 |
| `lang/pnpm-ls-v12-wsl.json` | recorded: same command, pnpm 12.16.1 in a throwaway global directory with a local directory, a tarball and a registry package (`is-number`) installed: pnpm lists them alike, Ubuntu 26.04 on WSL2 |
| `lang/pnpm-ls.json` | synthesized: pnpm global listing with two dependencies |
| `lang/cargo-install-list-windows.txt` | recorded: `cargo install --list`, cargo 1.100.1, Windows 11 |
| `lang/cargo-install-list.txt` | synthesized: registry crates, a path-sourced and a git-sourced crate, a crate with three binaries |
| `lang/pip-list-user-empty.json` | recorded: `pip list --user --format=json --disable-pip-version-check --no-input`, pip 26.2.1, Windows 11 |
| `lang/pip-list-user.json` | synthesized: same format, names that need PEP 503 normalization and an editable install |
| `lang/uv-tool-list-windows.txt` | synthesized: `uv tool list --show-paths --show-version-specifiers` format from uv's docs, two tools (one with a specifier), Windows paths |
| `lang/uv-tool-list-wsl.txt` | recorded: same command, uv 0.13.17 with one tool (ruff), Ubuntu 26.04 on WSL2 |
| `lang/uv-tool-list-local-wsl.txt` | recorded: same command, uv 0.13.17, a throwaway tool installed from a local wheel file, Ubuntu 26.04 on WSL2 |
| `lang/pipx-list-wsl.json` | recorded: `pipx list --json`, pipx 1.8.0 with one venv (uv), Ubuntu 26.04 on WSL2 |
| `lang/go-env-windows.json` | recorded: `go env -json GOBIN GOPATH GOROOT GOPRIVATE GONOPROXY`, Go 1.27.0, Windows 11 |
| `lang/go-version-m-windows.txt` | recorded: `go version -m <GOBIN>`, Go 1.27.0, Windows 11; trimmed to three binaries and five `dep` lines for gopls |
| `lang/go-version-m-local-wsl.txt` | recorded: `go version -m`, Go 1.26.8, a throwaway module built with `go install .` from its git checkout (no checksum on the `mod` line), Ubuntu 26.04 on WSL2; some `build` lines removed |
| `lang/rustup-toolchain-list-windows.txt` | recorded: `rustup toolchain list -v`, rustup 1.29.3, Windows 11 |
| `lang/rustup-toolchain-list-wsl.txt` | recorded: same command, Ubuntu 26.04 on WSL2 |
| `lang/rustc-version.txt` | recorded: `<toolchain>\bin\rustc.exe --version` of the stable toolchain, Rust 1.100.1, Windows 11 |
| `unix/apt-get-s-dist-upgrade.txt` | recorded: `apt-get -s -q -o Dir::Cache::pkgcache= -o Dir::Cache::srcpkgcache= dist-upgrade` with `LC_ALL=C`, apt 3.2, Ubuntu 26.04 on WSL2: 55 upgrades, 2 new dependencies |
| `unix/apt-lists-stat.txt` | recorded: the `stat -c '%Y %n'` loop over `/var/lib/apt/lists/*Release`, same distro and time |
| `unix/dpkg-query-upgradable.txt` | recorded: `dpkg-query -W -f ...` (M1 format) for the 55 packages the simulation upgrades, same distro and time |
| `windows/choco-list.txt` | recorded: `choco list --limit-output`, Chocolatey 2.4.3, Windows 11 (CRLF line ends) |
| `windows/choco-source-list.txt` | recorded: `choco source list --limit-output`, same Chocolatey, only the community repository configured |
| `repo/npm-v3.json` | recorded: `package-lock.json` of npm 11.17.0 (`npm install --package-lock-only`) in a throwaway folder: workspaces, an alias, a git, a tarball and a local folder dependency, one package in three versions |
| `repo/npm-private.json` | synthesized: the same format with a private registry, a token in two addresses, no `resolved`, `inBundle`, an alias, addresses that name another package and a similar host, a folder outside, a bad name and a bad version |
| `repo/pnpm-v9.yaml` | recorded: `pnpm-lock.yaml` of pnpm 12.30.1 (`pnpm install --lockfile-only`) for the same projects, with a catalog and peers |
| `repo/pnpm-two-documents.yaml` | synthesized: the same format with pnpm's own document first, a private tarball with a token, a tarball on the public registry, a registry-qualified version, a runtime and an address as a version |
| `repo/package-engines.json` | recorded: `npm init -y`, then `npm pkg set` for `engines.node`, `engines.npm` and `packageManager`, npm 11.17.0, in a throwaway folder |
| `repo/nvmrc-windows.txt` | recorded: `node -v > .nvmrc`, Node 24.19.0, Windows 11 (CRLF line end) |
| `repo/rust-toolchain.toml.txt` | recorded: this repository's own `rust-toolchain.toml` |
| `repo/tool-versions.txt` | synthesized: a `.tool-versions` with every form in asdf's and mise's documentation: comments, alternatives, `path:`, `ref:`, `system`, `latest`, a vendor's build, a tool steward does not look for |
| `repo/yarn-v1.lock.txt` | synthesized: `yarn.lock` as Yarn 1 writes it, with one entry recorded from a published npm package (`delayed-stream`): two patterns for one entry, an alias, Git, GitHub, a tarball and a local folder dependency, a private registry, GitHub's registry, an offline mirror, addresses that name another package and a similar host, a token in two addresses |
| `repo/yarn-v8.yaml` | synthesized after entries of Yarn's own `yarn.lock`: format 8 with two workspaces, an alias, two patches, Git, a tarball with a token, a local folder and an archive address of a private registry |
| `repo/uv.lock.txt` | synthesized after `uv.lock` files uv 0.13.17 wrote offline, and accepted by it (`uv tree --frozen`, `uv export --frozen`): a workspace with two members, extras, groups, a fork, a private index, Git and an address, with a token added to both |
| `repo/pylock.toml.txt` | recorded: `uv export --frozen --offline --all-packages --all-extras --all-groups --format pylock.toml` of uv 0.13.17 on that file, Ubuntu 26.04 on WSL2; the same tokens added |
| `repo/pyproject.toml.txt` | synthesized: the `pyproject.toml` of that workspace |
| `repo/poetry.lock.txt` | synthesized after Poetry's own test fixtures (lock version 2.1): packages without a source, one from another index, Git, an address and a folder, with a token in three of them |
| `repo/workflow.yml` | synthesized: a workflow with every form of `uses` in GitHub's documentation (2026-12-24), images, an alias of a step, and texts that only look like an action |
| `repo/Dockerfile.txt` | synthesized: a Dockerfile with every way BuildKit lets one name an image, and a heredoc |
| `repo/go.mod.txt` | synthesized: `go.mod` with every form in Go's reference: a deprecation, blocks, quoted strings, exclusions, tools, a version without a module file, comments that only look like `// indirect`, replacements by a module, a version, a folder inside and one outside, a retraction |
| `repo/cargo-v4.lock.txt` | synthesized: `Cargo.lock` version 4 of a workspace: crates.io by both its sources, a private registry and a git source with a token, a source that only starts like crates.io, a path outside, one crate in two versions |
| `repo/cargo-v3.lock.txt` | synthesized: version 3 with one crate at the same version from git and from crates.io |
| `repo/cargo-v1.lock.txt` | synthesized: version 1 with `[root]`, `[[patch.unused]]` and `[metadata]` |
