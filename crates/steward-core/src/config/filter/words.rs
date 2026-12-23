//! The names that say secret, those of variables that hold none, and the values that give nothing away.

use super::{MARK, tail};

/// The words that say secret by themselves.
const SECRET: &[&str] = &[
    "authorization",
    "bearer",
    "contrasena",
    "contraseña",
    "passcode",
    "senha",
    "wachtwoord",
];
/// The same inside a longer word or over several, without what separates them: `PGPASSWORD`, `extraHeader`.
const SECRET_INSIDE: &[&str] = &[
    "accesskey",
    "apikey",
    "authkey",
    "extraheader",
    "kennwort",
    "motdepasse",
    "passphrase",
    "passwd",
    "password",
    "passwort",
    "privatekey",
    "secret",
    "sessionid",
];
/// Words that mean something else as often, so only with `=` or `:`, a quoted value, or as an option.
const WEAK: &[&str] = &[
    "auth",
    "cookie",
    "cookies",
    "credential",
    "credentials",
    "creds",
    "jwt",
    "otp",
    "pass",
    "passkey",
    "pat",
    "pin",
    "psk",
    "pw",
    "pwd",
    "pwds",
    "sig",
    "signature",
    "totp",
    "webhook",
];
/// They end like one of those and are none.
const NOT_WEAK: &[&str] = &["bypass", "compass", "oldpwd", "trespass"];
/// Behind one of the words above these say that the value is about the secret and not the secret.
const ABOUT: &[&str] = &[
    "authentication",
    "budget",
    "color",
    "colors",
    "count",
    "customizations",
    "helper",
    "highlighting",
    "length",
    "lifetime",
    "limit",
    "manager",
    "max",
    "min",
    "prompt",
    "prompts",
    "provider",
    "store",
    "style",
    "styles",
    "timeout",
    "type",
    "types",
    "usage",
    "window",
];
/// The same, but only when the value is a path or an address.
const PLACE: &[&str] = &["endpoint", "file", "files", "path", "uri", "url"];
/// In front of `tokens`: a number of them.
const COUNTED: &[&str] = &["budget", "count", "max", "min", "num"];
/// In front of `key` or behind it: a key of a table, one everybody may know, or what a keyboard does. Whether a key is
/// one of the keyboard is seen from its value ([`is_chord`]).
const OTHER_KEYS: &[&str] = &[
    "bind", "binding", "bindings", "cache", "code", "codes", "foreign", "handle", "map", "press",
    "public", "restore", "sort",
];

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Class {
    Harmless,
    Weak,
    Strong,
    /// `<any word>_key`: a secret unless the value is a key of the keyboard.
    Key,
    /// A secret unless the value is a path or an address.
    Place,
    /// `tokens`: a secret unless the value is a number.
    Tokens,
}

impl Class {
    /// Whether the value shows that this is not about a secret.
    pub(super) fn excuses(self, value: &str) -> bool {
        let bare = super::near(value)
            .split(" #")
            .next()
            .unwrap_or_default()
            .trim();
        let value = bare.trim_matches(|c: char| c.is_whitespace() || "\"',;()[]{}".contains(c));
        match self {
            Class::Harmless => true,
            Class::Weak | Class::Strong => false,
            Class::Key => is_chord(value),
            Class::Place => {
                let place = value.contains("://") || value.starts_with(['/', '~', '$', '.', '%']);
                place || value.get(1..3) == Some(":\\")
            }
            Class::Tokens => {
                let number = bare.trim_end_matches([',', ';', '}', ')']).trim_end();
                !number.is_empty() && number.chars().all(|c| c.is_ascii_digit())
            }
        }
    }
}

/// The words of a name in lower case: `x-api-key`, `apiKey` and `API_KEY` alike.
fn split(name: &str) -> Vec<String> {
    let chars: Vec<char> = name.chars().collect();
    let mut out: Vec<String> = Vec::new();
    let mut last: Option<char> = None;
    for (n, &c) in chars.iter().enumerate() {
        if !c.is_alphanumeric() {
            last = None;
            continue;
        }
        let lower_next = chars.get(n + 1).is_some_and(|c| c.is_lowercase());
        let begins = last.is_none_or(|l| {
            l.is_numeric() != c.is_numeric()
                || c.is_uppercase() && (!l.is_uppercase() || lower_next)
        });
        if begins {
            out.push(String::new());
        }
        if let Some(word) = out.last_mut() {
            word.extend(c.to_lowercase());
        }
        last = Some(c);
    }
    out
}

/// What a name says about its value.
pub(super) fn class(name: &str) -> Class {
    // Git's: the id of a key everybody may know.
    if name.to_lowercase().ends_with("signingkey") {
        return Class::Harmless;
    }
    let words = split(name);
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let whole = words.concat();
    let word = |n: usize| words.get(n).copied().unwrap_or_default();
    let token = |n: usize| word(n).ends_with("token") || word(n).ends_with("tokens");
    let secret = |n: usize| {
        SECRET.contains(&word(n))
            || token(n)
            || word(n) == "string" && n > 0 && word(n - 1) == "secure"
    };
    // The word in which the last of them ends.
    let ends = SECRET_INSIDE
        .iter()
        .filter_map(|s| whole.rfind(s).map(|at| at + s.len()));
    let inside = ends.max().map(|end| {
        let mut from = 0;
        let holds = |w: &&str| {
            from += w.len();
            from >= end
        };
        words.iter().position(holds).unwrap_or(0)
    });
    let found = (0..words.len()).rfind(|n| secret(*n)).max(inside);
    if let Some(n) = found {
        let has = |list: &[&str]| words.iter().skip(n + 1).any(|w| list.contains(w));
        let counted = token(n) && words[..n].iter().any(|w| COUNTED.contains(w));
        return match words.last() {
            // `PASSWORD_STORE_KEY`
            Some(&("key" | "keys")) => Class::Strong,
            _ if has(ABOUT) || counted => Class::Harmless,
            _ if has(PLACE) => Class::Place,
            Some(last) if last.ends_with("tokens") => Class::Tokens,
            _ => Class::Strong,
        };
    }
    let key = words.iter().rposition(|w| matches!(*w, "key" | "keys"));
    if let Some(n) = key.filter(|n| *n > 0) {
        let other = OTHER_KEYS.contains(&word(n - 1)) || OTHER_KEYS.contains(&word(n + 1));
        let place = PLACE.contains(&word(n + 1));
        return match (other, place) {
            (true, _) => Class::Harmless,
            (_, true) => Class::Place,
            _ => Class::Key,
        };
    }
    let digits = |w: &&&str| w.chars().all(char::is_numeric);
    match words.iter().rev().find(|w| !digits(w)) {
        Some(w) if NOT_WEAK.contains(w) => Class::Harmless,
        // `bindpw hunter2`: more than the short word.
        Some(w) if w.len() > 3 && (w.ends_with("pw") || w.ends_with("pwd")) => Class::Strong,
        Some(w) if WEAK.contains(w) || w.ends_with("pass") => Class::Weak,
        Some(&"key") if name.starts_with("--") => Class::Weak,
        _ => Class::Harmless,
    }
}

/// Whether a section with this name holds secrets.
pub(super) fn is_section(name: &str) -> bool {
    let last = split(name).pop().unwrap_or_default();
    class(name) == Class::Strong || matches!(last.as_str(), "credentials" | "tokens" | "passwords")
}

/// Names that hold the value of the name beside them.
pub(super) fn says_value(name: &str) -> bool {
    const NAMES: [&str; 9] = [
        "value",
        "val",
        "default",
        "defaultvalue",
        "string",
        "text",
        "data",
        "content",
        "current",
    ];
    NAMES.iter().any(|n| n.eq_ignore_ascii_case(name))
}

/// Keys of a keyboard, alone or together: `ctrl+shift+k`, `F5`.
fn is_chord(value: &str) -> bool {
    const KEYS: &[&str] = &[
        "alt",
        "backspace",
        "caps",
        "capslock",
        "cmd",
        "command",
        "control",
        "ctrl",
        "del",
        "delete",
        "down",
        "end",
        "enter",
        "esc",
        "escape",
        "fn",
        "home",
        "hyper",
        "insert",
        "leader",
        "left",
        "lock",
        "meta",
        "mod",
        "opt",
        "option",
        "pagedown",
        "pageup",
        "return",
        "right",
        "shift",
        "space",
        "super",
        "tab",
        "up",
        "win",
    ];
    let mut parts = value.split(['+', '-', '_', ' ']).filter(|p| !p.is_empty());
    !value.is_empty()
        && parts.all(|p| {
            let p = p.to_lowercase();
            let function = p.strip_prefix('f').is_some_and(|n| n.parse::<u8>().is_ok());
            p.chars().count() == 1 || function || KEYS.contains(&p.as_str())
        })
}

/// A word that switches something on or off.
pub(super) fn is_switch(word: &str) -> bool {
    const WORDS: [&str; 9] = [
        "true", "false", "yes", "no", "on", "off", "null", "none", "nil",
    ];
    WORDS.iter().any(|w| w.eq_ignore_ascii_case(word))
}

/// Variables of shells whose values hold no secret.
const HARMLESS: &[&str] = &[
    "BAT_PAGER",
    "BAT_STYLE",
    "BAT_THEME",
    "BROWSER",
    "CASE_SENSITIVE",
    "CC",
    "CDPATH",
    "CFLAGS",
    "CLICOLOR",
    "COLORTERM",
    "COMPLETION_WAITING_DOTS",
    "CXX",
    "DISPLAY",
    "EDITOR",
    "FPATH",
    "GPG_TTY",
    "GREP_COLOR",
    "GREP_COLORS",
    "HISTCONTROL",
    "HISTFILE",
    "HISTFILESIZE",
    "HISTIGNORE",
    "HISTSIZE",
    "HISTTIMEFORMAT",
    "HYPHEN_INSENSITIVE",
    "IFS",
    "INFOPATH",
    "KEYTIMEOUT",
    "LANG",
    "LANGUAGE",
    "LDFLAGS",
    "LESS",
    "LSCOLORS",
    "LS_COLORS",
    "MAKEFLAGS",
    "MANPAGER",
    "MANPATH",
    "MAXIMUMHISTORYCOUNT",
    "OSH_THEME",
    "OUTPUTENCODING",
    "PAGER",
    "PATH",
    "PATHEXT",
    "PLUGINS",
    "PROMPT",
    "PROMPT_COMMAND",
    "PROMPT_DIRTRIM",
    "PS1",
    "PS2",
    "PS3",
    "PS4",
    "PSSTYLE",
    "RPROMPT",
    "SAVEHIST",
    "SHELL",
    "SSH_AUTH_SOCK",
    "TERM",
    "TERMINAL",
    "TMOUT",
    "TZ",
    "UPDATE_ZSH_DAYS",
    "VISUAL",
    "WORDCHARS",
    "ZSH",
    "ZSH_COMPDUMP",
    "ZSH_CUSTOM",
    "ZSH_THEME",
];
const HARMLESS_STARTS: &[&str] = &[
    "FISH_",
    "FZF_ALT_",
    "FZF_CTRL_",
    "FZF_DEFAULT_",
    "GTK_",
    "LC_",
    "POWERLEVEL9K_",
    "QT_",
    "STARSHIP_",
    "XDG_",
    "ZSH_AUTOSUGGEST_",
    "ZSH_HIGHLIGHT_",
];
/// Only with a value that has a place in it.
const PLACE_ENDS: &[&str] = &["_DIR", "_HOME", "_PATH", "_ROOT", "PATH"];

pub(super) fn harmless_name(name: &str, value: &str) -> bool {
    let name = name.to_ascii_uppercase();
    HARMLESS.contains(&name.as_str())
        || name.ends_with("PREFERENCE")
        || HARMLESS_STARTS.iter().any(|s| name.starts_with(s))
        || value.contains(['/', '\\']) && PLACE_ENDS.iter().any(|s| name.ends_with(s))
}

/// Nothing, on or off, a number of at most two digits, other variables, or paths.
pub(super) fn harmless_value(value: &str) -> bool {
    let unquoted = match (value.strip_prefix('"'), value.strip_prefix('\'')) {
        (Some(v), _) => v.strip_suffix('"'),
        // In single quotes `$` is a letter like any other.
        (_, Some(v)) => v.strip_suffix('\'').filter(|v| !v.contains('$')),
        _ => Some(value),
    };
    let Some(value) = unquoted else {
        return false;
    };
    let of = |c: char| c.is_alphanumeric() || "_-./\\~$:;{}@+% ".contains(c);
    let number = value.len() <= 2 && value.chars().all(|c| c.is_ascii_digit());
    // `C:\Program Files\x` is one path, and `/usr/bin/tool -k x` is a command.
    let mut spaced = value.split(' ').skip(1);
    if !value.chars().all(of)
        || spaced.any(|w| !w.contains(['/', '\\']) || w.starts_with(['/', '-']))
    {
        return false;
    }
    let mut parts = Vec::new();
    for part in value.split([':', ';']) {
        match parts.pop() {
            // `C:\` is one path, and `$env:NAME` one variable.
            Some(p) if is_drive(p, part) => parts.push("/"),
            Some("$env") => parts.push("$e"),
            Some("${env") => parts.push("${e}"),
            before => parts.extend(before.into_iter().chain([part])),
        }
    }
    number || is_switch(value) || parts.into_iter().all(is_place)
}

fn is_drive(before: &str, after: &str) -> bool {
    let mut letters = before.chars();
    let letter = letters.next().is_some_and(|c| c.is_ascii_alphabetic());
    letter && letters.next().is_none() && after.starts_with(['/', '\\'])
}

/// A variable, a path that begins at a known place, or both together.
fn is_place(part: &str) -> bool {
    let slash = |s: &str| s.is_empty() || s.starts_with(['/', '\\']);
    if let Some(rest) = part.strip_prefix('$') {
        let after = if let Some(r) = rest.strip_prefix('{') {
            let Some((name, after)) = r.split_once('}') else {
                return false;
            };
            if name.is_empty() || !name.chars().all(super::is_variable) {
                return false;
            }
            after
        } else if rest.starts_with(['@', '$']) {
            tail(rest, 1)
        } else {
            let after = rest.trim_start_matches(super::is_variable);
            if after.len() == rest.len() {
                return false;
            }
            after
        };
        return slash(after) || after.starts_with('$') && is_place(after);
    }
    match part.strip_prefix(['~', '.']) {
        Some(rest) => slash(rest.strip_prefix('.').unwrap_or(rest)),
        None => part.is_empty() || part.starts_with('/') && !part.contains(MARK),
    }
}
