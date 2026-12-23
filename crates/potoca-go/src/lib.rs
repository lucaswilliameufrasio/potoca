//! Go language support: runs the Go frontend (a separate Go program built on
//! go/packages and go/ssa) and executes the real implementation through
//! `go test -overlay` for counterexample replay and differential testing.
//!
//! Nothing here writes into the analysed repository: generated test files are
//! injected with the Go toolchain's overlay mechanism from a temporary
//! directory.

use std::path::{Path, PathBuf};
use std::time::Duration;

use potoca_core::process;
use potoca_ir::Module;

pub mod harness;

#[derive(Debug, thiserror::Error)]
pub enum GoError {
    #[error("the Go toolchain (`go`) was not found on PATH")]
    NoGo,
    #[error(
        "the Go frontend binary was not found; set POTOCA_GO_FRONTEND, put potoca-go-frontend next to potoca or on PATH, or build it with `make frontend`"
    )]
    NoFrontend,
    #[error("building the Go frontend failed:\n{0}")]
    Build(String),
    #[error("the Go frontend failed to analyse the package:\n{0}")]
    Frontend(String),
    /// The contract names something that is not there.
    #[error("{0}")]
    Target(String),
    #[error("the implementation did not finish within {0:?}")]
    ExecTimeout(Duration),
    #[error("executing the implementation with `go test` failed:\n{0}")]
    Exec(String),
    #[error("the Go frontend timed out after {0:?}")]
    Timeout(Duration),
    #[error("the Go frontend produced invalid output: {0}")]
    Protocol(String),
    #[error(transparent)]
    Process(#[from] process::ProcessError),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}

/// Environment applied to every Go invocation on untrusted code:
/// no cgo (no C compiler runs), no automatic toolchain download.
pub fn go_command(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    let mut cmd = process::command(program);
    cmd.env("CGO_ENABLED", "0").env("GOTOOLCHAIN", "local");
    cmd
}

/// Source directory of the frontend in a development checkout.
#[cfg(debug_assertions)]
fn dev_source_dir() -> Option<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../frontends/go");
    dir.join("go.mod")
        .is_file()
        .then(|| dir.canonicalize().ok())
        .flatten()
}

#[cfg(not(debug_assertions))]
fn dev_source_dir() -> Option<PathBuf> {
    None
}

fn cache_dir() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(std::env::temp_dir)
        .join("potoca")
}

/// Content hash of the frontend sources, used to cache dev builds.
fn source_fingerprint(dir: &Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d)? {
            let p = e?.path();
            if p.is_dir() {
                stack.push(p);
            } else if matches!(
                p.extension().and_then(|x| x.to_str()),
                Some("go" | "mod" | "sum")
            ) {
                files.push(p);
            }
        }
    }
    files.sort();
    let mut h = Sha256::new();
    for f in files {
        h.update(
            f.strip_prefix(dir)
                .unwrap_or(&f)
                .to_string_lossy()
                .as_bytes(),
        );
        h.update(std::fs::read(&f)?);
    }
    Ok(hex::encode(&h.finalize()[..12]))
}

/// Locate (or, in a development checkout, build) the frontend binary.
pub fn locate_frontend(configured: Option<&Path>) -> Result<PathBuf, GoError> {
    if let Some(p) = configured {
        return if p.is_file() {
            Ok(p.to_path_buf())
        } else {
            Err(GoError::NoFrontend)
        };
    }
    if let Some(p) = std::env::var_os("POTOCA_GO_FRONTEND") {
        let p = PathBuf::from(p);
        return if p.is_file() {
            Ok(p)
        } else {
            Err(GoError::NoFrontend)
        };
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join("potoca-go-frontend");
        if sibling.is_file() {
            return Ok(sibling);
        }
    }
    if let Some(dir) = dev_source_dir() {
        let fp = source_fingerprint(&dir)?;
        let out = cache_dir()
            .join("go-frontend")
            .join(&fp)
            .join("potoca-go-frontend");
        if out.is_file() {
            return Ok(out);
        }
        let go = process::which("go").ok_or(GoError::NoGo)?;
        std::fs::create_dir_all(out.parent().expect("has parent"))?;
        // Build to a private name, then rename: concurrent runs may race.
        let tmp = out.with_extension(format!("tmp-{}", std::process::id()));
        let mut cmd = go_command(go);
        cmd.args(["build", "-trimpath", "-o"])
            .arg(&tmp)
            .arg("./cmd/potoca-go-frontend");
        let res = process::run(cmd, Duration::from_secs(300), Some(&dir))?;
        if !res.success() {
            let _ = std::fs::remove_file(&tmp);
            return Err(GoError::Build(format!("{}{}", res.stdout, res.stderr)));
        }
        std::fs::rename(&tmp, &out)?;
        return Ok(out);
    }
    process::which("potoca-go-frontend").ok_or(GoError::NoFrontend)
}

/// Whether the frontend loaded the package and did not find the target.
fn is_unknown_target(message: &str, type_name: &str) -> bool {
    let about = |rest: &str| {
        let rest = message.strip_prefix(rest);
        rest.and_then(|r| r.strip_prefix(type_name))
    };
    about("type ").is_some_and(|r| r.starts_with(" not found in package "))
        || about("").is_some_and(|r| r == " is not a named type" || r == " is not a struct type")
        || (message.starts_with("method ")
            && message.ends_with(&format!(" not found on *{type_name}")))
        || (message.starts_with("pattern ")
            && message.ends_with("a contract target must name exactly one"))
}

pub struct Frontend {
    pub binary: PathBuf,
    pub timeout: Duration,
}

impl Frontend {
    pub fn new(binary: PathBuf, timeout: Duration) -> Self {
        Frontend { binary, timeout }
    }

    fn invoke(
        &self,
        sub: &str,
        dir: &Path,
        package: &str,
        type_name: &str,
        methods: &[String],
        overlay: Option<&Path>,
    ) -> Result<String, GoError> {
        if process::which("go").is_none() {
            return Err(GoError::NoGo);
        }
        let mut cmd = go_command(&self.binary);
        cmd.arg(sub)
            .arg("-dir")
            .arg(dir)
            .arg("-package")
            .arg(package)
            .arg("-type")
            .arg(type_name);
        if !methods.is_empty() {
            cmd.arg("-methods").arg(methods.join(","));
        }
        if let Some(o) = overlay {
            cmd.arg("-overlay").arg(o);
        }
        let out = process::run(cmd, self.timeout, Some(dir))?;
        if out.timed_out {
            return Err(GoError::Timeout(self.timeout));
        }
        if !out.success() {
            let why = out.stderr.trim().to_string();
            return Err(if is_unknown_target(&why, type_name) {
                GoError::Target(why)
            } else {
                GoError::Frontend(why)
            });
        }
        Ok(out.stdout)
    }

    /// Extract the IR of `type_name` in `package` (resolved inside `dir`).
    pub fn extract(
        &self,
        dir: &Path,
        package: &str,
        type_name: &str,
        methods: &[String],
        overlay: Option<&Path>,
    ) -> Result<Module, GoError> {
        let raw = self.invoke("extract", dir, package, type_name, methods, overlay)?;
        let m: Module = serde_json::from_str(&raw).map_err(|e| GoError::Protocol(e.to_string()))?;
        m.validate().map_err(|e| GoError::Protocol(e.to_string()))?;
        Ok(m)
    }

    /// List source mutants of the given methods.
    pub fn mutants(
        &self,
        dir: &Path,
        package: &str,
        type_name: &str,
        methods: &[String],
    ) -> Result<Vec<Mutant>, GoError> {
        let raw = self.invoke("mutants", dir, package, type_name, methods, None)?;
        serde_json::from_str(&raw).map_err(|e| GoError::Protocol(e.to_string()))
    }

    pub fn version(&self) -> Result<u32, GoError> {
        let mut cmd = process::command(&self.binary);
        cmd.arg("version");
        let out = process::run(cmd, Duration::from_secs(10), None)?;
        let v: serde_json::Value =
            serde_json::from_str(&out.stdout).map_err(|e| GoError::Protocol(e.to_string()))?;
        v.get("protocol_version")
            .and_then(|x| x.as_u64())
            .map(|x| x as u32)
            .ok_or_else(|| GoError::Protocol("no protocol_version".into()))
    }
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct Mutant {
    pub id: String,
    pub method: String,
    pub file: String,
    pub start: usize,
    pub end: usize,
    pub original: String,
    pub replacement: String,
    pub line: u32,
    pub column: u32,
    pub operator: String,
}

impl Mutant {
    /// Apply the mutant to the file's contents.
    pub fn apply(&self, source: &str) -> Option<String> {
        if self.end > source.len() || source.get(self.start..self.end)? != self.original {
            return None;
        }
        Some(format!(
            "{}{}{}",
            &source[..self.start],
            self.replacement,
            &source[self.end..]
        ))
    }
}

/// Write a Go overlay file mapping `target` paths to replacement files.
pub fn write_overlay(dir: &Path, replace: &[(PathBuf, PathBuf)]) -> Result<PathBuf, GoError> {
    let map: serde_json::Map<String, serde_json::Value> = replace
        .iter()
        .map(|(t, r)| {
            (
                t.display().to_string(),
                serde_json::Value::String(r.display().to_string()),
            )
        })
        .collect();
    let path = dir.join("overlay.json");
    let text = serde_json::to_string_pretty(&serde_json::json!({ "Replace": map }))
        .map_err(|e| GoError::Protocol(e.to_string()))?;
    std::fs::write(&path, text)?;
    Ok(path)
}
