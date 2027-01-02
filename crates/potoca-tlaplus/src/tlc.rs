//! Running the official TLC model checker and reading its results.
//!
//! TLC runs in `-tool` mode (machine-readable message codes), with one worker
//! and fixed fingerprint/seed by default so runs are reproducible, and dumps
//! counterexamples as JSON (`-dumpTrace json`, TLC >= 1.8).

use std::path::{Path, PathBuf};
use std::time::Duration;

use potoca_core::process;

/// The build of TLC that Potoca is tested against. The TLA+ project replaces
/// the file of its 1.8.0 release with new builds, so this is an unmodified
/// copy of the tested one (ADR 0018). The digest is what makes it trusted, not
/// the address.
pub const TLC_VERSION: &str = "1.8.0";
pub const TLC_URL: &str = "https://github.com/lucaswilliameufrasio/potoca/releases/download/tlc-1.8.0-7c00e6c/tla2tools.jar";
pub const TLC_SHA256: &str = "b6cd3c359d6b9f5ee8af6699fb8e0e87606cbbff644954fbe79fd8f4b68da6f7";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sandbox {
    /// Use `unshare -rn` (no network) when available, otherwise run directly.
    Auto,
    Off,
    /// Refuse to run without the network sandbox.
    Required,
}

#[derive(Debug, Clone)]
pub struct TlcConfig {
    pub java: PathBuf,
    pub jar: PathBuf,
    pub workers: u32,
    pub heap_mb: u32,
    pub timeout: Duration,
    pub sandbox: Sandbox,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stats {
    pub generated: Option<u64>,
    pub distinct: Option<u64>,
    pub depth: Option<u64>,
    pub fingerprint_collision: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// Every reachable state satisfies the checked invariants.
    NoError,
    /// An invariant failed; `trace` is TLC's JSON counterexample.
    Violated {
        invariant: String,
        trace: serde_json::Value,
    },
    /// A value left the range TLC can represent (32-bit integers) or the
    /// model could not represent a Go value. No verdict.
    OutOfRange {
        message: String,
    },
    Timeout,
    Error {
        message: String,
    },
}

#[derive(Debug, Clone)]
pub struct Run {
    pub outcome: Outcome,
    pub stats: Stats,
    pub version: Option<String>,
    pub sandboxed: bool,
    pub elapsed: Duration,
    pub output_tail: String,
}

#[derive(Debug, thiserror::Error)]
pub enum TlcError {
    #[error(transparent)]
    Process(#[from] process::ProcessError),
    #[error("i/o error in {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("the network sandbox is required but `unshare -rn` is not usable here")]
    SandboxUnavailable,
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> TlcError + '_ {
    move |source| TlcError::Io {
        path: path.display().to_string(),
        source,
    }
}

/// Whether `unshare -rn` works on this machine (Linux user namespaces).
pub fn sandbox_available() -> bool {
    if !cfg!(target_os = "linux") {
        return false;
    }
    let Some(unshare) = process::which("unshare") else {
        return false;
    };
    let mut cmd = process::command(unshare);
    cmd.args(["-rn", "true"]);
    process::run(cmd, Duration::from_secs(5), None)
        .map(|o| o.success())
        .unwrap_or(false)
}

/// Write the model to `workdir` and run TLC on it.
pub fn run(
    cfg: &TlcConfig,
    workdir: &Path,
    module: &str,
    tla: &str,
    tlc_cfg: &str,
) -> Result<Run, TlcError> {
    std::fs::create_dir_all(workdir).map_err(io(workdir))?;
    let tla_path = workdir.join(format!("{module}.tla"));
    let cfg_path = workdir.join(format!("{module}.cfg"));
    let trace_path = workdir.join("trace.json");
    let _ = std::fs::remove_file(&trace_path);
    std::fs::write(&tla_path, tla).map_err(io(&tla_path))?;
    std::fs::write(&cfg_path, tlc_cfg).map_err(io(&cfg_path))?;
    let tmp = workdir.join("tmp");
    std::fs::create_dir_all(&tmp).map_err(io(&tmp))?;

    let sandboxed = match cfg.sandbox {
        Sandbox::Off => false,
        Sandbox::Auto => sandbox_available(),
        Sandbox::Required => {
            if !sandbox_available() {
                return Err(TlcError::SandboxUnavailable);
            }
            true
        }
    };
    let mut java_args: Vec<String> = vec![
        format!("-Xmx{}m", cfg.heap_mb),
        "-XX:+UseParallelGC".into(),
        format!("-Djava.io.tmpdir={}", tmp.display()),
        "-Dtlc2.TLC.ide=potoca".into(),
        "-cp".into(),
        cfg.jar.display().to_string(),
        "tlc2.TLC".into(),
        "-tool".into(),
        "-deadlock".into(),
        "-workers".into(),
        cfg.workers.to_string(),
        "-fp".into(),
        "0".into(),
        "-seed".into(),
        "0".into(),
        "-cleanup".into(),
        "-metadir".into(),
        workdir.join("states").display().to_string(),
        "-dumpTrace".into(),
        "json".into(),
        trace_path.display().to_string(),
        "-config".into(),
        cfg_path.display().to_string(),
        tla_path.display().to_string(),
    ];
    let mut cmd = if sandboxed {
        let mut c = process::command(process::which("unshare").expect("checked"));
        c.arg("-rn").arg(&cfg.java);
        c
    } else {
        process::command(&cfg.java)
    };
    cmd.args(java_args.drain(..));
    let out = process::run(cmd, cfg.timeout, Some(workdir))?;
    let text = format!("{}\n{}", out.stdout, out.stderr);
    let stats = parse_stats(&text);
    let version = parse_version(&text);
    let tail: String = {
        let lines: Vec<&str> = text.lines().filter(|l| !l.starts_with("@!@!@")).collect();
        lines[lines.len().saturating_sub(40)..].join("\n")
    };
    let outcome = if out.timed_out {
        Outcome::Timeout
    } else {
        classify(&text, out.status, &trace_path)
    };
    Ok(Run {
        outcome,
        stats,
        version,
        sandboxed,
        elapsed: out.elapsed,
        output_tail: tail,
    })
}

/// A message printed by TLC in tool mode.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub code: u32,
    pub level: u32,
    pub body: String,
}

/// Split tool-mode output into messages.
pub fn messages(text: &str) -> Vec<Message> {
    let mut out = Vec::new();
    let mut cur: Option<(u32, u32, Vec<&str>)> = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("@!@!@STARTMSG ") {
            let head = rest.trim_end_matches(" @!@!@");
            let mut it = head.split(':');
            let code = it.next().and_then(|c| c.trim().parse().ok()).unwrap_or(0);
            let level = it.next().and_then(|c| c.trim().parse().ok()).unwrap_or(0);
            cur = Some((code, level, Vec::new()));
        } else if line.starts_with("@!@!@ENDMSG") {
            if let Some((code, level, body)) = cur.take() {
                out.push(Message {
                    code,
                    level,
                    body: body.join("\n"),
                });
            }
        } else if let Some((_, _, body)) = cur.as_mut() {
            body.push(line);
        }
    }
    out
}

// TLC message codes (tlc2.output.EC / MP).
const MSG_VERSION: u32 = 2262;
const MSG_INVARIANT_VIOLATED_BEHAVIOR: u32 = 2110;
const MSG_INVARIANT_VIOLATED_INITIAL: u32 = 2107;
const MSG_SUCCESS: u32 = 2193;
const MSG_STATS: u32 = 2199;
const MSG_DEPTH: u32 = 2194;
const MSG_OVERFLOW: u32 = 2178;

fn classify(text: &str, status: Option<i32>, trace_path: &Path) -> Outcome {
    let msgs = messages(text);
    if text.contains("potoca:unrepresentable") {
        return Outcome::OutOfRange {
            message: "an unsigned value went below zero and cannot be represented in the model (enable checks.no_overflow to report it as a violation)".into(),
        };
    }
    if text.contains("potoca:time") {
        return Outcome::OutOfRange {
            message: "the code computed an instant or a duration that the model cannot represent: one that is not a whole number of clock steps, or is too far from both the start and the zero time.Time (the difference between those two saturates; only comparing it is supported)".into(),
        };
    }
    if let Some(m) = msgs.iter().find(|m| m.code == MSG_OVERFLOW) {
        return Outcome::OutOfRange {
            message: format!(
                "TLC integer range (32-bit) exceeded: {}. TLC cannot follow Go past this point, \
so there is no verdict. Use smaller, abstract values in the contract (initial state, domains), \
or set model.max_calls if a counter grows without bound",
                m.body.trim().trim_end_matches('.')
            ),
        };
    }
    for m in &msgs {
        if m.code == MSG_INVARIANT_VIOLATED_BEHAVIOR || m.code == MSG_INVARIANT_VIOLATED_INITIAL {
            let name = m
                .body
                .split_whitespace()
                .skip_while(|w| *w != "Invariant")
                .nth(1)
                .unwrap_or("")
                .to_string();
            let trace = std::fs::read_to_string(trace_path)
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or(serde_json::Value::Null);
            return Outcome::Violated {
                invariant: name,
                trace,
            };
        }
    }
    if msgs.iter().any(|m| m.code == MSG_SUCCESS) && status == Some(0) {
        return Outcome::NoError;
    }
    let errors: Vec<String> = msgs
        .iter()
        .filter(|m| m.level == 1 || (1000..2000).contains(&m.code))
        .map(|m| m.body.trim().to_string())
        .collect();
    let message = if errors.is_empty() {
        format!("TLC exited with status {status:?} without a verdict")
    } else {
        errors.join("\n")
    };
    Outcome::Error { message }
}

fn parse_version(text: &str) -> Option<String> {
    messages(text)
        .into_iter()
        .find(|m| m.code == MSG_VERSION)
        .map(|m| m.body.trim().to_string())
}

fn first_number(s: &str) -> Option<u64> {
    s.split(|c: char| !c.is_ascii_digit() && c != ',')
        .find(|w| !w.is_empty() && w.chars().any(|c| c.is_ascii_digit()))
        .and_then(|w| w.replace(',', "").parse().ok())
}

pub fn parse_stats(text: &str) -> Stats {
    let mut s = Stats::default();
    for m in messages(text) {
        match m.code {
            MSG_STATS => {
                // "N states generated, M distinct states found, 0 states left
                // on queue." Numbers may carry thousands separators.
                let body = m.body.replace(['\u{a0}', '\u{202f}'], "");
                let number_before = |marker: &str| -> Option<u64> {
                    let idx = body.find(marker)?;
                    let digits: String = body[..idx]
                        .trim_end()
                        .chars()
                        .rev()
                        .take_while(|c| c.is_ascii_digit() || *c == ',' || *c == '.' || *c == '\'')
                        .filter(char::is_ascii_digit)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect();
                    digits.parse().ok()
                };
                s.generated = number_before("states generated");
                s.distinct = number_before("distinct states");
            }
            MSG_DEPTH => s.depth = first_number(&m.body),
            // The success message carries TLC's estimate of the probability
            // that a fingerprint collision hid a state.
            MSG_SUCCESS => {
                s.fingerprint_collision = m
                    .body
                    .lines()
                    .find(|l| l.contains("calculated (optimistic)"))
                    .and_then(|l| l.split("val =").nth(1))
                    .map(|v| v.trim().to_string());
            }
            _ => {}
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "@!@!@STARTMSG 2262:0 @!@!@
TLC2 Version 2026.12.16.022133 (rev: 7c00e6c)
@!@!@ENDMSG 2262 @!@!@
@!@!@STARTMSG 2110:1 @!@!@
Invariant Inv_NoOverselling is violated.
@!@!@ENDMSG 2110 @!@!@
@!@!@STARTMSG 2199:0 @!@!@
1,234 states generated, 56 distinct states found, 0 states left on queue.
@!@!@ENDMSG 2199 @!@!@
@!@!@STARTMSG 2194:0 @!@!@
The depth of the complete state graph search is 7.
@!@!@ENDMSG 2194 @!@!@
@!@!@STARTMSG 2193:0 @!@!@
Model checking completed. No error has been found.
  Estimates of the probability that TLC did not check all reachable states
  because two distinct states had the same fingerprint:
  calculated (optimistic):  val = 7.5E-15
@!@!@ENDMSG 2193 @!@!@
";

    #[test]
    fn parses_tool_messages() {
        let msgs = messages(SAMPLE);
        assert_eq!(msgs.len(), 5);
        assert_eq!(msgs[1].code, 2110);
        assert_eq!(msgs[1].level, 1);
        let st = parse_stats(SAMPLE);
        assert_eq!(st.generated, Some(1234));
        assert_eq!(st.distinct, Some(56));
        assert_eq!(st.depth, Some(7));
        assert_eq!(st.fingerprint_collision.as_deref(), Some("7.5E-15"));
        assert_eq!(
            parse_version(SAMPLE).unwrap(),
            "TLC2 Version 2026.12.16.022133 (rev: 7c00e6c)"
        );
    }

    #[test]
    fn classifies_violation_with_name() {
        let o = classify(SAMPLE, Some(12), Path::new("/nonexistent"));
        match o {
            Outcome::Violated { invariant, .. } => assert_eq!(invariant, "Inv_NoOverselling"),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn overflow_is_never_success() {
        let text = "@!@!@STARTMSG 2178:1 @!@!@\nOverflow when computing 2147483600+100\n@!@!@ENDMSG 2178 @!@!@\n@!@!@STARTMSG 2193:0 @!@!@\nModel checking completed. No error has been found.\n@!@!@ENDMSG 2193 @!@!@\n";
        assert!(matches!(
            classify(text, Some(0), Path::new("/x")),
            Outcome::OutOfRange { .. }
        ));
    }

    #[test]
    fn missing_success_message_is_an_error() {
        assert!(matches!(
            classify("", Some(0), Path::new("/x")),
            Outcome::Error { .. }
        ));
    }
}
