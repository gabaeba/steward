//! `steward file ...`: registered configuration files and their snapshots (ADR-035).

use std::path::Path;

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use serde_json::{Value, json};
use steward_app::files::{
    self, File, Files, Looked, Outcome, Removed, State, left_out, snapshot_json,
};
use steward_app::settings::Settings;
use steward_core::config::{Filtered, Format, parts, shown};
use steward_core::linediff::Kind;
use steward_core::text::format_utc;
use steward_store::{SnapshotFile, StoredSnapshot};

use crate::output::{count, print_json};
use crate::{plural, selector};

#[derive(Subcommand)]
pub enum FileCommand {
    /// Register one configuration file. Looks at it, does not open it.
    ///
    /// A link is followed once and the real file registered. Files that usually hold secrets are
    /// refused by their name, such as .env, .npmrc and key files.
    Add {
        /// The file. For --env wsl:NAME, its path inside the distro.
        path: String,
        /// Where the file is (default: the environment steward runs in).
        #[arg(long, value_name = "host|wsl:NAME")]
        env: Option<String>,
        /// What to call it (default: the file's name without the dots at its start).
        #[arg(long)]
        name: Option<String>,
    },
    /// List the registered files and their newest snapshots. Reads none of the files.
    List,
    /// Read the named files, or all, and say which changed since their newest snapshot. Stores nothing.
    Status {
        #[arg(value_name = "NAME")]
        names: Vec<String>,
    },
    /// Take a snapshot of the named files, or of all. An unchanged file gets no new one.
    Snapshot {
        #[arg(value_name = "NAME")]
        names: Vec<String>,
    },
    /// List the snapshots of a file.
    History { name: String },
    /// Print a snapshot of a file.
    Show {
        name: String,
        /// The number `steward file history` gives it (default: the newest).
        snapshot: Option<i64>,
    },
    /// Show what changed: from a snapshot to the file as it is now, or from one snapshot to another.
    Diff {
        name: String,
        /// The number of the older side (default: the newest snapshot).
        from: Option<i64>,
        /// The number of the newer side (default: the file as it is now, which is read for this).
        to: Option<i64>,
    },
    /// Forget a file and delete its snapshots. The file is not touched.
    Remove { name: String },
    /// Print the path of the list of files and whether it exists.
    Path,
}

pub fn run(db: &Path, config: &Path, command: FileCommand, json: bool) -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    match command {
        FileCommand::Path => print_path(&files::path(config), json),
        FileCommand::Add { path, env, name } => {
            let new = File {
                name: String::new(),
                environment: selector(env),
                path,
            };
            let added = rt.block_on(files::add(config, db, name, new))?;
            print_added(&added, &files::path(config), json);
        }
        FileCommand::List => {
            let files = Files::load(config)?;
            let (store, notes) = files.store(db)?;
            tell(&notes);
            // Without their text, which `history` has.
            let stored = store.as_ref().map(|s| s.snapshot_files()).transpose()?;
            let stored = stored.unwrap_or_default();
            let of = |f: &File| stored.iter().find(|s| f.has(&s.environment, &s.path));
            let rows = files.list.iter().map(|f| (f, files.refused(f), of(f)));
            print_list(&rows.collect::<Vec<_>>(), &files, config, json);
        }
        FileCommand::Status { names } => {
            let done = rt.block_on(files::look(config, db, &names))?;
            tell(&done.notes);
            let looked = done.results;
            print_status(&looked, json);
            let failed = |l: &&Looked| matches!(l.state, State::Failed(_));
            fail(looked.iter().filter(failed).count())?;
        }
        FileCommand::Snapshot { names } => {
            let limit = Settings::load(config)?.history.snapshots_per_file;
            let done = rt.block_on(files::snapshot(config, db, &names, limit))?;
            tell(&done.notes);
            let taken = done.results;
            print_taken(&taken, json);
            let failed = |(_, o): &&(File, Outcome)| matches!(o, Outcome::Failed(_));
            fail(taken.iter().filter(failed).count())?;
        }
        FileCommand::History { name } => {
            let (f, snapshots) = snapshots(db, config, &name)?;
            print_history(&f, &snapshots, json);
        }
        FileCommand::Show { name, snapshot } => {
            let (f, snapshots) = snapshots(db, config, &name)?;
            print_snapshot(&f, pick(&f, &snapshots, snapshot)?, json);
        }
        FileCommand::Diff { name, from, to } => {
            let (f, snapshots) = snapshots(db, config, &name)?;
            let from = pick(&f, &snapshots, from)?;
            let old = side(from);
            let new = match to {
                Some(id) => side(pick(&f, &snapshots, Some(id))?),
                None => match rt.block_on(Files::load(config)?.now(&f, db)) {
                    Ok((format, text)) => (None, format, text),
                    Err(why) => bail!("{} was not read: {why}", f.name),
                },
            };
            print_diff(&f, &old, &new, json);
        }
        FileCommand::Remove { name } => {
            let removed = files::remove(config, db, &name)?;
            print_removed(&removed, &files::path(config), json);
        }
    }
    Ok(())
}

/// What the user has to know besides the answer, on standard error, so that JSON stays JSON.
fn tell(notes: &[String]) {
    for note in notes {
        eprintln!("{note}");
    }
}

fn fail(failed: usize) -> Result<()> {
    if failed > 0 {
        bail!("{} failed", plural(failed, "file", "files"));
    }
    Ok(())
}

/// The file `name` and its snapshots, newest first.
fn snapshots(db: &Path, config: &Path, name: &str) -> Result<(File, Vec<StoredSnapshot>)> {
    let files = Files::load(config)?;
    let f = files.find(name)?;
    if let Some(why) = files.refused(f) {
        bail!("nothing of {} is shown: {why}", f.name);
    }
    let (store, notes) = files.store(db)?;
    tell(&notes);
    Ok((f.clone(), files.snapshots(store.as_ref(), f)?))
}

fn pick<'a>(
    f: &File,
    snapshots: &'a [StoredSnapshot],
    id: Option<i64>,
) -> Result<&'a StoredSnapshot> {
    let name = &f.name;
    let Some(id) = id else {
        return snapshots.first().with_context(|| {
            format!("{name} has no snapshot yet; run `steward file snapshot {name}`")
        });
    };
    let found = snapshots.iter().find(|s| s.id == id);
    found.with_context(|| {
        format!("{name} has no snapshot {id}; `steward file history {name}` lists them")
    })
}

fn print_path(path: &Path, json: bool) {
    let exists = path.exists();
    if json {
        print_json(&json!({ "files": path, "exists": exists }));
    } else if exists {
        println!("{}", path.display());
    } else {
        println!("{} (does not exist; no file is registered)", path.display());
    }
}

fn print_added(f: &File, list: &Path, json: bool) {
    if json {
        print_json(&json!({ "files": list, "added": f }));
        return;
    }
    println!(
        "Registered {} ({} {}) in {}.",
        f.name,
        f.environment,
        f.path,
        list.display()
    );
    println!(
        "It was not opened yet; run `steward file snapshot {}`.",
        f.name
    );
}

fn print_removed(r: &Removed, list: &Path, json: bool) {
    let f = &r.file;
    if json {
        print_json(&json!({
            "files": list,
            "removed": f,
            "snapshots_deleted": r.snapshots,
            "erased": r.erased,
        }));
        return;
    }
    println!(
        "Removed {} ({} {}) from {}, with {}. The file was not touched.",
        f.name,
        f.environment,
        f.path,
        list.display(),
        count(r.snapshots, "snapshot")
    );
    if !r.erased {
        println!("{}", files::NOT_ERASED);
    }
}

/// A file, why nothing of it is shown, and its snapshots.
type Row<'a> = (&'a File, Option<String>, Option<&'a SnapshotFile>);

fn print_list(rows: &[Row], files: &Files, config: &Path, json: bool) {
    if json {
        let entries: Vec<Value> = rows
            .iter()
            .map(|(f, refused, snapshots)| {
                let mut v = json!(f);
                v["refused"] = json!(refused);
                v["snapshots"] = json!(snapshots.map_or(0, |s| s.count));
                v["last_snapshot"] = json!(snapshots.map(|s| format_utc(s.newest_ms)));
                v
            })
            .collect();
        print_json(&json!({
            "files": files::path(config),
            "exists": files.exists,
            "entries": entries,
        }));
        return;
    }
    if rows.is_empty() {
        println!("No file is registered. `steward file add <PATH>` registers one.");
    }
    for (f, refused, snapshots) in rows {
        println!("{}: {} {}", f.name, f.environment, f.path);
        match (refused, snapshots) {
            (Some(why), _) => println!("  refused: {why}"),
            (None, Some(last)) => println!(
                "  {}, the newest of {}",
                count(last.count, "snapshot"),
                format_utc(last.newest_ms)
            ),
            (None, None) => println!("  no snapshot yet; run `steward file snapshot {}`", f.name),
        }
    }
}

/// `32 lines; something is left out on line 3`.
fn text_of(s: &StoredSnapshot) -> String {
    let gaps = left_out(&s.text).map_or(String::new(), |g| format!("; {g}"));
    format!("{}{gaps}", count(s.text.lines().len(), "line"))
}

fn print_status(looked: &[Looked], json: bool) {
    if json {
        let results: Vec<Value> = looked
            .iter()
            .map(|l| {
                let mut v = json!(l.file);
                let (state, last) = match &l.state {
                    State::New => ("no_snapshot", None),
                    State::Unchanged(last) => ("unchanged", Some(last)),
                    State::Changed(last) => ("changed", Some(last)),
                    State::Failed(why) => {
                        v["why"] = json!(why);
                        ("failed", None)
                    }
                };
                v["state"] = json!(state);
                v["last_snapshot"] = json!(last.map(|s| format_utc(s.taken_at_ms)));
                v["left_out"] = json!(l.now.as_ref().map(|(_, text)| text.gaps()));
                v
            })
            .collect();
        print_json(&json!({ "results": results }));
        return;
    }
    if looked.is_empty() {
        println!("No file is registered; see `steward file add --help`.");
    }
    for l in looked {
        println!(
            "{}: {}",
            l.file.name,
            files::state_text(&l.state, format_utc)
        );
    }
}

fn print_taken(taken: &[(File, Outcome)], json: bool) {
    if json {
        let results: Vec<Value> = taken
            .iter()
            .map(|(f, o)| {
                let mut v = json!(f);
                let (state, s) = match o {
                    Outcome::Taken(s) => ("taken", s),
                    Outcome::Unchanged(s) => ("unchanged", s),
                    Outcome::Failed(why) => {
                        v["state"] = json!("failed");
                        v["why"] = json!(why);
                        return v;
                    }
                };
                v["state"] = json!(state);
                v["snapshot"] = json!(s.id);
                v["taken_at"] = json!(format_utc(s.taken_at_ms));
                v["left_out"] = json!(s.text.gaps());
                v
            })
            .collect();
        print_json(&json!({ "results": results }));
        return;
    }
    if taken.is_empty() {
        println!("No file is registered; see `steward file add --help`.");
    }
    for (f, o) in taken {
        println!("{}: {}", f.name, files::outcome_text(o, format_utc));
    }
}

fn print_history(f: &File, snapshots: &[StoredSnapshot], json: bool) {
    if json {
        let all: Vec<Value> = snapshots
            .iter()
            .map(|s| {
                json!({
                    "id": s.id,
                    "taken_at": format_utc(s.taken_at_ms),
                    "format": s.format,
                    "lines": s.text.lines().len(),
                    "left_out": s.text.gaps(),
                })
            })
            .collect();
        print_json(&json!({ "file": f, "snapshots": all }));
        return;
    }
    println!("{}: {} {}", f.name, f.environment, f.path);
    if snapshots.is_empty() {
        println!("  no snapshot yet; run `steward file snapshot {}`", f.name);
    }
    for s in snapshots {
        println!("  {}  {}  {}", s.id, format_utc(s.taken_at_ms), text_of(s));
    }
}

fn print_snapshot(f: &File, s: &StoredSnapshot, json: bool) {
    if json {
        print_json(&json!({ "file": f, "snapshot": snapshot_json(s) }));
        return;
    }
    println!("{}: {} {}", f.name, f.environment, f.path);
    println!(
        "Snapshot {} of {}: {}; {}",
        s.id,
        format_utc(s.taken_at_ms),
        files::format_text(&s.format),
        text_of(s)
    );
    let width = s.text.lines().len().to_string().len();
    for (n, line) in s.text.lines().iter().enumerate() {
        println!("{:>width$}  {}", n + 1, shown(line));
    }
}

/// One side of a diff: a snapshot's number and time, or the file as it is now.
type Side = (Option<(i64, i64)>, Format, Filtered);

fn side(s: &StoredSnapshot) -> Side {
    (Some((s.id, s.taken_at_ms)), s.format, s.text.clone())
}

fn print_diff(f: &File, old: &Side, new: &Side, json: bool) {
    let c = files::compare((&old.1, &old.2), (&new.1, &new.2));
    if json {
        let side = |(snapshot, format, _): &Side| match snapshot {
            Some((id, at)) => {
                json!({ "snapshot": id, "taken_at": format_utc(*at), "format": format })
            }
            None => json!({ "snapshot": null, "format": format }),
        };
        let hunks = c.diff.hunks.iter().map(|h| {
            let lines = h.lines.iter();
            let lines: Vec<Value> = lines
                .map(|(kind, l)| json!({ "kind": kind, "parts": parts(l) }))
                .collect();
            json!({ "old_line": h.old_line, "new_line": h.new_line, "lines": lines })
        });
        print_json(&json!({
            "file": f,
            "old": side(old),
            "new": side(new),
            "changed": !c.is_empty(),
            "format_changes": c.format,
            "hunks": hunks.collect::<Vec<_>>(),
            "not_known": c.diff.not_known,
            "not_compared": c.not_compared,
        }));
        return;
    }
    let side = |(snapshot, ..): &Side| match snapshot {
        Some((id, at)) => format!("snapshot {id} of {}", format_utc(*at)),
        None => "the file as it is now".into(),
    };
    println!("{}: from {} to {}", f.name, side(old), side(new));
    if c.is_empty() {
        println!("No change that steward can see.");
    }
    for line in &c.format {
        println!("{line}");
    }
    for h in &c.diff.hunks {
        println!("@@ line {}, now {} @@", h.old_line, h.new_line);
        for (kind, line) in files::drawn(h, files::ROW) {
            let sign = match kind {
                Kind::Same => ' ',
                Kind::Removed => '-',
                Kind::Added => '+',
            };
            println!("{sign}{line}");
        }
    }
    for line in &c.not_compared {
        println!("{line}");
    }
}
