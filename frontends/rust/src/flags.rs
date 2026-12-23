//! Second barrier: rebuild repository rustflags and crate inputs from disk.
//! Repository strings are never forwarded to rustc.

use std::path::{Path, PathBuf};

pub struct CrateInputs {
    pub crate_name: String,
    pub edition: String,
    pub crate_root: String,
    pub features: Vec<String>,
    pub rustflags: Vec<String>,
}

pub fn crate_inputs(dir: &Path) -> Result<CrateInputs, String> {
    let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).map_err(|e| e.to_string())?;
    let value: toml::Table = toml::from_str(&manifest).map_err(|e| format!("Cargo.toml: {e}"))?;
    refuse_crate_type(&value)?;
    let pkg = value
        .get("package")
        .and_then(|p| p.as_table())
        .ok_or_else(|| "Cargo.toml has no [package]".to_string())?;
    let name = pkg
        .get("name")
        .and_then(|n| n.as_str())
        .ok_or_else(|| "Cargo.toml has no package.name".to_string())?
        .replace('-', "_");
    if !is_crate_name(&name) {
        return Err(format!("crate name {name} is not accepted"));
    }
    let edition = match pkg.get("edition") {
        None => "2015".into(),
        Some(toml::Value::String(edition)) => edition.clone(),
        Some(toml::Value::Table(table))
            if table.get("workspace").and_then(|w| w.as_bool()) == Some(true) =>
        {
            // The extraction copy may omit a parent workspace manifest. The
            // caller supplies the edition Cargo resolved; only a known
            // spelling is accepted.
            String::new()
        }
        Some(_) => return Err("Cargo.toml package.edition is not accepted".into()),
    };
    if !edition.is_empty() && !known_edition(&edition) {
        return Err(format!("edition {edition} is not accepted"));
    }
    let crate_root = lib_path(dir, &value)?;
    let features = default_features(&value)?;
    let rustflags = resolved_rustflags(dir)?;
    Ok(CrateInputs {
        crate_name: name,
        edition,
        crate_root,
        features,
        rustflags,
    })
}

fn refuse_crate_type(manifest: &toml::Table) -> Result<(), String> {
    let Some(lib) = manifest.get("lib").and_then(|l| l.as_table()) else {
        return Ok(());
    };
    if lib.get("proc-macro").and_then(|v| v.as_bool()) == Some(true) {
        return Err("proc-macro crates are not extracted".into());
    }
    let Some(types) = lib.get("crate-type") else {
        return Ok(());
    };
    let mut kinds = Vec::new();
    match types {
        toml::Value::String(s) => kinds.push(s.as_str()),
        toml::Value::Array(items) => {
            for item in items {
                let Some(s) = item.as_str() else {
                    return Err("lib.crate-type must be strings".into());
                };
                kinds.push(s);
            }
        }
        _ => return Err("lib.crate-type must be a string or an array of strings".into()),
    }
    if kinds
        .iter()
        .any(|kind| *kind == "proc-macro" || *kind == "dylib")
    {
        return Err("proc-macro and dylib crates are not extracted".into());
    }
    Ok(())
}

pub fn known_edition(edition: &str) -> bool {
    matches!(edition, "2015" | "2018" | "2021" | "2024")
}

fn is_crate_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn lib_path(dir: &Path, manifest: &toml::Table) -> Result<String, String> {
    let path = manifest
        .get("lib")
        .and_then(|l| l.get("path"))
        .and_then(|p| p.as_str())
        .unwrap_or("src/lib.rs");
    let rel = Path::new(path);
    if rel.is_absolute()
        || rel
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(format!("library root {path} is outside the crate"));
    }
    let full = dir.join(path);
    let root = dir.canonicalize().map_err(|e| e.to_string())?;
    let canon = full
        .canonicalize()
        .map_err(|e| format!("library root {path}: {e}"))?;
    if !canon.starts_with(&root) {
        return Err(format!("library root {path} is outside the crate"));
    }
    Ok(path.replace('\\', "/"))
}

fn default_features(manifest: &toml::Table) -> Result<Vec<String>, String> {
    let Some(features) = manifest.get("features").and_then(|f| f.as_table()) else {
        return Ok(Vec::new());
    };
    let mut enabled = Vec::new();
    if features.contains_key("default") {
        enabled.push("default".into());
    }
    let mut stack: Vec<String> = features
        .get("default")
        .and_then(|d| d.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    while let Some(name) = stack.pop() {
        if enabled.iter().any(|e| e == &name) {
            continue;
        }
        if !is_crate_name(&name) {
            return Err(format!("feature {name} is not accepted"));
        }
        enabled.push(name.clone());
        if let Some(list) = features.get(&name).and_then(|v| v.as_array()) {
            for item in list {
                let Some(dep) = item.as_str() else {
                    return Err(format!("feature {name} has a non-string entry"));
                };
                stack.push(dep.to_string());
            }
        }
    }
    enabled.sort();
    Ok(enabled)
}

pub fn rebuild(flags: &[String]) -> Result<Vec<String>, String> {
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

fn refused(flag: &str) -> String {
    format!(
        "repository rustflag {flag} is not on the allow-list; Potoca accepts only rebuilt --cfg, -C overflow-checks and -C debug-assertions"
    )
}

fn rebuild_cfg(spec: &str) -> Result<Vec<String>, String> {
    let (name, value) = split_cfg(spec).ok_or_else(|| refused(spec))?;
    if !is_crate_name(&name) {
        return Err(refused(spec));
    }
    let rebuilt = match value {
        Some(value) => {
            if value.is_empty()
                || !value
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
            {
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

fn rebuild_codegen(spec: &str) -> Result<Vec<String>, String> {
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

fn resolved_rustflags(dir: &Path) -> Result<Vec<String>, String> {
    let configs = cargo_configs(dir)?;
    let mut build = Vec::new();
    let mut target = Vec::new();
    let host = host_triple()?;
    refuse_compile_environment(&host)?;
    refuse_non_host_target(&configs, &host)?;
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

fn refuse_non_host_target(configs: &[ConfigFile], host: &str) -> Result<(), String> {
    let mut seen = std::collections::BTreeSet::new();
    for config in configs {
        config_build_target(&config.path, &config.dir, host, &mut seen)?;
    }
    Ok(())
}

fn refuse_compile_environment(host: &str) -> Result<(), String> {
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
        if std::env::var_os(key).is_some_and(|value| !value.is_empty()) {
            return Err(format!(
                "environment variable {key} is set; Potoca does not apply {key}"
            ));
        }
    }
    if let Ok(target) = std::env::var("CARGO_BUILD_TARGET")
        && !target.is_empty()
        && target != host
    {
        return Err(format!(
            "environment variable CARGO_BUILD_TARGET is {target}, not the host {host}; Potoca extracts the host program"
        ));
    }
    for (key, value) in std::env::vars() {
        if value.is_empty() {
            continue;
        }
        if key.starts_with("CARGO_PROFILE_") {
            return Err(format!(
                "environment variable {key} is set; Potoca does not apply {key}"
            ));
        }
        if key.starts_with("CARGO_TARGET_")
            && (key.ends_with("_RUSTFLAGS") || key.ends_with("_LINKER") || key.ends_with("_RUNNER"))
        {
            return Err(format!(
                "environment variable {key} is set; Potoca does not apply {key}"
            ));
        }
    }
    Ok(())
}

fn refuse_unpaired_debug_assertions(flags: &[String]) -> Result<(), String> {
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
        return Err(
            "repository rustflag -C debug-assertions is set without -C overflow-checks beside it; Cargo then also changes overflow-checks".into(),
        );
    }
    Ok(())
}

fn config_build_target(
    path: &Path,
    dir: &Path,
    host: &str,
    seen: &mut std::collections::BTreeSet<PathBuf>,
) -> Result<(), String> {
    let canon = path
        .canonicalize()
        .map_err(|e| format!("Cargo configuration {}: {e}", path.display()))?;
    if !seen.insert(canon) {
        return Err(format!(
            "Cargo configuration {} is included more than once",
            path.display()
        ));
    }
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let value: toml::Value =
        toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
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

fn accept_host_target(target: &toml::Value, host: &str, path: &Path) -> Result<(), String> {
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
    Err(format!(
        "Cargo [build] target {rendered} in {} is not the host {host}; Potoca extracts the host program",
        path.display()
    ))
}

struct ConfigFile {
    dir: PathBuf,
    path: PathBuf,
}

fn cargo_configs(dir: &Path) -> Result<Vec<ConfigFile>, String> {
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
) -> Result<(), String> {
    let canon = path
        .canonicalize()
        .map_err(|e| format!("Cargo configuration {}: {e}", path.display()))?;
    if !seen.insert(canon) {
        return Err(format!(
            "Cargo configuration {} is included more than once",
            path.display()
        ));
    }
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let value: toml::Value =
        toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let include_dir = path.parent().unwrap_or(dir);
    if let Some(includes) = value.get("include") {
        for included in include_paths(includes, include_dir)? {
            load_config(&included, dir, host, build, target, seen)?;
        }
    }
    refuse_unread_config(&value, path)?;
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

fn refuse_unread_config(value: &toml::Value, path: &Path) -> Result<(), String> {
    if value.get("profile").is_some() {
        return Err(format!(
            "Cargo [profile] in {} is not modelled; Potoca reads profiles from Cargo.toml",
            path.display()
        ));
    }
    if value
        .get("build")
        .and_then(|build| build.get("profile"))
        .is_some()
    {
        return Err(format!(
            "Cargo [build] profile in {} is not modelled; Potoca uses the profile in potoca.toml",
            path.display()
        ));
    }
    Ok(())
}

fn include_paths(value: &toml::Value, dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut names = Vec::new();
    match value {
        toml::Value::String(name) => names.push(name.as_str()),
        toml::Value::Array(items) => {
            for item in items {
                let Some(name) = item.as_str() else {
                    return Err("Cargo include entries must be strings".into());
                };
                names.push(name);
            }
        }
        _ => return Err("Cargo include must be a string or an array of strings".into()),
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
            return Err(format!("Cargo include {} was not found", full.display()));
        }
        out.push(full);
    }
    Ok(out)
}

fn collect_flags(value: &toml::Value, dir: &Path, out: &mut Vec<String>) -> Result<(), String> {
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
                    return Err("Cargo rustflags must be strings".into());
                };
                push_flag(text, dir, out)?;
            }
            Ok(())
        }
        _ => Err("Cargo rustflags must be a string or an array of strings".into()),
    }
}

fn push_flag(flag: &str, dir: &Path, out: &mut Vec<String>) -> Result<(), String> {
    let Some(name) = flag.strip_prefix('@') else {
        out.push(flag.to_string());
        return Ok(());
    };
    let path = dir.join(name);
    let root = dir.canonicalize().map_err(|e| e.to_string())?;
    let canon = path
        .canonicalize()
        .map_err(|e| format!("rustflags response file {}: {e}", path.display()))?;
    if !canon.starts_with(&root) {
        return Err(format!(
            "rustflags response file {} is outside the Cargo configuration directory",
            path.display()
        ));
    }
    let text = std::fs::read_to_string(&canon).map_err(|e| e.to_string())?;
    for part in text.split_whitespace() {
        if part.starts_with('@') {
            return Err("nested rustflags response files are not accepted".into());
        }
        out.push(part.to_string());
    }
    Ok(())
}

fn target_cfg_matches(expr: &str) -> Result<bool, String> {
    match expr.trim() {
        "unix" => Ok(cfg!(unix)),
        "windows" => Ok(cfg!(windows)),
        other => Err(format!(
            "Cargo target cfg({other}) cannot be evaluated exactly"
        )),
    }
}

fn host_triple() -> Result<String, String> {
    let sysroot = std::env::var("POTOCA_RUST_SYSROOT").unwrap_or_default();
    let rustc = PathBuf::from(sysroot).join("bin/rustc");
    let output = std::process::Command::new(&rustc)
        .arg("-vV")
        .output()
        .map_err(|e| format!("rustc -vV: {e}"))?;
    if !output.status.success() {
        return Err("the pinned nightly did not report a host triple".into());
    }
    let text = String::from_utf8_lossy(&output.stdout);
    for line in text.lines() {
        if let Some(triple) = line.strip_prefix("host: ") {
            return Ok(triple.trim().to_string());
        }
    }
    Err("the pinned nightly did not report a host triple".into())
}
