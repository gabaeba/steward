//! What the Config files page shows (ADR-035): the registered files with their snapshots, and of the one that
//! is opened what changed between two of them. Everything comes from `files.json` and the store, through the
//! functions the commands use. Loading reads no registered file and writes nothing.

use std::path::Path;

use steward_app::files::{self, File, Files, Looked, Outcome, State};
use steward_core::config::{Filtered, Format};
use steward_core::linediff::Kind;
use steward_store::{SnapshotFile, StoredSnapshot};

use super::{Selection, ago, capitalized, plural, utc};

/// `files.json` with what is stored of each entry.
pub struct Registered {
    /// In the order of the file.
    pub list: Vec<Row>,
    /// The snapshots of the file that is opened, newest first. `None` also when the list has it no more.
    pub opened: Option<Vec<StoredSnapshot>>,
}

/// Why the page has nothing to show.
#[derive(Debug)]
pub enum Trouble {
    /// `files.json` or `repositories.json` is invalid, or cannot be read.
    List(String),
    Database(String),
}

impl Trouble {
    /// What is wrong, and what that means.
    pub fn words(&self) -> (String, &'static str) {
        match self {
            Trouble::List(why) => (
                capitalized(why),
                "Nothing is shown of any configuration file, and none is read, until this is put right. An \
                 export needs it too. Scans and online checks keep working.",
            ),
            Trouble::Database(why) => (
                capitalized(why),
                "The snapshots of your files are in steward's database. Nothing was changed.",
            ),
        }
    }
}

/// One registered file.
#[derive(Debug, PartialEq)]
pub struct Row {
    pub entry: File,
    /// Why nothing of it is read or shown.
    pub refused: Option<String>,
    pub snapshots: Option<SnapshotFile>,
}

/// Reads what the page shows. The store is opened without `Files::store`, so looking changes nothing in it.
pub fn load(
    db: &Path,
    config: &Path,
    open: Option<&str>,
) -> std::result::Result<Registered, Trouble> {
    let list = Files::load(config).map_err(|e| Trouble::List(format!("{e:#}")))?;
    let database = |e: anyhow::Error| Trouble::Database(format!("{e:#}"));
    let store = match db.exists() && !list.list.is_empty() {
        true => Some(steward_app::open_existing(db).map_err(database)?),
        false => None,
    };
    let stored = store.as_ref().map(|s| s.snapshot_files()).transpose();
    let stored = stored.map_err(|e| database(e.into()))?.unwrap_or_default();
    let row = |f: &File| {
        let refused = list.refused(f);
        let mut of = stored.iter();
        let of = of.find(|s| f.has(&s.environment, &s.path));
        Row {
            entry: f.clone(),
            snapshots: of.filter(|_| refused.is_none()).cloned(),
            refused,
        }
    };
    let opened = open.and_then(|name| list.list.iter().find(|f| f.name == name));
    let opened = opened.map(|f| list.snapshots(store.as_ref(), f));
    Ok(Registered {
        list: list.list.iter().map(row).collect(),
        opened: opened.transpose().map_err(database)?,
    })
}

impl Registered {
    pub fn find(&self, name: &str) -> Option<&Row> {
        self.list.iter().find(|r| r.entry.name == name)
    }

    /// The files of the environments `sel` shows.
    pub fn pick(&self, sel: &Selection) -> Vec<&Row> {
        self.list.iter().filter(|r| r.shown(sel)).collect()
    }
}

impl Row {
    pub fn shown(&self, sel: &Selection) -> bool {
        match sel {
            Selection::All => true,
            Selection::Env(s) => s.eq_ignore_ascii_case(&self.entry.environment),
        }
    }

    /// `This computer, 3 snapshots, the newest from 2 days ago`.
    pub fn about(&self, env: &str, now_ms: i64) -> String {
        match (&self.refused, &self.snapshots) {
            (Some(why), _) => format!("{env}. Not read: {why}"),
            (None, None) => format!("{env}, no snapshot yet"),
            (None, Some(s)) => format!(
                "{env}, {}, the newest from {}",
                plural(s.count, "snapshot", "snapshots"),
                ago(now_ms, s.newest_ms)
            ),
        }
    }

    /// Whether it asks for a look, and how it was when it was compared. Without a comparison steward does not
    /// know whether the file changed, and says nothing about it.
    pub fn status(&self, looked: Option<&Looked>) -> (bool, &'static str) {
        match looked.map(|l| &l.state) {
            _ if self.refused.is_some() => (false, "Not read"),
            Some(State::Changed(_)) => (true, "Changed"),
            Some(State::Unchanged(s)) if files::hides_changes(s) => (false, "No visible change"),
            Some(State::Unchanged(_)) => (false, "No change"),
            Some(State::Failed(_)) => (true, "Failed"),
            Some(State::New) | None if self.snapshots.is_none() => (false, "No snapshot yet"),
            Some(State::New) | None => (false, ""),
        }
    }

    /// Its newest snapshot. The id alone is not enough: they begin at 1 again in a new database.
    fn newest(&self) -> Option<(i64, i64)> {
        self.snapshots.as_ref().map(|s| (s.newest, s.newest_ms))
    }
}

/// How a file was when steward last read it, or tried to.
#[derive(Debug)]
pub struct Known {
    pub looked: Looked,
    /// When it was read at the earliest: the work on several files can take a while.
    pub at_ms: i64,
    /// Its newest snapshot then.
    newest: Option<(i64, i64)>,
}

impl Known {
    /// `stored`: what was stored right after.
    pub fn new(looked: Looked, at_ms: i64, stored: Option<&Registered>) -> Self {
        let newest = match &looked.state {
            State::Unchanged(s) | State::Changed(s) => Some((s.id, s.taken_at_ms)),
            State::New => None,
            State::Failed(_) => stored.and_then(|r| r.find(&looked.file.name)?.newest()),
        };
        Self {
            looked,
            at_ms,
            newest,
        }
    }

    /// Whether it still says something: about this very entry, and with no other newest snapshot since.
    pub fn is_about(&self, r: &Row) -> bool {
        self.looked.file == r.entry && self.newest == r.newest()
    }
}

/// How files are after a snapshot of them was taken or tried. What a file held is in its newest snapshot then, so
/// it is no side of its own: the two newest snapshots show what the last one brought. `since_ms`: when the work began.
pub fn after(taken: &[(File, Outcome)], since_ms: i64) -> Vec<(Looked, i64)> {
    let looked = |(file, outcome): &(File, Outcome)| {
        let (state, at) = match outcome {
            Outcome::Taken(s) => (State::Unchanged(s.clone()), s.taken_at_ms),
            Outcome::Unchanged(s) => (State::Unchanged(s.clone()), since_ms),
            Outcome::Failed(why) => (State::Failed(why.clone()), since_ms),
        };
        let looked = Looked {
            file: file.clone(),
            state,
            now: None,
        };
        (looked, at)
    };
    taken.iter().map(looked).collect()
}

/// What the message at the bottom says after snapshots, or the error when one failed. `notes`: what the user has
/// to know besides.
pub fn taken_words(
    taken: &[(File, Outcome)],
    notes: &[String],
) -> std::result::Result<String, String> {
    let line = |(f, o): &(File, Outcome)| format!("{}: {}", f.name, files::outcome_text(o, utc));
    let failed: Vec<String> = taken
        .iter()
        .filter(|(_, o)| matches!(o, Outcome::Failed(_)))
        .map(line)
        .collect();
    let of = |f: fn(&Outcome) -> bool| taken.iter().filter(|(_, o)| f(o)).count();
    let done = match taken {
        [one] => line(one),
        _ => format!(
            "{} taken, {} without a change that steward can see",
            plural(
                of(|o| matches!(o, Outcome::Taken(_))),
                "snapshot",
                "snapshots"
            ),
            plural(of(|o| matches!(o, Outcome::Unchanged(_))), "file", "files")
        ),
    };
    let several = (taken.len() > 1 || failed.is_empty()).then_some(done);
    let lines = failed.iter().chain(&several);
    let ends = |l: &String| {
        if l.ends_with('.') {
            l.clone()
        } else {
            format!("{l}.")
        }
    };
    let text: Vec<String> = lines.chain(notes).map(ends).collect();
    if failed.is_empty() {
        Ok(text.join(" "))
    } else {
        Err(text.join("\n"))
    }
}

/// One side of a comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Snapshot(i64),
    /// The file as it was read last.
    File,
}

/// The two parts of an opened file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Changes,
    Text,
}

impl Part {
    pub const ALL: [Self; 2] = [Self::Changes, Self::Text];

    pub fn name(self) -> &'static str {
        match self {
            Self::Changes => "Changes",
            Self::Text => "Text",
        }
    }
}

/// What can be a side, newest first: the file when it was read, then its snapshots.
pub fn sides(snapshots: &[StoredSnapshot], read_at_ms: Option<i64>) -> Vec<(Side, String)> {
    let file = read_at_ms.map(|at| (Side::File, format!("The file, read {}", utc(at))));
    let snapshot = |s: &StoredSnapshot| {
        let label = format!("Snapshot {} of {}", s.id, utc(s.taken_at_ms));
        (Side::Snapshot(s.id), label)
    };
    file.into_iter()
        .chain(snapshots.iter().map(snapshot))
        .collect()
}

/// The two newest sides, the older one first.
pub fn newest(sides: &[(Side, String)]) -> Option<(Side, Side)> {
    match sides {
        [new, old, ..] => Some((old.0, new.0)),
        _ => None,
    }
}

/// A line of the diff or of a snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub kind: LineKind,
    /// Its number, in the new text for a line of the diff that both have.
    pub number: Option<usize>,
    pub text: String,
    /// More of it, when `text` is only a part.
    pub more: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// Where the lines below begin.
    Place,
    Line(Kind),
}

/// The most characters of a line a dialog draws.
const DIALOG: usize = 20_000;

impl Line {
    /// For a screen reader, which sees no color and no sign.
    pub fn said(&self) -> String {
        let number = self.number.map_or(String::new(), |n| format!(" {n}"));
        match self.kind {
            LineKind::Place => self.text.clone(),
            LineKind::Line(Kind::Same) => format!("Line{number}: {}", self.text),
            LineKind::Line(Kind::Removed) => format!("Removed, line{number}: {}", self.text),
            LineKind::Line(Kind::Added) => format!("Added, line{number}: {}", self.text),
        }
    }

    pub fn sign(&self) -> &'static str {
        match self.kind {
            LineKind::Line(Kind::Removed) => "-",
            LineKind::Line(Kind::Added) => "+",
            _ => "",
        }
    }
}

/// What a part of the opened file shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Shown {
    /// What is not in a line: a change of the encoding, and what nobody can tell.
    pub notes: Vec<String>,
    pub lines: Vec<Line>,
}

type Content<'a> = (&'a Format, &'a Filtered);

/// What changed from one side to the other, as `steward file diff` says it.
pub fn changes(old: Content, new: Content) -> Shown {
    let c = files::compare(old, new);
    let mut out = Shown::default();
    if c.is_empty() {
        out.notes.push("No change that steward can see.".into());
    }
    out.notes.extend(c.format.iter().map(|l| capitalized(l)));
    for h in &c.diff.hunks {
        out.lines.push(Line {
            kind: LineKind::Place,
            number: None,
            text: format!("Line {}, now {}", h.old_line, h.new_line),
            more: None,
        });
        let (mut old, mut new) = (h.old_line, h.new_line);
        for ((kind, text), (_, more)) in
            std::iter::zip(files::drawn(h, files::ROW), files::drawn(h, DIALOG))
        {
            let number = if kind == Kind::Removed { old } else { new };
            old += usize::from(kind != Kind::Added);
            new += usize::from(kind != Kind::Removed);
            out.lines.push(Line {
                kind: LineKind::Line(kind),
                number: Some(number),
                more: (more != text).then_some(more),
                text,
            });
        }
    }
    out.notes.extend(c.not_compared);
    out
}

/// A snapshot, as `steward file show` prints it.
pub fn text(s: &StoredSnapshot) -> Shown {
    let line = |(n, l): (usize, &String)| {
        let (text, more) = (files::cut(l, 0, files::ROW), files::cut(l, 0, DIALOG));
        Line {
            kind: LineKind::Line(Kind::Same),
            number: Some(n + 1),
            more: (more != text).then_some(more),
            text,
        }
    };
    let mut notes = vec![files::format_text(&s.format)];
    notes.extend(files::left_out(&s.text).map(|g| format!("{}.", capitalized(&g))));
    Shown {
        notes,
        lines: s.text.lines().iter().enumerate().map(line).collect(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

    use super::*;
    use std::path::PathBuf;

    const SECRET: &str = "hunter2";

    /// Two registered files beside the settings, the first with a secret in it.
    struct Setup {
        dir: tempfile::TempDir,
        config: PathBuf,
        db: PathBuf,
    }

    fn setup() -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let s = Setup {
            config: dir.path().join("config.json"),
            db: dir.path().join("steward.db"),
            dir,
        };
        s.write("app.conf", "a = 1\npassword = hunter2\nb = 2\nc = 3\n");
        s.write("other.conf", "x = 1\n");
        s.list(&["app.conf", "other.conf"]);
        s
    }

    impl Setup {
        fn write(&self, name: &str, text: &str) -> String {
            let path = self.dir.path().join(name);
            std::fs::write(&path, text).unwrap();
            let real = std::fs::canonicalize(path).unwrap();
            real.to_str().unwrap().replace(r"\\?\", "")
        }

        fn list(&self, names: &[&str]) {
            let env = steward_discovery::local_selector();
            let entry = |name: &&str| {
                let path = std::fs::canonicalize(self.dir.path().join(name)).unwrap();
                let path = path.to_str().unwrap().replace(r"\\?\", "");
                serde_json::json!({ "name": name, "environment": env, "path": path })
            };
            let all: Vec<_> = names.iter().map(entry).collect();
            let text = serde_json::json!({ "files": all }).to_string();
            std::fs::write(files::path(&self.config), text).unwrap();
        }

        fn load(&self, open: Option<&str>) -> Registered {
            load(&self.db, &self.config, open).unwrap()
        }

        fn run<T>(&self, work: impl Future<Output = T>) -> T {
            tokio::runtime::Runtime::new().unwrap().block_on(work)
        }

        fn snapshot(&self) -> Vec<(File, Outcome)> {
            let work = files::snapshot(&self.config, &self.db, &[], 50);
            self.run(work).unwrap().results
        }

        fn look(&self) -> Vec<Looked> {
            let done = self.run(files::look(&self.config, &self.db, &[]));
            done.unwrap().results
        }
    }

    #[test]
    fn each_file_says_what_is_known_of_it_and_no_more() {
        let s = setup();
        let r = s.load(None);
        assert_eq!(
            r.list[0].about("This computer", 0),
            "This computer, no snapshot yet"
        );
        assert_eq!(r.list[0].status(None), (false, "No snapshot yet"));
        assert!(!s.db.exists(), "looking makes no database");
        assert_eq!(s.look()[0].state, State::New);

        let taken = s.snapshot();
        let words = "2 snapshots taken, 0 files without a change that steward can see.";
        assert_eq!(taken_words(&taken, &[]).unwrap(), words);
        let r = s.load(None);
        let now = r.list[0].snapshots.as_ref().unwrap().newest_ms;
        let about = r.list[0].about("This computer", now);
        assert_eq!(about, "This computer, 1 snapshot, the newest from just now");
        // Nobody compared it, so nothing is said about a change.
        assert_eq!(r.list[0].status(None), (false, ""));
        let after = after(&taken, 7);
        // Its password can have changed.
        assert_eq!(
            r.list[0].status(Some(&after[0].0)),
            (false, "No visible change")
        );
        assert_eq!(r.list[1].status(Some(&after[1].0)), (false, "No change"));
        assert_eq!(
            after[0].0.now, None,
            "the two newest snapshots are compared then"
        );
        s.write("app.conf", "a = 2\npassword = hunter2\nb = 2\nc = 3\n");
        let looked = s.look();
        assert_eq!(r.list[0].status(Some(&looked[0])), (true, "Changed"));
        assert_eq!(r.list[1].status(Some(&looked[1])), (false, "No change"));
        std::fs::remove_file(s.dir.path().join("other.conf")).unwrap();
        assert_eq!(r.list[1].status(Some(&s.look()[1])), (true, "Failed"));
        // The one that worked and what else happened are told beside it.
        let why = taken_words(&s.snapshot(), &["Deleted 1 snapshot.".into()]).unwrap_err();
        assert!(why.starts_with("other.conf: not read: "), "{why}");
        assert!(
            why.contains("\n1 snapshot taken") && why.ends_with("\nDeleted 1 snapshot."),
            "{why}"
        );
    }

    /// A comparison made with another snapshot, or of another file of that name, says nothing any more.
    #[test]
    fn a_comparison_counts_only_for_the_newest_snapshot_of_the_same_file() {
        let s = setup();
        s.snapshot();
        let first = |s: &Setup| Known::new(s.look().remove(0), 0, Some(&s.load(None)));
        let early = first(&s);
        assert!(early.is_about(&s.load(None).list[0]));
        // Neither may count after the next snapshot: a comparison, nor a failure.
        std::fs::remove_file(s.dir.path().join("app.conf")).unwrap();
        let failed = first(&s);
        assert!(matches!(failed.looked.state, State::Failed(_)));
        assert!(failed.is_about(&s.load(None).list[0]));
        s.write("app.conf", "a = 2\n");
        s.snapshot();
        let row = &s.load(None).list[0];
        assert!(!early.is_about(row) && !failed.is_about(row));
        let mut known = first(&s);
        assert!(known.is_about(row));
        known.looked.file.path.push('x');
        assert!(!known.is_about(row));
        // The same number in a new database.
        let mut known = first(&s);
        if let Some((_, taken)) = &mut known.newest {
            *taken -= 1;
        }
        assert!(!known.is_about(row));
    }

    #[test]
    fn a_failed_snapshot_reads_the_same_on_the_page_and_in_its_message() {
        let s = setup();
        std::fs::remove_file(s.dir.path().join("app.conf")).unwrap();
        let taken = s.snapshot();
        let message = taken_words(&taken[..1], &[]).unwrap_err();
        let (looked, at) = after(&taken, 7).remove(0);
        assert_eq!(at, 7);
        let page = files::state_text(&looked.state, utc);
        assert_eq!(message, format!("app.conf: {page}."));
        assert_eq!(page, files::state_text(&s.look()[0].state, utc));
    }

    #[test]
    fn the_opened_file_shows_what_the_commands_print() {
        let s = setup();
        s.snapshot();
        let text = "z = 0\na = 1\npassword = other-hunter2\nb = 3\nc = 3\n".replace('\n', "\r\n");
        s.write("app.conf", &text);
        let looked = s.look();
        let opened = s.load(Some("app.conf")).opened.unwrap();
        let sides = sides(&opened, Some(0));
        assert_eq!(
            sides[0],
            (Side::File, "The file, read 1970-01-01 00:00 UTC".into())
        );
        assert_eq!(
            newest(&sides),
            Some((Side::Snapshot(opened[0].id), Side::File))
        );
        assert_eq!(newest(&sides[1..]), None, "one snapshot alone");

        let (format, now) = looked[0].now.as_ref().unwrap();
        let shown = changes((&opened[0].format, &opened[0].text), (format, now));
        assert_eq!(shown.notes[0], "Line ends: CRLF, were LF");
        assert!(shown.notes[1].contains("on line 3") && shown.notes[1].contains(files::NOT_KNOWN));
        let lines: Vec<String> = shown.lines.iter().map(Line::said).collect();
        let want = [
            "Line 1, now 1",
            "Added, line 1: z = 0",
            "Line 2: a = 1",
            "Line 3: password = [left out]",
            "Removed, line 3: b = 2",
            "Added, line 4: b = 3",
            "Line 5: c = 3",
        ];
        assert_eq!(lines, want);
        let whole = super::text(&opened[0]);
        assert_eq!(
            whole.notes,
            ["UTF-8, LF line ends", "Something is left out on line 2."]
        );
        assert_eq!(whole.lines.len(), 4);
        let same = changes((format, now), (format, now));
        assert_eq!(same.notes[0], "No change that steward can see.");
        for text in [
            format!("{looked:?}"),
            format!("{opened:?}"),
            format!("{shown:?}{whole:?}"),
        ] {
            assert!(!text.contains(SECRET), "{text}");
        }
    }

    #[test]
    fn the_dialog_of_a_line_that_is_cut_shows_more_of_it_and_the_change() {
        let s = setup();
        s.write("app.conf", &format!("{}end\nshort\n", "x y ".repeat(300)));
        s.snapshot();
        let opened = s.load(Some("app.conf")).opened.unwrap();
        let lines = super::text(&opened[0]).lines;
        assert!(!lines[0].text.contains("end"));
        assert!(lines[0].more.as_ref().unwrap().ends_with("end"));
        assert_eq!(lines[1].more, None);
        // A change far behind what a dialog can show at once.
        let long = |c: &str| {
            let text = format!("{}{c}{}\n", "x y ".repeat(10_000), " z".repeat(20_000));
            steward_core::config::read("/app.conf", text.as_bytes()).unwrap()
        };
        let (old, new) = (long("before"), long("after"));
        let shown = changes((&old.0, &old.1), (&new.0, &new.1));
        let more: Vec<&String> = shown.lines.iter().filter_map(|l| l.more.as_ref()).collect();
        assert!(more[0].contains("before") && more[1].contains("after"));
    }

    /// What is registered no more, or refused, is not shown, and looking changes nothing in the database.
    #[test]
    fn looking_shows_only_what_is_registered_and_writes_nothing() {
        let s = setup();
        s.snapshot();
        let before = std::fs::read(&s.db).unwrap();
        s.list(&["other.conf"]);
        let r = s.load(Some("app.conf"));
        assert!(r.opened.is_none() && r.find("app.conf").is_none());
        s.write("app.env", "TOKEN=hunter2");
        s.list(&["app.env"]);
        let r = s.load(Some("app.env"));
        assert_eq!(r.list[0].status(None), (false, "Not read"));
        assert!(
            r.list[0]
                .about("This computer", 0)
                .contains("usually hold secrets")
        );
        assert_eq!(r.opened, Some(Vec::new()));
        assert_eq!(std::fs::read(&s.db).unwrap(), before);
    }

    #[test]
    fn an_invalid_list_is_an_error_of_the_page_and_names_the_entry() {
        let s = setup();
        std::fs::write(files::path(&s.config), "{\"files\": [{}]}").unwrap();
        let Err(trouble) = load(&s.db, &s.config, None) else {
            panic!("an invalid list was accepted");
        };
        let (why, _) = trouble.words();
        assert!(
            why.contains("files.json") && why.contains("file 1"),
            "{why}"
        );
    }

    #[test]
    fn the_environment_selector_filters_the_files() {
        let s = setup();
        let r = s.load(None);
        let env = steward_discovery::local_selector();
        assert_eq!(r.pick(&Selection::All).len(), 2);
        assert_eq!(r.pick(&Selection::Env(env)).len(), 2);
        assert!(r.pick(&Selection::Env("wsl:Other".into())).is_empty());
    }
}
