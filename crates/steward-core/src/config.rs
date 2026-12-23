//! What steward keeps of a configuration file the user registered (ADR-035): which files it refuses by
//! name, how bytes become text, and the text without what looks like a secret. Pure.
//!
//! [`Filtered`] is the only form the rest of steward gets. Nothing here quotes the file in an error, and
//! nothing may panic on one: Rust prints the string of a slice that went wrong.

use serde::{Deserialize, Serialize};

use crate::text::clean;

mod filter;

/// Stands for everything that was left out, always the same whatever it was. A control character, and
/// those of a file are removed before the filter runs, so a file cannot bring one along.
const MARK: char = '\u{1}';

/// How [`MARK`] is shown to people. A file can contain these words; [`parts`] tells the two apart.
pub const LEFT_OUT: &str = "[left out]";

/// The largest file steward reads.
pub const MAX_BYTES: u64 = 1024 * 1024;

pub const REFUSED_NAME: &str = "files with this name or in this folder usually hold secrets";
pub const NOT_TEXT: &str = "not UTF-8 or UTF-16 text";
pub const MOSTLY_SECRETS: &str = "most of its lines hold what looks like a secret";
pub const KEY_FILE: &str = "a file with a private key";

/// The last part of a path, without case.
const NAMES: &[&str] = &[
    ".authinfo",
    ".boto",
    ".claude.json",
    ".curlrc",
    ".databrickscfg",
    ".dockercfg",
    ".fetchmailrc",
    ".histfile",
    ".lesshst",
    ".mbsyncrc",
    ".msmtprc",
    ".my.cnf",
    ".mylogin.cnf",
    ".netrc",
    ".npmrc",
    ".offlineimaprc",
    ".pgpass",
    ".pypirc",
    ".s3cfg",
    "fish_variables",
    ".terraformrc",
    ".vault_pass",
    ".viminfo",
    ".wgetrc",
    ".yarnrc",
    ".yarnrc.yml",
    "_netrc",
    "auth.json",
    "auth.toml",
    "consolehost_history.txt",
    "gradle.properties",
    "gshadow",
    "k3s.yaml",
    "kaggle.json",
    "key3.db",
    "key4.db",
    "keys.txt",
    "key.txt",
    "login data",
    "logins.json",
    "ngrok.yml",
    "npmrc",
    "nuget.config",
    "passwd",
    "pgpass.conf",
    "rclone.conf",
    "recentservers.xml",
    "shadow",
    "sitemanager.xml",
    "terraform.rc",
    "vault_pass.txt",
    "winscp.ini",
    "wp-config.php",
    "wpa_supplicant.conf",
];
const NAME_STARTS: &[&str] = &[
    ".env",
    "id_dsa",
    "id_ecdsa",
    "id_ed25519",
    "id_rsa",
    "id_xmss",
    "kubeconfig",
];
const NAME_CONTAINS: &[&str] = &[
    "apikey",
    "api_key",
    "api-key",
    "cookie",
    "credential",
    "keyring",
    "oauth_creds",
    "passphrase",
    "password",
    "private_key",
    "private-key",
    "privatekey",
    "recovery-code",
    "recovery_code",
    "secret",
    "service-account",
    "serviceaccount",
];
const NAME_ENDS: &[&str] = &[
    ".age",
    ".agekey",
    ".asc",
    ".der",
    ".env",
    ".gpg",
    ".jks",
    ".kdb",
    ".kdbx",
    ".key",
    ".keystore",
    ".keytab",
    ".nmconnection",
    ".ovpn",
    ".p12",
    ".p8",
    ".pem",
    ".pfx",
    ".pgp",
    ".pkcs8",
    ".ppk",
    ".tfstate",
    ".tfvars",
    ".tfvars.json",
];
/// Endings of copies: `.npmrc.bak` is refused like `.npmrc`.
const COPIES: &[&str] = &[
    ".backup", ".bak", ".copy", ".old", ".orig", ".save", ".swp", ".tmp", "~",
];
/// Folders whose files are refused wherever they are below them, with the ends of the paths that are not.
const FOLDERS: &[(&str, &[&str])] = &[
    (".aws", &[]),
    (".azure", &[]),
    (".fly", &[]),
    (".gnupg", &[".conf"]),
    (".kube", &[]),
    (".oci", &[]),
    (".snowsql", &[]),
    (".ssh", &[".ssh/config", ".conf"]),
    (".zsh_sessions", &[]),
    ("gcloud", &[]),
    ("wireguard", &[]),
];

/// A folder and a name in it that is harmless anywhere else.
const IN_FOLDER: &[(&str, &str)] = &[
    (".config", "hub"),
    (".docker", "config.json"),
    (".m2", "settings.xml"),
    ("docker", "config.json"),
    ("doctl", "config.yaml"),
    ("gh", "hosts.yml"),
    ("github cli", "hosts.yml"),
    ("glab-cli", "config.yml"),
    ("hcloud", "cli.toml"),
    ("stripe", "config.toml"),
];
/// Files of programs and styles, where "token" means a part of a text or of a design.
const TOKENS_OF_CODE: &[&str] = &["css", "js", "less", "lua", "scss", "ts", "vim"];

/// Whether steward refuses the file at `path` for its name alone, whatever is in it.
pub fn refused_name(path: &str) -> bool {
    let mut path = path.to_lowercase().replace('\\', "/");
    while let Some(original) = COPIES.iter().find_map(|c| path.strip_suffix(c)) {
        path = original.to_string();
    }

    let mut parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let Some(name) = parts.pop() else {
        return false;
    };
    let folder = parts.last().copied().unwrap_or_default();
    let own = name.trim_start_matches('.');
    let (rest, ending) = own.rsplit_once('.').unwrap_or((own, ""));
    let mut words = rest.split(|c: char| !c.is_alphanumeric());
    let token = words.any(|w| matches!(w, "token" | "tokens")) && !TOKENS_OF_CODE.contains(&ending);
    // `.zsh_history`, `history` and `ConsoleHost_history.txt`, but not `history.lua`.
    let commands = own.ends_with("history") || rest.ends_with("history") && ending == "txt";
    NAMES.contains(&name) && folder != "pam.d"
        || token
        || commands
        || NAME_STARTS.iter().any(|s| name.starts_with(s))
        || NAME_CONTAINS.iter().any(|s| name.contains(s))
        || NAME_ENDS.iter().any(|s| name.ends_with(s))
        || IN_FOLDER.contains(&(folder, name))
        || FOLDERS.iter().any(|(folder, harmless)| {
            let parts_of_ssh = path.contains("/.ssh/config.d/");
            parts.contains(folder) && !parts_of_ssh && !harmless.iter().any(|h| path.ends_with(h))
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Encoding {
    Utf8,
    Utf16Le,
    Utf16Be,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineEnds {
    Lf,
    Crlf,
    Cr,
    Mixed,
    /// One line without an end, or nothing.
    None,
}

/// How a file writes its text. Beside the lines, so that a change of it is one change and not one in
/// every line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Format {
    pub encoding: Encoding,
    pub byte_order_mark: bool,
    pub line_ends: LineEnds,
    /// Whether the last line has an end too.
    pub last_line_ends: bool,
}

/// A file's text without what looks like a secret. Only [`read`] and [`again`] make one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filtered(Vec<String>);

impl Filtered {
    /// The lines as they are stored and compared: what was left out is one control character in them, which
    /// [`parts`] and [`shown`] tell from the text.
    pub fn lines(&self) -> &[String] {
        &self.0
    }

    /// The form [`again`] takes.
    pub fn stored(&self) -> String {
        self.0.iter().flat_map(|l| [l.as_str(), "\n"]).collect()
    }

    /// The numbers of the lines where something was left out, from 1.
    pub fn gaps(&self) -> Vec<usize> {
        let gaps = self.0.iter().enumerate().filter(|(_, l)| has_gap(l));
        gaps.map(|(n, _)| n + 1).collect()
    }
}

/// Whether something was left out of a line of [`Filtered`].
pub fn has_gap(line: &str) -> bool {
    line.contains(MARK)
}

/// The parts of a line of [`Filtered`]; `None` is what was left out.
pub fn parts(line: &str) -> Vec<Option<&str>> {
    let mut out = Vec::new();
    for (n, text) in line.split(MARK).enumerate() {
        if n > 0 {
            out.push(None);
        }
        if !text.is_empty() {
            out.push(Some(text));
        }
    }
    out
}

/// A line of [`Filtered`] for people.
pub fn shown(line: &str) -> String {
    line.replace(MARK, LEFT_OUT)
}

/// The text of the file at `path` without what looks like a secret, or why steward keeps nothing of it.
pub fn read(path: &str, bytes: &[u8]) -> Result<(Format, Filtered), &'static str> {
    let (format, lines) = decode(bytes)?;
    // Before the filter: a character nobody sees could split a word it looks for.
    let lines: Vec<String> = lines.iter().map(|l| visible(l)).collect();
    if lines.iter().any(|l| l.starts_with("PuTTY-User-Key-File")) {
        return Err(KEY_FILE);
    }
    let (kept, secrets) = settled(path, lines);
    let filled = kept.iter().filter(|l| l.contains(is_content)).count();
    if secrets * 2 > filled {
        return Err(MOSTLY_SECRETS);
    }
    Ok((format, Filtered(kept)))
}

/// The filter, run until it finds nothing more, and how many lines with secrets the first run found. So on its
/// own result it changes nothing, whatever the file looks like.
fn settled(path: &str, mut lines: Vec<String>) -> (Vec<String>, usize) {
    let mut secrets = None;
    // Every run that changes something leaves less text, so this ends; one or two runs are usual.
    loop {
        let (kept, found) = filter::run(filter::style(path, &lines), &lines);
        let secrets = *secrets.get_or_insert(found);
        if kept == lines {
            return (kept, secrets);
        }
        lines = kept;
    }
}

/// A line without control characters and without those that take no space.
fn visible(line: &str) -> String {
    let hidden = ['\u{ad}', '\u{200b}', '\u{2060}', '\u{feff}'];
    clean(line).replace(hidden, "")
}

/// The filter as a number that is another one after every change of it, so that a store can tell what went
/// through the one of today: a hash (FNV-1a) of its source.
pub fn version() -> i64 {
    static VERSION: std::sync::LazyLock<i64> = std::sync::LazyLock::new(|| {
        let sources = [
            include_str!("config.rs"),
            include_str!("config/filter.rs"),
            include_str!("config/filter/lexer.rs"),
            include_str!("config/filter/token.rs"),
            include_str!("config/filter/words.rs"),
        ];
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for byte in sources
            .iter()
            .flat_map(|s| s.bytes())
            .filter(|b| *b != b'\r')
        {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
        hash.cast_signed()
    });
    *VERSION
}

fn is_content(c: char) -> bool {
    c.is_alphanumeric() || c == MARK
}

/// The filter of today on text an earlier one let through ([`Filtered::stored`]). On text of its own it
/// changes nothing.
pub fn again(path: &str, stored: &str) -> Filtered {
    let whole = |line: &str| -> String {
        let parts: Vec<String> = line.split(MARK).map(visible).collect();
        parts.join(&MARK.to_string())
    };
    Filtered(settled(path, stored.lines().map(whole).collect()).0)
}

fn decode(bytes: &[u8]) -> Result<(Format, Vec<String>), &'static str> {
    let (encoding, byte_order_mark, text) = match bytes {
        [0xEF, 0xBB, 0xBF, rest @ ..] => (Encoding::Utf8, true, utf8(rest)),
        [0xFF, 0xFE, rest @ ..] => (Encoding::Utf16Le, true, utf16(rest, u16::from_le_bytes)),
        [0xFE, 0xFF, rest @ ..] => (Encoding::Utf16Be, true, utf16(rest, u16::from_be_bytes)),
        // Text in the Latin alphabet has a zero in every second byte then.
        _ if is_utf16(zeros(bytes, 1), zeros(bytes, 0), bytes.len()) => {
            (Encoding::Utf16Le, false, utf16(bytes, u16::from_le_bytes))
        }
        _ if is_utf16(zeros(bytes, 0), zeros(bytes, 1), bytes.len()) => {
            (Encoding::Utf16Be, false, utf16(bytes, u16::from_be_bytes))
        }
        _ => (Encoding::Utf8, false, utf8(bytes)),
    };
    let text = text.filter(|t| !t.contains('\0')).ok_or(NOT_TEXT)?;
    let (mut crlf, mut lf, mut cr) = (0, 0, 0);
    let mut lines = Vec::new();
    let mut rest = text.as_str();
    while let Some(at) = rest.find(['\r', '\n']) {
        let (line, end) = rest.split_at(at);
        lines.push(line.to_string());
        rest = if let Some(r) = end.strip_prefix("\r\n") {
            crlf += 1;
            r
        } else if let Some(r) = end.strip_prefix('\n') {
            lf += 1;
            r
        } else {
            cr += 1;
            end.strip_prefix('\r').unwrap_or_default()
        };
    }
    let last_line_ends = rest.is_empty();
    if !last_line_ends {
        lines.push(rest.to_string());
    }
    let format = Format {
        encoding,
        byte_order_mark,
        line_ends: match (lf, crlf, cr) {
            (0, 0, 0) => LineEnds::None,
            (_, 0, 0) => LineEnds::Lf,
            (0, _, 0) => LineEnds::Crlf,
            (0, 0, _) => LineEnds::Cr,
            _ => LineEnds::Mixed,
        },
        last_line_ends,
    };
    Ok((format, lines))
}

/// How many of the bytes at even (`at` 0) or odd places are zero.
fn zeros(bytes: &[u8], at: usize) -> usize {
    let places = bytes.iter().skip(at).step_by(2);
    places.filter(|b| **b == 0).count()
}

/// Whether every second byte of most of the text is zero, and hardly any of the others: letters such as
/// `─` have a zero there.
fn is_utf16(high: usize, low: usize, len: usize) -> bool {
    high * 4 > len && high > low * 5
}

fn utf8(bytes: &[u8]) -> Option<String> {
    String::from_utf8(bytes.to_vec()).ok()
}

fn utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> Option<String> {
    let (pairs, rest) = bytes.as_chunks::<2>();
    let units: Vec<u16> = pairs.iter().map(|p| unit(*p)).collect();
    String::from_utf16(&units).ok().filter(|_| rest.is_empty())
}
