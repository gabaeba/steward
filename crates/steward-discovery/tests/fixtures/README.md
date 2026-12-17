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
| `sim/locate-ubuntu-nvm.txt` | synthesized: locate output for a simulated Ubuntu with system node and two nvm nodes |
| `macos/sw_vers.txt` | synthesized: `sw_vers` format |
| `macos/ioreg-platform.txt` | synthesized: `ioreg -rd1 -c IOPlatformExpertDevice` excerpt, fake UUID and serial |
| `macos/Info-xml.plist`, `macos/Info-binary.plist` | synthesized: generated with Python `plistlib` (XML and binary) |
| `windows/uninstall-entries.json` | mixed: 7-Zip, Git, AddressBook, Connection Manager and VC++ runtime entries recorded from a Windows 11 registry (values only); update/hotfix and HKCU entries synthesized |
