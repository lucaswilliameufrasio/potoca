//! Rust language support: runs the pinned `rustc_public` frontend and executes
//! the compiled crate in a temporary copy for replay and conformance.
//!
//! Nothing here writes into the analysed repository. Extraction type-checks a
//! copy of the crate. `build.rs` and proc-macro crates execute project code
//! during that compile, so they are refused unless `execution.allow` is set.

use std::path::{Path, PathBuf};
use std::time::Duration;

use potoca_core::process;
use potoca_ir::Module;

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

fn dev_source_dir() -> Option<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../frontends/rust");
    dir.join("Cargo.toml")
        .is_file()
        .then(|| dir.canonicalize().ok())
        .flatten()
}

fn cache_dir() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(std::env::temp_dir)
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
            if p.is_dir() {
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
        let fp = source_fingerprint(&dir)?;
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
        let before = crate_fingerprint(dir)?;
        gate_execution(dir, self.allow_exec, self.trust_project_tools)?;
        let tmp = tempfile::tempdir()?;
        copy_crate(dir, tmp.path())?;
        let (crate_name, edition) = crate_identity(tmp.path())?;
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
            .arg(&crate_name)
            .arg("--edition")
            .arg(&edition);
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
    if allow_exec {
        return Ok(());
    }
    if dir.join("build.rs").is_file() {
        return Err(RustError::Refused(
            "this crate has a build.rs, which executes project code during extraction; set execution.allow or pass --exec".into(),
        ));
    }
    let manifest = std::fs::read_to_string(dir.join("Cargo.toml"))?;
    if let Some(path) = custom_build_script(&manifest) {
        return Err(RustError::Refused(format!(
            "this crate sets package.build = {path}, which executes project code when Cargo builds it; set execution.allow or pass --exec"
        )));
    }
    if manifest.contains("proc-macro") || manifest.contains("proc_macro") {
        return Err(RustError::Refused(
            "this crate declares a proc-macro, which executes project code during extraction; set execution.allow or pass --exec".into(),
        ));
    }
    if has_dependencies(&manifest) {
        return Err(RustError::Refused(
            "V0.2 extracts a crate with an empty [dependencies] table; a dependency graph can pull proc-macros that execute project code".into(),
        ));
    }
    Ok(())
}

fn cargo_config_program(dir: &Path) -> Result<Option<String>, RustError> {
    for name in [".cargo/config.toml", ".cargo/config"] {
        let path = dir.join(name);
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
                if key == "rustflags" && rustflags_name_linker(child) {
                    return Some("linker".into());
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

fn rustflags_name_linker(value: &toml::Value) -> bool {
    match value {
        toml::Value::String(s) => s.contains("linker"),
        toml::Value::Array(items) => items.iter().any(rustflags_name_linker),
        _ => false,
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
    let edition = pkg
        .get("edition")
        .and_then(|n| n.as_str())
        .unwrap_or("2021")
        .to_string();
    Ok((name, edition))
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
        if p.is_dir() {
            collect_crate_files(root, &p, out)?;
        } else if p.extension().and_then(|x| x.to_str()) == Some("rs")
            || name == "Cargo.toml"
            || name == "Cargo.lock"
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
        gate_execution(dir.path(), true, false).unwrap();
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
            ("linker", "[build]\nrustflags = [\"-Clinker=./ld\"]\n"),
            ("include", "include = [\"other.toml\"]\n"),
        ];
        for (key, body) in trusted {
            let dir = empty_crate();
            std::fs::create_dir(dir.path().join(".cargo")).unwrap();
            std::fs::write(dir.path().join(".cargo/config.toml"), body).unwrap();
            let err = gate_execution(dir.path(), true, false).unwrap_err();
            assert!(err.to_string().contains(key), "{key}: {err}");
            gate_execution(dir.path(), true, true).unwrap();
        }

        let dir = empty_crate();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"demo\"\nedition = \"2021\"\nbuild = \"x/b.rs\"\n[dependencies]\n",
        )
        .unwrap();
        let err = gate_execution(dir.path(), false, true).unwrap_err();
        assert!(err.to_string().contains("build"), "{err}");
        gate_execution(dir.path(), true, true).unwrap();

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
