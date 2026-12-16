//! Text helpers for untrusted tool output.

/// Removes C0 controls (except tab), DEL, C1 controls and bidi override/isolate characters.
/// Applied to every string parsed from external output before it is stored or printed, so
/// terminal escape sequences and direction tricks cannot ride along.
pub fn clean(s: &str) -> String {
    s.chars()
        .filter(|&c| {
            c == '\t'
                || !(c.is_control()
                    || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'))
        })
        .collect()
}

pub fn clean_opt(s: Option<String>) -> Option<String> {
    s.map(|s| clean(&s)).filter(|s| !s.trim().is_empty())
}

/// First version-looking token in `text`: digits with at least one dot, optionally prefixed by
/// `v` or `go`, keeping pre-release/build suffixes (`1.8.0_431`, `2.47.1.windows.2`).
pub fn extract_version(text: &str) -> Option<String> {
    text.lines()
        .flat_map(version_tokens)
        .next()
        .map(str::to_string)
}

/// Last version-looking token on the first non-empty line (gcc prints the distro package
/// version first and the compiler version last).
pub fn extract_last_version_on_first_line(text: &str) -> Option<String> {
    let line = text.lines().find(|l| !l.trim().is_empty())?;
    version_tokens(line).last().map(str::to_string)
}

fn version_tokens(line: &str) -> impl Iterator<Item = &str> {
    line.split(|c: char| c.is_whitespace() || "\"'(),:;[]".contains(c))
        .filter_map(|tok| {
            let tok = tok
                .strip_prefix("go")
                .or_else(|| tok.strip_prefix(['v', 'V']))
                .unwrap_or(tok);
            let tok = tok.trim_end_matches(|c: char| !c.is_ascii_alphanumeric());
            let mut parts = tok.split('.');
            let first = parts.next()?;
            let second = parts.next()?;
            let numeric = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
            let second_starts_digit = second.bytes().next().is_some_and(|b| b.is_ascii_digit());
            (numeric(first) && second_starts_digit).then_some(tok)
        })
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// RFC 3339 UTC timestamp, second precision.
pub fn format_utc(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil-from-days (Howard Hinnant), proleptic Gregorian calendar.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_strips_controls_and_bidi_but_keeps_tab_and_unicode() {
        let dirty = "a\u{1b}[31mred\u{7}\tb\u{7f}c\u{85}d\u{202e}e é 漢";
        assert_eq!(clean(dirty), "a[31mred\tbcde é 漢");
        assert_eq!(clean("line1\nline2\r"), "line1line2");
        assert_eq!(clean_opt(Some("\u{1b}".into())), None);
    }

    #[test]
    fn extracts_versions_from_common_outputs() {
        let cases = [
            ("rustc 1.100.1 (20ddd0171 2026-11-25)", "1.100.1"),
            ("v22.11.0", "22.11.0"),
            ("go version go1.23.4 windows/amd64", "1.23.4"),
            ("Python 3.13.1", "3.13.1"),
            ("openjdk version \"21.0.5\" 2024-10-15 LTS", "21.0.5"),
            ("java version \"1.8.0_431\"", "1.8.0_431"),
            ("git version 2.47.1.windows.2", "2.47.1.windows.2"),
            ("Docker version 27.3.1, build ce12230", "27.3.1"),
            ("psql (PostgreSQL) 17.2", "17.2"),
            ("winget v1.30.320", "1.30.320"),
            (
                "Current Scoop version:\n2ca9b4a7 (HEAD -> master, tag: v0.5.3)",
                "0.5.3",
            ),
            (
                "pip 24.3.1 from /usr/lib/python3/dist-packages/pip (python 3.12)",
                "24.3.1",
            ),
            ("cmake version 3.31.2.", "3.31.2"),
        ];
        for (input, want) in cases {
            assert_eq!(extract_version(input).as_deref(), Some(want), "{input}");
        }
        assert_eq!(extract_version("no version here 2024-10-15 x86_64"), None);
        assert_eq!(extract_version(""), None);
        assert_eq!(extract_version("1."), None);
    }

    #[test]
    fn gcc_style_takes_last_version_on_first_line() {
        let out = "gcc (Ubuntu 14.2.0-4ubuntu2) 14.2.0\nCopyright (C) 2024 Free Software Foundation, Inc.";
        assert_eq!(extract_version(out).as_deref(), Some("14.2.0-4ubuntu2"));
        assert_eq!(
            extract_last_version_on_first_line(out).as_deref(),
            Some("14.2.0")
        );
    }

    #[test]
    fn formats_utc_timestamps() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc(951_782_400_000), "2000-02-29T00:00:00Z");
        assert_eq!(format_utc(1_797_449_820_123), "2026-12-16T19:37:00Z");
    }
}
