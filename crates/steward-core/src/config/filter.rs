//! What is left out of a configuration file (ADR-035). Three rules, and where in doubt more goes:
//!
//! 1. Words, in every file: behind a name that says secret the rest of the line goes, and the lines after
//!    it up to the end of the value.
//! 2. Form, in every file: key blocks, user and password in an address, and what is written like a token.
//! 3. Assignments, in shell files: every value, unless its name is known or the value is plainly harmless.
//!
//! The names are in `words`, and [`lexer`] says where a value ends.

use std::collections::HashSet;

use super::MARK;
use lexer::{Line, Open, below, closing_tag, continues, value_end};
use words::{Class, class, harmless_name, says_value};

mod lexer;
mod token;
mod words;

/// How a file is written, as far as it matters where its strings and comments end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Style {
    Text,
    /// Lua, JavaScript and Python, whose strings have a backslash in either kind of quotes.
    Code,
    Nix,
    Lisp,
    Vim,
    Batch,
    /// sh and its relatives, and csh.
    Posix,
    Fish,
    PowerShell,
}

impl Style {
    /// Whether rule 3 holds.
    fn is_shell(self) -> bool {
        matches!(
            self,
            Self::Batch | Self::Posix | Self::Fish | Self::PowerShell
        )
    }
}

/// Which rules a file gets. A shell file under another name is recognized by its first line or by a line that
/// exports a variable, so it does not get the looser rules by accident.
pub(super) fn style(path: &str, lines: &[String]) -> Style {
    const ENDS: &[(&str, Style)] = &[
        (".ps1", Style::PowerShell),
        (".psm1", Style::PowerShell),
        (".psd1", Style::PowerShell),
        (".nu", Style::PowerShell),
        (".cmd", Style::Batch),
        (".bat", Style::Batch),
        (".fish", Style::Fish),
        (".sh", Style::Posix),
        (".bash", Style::Posix),
        (".zsh", Style::Posix),
        (".ksh", Style::Posix),
        (".csh", Style::Posix),
        (".tcsh", Style::Posix),
        ("bashrc", Style::Posix),
        ("zshrc", Style::Posix),
        (".el", Style::Lisp),
        (".emacs", Style::Lisp),
        (".lisp", Style::Lisp),
        (".scm", Style::Lisp),
        (".clj", Style::Lisp),
        (".edn", Style::Lisp),
        (".lua", Style::Code),
        (".js", Style::Code),
        (".cjs", Style::Code),
        (".mjs", Style::Code),
        (".ts", Style::Code),
        (".py", Style::Code),
        (".nix", Style::Nix),
        (".vim", Style::Vim),
        ("vimrc", Style::Vim),
    ];
    const NAMES: &[&str] = &[
        ".aliases",
        ".bash_aliases",
        ".bashrc",
        ".zshrc",
        ".bash_login",
        ".bash_logout",
        ".bash_profile",
        ".cshrc",
        ".exports",
        ".extra",
        ".functions",
        ".kshrc",
        ".login",
        ".profile",
        ".tcshrc",
        ".xinitrc",
        ".xprofile",
        ".xsession",
        ".xsessionrc",
        ".zlogin",
        ".zlogout",
        ".zprofile",
        ".zshenv",
        "environment",
        "profile",
        "zlogin",
        "zprofile",
        "zshenv",
    ];
    let path = path.to_lowercase().replace('\\', "/");
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", &path));
    if let Some((_, style)) = ENDS.iter().find(|(e, _)| name.ends_with(e)) {
        return *style;
    }
    // Also `.zshrc.local` and the files of `.bashrc.d`.
    let is_shell = |n: &&str| {
        let rest = name.strip_prefix(*n);
        rest.is_some_and(|r| r.is_empty() || n.starts_with('.') && r.starts_with(['.', '_']))
    };
    let parts = [".bashrc.d", ".zshrc.d", "environment.d", "profile.d"];
    if NAMES.iter().any(is_shell) || parts.iter().any(|p| folder.ends_with(p)) {
        return Style::Posix;
    }
    if let Some(program) = lines.first().and_then(|l| l.strip_prefix("#!")) {
        match program {
            p if p.contains("pwsh") => return Style::PowerShell,
            p if p.contains("fish") => return Style::Fish,
            p if p.contains("sh") => return Style::Posix,
            _ => {}
        }
    }
    let exports = |line: &String| {
        let line = line.trim_start_matches(|c: char| c.is_whitespace() || c == '#');
        let mut words = line.split_whitespace();
        let first = words.next()?.to_lowercase();
        if first.starts_with("$env:") || first.starts_with("${env:") {
            return Some(Style::PowerShell);
        }
        let mut second = words.next()?;
        let flag = second.starts_with('-') && second.contains('x');
        if flag {
            second = words.next()?;
        }
        let assigns = second
            .split_once('=')
            .is_some_and(|(name, _)| !name.is_empty() && name.chars().all(is_variable));
        match first.as_str() {
            "export" if assigns => Some(Style::Posix),
            "declare" | "typeset" if flag && assigns => Some(Style::Posix),
            "setenv" if words.next().is_some() => Some(Style::Posix),
            "set" if flag && second.chars().all(is_variable) && words.next().is_some() => {
                Some(Style::Fish)
            }
            _ => None,
        }
    };
    lines.iter().find_map(exports).unwrap_or(Style::Text)
}

/// Something to leave out, from `at` in its line.
struct Find {
    at: usize,
    what: What,
    /// By rule 1 or 2. What only rule 3 leaves out does not make a file one of secrets.
    secret: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum What {
    /// A value that begins there.
    Value,
    /// A plain [`What::Value`] behind a name at this place and `=` or `:`. YAML and INI files continue it in lines
    /// that stand deeper than the name.
    Assigned { name: usize },
    /// The value of the name at this place is empty here and can stand in the lines below. `named`: a sign says
    /// that there is one.
    Below { name: usize, named: bool },
    /// Its value is the next line.
    Next,
    /// The text up to the end of an element of XML, in this line.
    Element { end: usize },
    /// A key block.
    Block,
    /// Here-documents, which the line begins from there on.
    Here { from: usize },
    /// Left out by an earlier run.
    Done,
}

/// A line and what its surroundings say about it.
struct Context<'a> {
    style: Style,
    line: Line<'a>,
    lines: &'a [String],
    /// Its place in them.
    n: usize,
    around: Around,
}

#[derive(Clone, Copy)]
struct Around {
    /// It is beside a line that names a secret, as in `name: API_TOKEN` over `value: ...`.
    beside: bool,
    /// It is in a section named after secrets.
    section: bool,
}

/// The lines with [`MARK`] in place of what is left out, and how many of them held what looks like a
/// secret.
pub(super) fn run(style: Style, lines: &[String]) -> (Vec<String>, usize) {
    let beside = beside_names(style, lines);
    let starts = lexer::open_at_starts(style, lines);
    let mut out = Vec::new();
    let mut secrets = 0;
    let mut section = false;
    let mut i = 0;
    while i < lines.len() {
        let last = (i..lines.len())
            .find(|n| !continues(style, &lines[*n]))
            .unwrap_or(lines.len() - 1);
        if let Some(name) = heading(style, &lines[i]) {
            section = words::is_section(name);
        }
        let around = Around {
            beside: beside.contains(&i),
            section,
        };
        if last > i {
            let Some((n, at)) = first_in_group(style, around, lines, &starts[i], i..=last) else {
                out.extend(lines[i..=last].iter().cloned());
                i = last + 1;
                continue;
            };
            // What was found ends what is kept of all these lines, wherever in them it is.
            out.extend(lines[i..n].iter().cloned());
            out.push(marked(token::without(head(&lines[n], at)).0));
            secrets += 1;
            i = value_end(style, lines, &starts, n, at).max(last) + 1;
            continue;
        }
        let (line, found_token) = token::without(&lines[i]);
        let context = Context {
            style,
            line: Line::new(style, &line, &starts[i]),
            lines,
            n: i,
            around,
        };
        let mut from = 0;
        let mut end = i;
        let found = loop {
            let Some(f) = find(&context, from) else {
                break None;
            };
            // Marks can have made the line shorter than it was.
            let value = |at: usize| value_end(style, lines, &starts, i, at.min(lines[i].len()));
            end = match f.what {
                What::Done => i,
                What::Value => value(f.at),
                What::Assigned { name } => {
                    let end = value(f.at);
                    lexer::deeper(style, lines, i, name, end)
                }
                What::Here { from } => value(from),
                What::Below { name, named } => below(style, lines, &starts, i, (name, named)),
                What::Element { end } => end,
                What::Next => next_value(style, lines, &starts, i),
                What::Block => (i..lines.len())
                    .find(|n| {
                        let from = if *n == i { f.at } else { 0 };
                        tail(&lines[*n], from).contains("-----END")
                    })
                    .unwrap_or(lines.len() - 1),
            };
            // Nothing stands below after all.
            if end == i && matches!(f.what, What::Below { .. } | What::Next) {
                if f.at >= line.len() {
                    break None;
                }
                from = f.at;
                continue;
            }
            break Some(f);
        };
        secrets += usize::from(found_token || found.as_ref().is_some_and(|f| f.secret));
        match found {
            Some(f) => out.push(marked(head(&line, f.at).to_string())),
            None => {
                end = i;
                out.push(line);
            }
        }
        i = end + 1;
    }
    (out, secrets)
}

/// How far around a place a line is looked at, in bytes. A whole file can be one line, and then each place
/// would mean reading all of it.
const NEAR: usize = 2_000;

/// The start of a text that belongs to one place.
fn near(text: &str) -> &str {
    head(text, text.floor_char_boundary(NEAR))
}

/// The last line of a value that is the next line: of an element, when it begins one.
fn next_value(style: Style, lines: &[String], starts: &[Vec<Open>], first: usize) -> usize {
    let is_value = |n: &usize| !lines[*n].trim().is_empty() && !comments(style, &lines[*n]);
    let Some(n) = (first + 1..lines.len()).find(is_value) else {
        return first;
    };
    let end = element(&lines[n], lines[n].len()).and_then(|tag| closing_tag(lines, n, 0, &tag));
    end.unwrap_or_else(|| value_end(style, lines, starts, n, 0))
}

fn comments(style: Style, line: &str) -> bool {
    Line::new(style, line.trim_start(), &[]).in_comment(0)
}

/// One mark, however much is left out there.
fn marked(mut kept: String) -> String {
    if !kept.ends_with(MARK) {
        kept.push(MARK);
    }
    kept
}

fn head(line: &str, at: usize) -> &str {
    line.get(..at).unwrap_or(line)
}

fn tail(line: &str, at: usize) -> &str {
    line.get(at..).unwrap_or_default()
}

fn before(line: &str, at: usize) -> Option<char> {
    head(line, at).chars().next_back()
}

fn is_variable(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Runs of the characters `of` allows, as places in the line.
fn runs(line: &str, from: usize, of: fn(char) -> bool) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    for (at, c) in line.char_indices().filter(|(at, _)| *at >= from) {
        match (of(c), start) {
            (true, None) => start = Some(at),
            (false, Some(s)) => {
                out.push((s, at));
                start = None;
            }
            _ => {}
        }
    }
    out.extend(start.map(|s| (s, line.len())));
    out
}

/// The name of an INI or TOML section, for a line that begins one.
fn heading(style: Style, line: &str) -> Option<&str> {
    let line = line.trim();
    let inner = line.strip_prefix('[')?.split(']').next()?;
    (style == Style::Text && line.contains(']') && !line.contains(['=', ',']))
        .then(|| inner.trim_matches(['[', '"', ' ']))
}

/// Where the first thing to leave out is in lines that continue each other, looked at one by one and
/// joined: a name can be in one line and its value in the next, and a token can be split between them.
fn first_in_group(
    style: Style,
    around: Around,
    lines: &[String],
    open: &[Open],
    group: std::ops::RangeInclusive<usize>,
) -> Option<(usize, usize)> {
    let (first, last) = (*group.start(), *group.end());
    let first_of = |line: &str| -> Option<usize> {
        let context = Context {
            style,
            line: Line::new(style, line, open),
            lines,
            n: last,
            around,
        };
        let mut from = 0;
        let found = loop {
            match find(&context, from) {
                Some(f) if matches!(f.what, What::Below { .. } | What::Next) => {
                    if f.at >= line.len() {
                        break None;
                    }
                    from = f.at;
                }
                f => break f.map(|f| f.at),
            }
        };
        let token = token::without(line).0.find(MARK);
        found.into_iter().chain(token).min()
    };
    let mut joined = String::new();
    // Where each line begins in it.
    let mut starts = Vec::new();
    let mut found: Option<(usize, usize)> = None;
    for (n, line) in lines.iter().enumerate().take(last + 1).skip(first) {
        starts.push(joined.len());
        let whole = if n < last {
            head(line, line.len() - 1)
        } else {
            line
        };
        joined.push_str(whole);
        if found.is_none() {
            found = first_of(whole).map(|at| (n, at));
        }
    }
    let at = first_of(&joined);
    let there = at.map(|at| {
        // At the start of a line it is the end of the one before.
        let n = starts.iter().rposition(|s| *s < at).unwrap_or(0);
        (first + n, at - starts.get(n).copied().unwrap_or(0))
    });
    found.into_iter().chain(there).min()
}

/// The first thing in the line, from `from` on, that ends what is kept of it.
fn find(cx: &Context, from: usize) -> Option<Find> {
    let line = cx.line.text;
    let all = [
        input(line),
        in_section(cx, from),
        word(cx, from),
        command(line, from),
        block(line, from),
        match cx.style {
            Style::PowerShell => powershell(cx, from),
            Style::Posix | Style::Fish | Style::Batch => posix(cx, from),
            Style::Text | Style::Code | Style::Nix | Style::Lisp | Style::Vim => None,
        },
    ];
    // The first of two at one place: rule 1 stands before rule 3.
    let all = all.into_iter().flatten().map(|f| settled(line, f));
    all.min_by_key(|f| f.at)
}

/// What an earlier run left out is not looked for again, and the lines below it are not its value. Quotes and
/// brackets that run kept in front of the mark stay.
fn settled(line: &str, f: Find) -> Find {
    let rest = tail(line, f.at);
    let mark = rest.trim_start_matches(|c: char| !c.is_alphanumeric() && c != MARK);
    let at = match head(line, f.at).strip_suffix(MARK) {
        Some(ahead) => ahead.len(),
        None if mark.starts_with(MARK) => line.len() - mark.len(),
        None => return f,
    };
    Find {
        at,
        what: What::Done,
        ..f
    }
}

// Rule 1.

const QUOTES: [char; 3] = ['"', '\'', '`'];

fn is_closing(c: char) -> bool {
    c.is_whitespace() || QUOTES.contains(&c) || matches!(c, ',' | ';' | ')' | ']' | '}' | '>')
}

/// Where the value begins when `=` or `:` stands behind the name that ends at `end`.
fn value_at(line: &str, end: usize) -> Option<usize> {
    let rest = tail(line, end);
    let rest = rest.trim_start_matches(|c| QUOTES.contains(&c) || c == ']' || c == '}');
    let rest = rest.trim_start();
    let rest = match rest.strip_prefix(['+', '?', '|']) {
        Some(r) if r.starts_with('=') => r,
        _ => rest,
    };
    let value = rest.strip_prefix(['=', ':'])?.trim_start();
    Some(line.len() - value.len())
}

/// Whether the name at `start` is itself a value: `name: API_TOKEN`, `<add key="ApiKey"`.
fn is_value(line: &str, start: usize) -> bool {
    let ahead = head(line, start).trim_end_matches(QUOTES).trim_end();
    ahead.ends_with(['=', ':', '>'])
}

/// What gives the name at `start`, when something does: `name:`, `key=`, `<name>`.
fn given_by(line: &str, start: usize) -> Option<&str> {
    const NAMING: [&str; 9] = [
        "env",
        "field",
        "header",
        "id",
        "key",
        "name",
        "parameter",
        "property",
        "variable",
    ];
    let ahead = head(line, start).trim_end_matches(QUOTES).trim_end();
    let ahead = ahead.strip_suffix(['=', ':', '>'])?;
    let ahead = ahead.trim_end().trim_end_matches(QUOTES);
    let name = tail(ahead, ahead.trim_end_matches(is_name).len());
    NAMING
        .iter()
        .any(|n| n.eq_ignore_ascii_case(name))
        .then_some(name)
}

/// The name of the XML tag that `at` is inside of.
fn element(line: &str, at: usize) -> Option<String> {
    let ahead = head(line, at);
    let near = ahead.floor_char_boundary(ahead.len().saturating_sub(NEAR));
    let start = near + tail(ahead, near).rfind('<')? + 1;
    let tag: String = tail(line, start)
        .chars()
        .take_while(|c| is_name(*c))
        .collect();
    let is_tag = tag.starts_with(|c: char| c.is_alphabetic());
    // At the end of a line its tag can be closed already.
    let inside = !tail(ahead, start).contains('>') || at == line.len();
    (is_tag && inside).then_some(tag)
}

fn is_name(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '.')
}

fn word(cx: &Context, from: usize) -> Option<Find> {
    let line = cx.line.text;
    let secret = |at, what| {
        Some(Find {
            at,
            what,
            secret: true,
        })
    };
    runs(line, from, is_name)
        .into_iter()
        .find_map(|(start, end)| {
            let name = line.get(start..end)?;
            let ahead = before(line, start);
            let mut class = class(name);
            if cx.around.beside && says_value(name) {
                class = Class::Strong;
            }
            if class == Class::Harmless || head(line, start).ends_with("</") {
                return None;
            }
            // An element of XML, or an attribute of one that names it.
            let tag = element(line, start).filter(|_| cx.style == Style::Text);
            let tag = tag.filter(|t| *t == name || is_value(line, start));
            // Without its closing tag it is no element: `<password>` in a comment.
            let closes = tag.and_then(|tag| {
                let lines = std::slice::from_ref(&cx.lines[cx.n]);
                let here = closing_tag(lines, 0, end.min(lines[0].len()), &tag);
                here.map(|_| cx.n)
                    .or_else(|| closing_tag(cx.lines, cx.n, cx.lines[cx.n].len(), &tag))
            });
            if let Some(last) = closes {
                let rest = tail(line, end).trim_start_matches(|c: char| is_closing(c) || c == '/');
                let empty =
                    rest.is_empty() && tail(line, end).contains("/>") || rest.starts_with("</");
                return if empty {
                    None
                } else {
                    secret(end, What::Element { end: last })
                };
            }
            let option = name.starts_with('-') || ahead == Some('/');
            let used = head(line, start).trim_end_matches('{').ends_with('$');
            // A part of a path, and a variable that is used and not set.
            if class != Class::Harmless && (matches!(ahead, Some('/' | '\\')) || used) {
                class = Class::Weak;
            }
            // What is left of the string a place is inside of, or of the line.
            let of_string = |at: usize| match cx.line.quote(at) {
                Some(quote) => tail(line, at).split(quote).next().unwrap_or_default(),
                None => tail(line, at),
            };
            // Where the name begins, with its quote.
            let column = start - usize::from(ahead.is_some_and(|c| QUOTES.contains(&c)));
            // Whether another string stands behind the one that ends there: `"password: " + "..."`.
            let and_more = |at: usize, value: &str| {
                let rest = tail(line, at + value.len() + 1);
                cx.line.quote(at).is_some()
                    && rest.contains(QUOTES)
                    && rest.contains(char::is_alphanumeric)
            };
            if let Some(at) = value_at(line, end) {
                if cx.style == Style::Posix && is_alias(head(line, start)) {
                    return None;
                }
                let inside = cx.line.quote(at);
                let value = of_string(at);
                let bare = |c: char| is_closing(c) && !QUOTES.contains(&c);
                if is_block_scalar(value) || value.trim_matches(bare).is_empty() {
                    if and_more(at, value) {
                        return secret(at, What::Value);
                    }
                    // The string ends there, or an empty value in a shell, which is an empty value.
                    let ended =
                        inside.is_some() || cx.style.is_shell() && cx.style != Style::PowerShell;
                    let below = What::Below {
                        name: column,
                        named: true,
                    };
                    return if ended { None } else { secret(at, below) };
                }
                let opens = cx.style == Style::Nix && value.trim_end().ends_with("''");
                if says_nothing(value) && !opens || class.excuses(value) {
                    return None;
                }
                let plain = !value.starts_with(QUOTES) && !value.starts_with(['{', '[', '(', '@']);
                let assigned = What::Assigned { name: column };
                return secret(at, if plain { assigned } else { What::Value });
            }
            let rest = tail(line, end);
            let unquoted = rest.trim_start_matches(QUOTES);
            let at = line.len() - unquoted.trim_start().len();
            let value = tail(line, at);
            let quoted = value.starts_with(['"', '\'', '@']);
            // `[credential "https://..."]` is a heading of Git's.
            let plain = !matches!(ahead, Some('[' | '/' | '\\')) && !used;
            // `wpa-psk ...` at the start of a line of an old configuration format.
            let setting = cx.style == Style::Text
                && head(line, start).trim().is_empty()
                && name.contains(['-', '_'])
                && value.split_whitespace().count() == 1;
            // A function, and the name of an alias.
            let defined =
                cx.style.is_shell() && (rest.starts_with("()") || is_alias(head(line, start)));
            let strong =
                class == Class::Strong || name.starts_with('-') || quoted && plain || setting;
            if !strong || defined || class.excuses(value) {
                return None;
            }
            let empty =
                |c: char| is_closing(c) || matches!(c, '(' | '{' | '[' | '<' | '\\' | '&' | '|');
            if value.trim_matches(empty).is_empty() || value.starts_with("</") {
                // Alone in its line, in a list, or in a `<key>`.
                let alone = option && value.trim_matches(is_closing).is_empty();
                let listed = rest.starts_with("\",") || rest.starts_with("',");
                let listed = listed && unquoted.trim_start_matches(is_closing).is_empty();
                if let Some(close) = value.strip_prefix("</") {
                    // `<key>Password</key><string>...`, in this line or in the next.
                    let behind = close.find('>').map_or(line.len(), |n| at + 2 + n + 1);
                    if tail(line, behind).contains(char::is_alphanumeric) {
                        return secret(behind, What::Value);
                    }
                    let key = close.to_lowercase().starts_with("key") || name.starts_with('-');
                    return if key {
                        secret(line.len(), What::Next)
                    } else {
                        None
                    };
                }
                if alone || listed && !is_value(line, start) {
                    return secret(line.len(), What::Next);
                }
                let below = What::Below {
                    name: start,
                    named: false,
                };
                let ends = value.is_empty() && cx.style == Style::Lisp;
                return if ends {
                    secret(line.len(), below)
                } else {
                    None
                };
            }
            // In a string only what is left of it counts.
            let left = of_string(at);
            if left.trim_matches(empty).is_empty() && !and_more(at, left) {
                return None;
            }
            secret(at, What::Value)
        })
}

/// `|` or `>` of YAML, which say that the value stands below.
fn is_block_scalar(value: &str) -> bool {
    let value = value.split(" #").next().unwrap_or_default().trim();
    let sign = |c: char| matches!(c, '+' | '-') || c.is_ascii_digit();
    value.starts_with(['|', '>']) && value.chars().skip(1).all(sign)
}

/// A value behind a name of rule 1 that gives nothing away.
fn says_nothing(value: &str) -> bool {
    let value = value.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ';'));
    let closed = value.trim_end_matches(['}', ']', ')']).trim_end();
    let word = closed.trim_matches(['"', '\'']);
    words::is_switch(word)
        || matches!(value, "\"\"" | "''" | "[]" | "{}")
        || matches!(closed, "\"\"" | "''")
}

/// The lines beside one that names a secret and has its value elsewhere, as in `name: API_TOKEN` and `value: ...`
/// of one item of a list, or in one line. In them [`says_value`] names count.
fn beside_names(style: Style, lines: &[String]) -> HashSet<usize> {
    const LINES: usize = 8;
    let mut out = HashSet::new();
    if style.is_shell() {
        return out;
    }
    for (n, line) in lines.iter().enumerate() {
        let names = runs(line, 0, is_name).into_iter().any(|(start, end)| {
            let name = line.get(start..end).unwrap_or_default();
            // In a `<key>` it is the next element that has its value.
            let in_key = head(tail(line, end), 5).eq_ignore_ascii_case("</key");
            given_by(line, start).is_some() && !in_key && class(name) != Class::Harmless
        });
        if !names {
            continue;
        }
        out.insert(n);
        // Another item, or one with a name of its own.
        let ends = |l: &String| {
            // An `id` belongs to the name beside it.
            let named = |start| given_by(l, start).is_some_and(|by| !by.eq_ignore_ascii_case("id"));
            let own = runs(l, 0, is_name)
                .into_iter()
                .any(|(start, _)| named(start));
            let l = l.trim_start();
            own || l.is_empty() || l.starts_with(['}', ']', '{']) || l.starts_with("</")
        };
        let after = lines.iter().enumerate().skip(n + 1).take(LINES);
        let after = after.take_while(|(_, l)| !ends(l) && !l.trim_start().starts_with("- "));
        out.extend(after.map(|(m, _)| m));
        if line.trim_start().starts_with("- ") {
            continue;
        }
        for m in (n.saturating_sub(LINES)..n).rev() {
            if ends(&lines[m]) {
                break;
            }
            out.insert(m);
            if lines[m].trim_start().starts_with("- ") {
                break;
            }
        }
    }
    out
}

/// The value of a line in a section named after secrets.
fn in_section(cx: &Context, from: usize) -> Option<Find> {
    if !cx.around.section || heading(cx.style, cx.line.text).is_some() {
        return None;
    }
    let line = cx.line.text;
    let (_, end) = runs(line, 0, is_name).into_iter().next()?;
    let at = value_at(line, end).filter(|at| *at >= from && *at < line.len())?;
    let value = tail(line, at);
    let excused = says_nothing(value) || Class::Key.excuses(value);
    (!cx.line.in_comment(at) && !excused).then_some(Find {
        at,
        what: What::Assigned { name: 0 },
        secret: true,
    })
}

/// Lines in which a secret stands in front of the word that says so.
fn input(line: &str) -> Option<Find> {
    let sudo = line.split("sudo -").skip(1).any(|r| {
        let options = r.split_whitespace().next().unwrap_or_default();
        options.contains('S') && !options.contains('-') || options == "-stdin"
    });
    let named = ["--password-stdin", "--with-token"]
        .iter()
        .any(|i| line.contains(i));
    ((sudo || named) && line.contains(['|', '<'])).then_some(Find {
        at: 0,
        what: What::Value,
        secret: true,
    })
}

/// Commands that take a password behind an option that does not say so, and what must stand between them. An
/// option with `=` in front is only that word.
const COMMANDS: &[(&[&str], &str, &[&str])] = &[
    (&["7z", "7za", "7zz", "rar", "unrar"], "", &["-p"]),
    (&["az", "docker", "podman", "helm"], "login", &["-p"]),
    (&["curl"], "", &["-u", "--user", "-U", "--proxy-user"]),
    (&["htpasswd"], "", &["-b"]),
    (&["http", "https", "xh"], "", &["-a"]),
    (&["ldapsearch"], "", &["-w"]),
    (&["lftp"], "", &["-u"]),
    (
        &[
            "mariadb",
            "mongo",
            "mongosh",
            "mysql",
            "mysqladmin",
            "mysqldump",
        ],
        "",
        &["-p"],
    ),
    (&["mosquitto_pub", "mosquitto_sub", "sqlcmd"], "", &["-P"]),
    (&["net"], "use", &["/user:"]),
    (&["openssl"], "", &["=-k", "=-K"]),
    (&["plink", "pscp", "psftp"], "", &["-pw"]),
    (&["rdesktop", "sshpass"], "", &["-p"]),
    (&["redis-cli"], "", &["-a"]),
    (&["smbclient"], "", &["-U"]),
    (&["sqlplus"], "", &[""]),
    (&["vault"], "login", &[""]),
    (&["wget"], "", &["--user"]),
    (&["xfreerdp"], "", &["/p:", "-p"]),
    (&["zip", "unzip"], "", &["-P"]),
];

fn command(line: &str, from: usize) -> Option<Find> {
    let mut now: Option<&(&[&str], &str, &[&str])> = None;
    let mut waits = "";
    for (start, end) in runs(line, 0, |c| !c.is_whitespace()) {
        let word = line.get(start..end)?.trim_matches(QUOTES);
        let name = word
            .rsplit(['/', '\\', '(', '=', '!', '"', '\'', '`'])
            .next()?;
        let name = name.strip_suffix(".exe").unwrap_or(name);
        if let Some(c) = COMMANDS.iter().find(|(names, ..)| names.contains(&name)) {
            (now, waits) = (Some(c), c.1);
            continue;
        }
        let Some((names, _, options)) = now else {
            continue;
        };
        if word == waits {
            waits = "";
            continue;
        }
        // Short options can stand together: `curl -sSu`.
        let together = names[0] == "curl" && !word.starts_with("--") && word.starts_with('-');
        let is = |o: &&str| match o.strip_prefix("--") {
            Some(_) => word == *o || word.strip_prefix(o).is_some_and(|r| r.starts_with('=')),
            None => match o.strip_prefix('=') {
                Some(exactly) => word == exactly,
                None => word.starts_with(o) || together && word.ends_with(tail(o, 1)),
            },
        };
        if waits.is_empty() && start >= from && options.iter().any(is) {
            return Some(Find {
                at: start,
                what: What::Value,
                secret: true,
            });
        }
        // The next command begins.
        if word.ends_with([';', '&', '|']) {
            now = None;
        }
    }
    None
}

// Rule 2, beside `token`.

fn block(line: &str, from: usize) -> Option<Find> {
    let at = from + tail(line, from).find("-----BEGIN")?;
    Some(Find {
        at,
        what: What::Block,
        secret: true,
    })
}

// Rule 3.

fn assigned(at: usize, what: What) -> Option<Find> {
    Some(Find {
        at,
        what,
        secret: false,
    })
}

/// A value at `at` that is assigned to `name`, unless it may stay.
fn decide(name: &str, at: usize, value: &str) -> Option<Find> {
    if harmless_name(name, value) || words::harmless_value(value) {
        return None;
    }
    assigned(at, What::Value)
}

/// The first value a line of sh, fish, csh or cmd assigns that is not harmless.
fn posix(cx: &Context, from: usize) -> Option<Find> {
    let line = cx.line.text;
    let mut skip = 0;
    let by_sign = runs(line, from, is_variable)
        .into_iter()
        .find_map(|(start, end)| {
            let name = line.get(start..end)?;
            if start < skip || name.starts_with(|c: char| c.is_numeric()) {
                return None;
            }
            let ahead = head(line, start);
            let mut rest = tail(line, end);
            // `${NAME:-value}`
            if ahead.ends_with("${") {
                let sign = rest.strip_prefix(':').unwrap_or(rest);
                let value = sign.strip_prefix(['-', '=', '+'])?;
                let at = line.len() - value.len();
                let value = value.split('}').next().unwrap_or_default();
                return decide(name, at, value);
            }
            let begins = ahead
                .chars()
                .next_back()
                .is_none_or(|c| c.is_whitespace() || QUOTES.contains(&c) || ";({&|!".contains(c));
            // `NAME[key]=value`
            if let Some(r) = rest.strip_prefix('[') {
                let key = near(r).find(']')?;
                rest = tail(r, key + 1);
            }
            let value = rest.strip_prefix('+').unwrap_or(rest).strip_prefix('=')?;
            if !begins || value.starts_with('=') || is_alias(ahead) {
                return None;
            }
            let at = line.len() - value.len();
            let word = shell_word(value, cx.line.quote(at));
            let found = decide(name, at, word);
            if found.is_none() {
                skip = at + word.len();
            }
            found
        });
    let all = [setter(line, from), by_sign, here_document(cx, from)];
    all.into_iter().flatten().min_by_key(|f| f.at)
}

/// Whether what follows is the name of an alias. Only what stands right before it is looked at: a line can
/// be very long.
fn is_alias(ahead: &str) -> bool {
    let near = ahead.floor_char_boundary(ahead.len().saturating_sub(24));
    let mut near = tail(ahead, near).split_whitespace().rev();
    let command = near.find(|w| !w.starts_with('-'));
    matches!(command, Some("alias" | "abbr"))
}

/// The value of an assignment of sh as the shell reads it: up to a space, `;`, `&`, `|` or `)` outside
/// quotes, or to the end of the string it stands in.
fn shell_word(value: &str, inside: Option<char>) -> &str {
    let mut quote = None;
    let mut escaped = false;
    for (at, c) in value.char_indices() {
        match quote {
            _ if escaped => escaped = false,
            _ if c == '\\' => escaped = true,
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if Some(c) == inside => return head(value, at),
            None if QUOTES.contains(&c) => quote = Some(c),
            None if c.is_whitespace() || ";&|)".contains(c) => return head(value, at),
            None => {}
        }
    }
    value
}

/// The first value behind a command that takes a name and then a value.
fn setter(line: &str, from: usize) -> Option<Find> {
    const SETTERS: [&str; 9] = [
        "set",
        "setenv",
        "setx",
        "set-item",
        "new-item",
        "set-content",
        "set-variable",
        "new-variable",
        "setenvironmentvariable",
    ];
    let of = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-');
    let all = runs(line, from, of);
    let is_setter = |(a, b): &(usize, usize)| {
        let word = line.get(*a..*b).unwrap_or_default().to_lowercase();
        let ahead = before(line, *a);
        let begins = ahead.is_none_or(|c| c.is_whitespace() || ";({&|:'\"".contains(c));
        begins && SETTERS.contains(&word.as_str())
    };
    let firsts = all.iter().enumerate().filter(|(_, r)| is_setter(r));
    firsts.into_iter().find_map(|(first, (_, begun))| {
        let mut names = all.iter().skip(first + 1).filter(|(a, b)| {
            let word = line.get(*a..*b).unwrap_or_default();
            !word.starts_with('-') && !word.eq_ignore_ascii_case("env")
        });
        let (start, end) = *names.next()?;
        // Another command begins in between.
        if line.get(*begun..start)?.contains([';', '&', '|']) {
            return None;
        }
        let rest = tail(line, end);
        let value = rest.trim_start_matches(|c: char| {
            c.is_whitespace() || QUOTES.contains(&c) || matches!(c, ',' | '=')
        });
        // The quote the value begins with is part of it.
        let gap = rest.len() - value.len();
        let quote = head(rest, gap).rfind(QUOTES).filter(|q| *q > 0);
        let at = end + quote.unwrap_or(gap);
        let value = tail(line, at);
        // Up to the next command, when that is harmless by itself.
        let value = value.split(';').next().unwrap_or_default().trim_end();
        let nothing = value.trim_matches(is_closing).is_empty() || rest.starts_with(';');
        if nothing {
            None
        } else {
            decide(line.get(start..end)?, at, value)
        }
    })
}

/// A line that begins a here-document, whose text is left out, or has a here-string.
fn here_document(cx: &Context, from: usize) -> Option<Find> {
    let line = cx.line.text;
    let at = from + tail(line, from).find("<<")?;
    if cx.line.in_comment(at) {
        return None;
    }
    if let Some(value) = tail(line, at).strip_prefix("<<<") {
        return assigned(line.len() - value.trim_start().len(), What::Value);
    }
    let words = lexer::here_words(cx.style, line, cx.line.open());
    (!words.is_empty()).then_some(())?;
    assigned(line.len(), What::Here { from: at })
}

/// The first value a line of PowerShell assigns that is not harmless.
fn powershell(cx: &Context, from: usize) -> Option<Find> {
    let line = cx.line.text;
    let signs = line.match_indices('=').filter(|(at, _)| *at >= from);
    let by_sign = signs.into_iter().find_map(|(at, _)| {
        let ahead = head(line, at)
            .trim_end_matches(['+', '-', '*', '?'])
            .trim_end();
        let value = tail(line, at + 1);
        let is_name = |c: char| is_variable(c) || ".:$[]'\"{}-".contains(c);
        let target = ahead.trim_end_matches(is_name);
        let target = tail(ahead, target.len());
        let compared = value.starts_with('=') || ahead.ends_with(['=', '!', '<', '>']);
        let names = runs(target, 0, is_variable);
        if compared || target.starts_with('-') || names.is_empty() || cx.line.in_comment(at) {
            return None;
        }
        let start = line.len() - value.trim_start().len();
        // Without a comment behind it.
        let value = cx.line.code(start);
        let value =
            value.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ';' | '}' | ')'));
        if value.is_empty() && !line.contains(MARK) {
            let below = What::Below {
                name: 0,
                named: true,
            };
            return assigned(line.len(), below);
        }
        let known = [names.first(), names.last()].into_iter().flatten();
        let mut known = known.filter_map(|(a, b)| target.get(*a..*b));
        if known.any(|name| harmless_name(name, value)) || words::harmless_value(value) {
            return None;
        }
        assigned(start, What::Value)
    });
    // A here-string that nothing is assigned from.
    let open = line.ends_with("@\"") || line.ends_with("@'");
    let here = open
        .then(|| assigned(line.len() - 2, What::Value))
        .flatten();
    // One in a comment, too: it can be a line that was switched off.
    let comment = cx.line.comment().and_then(|at| {
        let line = tail(line, at).trim_start_matches(|c: char| c == '#' || c.is_whitespace());
        let at = cx.line.text.len() - line.len();
        let off = line.starts_with('$') && at >= from;
        let sign = line.find('=').filter(|_| off)?;
        let value = tail(line, sign + 1).trim();
        let name = runs(head(line, sign), 0, is_variable).last().copied()?;
        decide(line.get(name.0..name.1)?, at + sign + 1, value)
    });
    let all = [setter(line, from), by_sign, here, comment];
    all.into_iter().flatten().min_by_key(|f| f.at)
}
