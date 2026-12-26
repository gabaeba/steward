//! The images that Dockerfiles, Compose files and GitHub Actions ask for. Nothing in them says whether an image is public: a
//! name without a registry is Docker Hub's, unless the Docker service has a mirror, and one on a public registry can be
//! private.
//!
//! Dockerfiles are read as BuildKit's own parser reads them (`frontend/dockerfile/parser`), names of images as
//! `github.com/distribution/reference` takes them apart.

use std::collections::{HashMap, HashSet};

use serde_json::Value;
use steward_core::repo::{LeftOut, Manager, Origin, Package, Project, Use, UseKind};

use super::{Parsed, file_name, text, valid_name, yaml};

/// The names Compose looks for by itself.
pub const COMPOSE: [&str; 4] = [
    "compose.yaml",
    "compose.yml",
    "docker-compose.yaml",
    "docker-compose.yml",
];
pub const DOCKERFILE: &str = "Dockerfile";
/// The end of the names Docker's documentation calls the common convention for others.
pub const DOCKERFILES: &str = ".Dockerfile";

pub fn is_dockerfile(path: &str) -> bool {
    let name = file_name(path);
    name == DOCKERFILE || name.len() > DOCKERFILES.len() && name.ends_with(DOCKERFILES)
}

/// Registries anybody can use. The host of any other one can be a private name, so it is dropped.
const PUBLIC_HOSTS: [&str; 6] = [
    "gcr.io",
    "ghcr.io",
    "mcr.microsoft.com",
    "public.ecr.aws",
    "quay.io",
    "registry.k8s.io",
];
/// What stands for Docker Hub in a name.
const HUB: [&str; 2] = ["docker.io", "index.docker.io"];

const NOT_KNOWN: &str = "images left out, for a name that is only known when it is built or runs, or that steward does not accept";
/// How deep defaults of variables stand in each other, and the longest text one gives: each can name the one before it
/// twice.
const MAX_DEFAULTS: usize = 8;
const MAX_FILLED: usize = 512;

/// Images as they are written. `None`: the name depends on something steward does not know.
pub type Images = Vec<Option<String>>;

/// `asked`: the images that workflows and actions ask for, by their file, which are counted already.
pub fn project(files: &[(String, Vec<u8>)], asked: Vec<(String, Images)>, out: &mut Parsed) {
    let mut all = asked;
    for (path, bytes) in files {
        let images = if is_dockerfile(path) {
            text(bytes).and_then(dockerfile)
        } else if COMPOSE.contains(&file_name(path)) {
            text(bytes).and_then(compose)
        } else {
            continue;
        };
        // Before anything of it is kept: aliases can make many of a few.
        let mut count = out.uses;
        match images.and_then(|all| count.count(all.len()).map(|()| all)) {
            Ok(images) => {
                out.uses = count;
                all.push((path.clone(), images));
            }
            Err(why) => out.left_out.push(LeftOut::new(path, why)),
        }
    }
    let (mut found, mut members) = (Vec::new(), Vec::new());
    for (path, images) in all {
        let written = images.len();
        let known: Vec<_> = images.iter().flatten().filter_map(|i| named(i)).collect();
        if known.len() < written {
            let odd = written - known.len();
            out.left_out
                .push(LeftOut::new(&path, format!("{NOT_KNOWN}: {odd}")));
        }
        for (name, reference, origin) in known {
            members.push(path.clone());
            found.push(Package {
                name,
                version: None,
                reference: Some(reference),
                origin,
                needed_by: None,
                used_by: vec![Use {
                    member: path.clone(),
                    kind: UseKind::Named,
                    file: None,
                    requirement: None,
                }],
            });
        }
    }
    if found.is_empty() {
        return;
    }
    let project = Project {
        manager: Manager::Docker,
        dir: ".".into(),
        lock: None,
        members,
        packages: Vec::new(),
        covers_others: false,
        unread: Vec::new(),
    };
    out.add(".", project, found, 0);
}

/// The name of an image, its tag or digest or both, and where it is from. No host but the known public ones: another can be
/// somebody's own.
fn named(image: &str) -> Option<(String, String, Origin)> {
    let (rest, digest) = match image.trim().split_once('@') {
        Some((rest, digest)) => (rest, Some(digest)),
        None => (image.trim(), None),
    };
    // The first part is a registry when it could be nothing else.
    let is_host = |h: &str| {
        h == "localhost" || h.contains(['.', ':']) || h.contains(|c: char| c.is_ascii_uppercase())
    };
    // An expression can look like one.
    let could_be = |h: &str| {
        let (name, port) = match h.rsplit_once(':') {
            Some((name, port)) => (name, port),
            None => (h, "0"),
        };
        let label = |l: &str| {
            let plain = l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
            !l.is_empty() && plain && !l.starts_with('-') && !l.ends_with('-')
        };
        let v6 = name.strip_prefix('[').and_then(|n| n.strip_suffix(']'));
        let v6 = v6.is_some_and(|n| n.chars().all(|c| c.is_ascii_hexdigit() || c == ':'));
        !port.is_empty()
            && port.bytes().all(|b| b.is_ascii_digit())
            && (v6 || name.split('.').all(label))
    };
    let (host, path) = match rest.split_once('/').filter(|(h, _)| is_host(h)) {
        Some((host, path)) => (Some(host.to_ascii_lowercase()), path),
        None => (None, rest),
    };
    let host_is_one = host.as_deref().is_none_or(could_be);
    let (path, tag) = match path.split_once(':') {
        Some((path, tag)) => (path, Some(tag)),
        None => (path, None),
    };
    let plain = |t: &str, more: &str| {
        t.chars()
            .all(|c| c.is_ascii_alphanumeric() || more.contains(c))
    };
    let is_tag = |t: &str| (1..=128).contains(&t.len()) && plain(t, "_.-");
    let is_digest = |d: &str| {
        let (kind, hash) = d.split_once(':').unwrap_or_default();
        (1..=32).contains(&kind.len())
            && plain(kind, "+._-")
            && (32..=128).contains(&hash.len())
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
    };
    let host = host.filter(|h| !HUB.contains(&h.as_str()));
    let (name, origin) = match host {
        None => {
            let name = path.strip_prefix("library/").unwrap_or(path);
            (name.to_string(), Origin::Unnamed)
        }
        Some(h) if PUBLIC_HOSTS.contains(&h.as_str()) => (format!("{h}/{path}"), Origin::Registry),
        Some(_) => (path.to_string(), Origin::Registry),
    };
    // A host anywhere else in the name can be a private one too: behind another, behind a folder of it, or alone.
    let valid = valid_name(Manager::Docker, &name)
        && !path.split('/').any(is_host)
        && host_is_one
        && tag.is_none_or(is_tag)
        && digest.is_none_or(is_digest);
    // Docker takes this tag when none is named.
    let reference = match (tag, digest) {
        (Some(t), Some(d)) => format!("{t}@{d}"),
        (t, d) => t.or(d).unwrap_or("latest").to_string(),
    };
    valid.then_some((name, reference, origin))
}

/// `text` with its variables replaced, in the forms Dockerfiles and Compose files share: `$X`, `${X}`, and with a word
/// behind `:-`, `-`, `:+`, `+`, `:?` or `?`. `None` when a value is not known. `escape` makes the `$` behind it a plain one.
fn filled(
    text: &str,
    value: &dyn Fn(&str) -> Option<String>,
    escape: char,
    depth: usize,
) -> Option<String> {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(['$', escape]) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let mut after = rest.chars().skip(1);
        let next = after.next();
        if rest.starts_with(escape) && next == Some('$') {
            out.push('$');
            rest = &rest[2..];
            continue;
        }
        if !rest.starts_with('$') {
            out.push(escape);
            rest = &rest[escape.len_utf8()..];
            continue;
        }
        let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let new = if next == Some('{') {
            let inside = &rest[2..];
            let end = closing(inside)?;
            rest = &inside[end + 1..];
            let inside = &inside[..end];
            let (name, more) = inside.split_at(inside.find(|c| !is_name(c)).unwrap_or(end));
            // Without a colon an empty value counts as one.
            let (kind, colon) = match more.strip_prefix(':') {
                Some(kind) => (kind, true),
                None => (more, false),
            };
            let known = value(name).filter(|v| !colon || !v.is_empty());
            let mut word = kind.chars();
            let first = word.next();
            let word = || {
                let deeper = depth < MAX_DEFAULTS;
                deeper.then(|| filled(word.as_str(), value, escape, depth + 1))?
            };
            match (first, known) {
                (None, known) if !colon => known?,
                (Some('-'), known) => known.or_else(word)?,
                (Some('+'), Some(_)) => word()?,
                (Some('+'), None) => String::new(),
                (Some('?'), known) => known?,
                _ => return None,
            }
        } else {
            let name = &rest[1..];
            let end = name.find(|c| !is_name(c)).unwrap_or(name.len());
            rest = &name[end..];
            value(&name[..end])?
        };
        out.push_str(&new);
        if out.len() > MAX_FILLED {
            return None;
        }
    }
    out.push_str(rest);
    (out.len() <= MAX_FILLED).then_some(out)
}

/// Where the bracket ends that is open at the start.
fn closing(text: &str) -> Option<usize> {
    let mut open = 1;
    text.char_indices()
        .find(|(_, c)| {
            open += i32::from(*c == '{') - i32::from(*c == '}');
            open == 0
        })
        .map(|(i, _)| i)
}

// ---------------------------------------------------------------- Dockerfiles

struct Dockerfile {
    escape: char,
    /// `# syntax=`: the image that reads the rest.
    syntax: Option<String>,
    /// Each in capitals, with what stands behind it.
    instructions: Vec<(String, String)>,
}

fn dockerfile(text: &str) -> Result<Images, String> {
    let file = instructions(text)?;
    let mut images: Images = file.syntax.into_iter().map(Some).collect();
    // The arguments before the first `FROM` with their defaults. A build can be given others.
    let mut arguments: HashMap<String, Option<String>> = HashMap::new();
    // The stages so far, by their names without case. A `COPY` can name a later one too.
    let (mut stages, mut from) = (HashSet::new(), 0);
    let mut asked: Vec<String> = Vec::new();
    let fill = |arguments: &HashMap<String, Option<String>>, word: &str| {
        let value = |name: &str| arguments.get(name)?.clone();
        filled(word, &value, file.escape, 0)
    };
    for (what, rest) in &file.instructions {
        let words = words(rest);
        // One that begins with a quote is none.
        let n = words.iter().take_while(|w| w.starts_with("--")).count();
        let words: Vec<String> = words.iter().map(|w| unquoted(w)).collect();
        let (flags, plain) = words.split_at(n);
        let (flags, mut plain) = (flags.iter(), plain.iter());
        match what.as_str() {
            "ARG" if from == 0 => {
                for word in &words {
                    let (name, default) = match word.split_once('=') {
                        Some((name, default)) => (name, fill(&arguments, default)),
                        None => (word.as_str(), None),
                    };
                    arguments.insert(name.to_string(), default);
                }
            }
            "FROM" => {
                let image = plain.next().ok_or("no Dockerfile: a FROM names nothing")?;
                match fill(&arguments, image) {
                    Some(i) if i == "scratch" || stages.contains(&i.to_ascii_lowercase()) => {}
                    image => images.push(image),
                }
                let named = plain.next().filter(|w| w.eq_ignore_ascii_case("AS"));
                stages.extend(
                    named
                        .and_then(|_| plain.next())
                        .map(|n| n.to_ascii_lowercase()),
                );
                from += 1;
            }
            "COPY" => {
                let named = flags.filter_map(|f| f.strip_prefix("--from="));
                asked.extend(named.map(String::from));
            }
            "RUN" => {
                let mounts = flags.filter_map(|f| f.strip_prefix("--mount="));
                let options = mounts.flat_map(|m| m.split(','));
                let named = options.filter_map(|o| o.strip_prefix("from="));
                asked.extend(named.map(String::from));
            }
            _ => {}
        }
    }
    // Another stage, by its name or number, or else an image. Neither place knows variables.
    asked.retain(|name| {
        let number = !name.is_empty() && name.bytes().all(|b| b.is_ascii_digit());
        !number && name != "scratch" && !stages.contains(&name.to_ascii_lowercase())
    });
    images.extend(asked.into_iter().map(Some));
    match from {
        0 => Err("no Dockerfile: it has no FROM".into()),
        _ => Ok(images),
    }
}

/// The instructions of a Dockerfile, each in one line, without comments and without the text of heredocs.
fn instructions(text: &str) -> Result<Dockerfile, String> {
    let mut out = Dockerfile {
        escape: '\\',
        syntax: None,
        instructions: Vec::new(),
    };
    let mut lines = text.lines().enumerate();
    // Directives stand before everything else, also before a blank line.
    let mut directives = true;
    while let Some((n, line)) = lines.next() {
        let line = line.trim_start();
        if let Some(comment) = line.strip_prefix('#') {
            let directive = comment.split_once('=').filter(|_| directives);
            let directive = directive.map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim()));
            match directive.as_ref().map(|(k, v)| (k.as_str(), *v)) {
                Some(("escape", "`")) => out.escape = '`',
                Some(("escape", "\\")) => {}
                Some(("escape", _)) => {
                    return Err(format!(
                        "no Dockerfile: an escape Docker does not know (line {})",
                        n + 1
                    ));
                }
                Some(("syntax", image)) => out.syntax = Some(image.to_string()),
                Some((key, _)) if key.chars().all(|c| c.is_ascii_alphanumeric()) => {}
                _ => directives = false,
            }
            continue;
        }
        directives = false;
        let mut whole = String::new();
        let mut part = Some(line);
        while let Some(line) = part {
            let Some(start) = continued(line, out.escape) else {
                whole.push_str(line);
                break;
            };
            whole.push_str(start);
            let mut more = lines.by_ref().map(|(_, l)| l);
            part = more.find(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'));
        }
        let mut rest = whole.trim();
        let mut what = String::new();
        // `ONBUILD` stands before another one.
        while what.is_empty() || what == "ONBUILD" {
            let (first, more) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            (what, rest) = (first.to_ascii_uppercase(), more.trim_start());
            if first.is_empty() {
                break;
            }
        }
        if matches!(what.as_str(), "RUN" | "COPY" | "ADD") && rest.contains("<<") {
            for (end, tabs) in words(rest).iter().filter_map(|w| heredoc(w)) {
                let line_of = |l: &str| match tabs {
                    true => l.trim_start_matches('\t') == end,
                    false => l == end,
                };
                if !lines.by_ref().any(|(_, l)| line_of(l)) {
                    return Err(format!(
                        "no Dockerfile: a heredoc stays open (line {})",
                        n + 1
                    ));
                }
            }
        }
        if !what.is_empty() {
            out.instructions.push((what, rest.to_string()));
        }
    }
    Ok(out)
}

/// A line without the character at its end that goes on in the next one. Two of them are one that is meant.
fn continued(line: &str, escape: char) -> Option<&str> {
    let start = line.trim_end_matches([' ', '\t']).strip_suffix(escape)?;
    (!start.ends_with(escape)).then_some(start)
}

/// The words of a line, with their quotes and escapes.
fn words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match quote {
            None if c.is_whitespace() => {
                if !word.is_empty() {
                    out.push(std::mem::take(&mut word));
                }
                continue;
            }
            None if c == '"' || c == '\'' => quote = Some(c),
            Some(q) if c == q => quote = None,
            _ => {}
        }
        word.push(c);
        // In single quotes it is a character like any other.
        if c == '\\' && quote != Some('\'') {
            word.extend(chars.next());
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

fn unquoted(word: &str) -> String {
    word.replace(['"', '\''], "")
}

/// The word that ends a heredoc this one begins (`<<EOF`, `3<<-"EOF"`), and whether tabs may stand before it.
fn heredoc(word: &str) -> Option<(String, bool)> {
    let end = word
        .trim_start_matches(|c: char| c.is_ascii_digit())
        .strip_prefix("<<")?;
    let (end, tabs) = match end.strip_prefix('-') {
        Some(end) => (end, true),
        None => (end, false),
    };
    let word = || unquoted(end).replace('\\', "");
    (!end.is_empty() && !end.contains('<')).then(|| (word(), tabs))
}

// ---------------------------------------------------------------- Compose files

fn compose(text: &str) -> Result<Images, String> {
    let mut images = Vec::new();
    for document in yaml::documents(text)? {
        if !document.is_object() {
            return Err("no Compose file: it is no mapping".into());
        }
        if let Some(all) = field(&document, "services") {
            for service in services(all) {
                images_of(service, &mut images);
            }
        }
    }
    Ok(images)
}

/// A field of a mapping: its own, or one that `<<` puts into it.
fn field<'a>(of: &'a Value, key: &str) -> Option<&'a Value> {
    let own = of.get(key);
    own.or_else(|| match of.get("<<")? {
        Value::Array(all) => all.iter().find_map(|v| field(v, key)),
        more => field(more, key),
    })
}

fn services(all: &Value) -> Vec<&Value> {
    let named = all.as_object().into_iter().flatten();
    named
        .flat_map(|(name, service)| match (name.as_str(), service) {
            ("<<", Value::Array(more)) => more.iter().flat_map(services).collect(),
            ("<<", more) => services(more),
            _ => vec![service],
        })
        .collect()
}

fn images_of(service: &Value, images: &mut Images) {
    // Only the defaults in the file are known: `.env` can hold passwords and is never opened.
    let fill = |text: &str| filled(text, &|_| None, '$', 0);
    let Some(build) = field(service, "build") else {
        images.extend(field(service, "image").and_then(Value::as_str).map(fill));
        return;
    };
    // `image` is then the name of what is built.
    if let Some(inline) = field(build, "dockerfile_inline").and_then(Value::as_str) {
        // Compose replaces variables before it builds, and `$$` is a plain one.
        let known = !inline.replace("$$", "").contains('$');
        let inside = known.then(|| dockerfile(&inline.replace("$$", "$")).ok());
        images.extend(inside.flatten().unwrap_or_else(|| vec![None]));
    }
    let contexts: Vec<&str> = match field(build, "additional_contexts") {
        Some(Value::Object(all)) => all.values().filter_map(Value::as_str).collect(),
        Some(Value::Array(all)) => {
            let all = all.iter().filter_map(Value::as_str);
            all.filter_map(|c| Some(c.split_once('=')?.1)).collect()
        }
        _ => Vec::new(),
    };
    let asked = contexts
        .into_iter()
        .filter_map(|c| c.strip_prefix("docker-image://"));
    images.extend(asked.map(fill));
}
