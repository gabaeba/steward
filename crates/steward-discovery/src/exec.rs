//! Process execution for discovery. Commands are always argv arrays; no shell string is ever
//! built from discovered data.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use steward_core::text::clean;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);
/// Larger outputs are truncated; a child that keeps writing blocks and hits the timeout.
pub const OUTPUT_LIMIT: u64 = 32 * 1024 * 1024;

/// Environment set for every probe so version queries do not install, download or update
/// anything as a side effect.
pub const GUARD_ENV: &[(&str, &str)] = &[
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
    ("npm_config_offline", "true"),
    ("UV_OFFLINE", "1"),
    ("PIP_DISABLE_PIP_VERSION_CHECK", "1"),
    ("PIP_NO_INPUT", "1"),
];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandOutput {
    /// `None` when the process was terminated by a signal.
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl CommandOutput {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }

    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }

    /// Short description of a failed run, without the control characters its output can have.
    pub fn failure(&self) -> String {
        let code = self
            .code
            .map_or("killed by signal".to_string(), |c| format!("exit {c}"));
        let first = self
            .stderr_text()
            .lines()
            .chain(self.stdout_text().lines())
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(|l| clean(l).chars().take(120).collect::<String>());
        match first {
            Some(line) => format!("{code}: {line}"),
            None => code,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExecError {
    #[error("program not found")]
    NotFound,
    #[error("timed out after {}s", .0.as_secs())]
    Timeout(Duration),
    #[error("refused to run: {0}")]
    Rejected(String),
    #[error("{0}")]
    Io(String),
}

/// Runs one program with arguments. Implemented by the host runner, the WSL runner and the
/// fixture runner used in tests.
pub trait Exec: Sync {
    fn run(
        &self,
        program: &str,
        args: &[&str],
    ) -> impl Future<Output = Result<CommandOutput, ExecError>> + Send;
}

/// Runs a constant POSIX script with positional arguments: `/bin/sh -c SCRIPT sh ARGS...`.
/// Data only ever travels as positional arguments, never inside the script text.
pub async fn sh<E: Exec>(
    exec: &E,
    script: &str,
    args: &[&str],
) -> Result<CommandOutput, ExecError> {
    let mut argv = vec!["-c", script, "sh"];
    argv.extend_from_slice(args);
    exec.run("/bin/sh", &argv).await
}

/// Runs programs on the machine steward itself runs on.
#[derive(Debug, Clone)]
pub struct HostExec {
    cwd: PathBuf,
    timeout: Duration,
    /// Each probe in its own process group (unix), so Ctrl+C at the terminal does not reach it.
    #[cfg(unix)]
    own_group: bool,
}

impl HostExec {
    /// `cwd` should be an empty directory so project files (rust-toolchain.toml, global.json,
    /// .tool-versions, package.json) cannot change what a probe does.
    pub fn new(cwd: PathBuf) -> Self {
        Self {
            cwd,
            timeout: DEFAULT_TIMEOUT,
            #[cfg(unix)]
            own_group: false,
        }
    }

    /// Starts every probe in its own process group on unix, off the terminal's Ctrl+C: for the
    /// probes of a maintenance action, which steward must finish whatever the user presses.
    /// Windows probes already run without a console (`CREATE_NO_WINDOW`).
    pub fn in_own_group(self) -> Self {
        #[cfg(unix)]
        return Self {
            own_group: true,
            ..self
        };
        #[cfg(not(unix))]
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

impl Exec for HostExec {
    async fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput, ExecError> {
        if !Path::new(program).is_absolute() {
            return Err(ExecError::Rejected(format!(
                "not an absolute path: {program}"
            )));
        }
        let mut cmd = Command::new(program);
        cmd.args(args)
            .current_dir(&self.cwd)
            .envs(GUARD_ENV.iter().copied());
        #[cfg(unix)]
        if self.own_group {
            cmd.process_group(0);
        }
        collect(cmd, self.timeout).await
    }
}

/// Runs programs inside one WSL distro through `wsl.exe -d <distro> --cd / --exec`.
/// Never used from inside WSL. The distro must already be running unless the caller decided
/// otherwise; `wsl.exe` starts a stopped distro.
#[derive(Debug, Clone)]
pub struct WslExec {
    distro: String,
    wsl: PathBuf,
    cwd: PathBuf,
    timeout: Duration,
}

impl WslExec {
    pub fn new(distro: &str, cwd: PathBuf) -> Self {
        Self {
            distro: distro.to_string(),
            wsl: wsl_exe(),
            cwd,
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// The argv passed to `wsl.exe`. Guards are set with `/usr/bin/env` inside the distro.
    pub fn argv<'a>(
        &'a self,
        program: &'a str,
        args: &[&'a str],
    ) -> Result<Vec<String>, ExecError> {
        if !valid_distro_name(&self.distro) {
            return Err(ExecError::Rejected(format!(
                "invalid distro name: {}",
                self.distro
            )));
        }
        // `env` would treat `a=b` as an assignment and `-x` as an option.
        if !program.starts_with('/') || program.contains('=') {
            return Err(ExecError::Rejected(format!(
                "not an absolute path: {program}"
            )));
        }
        let mut argv: Vec<String> = ["-d", &self.distro, "--cd", "/", "--exec", "/usr/bin/env"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        argv.extend(GUARD_ENV.iter().map(|(k, v)| format!("{k}={v}")));
        argv.push(program.to_string());
        argv.extend(args.iter().map(|s| s.to_string()));
        Ok(argv)
    }
}

impl Exec for WslExec {
    async fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput, ExecError> {
        let argv = self.argv(program, args)?;
        let mut cmd = Command::new(&self.wsl);
        cmd.args(argv).current_dir(&self.cwd).env("WSL_UTF8", "1");
        collect(cmd, self.timeout).await
    }
}

/// WSL distro names are letters, digits, `.`, `_` and `-`.
pub fn valid_distro_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// `%SystemRoot%\System32\wsl.exe`, absolute so PATH cannot redirect it.
pub fn wsl_exe() -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    PathBuf::from(root).join("System32").join("wsl.exe")
}

async fn collect(mut cmd: Command, timeout: Duration) -> Result<CommandOutput, ExecError> {
    tracing::debug!(command = ?cmd.as_std(), "exec");
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no console flash for probes.
    let mut child = cmd.spawn().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => ExecError::NotFound,
        _ => ExecError::Io(e.to_string()),
    })?;
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(ExecError::Io("child pipes unavailable".into()));
    };
    let work = async {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let (mut so, mut se) = (stdout.take(OUTPUT_LIMIT), stderr.take(OUTPUT_LIMIT));
        let (r1, r2, status) = tokio::join!(
            so.read_to_end(&mut out),
            se.read_to_end(&mut err),
            child.wait()
        );
        r1.and(r2).map_err(|e| ExecError::Io(e.to_string()))?;
        let status = status.map_err(|e| ExecError::Io(e.to_string()))?;
        Ok(CommandOutput {
            code: status.code(),
            stdout: out,
            stderr: err,
        })
    };
    // On timeout `work` and then `child` are dropped; kill_on_drop terminates the process.
    tokio::time::timeout(timeout, work)
        .await
        .map_err(|_| ExecError::Timeout(timeout))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wsl_argv_passes_data_as_separate_arguments() {
        let w = WslExec::new("Ubuntu-26.04", PathBuf::from("."));
        let argv = w
            .argv("/bin/sh", &["-c", "echo \"$1\"", "sh", "a b; rm -rf /"])
            .unwrap();
        assert_eq!(
            &argv[..6],
            ["-d", "Ubuntu-26.04", "--cd", "/", "--exec", "/usr/bin/env"]
        );
        assert!(argv.contains(&"RUSTUP_AUTO_INSTALL=0".to_string()));
        assert_eq!(
            &argv[argv.len() - 5..],
            ["/bin/sh", "-c", "echo \"$1\"", "sh", "a b; rm -rf /"]
        );
    }

    #[test]
    fn wsl_argv_rejects_unsafe_programs_and_names() {
        let w = WslExec::new("Ubuntu", PathBuf::from("."));
        assert!(w.argv("sh", &[]).is_err());
        assert!(w.argv("-i", &[]).is_err());
        assert!(w.argv("/x=y", &[]).is_err());
        let bad = WslExec::new("--shutdown", PathBuf::from("."));
        assert!(bad.argv("/bin/sh", &[]).is_err());
        assert!(
            !valid_distro_name("a b")
                && !valid_distro_name("")
                && valid_distro_name("docker-desktop")
        );
    }

    #[tokio::test]
    async fn host_exec_rejects_relative_programs() {
        let e = HostExec::new(std::env::temp_dir());
        assert!(matches!(
            e.run("git", &["--version"]).await,
            Err(ExecError::Rejected(_))
        ));
    }

    /// A probe of a maintenance action leads its own process group, so the terminal's Ctrl+C
    /// (sent to the foreground group) misses it; by default a probe stays in steward's group.
    #[cfg(unix)]
    #[tokio::test]
    async fn in_own_group_starts_each_probe_in_its_own_process_group() {
        // The shell prints its pid and its process group id.
        let script = "echo $$ $(ps -o pgid= -p $$)";
        let ids = |e: HostExec| async move {
            let out = e.run("/bin/sh", &["-c", script]).await.unwrap();
            let text = out.stdout_text();
            let ids: Vec<String> = text.split_whitespace().map(String::from).collect();
            assert_eq!(ids.len(), 2, "{text}");
            (ids[0].clone(), ids[1].clone())
        };
        let (pid, group) = ids(HostExec::new(PathBuf::from("/")).in_own_group()).await;
        assert_eq!(pid, group, "its own group");
        let (pid, group) = ids(HostExec::new(PathBuf::from("/"))).await;
        assert_ne!(pid, group, "steward's group");
    }

    #[tokio::test]
    async fn host_exec_reports_missing_program() {
        let e = HostExec::new(std::env::temp_dir());
        let missing = std::env::temp_dir().join("steward-definitely-missing-program.exe");
        let r = e.run(missing.to_str().unwrap(), &[]).await;
        assert_eq!(r, Err(ExecError::NotFound));
    }

    #[tokio::test]
    async fn host_exec_kills_slow_programs_on_timeout() {
        let e = HostExec::new(std::env::temp_dir()).with_timeout(Duration::from_millis(300));
        #[cfg(windows)]
        let (program, args) = (
            wsl_exe().with_file_name("PING.EXE"),
            ["-n", "10", "127.0.0.1"],
        );
        #[cfg(unix)]
        let (program, args) = (PathBuf::from("/bin/sleep"), ["10", "", ""]);
        let args: Vec<&str> = args.into_iter().filter(|a| !a.is_empty()).collect();
        let started = std::time::Instant::now();
        let r = e.run(program.to_str().unwrap(), &args).await;
        assert_eq!(r, Err(ExecError::Timeout(Duration::from_millis(300))));
        assert!(started.elapsed() < Duration::from_secs(5));
        // The history of scans knows a time limit by this text.
        let text = r.unwrap_err().to_string();
        assert!(text.contains(steward_core::history::TIMED_OUT), "{text}");
    }

    #[test]
    fn failure_summary_uses_first_output_line() {
        let stderr = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/versions/python-store-alias.stderr.txt"),
        )
        .unwrap();
        let out = CommandOutput {
            code: Some(9009),
            stdout: b"\n".to_vec(),
            stderr,
        };
        assert!(
            out.failure()
                .starts_with("exit 9009: Python was not found; run without arguments to install"),
            "{}",
            out.failure()
        );
        assert!(out.failure().len() <= "exit 9009: ".len() + 120);

        // It is shown on a terminal: nothing in it can move the cursor or change colors.
        let out = CommandOutput {
            code: Some(1),
            stdout: Vec::new(),
            stderr: b"\x1b[2J\x1b[31mnpm error\x07 code E404\r\n".to_vec(),
        };
        assert_eq!(out.failure(), "exit 1: [2J[31mnpm error code E404");
    }
}
