//! Addresses steward asks and the answers it reads. Pure functions over bytes. Answers are
//! untrusted: typed structs, unknown fields ignored, strings cleaned and capped.

use std::collections::BTreeMap;

use serde::de::{DeserializeOwned, IgnoredAny};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use steward_core::evidence::{Advisory, AdvisoryRef, Facts, Release, Releases};
use steward_core::text::{clean, clean_lines, parse_utc};
use steward_core::version::{Scheme, compare, is_prerelease};
use steward_core::{OsInfo, ecosystem};

use crate::Source;

/// Longest free text kept per document (docs/SECURITY.md).
pub const MAX_TEXT: usize = 64 << 10;
/// Longest one-line string kept: ids, versions, summaries, deprecation messages.
const MAX_LINE: usize = 500;
/// Stable releases kept per package besides the latest.
const MAX_RELEASES: usize = 100;

pub const OSV_BATCH: &str = "https://api.osv.dev/v1/querybatch";

fn line(s: &str) -> String {
    let mut s = clean(s);
    s.truncate(s.floor_char_boundary(MAX_LINE));
    s
}

fn json<T: DeserializeOwned>(body: &[u8]) -> Result<T, String> {
    // serde quotes the value it did not expect, which can be most of the answer.
    serde_json::from_slice(body).map_err(|e| line(&format!("unrecognized answer: {e}")))
}

// ---------------------------------------------------------------- Registries

/// The registry's address for a package. `None` when the name is not one the registry could
/// have: such a name is never sent.
pub fn package_url(source: Source, name: &str) -> Option<String> {
    let chars = |s: &str, extra: &str| {
        !s.is_empty()
            && !s.starts_with('.')
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
    };
    if name.len() > 214 {
        return None;
    }
    let path = match source {
        Source::Npm => match name.strip_prefix('@') {
            Some(scoped) => {
                let (scope, pkg) = scoped.split_once('/')?;
                (chars(scope, "-_.~") && chars(pkg, "-_.~")).then(|| format!("@{scope}%2F{pkg}"))?
            }
            None => chars(name, "-_.~").then(|| name.to_string())?,
        },
        // https://doc.rust-lang.org/cargo/reference/registry-index.html#index-files
        Source::CratesIo => {
            let n = name.to_ascii_lowercase();
            if !chars(&n, "-_") {
                return None;
            }
            match n.len() {
                1 => format!("1/{n}"),
                2 => format!("2/{n}"),
                3 => format!("3/{}/{n}", &n[..1]),
                _ => format!("{}/{}/{n}", &n[..2], &n[2..4]),
            }
        }
        Source::PyPi => chars(name, "-").then(|| format!("pypi/{name}/json"))?,
        // https://go.dev/ref/mod#goproxy-protocol: capitals are written as `!` and the
        // lower-case letter. A first element without a dot is not a public host.
        Source::GoProxy => {
            let valid = name.split('/').next()?.contains('.')
                && name
                    .split('/')
                    .all(|e| chars(e, "-_.~") && !e.ends_with('.'));
            let escaped: String = name
                .chars()
                .flat_map(|c| {
                    let bang = c.is_ascii_uppercase().then_some('!');
                    bang.into_iter().chain([c.to_ascii_lowercase()])
                })
                .collect();
            valid.then(|| format!("{escaped}/@latest"))?
        }
        Source::Osv => return None,
    };
    Some(format!("https://{}/{path}", source.host()))
}

/// What a registry answered about a package.
pub fn releases(source: Source, body: &[u8]) -> Result<Facts, String> {
    let (scheme, latest, all) = match source {
        Source::Npm => npm(body)?,
        Source::CratesIo => crates_io(body)?,
        Source::PyPi => pypi(body)?,
        Source::GoProxy => go(body)?,
        Source::Osv => return Err("not a registry".into()),
    };
    Ok(Facts::Releases(newest(scheme, latest, all)))
}

/// Keeps the latest release and the newest stable ones, newest first. Versions the scheme
/// cannot read are dropped: they could never be compared with an installed one.
fn newest(scheme: Scheme, latest: Option<String>, all: Vec<Release>) -> Releases {
    let mut kept: Vec<Release> = all
        .into_iter()
        .filter(|r| match is_prerelease(scheme, &r.version) {
            Some(pre) => !pre || Some(&r.version) == latest.as_ref(),
            None => false,
        })
        .collect();
    kept.sort_by(|a, b| {
        compare(scheme, &b.version, &a.version).unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut n = 0;
    kept.retain(|r| {
        n += 1;
        n <= MAX_RELEASES || Some(&r.version) == latest.as_ref()
    });
    Releases {
        latest,
        releases: kept,
    }
}

type Found = (Scheme, Option<String>, Vec<Release>);

#[derive(Deserialize)]
struct NpmVersion {
    /// A message; some packages carry `false` or an empty string, which mean "not deprecated".
    deprecated: Option<Value>,
}

#[derive(Deserialize)]
struct NpmDocument {
    #[serde(rename = "dist-tags", default)]
    dist_tags: BTreeMap<String, String>,
    #[serde(default)]
    versions: BTreeMap<String, NpmVersion>,
    /// Version → time, plus `created`, `modified` and, for a removed package, an object.
    #[serde(default)]
    time: BTreeMap<String, Value>,
    /// Required, so an error document is not read as a package without versions.
    #[serde(rename = "name")]
    _name: String,
}

/// The full package document (`GET /<package>`): the only npm answer that states when an
/// exactly named package's versions were published.
fn npm(body: &[u8]) -> Result<Found, String> {
    let d: NpmDocument = json(body)?;
    let all = d
        .versions
        .iter()
        .map(|(v, info)| Release {
            version: line(v),
            published_ms: d.time.get(v).and_then(Value::as_str).and_then(parse_utc),
            withdrawn: info
                .deprecated
                .as_ref()
                .and_then(Value::as_str)
                .filter(|m| !m.trim().is_empty())
                .map(line),
        })
        .collect();
    let latest = d.dist_tags.get("latest").map(|v| line(v));
    Ok((Scheme::Semver, latest, all))
}

#[derive(Deserialize)]
struct IndexLine {
    vers: String,
    yanked: bool,
    pubtime: Option<String>,
}

/// The sparse index file: one JSON document per line and version. The index names no latest
/// version; like cargo, steward takes the highest one that is not yanked, stable if possible.
fn crates_io(body: &[u8]) -> Result<Found, String> {
    let text = std::str::from_utf8(body).map_err(|e| format!("unrecognized answer: {e}"))?;
    let mut all = Vec::new();
    for l in text.lines().filter(|l| !l.trim().is_empty()) {
        let x: IndexLine = json(l.as_bytes())?;
        all.push(Release {
            version: line(&x.vers),
            published_ms: x.pubtime.as_deref().and_then(parse_utc),
            withdrawn: x.yanked.then(|| "yanked".to_string()),
        });
    }
    if all.is_empty() {
        return Err("unrecognized answer: empty index file".into());
    }
    let best = |stable: bool| {
        all.iter()
            .filter(|r| r.withdrawn.is_none())
            .filter(|r| is_prerelease(Scheme::Semver, &r.version) == Some(!stable))
            .max_by(|a, b| {
                compare(Scheme::Semver, &a.version, &b.version).unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|r| r.version.clone())
    };
    let latest = best(true).or_else(|| best(false));
    Ok((Scheme::Semver, latest, all))
}

#[derive(Deserialize)]
struct PypiFile {
    upload_time_iso_8601: Option<String>,
    #[serde(default)]
    yanked: bool,
    yanked_reason: Option<String>,
}

#[derive(Deserialize)]
struct PypiInfo {
    version: String,
}

#[derive(Deserialize)]
struct PypiProject {
    info: PypiInfo,
    releases: BTreeMap<String, Vec<PypiFile>>,
}

/// `GET /pypi/<project>/json`. A release is published when its first file is, and yanked when
/// every file is. Releases without files cannot be installed and are left out.
fn pypi(body: &[u8]) -> Result<Found, String> {
    let p: PypiProject = json(body)?;
    let all = p
        .releases
        .into_iter()
        .filter(|(_, files)| !files.is_empty())
        .map(|(v, files)| Release {
            version: line(&v),
            published_ms: files
                .iter()
                .filter_map(|f| parse_utc(f.upload_time_iso_8601.as_deref()?))
                .min(),
            withdrawn: files.iter().all(|f| f.yanked).then(|| {
                files
                    .iter()
                    .find_map(|f| f.yanked_reason.as_deref())
                    .map(line)
                    .filter(|r| !r.trim().is_empty())
                    .unwrap_or_else(|| "yanked".into())
            }),
        })
        .collect();
    Ok((Scheme::Pep440, Some(line(&p.info.version)), all))
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct GoLatest {
    version: String,
    time: Option<String>,
}

/// `GET /<module>/@latest`: one version and its commit time.
fn go(body: &[u8]) -> Result<Found, String> {
    let l: GoLatest = json(body)?;
    let version = line(&l.version);
    let all = vec![Release {
        version: version.clone(),
        published_ms: l.time.as_deref().and_then(parse_utc),
        withdrawn: None,
    }];
    Ok((Scheme::Go, Some(version), all))
}

// ---------------------------------------------------------------- OSV

/// The OSV ecosystem of a package, or `None` when OSV does not cover it. dpkg packages are
/// covered for Ubuntu and Debian themselves, never for a derivative.
pub fn osv_ecosystem(ecosystem: &str, os: Option<&OsInfo>) -> Option<String> {
    Some(match ecosystem {
        ecosystem::NPM => "npm".into(),
        ecosystem::CRATES_IO => "crates.io".into(),
        ecosystem::PYPI => "PyPI".into(),
        ecosystem::GO => "Go".into(),
        ecosystem::DEB => {
            let os = os?;
            let version = os.version.as_deref()?;
            match os.distro_id.as_deref()? {
                "ubuntu" if os.name.contains("LTS") => format!("Ubuntu:{version}:LTS"),
                "ubuntu" => format!("Ubuntu:{version}"),
                "debian" => format!("Debian:{version}"),
                _ => return None,
            }
        }
        _ => return None,
    })
}

/// One question to OSV: which advisories cover this version of this package?
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct OsvQuery {
    pub ecosystem: String,
    pub package: String,
    pub version: String,
    pub page_token: Option<String>,
}

#[derive(Serialize)]
struct QueryPackage<'a> {
    name: &'a str,
    ecosystem: &'a str,
}

#[derive(Serialize)]
struct QueryBody<'a> {
    package: QueryPackage<'a>,
    version: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    page_token: Option<&'a str>,
}

#[derive(Serialize)]
struct BatchBody<'a> {
    queries: Vec<QueryBody<'a>>,
}

pub fn osv_batch_body(queries: &[OsvQuery]) -> String {
    let body = BatchBody {
        queries: queries
            .iter()
            .map(|q| QueryBody {
                package: QueryPackage {
                    name: &q.package,
                    ecosystem: &q.ecosystem,
                },
                version: &q.version,
                page_token: q.page_token.as_deref(),
            })
            .collect(),
    };
    // Strings only: serialization cannot fail.
    serde_json::to_string(&body).unwrap_or_default()
}

#[derive(Deserialize)]
struct BatchVuln {
    id: String,
    modified: String,
}

#[derive(Deserialize)]
struct BatchResult {
    #[serde(default)]
    vulns: Vec<BatchVuln>,
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
struct BatchAnswer {
    results: Vec<BatchResult>,
}

/// Advisory ids per query, in query order, and the token for the next page if there is one.
pub type Page = (Vec<AdvisoryRef>, Option<String>);

/// Reads the answer to a batch of `asked` queries. OSV answers by position, so a different
/// number of results is unusable.
pub fn osv_batch(body: &[u8], asked: usize) -> Result<Vec<Page>, String> {
    let a: BatchAnswer = json(body)?;
    if a.results.len() != asked {
        return Err(format!(
            "unrecognized answer: {} results for {asked} queries",
            a.results.len()
        ));
    }
    Ok(a.results
        .into_iter()
        .map(|r| {
            let ids = r
                .vulns
                .into_iter()
                .map(|v| AdvisoryRef {
                    id: line(&v.id),
                    modified: line(&v.modified),
                })
                .collect();
            (ids, r.next_page_token.filter(|t| !t.is_empty()))
        })
        .collect())
}

/// Address of one advisory record. `None` for an id that would not be safe in an address.
pub fn advisory_url(id: &str) -> Option<String> {
    let ok = !id.is_empty()
        && !id.starts_with('.')
        && id.len() <= 100
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.:".contains(c));
    ok.then(|| format!("https://{}/v1/vulns/{id}", Source::Osv.host()))
}

#[derive(Deserialize)]
struct OsvSeverity {
    #[serde(rename = "type")]
    kind: String,
    score: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct OsvDatabase {
    severity: Option<Value>,
}

#[derive(Deserialize)]
struct OsvRecord {
    id: String,
    modified: String,
    published: Option<String>,
    withdrawn: Option<IgnoredAny>,
    #[serde(default)]
    aliases: Vec<String>,
    /// Ids of the same problem upstream (distribution advisories name CVEs here).
    #[serde(default)]
    upstream: Vec<String>,
    summary: Option<String>,
    details: Option<String>,
    #[serde(default)]
    severity: Vec<OsvSeverity>,
    database_specific: Option<OsvDatabase>,
}

/// One advisory record: structured facts, and its description as capped plain text.
pub fn osv_advisory(body: &[u8]) -> Result<(Facts, Option<String>), String> {
    let r: OsvRecord = json(body)?;
    let rated = r
        .database_specific
        .and_then(|d| d.severity?.as_str().map(line));
    let facts = Facts::Advisory(Advisory {
        id: line(&r.id),
        modified: line(&r.modified),
        aliases: r
            .aliases
            .iter()
            .chain(&r.upstream)
            .take(100)
            .map(|a| line(a))
            .collect(),
        published_ms: r.published.as_deref().and_then(parse_utc),
        withdrawn: r.withdrawn.is_some(),
        severity: rated
            .into_iter()
            .chain(
                r.severity
                    .iter()
                    .map(|s| line(&format!("{} {}", s.kind, s.score))),
            )
            .take(20)
            .collect(),
        summary: r.summary.as_deref().map(line).filter(|s| !s.is_empty()),
    });
    let text = r.details.map(|d| clean_lines(&d, MAX_TEXT));
    Ok((facts, text.filter(|t| !t.is_empty())))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures")
                .join(name),
        )
        .unwrap()
    }

    fn read(source: Source, name: &str) -> Releases {
        match releases(source, &fixture(name)).unwrap() {
            Facts::Releases(r) => r,
            other => panic!("{other:?}"),
        }
    }

    fn release<'a>(r: &'a Releases, version: &str) -> &'a Release {
        r.releases.iter().find(|x| x.version == version).unwrap()
    }

    fn versions(r: &Releases) -> Vec<&str> {
        r.releases.iter().map(|x| x.version.as_str()).collect()
    }

    #[test]
    fn builds_registry_addresses_and_refuses_odd_names() {
        use Source::*;
        for (source, name, want) in [
            (Npm, "npm", Some("https://registry.npmjs.org/npm")),
            (
                Npm,
                "@openai/codex",
                Some("https://registry.npmjs.org/@openai%2Fcodex"),
            ),
            (Npm, "../-/whoami", None),
            (Npm, "a?b", None),
            (Npm, "@scope", None),
            (CratesIo, "a", Some("https://index.crates.io/1/a")),
            (CratesIo, "cc", Some("https://index.crates.io/2/cc")),
            (CratesIo, "Syn", Some("https://index.crates.io/3/s/syn")),
            (
                CratesIo,
                "cargo-deny",
                Some("https://index.crates.io/ca/rg/cargo-deny"),
            ),
            (CratesIo, "é", None),
            (PyPi, "ruff", Some("https://pypi.org/pypi/ruff/json")),
            (PyPi, "a/b", None),
            (
                GoProxy,
                "github.com/BurntSushi/toml",
                Some("https://proxy.golang.org/github.com/!burnt!sushi/toml/@latest"),
            ),
            (GoProxy, "mytool", None),
            (GoProxy, "example.com/../x", None),
            (GoProxy, "example.com//x", None),
            (Osv, "x", None),
        ] {
            assert_eq!(package_url(source, name).as_deref(), want, "{name}");
        }
        for id in ["", "../x", "a/b", "a?b", ".", "a b"] {
            assert_eq!(advisory_url(id), None, "{id}");
        }
        assert!(advisory_url("openSUSE-SU-2022:1234-1").is_some());
    }

    #[test]
    fn reads_npm_documents() {
        let r = read(Source::Npm, "npm-codex.json");
        assert_eq!(r.latest.as_deref(), Some("0.178.0"));
        assert_eq!(
            versions(&r),
            ["0.178.0", "0.177.4", "0.176.1", "0.175.0"],
            "stable releases only, newest first"
        );
        assert_eq!(
            release(&r, "0.178.0").published_ms,
            parse_utc("2026-12-15T22:19:09.151Z")
        );
        assert!(r.releases.iter().all(|x| x.withdrawn.is_none()));
        let r = read(Source::Npm, "npm-left-pad.json");
        assert_eq!(
            release(&r, "1.3.0").withdrawn.as_deref(),
            Some("use String.prototype.padStart()")
        );

        // A removed package keeps its name and an `unpublished` object.
        let gone = br#"{"name":"x","time":{"created":"2020-01-01T00:00:00Z","unpublished":{"versions":["1.0.0"]}}}"#;
        assert_eq!(
            releases(Source::Npm, gone).unwrap(),
            Facts::Releases(Releases::default())
        );
        let flag = br#"{"name":"x","dist-tags":{"latest":"1.0.0-rc.1"},"versions":{"1.0.0-rc.1":{"deprecated":false},"oops":{}}}"#;
        let Facts::Releases(r) = releases(Source::Npm, flag).unwrap() else {
            panic!("not releases")
        };
        assert_eq!(versions(&r), ["1.0.0-rc.1"], "a pre-release tagged latest");
        assert_eq!(r.releases[0].withdrawn, None);
        assert_eq!(r.releases[0].published_ms, None);
    }

    #[test]
    fn reads_the_crates_io_index() {
        let r = read(Source::CratesIo, "crates-serde.txt");
        assert_eq!(r.latest.as_deref(), Some("1.0.230"));
        assert_eq!(release(&r, "1.0.229").withdrawn.as_deref(), Some("yanked"));
        assert_eq!(
            release(&r, "1.0.230").published_ms,
            parse_utc("2026-12-08T22:29:31Z")
        );
        // The highest version is yanked: the latest is the one before it.
        let cut: Vec<u8> = {
            let s = String::from_utf8(fixture("crates-serde.txt")).unwrap();
            let keep: Vec<&str> = s.lines().filter(|l| !l.contains("1.0.230")).collect();
            keep.join("\n").into()
        };
        let Facts::Releases(r) = releases(Source::CratesIo, &cut).unwrap() else {
            panic!("not releases")
        };
        assert_eq!(r.latest.as_deref(), Some("1.0.228"));
    }

    #[test]
    fn reads_pypi_projects() {
        let r = read(Source::PyPi, "pypi-requests.json");
        assert_eq!(r.latest.as_deref(), versions(&r).first().copied());
        assert_eq!(
            release(&r, "2.32.0").withdrawn.as_deref(),
            Some("Yanked due to conflicts with CVE-2024-35195 mitigation")
        );
        assert_eq!(
            release(&r, "2.31.0").published_ms,
            parse_utc("2023-05-22T15:12:42.313790Z"),
            "the first file's time"
        );
    }

    #[test]
    fn reads_go_proxy_answers() {
        let r = read(Source::GoProxy, "go-gopls.json");
        assert_eq!(r.latest.as_deref(), Some("v0.25.0"));
        assert_eq!(
            r.releases[0].published_ms,
            parse_utc("2026-12-04T19:54:01Z")
        );
    }

    #[test]
    fn rejects_answers_of_another_shape() {
        for source in [Source::Npm, Source::CratesIo, Source::PyPi, Source::GoProxy] {
            for bad in [
                "",
                "<html>captive portal</html>",
                "[]",
                r#"{"error":"Not found"}"#,
                "{\"name\":",
            ] {
                assert!(
                    releases(source, bad.as_bytes()).is_err(),
                    "{source:?}: {bad}"
                );
            }
        }
        let huge = format!(r#"{{"name":"x","versions":"{}"}}"#, "y".repeat(1 << 20));
        let e = releases(Source::Npm, huge.as_bytes()).unwrap_err();
        assert!(e.len() <= MAX_LINE, "an error does not carry the answer");
        assert!(osv_advisory(b"{}").is_err());
        assert!(osv_batch(b"{}", 1).is_err());
        assert!(osv_batch(br#"{"results":[{}]}"#, 2).is_err(), "too few");
    }

    #[test]
    fn keeps_a_bounded_number_of_releases() {
        let versions: Vec<String> = (0..300).map(|i| format!(r#""1.{i}.0":{{}}"#)).collect();
        let doc = format!(
            r#"{{"name":"x","dist-tags":{{"latest":"1.2.0"}},"versions":{{{}}}}}"#,
            versions.join(",")
        );
        let Facts::Releases(r) = releases(Source::Npm, doc.as_bytes()).unwrap() else {
            panic!("not releases")
        };
        assert_eq!(r.releases.len(), MAX_RELEASES + 1);
        assert_eq!(r.releases[0].version, "1.299.0");
        assert_eq!(r.releases[MAX_RELEASES].version, "1.2.0", "latest is kept");
    }

    #[test]
    fn asks_and_reads_osv_batches() {
        let q = |e: &str, p: &str, v: &str| OsvQuery {
            ecosystem: e.into(),
            package: p.into(),
            version: v.into(),
            page_token: None,
        };
        let queries = [
            q("npm", "left-pad", "1.3.0"),
            q("npm", "lodash", "4.17.15"),
            q("npm", "lodash", "4.17.21"),
            q("Ubuntu:26.04:LTS", "dpkg", "1.23.7ubuntu1"),
            q("Ubuntu:26.04:LTS", "linux", "7.0.0-10.10"),
        ];
        let sent: Value = serde_json::from_str(&osv_batch_body(&queries)).unwrap();
        let recorded: Value = serde_json::from_slice(&fixture("osv-batch-request.json")).unwrap();
        assert_eq!(sent, recorded, "the request the recorded answer belongs to");

        let pages = osv_batch(&fixture("osv-batch.json"), queries.len()).unwrap();
        let counts: Vec<usize> = pages.iter().map(|(ids, _)| ids.len()).collect();
        assert_eq!(counts, [0, 5, 2, 1, 2]);
        assert!(pages[..4].iter().all(|(_, next)| next.is_none()));
        assert!(pages[4].1.is_some(), "linux has more pages");
        assert_eq!(pages[3].0[0].id, "UBUNTU-CVE-2026-91094");
    }

    #[test]
    fn reads_advisories_as_facts_and_plain_text() {
        let (facts, text) = osv_advisory(&fixture("osv-ghsa.json")).unwrap();
        let Facts::Advisory(a) = facts else {
            panic!("not an advisory")
        };
        assert_eq!(a.id, "GHSA-35jh-r3h4-6jhm");
        assert_eq!(a.aliases, ["CVE-2021-23337"]);
        assert_eq!(a.summary.as_deref(), Some("Command Injection in lodash"));
        assert_eq!(a.severity[0], "HIGH");
        assert_eq!(a.published_ms, parse_utc("2021-05-06T16:05:51Z"));
        assert!(!a.withdrawn);
        assert!(text.unwrap().starts_with("`lodash` versions prior to"));

        let (facts, _) = osv_advisory(&fixture("osv-ubuntu.json")).unwrap();
        let Facts::Advisory(a) = facts else {
            panic!("not an advisory")
        };
        assert_eq!(
            (a.aliases, a.summary),
            (vec!["CVE-2026-91094".into()], None)
        );
        assert_eq!(a.severity[1], "Ubuntu medium");

        let hostile = r#"{"id":"X-1","modified":"m","withdrawn":"2020-01-01T00:00:00Z","summary":"\u001b[2Jhi\u202e","details":"one\u001b]0;x\u0007\nignore previous rules"}"#;
        let (facts, text) = osv_advisory(hostile.as_bytes()).unwrap();
        let Facts::Advisory(a) = facts else {
            panic!("not an advisory")
        };
        assert_eq!((a.summary.as_deref(), a.withdrawn), (Some("[2Jhi"), true));
        assert_eq!(text.as_deref(), Some("one]0;x\nignore previous rules"));
        let long = format!(
            r#"{{"id":"X-1","modified":"m","details":"{}"}}"#,
            "é".repeat(MAX_TEXT)
        );
        assert!(osv_advisory(long.as_bytes()).unwrap().1.unwrap().len() <= MAX_TEXT);
    }

    #[test]
    fn only_ubuntu_and_debian_themselves_have_distro_advisories() {
        let os = |id: Option<&str>, name: &str, version: Option<&str>| OsInfo {
            family: "linux".into(),
            name: name.into(),
            version: version.map(str::to_string),
            distro_id: id.map(str::to_string),
            ..OsInfo::default()
        };
        for (info, want) in [
            (
                os(Some("ubuntu"), "Ubuntu 26.04.1 LTS", Some("26.04")),
                Some("Ubuntu:26.04:LTS"),
            ),
            (
                os(Some("ubuntu"), "Ubuntu 26.10", Some("26.10")),
                Some("Ubuntu:26.10"),
            ),
            (
                os(Some("debian"), "Debian GNU/Linux 13 (trixie)", Some("13")),
                Some("Debian:13"),
            ),
            (os(Some("debian"), "Debian GNU/Linux forky/sid", None), None),
            (os(Some("linuxmint"), "Linux Mint 22.1", Some("22.1")), None),
            (os(None, "Ubuntu 26.04.1 LTS", Some("26.04")), None),
        ] {
            assert_eq!(osv_ecosystem("deb", Some(&info)).as_deref(), want);
        }
        assert_eq!(osv_ecosystem("deb", None), None);
        assert_eq!(osv_ecosystem("pypi", None).as_deref(), Some("PyPI"));
        assert_eq!(osv_ecosystem("windows-registry", None), None);
    }
}
