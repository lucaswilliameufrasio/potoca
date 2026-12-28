//! `potoca`: formal verification for everyday Go code.
//!
//! Exit codes (stable, see docs/cli.md):
//! 0 every checked property holds · 1 a property is violated · 2 no verdict
//! (inconclusive, unsupported, timeout) · 3 usage or configuration error ·
//! 4 tool or internal error · 5 a contract change weakens guarantees.

mod config;
mod conformance;
mod discover;
mod modules;
mod mutate;
mod output;
mod pipeline;
mod receipts;
mod render;
mod replay;
mod suggest;
mod tools;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Args, Parser, Subcommand, ValueEnum};
use potoca_core::{ContractResult, Replay, Status};

use crate::config::Project;
use crate::pipeline::{Env, PrepareError};
use crate::receipts::Receipts;

const EXIT_USAGE: u8 = 3;
const EXIT_TOOL: u8 = 4;
const EXIT_WEAKENED: u8 = 5;

#[derive(Parser)]
#[command(name = "potoca", version, about = "Your code makes promises. Potoca checks them.", long_about = None)]
struct Cli {
    /// Run as if started in this directory.
    #[arg(short = 'C', long, global = true, value_name = "DIR")]
    directory: Option<PathBuf>,
    /// Run the programs named in potoca.toml (go.frontend, rust.frontend,
    /// backends.tlc.java, backends.tlc.jar) and a Rust crate's toolchain or
    /// Cargo wrapper, runner and linker. Only for repositories you trust.
    #[arg(long, global = true)]
    trust_project_tools: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, ValueEnum, PartialEq, Eq)]
enum Format {
    Human,
    Json,
    Sarif,
}

#[derive(Clone, Copy, ValueEnum, PartialEq, Eq)]
enum OutputFormat {
    #[value(alias = "text")]
    Human,
    Json,
}

#[derive(Args, Clone)]
struct RunArgs {
    /// Contract files or contract names; default: every contract (`./...`).
    contracts: Vec<String>,
    /// Verification backend.
    #[arg(long, default_value = "tlc")]
    backend: String,
    #[arg(long, value_enum, default_value = "human")]
    format: Format,
    /// Only verify contracts whose inputs changed since their last result.
    #[arg(long)]
    changed: bool,
    /// Run the project's code (replay, conformance). Nothing in potoca.toml
    /// can do this.
    #[arg(long, conflicts_with = "no_exec")]
    exec: bool,
    /// Never run the project's code (the default).
    #[arg(long)]
    no_exec: bool,
    /// Compare the extracted model with the implementation on random call
    /// sequences (requires --exec).
    #[arg(long)]
    conformance: bool,
    /// Skip vacuity checks (actions that never change state).
    #[arg(long)]
    no_vacuity: bool,
    /// Override the TLC timeout, in seconds.
    #[arg(long, value_name = "SECONDS")]
    timeout: Option<u64>,
    /// Show assumptions, notes and every step of counterexamples.
    #[arg(short, long)]
    verbose: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Create potoca.toml and .potoca/ in the current project.
    Init,
    /// Check that the toolchain Potoca needs is installed.
    Doctor,
    /// Install managed tools (TLC).
    Tools {
        #[command(subcommand)]
        cmd: ToolsCmd,
    },
    /// Validate contracts against the code without model checking.
    Check {
        contracts: Vec<String>,
        #[arg(long, value_enum, default_value = "human")]
        format: Format,
    },
    /// Scan Go packages for stateful types worth verifying.
    Discover {
        /// Go package patterns to scan (default: `./...`).
        packages: Vec<String>,
        #[arg(long, value_enum, default_value = "human")]
        format: OutputFormat,
        /// Filter to candidates matching one or more categories.
        #[arg(long = "category", value_name = "CATEGORY")]
        categories: Vec<String>,
        /// Only show candidates supported or partially supported by today's subset.
        #[arg(long)]
        supported_only: bool,
    },
    /// Generate an unreviewed draft contract with TLC-checked candidate invariants.
    Suggest {
        /// Target type: `<package>.<Type>` (e.g. `./correct/inventory.Inventory`) or `<Type>`.
        target: String,
        /// Go package pattern (overrides package part of TARGET when present).
        #[arg(long, value_name = "PATTERN")]
        package: Option<String>,
        /// Where to write the draft file (default: `.potoca/suggestions/<slug>.draft.yaml`).
        #[arg(short = 'o', long, value_name = "FILE")]
        output: Option<PathBuf>,
        #[arg(long, value_enum, default_value = "human")]
        format: OutputFormat,
        /// Concurrent callers in the draft model (1-8).
        #[arg(long, default_value_t = 1)]
        callers: u32,
        /// Optional bound on total calls.
        #[arg(long, value_name = "N")]
        max_calls: Option<u32>,
        /// Optional bound on slice and map lengths (1-32; auto-set when collections can grow).
        #[arg(long, value_name = "N")]
        max_len: Option<u32>,
        /// Override the TLC timeout per check, in seconds.
        #[arg(long, value_name = "SECONDS")]
        timeout: Option<u64>,
        /// Print the report without writing a draft file to disk.
        #[arg(long)]
        no_write: bool,
    },
    /// Verify contracts: extract, model check, replay counterexamples.
    Verify(RunArgs),
    /// Model check only: never executes project code.
    ModelCheck(RunArgs),
    /// Explain a stored result in detail.
    Explain {
        /// Result id or `last`.
        #[arg(default_value = "last")]
        result: String,
        /// Only this property.
        #[arg(long)]
        property: Option<String>,
    },
    /// Replay the counterexamples of a result on the real implementation.
    Reproduce {
        #[arg(default_value = "last")]
        result: String,
    },
    /// Print the last results in another format.
    Report {
        #[arg(long, value_enum, default_value = "human")]
        format: Format,
        #[arg(default_value = "last")]
        result: String,
    },
    /// Contract maintenance.
    Contracts {
        #[command(subcommand)]
        cmd: ContractsCmd,
    },
    /// Mutation testing: check that injected bugs are detected.
    Mutate {
        /// Contract file or name.
        contract: String,
        /// Stop after this many mutants.
        #[arg(long)]
        max: Option<usize>,
        /// Fail when the mutation score is below this percentage.
        #[arg(long, default_value_t = 0)]
        min_score: u32,
    },
}

#[derive(Subcommand)]
enum ToolsCmd {
    /// Download the pinned TLC release and verify its digest.
    Install {
        #[arg(default_value = "tlc")]
        tool: String,
    },
}

#[derive(Subcommand)]
enum ContractsCmd {
    /// Report changes that weaken contracts compared with a git revision.
    Diff {
        /// Baseline revision.
        #[arg(long, default_value = "HEAD")]
        base: String,
        /// Also fail on changes Potoca cannot classify.
        #[arg(long)]
        strict: bool,
        contracts: Vec<String>,
    },
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => {
            let _ = e.print();
            // Help and the version go to stdout and are not errors. clap
            // would exit with 2, which means "no verdict" here.
            return ExitCode::from(if e.use_stderr() { EXIT_USAGE } else { 0 });
        }
    };
    let cwd = match &cli.directory {
        Some(d) => d.clone(),
        None => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    };
    match run(cli.command, &cwd, cli.trust_project_tools) {
        Ok(code) => ExitCode::from(code),
        Err(Failure(code, msg)) => {
            eprintln!("error: {msg}");
            ExitCode::from(code)
        }
    }
}

#[derive(Debug)]
struct Failure(u8, String);

fn usage(msg: impl Into<String>) -> Failure {
    Failure(EXIT_USAGE, msg.into())
}

fn tool(msg: impl Into<String>) -> Failure {
    Failure(EXIT_TOOL, msg.into())
}

fn project(cwd: &Path) -> Result<Project, Failure> {
    let root = config::find_project(cwd).ok_or_else(|| {
        usage("no potoca.toml found here or in a parent directory; run `potoca init`")
    })?;
    config::load(&root).map_err(usage)
}

fn run(cmd: Command, cwd: &Path, trust: bool) -> Result<u8, Failure> {
    match cmd {
        Command::Init => init(cwd),
        Command::Doctor => doctor(cwd, trust),
        Command::Tools {
            cmd: ToolsCmd::Install { tool: t },
        } => {
            if t != "tlc" {
                return Err(usage(format!("unknown tool {t} (available: tlc)")));
            }
            let p = tools::install_tlc().map_err(tool)?;
            println!(
                "TLC {} installed at {} (sha256 {})",
                potoca_tlaplus::tlc::TLC_VERSION,
                p.display(),
                potoca_tlaplus::tlc::TLC_SHA256
            );
            Ok(0)
        }
        Command::Check { contracts, format } => check(cwd, trust, &contracts, format),
        Command::Discover {
            packages,
            format,
            categories,
            supported_only,
        } => run_discover(cwd, trust, &packages, format, &categories, supported_only),
        Command::Suggest {
            target,
            package,
            output,
            format,
            callers,
            max_calls,
            max_len,
            timeout,
            no_write,
        } => run_suggest(
            cwd,
            trust,
            suggest::SuggestOptions {
                type_spec: target,
                package,
                output,
                callers,
                max_calls,
                max_len,
                no_write,
                dir: canonical(cwd),
                explicit_timeout: timeout.is_some(),
            },
            format,
            timeout,
        ),
        Command::Verify(args) => verify(cwd, trust, args, false),
        Command::ModelCheck(args) => verify(cwd, trust, args, true),
        Command::Explain { result, property } => explain(cwd, &result, property.as_deref()),
        Command::Reproduce { result } => reproduce(cwd, trust, &result),
        Command::Report { format, result } => report(cwd, &result, format),
        Command::Contracts {
            cmd:
                ContractsCmd::Diff {
                    base,
                    strict,
                    contracts,
                },
        } => contracts_diff(cwd, &base, strict, &contracts),
        Command::Mutate {
            contract,
            max,
            min_score,
        } => {
            let p = project(cwd)?;
            let env = make_env(&p, trust, false, false, false, None)?;
            let file = select(&p, cwd, &[contract])?
                .into_iter()
                .next()
                .ok_or_else(|| usage("no such contract"))?;
            mutate::run(&env, &file, max, min_score)
        }
    }
}

fn init(cwd: &Path) -> Result<u8, Failure> {
    let cfg = cwd.join(config::CONFIG_FILE);
    if cfg.exists() {
        return Err(usage(format!("{} already exists", cfg.display())));
    }
    let contracts = output::ensure_dir(cwd, Path::new(".potoca/contracts")).map_err(tool)?;
    if !output::write_new(&cfg, config::TEMPLATE).map_err(tool)? {
        return Err(usage(format!("{} already exists", cfg.display())));
    }
    output::write_new(&cwd.join(".potoca/.gitignore"), "out/\n").map_err(tool)?;
    output::write_new(
        &contracts.join("README.md"),
        "Potoca contracts (`*.proof.yaml`). See https://github.com/lucaswilliameufrasio/potoca/blob/main/docs/contracts.md\n\nTo remove Potoca from this project, delete potoca.toml and .potoca/.\n",
    )
    .map_err(tool)?;
    println!("created potoca.toml and .potoca/ (contracts in .potoca/contracts/)");
    if let Some(why) = modules::missing(cwd) {
        eprintln!("warning: {why}");
    }
    println!("next: write a contract, then run `potoca doctor` and `potoca verify`");
    Ok(0)
}

fn doctor(cwd: &Path, trust: bool) -> Result<u8, Failure> {
    let mut ok = true;
    let mut line = |good: bool, what: &str, detail: String| {
        if !good {
            ok = false;
        }
        println!("{} {what:<16} {detail}", if good { "ok  " } else { "FAIL" });
    };
    let root = config::find_project(cwd);
    let project = root.as_ref().map(|r| config::load(r));
    match &project {
        Some(Ok(p)) => line(
            true,
            "potoca.toml",
            p.root.join(config::CONFIG_FILE).display().to_string(),
        ),
        Some(Err(e)) => line(false, "potoca.toml", e.clone()),
        None => line(
            false,
            "potoca.toml",
            "not in a Potoca project (run `potoca init`)".into(),
        ),
    }
    let p = match project {
        Some(Ok(p)) => p,
        _ => Project {
            root: cwd.to_path_buf(),
            config: config::Config::default(),
        },
    };
    let programs = p.programs(trust).unwrap_or_else(|e| {
        line(false, "project tools", e);
        Default::default()
    });
    let needs_go = project_needs_language(&p, "go");
    let needs_rust = project_needs_language(&p, "rust");
    if needs_go || !needs_rust {
        match potoca_core::process::which("go") {
            Some(go) => {
                let mut cmd = potoca_core::process::command(&go);
                cmd.arg("version");
                match potoca_core::process::run(cmd, Duration::from_secs(20), None) {
                    Ok(o) if o.success() => line(true, "go", o.stdout.trim().to_string()),
                    Ok(o) => {
                        let why = if o.timed_out {
                            "timed out"
                        } else {
                            o.stderr.trim()
                        };
                        let what = format!("`{} version` failed: {why}", go.display());
                        line(false, "go", what);
                    }
                    Err(e) => line(false, "go", e.to_string()),
                }
            }
            None => line(
                false,
                "go",
                "not found on PATH (needed to analyse Go code)".into(),
            ),
        }
        match potoca_go::locate_frontend(programs.frontend.as_deref()) {
            Ok(f) => {
                let fe = potoca_go::Frontend::new(f.clone(), Duration::from_secs(10));
                match fe.version() {
                    Ok(v) if v == potoca_ir::PROTOCOL_VERSION => line(
                        true,
                        "go frontend",
                        format!("{} (protocol {v})", f.display()),
                    ),
                    Ok(v) => line(
                        false,
                        "go frontend",
                        format!("protocol {v}, expected {}", potoca_ir::PROTOCOL_VERSION),
                    ),
                    Err(e) => line(false, "go frontend", e.to_string()),
                }
            }
            Err(e) => line(false, "go frontend", e.to_string()),
        }
    }
    if needs_rust {
        match potoca_rust::locate_frontend(programs.rust_frontend.as_deref()) {
            Ok(f) => {
                let fe = potoca_rust::Frontend::new(
                    f.clone(),
                    Duration::from_secs(10),
                    p.config.rust.profile.clone(),
                    false,
                    trust,
                );
                match fe.version() {
                    Ok(v) if v == potoca_ir::PROTOCOL_VERSION => line(
                        true,
                        "rust frontend",
                        format!("{} (protocol {v})", f.display()),
                    ),
                    Ok(v) => line(
                        false,
                        "rust frontend",
                        format!("protocol {v}, expected {}", potoca_ir::PROTOCOL_VERSION),
                    ),
                    Err(e) => line(false, "rust frontend", e.to_string()),
                }
            }
            Err(e) => line(false, "rust frontend", e.to_string()),
        }
    }
    match tools::locate_java(programs.java.as_deref()) {
        Some(j) => match tools::java_major(&j) {
            Some(v) if v >= 11 => line(true, "java", format!("{} (major {v})", j.display())),
            Some(v) => line(
                false,
                "java",
                format!("{} is Java {v}; TLC needs 11+", j.display()),
            ),
            None => line(
                false,
                "java",
                format!("{} did not report a version", j.display()),
            ),
        },
        None => line(
            false,
            "java",
            "not found (TLC needs Java 11+; set JAVA_HOME)".into(),
        ),
    }
    match tools::locate_jar(programs.jar.as_deref()) {
        Some(j) => match tools::sha256_file(&j) {
            Err(e) => line(false, "tlc", format!("cannot read {}: {e}", j.display())),
            Ok(digest) if digest == potoca_tlaplus::tlc::TLC_SHA256 => {
                line(
                    true,
                    "tlc",
                    format!(
                        "{} (v{}, digest verified)",
                        j.display(),
                        potoca_tlaplus::tlc::TLC_VERSION
                    ),
                );
            }
            Ok(digest) => {
                line(
                    true,
                    "tlc",
                    format!(
                        "{} (custom jar, sha256 {digest}; Potoca is tested with v{})",
                        j.display(),
                        potoca_tlaplus::tlc::TLC_VERSION
                    ),
                );
            }
        },
        None => line(
            false,
            "tlc",
            "not installed: run `potoca tools install tlc`".into(),
        ),
    }
    let what = "network sandbox";
    if potoca_tlaplus::tlc::sandbox_available() {
        let detail = "unshare -rn available: TLC runs without network";
        line(true, what, detail.into());
    } else if p.config.backends.tlc.sandbox == config::Sandbox::Required {
        let detail = "unavailable, and backends.tlc.sandbox = \"required\"";
        line(false, what, detail.into());
    } else {
        println!("--   {what:<16} unavailable: TLC runs without network isolation");
    }
    Ok(if ok { 0 } else { EXIT_TOOL })
}

/// What the toolchain contributes to a model: its version, the platform and
/// the settings that select files.
fn go_fingerprint(root: &Path) -> String {
    let Some(go) = potoca_core::process::which("go") else {
        return "none".into();
    };
    let mut cmd = potoca_go::go_command(go);
    cmd.args(["env", "GOVERSION", "GOOS", "GOARCH", "GOFLAGS", "GOWORK"]);
    cmd.args(["GOEXPERIMENT", "GODEBUG"]);
    match potoca_core::process::run(cmd, Duration::from_secs(20), Some(root)) {
        Ok(o) if o.success() => tools::sha256(o.stdout.as_bytes()),
        _ => "none".into(),
    }
}

fn fingerprint(file: Option<&Path>) -> String {
    file.and_then(|j| tools::sha256_file(j).ok())
        .map(|h| format!("sha256:{h}"))
        .unwrap_or_else(|| "none".into())
}

fn refuse_rust_discovery(p: &Project, command: &str) -> Result<(), Failure> {
    let rust_contract = project_needs_language(p, "rust");
    let cargo_only = p.root.join("Cargo.toml").is_file() && !p.root.join("go.mod").is_file();
    if rust_contract || cargo_only {
        return Err(usage(format!(
            "potoca {command} analyses Go projects only; this project is Rust"
        )));
    }
    Ok(())
}

fn project_needs_language(p: &Project, language: &str) -> bool {
    let Ok(files) = p.contract_files() else {
        return language == "go";
    };
    if files.is_empty() {
        return language == "go";
    }
    files.iter().any(|f| {
        std::fs::read_to_string(f)
            .ok()
            .and_then(|t| potoca_contracts::parse(&p.relative(f), &t).ok())
            .is_some_and(|c| c.target.language == language)
    })
}

fn make_env(
    p: &Project,
    trust: bool,
    allow_exec: bool,
    conformance: bool,
    vacuity: bool,
    timeout: Option<u64>,
) -> Result<Env, Failure> {
    let programs = p.programs(trust).map_err(usage)?;
    let mut project = p.clone();
    if let Some(t) = timeout {
        project.config.backends.tlc.timeout_seconds = t;
    }
    let frontend = potoca_go::locate_frontend(programs.frontend.as_deref())
        .map(|b| {
            potoca_go::Frontend::new(b, Duration::from_secs(project.config.go.timeout_seconds))
        })
        .map_err(|e| e.to_string());
    let jar = tools::locate_jar(programs.jar.as_deref());
    let java = tools::locate_java(programs.java.as_deref());
    // Everything that can change a verdict or what a result contains is part
    // of the cache key used by `--changed`.
    let t = &project.config.backends.tlc;
    let rust_frontend = potoca_rust::locate_frontend(programs.rust_frontend.as_deref());
    let fp = format!(
        "{}|workers={}|heap={}|timeout={}|sandbox={:?}|exec={allow_exec}|exec-timeout={}|conformance={conformance}|samples={}|vacuity={vacuity}|frontend={}|go={}|java={}|rust_frontend={}|rust_nightly={}|rust_profile={}|rust_lock={}",
        fingerprint(jar.as_deref()),
        t.workers,
        t.heap_mb,
        t.timeout_seconds,
        t.sandbox,
        project.config.execution.timeout_seconds,
        project.config.execution.conformance_samples,
        fingerprint(frontend.as_ref().ok().map(|f| f.binary.as_path())),
        go_fingerprint(&project.root),
        java.as_deref()
            .map_or_else(|| "none".into(), tools::java_fingerprint),
        fingerprint(rust_frontend.as_ref().ok().map(|p| p.as_path())),
        potoca_rust::NIGHTLY,
        project.config.rust.profile,
        fingerprint(Some(project.root.join("Cargo.lock").as_path())),
    );
    let tlc = match (jar, java) {
        (Some(j), Some(java)) => Ok(pipeline::tlc_config(&project, j, java)),
        (None, _) => Err("TLC is not installed: run `potoca tools install tlc`".to_string()),
        (_, None) => Err("Java was not found: TLC needs Java 11+ (set JAVA_HOME)".to_string()),
    };
    Ok(Env {
        project,
        frontend,
        tlc,
        tlc_fingerprint: fp,
        allow_exec,
        trust_project_tools: trust,
        rust_frontend: rust_frontend.map_err(|e| e.to_string()),
        conformance,
        vacuity,
    })
}

fn canonical(cwd: &Path) -> PathBuf {
    cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf())
}

fn project_or_cwd(cwd: &Path) -> Result<Project, Failure> {
    match config::find_project(cwd) {
        Some(root) => config::load(&root).map_err(usage),
        None => Ok(Project {
            root: canonical(cwd),
            config: config::Config::default(),
        }),
    }
}

fn is_unreviewed_draft(p: &Project, path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if name.ends_with(".draft.yaml") || name.ends_with(".draft.yml") {
        return true;
    }
    if let (Ok(suggestions_dir), Ok(resolved_path)) = (
        suggest::resolve_kernel_path(&p.root.join(suggest::SUGGESTIONS_DIR)),
        suggest::resolve_kernel_path(path),
    ) && resolved_path.starts_with(&suggestions_dir)
    {
        return true;
    }
    if let Ok(text) = pipeline::read_contract(path) {
        for line in text.lines() {
            // Only inspect top-level keys (unindented lines).
            if line.starts_with(' ') || line.starts_with('\t') {
                continue;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("draft:") {
                let value = rest.split('#').next().unwrap_or("").trim();
                if value == "true" {
                    return true;
                }
            }
        }
    }
    false
}

/// Resolve contract arguments: files (relative to `cwd`, then to the
/// project), names, or `./...` for all.
fn select(p: &Project, cwd: &Path, args: &[String]) -> Result<Vec<PathBuf>, Failure> {
    let all = p.contract_files().map_err(|e| tool(e.to_string()))?;
    let selected = if args.is_empty() || args.iter().any(|a| a == "./..." || a == "...") {
        if all.is_empty() {
            return Err(usage(
                "no contracts found (looked for *.proof.yaml in paths.contracts)",
            ));
        }
        all
    } else {
        let mut out = Vec::new();
        for a in args {
            if let Some(f) = [cwd, &p.root].iter().find_map(|d| contract_at(d, a)) {
                out.push(f);
                continue;
            }
            match all
                .iter()
                .find(|f| potoca_contracts::default_name(&f.display().to_string()) == *a)
            {
                Some(f) => out.push(f.clone()),
                None => return Err(usage(format!("no contract named or at {a}"))),
            }
        }
        out
    };
    for path in &selected {
        if is_unreviewed_draft(p, path) {
            return Err(usage(format!(
                "refusing to verify unreviewed draft `{}`: review it, remove `draft: true`, and save it as `.potoca/contracts/<name>.proof.yaml`",
                p.relative(path)
            )));
        }
    }
    Ok(selected)
}

/// The file `path` in `dir`, without `..` or links on the way, so that it
/// compares with the project's root.
fn contract_at(dir: &Path, path: &str) -> Option<PathBuf> {
    let file = dir.join(path);
    if !file.is_file() {
        return None;
    }
    let parent = file.parent()?.canonicalize().ok()?;
    Some(parent.join(file.file_name()?))
}

fn results_dir(p: &Project) -> PathBuf {
    p.output_dir().join("results")
}

/// Store results, with the key of the inputs each one came from (empty when
/// nothing was verified).
fn store(p: &Project, results: &[ContractResult], keys: &[String]) -> Result<(), Failure> {
    let dir = output::dir(p, "results").map_err(tool)?;
    // Without receipts the results are still good, but later runs cannot tell
    // that they are Potoca's, and say so.
    let receipts = Receipts::open(&p.root).ok();
    let write = |path: &Path, text: &str, key: &str| {
        output::write(path, text).map_err(tool)?;
        if let Some(r) = &receipts {
            let _ = r.record(text, key);
        }
        Ok(())
    };
    for (r, key) in results.iter().zip(keys) {
        let text = serde_json::to_string_pretty(r).map_err(|e| tool(e.to_string()))?;
        write(&dir.join(format!("{}.json", r.id)), &text, key)?;
    }
    let text = serde_json::to_string_pretty(results).map_err(|e| tool(e.to_string()))?;
    write(&p.output_dir().join("last.json"), &text, "")?;
    if let Some(r) = &receipts {
        r.prune();
    }
    Ok(())
}

/// The stored result for exactly these inputs, if Potoca wrote it. What is in
/// the output directory may come from the analysed repository.
fn reusable(p: &Project, key: &str) -> Option<ContractResult> {
    let id = pipeline::id_of(key);
    let path = results_dir(p).join(format!("{id}.json"));
    let text = potoca_core::files::read_text(&path, MAX_RESULT).ok()?;
    let refuse = |why: &str| eprintln!("not reusing the stored result {id}: {why}");
    match Receipts::open(&p.root).map(|r| r.key(&text)) {
        Ok(Some(k)) if k == key => {
            let r: ContractResult = serde_json::from_str(&text).ok()?;
            return (r.id == id).then_some(r);
        }
        Ok(Some(_)) => refuse("it was made from other inputs"),
        Ok(None) => refuse("Potoca has no record of writing it on this machine"),
        Err(e) => refuse(&e),
    }
    None
}

/// Say when a result that is about to be shown may not come from Potoca.
fn warn_unrecorded(p: &Project, path: &Path, text: &str) {
    let why = match Receipts::open(&p.root).map(|r| r.key(text)) {
        Ok(Some(_)) => return,
        Ok(None) => "Potoca has no record of writing it on this machine".to_string(),
        Err(e) => e,
    };
    eprintln!(
        "warning: {} may not be a result of Potoca: {why}. Run `potoca verify` for a verdict you can trust",
        path.display()
    );
}

/// Largest stored result, in bytes.
const MAX_RESULT: u64 = 64 << 20;

/// A result as it was stored. The file may have been changed: the id inside
/// must be the one that names it.
fn load_result(p: &Project, id: &str) -> Result<ContractResult, Failure> {
    let path = results_dir(p).join(format!("{id}.json"));
    let text = read_result(&path, id)?;
    let r: ContractResult = serde_json::from_str(&text).map_err(|e| tool(e.to_string()))?;
    if r.id != id {
        return Err(tool(format!(
            "{} holds the result {:?}, not {id}: it was changed after Potoca wrote it",
            path.display(),
            r.id
        )));
    }
    warn_unrecorded(p, &path, &text);
    Ok(r)
}

fn read_result(path: &Path, which: &str) -> Result<String, Failure> {
    potoca_core::files::read_text(path, MAX_RESULT).map_err(|e| {
        usage(format!(
            "no result {which} (looked in {}: {e})",
            path.display()
        ))
    })
}

fn load_results(p: &Project, which: &str) -> Result<Vec<ContractResult>, Failure> {
    if !which.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err(usage(format!("{which:?} is not a result id")));
    }
    if which != "last" {
        return Ok(vec![load_result(p, which)?]);
    }
    let path = p.output_dir().join("last.json");
    let text = read_result(&path, which)?;
    let results = serde_json::from_str(&text).map_err(|e| tool(e.to_string()))?;
    warn_unrecorded(p, &path, &text);
    Ok(results)
}

fn exit_for(results: &[ContractResult]) -> u8 {
    results
        .iter()
        .map(|r| (r.status.severity_rank(), r.exit_code() as u8))
        .max()
        .map(|(_, code)| code)
        .unwrap_or(0)
}

fn emit(results: &[ContractResult], format: Format, verbose: bool) -> Result<(), Failure> {
    match format {
        Format::Json => println!(
            "{}",
            serde_json::to_string_pretty(results).map_err(|e| tool(e.to_string()))?
        ),
        Format::Sarif => println!(
            "{}",
            serde_json::to_string_pretty(&potoca_core::sarif::to_sarif(
                results,
                env!("CARGO_PKG_VERSION")
            ))
            .map_err(|e| tool(e.to_string()))?
        ),
        Format::Human => {
            let st = render::Style::detect();
            for r in results {
                println!("{}", render::contract(r, &st, verbose, verbose));
            }
            println!("{}", render::summary(results));
        }
    }
    Ok(())
}

fn verify(cwd: &Path, trust: bool, args: RunArgs, model_only: bool) -> Result<u8, Failure> {
    if args.backend != "tlc" {
        return Err(usage(format!(
            "backend `{}` is not available in this version (available: tlc); see docs/compatibility.md",
            args.backend
        )));
    }
    let p = project(cwd)?;
    let allow = !model_only && args.exec;
    if args.conformance && !allow {
        return Err(usage(if model_only {
            "model-check never runs project code: use `potoca verify --conformance --exec`"
        } else {
            "--conformance runs project code: pass --exec to allow it"
        }));
    }
    let env = make_env(
        &p,
        trust,
        allow,
        args.conformance,
        !args.no_vacuity,
        args.timeout,
    )?;
    let files = select(&p, cwd, &args.contracts)?;
    let mut results = Vec::new();
    let mut keys = Vec::new();
    for f in &files {
        if args.format == Format::Human {
            eprintln!("verifying {} ...", p.relative(f));
        }
        let res = match pipeline::prepare(&env, f) {
            Err(PrepareError::Result(r)) => {
                keys.push(String::new());
                *r
            }
            Ok(prep) => {
                let key = pipeline::result_key(
                    &prep.rel,
                    &prep.text,
                    &prep.module.source_hash,
                    &env.tlc_fingerprint,
                );
                keys.push(key.clone());
                let reuse = if args.changed {
                    reusable(&p, &key)
                        // A tool that failed may work now.
                        .filter(|r| {
                            let failed = |s: Status| s == Status::Error;
                            !failed(r.status) && !r.properties.iter().any(|x| failed(x.status))
                        })
                        // A replay or a differential test is something this
                        // run was asked to do, not something to remember.
                        .filter(|r| {
                            let replayed = r.properties.iter().any(|x| x.replay.is_some());
                            !allow || !(args.conformance || replayed)
                        })
                } else {
                    None
                };
                match reuse {
                    Some(r) => {
                        if args.format == Format::Human {
                            eprintln!("  unchanged since {}: reusing the stored result", r.id);
                        }
                        r
                    }
                    None => pipeline::verify(&env, &prep),
                }
            }
        };
        results.push(res);
    }
    store(&p, &results, &keys)?;
    emit(&results, args.format, args.verbose)?;
    Ok(exit_for(&results))
}

fn check(cwd: &Path, trust: bool, contracts: &[String], format: Format) -> Result<u8, Failure> {
    let p = project(cwd)?;
    let env = make_env(&p, trust, false, false, false, None)?;
    let files = select(&p, cwd, contracts)?;
    let mut worst = 0u8;
    let mut report = Vec::new();
    let mut failed = Vec::new();
    let mut found = Vec::new();
    for f in &files {
        let diagnostics = match pipeline::prepare(&env, f) {
            Err(PrepareError::Result(r)) => {
                worst = worst.max(r.exit_code() as u8);
                report.push(serde_json::json!({"contract": r.contract_file, "status": r.status, "message": r.properties[0].message, "diagnostics": r.diagnostics}));
                if format == Format::Human {
                    println!("{} {}", r.status, r.contract_file);
                    if let Some(m) = &r.properties[0].message {
                        println!("  {m}");
                    }
                }
                let diagnostics = r.diagnostics.clone();
                failed.push(*r);
                diagnostics
            }
            Ok(prep) => {
                let actions: Vec<String> = prep
                    .resolved
                    .actions
                    .iter()
                    .map(|a| a.name.clone())
                    .collect();
                let mut diagnostics = pipeline::trivial_invariants(&prep.resolved, &prep.module);
                diagnostics.extend(pipeline::module_diagnostics(&prep.module, &actions));
                if format == Format::Human {
                    println!(
                        "ok   {} → {}.{} ({} actions, {} invariants)",
                        prep.rel,
                        prep.module.package,
                        prep.module.state.name,
                        actions.len(),
                        prep.resolved.invariants.len()
                    );
                }
                if format == Format::Human {
                    for assumption in &prep.resolved.assumptions {
                        if assumption.contains("Default::default") {
                            println!("  warning {assumption}");
                        }
                    }
                }
                report.push(serde_json::json!({"contract": prep.rel, "status": "OK", "diagnostics": diagnostics}));
                diagnostics
            }
        };
        if format == Format::Human {
            // Other notes are assumptions, which `verify` lists.
            let shown =
                |d: &&potoca_core::Diagnostic| d.severity != "note" || render::is_unmodelled(d);
            for d in diagnostics.iter().filter(shown) {
                println!("{}", render::diagnostic(d));
            }
        }
        let rel = p.relative(f);
        found.extend(diagnostics.into_iter().map(|d| (rel.clone(), d)));
    }
    let log = match format {
        Format::Human => return Ok(worst),
        Format::Json => serde_json::json!(report),
        Format::Sarif => {
            potoca_core::sarif::check_to_sarif(&failed, &found, env!("CARGO_PKG_VERSION"))
        }
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&log).map_err(|e| tool(e.to_string()))?
    );
    Ok(worst)
}

/// Without a module there is nothing to look at, which is not the same as
/// finding nothing.
fn require_module(p: &Project) -> Result<(), Failure> {
    modules::missing(&p.root).map_or(Ok(()), |why| Err(usage(why)))
}

fn run_discover(
    cwd: &Path,
    trust: bool,
    packages: &[String],
    format: OutputFormat,
    categories: &[String],
    supported_only: bool,
) -> Result<u8, Failure> {
    for c in categories {
        if !discover::KNOWN_CATEGORIES.contains(&c.as_str()) {
            return Err(usage(format!(
                "unknown category `{c}` (known: {})",
                discover::KNOWN_CATEGORIES.join(", ")
            )));
        }
    }
    let p = project_or_cwd(cwd)?;
    refuse_rust_discovery(&p, "discover")?;
    let programs = p.programs(trust).map_err(usage)?;
    require_module(&p)?;
    let frontend = potoca_go::locate_frontend(programs.frontend.as_deref())
        .map(|b| potoca_go::Frontend::new(b, Duration::from_secs(p.config.go.timeout_seconds)))
        .map_err(|e| tool(e.to_string()))?;
    let pkgs = if packages.is_empty() {
        vec!["./...".into()]
    } else {
        let dir = canonical(cwd);
        let from_root = |x: &String| discover::from_root(&p.root, &dir, x);
        packages
            .iter()
            .map(from_root)
            .collect::<Result<_, _>>()
            .map_err(usage)?
    };
    let report = discover::run_go_discover(&frontend, &p.root, &pkgs).map_err(tool)?;
    let report = discover::filter(report, categories, supported_only);
    match format {
        OutputFormat::Json => {
            println!(
                "{}",
                serde_json::to_string_pretty(&report).map_err(|e| tool(e.to_string()))?
            );
        }
        OutputFormat::Human => {
            let st = render::Style::detect();
            print!("{}", discover::render_human(&report, &st));
        }
    }
    Ok(0)
}

fn run_suggest(
    cwd: &Path,
    trust: bool,
    opts: suggest::SuggestOptions,
    format: OutputFormat,
    timeout: Option<u64>,
) -> Result<u8, Failure> {
    let p = project_or_cwd(cwd)?;
    refuse_rust_discovery(&p, "suggest")?;
    // Never execute analysed project code during suggest, regardless of potoca.toml.
    let env = make_env(&p, trust, false, false, true, timeout)?;
    require_module(&p)?;
    let out = suggest::run(&env, &opts).map_err(|e| match e {
        suggest::SuggestError::Usage(m) => usage(m),
        suggest::SuggestError::Tool(m) => tool(m),
    })?;
    match format {
        OutputFormat::Json => {
            println!(
                "{}",
                serde_json::to_string_pretty(&out.report).map_err(|e| tool(e.to_string()))?
            );
        }
        OutputFormat::Human => {
            let st = render::Style::detect();
            print!("{}", suggest::render_human(&out.report, &st));
        }
    }
    Ok(out.exit_code)
}

fn explain(cwd: &Path, which: &str, property: Option<&str>) -> Result<u8, Failure> {
    let p = project(cwd)?;
    let results = load_results(&p, which)?;
    let st = render::Style::detect();
    for r in &results {
        if let Some(name) = property {
            for prop in r.properties.iter().filter(|x| x.name == name) {
                let mut out = String::new();
                render::property(&mut out, r, prop, &st, true);
                println!("{out}");
            }
            continue;
        }
        println!("{}", render::contract(r, &st, true, true));
        let model_dir = p.output_dir().join("models").join(&r.contract);
        if model_dir.is_dir() {
            println!("  generated TLA+ model: {}", p.relative(&model_dir));
        }
        println!(
            "  inputs: {}",
            r.inputs
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join(" ")
        );
        println!();
    }
    Ok(0)
}

fn reproduce(cwd: &Path, trust: bool, which: &str) -> Result<u8, Failure> {
    let p = project(cwd)?;
    let results = load_results(&p, which)?;
    let env = make_env(&p, trust, true, false, false, None)?;
    let st = render::Style::detect();
    let mut code = 0u8;
    let mut any = false;
    for r in &results {
        let violated: Vec<_> = r
            .properties
            .iter()
            .filter(|x| x.status == Status::Violated && x.counterexample.is_some())
            .collect();
        if violated.is_empty() {
            continue;
        }
        let file = p.root.join(&r.contract_file);
        let prep = match pipeline::prepare(&env, &file) {
            Ok(prep) => prep,
            Err(PrepareError::Result(e)) => {
                println!(
                    "{}: cannot load the contract now: {:?}",
                    r.contract, e.properties[0].message
                );
                code = code.max(e.exit_code() as u8);
                continue;
            }
        };
        let contract = pipeline::contract_hash(&prep.text);
        let same_code = Some(&prep.module.source_hash) == r.inputs.get("source");
        let same = same_code && Some(&contract) == r.inputs.get("contract");
        if !same_code {
            println!(
                "note: {} changed since result {}; replaying against the current code",
                prep.module.package, r.id
            );
        }
        for prop in violated {
            any = true;
            let cx = prop.counterexample.as_ref().expect("filtered");
            let calls = replay::sequential_calls(cx, &prep);
            println!("{} / {} ({})", st.bold(&r.contract), prop.name, r.id);
            if let Ok(calls) = &calls {
                for (i, c) in calls.iter().enumerate() {
                    let args: Vec<String> = c.args.iter().map(|a| a.to_string()).collect();
                    println!("  {}. {}({})", i + 1, c.method, args.join(", "));
                }
            }
            let rep = replay::replay(&env, &prep, &prop.name, cx);
            let (label, c) = match &rep {
                Replay::Confirmed { detail } => {
                    (format!("REPRODUCED on the implementation: {detail}"), 1)
                }
                // The model was wrong about the code it was made from.
                Replay::Diverged { detail } if same => (
                    format!(
                        "NOT REPRODUCED: {detail}\n  the model and the implementation disagree: this is a defect in Potoca, please report it"
                    ),
                    EXIT_TOOL,
                ),
                Replay::Diverged { detail } => (
                    format!(
                        "NOT REPRODUCED: {detail}\n  the code or the contract changed since: run `potoca verify` again"
                    ),
                    2,
                ),
                Replay::NotReplayable { reason } => (format!("NOT REPLAYABLE: {reason}"), 2),
                Replay::NotRun { reason } => (format!("NOT RUN: {reason}"), EXIT_TOOL),
            };
            println!("  {label}\n");
            code = code.max(c);
        }
    }
    if !any {
        println!("no violated property with a counterexample in {which}");
    }
    Ok(code)
}

fn report(cwd: &Path, which: &str, format: Format) -> Result<u8, Failure> {
    let p = project(cwd)?;
    let results = load_results(&p, which)?;
    emit(&results, format, false)?;
    Ok(exit_for(&results))
}

fn git_program() -> Result<PathBuf, Failure> {
    potoca_core::process::which("git").ok_or_else(|| tool("`git` was not found on PATH"))
}

fn git_output(root: &Path, args: &[&str]) -> Result<potoca_core::process::Output, Failure> {
    let mut cmd = potoca_core::process::command(git_program()?);
    cmd.env("LC_ALL", "C").args(args);
    potoca_core::process::run(cmd, Duration::from_secs(30), Some(root))
        .map_err(|e| tool(e.to_string()))
}

/// Run git in the project. A failure is an error, never an empty answer.
fn git(root: &Path, args: &[&str]) -> Result<String, Failure> {
    let out = git_output(root, args)?;
    if !out.success() {
        return Err(tool(format!(
            "`git {}` failed: {}",
            args.join(" "),
            out.stderr.trim()
        )));
    }
    Ok(out.stdout)
}

/// Files at `path` in a revision, relative to the project.
fn git_files(root: &Path, commit: &str, path: &str) -> Result<Vec<String>, Failure> {
    let out = git(root, &["ls-tree", "-z", "--name-only", commit, "--", path])?;
    let names = out.split('\0').filter(|n| !n.is_empty());
    Ok(names.map(str::to_string).collect())
}

fn git_show(root: &Path, commit: &str, rel: &str) -> Result<String, Failure> {
    let object = format!("{commit}:./{rel}");
    git(root, &["show", "--no-textconv", "--no-ext-diff", &object])
}

fn contracts_diff(
    cwd: &Path,
    base: &str,
    strict: bool,
    contracts: &[String],
) -> Result<u8, Failure> {
    use potoca_contracts::weaken::{Impact, diff};
    let p = project(cwd)?;
    let commit = format!("{base}^{{commit}}");
    let args = [
        "rev-parse",
        "--verify",
        "--quiet",
        "--end-of-options",
        &commit,
    ];
    let out = git_output(&p.root, &args)?;
    if !out.success() {
        // With --quiet, git exits with 1 and says nothing if there is no
        // such revision. Anything else is a failure of its own.
        let no_repository = out.stderr.contains("not a git repository");
        return Err(if out.status == Some(1) || no_repository {
            usage(format!(
                "{base:?} is not a revision of a git repository here"
            ))
        } else {
            tool(format!("`git rev-parse` failed: {}", out.stderr.trim()))
        });
    }
    let commit = out.stdout.trim();
    let mut removed = contracts_removed(&p, base, commit)?;
    let mut files = Vec::new();
    if contracts.is_empty() || contracts.iter().any(|a| a == "./..." || a == "...") {
        // Every contract may have been deleted: that is not a usage error.
        let none = p.contract_files().is_ok_and(|f| f.is_empty());
        if !none || removed.is_empty() {
            files = select(&p, cwd, &[])?;
        }
    } else {
        // A deleted contract can be selected too, by its old name or path.
        let mut gone = Vec::new();
        for arg in contracts {
            let old = removed_contract(&p, cwd, commit, &removed, arg)?;
            match select(&p, cwd, std::slice::from_ref(arg)) {
                Ok(found) => files.extend(found),
                Err(_) if old.is_some() => {}
                Err(e) => return Err(e),
            }
            gone.extend(old);
        }
        gone.sort();
        gone.dedup();
        removed = gone;
    }
    let mut weakened = false;
    let mut modified = false;
    for f in &files {
        let rel = p.relative(f);
        let new_text = pipeline::read_contract(f).map_err(usage)?;
        let new = potoca_contracts::parse(&rel, &new_text).map_err(|e| usage(e.to_string()))?;
        if git_files(&p.root, commit, &rel)?.is_empty() {
            println!("new  {rel} (not in {base})");
            continue;
        }
        let old_text = git_show(&p.root, commit, &rel)?;
        let old = match potoca_contracts::parse(&rel, &old_text) {
            Ok(o) => o,
            Err(e) => {
                println!("?    {rel}: the {base} version does not parse ({e})");
                modified = true;
                continue;
            }
        };
        let changes = diff(&old, &new);
        if changes.is_empty() {
            continue;
        }
        println!("{rel}:");
        for c in &changes {
            let tag = match c.impact {
                Impact::Weakening => {
                    weakened = true;
                    "WEAKENS"
                }
                Impact::Modified => {
                    modified = true;
                    "REVIEW "
                }
                Impact::Strengthening => "ok     ",
            };
            println!("  {tag} {}", c.what);
        }
    }
    for f in removed {
        weakened = true;
        println!("WEAKENS contract {f} was deleted or moved out of paths.contracts");
    }
    if weakened {
        println!(
            "\ncontracts lost guarantees compared with {base}; a reviewer must approve this change"
        );
        return Ok(EXIT_WEAKENED);
    }
    if strict && modified {
        println!(
            "\ncontracts changed compared with {base} in ways that may weaken them; a reviewer must approve this change"
        );
        return Ok(EXIT_WEAKENED);
    }
    Ok(0)
}

/// The deleted contract that `arg` names: one of `removed`, by name or path,
/// or a file outside of paths.contracts that `commit` has.
fn removed_contract(
    p: &Project,
    cwd: &Path,
    commit: &str,
    removed: &[String],
    arg: &str,
) -> Result<Option<String>, Failure> {
    let at = |path: PathBuf| suggest::resolve_kernel_path(&path).ok();
    let dirs = [canonical(cwd), p.root.clone()];
    let paths = dirs.map(|d| at(d.join(arg)));
    for gone in removed {
        let path = at(p.root.join(gone));
        if potoca_contracts::default_name(gone) == arg || (path.is_some() && paths.contains(&path))
        {
            return Ok(Some(gone.clone()));
        }
    }
    let is_contract = arg.ends_with(".proof.yaml") || arg.ends_with(".proof.yml");
    for path in paths.into_iter().flatten().filter(|_| is_contract) {
        let Ok(rel) = path.strip_prefix(&p.root) else {
            continue;
        };
        let rel = rel.display().to_string();
        if path.symlink_metadata().is_err() && !git_files(&p.root, commit, &rel)?.is_empty() {
            return Ok(Some(rel));
        }
    }
    Ok(None)
}

/// Contract files present at `commit` that Potoca no longer finds.
fn contracts_removed(p: &Project, base: &str, commit: &str) -> Result<Vec<String>, Failure> {
    // The directories may have changed too.
    let mut dirs = p.config.paths.contracts.clone();
    if !git_files(&p.root, commit, config::CONFIG_FILE)?.is_empty() {
        let text = git_show(&p.root, commit, config::CONFIG_FILE)?;
        let old = config::contract_dirs(&text).map_err(|e| {
            usage(format!(
                "cannot tell which contracts were deleted: the {base} version of {} is not readable: {e}",
                config::CONFIG_FILE
            ))
        })?;
        dirs.extend(old);
    }
    let current = p.contract_files().map_err(|e| tool(e.to_string()))?;
    let mut out = std::collections::BTreeSet::new();
    for dir in &dirs {
        for file in git_files(&p.root, commit, &format!("{}/", dir.trim_end_matches('/')))? {
            if (file.ends_with(".proof.yaml") || file.ends_with(".proof.yml"))
                && !current
                    .iter()
                    .any(|c| Path::new(&p.relative(c)) == Path::new(&file))
            {
                out.insert(file);
            }
        }
    }
    Ok(out.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_allows_repo_under_suggestions_ancestor_and_blocks_copied_drafts() {
        let outer = tempfile::tempdir().unwrap();
        let repo = outer.path().join("suggestions").join("my-service");
        std::fs::create_dir_all(repo.join(".potoca/contracts")).unwrap();
        // As `find_project` does: the temporary directory may be a link.
        let repo = repo.canonicalize().unwrap();
        let approved = repo.join(".potoca/contracts/stock.proof.yaml");
        std::fs::write(
            &approved,
            "version: 1\ntarget: {language: go, package: ./x, type: T}\nactions: [A]\n",
        )
        .unwrap();
        let p = Project {
            root: repo.clone(),
            config: config::Config::default(),
        };
        // Approved contract inside an ancestor folder named `suggestions` must be allowed.
        assert_eq!(select(&p, &repo, &[]).unwrap(), vec![approved.clone()]);
        assert_eq!(
            select(&p, &repo, &["stock".into()]).unwrap(),
            vec![approved.clone()]
        );
        assert_eq!(
            select(&p, &repo, &[".potoca/contracts/stock.proof.yaml".into()]).unwrap(),
            vec![approved]
        );

        // Copying a draft (even with trailing comment on `draft: true`) into `.potoca/contracts/`
        // must be rejected via `./...`, name lookup, and explicit path.
        let leaked = repo.join(".potoca/contracts/leaked.proof.yaml");
        std::fs::write(
            &leaked,
            "draft: true # unreviewed\nversion: 1\ntarget: {language: go, package: ./x, type: T}\nactions: [A]\n",
        )
        .unwrap();
        assert!(select(&p, &repo, &[]).is_err());
        assert!(select(&p, &repo, &["leaked".into()]).is_err());
        assert!(select(&p, &repo, &[".potoca/contracts/leaked.proof.yaml".into()]).is_err());
    }
}
