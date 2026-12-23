//! External tools: Java, the TLC jar (downloaded once, digest-checked) and
//! the Go frontend.

use std::path::{Path, PathBuf};
use std::time::Duration;

use potoca_core::process;
use potoca_tlaplus::tlc;
use sha2::{Digest, Sha256};

pub fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("POTOCA_HOME") {
        return PathBuf::from(d);
    }
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(std::env::temp_dir)
        .join("potoca")
}

pub fn default_jar_path() -> PathBuf {
    data_dir()
        .join("tools/tlc")
        .join(tlc::TLC_VERSION)
        .join("tla2tools.jar")
}

pub fn sha256_file(p: &Path) -> std::io::Result<String> {
    Ok(sha256(&std::fs::read(p)?))
}

pub fn sha256(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// Resolve the TLC jar: trusted project setting, `POTOCA_TLC_JAR`, or the managed copy.
pub fn locate_jar(configured: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = configured {
        return p.is_file().then(|| p.to_path_buf());
    }
    if let Some(p) = std::env::var_os("POTOCA_TLC_JAR") {
        let p = PathBuf::from(p);
        return p.is_file().then_some(p);
    }
    let p = default_jar_path();
    p.is_file().then_some(p)
}

pub fn locate_java(configured: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = configured {
        return p.is_file().then(|| p.to_path_buf());
    }
    if let Some(home) = std::env::var_os("JAVA_HOME") {
        let p = PathBuf::from(home).join("bin/java");
        if p.is_file() {
            return Some(p);
        }
    }
    process::which("java")
}

/// `java -version` major version.
pub fn java_major(java: &Path) -> Option<u32> {
    let mut cmd = process::command(java);
    cmd.arg("-version");
    let out = process::run(cmd, Duration::from_secs(20), None).ok()?;
    let text = format!("{}{}", out.stderr, out.stdout);
    let quoted = text.split('"').nth(1)?;
    let mut parts = quoted.split('.');
    let first: u32 = parts.next()?.parse().ok()?;
    if first == 1 {
        parts.next()?.parse().ok()
    } else {
        Some(first)
    }
}

/// What identifies a Java for the cache: the launcher and what it says about
/// itself.
pub fn java_fingerprint(java: &Path) -> String {
    let mut cmd = process::command(java);
    cmd.arg("-version");
    let version = process::run(cmd, Duration::from_secs(20), None)
        .map(|o| format!("{:?}{}{}", o.status, o.stdout, o.stderr))
        .unwrap_or_default();
    let launcher = sha256_file(java).unwrap_or_default();
    sha256(format!("{launcher}{version}").as_bytes())
}

/// Download the pinned TLC release and verify its SHA-256 digest.
pub fn install_tlc() -> Result<PathBuf, String> {
    let dest = default_jar_path();
    if dest.is_file()
        && sha256_file(&dest)
            .map(|h| h == tlc::TLC_SHA256)
            .unwrap_or(false)
    {
        return Ok(dest);
    }
    let curl = process::which("curl").ok_or("`curl` is required to download TLC")?;
    let dir = dest.parent().expect("has parent");
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    // Installs may run at the same time. The file is deleted unless it is
    // what was asked for.
    let partial = tempfile::Builder::new()
        .prefix("tla2tools.jar.")
        .suffix(".partial")
        .tempfile_in(dir)
        .map_err(|e| e.to_string())?;
    let mut cmd = process::command(curl);
    cmd.args([
        "--fail",
        "--location",
        "--silent",
        "--show-error",
        "--proto",
        "=https",
        "--output",
    ])
    .arg(partial.path())
    .arg(tlc::TLC_URL);
    let out = process::run(cmd, Duration::from_secs(600), None).map_err(|e| e.to_string())?;
    if !out.success() {
        return Err(format!("download failed: {}", out.stderr.trim()));
    }
    let digest = sha256_file(partial.path()).map_err(|e| e.to_string())?;
    if digest != tlc::TLC_SHA256 {
        return Err(format!(
            "digest mismatch for {}: expected {}, got {digest}; the file was discarded",
            tlc::TLC_URL,
            tlc::TLC_SHA256
        ));
    }
    #[cfg(unix)]
    std::fs::set_permissions(
        partial.path(),
        std::os::unix::fs::PermissionsExt::from_mode(0o644),
    )
    .map_err(|e| e.to_string())?;
    partial.persist(&dest).map_err(|e| e.to_string())?;
    Ok(dest)
}
