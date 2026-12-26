# Online answer fixtures

Recorded from the real sources on 2026-12-17 with `User-Agent: steward/0.1.0`,
then trimmed: fewer versions, files and references, and no fields steward does
not read, except a few that show what is ignored. Public packages only.

| File | Recorded from |
|---|---|
| `npm-codex.json` | `GET registry.npmjs.org/@openai%2Fcodex` (23 MB), 6 of 6,959 versions |
| `choco-7zip.xml`, `choco-none.xml` | `GET community.chocolatey.org/api/v2/Packages()?...` (the query `package_url` builds) for `7zip` and for a name that does not exist, complete |
| `node-index.json` | `GET nodejs.org/dist/index.json` (341 KB), 8 of 890 releases |
| `go-dl.json` | `GET go.dev/dl/?mode=json` (23 KB), one file per release |
| `endoflife.json` | `GET endoflife.date/api/v1/products/full` (3.1 MB), 11 of 490 products with some of their release lines |
| `github-codex.json` | `GET api.github.com/repos/openai/codex/releases?per_page=5` (1.7 MB), one file per release, notes cut at 700 characters |
| `github-node-tag.json` | `GET api.github.com/repos/nodejs/node/releases/tags/v24.24.0`, notes cut the same way |
| `github-tags-checkout.json`, `github-tags-changed-files.json`, `github-tags-action-setup.json` | `GET api.github.com/repos/{actions/checkout,tj-actions/changed-files,reviewdog/action-setup}/tags?per_page=100`, 12 of 68 tags, all 100 with name and commit only, and 5 of 22 (2026-12-24) |
| `github-releases-checkout.json` | `GET api.github.com/repos/actions/checkout/releases?per_page=15`, 3 releases, the first lines of their notes without names of people (2026-12-24) |
| `osv-ghsa-mrrh-fwg8-r2c3.json`, `osv-ghsa-qmg3-hpqr-gqvc.json`, `osv-ghsa-vqf5-2xx6-9wfm.json` | `GET api.osv.dev/v1/vulns/<id>`: advisories about actions with a range, a single version and two ranges, details cut (2026-12-24) |
| `npm-left-pad.json` | `GET registry.npmjs.org/left-pad`, 3 deprecated versions |
| `crates-serde.txt` | `GET index.crates.io/se/rd/serde`, 5 lines, two of them yanked; `deps` and `features` emptied |
| `pypi-requests.json` | `GET pypi.org/pypi/requests/json`, 5 releases, two of them yanked |
| `go-gopls.json` | `GET proxy.golang.org/golang.org/x/tools/gopls/@latest`, complete |
| `osv-batch-request.json`, `osv-batch.json` | `POST api.osv.dev/v1/querybatch`: the queries and their answers; 5 of 15 queries, the kernel's first page cut to 2 of 1,000 advisories |
| `osv-ghsa.json` | `GET api.osv.dev/v1/vulns/GHSA-35jh-r3h4-6jhm` |
| `crates-stepped.txt`, `crates-needing.txt` | synthesized (2026-12-25) after the JSON schema of <https://doc.rust-lang.org/cargo/reference/registry-index.html>: a crate in seven versions, one yanked and one a pre-release, and a crate that needs it, also renamed, optional and only for its tests |
| `osv-rustsec-unmaintained.json` | synthesized (2026-12-25) with the fields of RUSTSEC-2024-0436 as OSV.dev has it: `informational` stands in `affected[].database_specific`, successors in the text only |
| `osv-ubuntu.json` | `GET api.osv.dev/v1/vulns/UBUNTU-CVE-2026-91094`, only the Ubuntu 26.04 entry |
