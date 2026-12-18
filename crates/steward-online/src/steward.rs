//! steward's own releases (ADR-028): the feed that names the newest one, and the addresses of
//! its files. steward builds every address itself from fixed parts and a checked version; the
//! feed's content never supplies one.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use steward_core::text::{clean_lines, parse_utc};

use crate::Source;
use crate::parse::{json, line};

/// The feed of the latest release. GitHub redirects it to the release's own copy.
pub const FEED: &str = "https://github.com/gabaeba/steward/releases/latest/download/latest.json";
/// Where GitHub serves release files from: the last hop of its redirects.
pub const RELEASE_ASSETS: &str = "release-assets.githubusercontent.com";
const RELEASES: &str = "https://github.com/gabaeba/steward/releases/download";
/// Longest release notes kept.
const MAX_NOTES: usize = 8 << 10;
/// A minisign signature file is about 300 bytes.
const MAX_SIGNATURE: usize = 1 << 10;

/// `x.y.z` with plain numbers: digits only, no leading zeros. The only versions steward
/// publishes (the release tool has the same rule).
pub fn plain_version(text: &str) -> Option<[u64; 3]> {
    let mut parts = text.split('.');
    let mut version = [0; 3];
    for slot in &mut version {
        let part = parts.next()?;
        if part.is_empty()
            || !part.bytes().all(|b| b.is_ascii_digit())
            || (part.len() > 1 && part.starts_with('0'))
        {
            return None;
        }
        *slot = part.parse().ok()?;
    }
    parts.next().is_none().then_some(version)
}

/// The address of one file of release `version`. `None` unless the version is plain x.y.z and
/// the name is a plain file name.
pub fn package_url(version: &str, asset: &str) -> Option<String> {
    let safe = !asset.is_empty()
        && !asset.starts_with('.')
        && asset
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    (plain_version(version).is_some() && safe).then(|| format!("{RELEASES}/v{version}/{asset}"))
}

/// What the feed says about the latest release.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Feed {
    pub version: String,
    pub published_ms: Option<i64>,
    /// Plain text, cleaned and cut at 8 KiB.
    pub notes: String,
    /// Asset name to the text of its minisign signature file. Unverified until the asset is.
    #[serde(skip)]
    pub signatures: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct RawFeed {
    version: String,
    #[serde(default)]
    pub_date: Option<String>,
    #[serde(default)]
    notes: String,
    signatures: BTreeMap<String, String>,
}

/// Reads `latest.json`: `{"version", "pub_date", "notes", "signatures": {asset: minisig}}`.
/// Unknown fields are ignored.
pub fn feed(body: &[u8]) -> Result<Feed, String> {
    if body.len() > Source::Steward.max_body() {
        return Err("the feed is larger than 64 KiB".into());
    }
    let raw: RawFeed = json(body)?;
    if plain_version(&raw.version).is_none() {
        return Err(line(&format!(
            "the feed's version {:?} is not x.y.z",
            raw.version
        )));
    }
    if let Some((name, _)) = raw.signatures.iter().find(|(_, s)| s.len() > MAX_SIGNATURE) {
        return Err(line(&format!(
            "the feed's signature for {name:?} is larger than 1 KiB"
        )));
    }
    Ok(Feed {
        version: raw.version,
        published_ms: raw.pub_date.as_deref().and_then(parse_utc),
        notes: clean_lines(&raw.notes, MAX_NOTES),
        signatures: raw.signatures,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

    use super::*;

    #[test]
    fn only_plain_versions_and_file_names_make_an_address() {
        assert_eq!(
            package_url("0.2.0", "steward_0.2.0_x64-setup.exe").as_deref(),
            Some(
                "https://github.com/gabaeba/steward/releases/download/v0.2.0/steward_0.2.0_x64-setup.exe"
            )
        );
        for version in [
            "0.2",
            "0.2.0.1",
            "v0.2.0",
            "0.02.0",
            "0.2.0-beta",
            "0.2.0/../x",
            "+0.2.0",
            "0.+2.0",
            "",
        ] {
            assert_eq!(package_url(version, "a.zip"), None, "{version}");
        }
        for asset in [
            "",
            ".hidden",
            "../latest.json",
            "a/b.zip",
            "a?b",
            "a b",
            "a%2Fb",
            "ä.zip",
        ] {
            assert_eq!(package_url("0.2.0", asset), None, "{asset}");
        }
    }

    #[test]
    fn the_feed_is_read_into_a_version_notes_and_signatures() {
        let f = feed(
            br#"{"version":"0.2.0","pub_date":"2026-12-20T10:00:00Z",
                 "notes":"Fixes.\n\u001b[31mred\u202e\nmore","url":"https://example.com/x",
                 "signatures":{"a.zip":"untrusted comment: x\nRU..."},"extra":[1,2]}"#,
        )
        .unwrap();
        assert_eq!(f.version, "0.2.0");
        assert_eq!(f.published_ms, parse_utc("2026-12-20T10:00:00Z"));
        assert_eq!(
            f.notes, "Fixes.\n[31mred\nmore",
            "control characters are gone"
        );
        assert_eq!(f.signatures.len(), 1);
        // The address it names is not even kept.
        assert!(!format!("{f:?}").contains("example.com"));

        let long = format!(
            r#"{{"version":"1.0.0","notes":"{}","signatures":{{}}}}"#,
            "é".repeat(5000)
        );
        let notes = feed(long.as_bytes()).unwrap().notes;
        assert!(
            notes.len() <= 8 << 10 && notes.len() > 8000,
            "{}",
            notes.len()
        );
    }

    #[test]
    fn a_feed_of_the_wrong_shape_is_refused() {
        let big = format!(
            r#"{{"version":"1.0.0","signatures":{{}},"x":"{}"}}"#,
            "a".repeat(64 << 10)
        );
        let long_signature = format!(
            r#"{{"version":"1.0.0","signatures":{{"a.zip":"{}"}}}}"#,
            "a".repeat(1025)
        );
        for body in [
            r#"{"version":"0.2.0"}"#,
            r#"{"version":2,"signatures":{}}"#,
            r#"{"version":"0.2.0","signatures":["a"]}"#,
            r#"{"version":"0.2.0","signatures":{"a.zip":1}}"#,
            r#"{"version":"0.2.0","notes":["x"],"signatures":{}}"#,
            r#"{"version":"0.2.0-rc.1","signatures":{}}"#,
            r#"{"version":"v0.2.0","signatures":{}}"#,
            r#"["0.2.0"]"#,
            "",
            big.as_str(),
            long_signature.as_str(),
        ] {
            assert!(feed(body.as_bytes()).is_err(), "{body:.80}");
        }
    }
}
