//! Release lines of runtimes and operating systems, read from documents that are the same for
//! everybody ([`Source::document`]): the Node.js release index, the Go release list and
//! endoflife.date.

use std::collections::HashMap;

use serde::Deserialize;
use steward_core::evidence::{Facts, Lines, ReleaseLine};
use steward_core::text::parse_utc;
use steward_core::version::{Scheme, compare};

use crate::Source;
use crate::parse::{json, line};

/// Release lines kept per product. The longest list today, Windows, has 49.
const MAX_LINES: usize = 200;

/// Reads a document and returns what it says about each of `products`, in their order. The
/// Node.js and Go documents are about one product each.
pub fn read(source: Source, body: &[u8], products: &[&str]) -> Result<Vec<Facts>, String> {
    let one = match source {
        Source::NodeJs => node(body)?,
        Source::GoReleases => go(body)?,
        Source::EndOfLife => return end_of_life(body, products),
        _ => return Err("not a document".into()),
    };
    Ok(vec![Facts::Lines(one); products.len()])
}

/// `YYYY-MM-DD`, at the start of that day in UTC.
fn date(s: &str) -> Option<i64> {
    parse_utc(&format!("{s}T00:00:00Z"))
}

#[derive(Deserialize)]
struct NodeRelease {
    version: String,
    date: String,
    security: bool,
}

/// `GET /dist/index.json`: every release, with a flag for the ones that fix security problems.
fn node(body: &[u8]) -> Result<Lines, String> {
    let all: Vec<NodeRelease> = json(body)?;
    let mut releases: Vec<(&str, &NodeRelease)> = all
        .iter()
        .filter_map(|r| Some((r.version.strip_prefix('v')?, r)))
        // Pre-releases (`27.0.0-alpha.0.3.0`) are not dotted numbers.
        .filter(|(v, _)| compare(Scheme::Dotted, v, v).is_some())
        .collect();
    if releases.is_empty() {
        return Err("unrecognized answer: no releases".into());
    }
    newest_first(&mut releases, |r| r.0);
    let mut lines: Vec<ReleaseLine> = Vec::new();
    for (version, r) in releases {
        let name = version.split('.').next().unwrap_or(version);
        if lines.last().is_none_or(|l| l.name != name) {
            lines.push(ReleaseLine {
                name: line(name),
                latest: Some(line(version)),
                latest_published_ms: date(&r.date),
                ..ReleaseLine::default()
            });
        }
        if let Some(l) = lines.last_mut()
            && r.security
            && l.security.is_none()
        {
            l.security = Some(line(version));
        }
    }
    lines.truncate(MAX_LINES);
    Ok(Lines {
        support: None,
        lines,
    })
}

#[derive(Deserialize)]
struct GoRelease {
    version: String,
    stable: bool,
}

/// `GET /dl/?mode=json`: the newest release of each supported line, without dates.
fn go(body: &[u8]) -> Result<Lines, String> {
    let all: Vec<GoRelease> = json(body)?;
    let mut releases: Vec<&str> = all
        .iter()
        .filter(|r| r.stable)
        .filter_map(|r| r.version.strip_prefix("go"))
        .filter(|v| compare(Scheme::Dotted, v, v).is_some())
        .collect();
    if releases.is_empty() {
        return Err("unrecognized answer: no stable releases".into());
    }
    newest_first(&mut releases, |v| v);
    let mut lines: Vec<ReleaseLine> = Vec::new();
    for version in releases {
        let name: Vec<&str> = version.split('.').take(2).collect();
        let name = line(&name.join("."));
        if lines.iter().all(|l| l.name != name) {
            lines.push(ReleaseLine {
                name,
                latest: Some(line(version)),
                ..ReleaseLine::default()
            });
        }
    }
    lines.truncate(MAX_LINES);
    Ok(Lines {
        support: None,
        lines,
    })
}

fn newest_first<T>(all: &mut [T], version: impl Fn(&T) -> &str) {
    all.sort_by(|a, b| {
        compare(Scheme::Dotted, version(b), version(a)).unwrap_or(std::cmp::Ordering::Equal)
    });
}

#[derive(Deserialize)]
struct EolDocument {
    result: Vec<EolProduct>,
}

#[derive(Deserialize)]
struct EolProduct {
    name: String,
    labels: EolLabels,
    releases: Vec<EolRelease>,
}

#[derive(Deserialize)]
struct EolLabels {
    eol: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EolRelease {
    name: String,
    release_date: Option<String>,
    is_eol: bool,
    eol_from: Option<String>,
    latest: Option<EolLatest>,
}

#[derive(Deserialize)]
struct EolLatest {
    name: String,
    date: Option<String>,
}

/// `GET /api/v1/products/full`: every product with its release lines.
fn end_of_life(body: &[u8], products: &[&str]) -> Result<Vec<Facts>, String> {
    let d: EolDocument = json(body)?;
    let found: HashMap<&str, &EolProduct> = d.result.iter().map(|p| (p.name.as_str(), p)).collect();
    if found.is_empty() {
        return Err("unrecognized answer: no products".into());
    }
    Ok(products
        .iter()
        .map(|name| match found.get(name) {
            None => Facts::NotFound,
            Some(p) => Facts::Lines(Lines {
                support: p.labels.eol.as_deref().map(line).filter(|s| !s.is_empty()),
                lines: p.releases.iter().take(MAX_LINES).map(eol_line).collect(),
            }),
        })
        .collect())
}

fn eol_line(r: &EolRelease) -> ReleaseLine {
    let latest = r.latest.as_ref();
    ReleaseLine {
        name: line(&r.name),
        started_ms: r.release_date.as_deref().and_then(date),
        latest: latest.map(|l| line(&l.name)),
        latest_published_ms: latest.and_then(|l| date(l.date.as_deref()?)),
        security: None,
        ended: Some(r.is_eol),
        ends_ms: r.eol_from.as_deref().and_then(date),
    }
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

    fn lines(source: Source, name: &str, product: &str) -> Lines {
        match read(source, &fixture(name), &[product]).unwrap().remove(0) {
            Facts::Lines(l) => l,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn reads_the_node_release_index() {
        let l = lines(Source::NodeJs, "node-index.json", "nodejs");
        let names: Vec<&str> = l.lines.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["26", "25", "24", "20"], "no line for 27's alphas");
        let v24 = l.line_of("24.19.0").unwrap();
        assert_eq!(v24.latest.as_deref(), Some("24.24.0"));
        assert_eq!(v24.latest_published_ms, parse_utc("2026-12-07T00:00:00Z"));
        assert_eq!(v24.security.as_deref(), Some("24.24.0"));
        let v25 = l.line_of("25.9.0").unwrap();
        assert_eq!(
            (v25.latest.as_deref(), v25.security.as_deref()),
            (Some("25.9.0"), Some("25.8.2")),
            "the newest release is not always a security release"
        );
        assert_eq!(v24.ended, None, "the index does not say");
    }

    #[test]
    fn reads_the_go_release_list() {
        let l = lines(Source::GoReleases, "go-dl.json", "go");
        let latest: Vec<_> = l
            .lines
            .iter()
            .map(|l| (l.name.as_str(), l.latest.as_deref().unwrap()))
            .collect();
        assert_eq!(latest, [("1.27", "1.27.5"), ("1.26", "1.26.12")]);
        assert_eq!(l.line_of("1.25.3"), None, "only supported lines are listed");
        let rc =
            br#"[{"version":"go1.28rc1","stable":false},{"version":"go1.27.5","stable":true}]"#;
        let Facts::Lines(l) = read(Source::GoReleases, rc, &["go"]).unwrap().remove(0) else {
            panic!("not lines")
        };
        assert_eq!(l.lines.len(), 1);
    }

    #[test]
    fn reads_support_dates_per_product() {
        let products = ["nodejs", "oracle-jdk", "windows", "ubuntu", "go", "no-such"];
        let all = read(Source::EndOfLife, &fixture("endoflife.json"), &products).unwrap();
        let get = |name: &str| {
            let n = products.iter().position(|p| *p == name).unwrap();
            match &all[n] {
                Facts::Lines(l) => l,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(all[5], Facts::NotFound);
        let v20 = get("nodejs").line_of("20.10.0").unwrap();
        assert_eq!(v20.ended, Some(true));
        assert_eq!(v20.ends_ms, parse_utc("2026-04-30T00:00:00Z"));
        assert_eq!(v20.latest.as_deref(), Some("20.20.2"));
        assert_eq!(v20.started_ms, parse_utc("2023-04-18T00:00:00Z"));
        assert_eq!(get("nodejs").support.as_deref(), Some("Security Support"));
        assert_eq!(
            get("oracle-jdk").support.as_deref(),
            Some("Premier Support")
        );
        let pro = get("windows").line_of("11-26h2-w").unwrap();
        assert_eq!(pro.ends_ms, parse_utc("2028-10-10T00:00:00Z"));
        assert_eq!(pro.latest_published_ms, None);
        let go = get("go").line_of("1.27.0").unwrap();
        assert_eq!((go.ended, go.ends_ms), (Some(false), None), "no date yet");
    }

    #[test]
    fn rejects_answers_of_another_shape() {
        for source in [Source::NodeJs, Source::GoReleases, Source::EndOfLife] {
            for bad in [
                "",
                "<html>captive portal</html>",
                "[]",
                "{}",
                r#"{"result":[]}"#,
                r#"[{"version":"nightly","date":"x","security":false,"stable":true}]"#,
                r#"[{"version":"v1"#,
            ] {
                assert!(
                    read(source, bad.as_bytes(), &["x"]).is_err(),
                    "{source:?}: {bad}"
                );
            }
        }
    }
}
