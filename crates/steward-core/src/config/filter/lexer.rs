//! Strings, comments, brackets and here-documents, as far as it takes to say where a value ends. A line is
//! always read from its start: the quote that closes a string looks like one that opens another.

use std::collections::HashMap;

use super::{Style, before, head, tail};

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Open {
    /// A string up to the same character.
    Quote(char),
    /// `$'...'` of sh, with a backslash in it.
    Ansi,
    /// Up to this text, over any number of lines.
    Long(&'static str),
    /// A here-string of PowerShell, up to this text at the start of a line.
    Here(&'static str),
    /// A comment over several lines, up to this text.
    Comment(&'static str),
    /// Up to this closing bracket.
    Bracket(char),
}

/// What a text has open. Without an end it stays open: where a value ends is never guessed.
struct Lexer {
    style: Style,
    open: Vec<Open>,
    /// The words that end the here-documents its last line begins.
    here: Vec<String>,
    /// Where the comment of its last line begins.
    comment: Option<usize>,
    /// Whether its last line calculates: `((`.
    arithmetic: bool,
    /// How many of `open` are no brackets.
    strings: usize,
    /// The quote of the string that what is read stands in as a whole, and whether it came.
    around: Option<char>,
    ended: bool,
}

impl Lexer {
    /// With what is open at the start of a line.
    fn new(style: Style, open: &[Open]) -> Self {
        let is_string = |o: &&Open| !matches!(o, Open::Bracket(_));
        Self {
            style,
            open: open.to_vec(),
            here: Vec::new(),
            comment: None,
            arithmetic: false,
            strings: open.iter().filter(is_string).count(),
            around: None,
            ended: false,
        }
    }

    fn push(&mut self, open: Open) {
        self.strings += usize::from(!matches!(open, Open::Bracket(_)));
        self.open.push(open);
    }

    fn pop(&mut self) {
        if let Some(open) = self.open.pop() {
            self.strings -= usize::from(!matches!(open, Open::Bracket(_)));
        }
    }

    /// The character that ends the string something stands in.
    fn quote(&self) -> Option<char> {
        match self.open.last() {
            Some(Open::Quote(q)) => Some(*q),
            Some(Open::Ansi) => Some('\''),
            _ => None,
        }
    }

    /// Whether a value can end here: no string is open besides the `strings` the first line began in, and no more
    /// brackets than `brackets`.
    fn is_closed(&self, strings: usize, brackets: usize) -> bool {
        self.strings <= strings && self.open.len() - self.strings <= brackets
    }

    /// Reads one line, or its start up to `to`. Brackets that open nothing in a shell count from `counted` on.
    /// Returns where the open string changes, and to which.
    fn read(&mut self, line: &str, to: usize, counted: usize) -> Vec<(usize, Option<char>)> {
        self.comment = None;
        self.arithmetic = false;
        let mut changes = vec![(0, self.quote())];
        let mut skip = 0;
        let start = line.len() - line.trim_start().len();
        for (at, c) in line.char_indices() {
            if at >= to {
                break;
            }
            if at < skip {
                continue;
            }
            // Whatever is open in it, the string around it ends at its own quote.
            if self.around == Some(c) && (at == 0 || before(line, at) != self.escape(c)) {
                self.ended = true;
                break;
            }
            let next = at + c.len_utf8();
            let after_next = next + tail(line, next).chars().next().map_or(0, char::len_utf8);
            let rest = tail(line, at);
            let was = self.quote();
            skip = next;
            match self.open.last().copied() {
                Some(Open::Long(end) | Open::Comment(end)) => {
                    // What stands for `''` and `$` in a string of Nix.
                    let nix =
                        end == "''" && ["'''", "''$", "''\\"].iter().any(|e| rest.starts_with(e));
                    if nix {
                        skip = at + 3;
                    } else if rest.starts_with(end) {
                        skip = at + end.len();
                        self.pop();
                    }
                }
                Some(Open::Here(end)) => {
                    if at == 0 && rest.starts_with(end) {
                        skip = at + end.len();
                        self.pop();
                    }
                }
                Some(Open::Ansi) => match c {
                    '\\' => skip = after_next,
                    '\'' => self.pop(),
                    _ => {}
                },
                Some(Open::Quote(q)) => {
                    let commands = matches!(self.style, Style::Posix | Style::PowerShell);
                    if self.escape(q) == Some(c) {
                        skip = after_next;
                    } else if c == q {
                        self.pop();
                    } else if q == '"' && commands && rest.starts_with("$(") {
                        self.push(Open::Bracket(')'));
                        skip = next + 1;
                    } else if q == '"' && self.style == Style::Posix && c == '`' {
                        self.push(Open::Quote(c));
                    }
                }
                None | Some(Open::Bracket(_)) => {
                    match self.outside(line, at, c, (start, counted)) {
                        Some(to) => skip = to.max(next),
                        None => break,
                    }
                }
            }
            if self.quote() != was {
                changes.push((skip, self.quote()));
            }
        }
        // In code these end with their line; what looks open is a pattern with a quote in it.
        while self.style == Style::Code
            && matches!(self.quote(), Some('"' | '\''))
            && to >= line.len()
        {
            self.pop();
        }
        changes
    }

    /// The character that takes the meaning from the next one in a string of `quote`.
    fn escape(&self, quote: char) -> Option<char> {
        match (self.style, quote) {
            (Style::PowerShell, '"') => Some('`'),
            (Style::PowerShell | Style::Batch, _) => None,
            (Style::Fish | Style::Code, _) => Some('\\'),
            (_, '\'') => None,
            _ => Some('\\'),
        }
    }

    /// Reads a character outside of strings. Returns where to go on; `None` at a comment.
    fn outside(
        &mut self,
        line: &str,
        at: usize,
        c: char,
        (start, counted): (usize, usize),
    ) -> Option<usize> {
        let rest = tail(line, at);
        let next = at + c.len_utf8();
        let previous = before(line, at).unwrap_or(' ');
        if self.begins_comment(line, at, at == start) && previous.is_whitespace() {
            self.comment = Some(at);
            let block = match self.style {
                Style::PowerShell => ("<#", "#>"),
                _ => ("/*", "*/"),
            };
            if rest.starts_with(block.0) && !rest.contains(block.1) {
                self.push(Open::Comment(block.1));
            }
            return None;
        }
        let escape = match self.style {
            Style::PowerShell => '`',
            Style::Batch => '^',
            Style::Vim => '\0',
            _ => '\\',
        };
        if c == escape {
            return Some(next + tail(line, next).chars().next().map_or(0, char::len_utf8));
        }
        // A word of plain text can have an apostrophe.
        let words = matches!(self.style, Style::Text | Style::Nix | Style::Vim);
        let begins = !words || !previous.is_alphanumeric();
        let is_quote = match c {
            '"' => begins,
            '\'' => begins && !matches!(self.style, Style::Lisp | Style::Batch | Style::Nix),
            '`' => matches!(self.style, Style::Posix | Style::Code),
            _ => false,
        };
        let here = c == '@' && matches!(rest.trim_end(), "@\"" | "@'");
        if here && matches!(self.style, Style::Text | Style::PowerShell) {
            let end = if rest.starts_with("@\"") { "\"@" } else { "'@" };
            self.push(Open::Here(end));
            return Some(line.len());
        }
        if self.style == Style::Nix && rest.starts_with("''") {
            self.push(Open::Long("''"));
            return Some(at + 2);
        }
        if is_quote {
            for end in ["\"\"\"", "'''"] {
                if matches!(self.style, Style::Text | Style::Code) && rest.starts_with(end) {
                    self.push(Open::Long(end));
                    return Some(at + 3);
                }
            }
            let ansi = c == '\'' && previous == '$' && self.style == Style::Posix;
            self.push(if ansi { Open::Ansi } else { Open::Quote(c) });
            return Some(next);
        }
        // `<<` moves bits there.
        self.arithmetic |= rest.starts_with("((");
        if rest.starts_with("<<<") {
            return Some(at + 3);
        }
        if let Some(word) = rest.strip_prefix("<<") {
            let counts = self.style == Style::Posix || self.style == Style::Text && at >= counted;
            let word = word.trim_start_matches(['-', '~']).trim_start();
            let word = match word.chars().next() {
                Some(q @ ('"' | '\'')) => word[1..].split(q).next().unwrap_or_default(),
                _ => {
                    let ends = |c: char| c.is_whitespace() || ";&|<>()".contains(c);
                    let word = word.strip_prefix('\\').unwrap_or(word);
                    word.split(ends).next().unwrap_or_default()
                }
            };
            let is_word = word.starts_with(|c: char| c.is_alphabetic() || c == '_');
            if counts && !self.arithmetic && is_word {
                self.here.push(word.to_string());
            }
            return Some(at + 2);
        }
        if matches!(c, ')' | ']' | '}') && self.open.last() == Some(&Open::Bracket(c)) {
            self.pop();
            return Some(next);
        }
        let close = match c {
            '(' => ')',
            '[' => ']',
            '{' => '}',
            _ => return Some(next),
        };
        let within = !self.open.is_empty();
        let counts = match self.style {
            Style::Posix | Style::Fish => within || "$=<".contains(previous),
            Style::Batch => false,
            _ => {
                let begins = "$@=:(,[{ ".contains(previous) || at == counted;
                at >= counted && (within || begins || tail(line, next).trim().is_empty())
            }
        };
        if counts {
            self.push(Open::Bracket(close));
        }
        Some(next)
    }

    fn begins_comment(&self, line: &str, at: usize, first: bool) -> bool {
        let rest = tail(line, at);
        let signs: &[&str] = match self.style {
            Style::Posix | Style::Fish => &["#"],
            Style::PowerShell => &["#", "<#"],
            Style::Lisp => &[";"],
            Style::Vim if first => &["\""],
            Style::Vim => &["\" "],
            Style::Batch if first => &["::", "rem ", "REM "],
            Style::Batch => &[],
            Style::Text if first => &["#", "//", "/*", "<!--", ";", "-- "],
            Style::Text | Style::Code | Style::Nix => &["#", "//", "/*", "<!--", "-- "],
        };
        signs.iter().any(|s| rest.starts_with(s))
    }
}

/// A line with what the lexer says about its places.
pub(super) struct Line<'a> {
    pub(super) text: &'a str,
    open: Vec<Open>,
    changes: Vec<(usize, Option<char>)>,
    comment: Option<usize>,
}

impl<'a> Line<'a> {
    pub(super) fn new(style: Style, text: &'a str, open: &[Open]) -> Self {
        let mut lexer = Lexer::new(style, open);
        let changes = lexer.read(text, text.len(), text.len());
        Self {
            text,
            open: open.to_vec(),
            changes,
            comment: lexer.comment,
        }
    }

    /// What was open at its start.
    pub(super) fn open(&self) -> &[Open] {
        &self.open
    }

    /// The character that ends the string `at` is inside of.
    pub(super) fn quote(&self, at: usize) -> Option<char> {
        let n = self.changes.partition_point(|(from, _)| *from <= at);
        n.checked_sub(1).and_then(|n| self.changes[n].1)
    }

    pub(super) fn in_comment(&self, at: usize) -> bool {
        self.comment.is_some_and(|c| at >= c)
    }

    pub(super) fn comment(&self) -> Option<usize> {
        self.comment
    }

    /// The line from `at` on, without its comment.
    pub(super) fn code(&self, at: usize) -> &'a str {
        let end = self.comment.unwrap_or(self.text.len()).max(at);
        self.text.get(at..end).unwrap_or_default()
    }
}

/// What is open at the start of each line: a string or a comment that began further up. Read once from the
/// start of the file. A string counts only when its end stands further down, so that a quote that is read
/// wrongly does not turn everything below it inside out.
pub(super) fn open_at_starts(style: Style, lines: &[String]) -> Vec<Vec<Open>> {
    /// More than that is no string of a script, and would be copied for every line.
    const DEEPEST: usize = 16;
    let last_with = |text: &str| lines.iter().rposition(|l| l.contains(text));
    let ends: Vec<(&str, Option<usize>)> = [
        "\"", "'", "`", "\"\"\"", "'''", "''", "\"@", "'@", "*/", "#>",
    ]
    .map(|end| (end, last_with(end)))
    .to_vec();
    let is_there = |open: &Open, n: usize| {
        let mut quote = [0; 4];
        let end = match open {
            Open::Quote(q) => q.encode_utf8(&mut quote),
            Open::Ansi => "'",
            Open::Long(end) | Open::Here(end) | Open::Comment(end) => end,
            Open::Bracket(_) => return true,
        };
        let last = ends.iter().find(|(e, _)| *e == end).and_then(|(_, n)| *n);
        last.is_some_and(|last| last > n)
    };
    // In plain text and code these end with their line, and are as often apostrophes.
    let spans = |open: &Open| {
        let quote = matches!(open, Open::Quote('"' | '\''));
        !quote
            || matches!(style, Style::Lisp | Style::Nix)
            || style.is_shell() && style != Style::Batch
    };
    // Where a line with only this text stands last: the end of a here-document.
    let alone: HashMap<&str, usize> = lines
        .iter()
        .enumerate()
        .map(|(n, l)| (l.trim(), n))
        .collect();
    let mut out = Vec::with_capacity(lines.len());
    let mut open: Vec<Open> = Vec::new();
    let mut n = 0;
    while n < lines.len() {
        out.push(open.clone());
        let mut lexer = Lexer::new(style, &open);
        lexer.read(&lines[n], lines[n].len(), lines[n].len());
        // The text of a here-document has no strings of its own.
        for word in std::mem::take(&mut lexer.here) {
            if alone.get(word.as_str()).is_none_or(|last| *last <= n) {
                continue;
            }
            if let Some(end) = (n + 1..lines.len()).find(|n| lines[*n].trim() == word) {
                out.resize(end + 1, Vec::new());
                n = end;
            }
        }
        let strings = lexer.strings > 0 && lexer.open.len() <= DEEPEST;
        let keep = strings && lexer.open.iter().all(|o| is_there(o, n) && spans(o));
        open = if keep { lexer.open } else { Vec::new() };
        n += 1;
    }
    out
}

/// The words that end the here-documents a line begins.
pub(super) fn here_words(style: Style, line: &str, open: &[Open]) -> Vec<String> {
    let mut lexer = Lexer::new(style, open);
    lexer.read(line, line.len(), 0);
    lexer.here
}

/// Whether the next line belongs to this one.
pub(super) fn continues(style: Style, line: &str) -> bool {
    let backslashes = line.len() - line.trim_end_matches('\\').len();
    match style {
        Style::PowerShell => line.ends_with('`'),
        Style::Batch => line.ends_with('^'),
        Style::Lisp | Style::Vim => false,
        Style::Nix => false,
        Style::Text | Style::Code => backslashes % 2 == 1 || line.ends_with(" `"),
        Style::Posix | Style::Fish => backslashes % 2 == 1,
    }
}

/// Whether a line goes on in the next one for what stands at its end: an operator.
fn is_unfinished(style: Style, code: &str, next: Option<&String>) -> bool {
    let code = code.trim_end();
    match style {
        Style::PowerShell => code.ends_with(['+', '|', ',']) || code.ends_with(" -f"),
        Style::Code => code.ends_with('+') || code.ends_with("..") || code.ends_with("||"),
        Style::Vim => next.is_some_and(|l| l.trim_start().starts_with('\\')),
        _ => false,
    }
}

/// The last line of the value that begins at `at` of the line `first`: where no string, bracket or
/// here-document it has begun is open any more. Without an end it is the last line of the file. `starts`: what
/// [`open_at_starts`] gives.
pub(super) fn value_end(
    style: Style,
    lines: &[String],
    starts: &[Vec<Open>],
    first: usize,
    at: usize,
) -> usize {
    let last = lines.len() - 1;
    let open = &starts[first];
    let mut lexer = Lexer::new(style, open);
    let strings = lexer.strings;
    lexer.read(&lines[first], at, at);
    let brackets = lexer.open.len() - lexer.strings;
    // In a string the value can have strings of its own: `bash -c 'A="..."'`.
    let own = lexer.quote().map_or(first, |around| {
        let mut lexer = Lexer::new(style, &[]);
        lexer.around = Some(around);
        let mut text = tail(&lines[first], at);
        let mut n = first;
        loop {
            lexer.read(text, text.len(), 0);
            if lexer.ended || lexer.is_closed(0, 0) || n == last {
                return n;
            }
            n += 1;
            text = &lines[n];
        }
    });
    let mut lexer = Lexer::new(style, open);
    lexer.read(&lines[first], lines[first].len(), at);
    if lexer.comment.is_some_and(|c| at >= c) {
        return comment_end(style, lines, first, at);
    }
    let mut n = first;
    loop {
        for word in std::mem::take(&mut lexer.here) {
            match (n + 1..=last).find(|n| lines[*n].trim() == word) {
                Some(end) => n = end,
                None => return last,
            }
        }
        let code = head(&lines[n], lexer.comment.unwrap_or(lines[n].len()));
        let goes_on = lexer.comment.is_none() && continues(style, &lines[n])
            || is_unfinished(style, code, lines.get(n + 1));
        if n == last || lexer.is_closed(strings, brackets) && !goes_on {
            return n.max(own);
        }
        n += 1;
        lexer.read(&lines[n], lines[n].len(), 0);
    }
}

fn is_comment(style: Style, line: &str) -> bool {
    Line::new(style, line.trim_start(), &[]).in_comment(0)
}

/// A line of a comment without its sign.
fn uncommented(line: &str) -> &str {
    line.trim_start().trim_start_matches(['#', ';', '/', '-'])
}

/// [`value_end`] in a comment, which ends with the lines of the comment.
fn comment_end(style: Style, lines: &[String], first: usize, at: usize) -> usize {
    let mut lexer = Lexer::new(Style::Text, &[]);
    let mut text = tail(&lines[first], at);
    let mut n = first;
    loop {
        lexer.read(text, text.len(), 0);
        let goes_on = !lexer.is_closed(0, 0) || continues(style, &lines[n]);
        match lines.get(n + 1).filter(|l| goes_on && is_comment(style, l)) {
            Some(line) => text = uncommented(line),
            None => return n,
        }
        n += 1;
    }
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// The last line of a plain value of YAML or of an INI file that ends in the line `end` by itself: it goes on in
/// the lines that stand deeper than its name, which is at `name` of the line `first`.
pub(super) fn deeper(
    style: Style,
    lines: &[String],
    first: usize,
    name: usize,
    end: usize,
) -> usize {
    if style != Style::Text || is_comment(style, &lines[first]) {
        return end;
    }
    let is_deeper = |l: &&String| !l.trim().is_empty() && indent(l) > name;
    end + lines[end + 1..].iter().take_while(is_deeper).count()
}

/// The last line of a value that is empty in its own: what stands deeper below its name, which is at `name` of the
/// line `first`. When a sign says that there is one (`named`), also the items of a list, or one line that has no
/// name of its own. In a comment only its lines count, without their sign.
pub(super) fn below(
    style: Style,
    lines: &[String],
    starts: &[Vec<Open>],
    first: usize,
    (name, named): (usize, bool),
) -> usize {
    let comment = is_comment(style, &lines[first]);
    let text = |l: &'_ str| -> String {
        if comment {
            uncommented(l).to_string()
        } else {
            l.to_string()
        }
    };
    let base = match style {
        _ if comment => indent(&text(&lines[first])),
        // `(defvar my-token` has its value below, less deep than the name.
        Style::Lisp => indent(&lines[first]),
        _ => name,
    };
    let mut end = first;
    for (n, line) in lines.iter().enumerate().skip(first + 1) {
        if line.trim().is_empty() {
            continue;
        }
        let is_other = is_comment(style, line) != comment;
        if comment && is_other {
            break;
        }
        let line = text(line);
        let text = line.trim_start();
        let deeper = indent(&line) > base;
        let item = named && indent(&line) == base && text.starts_with("- ");
        if !deeper && !item {
            // `[` alone begins a list; `[name]` is a heading.
            let nameless = !text.contains(['=', ':'])
                && !text.starts_with(['[', '}', ']', ')', '<'])
                || text.trim_end() == "[";
            if named && end == first && nameless && !comment && !is_other {
                return value_end(style, lines, starts, n, 0);
            }
            break;
        }
        end = n;
    }
    end
}

/// The line that closes the element `tag` of XML that `at` of the line `first` is in, or its tag by itself.
/// `None`: it is no element.
pub(super) fn closing_tag(lines: &[String], first: usize, at: usize, tag: &str) -> Option<usize> {
    /// So far below an element is still taken for one.
    const LINES: usize = 200;
    let close = format!("</{}", tag.to_lowercase());
    let start = super::near(tail(&lines[first], at));
    let itself = start
        .split_once('>')
        .is_some_and(|(tag, _)| tag.ends_with('/'));
    if itself || start.to_lowercase().contains(&close) {
        return Some(first);
    }
    let below = lines.iter().enumerate().skip(first + 1).take(LINES);
    let mut below = below.filter(|(_, l)| super::near(l).to_lowercase().contains(&close));
    below.next().map(|(n, _)| n)
}
