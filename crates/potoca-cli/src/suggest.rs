//! `potoca suggest <type>`: deterministic draft contract and candidate invariant
//! synthesis, checked with TLC for truth and vacuity.
//!
//! Design invariants:
//! - Deterministic: no AI calls, no randomness, stable ordering.
//! - Untrusted code: never executes the analysed project (`go test` / replay
//!   never run).
//! - Honest: TLC checks every candidate invariant for truth and vacuity where
//!   the Go subset allows it. Failing candidates are reported as "does not
//!   hold" findings instead of being silently dropped.
//! - Safe draft custody: drafts are marked with `draft: true` and banner
//!   comments, stored under `.potoca/suggestions/*.draft.yaml` apart from
//!   approved contracts (`.potoca/contracts/*.proof.yaml`), never overwrite an
//!   existing file, and are never counted by `potoca verify`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use potoca_contracts::clock::{propose, short, unit};
use potoca_contracts::{
    ActionSpec, Checks, ClockSpec, ContractFile, DomainSpec, InvariantSpec, Literal, ModelSpec,
    TargetSpec,
};
use potoca_core::{Diagnostic, Status};
use potoca_ir::{
    BinOp, Expr, FieldKind, InstrKind, Module, Place, Step, StructField, Terminator, Type, UnOp,
    Value,
};
use potoca_tlaplus::PropertyKind;
use potoca_tlaplus::codegen::{self, Witness};
use potoca_tlaplus::tlc::{self, Outcome, TlcConfig};
use serde::{Deserialize, Serialize};

use crate::config::Project;
use crate::discover;
use crate::output;
use crate::pipeline::{self, Env};
use crate::render::{self, Style, is_unmodelled};

const UNBOUNDED_BUILTIN: &str = "unbounded check did not terminate";
pub const SUGGEST_FORMAT_VERSION: u32 = 1;
pub const SUGGESTIONS_DIR: &str = ".potoca/suggestions";
const INIT_CAPACITY: i64 = 3;
const BOUNDED_FALLBACK_CALLS: u32 = 6;
const DEFAULT_MAX_LEN: u32 = 3;
const MAX_LEN_LIMIT: u32 = 32;
const MAX_CANDIDATES: usize = 16;
const MAX_STRUCT_DOMAIN: usize = 16;

/// A candidate invariant before TLC checks it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub name: String,
    pub assert: String,
    pub rationale: String,
    pub kind: &'static str,
    pub priority: u8,
}

/// Extension point for candidate invariant proposers.
///
/// Every proposer only suggests candidate expressions; TLC always decides
/// truth and vacuity. V0.2 ships only [`DeterministicProposer`]; future
/// optional proposers (for example an external or AI-assisted proposer) can
/// implement this trait and feed candidates through the exact same TLC truth
/// and vacuity pipeline.
pub trait CandidateProposer {
    fn name(&self) -> &'static str;
    fn propose(&self, module: &Module, initial: &BTreeMap<String, Literal>) -> Vec<Candidate>;
}

/// Deterministic IR-based candidate invariant proposer.
pub struct DeterministicProposer;

impl CandidateProposer for DeterministicProposer {
    fn name(&self) -> &'static str {
        "deterministic"
    }

    fn propose(&self, module: &Module, initial: &BTreeMap<String, Literal>) -> Vec<Candidate> {
        propose_from_ir(module, initial)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateVerdict {
    /// Confirmed exhaustively by TLC (`MODEL_CHECKED`).
    Confirmed,
    /// Confirmed up to a call/length bound or with a safety caveat (`BOUNDED_VERIFIED`).
    ConfirmedBounded,
    /// TLC found a counterexample: the candidate does NOT hold.
    DoesNotHold,
    /// Candidate is trivially true or unsatisfiable on sampled field values.
    Vacuous,
    /// Candidate held on explored states, but one or more actions never changed state.
    VacuousActions,
    /// Candidate held on explored states, but action vacuity could not be fully established.
    VacuityInconclusive,
    /// TLC could not reach a verdict (integer range overflow, timeout, zero states, etc.).
    Inconclusive,
    /// Target type is outside today's supported subset; not checked.
    Unchecked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateOutcome {
    pub name: String,
    pub assert: String,
    pub kind: String,
    pub rationale: String,
    pub verdict: CandidateVerdict,
    pub status: Option<Status>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counterexample_summary: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuiltinFinding {
    pub name: String,
    pub status: Status,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counterexample_summary: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SuggestReport {
    pub format_version: u32,
    pub draft: bool,
    pub language: String,
    pub package: String,
    #[serde(rename = "type")]
    pub type_name: String,
    pub proposer: String,
    pub support: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_path: Option<String>,
    pub supported_methods: Vec<String>,
    pub unsupported_methods: Vec<String>,
    pub effective_actions: Vec<String>,
    pub ineffective_actions: Vec<String>,
    pub candidates: Vec<CandidateOutcome>,
    pub builtin_findings: Vec<BuiltinFinding>,
    pub notes: Vec<String>,
    pub diagnostics: Vec<Diagnostic>,
}

pub struct SuggestOptions {
    pub type_spec: String,
    pub package: Option<String>,
    pub output: Option<PathBuf>,
    pub callers: u32,
    pub max_calls: Option<u32>,
    pub max_len: Option<u32>,
    pub no_write: bool,
    /// Directory that relative packages and `output` start from.
    pub dir: PathBuf,
    pub explicit_timeout: bool,
}

#[derive(Debug)]
pub enum SuggestError {
    Usage(String),
    Tool(String),
}

/// Result of running `potoca suggest`: report + process exit code.
pub struct SuggestOutput {
    pub report: SuggestReport,
    pub exit_code: u8,
}

/// Run `potoca suggest` end to end without ever executing analysed project code.
pub fn run(env: &Env, opts: &SuggestOptions) -> Result<SuggestOutput, SuggestError> {
    if opts.callers == 0 || opts.callers > potoca_contracts::MAX_CALLERS {
        return Err(SuggestError::Usage(format!(
            "--callers must be between 1 and {}",
            potoca_contracts::MAX_CALLERS
        )));
    }
    if opts.max_calls == Some(0) {
        return Err(SuggestError::Usage("--max-calls must be at least 1".into()));
    }
    if opts.max_calls.is_some_and(|n| i32::try_from(n).is_err()) {
        return Err(SuggestError::Usage(format!(
            "--max-calls must be at most {}: TLC has 32-bit integers",
            i32::MAX
        )));
    }
    if opts.max_len.is_some_and(|n| n == 0 || n > MAX_LEN_LIMIT) {
        return Err(SuggestError::Usage(format!(
            "--max-len must be between 1 and {MAX_LEN_LIMIT}"
        )));
    }

    let frontend = env
        .frontend
        .as_ref()
        .map_err(|e| SuggestError::Tool(e.clone()))?;
    let (package, type_name) = resolve_target(
        frontend,
        &env.project.root,
        &opts.dir,
        &opts.type_spec,
        opts.package.as_deref(),
    )?;

    // Check output path safety BEFORE running TLC so we fail fast on conflicts,
    // and carry the resolved path so we open the exact path that was checked.
    let target_path = if opts.no_write {
        None
    } else {
        let p = resolve_output_path(
            &env.project,
            &opts.dir,
            &package,
            &type_name,
            opts.output.as_deref(),
        )?;
        let resolved = validate_draft_output_path(&env.project, &p, opts.output.is_none())?;
        Some(resolved)
    };

    let module = frontend
        .extract(&env.project.root, &package, &type_name, &[], None)
        .map_err(|e| match e {
            potoca_go::GoError::Target(m) => SuggestError::Usage(m),
            e => SuggestError::Tool(e.to_string()),
        })?;

    let mut supported_methods: Vec<String> = Vec::new();
    let mut unsupported_methods: Vec<String> = Vec::new();
    let mut non_synthesizable_methods: Vec<String> = Vec::new();
    for proc in &module.procedures {
        if !proc.supported {
            unsupported_methods.push(proc.name.clone());
        } else if proc
            .params
            .iter()
            .any(|p| !param_type_supports_domain(&p.ty))
        {
            unsupported_methods.push(proc.name.clone());
            non_synthesizable_methods.push(proc.name.clone());
        } else {
            supported_methods.push(proc.name.clone());
        }
    }
    supported_methods.sort();
    unsupported_methods.sort();
    non_synthesizable_methods.sort();

    let mut diagnostics: Vec<Diagnostic> = module
        .diagnostics
        .iter()
        .map(|d| Diagnostic {
            code: d.code.clone(),
            severity: match d.severity {
                potoca_ir::Severity::Error => "error",
                potoca_ir::Severity::Warning => "warning",
                potoca_ir::Severity::Note => "note",
            }
            .into(),
            message: d.message.clone(),
            location: (!d.span.file.is_empty()).then(|| potoca_core::SourceLocation {
                file: d.span.file.clone(),
                line: d.span.line,
                column: d.span.column,
            }),
        })
        .collect();
    fn diag_loc_key(d: &Diagnostic) -> (&str, u32, u32) {
        d.location
            .as_ref()
            .map(|l| (l.file.as_str(), l.line, l.column))
            .unwrap_or(("", 0, 0))
    }
    diagnostics.sort_by(|a, b| {
        diag_loc_key(a)
            .cmp(&diag_loc_key(b))
            .then_with(|| a.code.cmp(&b.code))
            .then_with(|| a.severity.cmp(&b.severity))
            .then_with(|| a.message.cmp(&b.message))
    });

    if supported_methods.is_empty() {
        let mut notes = vec![
            "No pointer-receiver methods of this type are supported by today's Go subset; no draft contract was verified.".into(),
        ];
        if module.procedures.is_empty() {
            notes.push("The type declares no pointer-receiver methods.".into());
        }
        return Ok(SuggestOutput {
            report: SuggestReport {
                format_version: SUGGEST_FORMAT_VERSION,
                draft: true,
                language: "go".into(),
                package,
                type_name,
                proposer: DeterministicProposer.name().into(),
                support: "unsupported".into(),
                draft_path: None,
                supported_methods,
                unsupported_methods,
                effective_actions: vec![],
                ineffective_actions: vec![],
                candidates: vec![],
                builtin_findings: vec![],
                notes,
                diagnostics,
            },
            exit_code: 2,
        });
    }

    let support = if unsupported_methods.is_empty() {
        "supported".to_string()
    } else {
        "partial".to_string()
    };

    let tlc_cfg = env
        .tlc
        .as_ref()
        .map_err(|e| SuggestError::Tool(e.clone()))?;

    let mut notes = Vec::new();
    // When running single-caller drafts, pure read-only methods (no shared-state
    // writes at all) would always fail `ActionEffective` without `ensures:`
    // postconditions. Keep them only if no mutating method exists or callers > 1.
    let mut action_methods = supported_methods.clone();
    if opts.callers == 1 {
        let mutating: Vec<String> = supported_methods
            .iter()
            .filter(|name| {
                module
                    .procedure(name)
                    .is_some_and(procedure_mutates_shared_state)
            })
            .cloned()
            .collect();
        if !mutating.is_empty() && mutating.len() < supported_methods.len() {
            let read_only: Vec<String> = supported_methods
                .iter()
                .filter(|name| !mutating.contains(name))
                .cloned()
                .collect();
            notes.push(format!(
                "Excluded read-only method(s) with no shared-state writes: {} (add with `ensures:` postconditions or `--callers 2` to verify them).",
                read_only.join(", ")
            ));
            action_methods = mutating;
        }
    }

    let initial = synthesize_initial(&module);
    let (actions, domain_notes) = synthesize_actions(&module, &action_methods, &initial);
    notes.extend(domain_notes);
    let proposer = DeterministicProposer;
    let proposed = proposer.propose(&module, &initial);
    let sync_names: Vec<&str> = module
        .state
        .fields
        .iter()
        .filter(|f| {
            matches!(
                f.kind,
                FieldKind::Mutex | FieldKind::RwMutex | FieldKind::WaitGroup
            ) || f.atomic
        })
        .map(|f| f.name.as_str())
        .collect();
    if !sync_names.is_empty() && opts.callers == 1 {
        notes.push(format!(
            "Target has synchronisation field(s) ({}); draft starts with callers: 1 for fast exhaustive checking. Consider adding a concurrent contract with model.callers: 2.",
            sync_names.join(", ")
        ));
    }
    let grows_collection = action_methods.iter().any(|name| {
        module
            .procedure(name)
            .is_some_and(|p| p.instrs().any(InstrKind::grows))
    });
    let max_len = match (opts.max_len, grows_collection) {
        (Some(n), _) => Some(n),
        (None, true) => {
            notes.push(format!(
                "Target can grow a slice or map; draft sets model.max_len: {DEFAULT_MAX_LEN} so exploration stays finite. Raise or adjust model.max_len if needed."
            ));
            Some(DEFAULT_MAX_LEN)
        }
        (None, false) => None,
    };
    let called = || actions.iter().map(ActionSpec::name);
    let clock = module
        .reads_clock(called())
        .then(|| draft_clock(&module, called()));
    if let Some(k) = &clock {
        notes.push(format!(
            "Target reads the clock; draft sets model.clock: {{ step: {}, until: {} }}. Later instants are not explored.",
            k.step, k.until
        ));
    }
    if !non_synthesizable_methods.is_empty() {
        notes.push(format!(
            "Excluded method(s) with parameters that cannot be given contract domains (for example `error`): {}.",
            non_synthesizable_methods.join(", ")
        ));
    }
    if !unsupported_methods.is_empty() {
        notes.push(format!(
            "Excluded unsupported method(s): {} (outside today's Go subset or contract domains).",
            unsupported_methods.join(", ")
        ));
    }

    let base_contract = ContractFile {
        version: potoca_contracts::CONTRACT_VERSION,
        name: Some(draft_slug(&package, &type_name)),
        description: Some(format!(
            "Unreviewed draft suggested by `potoca suggest` for {package}.{type_name}."
        )),
        target: TargetSpec {
            language: "go".into(),
            package: package.clone(),
            type_name: type_name.clone(),
        },
        initial: initial.clone(),
        actions: actions.clone(),
        model: ModelSpec {
            callers: opts.callers,
            max_calls: opts.max_calls,
            max_len,
            clock,
        },
        invariants: vec![],
        checks: Checks::default(),
        assumptions: vec![],
    };

    let check_res = check_candidates(
        tlc_cfg,
        &module,
        &base_contract,
        &proposed,
        opts.explicit_timeout,
    )?;
    notes.extend(check_res.notes);

    let mut draft_contract = base_contract.clone();
    if draft_contract.model.max_calls.is_none()
        && let Some(fb) = check_res.fallback_max_calls
    {
        draft_contract.model.max_calls = Some(fb);
        notes.push(format!(
            "Set model.max_calls: {fb} in the draft because unbounded TLC exploration did not terminate."
        ));
    }

    if !check_res.ineffective_actions.is_empty() {
        notes.push(format!(
            "Action(s) {} never changed state under the synthesized initial state/domains; review initial values and parameter domains.",
            check_res.ineffective_actions.join(", ")
        ));
    }

    let draft_yaml = render_draft_yaml(
        &draft_contract,
        &check_res.outcomes,
        &check_res.builtin_findings,
        &check_res.ineffective_actions,
        &notes,
    );

    let draft_path = if let Some(path) = target_path {
        write_draft_exclusively(&env.project, &path, opts.output.is_none(), &draft_yaml)?;
        Some(env.project.relative(&path))
    } else {
        None
    };

    let failed = (check_res.builtin_findings.iter()).any(|b| b.status == Status::Error)
        || (check_res.outcomes.iter()).any(|c| c.status == Some(Status::Error));
    let exit_code = if failed {
        Status::Error.exit_code() as u8
    } else {
        compute_exit_code(&check_res.outcomes)
    };

    Ok(SuggestOutput {
        report: SuggestReport {
            format_version: SUGGEST_FORMAT_VERSION,
            draft: true,
            language: "go".into(),
            package,
            type_name,
            proposer: proposer.name().into(),
            support,
            draft_path,
            supported_methods,
            unsupported_methods,
            effective_actions: check_res.effective_actions,
            ineffective_actions: check_res.ineffective_actions,
            candidates: check_res.outcomes,
            builtin_findings: check_res.builtin_findings,
            notes,
            diagnostics,
        },
        exit_code,
    })
}

fn procedure_mutates_shared_state(proc: &potoca_ir::Procedure) -> bool {
    proc.instrs().any(|k| {
        matches!(
            k,
            InstrKind::Store { .. }
                | InstrKind::Atomic { value: Some(_), .. }
                | InstrKind::MapSet { .. }
                | InstrKind::MapDelete { .. }
                | InstrKind::GroupAdd { .. }
        )
    })
}

fn compute_exit_code(outcomes: &[CandidateOutcome]) -> u8 {
    let any_decided = outcomes.iter().any(|c| {
        matches!(
            c.verdict,
            CandidateVerdict::Confirmed
                | CandidateVerdict::ConfirmedBounded
                | CandidateVerdict::DoesNotHold
        )
    });
    let any_unresolved = outcomes.iter().any(|c| {
        matches!(
            c.verdict,
            CandidateVerdict::Inconclusive
                | CandidateVerdict::VacuousActions
                | CandidateVerdict::VacuityInconclusive
        )
    });
    if !any_decided && any_unresolved { 2 } else { 0 }
}

fn param_type_supports_domain(ty: &Type) -> bool {
    match ty {
        Type::Int { .. } | Type::Bool | Type::String { .. } | Type::Time | Type::Duration => true,
        Type::Struct { fields, .. } => fields.iter().all(|f| param_type_supports_domain(&f.ty)),
        Type::Array { elem, .. } => param_type_supports_domain(elem),
        Type::Error | Type::Slice { .. } | Type::Map { .. } | Type::Keys { .. } => false,
    }
}

/// Resolve `<package>.<Type>`, `--package <pkg> <Type>` (or `--package <pkg> <other>.<Type>`),
/// or bare `<Type>` via discovery.
fn resolve_target(
    frontend: &potoca_go::Frontend,
    root: &Path,
    dir: &Path,
    type_spec: &str,
    pkg_flag: Option<&str>,
) -> Result<(String, String), SuggestError> {
    if let Some(pkg) = pkg_flag {
        let type_name = match type_spec.rsplit_once('.') {
            Some((_, tail)) if !tail.is_empty() => tail,
            _ => type_spec,
        };
        if !potoca_contracts::is_identifier(type_name) {
            return Err(SuggestError::Usage(format!(
                "`{type_spec}` is not a valid Go type name"
            )));
        }
        return Ok((normalize_package(root, dir, pkg)?, type_name.to_string()));
    }
    if let Some((pkg_part, type_part)) = type_spec.rsplit_once('.')
        && !pkg_part.is_empty()
        && potoca_contracts::is_identifier(type_part)
    {
        return Ok((
            normalize_package(root, dir, pkg_part)?,
            type_part.to_string(),
        ));
    }
    if !potoca_contracts::is_identifier(type_spec) {
        return Err(SuggestError::Usage(format!(
            "invalid type target `{type_spec}`; pass `<package>.<Type>` (e.g. `./correct/inventory.Inventory`) or `--package <pkg> <Type>`"
        )));
    }
    // Auto-resolve bare type name against ALL package-level struct types in `./...`
    // (not just discovery heuristic candidates), so unique non-heuristic types
    // resolve and duplicates across packages are always reported as ambiguous.
    let matches = discover::find_go_types(frontend, root, type_spec).map_err(SuggestError::Tool)?;
    match matches.as_slice() {
        [] => Err(SuggestError::Usage(format!(
            "no struct type named `{type_spec}` found in `./...`; pass `<package>.{type_spec}` or `--package <pkg> {type_spec}`"
        ))),
        [one] => Ok((one.package.clone(), one.type_name.clone())),
        many => {
            let options: Vec<String> = many
                .iter()
                .map(|m| format!("  {}.{}", m.package, m.type_name))
                .collect();
            Err(SuggestError::Usage(format!(
                "type `{type_spec}` exists in multiple packages; specify one:\n{}",
                options.join("\n")
            )))
        }
    }
}

fn normalize_package(root: &Path, dir: &Path, pkg: &str) -> Result<String, SuggestError> {
    let is_path = pkg.starts_with('.') || pkg.starts_with('/');
    let pattern = if !is_path && (dir.join(pkg).is_dir() || root.join(pkg).is_dir()) {
        format!("./{}", pkg.trim_end_matches('/'))
    } else {
        pkg.to_string()
    };
    discover::from_root(root, dir, &pattern).map_err(SuggestError::Usage)
}

fn draft_slug(package: &str, type_name: &str) -> String {
    let pkg_clean = package
        .trim_start_matches("./")
        .trim_start_matches("../")
        .trim_matches('/');
    let raw = if pkg_clean.is_empty() || pkg_clean == "." {
        type_name.to_string()
    } else {
        format!("{pkg_clean}-{type_name}")
    };
    let mut out = String::new();
    let mut prev_sep = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_sep = false;
        } else if !prev_sep && !out.is_empty() {
            out.push('-');
            prev_sep = true;
        }
    }
    out.trim_matches('-').to_string()
}

fn resolve_output_path(
    project: &Project,
    dir: &Path,
    package: &str,
    type_name: &str,
    explicit: Option<&Path>,
) -> Result<PathBuf, SuggestError> {
    if let Some(p) = explicit {
        return Ok(if p.is_absolute() {
            p.to_path_buf()
        } else {
            dir.join(p)
        });
    }
    let slug = draft_slug(package, type_name);
    Ok(project
        .root
        .join(SUGGESTIONS_DIR)
        .join(format!("{slug}.draft.yaml")))
}

/// Resolve `path` component-by-component the way the kernel does: every
/// existing component (including symlinks) is canonicalized BEFORE any
/// subsequent `..` (`ParentDir`) is applied. Broken symlinks are refused.
pub fn resolve_kernel_path(path: &Path) -> Result<PathBuf, SuggestError> {
    let mut cur = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::Prefix(p) => cur.push(p.as_os_str()),
            std::path::Component::RootDir => cur.push(comp.as_os_str()),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !cur.pop() {
                    return Err(SuggestError::Usage(format!(
                        "invalid output path `{}`",
                        path.display()
                    )));
                }
            }
            std::path::Component::Normal(seg) => {
                let next = cur.join(seg);
                match std::fs::symlink_metadata(&next) {
                    Ok(meta) if meta.file_type().is_symlink() => {
                        cur = std::fs::canonicalize(&next).map_err(|_| {
                            SuggestError::Usage(format!(
                                "refusing to follow broken or unreadable symlink `{}`",
                                next.display()
                            ))
                        })?;
                    }
                    Ok(_) => {
                        cur = std::fs::canonicalize(&next).unwrap_or(next);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        cur = next;
                    }
                    Err(e) => {
                        return Err(SuggestError::Usage(format!(
                            "cannot inspect path `{}`: {e}",
                            next.display()
                        )));
                    }
                }
            }
        }
    }
    Ok(cur)
}

/// Ensure drafts are stored apart from approved contracts and never overwrite
/// an existing file (including broken symlinks or symlink+`..` traversals).
/// Returns the exact resolved path to open so check and open cannot diverge.
pub fn validate_draft_output_path(
    project: &Project,
    path: &Path,
    must_stay_in_project: bool,
) -> Result<PathBuf, SuggestError> {
    let raw_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if raw_name.ends_with(".proof.yaml") || raw_name.ends_with(".proof.yml") {
        return Err(SuggestError::Usage(format!(
            "refusing to write an unreviewed draft as `{}`: drafts must use a `.draft.yaml` name and live apart from approved `*.proof.yaml` contracts",
            path.display()
        )));
    }
    let resolved_path = resolve_kernel_path(path)?;
    let resolved_name = resolved_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    if resolved_name.ends_with(".proof.yaml") || resolved_name.ends_with(".proof.yml") {
        return Err(SuggestError::Usage(format!(
            "refusing to write an unreviewed draft as `{}`: drafts must use a `.draft.yaml` name and live apart from approved `*.proof.yaml` contracts",
            resolved_path.display()
        )));
    }
    // Check whether the caller's path began inside the project (including
    // relative `--output` paths given in a directory of the project). If a symlink or
    // `..` component escapes the project root, refuse it.
    let lexical_in_project = normalize_lexical(path).starts_with(normalize_lexical(&project.root));
    if must_stay_in_project || lexical_in_project {
        let resolved_root = resolve_kernel_path(&project.root)?;
        if !resolved_path.starts_with(&resolved_root) {
            return Err(SuggestError::Usage(format!(
                "refusing to write draft outside project root `{}` (resolved path `{}` escapes via symlink or `..`)",
                resolved_root.display(),
                resolved_path.display()
            )));
        }
    }
    for dir in &project.config.paths.contracts {
        let contracts_dir = resolve_kernel_path(&project.root.join(dir))?;
        if resolved_path.starts_with(&contracts_dir) {
            return Err(SuggestError::Usage(format!(
                "refusing to write an unreviewed draft inside contracts directory `{}`: store drafts under `{SUGGESTIONS_DIR}/` until reviewed",
                contracts_dir.display()
            )));
        }
    }
    if path.symlink_metadata().is_ok() || resolved_path.symlink_metadata().is_ok() {
        return Err(SuggestError::Usage(format!(
            "refusing to overwrite existing file `{}`; remove it or pass `--output <new-path>`",
            resolved_path.display()
        )));
    }
    Ok(resolved_path)
}

fn normalize_lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

fn write_draft_exclusively(
    project: &Project,
    path: &Path,
    default_in_project: bool,
    content: &str,
) -> Result<(), SuggestError> {
    // Re-validate and open the EXACT resolved path checked by validation.
    let resolved = validate_draft_output_path(project, path, default_in_project)?;
    if default_in_project {
        // Never follow symlinks when creating `.potoca/suggestions/` inside the project.
        output::ensure_dir(&project.root, Path::new(SUGGESTIONS_DIR))
            .map_err(SuggestError::Usage)?;
    } else if let Some(parent) = resolved.parent() {
        std::fs::create_dir_all(parent).map_err(|e| SuggestError::Tool(e.to_string()))?;
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&resolved)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                SuggestError::Usage(format!(
                    "refusing to overwrite existing file `{}`",
                    resolved.display()
                ))
            } else {
                SuggestError::Tool(format!("writing {}: {e}", resolved.display()))
            }
        })?;
    file.write_all(content.as_bytes())
        .map_err(|e| SuggestError::Tool(format!("writing {}: {e}", resolved.display())))?;
    Ok(())
}

// ============================================================================
// IR Static Analysis: Initial State, Domains, and Candidate Invariants
// ============================================================================

#[derive(Debug, Clone)]
enum RegOrigin {
    Field(String),
    Index(String),
    ParamField,
    Expr(Expr),
}

#[derive(Debug, Clone)]
struct DeltaUpdate {
    proc_name: String,
    block_id: u32,
    field: String,
    delta: DeltaKind,
    is_add: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DeltaKind {
    Const(i128),
    Param(String),
    Other,
}

#[derive(Debug, Default)]
struct IrSummary {
    written_fields: BTreeSet<String>,
    read_fields: BTreeSet<String>,
    /// Fields decremented under an ordering guard (e.g. `Available < qty`).
    guarded_decrement_fields: BTreeSet<String>,
    /// Fields incremented in a procedure that has NO non-zero field guard.
    unconditionally_incrementable: BTreeSet<String>,
    /// All arithmetic delta updates `F = F +/- delta`.
    updates: Vec<DeltaUpdate>,
    /// Direct constant assignments `F = C` per (proc, block).
    const_stores: Vec<(String, u32, String, i128)>,
    /// Array element increments/sets to 1.
    array_unit_writes: BTreeSet<String>,
    /// Array element zero-checks before mutating another array: (checked, mutated).
    array_dependencies: BTreeSet<(String, String)>,
    /// Parameters used as array indices -> array lengths.
    param_array_lens: BTreeMap<(String, String), u32>,
    /// Parameters compared against `field + const` (deadlines).
    param_deadlines: BTreeMap<(String, String), Vec<i128>>,
    /// Parameters compared against a watermark/seq field.
    param_seq_fields: BTreeSet<(String, String)>,
    /// Parameters used as arithmetic deltas with fields.
    param_delta_used: BTreeSet<(String, String)>,
    /// Parameters stored into an array field (e.g. `Holder[seat] = buyer`).
    param_nonzero_id: BTreeSet<(String, String)>,
    /// Constants directly compared with a parameter (e.g. `code == 5000`).
    param_compared_consts: BTreeMap<(String, String), Vec<(BinOp, i128)>>,
}

fn analyze_ir(module: &Module) -> IrSummary {
    let mut sum = IrSummary::default();
    let array_lens: BTreeMap<&str, u32> = module
        .state
        .fields
        .iter()
        .filter_map(|f| match &f.kind {
            FieldKind::Data {
                ty: Type::Array { len, .. },
            } => Some((f.name.as_str(), *len)),
            _ => None,
        })
        .collect();

    for proc in module.procedures.iter().filter(|p| p.supported) {
        let mut regs: BTreeMap<String, RegOrigin> = BTreeMap::new();
        let mut local_params: BTreeMap<String, String> = BTreeMap::new();
        for b in &proc.blocks {
            for ins in &b.instrs {
                match &ins.kind {
                    InstrKind::StoreLocal {
                        local, path, value, ..
                    } if path.is_empty() => {
                        if let Some(p) = extract_param_name(value, &regs) {
                            local_params.insert(local.clone(), p);
                        }
                    }
                    InstrKind::LoadLocal { dst, local, path } => {
                        if let Some(p) = local_params.get(local) {
                            if path.is_empty() {
                                regs.insert(
                                    dst.clone(),
                                    RegOrigin::Expr(Expr::Param { name: p.clone() }),
                                );
                            } else if matches!(path.first(), Some(Step::Field { .. })) {
                                regs.insert(dst.clone(), RegOrigin::ParamField);
                            }
                        }
                    }
                    InstrKind::Load { dst, place } => match place {
                        Place::Field { field } => {
                            sum.read_fields.insert(field.clone());
                            regs.insert(dst.clone(), RegOrigin::Field(field.clone()));
                        }
                        Place::Index { field, index } => {
                            sum.read_fields.insert(field.clone());
                            regs.insert(dst.clone(), RegOrigin::Index(field.clone()));
                            if let Some(p) = extract_param_name(index, &regs)
                                && let Some(&len) = array_lens.get(field.as_str())
                            {
                                sum.param_array_lens.insert((proc.name.clone(), p), len);
                            }
                        }
                        Place::Path { field, .. } => {
                            sum.read_fields.insert(field.clone());
                        }
                        Place::Elem { .. } => {}
                    },
                    InstrKind::Atomic { place, old, .. } => match place {
                        Place::Field { field } => {
                            sum.read_fields.insert(field.clone());
                            regs.insert(old.clone(), RegOrigin::Field(field.clone()));
                        }
                        Place::Index { field, index } => {
                            sum.read_fields.insert(field.clone());
                            regs.insert(old.clone(), RegOrigin::Index(field.clone()));
                            if let Some(p) = extract_param_name(index, &regs)
                                && let Some(&len) = array_lens.get(field.as_str())
                            {
                                sum.param_array_lens.insert((proc.name.clone(), p), len);
                            }
                        }
                        Place::Path { field, .. } => {
                            sum.read_fields.insert(field.clone());
                        }
                        Place::Elem { .. } => {}
                    },
                    InstrKind::Let { dst, value } => {
                        regs.insert(dst.clone(), RegOrigin::Expr(value.clone()));
                    }
                    _ => {}
                }
            }
        }

        // Collect all branch conditions in this procedure to see which fields are guarded.
        let mut proc_guarded_fields: BTreeSet<String> = BTreeSet::new();
        let mut proc_has_nontrivial_guard = false;
        let mut proc_array_zero_checked: BTreeSet<String> = BTreeSet::new();
        let mut proc_array_written: BTreeSet<String> = BTreeSet::new();

        for b in &proc.blocks {
            if let Terminator::Branch { cond, .. } = &b.term {
                inspect_condition(
                    cond,
                    &regs,
                    &proc.name,
                    &mut proc_guarded_fields,
                    &mut proc_has_nontrivial_guard,
                    &mut proc_array_zero_checked,
                    &mut sum,
                    0,
                );
            }
        }

        // Inspect stores and atomic writes across blocks.
        let mut proc_inc_fields: BTreeSet<String> = BTreeSet::new();
        let mut proc_dec_fields: BTreeSet<String> = BTreeSet::new();

        for b in &proc.blocks {
            for ins in &b.instrs {
                let write: Option<(&Place, &Expr, bool)> = match &ins.kind {
                    InstrKind::Store { place, value } => Some((place, value, false)),
                    InstrKind::Atomic {
                        place,
                        value: Some(value),
                        expect,
                        ..
                    } => Some((place, value, expect.is_some())),
                    _ => None,
                };
                if let Some((place, value, is_cas)) = write {
                    match place {
                        Place::Field { field } => {
                            sum.written_fields.insert(field.clone());
                            if is_cas {
                                proc_guarded_fields.insert(field.clone());
                                proc_has_nontrivial_guard = true;
                            }
                            if let Some((is_add, delta)) = match_field_delta(field, value, &regs) {
                                if let DeltaKind::Param(ref p) = delta {
                                    sum.param_delta_used.insert((proc.name.clone(), p.clone()));
                                }
                                if is_add {
                                    proc_inc_fields.insert(field.clone());
                                } else {
                                    proc_dec_fields.insert(field.clone());
                                }
                                sum.updates.push(DeltaUpdate {
                                    proc_name: proc.name.clone(),
                                    block_id: b.id,
                                    field: field.clone(),
                                    delta,
                                    is_add,
                                });
                            } else if let Some(c) = resolve_const_int(value, &regs) {
                                sum.const_stores
                                    .push((proc.name.clone(), b.id, field.clone(), c));
                            }
                        }
                        Place::Index { field, index } => {
                            sum.written_fields.insert(field.clone());
                            proc_array_written.insert(field.clone());
                            if is_cas {
                                proc_guarded_fields.insert(field.clone());
                                proc_has_nontrivial_guard = true;
                            }
                            if let Some(p) = extract_param_name(index, &regs)
                                && let Some(&len) = array_lens.get(field.as_str())
                            {
                                sum.param_array_lens.insert((proc.name.clone(), p), len);
                            }
                            if let Some(p) = extract_param_name(value, &regs) {
                                sum.param_nonzero_id.insert((proc.name.clone(), p));
                            }
                            if is_array_unit_update(field, value, &regs) {
                                sum.array_unit_writes.insert(field.clone());
                            }
                        }
                        Place::Path { field, .. } => {
                            sum.written_fields.insert(field.clone());
                        }
                        Place::Elem { .. } => {}
                    }
                }
            }
        }

        for f in &proc_dec_fields {
            if proc_guarded_fields.contains(f) {
                sum.guarded_decrement_fields.insert(f.clone());
            }
        }
        // Only record unconditional increments when the procedure has no
        // state-field, struct-field, or non-zero constant guard.
        if proc_guarded_fields.is_empty() && !proc_has_nontrivial_guard {
            for f in &proc_inc_fields {
                sum.unconditionally_incrementable.insert(f.clone());
            }
        }
        for checked in &proc_array_zero_checked {
            for written in &proc_array_written {
                if checked != written {
                    sum.array_dependencies
                        .insert((checked.clone(), written.clone()));
                }
            }
        }
    }

    sum
}

fn resolve_expr<'a>(e: &'a Expr, regs: &'a BTreeMap<String, RegOrigin>, depth: u8) -> &'a Expr {
    if depth > 8 {
        return e;
    }
    if let Expr::Reg { id } = e
        && let Some(RegOrigin::Expr(inner)) = regs.get(id)
    {
        return resolve_expr(inner, regs, depth + 1);
    }
    e
}

fn resolve_field_name(e: &Expr, regs: &BTreeMap<String, RegOrigin>) -> Option<String> {
    let r = resolve_expr(e, regs, 0);
    if let Expr::Reg { id } = r
        && let Some(RegOrigin::Field(f)) = regs.get(id)
    {
        return Some(f.clone());
    }
    None
}

fn resolve_index_field_name(e: &Expr, regs: &BTreeMap<String, RegOrigin>) -> Option<String> {
    let r = resolve_expr(e, regs, 0);
    if let Expr::Reg { id } = r
        && let Some(RegOrigin::Index(f)) = regs.get(id)
    {
        return Some(f.clone());
    }
    None
}

fn extract_param_name(e: &Expr, regs: &BTreeMap<String, RegOrigin>) -> Option<String> {
    let r = resolve_expr(e, regs, 0);
    match r {
        Expr::Param { name } => Some(name.clone()),
        Expr::Convert { operand, .. } => extract_param_name(operand, regs),
        _ => None,
    }
}

fn resolve_const_int(e: &Expr, regs: &BTreeMap<String, RegOrigin>) -> Option<i128> {
    let r = resolve_expr(e, regs, 0);
    match r {
        Expr::Const {
            value: Value::Int(v),
            ..
        } => Some(*v),
        Expr::Convert { operand, .. } => resolve_const_int(operand, regs),
        _ => None,
    }
}

fn match_field_delta(
    field: &str,
    value: &Expr,
    regs: &BTreeMap<String, RegOrigin>,
) -> Option<(bool, DeltaKind)> {
    let r = resolve_expr(value, regs, 0);
    let Expr::Binary { op, lhs, rhs, .. } = r else {
        return None;
    };
    let is_add = match op {
        BinOp::Add => true,
        BinOp::Sub => false,
        _ => return None,
    };
    let lhs_is_field = resolve_field_name(lhs, regs).as_deref() == Some(field);
    let rhs_is_field = is_add && resolve_field_name(rhs, regs).as_deref() == Some(field);
    let other = if lhs_is_field {
        rhs
    } else if rhs_is_field {
        lhs
    } else {
        return None;
    };
    let delta = if let Some(c) = resolve_const_int(other, regs) {
        if is_add && c < 0 {
            return Some((false, DeltaKind::Const(c.saturating_neg())));
        }
        if !is_add && c < 0 {
            return Some((true, DeltaKind::Const(c.saturating_neg())));
        }
        DeltaKind::Const(c)
    } else if let Some(p) = extract_param_name(other, regs) {
        DeltaKind::Param(p)
    } else {
        DeltaKind::Other
    };
    Some((is_add, delta))
}

fn is_array_unit_update(field: &str, value: &Expr, regs: &BTreeMap<String, RegOrigin>) -> bool {
    if resolve_const_int(value, regs) == Some(1) {
        return true;
    }
    let r = resolve_expr(value, regs, 0);
    if let Expr::Binary {
        op: BinOp::Add,
        lhs,
        rhs,
        ..
    } = r
    {
        let lhs_arr = resolve_index_field_name(lhs, regs).as_deref() == Some(field);
        let rhs_arr = resolve_index_field_name(rhs, regs).as_deref() == Some(field);
        if lhs_arr && resolve_const_int(rhs, regs) == Some(1) {
            return true;
        }
        if rhs_arr && resolve_const_int(lhs, regs) == Some(1) {
            return true;
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn inspect_condition(
    cond: &Expr,
    regs: &BTreeMap<String, RegOrigin>,
    proc_name: &str,
    guarded_fields: &mut BTreeSet<String>,
    has_nontrivial_guard: &mut bool,
    array_zero_checked: &mut BTreeSet<String>,
    sum: &mut IrSummary,
    depth: u8,
) {
    if depth > 16 {
        return;
    }
    let r = resolve_expr(cond, regs, 0);
    // Recursively inspect boolean negation and compound And/Or conditions.
    if let Expr::Unary {
        op: UnOp::Not,
        operand,
        ..
    } = r
    {
        inspect_condition(
            operand,
            regs,
            proc_name,
            guarded_fields,
            has_nontrivial_guard,
            array_zero_checked,
            sum,
            depth + 1,
        );
        return;
    }
    if let Expr::Reg { id } = r {
        match regs.get(id) {
            Some(RegOrigin::Field(_)) | Some(RegOrigin::ParamField) => {
                *has_nontrivial_guard = true;
            }
            _ => {}
        }
        return;
    }
    let Expr::Binary { op, lhs, rhs, .. } = r else {
        return;
    };
    if matches!(op, BinOp::And | BinOp::Or) {
        inspect_condition(
            lhs,
            regs,
            proc_name,
            guarded_fields,
            has_nontrivial_guard,
            array_zero_checked,
            sum,
            depth + 1,
        );
        inspect_condition(
            rhs,
            regs,
            proc_name,
            guarded_fields,
            has_nontrivial_guard,
            array_zero_checked,
            sum,
            depth + 1,
        );
        return;
    }
    let is_ord = matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge);
    let is_cmp = is_ord || matches!(op, BinOp::Eq | BinOp::Ne);
    if !is_cmp {
        return;
    }
    for (a, b) in [(lhs, rhs), (rhs, lhs)] {
        if let Some(f) = resolve_field_name(a, regs) {
            *has_nontrivial_guard = true;
            if is_ord {
                guarded_fields.insert(f.clone());
            }
            if let Some(p) = extract_param_name(b, regs)
                && is_seq_name(&f)
            {
                sum.param_seq_fields.insert((proc_name.to_string(), p));
            }
        }
        if let Expr::Reg { id } = resolve_expr(a, regs, 0)
            && matches!(regs.get(id), Some(RegOrigin::ParamField))
        {
            *has_nontrivial_guard = true;
        }
        if let Some(arr) = resolve_index_field_name(a, regs)
            && resolve_const_int(b, regs) == Some(0)
        {
            *has_nontrivial_guard = true;
            array_zero_checked.insert(arr);
        }
        // Record direct integer constant comparisons against parameters (e.g. `code == 5000`).
        if let Some(p) = extract_param_name(a, regs)
            && let Some(c) = resolve_const_int(b, regs)
        {
            sum.param_compared_consts
                .entry((proc_name.to_string(), p))
                .or_default()
                .push((*op, c));
            if c != 0 {
                *has_nontrivial_guard = true;
            }
        }
        // Detect `param >= field + const` or `param < field + const` (deadline comparisons).
        if let Some(p) = extract_param_name(a, regs)
            && let Expr::Binary {
                op: BinOp::Add,
                lhs: bl,
                rhs: br,
                ..
            } = resolve_expr(b, regs, 0)
        {
            if resolve_field_name(bl, regs).is_some()
                && let Some(c) = resolve_const_int(br, regs)
                && c > 0
                && c <= 10_000
            {
                *has_nontrivial_guard = true;
                sum.param_deadlines
                    .entry((proc_name.to_string(), p.clone()))
                    .or_default()
                    .push(c);
            } else if resolve_field_name(br, regs).is_some()
                && let Some(c) = resolve_const_int(bl, regs)
                && c > 0
                && c <= 10_000
            {
                *has_nontrivial_guard = true;
                sum.param_deadlines
                    .entry((proc_name.to_string(), p))
                    .or_default()
                    .push(c);
            }
        }
    }
}

fn synthesize_initial(module: &Module) -> BTreeMap<String, Literal> {
    let sum = analyze_ir(module);
    let mut init = BTreeMap::new();

    // 1. Read-only capacity/limit integer fields.
    for f in &module.state.fields {
        let FieldKind::Data {
            ty: Type::Int { name: None, .. },
        } = &f.kind
        else {
            continue;
        };
        if !sum.written_fields.contains(&f.name) && is_capacity_name(&f.name) {
            init.insert(f.name.clone(), Literal::Int(INIT_CAPACITY));
        }
    }

    // 2. Bootstrap stock/pool integer fields: guarded-decremented fields that
    //    cannot be incremented unconditionally from zero.
    for f in &module.state.fields {
        let FieldKind::Data {
            ty: Type::Int { name: None, .. },
        } = &f.kind
        else {
            continue;
        };
        if init.contains_key(&f.name) {
            continue;
        }
        if sum.guarded_decrement_fields.contains(&f.name)
            && !sum.unconditionally_incrementable.contains(&f.name)
            && is_pool_name(&f.name)
        {
            init.insert(f.name.clone(), Literal::Int(INIT_CAPACITY));
        }
    }

    init
}

fn i128_to_literal(v: i128) -> Option<Literal> {
    if let Ok(i) = i64::try_from(v) {
        Some(Literal::Int(i))
    } else if let Ok(u) = u64::try_from(v) {
        Some(Literal::UInt(u))
    } else {
        None
    }
}

/// Build a valid integer domain strictly inside `ty.int_range()` and within
/// `potoca_contracts::MAX_DOMAIN`, never truncating `i128` casts.
fn int_range_domain(ty: &Type, want_lo: i128, want_hi: i128) -> DomainSpec {
    let (t_lo, t_hi) = ty
        .int_range()
        .unwrap_or((i64::MIN as i128, i64::MAX as i128));
    let lo = want_lo.clamp(t_lo, t_hi);
    let hi = want_hi.clamp(lo, t_hi);
    let span = hi.saturating_sub(lo);
    if span < potoca_contracts::MAX_DOMAIN as i128
        && let (Ok(lo64), Ok(hi64)) = (i64::try_from(lo), i64::try_from(hi))
    {
        return DomainSpec {
            range: Some([lo64, hi64]),
            values: None,
            clock: None,
        };
    }
    // Wide range: pick representative boundary values inside [lo, hi].
    let mut pts = vec![lo, hi];
    for p in [0i128, 1, lo.saturating_add(1), hi.saturating_sub(1)] {
        if p >= lo && p <= hi {
            pts.push(p);
        }
    }
    pts.sort();
    pts.dedup();
    let vals: Vec<Literal> = pts
        .into_iter()
        .filter_map(i128_to_literal)
        .take(potoca_contracts::MAX_DOMAIN)
        .collect();
    DomainSpec {
        range: None,
        values: Some(vals),
        clock: None,
    }
}

/// Select at most `limit` representative sorted values, always keeping the
/// mandatory boundary values (`must_keep`) and evenly spacing interior entries.
fn sample_sorted_preserving(pts: &[i128], must_keep: &[i128], limit: usize) -> (Vec<i128>, bool) {
    if pts.len() <= limit {
        return (pts.to_vec(), false);
    }
    let mut kept: BTreeSet<i128> = BTreeSet::new();
    if let Some(&first) = pts.first() {
        kept.insert(first);
    }
    if let Some(&last) = pts.last() {
        kept.insert(last);
    }
    for &v in must_keep {
        if pts.binary_search(&v).is_ok() {
            kept.insert(v);
        }
    }
    // Fill remaining slots with evenly spaced entries across `pts`.
    if kept.len() < limit && pts.len() > 2 {
        let slots = limit - kept.len();
        let max_idx = pts.len() - 1;
        for step in 1..=slots {
            let idx = (step * max_idx) / (slots + 1);
            kept.insert(pts[idx]);
            if kept.len() >= limit {
                break;
            }
        }
        // Top up deterministically if integer division collided on an already-kept entry.
        for &v in pts {
            if kept.len() >= limit {
                break;
            }
            kept.insert(v);
        }
    }
    let out: Vec<i128> = kept.into_iter().take(limit).collect();
    (out, true)
}

fn enum_domain_with_note(ty: &Type, consts: &[i128]) -> (DomainSpec, Option<String>) {
    let (t_lo, t_hi) = ty
        .int_range()
        .unwrap_or((i64::MIN as i128, i64::MAX as i128));
    let min_v = consts[0].clamp(t_lo, t_hi);
    let max_v = consts[consts.len() - 1].clamp(t_lo, t_hi);
    let lo = min_v.saturating_sub(1).clamp(t_lo, t_hi);
    let hi = max_v.saturating_add(1).clamp(t_lo, t_hi);
    let span = hi.saturating_sub(lo);
    if span < potoca_contracts::MAX_DOMAIN as i128
        && let (Ok(lo64), Ok(hi64)) = (i64::try_from(lo), i64::try_from(hi))
    {
        return (
            DomainSpec {
                range: Some([lo64, hi64]),
                values: None,
                clock: None,
            },
            None,
        );
    }
    // Sparse or wide enum (e.g. HTTP 200..500 or >256 constants): preserve
    // lo, min_v, max_v, hi and sample interior constants evenly.
    let mut pts = Vec::new();
    pts.push(lo);
    for &v in consts {
        if v >= t_lo && v <= t_hi {
            pts.push(v);
        }
    }
    pts.push(hi);
    pts.sort();
    pts.dedup();
    let total = pts.len();
    let (sampled, truncated) =
        sample_sorted_preserving(&pts, &[lo, min_v, max_v, hi], potoca_contracts::MAX_DOMAIN);
    let vals: Vec<Literal> = sampled.into_iter().filter_map(i128_to_literal).collect();
    let note = truncated.then(|| {
        format!(
            "enum domain truncated from {total} values to {} representative values (preserving lo={lo}, min={min_v}, max={max_v}, hi={hi})",
            vals.len()
        )
    });
    (
        DomainSpec {
            range: None,
            values: Some(vals),
            clock: None,
        },
        note,
    )
}

#[cfg(test)]
fn enum_domain(ty: &Type, consts: &[i128]) -> DomainSpec {
    enum_domain_with_note(ty, consts).0
}

fn clock_domain_with_note(ty: &Type, deadlines: &[i128]) -> (DomainSpec, Option<String>) {
    let (t_lo, t_hi) = ty.int_range().unwrap_or((0, i64::MAX as i128));
    let mut pts: Vec<i128> = Vec::new();
    let mut must_keep: Vec<i128> = Vec::new();
    if deadlines.is_empty() {
        for v in [0i128, 1, 2, 3] {
            pts.push(v.clamp(t_lo, t_hi));
        }
    } else {
        let zero = 0i128.clamp(t_lo, t_hi);
        pts.push(zero);
        must_keep.push(zero);
        let mut distinct: Vec<i128> = deadlines.iter().map(|&d| d.clamp(t_lo, t_hi)).collect();
        distinct.sort();
        distinct.dedup();
        if distinct.len() == 1 {
            let d = distinct[0];
            let half = (d / 2).max(0).clamp(t_lo, t_hi);
            let step = (d / 2).max(1);
            pts.push(half);
            pts.push(d.saturating_sub(1).clamp(t_lo, t_hi));
            pts.push(d);
            pts.push(d.saturating_add(step).clamp(t_lo, t_hi));
            must_keep.extend([d, d.saturating_add(step).clamp(t_lo, t_hi)]);
        } else {
            for &d in &distinct {
                pts.push(d.saturating_sub(1).clamp(t_lo, t_hi));
                pts.push(d);
                pts.push(d.saturating_add(1).clamp(t_lo, t_hi));
            }
            if let Some(&first_d) = distinct.first() {
                must_keep.push(first_d);
            }
            if let Some(&last_d) = distinct.last() {
                let past = last_d.saturating_add((last_d / 2).max(1)).clamp(t_lo, t_hi);
                pts.push(past);
                must_keep.extend([last_d.saturating_sub(1).clamp(t_lo, t_hi), last_d, past]);
            }
        }
    }
    pts.sort();
    pts.dedup();
    let total = pts.len();
    let (sampled, truncated) =
        sample_sorted_preserving(&pts, &must_keep, potoca_contracts::MAX_DOMAIN);
    let vals: Vec<Literal> = sampled.into_iter().filter_map(i128_to_literal).collect();
    let note = truncated.then(|| {
        format!(
            "clock domain truncated from {total} deadline sample points to {} representative values",
            vals.len()
        )
    });
    (
        DomainSpec {
            range: None,
            values: Some(vals),
            clock: Some("wall".into()),
        },
        note,
    )
}

#[cfg(test)]
fn clock_domain_for_type(ty: &Type, deadlines: &[i128]) -> DomainSpec {
    clock_domain_with_note(ty, deadlines).0
}

fn small_field_values(
    ty: &Type,
    consts_by_type: &BTreeMap<String, Vec<i128>>,
    string_consts_by_type: &BTreeMap<String, Vec<String>>,
    plain_string_consts: &[String],
    depth: u8,
) -> (Vec<Literal>, bool) {
    if depth > 3 {
        return (vec![zero_literal(ty)], true);
    }
    match ty {
        Type::Bool => (vec![Literal::Bool(false), Literal::Bool(true)], false),
        Type::Duration => (texts(&["0s", "1m"]), true),
        Type::Time => (texts(&["start", "start+1m"]), true),
        Type::Int { name: Some(tn), .. } => {
            if let Some(cs) = consts_by_type.get(tn)
                && !cs.is_empty()
            {
                let mut vals: Vec<Literal> = cs
                    .iter()
                    .take(3)
                    .copied()
                    .filter_map(i128_to_literal)
                    .collect();
                if vals.is_empty() {
                    vals.push(Literal::Int(0));
                }
                return (vals, cs.len() > 3);
            }
            let (lo, hi) = ty.int_range().unwrap_or((0, 1));
            let mut v = vec![0i128.clamp(lo, hi)];
            if 1 >= lo && 1 <= hi {
                v.push(1);
            }
            v.sort();
            v.dedup();
            (v.into_iter().filter_map(i128_to_literal).collect(), true)
        }
        Type::Int { .. } => {
            let (lo, hi) = ty.int_range().unwrap_or((0, 1));
            let mut v = vec![0i128.clamp(lo, hi)];
            if 1 >= lo && 1 <= hi {
                v.push(1);
            }
            v.sort();
            v.dedup();
            (v.into_iter().filter_map(i128_to_literal).collect(), false)
        }
        Type::String { name } => {
            let mut vals: Vec<String> = if let Some(tn) = name
                && let Some(cs) = string_consts_by_type.get(tn)
                && !cs.is_empty()
            {
                cs.iter().take(2).cloned().collect()
            } else if !plain_string_consts.is_empty() {
                plain_string_consts.iter().take(2).cloned().collect()
            } else {
                vec![String::new(), "a".into()]
            };
            vals.sort();
            vals.dedup();
            (vals.into_iter().map(Literal::Str).collect(), false)
        }
        Type::Struct { fields, .. } => {
            let (spec, trunc) = struct_domain(
                fields,
                consts_by_type,
                string_consts_by_type,
                plain_string_consts,
                depth + 1,
            );
            (spec.values.unwrap_or_default(), trunc.is_some())
        }
        Type::Array { len, elem } => {
            let z = zero_literal(elem);
            let mut out = vec![Literal::List(vec![z.clone(); *len as usize])];
            if *len > 0 {
                let (ev, _) = small_field_values(
                    elem,
                    consts_by_type,
                    string_consts_by_type,
                    plain_string_consts,
                    depth + 1,
                );
                if let Some(nz) = ev.into_iter().find(|v| *v != z) {
                    let mut one = vec![z; *len as usize];
                    one[0] = nz;
                    out.push(Literal::List(one));
                }
            }
            (out, *len > 1)
        }
        _ => (vec![zero_literal(ty)], true),
    }
}

fn struct_domain(
    fields: &[StructField],
    consts_by_type: &BTreeMap<String, Vec<i128>>,
    string_consts_by_type: &BTreeMap<String, Vec<String>>,
    plain_string_consts: &[String],
    depth: u8,
) -> (DomainSpec, Option<String>) {
    if fields.is_empty() {
        return (
            DomainSpec {
                range: None,
                values: Some(vec![Literal::Map(BTreeMap::new())]),
                clock: None,
            },
            None,
        );
    }

    let mut per_field: Vec<(&str, Vec<Literal>)> = Vec::with_capacity(fields.len());
    let mut any_field_truncated = false;
    let mut total_combos: usize = 1;
    for f in fields {
        let (vals, f_trunc) = small_field_values(
            &f.ty,
            consts_by_type,
            string_consts_by_type,
            plain_string_consts,
            depth,
        );
        any_field_truncated |= f_trunc;
        let vals = if vals.is_empty() {
            vec![zero_literal(&f.ty)]
        } else {
            vals
        };
        total_combos = total_combos.saturating_mul(vals.len());
        per_field.push((f.name.as_str(), vals));
    }

    let (combos, truncated_note) = if total_combos <= MAX_STRUCT_DOMAIN {
        // Exact bounded Cartesian product of field sample domains.
        let mut acc: Vec<BTreeMap<String, Literal>> = vec![BTreeMap::new()];
        for (fname, vals) in &per_field {
            let mut next = Vec::with_capacity(acc.len() * vals.len());
            for base in &acc {
                for v in vals {
                    let mut m = base.clone();
                    m.insert((*fname).to_string(), v.clone());
                    next.push(m);
                }
            }
            acc = next;
        }
        let note = any_field_truncated.then(|| {
            format!(
                "struct parameter explored {} bounded combinations (some field sub-domains were truncated)",
                acc.len()
            )
        });
        (acc, note)
    } else {
        // Representative one-field-at-a-time variations around the all-zero struct.
        let mut base = BTreeMap::new();
        for (fname, vals) in &per_field {
            base.insert((*fname).to_string(), vals[0].clone());
        }
        let mut acc = vec![base.clone()];
        for (fname, vals) in &per_field {
            for v in vals.iter().skip(1) {
                if acc.len() >= MAX_STRUCT_DOMAIN {
                    break;
                }
                let mut m = base.clone();
                m.insert((*fname).to_string(), v.clone());
                acc.push(m);
            }
        }
        let note = Some(format!(
            "struct parameter domain truncated from {total_combos} field combinations to {} representative values",
            acc.len()
        ));
        (acc, note)
    };

    (
        DomainSpec {
            range: None,
            values: Some(combos.into_iter().map(Literal::Map).collect()),
            clock: None,
        },
        truncated_note,
    )
}

/// A clock whose step divides the durations in the code and in the domains
/// drafted here.
fn draft_clock<'a>(module: &Module, names: impl Iterator<Item = &'a str> + Clone) -> ClockSpec {
    // `small_field_values` uses one minute.
    let minute = Value::Duration(60_000_000_000);
    let nested = names
        .clone()
        .filter_map(|n| module.procedure(n))
        .flat_map(|p| &p.params)
        .any(|p| !matches!(p.ty, Type::Time | Type::Duration) && p.ty.has_time());
    let drafted: Vec<&Value> = nested.then_some(&minute).into_iter().collect();
    propose(module, names, &drafted)
}

/// The start, one step later, and both sides of the longest duration in the
/// code.
fn moment_domain(ty: &Type, clock: &ClockSpec, follows: bool) -> DomainSpec {
    let read = |s: &str| potoca_ir::time::parse_duration(s).unwrap_or(0);
    let (step, until) = (read(&clock.step), read(&clock.until));
    let values: BTreeSet<i128> = [0, step, until - step, until].into();
    let text = |d: i128| match ty {
        Type::Time if d == 0 => "start".into(),
        Type::Time => format!("start+{}", short(d)),
        _ => short(d),
    };
    DomainSpec {
        range: None,
        values: Some(values.into_iter().map(|d| Literal::Str(text(d))).collect()),
        clock: follows.then(|| "wall_time".into()),
    }
}

fn synthesize_actions(
    module: &Module,
    supported_methods: &[String],
    _initial: &BTreeMap<String, Literal>,
) -> (Vec<ActionSpec>, Vec<String>) {
    let sum = analyze_ir(module);
    let mut domain_notes: Vec<String> = Vec::new();

    // Collect named integer constants grouped by named type (e.g. Event -> [1, 2, 3]).
    let mut consts_by_type: BTreeMap<String, Vec<i128>> = BTreeMap::new();
    for c in &module.constants {
        if let (
            Type::Int {
                name: Some(tname), ..
            },
            Value::Int(v),
        ) = (&c.ty, &c.value)
        {
            consts_by_type.entry(tname.clone()).or_default().push(*v);
        }
    }
    for vals in consts_by_type.values_mut() {
        vals.sort();
        vals.dedup();
    }

    // Compute a shared clock deadline list if any procedure uses a time/clock parameter.
    let mut all_deadlines: Vec<i128> = sum.param_deadlines.values().flatten().copied().collect();
    all_deadlines.sort();
    all_deadlines.dedup();

    // If multiple clock parameters have different integer types, clamp the shared
    // clock domain to the intersection of their int ranges so every parameter on
    // clock `wall` shares the exact same domain.
    let mut clock_lo = i128::MIN;
    let mut clock_hi = i128::MAX;
    let mut has_clock = false;
    for name in supported_methods {
        if let Some(proc) = module.procedure(name) {
            for p in &proc.params {
                let key = (name.clone(), p.name.clone());
                if matches!(p.ty, Type::Int { .. })
                    && (sum.param_deadlines.contains_key(&key) || is_clock_param_name(&p.name))
                    && let Some((lo, hi)) = p.ty.int_range()
                {
                    has_clock = true;
                    clock_lo = clock_lo.max(lo);
                    clock_hi = clock_hi.min(hi);
                }
            }
        }
    }
    let shared_clock_domain = if has_clock && clock_lo <= clock_hi {
        let fake_ty = if clock_lo < 0 {
            Type::Int {
                bits: 64,
                signed: true,
                name: None,
            }
        } else {
            Type::Int {
                bits: 64,
                signed: false,
                name: None,
            }
        };
        let (mut dom, clk_note) = clock_domain_with_note(&fake_ty, &all_deadlines);
        if let Some(n) = clk_note {
            domain_notes.push(n);
        }
        if let Some(ref mut vals) = dom.values {
            let mut clamped: Vec<i128> = vals
                .iter()
                .map(|l| match l {
                    Literal::Int(i) => i128::from(*i).clamp(clock_lo, clock_hi),
                    Literal::UInt(u) => i128::from(*u).clamp(clock_lo, clock_hi),
                    _ => 0,
                })
                .collect();
            clamped.sort();
            clamped.dedup();
            *vals = clamped.into_iter().filter_map(i128_to_literal).collect();
        }
        Some(dom)
    } else {
        None
    };

    // Collect string constants by named type (and untyped/plain string constants).
    let mut string_consts_by_type: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut plain_string_consts: Vec<String> = Vec::new();
    for c in &module.constants {
        if let (Type::String { name }, Value::String(s)) = (&c.ty, &c.value) {
            if let Some(tn) = name {
                string_consts_by_type
                    .entry(tn.clone())
                    .or_default()
                    .push(s.clone());
            } else {
                plain_string_consts.push(s.clone());
            }
        }
    }
    for vals in string_consts_by_type.values_mut() {
        vals.sort();
        vals.dedup();
    }
    plain_string_consts.sort();
    plain_string_consts.dedup();

    let moments = draft_clock(module, supported_methods.iter().map(String::as_str));
    let mut actions = Vec::new();
    for name in supported_methods {
        let Some(proc) = module.procedure(name) else {
            continue;
        };
        if proc.params.is_empty() {
            actions.push(ActionSpec::Name(name.clone()));
            continue;
        }
        let mut params = BTreeMap::new();
        for p in &proc.params {
            let key = (name.clone(), p.name.clone());
            let spec = match &p.ty {
                Type::Time | Type::Duration => {
                    let follows = p.ty == Type::Time && is_clock_param_name(&p.name);
                    moment_domain(&p.ty, &moments, follows)
                }
                Type::Bool => DomainSpec {
                    range: None,
                    values: Some(vec![Literal::Bool(false), Literal::Bool(true)]),
                    clock: None,
                },
                Type::String { name: type_name } => {
                    let mut vals: Vec<String> = if let Some(tn) = type_name
                        && let Some(cs) = string_consts_by_type.get(tn)
                        && !cs.is_empty()
                    {
                        cs.clone()
                    } else if !plain_string_consts.is_empty() {
                        plain_string_consts.clone()
                    } else {
                        vec!["a".into(), "b".into()]
                    };
                    if vals.len() > potoca_contracts::MAX_DOMAIN {
                        let total = vals.len();
                        vals.truncate(potoca_contracts::MAX_DOMAIN);
                        domain_notes.push(format!(
                            "string domain for {name}.{} truncated from {total} constants to {} values",
                            p.name,
                            vals.len()
                        ));
                    }
                    DomainSpec {
                        range: None,
                        values: Some(vals.into_iter().map(Literal::Str).collect()),
                        clock: None,
                    }
                }
                Type::Struct { fields, .. } => {
                    let (spec, trunc) = struct_domain(
                        fields,
                        &consts_by_type,
                        &string_consts_by_type,
                        &plain_string_consts,
                        0,
                    );
                    if let Some(n) = trunc {
                        domain_notes.push(format!("{name}.{}: {n}", p.name));
                    }
                    spec
                }
                Type::Array { len, elem } => {
                    let z = zero_literal(elem);
                    let mut vals = vec![Literal::List(vec![z.clone(); *len as usize])];
                    if *len > 0 {
                        let (ev, _) = small_field_values(
                            elem,
                            &consts_by_type,
                            &string_consts_by_type,
                            &plain_string_consts,
                            1,
                        );
                        if let Some(nz) = ev.into_iter().find(|v| *v != z) {
                            let mut one = vec![z; *len as usize];
                            one[0] = nz;
                            vals.push(Literal::List(one));
                        }
                        if *len > 1 {
                            domain_notes.push(format!(
                                "array parameter domain for {name}.{} sampled to {} representative value(s)",
                                p.name,
                                vals.len()
                            ));
                        }
                    }
                    DomainSpec {
                        range: None,
                        values: Some(vals),
                        clock: None,
                    }
                }
                Type::Int {
                    signed,
                    name: type_name,
                    ..
                } => {
                    if let Some(tn) = type_name
                        && let Some(vals) = consts_by_type.get(tn)
                        && !vals.is_empty()
                    {
                        let (spec, trunc) = enum_domain_with_note(&p.ty, vals);
                        if let Some(n) = trunc {
                            domain_notes.push(format!("{name}.{}: {n}", p.name));
                        }
                        spec
                    } else if sum.param_deadlines.contains_key(&key) || is_clock_param_name(&p.name)
                    {
                        match &shared_clock_domain {
                            Some(d) => d.clone(),
                            None => {
                                let (spec, trunc) = clock_domain_with_note(&p.ty, &all_deadlines);
                                if let Some(n) = trunc {
                                    domain_notes.push(format!("{name}.{}: {n}", p.name));
                                }
                                spec
                            }
                        }
                    } else if let Some(&len) = sum.param_array_lens.get(&key) {
                        let lo = if *signed { -1i128 } else { 0i128 };
                        let spec = int_range_domain(&p.ty, lo, i128::from(len));
                        if spec.range.is_none() {
                            domain_notes.push(format!(
                                "array index domain for {name}.{} truncated to {} boundary values (length {len})",
                                p.name,
                                spec.values.as_ref().map_or(0, Vec::len)
                            ));
                        }
                        spec
                    } else if sum.param_seq_fields.contains(&key) {
                        int_range_domain(&p.ty, 1, 3)
                    } else if sum.param_nonzero_id.contains(&key) {
                        DomainSpec {
                            range: None,
                            values: Some(vec![Literal::Int(1), Literal::Int(2)]),
                            clock: None,
                        }
                    } else if let Some(cmps) = sum.param_compared_consts.get(&key) {
                        let (t_lo, t_hi) =
                            p.ty.int_range()
                                .unwrap_or((i64::MIN as i128, i64::MAX as i128));
                        let outside_default = cmps
                            .iter()
                            .any(|&(_, c)| c >= t_lo && c <= t_hi && !(0..=2).contains(&c));
                        if outside_default {
                            let mut pts: Vec<i128> = [0i128, 1, 2]
                                .into_iter()
                                .map(|v| v.clamp(t_lo, t_hi))
                                .collect();
                            let mut must_keep = pts.clone();
                            for &(op, c) in cmps {
                                if c < t_lo || c > t_hi {
                                    continue;
                                }
                                pts.push(c);
                                must_keep.push(c);
                                if matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge) {
                                    pts.push(c.saturating_sub(1).clamp(t_lo, t_hi));
                                    pts.push(c.saturating_add(1).clamp(t_lo, t_hi));
                                }
                            }
                            pts.sort();
                            pts.dedup();
                            let total = pts.len();
                            let (sampled, truncated) = sample_sorted_preserving(
                                &pts,
                                &must_keep,
                                potoca_contracts::MAX_DOMAIN,
                            );
                            if truncated {
                                domain_notes.push(format!(
                                    "integer domain for {name}.{} truncated from {total} compared constants to {} values",
                                    p.name,
                                    sampled.len()
                                ));
                            }
                            DomainSpec {
                                range: None,
                                values: Some(
                                    sampled.into_iter().filter_map(i128_to_literal).collect(),
                                ),
                                clock: None,
                            }
                        } else {
                            int_range_domain(&p.ty, 0, 2)
                        }
                    } else {
                        int_range_domain(&p.ty, 0, 2)
                    }
                }
                _ => continue,
            };
            params.insert(p.name.clone(), spec);
        }
        actions.push(ActionSpec::Full {
            name: name.clone(),
            params,
            requires: None,
            ensures: vec![],
        });
    }
    (actions, domain_notes)
}

fn texts(values: &[&str]) -> Vec<Literal> {
    values.iter().map(|s| Literal::Str((*s).into())).collect()
}

fn zero_literal(ty: &Type) -> Literal {
    match ty {
        Type::Duration => Literal::Str("0s".into()),
        Type::Time => Literal::Str("zero".into()),
        Type::Bool => Literal::Bool(false),
        Type::Int { .. } => Literal::Int(0),
        Type::String { .. } => Literal::Str(String::new()),
        Type::Array { len, elem } => Literal::List(vec![zero_literal(elem); *len as usize]),
        Type::Struct { .. } | Type::Map { .. } => Literal::Map(BTreeMap::new()),
        Type::Slice { .. } => Literal::List(Vec::new()),
        Type::Error | Type::Keys { .. } => Literal::Int(0),
    }
}

fn propose_from_ir(module: &Module, initial: &BTreeMap<String, Literal>) -> Vec<Candidate> {
    let sum = analyze_ir(module);
    let mut out: Vec<Candidate> = Vec::new();

    let init_int = |name: &str| -> i128 {
        match initial.get(name) {
            Some(Literal::Int(v)) => i128::from(*v),
            Some(Literal::UInt(v)) => i128::from(*v),
            _ => 0,
        }
    };

    // Map enum named types to their sorted package constants (value, name).
    let mut enum_consts: BTreeMap<String, Vec<(i128, String)>> = BTreeMap::new();
    for c in &module.constants {
        if let (
            Type::Int {
                name: Some(tname), ..
            },
            Value::Int(v),
        ) = (&c.ty, &c.value)
        {
            enum_consts
                .entry(tname.clone())
                .or_default()
                .push((*v, c.name.clone()));
        }
    }
    for list in enum_consts.values_mut() {
        list.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    }

    // Map array lengths to matching constant names (e.g. 3 -> NumSeats).
    let mut const_for_len: BTreeMap<u32, String> = BTreeMap::new();
    for c in &module.constants {
        if let (Type::Int { name: None, .. }, Value::Int(v)) = (&c.ty, &c.value)
            && *v > 0
            && *v <= 256
        {
            const_for_len
                .entry(*v as u32)
                .or_insert_with(|| c.name.clone());
        }
    }

    let read_only_caps: Vec<String> = module
        .state
        .fields
        .iter()
        .filter_map(|f| match &f.kind {
            FieldKind::Data {
                ty: Type::Int { name: None, .. },
            } if !sum.written_fields.contains(&f.name) && is_capacity_name(&f.name) => {
                Some(f.name.clone())
            }
            _ => None,
        })
        .collect();

    // 1. Conservation laws from paired opposite-sign updates within the same procedure.
    let mut adj: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut updates_by_proc: BTreeMap<&str, Vec<&DeltaUpdate>> = BTreeMap::new();
    for u in &sum.updates {
        updates_by_proc.entry(&u.proc_name).or_default().push(u);
    }
    for updates in updates_by_proc.values() {
        for a in updates {
            if a.is_add {
                continue;
            }
            for b in updates {
                if !b.is_add || a.field == b.field || a.delta != b.delta {
                    continue;
                }
                // Only pair transfer updates with non-trivial or matching parameter/const deltas
                // when both fields are plain integer fields (not balance+counter mixes where
                // one is a net balance and the other is a monotonic counter).
                if a.delta == DeltaKind::Const(1)
                    && (is_net_balance_name(&a.field) || is_net_balance_name(&b.field))
                {
                    continue;
                }
                adj.entry(a.field.clone())
                    .or_default()
                    .insert(b.field.clone());
                adj.entry(b.field.clone())
                    .or_default()
                    .insert(a.field.clone());
            }
        }
    }

    let mut visited: BTreeSet<String> = BTreeSet::new();
    let mut transfer_components: Vec<Vec<String>> = Vec::new();
    let adj_keys: Vec<String> = adj.keys().cloned().collect();
    for start in adj_keys {
        if visited.contains(&start) {
            continue;
        }
        let mut comp = Vec::new();
        let mut stack = vec![start];
        while let Some(cur) = stack.pop() {
            if !visited.insert(cur.clone()) {
                continue;
            }
            comp.push(cur.clone());
            if let Some(nbrs) = adj.get(&cur) {
                for n in nbrs {
                    if !visited.contains(n) {
                        stack.push(n.clone());
                    }
                }
            }
        }
        comp.sort();
        if comp.len() >= 2 {
            transfer_components.push(comp);
        }
    }

    for (idx, comp) in transfer_components.iter().enumerate() {
        let sum_expr = comp.join(" + ");
        let init_sum: i128 = comp
            .iter()
            .fold(0i128, |acc, f| acc.saturating_add(init_int(f)));
        let suffix = if idx == 0 {
            String::new()
        } else {
            format!("{}", idx + 1)
        };
        if let Some(cap) = read_only_caps.iter().find(|c| init_int(c) == init_sum) {
            out.push(Candidate {
                name: format!("StockConservation{suffix}"),
                assert: format!("{sum_expr} == {cap}"),
                rationale: format!(
                    "Paired opposite-sign updates move units among {} while {cap} is constant.",
                    comp.join(", ")
                ),
                kind: "conservation",
                priority: 1,
            });
            // Also propose upper bounds of transferred fields against capacity.
            for f in comp {
                out.push(Candidate {
                    name: format!("{f}Within{cap}"),
                    assert: format!("{f} <= {cap}"),
                    rationale: format!("{f} participates in transfers bounded by {cap}."),
                    kind: "bound",
                    priority: 2,
                });
            }
        } else if init_sum > 0 {
            out.push(Candidate {
                name: format!("BalanceConservation{suffix}"),
                assert: format!("{sum_expr} == {init_sum}"),
                rationale: format!(
                    "Paired opposite-sign updates preserve the sum of {}.",
                    comp.join(", ")
                ),
                kind: "conservation",
                priority: 1,
            });
        }
    }

    // 2. Linear net-balance relations: field B incremented alongside P and decremented alongside N.
    let mut updates_by_block: BTreeMap<(&str, u32), Vec<&DeltaUpdate>> = BTreeMap::new();
    for u in &sum.updates {
        updates_by_block
            .entry((&u.proc_name, u.block_id))
            .or_default()
            .push(u);
    }
    let mut inc_cooccur: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut dec_cooccur: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for ups in updates_by_block.values() {
        for b in ups {
            for other in ups {
                if b.field == other.field || !other.is_add || b.delta != other.delta {
                    continue;
                }
                if b.is_add {
                    inc_cooccur
                        .entry(b.field.clone())
                        .or_default()
                        .insert(other.field.clone());
                } else {
                    dec_cooccur
                        .entry(b.field.clone())
                        .or_default()
                        .insert(other.field.clone());
                }
            }
        }
    }
    for (bal, pos_set) in &inc_cooccur {
        let Some(neg_set) = dec_cooccur.get(bal) else {
            continue;
        };
        if pos_set.len() == 1 && neg_set.len() == 1 {
            let pos = pos_set.iter().next().unwrap();
            let neg = neg_set.iter().next().unwrap();
            if pos != neg && init_int(pos).checked_sub(init_int(neg)) == Some(init_int(bal)) {
                out.push(Candidate {
                    name: format!("{bal}MatchesDifference"),
                    assert: format!("{bal} == {pos} - {neg}"),
                    rationale: format!(
                        "{bal} increases alongside {pos} and decreases alongside {neg}."
                    ),
                    kind: "balance",
                    priority: 2,
                });
                out.push(Candidate {
                    name: format!("{neg}Within{pos}"),
                    assert: format!("{neg} <= {pos}"),
                    rationale: format!("{neg} offsets {pos} through {bal}."),
                    kind: "bound",
                    priority: 3,
                });
            }
        }
    }

    // 3. Unit-incremented counters (F++): candidate `F <= 1` when type has an enum state field.
    let has_enum_field = module.state.fields.iter().any(|f| {
        matches!(
            &f.kind,
            FieldKind::Data {
                ty: Type::Int { name: Some(n), .. }
            } if enum_consts.get(n).is_some_and(|v| v.len() >= 2)
        )
    });
    if has_enum_field {
        let mut unit_inc_fields: BTreeSet<String> = BTreeSet::new();
        for u in &sum.updates {
            if u.is_add && u.delta == DeltaKind::Const(1) {
                unit_inc_fields.insert(u.field.clone());
            }
        }
        for f in unit_inc_fields {
            if init_int(&f) == 0 && !is_retry_name(&f) {
                out.push(Candidate {
                    name: format!("{f}AtMostOne"),
                    assert: format!("{f} <= 1"),
                    rationale: format!(
                        "{f} is incremented by 1 under state transitions (at-most-once effect candidate)."
                    ),
                    kind: "at_most_once",
                    priority: 3,
                });
            }
        }
    }

    // 4. Enum range validity for named integer enum fields.
    for f in &module.state.fields {
        if let FieldKind::Data {
            ty: Type::Int {
                name: Some(tname), ..
            },
        } = &f.kind
            && let Some(consts) = enum_consts.get(tname)
            && consts.len() >= 2
        {
            let first = &consts[0];
            let last = &consts[consts.len() - 1];
            // Check contiguous range.
            let contiguous = consts.windows(2).all(|w| w[1].0 == w[0].0 + 1);
            if contiguous {
                out.push(Candidate {
                    name: format!("Valid{}", f.name),
                    assert: format!("{} >= {} && {} <= {}", f.name, first.1, f.name, last.1),
                    rationale: format!(
                        "{} has named enum type {tname} with constants {}..{}.",
                        f.name, first.1, last.1
                    ),
                    kind: "enum_range",
                    priority: 4,
                });
            }
        }
    }

    // 5. Non-negativity for signed non-enum integer fields mutated arithmetically.
    let mut arith_fields: BTreeSet<String> = BTreeSet::new();
    for u in &sum.updates {
        arith_fields.insert(u.field.clone());
    }
    for f in &module.state.fields {
        let FieldKind::Data {
            ty:
                Type::Int {
                    signed: true,
                    name: None,
                    ..
                },
        } = &f.kind
        else {
            continue;
        };
        if arith_fields.contains(&f.name) && init_int(&f.name) >= 0 {
            out.push(Candidate {
                name: format!("NonNegative{}", f.name),
                assert: format!("{} >= 0", f.name),
                rationale: format!(
                    "{} is a signed integer field modified by arithmetic starting at {}.",
                    f.name,
                    init_int(&f.name)
                ),
                kind: "non_negative",
                priority: 5,
            });
        }
    }

    // 6. Fixed-size array invariants (`forall i in 0..N - 1: ...`).
    for f in &module.state.fields {
        let FieldKind::Data {
            ty: Type::Array { len, elem: elem_ty },
        } = &f.kind
        else {
            continue;
        };
        if !matches!(elem_ty.as_ref(), Type::Int { .. }) || *len == 0 {
            continue;
        }
        let upper = match const_for_len.get(len) {
            Some(c) => format!("{c} - 1"),
            None => format!("{}", len - 1),
        };
        if sum.array_unit_writes.contains(&f.name) {
            out.push(Candidate {
                name: format!("{}AtMostOne", f.name),
                assert: format!("forall i in 0..{upper}: {}[i] <= 1", f.name),
                rationale: format!("Elements of {} are incremented/set to 1 per slot.", f.name),
                kind: "array_bound",
                priority: 3,
            });
        }
    }
    for (checked, written) in &sum.array_dependencies {
        if let Some(f) = module.field(written)
            && let Some(cf) = module.field(checked)
            && let FieldKind::Data {
                ty: Type::Array { len, elem },
            } = &f.kind
            && let FieldKind::Data {
                ty:
                    Type::Array {
                        len: checked_len,
                        elem: checked_elem,
                    },
            } = &cf.kind
            && *checked_len == *len
            && matches!(elem.as_ref(), Type::Int { .. })
            && matches!(checked_elem.as_ref(), Type::Int { .. })
            && *len > 0
            && sum.array_unit_writes.contains(written)
            && sum.array_unit_writes.contains(checked)
        {
            let upper = match const_for_len.get(len) {
                Some(c) => format!("{c} - 1"),
                None => format!("{}", len - 1),
            };
            out.push(Candidate {
                name: format!("{written}Within{checked}"),
                assert: format!("forall i in 0..{upper}: {written}[i] <= {checked}[i]"),
                rationale: format!("Mutating {written}[i] is guarded by {checked}[i] != 0."),
                kind: "array_relation",
                priority: 2,
            });
        }
    }

    // 7. Bounded slice/map length candidates (e.g. `len(Jobs) <= Limit`, `Active == len(Leases)`).
    let limit_consts: Vec<String> = module
        .constants
        .iter()
        .filter_map(|c| match (&c.ty, &c.value) {
            (Type::Int { name: None, .. }, Value::Int(v))
                if *v > 0 && *v <= 32 && is_capacity_name(&c.name) =>
            {
                Some(c.name.clone())
            }
            _ => None,
        })
        .collect();
    let count_fields: Vec<String> = module
        .state
        .fields
        .iter()
        .filter_map(|f| match &f.kind {
            FieldKind::Data {
                ty: Type::Int { name: None, .. },
            } if arith_fields.contains(&f.name) && is_count_name(&f.name) => Some(f.name.clone()),
            _ => None,
        })
        .collect();
    for f in &module.state.fields {
        let is_collection = matches!(
            &f.kind,
            FieldKind::Data {
                ty: Type::Slice { .. } | Type::Map { .. }
            }
        );
        if !is_collection {
            continue;
        }
        for lim in &limit_consts {
            out.push(Candidate {
                name: format!("{}Within{lim}", f.name),
                assert: format!("len({}) <= {lim}", f.name),
                rationale: format!("Collection {} length bounded by constant {lim}.", f.name),
                kind: "collection_bound",
                priority: 2,
            });
        }
        for cap in &read_only_caps {
            out.push(Candidate {
                name: format!("{}Within{cap}", f.name),
                assert: format!("len({}) <= {cap}", f.name),
                rationale: format!("Collection {} length bounded by field {cap}.", f.name),
                kind: "collection_bound",
                priority: 2,
            });
        }
        for cnt in &count_fields {
            out.push(Candidate {
                name: format!("{cnt}MatchesLen{}", f.name),
                assert: format!("{cnt} == len({})", f.name),
                rationale: format!("Counter {cnt} tracks the length of {}.", f.name),
                kind: "collection_count",
                priority: 2,
            });
        }
    }

    // Sanitize all generated property names so none collide with built-in or
    // TLA+ reserved property names.
    for c in &mut out {
        c.name = sanitize_property_name(&c.name);
    }

    // Deterministic sort and deduplication by expression + name.
    out.sort_by(|a, b| {
        a.priority
            .cmp(&b.priority)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.assert.cmp(&b.assert))
    });
    let mut seen_expr = BTreeSet::new();
    let mut seen_name = BTreeSet::new();
    out.retain(|c| {
        if seen_expr.contains(&c.assert) || seen_name.contains(&c.name) {
            return false;
        }
        seen_expr.insert(c.assert.clone());
        seen_name.insert(c.name.clone());
        true
    });
    out.truncate(MAX_CANDIDATES);
    out
}

/// Reserved property names (built-in Potoca properties, model-level names,
/// and TLA+ keywords) that generated candidate invariants must never use.
const RESERVED_PROPERTY_NAMES: &[&str] = &[
    "WithinBound",
    "Init",
    "Next",
    "Spec",
    "TypeOK",
    "View",
    "Quiescent",
    "Healthy",
    "ASSUME",
    "ASSUMPTION",
    "AXIOM",
    "CASE",
    "CHOOSE",
    "CONSTANT",
    "CONSTANTS",
    "DOMAIN",
    "ELSE",
    "ENABLED",
    "EXCEPT",
    "EXTENDS",
    "FALSE",
    "IF",
    "IN",
    "INSTANCE",
    "LET",
    "LOCAL",
    "MODULE",
    "OTHER",
    "SF_",
    "SUBSET",
    "THEN",
    "THEOREM",
    "TRUE",
    "UNCHANGED",
    "UNION",
    "VARIABLE",
    "VARIABLES",
    "WF_",
    "WITH",
];

fn is_reserved_property_name(name: &str) -> bool {
    potoca_contracts::BUILTIN_PROPERTIES.contains(&name)
        || RESERVED_PROPERTY_NAMES.contains(&name)
        || name.starts_with("WF_")
        || name.starts_with("SF_")
        || name.starts_with("Inv_")
        || name.starts_with("Call_")
        || name.starts_with("Vac_")
        || name.starts_with("Ens_")
        || name.starts_with("S_")
}

fn sanitize_property_name(name: &str) -> String {
    let mut s: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if s.is_empty() || !potoca_contracts::is_identifier(&s) || is_reserved_property_name(&s) {
        s = format!("Prop_{s}");
    }
    s
}

fn is_count_name(name: &str) -> bool {
    has_token(
        name,
        &["active", "count", "len", "length", "size", "num", "total"],
    )
}

// ============================================================================
// TLC Truth and Vacuity Verification
// ============================================================================

#[derive(Debug, Default, Clone)]
struct BuiltinFlags {
    raced: bool,
    unhealthy: bool,
    /// Set ONLY when `WithinBound` (`model.max_len`) was actually violated
    /// during exploration, meaning behaviours needing longer slices/maps were cut.
    bound_cut: Option<u32>,
    /// Built-in safety checks (including `WithinBound`) that timed out, errored,
    /// went out of range, or explored 0 states.
    inconclusive_builtins: Vec<String>,
    /// Built-in safety checks that only held under the automatic call bound.
    bounded_builtins: Vec<String>,
}

impl BuiltinFlags {
    /// The code has a data race, or the check for one has no full verdict.
    fn may_race(&self) -> bool {
        let open = |names: &[String]| names.iter().any(|n| n == "NoDataRace");
        self.raced || open(&self.inconclusive_builtins) || open(&self.bounded_builtins)
    }
}

#[derive(Debug, Default, Clone)]
struct VacuityOutcome {
    effective: Vec<String>,
    ineffective: Vec<String>,
    /// Actions whose effectiveness could not be proved (vacuity check was
    /// bounded without witnessing them, timed out, errored, or explored 0 states).
    unchecked: Vec<String>,
    /// Explicit failure/incompleteness reason for the vacuity check, if any.
    failure_reason: Option<String>,
    notes: Vec<String>,
}

struct CheckCandidatesResult {
    outcomes: Vec<CandidateOutcome>,
    builtin_findings: Vec<BuiltinFinding>,
    effective_actions: Vec<String>,
    ineffective_actions: Vec<String>,
    notes: Vec<String>,
    /// Set to `Some(BOUNDED_FALLBACK_CALLS)` when any confirmed candidate
    /// relied on the automatic fallback call bound while `base.model.max_calls`
    /// was `None`.
    fallback_max_calls: Option<u32>,
}

fn capped_timeout(tlc_cfg: &TlcConfig, explicit: bool, default_cap_secs: u64) -> Duration {
    if explicit {
        tlc_cfg.timeout
    } else {
        Duration::from_secs(tlc_cfg.timeout.as_secs().min(default_cap_secs).max(1))
    }
}

fn zero_states_outcome(cand: &Candidate) -> CandidateOutcome {
    CandidateOutcome {
        name: cand.name.clone(),
        assert: cand.assert.clone(),
        kind: cand.kind.into(),
        rationale: cand.rationale.clone(),
        verdict: CandidateVerdict::Inconclusive,
        status: Some(Status::Inconclusive),
        detail: Some("nothing was checked: TLC explored 0 distinct states".into()),
        counterexample_summary: None,
    }
}

fn check_candidates(
    tlc_cfg: &TlcConfig,
    module: &Module,
    base: &ContractFile,
    proposed: &[Candidate],
    explicit_timeout: bool,
) -> Result<CheckCandidatesResult, SuggestError> {
    let tmp = tempfile::tempdir().map_err(|e| SuggestError::Tool(e.to_string()))?;
    let mut extra_notes: Vec<String> = Vec::new();

    // 1. Resolve all proposed invariants and run triviality / vacuity check.
    let mut full_contract = base.clone();
    let mut valid_candidates: Vec<&Candidate> = Vec::new();
    let mut outcomes: BTreeMap<String, CandidateOutcome> = BTreeMap::new();

    for cand in proposed {
        let mut probe = base.clone();
        probe.invariants = vec![InvariantSpec {
            name: cand.name.clone(),
            assert: cand.assert.clone(),
            description: Some(cand.rationale.clone()),
        }];
        match potoca_contracts::resolve("draft.yaml", &probe, module) {
            Err(e) => {
                outcomes.insert(
                    cand.name.clone(),
                    CandidateOutcome {
                        name: cand.name.clone(),
                        assert: cand.assert.clone(),
                        kind: cand.kind.into(),
                        rationale: cand.rationale.clone(),
                        verdict: CandidateVerdict::Inconclusive,
                        status: Some(Status::Error),
                        detail: Some(format!("expression could not be resolved: {e}")),
                        counterexample_summary: None,
                    },
                );
            }
            Ok(resolved) => {
                let triv = pipeline::trivial_invariants(&resolved, module);
                if let Some(d) = triv.first() {
                    outcomes.insert(
                        cand.name.clone(),
                        CandidateOutcome {
                            name: cand.name.clone(),
                            assert: cand.assert.clone(),
                            kind: cand.kind.into(),
                            rationale: cand.rationale.clone(),
                            verdict: CandidateVerdict::Vacuous,
                            status: Some(Status::Inconclusive),
                            detail: Some(d.message.clone()),
                            counterexample_summary: None,
                        },
                    );
                } else {
                    valid_candidates.push(cand);
                    full_contract.invariants.push(InvariantSpec {
                        name: cand.name.clone(),
                        assert: cand.assert.clone(),
                        description: Some(cand.rationale.clone()),
                    });
                }
            }
        }
    }

    let resolved_full = potoca_contracts::resolve("draft.yaml", &full_contract, module)
        .map_err(|e| SuggestError::Tool(format!("internal draft resolution failed: {e}")))?;

    // 2. Check action vacuity (ActionEffective) so we know whether the
    //    synthesized initial state & domains actually exercise every method.
    let vacuity = check_action_vacuity(
        tlc_cfg,
        module,
        &resolved_full,
        tmp.path(),
        explicit_timeout,
    )?;
    extra_notes.extend(vacuity.notes.clone());

    // 3. Fast path: run TLC once with ALL candidates + built-ins + WithinBound.
    //    If TLC returns NoError with NO pruning and distinct > 0, every candidate
    //    holds on the unpruned, healthy, race-free model (still qualified by
    //    vacuity and WithinBound!). If WithinBound is violated, re-run without
    //    WithinBound and mark passing candidates BOUNDED_VERIFIED.
    let mut builtin_findings: Vec<BuiltinFinding> = Vec::new();
    let mut fast_cfg = tlc_cfg.clone();
    fast_cfg.timeout = capped_timeout(tlc_cfg, explicit_timeout, 20);

    let mut combined_builtin_violation: Option<BuiltinFinding> = None;
    let mut bound_cut: Option<u32> = None;
    let mut fallback_max_calls: Option<u32> = None;

    let combined_ok = match codegen::generate(module, &resolved_full, codegen::Options::default()) {
        Ok(model) => {
            let bound_name: Option<String> = model
                .properties
                .iter()
                .find(|x| x.kind == PropertyKind::Bound)
                .map(|x| x.tla_name.clone());
            let mut names: Vec<&str> = model
                .properties
                .iter()
                .filter(|x| !matches!(x.kind, PropertyKind::Witness(_)))
                .map(|x| x.tla_name.as_str())
                .collect();
            let mut run_idx = 0u32;
            loop {
                run_idx += 1;
                let cfg = model.cfg(&names);
                let dir = tmp.path().join(format!("combined_{run_idx}"));
                let run = tlc::run(&fast_cfg, &dir, &model.module_name, &model.tla, &cfg)
                    .map_err(|e| SuggestError::Tool(e.to_string()))?;
                match run.outcome {
                    Outcome::NoError if run.stats.distinct == Some(0) => {
                        // A check that explored zero states checked nothing -> INCONCLUSIVE.
                        for cand in &valid_candidates {
                            outcomes.insert(cand.name.clone(), zero_states_outcome(cand));
                        }
                        break true;
                    }
                    Outcome::NoError => {
                        let (base_detail, bounded) = if let Some(mc) = resolved_full.max_calls {
                            (
                                format!(
                                    "confirmed by TLC up to {mc} calls ({} distinct states)",
                                    run.stats.distinct.unwrap_or(0)
                                ),
                                true,
                            )
                        } else if let Some(ml) = bound_cut {
                            (
                                format!(
                                    "confirmed by TLC up to model.max_len = {ml} ({} distinct states)",
                                    run.stats.distinct.unwrap_or(0)
                                ),
                                true,
                            )
                        } else {
                            (
                                format!(
                                    "confirmed exhaustively by TLC ({} distinct states)",
                                    run.stats.distinct.unwrap_or(0)
                                ),
                                false,
                            )
                        };
                        let flags = BuiltinFlags {
                            bound_cut,
                            ..BuiltinFlags::default()
                        };
                        let (verdict, status, detail) =
                            qualify_pass(base_detail, bounded, &flags, &vacuity);
                        for cand in &valid_candidates {
                            outcomes.insert(
                                cand.name.clone(),
                                CandidateOutcome {
                                    name: cand.name.clone(),
                                    assert: cand.assert.clone(),
                                    kind: cand.kind.into(),
                                    rationale: cand.rationale.clone(),
                                    verdict,
                                    status: Some(status),
                                    detail: Some(detail.clone()),
                                    counterexample_summary: None,
                                },
                            );
                        }
                        break true;
                    }
                    Outcome::Violated { invariant, .. }
                        if bound_name.as_deref() == Some(invariant.as_str()) =>
                    {
                        // Behaviours needing slices/maps longer than model.max_len were cut:
                        // not a defect, but exploration is bounded, never exhaustive.
                        bound_cut = resolved_full.max_len;
                        names.retain(|n| *n != invariant);
                        if names.is_empty() {
                            break true;
                        }
                    }
                    Outcome::Violated { invariant, trace } => {
                        if !invariant.starts_with("Inv_") {
                            let summary = summarize_trace(&trace, module, &resolved_full);
                            combined_builtin_violation = Some(BuiltinFinding {
                                name: invariant,
                                status: Status::Violated,
                                message:
                                    "built-in safety property does not hold on the extracted model"
                                        .into(),
                                counterexample_summary: Some(summary),
                            });
                        }
                        break false;
                    }
                    _ => break false,
                }
            }
        }
        Err(_) => false,
    };

    // 4. Slow / exact path (when any property failed, overflowed or timed out):
    //    check built-ins and EACH candidate independently with NO pruning from
    //    other failed candidates so no false invariant can ever pass due to
    //    pruning!
    if !combined_ok {
        let mut probe_cfg = tlc_cfg.clone();
        probe_cfg.timeout = capped_timeout(tlc_cfg, explicit_timeout, 5);

        // Check built-in properties alone (no contract invariants), preserving
        // any built-in violation already observed in the combined run and
        // checking whether `WithinBound` (`model.max_len`) was hit.
        if let Ok(resolved_base) = potoca_contracts::resolve("draft.yaml", base, module) {
            let (bfs, b_notes, hit_bound) = check_builtins_only(
                &probe_cfg,
                module,
                &resolved_base,
                &tmp.path().join("builtins"),
                combined_builtin_violation,
                bound_cut,
            )?;
            builtin_findings = bfs;
            extra_notes.extend(b_notes);
            bound_cut = bound_cut.or(hit_bound);
        } else if let Some(bf) = combined_builtin_violation {
            builtin_findings.push(bf);
        }

        // The draft has to say what made these checks finish.
        if builtin_findings
            .iter()
            .any(|b| b.message.contains(UNBOUNDED_BUILTIN))
        {
            fallback_max_calls = Some(BOUNDED_FALLBACK_CALLS);
        }
        let flags = flags_from_builtins(&builtin_findings, bound_cut);

        // If an unpruned check hits OutOfRange or Timeout on an unbounded model,
        // remaining holding candidates would hit the same infinite state space;
        // switch straight to bounded verification (honestly marked BOUNDED_VERIFIED).
        let mut model_unbounded = false;
        for (idx, cand) in valid_candidates.iter().enumerate() {
            let mut single = base.clone();
            single.invariants = vec![InvariantSpec {
                name: cand.name.clone(),
                assert: cand.assert.clone(),
                description: Some(cand.rationale.clone()),
            }];
            let Ok(resolved) = potoca_contracts::resolve("draft.yaml", &single, module) else {
                continue;
            };
            let (outcome, hit_unbounded, used_fallback_bound) = check_one_candidate(
                &probe_cfg,
                module,
                &resolved,
                cand,
                &tmp.path().join(format!("cand_{idx}")),
                model_unbounded,
                &flags,
                &vacuity,
            )?;
            if hit_unbounded {
                model_unbounded = true;
            }
            if used_fallback_bound && matches!(outcome.verdict, CandidateVerdict::ConfirmedBounded)
            {
                fallback_max_calls = Some(BOUNDED_FALLBACK_CALLS);
            }
            outcomes.insert(cand.name.clone(), outcome);
        }
    }

    // Preserve deterministic candidate ordering.
    let ordered: Vec<CandidateOutcome> = proposed
        .iter()
        .filter_map(|c| outcomes.remove(&c.name))
        .collect();

    Ok(CheckCandidatesResult {
        outcomes: ordered,
        builtin_findings,
        effective_actions: vacuity.effective,
        ineffective_actions: vacuity.ineffective,
        notes: extra_notes,
        fallback_max_calls,
    })
}

fn flags_from_builtins(
    builtin_findings: &[BuiltinFinding],
    bound_cut: Option<u32>,
) -> BuiltinFlags {
    let mut inconclusive_builtins = Vec::new();
    let mut bounded_builtins = Vec::new();
    for b in builtin_findings {
        match b.status {
            Status::Inconclusive | Status::Timeout | Status::Error => {
                inconclusive_builtins.push(b.name.clone());
            }
            Status::BoundedVerified => {
                bounded_builtins.push(b.name.clone());
            }
            _ => {}
        }
    }
    inconclusive_builtins.sort();
    inconclusive_builtins.dedup();
    bounded_builtins.sort();
    bounded_builtins.dedup();
    BuiltinFlags {
        raced: builtin_findings
            .iter()
            .any(|b| b.name == "NoDataRace" && b.status == Status::Violated),
        unhealthy: builtin_findings.iter().any(|b| {
            matches!(b.name.as_str(), "NoPanic" | "NoOverflow") && b.status == Status::Violated
        }),
        bound_cut,
        inconclusive_builtins,
        bounded_builtins,
    }
}

fn qualify_pass(
    base_detail: String,
    bounded: bool,
    flags: &BuiltinFlags,
    vacuity: &VacuityOutcome,
) -> (CandidateVerdict, Status, String) {
    // Vacuity takes precedence: a candidate that only passed because some
    // actions never changed state (or because vacuity could not be established)
    // must NEVER be reported as CONFIRMED / MODEL_CHECKED.
    if !vacuity.ineffective.is_empty() {
        let mut detail = format!(
            "held on explored states, but action(s) {} never changed state under the synthesized initial state/domains ({base_detail})",
            vacuity.ineffective.join(", ")
        );
        if !vacuity.unchecked.is_empty() {
            let _ = write!(
                detail,
                "; action(s) {} could not be verified for effectiveness",
                vacuity.unchecked.join(", ")
            );
        }
        return (
            CandidateVerdict::VacuousActions,
            Status::Inconclusive,
            detail,
        );
    }
    if !vacuity.unchecked.is_empty() || vacuity.failure_reason.is_some() {
        let mut parts = Vec::new();
        if !vacuity.unchecked.is_empty() {
            parts.push(format!(
                "action(s) {} were not proven effective",
                vacuity.unchecked.join(", ")
            ));
        }
        if let Some(reason) = &vacuity.failure_reason {
            parts.push(reason.clone());
        }
        return (
            CandidateVerdict::VacuityInconclusive,
            Status::Inconclusive,
            format!(
                "held on explored states, but vacuity check did not establish all actions: {} ({base_detail})",
                parts.join("; ")
            ),
        );
    }

    let mut parts = vec![base_detail];
    let mut downgraded = bounded;
    if let Some(ml) = flags.bound_cut {
        downgraded = true;
        parts.push(format!(
            "bounded: behaviours needing slices or maps longer than model.max_len = {ml} were cut"
        ));
    }
    if flags.unhealthy {
        downgraded = true;
        parts.push("conditional: checked only in healthy pre-panic/pre-overflow states".into());
    }
    if flags.raced {
        downgraded = true;
        parts.push(
            "conditional: the code has a data race, so this covers sequentially consistent interleavings only; Go may produce other results"
                .into(),
        );
    }
    if !flags.bounded_builtins.is_empty() {
        downgraded = true;
        parts.push(format!(
            "conditional: built-in safety check(s) {} held only up to {BOUNDED_FALLBACK_CALLS} calls",
            flags.bounded_builtins.join(", ")
        ));
    }
    if !flags.inconclusive_builtins.is_empty() {
        downgraded = true;
        parts.push(format!(
            "conditional: built-in check(s) {} did not conclude",
            flags.inconclusive_builtins.join(", ")
        ));
    }

    if downgraded {
        (
            CandidateVerdict::ConfirmedBounded,
            Status::BoundedVerified,
            parts.join("; "),
        )
    } else {
        (
            CandidateVerdict::Confirmed,
            Status::ModelChecked,
            parts.join("; "),
        )
    }
}

enum ProbeError {
    Codegen(String),
    Tlc(String),
}

#[allow(clippy::too_many_arguments)]
fn check_one_candidate(
    tlc_cfg: &TlcConfig,
    module: &Module,
    resolved: &potoca_contracts::Resolved,
    cand: &Candidate,
    dir: &Path,
    known_unbounded: bool,
    flags: &BuiltinFlags,
    vacuity: &VacuityOutcome,
) -> Result<(CandidateOutcome, bool, bool), SuggestError> {
    let tla_inv = format!("Inv_{}", cand.name);
    let run_once = |max_calls: Option<u32>, subdir: &str| -> Result<tlc::Run, ProbeError> {
        let model = codegen::generate(
            module,
            resolved,
            codegen::Options {
                track_changes: false,
                max_calls,
            },
        )
        .map_err(|e| ProbeError::Codegen(e.to_string()))?;
        let cfg = model.cfg(&[tla_inv.as_str()]);
        tlc::run(
            tlc_cfg,
            &dir.join(subdir),
            &model.module_name,
            &model.tla,
            &cfg,
        )
        .map_err(|e| ProbeError::Tlc(e.to_string()))
    };

    if known_unbounded && resolved.max_calls.is_none() {
        let outcome = bounded_fallback(
            run_once,
            module,
            resolved,
            cand,
            "unbounded state space did not terminate",
            flags,
            vacuity,
        )?;
        return Ok((outcome, true, true));
    }

    match run_once(resolved.max_calls, "unbounded") {
        Ok(run) => match run.outcome {
            Outcome::NoError if run.stats.distinct == Some(0) => {
                Ok((zero_states_outcome(cand), false, false))
            }
            Outcome::NoError => {
                let (base_detail, bounded) = if let Some(mc) = resolved.max_calls {
                    (
                        format!(
                            "confirmed by TLC up to {mc} calls ({} distinct states)",
                            run.stats.distinct.unwrap_or(0)
                        ),
                        true,
                    )
                } else if let Some(ml) = flags.bound_cut {
                    (
                        format!(
                            "confirmed by TLC up to model.max_len = {ml} ({} distinct states)",
                            run.stats.distinct.unwrap_or(0)
                        ),
                        true,
                    )
                } else if flags.may_race() {
                    (
                        format!(
                            "confirmed by TLC in every sequentially consistent interleaving ({} distinct states)",
                            run.stats.distinct.unwrap_or(0)
                        ),
                        true,
                    )
                } else {
                    (
                        format!(
                            "confirmed exhaustively by TLC ({} distinct states)",
                            run.stats.distinct.unwrap_or(0)
                        ),
                        false,
                    )
                };
                let (verdict, status, detail) = qualify_pass(base_detail, bounded, flags, vacuity);
                Ok((
                    CandidateOutcome {
                        name: cand.name.clone(),
                        assert: cand.assert.clone(),
                        kind: cand.kind.into(),
                        rationale: cand.rationale.clone(),
                        verdict,
                        status: Some(status),
                        detail: Some(detail),
                        counterexample_summary: None,
                    },
                    false,
                    false,
                ))
            }
            Outcome::Violated { trace, .. } => {
                let summary = summarize_trace(&trace, module, resolved);
                Ok((
                    CandidateOutcome {
                        name: cand.name.clone(),
                        assert: cand.assert.clone(),
                        kind: cand.kind.into(),
                        rationale: cand.rationale.clone(),
                        verdict: CandidateVerdict::DoesNotHold,
                        status: Some(Status::Violated),
                        detail: Some("does not hold: TLC found a counterexample".into()),
                        counterexample_summary: Some(summary),
                    },
                    false,
                    false,
                ))
            }
            Outcome::OutOfRange { message } if resolved.max_calls.is_none() => {
                // Unbounded buggy models often grow counters forever; retry once
                // with a small explicit call bound so real violations surface
                // quickly and passing checks are honestly marked BOUNDED_VERIFIED.
                let outcome =
                    bounded_fallback(run_once, module, resolved, cand, &message, flags, vacuity)?;
                Ok((outcome, true, true))
            }
            Outcome::Timeout if resolved.max_calls.is_none() => {
                let outcome = bounded_fallback(
                    run_once,
                    module,
                    resolved,
                    cand,
                    "unbounded check timed out",
                    flags,
                    vacuity,
                )?;
                Ok((outcome, true, true))
            }
            Outcome::OutOfRange { message } => Ok((
                CandidateOutcome {
                    name: cand.name.clone(),
                    assert: cand.assert.clone(),
                    kind: cand.kind.into(),
                    rationale: cand.rationale.clone(),
                    verdict: CandidateVerdict::Inconclusive,
                    status: Some(Status::Inconclusive),
                    detail: Some(message),
                    counterexample_summary: None,
                },
                false,
                false,
            )),
            Outcome::Timeout => Ok((
                CandidateOutcome {
                    name: cand.name.clone(),
                    assert: cand.assert.clone(),
                    kind: cand.kind.into(),
                    rationale: cand.rationale.clone(),
                    verdict: CandidateVerdict::Inconclusive,
                    status: Some(Status::Timeout),
                    detail: Some(format!(
                        "TLC timed out after {}s",
                        tlc_cfg.timeout.as_secs()
                    )),
                    counterexample_summary: None,
                },
                false,
                false,
            )),
            // Do NOT trigger bounded fallback or mark model_unbounded on TLC errors.
            Outcome::Error { message } => Ok((
                CandidateOutcome {
                    name: cand.name.clone(),
                    assert: cand.assert.clone(),
                    kind: cand.kind.into(),
                    rationale: cand.rationale.clone(),
                    verdict: CandidateVerdict::Inconclusive,
                    status: Some(Status::Error),
                    detail: Some(message),
                    counterexample_summary: None,
                },
                false,
                false,
            )),
        },
        Err(ProbeError::Tlc(msg)) => Err(SuggestError::Tool(msg)),
        Err(ProbeError::Codegen(msg)) => Ok((
            CandidateOutcome {
                name: cand.name.clone(),
                assert: cand.assert.clone(),
                kind: cand.kind.into(),
                rationale: cand.rationale.clone(),
                verdict: CandidateVerdict::Inconclusive,
                status: Some(Status::Inconclusive),
                detail: Some(msg),
                counterexample_summary: None,
            },
            false,
            false,
        )),
    }
}

fn bounded_fallback<F>(
    run_once: F,
    module: &Module,
    resolved: &potoca_contracts::Resolved,
    cand: &Candidate,
    unbounded_reason: &str,
    flags: &BuiltinFlags,
    vacuity: &VacuityOutcome,
) -> Result<CandidateOutcome, SuggestError>
where
    F: Fn(Option<u32>, &str) -> Result<tlc::Run, ProbeError>,
{
    match run_once(Some(BOUNDED_FALLBACK_CALLS), "bounded") {
        Ok(run) => match run.outcome {
            Outcome::Violated { trace, .. } => {
                let summary = summarize_trace(&trace, module, resolved);
                Ok(CandidateOutcome {
                    name: cand.name.clone(),
                    assert: cand.assert.clone(),
                    kind: cand.kind.into(),
                    rationale: cand.rationale.clone(),
                    verdict: CandidateVerdict::DoesNotHold,
                    status: Some(Status::Violated),
                    detail: Some("does not hold: TLC found a counterexample".into()),
                    counterexample_summary: Some(summary),
                })
            }
            Outcome::NoError if run.stats.distinct == Some(0) => Ok(zero_states_outcome(cand)),
            Outcome::NoError => {
                let base_detail = format!(
                    "confirmed up to {BOUNDED_FALLBACK_CALLS} calls (unbounded check stopped: {unbounded_reason})"
                );
                let (verdict, status, detail) = qualify_pass(base_detail, true, flags, vacuity);
                Ok(CandidateOutcome {
                    name: cand.name.clone(),
                    assert: cand.assert.clone(),
                    kind: cand.kind.into(),
                    rationale: cand.rationale.clone(),
                    verdict,
                    status: Some(status),
                    detail: Some(detail),
                    counterexample_summary: None,
                })
            }
            Outcome::Timeout => Ok(CandidateOutcome {
                name: cand.name.clone(),
                assert: cand.assert.clone(),
                kind: cand.kind.into(),
                rationale: cand.rationale.clone(),
                verdict: CandidateVerdict::Inconclusive,
                status: Some(Status::Timeout),
                detail: Some(format!(
                    "timed out even when bounded to {BOUNDED_FALLBACK_CALLS} calls (unbounded check stopped: {unbounded_reason})"
                )),
                counterexample_summary: None,
            }),
            Outcome::OutOfRange { message } => Ok(CandidateOutcome {
                name: cand.name.clone(),
                assert: cand.assert.clone(),
                kind: cand.kind.into(),
                rationale: cand.rationale.clone(),
                verdict: CandidateVerdict::Inconclusive,
                status: Some(Status::Inconclusive),
                detail: Some(format!(
                    "out of range even when bounded to {BOUNDED_FALLBACK_CALLS} calls: {message}"
                )),
                counterexample_summary: None,
            }),
            Outcome::Error { message } => Ok(CandidateOutcome {
                name: cand.name.clone(),
                assert: cand.assert.clone(),
                kind: cand.kind.into(),
                rationale: cand.rationale.clone(),
                verdict: CandidateVerdict::Inconclusive,
                status: Some(Status::Error),
                detail: Some(message),
                counterexample_summary: None,
            }),
        },
        Err(ProbeError::Tlc(e)) => Err(SuggestError::Tool(e)),
        Err(ProbeError::Codegen(e)) => Ok(CandidateOutcome {
            name: cand.name.clone(),
            assert: cand.assert.clone(),
            kind: cand.kind.into(),
            rationale: cand.rationale.clone(),
            verdict: CandidateVerdict::Inconclusive,
            status: Some(Status::Inconclusive),
            detail: Some(e),
            counterexample_summary: None,
        }),
    }
}

/// Interpret a `WithinBound` TLC run honestly: only `Outcome::Violated` proves
/// that `model.max_len` was reached; Timeout / OutOfRange / Error / zero-states
/// produce an explicit finding rather than a fabricated `max_len` cut.
fn interpret_within_bound(
    run: &tlc::Run,
    max_len: Option<u32>,
) -> (Option<u32>, Option<BuiltinFinding>) {
    match &run.outcome {
        Outcome::NoError if run.stats.distinct == Some(0) => (
            None,
            Some(BuiltinFinding {
                name: "WithinBound".into(),
                status: Status::Inconclusive,
                message: "WithinBound check explored 0 distinct states; could not verify whether model.max_len was reached".into(),
                counterexample_summary: None,
            }),
        ),
        Outcome::NoError => (None, None),
        Outcome::Violated { .. } => (max_len, None),
        Outcome::Timeout => (
            None,
            Some(BuiltinFinding {
                name: "WithinBound".into(),
                status: Status::Timeout,
                message: "WithinBound check timed out; could not verify whether model.max_len was reached".into(),
                counterexample_summary: None,
            }),
        ),
        Outcome::OutOfRange { message } => (
            None,
            Some(BuiltinFinding {
                name: "WithinBound".into(),
                status: Status::Inconclusive,
                message: format!("WithinBound check was inconclusive: {message}"),
                counterexample_summary: None,
            }),
        ),
        Outcome::Error { message } => (
            None,
            Some(BuiltinFinding {
                name: "WithinBound".into(),
                status: Status::Error,
                message: message.clone(),
                counterexample_summary: None,
            }),
        ),
    }
}

fn check_builtins_only(
    tlc_cfg: &TlcConfig,
    module: &Module,
    resolved: &potoca_contracts::Resolved,
    dir: &Path,
    already_found: Option<BuiltinFinding>,
    mut bound_cut: Option<u32>,
) -> Result<(Vec<BuiltinFinding>, Vec<String>, Option<u32>), SuggestError> {
    let mut findings = Vec::new();
    let mut notes = Vec::new();
    let mut seen_names = BTreeSet::new();
    if let Some(bf) = already_found {
        seen_names.insert(bf.name.clone());
        findings.push(bf);
    }

    let model = match codegen::generate(
        module,
        resolved,
        codegen::Options {
            track_changes: false,
            max_calls: resolved.max_calls,
        },
    ) {
        Ok(m) => m,
        Err(e) => {
            let msg = format!("Built-in safety checks did not run: {e}");
            notes.push(msg.clone());
            findings.push(BuiltinFinding {
                name: "Builtins".into(),
                status: Status::Inconclusive,
                message: msg,
                counterexample_summary: None,
            });
            return Ok((findings, notes, bound_cut));
        }
    };
    let bounded_model = if resolved.max_calls.is_none() {
        codegen::generate(
            module,
            resolved,
            codegen::Options {
                track_changes: false,
                max_calls: Some(BOUNDED_FALLBACK_CALLS),
            },
        )
        .ok()
    } else {
        None
    };

    // Check `WithinBound` once if present and not yet known hit.
    if bound_cut.is_none()
        && let Some(bound_prop) = model
            .properties
            .iter()
            .find(|p| p.kind == PropertyKind::Bound)
    {
        let bcfg = model.cfg(&[bound_prop.tla_name.as_str()]);
        let brun = tlc::run(
            tlc_cfg,
            &dir.join(&bound_prop.tla_name),
            &model.module_name,
            &model.tla,
            &bcfg,
        )
        .map_err(|e| SuggestError::Tool(e.to_string()))?;
        let (cut, finding) = interpret_within_bound(&brun, resolved.max_len);
        bound_cut = cut;
        if let Some(f) = finding {
            notes.push(f.message.clone());
            findings.push(f);
        }
    }

    let builtins: Vec<codegen::Property> = model
        .properties
        .iter()
        .filter(|p| matches!(p.kind, PropertyKind::Builtin(_)))
        .cloned()
        .collect();
    // Once one builtin hits Timeout/OutOfRange on an unbounded model, the
    // remaining builtins on the same unbounded model would time out the same
    // way; switch straight to the bounded fallback model (still emitting
    // BOUNDED_VERIFIED / TIMEOUT / INCONCLUSIVE findings honestly).
    let mut builtins_unbounded = false;
    for b in builtins {
        if seen_names.contains(&b.tla_name) {
            continue;
        }
        let run = if builtins_unbounded && bounded_model.is_some() {
            tlc::Run {
                outcome: Outcome::Timeout,
                stats: tlc::Stats::default(),
                elapsed: Duration::ZERO,
                version: None,
                sandboxed: true,
                output_tail: String::new(),
            }
        } else {
            let cfg = model.cfg(&[b.tla_name.as_str()]);
            tlc::run(
                tlc_cfg,
                &dir.join(&b.tla_name),
                &model.module_name,
                &model.tla,
                &cfg,
            )
            .map_err(|e| SuggestError::Tool(e.to_string()))?
        };
        match run.outcome {
            Outcome::NoError if run.stats.distinct == Some(0) => {
                findings.push(BuiltinFinding {
                    name: b.tla_name,
                    status: Status::Inconclusive,
                    message: "built-in safety check explored 0 distinct states".into(),
                    counterexample_summary: None,
                });
            }
            Outcome::NoError => {}
            Outcome::Violated { trace, .. } => {
                let summary = summarize_trace(&trace, module, resolved);
                findings.push(BuiltinFinding {
                    name: b.tla_name,
                    status: Status::Violated,
                    message: "built-in safety property does not hold on the extracted model".into(),
                    counterexample_summary: Some(summary),
                });
            }
            Outcome::Timeout | Outcome::OutOfRange { .. } => {
                let is_timeout = matches!(run.outcome, Outcome::Timeout);
                if let Some(bm) = &bounded_model {
                    builtins_unbounded = true;
                    let bcfg = bm.cfg(&[b.tla_name.as_str()]);
                    let brun = tlc::run(
                        tlc_cfg,
                        &dir.join(format!("{}_bounded", b.tla_name)),
                        &bm.module_name,
                        &bm.tla,
                        &bcfg,
                    )
                    .map_err(|e| SuggestError::Tool(e.to_string()))?;
                    match brun.outcome {
                        Outcome::Violated { trace, .. } => {
                            let summary = summarize_trace(&trace, module, resolved);
                            findings.push(BuiltinFinding {
                                name: b.tla_name,
                                status: Status::Violated,
                                message:
                                    "built-in safety property does not hold on the extracted model"
                                        .into(),
                                counterexample_summary: Some(summary),
                            });
                        }
                        Outcome::NoError if brun.stats.distinct == Some(0) => {
                            findings.push(BuiltinFinding {
                                name: b.tla_name,
                                status: Status::Inconclusive,
                                message: "bounded built-in safety check explored 0 distinct states"
                                    .into(),
                                counterexample_summary: None,
                            });
                        }
                        Outcome::NoError => {
                            let msg = format!(
                                "built-in safety property held up to {BOUNDED_FALLBACK_CALLS} calls ({UNBOUNDED_BUILTIN})"
                            );
                            notes.push(format!("{}: {msg}", b.tla_name));
                            findings.push(BuiltinFinding {
                                name: b.tla_name,
                                status: Status::BoundedVerified,
                                message: msg,
                                counterexample_summary: None,
                            });
                        }
                        Outcome::Timeout => {
                            let msg = format!(
                                "built-in safety check timed out even up to {BOUNDED_FALLBACK_CALLS} calls"
                            );
                            notes.push(format!("{}: {msg}", b.tla_name));
                            findings.push(BuiltinFinding {
                                name: b.tla_name,
                                status: Status::Timeout,
                                message: msg,
                                counterexample_summary: None,
                            });
                        }
                        Outcome::OutOfRange { message } => {
                            let msg = format!("built-in safety check was inconclusive: {message}");
                            notes.push(format!("{}: {msg}", b.tla_name));
                            findings.push(BuiltinFinding {
                                name: b.tla_name,
                                status: Status::Inconclusive,
                                message: msg,
                                counterexample_summary: None,
                            });
                        }
                        Outcome::Error { message } => {
                            findings.push(BuiltinFinding {
                                name: b.tla_name,
                                status: Status::Error,
                                message,
                                counterexample_summary: None,
                            });
                        }
                    }
                } else {
                    let (status, msg) = if is_timeout {
                        (Status::Timeout, "built-in safety check timed out".into())
                    } else {
                        (
                            Status::Inconclusive,
                            "built-in safety check did not conclude (out of range)".into(),
                        )
                    };
                    notes.push(format!("{}: {msg}", b.tla_name));
                    findings.push(BuiltinFinding {
                        name: b.tla_name,
                        status,
                        message: msg,
                        counterexample_summary: None,
                    });
                }
            }
            Outcome::Error { message } => {
                findings.push(BuiltinFinding {
                    name: b.tla_name,
                    status: Status::Error,
                    message,
                    counterexample_summary: None,
                });
            }
        }
    }
    Ok((findings, notes, bound_cut))
}

fn check_action_vacuity(
    tlc_cfg: &TlcConfig,
    module: &Module,
    resolved: &potoca_contracts::Resolved,
    workdir: &Path,
    explicit_timeout: bool,
) -> Result<VacuityOutcome, SuggestError> {
    let mut all_actions: Vec<String> = resolved.actions.iter().map(|a| a.name.clone()).collect();
    all_actions.sort();
    let mut notes = Vec::new();
    let mut effective = BTreeSet::new();
    let mut ineffective = BTreeSet::new();
    let mut unchecked = BTreeSet::new();
    let mut failure_reason: Option<String> = None;

    let run_pass = |model: &potoca_tlaplus::GeneratedModel,
                    remaining: &mut Vec<codegen::Property>,
                    tag: &str,
                    fast_cfg: &TlcConfig,
                    effective: &mut BTreeSet<String>|
     -> Result<Option<Result<Option<u64>, String>>, SuggestError> {
        // Returns:
        // - Ok(None) if all witnesses were found (`remaining` empty)
        // - Ok(Some(Ok(distinct))) if TLC returned `NoError` (no witness found)
        // - Ok(Some(Err(reason))) if TLC timed out, went out of range, or errored
        let max_runs = remaining.len().saturating_add(1).max(64);
        let mut run_no = 0;
        while !remaining.is_empty() && run_no < max_runs {
            run_no += 1;
            let names: Vec<&str> = remaining.iter().map(|w| w.tla_name.as_str()).collect();
            let dir = workdir.join(format!("vacuity_{tag}_{run_no}"));
            let run = tlc::run(
                fast_cfg,
                &dir,
                &model.module_name,
                &model.tla,
                &model.cfg(&names),
            )
            .map_err(|e| SuggestError::Tool(e.to_string()))?;
            match run.outcome {
                Outcome::Violated { invariant, .. } => {
                    if let Some(pos) = remaining.iter().position(|w| w.tla_name == invariant) {
                        if let PropertyKind::Witness(Witness::Effective(a)) = &remaining[pos].kind {
                            effective.insert(a.clone());
                        }
                        remaining.remove(pos);
                    } else {
                        return Ok(Some(Err(format!(
                            "vacuity check stopped on unexpected witness `{invariant}`"
                        ))));
                    }
                }
                Outcome::NoError => return Ok(Some(Ok(run.stats.distinct))),
                Outcome::Timeout => {
                    return Ok(Some(Err("vacuity check timed out".into())));
                }
                Outcome::OutOfRange { message } => {
                    return Ok(Some(Err(format!(
                        "vacuity check hit out of range: {message}"
                    ))));
                }
                Outcome::Error { message } => {
                    return Ok(Some(Err(format!("vacuity check failed: {message}"))));
                }
            }
        }
        Ok(None)
    };

    // First run vacuity on the exact model (`resolved.max_calls`, unbounded if None)
    // so we never falsely label actions as permanently ineffective due to an
    // artificial call cap.
    let model = match codegen::generate(
        module,
        resolved,
        codegen::Options {
            track_changes: true,
            max_calls: resolved.max_calls,
        },
    ) {
        Ok(m) => m,
        Err(e) => {
            let reason = format!("action vacuity check did not run: {e}");
            notes.push(reason.clone());
            return Ok(VacuityOutcome {
                effective: vec![],
                ineffective: vec![],
                unchecked: all_actions,
                failure_reason: Some(reason),
                notes,
            });
        }
    };

    let mut remaining: Vec<codegen::Property> = model
        .properties
        .iter()
        .filter(|p| matches!(p.kind, PropertyKind::Witness(Witness::Effective(_))))
        .cloned()
        .collect();

    let mut fast_cfg = tlc_cfg.clone();
    fast_cfg.timeout = capped_timeout(tlc_cfg, explicit_timeout, 15);

    match run_pass(&model, &mut remaining, "exact", &fast_cfg, &mut effective)? {
        None => {}
        Some(Ok(Some(0))) => {
            let reason = "action vacuity check explored 0 distinct states".to_string();
            notes.push(reason.clone());
            failure_reason = Some(reason);
            for w in remaining.drain(..) {
                if let PropertyKind::Witness(Witness::Effective(a)) = w.kind {
                    unchecked.insert(a);
                }
            }
        }
        Some(Ok(_)) => {
            // Exhaustive (or user-bounded) model genuinely has no witness for
            // the remaining actions.
            for w in remaining.drain(..) {
                if let PropertyKind::Witness(Witness::Effective(a)) = w.kind {
                    ineffective.insert(a);
                }
            }
        }
        Some(Err(first_err)) => {
            // If unbounded vacuity timed out or went out of range, try a bounded
            // fallback to find witnesses quickly — any remaining unwitnessed
            // actions stay `unchecked` (never claimed permanently ineffective!).
            if resolved.max_calls.is_none()
                && !remaining.is_empty()
                && let Ok(bm) = codegen::generate(
                    module,
                    resolved,
                    codegen::Options {
                        track_changes: true,
                        max_calls: Some(BOUNDED_FALLBACK_CALLS),
                    },
                )
            {
                match run_pass(&bm, &mut remaining, "bounded", &fast_cfg, &mut effective)? {
                    None => {
                        // Every remaining action was witnessed within the bound:
                        // existential witnesses hold on the unbounded model too!
                    }
                    Some(Ok(Some(0))) => {
                        let reason = format!(
                            "bounded vacuity fallback explored 0 distinct states ({first_err})"
                        );
                        notes.push(reason.clone());
                        failure_reason = Some(reason);
                    }
                    Some(Ok(_)) => {
                        let reason = format!(
                            "remaining action(s) did not change state within {BOUNDED_FALLBACK_CALLS} calls ({first_err})"
                        );
                        notes.push(reason.clone());
                        failure_reason = Some(reason);
                    }
                    Some(Err(second_err)) => {
                        let reason = format!("{second_err} (after: {first_err})");
                        notes.push(reason.clone());
                        failure_reason = Some(reason);
                    }
                }
            } else {
                notes.push(first_err.clone());
                failure_reason = Some(first_err);
            }
            for w in remaining.drain(..) {
                if let PropertyKind::Witness(Witness::Effective(a)) = w.kind {
                    unchecked.insert(a);
                }
            }
        }
    }

    let eff: Vec<String> = all_actions
        .iter()
        .filter(|a| effective.contains(*a))
        .cloned()
        .collect();
    let ineff: Vec<String> = all_actions
        .iter()
        .filter(|a| ineffective.contains(*a))
        .cloned()
        .collect();
    let unchk: Vec<String> = all_actions
        .iter()
        .filter(|a| unchecked.contains(*a))
        .cloned()
        .collect();
    Ok(VacuityOutcome {
        effective: eff,
        ineffective: ineff,
        unchecked: unchk,
        failure_reason,
        notes,
    })
}

fn summarize_trace(
    trace: &serde_json::Value,
    module: &Module,
    r: &potoca_contracts::Resolved,
) -> String {
    match potoca_tlaplus::trace::convert(trace, module, r.callers > 1, unit(module, r)) {
        Ok(cx) => {
            let calls: Vec<String> = cx
                .calls()
                .iter()
                .map(|c| {
                    let args: Vec<String> =
                        c.args.iter().map(|(k, v)| format!("{k}={v}")).collect();
                    format!("{}({})", c.action, args.join(", "))
                })
                .collect();
            let final_fields = cx
                .steps
                .last()
                .map(|s| &s.state.fields)
                .unwrap_or(&cx.initial.fields);
            let state_str: Vec<String> = final_fields
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            if calls.is_empty() {
                format!("violated in initial state ({})", state_str.join(", "))
            } else {
                format!("{} -> {}", calls.join("; "), state_str.join(", "))
            }
        }
        Err(_) => "counterexample found by TLC".into(),
    }
}

// ============================================================================
// Draft YAML & Human Rendering
// ============================================================================

fn render_draft_yaml(
    base: &ContractFile,
    outcomes: &[CandidateOutcome],
    builtin_findings: &[BuiltinFinding],
    ineffective_actions: &[String],
    notes: &[String],
) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "# ============================================================================"
    );
    let _ = writeln!(
        out,
        "# UNREVIEWED DRAFT CONTRACT — generated by `potoca suggest`"
    );
    let _ = writeln!(out, "#");
    let _ = writeln!(
        out,
        "# This file is an unreviewed suggestion, NOT an approved specification."
    );
    let _ = writeln!(
        out,
        "# `potoca verify` ignores .potoca/suggestions/ and refuses `draft: true` files."
    );
    let _ = writeln!(out, "#");
    let _ = writeln!(
        out,
        "# Before promoting to .potoca/contracts/<name>.proof.yaml:"
    );
    let _ = writeln!(
        out,
        "#   1. Review the initial state, action list and parameter domains."
    );
    let _ = writeln!(
        out,
        "#   2. Review every candidate invariant and add domain properties of your own."
    );
    let _ = writeln!(
        out,
        "#   3. Investigate any \"DOES NOT HOLD\" findings below — they may be real bugs."
    );
    let _ = writeln!(
        out,
        "#   4. Remove `draft: true` and save as .potoca/contracts/<name>.proof.yaml."
    );
    let _ = writeln!(
        out,
        "# ============================================================================"
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "draft: true");
    let _ = writeln!(out, "version: {}", base.version);
    if let Some(desc) = &base.description {
        let _ = writeln!(out, "description: {}", yaml_quote(desc));
    }
    let _ = writeln!(out, "target:");
    let _ = writeln!(out, "  language: {}", base.target.language);
    let _ = writeln!(out, "  package: {}", yaml_quote(&base.target.package));
    let _ = writeln!(out, "  type: {}", base.target.type_name);

    if !base.initial.is_empty() {
        let _ = writeln!(out, "initial:");
        for (k, v) in &base.initial {
            let _ = writeln!(out, "  {k}: {}", format_literal(v));
        }
    }

    let _ = writeln!(out, "actions:");
    for act in &base.actions {
        match act {
            ActionSpec::Name(n) => {
                let _ = writeln!(out, "  - {n}");
            }
            ActionSpec::Full { name, params, .. } => {
                let _ = writeln!(out, "  - name: {name}");
                if !params.is_empty() {
                    let _ = writeln!(out, "    params:");
                    for (pname, dom) in params {
                        let mut parts = Vec::new();
                        if let Some([lo, hi]) = dom.range {
                            parts.push(format!("range: [{lo}, {hi}]"));
                        }
                        if let Some(vals) = &dom.values {
                            let vs: Vec<String> = vals.iter().map(format_literal).collect();
                            parts.push(format!("values: [{}]", vs.join(", ")));
                        }
                        if let Some(clk) = &dom.clock {
                            parts.push(format!("clock: {clk}"));
                        }
                        let _ = writeln!(out, "      {pname}: {{ {} }}", parts.join(", "));
                    }
                }
            }
        }
    }

    let inferred_max_calls = base.model.max_calls.or_else(|| {
        let fallback_marker = format!("up to {BOUNDED_FALLBACK_CALLS} calls");
        outcomes
            .iter()
            .any(|o| {
                o.verdict == CandidateVerdict::ConfirmedBounded
                    && o.detail
                        .as_deref()
                        .is_some_and(|d| d.contains(&fallback_marker))
            })
            .then_some(BOUNDED_FALLBACK_CALLS)
    });

    if base.model.callers != 1
        || inferred_max_calls.is_some()
        || base.model.max_len.is_some()
        || base.model.clock.is_some()
    {
        let _ = writeln!(out, "model:");
        let _ = writeln!(out, "  callers: {}", base.model.callers);
        if let Some(mc) = inferred_max_calls {
            let _ = writeln!(out, "  max_calls: {mc}");
        }
        if let Some(ml) = base.model.max_len {
            let _ = writeln!(out, "  max_len: {ml}");
        }
        if let Some(k) = &base.model.clock {
            let _ = writeln!(out, "  clock: {{ step: {}, until: {} }}", k.step, k.until);
        }
    }

    let confirmed: Vec<&CandidateOutcome> = outcomes
        .iter()
        .filter(|o| {
            matches!(
                o.verdict,
                CandidateVerdict::Confirmed | CandidateVerdict::ConfirmedBounded
            )
        })
        .collect();

    if confirmed.is_empty() {
        let _ = writeln!(out, "invariants: []");
    } else {
        let _ = writeln!(out, "invariants:");
        for c in &confirmed {
            let status_tag = c.status.map(|s| s.as_str()).unwrap_or("CHECKED");
            let desc = format!("Suggested ({status_tag}): {}", c.rationale);
            if let Some(d) = &c.detail {
                write_yaml_comment(&mut out, "  # verified: ", d);
            }
            let _ = writeln!(out, "  - name: {}", c.name);
            let _ = writeln!(out, "    description: {}", yaml_quote(&desc));
            let _ = writeln!(out, "    assert: {}", yaml_quote(&c.assert));
        }
    }

    let non_confirmed: Vec<&CandidateOutcome> = outcomes
        .iter()
        .filter(|o| {
            !matches!(
                o.verdict,
                CandidateVerdict::Confirmed | CandidateVerdict::ConfirmedBounded
            )
        })
        .collect();

    if !non_confirmed.is_empty()
        || !builtin_findings.is_empty()
        || !ineffective_actions.is_empty()
        || !notes.is_empty()
    {
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "# --- Findings & notes (not added to `invariants:`) ---"
        );
        for bf in builtin_findings {
            write_yaml_comment(
                &mut out,
                &format!("# BUILT-IN {} ({}): ", bf.name, bf.status),
                &bf.message,
            );
            if let Some(cx) = &bf.counterexample_summary {
                write_yaml_comment(&mut out, "#   counterexample: ", cx);
            }
        }
        for c in &non_confirmed {
            let label = match c.verdict {
                CandidateVerdict::DoesNotHold => "DOES NOT HOLD",
                CandidateVerdict::Vacuous => "VACUOUS",
                CandidateVerdict::VacuousActions => "VACUOUS (ACTIONS)",
                CandidateVerdict::VacuityInconclusive => "VACUITY UNVERIFIED",
                CandidateVerdict::Inconclusive => "INCONCLUSIVE",
                CandidateVerdict::Unchecked => "UNCHECKED",
                _ => "NOTE",
            };
            write_yaml_comment(
                &mut out,
                &format!("# {label}: {}  ", c.name),
                &format!("({})", c.assert),
            );
            if let Some(d) = &c.detail {
                write_yaml_comment(&mut out, "#   detail: ", d);
            }
            if let Some(cx) = &c.counterexample_summary {
                write_yaml_comment(&mut out, "#   counterexample: ", cx);
            }
        }
        if !ineffective_actions.is_empty() {
            let _ = writeln!(
                out,
                "# VACUITY: action(s) {} never changed state under the synthesized domains.",
                ineffective_actions.join(", ")
            );
        }
        for n in notes {
            write_yaml_comment(&mut out, "# NOTE: ", n);
        }
    }

    out
}

fn write_yaml_comment(out: &mut String, prefix: &str, text: &str) {
    let mut lines = text.lines();
    if let Some(first) = lines.next() {
        let _ = writeln!(out, "{prefix}{first}");
        for rest in lines {
            let _ = writeln!(out, "#   {rest}");
        }
    } else {
        let _ = writeln!(out, "{prefix}");
    }
}

fn format_literal(l: &Literal) -> String {
    match l {
        Literal::Bool(b) => b.to_string(),
        Literal::Int(i) => i.to_string(),
        Literal::UInt(u) => u.to_string(),
        Literal::Str(s) => yaml_quote(s),
        Literal::List(items) => {
            let inner: Vec<String> = items.iter().map(format_literal).collect();
            format!("[{}]", inner.join(", "))
        }
        Literal::Map(entries) => {
            let inner: Vec<String> = entries
                .iter()
                .map(|(k, v)| format!("{}: {}", yaml_quote(k), format_literal(v)))
                .collect();
            format!("{{ {} }}", inner.join(", "))
        }
    }
}

fn yaml_quote(s: &str) -> String {
    let mut escaped = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(escaped, "\\u{:04x}", c as u32);
            }
            c => escaped.push(c),
        }
    }
    format!("\"{escaped}\"")
}

pub fn render_human(report: &SuggestReport, st: &Style) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{} {}.{}  ({})",
        st.bold("SUGGEST (UNREVIEWED DRAFT)"),
        report.package,
        report.type_name,
        report.support
    );
    if let Some(path) = &report.draft_path {
        let _ = writeln!(
            out,
            "  draft written to: {} {}",
            path,
            st.dim("(not counted by `potoca verify` until reviewed and promoted)")
        );
    }

    if report.support == "unsupported" {
        for n in &report.notes {
            let _ = writeln!(out, "  {n}");
        }
        let shown = |d: &&Diagnostic| d.severity != "note" || is_unmodelled(d);
        for d in report.diagnostics.iter().filter(shown) {
            let _ = writeln!(out, "{}", render::diagnostic(d));
        }
        return out;
    }

    let mut confirmed = 0usize;
    let mut does_not_hold = 0usize;
    let mut vacuous = 0usize;
    let mut inconclusive = 0usize;

    for bf in &report.builtin_findings {
        let tag = match bf.status {
            Status::Violated => "DOES NOT HOLD",
            Status::Timeout => "TIMEOUT",
            Status::Error => "ERROR",
            Status::Inconclusive => "INCONCLUSIVE",
            Status::BoundedVerified => "BOUNDED",
            other => other.as_str(),
        };
        let _ = writeln!(out, "  {:<19} {}  ({})", tag, bf.name, bf.message);
        if let Some(cx) = &bf.counterexample_summary {
            let _ = writeln!(out, "      counterexample: {cx}");
        }
    }

    for c in &report.candidates {
        let tag = match c.verdict {
            CandidateVerdict::Confirmed => {
                confirmed += 1;
                "CONFIRMED"
            }
            CandidateVerdict::ConfirmedBounded => {
                confirmed += 1;
                "CONFIRMED (BOUND)"
            }
            CandidateVerdict::DoesNotHold => {
                does_not_hold += 1;
                "DOES NOT HOLD"
            }
            CandidateVerdict::Vacuous => {
                vacuous += 1;
                "VACUOUS"
            }
            CandidateVerdict::VacuousActions => {
                vacuous += 1;
                "VACUOUS (ACTIONS)"
            }
            CandidateVerdict::VacuityInconclusive => {
                inconclusive += 1;
                "VACUITY UNVERIFIED"
            }
            CandidateVerdict::Inconclusive => {
                inconclusive += 1;
                "INCONCLUSIVE"
            }
            CandidateVerdict::Unchecked => "UNCHECKED",
        };
        let _ = writeln!(out, "  {:<19} {}  {}", tag, c.name, st.dim(&c.assert));
        if let Some(d) = &c.detail {
            let _ = writeln!(out, "      {d}");
        }
        if let Some(cx) = &c.counterexample_summary {
            let _ = writeln!(out, "      counterexample: {cx}");
        }
    }

    for n in &report.notes {
        let _ = writeln!(out, "  note: {n}");
    }
    for d in report.diagnostics.iter().filter(|d| is_unmodelled(d)) {
        let _ = writeln!(out, "{}", render::diagnostic(d));
    }
    let _ = writeln!(
        out,
        "{} candidate(s): {confirmed} confirmed, {does_not_hold} does not hold, {vacuous} vacuous, {inconclusive} inconclusive",
        report.candidates.len()
    );
    out
}

// --- Identifier token helpers ---

fn split_ident(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = s.chars().collect();
    for (i, &ch) in chars.iter().enumerate() {
        if ch == '_' {
            if !cur.is_empty() {
                out.push(cur.to_ascii_lowercase());
                cur.clear();
            }
            continue;
        }
        if i > 0 && ch.is_ascii_uppercase() {
            let prev = chars[i - 1];
            let next_lower = chars.get(i + 1).is_some_and(|c| c.is_ascii_lowercase());
            if (prev.is_ascii_lowercase()
                || prev.is_ascii_digit()
                || (prev.is_ascii_uppercase() && next_lower))
                && !cur.is_empty()
            {
                out.push(cur.to_ascii_lowercase());
                cur.clear();
            }
        }
        cur.push(ch);
    }
    if !cur.is_empty() {
        out.push(cur.to_ascii_lowercase());
    }
    out
}

fn has_token(name: &str, set: &[&str]) -> bool {
    split_ident(name).iter().any(|t| set.contains(&t.as_str()))
}

fn is_capacity_name(name: &str) -> bool {
    has_token(
        name,
        &[
            "capacity", "cap", "limit", "max", "quota", "total", "budget",
        ],
    )
}

fn is_pool_name(name: &str) -> bool {
    has_token(
        name,
        &[
            "available",
            "balance",
            "stock",
            "remaining",
            "free",
            "tokens",
            "credits",
            "funds",
            "supply",
            "pool",
        ],
    )
}

fn is_net_balance_name(name: &str) -> bool {
    has_token(name, &["balance", "net", "issued", "active", "open"])
}

fn is_clock_param_name(name: &str) -> bool {
    has_token(name, &["now", "clock", "time", "timestamp", "ts", "tick"])
}

fn is_seq_name(name: &str) -> bool {
    has_token(
        name,
        &["seq", "sequence", "watermark", "nonce", "epoch", "version"],
    )
}

fn is_retry_name(name: &str) -> bool {
    has_token(
        name,
        &[
            "retry",
            "retries",
            "attempt",
            "attempts",
            "redelivery",
            "redeliveries",
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load_fixture(name: &str) -> Module {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../potoca-tlaplus/tests/fixtures")
            .join(name);
        let raw = std::fs::read_to_string(path).unwrap();
        serde_json::from_str(&raw).unwrap()
    }

    #[test]
    fn deterministic_proposer_finds_inventory_conservation_and_bounds() {
        let m = load_fixture("inventory.ir.json");
        let init = synthesize_initial(&m);
        assert_eq!(init.get("Capacity"), Some(&Literal::Int(3)));
        assert_eq!(init.get("Available"), Some(&Literal::Int(3)));

        let cands = DeterministicProposer.propose(&m, &init);
        assert!(
            cands
                .iter()
                .any(|c| c.assert == "Available + Refunded + Reserved + Sold == Capacity"),
            "missing conservation candidate: {cands:?}"
        );
        assert!(
            cands.iter().any(|c| c.assert == "Sold <= Capacity"),
            "missing capacity bound candidate: {cands:?}"
        );
        assert!(
            cands.iter().any(|c| c.assert == "Available >= 0"),
            "missing non-negative candidate: {cands:?}"
        );

        // Determinism: running twice produces identical output.
        let cands2 = DeterministicProposer.propose(&m, &init);
        assert_eq!(cands, cands2);
    }

    #[test]
    fn deterministic_proposer_finds_payment_balance_and_enum_invariants() {
        let m = load_fixture("payment.ir.json");
        let init = synthesize_initial(&m);
        let cands = DeterministicProposer.propose(&m, &init);
        assert!(
            cands
                .iter()
                .any(|c| c.assert == "Balance == Captures - Refunds"),
            "missing balance relation: {cands:?}"
        );
        assert!(
            cands.iter().any(|c| c.assert == "Refunds <= Captures"),
            "missing refunds <= captures: {cands:?}"
        );
        assert!(
            cands.iter().any(|c| c.assert == "Captures <= 1"),
            "missing at-most-once captures: {cands:?}"
        );
        assert!(
            cands
                .iter()
                .any(|c| c.assert == "State >= Pending && State <= Refunded"),
            "missing enum validity: {cands:?}"
        );
    }

    #[test]
    fn draft_path_protection_refuses_contracts_dir_symlinks_and_existing_files() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = Project {
            root: tmp.path().to_path_buf(),
            config: crate::config::Config::default(),
        };
        // Refuses .proof.yaml extension anywhere.
        assert!(
            validate_draft_output_path(
                &proj,
                &tmp.path().join(".potoca/suggestions/a.proof.yaml"),
                true
            )
            .is_err()
        );
        // Refuses inside .potoca/contracts/.
        assert!(
            validate_draft_output_path(
                &proj,
                &tmp.path().join(".potoca/contracts/a.draft.yaml"),
                false
            )
            .is_err()
        );
        // Accepts new .draft.yaml in .potoca/suggestions/.
        let ok_path = tmp.path().join(".potoca/suggestions/a.draft.yaml");
        assert!(validate_draft_output_path(&proj, &ok_path, true).is_ok());

        // Refuses overwriting an existing file.
        write_draft_exclusively(&proj, &ok_path, true, "draft: true\n").unwrap();
        assert!(validate_draft_output_path(&proj, &ok_path, true).is_err());
        assert!(write_draft_exclusively(&proj, &ok_path, true, "draft: true\n").is_err());

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            // Refuses a broken symlink at the output path.
            let broken = tmp.path().join(".potoca/suggestions/broken.draft.yaml");
            symlink(tmp.path().join("does-not-exist"), &broken).unwrap();
            assert!(validate_draft_output_path(&proj, &broken, true).is_err());

            // Refuses symlinked `.potoca/suggestions` pointing to `.potoca/contracts`.
            let tmp2 = tempfile::tempdir().unwrap();
            let proj2 = Project {
                root: tmp2.path().to_path_buf(),
                config: crate::config::Config::default(),
            };
            std::fs::create_dir_all(tmp2.path().join(".potoca/contracts")).unwrap();
            symlink(
                tmp2.path().join(".potoca/contracts"),
                tmp2.path().join(".potoca/suggestions"),
            )
            .unwrap();
            assert!(
                validate_draft_output_path(
                    &proj2,
                    &tmp2.path().join(".potoca/suggestions/sneaky.draft.yaml"),
                    true
                )
                .is_err()
            );

            // Refuses symlinked `.potoca/suggestions` escaping project root.
            let outside = tempfile::tempdir().unwrap();
            let tmp3 = tempfile::tempdir().unwrap();
            let proj3 = Project {
                root: tmp3.path().to_path_buf(),
                config: crate::config::Config::default(),
            };
            std::fs::create_dir_all(tmp3.path().join(".potoca")).unwrap();
            symlink(outside.path(), tmp3.path().join(".potoca/suggestions")).unwrap();
            assert!(
                validate_draft_output_path(
                    &proj3,
                    &tmp3.path().join(".potoca/suggestions/escape.draft.yaml"),
                    true
                )
                .is_err()
            );
        }
    }

    #[test]
    fn domain_synthesis_clamps_to_int_range_and_max_domain() {
        let u8_ty = Type::Int {
            bits: 8,
            signed: false,
            name: Some("Code".into()),
        };
        let d_u8 = enum_domain(&u8_ty, &[254, 255]);
        assert_eq!(d_u8.range, Some([253, 255]));

        let u64_ty = Type::Int {
            bits: 64,
            signed: false,
            name: Some("Big".into()),
        };
        let d_u64 = enum_domain(&u64_ty, &[i128::from(u64::MAX)]);
        assert!(d_u64.range.is_none());
        let vals = d_u64.values.unwrap();
        assert!(vals.contains(&Literal::UInt(u64::MAX)));

        // Sparse HTTP enum 200..500 exceeds MAX_DOMAIN (256) -> falls back to values list.
        let i64_ty = Type::Int {
            bits: 64,
            signed: true,
            name: Some("HttpStatus".into()),
        };
        let d_http = enum_domain(&i64_ty, &[200, 404, 500]);
        assert!(d_http.range.is_none());
        let vals = d_http.values.unwrap();
        assert!(vals.len() <= potoca_contracts::MAX_DOMAIN);
        assert!(vals.contains(&Literal::Int(200)));
        assert!(vals.contains(&Literal::Int(500)));

        // Large array index [300]int stays within MAX_DOMAIN.
        let d_arr = int_range_domain(&i64_ty, -1, 300);
        assert!(d_arr.range.is_none());
        assert!(d_arr.values.unwrap().len() <= potoca_contracts::MAX_DOMAIN);

        // int8 clock clamps deadline 10000 to 127.
        let i8_ty = Type::Int {
            bits: 8,
            signed: true,
            name: None,
        };
        let d_clk = clock_domain_for_type(&i8_ty, &[10_000]);
        for v in d_clk.values.unwrap() {
            if let Literal::Int(i) = v {
                assert!((-128..=127).contains(&i), "clock value out of int8: {i}");
            }
        }
    }

    #[test]
    fn exit_code_and_timeout_and_race_qualification() {
        let mk = |verdict: CandidateVerdict| CandidateOutcome {
            name: "X".into(),
            assert: "A >= 0".into(),
            kind: "non_negative".into(),
            rationale: "r".into(),
            verdict,
            status: None,
            detail: None,
            counterexample_summary: None,
        };
        assert_eq!(
            compute_exit_code(&[
                mk(CandidateVerdict::Vacuous),
                mk(CandidateVerdict::Inconclusive)
            ]),
            2
        );
        assert_eq!(
            compute_exit_code(&[
                mk(CandidateVerdict::Confirmed),
                mk(CandidateVerdict::Inconclusive)
            ]),
            0
        );

        // Explicit timeout is respected without clamping down to 5s.
        let cfg = TlcConfig {
            java: PathBuf::from("java"),
            jar: PathBuf::from("tla2tools.jar"),
            workers: 1,
            heap_mb: 1024,
            timeout: Duration::from_secs(60),
            sandbox: tlc::Sandbox::Off,
        };
        assert_eq!(capped_timeout(&cfg, true, 5), Duration::from_secs(60));
        assert_eq!(capped_timeout(&cfg, false, 5), Duration::from_secs(5));

        let clean_vac = VacuityOutcome::default();
        // Data race prevents Status::ModelChecked.
        let (verdict, status, detail) = qualify_pass(
            "ok".into(),
            false,
            &BuiltinFlags {
                raced: true,
                ..BuiltinFlags::default()
            },
            &clean_vac,
        );
        assert_eq!(verdict, CandidateVerdict::ConfirmedBounded);
        assert_ne!(status, Status::ModelChecked);
        assert!(detail.contains("data race"));

        // Bound cut (`model.max_len`) prevents Status::ModelChecked.
        let (b_verdict, b_status, b_detail) = qualify_pass(
            "ok".into(),
            false,
            &BuiltinFlags {
                bound_cut: Some(3),
                ..BuiltinFlags::default()
            },
            &clean_vac,
        );
        assert_eq!(b_verdict, CandidateVerdict::ConfirmedBounded);
        assert_eq!(b_status, Status::BoundedVerified);
        assert!(b_detail.contains("model.max_len = 3"));

        // Item 1: ineffective actions downgrade pass to VacuousActions / INCONCLUSIVE, naming them.
        let vac_ineff = VacuityOutcome {
            effective: vec!["Reserve".into()],
            ineffective: vec!["Boost".into()],
            ..VacuityOutcome::default()
        };
        let (v_verdict, v_status, v_detail) =
            qualify_pass("ok".into(), false, &BuiltinFlags::default(), &vac_ineff);
        assert_eq!(v_verdict, CandidateVerdict::VacuousActions);
        assert_eq!(v_status, Status::Inconclusive);
        assert!(v_detail.contains("Boost"), "{v_detail}");

        // Item 1: bounded/timed-out/failed vacuity check downgrades to VacuityInconclusive / INCONCLUSIVE.
        let vac_fail = VacuityOutcome {
            effective: vec!["Reserve".into()],
            unchecked: vec!["Slow".into()],
            failure_reason: Some("vacuity check timed out".into()),
            ..VacuityOutcome::default()
        };
        let (vf_verdict, vf_status, vf_detail) =
            qualify_pass("ok".into(), false, &BuiltinFlags::default(), &vac_fail);
        assert_eq!(vf_verdict, CandidateVerdict::VacuityInconclusive);
        assert_eq!(vf_status, Status::Inconclusive);
        assert!(
            vf_detail.contains("Slow") && vf_detail.contains("timed out"),
            "{vf_detail}"
        );

        // Item 7: inconclusive or bounded-only builtin checks prevent Status::ModelChecked.
        let bf_inconc = flags_from_builtins(
            &[BuiltinFinding {
                name: "NoDeadlock".into(),
                status: Status::Timeout,
                message: "timed out".into(),
                counterexample_summary: None,
            }],
            None,
        );
        let (i_verdict, i_status, i_detail) =
            qualify_pass("ok".into(), false, &bf_inconc, &clean_vac);
        assert_eq!(i_verdict, CandidateVerdict::ConfirmedBounded);
        assert_eq!(i_status, Status::BoundedVerified);
        assert!(i_detail.contains("NoDeadlock"), "{i_detail}");

        // Item 8: WithinBound timeout/error/out-of-range/zero-states NEVER fabricate a max_len cut.
        let mk_run = |outcome: Outcome, distinct: Option<u64>| tlc::Run {
            outcome,
            stats: tlc::Stats {
                generated: distinct,
                distinct,
                depth: Some(1),
                fingerprint_collision: None,
            },
            elapsed: Duration::from_millis(1),
            version: None,
            sandboxed: true,
            output_tail: String::new(),
        };
        let (cut_t, f_t) = interpret_within_bound(&mk_run(Outcome::Timeout, Some(10)), Some(3));
        assert_eq!(
            cut_t, None,
            "Timeout on WithinBound must not fabricate a max_len cut"
        );
        assert_eq!(f_t.unwrap().status, Status::Timeout);

        let (cut_e, f_e) = interpret_within_bound(
            &mk_run(
                Outcome::Error {
                    message: "boom".into(),
                },
                Some(0),
            ),
            Some(3),
        );
        assert_eq!(
            cut_e, None,
            "Error on WithinBound must not fabricate a max_len cut"
        );
        assert_eq!(f_e.unwrap().status, Status::Error);

        let (cut_z, f_z) = interpret_within_bound(&mk_run(Outcome::NoError, Some(0)), Some(3));
        assert_eq!(
            cut_z, None,
            "Zero-state WithinBound must not fabricate a max_len cut"
        );
        assert_eq!(f_z.unwrap().status, Status::Inconclusive);

        let (cut_v, f_v) = interpret_within_bound(
            &mk_run(
                Outcome::Violated {
                    invariant: "WithinBound".into(),
                    trace: serde_json::Value::Null,
                },
                Some(5),
            ),
            Some(3),
        );
        assert_eq!(
            cut_v,
            Some(3),
            "Violated WithinBound must record max_len cut"
        );
        assert!(f_v.is_none());

        // Reserved property names are sanitized away from built-in / TLA+ names.
        for bad in [
            "NoPanic",
            "NoOverflow",
            "WithinBound",
            "Init",
            "Next",
            "CASE",
            "WF_foo",
            "SF_bar",
            "Inv_x",
            "Call_1",
            "Vac_act",
            "Ens_ok",
            "S_0",
        ] {
            let safe = sanitize_property_name(bad);
            assert_ne!(safe, bad, "reserved name `{bad}` must be renamed");
            assert!(!is_reserved_property_name(&safe));
            assert!(potoca_contracts::is_identifier(&safe));
        }

        // Zero-states check is INCONCLUSIVE, never a pass.
        let z = zero_states_outcome(&Candidate {
            name: "P".into(),
            assert: "X >= 0".into(),
            rationale: "r".into(),
            kind: "non_negative",
            priority: 1,
        });
        assert_eq!(z.verdict, CandidateVerdict::Inconclusive);
        assert_eq!(z.status, Some(Status::Inconclusive));
    }

    #[test]
    fn render_draft_yaml_survives_multiline_details_and_special_package_chars() {
        let base = ContractFile {
            version: 1,
            name: Some("test".into()),
            description: Some("Line1\nLine2".into()),
            target: TargetSpec {
                language: "go".into(),
                package: "./dir: with # special\nchars".into(),
                type_name: "T".into(),
            },
            initial: BTreeMap::new(),
            actions: vec![ActionSpec::Name("Act".into())],
            model: ModelSpec::default(),
            invariants: vec![],
            checks: Checks::default(),
            assumptions: vec![],
        };
        let outcomes = vec![CandidateOutcome {
            name: "Bad".into(),
            assert: "A >= 0".into(),
            kind: "non_negative".into(),
            rationale: "r".into(),
            verdict: CandidateVerdict::Inconclusive,
            status: Some(Status::Error),
            detail: Some("TLC line 1\ninjected_key: 123\nTLC line 3".into()),
            counterexample_summary: None,
        }];
        let yaml = render_draft_yaml(&base, &outcomes, &[], &[], &["note 1\nnote 2".into()]);
        // Strip `draft: true` and verify the resulting contract parses cleanly!
        let promoted = yaml.replacen("draft: true\n", "", 1);
        let parsed = potoca_contracts::parse("promoted.proof.yaml", &promoted).unwrap();
        assert_eq!(parsed.target.package, base.target.package);
    }

    #[test]
    fn resolve_target_overrides_package_prefix_when_flag_given() {
        let fe = potoca_go::Frontend::new(PathBuf::from("unused"), Duration::from_secs(1));
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("pkgB")).unwrap();
        let (pkg, ty) = resolve_target(
            &fe,
            tmp.path(),
            tmp.path(),
            "./pkgA.Inventory",
            Some("./pkgB"),
        )
        .unwrap();
        assert_eq!(pkg, "./pkgB");
        assert_eq!(ty, "Inventory");
        assert!(!param_type_supports_domain(&Type::Error));
    }

    #[cfg(unix)]
    #[test]
    fn symlink_with_parent_dir_cannot_bypass_contracts_or_project_root() {
        use std::os::unix::fs::symlink;

        // Item 4a: `link -> .potoca/sub`, `--output link/../contracts/a.draft.yaml`
        // resolves inside `.potoca/contracts/` and MUST be refused.
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join(".potoca/contracts")).unwrap();
        std::fs::create_dir_all(tmp.path().join(".potoca/sub")).unwrap();
        symlink(tmp.path().join(".potoca/sub"), tmp.path().join("link")).unwrap();
        let proj = Project {
            root: tmp.path().to_path_buf(),
            config: crate::config::Config::default(),
        };
        let sneaky = tmp.path().join("link/../contracts/a.draft.yaml");
        assert!(
            validate_draft_output_path(&proj, &sneaky, false).is_err(),
            "symlink + `..` targeting .potoca/contracts must be refused"
        );

        // Item 4b: relative `--output escape/a.draft.yaml` where `escape -> <outside>`
        // leaves the project via symlink and MUST be refused.
        let outside = tempfile::tempdir().unwrap();
        symlink(outside.path(), tmp.path().join("escape")).unwrap();
        let escaped = tmp.path().join("escape/a.draft.yaml");
        assert!(
            validate_draft_output_path(&proj, &escaped, false).is_err(),
            "relative output path traversing a symlink outside project must be refused"
        );
    }

    #[test]
    fn compound_conditions_and_bool_guarded_increments_synthesize_stock_and_deadlines() {
        use potoca_ir::{Block, Field, Instr, Param, Procedure, Register, Span, StateType};
        let sp = Span {
            file: "s.go".into(),
            line: 1,
            column: 1,
            call: 0,
        };
        let i64_ty = Type::Int {
            bits: 64,
            signed: true,
            name: None,
        };
        let m = Module {
            protocol_version: potoca_ir::PROTOCOL_VERSION,
            language: "go".into(),
            package: "example.com/w".into(),
            package_name: "w".into(),
            package_dir: "w".into(),
            source_hash: "h".into(),
            state: StateType {
                name: "Stock".into(),
                fields: vec![
                    Field {
                        name: "Available".into(),
                        kind: FieldKind::Data { ty: i64_ty.clone() },
                        atomic: false,
                        span: sp.clone(),
                    },
                    Field {
                        name: "Capacity".into(),
                        kind: FieldKind::Data { ty: i64_ty.clone() },
                        atomic: false,
                        span: sp.clone(),
                    },
                    Field {
                        name: "Ready".into(),
                        kind: FieldKind::Data { ty: Type::Bool },
                        atomic: false,
                        span: sp.clone(),
                    },
                    Field {
                        name: "Started".into(),
                        kind: FieldKind::Data { ty: i64_ty.clone() },
                        atomic: false,
                        span: sp.clone(),
                    },
                ],
                span: sp.clone(),
            },
            constants: vec![],
            errors: vec![],
            procedures: vec![
                // Reserve: `if qty <= 0 || qty > s.Available` (compound Or in IR!)
                Procedure {
                    name: "Reserve".into(),
                    params: vec![Param {
                        name: "qty".into(),
                        ty: i64_ty.clone(),
                    }],
                    results: vec![],
                    locals: vec![],
                    registers: vec![
                        Register {
                            id: "r0".into(),
                            ty: i64_ty.clone(),
                        },
                        Register {
                            id: "r1".into(),
                            ty: Type::Bool,
                        },
                        Register {
                            id: "r2".into(),
                            ty: i64_ty.clone(),
                        },
                    ],
                    blocks: vec![
                        Block {
                            id: 0,
                            instrs: vec![
                                Instr {
                                    kind: InstrKind::Load {
                                        dst: "r0".into(),
                                        place: Place::Field {
                                            field: "Available".into(),
                                        },
                                    },
                                    span: sp.clone(),
                                },
                                Instr {
                                    kind: InstrKind::Let {
                                        dst: "r1".into(),
                                        value: Expr::Binary {
                                            op: BinOp::Or,
                                            ty: Type::Bool,
                                            lhs: Box::new(Expr::Binary {
                                                op: BinOp::Le,
                                                ty: Type::Bool,
                                                lhs: Box::new(Expr::Param { name: "qty".into() }),
                                                rhs: Box::new(Expr::Const {
                                                    ty: i64_ty.clone(),
                                                    value: Value::Int(0),
                                                }),
                                            }),
                                            rhs: Box::new(Expr::Binary {
                                                op: BinOp::Gt,
                                                ty: Type::Bool,
                                                lhs: Box::new(Expr::Param { name: "qty".into() }),
                                                rhs: Box::new(Expr::Reg { id: "r0".into() }),
                                            }),
                                        },
                                    },
                                    span: sp.clone(),
                                },
                            ],
                            term: Terminator::Branch {
                                cond: Expr::Reg { id: "r1".into() },
                                then_target: potoca_ir::Target {
                                    block: 1,
                                    moves: vec![],
                                },
                                else_target: potoca_ir::Target {
                                    block: 2,
                                    moves: vec![],
                                },
                                span: sp.clone(),
                            },
                        },
                        Block {
                            id: 1,
                            instrs: vec![],
                            term: Terminator::Return {
                                values: vec![],
                                span: sp.clone(),
                            },
                        },
                        Block {
                            id: 2,
                            instrs: vec![
                                Instr {
                                    kind: InstrKind::Let {
                                        dst: "r2".into(),
                                        value: Expr::Binary {
                                            op: BinOp::Sub,
                                            ty: i64_ty.clone(),
                                            lhs: Box::new(Expr::Reg { id: "r0".into() }),
                                            rhs: Box::new(Expr::Param { name: "qty".into() }),
                                        },
                                    },
                                    span: sp.clone(),
                                },
                                Instr {
                                    kind: InstrKind::Store {
                                        place: Place::Field {
                                            field: "Available".into(),
                                        },
                                        value: Expr::Reg { id: "r2".into() },
                                    },
                                    span: sp.clone(),
                                },
                            ],
                            term: Terminator::Return {
                                values: vec![],
                                span: sp.clone(),
                            },
                        },
                    ],
                    span: sp.clone(),
                    supported: true,
                    calls: vec![],
                    defers_effects: false,
                    unordered_reads: vec![],
                },
                // Boost: `if s.Ready { s.Available += 100 }` (bool-guarded increment!)
                Procedure {
                    name: "Boost".into(),
                    params: vec![],
                    results: vec![],
                    locals: vec![],
                    registers: vec![
                        Register {
                            id: "b0".into(),
                            ty: Type::Bool,
                        },
                        Register {
                            id: "a0".into(),
                            ty: i64_ty.clone(),
                        },
                        Register {
                            id: "a1".into(),
                            ty: i64_ty.clone(),
                        },
                    ],
                    blocks: vec![
                        Block {
                            id: 0,
                            instrs: vec![Instr {
                                kind: InstrKind::Load {
                                    dst: "b0".into(),
                                    place: Place::Field {
                                        field: "Ready".into(),
                                    },
                                },
                                span: sp.clone(),
                            }],
                            term: Terminator::Branch {
                                cond: Expr::Reg { id: "b0".into() },
                                then_target: potoca_ir::Target {
                                    block: 1,
                                    moves: vec![],
                                },
                                else_target: potoca_ir::Target {
                                    block: 2,
                                    moves: vec![],
                                },
                                span: sp.clone(),
                            },
                        },
                        Block {
                            id: 1,
                            instrs: vec![
                                Instr {
                                    kind: InstrKind::Load {
                                        dst: "a0".into(),
                                        place: Place::Field {
                                            field: "Available".into(),
                                        },
                                    },
                                    span: sp.clone(),
                                },
                                Instr {
                                    kind: InstrKind::Let {
                                        dst: "a1".into(),
                                        value: Expr::Binary {
                                            op: BinOp::Add,
                                            ty: i64_ty.clone(),
                                            lhs: Box::new(Expr::Reg { id: "a0".into() }),
                                            rhs: Box::new(Expr::Const {
                                                ty: i64_ty.clone(),
                                                value: Value::Int(100),
                                            }),
                                        },
                                    },
                                    span: sp.clone(),
                                },
                                Instr {
                                    kind: InstrKind::Store {
                                        place: Place::Field {
                                            field: "Available".into(),
                                        },
                                        value: Expr::Reg { id: "a1".into() },
                                    },
                                    span: sp.clone(),
                                },
                            ],
                            term: Terminator::Return {
                                values: vec![],
                                span: sp.clone(),
                            },
                        },
                        Block {
                            id: 2,
                            instrs: vec![],
                            term: Terminator::Return {
                                values: vec![],
                                span: sp.clone(),
                            },
                        },
                    ],
                    span: sp.clone(),
                    supported: true,
                    calls: vec![],
                    defers_effects: false,
                    unordered_reads: vec![],
                },
                // Expire: `if now >= s.Started + 100 && s.Ready` (compound And deadline!)
                Procedure {
                    name: "Expire".into(),
                    params: vec![Param {
                        name: "now".into(),
                        ty: i64_ty.clone(),
                    }],
                    results: vec![],
                    locals: vec![],
                    registers: vec![
                        Register {
                            id: "s0".into(),
                            ty: i64_ty.clone(),
                        },
                        Register {
                            id: "r0".into(),
                            ty: Type::Bool,
                        },
                        Register {
                            id: "c0".into(),
                            ty: Type::Bool,
                        },
                    ],
                    blocks: vec![Block {
                        id: 0,
                        instrs: vec![
                            Instr {
                                kind: InstrKind::Load {
                                    dst: "s0".into(),
                                    place: Place::Field {
                                        field: "Started".into(),
                                    },
                                },
                                span: sp.clone(),
                            },
                            Instr {
                                kind: InstrKind::Load {
                                    dst: "r0".into(),
                                    place: Place::Field {
                                        field: "Ready".into(),
                                    },
                                },
                                span: sp.clone(),
                            },
                            Instr {
                                kind: InstrKind::Let {
                                    dst: "c0".into(),
                                    value: Expr::Binary {
                                        op: BinOp::And,
                                        ty: Type::Bool,
                                        lhs: Box::new(Expr::Binary {
                                            op: BinOp::Ge,
                                            ty: Type::Bool,
                                            lhs: Box::new(Expr::Param { name: "now".into() }),
                                            rhs: Box::new(Expr::Binary {
                                                op: BinOp::Add,
                                                ty: i64_ty.clone(),
                                                lhs: Box::new(Expr::Reg { id: "s0".into() }),
                                                rhs: Box::new(Expr::Const {
                                                    ty: i64_ty.clone(),
                                                    value: Value::Int(100),
                                                }),
                                            }),
                                        }),
                                        rhs: Box::new(Expr::Reg { id: "r0".into() }),
                                    },
                                },
                                span: sp.clone(),
                            },
                        ],
                        term: Terminator::Branch {
                            cond: Expr::Reg { id: "c0".into() },
                            then_target: potoca_ir::Target {
                                block: 0,
                                moves: vec![],
                            },
                            else_target: potoca_ir::Target {
                                block: 0,
                                moves: vec![],
                            },
                            span: sp.clone(),
                        },
                    }],
                    span: sp.clone(),
                    supported: true,
                    calls: vec![],
                    defers_effects: false,
                    unordered_reads: vec![],
                },
            ],
            diagnostics: vec![],
        };

        let sum = analyze_ir(&m);
        assert!(
            sum.guarded_decrement_fields.contains("Available"),
            "compound Or guard on Available must be recognised"
        );
        assert!(
            !sum.unconditionally_incrementable.contains("Available"),
            "bool-guarded Boost must not mark Available unconditionally incrementable"
        );
        assert_eq!(
            sum.param_deadlines
                .get(&("Expire".into(), "now".into()))
                .cloned(),
            Some(vec![100]),
            "compound And deadline must be recognised"
        );
        let init = synthesize_initial(&m);
        assert_eq!(
            init.get("Available"),
            Some(&Literal::Int(INIT_CAPACITY)),
            "Available must start with stock"
        );
    }

    #[test]
    fn domain_synthesis_handles_structs_compared_consts_wide_enums_and_multi_deadlines() {
        use potoca_ir::{Block, Field, Instr, Param, Procedure, Span, StateType, StructField};
        let sp = Span {
            file: "d.go".into(),
            line: 1,
            column: 1,
            call: 0,
        };
        let i64_ty = Type::Int {
            bits: 64,
            signed: true,
            name: None,
        };
        let point_ty = Type::Struct {
            name: "Point".into(),
            fields: vec![
                StructField {
                    name: "Delta".into(),
                    ty: i64_ty.clone(),
                },
                StructField {
                    name: "Ok".into(),
                    ty: Type::Bool,
                },
            ],
        };

        // 1. Struct params must explore non-zero combinations (Ok: true) and int compared const (5000).
        let m = Module {
            protocol_version: potoca_ir::PROTOCOL_VERSION,
            language: "go".into(),
            package: "example.com/d".into(),
            package_name: "d".into(),
            package_dir: "d".into(),
            source_hash: "h".into(),
            state: StateType {
                name: "S".into(),
                fields: vec![Field {
                    name: "Available".into(),
                    kind: FieldKind::Data { ty: i64_ty.clone() },
                    atomic: false,
                    span: sp.clone(),
                }],
                span: sp.clone(),
            },
            constants: vec![],
            errors: vec![],
            procedures: vec![
                Procedure {
                    name: "Add".into(),
                    params: vec![Param {
                        name: "p".into(),
                        ty: point_ty,
                    }],
                    results: vec![],
                    locals: vec![],
                    registers: vec![],
                    blocks: vec![Block {
                        id: 0,
                        instrs: vec![],
                        term: Terminator::Return {
                            values: vec![],
                            span: sp.clone(),
                        },
                    }],
                    span: sp.clone(),
                    supported: true,
                    calls: vec![],
                    defers_effects: false,
                    unordered_reads: vec![],
                },
                Procedure {
                    name: "Big".into(),
                    params: vec![Param {
                        name: "code".into(),
                        ty: i64_ty.clone(),
                    }],
                    results: vec![],
                    locals: vec![],
                    registers: vec![],
                    blocks: vec![Block {
                        id: 0,
                        instrs: vec![Instr {
                            kind: InstrKind::Let {
                                dst: "c".into(),
                                value: Expr::Binary {
                                    op: BinOp::Eq,
                                    ty: Type::Bool,
                                    lhs: Box::new(Expr::Param {
                                        name: "code".into(),
                                    }),
                                    rhs: Box::new(Expr::Const {
                                        ty: i64_ty.clone(),
                                        value: Value::Int(5000),
                                    }),
                                },
                            },
                            span: sp.clone(),
                        }],
                        term: Terminator::Branch {
                            cond: Expr::Reg { id: "c".into() },
                            then_target: potoca_ir::Target {
                                block: 0,
                                moves: vec![],
                            },
                            else_target: potoca_ir::Target {
                                block: 0,
                                moves: vec![],
                            },
                            span: sp.clone(),
                        },
                    }],
                    span: sp.clone(),
                    supported: true,
                    calls: vec![],
                    defers_effects: false,
                    unordered_reads: vec![],
                },
            ],
            diagnostics: vec![],
        };

        let (acts, _domain_notes) =
            synthesize_actions(&m, &["Add".into(), "Big".into()], &BTreeMap::new());
        let add_vals = match &acts[0] {
            ActionSpec::Full { params, .. } => params["p"].values.as_ref().unwrap(),
            _ => panic!("expected ActionSpec::Full for Add"),
        };
        assert!(
            add_vals.iter().any(|v| matches!(
                v,
                Literal::Map(map) if map.get("Ok") == Some(&Literal::Bool(true))
            )),
            "struct param domain must include Ok=true, got: {add_vals:?}"
        );
        let big_vals = match &acts[1] {
            ActionSpec::Full { params, .. } => params["code"].values.as_ref().unwrap(),
            _ => panic!("expected ActionSpec::Full for Big"),
        };
        assert!(
            big_vals.contains(&Literal::Int(5000)),
            "int param compared with 5000 must sample 5000, got: {big_vals:?}"
        );

        // 2. Wide enum (> MAX_DOMAIN constants) must keep lo, min, max, hi AND report truncation.
        let wide: Vec<i128> = (0..300).map(|i| i * 10).collect();
        let (d_wide, wide_note) = enum_domain_with_note(&i64_ty, &wide);
        assert!(wide_note.is_some(), "wide enum truncation must be reported");
        let wvals = d_wide.values.unwrap();
        assert_eq!(wvals.len(), potoca_contracts::MAX_DOMAIN);
        assert!(wvals.contains(&Literal::Int(-1)), "missing lo=-1");
        assert!(wvals.contains(&Literal::Int(0)), "missing min=0");
        assert!(wvals.contains(&Literal::Int(2990)), "missing max=2990");
        assert!(wvals.contains(&Literal::Int(2991)), "missing hi=2991");

        // 3. Multiple clock deadlines (10 and 1000) must sample boundaries around BOTH.
        let d_clk = clock_domain_for_type(&i64_ty, &[10, 1000]);
        let cvals = d_clk.values.unwrap();
        assert!(
            cvals.contains(&Literal::Int(10)),
            "missing first deadline 10: {cvals:?}"
        );
        assert!(
            cvals.contains(&Literal::Int(999)),
            "missing second deadline-1 (999): {cvals:?}"
        );
        assert!(
            cvals.contains(&Literal::Int(1000)),
            "missing second deadline 1000: {cvals:?}"
        );
        assert!(
            cvals
                .iter()
                .any(|v| matches!(v, Literal::Int(i) if *i > 1000)),
            "missing value past second deadline 1000: {cvals:?}"
        );
    }

    #[test]
    fn atomic_fields_are_tracked_in_ir_analysis_and_proposals() {
        use potoca_ir::{Block, Field, Instr, Procedure, Register, Span, StateType};
        let sp = Span {
            file: "a.go".into(),
            line: 1,
            column: 1,
            call: 0,
        };
        let i64_ty = Type::Int {
            bits: 64,
            signed: true,
            name: None,
        };
        let m = Module {
            protocol_version: potoca_ir::PROTOCOL_VERSION,
            language: "go".into(),
            package: "example.com/a".into(),
            package_name: "a".into(),
            package_dir: "a".into(),
            source_hash: "h".into(),
            state: StateType {
                name: "Atom".into(),
                fields: vec![
                    Field {
                        name: "Capacity".into(),
                        kind: FieldKind::Data { ty: i64_ty.clone() },
                        atomic: true,
                        span: sp.clone(),
                    },
                    Field {
                        name: "Count".into(),
                        kind: FieldKind::Data { ty: i64_ty.clone() },
                        atomic: true,
                        span: sp.clone(),
                    },
                ],
                span: sp.clone(),
            },
            constants: vec![],
            errors: vec![],
            procedures: vec![Procedure {
                name: "Inc".into(),
                params: vec![],
                results: vec![],
                locals: vec![],
                registers: vec![
                    Register {
                        id: "old_cap".into(),
                        ty: i64_ty.clone(),
                    },
                    Register {
                        id: "old_cnt".into(),
                        ty: i64_ty.clone(),
                    },
                ],
                blocks: vec![Block {
                    id: 0,
                    instrs: vec![
                        Instr {
                            kind: InstrKind::Atomic {
                                place: Place::Field {
                                    field: "Capacity".into(),
                                },
                                old: "old_cap".into(),
                                value: Some(Expr::Const {
                                    ty: i64_ty.clone(),
                                    value: Value::Int(5),
                                }),
                                expect: None,
                                swapped: None,
                            },
                            span: sp.clone(),
                        },
                        Instr {
                            kind: InstrKind::Atomic {
                                place: Place::Field {
                                    field: "Count".into(),
                                },
                                old: "old_cnt".into(),
                                value: Some(Expr::Binary {
                                    op: BinOp::Add,
                                    ty: i64_ty.clone(),
                                    lhs: Box::new(Expr::Reg {
                                        id: "old_cnt".into(),
                                    }),
                                    rhs: Box::new(Expr::Const {
                                        ty: i64_ty.clone(),
                                        value: Value::Int(1),
                                    }),
                                }),
                                expect: None,
                                swapped: None,
                            },
                            span: sp.clone(),
                        },
                    ],
                    term: Terminator::Return {
                        values: vec![],
                        span: sp.clone(),
                    },
                }],
                span: sp.clone(),
                supported: true,
                calls: vec![],
                defers_effects: false,
                unordered_reads: vec![],
            }],
            diagnostics: vec![],
        };

        let sum = analyze_ir(&m);
        assert!(
            sum.written_fields.contains("Capacity"),
            "atomically written Capacity must be in written_fields"
        );
        assert!(
            sum.written_fields.contains("Count"),
            "atomically incremented Count must be in written_fields"
        );
        assert!(
            sum.updates.iter().any(|u| u.field == "Count" && u.is_add),
            "atomic Add(1) must be recorded as an arithmetic update"
        );
        let init = synthesize_initial(&m);
        assert!(
            !init.contains_key("Capacity"),
            "atomically mutated Capacity must not be initialized as read-only"
        );
        let cands = propose_from_ir(&m, &init);
        assert!(
            cands.iter().any(|c| c.assert == "Count >= 0"),
            "atomic counter should propose NonNegativeCount: {cands:?}"
        );
    }

    #[test]
    fn builtin_errors_are_not_rendered_as_does_not_hold_and_bounded_draft_keeps_detail() {
        let rep = SuggestReport {
            format_version: SUGGEST_FORMAT_VERSION,
            draft: true,
            language: "go".into(),
            package: "./p".into(),
            type_name: "T".into(),
            proposer: "deterministic".into(),
            support: "supported".into(),
            draft_path: None,
            supported_methods: vec!["A".into()],
            unsupported_methods: vec![],
            effective_actions: vec!["A".into()],
            ineffective_actions: vec![],
            candidates: vec![],
            builtin_findings: vec![
                BuiltinFinding {
                    name: "NoPanic".into(),
                    status: Status::Error,
                    message: "java crashed".into(),
                    counterexample_summary: None,
                },
                BuiltinFinding {
                    name: "NoDeadlock".into(),
                    status: Status::Timeout,
                    message: "timed out after 5s".into(),
                    counterexample_summary: None,
                },
            ],
            notes: vec![],
            diagnostics: vec![],
        };
        let human = render_human(&rep, &Style::plain());
        assert!(
            !human.contains("DOES NOT HOLD"),
            "builtin Error/Timeout must never be printed as DOES NOT HOLD:\n{human}"
        );
        assert!(
            human.contains("ERROR") && human.contains("NoPanic"),
            "{human}"
        );
        assert!(
            human.contains("TIMEOUT") && human.contains("NoDeadlock"),
            "{human}"
        );

        // Item 5: bounded confirmed candidate must preserve detail in draft YAML.
        let base = ContractFile {
            version: 1,
            name: Some("t".into()),
            description: None,
            target: TargetSpec {
                language: "go".into(),
                package: "./p".into(),
                type_name: "T".into(),
            },
            initial: BTreeMap::new(),
            actions: vec![ActionSpec::Name("A".into())],
            model: ModelSpec::default(),
            invariants: vec![],
            checks: Checks::default(),
            assumptions: vec![],
        };
        let outcomes = vec![CandidateOutcome {
            name: "NonNegativeX".into(),
            assert: "X >= 0".into(),
            kind: "non_negative".into(),
            rationale: "X is modified by arithmetic.".into(),
            verdict: CandidateVerdict::ConfirmedBounded,
            status: Some(Status::BoundedVerified),
            detail: Some("confirmed up to 6 calls (unbounded check stopped: out of range)".into()),
            counterexample_summary: None,
        }];
        let yaml = render_draft_yaml(&base, &outcomes, &[], &[], &[]);
        assert!(
            yaml.contains("max_calls: 6"),
            "bounded-only confirmation must preserve max_calls in draft:\n{yaml}"
        );
        assert!(
            yaml.contains("confirmed up to 6 calls"),
            "draft YAML must preserve confirmation detail:\n{yaml}"
        );
    }
}
