//! Running an approved action (ADR-029 items 6 to 10): the lock, recovery, the history rows, the
//! preconditions, the command and its verification. Discovery stays read-only: the runner that
//! changes things lives here and implements discovery's `Exec` so tests can swap it.

use std::fs::{File, TryLockError};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use steward_core::text::{clean, format_utc, now_ms};
use steward_discovery::exec::{
    CommandOutput, Exec, ExecError, HostExec, WslExec, sh, valid_distro_name, wsl_exe,
};
use steward_discovery::langpkg;
use steward_discovery::tools::{OWN_DIR_FIRST_SCRIPT, own_dir};
use steward_discovery::wsl::WslDistro;
use steward_store::{ActionEvent, ActionState, Store};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};

use crate::actions::{Action, Here, Manager, Plan, Reinstall, Status};
use crate::check::DAY_MS;
use crate::updates::Updates;

/// The environment of a maintenance command: discovery's guards without the two that keep npm
/// and uv offline, since the command installs from the registry, and without a Python download
/// that the disclosure never names (uv 0.13.17 `--no-python-downloads`).
pub const ACTION_ENV: &[(&str, &str)] = &[
    ("RUSTUP_AUTO_INSTALL", "0"),
    ("GOTOOLCHAIN", "local"),
    ("COREPACK_ENABLE_NETWORK", "0"),
    ("COREPACK_ENABLE_DOWNLOAD_PROMPT", "0"),
    ("MISE_NOT_FOUND_AUTO_INSTALL", "false"),
    ("NO_UPDATE_NOTIFIER", "1"),
    ("npm_config_update_notifier", "false"),
    ("GH_NO_UPDATE_NOTIFIER", "1"),
    ("HOMEBREW_NO_AUTO_UPDATE", "1"),
    ("DOTNET_CLI_TELEMETRY_OPTOUT", "1"),
    ("DOTNET_NOLOGO", "1"),
    ("DENO_NO_UPDATE_CHECK", "1"),
    ("PIP_DISABLE_PIP_VERSION_CHECK", "1"),
    ("PIP_NO_INPUT", "1"),
    ("UV_PYTHON_DOWNLOADS", "never"),
];

/// coreutils' `timeout`, which stops a command inside a distro or on Linux.
pub const TIMEOUT: &str = "/usr/bin/timeout";
/// Exits 0 when [`TIMEOUT`] can be run.
pub const HAS_TIMEOUT_SCRIPT: &str = "[ -x /usr/bin/timeout ]";
/// How long `timeout` waits after its TERM before it kills.
const KILL_AFTER: &str = "--kill-after=30s";
/// steward's own timer waits this much longer than `timeout`, as a backstop.
const BACKSTOP_SECS: u64 = 60;
/// After an interrupted run, how long past its timeout steward waits before it starts another
/// action: the 30 s of `--kill-after` and some margin.
const CRASH_WAIT_MS: i64 = 90_000;
/// Output kept of each pipe; the rest is still read and shown, so the command never blocks.
const KEEP: usize = 1 << 20;
/// Longest line shown; the rest of a longer line is dropped.
const MAX_LINE: usize = 4096;
const SCAN_AGAIN: &str = "run `steward scan` and `steward plan` again";
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Where a command runs.
#[derive(Debug, Clone)]
enum Place {
    /// The Windows host steward runs on: the program itself.
    Host { cwd: PathBuf },
    /// A unix host, or the distro steward runs in, through `/usr/bin/env`; `wrap` when
    /// [`TIMEOUT`] exists.
    Local { wrap: bool },
    /// A WSL distro from the Windows host, through `wsl.exe`.
    Wsl { distro: String, cwd: PathBuf },
}

/// Runs a maintenance command: by absolute path, as argv, stdin closed, with [`ACTION_ENV`], off
/// steward's console, with the manager's timeout. Each output line is cleaned and, with `echo`,
/// shown as it comes.
#[derive(Debug, Clone)]
pub struct ActionExec {
    place: Place,
    secs: u64,
    own_dir_first: bool,
    echo: Option<fn(&str)>,
}

impl ActionExec {
    /// On the Windows host, in `cwd` (the empty probe directory).
    pub fn host(cwd: PathBuf, secs: u64, echo: Option<fn(&str)>) -> Self {
        Self {
            place: Place::Host { cwd },
            secs,
            own_dir_first: false,
            echo,
        }
    }

    /// On a unix host or inside the distro steward runs in, in `/`. Wrapped in [`TIMEOUT`] where
    /// it exists (Linux); without it (macOS) only steward's own timer stops the command.
    pub fn local(secs: u64, own_dir_first: bool, echo: Option<fn(&str)>) -> Self {
        Self {
            place: Place::Local {
                wrap: Path::new(TIMEOUT).is_file(),
            },
            secs,
            own_dir_first,
            echo,
        }
    }

    /// In a running WSL distro, through `wsl.exe` started in `cwd`.
    pub fn wsl(
        distro: &str,
        cwd: PathBuf,
        secs: u64,
        own_dir_first: bool,
        echo: Option<fn(&str)>,
    ) -> Self {
        Self {
            place: Place::Wsl {
                distro: distro.to_string(),
                cwd,
            },
            secs,
            own_dir_first,
            echo,
        }
    }

    #[cfg(windows)]
    async fn host_run(
        &self,
        cwd: &Path,
        program: &str,
        args: &[&str],
    ) -> Result<CommandOutput, ExecError> {
        if !Path::new(program).is_absolute() {
            return Err(ExecError::Rejected(format!(
                "not an absolute path: {program}"
            )));
        }
        let mut cmd = Command::new(program);
        cmd.args(args)
            .current_dir(cwd)
            .envs(ACTION_ENV.iter().copied())
            .creation_flags(CREATE_NO_WINDOW);
        self.supervise(cmd, false, Stop::Tree).await
    }

    #[cfg(not(windows))]
    async fn host_run(&self, _: &Path, _: &str, _: &[&str]) -> Result<CommandOutput, ExecError> {
        Err(ExecError::Rejected(
            "a Windows host action runs only on Windows".into(),
        ))
    }

    #[cfg(unix)]
    async fn local_run(
        &self,
        wrap: bool,
        program: &str,
        args: &[&str],
    ) -> Result<CommandOutput, ExecError> {
        let argv = tail(wrap.then_some(self.secs), self.own_dir_first, program, args)?;
        let mut cmd = Command::new(&argv[0]);
        // Its own process group: Ctrl+C at the terminal reaches steward only, and a timeout
        // stops the whole group.
        cmd.args(&argv[1..]).current_dir("/").process_group(0);
        self.supervise(cmd, wrap, Stop::Group).await
    }

    #[cfg(not(unix))]
    async fn local_run(&self, _: bool, _: &str, _: &[&str]) -> Result<CommandOutput, ExecError> {
        Err(ExecError::Rejected(
            "a unix host action runs only on unix".into(),
        ))
    }

    /// Runs `cmd` to its end or until its time is up. `inner`: [`TIMEOUT`] wraps the command,
    /// and steward's timer is the backstop.
    async fn supervise(
        &self,
        mut cmd: Command,
        inner: bool,
        stop: Stop,
    ) -> Result<CommandOutput, ExecError> {
        tracing::debug!(command = ?cmd.as_std(), "action");
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let limit = Duration::from_secs(self.secs + if inner { BACKSTOP_SECS } else { 0 });
        let started = Instant::now();
        let mut child = cmd.spawn().map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => ExecError::NotFound,
            _ => ExecError::Io(e.to_string()),
        })?;
        let pid = child.id();
        let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
            return Err(ExecError::Io("child pipes unavailable".into()));
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let work = async {
            let (a, b, status) = tokio::join!(
                pump(stdout, self.echo, &mut out),
                pump(stderr, self.echo, &mut err),
                child.wait()
            );
            a.and(b)
                .and(status)
                .map_err(|e| ExecError::Io(e.to_string()))
        };
        let status = match tokio::time::timeout(limit, work).await {
            Ok(status) => status?,
            Err(_) => {
                stop.apply(&mut child, pid).await;
                let _ = child.wait().await;
                return Err(ExecError::Timeout(limit));
            }
        };
        if inner && inner_timeout(status.code(), started.elapsed(), self.secs) {
            return Err(ExecError::Timeout(Duration::from_secs(self.secs)));
        }
        Ok(CommandOutput {
            code: status.code(),
            stdout: out,
            stderr: err,
        })
    }
}

impl Exec for ActionExec {
    async fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput, ExecError> {
        match &self.place {
            Place::Host { cwd } => self.host_run(cwd, program, args).await,
            Place::Local { wrap } => self.local_run(*wrap, program, args).await,
            Place::Wsl { distro, cwd } => {
                let argv = wsl_argv(distro, self.secs, self.own_dir_first, program, args)?;
                let mut cmd = Command::new(wsl_exe());
                cmd.args(argv).current_dir(cwd).env("WSL_UTF8", "1");
                #[cfg(windows)]
                cmd.creation_flags(CREATE_NO_WINDOW);
                self.supervise(cmd, true, Stop::Child).await
            }
        }
    }
}

/// How steward stops a command whose time is up.
#[derive(Debug, Clone, Copy)]
enum Stop {
    /// The child itself: `wsl.exe`, whose command `timeout` stops inside the distro.
    Child,
    /// The child and everything it started: npm.cmd runs cmd.exe, which runs node.
    #[cfg(windows)]
    Tree,
    /// The child's process group.
    #[cfg(unix)]
    Group,
}

impl Stop {
    async fn apply(self, child: &mut Child, pid: Option<u32>) {
        match self {
            Self::Child => {}
            #[cfg(windows)]
            Self::Tree => {
                if let Some(pid) = pid {
                    taskkill(pid).await;
                }
            }
            #[cfg(unix)]
            Self::Group => {
                if let Some(pgid) = pid.and_then(|p| i32::try_from(p).ok()) {
                    // SAFETY: kill(2) takes two integers and touches no memory of this process.
                    // The group is the child's own (process_group(0)), so nothing else is hit.
                    unsafe {
                        libc::kill(-pgid, libc::SIGKILL);
                    }
                }
            }
        }
        let _ = child.start_kill();
    }
}

/// `%SystemRoot%\System32\taskkill.exe /T /F /PID <pid>`: the whole process tree.
#[cfg(windows)]
async fn taskkill(pid: u32) {
    let mut cmd = Command::new(wsl_exe().with_file_name("taskkill.exe"));
    cmd.args(["/T", "/F", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .creation_flags(CREATE_NO_WINDOW);
    let _ = tokio::time::timeout(Duration::from_secs(30), cmd.status()).await;
}

/// Reads a pipe to its end, line by line: each line cleaned and shown with `echo`, the first
/// [`KEEP`] bytes kept.
async fn pump(
    pipe: impl AsyncRead + Unpin,
    echo: Option<fn(&str)>,
    kept: &mut Vec<u8>,
) -> std::io::Result<()> {
    let mut r = BufReader::new(pipe);
    let mut line = Vec::new();
    let show = |line: &[u8]| {
        let text = clean(&String::from_utf8_lossy(line));
        if let Some(echo) = echo.filter(|_| !text.trim().is_empty()) {
            echo(text.trim_end());
        }
    };
    loop {
        let buf = r.fill_buf().await?;
        if buf.is_empty() {
            show(&line);
            return Ok(());
        }
        let end = buf.iter().position(|&b| b == b'\n');
        let chunk = &buf[..end.map_or(buf.len(), |i| i + 1)];
        let room = MAX_LINE.saturating_sub(line.len()).min(chunk.len());
        line.extend_from_slice(&chunk[..room]);
        let room = KEEP.saturating_sub(kept.len()).min(chunk.len());
        kept.extend_from_slice(&chunk[..room]);
        let n = chunk.len();
        r.consume(n);
        if end.is_some() {
            show(&line);
            line.clear();
        }
    }
}

/// `timeout` exits 124 when its TERM ended the command, and 137 when it had to kill it. Another
/// command can exit so too, so only after the whole time counts.
pub fn inner_timeout(code: Option<i32>, elapsed: Duration, secs: u64) -> bool {
    matches!(code, Some(124 | 137)) && elapsed >= Duration::from_secs(secs)
}

/// `/usr/bin/env ACTION_ENV... [timeout --kill-after=30s <N>s] [sh -c OWN_DIR_FIRST sh <dir>]
/// <program> <args...>`: the part that runs inside a distro or on a unix host.
fn tail(
    timeout_secs: Option<u64>,
    own_dir_first: bool,
    program: &str,
    args: &[&str],
) -> Result<Vec<String>, ExecError> {
    // `env` would treat `a=b` as an assignment and `-x` as an option.
    if !program.starts_with('/') || program.contains('=') {
        return Err(ExecError::Rejected(format!(
            "not an absolute path: {program}"
        )));
    }
    let mut argv = vec!["/usr/bin/env".to_string()];
    argv.extend(ACTION_ENV.iter().map(|(k, v)| format!("{k}={v}")));
    if let Some(secs) = timeout_secs {
        argv.extend([TIMEOUT.into(), KILL_AFTER.into(), format!("{secs}s")]);
    }
    if own_dir_first {
        argv.extend(
            [
                "/bin/sh",
                "-c",
                OWN_DIR_FIRST_SCRIPT,
                "sh",
                own_dir(program),
            ]
            .map(String::from),
        );
    }
    argv.push(program.to_string());
    argv.extend(args.iter().map(|a| a.to_string()));
    Ok(argv)
}

/// The argv passed to `wsl.exe` for a command in `distro` that `timeout` stops after `secs`.
/// nvm's npm runs with its own directory first on PATH, as the disclosed line shows.
pub fn wsl_argv(
    distro: &str,
    secs: u64,
    own_dir_first: bool,
    program: &str,
    args: &[&str],
) -> Result<Vec<String>, ExecError> {
    if !valid_distro_name(distro) {
        return Err(ExecError::Rejected(format!(
            "invalid distro name: {distro}"
        )));
    }
    let mut argv: Vec<String> = ["-d", distro, "--cd", "/", "--exec"]
        .map(String::from)
        .to_vec();
    argv.extend(tail(Some(secs), own_dir_first, program, args)?);
    Ok(argv)
}

/// Ctrl+C during an action: before the command starts it cancels; once it started, nothing
/// stops it but its timeout.
#[derive(Debug, Default)]
pub struct Cancel {
    requested: AtomicBool,
    started_ms: AtomicI64,
}

impl Cancel {
    /// Asks to cancel. `None`: the command will not start. `Some(ms)`: it started then and runs
    /// on.
    pub fn request(&self) -> Option<i64> {
        self.requested.store(true, Ordering::SeqCst);
        match self.started_ms.load(Ordering::SeqCst) {
            0 => None,
            ms => Some(ms),
        }
    }

    fn requested(&self) -> bool {
        self.requested.load(Ordering::SeqCst)
    }

    /// Marks the start, unless a request came first. Each side stores before it reads, so one
    /// of them always sees the other.
    fn start(&self, now_ms: i64) -> bool {
        self.started_ms.store(now_ms.max(1), Ordering::SeqCst);
        !self.requested()
    }
}

/// What the execution path needs of an action or a reinstall.
#[derive(Debug, Clone, PartialEq)]
pub struct Spec {
    pub id: String,
    pub machine: String,
    pub environment: String,
    pub key: String,
    pub manager: Manager,
    pub program: String,
    pub package: String,
    pub installed: String,
    pub target: String,
    pub argv: Vec<String>,
    pub unix: bool,
    pub own_dir_first: bool,
    pub timeout_secs: u64,
}

impl Spec {
    /// `None` for an action without a command.
    pub fn of_action(a: &Action) -> Option<Self> {
        let argv = a.command.as_ref()?.argv.clone();
        Some(Self::new(
            &a.id,
            &a.machine,
            &a.environment,
            &a.key,
            a.manager,
            &a.package,
            (&a.installed, &a.target),
            argv,
        ))
    }

    pub fn of_reinstall(r: &Reinstall) -> Self {
        Self::new(
            &r.id,
            &r.machine,
            &r.environment,
            &r.key,
            r.manager,
            &r.package,
            (&r.installed, &r.target),
            r.command.argv.clone(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn new(
        id: &str,
        machine: &str,
        environment: &str,
        key: &str,
        manager: Manager,
        package: &str,
        (installed, target): (&str, &str),
        argv: Vec<String>,
    ) -> Self {
        let program = argv.first().cloned().unwrap_or_default();
        let unix = program.starts_with('/');
        Self {
            id: id.to_string(),
            machine: machine.to_string(),
            environment: environment.to_string(),
            key: key.to_string(),
            manager,
            own_dir_first: unix && manager == Manager::Npm,
            unix,
            program,
            package: package.to_string(),
            installed: installed.to_string(),
            target: target.to_string(),
            argv,
            timeout_secs: manager.timeout_secs(),
        }
    }

    fn event(&self, state: ActionState, at_ms: i64) -> ActionEvent {
        ActionEvent {
            id: 0,
            action_id: self.id.clone(),
            state,
            at_ms,
            machine: self.machine.clone(),
            environment: self.environment.clone(),
            key: self.key.clone(),
            manager: self.manager.id().to_string(),
            package: self.package.clone(),
            installed: self.installed.clone(),
            target: self.target.clone(),
            argv: self.argv.clone(),
            exit_code: None,
            duration_ms: None,
            detail: None,
        }
    }
}

/// An id `steward apply` accepts: a prepared action or a prepared reinstall.
#[derive(Debug, Clone, Copy)]
pub enum Chosen<'a> {
    Action(&'a Action),
    Reinstall(&'a Reinstall),
}

/// Finds `id` among the plan's actions and reinstalls; only one prepared for approval is run.
pub fn choose<'a>(plan: &'a Plan, id: &str) -> Result<Chosen<'a>> {
    let action = plan.actions.iter().find(|a| a.id == id);
    let reinstall = plan.reinstalls.iter().find(|r| r.id == id);
    let (chosen, status, why) = match (action, reinstall) {
        (Some(a), _) => (Chosen::Action(a), a.status, &a.why),
        (None, Some(r)) => (Chosen::Reinstall(r), r.status, &r.why),
        (None, None) => {
            let envs: Vec<&str> = plan.environments.iter().map(|(e, _)| e.as_str()).collect();
            bail!(
                "no action {id} in the plan for {}; it changes with every scan, check or policy \
                 change: run `steward plan` again",
                envs.join(", ")
            );
        }
    };
    if status != Status::PreparedForApproval {
        bail!(
            "action {id} is {}: {why}; steward runs only an action prepared for approval",
            status.text()
        );
    }
    Ok(chosen)
}

/// An action runs only on answers from the last 24 hours (every stored answer expires within
/// 24 hours of its retrieval, and a 304 renews it, so a check asks again for anything older).
pub fn answers_fresh(updates: &Updates, a: &Action, now_ms: i64) -> Result<()> {
    let answered = updates
        .items
        .iter()
        .find(|i| i.report.environment == a.environment && i.report.key == a.key)
        .and_then(|i| i.answered_ms);
    fresh(answered, &a.environment, now_ms)
}

fn fresh(answered: Option<i64>, environment: &str, now_ms: i64) -> Result<()> {
    let check = format!("run `steward check --env {environment}` first");
    match answered {
        None => bail!("no stored answer is behind this action; {check}"),
        Some(ms) if now_ms - ms > DAY_MS => bail!(
            "the answers behind this action are from {}; {check}",
            format_utc(ms)
        ),
        Some(_) => Ok(()),
    }
}

/// Takes the machine-wide action lock, held until the file is dropped; the OS releases it when
/// steward ends, also in a crash. Busy: another steward action is running.
pub fn lock(path: &Path) -> Result<File> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        steward_store::create_private_dir(dir)
            .with_context(|| format!("creating {}", dir.display()))?;
    }
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => bail!("another steward action is running"),
        Err(TryLockError::Error(e)) => {
            Err(e).with_context(|| format!("locking {}", path.display()))
        }
    }
}

/// What the execution path uses besides the store: swapped for fakes in tests.
pub struct Runners<'a, L, A> {
    /// The lock file: `actions.lock` in steward's data directory, never beside `--db`.
    pub lock: &'a Path,
    /// Discovery's runner (guard environment, 15 s) for the listing and `timeout` probes.
    pub listing: &'a L,
    /// The runner of the command itself.
    pub action: &'a A,
    /// Milliseconds since 1970.
    pub clock: &'a (dyn Fn() -> i64 + Sync),
    pub cancel: &'a Cancel,
}

/// How an action ended.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub state: ActionState,
    pub exit_code: Option<i32>,
    pub duration_ms: Option<i64>,
    pub detail: Option<String>,
    /// The command started, so the environment may have changed.
    pub ran: bool,
    /// For a WSL action from the host: the distro as listed before the command ran.
    pub distro: Option<WslDistro>,
}

/// Runs one approved action and records every step (ADR-029 items 6 to 9). `distros` reads the
/// host's list of WSL distros for an action in a distro reached through `wsl.exe`, `None` for one
/// in the environment steward runs in. Errors before the approval is recorded leave no row.
pub async fn execute<L: Exec, A: Exec, F: Future<Output = Option<Vec<WslDistro>>>>(
    store: &Store,
    spec: &Spec,
    approval: &str,
    r: &Runners<'_, L, A>,
    distros: Option<F>,
) -> Result<Outcome> {
    let _lock = lock(r.lock)?;
    recover(store, (r.clock)())?;
    wait_for_earlier(store, (r.clock)())?;
    let record = |e: ActionEvent| store.record_action(&e).map(|_| ());
    record(ActionEvent {
        detail: Some(approval.to_string()),
        ..spec.event(ActionState::Approved, (r.clock)())
    })?;
    let mut outcome = Outcome {
        state: ActionState::Refused,
        exit_code: None,
        duration_ms: None,
        detail: None,
        ran: false,
        distro: None,
    };
    let end =
        |mut outcome: Outcome, state: ActionState, detail: Option<String>| -> Result<Outcome> {
            record(ActionEvent {
                exit_code: outcome.exit_code,
                duration_ms: outcome.duration_ms,
                detail: detail.clone(),
                ..spec.event(state, (r.clock)())
            })?;
            outcome.state = state;
            outcome.detail = detail;
            Ok(outcome)
        };
    let cancelled = "cancelled before the command started; nothing ran".to_string();

    if let Some(distros) = distros {
        if r.cancel.requested() {
            return end(outcome, ActionState::Cancelled, Some(cancelled));
        }
        let name = spec.environment.strip_prefix("wsl:").unwrap_or_default();
        let found = match distros.await {
            None => {
                let why = "the list of WSL distros could not be read".to_string();
                return end(outcome, ActionState::Refused, Some(why));
            }
            Some(list) => list.into_iter().find(|d| d.name.eq_ignore_ascii_case(name)),
        };
        let Some(d) = found else {
            let why = format!("WSL lists no distro {name}; {SCAN_AGAIN}");
            return end(outcome, ActionState::Refused, Some(why));
        };
        if !d.running() {
            let why = format!(
                "{} is {}, not running; steward never starts a distro for an action",
                d.name, d.state
            );
            return end(outcome, ActionState::Refused, Some(why));
        }
        outcome.distro = Some(d);
        let why = match sh(r.listing, HAS_TIMEOUT_SCRIPT, &[]).await {
            Ok(o) if o.success() => None,
            Ok(o) if o.code == Some(1) => Some(format!(
                "the distro has no {TIMEOUT}, which steward needs to stop the command in time"
            )),
            Ok(o) => Some(format!("could not look for {TIMEOUT}: {}", o.failure())),
            Err(e) => Some(format!("could not look for {TIMEOUT}: {e}")),
        };
        if why.is_some() {
            return end(outcome, ActionState::Refused, why);
        }
    }
    if r.cancel.requested() {
        return end(outcome, ActionState::Cancelled, Some(cancelled));
    }
    let listing = spec.manager.listing();
    let why = match listed(r.listing, spec).await {
        Ok(Some(v)) if v == spec.installed => None,
        Ok(Some(v)) => Some(format!(
            "{} is at {v}, not {}; {SCAN_AGAIN}",
            spec.package, spec.installed
        )),
        Ok(None) => Some(format!(
            "{listing} does not list {}; {SCAN_AGAIN}",
            spec.package
        )),
        Err(e) => Some(format!("{listing} failed: {e}; {SCAN_AGAIN}")),
    };
    if why.is_some() {
        return end(outcome, ActionState::Refused, why);
    }
    if !r.cancel.start((r.clock)()) {
        return end(outcome, ActionState::Cancelled, Some(cancelled));
    }
    record(spec.event(ActionState::Started, (r.clock)()))?;
    outcome.ran = true;

    let args: Vec<&str> = spec.argv.iter().skip(1).map(String::as_str).collect();
    let t0 = (r.clock)();
    let result = r.action.run(&spec.program, &args).await;
    outcome.duration_ms = Some((r.clock)() - t0);
    let output = match result {
        Ok(o) => o,
        Err(ExecError::Timeout(_)) => {
            let why = format!("timed out after {} s; state unknown", spec.timeout_secs);
            return end(outcome, ActionState::Interrupted, Some(why));
        }
        Err(e) => {
            return end(
                outcome,
                ActionState::Failed,
                Some(format!("could not start: {e}")),
            );
        }
    };
    outcome.exit_code = output.code;
    if !output.success() {
        return end(outcome, ActionState::Failed, Some(output.failure()));
    }
    match listed(r.listing, spec).await {
        Ok(Some(v)) if v == spec.target => end(outcome, ActionState::Verified, None),
        Ok(Some(v)) => {
            let why = format!("exit 0, but the listing shows {v}");
            end(outcome, ActionState::Failed, Some(why))
        }
        Ok(None) => {
            let why = format!("exit 0, but the listing does not show {}", spec.package);
            end(outcome, ActionState::Failed, Some(why))
        }
        Err(e) => {
            let why = format!("exit 0, but the listing failed: {e}");
            end(outcome, ActionState::Failed, Some(why))
        }
    }
}

/// The version the manager's listing shows for the action's key, `None` when it lists none.
async fn listed<L: Exec>(listing: &L, spec: &Spec) -> Result<Option<String>, String> {
    let found = langpkg::list(listing, spec.unix, spec.manager.id(), &spec.program).await?;
    Ok(found
        .into_iter()
        .find(|c| c.key == spec.key)
        .map(|c| c.version.unwrap_or_default()))
}

/// Marks what a stopped steward left open as interrupted. Never retried.
fn recover(store: &Store, now_ms: i64) -> Result<()> {
    for e in store.unfinished_actions()? {
        let detail = match e.state {
            ActionState::Approved => "steward stopped before the command started; nothing ran",
            _ => "steward stopped while the command ran; state unknown",
        };
        store.record_action(&ActionEvent {
            state: ActionState::Interrupted,
            at_ms: now_ms,
            exit_code: None,
            duration_ms: None,
            detail: Some(detail.into()),
            ..e
        })?;
    }
    Ok(())
}

/// An interrupted command may still run: a steward killed during it left it going with the lock
/// free, and `timeout` waits 30 s after its TERM. No other action starts before its start, its
/// manager's timeout and [`CRASH_WAIT_MS`] have passed.
fn wait_for_earlier(store: &Store, now_ms: i64) -> Result<()> {
    let history = store.action_history()?;
    for (i, e) in history.iter().enumerate() {
        let newest = !history[i + 1..].iter().any(|x| x.action_id == e.action_id);
        if e.state != ActionState::Interrupted || !newest {
            continue;
        }
        // The row before it: `started` when the command ran, `approved` when it never did.
        let before = history[..i]
            .iter()
            .rev()
            .find(|x| x.action_id == e.action_id);
        let Some(started) = before.filter(|x| x.state == ActionState::Started) else {
            continue;
        };
        let secs = Manager::from_id(&e.manager).map_or(3600, Manager::timeout_secs);
        let until =
            started.at_ms + i64::try_from(secs).unwrap_or(i64::MAX / 2) * 1000 + CRASH_WAIT_MS;
        if now_ms < until {
            bail!(
                "an earlier action ({}) may still be running until {}; steward starts no other \
                 action before then",
                e.action_id,
                format_utc(until)
            );
        }
    }
    Ok(())
}

/// The host's list of WSL distros (`wsl.exe --list --verbose`, which never starts one).
async fn wsl_distros(cwd: PathBuf) -> Option<Vec<WslDistro>> {
    #[cfg(windows)]
    {
        steward_discovery::windows::enumerate_wsl(&HostExec::new(cwd))
            .await
            .1
    }
    #[cfg(not(windows))]
    {
        let _ = cwd;
        None
    }
}

/// Runs a prepared action with the real runners: in the environment steward runs in, or from
/// Windows in a running WSL distro. `echo` shows each cleaned output line.
pub async fn run(
    store: &Store,
    db: &Path,
    spec: &Spec,
    approval: &str,
    here: &Here,
    cancel: &Cancel,
    echo: Option<fn(&str)>,
) -> Result<Outcome> {
    let lock = crate::data_dir()
        .context("no home directory for the action lock")?
        .join("actions.lock");
    let cwd = crate::probe_dir(db)?;
    let secs = spec.timeout_secs;
    if here.is_local(&spec.environment) {
        let listing = HostExec::new(cwd.clone());
        let action = if cfg!(windows) {
            ActionExec::host(cwd, secs, echo)
        } else {
            ActionExec::local(secs, spec.own_dir_first, echo)
        };
        let r = Runners {
            lock: &lock,
            listing: &listing,
            action: &action,
            clock: &now_ms,
            cancel,
        };
        return execute(store, spec, approval, &r, None::<std::future::Ready<_>>).await;
    }
    let Some(distro) = spec
        .environment
        .strip_prefix("wsl:")
        .filter(|_| here.windows)
    else {
        bail!(
            "steward runs actions only in the environment it runs in, or from Windows in a WSL \
             distro"
        );
    };
    let listing = WslExec::new(distro, cwd.clone());
    let action = ActionExec::wsl(distro, cwd.clone(), secs, spec.own_dir_first, echo);
    let r = Runners {
        lock: &lock,
        listing: &listing,
        action: &action,
        clock: &now_ms,
        cancel,
    };
    execute(store, spec, approval, &r, Some(wsl_distros(cwd))).await
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

    use std::sync::{Arc, Mutex};

    use steward_discovery::exec::GUARD_ENV;

    use super::*;
    use crate::actions::Command as Line;

    const NPM_CMD: &str = r"C:\n\npm.cmd";
    const NVM_NPM: &str = "/home/u/.nvm/versions/node/v22.1.0/bin/npm";

    #[test]
    fn the_action_environment_is_the_guards_without_the_offline_two() {
        let derived: Vec<(&str, &str)> = GUARD_ENV
            .iter()
            .copied()
            .filter(|(k, _)| !["npm_config_offline", "UV_OFFLINE"].contains(k))
            .chain([("UV_PYTHON_DOWNLOADS", "never")])
            .collect();
        assert_eq!(ACTION_ENV, derived.as_slice());
    }

    #[test]
    fn the_wsl_command_is_exact() {
        let env: Vec<String> = ACTION_ENV.iter().map(|(k, v)| format!("{k}={v}")).collect();
        let words = |w: &[&str]| w.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let npm = wsl_argv(
            "Ubuntu-26.04",
            600,
            true,
            NVM_NPM,
            &["install", "--global", "semver@7.6.3"],
        )
        .unwrap();
        let expected = [
            words(&["-d", "Ubuntu-26.04", "--cd", "/", "--exec", "/usr/bin/env"]),
            env.clone(),
            words(&[
                "/usr/bin/timeout",
                "--kill-after=30s",
                "600s",
                "/bin/sh",
                "-c",
                OWN_DIR_FIRST_SCRIPT,
                "sh",
                "/home/u/.nvm/versions/node/v22.1.0/bin",
                NVM_NPM,
                "install",
                "--global",
                "semver@7.6.3",
            ]),
        ]
        .concat();
        assert_eq!(npm, expected);
        assert!(
            !npm.iter()
                .any(|a| a.starts_with("npm_config_offline=") || a.starts_with("UV_OFFLINE="))
        );
        // Only npm runs with its own directory first, as its disclosed line shows.
        let pipx = wsl_argv("Debian", 600, false, "/usr/bin/pipx", &["install"]).unwrap();
        let expected = [
            words(&["-d", "Debian", "--cd", "/", "--exec", "/usr/bin/env"]),
            env,
            words(&[
                "/usr/bin/timeout",
                "--kill-after=30s",
                "600s",
                "/usr/bin/pipx",
                "install",
            ]),
        ]
        .concat();
        assert_eq!(pipx, expected);
        for (distro, program) in [
            ("--shutdown", "/usr/bin/pipx"),
            ("a b", "/usr/bin/pipx"),
            ("", "/usr/bin/pipx"),
            ("Debian", "pipx"),
            ("Debian", "-i"),
            ("Debian", "/x=y"),
        ] {
            assert!(
                matches!(
                    wsl_argv(distro, 600, false, program, &[]),
                    Err(ExecError::Rejected(_))
                ),
                "{distro:?} {program:?}"
            );
        }
    }

    #[test]
    fn only_timeouts_exit_code_after_the_whole_time_is_a_timeout() {
        let n = Duration::from_secs(600);
        assert!(inner_timeout(Some(124), n, 600));
        assert!(inner_timeout(Some(137), n + Duration::from_secs(30), 600));
        assert!(!inner_timeout(Some(124), n - Duration::from_millis(1), 600));
        assert!(!inner_timeout(Some(1), n, 600));
        assert!(!inner_timeout(None, n, 600));
    }

    static SHOWN: Mutex<Vec<String>> = Mutex::new(Vec::new());

    fn shown(line: &str) {
        SHOWN.lock().unwrap().push(line.to_string());
    }

    #[tokio::test]
    async fn output_lines_are_cleaned_shown_and_kept_up_to_a_limit() {
        let mut text = b"added 1 package\r\n\x1b[31mnpm error\x1b[0m code E404\n\n".to_vec();
        text.extend(vec![b'x'; KEEP + 10]);
        let mut kept = Vec::new();
        pump(&text[..], Some(shown), &mut kept).await.unwrap();
        assert_eq!(kept, text[..KEEP]);
        let lines = SHOWN.lock().unwrap().clone();
        assert_eq!(
            lines[..2],
            ["added 1 package", "[31mnpm error[0m code E404"]
        );
        assert_eq!(lines.len(), 3, "the empty line is not shown");
        assert_eq!(lines[2], "x".repeat(MAX_LINE));
    }

    #[cfg(windows)]
    fn real_runner() -> ActionExec {
        ActionExec::host(std::env::temp_dir(), 1, None)
    }

    #[cfg(unix)]
    fn real_runner() -> ActionExec {
        ActionExec::local(1, false, None)
    }

    #[tokio::test]
    async fn a_relative_program_is_refused() {
        let r = real_runner().run("npm", &["--version"]).await;
        assert!(matches!(r, Err(ExecError::Rejected(_))), "{r:?}");
    }

    /// A real slow process (not a package manager): stopped when its time is up, with what it
    /// started, and reported as a timeout.
    #[tokio::test]
    async fn a_slow_command_is_stopped_and_reported_as_a_timeout() {
        #[cfg(windows)]
        let (program, args) = (
            wsl_exe().with_file_name("PING.EXE"),
            vec!["-n", "30", "127.0.0.1"],
        );
        #[cfg(unix)]
        let (program, args) = (PathBuf::from("/bin/sleep"), vec!["30"]);
        let started = Instant::now();
        let r = real_runner().run(program.to_str().unwrap(), &args).await;
        assert!(matches!(r, Err(ExecError::Timeout(_))), "{r:?}");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    type Answer = dyn Fn(&str, &[&str]) -> Result<CommandOutput, ExecError> + Send + Sync;

    /// Answers commands and records each one.
    struct Fake {
        answer: Box<Answer>,
        calls: Mutex<Vec<Vec<String>>>,
    }

    impl Fake {
        fn new(
            answer: impl Fn(&str, &[&str]) -> Result<CommandOutput, ExecError> + Send + Sync + 'static,
        ) -> Self {
            Self {
                answer: Box::new(answer),
                calls: Mutex::default(),
            }
        }

        fn calls(&self) -> Vec<Vec<String>> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl Exec for Fake {
        async fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput, ExecError> {
            let mut call = vec![program.to_string()];
            call.extend(args.iter().map(|a| a.to_string()));
            self.calls.lock().unwrap().push(call);
            // Listings on unix arrive wrapped: `/bin/sh -c SCRIPT sh <dir> <program> <args...>`.
            if program == "/bin/sh" && args.get(1) == Some(&OWN_DIR_FIRST_SCRIPT) {
                return (self.answer)(args[4], &args[5..]);
            }
            (self.answer)(program, args)
        }
    }

    fn exit(code: i32, stdout: &str, stderr: &str) -> Result<CommandOutput, ExecError> {
        Ok(CommandOutput {
            code: Some(code),
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        })
    }

    /// `npm ls -g --json --depth=0` with semver at `version`, or without it.
    fn npm_ls(version: Option<&str>) -> Result<CommandOutput, ExecError> {
        let deps = version.map_or(String::new(), |v| {
            format!(r#""semver": {{"version": "{v}"}}, "#)
        });
        exit(
            0,
            &format!(r#"{{"dependencies": {{{deps}"npm": {{"version": "10.9.0"}}}}}}"#),
            "",
        )
    }

    /// semver 7.6.2 to 7.6.3 with the npm on the Windows host, or with nvm's npm in a distro.
    fn spec(environment: &str) -> Spec {
        let program = if environment == "host" {
            NPM_CMD
        } else {
            NVM_NPM
        };
        Spec::new(
            "0123456789ab",
            "pc",
            environment,
            &format!("npm:{program}:semver"),
            Manager::Npm,
            "semver",
            ("7.6.2", "7.6.3"),
            ["install", "--global", "semver@7.6.3"].iter().fold(
                vec![program.to_string()],
                |mut v, a| {
                    v.push(a.to_string());
                    v
                },
            ),
        )
    }

    /// A listing that shows `before` until the action ran and `after` from then on, the action
    /// answering `result`, and whether the distro has `timeout`.
    fn world(
        before: Option<&'static str>,
        after: Option<&'static str>,
        result: Result<CommandOutput, ExecError>,
        has_timeout: bool,
    ) -> (Fake, Fake) {
        let ran = Arc::new(AtomicBool::new(false));
        let seen = ran.clone();
        let listing = Fake::new(move |program, args| match args {
            ["ls", "-g", "--json", "--depth=0"]
                if program.ends_with("npm") || program == NPM_CMD =>
            {
                npm_ls(if seen.load(Ordering::SeqCst) {
                    after
                } else {
                    before
                })
            }
            ["-c", HAS_TIMEOUT_SCRIPT, "sh"] if program == "/bin/sh" => {
                exit(if has_timeout { 0 } else { 1 }, "", "")
            }
            _ => exit(2, "", "unexpected command"),
        });
        let action = Fake::new(move |_, _| {
            ran.store(true, Ordering::SeqCst);
            result.clone()
        });
        (listing, action)
    }

    fn running(name: &str, state: &str) -> WslDistro {
        WslDistro {
            name: name.into(),
            state: state.into(),
            ..WslDistro::default()
        }
    }

    struct Setup {
        _dir: tempfile::TempDir,
        store: Store,
        lock: PathBuf,
    }

    fn setup() -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("steward.db")).unwrap();
        let lock = dir.path().join("data").join("actions.lock");
        Setup {
            _dir: dir,
            store,
            lock,
        }
    }

    /// A clock that starts at `start` and moves `step` ms on each reading.
    fn clock(start: i64, step: i64) -> impl Fn() -> i64 + Sync {
        let now = AtomicI64::new(start);
        move || now.fetch_add(step, Ordering::SeqCst)
    }

    async fn apply(
        s: &Setup,
        spec: &Spec,
        (listing, action): &(Fake, Fake),
        distros: Option<Option<Vec<WslDistro>>>,
        cancel: &Cancel,
        clock: &(dyn Fn() -> i64 + Sync),
    ) -> Result<Outcome> {
        let r = Runners {
            lock: &s.lock,
            listing,
            action,
            clock,
            cancel,
        };
        execute(
            &s.store,
            spec,
            "approved with --yes",
            &r,
            distros.map(std::future::ready),
        )
        .await
    }

    fn states(store: &Store) -> Vec<(String, ActionState, Option<String>)> {
        store
            .action_history()
            .unwrap()
            .into_iter()
            .map(|e| (e.action_id, e.state, e.detail))
            .collect()
    }

    #[tokio::test]
    async fn a_verified_action_records_its_approval_start_and_result() {
        let s = setup();
        let w = world(
            Some("7.6.2"),
            Some("7.6.3"),
            exit(0, "added 1 package\n", ""),
            true,
        );
        let spec = spec("host");
        let o = apply(&s, &spec, &w, None, &Cancel::default(), &clock(1000, 1000))
            .await
            .unwrap();
        assert_eq!(
            (o.state, o.exit_code, o.duration_ms, o.ran),
            (ActionState::Verified, Some(0), Some(1000), true)
        );
        assert_eq!(
            w.1.calls(),
            [[NPM_CMD, "install", "--global", "semver@7.6.3"]],
            "the exact command, once"
        );
        let rows = s.store.action_history().unwrap();
        let got: Vec<(ActionState, Option<i32>, Option<i64>)> = rows
            .iter()
            .map(|e| (e.state, e.exit_code, e.duration_ms))
            .collect();
        use ActionState::*;
        assert_eq!(
            got,
            [
                (Approved, None, None),
                (Started, None, None),
                (Verified, Some(0), Some(1000))
            ]
        );
        let approved = &rows[0];
        assert_eq!(approved.detail.as_deref(), Some("approved with --yes"));
        assert_eq!(
            (
                approved.machine.as_str(),
                approved.environment.as_str(),
                approved.key.as_str(),
                approved.manager.as_str(),
                approved.package.as_str(),
                approved.installed.as_str(),
                approved.target.as_str(),
            ),
            (
                "pc",
                "host",
                spec.key.as_str(),
                "npm",
                "semver",
                "7.6.2",
                "7.6.3"
            )
        );
        assert_eq!(approved.argv, spec.argv);
        assert!(rows.windows(2).all(|w| w[0].at_ms < w[1].at_ms));
    }

    #[tokio::test]
    async fn a_failed_precondition_refuses_and_never_runs_the_command() {
        let again = "run `steward scan` and `steward plan` again";
        let ok = || exit(0, "", "");
        let cases = [
            (
                world(Some("7.6.1"), None, ok(), true),
                "host",
                None,
                format!("semver is at 7.6.1, not 7.6.2; {again}"),
            ),
            (
                world(None, None, ok(), true),
                "host",
                None,
                format!("npm ls -g --json --depth=0 does not list semver; {again}"),
            ),
            (
                (
                    Fake::new(|_, _| exit(2, "", "npm error code EACCES")),
                    world(None, None, ok(), true).1,
                ),
                "host",
                None,
                format!("npm ls -g --json --depth=0 failed: exit 2: npm error code EACCES; {again}"),
            ),
            (
                world(Some("7.6.2"), None, ok(), true),
                "wsl:Ubuntu-26.04",
                Some(Some(vec![running("Ubuntu-26.04", "Stopped")])),
                "Ubuntu-26.04 is Stopped, not running; steward never starts a distro for an action"
                    .to_string(),
            ),
            (
                world(Some("7.6.2"), None, ok(), true),
                "wsl:Ubuntu-26.04",
                Some(Some(vec![running("Debian", "Running")])),
                format!("WSL lists no distro Ubuntu-26.04; {again}"),
            ),
            (
                world(Some("7.6.2"), None, ok(), true),
                "wsl:Ubuntu-26.04",
                Some(None),
                "the list of WSL distros could not be read".to_string(),
            ),
            (
                world(Some("7.6.2"), None, ok(), false),
                "wsl:Ubuntu-26.04",
                Some(Some(vec![running("Ubuntu-26.04", "Running")])),
                "the distro has no /usr/bin/timeout, which steward needs to stop the command in time"
                    .to_string(),
            ),
        ];
        for (w, env, distros, why) in cases {
            let s = setup();
            let o = apply(
                &s,
                &spec(env),
                &w,
                distros,
                &Cancel::default(),
                &clock(1, 1),
            )
            .await
            .unwrap();
            assert_eq!((o.state, o.ran), (ActionState::Refused, false), "{why}");
            assert!(w.1.calls().is_empty(), "{why}: the command never ran");
            let states: Vec<ActionState> = states(&s.store).into_iter().map(|x| x.1).collect();
            assert_eq!(states, [ActionState::Approved, ActionState::Refused]);
            assert_eq!(o.detail.as_deref(), Some(why.as_str()));
            assert_eq!(states_detail(&s.store), why);
        }
    }

    fn states_detail(store: &Store) -> String {
        states(store).pop().unwrap().2.unwrap_or_default()
    }

    #[tokio::test]
    async fn a_running_distro_with_timeout_gets_the_command() {
        let s = setup();
        let w = world(Some("7.6.2"), Some("7.6.3"), exit(0, "", ""), true);
        let distros = Some(Some(vec![running("ubuntu-26.04", "Running")]));
        let o = apply(
            &s,
            &spec("wsl:Ubuntu-26.04"),
            &w,
            distros,
            &Cancel::default(),
            &clock(1, 1),
        )
        .await
        .unwrap();
        assert_eq!(o.state, ActionState::Verified);
        assert_eq!(
            o.distro.unwrap().name,
            "ubuntu-26.04",
            "the distro to scan after"
        );
        // The listing ran through the own-dir-first script, as the scan runs it.
        assert!(
            w.0.calls()
                .iter()
                .any(|c| c[1..3] == ["-c", OWN_DIR_FIRST_SCRIPT]
                    && c.get(5).is_some_and(|p| p == NVM_NPM))
        );
    }

    #[tokio::test]
    async fn the_result_follows_the_exit_code_and_the_listing_after() {
        let e404 = "npm error code E404\nnpm error 404 Not Found";
        let cases = [
            (
                world(Some("7.6.2"), Some("7.6.2"), exit(1, "", e404), true),
                ActionState::Failed,
                Some(1),
                "exit 1: npm error code E404",
            ),
            (
                world(Some("7.6.2"), Some("7.6.2"), exit(0, "", ""), true),
                ActionState::Failed,
                Some(0),
                "exit 0, but the listing shows 7.6.2",
            ),
            (
                world(Some("7.6.2"), None, exit(0, "", ""), true),
                ActionState::Failed,
                Some(0),
                "exit 0, but the listing does not show semver",
            ),
            (
                world(
                    Some("7.6.2"),
                    None,
                    Err(ExecError::Timeout(Duration::from_secs(600))),
                    true,
                ),
                ActionState::Interrupted,
                None,
                "timed out after 600 s; state unknown",
            ),
            (
                world(Some("7.6.2"), None, Err(ExecError::NotFound), true),
                ActionState::Failed,
                None,
                "could not start: program not found",
            ),
        ];
        for (w, state, code, why) in cases {
            let s = setup();
            let o = apply(
                &s,
                &spec("host"),
                &w,
                None,
                &Cancel::default(),
                &clock(1, 5),
            )
            .await
            .unwrap();
            assert_eq!((o.state, o.exit_code, o.ran), (state, code, true), "{why}");
            assert_eq!(o.duration_ms, Some(5), "{why}");
            let rows = s.store.action_history().unwrap();
            let last = rows.last().unwrap();
            assert_eq!(
                (
                    last.state,
                    last.exit_code,
                    last.duration_ms,
                    last.detail.as_deref()
                ),
                (state, code, Some(5), Some(why))
            );
            assert_eq!(rows[1].state, ActionState::Started);
        }
    }

    #[tokio::test]
    async fn ctrl_c_before_the_start_cancels_and_after_it_changes_nothing() {
        let s = setup();
        let w = world(Some("7.6.2"), Some("7.6.3"), exit(0, "", ""), true);
        let cancel = Cancel::default();
        assert_eq!(cancel.request(), None, "nothing started yet");
        let o = apply(&s, &spec("host"), &w, None, &cancel, &clock(1, 1))
            .await
            .unwrap();
        assert_eq!((o.state, o.ran), (ActionState::Cancelled, false));
        assert!(w.1.calls().is_empty());
        let states: Vec<ActionState> = states(&s.store).into_iter().map(|x| x.1).collect();
        assert_eq!(states, [ActionState::Approved, ActionState::Cancelled]);

        // Once started, a request only learns when the command started.
        let started = Cancel::default();
        assert!(started.start(42));
        assert_eq!(started.request(), Some(42));
        assert!(!Cancel::default().requested());
    }

    fn row(id: &str, state: ActionState, at_ms: i64) -> ActionEvent {
        ActionEvent {
            action_id: id.into(),
            ..spec("host").event(state, at_ms)
        }
    }

    #[tokio::test]
    async fn recovery_marks_what_a_stopped_steward_left_open() {
        let s = setup();
        use ActionState::*;
        for (id, state) in [
            ("approved", Approved),
            ("ran", Approved),
            ("ran", Started),
            ("done", Approved),
            ("done", Started),
            ("done", Verified),
        ] {
            s.store.record_action(&row(id, state, 1)).unwrap();
        }
        let w = world(Some("7.6.1"), None, exit(0, "", ""), true);
        // Long after anything could still run.
        apply(
            &s,
            &spec("host"),
            &w,
            None,
            &Cancel::default(),
            &clock(10_000_000, 1),
        )
        .await
        .unwrap();
        let rows = states(&s.store);
        assert_eq!(
            rows[6..8],
            [
                (
                    "approved".to_string(),
                    Interrupted,
                    Some("steward stopped before the command started; nothing ran".to_string())
                ),
                (
                    "ran".to_string(),
                    Interrupted,
                    Some("steward stopped while the command ran; state unknown".to_string())
                ),
            ]
        );
        assert_eq!(rows.len(), 10, "then this action's approval and refusal");
        assert!(
            rows.iter().filter(|r| r.0 == "done").count() == 3,
            "finished ones untouched"
        );
        assert!(s.store.unfinished_actions().unwrap().is_empty());
    }

    #[tokio::test]
    async fn no_action_starts_while_an_interrupted_one_may_still_run() {
        use ActionState::*;
        // npm's timeout is 600 s; the wait adds 90 s.
        let limit = 5_000 + 690_000;
        let run_at = |now: i64, history: &[(&str, ActionState)]| {
            let s = setup();
            for (id, state) in history {
                s.store.record_action(&row(id, *state, 5_000)).unwrap();
            }
            let w = world(Some("7.6.2"), Some("7.6.3"), exit(0, "", ""), true);
            async move {
                let r = apply(
                    &s,
                    &spec("host"),
                    &w,
                    None,
                    &Cancel::default(),
                    &clock(now, 0),
                )
                .await;
                (
                    r.map(|o| o.state).map_err(|e| e.to_string()),
                    s.store.action_history().unwrap().len(),
                )
            }
        };
        let crashed = [("x", Approved), ("x", Started), ("x", Interrupted)];
        let (r, rows) = run_at(limit - 1, &crashed).await;
        assert_eq!(
            r,
            Err(format!(
                "an earlier action (x) may still be running until {}; steward starts no other \
                 action before then",
                format_utc(limit)
            ))
        );
        assert_eq!(rows, 3, "nothing recorded");
        assert_eq!(run_at(limit, &crashed).await.0, Ok(Verified));
        // Left open by a crash during the command: recovery makes it interrupted, so it counts.
        let open = [("x", Approved), ("x", Started)];
        assert!(run_at(limit - 1, &open).await.0.is_err());
        // Only an interrupted command may still run.
        let never_ran = [("x", Approved), ("x", Interrupted)];
        assert_eq!(run_at(limit - 1, &never_ran).await.0, Ok(Verified));
        let failed = [("x", Approved), ("x", Started), ("x", Failed)];
        assert_eq!(run_at(limit - 1, &failed).await.0, Ok(Verified));
        let again = [
            ("x", Approved),
            ("x", Started),
            ("x", Interrupted),
            ("x", Approved),
            ("x", Refused),
        ];
        assert_eq!(run_at(limit - 1, &again).await.0, Ok(Verified));
    }

    #[tokio::test]
    async fn one_action_at_a_time() {
        let s = setup();
        let held = lock(&s.lock).unwrap();
        let e = lock(&s.lock).unwrap_err();
        assert_eq!(e.to_string(), "another steward action is running");
        let w = world(Some("7.6.2"), Some("7.6.3"), exit(0, "", ""), true);
        let r = apply(
            &s,
            &spec("host"),
            &w,
            None,
            &Cancel::default(),
            &clock(1, 1),
        )
        .await;
        assert_eq!(
            r.unwrap_err().to_string(),
            "another steward action is running"
        );
        assert!(
            s.store.action_history().unwrap().is_empty(),
            "nothing recorded"
        );
        assert!(w.1.calls().is_empty());
        drop(held);
        let r = apply(
            &s,
            &spec("host"),
            &w,
            None,
            &Cancel::default(),
            &clock(1, 1),
        )
        .await;
        assert_eq!(r.unwrap().state, ActionState::Verified);
    }

    fn reinstall(id: &str, status: Status) -> Reinstall {
        Reinstall {
            id: id.into(),
            of: "0123456789ab".into(),
            machine: "pc".into(),
            environment: "host".into(),
            key: format!("npm:{NPM_CMD}:semver"),
            manager: Manager::Npm,
            package: "semver".into(),
            installed: "7.6.3".into(),
            target: "7.6.2".into(),
            command: Line {
                argv: vec![NPM_CMD.into(), "install".into()],
                line: String::new(),
                run_in: String::new(),
            },
            contacts: String::new(),
            runs_code: String::new(),
            verification: String::new(),
            timeout_secs: 600,
            status,
            why: "the policy gives Level 1; run it yourself".into(),
        }
    }

    #[test]
    fn only_an_id_prepared_for_approval_is_chosen() {
        let plan = Plan {
            environments: vec![("host".into(), 0), ("wsl:Ubuntu-26.04".into(), 0)],
            reinstalls: vec![
                reinstall("aaaaaaaaaaaa", Status::PreparedForApproval),
                reinstall("bbbbbbbbbbbb", Status::Recommended),
            ],
            ..Plan::default()
        };
        assert!(matches!(
            choose(&plan, "aaaaaaaaaaaa"),
            Ok(Chosen::Reinstall(r)) if r.id == "aaaaaaaaaaaa"
        ));
        assert_eq!(
            choose(&plan, "bbbbbbbbbbbb").unwrap_err().to_string(),
            "action bbbbbbbbbbbb is recommended: the policy gives Level 1; run it yourself; \
             steward runs only an action prepared for approval"
        );
        assert_eq!(
            choose(&plan, "cccccccccccc").unwrap_err().to_string(),
            "no action cccccccccccc in the plan for host, wsl:Ubuntu-26.04; it changes with every \
             scan, check or policy change: run `steward plan` again"
        );
        let spec = Spec::of_reinstall(&plan.reinstalls[0]);
        assert_eq!(
            (spec.unix, spec.own_dir_first, spec.timeout_secs),
            (false, false, 600)
        );
        assert_eq!(spec.program, NPM_CMD);
    }

    #[test]
    fn an_action_runs_only_on_answers_from_the_last_24_hours() {
        let now = 100 * DAY_MS;
        assert!(fresh(Some(now - DAY_MS), "host", now).is_ok());
        assert_eq!(
            fresh(Some(now - DAY_MS - 1), "wsl:Debian", now)
                .unwrap_err()
                .to_string(),
            format!(
                "the answers behind this action are from {}; run `steward check --env wsl:Debian` first",
                format_utc(now - DAY_MS - 1)
            )
        );
        assert!(
            fresh(None, "host", now)
                .unwrap_err()
                .to_string()
                .contains("steward check")
        );
    }
}
