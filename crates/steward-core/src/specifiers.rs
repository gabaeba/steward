//! Python's version requirements: the specifiers of PEP 440 and Poetry's own constraints, which add `^`, `~`,
//! `||` and a version alone. None of the additions is a specifier, so one reader takes both.
//!
//! <https://packaging.python.org/en/latest/specifications/version-specifiers/> and
//! <https://python-poetry.org/docs/dependency-specification/>

use crate::version::{Num, Pep440, Pre, parse_pep440};

/// Sets of specifiers. A version is allowed when all of one set allow it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Specifiers(Vec<Vec<Specifier>>);

#[derive(Debug, Clone, PartialEq, Eq)]
struct Specifier {
    op: Op,
    /// As written, for `===`.
    text: String,
    version: Pep440,
    /// The numbers of the release as written, with the zeros at its end.
    release: Vec<Num>,
    /// `1.2.*`: only the numbers count.
    prefix: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Is,
    IsNot,
    Below,
    AtMost,
    Above,
    AtLeast,
    Compatible,
    Exactly,
}

impl Specifiers {
    /// `None` when it is neither: an address or a name, for example.
    pub fn parse(text: &str) -> Option<Self> {
        let sets: Vec<&str> = text.split("||").flat_map(|s| s.split('|')).collect();
        // Nothing at all is any version. Nothing on one side of `||` is a mistake.
        if sets.len() > 1 && sets.iter().any(|s| s.trim().is_empty()) {
            return None;
        }
        Some(Self(sets.into_iter().map(set).collect::<Option<_>>()?))
    }

    /// `None` when `version` is not one of PEP 440.
    pub fn allows(&self, version: &str) -> Option<bool> {
        let v = parse_pep440(version)?;
        Some(self.0.iter().any(|set| {
            // A pre-release counts only where a specifier names one.
            let named = |s: &Specifier| s.op != Op::IsNot && !s.version.is_final();
            (v.is_final() || set.iter().any(named))
                && set.iter().all(|s| s.allows(&v, version.trim()))
        }))
    }
}

/// Specifiers with a comma between them, or for Poetry only a space.
fn set(text: &str) -> Option<Vec<Specifier>> {
    let mut out = Vec::new();
    let mut rest = text.trim();
    if matches!(rest, "" | "*") {
        return Some(out);
    }
    loop {
        let op = ["===", "~=", "==", "!=", "<=", ">=", "<", ">", "=", "^", "~"]
            .into_iter()
            .find(|op| rest.starts_with(op))
            .unwrap_or_default();
        rest = rest[op.len()..].trim_start();
        let end = rest
            .find(|c: char| c == ',' || c.is_whitespace())
            .unwrap_or(rest.len());
        out.extend(one(op, &rest[..end])?);
        rest = rest[end..].trim_start();
        if rest.is_empty() {
            return Some(out);
        }
        // Nothing may follow a comma at the end, as in a list that goes on.
        rest = rest.strip_prefix(',').unwrap_or(rest).trim_start();
        if rest.is_empty() {
            return None;
        }
    }
}

fn one(op: &str, text: &str) -> Option<Vec<Specifier>> {
    let (number, prefix) = match text.strip_suffix(".*") {
        Some(number) => (number, true),
        None => (text, false),
    };
    let version = parse_pep440(number)?;
    let release = written_release(number)?;
    let numbers_only = number
        .bytes()
        .all(|b| b.is_ascii_digit() || b".!".contains(&b));
    if prefix && !(matches!(op, "" | "=" | "==" | "!=") && numbers_only) {
        return None;
    }
    // A local version can be asked for, not compared with.
    if version.local.is_some() && !matches!(op, "" | "=" | "==" | "!=" | "===") {
        return None;
    }
    let single = |op| Specifier {
        op,
        text: number.to_string(),
        version: version.clone(),
        release: release.clone(),
        prefix,
    };
    // Up to where a new version is one that can break, as Poetry counts.
    let below = |index: usize| -> Option<Vec<Specifier>> {
        let mut release: Vec<Num> = release[..=index].to_vec();
        release[index] = release[index].next()?;
        let version = Pep440::of(version.epoch.clone(), &release);
        let end = Specifier {
            op: Op::Below,
            text: String::new(),
            version,
            release,
            prefix: false,
        };
        Some(vec![single(Op::AtLeast), end])
    };
    Some(match op {
        "" | "=" | "==" => vec![single(Op::Is)],
        "!=" => vec![single(Op::IsNot)],
        "<=" => vec![single(Op::AtMost)],
        ">=" => vec![single(Op::AtLeast)],
        "<" => vec![single(Op::Below)],
        ">" => vec![single(Op::Above)],
        "===" => vec![single(Op::Exactly)],
        "~=" => (release.len() > 1).then(|| vec![single(Op::Compatible)])?,
        "~" => below(release.len().min(2) - 1)?,
        _ => {
            let first = release.iter().take(3).position(|n| !n.is_zero());
            below(first.unwrap_or(release.len().min(3) - 1))?
        }
    })
}

/// The numbers of a release as they are written: `1.0` is not `1` before `.*`.
fn written_release(text: &str) -> Option<Vec<Num>> {
    let text = text.trim_start_matches(['v', 'V']);
    let text = text.split_once('!').map_or(text, |(_, rest)| rest);
    let mut out = Vec::new();
    for part in text.split('.') {
        let end = part.find(|c: char| !c.is_ascii_digit());
        let digits = &part[..end.unwrap_or(part.len())];
        if !digits.is_empty() {
            out.push(Num::new(digits));
        }
        if digits.len() < part.len() || digits.is_empty() {
            break;
        }
    }
    (!out.is_empty()).then_some(out)
}

impl Specifier {
    /// `text`: how `v` is written.
    fn allows(&self, v: &Pep440, text: &str) -> bool {
        let public = v.without_local();
        let same_release = || v.epoch == self.version.epoch && v.release == self.version.release;
        let starts = |numbers: &[Num]| {
            let zero = Num::new("");
            v.epoch == self.version.epoch
                && (numbers.iter().enumerate()).all(|(i, n)| v.release.get(i).unwrap_or(&zero) == n)
        };
        let is = || match (self.prefix, &self.version.local) {
            (true, _) => starts(&self.release),
            (false, None) => public == self.version,
            (false, Some(_)) => *v == self.version,
        };
        match self.op {
            Op::Is => is(),
            Op::IsNot => !is(),
            Op::AtMost => public <= self.version,
            Op::AtLeast => public >= self.version,
            // A pre-release of the version is not below it, unless it is one itself.
            Op::Below => {
                *v < self.version && !(self.version.is_final() && !v.is_final() && same_release())
            }
            // Nor is a later build of the version above it.
            Op::Above => {
                *v > self.version
                    && !(self.version.post.is_none() && v.post.is_some() && same_release())
                    && !(v.local.is_some() && same_release())
            }
            Op::Compatible => {
                public >= self.version && starts(&self.release[..self.release.len() - 1])
            }
            Op::Exactly => text.eq_ignore_ascii_case(&self.text),
        }
    }
}

impl Pep440 {
    fn is_final(&self) -> bool {
        self.pre == Pre::Final && self.dev == crate::version::Dev::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Row<'a> = (&'a str, &'a [&'a str], &'a [&'a str]);

    fn check(rows: &[Row]) {
        for (text, allowed, not_allowed) in rows {
            let all = Specifiers::parse(text).unwrap_or_else(|| panic!("{text:?}"));
            for v in *allowed {
                assert_eq!(all.allows(v), Some(true), "{text:?} allows {v}");
            }
            for v in *not_allowed {
                assert_eq!(all.allows(v), Some(false), "{text:?} does not allow {v}");
            }
        }
    }

    /// The examples of the specification, "Version specifiers" (read on 2026-12-24), and the versions next to them.
    #[test]
    fn specifiers_allow_what_the_specification_says() {
        check(&[
            ("~=2.2", &["2.2", "2.2.post3", "2.99"], &["2.1", "3.0"]),
            ("~= 1.4.5", &["1.4.5", "1.4.99"], &["1.4.4", "1.5.0"]),
            (
                "~=2.2.post3",
                &["2.2.post3", "2.3"],
                &["2.2", "2.2.post2", "3.0"],
            ),
            (
                "~=1.4.5a4",
                &["1.4.5a4", "1.4.5", "1.4.9"],
                &["1.4.5a3", "1.5"],
            ),
            ("~=2.2.0", &["2.2.0", "2.2.9"], &["2.3.0"]),
            (
                "==1.1",
                &["1.1", "1.1.0", "1.1+local"],
                &["1.1.post1", "1.1.1"],
            ),
            ("==1.1.post1", &["1.1.post1"], &["1.1"]),
            (
                "==1.1.*",
                &["1.1", "1.1.0", "1.1.post1", "1.1.9"],
                &["1.10", "1.2", "1.1a1"],
            ),
            ("==1.0.*", &["1", "1.0.9"], &["1.1"]),
            ("==1.1+a.1", &["1.1+a.1"], &["1.1", "1.1+a.2"]),
            ("!=1.1", &["1.1.post1", "1.0"], &["1.1", "1.1.0"]),
            ("!=1.1.*", &["1.2", "1.0"], &["1.1", "1.1.post1"]),
            ("<=1.1", &["1.1", "1.1+local", "1.0"], &["1.1.post1", "1.2"]),
            (">=1.1", &["1.1", "1.1.post1", "9"], &["1.0", "1.2a1"]),
            (">1.7", &["1.7.1"], &["1.7", "1.7.0.post1", "1.7+local"]),
            (">1.7a1", &["1.7", "1.7a2"], &["1.7+local"]),
            (">1.7.post2", &["1.7.1", "1.7.0.post3"], &["1.7.0"]),
            ("<1.7", &["1.6.9"], &["1.7", "1.7a1", "1.7.dev1"]),
            ("<1.7b1", &["1.7a1", "1.6"], &["1.7b1", "1.7"]),
            ("===1.0", &["1.0"], &["1.0.0", "1"]),
            // The specification's example for the comma. No version can be both.
            (
                "~= 0.9, >= 1.0, != 1.3.4.*, < 2.0",
                &[],
                &["0.9", "1.0", "1.3.4", "2.0"],
            ),
            (
                "~= 1.0, >= 1.2, != 1.3.4.*, < 1.9",
                &["1.2", "1.3.5", "1.8"],
                &["1.0", "1.3.4", "1.3.4.1", "1.9"],
            ),
        ]);
    }

    /// Pre-releases, epochs and odd ways to write a version.
    #[test]
    fn a_pre_release_counts_only_where_one_is_named() {
        check(&[
            (">=2.0", &["2.0"], &["2.1b1", "2.1.dev3"]),
            (">=2.0b1", &["2.0b1", "2.1b1", "2.1.dev3"], &["2.0a1"]),
            (">=2.0, !=2.1b1", &["2.1"], &["2.1b2"]),
            // One of the version itself is below it only when the version is one too.
            (">=1.0a1, <2", &["1.5a1", "1.9"], &["2a1", "2"]),
            ("*", &["0", "99"], &["1a1"]),
            ("", &["1"], &["1a1"]),
            ("==1!2.0", &["1!2.0"], &["2.0"]),
            (">=1!1.0", &["1!1.0"], &["99"]),
            ("==1!2.*", &["1!2.5"], &["2.5"]),
        ]);
    }

    /// The tables of "Version constraints" in Poetry's documentation (read on 2026-12-24).
    #[test]
    fn constraints_of_poetry_allow_what_its_documentation_says() {
        check(&[
            ("^1.2.3", &["1.2.3", "1.99"], &["1.2.2", "2.0.0", "2.0.0a1"]),
            ("^1.2", &["1.2.0", "1.99"], &["1.1", "2.0.0"]),
            ("^1", &["1.0.0", "1.99"], &["0.9", "2.0.0"]),
            ("^0.2.3", &["0.2.3", "0.2.99"], &["0.2.2", "0.3.0"]),
            ("^0.0.3", &["0.0.3"], &["0.0.2", "0.0.4"]),
            ("^0.0", &["0.0.0", "0.0.99"], &["0.1.0"]),
            ("^0", &["0.0.0", "0.99"], &["1.0.0"]),
            ("~1.2.3", &["1.2.3", "1.2.99"], &["1.2.2", "1.3.0"]),
            ("~1.2", &["1.2.0", "1.2.99"], &["1.1", "1.3.0"]),
            ("~1", &["1.0.0", "1.99"], &["0.9", "2.0.0"]),
            ("*", &["0.0.0", "99"], &[]),
            ("1.*", &["1.0.0", "1.99"], &["0.9", "2.0.0"]),
            ("1.2.*", &["1.2.0", "1.2.99"], &["1.1", "1.3.0"]),
            (">= 1.2.0", &["1.2.0", "9"], &["1.1"]),
            ("> 1", &["1.1", "2"], &["1"]),
            ("< 2", &["1.99"], &["2"]),
            ("!= 1.2.3", &["1.2.4"], &["1.2.3"]),
            (">= 1.2, < 1.5", &["1.2", "1.4.99"], &["1.1", "1.5"]),
            (">=1.2 <1.5", &["1.2", "1.4.99"], &["1.1", "1.5"]),
            ("1.2.3", &["1.2.3"], &["1.2.4"]),
            ("==1.2.3", &["1.2.3"], &["1.2.4"]),
            ("^1.2 || ^3.0", &["1.5", "3.1"], &["2.0", "4.0"]),
            ("^1.2 | 3.*", &["1.5", "3.1"], &["2.0", "4.0"]),
        ]);
    }

    #[test]
    fn what_is_no_requirement_is_not_read() {
        for text in [
            "latest",
            "https://acme.example/x",
            "~=1",
            ">=1.*",
            "~=1.2.*",
            "==1.2a1.*",
            ">=",
            "^",
            "1.2,",
            ",1.2",
            "1.2,,1.3",
            "=>1.2",
            ">=1.2 foo",
            ">=1.2+local",
            "~=1.2+local",
            "^1.2 ||| 2",
            "^1.2 ||",
            "| 2",
            "^99999999999999999999999999",
            "@1.2",
        ] {
            assert_eq!(Specifiers::parse(text).map(|_| ()), None, "{text:?}");
        }
        let any = Specifiers::parse("*").unwrap_or_else(|| panic!("any"));
        assert_eq!(any.allows("not-a-version"), None);
    }
}
