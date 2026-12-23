//! Rule 2: what is written like a secret, whatever it is called.

use super::super::MARK;
use super::{QUOTES, before, head, is_name, near, runs, tail};

/// The line without the pieces that look like a secret, and whether there was one.
pub(super) fn without(line: &str) -> (String, bool) {
    // Addresses first: a password can have the characters that end a piece.
    let line_without = replaced(line, &addresses(line));
    let line = line_without.as_str();
    // The id of a signing key is public and looks like a token.
    let public = line.trim_start().to_lowercase().starts_with("signingkey");
    let words = runs(line, 0, |c| {
        !(c.is_whitespace() || QUOTES.contains(&c) || c == MARK)
    });
    let generated = words.into_iter().filter(|(a, b)| {
        let word = without_colors(line.get(*a..*b).unwrap_or_default());
        word.split(',').any(is_generated)
    });
    let line_without = replaced(line, &generated.collect::<Vec<_>>());
    let line = line_without.as_str();
    let of =
        |c: char| !(c.is_whitespace() || QUOTES.contains(&c) || ",;<>()[]{}|\u{1}".contains(c));
    let pieces = runs(line, 0, of).into_iter().filter_map(|(start, end)| {
        let piece = line.get(start..end)?;
        // The name in front of `=` stays.
        let from = match piece.split_once('=') {
            Some((name, value))
                if !name.is_empty()
                    && name.chars().all(is_name)
                    && value.contains(|c| c != '=') =>
            {
                name.len() + 1
            }
            _ => 0,
        };
        let value = tail(piece, from);
        if is_token(value) || is_random(value) && !public {
            return Some((start + from, end));
        }
        let user = user_in(value)?;
        Some((start + from, start + from + user))
    });
    let out = replaced(line, &pieces.collect::<Vec<_>>());
    let found = out.matches(MARK).count() > 0;
    (out, found)
}

/// The line with one mark in place of each range. Two that stand beside each other are one.
fn replaced(line: &str, ranges: &[(usize, usize)]) -> String {
    let mut out = String::new();
    let mut kept = 0;
    for (a, b) in ranges {
        out.push_str(line.get(kept..*a).unwrap_or_default());
        if !out.ends_with(MARK) {
            out.push(MARK);
        }
        kept = *b;
    }
    let rest = tail(line, kept);
    out.push_str(if out.ends_with(MARK) {
        rest.trim_start_matches(MARK)
    } else {
        rest
    });
    out
}

/// The user and the password of every `scheme://user:password@host`, up to the last `@` of the address.
fn addresses(line: &str) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for (at, _) in line.match_indices("://") {
        let start = at + 3;
        if out.last().is_some_and(|(_, end)| start < *end) {
            continue;
        }
        // The quote or bracket the address stands in ends it.
        let scheme = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.');
        let around = head(line, at).trim_end_matches(scheme).chars().next_back();
        let close = match around {
            Some('(') => Some(')'),
            Some('[') => Some(']'),
            Some('<') => Some('>'),
            Some(q) if QUOTES.contains(&q) => Some(q),
            _ => None,
        };
        let rest = near(tail(line, start));
        let ends = |c: char| c.is_whitespace() || c == '"' || c == '`' || Some(c) == close;
        let rest = head(rest, rest.find(ends).unwrap_or(rest.len()));
        let host_end = rest.find(['/', '?', '#', '\\']).unwrap_or(rest.len());
        let user = match head(rest, host_end).rfind('@') {
            Some(at) => head(rest, at),
            // A password can have a `/`; `/@name` is a part of a path.
            None => match rest.rfind('@') {
                Some(at)
                    if !head(rest, at).ends_with('/') && head(rest, host_end).contains(':') =>
                {
                    head(rest, at)
                }
                _ => continue,
            },
        };
        if !user.is_empty() && user != "git" && !user.starts_with(MARK) {
            out.push((start, start + user.len()));
        }
    }
    out
}

/// The length of `user:password` in front of a host without a scheme.
fn user_in(piece: &str) -> Option<usize> {
    const SCHEMES: [&str; 3] = ["jsr", "mailto", "npm"];
    let at = piece.rfind('@')?;
    let (user, password) = head(piece, at).split_once(':')?;
    let path = password.starts_with(['/', '\\']) || password.ends_with('/');
    let named = !user.is_empty() && !SCHEMES.contains(&user) && !password.is_empty();
    (named && !path && at + 1 < piece.len()).then_some(at)
}

/// How the tokens of known services begin.
const TOKENS: &[&str] = &[
    "AGE-SECRET-KEY-",
    "AIza",
    "AKIA",
    "ASIA",
    "ATATT3",
    "EAAC",
    "NRAK-",
    "PMAK-",
    "SG.",
    "dapi",
    "dckr_pat_",
    "dop_v1_",
    "eyJ",
    "figd_",
    "gho_",
    "ghp_",
    "ghr_",
    "ghs_",
    "ghu_",
    "github_pat_",
    "glpat-",
    "gsk_",
    "hf_",
    "hvs.",
    "key-",
    "lin_api_",
    "npm_",
    "nvapi-",
    "pk_live_",
    "pypi-",
    "r8_",
    "rk_live_",
    "shpat_",
    "sk-",
    "sk_live_",
    "sk_test_",
    "xai-",
    "xapp-",
    "xoxa-",
    "xoxb-",
    "xoxe-",
    "xoxp-",
    "xoxr-",
    "xoxs-",
    "ya29.",
];

fn is_token(piece: &str) -> bool {
    /// Enough to tell, and a long line is not read again for each of them.
    const LOOK: usize = 64;
    TOKENS.iter().any(|t| {
        piece.match_indices(t).any(|(at, _)| {
            let rest = tail(piece, at + t.len());
            let of = |c: &char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
            let body: String = rest.chars().take(LOOK).take_while(of).collect();
            let has = |f: fn(&char) -> bool| body.chars().any(|c| f(&c));
            let mixed = has(char::is_ascii_digit)
                || has(char::is_ascii_uppercase) && has(char::is_ascii_lowercase)
                || t.ends_with("IA") && !has(char::is_ascii_lowercase);
            body.len() >= 12 && mixed && !before(piece, at).is_some_and(char::is_alphanumeric)
        })
    })
}

/// What a password manager makes: small letters, capitals, digits and signs without words. Patterns and
/// formats have those too, and are told by how they are written.
fn is_generated(word: &str) -> bool {
    const WRITTEN: [&str; 12] = [
        "A-Z", "a-z", "0-9", "\\", "%{", "${", "#{", "$(", "://", "*.", "/", "=>",
    ];
    let signs = |c: char| c.is_ascii_punctuation() && !"_-+/.~=:".contains(c);
    let mix = mix(word);
    let all = mix.kinds == 3 && word.contains(signs);
    let long = (12..=128).contains(&word.len());
    long && all && mix.in_words * 2 < word.len() && !WRITTEN.iter().any(|w| word.contains(w))
}

/// A word without its colors, `#1D2021`: a line for a prompt or a status bar has many.
fn without_colors(word: &str) -> String {
    let mut parts = word.split('#');
    let mut out = parts.next().unwrap_or_default().to_string();
    for part in parts {
        let digits = part.chars().take_while(char::is_ascii_hexdigit).count();
        if !matches!(digits, 6 | 8) {
            out.push('#');
            out.push_str(part);
        } else {
            out.push_str(tail(part, digits));
        }
    }
    out
}

/// Whether letters and digits are mixed as nobody writes them. Names are made of words, and less than half of a
/// random token looks like one. `-`, `_` and the like can be in a token too, but only a few of them: a path
/// or a list of numbers has more.
fn is_random(piece: &str) -> bool {
    let piece = without_uuids(piece);
    let alone = |c: char| c.is_ascii_alphanumeric();
    let joined = |c: char| c.is_ascii_alphanumeric() || "_-+/.~=".contains(c);
    let any = |of, test: fn(&str) -> bool| {
        let mut all = runs(&piece, 0, of).into_iter();
        all.any(|(a, b)| piece.get(a..b).is_some_and(test))
    };
    any(alone, |run| {
        let mix = mix(run);
        let capitals = !run.contains(|c: char| c.is_ascii_lowercase()) && mix.changes >= 1;
        run.len() >= 16
            && (mix.changes >= 3 || capitals || mix.kinds > 1 && mix.in_words * 2 < run.len())
            // No word is that long.
            || run.len() >= 28 && mix.kinds == 1 && mix.in_words > 0
    }) || any(joined, |run| {
        let len = run.chars().filter(char::is_ascii_alphanumeric).count();
        let mix = mix(run);
        let few = (run.len() - len) * 4 <= len;
        len >= 20 && few && mix.kinds > 1 && mix.in_words * 2 < len
    })
}

/// How a text of letters and digits is mixed.
#[derive(Default)]
struct Mix {
    /// Of small letters, capitals and digits, how many it has.
    kinds: usize,
    /// How often a letter stands beside a digit.
    changes: usize,
    /// How many characters are in runs of four small letters or more, with the capital they begin with, or of
    /// four capitals. Three are enough when they stand alone, as in `EGL_DMA_BUF`.
    in_words: usize,
}

fn mix(text: &str) -> Mix {
    let mut out = Mix::default();
    let (mut lower, mut upper, mut digit) = (false, false, false);
    let mut last = ' ';
    // The run that ends at `last`, and whether nothing of its kind stood right before it.
    let (mut run, mut alone) = (0, false);
    for c in text.chars().chain([' ']) {
        lower |= c.is_ascii_lowercase();
        upper |= c.is_ascii_uppercase();
        digit |= c.is_ascii_digit();
        let letters = c.is_ascii_alphabetic() && last.is_ascii_alphabetic();
        let same = letters && (c.is_ascii_uppercase() == last.is_ascii_uppercase());
        // `Word`, and the last capital of `HTMLWord`.
        let word_begins = letters && c.is_ascii_lowercase() && last.is_ascii_uppercase();
        if same {
            run += 1;
        } else {
            let ended = if word_begins { run - 1 } else { run };
            let whole = alone && !c.is_ascii_alphanumeric();
            out.in_words += if ended >= 4 || whole && ended == 3 {
                ended
            } else {
                0
            };
            alone = !last.is_ascii_alphanumeric();
            run = usize::from(c.is_ascii_alphabetic()) + usize::from(word_begins);
        }
        let beside = c.is_ascii_alphanumeric() && last.is_ascii_alphanumeric();
        out.changes += usize::from(beside && c.is_ascii_digit() != last.is_ascii_digit());
        last = c;
    }
    out.kinds = usize::from(lower) + usize::from(upper) + usize::from(digit);
    out
}

/// Settings of Windows are full of UUIDs that name something. One is no sign of a secret.
fn without_uuids(piece: &str) -> String {
    const PARTS: [usize; 5] = [8, 4, 4, 4, 12];
    let of = |c: char| c.is_ascii_hexdigit() || c == '-';
    let mut out = piece.to_string();
    for (a, b) in runs(piece, 0, of).into_iter().rev() {
        let run = piece.get(a..b).unwrap_or_default();
        if run.split('-').map(str::len).eq(PARTS) {
            out.replace_range(a..b, " ");
        }
    }
    out
}
