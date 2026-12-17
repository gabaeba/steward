# Version ordering fixtures

One file per version scheme, read by the tests in `src/version.rs`. Lines are either a
version (the versions in a file are strictly increasing), `a = b` (equal), or `! x`
(rejected: `x` does not parse under the scheme, so it compares with nothing). A lone `!`
is the empty string. Lines starting with `#` are comments.

All files are `synthesized` from each scheme's specification or reference test table,
named at the top of the file. `debian.txt`, `pep440.txt`, `semver.txt` and `go.txt`
(except the `vX` and `vX.Y` shorthands) were also checked pairwise against real
implementations on Ubuntu 26.04: `dpkg --compare-versions` (dpkg 1.23), Python
`packaging`, and the `semver` package bundled with npm. No rpm or Windows oracle was run.
