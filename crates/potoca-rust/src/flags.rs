//! Allow-listed Cargo rustflags. Repository strings are parsed and rebuilt;
//! they are never forwarded to rustc.

use std::path::{Path, PathBuf};

use crate::RustError;

/// Flags Cargo would pass to rustc for this crate, already rebuilt.
pub fn resolved_rustflags(dir: &Path) -> Result<Vec<String>, RustError> {
    let configs = cargo_configs(dir)?;
    let mut build = Vec::new();
    let mut target = Vec::new();
    let host = host_triple()?;
    refuse_compile_environment(&host)?;
    refuse_non_host_target(dir, &configs, &host)?;
    let mut seen = std::collections::BTreeSet::new();
    for config in &configs {
        load_config(
            &config.path,
            &config.dir,
            &host,
            &mut build,
            &mut target,
            &mut seen,
        )?;
    }
    let chosen = if target.is_empty() { build } else { target };
    let rebuilt = rebuild(&chosen)?;
    refuse_unpaired_debug_assertions(&rebuilt)?;
    Ok(rebuilt)
}

/// Extraction type-checks the host. A configured target that is not the host
/// would compile a different program, so it is refused.
fn refuse_non_host_target(dir: &Path, configs: &[ConfigFile], host: &str) -> Result<(), RustError> {
    let mut seen = std::collections::BTreeSet::new();
    for config in configs {
        config_build_target(&config.path, &config.dir, host, &mut seen)?;
    }
    let _ = dir;
    Ok(())
}

fn refuse_compile_environment(host: &str) -> Result<(), RustError> {
    for key in [
        "RUSTFLAGS",
        "CARGO_ENCODED_RUSTFLAGS",
        "CARGO_BUILD_RUSTFLAGS",
        "CARGO_BUILD_PROFILE",
        "RUSTC",
        "RUSTC_WRAPPER",
        "RUSTC_WORKSPACE_WRAPPER",
        "CARGO_BUILD_RUSTC",
        "CARGO_BUILD_RUSTC_WRAPPER",
        "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
    ] {
        if env_set(key) {
            return Err(RustError::Refused(format!(
                "environment variable {key} is set; Potoca does not apply {key}"
            )));
        }
    }
    if let Ok(target) = std::env::var("CARGO_BUILD_TARGET")
        && !target.is_empty()
        && target != host
    {
        return Err(RustError::Refused(format!(
            "environment variable CARGO_BUILD_TARGET is {target}, not the host {host}; Potoca extracts the host program"
        )));
    }
    for (key, value) in std::env::vars() {
        if value.is_empty() {
            continue;
        }
        if key.starts_with("CARGO_PROFILE_") {
            return Err(RustError::Refused(format!(
                "environment variable {key} is set; Potoca does not apply {key}"
            )));
        }
        if key.starts_with("CARGO_TARGET_")
            && (key.ends_with("_RUSTFLAGS") || key.ends_with("_LINKER") || key.ends_with("_RUNNER"))
        {
            return Err(RustError::Refused(format!(
                "environment variable {key} is set; Potoca does not apply {key}"
            )));
        }
    }
    Ok(())
}

fn env_set(key: &str) -> bool {
    std::env::var_os(key).is_some_and(|value| !value.is_empty())
}

fn refuse_unpaired_debug_assertions(flags: &[String]) -> Result<(), RustError> {
    let mut debug = false;
    let mut overflow = false;
    let mut i = 0;
    while i < flags.len() {
        if flags[i] == "-C"
            && let Some(spec) = flags.get(i + 1)
        {
            if spec.starts_with("debug-assertions=") {
                debug = true;
            }
            if spec.starts_with("overflow-checks=") {
                overflow = true;
            }
            i += 2;
            continue;
        }
        i += 1;
    }
    if debug && !overflow {
        return Err(RustError::Refused(
            "repository rustflag -C debug-assertions is set without -C overflow-checks beside it; Cargo then also changes overflow-checks".into(),
        ));
    }
    Ok(())
}

fn config_build_target(
    path: &Path,
    dir: &Path,
    host: &str,
    seen: &mut std::collections::BTreeSet<PathBuf>,
) -> Result<(), RustError> {
    let canon = path
        .canonicalize()
        .map_err(|e| RustError::Refused(format!("Cargo configuration {}: {e}", path.display())))?;
    if !seen.insert(canon) {
        return Err(RustError::Refused(format!(
            "Cargo configuration {} is included more than once",
            path.display()
        )));
    }
    let text = std::fs::read_to_string(path)?;
    let value: toml::Value = toml::from_str(&text)
        .map_err(|e| RustError::Refused(format!("{}: {e}", path.display())))?;
    let include_dir = path.parent().unwrap_or(dir);
    if let Some(includes) = value.get("include") {
        for included in include_paths(includes, include_dir)? {
            config_build_target(&included, dir, host, seen)?;
        }
    }
    if let Some(target) = value.get("build").and_then(|b| b.get("target")) {
        accept_host_target(target, host, path)?;
    }
    Ok(())
}

fn accept_host_target(target: &toml::Value, host: &str, path: &Path) -> Result<(), RustError> {
    let rendered = match target {
        toml::Value::String(name) if name == host => return Ok(()),
        toml::Value::Array(items) if items.len() == 1 && items[0].as_str() == Some(host) => {
            return Ok(());
        }
        toml::Value::String(name) => name.clone(),
        toml::Value::Array(items) => {
            let names: Vec<String> = items
                .iter()
                .map(|item| {
                    item.as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| item.to_string())
                })
                .collect();
            format!("[{}]", names.join(", "))
        }
        other => other.to_string(),
    };
    Err(RustError::Refused(format!(
        "Cargo [build] target {rendered} in {} is not the host {host}; Potoca extracts the host program",
        path.display()
    )))
}

/// Parse repository flags and emit only rebuilt allow-listed spellings.
pub fn rebuild(flags: &[String]) -> Result<Vec<String>, RustError> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < flags.len() {
        let flag = flags[i].as_str();
        if flag == "--cfg" {
            let Some(spec) = flags.get(i + 1) else {
                return Err(refused(flag));
            };
            out.extend(rebuild_cfg(spec)?);
            i += 2;
            continue;
        }
        if let Some(spec) = flag.strip_prefix("--cfg=") {
            out.extend(rebuild_cfg(spec)?);
            i += 1;
            continue;
        }
        if flag == "-C" || flag == "--codegen" {
            let Some(spec) = flags.get(i + 1) else {
                return Err(refused(flag));
            };
            out.extend(rebuild_codegen(spec)?);
            i += 2;
            continue;
        }
        if let Some(spec) = flag.strip_prefix("--codegen=") {
            out.extend(rebuild_codegen(spec)?);
            i += 1;
            continue;
        }
        if let Some(spec) = flag.strip_prefix("-C")
            && !spec.is_empty()
        {
            out.extend(rebuild_codegen(spec)?);
            i += 1;
            continue;
        }
        return Err(refused(flag));
    }
    Ok(out)
}

fn refused(flag: &str) -> RustError {
    RustError::Refused(format!(
        "repository rustflag {flag} is not on the allow-list; Potoca accepts only rebuilt --cfg, -C overflow-checks and -C debug-assertions"
    ))
}

fn rebuild_cfg(spec: &str) -> Result<Vec<String>, RustError> {
    let (name, value) = split_cfg(spec).ok_or_else(|| refused(spec))?;
    if !is_cfg_name(&name) {
        return Err(refused(spec));
    }
    let rebuilt = match value {
        Some(value) => {
            if !is_cfg_value(&value) {
                return Err(refused(spec));
            }
            format!("{name}=\"{value}\"")
        }
        None => name,
    };
    Ok(vec!["--cfg".into(), rebuilt])
}

fn split_cfg(spec: &str) -> Option<(String, Option<String>)> {
    if let Some((name, rest)) = spec.split_once('=') {
        let value = rest.strip_prefix('"')?.strip_suffix('"')?;
        return Some((name.to_string(), Some(value.to_string())));
    }
    Some((spec.to_string(), None))
}

fn rebuild_codegen(spec: &str) -> Result<Vec<String>, RustError> {
    let (name, value) = spec.split_once('=').ok_or_else(|| refused(spec))?;
    if name != "overflow-checks" && name != "debug-assertions" {
        return Err(refused(spec));
    }
    let on = match value {
        "y" | "yes" | "on" | "true" => true,
        "n" | "no" | "off" | "false" => false,
        _ => return Err(refused(spec)),
    };
    let rendered = if on { "on" } else { "off" };
    Ok(vec!["-C".into(), format!("{name}={rendered}")])
}

fn is_cfg_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_cfg_value(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
}

struct ConfigFile {
    dir: PathBuf,
    path: PathBuf,
}

fn cargo_configs(dir: &Path) -> Result<Vec<ConfigFile>, RustError> {
    let mut dirs = Vec::new();
    let mut cur = dir.to_path_buf();
    loop {
        dirs.push(cur.clone());
        if !cur.pop() {
            break;
        }
    }
    dirs.reverse();
    let mut out = Vec::new();
    // Cargo reads $CARGO_HOME before the directory hierarchy. Flags from
    // that file come first, and a matching target table there replaces
    // every [build] rustflag.
    if let Some(home) = cargo_home()
        && let Some(path) = config_in(&home)
    {
        out.push(ConfigFile { dir: home, path });
    }
    for dir in dirs {
        let Some(path) = config_in(&dir.join(".cargo")) else {
            continue;
        };
        if out.iter().any(|seen| seen.path == path) {
            continue;
        }
        out.push(ConfigFile { dir, path });
    }
    Ok(out)
}

fn cargo_home() -> Option<PathBuf> {
    if let Some(home) = std::env::var_os("CARGO_HOME") {
        return Some(PathBuf::from(home));
    }
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cargo"))
}

fn config_in(dir: &Path) -> Option<PathBuf> {
    let legacy = dir.join("config");
    let toml = dir.join("config.toml");
    // Cargo 1.100 uses the extensionless file when both exist.
    if legacy.is_file() {
        Some(legacy)
    } else if toml.is_file() {
        Some(toml)
    } else {
        None
    }
}

fn load_config(
    path: &Path,
    dir: &Path,
    host: &str,
    build: &mut Vec<String>,
    target: &mut Vec<String>,
    seen: &mut std::collections::BTreeSet<PathBuf>,
) -> Result<(), RustError> {
    let canon = path
        .canonicalize()
        .map_err(|e| RustError::Refused(format!("Cargo configuration {}: {e}", path.display())))?;
    if !seen.insert(canon) {
        return Err(RustError::Refused(format!(
            "Cargo configuration {} is included more than once",
            path.display()
        )));
    }
    let text = std::fs::read_to_string(path)?;
    let value: toml::Value = toml::from_str(&text)
        .map_err(|e| RustError::Refused(format!("{}: {e}", path.display())))?;
    // Included files contribute flags before the file that includes them.
    // Cargo resolves an include relative to the directory of the config file.
    let include_dir = path.parent().unwrap_or(dir);
    if let Some(includes) = value.get("include") {
        for included in include_paths(includes, include_dir)? {
            load_config(&included, dir, host, build, target, seen)?;
        }
    }
    refuse_unread_config(&value, path)?;
    refuse_env_rustflags(&value, dir)?;
    if let Some(flags) = value.get("build").and_then(|b| b.get("rustflags")) {
        collect_flags(flags, dir, build)?;
    }
    let Some(targets) = value.get("target").and_then(|t| t.as_table()) else {
        return Ok(());
    };
    if let Some(flags) = targets.get(host).and_then(|t| t.get("rustflags")) {
        collect_flags(flags, dir, target)?;
    }
    for (key, table) in targets {
        let Some(expr) = key
            .strip_prefix("cfg(")
            .and_then(|rest| rest.strip_suffix(')'))
        else {
            continue;
        };
        if !target_cfg_matches(expr)? {
            continue;
        }
        if let Some(flags) = table.get("rustflags") {
            collect_flags(flags, dir, target)?;
        }
    }
    Ok(())
}

fn include_paths(value: &toml::Value, dir: &Path) -> Result<Vec<PathBuf>, RustError> {
    let mut names = Vec::new();
    match value {
        toml::Value::String(name) => names.push(name.as_str()),
        toml::Value::Array(items) => {
            for item in items {
                let Some(name) = item.as_str() else {
                    return Err(RustError::Refused(
                        "Cargo include entries must be strings".into(),
                    ));
                };
                names.push(name);
            }
        }
        _ => {
            return Err(RustError::Refused(
                "Cargo include must be a string or an array of strings".into(),
            ));
        }
    }
    let mut out = Vec::new();
    for name in names {
        let path = Path::new(name);
        let full = if path.is_absolute() {
            path.to_path_buf()
        } else {
            dir.join(path)
        };
        if !full.is_file() {
            return Err(RustError::Refused(format!(
                "Cargo include {} was not found",
                full.display()
            )));
        }
        out.push(full);
    }
    Ok(out)
}

fn collect_flags(value: &toml::Value, dir: &Path, out: &mut Vec<String>) -> Result<(), RustError> {
    match value {
        toml::Value::String(text) => {
            for part in text.split_whitespace() {
                push_flag(part, dir, out)?;
            }
            Ok(())
        }
        toml::Value::Array(items) => {
            for item in items {
                let Some(text) = item.as_str() else {
                    return Err(RustError::Refused("Cargo rustflags must be strings".into()));
                };
                push_flag(text, dir, out)?;
            }
            Ok(())
        }
        _ => Err(RustError::Refused(
            "Cargo rustflags must be a string or an array of strings".into(),
        )),
    }
}

fn push_flag(flag: &str, dir: &Path, out: &mut Vec<String>) -> Result<(), RustError> {
    let Some(name) = flag.strip_prefix('@') else {
        out.push(flag.to_string());
        return Ok(());
    };
    if name.is_empty() || name.contains('@') {
        return Err(RustError::Refused(
            "rustflags response file name is not accepted".into(),
        ));
    }
    let path = dir.join(name);
    let root = dir
        .canonicalize()
        .map_err(|e| RustError::Refused(format!("cargo config directory: {e}")))?;
    let canon = path.canonicalize().map_err(|e| {
        RustError::Refused(format!("rustflags response file {}: {e}", path.display()))
    })?;
    if !canon.starts_with(&root) {
        return Err(RustError::Refused(format!(
            "rustflags response file {} is outside the Cargo configuration directory",
            path.display()
        )));
    }
    let text = std::fs::read_to_string(&canon)?;
    for part in text.split_whitespace() {
        if part.starts_with('@') {
            return Err(RustError::Refused(
                "nested rustflags response files are not accepted".into(),
            ));
        }
        out.push(part.to_string());
    }
    Ok(())
}

fn refuse_unread_config(value: &toml::Value, path: &Path) -> Result<(), RustError> {
    if value.get("profile").is_some() {
        return Err(RustError::Refused(format!(
            "Cargo [profile] in {} is not modelled; Potoca reads profiles from Cargo.toml",
            path.display()
        )));
    }
    if value
        .get("build")
        .and_then(|build| build.get("profile"))
        .is_some()
    {
        return Err(RustError::Refused(format!(
            "Cargo [build] profile in {} is not modelled; Potoca uses the profile in potoca.toml",
            path.display()
        )));
    }
    Ok(())
}

fn refuse_env_rustflags(value: &toml::Value, dir: &Path) -> Result<(), RustError> {
    let Some(env) = value.get("env").and_then(|e| e.as_table()) else {
        return Ok(());
    };
    for key in ["RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS"] {
        let Some(raw) = env.get(key) else {
            continue;
        };
        let text = match raw {
            toml::Value::String(s) => s.clone(),
            toml::Value::Table(t) => t
                .get("value")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            _ => {
                return Err(RustError::Refused(format!(
                    "Cargo [env] {key} must be a string"
                )));
            }
        };
        let mut parts = Vec::new();
        if key == "CARGO_ENCODED_RUSTFLAGS" {
            for part in text.split('\u{1f}') {
                if !part.is_empty() {
                    parts.push(part.to_string());
                }
            }
        } else {
            for part in text.split_whitespace() {
                parts.push(part.to_string());
            }
        }
        let _ = dir;
        rebuild(&parts)?;
    }
    Ok(())
}

fn target_cfg_matches(expr: &str) -> Result<bool, RustError> {
    match expr.trim() {
        "unix" => Ok(cfg!(unix)),
        "windows" => Ok(cfg!(windows)),
        other => Err(RustError::Refused(format!(
            "Cargo target cfg({other}) cannot be evaluated exactly"
        ))),
    }
}

fn host_triple() -> Result<String, RustError> {
    let rustc = potoca_core::process::which("rustc")
        .ok_or_else(|| RustError::Frontend("rustc was not found on PATH".into()))?;
    let mut cmd = potoca_core::process::command(&rustc);
    cmd.arg(format!("+{}", crate::NIGHTLY)).arg("-vV");
    let out = potoca_core::process::run(cmd, std::time::Duration::from_secs(20), None)?;
    if !out.success() {
        return Err(RustError::NoNightly);
    }
    for line in out.stdout.lines() {
        if let Some(triple) = line.strip_prefix("host: ") {
            return Ok(triple.trim().to_string());
        }
    }
    Err(RustError::Refused(
        "the pinned nightly did not report a host triple".into(),
    ))
}

pub fn encoded(flags: &[String]) -> String {
    flags.join("\u{1f}")
}
