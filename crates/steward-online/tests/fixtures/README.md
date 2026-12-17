# Online answer fixtures

Recorded from the real sources on 2026-12-17 with `User-Agent: steward/0.1.0`,
then trimmed: fewer versions, files and references, and no fields steward does
not read, except a few that show what is ignored. Public packages only.

| File | Recorded from |
|---|---|
| `npm-codex.json` | `GET registry.npmjs.org/@openai%2Fcodex` (23 MB), 6 of 6,959 versions |
| `npm-left-pad.json` | `GET registry.npmjs.org/left-pad`, 3 deprecated versions |
| `crates-serde.txt` | `GET index.crates.io/se/rd/serde`, 5 lines, two of them yanked; `deps` and `features` emptied |
| `pypi-requests.json` | `GET pypi.org/pypi/requests/json`, 5 releases, two of them yanked |
| `go-gopls.json` | `GET proxy.golang.org/golang.org/x/tools/gopls/@latest`, complete |
| `osv-batch-request.json`, `osv-batch.json` | `POST api.osv.dev/v1/querybatch`: the queries and their answers; 5 of 15 queries, the kernel's first page cut to 2 of 1,000 advisories |
| `osv-ghsa.json` | `GET api.osv.dev/v1/vulns/GHSA-35jh-r3h4-6jhm` |
| `osv-ubuntu.json` | `GET api.osv.dev/v1/vulns/UBUNTU-CVE-2026-91094`, only the Ubuntu 26.04 entry |
