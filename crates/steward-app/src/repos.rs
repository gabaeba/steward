//! Registered repositories (ADR-031): `repositories.json` beside `config.json`, parsed strictly,
//! and the last reading of each in the store. Offline; only [`add`] and [`remove`] write the file,
//! and nothing is ever written into a repository.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Deserializer, Serialize};
use steward_core::repo::{Reading, module_owner};
use steward_core::text::{clean, now_ms};
use steward_discovery::exec::{Exec, WslExec};
use steward_discovery::repo::{
    check_path, host_folder, made_without, read_host, read_wsl, wsl_folder,
};
use steward_discovery::wsl::WslDistro;
use steward_online::{Source, parse};
use steward_store::{Store, StoredReading};

use crate::authorize::check_environment;
use crate::settings::numbered;
use crate::{apply, probe_dir, running_distro};

pub const FILE_NAME: &str = "repositories.json";

/// Why nothing about a professional repository is sent, whatever may be read.
pub const NEVER_ONLINE: &str = "professional repositories are never part of an online check";

/// Why a professional repository without `read_offline` is not read.
pub const PROFESSIONAL: &str =
    "professional; \"read_offline\": true in its entry of repositories.json allows reading it";

/// `repositories.json` in the folder of the settings file at `config`.
pub fn path(config: &Path) -> PathBuf {
    config.with_file_name(FILE_NAME)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Personal,
    Professional,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Personal => "personal",
            Self::Professional => "professional",
        }
    }
}

/// One registered repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Repository {
    /// Unique in the file, without case.
    pub name: String,
    /// `host` or `wsl:<distro>`.
    pub environment: String,
    /// The folder's real path in its environment.
    pub path: String,
    /// Required: nothing decides it for the user.
    pub kind: Kind,
    /// Only for a professional one: steward may read it, offline.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_offline: bool,
    /// Only for a personal one: its projects with pnpm or with Yarn 2 or later use npm's public registry, which
    /// their lock files do not say. Without it an online check sends no name from them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub public_npm_registry: bool,
    /// Only for a personal one: its Poetry projects use PyPI, which their lock file does not say. Without it an
    /// online check sends no name from them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub public_pypi: bool,
    /// Only for a personal one: the modules its Go projects require are public, which no file of Go's says. Without
    /// it an online check sends no name of one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub public_go_modules: bool,
    /// Only for a personal one: the actions and reusable workflows its GitHub Actions workflows use are public, which no
    /// file says. Without it an online check sends no name of one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub public_github_actions: bool,
    /// Only for a personal one: npm scopes (`@me`) and owners of Go modules (`github.com/me`) whose packages are
    /// public. Without it those of its own packages count as private.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub public_scopes: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(deserialize_with = "entries")]
    repositories: Vec<Repository>,
}

fn entries<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Repository>, D::Error> {
    numbered(d, "repository")
}

impl Repository {
    /// Whether steward may look at anything in its folder. It says nothing about sending:
    /// [`Repositories::never_online`] does.
    pub fn readable(&self) -> bool {
        self.kind == Kind::Personal || self.read_offline
    }

    /// What its entry says besides the folder: `personal, public scopes @me`.
    pub fn about(&self) -> String {
        let mut out = self.kind.as_str().to_string();
        if self.read_offline {
            out.push_str(", read offline");
        }
        if self.public_npm_registry {
            out.push_str(", uses npm's public registry");
        }
        if self.public_pypi {
            out.push_str(", uses PyPI");
        }
        if self.public_go_modules {
            out.push_str(", uses public Go modules");
        }
        if self.public_github_actions {
            out.push_str(", uses public GitHub Actions");
        }
        if !self.public_scopes.is_empty() {
            out.push_str(&format!(", public scopes {}", self.public_scopes.join(" ")));
        }
        out
    }

    /// Whether its path is one of a Windows host.
    fn on_windows(&self) -> bool {
        cfg!(windows) && self.environment == "host"
    }

    /// Where its folder is, from its text alone: the environment and the parts of the path. On
    /// Windows `/mnt/d/code` of a distro is the host's `D:\code`.
    fn place(&self) -> (String, Vec<String>) {
        let environment = self.environment.to_ascii_lowercase();
        let mut parts: Vec<String> = if self.on_windows() {
            self.path.split(['/', '\\']).map(String::from).collect()
        } else {
            self.path.split('/').skip(1).map(String::from).collect()
        };
        let is_drive = |p: &String| p.len() == 1 && p.as_bytes()[0].is_ascii_alphabetic();
        if cfg!(windows)
            && environment != "host"
            && parts[0] == "mnt"
            && parts.get(1).is_some_and(is_drive)
        {
            parts.remove(0);
            parts[0].push(':');
            return ("host".into(), parts);
        }
        (environment, parts)
    }

    /// Whether both entries mean the same folder. A Windows path has no case, and nowhere has one
    /// that steward may not look at, or that would make a personal folder of a professional one: it can be
    /// written otherwise than on the disk.
    fn same_place(&self, other: &Repository) -> bool {
        let (mine, theirs) = (self.place(), other.place());
        let no_case = cfg!(windows) && mine.0 == "host"
            || self.kind != other.kind
            || self.readable() != other.readable();
        let same =
            |a: &String, b: &String| a == b || no_case && a.to_lowercase() == b.to_lowercase();
        mine.0 == theirs.0
            && mine.1.len() == theirs.1.len()
            && mine.1.iter().zip(&theirs.1).all(|(a, b)| same(a, b))
    }

    /// The path of its folder below the one of `outer`, written with `/`. Without case everywhere: a
    /// folder steward may not look at can be written otherwise than on the disk.
    fn below(&self, outer: &Repository) -> Option<String> {
        let (mine, theirs) = (self.place(), outer.place());
        let above = mine.1.get(..theirs.1.len())?;
        let inside = mine.0 == theirs.0
            && mine.1.len() > theirs.1.len()
            && std::iter::zip(above, &theirs.1).all(|(a, b)| a.to_lowercase() == b.to_lowercase());
        inside.then(|| mine.1[theirs.1.len()..].join("/"))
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
        check_path(&self.path, self.on_windows()).map_err(anyhow::Error::msg)?;
        if self.read_offline && self.kind == Kind::Personal {
            bail!("read_offline is only for a professional repository; a personal one is read");
        }
        if self.kind == Kind::Professional
            && (self.public_npm_registry
                || self.public_pypi
                || self.public_go_modules
                || self.public_github_actions
                || !self.public_scopes.is_empty())
        {
            bail!(
                "public_npm_registry, public_pypi, public_go_modules, public_github_actions and \
                 public_scopes are only for a personal repository; nothing about a professional one is ever sent"
            );
        }
        for (n, s) in self.public_scopes.iter().enumerate() {
            if !valid_scope(s) {
                bail!(
                    "public_scopes must name npm scopes such as \"@me\", or owners of Go modules such as \
                     \"github.com/me\" or, on a host that is not shared, \"go.example.com\", not {s:?}"
                );
            }
            if self.public_scopes[..n]
                .iter()
                .any(|o| o.eq_ignore_ascii_case(s))
            {
                bail!("public_scopes names {s} twice");
            }
        }
        Ok(())
    }

    /// Whether its entry says that this owner of its own packages, an npm scope for example, is public.
    pub(crate) fn frees(&self, scope: &str) -> bool {
        self.public_scopes
            .iter()
            .any(|s| s.eq_ignore_ascii_case(scope))
    }

    /// The first entry of `others` it cannot stand beside, by its number, and why.
    fn conflict(&self, others: &[Repository]) -> Option<String> {
        others.iter().enumerate().find_map(|(i, o)| {
            if o.name.eq_ignore_ascii_case(&self.name) {
                Some(format!("name {} is also repository {}", self.name, i + 1))
            } else if !o.same_place(self) {
                None
            } else if o.environment.eq_ignore_ascii_case(&self.environment) {
                Some(format!(
                    "its folder is also repository {} ({})",
                    i + 1,
                    o.name
                ))
            } else if o.kind != self.kind {
                Some(format!(
                    "its folder is also repository {} ({}), and one of the two is professional",
                    i + 1,
                    o.name
                ))
            } else if o.readable() != self.readable() {
                Some(format!(
                    "its folder is also repository {} ({}), and only one of the two may be read",
                    i + 1,
                    o.name
                ))
            } else {
                None
            }
        })
    }
}

fn valid_scope(scope: &str) -> bool {
    let Some(name) = scope.strip_prefix('@') else {
        // As a module's owner is worked out, or it would free nothing. A shared host alone is nobody's.
        return module_owner(&format!("{scope}/x")) == Some(scope)
            && parse::package_url(Source::GoProxy, scope).is_some();
    };
    (1..=200).contains(&name.len())
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.~".contains(&b))
}

pub(crate) fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && !name.starts_with(['-', '.'])
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Repositories {
    pub list: Vec<Repository>,
    /// False: no file, so nothing is registered.
    pub exists: bool,
}

impl Repositories {
    /// Reads the file at `path`. A missing file means none; anything the format does not have, or
    /// a value it does not allow, is an error naming the file and the entry: an ignored field
    /// could turn a professional repository into a personal one.
    pub fn load(path: &Path) -> Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => {
                return Err(e)
                    .with_context(|| format!("reading repository file {}", path.display()));
            }
        };
        let invalid = || format!("invalid repository file {}", path.display());
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let file: File = serde_json::from_str(text).with_context(invalid)?;
        let list = file.repositories;
        for (n, r) in list.iter().enumerate() {
            r.validate()
                .and_then(|()| match r.conflict(&list[..n]) {
                    Some(why) => bail!(why),
                    None => Ok(()),
                })
                .with_context(|| format!("repository {}", n + 1))
                .with_context(invalid)?;
        }
        Ok(Self { list, exists: true })
    }

    /// The folders below the one of `r` that are not a part of it: those that may not be read, and, when
    /// `r` is personal, every professional one: its packages could be sent as the personal one's.
    fn withheld(&self, r: &Repository) -> Vec<String> {
        let other_kind = |o: &Repository| r.kind == Kind::Personal && o.kind != r.kind;
        let apart = self.list.iter().filter(|o| !o.readable() || other_kind(o));
        apart.filter_map(|o| o.below(r)).collect()
    }

    /// Why nothing about `r` may be sent, however much of it may be read. Only a personal repository can
    /// be part of an online check, and none whose folder is part of a professional one.
    pub(crate) fn never_online(&self, r: &Repository) -> Option<String> {
        if r.kind != Kind::Personal {
            return Some(NEVER_ONLINE.into());
        }
        let around = self
            .list
            .iter()
            .find(|o| o.kind == Kind::Professional && (r.same_place(o) || r.below(o).is_some()))?;
        Some(format!(
            "its folder is inside the professional repository {}",
            around.name
        ))
    }

    /// Whether a stored reading may be kept and shown: an entry with its path may be read, and it was
    /// made without the folders in it that may not be.
    pub(crate) fn allows(&self, s: &StoredReading) -> bool {
        self.list.iter().any(|r| {
            r.readable()
                && r.environment == s.environment
                && r.path == s.path
                && made_without(&s.reading, &self.withheld(r))
        })
    }

    /// The stored reading of the entry `r`, when it may be shown ([`Repositories::allows`]). So one that may
    /// not is also kept from whoever opened the store without [`store`], which deletes it.
    pub fn last(&self, store: Option<&Store>, r: &Repository) -> Result<Option<StoredReading>> {
        let Some(store) = store.filter(|_| r.readable()) else {
            return Ok(None);
        };
        let stored = store.reading(&r.environment, &r.path)?;
        Ok(stored.filter(|s| self.allows(s)))
    }

    /// The repository steward may not read that the file at `path` is inside of.
    pub(crate) fn closed_around(&self, environment: &str, path: &str) -> Option<&Repository> {
        let file = Repository {
            name: String::new(),
            environment: environment.into(),
            path: path.into(),
            kind: Kind::Personal,
            read_offline: false,
            public_npm_registry: false,
            public_pypi: false,
            public_go_modules: false,
            public_github_actions: false,
            public_scopes: Vec::new(),
        };
        let mut closed = self.list.iter().filter(|r| !r.readable());
        closed.find(|r| file.below(r).is_some())
    }

    pub fn find(&self, name: &str) -> Result<&Repository> {
        self.list
            .iter()
            .find(|r| r.name.eq_ignore_ascii_case(name))
            .with_context(|| format!("no repository {name:?}; see `steward repo list`"))
    }

    fn save(&self, path: &Path) -> Result<()> {
        /// Keeps the order of an entry's fields.
        #[derive(Serialize)]
        struct Saved<'a> {
            repositories: &'a [Repository],
        }
        let mut text = serde_json::to_string_pretty(&Saved {
            repositories: &self.list,
        })?;
        text.push('\n');
        crate::settings::write_atomic(path, &text)
    }
}

/// Registers a folder in the file at `file`, which must be valid or missing. The folder of one
/// steward may read is checked and its real path stored; of another only the text is looked at.
/// No file in it is read either way. Without a `name` it gets the folder's; the one in `r` is not used.
pub async fn add(
    file: &Path,
    db: &Path,
    name: Option<String>,
    mut r: Repository,
) -> Result<Repository> {
    // An invalid file is refused before anything is looked at.
    Repositories::load(file)?;
    check_environment(&r.environment)?;
    let path = std::mem::take(&mut r.path);
    r.path = without_end(&path).to_string();
    let local = r
        .environment
        .eq_ignore_ascii_case(&steward_discovery::local_selector());
    if local {
        r.path = absolute(&path)?;
    }
    if !r.readable() {
        // Nothing of it is looked at, not even whether it exists.
    } else if local {
        r.path = host_folder(&r.path).map_err(|e| anyhow::anyhow!(clean(&e)))?;
    } else {
        let listed = distros(&r.environment, db).await?;
        let d = reachable(&r.environment, listed).map_err(anyhow::Error::msg)?;
        let exec = WslExec::new(&d.name, probe_dir(db)?);
        r.path = wsl_folder(&exec, &r.path)
            .await
            .map_err(|e| anyhow::anyhow!(clean(&e)))?;
        r.environment = format!("wsl:{}", d.name);
    }
    let folder = r.path.rsplit(['/', '\\']).next().unwrap_or_default();
    r.name = match name {
        Some(n) => n,
        None if valid_name(folder) => folder.to_string(),
        None => bail!("the folder's name {folder:?} cannot be the repository's; pass --name"),
    };
    r.validate()?;
    // Again: looking at the folder can take seconds, and the file can have changed since.
    let mut repos = Repositories::load(file)?;
    if let Some(why) = r.conflict(&repos.list) {
        bail!("{why} in {}", file.display());
    }
    repos.list.push(r.clone());
    repos.save(file)?;
    Ok(r)
}

/// A path of the environment steward runs in made absolute, as text; the disk is not asked about it.
pub(crate) fn absolute(path: &str) -> Result<String> {
    let absolute = std::path::absolute(without_end(path))
        .with_context(|| format!("{path:?} cannot be made an absolute path"))?;
    let absolute = absolute.to_str().context("the path is not in Unicode")?;
    let absolute = without_end(absolute).to_string();
    // Before anything is looked at: opening a distro's share would start the distro.
    if absolute.starts_with(r"\\") {
        check_path(&absolute, cfg!(windows)).map_err(anyhow::Error::msg)?;
    }
    Ok(absolute)
}

/// Without the separators a completed path ends with, except where they are all of it.
fn without_end(path: &str) -> &str {
    let ends: &[char] = if cfg!(windows) { &['/', '\\'] } else { &['/'] };
    match path.trim_end_matches(ends) {
        "" => path,
        drive if drive.ends_with(':') => path,
        p => p,
    }
}

/// Removes the entry `name` from the file at `file`, which must be valid, and what is stored of
/// it when there is a database.
pub fn remove(file: &Path, db: &Path, name: &str) -> Result<Repository> {
    let mut repos = Repositories::load(file)?;
    let gone = repos.find(name)?.clone();
    repos.list.retain(|r| *r != gone);
    repos.save(file)?;
    store(&repos, db)?;
    Ok(gone)
}

/// Opens the database, when there is one, and deletes every reading no entry allows any more: the
/// repository was removed, moved, or it or a folder in it may not be read now.
pub fn store(repos: &Repositories, db: &Path) -> Result<Option<Store>> {
    if !db.exists() {
        return Ok(None);
    }
    open(repos, db).map(Some)
}

fn open(repos: &Repositories, db: &Path) -> Result<Store> {
    let store = Store::open(db).with_context(|| format!("opening {}", db.display()))?;
    for s in store.readings()? {
        if !repos.allows(&s) {
            store.delete_reading(&s.environment, &s.path)?;
        }
    }
    Ok(store)
}

/// What reading one repository came to.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Read(StoredReading),
    /// Professional without `read_offline`: nothing in it was looked at.
    NotAllowed,
    Failed(String),
}

/// Reads the named repositories, or all, and stores each reading in place of the last one. One
/// that cannot be read does not stop the others. Creates the database when it reads something.
pub async fn scan(file: &Path, db: &Path, names: &[String]) -> Result<Vec<(Repository, Outcome)>> {
    let repos = Repositories::load(file)?;
    let mut chosen: Vec<&Repository> = Vec::new();
    for name in names {
        let r = repos.find(name)?;
        if !chosen.contains(&r) {
            chosen.push(r);
        }
    }
    if names.is_empty() {
        chosen.extend(&repos.list);
    }
    let mut stored = store(&repos, db)?;
    let mut out = Vec::new();
    for r in chosen {
        let outcome = if !r.readable() {
            Outcome::NotAllowed
        } else {
            match read(r, &repos.withheld(r), db).await {
                Err(why) => Outcome::Failed(clean(&why)),
                Ok(reading) => {
                    let s = StoredReading {
                        environment: r.environment.clone(),
                        path: r.path.clone(),
                        read_at_ms: now_ms(),
                        reading,
                    };
                    if stored.is_none() {
                        stored = Some(open(&repos, db)?);
                    }
                    if let Some(store) = &stored {
                        store.save_reading(&s)?;
                    }
                    Outcome::Read(s)
                }
            }
        };
        out.push((r.clone(), outcome));
    }
    Ok(out)
}

/// Reads one repository where steward runs, or from Windows in a running WSL distro, without the
/// folders `withheld` below it.
async fn read(r: &Repository, withheld: &[String], db: &Path) -> Result<Reading, String> {
    if !r.readable() {
        return Err(PROFESSIONAL.into());
    }
    if r.environment
        .eq_ignore_ascii_case(&steward_discovery::local_selector())
    {
        return read_host(&r.path, withheld);
    }
    let listed = distros(&r.environment, db)
        .await
        .map_err(|e| format!("{e:#}"))?;
    let cwd = probe_dir(db).map_err(|e| format!("{e:#}"))?;
    read_in_distro(r, withheld, listed, |d| WslExec::new(&d.name, cwd)).await
}

/// The host's list of WSL distros read right now, when steward can look into `environment` from
/// where it runs.
pub(crate) async fn distros(environment: &str, db: &Path) -> Result<Option<Vec<WslDistro>>> {
    if !cfg!(windows) {
        bail!(
            "steward can look only into {} from here, not {environment}",
            steward_discovery::local_selector()
        );
    }
    Ok(apply::wsl_distros(probe_dir(db)?).await)
}

/// The distro of `environment`, only when the list says it is running: `wsl.exe` would start a
/// stopped one. Docker Desktop's are never touched.
pub(crate) fn reachable(
    environment: &str,
    listed: Option<Vec<WslDistro>>,
) -> Result<WslDistro, String> {
    let name = environment.strip_prefix("wsl:").unwrap_or(environment);
    let d = running_distro(name, listed).map_err(|e| e.replacen("not scanned: ", "", 1))?;
    if d.docker_desktop() {
        return Err("Docker Desktop's distros are never touched".into());
    }
    Ok(d)
}

async fn read_in_distro<E: Exec>(
    r: &Repository,
    withheld: &[String],
    listed: Option<Vec<WslDistro>>,
    exec: impl FnOnce(&WslDistro) -> E,
) -> Result<Reading, String> {
    let d = reachable(&r.environment, listed)?;
    read_wsl(&exec(&d), &r.path, withheld).await
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

    use super::*;
    use steward_discovery::exec::{CommandOutput, ExecError};

    const CODE: &str = if cfg!(windows) { r"D:\\code" } else { "/code" };

    /// The registration file in a temporary folder, with a repository beside it that uses `serde`.
    struct Setup {
        dir: tempfile::TempDir,
        file: PathBuf,
        db: PathBuf,
        repo: String,
    }

    fn setup() -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("x");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(
            repo.join("Cargo.toml"),
            "[package]\nname = \"x\"\n[dependencies]\nserde = \"1\"\n",
        )
        .unwrap();
        Setup {
            file: path(&dir.path().join("config.json")),
            db: dir.path().join("steward.db"),
            repo: host_folder(repo.to_str().unwrap()).unwrap(),
            dir,
        }
    }

    impl Setup {
        async fn add(
            &self,
            name: &str,
            path: &str,
            kind: Kind,
            offline: bool,
        ) -> Result<Repository> {
            let env = steward_discovery::local_selector();
            let mut r = entry("", &env, path, kind);
            r.read_offline = offline;
            add(&self.file, &self.db, Some(name.into()), r).await
        }

        /// Writes one entry for the repository by hand.
        fn write(&self, name: &str, path: &str, rest: &str) {
            let env = steward_discovery::local_selector();
            let path = serde_json::to_string(path).unwrap();
            let text = format!(
                r#"{{"repositories": [{{"name": "{name}", "environment": "{env}", "path": {path}, {rest}}}]}}"#
            );
            std::fs::write(&self.file, text).unwrap();
        }

        fn readings(&self) -> usize {
            Store::open(&self.db).unwrap().readings().unwrap().len()
        }

        async fn scan(&self) -> Outcome {
            let mut all = scan(&self.file, &self.db, &[]).await.unwrap();
            assert_eq!(all.len(), 1);
            all.remove(0).1
        }
    }

    #[test]
    fn the_file_is_parsed_strictly_and_errors_name_it_and_the_entry() {
        let dir = tempfile::tempdir().unwrap();
        let file = path(&dir.path().join("config.json"));
        assert_eq!(Repositories::load(&file).unwrap(), Repositories::default());
        let good = format!(
            r#"{{"name": "a", "environment": "host", "path": "{CODE}", "kind": "personal"}}"#
        );
        let client = r#"{"name": "client", "environment": "wsl:Ubuntu-26.04",
            "path": "/home/user/client", "kind": "professional", "read_offline": true}"#;
        let write = |entries: &str| {
            std::fs::write(&file, format!("\u{feff}{{\"repositories\": [{entries}]}}")).unwrap();
        };
        write(&format!("{good}, {client}"));
        let list = Repositories::load(&file).unwrap().list;
        assert_eq!(
            (list[0].kind, list[0].read_offline),
            (Kind::Personal, false)
        );
        assert_eq!(
            (list[1].kind, list[1].read_offline),
            (Kind::Professional, true)
        );

        let with = |from: &str, to: &str| {
            assert!(client.contains(from), "{from}");
            client.replace(from, to)
        };
        // Another personal one, with more in it.
        let other = |more: &str| {
            let (name, path) = (good.replace("\"a\"", "\"b\""), format!("{CODE}2"));
            let entry = name.replace(CODE, &path);
            format!("{}{more}}}", entry.trim_end_matches('}'))
        };
        write(&format!(
            "{good}, {}",
            other(
                r#", "public_npm_registry": true, "public_go_modules": true, "public_pypi": true,
                    "public_github_actions": true, "public_scopes": ["@me", "@my.org-1", "github.com/me", "go.me.example"]"#
            )
        ));
        let list = Repositories::load(&file).unwrap().list;
        assert!(!list[0].public_npm_registry && list[0].public_scopes.is_empty());
        assert!(!list[0].public_go_modules && list[1].public_go_modules);
        assert!(!list[0].public_pypi && list[1].public_pypi);
        assert!(!list[0].public_github_actions && list[1].public_github_actions);
        assert!(list[1].public_npm_registry && list[1].frees("@Me") && !list[1].frees("@my"));
        assert!(list[1].frees("github.com/Me") && !list[1].frees("github.com/m"));

        for (entry, says) in [
            (
                with(r#""kind": "professional","#, ""),
                "missing field `kind`",
            ),
            (
                with(r#""kind": "professional""#, r#""kind": "work""#),
                "unknown variant `work`",
            ),
            (
                with(r#""kind": "professional""#, r#""kind": "personal""#),
                "read_offline is only for",
            ),
            (
                with(
                    r#""kind": "professional""#,
                    r#""kind": "professional", "kind": "personal""#,
                ),
                "duplicate field `kind`",
            ),
            (
                with("read_offline", "read_ofline"),
                "unknown field `read_ofline`",
            ),
            (
                with(r#""read_offline": true"#, r#""read_offline": "yes""#),
                "expected a boolean",
            ),
            (with(r#""name": "client","#, ""), "missing field `name`"),
            (
                with(r#""read_offline": true"#, r#""public_npm_registry": true"#),
                "only for a personal repository",
            ),
            (
                with(r#""read_offline": true"#, r#""public_scopes": ["@me"]"#),
                "only for a personal repository",
            ),
            (
                with(r#""read_offline": true"#, r#""public_go_modules": true"#),
                "only for a personal repository",
            ),
            (
                with(r#""read_offline": true"#, r#""public_pypi": true"#),
                "only for a personal repository",
            ),
            (
                other(r#", "public_npm_registry": "true""#),
                "expected a boolean",
            ),
            (
                other(r#", "public_npm_registry": false, "public_npm_registry": true"#),
                "duplicate field `public_npm_registry`",
            ),
            (
                other(r#", "public_npm_registries": true"#),
                "unknown field `public_npm_registries`",
            ),
            (other(r#", "public_scopes": "@me""#), "expected a sequence"),
            (other(r#", "public_scopes": ["me"]"#), "npm scopes such as"),
            (
                other(r#", "public_scopes": ["@me/x"]"#),
                "npm scopes such as",
            ),
            (other(r#", "public_scopes": ["@*"]"#), "npm scopes such as"),
            (other(r#", "public_scopes": ["@"]"#), "npm scopes such as"),
            // None of these is what the owner of a module can be.
            (
                other(r#", "public_scopes": ["github.com"]"#),
                "npm scopes such as",
            ),
            (
                other(r#", "public_scopes": ["github.com/me/x"]"#),
                "npm scopes such as",
            ),
            (
                other(r#", "public_scopes": ["go.me.example/x"]"#),
                "npm scopes such as",
            ),
            (
                other(r#", "public_scopes": ["github.com/"]"#),
                "npm scopes such as",
            ),
            (
                other(r#", "public_scopes": ["@me", "@Me"]"#),
                "names @Me twice",
            ),
            (with("\"client\"", "\"\""), "name must be"),
            (with("\"client\"", "\"-x\""), "name must be"),
            (with("\"client\"", "\".x\""), "name must be"),
            (with("\"client\"", "\"a b\""), "name must be"),
            (
                with("\"client\"", &format!("\"{}\"", "x".repeat(65))),
                "name must be",
            ),
            (with("\"client\"", "\"A\""), "is also repository 1"),
            (with("wsl:Ubuntu-26.04", "wsl:a b"), "environment must be"),
            (with("wsl:Ubuntu-26.04", "WSL"), "environment must be"),
            (
                with("wsl:Ubuntu-26.04", "wsl:docker-desktop"),
                "never touched",
            ),
            (
                with("wsl:Ubuntu-26.04", "wsl:Docker-Desktop-data"),
                "never touched",
            ),
            (with("/home/user/client", "client"), "must be absolute"),
            (with("/home/user/client", "/home/user/../x"), "part \"..\""),
            (with("/home/user/client", "/"), "whole drive or file system"),
            (with("/home/user/client", "/a\\u0000b"), "control character"),
            (with("/home/user/client", "/a\\u202eb"), "control character"),
            (
                good.replace("\"a\"", "\"b\""),
                "its folder is also repository 1 (a)",
            ),
        ] {
            write(&format!("{good}, {entry}"));
            let e = format!("{:#}", Repositories::load(&file).unwrap_err());
            assert!(
                e.contains(&file.display().to_string()) && e.contains("repository 2"),
                "{e}"
            );
            assert!(e.contains(says), "{entry}: {e}");
        }
        for (text, says) in [
            ("{not json", "invalid repository file"),
            ("{}", "missing field `repositories`"),
            (
                "{\"repositories\": [], \"extra\": 1}",
                "unknown field `extra`",
            ),
        ] {
            std::fs::write(&file, text).unwrap();
            let e = format!("{:#}", Repositories::load(&file).unwrap_err());
            assert!(
                e.contains(&file.display().to_string()) && e.contains(says),
                "{e}"
            );
        }
    }

    #[tokio::test]
    async fn add_checks_the_folder_only_when_it_may_be_read() {
        let s = setup();
        // Resolved, and named after its folder.
        let env = steward_discovery::local_selector();
        let given = format!("{}{sep}.{sep}", s.repo, sep = std::path::MAIN_SEPARATOR);
        let r = entry("", &env, &given, Kind::Personal);
        let added = add(&s.file, &s.db, None, r).await.unwrap();
        assert_eq!((added.name.as_str(), &added.path), ("x", &s.repo));
        assert_eq!(Repositories::load(&s.file).unwrap().list, [added]);

        let plain = s.dir.path().join("plain");
        std::fs::create_dir(&plain).unwrap();
        let plain = plain.to_str().unwrap();
        let gone = s.dir.path().join("gone");
        let gone = gone.to_str().unwrap();
        for (path, kind, offline, says) in [
            (plain, Kind::Personal, false, "no .git"),
            (plain, Kind::Professional, true, "no .git"),
            (gone, Kind::Personal, false, "cannot be read"),
            (gone, Kind::Personal, true, "cannot be read"),
        ] {
            let e = s.add("y", path, kind, offline).await.unwrap_err();
            assert!(format!("{e:#}").contains(says), "{path}: {e:#}");
        }
        // Professional: whether it exists is not even asked.
        let added = s.add("y", gone, Kind::Professional, false).await.unwrap();
        assert!(!added.readable());
        // Nor is anything asked about its distro.
        let env = "wsl:steward-no-such-distro";
        let r = entry("", env, "/home/user/client", Kind::Professional);
        let added = add(&s.file, &s.db, None, r).await;
        assert_eq!(added.unwrap().name, "client");

        let e = s
            .add("X", gone, Kind::Professional, false)
            .await
            .unwrap_err();
        assert!(e.to_string().contains("is also repository 1"), "{e}");
        let e = s
            .add("z", &s.repo, Kind::Personal, false)
            .await
            .unwrap_err();
        assert!(
            e.to_string().contains("its folder is also repository 1"),
            "{e}"
        );
        assert_eq!(Repositories::load(&s.file).unwrap().list.len(), 3);
        assert!(!s.db.exists());
    }

    /// Opening a distro's share from Windows would start the distro, so these stop on their text.
    #[cfg(windows)]
    #[tokio::test]
    async fn add_refuses_a_network_path_before_it_looks_at_it() {
        let s = setup();
        for (path, says) in [
            (
                r"\\wsl.localhost\steward-no-such-distro\x",
                "--env wsl:<distro>",
            ),
            (r"\\wsl$\steward-no-such-distro\x", "--env wsl:<distro>"),
            (
                r"//wsl.localhost/steward-no-such-distro/x",
                "--env wsl:<distro>",
            ),
            (r"\\steward.invalid\share\x", "local drive"),
            (r"\\?\C:\x", "local drive"),
        ] {
            for kind in [Kind::Personal, Kind::Professional] {
                let e = s.add("y", path, kind, false).await.unwrap_err();
                assert!(e.to_string().contains(says), "{path}: {e}");
            }
        }
    }

    #[tokio::test]
    async fn an_invalid_file_is_never_rewritten() {
        let s = setup();
        let broken = r#"{"repositories": [{"name": "x"}]}"#;
        std::fs::write(&s.file, broken).unwrap();
        assert!(s.add("y", &s.repo, Kind::Personal, false).await.is_err());
        assert!(remove(&s.file, &s.db, "x").is_err());
        assert!(scan(&s.file, &s.db, &[]).await.is_err());
        assert_eq!(std::fs::read_to_string(&s.file).unwrap(), broken);
    }

    /// The repository exists and could be read: only the entry stops it.
    #[tokio::test]
    async fn a_professional_repository_is_not_read_without_read_offline() {
        let s = setup();
        s.write("x", &s.repo, r#""kind": "professional""#);
        assert_eq!(s.scan().await, Outcome::NotAllowed);
        assert!(!s.db.exists(), "nothing to store");
        let r = Repositories::load(&s.file).unwrap().list.remove(0);
        assert!(
            read(&r, &[], &s.db)
                .await
                .unwrap_err()
                .starts_with("professional")
        );

        s.write(
            "x",
            &s.repo,
            r#""kind": "professional", "read_offline": true"#,
        );
        let Outcome::Read(stored) = s.scan().await else {
            panic!("allowed now")
        };
        assert_eq!(stored.reading.projects[0].packages[0].name, "serde");
    }

    #[tokio::test]
    async fn a_reading_goes_when_no_entry_allows_it_any_more() {
        let s = setup();
        let elsewhere = s.dir.path().join("y").to_str().unwrap().to_string();
        for (path, rest) in [
            (&s.repo, r#""kind": "professional""#),
            (&elsewhere, r#""kind": "personal""#),
        ] {
            s.write("x", &s.repo, r#""kind": "personal""#);
            assert!(matches!(s.scan().await, Outcome::Read(_)));
            let repos = Repositories::load(&s.file).unwrap();
            let stored = store(&repos, &s.db).unwrap();
            let last_read = repos.last(stored.as_ref(), &repos.list[0]).unwrap();
            assert!(last_read.is_some(), "an allowed one stays");

            s.write("x", path, rest);
            store(&Repositories::load(&s.file).unwrap(), &s.db).unwrap();
            assert_eq!(s.readings(), 0, "{path} {rest}");
        }
        s.write("x", &s.repo, r#""kind": "personal""#);
        assert!(matches!(s.scan().await, Outcome::Read(_)));
        assert_eq!(remove(&s.file, &s.db, "X").unwrap().name, "x");
        assert_eq!(s.readings(), 0);
        assert!(Repositories::load(&s.file).unwrap().list.is_empty());
        assert!(Path::new(&s.repo).join("Cargo.toml").exists());
    }

    #[tokio::test]
    async fn one_that_cannot_be_read_does_not_stop_the_others() {
        let s = setup();
        s.add("x", &s.repo, Kind::Personal, false).await.unwrap();
        let mut repos = Repositories::load(&s.file).unwrap();
        repos.list.insert(
            0,
            Repository {
                name: "gone".into(),
                path: format!("{}-gone", s.repo),
                ..repos.list[0].clone()
            },
        );
        repos.save(&s.file).unwrap();
        let all = scan(&s.file, &s.db, &[]).await.unwrap();
        assert!(matches!(&all[0].1, Outcome::Failed(why) if why.contains("cannot be read")));
        assert!(matches!(&all[1].1, Outcome::Read(_)));
        let one = scan(&s.file, &s.db, &["X".into(), "x".into()])
            .await
            .unwrap();
        assert_eq!(one.len(), 1);
        let e = scan(&s.file, &s.db, &["nope".into()]).await.unwrap_err();
        assert!(e.to_string().contains("no repository \"nope\""), "{e}");
    }

    fn entry(name: &str, environment: &str, path: &str, kind: Kind) -> Repository {
        Repository {
            name: name.into(),
            environment: environment.into(),
            path: path.into(),
            kind,
            read_offline: false,
            public_npm_registry: false,
            public_pypi: false,
            public_go_modules: false,
            public_github_actions: false,
            public_scopes: Vec::new(),
        }
    }

    /// The folder of a professional one inside a personal one has no `.git` of its own, and is
    /// written in other case than on the disk. Read as a part of the personal one, its packages could be
    /// sent, so it stays apart also when it may be read by itself.
    #[tokio::test]
    async fn a_professional_folder_inside_a_personal_repository_is_no_part_of_it() {
        let s = setup();
        for (folder, uses) in [
            ("client", "marker"),
            ("clients", "shown"),
            ("a/work", "marker"),
        ] {
            let dir = Path::new(&s.repo).join(folder);
            std::fs::create_dir_all(&dir).unwrap();
            let text = format!("{{\"dependencies\": {{\"{uses}\": \"1\"}}}}");
            std::fs::write(dir.join("package.json"), text).unwrap();
        }
        s.add("mono", &s.repo, Kind::Personal, false).await.unwrap();
        let Outcome::Read(all) = s.scan().await else {
            panic!("read")
        };
        assert_eq!(all.reading.projects.len(), 4, "nothing says otherwise yet");

        let below = |name: &str| Path::new(&s.repo).join(name).to_str().unwrap().to_string();
        for (name, path) in [("one", below("Client")), ("two", below("a/work"))] {
            s.add(name, &path, Kind::Professional, false).await.unwrap();
        }
        // The reading from before has what the folders use.
        let repos = Repositories::load(&s.file).unwrap();
        // Nobody gets it, however the store was opened.
        let opened = Store::open(&s.db).unwrap();
        assert_eq!(repos.last(Some(&opened), &repos.list[0]).unwrap(), None);
        assert_eq!(s.readings(), 1, "looking deletes nothing");
        store(&repos, &s.db).unwrap();
        assert_eq!(s.readings(), 0);

        let all = scan(&s.file, &s.db, &[]).await.unwrap();
        let Outcome::Read(stored) = &all[0].1 else {
            panic!("the rest is read: {:?}", all[0].1)
        };
        let json = serde_json::to_string(&stored.reading).unwrap();
        assert!(json.contains("shown") && !json.contains("marker"), "{json}");
        let left: Vec<(&str, &str)> = stored
            .reading
            .left_out
            .iter()
            .map(|l| (l.file.as_str(), l.why.as_str()))
            .collect();
        let why = "registered as professional, not read";
        assert_eq!(left, [("Client", why), ("a/work", why)]);
        store(&repos, &s.db).unwrap();
        assert_eq!(s.readings(), 1, "the new one may stay");

        let mut repos = repos;
        repos.list[1].read_offline = true;
        assert_eq!(repos.withheld(&repos.list[0]), ["Client", "a/work"]);
        // Inside a professional one nothing can be sent either way.
        repos.list[0].kind = Kind::Professional;
        repos.list[0].read_offline = true;
        assert_eq!(repos.withheld(&repos.list[0]), ["a/work"]);
    }

    /// On Windows a distro sees the host's drives under `/mnt`.
    #[test]
    fn one_folder_seen_from_two_environments() {
        use Kind::{Personal, Professional};
        let list = |entries: &[Repository]| Repositories {
            list: entries.to_vec(),
            exists: true,
        };
        let mono = entry("mono", "wsl:Work", "/home/user/mono", Personal);
        let client = entry(
            "client",
            "wsl:work",
            "/home/user/mono/b/Client",
            Professional,
        );
        let other = entry("other", "wsl:Else", "/home/user/mono/b", Professional);
        let beside = entry("beside", "wsl:Work", "/home/user/monorail", Professional);
        let all = list(&[mono.clone(), client, other, beside]);
        assert_eq!(all.withheld(&mono), ["b/Client"]);
        assert!(all.withheld(&all.list[1]).is_empty());

        // One that may not be read can be written in another case than on the disk.
        let typed = entry("typed", "wsl:Work", "/home/User/MONO", Professional);
        assert!(typed.conflict(std::slice::from_ref(&mono)).is_some());
        let mut offline = typed.clone();
        offline.read_offline = true;
        assert!(offline.conflict(std::slice::from_ref(&mono)).is_some());
        let twin = entry("twin", "wsl:Work", "/home/User/MONO", Personal);
        assert!(twin.conflict(std::slice::from_ref(&mono)).is_none());

        if !cfg!(windows) {
            return;
        }
        let host = entry("host", "host", r"D:\Code\mono", Personal);
        let seen = entry("seen", "wsl:Work", "/mnt/d/code/MONO", Personal);
        let hidden = entry("hidden", "wsl:Work", "/mnt/d/code/mono", Professional);
        let inside = entry(
            "inside",
            "wsl:Else",
            "/mnt/D/code/mono/client",
            Professional,
        );
        let on_host = entry("on-host", "host", r"d:\code\mono\client", Professional);
        let not_a_drive = entry("data", "wsl:Work", "/mnt/data/code/mono", Professional);
        assert_eq!(
            seen.conflict(std::slice::from_ref(&host)),
            None,
            "both may be read"
        );
        assert_eq!(not_a_drive.conflict(std::slice::from_ref(&host)), None);
        let both = "its folder is also repository 1 (host), and one of the two is professional";
        let mut offline = hidden.clone();
        (offline.name, offline.read_offline) = ("offline".into(), true);
        for h in [&hidden, &offline] {
            assert_eq!(h.conflict(std::slice::from_ref(&host)).unwrap(), both);
        }
        assert_eq!(
            offline.conflict(std::slice::from_ref(&hidden)).unwrap(),
            "its folder is also repository 1 (hidden)"
        );
        let mut work = entry("work", "host", r"D:\Code\mono", Professional);
        assert!(work.conflict(std::slice::from_ref(&hidden)).is_none());
        work.read_offline = true;
        assert_eq!(
            work.conflict(std::slice::from_ref(&hidden)).unwrap(),
            "its folder is also repository 1 (hidden), and only one of the two may be read"
        );
        let mut again = seen.clone();
        (again.name, again.path) = ("again".into(), "/mnt/D/Code/mono".into());
        assert_eq!(
            again.conflict(std::slice::from_ref(&seen)).unwrap(),
            "its folder is also repository 1 (seen)"
        );
        assert_eq!(list(&[host.clone(), inside]).withheld(&host), ["client"]);
        assert_eq!(list(&[seen.clone(), on_host]).withheld(&seen), ["client"]);
    }

    /// The kind decides, and where the folder is. What may be read says nothing about it.
    #[test]
    fn only_a_personal_repository_outside_professional_ones_can_be_online() {
        use Kind::{Personal, Professional};
        let mine = entry("mine", "wsl:Work", "/home/user/mine", Personal);
        let mut client = entry("client", "wsl:Work", "/home/user/Client", Professional);
        let inside = entry("inside", "wsl:Work", "/home/user/client/tools/x", Personal);
        let beside = entry("beside", "wsl:Work", "/home/user/client-x", Personal);
        for read_offline in [false, true] {
            client.read_offline = read_offline;
            let list = [&mine, &client, &inside, &beside].map(Repository::clone);
            let all = Repositories {
                list: list.into(),
                exists: true,
            };
            let why: Vec<Option<String>> = all.list.iter().map(|r| all.never_online(r)).collect();
            assert_eq!(
                why,
                [
                    None,
                    Some(NEVER_ONLINE.into()),
                    Some("its folder is inside the professional repository client".into()),
                    None
                ]
            );
        }
        if cfg!(windows) {
            let host = entry("host", "host", r"D:\Work\client", Professional);
            let seen = entry("seen", "wsl:Work", "/mnt/d/work/client/x", Personal);
            let all = Repositories {
                list: vec![host, seen],
                exists: true,
            };
            assert!(all.never_online(&all.list[1]).is_some());
        }
    }

    /// Every script answers with an empty listing.
    struct Empty;

    impl Exec for Empty {
        async fn run(&self, _: &str, _: &[&str]) -> Result<CommandOutput, ExecError> {
            Ok(CommandOutput {
                code: Some(0),
                ..CommandOutput::default()
            })
        }
    }

    /// `wsl.exe` starts a stopped distro, so no runner is even made for one.
    #[tokio::test]
    async fn only_a_running_distro_is_read() {
        let d = |name: &str, state: &str| WslDistro {
            name: name.into(),
            state: state.into(),
            ..WslDistro::default()
        };
        let listed = || {
            Some(vec![
                d("Work", "Running"),
                d("Old", "Stopped"),
                d("New", "Installing"),
                d("docker-desktop", "Running"),
            ])
        };
        let at = |distro: &str| {
            let env = format!("wsl:{distro}");
            entry("x", &env, "/home/user/x", Kind::Personal)
        };
        for (distro, listed, says) in [
            (
                "Old",
                listed(),
                "Old is Stopped; steward never starts a distro",
            ),
            (
                "New",
                listed(),
                "New is Installing; steward never starts a distro",
            ),
            ("Gone", listed(), "WSL lists no distro Gone"),
            (
                "docker-desktop",
                listed(),
                "Docker Desktop's distros are never touched",
            ),
            ("Work", None, "the list of WSL distros could not be read"),
        ] {
            let ran = std::cell::Cell::new(false);
            let repo = at(distro);
            let r = read_in_distro(&repo, &[], listed, |_| {
                ran.set(true);
                Empty
            });
            assert_eq!(r.await, Err(says.to_string()));
            assert!(!ran.get(), "{distro}");
        }
        let repo = at("work");
        let r = read_in_distro(&repo, &[], listed(), |d| {
            assert_eq!(d.name, "Work");
            Empty
        });
        let empty = Reading {
            demands: Some(Vec::new()),
            ..Reading::default()
        };
        assert_eq!(r.await, Ok(empty));
    }

    /// Outside Windows no distro can be reached, and `host` is not where a steward inside WSL is.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn only_the_own_environment_is_read_outside_windows() {
        let s = setup();
        let r = entry("x", "wsl:steward-no-such-distro", &s.repo, Kind::Personal);
        let why = read(&r, &[], &s.db).await.unwrap_err();
        assert!(why.contains("steward can look only into"), "{why}");
        let e = add(&s.file, &s.db, None, r).await;
        assert!(
            e.unwrap_err()
                .to_string()
                .contains("steward can look only into")
        );
    }
}
