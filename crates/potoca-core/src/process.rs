//! Running external tools (Go frontend, TLC, `go test`) with a timeout, a
//! scrubbed environment and captured output.
//!
//! The analysed repository is treated as untrusted: tools run with an explicit
//! environment allow-list instead of inheriting every variable (so tokens in
//! the developer's shell are not exposed), and are killed when they exceed
//! their time budget.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use wait_timeout::ChildExt;

#[derive(Debug)]
pub struct Output {
    pub status: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    pub elapsed: Duration,
}

impl Output {
    pub fn success(&self) -> bool {
        self.status == Some(0) && !self.timed_out
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ProcessError {
    #[error("could not start {program}: {source}")]
    Spawn {
        program: String,
        #[source]
        source: std::io::Error,
    },
    #[error("i/o error while running {program}: {source}")]
    Io {
        program: String,
        #[source]
        source: std::io::Error,
    },
}

/// Environment variables passed through to tools. Everything else is dropped.
pub const ENV_ALLOW_LIST: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LANG",
    "LC_ALL",
    "TMPDIR",
    "GOPATH",
    "GOROOT",
    "GOCACHE",
    "GOMODCACHE",
    "GOPROXY",
    "GOSUMDB",
    "GOPRIVATE",
    "GONOSUMDB",
    "GOFLAGS",
    "GOWORK",
    "JAVA_HOME",
    "XDG_CACHE_HOME",
];

/// Build a command with a scrubbed environment.
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(program);
    cmd.env_clear();
    for key in ENV_ALLOW_LIST {
        if let Ok(v) = std::env::var(key) {
            cmd.env(key, v);
        }
    }
    cmd
}

/// Run `cmd` to completion or until `timeout`, capturing output.
pub fn run(
    mut cmd: Command,
    timeout: Duration,
    cwd: Option<&Path>,
) -> Result<Output, ProcessError> {
    let program = format!("{:?}", cmd.get_program());
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let start = Instant::now();
    let mut child = cmd.spawn().map_err(|source| ProcessError::Spawn {
        program: program.clone(),
        source,
    })?;
    let mut out = child.stdout.take().expect("piped stdout");
    let mut err = child.stderr.take().expect("piped stderr");
    let out_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = out.read_to_end(&mut buf);
        buf
    });
    let err_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = err.read_to_end(&mut buf);
        buf
    });
    let waited = child
        .wait_timeout(timeout)
        .map_err(|source| ProcessError::Io {
            program: program.clone(),
            source,
        })?;
    let (status, timed_out) = match waited {
        Some(st) => (st.code(), false),
        None => {
            let _ = child.kill();
            let st = child.wait().ok();
            (st.and_then(|s| s.code()), true)
        }
    };
    let stdout = String::from_utf8_lossy(&out_thread.join().unwrap_or_default()).into_owned();
    let stderr = String::from_utf8_lossy(&err_thread.join().unwrap_or_default()).into_owned();
    Ok(Output {
        status,
        stdout,
        stderr,
        timed_out,
        elapsed: start.elapsed(),
    })
}

/// Find an executable on PATH. Entries relative to the current directory are
/// skipped, as Go does: that directory may be the analysed repository.
pub fn which(name: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .filter(|d| d.is_absolute())
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kills_on_timeout() {
        let mut cmd = command("sh");
        cmd.args(["-c", "sleep 5"]);
        let out = run(cmd, Duration::from_millis(200), None).unwrap();
        assert!(out.timed_out);
        assert!(!out.success());
    }

    #[test]
    fn scrubs_environment() {
        // SAFETY: test-only; no other thread in this test reads the variable.
        unsafe { std::env::set_var("POTOCA_TEST_SECRET", "x") };
        let mut cmd = command("sh");
        cmd.args(["-c", "echo ${POTOCA_TEST_SECRET:-absent}"]);
        let out = run(cmd, Duration::from_secs(5), None).unwrap();
        assert_eq!(out.stdout.trim(), "absent");
    }
}
