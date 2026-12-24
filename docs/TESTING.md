# Testing

```sh
cargo test --workspace --locked
```

## What is covered

| Area | Where | Kind |
|---|---|---|
| Version extraction, sanitizing, timestamps | `steward-core/src/text.rs` | unit |
| Version ordering per scheme (SemVer, PEP 440, Debian, RPM and RPM EVR, Go modules, dotted): at least 20 strictly increasing cases each, checked pairwise, plus equal and rejected versions; which changes are a new major version | `steward-core/src/version.rs`, lists in `steward-core/tests/fixtures/versions/` | fixtures |
| Version requirements: every row of the tables in Cargo's and npm's documentation with the versions it allows and the ones next to them, npm's other spellings, texts that are no range, versions that are not SemVer | `steward-core/src/range.rs` | tables |
| Diff (added, removed, version with direction, OS, not-compared sources, candidates never compared) | `steward-core/src/diff.rs` | unit |
| Diagnostics (disk thresholds and dedupe, PATH, multiple installs marked on/not on PATH, Windows-style paths case-insensitive, WSL configuration notice) | `steward-core/src/findings.rs` | unit |
| What a repository asks for against a scan: a healthy project gives nothing; a scan that is missing, old, failed in part or found a tool that did not answer is "not known"; one that fits but does not come first; nothing found, with every file named; Corepack, pnpm, yarn and shims never called wrong; demands of one folder that exclude each other; toolchains by rustup's names (dates, platforms, pre-releases, names of one's own), and a distribution's Rust before rustup's; npm beside the Node a version file picks; `rust-version` as a least version against the nearest toolchain file; packages in several versions | `steward-core/src/project.rs`, `repo.rs` | tables |
| `.wslconfig` and `/etc/wsl.conf` checks: a recorded `.wslconfig` from the development PC and a recorded `wsl.conf` give no issues; synthesized files cover unknown sections and keys, invalid booleans, sizes, numbers and enum values, unrecognized lines, settings before any section, case-insensitive matches, quoted values, a BOM and empty files | `steward-core/src/wslconf.rs`, files in `steward-core/tests/fixtures/wslconf/` | fixtures |
| `wsl.exe --list --verbose` (UTF-16LE with and without BOM, UTF-8, no distros, not installed, garbage), scan selection; `.wslconfig` missing, present with an issue, unreadable | `steward-discovery/src/wsl.rs` | fixtures |
| os-release, uname, sw_vers, df, dpkg, rpm, pacman, flatpak, snap, locate output, WSL skip decision; `apt-get -s dist-upgrade` (recorded: 55 candidates attached to a recorded dpkg listing, 2 new dependencies; multi-origin, `pkg:i386`, garbage) and list file dates; `apt-cache policy` (recorded, with a vendor archive and a local package added through a throwaway apt configuration): distribution packages told from others, superseded versions, garbage; a candidate's archives (forms recorded with a throwaway apt configuration) | `steward-discovery/src/unix.rs` | fixtures |
| Locate script run with `/bin/sh` (skip `/mnt/<drive>` only when asked) | `steward-discovery/src/unix.rs` | real process, unix only |
| Java (with its vendor), Go, Python, Node version outputs; install hints; dedupe; tool names safe for argv | `steward-discovery/src/tools.rs` | fixtures |
| npm (with problems and a dependency without version), pnpm, `cargo install --list` (registry, path and git sources, several binaries), pip user list, pipx list (recorded), PEP 503 names, uv tool list (synthesized and recorded), `go env` binary directory, `go version -m`, `rustup toolchain list -v`, toolchain `rustc --version`; garbage rejected, empty listings accepted | `steward-discovery/src/langpkg.rs` | fixtures |
| Registry uninstall filter, Windows 11 naming, verbatim paths, PATH walk, `choco list --limit-output` (recorded, garbage rejected), winget never run | `steward-discovery/src/windows.rs` | fixtures; PATH walk on Windows only |
| `Info.plist` XML and binary, bundle identifier | `steward-discovery/src/macos.rs` | fixtures |
| ioreg UUID, machine id hashing | `steward-discovery/src/identity.rs` | fixtures |
| WSL argv building and rejection, missing program, timeout kill | `steward-discovery/src/exec.rs` | unit + real process |
| Simulated WSL Ubuntu (system node + two nvm nodes, dpkg only), timeouts, non-zero exits, garbage output, unreachable distro, control characters | `steward-discovery/tests/orchestration.rs` | fixture runner |
| Language packages in the simulated Ubuntu (npm per nvm node with distinct keys, npm exit 1 with problems, cargo, rustup with its toolchain's rustc, Go with a missing binary dir, pnpm/pip/uv unavailable), garbage from one listing, a timed-out install, skipped when the locate step fails; Windows mode (managers run directly, pip/pip3 per directory, pnpm global dir listed once, a failing toolchain rustc) | `steward-discovery/tests/orchestration.rs` | fixture runner |
| Fresh migration, idempotent reopen, newer schema refused, v1 database (`tests/fixtures/v1.sql`) migrated to v14 with every scan intact, identity backfilled per source, no candidates, no expected findings, no evidence and no failed attempts, four concurrent opens of one v1 file, unknown stored scheme, exact roundtrip (with candidates), retention (default and set, never below the scan just saved), previous-scan lookup, component order; expected findings: mark and unmark, per environment, item order ignored, changed or added items not expected, re-marking replaces, deleted with their environment; evidence: exact roundtrip, replaced per question under the same id, deleted after it expired, emptied by v6, only endoflife.date's deleted by v7 and only the registries' by v11, which also deletes the readings of repositories, while the scans stay; a v11 file keeping its scans and readings, which then say that versions of tools are not known; marks of a repository's findings: none without a reading, kept by the next one, deleted with it; failed attempts: exact roundtrip, a later one replaces the earlier, reason cut at 500 bytes, deleted by an answer to the same question only, pruned by the time they failed | `steward-store/tests/store.rs` | temp SQLite |
| Code for every earlier schema refuses a v14 database | `steward-store/src/lib.rs` | temp SQLite |
| Settings: missing file gives defaults (and their JSON form), partial file with unknown fields and a BOM, invalid JSON, unknown enum values (including `"stopped": "start"`), history out of 2 to 1000, waiting periods over 365 days, notifications on unless the file turns them off, unknown sources and exclude patterns with a star in the middle named with the file, atomic save creating the directory and leaving no temporary file; scan options from settings never start a distro; expected findings split out until their items change; export with every scan newest first, machines, marks, failed attempts and only the readings still allowed; data deletion. No test calls `delete_notification_registration`: that it leaves the registry alone for any database but the default one is checked by a real run, not by a test | `steward-app/src/lib.rs`, `steward-app/src/settings.rs` | unit, temp files |
| Update candidates in the simulated Ubuntu (55 attached to a recorded dpkg listing; base packages with 52 unmatched), apt-get failing or printing garbage, no dpkg packages, no apt-get; `/etc/wsl.conf` present, with issues, missing (exit 3), unreadable; Chocolatey listing through the probed `choco`, failing and missing; its packages public only when the community repository is the one source, others never named | `steward-discovery/tests/orchestration.rs` | fixture runner |
| The rules of ADR-021 row by row and where two apply at once, with the edges of both waiting periods and a date in the future; the user's own periods; what an explanation says besides its first reason | `steward-app/src/updates.rs` | unit |
| Policies: a missing file and no matching rule give Level 1; strict parsing (a BOM accepted; not JSON, no `rules`, an unknown field in the file and in a rule, an unknown manager, Level 3, a level above 3, a negative one, level and block together, neither, an empty reason, a package without its manager, malformed environments), every error naming the file; each pair of levels (global, environment, manager, package and their combinations) both ways, a refining level lifting a block and a refining block stopping a level; the block for an environment that an allow for a manager, or a rule for a package, does not lift, and the rule naming both that does; rules with other values refining neither way; ties (block over level, lower level first, two blocks with different reasons) and each case with the file reversed; matching by environment without case and PyPI names by PEP 503; the explanation naming the rule beaten, tied with or refined; the precedence order | `steward-app/src/policy.rs` | unit, temp files |
| Standing authorizations: strict parsing (a BOM accepted, a missing file meaning none; not JSON, no `authorizations`, an unknown field in the file and in an entry, an id not 12 lowercase hex digits, a repeated id, times that do not parse or are not in the form steward writes (February 31, second 60, a fraction), `expires` not after `created` or more than 90 days later while exactly 90 is allowed, malformed environments and a Docker Desktop distro, an unknown manager and rustup, a package that fails its check, no labels, Update with caution with its own reason, another label), every error naming the file and the entry; each condition of what one covers flipped on an otherwise covered action (environment, without case; manager; package, PyPI names by PEP 503, any package when none is named; a label not named and Security update recommended only when named; not prepared, with the policy's words below Level 2; plan-only manager, root rights, not executable; an update undone after a verified run of its id; SemVer major jumps including 0.y, PEP 440 epochs and first release numbers, pre-release targets, equal, lower and unparsable targets; minor and patch jumps covered); from `created` until just before `expires`; the smallest covering id whatever the order of the file, and `mark`; `new` (an id from the content, 1 and 90 days allowed, 0 and 91 refused, Update with caution and pip refused); add and revoke (roundtrip, an id already there, an unknown id, a file they cannot parse left unchanged, no temporary file left); the scope with covered and why not | `steward-app/src/authorize.rs` | unit, temp files |
| Maintenance: `list` takes only covered actions, in plan order, with their authorization, and says why one with old answers or not prepared cannot run; `run_all` runs all that end verified, stops after a failed, refused, cancelled or interrupted one and after an error, starts none once stop is set, gives each item the Cancel in the shared slot before it reads stop, and a Ctrl+C during the first item cancels it and stops the rest | `steward-app/src/maintain.rs` | unit, fake runs |
| The planner: each label's status (three refused with their words, waiting not proposed, no label not listed) and the higher risk; no action type for runtimes, Go binaries and the operating system; the command of every manager pinning the judged version (`npm.cmd` in Program Files quoted, nvm's npm with its directory first, apt with the binary package, its binary versions and `sudo`); the scan's OS deciding how a command is written (apt on a Linux host without a location and pip on a macOS host get shell quoting and a terminal, a Windows host a Command Prompt); hostile names (`--registry=x`, `-g`, `a;b`, a space, `$(x)`, non-ASCII, empty, a newline) and versions for every manager, and apt names Debian Policy refuses; each mandatory restriction with its reason (Docker Desktop, each kernel and driver pattern, an unknown program) and a kernel tool let through; a stopped distro's precondition; root and administrator rights never executable; several uv or rustup installs and non-stable toolchains as no action; Level 0, 1 and 2 and a block, plan-only managers (pnpm, rustup) at Level 2, refusals ahead of Level 0, the status order; rollbacks; the id stable and different for each of its five inputs; the full disclosure of an action and of a reinstall, line by line, as both front ends show it, and the authorization line of a covered action | `steward-app/src/actions.rs` | unit |
| The action history: rows kept in order with an exact roundtrip, the detail cleaned and cut at 500 bytes on a character boundary; `UPDATE`, `DELETE` and `INSERT OR REPLACE` onto an existing id refused by the triggers with the row unchanged, an unknown state refused; unfinished actions are those whose newest row is `approved` or `started`; a v8 database migrates to v9 with its rows | `steward-store/tests/store.rs` | temp SQLite |
| One manager's listing (`langpkg::list`) gives the scan's keys and versions for npm (with problems), uv and pipx, through the own-dir-first script on unix; a failed listing is an error with its first line | `steward-discovery/tests/orchestration.rs` | fixture runner |
| Where steward runs decides what it prepares: from Windows the host and a WSL distro, from a Linux or macOS host only the host, inside a distro only that distro, each refusal with its why; the apply hint in a prepared action's why; reinstalls: only from an action whose newest row is `verified` and whose target the scan shows, installed and target swapped with the argv rebuilt and its own id, prepared only at Level 2, where steward runs and with a registry answer listing the old version, otherwise recommended or blocked with why, and not listed at Level 0; through a real store, the registry answer counts only when less than 24 hours old, listing the old version and not withdrawing it; the plan marking the minor update an authorization covers and not the major one, nor the reinstall | `steward-app/src/actions.rs` | unit |
| Running an action, with fake runners and a fake clock: verified (approved, started and verified rows with the full identity, exit code and duration, the exact command once); each failed precondition refused without running the command (another installed version, the package gone, a failed listing, a stopped, missing or unlisted distro, no `/usr/bin/timeout` in a distro or on Linux while macOS is not asked, a user id of 0 or a failed `id -u`, a command the real runner's rules refuse, recorded `refused` with no `started`); a running distro listed through the own-dir-first script; failed on a non-zero exit with `CommandOutput::failure()`, on exit 0 with the old version or no package, and when the program cannot start; interrupted on a timeout; Ctrl+C before the start cancels without listing or running anything, and one during the checks still stops the start; recovery of approved-only and started actions, finished ones untouched; no action while an interrupted command may still run (refused 1 ms before its limit, allowed at it, only after `started`, nothing recorded); a second lock refused while the first is held and free after it; `ACTION_ENV` equals the guards without the two offline ones plus `UV_PYTHON_DOWNLOADS=never`; the exact WSL argv (timeout wrapper, own-dir-first only for npm) and its refusals; the 124/137 rule only for a wrapped command, steward's timer 60 s after `timeout` and at the timeout without it; output lines cleaned, shown and kept up to 1 MiB; only a prepared id is chosen, with its words; answers older than 24 hours refused; the plan made again after the yes must resolve to the same command; `prepare` with a reinstall's disclosure and what it goes back from, and refusing what is not prepared or has old answers; `approved` failing with nothing recorded when the plan made again differs, lost the id or could not be made; when a started command ends at the latest; reading when it started cancels nothing; the approval's words with and without a reinstall and with an authorization, which comes first so that the stored detail names it even with a 200-character package; `approved` with an authorization refusing, with nothing recorded, when the plan made again no longer shows it or shows another | `steward-app/src/apply.rs` | unit + fake runners |
| After an action only a distro listed as running right then is scanned (stopped, missing, list unreadable) | `steward-app/src/lib.rs` | unit |
| A probe started `in_own_group` leads its own process group, a default probe stays in steward's (unix only: `ps -o pgid`) | `steward-discovery/src/exec.rs` | real process, unix only |
| A relative program refused, the action environment as a real `cmd.exe /c set` or `/usr/bin/env` prints it, and a real slow process (`PING.EXE` on Windows, `/bin/sleep` on unix) stopped after its 1 s timeout and reported as one (with `taskkill /T` on Windows, `timeout` or the process group on unix) | `steward-app/src/apply.rs` | real process |
| `steward apply` on a made-up npm package in a temp database: an unknown id, a reinstall that is only recommended (its disclosure saying steward does not run it), then one prepared by a Level 2 rule for that package only, refused without a terminal and with `--json` without `--yes`, its disclosure first (on stderr with `--json`), nothing recorded; `steward history` as text and JSON; the export's `actions` and schema 9; `data delete` naming the action history | `steward-cli/tests/cli.rs` | real binary, temp files |
| `steward authorization` and `steward maintain` on a made-up npm package prepared by a Level 2 rule, in a temp database with a temp `--config`: `path`; `add` showing what it grants and refused without a terminal and with `--json` without `--yes`, nothing written; `add --yes` with its scope; `show`; `plan` naming the authorization in its rows, the action's disclosure and the JSON; `maintain --dry-run` listing the command, the authorization, the disclosure and the scope; `maintain` refused without a terminal and with `--json`, the list first, nothing recorded; `data delete` saying the file stays; `revoke`, then nothing to run; an invalid file stopping `plan`, `maintain` and `show` with its name, and `add` leaving it unchanged. No test passes `--yes` to `steward maintain` | `steward-cli/tests/cli.rs` | real binary, temp files |
| Labels of a whole check from the store alone, equal to what the check reported: one expected label per component; answers count for exactly 7 days, and not when the clock was ahead; each of the eleven sources down in turn takes labels away and improves none, and what it failed to answer never reads "not asked yet" (asked and failed, or not asked because the source was given up on); nothing asked yet; a source refusing during a later check keeps its labels from answers of 3 days before, names the source, day, reason and whether it was asked, also in JSON, leaves out failed release notes and advisory records and failures older than the answer, adds the failure to "too long ago", and is cleared by the next answer; a sent failure named before a later one not sent; no failure named for OSV answers of a release OSV does not cover; a document asked again for one product names no failure for another whose answer was still fresh; a later OSV page never sent and a batch never sent after a refusal, worded as asked and not asked; release notes and advisories that give orders; a candidate from another apt archive; advisories fixed, brought and known under other names; runtimes that are the newest of their line, supported and ended; macOS | `steward-app/tests/check.rs` | recorded answers, temp SQLite |
| Candidate text in `steward inventory`; updates by label and reason, with the sources that could not renew their answers; an explanation with numbered sources and its failed attempts; check output: installs of one source package on one line, open advisories as counts, what is missing with its reason | `steward-cli/src/output.rs` | unit |
| Origin of language packages: linked npm (recorded), another npm registry, pnpm 12 (recorded: it does not say where a package is from), `link:` in pnpm, editable pip, uv tool from a local wheel (recorded) and from git, pipx by name, extra, path, URL and with another index, Go build without a checksum (recorded), `GOPRIVATE` patterns as in `go help private`; none of them keeps its public ecosystem | `steward-discovery/src/langpkg.rs` | fixtures |
| Registry addresses (npm scopes, index prefixes, Go capitals) and refused names; npm, crates.io, PyPI and Go answers (recorded, trimmed): latest, dates, yanked, deprecated, removed packages, at most 1,000 releases and a mark when there are older ones; OSV batch request and answer (recorded), advisory records (recorded) and a hostile one; HTML, empty and wrong-shape answers rejected; OSV ecosystem only for Ubuntu and Debian themselves | `steward-online/src/parse.rs`, files in `steward-online/tests/fixtures/` | fixtures |
| Chocolatey's feed (recorded: one package, none; cut off, two packages, a page instead of a feed, names with a quote refused); repositories named by npm and PyPI | `steward-online/src/parse.rs` | fixtures |
| Release lines: Node.js index (recorded: pre-releases skipped, newest security release apart from the newest), Go list (recorded), endoflife.date (recorded: ended lines, Windows editions, unknown product); other shapes rejected | `steward-online/src/lines.rs` | fixtures |
| GitHub: repository addresses in eleven spellings and refused ones, tags that belong to another package, module directory or version, notes of one version (recorded), two candidates give none, hostile text cleaned and cut | `steward-online/src/github.rs` | fixtures |
| steward's feed (synthesized): version, date, notes cleaned and cut at 8 KiB, an address in it not kept, unknown fields ignored; wrong types, a version that is not plain x.y.z, a body over 64 KiB and a signature over 1 KiB refused; release addresses only from a plain version and a plain file name | `steward-online/src/steward.rs` | unit |
| The updater: the version decision (newer, equal, older, not plain); the feed asked (newer, up to date, older, 404 as no information, a bad feed, no network); the `install-kind` marker in each of its three places, the first found winning, unknown words refused; the release file of every kind on every target (36 cases, the `.deb` notice); signatures made with minisign 0.12: the good one, changed bytes, a cut file, a changed trusted comment, another key, a comment for another format, another version or minisign's default comment, no entry, a legacy signature, an unreadable signature or key, no key built in; a download returned only verified, nothing asked without a key, a signature or an address; the report of `steward update` with and without a marker or key, the `.deb` needing no key, and when a copy can install (a newer release, a file for it, a key; never when up to date, for a `.deb` or without a marker); every program the install steps run, by absolute path with fixed arguments (the NSIS setup with `/P /NS`, `/R` only for the window; msiexec in System32 with `/i <msi> /passive /norestart`; the system's `tar` with `--no-same-owner -xf <file> -C <folder>`; the new copy after a replacement for each kind and target), and programs by relative path refused without starting anything; the swap of an archive's entries on temp folders (each set aside as `.old`, a stale `.old` removed first, the user's own files untouched, and on Windows a stale `.old` still in use named as such with nothing changed) and its rollback with each of its five renames failing in turn; an AppImage replaced in place with its permissions and no temporary file left, a file left at the temporary name replaced and on unix a link there not followed, `APPIMAGE` refused when missing, relative, a folder or absent, and refused when the program does not run from under an absolute `APPDIR` (an `APPIMAGE` and `APPDIR` inherited from another AppImage, no `APPDIR`, a relative one, a folder whose name only starts the same); the archive root of the CLI and of the macOS archive's window, the app bundle, the files each published archive must hold; nothing asked or installed without a key, and a file that fails its check never written or unpacked; a download saved in its version folder after older version folders were removed, nothing else | `steward-app/src/update.rs` | unit, fixtures (synthesized), temp folders |
| `steward update` installs only after a yes: `--yes`, or a clear yes on a terminal; refused without a terminal and with `--json`; the question it asks | `steward-cli/src/main.rs` | unit |
| Which installed components are which product: Java versions across spellings, distribution runtimes left out, PyPy and a user's own Go program too, packages named like a runtime, Windows editions | `steward-app/src/products.rs` | unit |
| One request per second, ten per minute for Chocolatey, thirty per check for GitHub with their retries, a repository GitHub blocks or cannot serve does not stop the others, retries with growing waits then a full stop, 403 and 429, `Retry-After` short, long and as a date, redirects within the host and refused elsewhere naming the host, GitHub's chain to its release host for steward's sources only (plain HTTP, another host, too many refused), size cap, expiry from `max-age` | `steward-online/src/fetch.rs` | scripted answers and clock |
| The real client refuses plain HTTP before connecting, and reads a 304 that says gzip without a body (a server on loopback) | `steward-online/src/http.rs` | unit |
| The whole check: every request of a run compared with the dry run's list, a check stopped during a request or during Chocolatey's wait for its turn (nothing sent after it, the answer on its way kept, only sent requests counted, no failed attempt stored for what the stop kept from being asked, while a request that failed with its retries before the stop keeps its failed attempt, the rest asked by the next check), private and excluded names never sent, newer versions and fixed advisories, apt candidates with an unknown source version, a distribution release OSV does not cover, scans from before origins were known, excluded names however they are spelled, part of the answers stored or expiring during the check, fresh answers not asked again, expired ones revalidated with `If-None-Match` and kept on 304, `--refresh`, no network (also with expired answers stored), advisory pages combined or the list refused, disabled sources (steward's own feed among them), steward's feed listed with both of its hosts, asked once per check and reported (newer, no feed yet: HTTP 404, failed) with nothing stored about it, a package the registry does not have; seven checks in a row over two days with every source, each compared with its list; runtimes within their release line, support dates also after time passed; a runtime installed later not hidden by a 304; repositories asked for only when the list names them, also when the registry names another one meanwhile; 35 repositories all asked within two checks; notes from another time refused; answers still fresh kept when asking again for another product fails; beta and nightly toolchains | `steward-app/tests/check.rs` | recorded answers, temp SQLite |
| Repositories in the check: every request of six checks over two days compared with its list, with five repositories named and one that is not (Cargo, npm, pnpm, Yarn and Go with and without the confirmation, professional, inside a professional one, lock files that cover other folders) alone and beside the host; nothing marked private in any request; one question for a package of several repositories; no version asked about that is neither in the list nor from a registry; GitHub never asked about them; each reason a name stays; the registration file changed or invalid between the list and the first request; a reading that has a professional folder in it refused; newest allowed and newest version, withdrawn ones never recommended, advisories of direct and indirect packages, labels; a failed source never "nothing found"; 51 advisory records read over two checks, direct packages first; the same labels for installed packages as without a repository | `steward-app/tests/check.rs` | recorded and made-up answers, temp SQLite |
| Every way a package of Yarn can be private, the same way: for Yarn 1 each kind of address (another registry, host, port, protocol or name, a user in it, none, a folder of files), a dependency on an address, a folder or Git, an alias, own scopes and those of another repository, a line only an unread member asks for; for Yarn 2 and later the confirmation and every form of a resolution | `steward-app/tests/check.rs` | made-up files, temp SQLite |
| Every way a Go module can be private, from the text of the files to the names a check would send: without the confirmation, with another ecosystem's, of the own owner or host, of another repository's, replaced by a folder or a module in `go.mod` or `go.work`, needed only by such a folder, files that were not read or are in the middle of a merge, no host, no version; npm's files holding back nothing of Go's nor the other way round; a reading of an earlier steward holding back everything with an owner in every repository | `steward-app/tests/check.rs` | made-up files, temp SQLite |
| The window's program without its window: on Windows it is built as a window program, so no terminal opens beside it, and `--help`, `--version` and a wrong option still print and exit as before | `steward-gui/tests/program.rs` | the built program |
| The newest version requirements allow: Cargo, npm and Go, several members, the version tagged as the latest, withdrawn ones, and each case where it is not known | `steward-app/src/dependencies.rs` | unit |
| Appearance settings: a value of the wrong type or range falls back and is named, unreadable custom themes are written back unchanged, a second theme of one name is refused; a theme file read back, and one with another version, no name, a long name, a missing or wrong color, no JSON or more than 64 KiB refused with why; hex colors; free names and what showed a deleted theme | `steward-app/src/appearance.rs` | unit |
| Themes: every text color on every surface of every built-in theme at 4.5 to 1, and at 7 to 1 with more contrast, also for themes of one color; a missing theme or one of the other mode falling back; editing a built-in theme changing only its copy; renames, duplicates and imports; colors to hue, saturation and value and back | `steward-gui/src/theme.rs` | unit |
| Desktop window logic: the summary under the Overview's heading claiming nothing is wrong only when every environment was scanned and every check ran, and naming an old scan; environment rows (the system disk, what WSL reports as used, a disk that was not measured, never scanned); findings in words; which environments a scan covers next; the disclosures of an action and of a check taken apart without losing a word; overview answers for a healthy machine, findings with a warning and a failed capability, and nothing scanned; the attention list (warnings first, environment named); selection from `open_on` and its fallback; inventory filter by kind, case-insensitive search on name, key and location, sort on every column both ways, kind counts, 5,000 rows filtered and sorted; candidate and "(inferred)" text; change groups with directions, not-compared sources, one scan and never scanned; distro toggles to `wsl.scan`/`wsl.distros` (including "all running" and Docker Desktop); stopped distros asked about only with `ask`, declined ones dropped, `allow_start` only on yes; labels, relative times, environment cards; loading a real temp database and marking and unmarking a finding, and judging its updates from a stored answer with the settings passed in; the environments a check covers (one, or all with a usable scan, never scanned and pre-v5 scans named); the attention summary counted by update groups (a security update, a migration, an ended line with or without a label), its environments, singular and nothing; the notification decision; links that may open (`https://github.com/` only, hostile addresses refused); the Exclude names and waiting-period fields (valid values saved, invalid ones refused with the settings rules); overview answers from updates (security updates urgent, safe ones with the low-confidence count, ones to avoid, never checked, and a selection not checked although another environment was); update groups in label order with low confidence marked; a Chocolatey package and a runtime of one name and version told apart; ended release lines listed once per group with names that differ from their update rows; the attention banner worked out again from the current data; the Updates card (the running version and kind, a newer release with its date and notes, Install steward X only when the copy can install it, with what it does per kind, otherwise the `.deb` notice or why not, and nothing to offer when up to date, without information or older), and a check's status line naming a newer steward; what may start while something else runs (`refused` for each of Scan, Check, Delete, Install, an action and closing, with every busy flag alone: the update's texts kept, an action refused while a scan, a check, a deletion, an update or another action runs or is open, and everything else and closing refused while an action runs), closing refused with the time the timeout ends a started command, Cancel before and after the start, Approve and run offered only for what `prepare` accepted and when nothing else runs, the output box keeping the last 200 lines; the plan made from the settings and policy files beside the settings file in a temp database (Level 1 without a file, an action and a reinstall prepared at Level 2, answers two days old refusing it, an invalid policy or settings file refusing the plan while the labels still show), the action rows grouped as `steward plan` lists them with their command, why and policy decision, filtered by environment, the counts of what is not listed, the result panel (verified, failed, cancelled, nothing run, the scan or why there was none, the reinstall offered or not), the history as runs (an id that recurs, newest first, each state filter including Open, by environment), the Overview's count of what awaits approval per environment, open actions named only while the window runs none, interrupted ones until a scan after them, and each rule with the actions it decides; the authorization a row names, the plan marking what `authorizations.json` covers and an invalid one refusing the plan, how many prepared actions in the selection an authorization covers, and each authorization's actions covered or why not | `steward-gui/src/model.rs` | unit, temp SQLite |
| Which files of a repository are opened: `select` on listings that lie (`..`, absolute, empty parts, backslash, drive, control and direction characters, other names, skipped folders in any case), links, other kinds, nested repositories, every limit with one more than it allows; on real temporary folders nothing but the listed files (a marker in `.env`, `.npmrc`, `.git`, hidden and skipped folders and a nested repository never shows), nothing through a junction or a link, `read_file` alone refusing the same, a file and a folder only in the cloud, a file that grew, a `.git` that is a link not followed, a withheld folder not entered; the folder's own rules (no `.git`, home, a root, a link, missing) | `steward-discovery/tests/repo.rs` | real files; junctions and the offline attribute on Windows, symbolic links on unix |
| Repositories in a distro: only `/bin/sh` with the three fixed scripts and the exact arguments, long lists in parts, answers whose sizes do not add up refused as a whole, every exit code, part of the folders unreadable, what a script printed never in an error, a `.git` after 20,000 folders still counted, a listing that may be cut refused, withheld folders given to `find` as escaped patterns and dropped again | `steward-discovery/tests/repo.rs` | fixture runner |
| The repository scripts run with `/bin/sh` and GNU find: the same reading as the host's own walk, links, a nested repository, a folder name with a newline and one like an option, the home folder through a link; the listing script's own output names nothing of hidden, skipped and withheld folders | `steward-discovery/tests/repo.rs` | real process, Linux only |
| Cargo, npm and pnpm lock files package by package (name, version, origin, who asks for it and how), with and without a lock file, aliases, renamed and duplicate versions, two YAML documents; what counts as public (addresses of another name, a similar host, a token in an address, registry-qualified and address keys, and anything without a lock file never do); no address, token or hash in any reading; unknown versions and invalid files named without quoting them; anchors, aliases, tags, repeated keys and deep nesting of YAML refused; the npm scopes of the repository's own packages (its `package.json` files, workspaces, folders, links, a package from another registry, also GitHub's, not from a mirror of npm's) and when not all are known; lock files that also cover a folder outside, a local tarball, a twin of the same name and version, or folders that were not read; the deepest TOML the crate accepts read without ending the process; hostile sizes (long names, repeated and renamed entries, too many packages, declarations and lines) bounded; every fixture cut short and with bytes changed never panics | `steward-discovery/tests/repo.rs` | fixtures |
| `yarn.lock` of Yarn 1 and of Yarn 2 to 4 package by package, workspaces by their patterns, members that were not read, `resolutions`, aliases, patches, archive addresses, both forms of keys, keys over several lines; formats steward does not read, Yarn 6's among them; two lock files in one folder never mixed | `steward-discovery/tests/repo.rs` | fixtures |
| `go.mod` and `go.work`: every form of a line, blocks, quotes, comments, tools, replacements by version, folder and workspace, the owners of modules and when not all are known, exclusions, files for a Go before 1.17; what Go could not read refused by line without quoting it; no address and no replacement in a reading | `steward-discovery/tests/repo.rs` | fixtures |
| The names in the script that lists a distro's files are the ones that may be opened | `steward-discovery/src/repo.rs` | unit |
| Versions of tools a repository asks for: every form of the eight files and fields, a recorded `package.json`, `.nvmrc` and `rust-toolchain.toml`, inherited and lost `rust-version`, the old toolchain file beside the new one; what is no version, range or known name (a folder, a hash, a platform, a token also behind a hyphen, an address, a long number, two lines, control characters, 5,000 brackets) never in the reading; more than 2,000 of them; a reading with 400 manifests and every kind of bad version file equal to one without them except for the demands; more than 400 and more than 1 MiB of them; a folder named `rust-toolchain` still searched | `steward-discovery/tests/repo.rs`, fixtures in `tests/fixtures/repo/` | fixtures, fixture runner, temporary folders |
| Registered repositories: strict parsing with the file and the entry named (a missing kind, `read_offline` on a personal one, the fields for sending on a professional one, an unknown and a repeated field, names, scopes, environments, paths, duplicates); an invalid file never rewritten; `add` resolving the folder, not looking at a professional one, and refusing a network path before it looks at it; a professional one not read without `read_offline`; readings deleted when no entry allows them; a professional folder inside a personal repository left out, also of an earlier reading and when it may be read by itself; one folder seen from Windows and from a distro, of one kind only; which repositories can be online; one failure not stopping the others; a stopped, busy, unknown or Docker Desktop distro and an unreadable list running nothing | `steward-app/src/repos.rs` | unit, temp files, fixture runner |
| Readings in the store: the last one replaces the earlier, roundtrip, deleted by environment and path; a v9 database keeps its rows | `steward-store/tests/store.rs` | temp SQLite |
| What is left out of a configuration file: about 170 made-up secrets, each checked for any four of its characters (every format, several lines, strings in strings, comments, here-documents, continued lines, XML, sections, commands, addresses, tokens, random text), and about 150 harmless lines that must stay whole; what stands beside a secret; the same result for any secret at a place; values without an end; files refused whole; refused names with their neighbors; UTF-8 and UTF-16, line ends, control and zero-width characters; text of an earlier filter; 3,000 random texts without a panic and stable on their own result | `steward-core/tests/config.rs` | tables |
| The line diff: hunks and their numbers, lines left out on both sides, 3,000 random texts against a plain longest common subsequence, large texts over its bounds still true | `steward-core/tests/linediff.rs` | tables, brute force |
| Reading a registered configuration file: its real path only, a junction or link, a folder, missing, over 1 MiB, only in the cloud (Windows), `/proc`; a distro's answer whole or not at all; the real script with `/bin/sh` (odd names, links, a pipe; Linux only) | `steward-discovery/tests/file.rs` | real files, fixture runner |
| Registered configuration files: strict parsing, refused names (typed, behind a link, written by hand), a closed professional repository, a distro's Windows drive, only a changed file stored, one failure not stopping the others, a stopped or unknown distro, removing and an earlier filter's text checked in the raw bytes of the database and its log, the export; line ends as one change, a long line cut around its difference | `steward-app/src/files.rs` | unit, temp files and SQLite |
| Snapshots in the store: the limit, deleted text of many sizes gone from the raw bytes, a second connection in the way, an earlier filter's text never given out | `steward-store/tests/store.rs` | temp SQLite, raw bytes |
| `steward file` with the real binary: every command as text and JSON on made-up files with a secret of each kind; the marker in no output, error, debug log, export or byte of the database | `steward-cli/tests/cli.rs` | made-up files in a temp folder, temp `--db` and `--config` |
| What a history of scans says: a table of made-up series with the exact sentence for each case (one value, many on one day, too few, one far off, values that only swing, a lasting step day by day, a gap, a time limit, a new steward, a new system version and two of them, other hardware, a distro registered again or started for the scan, another disk, a pace and a single step); random series in which a likely regression always has five days on each side, counted again by the test; the same judgement after thinning; numbers at the end of 64 bits. All long series are made up: nobody has a long real one yet | `steward-core/tests/history.rs` | tables, random series |
| The history in the store: written with the scan or not at all, the last stored scan of a day outliving the others, 1,825 days, a changed retention, two stewards at once, one environment never touching another; filled once from old scans, also after a failed try, with damaged values, lost pages of the file and four stewards at once | `steward-store/tests/store.rs` | temp SQLite |
| `steward performance` with the real binary on made-up scans, as text and JSON; the values of two real scans in the export and of scans that are gone | `steward-cli/tests/cli.rs`, `steward-app/src/lib.rs` | made-up scans in a temp folder |
| `steward health --repo`: a repository in a distro never compared with the host, the latest scan counting, an old reading, files that were not read, a professional repository refused, marks that outlast scans and readings and go with the repository, other projects' versions only from the same environment | `steward-app/src/health.rs` | temp SQLite |
| The window's Repositories page: the words of a row and of an opened repository in each state (fits, does not, nothing asked for, not known, read by an earlier steward, never read, professional with and without `read_offline`, an environment never scanned), what counts for the sidebar and the Overview, the environment selector; a reading no entry allows any more not shown and not deleted by looking; an invalid file as an error naming the entry, no database made by looking; the updates of two lock files with one package told apart; packages listed under their project, filtered and searched; the list of a check about the one personal repository, with no environment and the settings as their file has them, refused for a professional one; marks only for the entry and the finding that were shown | `steward-gui/src/model/repositories.rs` | temp SQLite and files |
| The window's Config files page: the words of a row in each state, nothing said of a change without a comparison, a comparison that counts only for the same file and its newest snapshot, the lines, numbers and notes of a diff and of a snapshot, no marker in the model, an entry that is gone or refused not shown, no database made and nothing written by looking, an invalid list as an error naming the entry | `steward-gui/src/model/files.rs` | temp SQLite and files |
| The window's Performance page: rows with label and count, the lines of a value with what changed between its days, a chart from zero with gaps and with what is not compared, names that are all different, one unreadable history beside another, and each answer to "Has performance regressed?" | `steward-gui/src/model/performance.rs` | temp SQLite with made-up scans |
| `steward health --repo` with the real binary: before a reading, before a scan, with a made-up scan, as JSON, marked and unmarked, in the export, `repo show --duplicates`, the repository unchanged | `steward-cli/tests/cli.rs` | made-up repository in a temp folder, temp `--db` and `--config` |
| `steward repo` with the real binary: the kind required, add, list, scan (all, and a professional one by name), show with `--all` and `--search`, permission given and taken in the file, an invalid file stopping the commands, `check --repo --dry-run` with what is sent and what stays, `updates` and `explain` with `--repo` before any check, remove, the export, `data delete` keeping the file, and the repositories unchanged afterwards | `steward-cli/tests/cli.rs` | made-up repositories in a temp folder, temp `--db` and `--config` |
| Real host: `scan --json` twice, then every read command as JSON, `health --expect`/`--unexpect` on the host's first finding when it has one (unknown ids rejected either way), `check --dry-run` (the real check never runs in a test), `check` without a terminal refused unless `--yes`, `update --help` naming both hosts, `update` and `update --json` failing before any connection without certificates, `updates` and `explain` before any check (no failed attempts in `--json`), `data export` to stdout and to a file (schema 9, no failed attempts, no actions), `history` empty as text and JSON (no overwrite without `--force`), `data delete`; `config path` and `config show` with no file, a valid file and an invalid one (also stopping `scan`); `plan --json` on the real scan (nothing prepared without a policy file, an action's own view, an unknown id refused), an invalid `policies.json` stopping `plan` and naming the file while `updates` still works; `policy path` and `policy show` with no file, two rules in precedence order and an invalid file, and `plan` without a database; all with `--config` in a temp directory | `steward-cli/tests/cli.rs` | real host, read-only |
| Release tool: versions (plain x.y.z, only up; patch, minor, major, explicit), a bump on copies of the real `Cargo.toml` and `Cargo.lock` (one line per workspace crate, nothing else), a failed bump writes nothing (not greater, empty Unreleased, existing section, lock disagreeing), the changelog rename (also CRLF) and notes (the version's section as plain text: summary, bare group titles, wrapped items on one line, also CRLF; missing and empty sections, a stray line); every rule of the release plan (branches other than `main`, versions that are not plain x.y.z, drafts and what to do about one, a release that exists, a tag without a release at this commit or another, a lightweight tag, a version newer than every release that is not a draft); the notes a planned release carries, and the plan failing without them; the changelog date against `steward-core`'s UTC day (leap days, year ends, before 1970) and the feed's time to the second, read back by `steward-core`; GitHub's and git's answers (annotated and lightweight tags); every asset name (four CLI archives, six installers, none for Linux arm64), the 21 files of a release (each asset, its `.minisig`, `latest.json`) and `check-assets` with an asset, a signature or the feed missing or one file extra (`SHA256SUMS`, a signature of the feed, a `.sig` among them), and the packages alone refused; the files each installer must hold (the CLI first, the window, the `.deb`'s desktop entry and icon, the app's signature, the `install-kind` marker last) matched by whole path components for every format (`notsteward.app/...` is not `steward.app/...`); each installer's marker word (`nsis`, `msi`, `deb`, `appimage`, `app` for both macOS formats), found from its CLI and from its window by the updater's own `install_kind`, and not taken when it sits under another folder than the CLI's; a marker holds exactly its word and a newline; minisign's arguments for every asset (trusted comment `file:<asset>`, the signature beside it); `latest.json` read back with the updater's parser (version, time, notes with quotes and a backslash, all ten signatures, far below the 64 KiB cap with 8 KiB of notes); the `xtask` binary: `sign` refused without the password or with an empty one, with an asset missing (named, nothing signed), without the key and without minisign on `PATH`; on unix, through a stand-in `minisign` script, one run per asset with exactly those arguments and the password and a newline on its standard input, and a refusal stopping at the first asset; and `feed` writing the version, the time, the version's notes and each `.minisig` as it is, and nothing when one is missing; cargo-packager's configuration (one format per run with its marker as the `install-kind` resource, the window as main binary beside the CLI, the window's identifier, ad-hoc signing, the `.deb`'s dependencies with the Vulkan loader and its Recommends line, the icons, paths written as JSON, and the install folder appended to the current user's PATH and removed on uninstall by the NSIS code and the WiX fragment); the downloads a release build refuses, read from recorded `cargo packager -v` lines (cargo-packager's own and appimagetool's runtime); the macOS `Info.plist` (identifier and name from `steward-app`); the staged layout of each target with its `archive` markers, which every program in the archive finds; the Windows `.ico` (header, entries smallest first, 256 written as 0, PNG data as is, other sizes refused) and the macOS `.icns` (Apple's type per size, a 32-pixel image also as 16 at double density, lengths). No test runs `tar`, `codesign`, `minisign`, `gh` or `git` | `xtask/tests/release.rs` | unit, temp files, the `xtask` binary |
| Release files (opt-in, the release workflow's verify job): `latest.json` parsed by the updater, its version the workspace's, its signatures exactly the folder's files and each equal to that file's `.minisig`, every file verified with the key built into steward, and every file the updater would choose for an install kind and target present | `steward-app/tests/release_assets.rs` | the files in `STEWARD_RELEASE_DIR` |

On Windows: 474 tests pass and 4 are ignored (opt-in), measured 2026-12-22
with the Repositories page. On Linux and macOS the PATH-walk test and the cloud-file test are
Windows-only, the locate-script test and the stand-in `minisign` test are unix-only, the test of the
repository scripts is Linux-only and the real-WSL file is empty. On Linux the crates without the
window, the online sources and the release tool gave 312 passed and 2 ignored (Ubuntu-26.04 on WSL2,
same day).

## Linux gates from Windows

The Linux gates and the aarch64 cross build can run in a WSL distro with
rustup, `gcc-aarch64-linux-gnu` and `libc6-dev-arm64-cross`. Clone the
repository into the Linux filesystem (`git clone /mnt/d/steward ~/steward`)
rather than building under `/mnt`, then run the gates there, and:

```sh
CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc \
cargo build --workspace --locked --target aarch64-unknown-linux-gnu --exclude steward-gui
```

The Linux gates now build `steward-gui` too, so the distro also needs
GPUI's libraries (`sudo apt-get install pkg-config libfontconfig-dev
libwayland-dev libxkbcommon-dev libxcb1-dev libxkbcommon-x11-dev`).

Inside WSL the CLI smoke test scans the distro itself, which steward stores
as `wsl:<distro>`; it proves the Linux build in a WSL userland, not on
native Linux hardware.

## macOS type-check from Windows

The whole workspace, window included, can be type-checked for macOS inside WSL without a
Mac: `cargo clippy --target aarch64-apple-darwin` with `CC_aarch64_apple_darwin` and
`AR_aarch64_apple_darwin` pointing at scripts that only create the files named in their
arguments, and an empty `shaders.metallib` in the output folder of GPUI's Apple build script,
which does its work only on a Mac. It proves that steward's Rust code compiles for macOS. It
does not prove that the C code builds, that anything links, or that it runs. The release
checklist runs it for `aarch64-apple-darwin` and `x86_64-apple-darwin`; the second is the only
check of Intel Macs, which have no release build.

## Opt-in tests

```sh
# Real WSL distro scan. Refuses to run if the distro is not already running.
STEWARD_TEST_WSL_DISTRO=Ubuntu-26.04 cargo test -p steward-discovery --test real_wsl -- --ignored --nocapture

# Performance budgets ("Performance budgets" below). Both need --release.
cargo test -p steward-store --release --test store -- --ignored --nocapture timing
STEWARD_TEST_WSL_DISTRO=Ubuntu-26.04 STEWARD_TEST_DATABASE=<a database a check filled> \
cargo test -p steward-cli --release --test cli -- --ignored --nocapture budgets

# A release's files, with the updater's own checks (the release workflow's verify job).
STEWARD_RELEASE_DIR=<folder with the packages, their .minisig files and latest.json> \
cargo test -p steward-app --locked --test release_assets -- --ignored --nocapture
```

The release-files test checks with `steward_app::update::PUBLIC_KEY`, never a key from the
environment, so it fails on files signed with another key, and when the constant is empty. To rehearse it, sign stand-ins with a
throwaway key and put that key's public half into the constant in a throwaway clone only
(`RELEASING.md`, "Local dry run").

The real-WSL test fails, by design, when `wsl.exe --list --verbose` does not
answer within 15 s. Observed on 2026-12-16: while WSL compacted the
distro's virtual disk (state `Compacting`), the listing took about 10 s on one
run and more than 15 s on another. Wait for the distro to be `Running` or
`Stopped` and re-run. In that situation `steward scan --wsl NAME` reports the
`wsl.distros` capability as failed and marks the distro "not scanned: the WSL
distro list could not be read", never "not found", and never starts it.

## Performance budgets

Set in M8 from measured runs on the development PC (Windows 11 Pro, i7-12700K, Ubuntu-26.04
in WSL2), release build. They are for finding regressions there, not promises for other
computers. The measurements behind them are in `PROGRESS.md`.

| What | Budget | Checked by |
|---|---|---|
| `steward scan --wsl Ubuntu-26.04`: host and distro with every adapter, whole command, median of 5 | 18 s | `budgets` test |
| Database after 50 scans of each of the two, without online answers | 12 MB | `budgets` test, from the growth of 5 scans |
| `steward updates` for both, whole command, median of 21 | 100 ms | `budgets` test |
| Store: save, load two and compare scans of 5,000 components, fastest of 5 | 25 ms each | `timing` test |
| A day's first `steward check` of both | 5 min | by hand |
| A later check the same day | 60 s | by hand |
| Window: process start to window, median of 5 | 1.5 s | `crates/steward-gui/tests/budgets.ps1` |
| Window idle and untouched for 30 s | 2 % of one core | same script |
| Window working set, after 35 s | 100 MiB | same script |

- The two tests are opt-in, refuse a debug build and never run in CI. `budgets` scans for
  real (offline, read-only, into a temporary database) and fails when the distro is not
  running; it never starts one. `STEWARD_TEST_DATABASE` is optional: without it `updates`
  judges the new scans, which have no online answers and take a third less time.
- The time budgets leave room for other work on the computer, which slowed a scan from 9 s to
  15 or 16 s: the scan's is twice its quiet median, the store's and `updates`' about three
  times, so a smaller slowdown passes. When a budget fails, run it again with nothing else
  running before looking for a cause.
- A check's time is mostly waiting: Chocolatey's pace alone is 156 s for 27 packages. No test
  may use the network, so nothing checks those two budgets by itself.
- `budgets.ps1` opens the window six times. Run it through `own-desktop.ps1` (below) while
  somebody works, or directly when nobody uses the computer. With `-Repositories <file>` it also has
  registered repositories, whose findings the window reads after its start.

## Desktop window (manual, Windows)

`crates/steward-gui/tests/ui-automation.ps1` drives the release window
through Windows UI Automation, as the GPUI spike's check did. `cargo test`
does not run it. It needs Windows PowerShell 5.1 and the release binaries.
`own-desktop.ps1` runs it on a Windows desktop of its own that is never shown, so the window,
its native dialogs and the focus they take stay away from whoever uses the computer. The scripts start
every program with `-NoNewWindow`: for a console program with a console of its own Windows Terminal, where
it is the default, opens on the desktop in use, also when the program runs on the other desktop. `steward-gui` was such a program
until 2026-12-24, and before 2026-12-23 the runs opened terminals in front of somebody's work:

```powershell
cargo build --release -p steward-cli -p steward-gui
cd crates\steward-gui\tests
powershell -ExecutionPolicy Bypass -File own-desktop.ps1 ui-automation.ps1 -AllowFocus -Dialogs
powershell -ExecutionPolicy Bypass -File own-desktop.ps1 ui-automation.ps1 -AllowFocus -Dialogs -NoScan   # empty state
powershell -ExecutionPolicy Bypass -File own-desktop.ps1 ui-automation.ps1 -AllowFocus -Dialogs -Database C:\path\to\copy.db -Policies C:\path\to\copy-of-policies.json
powershell -ExecutionPolicy Bypass -File own-desktop.ps1 ui-automation.ps1 -AllowFocus -Dialogs -Database C:\path\to\copy.db -Repositories C:\path\to\copy-of-repositories.json
powershell -ExecutionPolicy Bypass -File own-desktop.ps1 ui-automation.ps1 -AllowFocus -Dialogs -Database C:\path\to\made-up.db -Files C:\path\to\made-up-files.json -ReadFiles
```

It creates a temporary database and settings file (with system notifications
off, so it never shows one), fills the database with one scan by the release
CLI (host only; WSL distros are listed, never started), or with `-Database`
copies that file instead (use a copy of a database a real check filled, which
has sources and release-notes links), starts `steward-gui --display 1
--no-activate` on them, and then:

- lists every control with an Invoke, Toggle, SelectionItem, ExpandCollapse or Value
  pattern, with its name and control type, on each page it visits, and
  fails on a control without a name or two controls with the same name;
- selects each section and checks the page heading and the selected state,
  then each environment of the selector, and opens each environment's details;
- opens the first finding on Health, marks it as expected and takes that back with Undo;
- with `-Repositories <file>`, which copies that file beside the temporary settings file as `repositories.json`: opens every
  registered repository, selects its Findings, Updates and Packages, every filter of the packages and a search without a
  match, expands every update, checks that none of them offers an action and that no professional repository offers an online
  check; opens the list of one repository's check, which has to name it, and closes it; checks that the database
  file is unchanged after all that; then marks a finding as expected and takes that back with Undo. It never presses Read, since
  that reads the folders the file names;
- on Updates, expands every update group and checks that its evidence names it, and lists the
  release-notes links without opening them;
- opens the list of what an online check sends from Updates (Check online) and from Overview
  (Preview online check), waits for Send this list and Cancel (or "Close the list" when nothing
  would be sent), presses it, and checks that the database file is unchanged (hash before and
  after) and that the window has no TCP connection. It never presses Send this list: a real check
  is a separate manual run;
- on Actions, opens every action's disclosure with "Review action <id>" and closes it, lists
  every "Approve and run action <id>" it finds under an open disclosure without pressing it,
  selects every "History state" filter and checks it is selected, and checks that the database
  is unchanged. The helper that presses controls refuses any name starting with "Approve and
  run" or "Read ", and "Send this list", so no action runs. With `-Policies <file>` that file is copied beside the temporary
  settings file as `policies.json`, so actions prepared for approval and their Approve and run
  controls appear; the file itself is never opened;
- on Settings > Appearance, selects each mode, picks a theme, changes a color (a copy must
  appear and the built-in theme stay), deletes the copy, and checks the settings file each time;
- types `git` into "Search inventory" through the Value pattern and checks
  that Inventory opens;
- opens every section of the settings, turns each switch both ways, picks every choice of each
  select (checked in the settings file), sets the scans per environment, the excluded packages
  and both waiting periods to a valid value (saved) and an invalid one (the file keeps the valid
  one), and turns every online source off and on;
- invokes the Overview's answers, each Kind filter and each sort order in both directions, Export
  data without a database (it must say there is nothing to export), and Scan now
  (waits until it is done). Open folder is listed but not
  invoked: it opens the system file manager on the screen in use. Check for
  updates is listed but not invoked: it goes online for steward's feed. An
  Install steward control shows only after a check for updates, so the script
  fails when it finds one, and never invokes it. Export data
  with a database and Delete all steward data open native dialogs, pressed only with `-Dialogs`
  (each must open a dialog, which the script closes, and the database must survive);
- closes the window and checks the exit code is 0.

It exits with 1 on any failure. `-Display` picks another display (default
1, the second display on the development PC). Run without `own-desktop.ps1`, the window opens
without taking focus, but on Windows 11 every action through UI Automation (Invoke, Toggle,
Select) brings it to the front; reading the tree does not (measured 2026-12-18
with `focus-probe.ps1` outside the repository; GPUI has no activation call on
that path). The cause is UI Automation's own `AutoSetFocus`: on by default, it sets the focus
before most actions. UI Automation's COM client can turn it off, but only while its process
has not used .NET's client, which this script uses throughout (measured 2026-12-17). So after
every action the script checks the foreground window and stops at once, closing
steward, when it belongs to steward, unless `-AllowFocus` is given.

## Updater install steps (manual)

No test runs an install step: none starts a setup, msiexec, `tar` on a real install or a new
copy of steward, and files are replaced only in temp folders (the swap, its rollback, the
AppImage replacement). What runs for real is tested piece by piece: the program and arguments
of each step, the folders it works in, and that nothing is written before the signature check.
So the steps themselves, on every format and OS, wait for manual runs on real installs: an
older release installed, a newer one signed with a throwaway key whose public half is built
into a throwaway build (`RELEASING.md`, "Local dry run"), then `steward update` and the
window's Install steward X, once per format. Done for the NSIS setup only, on 2026-12-19, with
the real releases 0.1.2 and 0.1.3 (`PROGRESS.md`); the others wait (`PLATFORM_SUPPORT.md`).

## Online sources

No test touches the network. Answers come from
`crates/steward-online/tests/fixtures/`, recorded from the real sources on
2026-12-17 and trimmed; its README says how. To check the real thing, run it by
hand: `steward check --dry-run`, then `steward check`, then `steward check
--refresh` (with `--yes` in a script), whose registry answers should be counted as "unchanged (304)".
The same with `--repo <name>` after `steward repo scan`, with a temporary `--db` and `--config`; read the list
before sending it.
Without a network: `unshare -rn steward check --yes` in Linux or WSL.

## Fixtures

Parsers are pure functions; their inputs live in
`crates/steward-discovery/tests/fixtures/` (and, for online answers, in
`crates/steward-online/tests/fixtures/`), kept byte-exact by
`.gitattributes` (`-text`). The folder README marks each file `recorded`
(real tool, source OS and version, scrubbed) or `synthesized`. When you add a
parser, add a fixture; record it from a real tool if you can, and scrub user
names, hostnames and anything employer-related.

## CI

CI is the build jobs of `.github/workflows/release.yml` (`RELEASING.md`). They run only when a
push to `main` publishes a new version, never on `development`, feature branches or pull
requests, so the local gates are the only check before a push to `main`. A breakage found
there publishes nothing; it is fixed on `development` and pushed to `main` again.

Each build job, on `ubuntu-24.04`, `windows-latest` and `macos-latest`, runs clippy, then
`cargo test --workspace --locked --release --target <its target>`, then the release build that
reuses most of those compiled dependencies, then `xtask package`, which unpacks the archive and
runs the unpacked `steward --version` on its own OS, then `xtask installers`, which makes the
installers with cargo-packager from the tools the job pinned (it fails if any is downloaded)
and unpacks each without installing it, requires its files and runs its
`steward --version`; on macOS it also verifies the app's signature, so a wrong `.dmg`
or app fails the job before anything is published. The Linux job also runs fmt, installs GPUI's
libraries first (`pkg-config libfontconfig-dev libwayland-dev libxkbcommon-dev libxcb1-dev
libxkbcommon-x11-dev`), builds for `aarch64-unknown-linux-gnu` with `gcc-aarch64-linux-gnu`
without `steward-gui` (it would need arm64 builds of GPUI's libraries), and runs
`cargo deny check` (advisories, licenses, bans, sources). The CLI smoke test runs a real
read-only scan on each runner. After every build passed, the sign job signs each package with
minisign and writes `latest.json`, and the verify job, without secrets, runs the opt-in
release-files test on them; the release job publishes only after both passed. Intel Macs are
not built: the release checklist type-checks
`x86_64-apple-darwin` and `aarch64-apple-darwin` locally ("macOS type-check from Windows").

## Supply chain

`cargo deny check` is the fifth local gate (ADR-018). It reads `deny.toml`
and fails on RustSec advisories, licenses outside the allow list, banned
crates (OpenSSL) and sources other than crates.io. Install it with
`cargo install --locked cargo-deny`.
