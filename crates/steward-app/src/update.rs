//! steward's updater (ADR-028): whether a newer steward exists, which of its files replaces
//! this copy, and whether that file is the one steward's release signed. It goes online only
//! when the user asks (`steward update`, an online check), through steward-online's client.
//! Installing is not built yet.

use std::path::Path;

use minisign_verify::{Error, PublicKey, Signature};
use serde::Serialize;
use steward_core::text::clean;
use steward_online::fetch::Session;
use steward_online::steward::{self, Feed, plain_version};
use steward_online::{Source, Transport};

/// The public key of steward's release signing key: the second line of minisign's `.pub`
/// file. Empty until that key exists, and while it is empty every file is refused.
pub const PUBLIC_KEY: &str = "";
/// The running version.
pub const INSTALLED: &str = env!("CARGO_PKG_VERSION");
/// The target this steward was built for, as release files name it. Empty for a target steward
/// does not publish.
pub const TARGET: &str = if cfg!(all(
    target_os = "windows",
    target_env = "msvc",
    target_arch = "x86_64"
)) {
    WINDOWS
} else if cfg!(all(
    target_os = "linux",
    target_env = "gnu",
    target_arch = "x86_64"
)) {
    LINUX
} else if cfg!(all(
    target_os = "linux",
    target_env = "gnu",
    target_arch = "aarch64"
)) {
    LINUX_ARM
} else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    MAC
} else {
    ""
};
const WINDOWS: &str = "x86_64-pc-windows-msvc";
const LINUX: &str = "x86_64-unknown-linux-gnu";
const LINUX_ARM: &str = "aarch64-unknown-linux-gnu";
const MAC: &str = "aarch64-apple-darwin";

pub const NO_KEY: &str = "no signing key is built into this steward";
pub const NOT_FROM_A_RELEASE: &str =
    "this steward was not installed from a release; updates are unavailable";
/// Where a release package puts its `install-kind` marker, from the folder of the running
/// executable: beside it (Windows installers, the archives), in `usr/lib/steward-gui` (the
/// `.deb` and the AppImage), in the bundle's `Resources` (macOS).
const MARKERS: [&str; 3] = [
    "install-kind",
    "../lib/steward-gui/install-kind",
    "../Resources/install-kind",
];

/// How this copy was installed, from the marker its package carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Nsis,
    Msi,
    Deb,
    AppImage,
    App,
    Archive,
}

impl Kind {
    pub const ALL: [Self; 6] = [
        Self::Nsis,
        Self::Msi,
        Self::Deb,
        Self::AppImage,
        Self::App,
        Self::Archive,
    ];

    /// The word in the marker.
    pub fn id(self) -> &'static str {
        match self {
            Self::Nsis => "nsis",
            Self::Msi => "msi",
            Self::Deb => "deb",
            Self::AppImage => "appimage",
            Self::App => "app",
            Self::Archive => "archive",
        }
    }

    /// Name for people.
    pub fn title(self) -> &'static str {
        match self {
            Self::Nsis => "Windows setup",
            Self::Msi => "Windows Installer package",
            Self::Deb => "Debian package",
            Self::AppImage => "AppImage",
            Self::App => "macOS app",
            Self::Archive => "archive",
        }
    }
}

/// The kind of install the running executable `exe` belongs to. The first marker found
/// decides; none, or one with another word in it, means this copy cannot update itself.
pub fn install_kind(exe: &Path) -> Result<Kind, String> {
    let dir = exe.parent().ok_or(NOT_FROM_A_RELEASE)?;
    let marker = MARKERS
        .iter()
        .find_map(|m| std::fs::read_to_string(dir.join(m)).ok())
        .ok_or(NOT_FROM_A_RELEASE)?;
    let word = marker.trim();
    Kind::ALL
        .into_iter()
        .find(|k| k.id() == word)
        .ok_or_else(|| NOT_FROM_A_RELEASE.into())
}

/// The release file that replaces a copy of this kind.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Asset {
    /// steward downloads and checks this file.
    Download { name: String },
    /// apt owns the installed package: steward only says where the file is and what to run.
    Notice {
        name: String,
        url: String,
        command: String,
    },
}

/// The file of release `version` for a copy of `kind` built for `target`, with the names the
/// release tool publishes. A kind that `target` has no package of has none.
pub fn asset(kind: Kind, target: &str, version: &str) -> Result<Asset, String> {
    let name = match (kind, target) {
        (Kind::Nsis, WINDOWS) => format!("steward_{version}_x64-setup.exe"),
        (Kind::Msi, WINDOWS) => format!("steward_{version}_x64_en-US.msi"),
        (Kind::AppImage, LINUX) => format!("steward_{version}_amd64.AppImage"),
        (Kind::App, MAC) => format!("steward_{version}_aarch64.app.tar.gz"),
        (Kind::Archive, WINDOWS) => format!("steward-{version}-{target}.zip"),
        (Kind::Archive, LINUX | LINUX_ARM | MAC) => format!("steward-{version}-{target}.tar.gz"),
        (Kind::Deb, LINUX) => {
            let name = format!("steward_{version}_amd64.deb");
            let url = steward::package_url(version, &name)
                .ok_or_else(|| format!("{version} is not a release version"))?;
            let command = format!("sudo apt install ./{name}");
            return Ok(Asset::Notice { name, url, command });
        }
        _ => {
            return Err(format!(
                "there is no {} release file for {}; updates are unavailable",
                kind.title(),
                if target.is_empty() {
                    "this system"
                } else {
                    target
                }
            ));
        }
    };
    Ok(Asset::Download { name })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Decision {
    Newer,
    UpToDate,
    NothingNewer,
}

/// Only a plain version strictly greater than the installed one is an update.
fn decide(installed: &str, offered: &str) -> Decision {
    match (plain_version(installed), plain_version(offered)) {
        (Some(i), Some(o)) if o > i => Decision::Newer,
        (Some(i), Some(o)) if o == i => Decision::UpToDate,
        _ => Decision::NothingNewer,
    }
}

/// What steward's feed says, compared with the installed version.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Latest {
    /// The latest release publishes no feed (HTTP 404): releases before the updater have none.
    NoInformation,
    UpToDate {
        version: String,
    },
    /// The feed names an older version: nothing is downloaded.
    NothingNewer {
        version: String,
    },
    Newer(Feed),
    Failed {
        why: String,
    },
}

/// Asks steward's feed through `session`, a session for [`Source::Steward`], and compares its
/// version with `installed`.
pub fn latest<T: Transport>(session: &mut Session<T>, installed: &str) -> Latest {
    let r = match session.fetch(steward::FEED, None, None, None) {
        Ok(r) => r,
        Err(why) => return Latest::Failed { why },
    };
    match r.status {
        200 => {}
        404 | 410 => return Latest::NoInformation,
        status => {
            return Latest::Failed {
                why: format!("HTTP {status}"),
            };
        }
    }
    let feed = match steward::feed(&r.body) {
        Ok(feed) => feed,
        Err(why) => return Latest::Failed { why },
    };
    match decide(installed, &feed.version) {
        Decision::Newer => Latest::Newer(feed),
        Decision::UpToDate => Latest::UpToDate {
            version: feed.version,
        },
        Decision::NothingNewer => Latest::NothingNewer {
            version: feed.version,
        },
    }
}

fn unsigned(asset: &str) -> String {
    format!("the release does not sign {asset}")
}

/// Whether `bytes` are the file `asset` as steward's release signed it: the feed's signature for
/// that name verifies with `public_key` over the complete bytes, and its trusted comment, which
/// the signature covers too, is exactly `file:<asset>`. So a signature for another file,
/// version or format, by another key, or in minisign's legacy form is refused.
pub fn verify(feed: &Feed, asset: &str, bytes: &[u8], public_key: &str) -> Result<(), String> {
    if public_key.is_empty() {
        return Err(NO_KEY.into());
    }
    let key = PublicKey::from_base64(public_key)
        .map_err(|e| format!("the signing key built into this steward is unreadable: {e}"))?;
    let text = feed.signatures.get(asset).ok_or_else(|| unsigned(asset))?;
    let signature =
        Signature::decode(text).map_err(|_| format!("the signature for {asset} is unreadable"))?;
    key.verify(bytes, &signature, false).map_err(|e| match e {
        Error::UnexpectedKeyId => format!("{asset} was signed by another key"),
        Error::UnexpectedAlgorithm => {
            format!("{asset} is signed in a form steward does not accept")
        }
        _ => format!("{asset} does not match its signature"),
    })?;
    let comment = signature.trusted_comment();
    if comment != format!("file:{asset}") {
        let mut shown = clean(comment);
        shown.truncate(shown.floor_char_boundary(200));
        return Err(format!("the signature is for {shown:?}, not for {asset}"));
    }
    Ok(())
}

/// Downloads `asset` of the release `feed` names and returns its bytes only once they passed
/// [`verify`]. Nothing is asked without a key or a signature for the file.
pub fn download<T: Transport>(
    transport: &T,
    feed: &Feed,
    asset: &str,
    public_key: &str,
) -> Result<Vec<u8>, String> {
    if public_key.is_empty() {
        return Err(NO_KEY.into());
    }
    if !feed.signatures.contains_key(asset) {
        return Err(unsigned(asset));
    }
    let url = steward::package_url(&feed.version, asset)
        .ok_or_else(|| format!("{asset} of {} has no address", feed.version))?;
    let r = Session::new(transport, Source::StewardPackage).fetch(&url, None, None, None)?;
    if r.status != 200 {
        return Err(format!("{asset}: HTTP {}", r.status));
    }
    verify(feed, asset, &r.body, public_key)?;
    Ok(r.body)
}

/// What `steward update` reports.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Report {
    pub installed: &'static str,
    pub kind: Option<Kind>,
    pub latest: Latest,
    /// The file that replaces this copy, when a newer release exists.
    pub asset: Option<Asset>,
    /// Why this copy cannot update itself.
    pub unavailable: Option<String>,
}

/// Reads the marker beside `exe` and asks steward's feed. `public_key` is [`PUBLIC_KEY`].
pub fn report<T: Transport>(transport: &T, exe: &Path, public_key: &str) -> Report {
    let latest = latest(&mut Session::new(transport, Source::Steward), INSTALLED);
    let (kind, mut unavailable) = match install_kind(exe) {
        Ok(kind) => (Some(kind), None),
        Err(why) => (None, Some(why)),
    };
    let mut file = None;
    if let (Latest::Newer(feed), Some(kind)) = (&latest, kind) {
        match asset(kind, TARGET, &feed.version) {
            Ok(a) => file = Some(a),
            Err(why) => unavailable = Some(why),
        }
    }
    // apt installs the `.deb`; steward checks no file for it.
    if unavailable.is_none() && kind != Some(Kind::Deb) && public_key.is_empty() {
        unavailable = Some(NO_KEY.into());
    }
    Report {
        installed: INSTALLED,
        kind,
        latest,
        asset: file,
        unavailable,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

    use std::sync::Mutex;
    use std::time::Duration;

    use steward_online::{Request, Response, TransportError};

    use super::*;

    const PACKAGE: &[u8] = include_bytes!("../tests/fixtures/update/package.bin");
    const ASSET: &str = "steward_0.2.0_x64-setup.exe";
    const GOOD: &str = include_str!("../tests/fixtures/update/good.minisig");

    fn key() -> &'static str {
        include_str!("../tests/fixtures/update/test.pub")
            .lines()
            .nth(1)
            .unwrap()
    }

    type Answer = fn(&Request) -> Result<Response, TransportError>;
    /// An install kind, a target and the file it updates from, if any.
    type Case<'a> = (Kind, &'a str, Option<Result<Asset, String>>);

    /// Answers every request with `answer` and keeps what was asked. No time passes.
    struct Net {
        sent: Mutex<Vec<Request>>,
        answer: Answer,
    }

    impl Net {
        fn new(answer: Answer) -> Self {
            Self {
                sent: Mutex::default(),
                answer,
            }
        }

        fn sent(&self) -> Vec<(Source, String)> {
            let sent = self.sent.lock().unwrap();
            sent.iter().map(|r| (r.source, r.url.clone())).collect()
        }
    }

    impl Transport for Net {
        fn send(&self, r: &Request) -> Result<Response, TransportError> {
            self.sent.lock().unwrap().push(r.clone());
            (self.answer)(r)
        }
        fn wait(&self, _: Duration) {}
    }

    fn ok(body: &[u8]) -> Result<Response, TransportError> {
        Ok(Response {
            status: 200,
            body: body.to_vec(),
            ..Response::default()
        })
    }

    fn status(status: u16) -> Result<Response, TransportError> {
        Ok(Response {
            status,
            ..Response::default()
        })
    }

    fn feed(version: &str, signatures: &[(&str, &str)]) -> Feed {
        Feed {
            version: version.into(),
            published_ms: None,
            notes: String::new(),
            signatures: signatures
                .iter()
                .map(|(a, s)| (a.to_string(), s.to_string()))
                .collect(),
        }
    }

    fn feed_json(version: &str) -> Vec<u8> {
        serde_json::json!({
            "version": version,
            "pub_date": "2026-12-20T10:00:00Z",
            "notes": "Faster scans.",
            "signatures": { ASSET: GOOD },
        })
        .to_string()
        .into_bytes()
    }

    #[test]
    fn only_a_plain_greater_version_is_an_update() {
        use Decision::*;
        for (installed, offered, want) in [
            ("0.1.1", "0.2.0", Newer),
            ("0.1.1", "0.1.2", Newer),
            ("0.9.9", "1.0.0", Newer),
            ("0.1.9", "0.1.10", Newer),
            ("0.1.1", "0.1.1", UpToDate),
            ("0.2.0", "0.1.1", NothingNewer),
            ("0.1.10", "0.1.9", NothingNewer),
            ("0.1.1", "0.2.0-rc.1", NothingNewer),
            ("0.1.1", "v0.2.0", NothingNewer),
            ("0.1.1", "0.2", NothingNewer),
            ("0.1.1", "00.2.0", NothingNewer),
            ("0.1.1", "", NothingNewer),
        ] {
            assert_eq!(decide(installed, offered), want, "{installed} {offered}");
        }
    }

    #[test]
    fn the_feed_decides_and_a_missing_feed_is_no_information() {
        let answers: [(Answer, &str); 6] = [
            (|_| ok(&feed_json("0.2.0")), "newer"),
            (|_| ok(&feed_json("0.1.1")), "up_to_date"),
            (|_| ok(&feed_json("0.1.0")), "nothing_newer"),
            (|_| status(404), "no_information"),
            (|_| ok(&feed_json("0.2.0-rc.1")), "failed"),
            (
                |_| Err(TransportError::Network("dns error".into())),
                "failed",
            ),
        ];
        for (answer, want) in answers {
            let net = Net::new(answer);
            let latest = latest(&mut Session::new(&net, Source::Steward), "0.1.1");
            let got = serde_json::to_value(&latest).unwrap();
            assert_eq!(got["status"], want, "{got}");
            assert_eq!(net.sent()[0], (Source::Steward, steward::FEED.to_string()));
            if want == "newer" {
                assert_eq!(got["version"], "0.2.0");
                assert_eq!(got["notes"], "Faster scans.");
                assert!(got.get("signatures").is_none(), "{got}");
            }
        }
    }

    #[test]
    fn the_marker_beside_the_executable_names_the_install_kind() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let exe = bin.join("steward");
        let write = |path: &str, text: &str| {
            let path = bin.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };

        assert_eq!(install_kind(&exe).unwrap_err(), NOT_FROM_A_RELEASE);
        write("../Resources/install-kind", "app\n");
        assert_eq!(install_kind(&exe), Ok(Kind::App));
        write("../lib/steward-gui/install-kind", "appimage\r\n");
        assert_eq!(
            install_kind(&exe),
            Ok(Kind::AppImage),
            "the second place wins"
        );
        write("install-kind", "nsis");
        assert_eq!(install_kind(&exe), Ok(Kind::Nsis), "the first place wins");
        for word in ["msi", "deb", "archive"] {
            write("install-kind", word);
            assert_eq!(install_kind(&exe).map(Kind::id), Ok(word));
        }
        // The first marker found decides, even when it says nothing known.
        for unknown in ["", "NSIS", "nsis archive", "portable", "../nsis"] {
            write("install-kind", unknown);
            assert_eq!(
                install_kind(&exe).unwrap_err(),
                NOT_FROM_A_RELEASE,
                "{unknown}"
            );
        }
    }

    #[test]
    fn each_install_kind_updates_from_its_own_release_file() {
        let download = |name: &str| Ok(Asset::Download { name: name.into() });
        let cases = [
            (Kind::Nsis, WINDOWS, Some(download("steward_0.2.0_x64-setup.exe"))),
            (Kind::Msi, WINDOWS, Some(download("steward_0.2.0_x64_en-US.msi"))),
            (Kind::Archive, WINDOWS, Some(download("steward-0.2.0-x86_64-pc-windows-msvc.zip"))),
            (Kind::AppImage, LINUX, Some(download("steward_0.2.0_amd64.AppImage"))),
            (Kind::Archive, LINUX, Some(download("steward-0.2.0-x86_64-unknown-linux-gnu.tar.gz"))),
            (
                Kind::Deb,
                LINUX,
                Some(Ok(Asset::Notice {
                    name: "steward_0.2.0_amd64.deb".into(),
                    url: "https://github.com/gabaeba/steward/releases/download/v0.2.0/steward_0.2.0_amd64.deb".into(),
                    command: "sudo apt install ./steward_0.2.0_amd64.deb".into(),
                })),
            ),
            (Kind::Archive, LINUX_ARM, Some(download("steward-0.2.0-aarch64-unknown-linux-gnu.tar.gz"))),
            (Kind::App, MAC, Some(download("steward_0.2.0_aarch64.app.tar.gz"))),
            (Kind::Archive, MAC, Some(download("steward-0.2.0-aarch64-apple-darwin.tar.gz"))),
        ];
        let mut all: Vec<Case> = cases.into();
        for target in [
            WINDOWS,
            LINUX,
            LINUX_ARM,
            MAC,
            "",
            "riscv64gc-unknown-linux-gnu",
        ] {
            for kind in Kind::ALL {
                if !all.iter().any(|(k, t, _)| *k == kind && *t == target) {
                    all.push((kind, target, None));
                }
            }
        }
        assert_eq!(all.len(), 36);
        for (kind, target, want) in all {
            let got = asset(kind, target, "0.2.0");
            match want {
                Some(want) => assert_eq!(got, want, "{kind:?} on {target}"),
                None => {
                    let e = got.unwrap_err();
                    assert!(
                        e.ends_with("updates are unavailable"),
                        "{kind:?} on {target}: {e}"
                    );
                }
            }
        }
        // The names are the ones the release tool publishes.
        assert_eq!(WINDOWS, "x86_64-pc-windows-msvc");
        assert_eq!(MAC, "aarch64-apple-darwin");
    }

    #[test]
    fn only_the_signed_file_with_its_own_name_passes() {
        let signed = feed("0.2.0", &[(ASSET, GOOD)]);
        assert_eq!(verify(&signed, ASSET, PACKAGE, key()), Ok(()));

        let refused = |f: &Feed, bytes: &[u8], key: &str| verify(f, ASSET, bytes, key).unwrap_err();
        let one = |sig: &str| feed("0.2.0", &[(ASSET, sig)]);
        let fixture = |name: &str| {
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/update")
                .join(name);
            std::fs::read_to_string(path).unwrap()
        };

        assert_eq!(refused(&signed, PACKAGE, ""), NO_KEY);
        assert_eq!(
            refused(
                &feed("0.2.0", &[("steward_0.2.0_x64_en-US.msi", GOOD)]),
                PACKAGE,
                key()
            ),
            format!("the release does not sign {ASSET}")
        );
        let mut changed = PACKAGE.to_vec();
        changed[0] ^= 1;
        assert_eq!(
            refused(&signed, &changed, key()),
            format!("{ASSET} does not match its signature")
        );
        assert_eq!(
            refused(&signed, &PACKAGE[..PACKAGE.len() - 1], key()),
            format!("{ASSET} does not match its signature")
        );
        // The trusted comment is signed too: changing it breaks the signature.
        let renamed = GOOD.replace(
            "trusted comment: file:steward_0.2.0_x64-setup.exe",
            "trusted comment: file:steward_0.2.0_x64-setup.exe\tnew",
        );
        assert_eq!(
            refused(&one(&renamed), PACKAGE, key()),
            format!("{ASSET} does not match its signature")
        );
        assert_eq!(
            refused(&one(&fixture("other-key.minisig")), PACKAGE, key()),
            format!("{ASSET} was signed by another key")
        );
        for (other, comment) in [
            ("other-format.minisig", "file:steward_0.2.0_x64_en-US.msi"),
            ("other-version.minisig", "file:steward_0.1.9_x64-setup.exe"),
        ] {
            assert_eq!(
                refused(&one(&fixture(other)), PACKAGE, key()),
                format!("the signature is for {comment:?}, not for {ASSET}")
            );
        }
        let e = refused(&one(&fixture("default-comment.minisig")), PACKAGE, key());
        assert!(e.starts_with("the signature is for \"timestamp:"), "{e}");
        // A legacy signature is good, but not in the form steward accepts.
        let legacy = fixture("legacy.minisig");
        let pk = PublicKey::from_base64(key()).unwrap();
        assert!(
            pk.verify(PACKAGE, &Signature::decode(&legacy).unwrap(), true)
                .is_ok()
        );
        assert_eq!(
            refused(&one(&legacy), PACKAGE, key()),
            format!("{ASSET} is signed in a form steward does not accept")
        );
        assert_eq!(
            refused(&one("untrusted comment: x\nnot base64"), PACKAGE, key()),
            format!("the signature for {ASSET} is unreadable")
        );
        assert!(refused(&signed, PACKAGE, "RWQ").contains("unreadable"));
    }

    #[test]
    fn a_download_is_returned_only_after_its_signature_passed() {
        let net = Net::new(|_| ok(PACKAGE));
        let signed = feed("0.2.0", &[(ASSET, GOOD)]);
        assert_eq!(download(&net, &signed, ASSET, key()).unwrap(), PACKAGE);
        assert_eq!(
            net.sent(),
            [(
                Source::StewardPackage,
                "https://github.com/gabaeba/steward/releases/download/v0.2.0/steward_0.2.0_x64-setup.exe".to_string()
            )]
        );

        let changed = Net::new(|_| ok(b"steward test packagf\n"));
        assert!(download(&changed, &signed, ASSET, key()).is_err());
        let missing = Net::new(|_| status(404));
        assert!(download(&missing, &signed, ASSET, key()).is_err());

        // Without a key, a signature or an address nothing is asked.
        let net = Net::new(|_| ok(PACKAGE));
        assert_eq!(download(&net, &signed, ASSET, "").unwrap_err(), NO_KEY);
        let other = "steward_0.2.0_amd64.AppImage";
        assert!(download(&net, &signed, other, key()).is_err());
        let odd = feed("0.2.0", &[("../x", GOOD)]);
        assert!(download(&net, &odd, "../x", key()).is_err());
        assert!(net.sent().is_empty());
    }

    #[test]
    fn the_report_names_the_file_or_why_there_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("steward.exe");
        let newer = Net::new(|_| ok(&feed_json("99.0.0")));
        let r = report(&newer, &exe, key());
        assert_eq!((r.kind, r.asset), (None, None));
        assert_eq!(r.unavailable.as_deref(), Some(NOT_FROM_A_RELEASE));
        assert!(matches!(r.latest, Latest::Newer(ref f) if f.version == "99.0.0"));

        std::fs::write(dir.path().join("install-kind"), "archive").unwrap();
        let want = asset(Kind::Archive, TARGET, "99.0.0");
        let r = report(&newer, &exe, key());
        assert_eq!(
            (r.kind, &r.asset),
            (Some(Kind::Archive), &want.clone().ok())
        );
        assert_eq!(r.unavailable, want.clone().err());
        let r = report(&newer, &exe, "");
        assert_eq!(r.unavailable, Some(want.err().unwrap_or(NO_KEY.into())));

        // apt installs a `.deb`, so it needs no key; an AppImage marker on Windows is no AppImage.
        let kind = |word: &str| std::fs::write(dir.path().join("install-kind"), word).unwrap();
        kind("deb");
        let deb = report(&newer, &exe, "");
        kind("appimage");
        let appimage = report(&newer, &exe, key());
        if TARGET == LINUX {
            assert!(matches!(deb.asset, Some(Asset::Notice { .. })));
            assert_eq!(deb.unavailable, None);
        }
        if TARGET == WINDOWS {
            assert_eq!(deb.asset, None);
            let e = appimage.unavailable.unwrap();
            assert!(e.starts_with("there is no AppImage release file"), "{e}");
        }

        let none = Net::new(|_| status(404));
        let r = report(&none, &exe, key());
        assert_eq!((r.latest, r.asset), (Latest::NoInformation, None));
    }
}
