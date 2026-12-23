//! Rust language support: runs the pinned `rustc_public` frontend and executes
//! the compiled crate in a temporary copy for replay and conformance.
//!
//! Nothing here writes into the analysed repository. Extraction type-checks a
//! copy of the crate. `build.rs`, proc-macro crates and dylib crates are
//! refused: their outputs are not applied, and a proc-macro would execute
//! project code.

use std::path::{Path, PathBuf};
use std::time::Duration;

use potoca_core::process;
use potoca_ir::Module;

pub mod flags;
pub mod harness;

/// Nightly that `frontends/rust/rust-toolchain.toml` pins.
pub const NIGHTLY: &str = "nightly-2026-12-02";

/// User permission to execute crate code and to run programs named by the
/// analysed repository.
#[derive(Debug, Clone, Copy)]
pub struct Permission {
    pub allow_exec: bool,
    pub trust_project_tools: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum RustError {
    #[error(
        "the Rust frontend binary was not found; set POTOCA_RUST_FRONTEND, put potoca-rust-frontend next to potoca or on PATH, or build it with `make rust-frontend`"
    )]
    NoFrontend,
    #[error(
        "the pinned nightly `{NIGHTLY}` is not installed (needed only to build or run the Rust frontend)"
    )]
    NoNightly,
    #[error("building the Rust frontend failed:\n{0}")]
    Build(String),
    #[error("the Rust frontend failed to analyse the crate:\n{0}")]
    Frontend(String),
    #[error("executing the implementation with `cargo test` failed:\n{0}")]
    Exec(String),
    #[error("the Rust frontend timed out after {0:?}")]
    Timeout(Duration),
    #[error("the Rust frontend produced invalid output: {0}")]
    Protocol(String),
    #[error("{0}")]
    Refused(String),
    #[error(transparent)]
    Process(#[from] process::ProcessError),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}

/// Source directory of the frontend in a development checkout.
#[cfg(debug_assertions)]
fn dev_source_dir() -> Option<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../frontends/rust");
    dir.join("Cargo.toml")
        .is_file()
        .then(|| dir.canonicalize().ok())
        .flatten()
}

/// A release build never builds the frontend from source, and does not embed
/// the path of the machine that built it.
#[cfg(not(debug_assertions))]
fn dev_source_dir() -> Option<PathBuf> {
    None
}

fn cache_dir() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(|| std::env::temp_dir().join(format!("potoca-{}", std::process::id())))
        .join("potoca")
}

fn source_fingerprint(dir: &Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d)? {
            let p = e?.path();
            if p.file_name().and_then(|n| n.to_str()) == Some("target") {
                continue;
            }
            let meta = std::fs::symlink_metadata(&p)?;
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(p);
            } else if matches!(
                p.extension().and_then(|x| x.to_str()),
                Some("rs" | "toml" | "lock")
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

fn nightly_sysroot() -> Result<PathBuf, RustError> {
    let rustc = process::which("rustc").ok_or_else(|| {
        RustError::Frontend(format!(
            "rustc was not found on PATH ({})",
            std::env::var("PATH").unwrap_or_default()
        ))
    })?;
    let mut cmd = process::command(&rustc);
    cmd.arg(format!("+{NIGHTLY}")).args(["--print", "sysroot"]);
    let out = process::run(cmd, Duration::from_secs(20), None)?;
    if !out.success() {
        return Err(RustError::NoNightly);
    }
    let path = PathBuf::from(out.stdout.trim());
    if path.is_dir() {
        Ok(path)
    } else {
        Err(RustError::NoNightly)
    }
}

fn frontend_command(binary: &Path, sysroot: &Path) -> std::process::Command {
    let mut cmd = process::command(binary);
    let lib = sysroot.join("lib");
    cmd.env("POTOCA_RUST_SYSROOT", sysroot)
        .env("LD_LIBRARY_PATH", &lib)
        .env("DYLD_LIBRARY_PATH", &lib)
        .env("DYLD_FALLBACK_LIBRARY_PATH", &lib);
    // The frontend resolves the same Cargo home the driver resolved. HOME is
    // not on the process allow-list, so the default ~/.cargo is named here.
    if std::env::var_os("CARGO_HOME").is_none()
        && let Some(home) = std::env::var_os("HOME")
    {
        cmd.env("CARGO_HOME", PathBuf::from(home).join(".cargo"));
    }
    cmd
}

/// Locate (or, in a development checkout, build) the frontend binary.
pub fn locate_frontend(configured: Option<&Path>) -> Result<PathBuf, RustError> {
    if let Some(p) = configured {
        return if p.is_file() {
            Ok(p.to_path_buf())
        } else {
            Err(RustError::NoFrontend)
        };
    }
    if let Some(p) = std::env::var_os("POTOCA_RUST_FRONTEND") {
        let p = PathBuf::from(p);
        return if p.is_file() {
            Ok(p)
        } else {
            Err(RustError::NoFrontend)
        };
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join("potoca-rust-frontend");
        if sibling.is_file() {
            return Ok(sibling);
        }
    }
    if let Some(dir) = dev_source_dir() {
        let ir = dir.join("../../crates/potoca-ir");
        let fp = format!(
            "{}-{}",
            source_fingerprint(&dir)?,
            source_fingerprint(&ir).unwrap_or_else(|_| "noir".into())
        );
        let out = cache_dir()
            .join("rust-frontend")
            .join(&fp)
            .join("potoca-rust-frontend");
        if out.is_file() {
            return Ok(out);
        }
        nightly_sysroot()?;
        let cargo = process::which("cargo").ok_or(RustError::NoNightly)?;
        std::fs::create_dir_all(out.parent().expect("has parent"))?;
        let tmp = out.with_extension(format!("tmp-{}", std::process::id()));
        let mut cmd = process::command(cargo);
        cmd.args([
            &format!("+{NIGHTLY}"),
            "build",
            "--offline",
            "--locked",
            "--manifest-path",
        ])
        .arg(dir.join("Cargo.toml"))
        .env("CARGO_TARGET_DIR", out.parent().expect("has parent"));
        let res = process::run(cmd, Duration::from_secs(300), Some(&dir))?;
        if !res.success() {
            return Err(RustError::Build(format!("{}{}", res.stdout, res.stderr)));
        }
        let built = out
            .parent()
            .expect("has parent")
            .join("debug")
            .join("potoca-rust-frontend");
        std::fs::copy(&built, &tmp)?;
        std::fs::rename(&tmp, &out)?;
        return Ok(out);
    }
    process::which("potoca-rust-frontend").ok_or(RustError::NoFrontend)
}

pub struct Frontend {
    pub binary: PathBuf,
    pub timeout: Duration,
    pub profile: String,
    pub allow_exec: bool,
    pub trust_project_tools: bool,
}

impl Frontend {
    pub fn new(
        binary: PathBuf,
        timeout: Duration,
        profile: String,
        allow_exec: bool,
        trust_project_tools: bool,
    ) -> Self {
        Frontend {
            binary,
            timeout,
            profile,
            allow_exec,
            trust_project_tools,
        }
    }

    pub fn version(&self) -> Result<u32, RustError> {
        let sysroot = nightly_sysroot()?;
        let mut cmd = frontend_command(&self.binary, &sysroot);
        cmd.arg("version");
        let out = process::run(cmd, Duration::from_secs(10), None)?;
        let v: serde_json::Value =
            serde_json::from_str(&out.stdout).map_err(|e| RustError::Protocol(e.to_string()))?;
        v.get("protocol_version")
            .and_then(|x| x.as_u64())
            .map(|x| x as u32)
            .ok_or_else(|| RustError::Protocol("no protocol_version".into()))
    }

    /// Extract IR of `type_name` in module `package` from the crate at `dir`.
    pub fn extract(
        &self,
        dir: &Path,
        package: &str,
        type_name: &str,
        methods: &[String],
    ) -> Result<Module, RustError> {
        gate_execution(dir, self.allow_exec, self.trust_project_tools)?;
        refuse_compile_time_reads(dir)?;
        let before = crate_fingerprint(dir)?;
        let cargo = cargo_extract_config(dir, &self.profile)?;
        let tmp = tempfile::tempdir()?;
        copy_crate(dir, tmp.path())?;
        let sysroot = nightly_sysroot()?;
        let mut cmd = frontend_command(&self.binary, &sysroot);
        cmd.arg("extract")
            .arg("--dir")
            .arg(tmp.path())
            .arg("--module")
            .arg(package)
            .arg("--type")
            .arg(type_name)
            .arg("--profile")
            .arg(&self.profile)
            .arg("--crate-name")
            .arg(&cargo.crate_name)
            .arg("--edition")
            .arg(&cargo.edition)
            .arg("--crate-root")
            .arg(&cargo.lib_path)
            .arg("--overflow-checks")
            .arg(if cargo.overflow_checks { "on" } else { "off" })
            .arg("--debug-assertions")
            .arg(if cargo.debug_assertions { "on" } else { "off" });
        if !cargo.features.is_empty() {
            cmd.arg("--features").arg(cargo.features.join(","));
        }
        let rustflags = flags::resolved_rustflags(dir)?;
        if !rustflags.is_empty() {
            cmd.arg("--rustflags").arg(flags::encoded(&rustflags));
        }
        if !methods.is_empty() {
            cmd.arg("--methods").arg(methods.join(","));
        }
        std::fs::create_dir_all(tmp.path().join("target/potoca-extract"))?;
        let out = process::run(cmd, self.timeout, Some(tmp.path()))?;
        if out.timed_out {
            return Err(RustError::Timeout(self.timeout));
        }
        if !out.success() {
            return Err(RustError::Frontend(out.stderr.trim().to_string()));
        }
        let after = crate_fingerprint(dir)?;
        if before != after {
            return Err(RustError::Refused(
                "the analysed crate changed during extraction; Potoca never writes into it".into(),
            ));
        }
        let m: Module =
            serde_json::from_str(&out.stdout).map_err(|e| RustError::Protocol(e.to_string()))?;
        m.validate()
            .map_err(|e| RustError::Protocol(format!("{e:?}")))?;
        Ok(m)
    }
}

/// Refuse crates whose extraction or replay would run a program or toolchain
/// named by the analysed repository, unless the user opted in.
pub fn gate_execution(
    dir: &Path,
    allow_exec: bool,
    trust_project_tools: bool,
) -> Result<(), RustError> {
    refuse_symlinks(dir, dir)?;
    if !trust_project_tools {
        if dir.join("rust-toolchain.toml").is_file() || dir.join("rust-toolchain").is_file() {
            return Err(RustError::Refused(
                "this crate has a rust-toolchain file, which names a toolchain from the analysed repository; pass --trust-project-tools if you trust this repository".into(),
            ));
        }
        if let Some(key) = cargo_config_program(dir)? {
            return Err(RustError::Refused(format!(
                "this crate's Cargo configuration sets {key}, a program named by the analysed repository; pass --trust-project-tools if you trust this repository"
            )));
        }
    }
    flags::resolved_rustflags(dir)?;
    if dir.join("build.rs").is_file() {
        return Err(RustError::Refused(
            "this crate has a build.rs; extraction does not apply build-script outputs".into(),
        ));
    }
    let manifest = std::fs::read_to_string(dir.join("Cargo.toml"))?;
    if let Some(path) = custom_build_script(&manifest) {
        return Err(RustError::Refused(format!(
            "this crate sets package.build = {path}; extraction does not apply build-script outputs"
        )));
    }
    if declares_proc_macro_or_dylib(&manifest)? {
        return Err(RustError::Refused(
            "this crate declares a proc-macro or dylib crate type, which is not extracted".into(),
        ));
    }
    if !allow_exec && has_dependencies(&manifest) {
        return Err(RustError::Refused(
            "V0.2 extracts a crate with an empty [dependencies] table; a dependency graph can pull proc-macros that execute project code".into(),
        ));
    }
    Ok(())
}

fn declares_proc_macro_or_dylib(manifest: &str) -> Result<bool, RustError> {
    let value: toml::Table =
        toml::from_str(manifest).map_err(|e| RustError::Refused(format!("Cargo.toml: {e}")))?;
    let Some(lib) = value.get("lib").and_then(|l| l.as_table()) else {
        return Ok(false);
    };
    if lib.get("proc-macro").and_then(|v| v.as_bool()) == Some(true) {
        return Ok(true);
    }
    let Some(types) = lib.get("crate-type") else {
        return Ok(false);
    };
    let mut found = Vec::new();
    match types {
        toml::Value::String(s) => found.push(s.as_str()),
        toml::Value::Array(items) => {
            for item in items {
                let Some(s) = item.as_str() else {
                    return Err(RustError::Refused(
                        "Cargo.toml lib.crate-type must be strings".into(),
                    ));
                };
                found.push(s);
            }
        }
        _ => {
            return Err(RustError::Refused(
                "Cargo.toml lib.crate-type must be a string or an array of strings".into(),
            ));
        }
    }
    Ok(found
        .iter()
        .any(|kind| *kind == "proc-macro" || *kind == "dylib"))
}

fn cargo_config_program(dir: &Path) -> Result<Option<String>, RustError> {
    // Cargo reads `.cargo/config.toml` from the crate and from every parent.
    // Extraction already applies those parent rustflags, so the gate must too.
    let mut cur = dir.to_path_buf();
    loop {
        for name in [".cargo/config.toml", ".cargo/config"] {
            let path = cur.join(name);
            if !path.is_file() {
                continue;
            }
            let text = std::fs::read_to_string(&path)?;
            let value: toml::Value =
                toml::from_str(&text).map_err(|e| RustError::Refused(format!("{name}: {e}")))?;
            if let Some(key) = find_program_key(&value) {
                return Ok(Some(format!("{name} {key}")));
            }
        }
        if !cur.pop() {
            break;
        }
    }
    Ok(None)
}

fn find_program_key(value: &toml::Value) -> Option<String> {
    match value {
        toml::Value::Table(table) => {
            for (key, child) in table {
                if matches!(
                    key.as_str(),
                    "rustc-wrapper"
                        | "rustc-workspace-wrapper"
                        | "runner"
                        | "linker"
                        | "rustc"
                        | "include"
                ) {
                    return Some(key.clone());
                }
                if key.eq_ignore_ascii_case("RUSTC_WRAPPER")
                    || key.eq_ignore_ascii_case("RUSTC_WORKSPACE_WRAPPER")
                {
                    return Some(key.clone());
                }
                if let Some(found) = find_program_key(child) {
                    return Some(found);
                }
            }
            None
        }
        toml::Value::Array(items) => items.iter().find_map(find_program_key),
        _ => None,
    }
}

fn custom_build_script(manifest: &str) -> Option<String> {
    let v: toml::Table = toml::from_str(manifest).ok()?;
    let build = v.get("package")?.as_table()?.get("build")?;
    match build {
        toml::Value::String(path) => Some(path.clone()),
        _ => None,
    }
}

fn refuse_symlinks(root: &Path, dir: &Path) -> Result<(), RustError> {
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let p = e.path();
        let name = e.file_name();
        if name == "target" || name == ".git" || name == ".potoca" {
            continue;
        }
        let meta = std::fs::symlink_metadata(&p)?;
        if meta.file_type().is_symlink() {
            let rel = p.strip_prefix(root).unwrap_or(&p);
            return Err(RustError::Refused(format!(
                "symbolic link {} is not followed",
                rel.display()
            )));
        }
        if meta.is_dir() {
            refuse_symlinks(root, &p)?;
        }
    }
    Ok(())
}

fn has_dependencies(manifest: &str) -> bool {
    let Ok(v) = toml::from_str::<toml::Table>(manifest) else {
        return true;
    };
    for key in ["dependencies", "dev-dependencies", "build-dependencies"] {
        if let Some(toml::Value::Table(t)) = v.get(key)
            && !t.is_empty()
        {
            return true;
        }
    }
    if let Some(toml::Value::Table(targets)) = v.get("target") {
        for child in targets.values() {
            let Some(table) = child.as_table() else {
                continue;
            };
            for key in ["dependencies", "dev-dependencies", "build-dependencies"] {
                if let Some(toml::Value::Table(t)) = table.get(key)
                    && !t.is_empty()
                {
                    return true;
                }
            }
        }
    }
    false
}

pub(crate) fn crate_identity(dir: &Path) -> Result<(String, String), RustError> {
    let cargo = cargo_extract_config(dir, "debug")?;
    Ok((cargo.crate_name, cargo.edition))
}

struct CargoExtract {
    crate_name: String,
    edition: String,
    lib_path: String,
    features: Vec<String>,
    overflow_checks: bool,
    debug_assertions: bool,
}

fn cargo_extract_config(dir: &Path, profile: &str) -> Result<CargoExtract, RustError> {
    let manifest = std::fs::read_to_string(dir.join("Cargo.toml"))?;
    let v: toml::Table =
        toml::from_str(&manifest).map_err(|e| RustError::Refused(format!("Cargo.toml: {e}")))?;
    let pkg = v
        .get("package")
        .and_then(|p| p.as_table())
        .ok_or_else(|| RustError::Refused("Cargo.toml has no [package]".into()))?;
    let name = pkg
        .get("name")
        .and_then(|n| n.as_str())
        .ok_or_else(|| RustError::Refused("Cargo.toml has no package.name".into()))?
        .replace('-', "_");
    let edition = resolve_edition(dir, pkg)?;
    let lib_path = resolve_lib_path(dir, &v)?;
    let features = resolve_default_features(&v)?;
    let (overflow_checks, debug_assertions) = resolve_effective_flags(dir, &v, profile)?;
    Ok(CargoExtract {
        crate_name: name,
        edition,
        lib_path,
        features,
        overflow_checks,
        debug_assertions,
    })
}

fn resolve_edition(dir: &Path, pkg: &toml::Table) -> Result<String, RustError> {
    match pkg.get("edition") {
        None => Ok("2015".into()),
        Some(toml::Value::String(s)) => Ok(s.clone()),
        Some(toml::Value::Table(t))
            if t.get("workspace").and_then(|w| w.as_bool()) == Some(true) =>
        {
            workspace_edition(dir)
        }
        Some(_) => Err(RustError::Refused(
            "Cargo.toml package.edition must be a string or edition.workspace = true".into(),
        )),
    }
}

fn workspace_edition(dir: &Path) -> Result<String, RustError> {
    let mut cur = dir.to_path_buf();
    loop {
        let manifest = cur.join("Cargo.toml");
        if manifest.is_file() {
            let text = std::fs::read_to_string(&manifest)?;
            let v: toml::Table = toml::from_str(&text)
                .map_err(|e| RustError::Refused(format!("{}: {e}", manifest.display())))?;
            if let Some(ed) = v
                .get("workspace")
                .and_then(|w| w.get("package"))
                .and_then(|p| p.get("edition"))
                .and_then(|e| e.as_str())
            {
                return Ok(ed.to_string());
            }
        }
        if !cur.pop() {
            break;
        }
    }
    Err(RustError::Refused(
        "edition.workspace = true could not be resolved from a parent [workspace.package]".into(),
    ))
}

fn resolve_lib_path(dir: &Path, manifest: &toml::Table) -> Result<String, RustError> {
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
        return Err(RustError::Refused(format!(
            "library root {path} is outside the crate"
        )));
    }
    let full = dir.join(path);
    if !full.is_file() {
        return Err(RustError::Refused(format!(
            "library root {path} was not found"
        )));
    }
    let root = dir
        .canonicalize()
        .map_err(|e| RustError::Refused(format!("crate directory: {e}")))?;
    let canon = full
        .canonicalize()
        .map_err(|e| RustError::Refused(format!("library root {path}: {e}")))?;
    if !canon.starts_with(&root) {
        return Err(RustError::Refused(format!(
            "library root {path} is outside the crate"
        )));
    }
    Ok(path.replace('\\', "/"))
}

fn resolve_default_features(manifest: &toml::Table) -> Result<Vec<String>, RustError> {
    let Some(features) = manifest.get("features").and_then(|f| f.as_table()) else {
        return Ok(Vec::new());
    };
    let mut enabled = Vec::new();
    // Cargo enables the feature named `default` when that feature is declared,
    // including `default = []`.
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
        if name.starts_with("dep:") || name.contains('/') {
            return Err(RustError::Refused(format!(
                "feature {name} enables a dependency; extraction cannot resolve that exactly"
            )));
        }
        enabled.push(name.clone());
        if let Some(list) = features.get(&name).and_then(|v| v.as_array()) {
            for item in list {
                let Some(dep) = item.as_str() else {
                    return Err(RustError::Refused(format!(
                        "feature {name} has a non-string entry"
                    )));
                };
                stack.push(dep.to_string());
            }
        } else if name != "default" && features.get(&name).is_none() {
            return Err(RustError::Refused(format!(
                "default feature {name} is not declared"
            )));
        }
    }
    enabled.sort();
    Ok(enabled)
}

pub(crate) fn resolve_profile_flags(
    dir: &Path,
    manifest: &toml::Table,
    profile: &str,
) -> Result<(bool, bool), RustError> {
    let base = if profile == "release" {
        "release"
    } else {
        "dev"
    };
    let mut overflow = profile != "release";
    let mut debug = profile != "release";
    // Cargo reads profiles from the workspace root it reports. An excluded
    // package is its own root, even when a parent manifest lists a workspace.
    let root = cargo_workspace_root(dir)?;
    let crate_dir = dir
        .canonicalize()
        .map_err(|e| RustError::Refused(format!("crate directory: {e}")))?;
    refuse_package_profile(manifest, "Cargo.toml")?;
    if root == crate_dir {
        apply_profile_table(manifest, base, &mut overflow, &mut debug)?;
        return Ok((overflow, debug));
    }
    let root_manifest = root.join("Cargo.toml");
    let text = std::fs::read_to_string(&root_manifest)?;
    let table: toml::Table = toml::from_str(&text)
        .map_err(|e| RustError::Refused(format!("{}: {e}", root_manifest.display())))?;
    refuse_package_profile(&table, &root_manifest.display().to_string())?;
    apply_profile_table(&table, base, &mut overflow, &mut debug)?;
    Ok((overflow, debug))
}

fn refuse_package_profile(manifest: &toml::Table, origin: &str) -> Result<(), RustError> {
    let Some(profiles) = manifest
        .get("profile")
        .and_then(|profile| profile.as_table())
    else {
        return Ok(());
    };
    for (name, table) in profiles {
        if table.get("package").is_some() {
            return Err(RustError::Refused(format!(
                "Cargo.toml profile.{name}.package in {origin} is not modelled; Potoca reads overflow-checks and debug-assertions from the profile itself"
            )));
        }
    }
    Ok(())
}

/// Profile flags, then the last repository `-C overflow-checks` and
/// `-C debug-assertions`, which is the value Cargo compiles with.
pub(crate) fn resolve_effective_flags(
    dir: &Path,
    manifest: &toml::Table,
    profile: &str,
) -> Result<(bool, bool), RustError> {
    let (mut overflow, mut debug) = resolve_profile_flags(dir, manifest, profile)?;
    let rustflags = flags::resolved_rustflags(dir)?;
    apply_codegen_overrides(&rustflags, &mut overflow, &mut debug);
    Ok((overflow, debug))
}

fn apply_codegen_overrides(flags: &[String], overflow: &mut bool, debug: &mut bool) {
    let mut i = 0;
    while i < flags.len() {
        if flags[i] == "-C"
            && let Some(spec) = flags.get(i + 1)
        {
            if let Some(value) = spec.strip_prefix("overflow-checks=") {
                *overflow = value == "on";
            }
            if let Some(value) = spec.strip_prefix("debug-assertions=") {
                *debug = value == "on";
            }
            i += 2;
            continue;
        }
        i += 1;
    }
}

fn cargo_workspace_root(dir: &Path) -> Result<PathBuf, RustError> {
    let cargo = process::which("cargo")
        .ok_or_else(|| RustError::Refused("cargo was not found on PATH".into()))?;
    let mut cmd = process::command(&cargo);
    cmd.args([
        "metadata",
        "--offline",
        "--no-deps",
        "--format-version",
        "1",
        "--manifest-path",
    ])
    .arg(dir.join("Cargo.toml"));
    let out = process::run(cmd, Duration::from_secs(30), Some(dir))?;
    if out.timed_out {
        return Err(RustError::Timeout(Duration::from_secs(30)));
    }
    if !out.success() {
        return Err(RustError::Refused(format!(
            "cargo metadata could not report the workspace root: {}",
            out.stderr.trim()
        )));
    }
    let value: serde_json::Value = serde_json::from_str(&out.stdout)
        .map_err(|e| RustError::Refused(format!("cargo metadata did not return JSON: {e}")))?;
    let Some(root) = value.get("workspace_root").and_then(|v| v.as_str()) else {
        return Err(RustError::Refused(
            "cargo metadata did not report workspace_root".into(),
        ));
    };
    PathBuf::from(root)
        .canonicalize()
        .map_err(|e| RustError::Refused(format!("workspace root {root}: {e}")))
}

fn apply_profile_table(
    manifest: &toml::Table,
    name: &str,
    overflow: &mut bool,
    debug: &mut bool,
) -> Result<(), RustError> {
    let Some(table) = manifest
        .get("profile")
        .and_then(|p| p.get(name))
        .and_then(|t| t.as_table())
    else {
        return Ok(());
    };
    if let Some(v) = table.get("overflow-checks") {
        *overflow = v.as_bool().ok_or_else(|| {
            RustError::Refused(format!("profile.{name}.overflow-checks must be a boolean"))
        })?;
    }
    if let Some(v) = table.get("debug-assertions") {
        *debug = v.as_bool().ok_or_else(|| {
            RustError::Refused(format!("profile.{name}.debug-assertions must be a boolean"))
        })?;
    }
    Ok(())
}

fn contains_macro(text: &str, name: &str) -> bool {
    let bytes = text.as_bytes();
    let mut start = 0;
    while let Some(at) = text[start..].find(name) {
        let idx = start + at;
        let before_ok = idx == 0 || !is_ident_byte(bytes[idx - 1]);
        let mut end = idx + name.len();
        while end < bytes.len() && bytes[end].is_ascii_whitespace() {
            end += 1;
        }
        if before_ok && end < bytes.len() && bytes[end] == b'!' {
            return true;
        }
        start = idx + name.len();
    }
    false
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn refuse_compile_time_reads(dir: &Path) -> Result<(), RustError> {
    let mut files = Vec::new();
    collect_crate_files(dir, dir, &mut files)?;
    for rel in files {
        if !rel.ends_with(".rs") {
            continue;
        }
        let text = std::fs::read_to_string(dir.join(&rel))?;
        for needle in [
            "include",
            "include_str",
            "include_bytes",
            "env",
            "option_env",
        ] {
            if contains_macro(&text, needle) {
                return Err(RustError::Refused(format!(
                    "{rel} uses {needle}!, which reads a file or environment value outside the hashed crate inputs"
                )));
            }
        }
    }
    Ok(())
}

/// Hash of Cargo.toml, Cargo.lock and every `.rs` file. Used to prove a run
/// left the analysed crate byte-identical.
pub fn crate_fingerprint(dir: &Path) -> Result<String, RustError> {
    use sha2::{Digest, Sha256};
    let mut files = Vec::new();
    collect_crate_files(dir, dir, &mut files)?;
    files.sort();
    let mut h = Sha256::new();
    for f in files {
        h.update(f.as_bytes());
        h.update(std::fs::read(dir.join(&f))?);
    }
    Ok(hex::encode(h.finalize()))
}

fn collect_crate_files(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), RustError> {
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let p = e.path();
        let name = e.file_name();
        if name == "target" || name == ".git" || name == ".potoca" {
            continue;
        }
        let meta = std::fs::symlink_metadata(&p)?;
        if meta.file_type().is_symlink() {
            return Err(RustError::Refused(format!(
                "symbolic link {} is not followed",
                p.strip_prefix(root).unwrap_or(&p).display()
            )));
        }
        if meta.is_dir() {
            collect_crate_files(root, &p, out)?;
        } else if p.extension().and_then(|x| x.to_str()) == Some("rs")
            || name == "Cargo.toml"
            || name == "Cargo.lock"
            || name == "config"
            || name == "config.toml"
        {
            out.push(
                p.strip_prefix(root)
                    .map_err(|e| RustError::Refused(e.to_string()))?
                    .display()
                    .to_string(),
            );
        }
    }
    Ok(())
}

pub fn copy_crate(src: &Path, dst: &Path) -> Result<(), RustError> {
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let name = e.file_name();
        if name == "target" || name == ".git" || name == ".potoca" {
            continue;
        }
        let from = e.path();
        let to = dst.join(&name);
        let meta = std::fs::symlink_metadata(&from)?;
        if meta.file_type().is_symlink() {
            return Err(RustError::Refused(format!(
                "symbolic link {} is not followed",
                name.to_string_lossy()
            )));
        }
        if meta.is_dir() {
            std::fs::create_dir_all(&to)?;
            copy_crate(&from, &to)?;
        } else {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_build_scripts_unless_execution_is_allowed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"demo\"\nedition = \"2021\"\n[dependencies]\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("build.rs"), "fn main() {}\n").unwrap();
        let err = gate_execution(dir.path(), false, false).unwrap_err();
        assert!(err.to_string().contains("build.rs"));
        let err = gate_execution(dir.path(), true, false).unwrap_err();
        assert!(err.to_string().contains("build.rs"));
    }

    fn empty_crate() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"demo\"\nedition = \"2021\"\n[dependencies]\n",
        )
        .unwrap();
        dir
    }

    #[test]
    fn refuses_a_repository_toolchain_unless_project_tools_are_trusted() {
        let dir = empty_crate();
        std::fs::write(
            dir.path().join("rust-toolchain.toml"),
            "[toolchain]\nchannel = \"stable\"\n",
        )
        .unwrap();
        let err = gate_execution(dir.path(), true, false).unwrap_err();
        assert!(err.to_string().contains("rust-toolchain"));
        gate_execution(dir.path(), true, true).unwrap();
    }

    #[test]
    fn refuses_cargo_config_programs_unless_project_tools_are_trusted() {
        for (key, body) in [
            ("rustc-wrapper", "[build]\nrustc-wrapper = \"./wrap\"\n"),
            (
                "runner",
                "[target.x86_64-unknown-linux-gnu]\nrunner = \"./run\"\n",
            ),
            (
                "linker",
                "[target.x86_64-unknown-linux-gnu]\nlinker = \"./ld\"\n",
            ),
            ("rustc", "[build]\nrustc = \"./rustc\"\n"),
        ] {
            let dir = empty_crate();
            std::fs::create_dir(dir.path().join(".cargo")).unwrap();
            std::fs::write(dir.path().join(".cargo/config.toml"), body).unwrap();
            let err = gate_execution(dir.path(), true, false).unwrap_err();
            assert!(err.to_string().contains(key), "{err}");
            gate_execution(dir.path(), true, true).unwrap();
        }
    }

    #[test]
    fn refuses_cargo_inputs_the_docs_say_are_refused() {
        let trusted: &[(&str, &str)] = &[
            ("RUSTC_WRAPPER", "[env]\nRUSTC_WRAPPER = \"./wrap\"\n"),
            ("include", "include = [\"other.toml\"]\n"),
        ];
        for (key, body) in trusted {
            let dir = empty_crate();
            std::fs::create_dir(dir.path().join(".cargo")).unwrap();
            std::fs::write(dir.path().join(".cargo/config.toml"), body).unwrap();
            std::fs::write(dir.path().join(".cargo/other.toml"), "").unwrap();
            let err = gate_execution(dir.path(), true, false).unwrap_err();
            assert!(err.to_string().contains(key), "{key}: {err}");
            gate_execution(dir.path(), true, true).unwrap();
        }

        let dir = empty_crate();
        std::fs::create_dir(dir.path().join(".cargo")).unwrap();
        std::fs::write(
            dir.path().join(".cargo/config.toml"),
            "[build]\nrustflags = [\"-Clinker=./ld\"]\n",
        )
        .unwrap();
        let err = gate_execution(dir.path(), true, true).unwrap_err();
        assert!(err.to_string().contains("allow-list"), "{err}");

        let dir = empty_crate();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"demo\"\nedition = \"2021\"\nbuild = \"x/b.rs\"\n[dependencies]\n",
        )
        .unwrap();
        let err = gate_execution(dir.path(), false, true).unwrap_err();
        assert!(err.to_string().contains("build"), "{err}");
        let err = gate_execution(dir.path(), true, true).unwrap_err();
        assert!(err.to_string().contains("build"), "{err}");

        let dir = empty_crate();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"demo\"\nedition = \"2021\"\n[dependencies]\n[target.'cfg(unix)'.dependencies]\nlibc = \"0.2\"\n",
        )
        .unwrap();
        let err = gate_execution(dir.path(), false, true).unwrap_err();
        assert!(err.to_string().contains("dependencies"), "{err}");
        gate_execution(dir.path(), true, true).unwrap();
    }

    #[test]
    fn rebuilds_only_allow_listed_rustflags() {
        let rebuilt = flags::rebuild(&[
            "--cfg".into(),
            "fast".into(),
            "-C".into(),
            "overflow-checks=yes".into(),
        ])
        .unwrap();
        assert_eq!(rebuilt, vec!["--cfg", "fast", "-C", "overflow-checks=on"]);
        let err = flags::rebuild(&["--extern".into(), "evil=lib.so".into()]).unwrap_err();
        assert!(err.to_string().contains("allow-list"), "{err}");
    }

    #[test]
    fn included_rustflags_are_rebuilt() {
        let dir = empty_crate();
        std::fs::create_dir(dir.path().join(".cargo")).unwrap();
        std::fs::write(
            dir.path().join(".cargo/config.toml"),
            "include = [\"extra.toml\"]\n[build]\nrustflags = [\"--cfg\", \"local\"]\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join(".cargo/extra.toml"),
            "[build]\nrustflags = [\"--cfg\", \"included\"]\n",
        )
        .unwrap();
        let flags = flags::resolved_rustflags(dir.path()).unwrap();
        assert_eq!(
            flags,
            vec!["--cfg", "included", "--cfg", "local"],
            "{flags:?}"
        );
    }

    #[test]
    fn refuses_symlinks_in_the_analysed_crate() {
        let dir = empty_crate();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("Cargo.toml", dir.path().join("link.toml")).unwrap();
            let err = gate_execution(dir.path(), true, true).unwrap_err();
            assert!(err.to_string().contains("symbolic link"));
        }
    }

    #[test]
    fn nightly_and_components_match_frontend_toolchain_file() {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../frontends/rust/rust-toolchain.toml");
        let text = std::fs::read_to_string(&path).unwrap();
        let value: toml::Value = toml::from_str(&text).unwrap();
        let toolchain = value.get("toolchain").expect("toolchain table");
        assert_eq!(
            toolchain.get("channel").and_then(|c| c.as_str()),
            Some(NIGHTLY)
        );
        let components = toolchain
            .get("components")
            .and_then(|c| c.as_array())
            .expect("components list");
        for needed in ["clippy", "llvm-tools", "rustc-dev", "rust-src", "rustfmt"] {
            let present = components.iter().any(|c| c.as_str() == Some(needed));
            assert!(present, "rust-toolchain.toml is missing component {needed}");
        }
    }

    #[test]
    fn fingerprint_covers_manifest_and_sources() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"demo\"\n",
        )
        .unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "pub fn f() {}\n").unwrap();
        let a = crate_fingerprint(dir.path()).unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "pub fn g() {}\n").unwrap();
        let b = crate_fingerprint(dir.path()).unwrap();
        assert_ne!(a, b);
    }
}
