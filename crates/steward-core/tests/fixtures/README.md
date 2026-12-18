# Core fixtures

Inputs for the pure functions in `steward-core`, kept byte-exact
(`.gitattributes` marks fixture trees `-text`).

`recorded` = a real file or real output, scrubbed (user name replaced with
`user`). `synthesized` = written by hand.

| Path | Provenance |
|---|---|
| `versions/` | synthesized: version ordering lists, one per scheme; see `versions/README.md` |
| `wslconf/wslconfig-recorded.ini` | recorded: the development PC's `%USERPROFILE%\.wslconfig` on Windows 11, with its comments |
| `wslconf/wsl.conf-ubuntu` | recorded: `/etc/wsl.conf` of Ubuntu 26.04 on WSL2, user name scrubbed |
| `wslconf/wslconfig-issues.ini` | synthesized: one `.wslconfig` example of every issue kind |
| `wslconf/wsl.conf-issues` | synthesized: invalid values, an unknown key and a `.wslconfig` section in `wsl.conf` |
