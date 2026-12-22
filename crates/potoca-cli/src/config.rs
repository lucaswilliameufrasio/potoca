//! `potoca.toml`: project configuration.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const CONFIG_FILE: &str = "potoca.toml";
pub const CONFIG_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub version: u32,
    #[serde(default)]
    pub paths: Paths,
    #[serde(default)]
    pub execution: Execution,
    #[serde(default)]
    pub backends: Backends,
    #[serde(default)]
    pub go: GoConfig,
    #[serde(default)]
    pub rust: RustConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Paths {
    /// Directories searched for `*.proof.yaml` contracts.
    #[serde(default = "default_contracts")]
    pub contracts: Vec<String>,
    /// Where results and generated models are written.
    #[serde(default = "default_output")]
    pub output: String,
}

fn default_contracts() -> Vec<String> {
    vec![".potoca/contracts".into()]
}

fn default_output() -> String {
    ".potoca/out".into()
}

impl Default for Paths {
    fn default() -> Self {
        Paths {
            contracts: default_contracts(),
            output: default_output(),
        }
    }
}

/// Most that potoca.toml may ask for: it belongs to the analysed repository.
const MAX_SAMPLES: u64 = 10_000;
const MAX_SECONDS: u64 = 3_600;
const MAX_WORKERS: u32 = 64;
const MAX_HEAP_MB: u32 = 16_384;
/// Largest potoca.toml, in bytes.
const MAX_FILE: u64 = 1 << 20;

/// The contract directories of a potoca.toml that another version may have
/// written: everything else in it is ignored.
pub fn contract_dirs(text: &str) -> Result<Vec<String>, String> {
    #[derive(Deserialize, Default)]
    struct Old {
        #[serde(default)]
        paths: OldPaths,
    }
    #[derive(Deserialize)]
    struct OldPaths {
        #[serde(default = "default_contracts")]
        contracts: Vec<String>,
    }
    impl Default for OldPaths {
        fn default() -> Self {
            OldPaths {
                contracts: default_contracts(),
            }
        }
    }
    let old: Old = toml::from_str(text).map_err(|e| e.to_string())?;
    Ok(old.paths.contracts)
}

/// Limits for running the analysed code (counterexample replay and
/// differential conformance testing). Whether it runs is not a setting: this
/// file belongs to the analysed repository (ADR 0016).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Execution {
    /// Ignored; parsed so that files written for older versions load.
    #[serde(default)]
    pub allow: bool,
    /// Random call sequences compared between the extracted model and the
    /// implementation by `--conformance`.
    #[serde(default = "default_samples")]
    pub conformance_samples: u64,
    #[serde(default = "default_exec_timeout")]
    pub timeout_seconds: u64,
}

fn default_samples() -> u64 {
    200
}

fn default_exec_timeout() -> u64 {
    120
}

impl Default for Execution {
    fn default() -> Self {
        Execution {
            allow: false,
            conformance_samples: default_samples(),
            timeout_seconds: default_exec_timeout(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Backends {
    #[serde(default)]
    pub tlc: TlcSection,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Sandbox {
    #[default]
    Auto,
    Off,
    Required,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TlcSection {
    #[serde(default = "default_tlc_timeout")]
    pub timeout_seconds: u64,
    #[serde(default = "default_workers")]
    pub workers: u32,
    #[serde(default = "default_heap")]
    pub heap_mb: u32,
    /// `auto`, `off` or `required`: run TLC without network access.
    #[serde(default)]
    pub sandbox: Sandbox,
    #[serde(default)]
    pub jar: Option<String>,
    #[serde(default)]
    pub java: Option<String>,
}

fn default_tlc_timeout() -> u64 {
    300
}

fn default_workers() -> u32 {
    1
}

fn default_heap() -> u32 {
    1024
}

impl Default for TlcSection {
    fn default() -> Self {
        TlcSection {
            timeout_seconds: default_tlc_timeout(),
            workers: default_workers(),
            heap_mb: default_heap(),
            sandbox: Sandbox::default(),
            jar: None,
            java: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoConfig {
    #[serde(default)]
    pub frontend: Option<String>,
    #[serde(default = "default_go_timeout")]
    pub timeout_seconds: u64,
}

fn default_go_timeout() -> u64 {
    180
}

impl Default for GoConfig {
    fn default() -> Self {
        GoConfig {
            frontend: None,
            timeout_seconds: default_go_timeout(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RustConfig {
    #[serde(default)]
    pub frontend: Option<String>,
    #[serde(default = "default_go_timeout")]
    pub timeout_seconds: u64,
    /// `debug` (overflow panics) or `release` (overflow wraps). Recorded in
    /// every Rust verdict.
    #[serde(default = "default_rust_profile")]
    pub profile: String,
}

fn default_rust_profile() -> String {
    "debug".into()
}

impl Default for RustConfig {
    fn default() -> Self {
        RustConfig {
            frontend: None,
            timeout_seconds: default_go_timeout(),
            profile: default_rust_profile(),
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            version: CONFIG_VERSION,
            paths: Paths::default(),
            execution: Execution::default(),
            backends: Backends::default(),
            go: GoConfig::default(),
            rust: RustConfig::default(),
        }
    }
}

/// Programs from the project's configuration, which the user trusts.
#[derive(Debug, Default)]
pub struct Programs {
    pub frontend: Option<PathBuf>,
    pub rust_frontend: Option<PathBuf>,
    pub java: Option<PathBuf>,
    pub jar: Option<PathBuf>,
}

/// A loaded project: its root directory and configuration.
#[derive(Debug, Clone)]
pub struct Project {
    pub root: PathBuf,
    pub config: Config,
}

impl Project {
    /// Programs that potoca.toml names, resolved against the project. The
    /// file belongs to the analysed repository, so running them takes the
    /// user's consent.
    pub fn programs(&self, trusted: bool) -> Result<Programs, String> {
        let tlc = &self.config.backends.tlc;
        let named = [
            (
                "go.frontend",
                &self.config.go.frontend,
                "POTOCA_GO_FRONTEND",
            ),
            (
                "rust.frontend",
                &self.config.rust.frontend,
                "POTOCA_RUST_FRONTEND",
            ),
            ("backends.tlc.java", &tlc.java, "JAVA_HOME"),
            ("backends.tlc.jar", &tlc.jar, "POTOCA_TLC_JAR"),
        ];
        if let Some((key, _, var)) = named.iter().find(|(_, v, _)| v.is_some() && !trusted) {
            return Err(format!(
                "{CONFIG_FILE} sets {key}, a program that comes from the analysed repository: remove it and set {var} in your environment, or pass --trust-project-tools if you trust this repository"
            ));
        }
        let path = |v: &Option<String>| v.as_ref().map(|v| self.root.join(v));
        Ok(Programs {
            frontend: path(&self.config.go.frontend),
            rust_frontend: path(&self.config.rust.frontend),
            java: path(&tlc.java),
            jar: path(&tlc.jar),
        })
    }

    pub fn output_dir(&self) -> PathBuf {
        self.root.join(&self.config.paths.output)
    }

    /// All contract files, sorted.
    pub fn contract_files(&self) -> std::io::Result<Vec<PathBuf>> {
        let mut out = Vec::new();
        for dir in &self.config.paths.contracts {
            let d = self.root.join(dir);
            if !d.is_dir() {
                continue;
            }
            for e in std::fs::read_dir(&d)? {
                let p = e?.path();
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if name.ends_with(".proof.yaml") || name.ends_with(".proof.yml") {
                    out.push(p);
                }
            }
        }
        out.sort();
        Ok(out)
    }

    pub fn relative(&self, p: &Path) -> String {
        p.strip_prefix(&self.root)
            .unwrap_or(p)
            .display()
            .to_string()
    }
}

/// Find `potoca.toml` in `start` or its ancestors.
pub fn find_project(start: &Path) -> Option<PathBuf> {
    let start = start.canonicalize().ok()?;
    let mut cur = Some(start.as_path());
    while let Some(d) = cur {
        if d.join(CONFIG_FILE).is_file() {
            return Some(d.to_path_buf());
        }
        cur = d.parent();
    }
    None
}

pub fn load(root: &Path) -> Result<Project, String> {
    let path = root.join(CONFIG_FILE);
    let text = potoca_core::files::read_text(&path, MAX_FILE)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let config: Config = toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    if config.version != CONFIG_VERSION {
        return Err(format!(
            "{}: unsupported config version {} (expected {CONFIG_VERSION})",
            path.display(),
            config.version
        ));
    }
    crate::output::check_setting(&config.paths.output)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let (e, t, g) = (&config.execution, &config.backends.tlc, &config.go);
    let wait = "; `--timeout` has no limit";
    for (key, value, most, hint) in [
        (
            "execution.conformance_samples",
            e.conformance_samples,
            MAX_SAMPLES,
            "",
        ),
        (
            "execution.timeout_seconds",
            e.timeout_seconds,
            MAX_SECONDS,
            "",
        ),
        (
            "backends.tlc.timeout_seconds",
            t.timeout_seconds,
            MAX_SECONDS,
            wait,
        ),
        (
            "backends.tlc.workers",
            t.workers.into(),
            MAX_WORKERS.into(),
            "",
        ),
        (
            "backends.tlc.heap_mb",
            t.heap_mb.into(),
            MAX_HEAP_MB.into(),
            "",
        ),
        ("go.timeout_seconds", g.timeout_seconds, MAX_SECONDS, ""),
    ] {
        if value > most {
            return Err(format!(
                "{}: {key} = {value} is too high: at most {most}{hint}",
                path.display()
            ));
        }
    }
    if config.execution.allow {
        eprintln!(
            "warning: {CONFIG_FILE}: execution.allow = true is ignored: pass --exec to run this project's code"
        );
    }
    Ok(Project {
        root: root.to_path_buf(),
        config,
    })
}

pub const TEMPLATE: &str = r#"# Potoca configuration. Schema: https://github.com/lucaswilliameufrasio/potoca/blob/main/schemas/potoca.schema.json
version = 1

[paths]
# Directories with *.proof.yaml contracts.
contracts = [".potoca/contracts"]
# Results and generated models (ignored by .potoca/.gitignore).
output = ".potoca/out"

[execution]
# Limits for `potoca verify --exec` and `potoca reproduce`, the only commands
# that run this project's code.
conformance_samples = 200
timeout_seconds = 120

[backends.tlc]
timeout_seconds = 300
workers = 1
heap_mb = 1024
# auto | off | required: run TLC without network access (Linux user namespaces).
sandbox = "auto"

[go]
timeout_seconds = 180

[rust]
timeout_seconds = 180
profile = "debug"
"#;
