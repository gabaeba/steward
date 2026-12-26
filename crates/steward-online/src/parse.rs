//! Addresses steward asks and the answers it reads. Pure functions over bytes. Answers are
//! untrusted: typed structs, unknown fields ignored, strings cleaned and capped.

use std::collections::BTreeMap;

use quick_xml::{Reader, events::Event};
use serde::de::{DeserializeOwned, IgnoredAny};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use steward_core::evidence::{
    Advisory, AdvisoryRef, Affected, Change, Facts, Need, Release, Releases,
};
use steward_core::text::{clean, clean_lines, parse_utc};
use steward_core::version::{Scheme, compare, is_prerelease};
use steward_core::{OsInfo, ecosystem};

use crate::{Source, github};

/// Longest free text kept per document (docs/SECURITY.md).
pub const MAX_TEXT: usize = 64 << 10;
/// Longest one-line string kept: ids, versions, summaries, deprecation messages.
const MAX_LINE: usize = 500;
/// Stable releases kept per package besides the latest. A project can require an old line: `@types/node`
/// has dozens of releases for each major version.
const MAX_RELEASES: usize = 1000;
/// Packages kept that one version needs. Far above what crates have.
const MAX_NEEDS: usize = 1000;

pub const OSV_BATCH: &str = "https://api.osv.dev/v1/querybatch";

pub(crate) fn line(s: &str) -> String {
    let mut s = clean(s);
    s.truncate(s.floor_char_boundary(MAX_LINE));
    s
}

pub(crate) fn json<T: DeserializeOwned>(body: &[u8]) -> Result<T, String> {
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
        // OData: the name is a string inside a filter, so a quote in it must never get here.
        // `FindPackagesById()` cannot be narrowed to the latest version (2026-12-17).
        Source::Chocolatey => chars(name, "-_.").then(|| {
            format!(
                "api/v2/Packages()?$filter=(tolower(Id)%20eq%20'{}')%20and%20IsLatestVersion\
                 &$select=Id,Version,Published",
                name.to_ascii_lowercase()
            )
        })?,
        // The tags of an action.
        Source::GitHub => return github::tags_url(name),
        Source::NodeJs
        | Source::GoReleases
        | Source::EndOfLife
        | Source::Osv
        | Source::Steward
        | Source::StewardPackage => return None,
    };
    Some(format!("https://{}/{path}", source.host()))
}

/// What a registry answered about a package.
pub fn releases(source: Source, package: &str, body: &[u8]) -> Result<Facts, String> {
    let found = match source {
        Source::Npm => npm(body)?,
        Source::CratesIo => crates_io(body)?,
        Source::PyPi => pypi(body)?,
        Source::GoProxy => go(body)?,
        Source::Chocolatey => match chocolatey(package, body)? {
            Some(found) => found,
            None => return Ok(Facts::NotFound),
        },
        Source::GitHub => return github::tags(body),
        _ => return Err("not a registry".into()),
    };
    Ok(Facts::Releases(newest(source, found)))
}

/// Keeps the latest release and the newest stable ones, newest first. Versions the scheme
/// cannot read are dropped: they could never be compared with an installed one.
fn newest(
    source: Source,
    Found {
        scheme,
        latest,
        all,
        repository,
    }: Found,
) -> Releases {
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
    // Their answers name one version.
    let only_latest = matches!(source, Source::GoProxy | Source::Chocolatey);
    let older_left_out = only_latest || kept.len() > MAX_RELEASES;
    let mut n = 0;
    kept.retain(|r| {
        n += 1;
        n <= MAX_RELEASES || Some(&r.version) == latest.as_ref()
    });
    Releases {
        latest,
        releases: kept,
        older_left_out,
        repository,
        tags: Vec::new(),
        runtime_read: matches!(source, Source::Npm | Source::CratesIo),
    }
}

struct Found {
    scheme: Scheme,
    latest: Option<String>,
    all: Vec<Release>,
    repository: Option<String>,
}

#[derive(Deserialize)]
struct NpmVersion {
    /// A message; some packages carry `false` or an empty string, which mean "not deprecated".
    deprecated: Option<Value>,
    /// An object in newer packages, and a list or a text in some old ones.
    engines: Option<Value>,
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
    /// Text, or an object with a `url`.
    repository: Option<Value>,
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
            runtime: info
                .engines
                .as_ref()
                .and_then(|e| e.get("node")?.as_str())
                .map(line),
        })
        .collect();
    let repository = d
        .repository
        .as_ref()
        .and_then(|r| r.as_str().or_else(|| r.get("url")?.as_str()))
        .and_then(github::repository);
    Ok(Found {
        scheme: Scheme::Semver,
        latest: d.dist_tags.get("latest").map(|v| line(v)),
        all,
        repository,
    })
}

#[derive(Deserialize)]
struct IndexLine {
    vers: String,
    yanked: bool,
    pubtime: Option<String>,
    rust_version: Option<String>,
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
            runtime: x.rust_version.as_deref().map(line),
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
    Ok(Found {
        scheme: Scheme::Semver,
        latest,
        all,
        // The index does not name one.
        repository: None,
    })
}

/// A dependency in a line of the index: <https://doc.rust-lang.org/cargo/reference/registry-index.html#json-schema>
#[derive(Deserialize)]
struct IndexDependency {
    name: String,
    req: String,
    kind: Option<String>,
    /// The real name of one that was renamed.
    package: Option<String>,
}

#[derive(Deserialize)]
struct IndexNeeds {
    vers: String,
    #[serde(default)]
    deps: Vec<IndexDependency>,
}

/// What the crate asks of others in one version, from its file in crates.io's index. Not what only its own tests need.
pub fn needs(body: &[u8], version: &str) -> Result<Facts, String> {
    let text = std::str::from_utf8(body).map_err(|e| format!("unrecognized answer: {e}"))?;
    for l in text.lines().filter(|l| !l.trim().is_empty()) {
        let x: IndexNeeds = json(l.as_bytes())?;
        if x.vers == version {
            let all = x.deps.into_iter();
            let built = all.filter(|d| d.kind.as_deref() != Some("dev"));
            let needs = built.take(MAX_NEEDS).map(|d| Need {
                name: line(d.package.as_deref().unwrap_or(&d.name)),
                requirement: line(&d.req),
            });
            return Ok(Facts::Needs {
                needs: needs.collect(),
            });
        }
    }
    Ok(Facts::NotFound)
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
    project_urls: Option<BTreeMap<String, Option<String>>>,
    home_page: Option<String>,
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
            runtime: None,
        })
        .collect();
    // Labels for a project's source code, then for its home page:
    // https://packaging.python.org/specifications/well-known-project-urls/
    const LABELS: [&str; 6] = [
        "source",
        "repository",
        "sourcecode",
        "github",
        "code",
        "homepage",
    ];
    let urls = p.info.project_urls.unwrap_or_default();
    let labelled = |wanted: &str| {
        urls.iter().find_map(|(label, url)| {
            let plain = |c: &char| c.is_alphanumeric();
            let label: String = label.to_lowercase().chars().filter(plain).collect();
            (label == wanted).then_some(url.as_deref()?)
        })
    };
    let repository = LABELS
        .into_iter()
        .filter_map(labelled)
        .chain(p.info.home_page.as_deref())
        .find_map(github::repository);
    Ok(Found {
        scheme: Scheme::Pep440,
        latest: Some(line(&p.info.version)),
        all,
        repository,
    })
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
        ..Release::default()
    }];
    Ok(Found {
        scheme: Scheme::Go,
        latest: Some(version),
        all,
        // The module path says it: see `github::repository_of_module`.
        repository: None,
    })
}

/// The Atom feed of a `Packages()` query for one package's latest version: one entry, or none
/// when the repository does not have the package. Links in it are never followed.
fn chocolatey(package: &str, body: &[u8]) -> Result<Option<Found>, String> {
    let odd = |what: &str| format!("unrecognized answer: {what}");
    let text = std::str::from_utf8(body).map_err(|e| odd(&e.to_string()))?;
    let mut reader = Reader::from_str(text);
    let (mut entries, mut complete) = (0, false);
    let (mut name, mut version, mut published) = (String::new(), String::new(), String::new());
    // Open elements, outermost first.
    let mut open: Vec<String> = Vec::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let name = e.local_name().as_ref().to_string();
                if open.is_empty() && name != "feed" {
                    return Err(odd("not a feed"));
                }
                entries += usize::from(open.len() == 1 && name == "entry");
                open.push(name);
            }
            Ok(Event::End(_)) => {
                open.pop();
                complete = open.is_empty();
            }
            Ok(Event::Text(t)) => match open.join("/").as_str() {
                "feed/entry/title" => name.push_str(&t),
                "feed/entry/properties/Version" => version.push_str(&t),
                "feed/entry/properties/Published" => published.push_str(&t),
                _ => {}
            },
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(e) => return Err(line(&odd(&e.to_string()))),
        }
    }
    match entries {
        _ if !complete => return Err(odd("cut off")),
        0 => return Ok(None),
        1 if !version.trim().is_empty() => {}
        _ => return Err(odd("not one version of one package")),
    }
    if !name.trim().eq_ignore_ascii_case(package) {
        return Err(odd("about another package"));
    }
    let version = line(version.trim());
    Ok(Some(Found {
        scheme: Scheme::Dotted,
        latest: Some(version.clone()),
        all: vec![Release {
            version,
            // UTC without saying so. The year 1900 marks an unlisted package.
            published_ms: parse_utc(&format!("{}Z", published.trim())).filter(|ms| *ms > 0),
            ..Release::default()
        }],
        repository: None,
    }))
}

// ---------------------------------------------------------------- OSV

/// OSV.dev's name for GitHub Actions. It lists their advisories by name and cannot compare their versions: asked about one,
/// it answers that there is nothing, also for a version its own record covers (tried on 2026-12-24).
pub const ACTIONS: &str = "GitHub Actions";

/// The OSV ecosystem of a package, or `None` when OSV does not cover it. dpkg packages are
/// covered for Ubuntu and Debian themselves, never for a derivative.
pub fn osv_ecosystem(ecosystem: &str, os: Option<&OsInfo>) -> Option<String> {
    Some(match ecosystem {
        ecosystem::NPM => "npm".into(),
        ecosystem::CRATES_IO => "crates.io".into(),
        ecosystem::PYPI => "PyPI".into(),
        ecosystem::GO => "Go".into(),
        ecosystem::GITHUB_ACTIONS => ACTIONS.into(),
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
    /// Without one OSV.dev lists every advisory of the package.
    #[serde(skip_serializing_if = "str::is_empty")]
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
    /// Read only for GitHub Actions, so that its form can never spoil a record of another ecosystem.
    #[serde(default)]
    affected: Value,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct OsvAffected {
    package: OsvPackage,
    ranges: Vec<OsvRange>,
    versions: Vec<String>,
    database_specific: Option<OsvBound>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct OsvPackage {
    name: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct OsvRange {
    #[serde(rename = "type")]
    kind: String,
    events: Vec<BTreeMap<String, String>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct OsvBound {
    last_known_affected_version_range: Option<String>,
}

/// Ranges, changes in a range, and single versions kept of one advisory. Far above what the records have.
const MAX_COVERED: usize = 500;

/// The crates a record of RustSec calls unmaintained: `informational` in what the database adds to each package
/// (RUSTSEC-2024-0436, read on 2026-12-25).
fn unmaintained(affected: &Value) -> Vec<String> {
    let all = affected.as_array().into_iter().flatten();
    let marked = all.filter(|a| {
        a["package"]["ecosystem"] == "crates.io"
            && a["database_specific"]["informational"] == "unmaintained"
    });
    let names = marked.filter_map(|a| a["package"]["name"].as_str());
    names.take(MAX_COVERED).map(line).collect()
}

fn covered_actions(affected: &Value) -> Vec<Affected> {
    let all = affected.as_array().into_iter().flatten();
    let of_actions = all.filter(|a| a["package"]["ecosystem"] == ACTIONS);
    let read = |a: &Value| {
        serde_json::from_value(a.clone()).map_or_else(
            |_| Affected {
                package: line(a["package"]["name"].as_str().unwrap_or_default()),
                unreadable: true,
                ..Affected::default()
            },
            covered,
        )
    };
    of_actions.take(MAX_COVERED).map(read).collect()
}

/// What an advisory covers of one action. GitHub ends a range without a fix in a field of its own (`< 3.0.0`): without it
/// every later version would look covered.
fn covered(a: OsvAffected) -> Affected {
    let mut out = Affected {
        package: line(&a.package.name),
        unreadable: a.ranges.len() > MAX_COVERED || a.versions.len() > MAX_COVERED,
        ..Affected::default()
    };
    let bound = a
        .database_specific
        .and_then(|d| d.last_known_affected_version_range);
    for range in a.ranges.into_iter().take(MAX_COVERED) {
        // One that steward cannot read whole is left out, or it would seem to cover what it does not.
        let mut known = matches!(range.kind.as_str(), "ECOSYSTEM" | "SEMVER");
        known &= range.events.len() <= MAX_COVERED;
        let mut changes = Vec::new();
        for (what, version) in range.events.into_iter().take(MAX_COVERED).flatten() {
            let version = line(&version);
            match what.as_str() {
                "introduced" => changes.push(Change::Introduced(version)),
                "fixed" => changes.push(Change::Fixed(version)),
                "last_affected" => changes.push(Change::LastAffected(version)),
                _ => known = false,
            }
        }
        let begins = |c: &Change| matches!(c, Change::Introduced(_));
        known &= changes.iter().any(begins);
        if changes.iter().all(begins)
            && let Some(bound) = &bound
        {
            match (bound.strip_prefix("<="), bound.strip_prefix('<')) {
                (Some(v), _) => changes.push(Change::LastAffected(line(v.trim()))),
                (None, Some(v)) => changes.push(Change::Fixed(line(v.trim()))),
                // It ends somewhere, and where is not known.
                _ => known = false,
            }
        }
        out.unreadable |= !known;
        out.ranges.extend(known.then_some(changes));
    }
    let versions = a.versions.iter().take(MAX_COVERED);
    out.versions = versions.map(|v| line(v)).collect();
    // One that lists nothing covers what nobody can tell.
    out.unreadable |= out.ranges.is_empty() && out.versions.is_empty();
    out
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
        affected: Some(covered_actions(&r.affected)),
        unmaintained: Some(unmaintained(&r.affected)),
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
        match releases(source, "7zip", &fixture(name)).unwrap() {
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
            (
                Chocolatey,
                "KB2919355",
                Some(
                    "https://community.chocolatey.org/api/v2/Packages()?$filter=(tolower(Id)%20eq%20'kb2919355')%20and%20IsLatestVersion&$select=Id,Version,Published",
                ),
            ),
            (Chocolatey, "x' or 1 eq 1 or Id eq 'y", None),
            (Chocolatey, "x'", None),
            (NodeJs, "x", None),
            (EndOfLife, "x", None),
            (Osv, "x", None),
            (GitHub, "x", None),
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
        assert_eq!(r.repository.as_deref(), Some("openai/codex"));
        let r = read(Source::Npm, "npm-left-pad.json");
        assert_eq!(
            release(&r, "1.3.0").withdrawn.as_deref(),
            Some("use String.prototype.padStart()")
        );

        // A removed package keeps its name and an `unpublished` object.
        let gone = br#"{"name":"x","time":{"created":"2020-01-01T00:00:00Z","unpublished":{"versions":["1.0.0"]}}}"#;
        assert_eq!(
            releases(Source::Npm, "x", gone).unwrap(),
            Facts::Releases(Releases {
                runtime_read: true,
                ..Releases::default()
            })
        );
        // What each asks of Node.js. Old packages have a list or a text there.
        let engines = br#"{"name":"x","dist-tags":{"latest":"4.0.0"},"versions":{
            "4.0.0":{"engines":{"node":">=20\u001b[2J","npm":">=10"}},"3.0.0":{"engines":{"npm":">=10"}},
            "2.0.0":{"engines":["node >= 0.4"]},"1.0.0":{"engines":"node"}}}"#;
        let Facts::Releases(r) = releases(Source::Npm, "x", engines).unwrap() else {
            panic!("not releases")
        };
        let asks: Vec<_> = r.releases.iter().map(|x| x.runtime.as_deref()).collect();
        assert_eq!(asks, [Some(">=20[2J"), None, None, None]);
        assert!(r.runtime_read);
        let flag = br#"{"name":"x","dist-tags":{"latest":"1.0.0-rc.1"},"versions":{"1.0.0-rc.1":{"deprecated":false},"oops":{}}}"#;
        let Facts::Releases(r) = releases(Source::Npm, "x", flag).unwrap() else {
            panic!("not releases")
        };
        assert_eq!(versions(&r), ["1.0.0-rc.1"], "a pre-release tagged latest");
        assert_eq!(r.releases[0].withdrawn, None);
        assert_eq!(r.releases[0].published_ms, None);
    }

    #[test]
    fn reads_what_a_crate_asks_of_others() {
        let body = fixture("crates-needing.txt");
        let of = |version: &str| match needs(&body, version).unwrap() {
            Facts::Needs { needs } => needs
                .iter()
                .map(|n| format!("{} {}", n.name, n.requirement))
                .collect::<Vec<_>>(),
            other => panic!("{other:?}"),
        };
        // Its own version, not another one's. What only its tests need is left out, and a renamed one has its real name.
        assert_eq!(of("3.0.0"), ["stepped ^0.2", "stepped ^1", "cc ^1.2"]);
        assert_eq!(of("2.0.0"), ["stepped ^0.1"]);
        assert_eq!(needs(&body, "3.0").unwrap(), Facts::NotFound);
        assert!(needs(b"<html>", "3.0.0").is_err());
    }

    #[test]
    fn reads_which_crate_rustsec_calls_unmaintained() {
        let read = |body: &[u8]| match osv_advisory(body).unwrap() {
            (Facts::Advisory(a), text) => (a, text.unwrap_or_default()),
            other => panic!("{other:?}"),
        };
        let (a, text) = read(&fixture("osv-rustsec-unmaintained.json"));
        assert_eq!(a.unmaintained, Some(vec!["stepped".to_string()]));
        assert_eq!(a.summary.as_deref(), Some("stepped - no longer maintained"));
        assert!(text.contains("Possible Alternative(s)"));
        // Another remark of RustSec's is none, nor the same word where another database or another field has it.
        let whole = String::from_utf8(fixture("osv-rustsec-unmaintained.json")).unwrap();
        for (from, to) in [
            ("\"unmaintained\"", "\"unsound\""),
            ("\"crates.io\"", "\"npm\""),
            ("\"informational\"", "\"note\""),
        ] {
            assert!(whole.contains(from));
            let (a, _) = read(whole.replace(from, to).as_bytes());
            assert_eq!(a.unmaintained, Some(Vec::new()), "{to}");
        }
    }

    #[test]
    fn reads_the_crates_io_index() {
        let r = read(Source::CratesIo, "crates-serde.txt");
        assert_eq!(r.latest.as_deref(), Some("1.0.230"));
        assert_eq!(release(&r, "1.0.229").withdrawn.as_deref(), Some("yanked"));
        assert_eq!(release(&r, "1.0.230").runtime.as_deref(), Some("1.71"));

        assert!(r.runtime_read);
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
        let Facts::Releases(r) = releases(Source::CratesIo, "serde", &cut).unwrap() else {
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
        assert_eq!(r.repository.as_deref(), Some("psf/requests"));

        // The source label wins over the home page; other links are not the project's code.
        let repository = |info: &str| {
            let doc = format!(r#"{{"info":{{"version":"1.0",{info}}},"releases":{{}}}}"#);
            match releases(Source::PyPi, "x", doc.as_bytes()).unwrap() {
                Facts::Releases(r) => r.repository,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(
            repository(
                r#""project_urls":{"Homepage":"https://github.com/a/site","Source Code":"https://github.com/a/code"}"#
            )
            .as_deref(),
            Some("a/code")
        );
        assert_eq!(
            repository(
                r#""project_urls":{"Funding":"https://github.com/sponsors/a","Docs":"https://github.com/a/docs"},"home_page":"https://github.com/a/home""#
            )
            .as_deref(),
            Some("a/home")
        );
        assert_eq!(repository(r#""project_urls":null,"home_page":null"#), None);
    }

    #[test]
    fn reads_chocolatey_feeds() {
        let r = read(Source::Chocolatey, "choco-7zip.xml");
        assert_eq!(r.latest.as_deref(), Some("26.6.0"));
        assert_eq!(
            release(&r, "26.6.0").published_ms,
            parse_utc("2026-11-07T12:10:14.457Z")
        );
        let none = fixture("choco-none.xml");
        assert_eq!(
            releases(Source::Chocolatey, "7zip", &none).unwrap(),
            Facts::NotFound,
            "an empty feed, not an up-to-date package"
        );

        let feed = String::from_utf8(fixture("choco-7zip.xml")).unwrap();
        let unlisted = feed.replace("2026-11-07T12:10:14.457", "1900-01-01T00:00:00");
        let Facts::Releases(r) = releases(Source::Chocolatey, "7Zip", unlisted.as_bytes()).unwrap()
        else {
            panic!("not releases")
        };
        assert_eq!(r.releases[0].published_ms, None);
        let (start, end) = (
            feed.find("<entry>").unwrap(),
            feed.find("</entry>").unwrap(),
        );
        let entry = &feed[start..end + "</entry>".len()];
        for (what, bad) in [
            ("cut off", feed[..end].to_string()),
            ("another package", feed.replace(">7zip<", ">other<")),
            ("two packages", feed.replace(entry, &entry.repeat(2))),
            (
                "no version",
                feed.replace("26.6.0</d:Version>", "</d:Version>"),
            ),
            (
                "a page instead of a feed",
                "<html><entry><properties><Version>1.0</Version></properties></entry></html>"
                    .into(),
            ),
        ] {
            assert!(
                releases(Source::Chocolatey, "7zip", bad.as_bytes()).is_err(),
                "{what}"
            );
        }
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
        for source in [
            Source::Npm,
            Source::CratesIo,
            Source::PyPi,
            Source::GoProxy,
            Source::Chocolatey,
        ] {
            for bad in [
                "",
                "<html>captive portal</html>",
                "[]",
                r#"{"error":"Not found"}"#,
                "{\"name\":",
            ] {
                assert!(
                    releases(source, "x", bad.as_bytes()).is_err(),
                    "{source:?}: {bad}"
                );
            }
        }
        let huge = format!(r#"{{"name":"x","versions":"{}"}}"#, "y".repeat(1 << 20));
        let e = releases(Source::Npm, "x", huge.as_bytes()).unwrap_err();
        assert!(e.len() <= MAX_LINE, "an error does not carry the answer");
        assert!(osv_advisory(b"{}").is_err());
        assert!(osv_batch(b"{}", 1).is_err());
        assert!(osv_batch(br#"{"results":[{}]}"#, 2).is_err(), "too few");
    }

    #[test]
    fn keeps_a_bounded_number_of_releases() {
        let versions: Vec<String> = (0..1300).map(|i| format!(r#""1.{i}.0":{{}}"#)).collect();
        let doc = format!(
            r#"{{"name":"x","dist-tags":{{"latest":"1.2.0"}},"versions":{{{}}}}}"#,
            versions.join(",")
        );
        let Facts::Releases(r) = releases(Source::Npm, "x", doc.as_bytes()).unwrap() else {
            panic!("not releases")
        };
        assert_eq!(r.releases.len(), MAX_RELEASES + 1);
        assert_eq!(r.releases[0].version, "1.1299.0");
        assert_eq!(r.releases[MAX_RELEASES].version, "1.2.0", "latest is kept");
        assert!(r.older_left_out);
        assert!(!read(Source::Npm, "npm-codex.json").older_left_out);
        assert!(!read(Source::CratesIo, "crates-serde.txt").older_left_out);
        assert!(
            read(Source::GoProxy, "go-gopls.json").older_left_out,
            "it names one"
        );
    }

    /// OSV.dev cannot compare the versions of actions, so what a record covers is kept.
    #[test]
    fn reads_what_an_advisory_covers_of_an_action() {
        use Change::{Fixed, Introduced, LastAffected};
        let affected = |body: &[u8]| match osv_advisory(body).unwrap().0 {
            Facts::Advisory(a) => a.affected.unwrap(),
            other => panic!("{other:?}"),
        };
        let one = |package: &str, ranges: Vec<Vec<Change>>, versions: &[&str]| Affected {
            package: package.into(),
            ranges,
            versions: versions.iter().map(|v| v.to_string()).collect(),
            unreadable: false,
        };
        let from = |v: &str| Introduced(v.into());
        assert_eq!(
            affected(&fixture("osv-ghsa-mrrh-fwg8-r2c3.json")),
            [one(
                "tj-actions/changed-files",
                vec![vec![from("0"), Fixed("46.0.1".into())]],
                &[]
            )]
        );
        assert_eq!(
            affected(&fixture("osv-ghsa-qmg3-hpqr-gqvc.json")),
            [one("reviewdog/action-setup", vec![], &["1"])]
        );
        // GitHub says beside the second range where it ends. Without that every version since 3.0.0 would be in it.
        let codeql = "github/codeql-action";
        assert_eq!(
            affected(&fixture("osv-ghsa-vqf5-2xx6-9wfm.json")),
            [
                one(
                    codeql,
                    vec![vec![from("3.26.11"), Fixed("3.28.3".into())]],
                    &[]
                ),
                one(
                    codeql,
                    vec![vec![from("2.26.11"), Fixed("3.0.0".into())]],
                    &[]
                ),
            ]
        );
        let record = |affected: &str| {
            let body = format!(r#"{{"id": "X-1", "modified": "", "affected": {affected}}}"#);
            super::osv_advisory(body.as_bytes()).unwrap().0
        };
        let action = |rest: &str| {
            let package = r#""package": {"ecosystem": "GitHub Actions", "name": "a/b"}"#;
            match record(&format!("[{{{package}, {rest}}}]")) {
                Facts::Advisory(a) => a.affected.unwrap().remove(0),
                other => panic!("{other:?}"),
            }
        };
        let last = r#""ranges": [{"type": "ECOSYSTEM", "events": [{"introduced": "1"}]}],
                      "database_specific": {"last_known_affected_version_range": "<= 1.4.0"}"#;
        assert_eq!(
            action(last).ranges,
            [[from("1"), LastAffected("1.4.0".into())]]
        );
        for unreadable in [
            r#""versions": []"#,
            r#""versions": 1"#,
            r#""ranges": [{"type": "GIT", "events": [{"introduced": "0"}]}]"#,
            r#""ranges": [{"type": "ECOSYSTEM", "events": [{"introduced": "0"}, {"limit": "2"}]}]"#,
            r#""ranges": [{"type": "ECOSYSTEM", "events": []}]"#,
            r#""ranges": [{"type": "ECOSYSTEM", "events": [{"fixed": "2"}]}]"#,
            r#""ranges": [{"type": "ECOSYSTEM", "events": [{"introduced": "0"}]}],
               "database_specific": {"last_known_affected_version_range": "until spring"}"#,
        ] {
            let a = action(unreadable);
            assert!(a.unreadable && a.ranges.is_empty(), "{unreadable}");
        }
        // Whatever it looks like for others, the record is read.
        for other in ["null", "7", r#"[{"package": 1}, {"ranges": 1}]"#] {
            assert!(matches!(record(other), Facts::Advisory(a) if a.affected == Some(vec![])));
        }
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

        assert_eq!(
            a.affected,
            Some(Vec::new()),
            "npm's versions are OSV's matter"
        );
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
