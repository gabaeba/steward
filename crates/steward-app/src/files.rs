//! Registered configuration files (ADR-035): `files.json` beside `config.json`, parsed strictly, and
//! snapshots of each in the store. A snapshot is made only on request. Offline; nothing is ever written
//! into a registered file, and nothing about one is part of an online check.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use steward_core::config::{
    self, Encoding, Filtered, Format, LEFT_OUT, LineEnds, REFUSED_NAME, has_gap, parts,
    refused_name, shown,
};
use steward_core::linediff::{Diff, Hunk, Kind, diff};
use steward_core::text::{clean, format_utc, now_ms};
use steward_discovery::exec::{Exec, WslExec};
use steward_discovery::file::{ON_WINDOWS, check_file, host_file, read_host, read_wsl, wsl_file};
use steward_discovery::wsl::WslDistro;
use steward_store::{Store, StoredSnapshot};

use crate::authorize::check_environment;
use crate::probe_dir;
use crate::repos::{self, Repositories, absolute, distros, reachable, valid_name};
use crate::settings::{numbered, write_atomic};

pub const FILE_NAME: &str = "files.json";

/// `files.json` in the folder of the settings file at `config`.
pub fn path(config: &Path) -> PathBuf {
    config.with_file_name(FILE_NAME)
}

/// One registered configuration file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct File {
    /// Unique in the file, without case.
    pub name: String,
    /// `host` or `wsl:<distro>`.
    pub environment: String,
    /// The file's real path in its environment.
    pub path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Registered {
    #[serde(deserialize_with = "entries")]
    files: Vec<File>,
}

fn entries<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<File>, D::Error> {
    numbered(d, "file")
}

impl File {
    fn on_windows(&self) -> bool {
        cfg!(windows) && self.environment == "host"
    }

    /// Its path as the store has it: a path of Windows has no case.
    pub fn key(&self) -> String {
        if self.on_windows() {
            self.path.to_lowercase()
        } else {
            self.path.clone()
        }
    }

    /// Whether the snapshots stored under `path` in `environment` are its own.
    pub fn has(&self, environment: &str, path: &str) -> bool {
        self.environment.eq_ignore_ascii_case(environment) && self.key() == path
    }

    fn validate(&self) -> Result<()> {
        if !valid_name(&self.name) {
            bail!(
                "name must be 1 to 64 letters, digits, dots, dashes or underscores and not start \
                 with a dash or a dot, not {:?}",
                self.name
            );
        }
        check_environment(&self.environment)?;
        check_file(&self.path, self.on_windows()).map_err(anyhow::Error::msg)
    }

    /// The first entry of `others` it cannot stand beside, by its number, and why.
    fn conflict(&self, others: &[File]) -> Option<String> {
        others.iter().enumerate().find_map(|(i, o)| {
            if o.name.eq_ignore_ascii_case(&self.name) {
                Some(format!("name {} is also file {}", self.name, i + 1))
            } else if self.has(&o.environment, &o.key()) {
                Some(format!("its path is also file {} ({})", i + 1, o.name))
            } else {
                None
            }
        })
    }
}

/// What `files.json` registers, and the repositories steward may not look into.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Files {
    pub list: Vec<File>,
    /// False: no `files.json`, so nothing is registered.
    pub exists: bool,
    repositories: Repositories,
}

impl Files {
    /// Reads `files.json` and `repositories.json` beside the settings file at `config`. A missing file means
    /// none; anything the format does not have is an error naming the file and the entry. Without a valid
    /// `repositories.json` nobody can say which folders are off limits, so that is an error here too.
    pub fn load(config: &Path) -> Result<Self> {
        let repositories = Repositories::load(&repos::path(config))?;
        let path = path(config);
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self {
                    repositories,
                    ..Self::default()
                });
            }
            Err(e) => {
                return Err(e).with_context(|| format!("reading file list {}", path.display()));
            }
        };
        let invalid = || format!("invalid file list {}", path.display());
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let list = serde_json::from_str::<Registered>(text)
            .with_context(invalid)?
            .files;
        for (n, f) in list.iter().enumerate() {
            f.validate()
                .and_then(|()| match f.conflict(&list[..n]) {
                    Some(why) => bail!(why),
                    None => Ok(()),
                })
                .with_context(|| format!("file {}", n + 1))
                .with_context(invalid)?;
        }
        Ok(Self {
            list,
            exists: true,
            repositories,
        })
    }

    pub fn find(&self, name: &str) -> Result<&File> {
        self.list
            .iter()
            .find(|f| f.name.eq_ignore_ascii_case(name))
            .with_context(|| format!("no file {name:?}; see `steward file list`"))
    }

    /// Why nothing of a file is read or shown, whatever is registered: the one decision about that. From
    /// its text alone, so before anything is looked at.
    pub fn refused(&self, f: &File) -> Option<String> {
        if refused_name(&f.path) {
            return Some(REFUSED_NAME.into());
        }
        let mut parts = f.path.split('/').skip(1);
        let drive = |p: &str| p.len() == 1 && p.as_bytes()[0].is_ascii_alphabetic();
        if f.environment != "host" && parts.next() == Some("mnt") && parts.next().is_some_and(drive)
        {
            return Some(format!("it {ON_WINDOWS}"));
        }
        let closed = self.repositories.closed_around(&f.environment, &f.path)?;
        Some(format!(
            "it is inside the professional repository {}, which steward may not read",
            closed.name
        ))
    }

    /// The snapshots of a file that may be shown, newest first: none of a refused one.
    pub fn snapshots(&self, store: Option<&Store>, f: &File) -> Result<Vec<StoredSnapshot>> {
        match store.filter(|_| self.refused(f).is_none()) {
            Some(store) => Ok(store.snapshots(&f.environment, &f.key(), usize::MAX)?),
            None => Ok(Vec::new()),
        }
    }

    fn last(&self, store: Option<&Store>, f: &File) -> Result<Option<StoredSnapshot>> {
        let Some(store) = store else {
            return Ok(None);
        };
        let newest = store.snapshots(&f.environment, &f.key(), 1)?;
        Ok(newest.into_iter().next())
    }

    /// The named files, each once, or all.
    fn chosen(&self, names: &[String]) -> Result<Vec<&File>> {
        let mut chosen: Vec<&File> = Vec::new();
        for name in names {
            let f = self.find(name)?;
            if !chosen.contains(&f) {
                chosen.push(f);
            }
        }
        if names.is_empty() {
            chosen.extend(&self.list);
        }
        Ok(chosen)
    }

    fn save(&self, path: &Path) -> Result<()> {
        #[derive(Serialize)]
        struct Saved<'a> {
            files: &'a [File],
        }
        let mut text = serde_json::to_string_pretty(&Saved { files: &self.list })?;
        text.push('\n');
        write_atomic(path, &text)
    }

    /// Deletes the snapshots no entry allows any more, and writes those again that today's filter would
    /// change. Without a `files.json` nothing is deleted: it can be lost, or another folder was meant.
    fn tidy(&self, store: &Store) -> Result<Tidied> {
        let filtered = store.filter_snapshots()?;
        let mut deleted = 0;
        for s in store.snapshot_files()? {
            let entry = self.list.iter().find(|f| f.has(&s.environment, &s.path));
            if self.exists && entry.is_none_or(|f| self.refused(f).is_some()) {
                deleted += store.delete_snapshots(&s.environment, &s.path)?;
            }
        }
        Ok(Tidied {
            deleted,
            filtered,
            erased: store.erase()?,
        })
    }

    /// Opens the database, when there is one, and tidies it. Every `file` command does, and so do the two buttons of the
    /// window's page; nothing else.
    /// Returns what the user has to know about that, too.
    pub fn store(&self, db: &Path) -> Result<(Option<Store>, Vec<String>)> {
        if !db.exists() {
            return Ok((None, Vec::new()));
        }
        let store = open(db)?;
        let notes = self.tidy(&store)?.notes();
        Ok((Some(store), notes))
    }

    /// What a registered file holds now, without what looks like a secret. Reads it where steward runs, or
    /// from Windows in a running WSL distro.
    pub async fn now(&self, f: &File, db: &Path) -> Result<(Format, Filtered), String> {
        if let Some(why) = self.refused(f) {
            return Err(why);
        }
        let bytes = if is_local(&f.environment) {
            read_host(&f.path)
        } else {
            let listed = distros(&f.environment, db)
                .await
                .map_err(|e| format!("{e:#}"))?;
            let cwd = probe_dir(db).map_err(|e| format!("{e:#}"))?;
            read_in_distro(f, listed, |d| WslExec::new(&d.name, cwd)).await
        };
        let kept = config::read(&f.path, &bytes.map_err(|e| clean(&e))?);
        kept.map_err(|why| format!("nothing of it is kept: {why}"))
    }
}

fn open(db: &Path) -> Result<Store> {
    Store::open(db).with_context(|| format!("opening {}", db.display()))
}

fn is_local(environment: &str) -> bool {
    environment.eq_ignore_ascii_case(&steward_discovery::local_selector())
}

async fn read_in_distro<E: Exec>(
    f: &File,
    listed: Option<Vec<WslDistro>>,
    exec: impl FnOnce(&WslDistro) -> E,
) -> Result<Vec<u8>, String> {
    let d = reachable(&f.environment, listed)?;
    read_wsl(&exec(&d), &f.path).await
}

/// Registers a file in `files.json`. A link is followed once and the real path stored. The file is looked
/// at, not opened. Without a `name` it gets the file's; the one in `f` is not used.
pub async fn add(config: &Path, db: &Path, name: Option<String>, mut f: File) -> Result<File> {
    // An invalid list is refused before anything is looked at.
    let files = Files::load(config)?;
    check_environment(&f.environment)?;
    let local = is_local(&f.environment);
    if local {
        f.path = absolute(&f.path)?;
    }
    let refuse = |f: &File| match files.refused(f) {
        Some(why) => bail!("{} is refused: {why}", f.path),
        None => Ok(()),
    };
    refuse(&f)?;
    if local {
        f.path = host_file(&f.path).map_err(|e| anyhow::anyhow!(clean(&e)))?;
    } else {
        let listed = distros(&f.environment, db).await?;
        let d = reachable(&f.environment, listed).map_err(anyhow::Error::msg)?;
        let exec = WslExec::new(&d.name, probe_dir(db)?);
        f.path = wsl_file(&exec, &f.path)
            .await
            .map_err(|e| anyhow::anyhow!(clean(&e)))?;
        f.environment = format!("wsl:{}", d.name);
    }
    // A link can have led to one of those.
    refuse(&f)?;
    let own = f.path.rsplit(['/', '\\']).next().unwrap_or_default();
    let own = own.trim_start_matches('.');
    f.name = match name {
        Some(n) => n,
        None if valid_name(own) => own.to_string(),
        None => bail!("the file's name {own:?} cannot be the entry's; pass --name"),
    };
    f.validate()?;
    // Again: looking at the file can take seconds, and the list can have changed since.
    let mut files = Files::load(config)?;
    let path = path(config);
    if let Some(why) = f.conflict(&files.list) {
        bail!("{why} in {}; --name gives it another name", path.display());
    }
    files.list.push(f.clone());
    files.save(&path)?;
    Ok(f)
}

/// What tidying the database came to.
struct Tidied {
    /// Snapshots of files that are registered no more.
    deleted: usize,
    /// Snapshots an earlier filter had let something through in.
    filtered: usize,
    /// False when another steward had the database open, so that old text can still be in its log.
    erased: bool,
}

/// Said when deleted text can still be in the database's log.
pub const NOT_ERASED: &str = "Another program has the database open, so deleted text can still be in its log \
     file. The next `steward file` command after that program is closed clears it.";

impl Tidied {
    fn notes(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.deleted > 0 {
            out.push(format!(
                "Deleted {} of files that are registered no more, or not to be read.",
                count(self.deleted, "snapshot")
            ));
        }
        if self.filtered > 0 {
            out.push(format!(
                "Left more out of {}: steward recognizes more secrets than when they were taken.",
                count(self.filtered, "snapshot")
            ));
        }
        if !self.erased && !out.is_empty() {
            out.push(NOT_ERASED.into());
        }
        out
    }
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// What [`remove`] did.
#[derive(Debug, Clone, PartialEq)]
pub struct Removed {
    pub file: File,
    /// How many snapshots were deleted.
    pub snapshots: usize,
    /// False when another program had the database open, so that their text can still be in its log.
    pub erased: bool,
}

/// Removes the entry `name` from `files.json`, and its snapshots.
pub fn remove(config: &Path, db: &Path, name: &str) -> Result<Removed> {
    let mut files = Files::load(config)?;
    let gone = files.find(name)?.clone();
    // Before the entry goes: when the database cannot be used, nothing has happened yet.
    let store = db.exists().then(|| open(db)).transpose()?;
    let all = store.as_ref().map(|s| s.snapshot_files()).transpose()?;
    let mut all = all.iter().flatten();
    let own = all.find(|s| gone.has(&s.environment, &s.path));
    let mut removed = Removed {
        file: gone.clone(),
        snapshots: own.map_or(0, |s| s.count),
        erased: true,
    };
    files.list.retain(|f| *f != gone);
    files.save(&path(config))?;
    if let Some(store) = &store {
        let tidied = files.tidy(store).with_context(|| {
            format!(
                "{name} is registered no more, but its snapshots could not be deleted; the next \
                 `steward file` command tries again"
            )
        })?;
        removed.erased = tidied.erased;
    }
    Ok(removed)
}

/// What a command came to for each file, and what the user has to know besides.
#[derive(Debug)]
pub struct Done<T> {
    pub results: Vec<T>,
    pub notes: Vec<String>,
}

/// What a snapshot of one file came to.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Taken(StoredSnapshot),
    /// The newest snapshot already has all that steward keeps of the file.
    Unchanged(StoredSnapshot),
    Failed(String),
}

/// Takes a snapshot of the named files, or of all. One that cannot be read or stored does not stop the
/// others. `limit`: how many are kept of each. Creates the database when it stores something.
pub async fn snapshot(
    config: &Path,
    db: &Path,
    names: &[String],
    limit: usize,
) -> Result<Done<(File, Outcome)>> {
    let files = Files::load(config)?;
    let chosen = files.chosen(names)?;
    let (mut store, mut notes) = files.store(db)?;
    let mut results = Vec::new();
    for f in chosen {
        let outcome = match files.now(f, db).await {
            Err(why) => Outcome::Failed(format!("not read: {why}")),
            Ok(now) => match save(config, db, &mut store, f, &now, limit) {
                Ok(Ok(new)) => Outcome::Taken(new),
                Ok(Err(same)) => Outcome::Unchanged(same),
                Err(e) => Outcome::Failed(format!("read, but not stored: {e:#}")),
            },
        };
        results.push((f.clone(), outcome));
    }
    // The oldest ones can have been deleted.
    let erased = store.as_ref().map(|s| s.erase()).transpose();
    if !matches!(erased, Ok(None | Some(true))) && notes.last().is_none_or(|n| n != NOT_ERASED) {
        notes.push(NOT_ERASED.into());
    }
    Ok(Done { results, notes })
}

/// Stores what was read of a file, or gives back the newest snapshot when that has the same.
fn save(
    config: &Path,
    db: &Path,
    store: &mut Option<Store>,
    f: &File,
    (format, text): &(Format, Filtered),
    limit: usize,
) -> Result<std::result::Result<StoredSnapshot, StoredSnapshot>> {
    // Again: reading can take seconds in a distro, and the file can have been removed or closed since.
    let files = Files::load(config)?;
    if !files.list.contains(f) || files.refused(f).is_some() {
        bail!("it is registered no more");
    }
    let store = match store {
        Some(store) => store,
        none => none.insert(open(db)?),
    };
    Ok(store.save_snapshot(&f.environment, &f.key(), now_ms(), format, text, limit)?)
}

/// A file as it was when it was looked at.
#[derive(Debug, Clone, PartialEq)]
pub struct Looked {
    pub file: File,
    pub state: State,
    /// What it held, when it could be read.
    pub now: Option<(Format, Filtered)>,
}

/// How a file is now, compared with its newest snapshot.
#[derive(Debug, Clone, PartialEq)]
pub enum State {
    /// It can be read, and has no snapshot.
    New,
    Unchanged(StoredSnapshot),
    Changed(StoredSnapshot),
    Failed(String),
}

/// Compares the named files, or all, with their newest snapshots. Takes none.
pub async fn look(config: &Path, db: &Path, names: &[String]) -> Result<Done<Looked>> {
    let files = Files::load(config)?;
    // A name that is wrong is an error before anything is tidied.
    let chosen = files.chosen(names)?;
    let (store, notes) = files.store(db)?;
    let mut results = Vec::new();
    for f in chosen {
        let (state, now) = match files.now(f, db).await {
            Err(why) => (State::Failed(format!("not read: {why}")), None),
            Ok(now) => {
                let state = match files.last(store.as_ref(), f) {
                    Err(e) => State::Failed(format!("read, but not its snapshots: {e:#}")),
                    Ok(None) => State::New,
                    Ok(Some(last)) if last.format == now.0 && last.text == now.1 => {
                        State::Unchanged(last)
                    }
                    Ok(Some(last)) => State::Changed(last),
                };
                (state, Some(now))
            }
        };
        results.push(Looked {
            file: f.clone(),
            state,
            now,
        });
    }
    Ok(Done { results, notes })
}

/// Where something is left out: `left out on lines 3 and 7`. `None`: nowhere.
pub fn left_out(text: &Filtered) -> Option<String> {
    Some(format!("something is left out {}", places(&text.gaps())?))
}

/// `on lines 3 and 7`, at most a dozen of them.
fn places(gaps: &[usize]) -> Option<String> {
    const LISTED: usize = 12;
    let all: Vec<String> = gaps.iter().take(LISTED).map(usize::to_string).collect();
    let more = gaps.len() - all.len();
    match all.as_slice() {
        [] => None,
        [one] => Some(format!("on line {one}")),
        [first @ .., last] if more == 0 => {
            Some(format!("on lines {} and {last}", first.join(", ")))
        }
        all => Some(format!("on lines {} and {more} more", all.join(", "))),
    }
}

/// The lines of a snapshot as JSON: each a list of its parts, with `null` for what is left out.
pub fn lines_json(text: &Filtered) -> Value {
    text.lines().iter().map(|l| json!(parts(l))).collect()
}

/// A snapshot as JSON, for the export and the commands.
pub fn snapshot_json(s: &StoredSnapshot) -> Value {
    json!({
        "id": s.id,
        "taken_at": format_utc(s.taken_at_ms),
        "format": s.format,
        "lines": lines_json(&s.text),
    })
}

/// What steward cannot tell of values that are left out.
pub const NOT_KNOWN: &str = "steward cannot tell whether that changed";

/// How a file is now, in words. `when` writes a time: the window has its own form.
pub fn state_text(state: &State, when: fn(i64) -> String) -> String {
    match state {
        State::New => "no snapshot yet".into(),
        State::Unchanged(last) => unchanged_text(last, when),
        State::Changed(last) => format!(
            "changed since snapshot {} of {}",
            last.id,
            when(last.taken_at_ms)
        ),
        State::Failed(why) => why.clone(),
    }
}

/// Whether something of a snapshot can have changed without steward seeing it.
pub fn hides_changes(s: &StoredSnapshot) -> bool {
    s.format.line_ends == LineEnds::Mixed || !s.text.gaps().is_empty()
}

fn unchanged_text(last: &StoredSnapshot, when: fn(i64) -> String) -> String {
    let since = when(last.taken_at_ms);
    let gaps = left_out(&last.text).map_or(String::new(), |g| format!("; {g}, and {NOT_KNOWN}"));
    let mixed = match last.format.line_ends {
        LineEnds::Mixed => format!("; {MIXED}"),
        _ => String::new(),
    };
    format!(
        "no change since snapshot {} of {since}{gaps}{mixed}",
        last.id
    )
}

/// What steward cannot tell of a file with several kinds of line ends.
const MIXED: &str = "it mixes line ends, and steward does not compare which line has which";

/// What came of taking a snapshot, in words. `when` as in [`state_text`].
pub fn outcome_text(outcome: &Outcome, when: fn(i64) -> String) -> String {
    match outcome {
        Outcome::Taken(s) => {
            let gaps = left_out(&s.text).map_or(String::new(), |g| format!("; {g}"));
            format!("snapshot {} taken{gaps}", s.id)
        }
        Outcome::Unchanged(last) => unchanged_text(last, when),
        Outcome::Failed(why) => why.clone(),
    }
}

/// How a file writes its text, in words: `UTF-8 with a byte order mark, CRLF line ends`.
pub fn format_text(f: &Format) -> String {
    let ends = match f.line_ends {
        LineEnds::None => String::new(),
        ends => format!(", {} line ends", ends_text(ends)),
    };
    format!("{}{ends}", encoding_text(f))
}

fn encoding_text(f: &Format) -> String {
    let encoding = match f.encoding {
        Encoding::Utf8 => "UTF-8",
        Encoding::Utf16Le => "UTF-16 (little endian)",
        Encoding::Utf16Be => "UTF-16 (big endian)",
    };
    let mark = if f.byte_order_mark {
        " with a byte order mark"
    } else {
        ""
    };
    format!("{encoding}{mark}")
}

fn ends_text(ends: LineEnds) -> &'static str {
    match ends {
        LineEnds::Lf => "LF",
        LineEnds::Crlf => "CRLF",
        LineEnds::Cr => "CR",
        LineEnds::Mixed => "mixed",
        LineEnds::None => "no",
    }
}

/// Two states of a file, compared.
#[derive(Debug, Clone, PartialEq)]
pub struct Comparison {
    /// What changed in how the text is written, a line for each.
    pub format: Vec<String>,
    pub diff: Diff,
    /// What nobody can tell from it, a sentence for each.
    pub not_compared: Vec<String>,
}

pub fn compare(old: (&Format, &Filtered), new: (&Format, &Filtered)) -> Comparison {
    let (mut format, mut not_compared) = (Vec::new(), Vec::new());
    let (encoding, was) = (encoding_text(new.0), encoding_text(old.0));
    if encoding != was {
        format.push(format!("encoding: {encoding}, was {was}"));
    }
    let (ends, were) = (new.0.line_ends, old.0.line_ends);
    // A text of one line has none to compare.
    if ends != were && ends != LineEnds::None && were != LineEnds::None {
        format.push(format!(
            "line ends: {}, were {}",
            ends_text(ends),
            ends_text(were)
        ));
    }
    if ends == LineEnds::Mixed && were == LineEnds::Mixed {
        not_compared
            .push("Both mix line ends, and steward does not compare which line has which.".into());
    }
    // An empty file has no last line.
    let has_lines = !old.1.lines().is_empty() && !new.1.lines().is_empty();
    if has_lines && new.0.last_line_ends != old.0.last_line_ends {
        let now = if new.0.last_line_ends {
            "now"
        } else {
            "no longer"
        };
        format.push(format!("the last line {now} has a line end"));
    }
    let diff = diff(old.1, new.1);
    if let Some(places) = places(&diff.not_known) {
        not_compared.push(format!(
            "Something is left out {places}, the same as before; {NOT_KNOWN}."
        ));
    }
    let mut lines = diff.hunks.iter().flat_map(|h| &h.lines);
    if lines.any(|(kind, line)| *kind != Kind::Same && has_gap(line)) {
        not_compared.push(format!("Where a changed line has {LEFT_OUT}, {NOT_KNOWN}."));
    }
    Comparison {
        format,
        diff,
        not_compared,
    }
}

impl Comparison {
    /// Whether steward sees no change.
    pub fn is_empty(&self) -> bool {
        self.format.is_empty() && self.diff.hunks.is_empty()
    }
}

/// The most characters of a line that a list of lines shows.
pub const ROW: usize = 500;

/// The lines of a hunk for people, at most `longest` characters of each. A longer one is cut around the first place
/// where it differs from the line it stands for.
pub fn drawn(hunk: &Hunk, longest: usize) -> Vec<(Kind, String)> {
    let of = |kind: Kind| hunk.lines.iter().filter(move |(k, _)| *k == kind);
    // The first removed line stands for the first added one of the same change, and so on.
    let mut out: Vec<(Kind, String)> = Vec::new();
    let (mut removed, mut added) = (of(Kind::Removed), of(Kind::Added));
    for run in hunk
        .lines
        .chunk_by(|a, b| (a.0 == Kind::Same) == (b.0 == Kind::Same))
    {
        let count = |kind: Kind| run.iter().filter(|(k, _)| *k == kind).count();
        let old: Vec<_> = removed.by_ref().take(count(Kind::Removed)).collect();
        let new: Vec<_> = added.by_ref().take(count(Kind::Added)).collect();
        let (mut o, mut n) = (0, 0);
        for (kind, line) in run {
            let other = match kind {
                Kind::Same => None,
                Kind::Removed => new.get(o),
                Kind::Added => old.get(n),
            };
            o += usize::from(*kind == Kind::Removed);
            n += usize::from(*kind == Kind::Added);
            let at = other.map_or(0, |(_, other)| {
                let both = std::iter::zip(line.chars(), other.chars());
                both.take_while(|(a, b)| a == b).count()
            });
            out.push((*kind, cut(line, at, longest)));
        }
    }
    out
}

/// A line of [`Filtered`] for people, at most `longest` characters of it from a little before `at`.
pub fn cut(line: &str, at: usize, longest: usize) -> String {
    if line.chars().nth(longest).is_none() {
        return shown(line);
    }
    let from = at.saturating_sub(longest / 5);
    let part: String = line.chars().skip(from).take(longest).collect();
    let before = if from > 0 { "\u{2026}" } else { "" };
    let more = line.chars().nth(from + longest).is_some();
    let after = if more { "\u{2026}" } else { "" };
    format!("{before}{}{after}", shown(&part))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

    use super::*;
    use steward_discovery::exec::{CommandOutput, ExecError};

    const LIMIT: usize = 50;

    /// The settings' folder, and registered files beside it.
    struct Setup {
        dir: tempfile::TempDir,
        config: PathBuf,
        db: PathBuf,
    }

    fn setup() -> Setup {
        let dir = tempfile::tempdir().unwrap();
        Setup {
            config: dir.path().join("config.json"),
            db: dir.path().join("steward.db"),
            dir,
        }
    }

    impl Setup {
        /// Writes a file below the folder and gives its real path.
        fn write(&self, name: &str, text: &str) -> String {
            let path = self.dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            let real = std::fs::canonicalize(path).unwrap();
            real.to_str().unwrap().replace(r"\\?\", "")
        }

        async fn add(&self, path: &str, name: Option<&str>) -> Result<File> {
            let new = entry("", &steward_discovery::local_selector(), path);
            add(&self.config, &self.db, name.map(String::from), new).await
        }

        async fn snapshot(&self) -> Vec<Outcome> {
            let all = snapshot(&self.config, &self.db, &[], LIMIT).await.unwrap();
            all.results.into_iter().map(|(_, o)| o).collect()
        }

        async fn status(&self) -> State {
            let mut all = look(&self.config, &self.db, &[]).await.unwrap();
            all.results.remove(0).state
        }

        fn files(&self) -> Files {
            Files::load(&self.config).unwrap()
        }

        /// The snapshots of the first file, as the commands show them.
        fn shown(&self) -> Vec<StoredSnapshot> {
            let files = self.files();
            let (store, _) = files.store(&self.db).unwrap();
            files.snapshots(store.as_ref(), &files.list[0]).unwrap()
        }

        /// Whether the text is in the database file or its log.
        fn stored(&self, text: &str) -> bool {
            ["steward.db", "steward.db-wal"].iter().any(|f| {
                let bytes = std::fs::read(self.dir.path().join(f)).unwrap_or_default();
                bytes.windows(text.len()).any(|w| w == text.as_bytes())
            })
        }

        fn repository(&self, folder: &Path, rest: &str) {
            let env = steward_discovery::local_selector();
            let path = serde_json::to_string(folder.to_str().unwrap()).unwrap();
            let text = format!(
                r#"{{"repositories": [{{"name": "client", "environment": "{env}", "path": {path}, {rest}}}]}}"#
            );
            std::fs::write(repos::path(&self.config), text).unwrap();
        }
    }

    fn entry(name: &str, environment: &str, path: &str) -> File {
        File {
            name: name.into(),
            environment: environment.into(),
            path: path.into(),
        }
    }

    /// A folder link that needs no privilege: a junction on Windows, a symbolic link elsewhere.
    fn link_folder(to: &Path, link: &Path) {
        #[cfg(windows)]
        {
            let args = [
                "/d",
                "/c",
                "mklink",
                "/J",
                link.to_str().unwrap(),
                to.to_str().unwrap(),
            ];
            let done = std::process::Command::new("cmd").args(args).output();
            assert!(done.unwrap().status.success());
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(to, link).unwrap();
    }

    fn error<T: std::fmt::Debug>(r: Result<T>) -> String {
        format!("{:#}", r.unwrap_err())
    }

    #[test]
    fn the_list_is_parsed_strictly_and_errors_name_it_and_the_entry() {
        let s = setup();
        assert_eq!(s.files(), Files::default());
        let good = r#"{"name": "a", "environment": "wsl:Ubuntu", "path": "/home/user/.gitconfig"}"#;
        let write = |entries: &str| {
            std::fs::write(
                path(&s.config),
                format!("\u{feff}{{\"files\": [{entries}]}}"),
            )
            .unwrap();
        };
        let other = good
            .replace("\"a\"", "\"b\"")
            .replace(".gitconfig", ".bashrc");
        write(&format!("{good}, {other}"));
        let files = s.files();
        assert_eq!((files.list.len(), files.exists), (2, true));
        assert_eq!(files.find("B").unwrap().path, "/home/user/.bashrc");
        let with = |from: &str, to: &str| {
            assert!(other.contains(from), "{from}");
            other.replace(from, to)
        };
        for (entry, says) in [
            (with(r#""name": "b","#, ""), "missing field `name`"),
            (
                with(r#""name": "b""#, r#""name": "b", "name": "c""#),
                "duplicate field `name`",
            ),
            (
                with(r#""name": "b""#, r#""name": "b", "kind": "x""#),
                "unknown field `kind`",
            ),
            (with(r#""b""#, r#""a b""#), "name must be"),
            (with(r#""b""#, r#""A""#), "name A is also file 1"),
            (with(".bashrc", ".gitconfig"), "its path is also file 1 (a)"),
            (with("wsl:Ubuntu", "docker-desktop"), "environment"),
            (with("/home/user", "home/user"), "must be absolute"),
            (with("/home/user", "/home/.."), "\\\"..\\\""),
            (with("/home/user", "/proc/1"), "holds no files"),
        ] {
            write(&format!("{good}, {entry}"));
            let e = error(Files::load(&s.config));
            assert!(e.contains("files.json") && e.contains("file 2"), "{e}");
            assert!(e.contains(&says.replace("\\\"", "\"")), "{entry}: {e}");
        }
    }

    #[tokio::test]
    async fn a_file_is_registered_by_its_real_path_and_not_opened() {
        let s = setup();
        let real = s.write("real/.gitconfig", "[user]\n\tname = x\n");
        let added = s.add(&real, None).await.unwrap();
        assert_eq!((added.name.as_str(), &added.path), ("gitconfig", &real));
        assert_eq!(s.files().list, [added]);
        assert!(!s.db.exists());
        let e = error(s.add(&real, Some("again")).await);
        assert!(e.contains("is also file 1"), "{e}");
        let other = s.write("other/.gitconfig", "");
        let e = error(s.add(&other, None).await);
        assert!(e.contains("--name"), "{e}");
        assert!(error(s.add(s.dir.path().to_str().unwrap(), None).await).contains("regular file"));
        // An invalid list is an error and stays as it is.
        std::fs::write(path(&s.config), "{\"files\": [{}]}").unwrap();
        assert!(error(s.add(&other, Some("x")).await).contains("file 1"));
        assert_eq!(
            std::fs::read_to_string(path(&s.config)).unwrap(),
            "{\"files\": [{}]}"
        );
    }

    /// By the name that was typed and by the one a link leads to, when adding and at every later reading.
    #[tokio::test]
    async fn refused_names_are_never_read() {
        let s = setup();
        let secret = s.write("app/.env", "TOKEN=hunter2");
        assert!(error(s.add(&secret, None).await).contains("usually hold secrets"));
        assert!(!s.files().exists);
        #[cfg(unix)]
        {
            let link = s.dir.path().join("app.conf");
            std::os::unix::fs::symlink(&secret, &link).unwrap();
            let e = error(s.add(link.to_str().unwrap(), None).await);
            assert!(e.contains("usually hold secrets"), "{e}");
        }
        // A folder that leads into one of those.
        let key = s.write(".ssh/work", "hunter2");
        let link = s.dir.path().join("keys");
        link_folder(Path::new(&key).parent().unwrap(), &link);
        let e = error(s.add(link.join("work").to_str().unwrap(), None).await);
        assert!(e.contains("usually hold secrets"), "{e}");
        // Written into the list by hand.
        let env = steward_discovery::local_selector();
        let list = json!({ "files": [entry("app", &env, &secret)] });
        std::fs::write(path(&s.config), list.to_string()).unwrap();
        let Outcome::Failed(why) = &s.snapshot().await[0] else {
            panic!("a refused file was read");
        };
        assert_eq!(*why, format!("not read: {REFUSED_NAME}"));
        assert!(matches!(s.status().await, State::Failed(_)));
        assert!(!s.db.exists());
    }

    #[tokio::test]
    async fn a_file_in_a_closed_professional_repository_is_not_read() {
        let s = setup();
        let file = s.write("client/app.conf", "a = 1\n");
        let client = std::fs::canonicalize(s.dir.path().join("client")).unwrap();
        let client = PathBuf::from(client.to_str().unwrap().replace(r"\\?\", ""));
        s.repository(&client, r#""kind": "professional""#);
        let e = error(s.add(&file, None).await);
        assert!(e.contains("professional repository client"), "{e}");
        s.repository(&client, r#""kind": "professional", "read_offline": true"#);
        s.add(&file, None).await.unwrap();
        assert!(matches!(s.snapshot().await[0], Outcome::Taken(_)));
        assert_eq!(s.shown().len(), 1);
        // Withdrawn: not read, not shown, also while the snapshot is still there, and then it goes.
        s.repository(&client, r#""kind": "professional""#);
        let files = s.files();
        let store = open(&s.db).unwrap();
        assert_eq!(store.snapshot_files().unwrap().len(), 1);
        let shown = files.snapshots(Some(&store), &files.list[0]).unwrap();
        assert!(shown.is_empty());
        drop(store);
        assert!(matches!(s.snapshot().await[0], Outcome::Failed(_)));
        assert!(s.shown().is_empty());
        s.repository(&client, r#""kind": "personal""#);
        assert!(s.shown().is_empty());
        // Nobody can say what is off limits.
        std::fs::write(repos::path(&s.config), "{").unwrap();
        assert!(error(Files::load(&s.config)).contains("repositories.json"));
    }

    #[test]
    fn a_distros_windows_drive_is_refused() {
        let files = Files::default();
        let refused = |env: &str, path: &str| files.refused(&entry("a", env, path));
        let why = refused("wsl:Ubuntu", "/mnt/c/Users/user/.gitconfig").unwrap();
        assert!(why.contains("Windows path"), "{why}");
        assert_eq!(refused("wsl:Ubuntu", "/mnt/data/x.conf"), None);
        assert_eq!(refused("host", "/mnt/c/x.conf"), None);
    }

    #[tokio::test]
    async fn only_a_changed_file_gets_a_new_snapshot() {
        let s = setup();
        let file = s.write("app.conf", "a = 1\npassword = hunter2\nb = 2\n");
        s.add(&file, None).await.unwrap();
        assert_eq!(s.status().await, State::New);
        assert!(!s.db.exists(), "comparing stores nothing");
        let Outcome::Taken(first) = s.snapshot().await.remove(0) else {
            panic!("no snapshot");
        };
        assert_eq!(first.text.gaps(), [2]);
        assert_eq!(s.snapshot().await, [Outcome::Unchanged(first.clone())]);
        assert_eq!(s.status().await, State::Unchanged(first.clone()));
        // Another value that is left out looks the same, and the words say so.
        s.write("app.conf", "a = 1\npassword = other\nb = 2\n");
        let state = s.status().await;
        assert_eq!(state, State::Unchanged(first.clone()));
        assert!(
            state_text(&state, format_utc).contains(NOT_KNOWN),
            "{}",
            state_text(&state, format_utc)
        );
        // Line ends alone are a change.
        s.write("app.conf", "a = 1\r\npassword = other\r\nb = 2\r\n");
        assert_eq!(s.status().await, State::Changed(first));
        assert!(matches!(s.snapshot().await[0], Outcome::Taken(_)));
        assert_eq!(s.shown().len(), 2);
        assert!(!s.stored("hunter2") && !s.stored("other"));
    }

    #[tokio::test]
    async fn a_file_that_cannot_be_used_does_not_stop_the_others() {
        let s = setup();
        let bad = s.write("bad.conf", "token = hunter2\n");
        let gone = s.write("gone.conf", "a = 1\n");
        let good = s.write("good.conf", "a = 1\n");
        for file in [&bad, &gone, &good] {
            s.add(file, None).await.unwrap();
        }
        std::fs::remove_file(&gone).unwrap();
        let all = s.snapshot().await;
        let text = all
            .iter()
            .map(|o| outcome_text(o, format_utc))
            .collect::<Vec<_>>();
        assert!(text[0].contains(config::MOSTLY_SECRETS), "{text:?}");
        assert!(text[1].contains("is not there"), "{text:?}");
        assert!(matches!(all[2], Outcome::Taken(_)));
        assert!(!text.concat().contains("hunter2") && !s.stored("hunter2"));
        let one = snapshot(&s.config, &s.db, &["GOOD.conf".into()], LIMIT)
            .await
            .unwrap();
        assert!(matches!(one.results[..], [(_, Outcome::Unchanged(_))]));
        let none = snapshot(&s.config, &s.db, &["other".into()], LIMIT).await;
        assert!(error(none).contains("no file \"other\""));
    }

    /// Without a list nothing is registered, and that is no reason to delete what was kept.
    #[tokio::test]
    async fn a_missing_list_deletes_nothing_and_a_removed_entry_is_told() {
        let s = setup();
        let file = s.write("app.conf", "a = 1\n");
        s.add(&file, None).await.unwrap();
        s.snapshot().await;
        let list = std::fs::read_to_string(path(&s.config)).unwrap();
        std::fs::remove_file(path(&s.config)).unwrap();
        assert!(s.files().store(&s.db).unwrap().1.is_empty());
        std::fs::write(path(&s.config), &list).unwrap();
        assert_eq!(s.shown().len(), 1);
        #[cfg(windows)]
        {
            // The same file with another case.
            let other = list.replace("app.conf\"\n", "APP.conf\"\n");
            std::fs::write(path(&s.config), other).unwrap();
            assert!(s.files().list[0].path.ends_with("APP.conf"));
            assert_eq!(s.shown().len(), 1);
            assert!(matches!(s.snapshot().await[0], Outcome::Unchanged(_)));
        }
        std::fs::write(path(&s.config), "{\"files\": []}").unwrap();
        // A mistyped name is an error before anything is deleted, since an error has no room for that note.
        let typo = ["ap.conf".to_string()];
        error(look(&s.config, &s.db, &typo).await);
        error(snapshot(&s.config, &s.db, &typo, LIMIT).await);
        let (_, notes) = s.files().store(&s.db).unwrap();
        assert!(
            notes.len() == 1 && notes[0].starts_with("Deleted 1 snapshot"),
            "{notes:?}"
        );
        assert!(!s.stored("a = 1"));
    }

    #[tokio::test]
    async fn text_that_can_still_be_in_the_log_is_told() {
        let s = setup();
        for name in ["one.conf", "two.conf"] {
            let file = s.write(name, "a = 1\n");
            s.add(&file, None).await.unwrap();
        }
        s.snapshot().await;
        let other = rusqlite::Connection::open(&s.db).unwrap();
        other
            .execute_batch("BEGIN; SELECT COUNT(*) FROM config_snapshots")
            .unwrap();
        assert!(!remove(&s.config, &s.db, "one.conf").unwrap().erased);
        other.execute_batch("COMMIT").unwrap();
        assert!(remove(&s.config, &s.db, "two.conf").unwrap().erased);
    }

    /// The entry stays when the database cannot be used, so that removing can be tried again.
    #[tokio::test]
    async fn nothing_is_removed_when_the_database_cannot_be_opened() {
        let s = setup();
        let file = s.write("app.conf", "a = 1\n");
        s.add(&file, None).await.unwrap();
        std::fs::write(
            &s.db,
            "no database at all, and long enough to be read as one",
        )
        .unwrap();
        assert!(remove(&s.config, &s.db, "app.conf").is_err());
        assert_eq!(s.files().list.len(), 1);
    }

    #[tokio::test]
    async fn a_file_that_was_removed_meanwhile_is_not_stored() {
        let s = setup();
        let file = s.write("app.conf", "a = 1\n");
        let entry = s.add(&file, None).await.unwrap();
        let now = s.files().now(&entry, &s.db).await.unwrap();
        remove(&s.config, &s.db, "app.conf").unwrap();
        let saved = save(&s.config, &s.db, &mut None, &entry, &now, LIMIT);
        assert!(error(saved).contains("registered no more"));
        assert!(!s.db.exists());
    }

    #[tokio::test]
    async fn removing_deletes_the_snapshots_from_the_databases_files() {
        let s = setup();
        for name in ["gone.conf", "stays.conf"] {
            let file = s.write(name, &format!("a = in-{name}\n"));
            s.add(&file, None).await.unwrap();
        }
        s.snapshot().await;
        assert!(s.stored("in-gone.conf"));
        let removed = remove(&s.config, &s.db, "gone.conf").unwrap();
        assert_eq!((removed.snapshots, removed.erased), (1, true));
        assert!(!s.stored("in-gone.conf") && s.stored("in-stays.conf"));
        assert!(s.dir.path().join("gone.conf").exists());
        assert_eq!(s.files().list.len(), 1);
    }

    /// A secret an earlier filter stored: gone from everything with the next command, also when the file
    /// itself is gone.
    #[tokio::test]
    async fn what_an_earlier_filter_stored_is_cleaned_by_every_command() {
        let s = setup();
        let file = s.write("app.conf", "a = 1\nb = 2\n");
        s.add(&file, None).await.unwrap();
        s.snapshot().await;
        std::fs::remove_file(&file).unwrap();
        let raw = rusqlite::Connection::open(&s.db).unwrap();
        raw.execute_batch(
            "UPDATE config_snapshots SET text = 'a = 1\ntoken = hunter2\n', filter = 0",
        )
        .unwrap();
        drop(raw);
        assert!(s.stored("hunter2"));
        // What the window does: no tidying, and still nothing of it.
        let files = s.files();
        let store = Store::open(&s.db).unwrap();
        let repositories = Repositories::default();
        let seen = files.snapshots(Some(&store), &files.list[0]).unwrap();
        assert!(!format!("{seen:?}").contains("hunter2"));
        let doc = crate::export(&store, &repositories, &files).unwrap();
        assert!(!doc.to_string().contains("hunter2"));
        assert_eq!(
            doc["config_files"][0]["snapshots"][0]["lines"],
            json!([["a = 1"], ["token = ", null]])
        );
        drop(store);
        assert!(s.stored("hunter2"), "looking writes nothing");
        assert_eq!(s.shown()[0].text.gaps(), [2]);
        assert!(!s.stored("hunter2"));
        // An export has only what is registered.
        let store = Store::open(&s.db).unwrap();
        let doc = crate::export(&store, &repositories, &Files::default()).unwrap();
        assert_eq!(doc["config_files"], json!([]));
    }

    struct Answer(Vec<u8>);

    impl Exec for Answer {
        async fn run(&self, _: &str, _: &[&str]) -> Result<CommandOutput, ExecError> {
            Ok(CommandOutput {
                code: Some(0),
                stdout: self.0.clone(),
                stderr: Vec::new(),
            })
        }
    }

    #[tokio::test]
    async fn only_a_running_distro_is_read() {
        let d = |name: &str, state: &str| WslDistro {
            name: name.into(),
            state: state.into(),
            ..WslDistro::default()
        };
        let listed = || {
            let all = [
                ("Ubuntu", "Running"),
                ("Debian", "Stopped"),
                ("docker-desktop", "Running"),
            ];
            Some(all.map(|(n, s)| d(n, s)).to_vec())
        };
        let read = |env: &str, listed| {
            let f = entry("a", env, "/etc/x.conf");
            async move { read_in_distro(&f, listed, |_| Answer(b"5\0a = 1".to_vec())).await }
        };
        assert_eq!(read("wsl:ubuntu", listed()).await.unwrap(), b"a = 1");
        for (env, listed, says) in [
            ("wsl:Debian", listed(), "never starts a distro"),
            ("wsl:Arch", listed(), "no distro Arch"),
            ("wsl:docker-desktop", listed(), "never touched"),
            ("wsl:Ubuntu", None, "could not be read"),
        ] {
            let why = read(env, listed).await.unwrap_err();
            assert!(why.contains(says), "{env}: {why}");
        }
    }

    #[test]
    fn a_change_of_line_ends_is_one_line_and_not_all_of_them() {
        let kept = |bytes: &[u8]| config::read("/x.conf", bytes).unwrap();
        let with = |old: &[u8], new: &[u8]| {
            let (old, new) = (kept(old), kept(new));
            compare((&old.0, &old.1), (&new.0, &new.1))
        };
        let c = with(b"a = 1\nb = 2\n", b"a = 1\r\nb = 2\r\n");
        assert_eq!(c.format, ["line ends: CRLF, were LF"]);
        assert!(c.diff.hunks.is_empty() && !c.is_empty());
        let c = with(b"a = 1", b"\xEF\xBB\xBFa = 1\n");
        let want = [
            "encoding: UTF-8 with a byte order mark, was UTF-8",
            "the last line now has a line end",
        ];
        assert_eq!(c.format, want);
        let c = with(b"a = 1\ntoken = x\nb\n", b"a = 1\ntoken = y\nb\n");
        assert!(c.is_empty());
        let text = &c.not_compared[0];
        // A line that changed beside what is left out of it, and an empty file, which has no last line.
        let changed = with(
            b"url = https://me:x@h\na\nb\n",
            b"url = https://me:y@g\na\nb\n",
        );
        let want = format!("Where a changed line has {LEFT_OUT}, {NOT_KNOWN}.");
        assert_eq!(changed.not_compared, [want]);
        assert!(with(b"", b"a").format.is_empty());
        let mixed = with(b"a\r\nb\nc\n", b"a\nb\r\nc\r\n");
        assert!(mixed.is_empty() && mixed.not_compared[0].contains("mix line ends"));
        assert!(
            text.contains("on line 2") && text.contains(NOT_KNOWN),
            "{text}"
        );
    }

    #[test]
    fn a_long_line_is_cut_around_its_first_difference() {
        let long = |c: char| format!("{}{c}{}", "é".repeat(5_000), "b".repeat(5_000));
        let hunk = Hunk {
            old_line: 1,
            new_line: 1,
            lines: vec![
                (Kind::Same, "short".into()),
                (Kind::Removed, long('x')),
                (Kind::Added, long('y')),
            ],
        };
        let all = drawn(&hunk, ROW);
        assert_eq!(all[0], (Kind::Same, "short".into()));
        for (n, c) in [(1, 'x'), (2, 'y')] {
            let line = &all[n].1;
            assert!(line.contains(&format!("é{c}b")), "{line}");
            assert_eq!(line.chars().count(), 502);
        }
    }

    #[test]
    fn the_places_of_what_is_left_out_are_listed_up_to_a_dozen() {
        let kept = |text: &str| config::read("/x.conf", text.as_bytes()).unwrap().1;
        let around = "a\n".repeat(20);
        assert_eq!(left_out(&kept("a\n")), None);
        let text = |n: usize| kept(&format!("{}{around}", "token = x\n".repeat(n)));
        assert_eq!(
            left_out(&text(1)).unwrap(),
            "something is left out on line 1"
        );
        assert_eq!(
            left_out(&text(3)).unwrap(),
            "something is left out on lines 1, 2 and 3"
        );
        let many = left_out(&text(15)).unwrap();
        assert!(many.ends_with("11, 12 and 3 more"), "{many}");
    }
}
