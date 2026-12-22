//! Running external tools (Go frontend, TLC, `go test`) with a timeout, a
//! scrubbed environment and captured output.
//!
//! The analysed repository is treated as untrusted: tools run with an explicit
//! environment allow-list instead of inheriting every variable (so tokens in
//! the developer's shell are not exposed), and are killed with everything they
//! started when they exceed their time or output budget.

use std::io::{ErrorKind, Read};
use std::path::Path;
use std::process::{Child, Command, Stdio};
#[cfg(unix)]
use std::sync::Once;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, PoisonError};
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
    #[error("{program} wrote more than {limit} bytes of output")]
    TooMuchOutput { program: String, limit: usize },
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
    "CARGO_HOME",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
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

/// Most output of one stream that a tool may write.
pub const MAX_OUTPUT: usize = 64 << 20;

/// How long to wait for the end of the output once every process is gone.
const DRAIN: Duration = Duration::from_secs(2);

/// Run `cmd` to completion or until `timeout`, capturing output. Processes
/// that it started and left behind are killed. One that moved to another
/// process group survives, but is not waited for.
pub fn run(cmd: Command, timeout: Duration, cwd: Option<&Path>) -> Result<Output, ProcessError> {
    run_limited(cmd, timeout, cwd, MAX_OUTPUT)
}

fn run_limited(
    mut cmd: Command,
    timeout: Duration,
    cwd: Option<&Path>,
    limit: usize,
) -> Result<Output, ProcessError> {
    let program = format!("{:?}", cmd.get_program());
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let start = Instant::now();
    let (mut child, group) = Group::spawn(&mut cmd).map_err(|source| ProcessError::Spawn {
        program: program.clone(),
        source,
    })?;
    let out = Capture::start(child.stdout.take().expect("piped stdout"), limit, &group);
    let err = Capture::start(child.stderr.take().expect("piped stderr"), limit, &group);
    let waited = child.wait_timeout(timeout);
    group.kill();
    let (status, timed_out) = match waited {
        Ok(Some(st)) => (st.code(), false),
        other => {
            let _ = child.kill();
            let st = child.wait().ok();
            other.map_err(|source| ProcessError::Io {
                program: program.clone(),
                source,
            })?;
            (st.and_then(|s| s.code()), true)
        }
    };
    let elapsed = start.elapsed();
    let deadline = Instant::now() + DRAIN;
    match (out.finish(deadline), err.finish(deadline)) {
        (Some(stdout), Some(stderr)) => Ok(Output {
            status,
            stdout,
            stderr,
            timed_out,
            elapsed,
        }),
        // Part of an output is not a result.
        _ => Err(ProcessError::TooMuchOutput { program, limit }),
    }
}

/// What a stream has written so far.
struct Capture {
    /// `None` once there was more than the limit.
    bytes: Arc<Mutex<Option<Vec<u8>>>>,
    done: Receiver<()>,
}

impl Capture {
    fn start(mut from: impl Read + Send + 'static, limit: usize, group: &Group) -> Self {
        let bytes = Arc::new(Mutex::new(Some(Vec::new())));
        let (finished, done) = channel::<()>();
        let (all, group) = (Arc::clone(&bytes), group.id());
        std::thread::spawn(move || {
            let _finished = finished; // dropped at the end
            let mut chunk = vec![0; 1 << 16];
            loop {
                let n = match from.read(&mut chunk) {
                    Ok(0) => return,
                    Ok(n) => n,
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => return,
                };
                let mut all = all.lock().unwrap_or_else(PoisonError::into_inner);
                match all.as_mut() {
                    Some(v) if v.len() + n <= limit => v.extend_from_slice(&chunk[..n]),
                    _ => {
                        *all = None;
                        kill_group(group);
                        return;
                    }
                }
            }
        });
        Capture { bytes, done }
    }

    /// The text, or `None` if there was too much. A process that escaped may
    /// keep the stream open: do not wait for it.
    fn finish(self, deadline: Instant) -> Option<String> {
        let left = deadline.saturating_duration_since(Instant::now());
        let _ = self.done.recv_timeout(left);
        let mut bytes = self.bytes.lock().unwrap_or_else(PoisonError::into_inner);
        let bytes = bytes.take()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }
}

/// Process groups that are running, for the signal handler.
static RUNNING: [AtomicI32; 64] = [const { AtomicI32::new(0) }; 64];

/// A child and everything it starts.
struct Group {
    id: i32,
    slot: Option<&'static AtomicI32>,
}

impl Group {
    #[cfg(unix)]
    fn spawn(cmd: &mut Command) -> std::io::Result<(Child, Group)> {
        use std::os::unix::process::CommandExt;
        kill_children_on_signals();
        let child = cmd.process_group(0).spawn()?;
        let id = i32::try_from(child.id()).unwrap_or(0);
        let free = |s: &&AtomicI32| {
            s.compare_exchange(0, id, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        };
        let slot = RUNNING.iter().find(free);
        Ok((child, Group { id, slot }))
    }

    #[cfg(not(unix))]
    fn spawn(cmd: &mut Command) -> std::io::Result<(Child, Group)> {
        Ok((cmd.spawn()?, Group { id: 0, slot: None }))
    }

    fn id(&self) -> i32 {
        self.id
    }

    fn kill(&self) {
        kill_group(self.id);
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(slot) = self.slot {
            slot.store(0, Ordering::SeqCst);
        }
    }
}

/// Safe to call in a signal handler.
fn kill_group(id: i32) {
    #[cfg(unix)]
    if id > 1 {
        // SAFETY: `kill` has no memory effects. The group is one that this
        // process created; if it is gone, the call fails.
        unsafe { libc::kill(-id, libc::SIGKILL) };
    }
    #[cfg(not(unix))]
    let _ = id;
}

/// Children are in groups of their own, so Ctrl-C in a terminal does not
/// reach them. Signals that end Potoca end them too.
#[cfg(unix)]
fn kill_children_on_signals() {
    extern "C" fn end(signal: libc::c_int) {
        for slot in &RUNNING {
            kill_group(slot.load(Ordering::SeqCst));
        }
        // SAFETY: both functions may be called in a signal handler. The
        // default action ends the process when this handler returns.
        unsafe {
            libc::signal(signal, libc::SIG_DFL);
            libc::raise(signal);
        }
    }
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT] {
            // SAFETY: `old` is a valid place for the current action, and
            // `end` only does what a signal handler may do. An ignored
            // signal (`nohup`) stays ignored.
            unsafe {
                let mut old: libc::sigaction = std::mem::zeroed();
                if libc::sigaction(signal, std::ptr::null(), &mut old) == 0
                    && old.sa_sigaction == libc::SIG_DFL
                {
                    let handler = end as extern "C" fn(libc::c_int);
                    libc::signal(signal, handler as libc::sighandler_t);
                }
            }
        }
    });
}

/// Find an executable on PATH. Entries relative to the current directory are
/// skipped, as Go does: that directory may be the analysed repository.
pub fn which(name: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .filter(|d| d.is_absolute())
        .map(|d| d.join(name))
        .find(|p| is_program(p))
}

fn is_program(path: &Path) -> bool {
    #[cfg(unix)]
    let runs = |m: &std::fs::Metadata| {
        std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o111 != 0
    };
    #[cfg(not(unix))]
    let runs = |_: &std::fs::Metadata| true;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && runs(&m))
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

    fn sh(script: &str) -> Command {
        let mut cmd = command("sh");
        cmd.args(["-c", script]);
        cmd
    }

    #[test]
    fn children_of_a_child_end_with_it() {
        let alive = |pid: &str| {
            let mut kill = Command::new("kill");
            kill.args(["-0", pid.trim()]).stderr(Stdio::null());
            kill.status().unwrap().success()
        };
        // Both keep the pipes open. The second child ends at once.
        for (script, timed_out) in [
            ("sleep 30 & echo $!; wait", true),
            ("sleep 30 & echo $!", false),
        ] {
            let start = Instant::now();
            let out = run(sh(script), Duration::from_millis(500), None).unwrap();
            assert_eq!(out.timed_out, timed_out, "{script}");
            assert!(start.elapsed() < Duration::from_secs(10), "{script}");
            while alive(&out.stdout) {
                assert!(start.elapsed() < Duration::from_secs(10), "{script}");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_process_that_escapes_is_not_waited_for() {
        let start = Instant::now();
        let script = "setsid sleep 15 & echo started; wait";
        let out = run(sh(script), Duration::from_millis(500), None).unwrap();
        assert!(out.timed_out);
        assert_eq!(out.stdout, "started\n");
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn too_much_output_is_an_error() {
        let start = Instant::now();
        let limit = Duration::from_secs(20);
        for script in ["yes", "yes >&2"] {
            let r = run_limited(sh(script), limit, None, 1 << 16);
            assert!(matches!(r, Err(ProcessError::TooMuchOutput { .. })));
        }
        assert!(start.elapsed() < limit);
        let out = run_limited(sh("printf 12345678"), limit, None, 8).unwrap();
        assert_eq!(out.stdout, "12345678");
    }
}
