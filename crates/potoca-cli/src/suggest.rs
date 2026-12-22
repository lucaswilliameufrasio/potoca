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

use potoca_contracts::{
    ActionSpec, Checks, ContractFile, DomainSpec, InvariantSpec, Literal, ModelSpec, TargetSpec,
};
use potoca_core::{Diagnostic, Status};
use potoca_ir::{BinOp, Expr, FieldKind, InstrKind, Module, Place, Terminator, Type, Value};
use potoca_tlaplus::tlc::{self, Outcome, TlcConfig};
use potoca_tlaplus::{PropertyKind, codegen};
use serde::{Deserialize, Serialize};

use crate::config::Project;
use crate::discover;
use crate::pipeline::{self, Env};
use crate::render::Style;

pub const SUGGEST_FORMAT_VERSION: u32 = 1;
pub const SUGGESTIONS_DIR: &str = ".potoca/suggestions";
const INIT_CAPACITY: i64 = 3;
const BOUNDED_FALLBACK_CALLS: u32 = 6;
const MAX_CANDIDATES: usize = 16;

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
    /// Confirmed up to a call bound (`BOUNDED_VERIFIED`).
    ConfirmedBounded,
    /// TLC found a counterexample: the candidate does NOT hold.
    DoesNotHold,
    /// Candidate is trivially true or unsatisfiable on sampled field values.
    Vacuous,
    /// TLC could not reach a verdict (integer range overflow, timeout, etc.).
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
    pub no_write: bool,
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

    let frontend = env
        .frontend
        .as_ref()
        .map_err(|e| SuggestError::Tool(e.clone()))?;
    let (package, type_name) = resolve_target(
        frontend,
        &env.project.root,
        &opts.type_spec,
        opts.package.as_deref(),
    )?;

    // Check output path safety BEFORE running TLC so we fail fast on conflicts.
    let target_path = if opts.no_write {
        None
    } else {
        let p = resolve_output_path(&env.project, &package, &type_name, opts.output.as_deref())?;
        validate_draft_output_path(&env.project, &p)?;
        Some(p)
    };

    let module = frontend
        .extract(&env.project.root, &package, &type_name, &[], None)
        .map_err(|e| SuggestError::Tool(e.to_string()))?;

    let mut supported_methods: Vec<String> = module
        .procedures
        .iter()
        .filter(|p| p.supported)
        .map(|p| p.name.clone())
        .collect();
    supported_methods.sort();

    let mut unsupported_methods: Vec<String> = module
        .procedures
        .iter()
        .filter(|p| !p.supported)
        .map(|p| p.name.clone())
        .collect();
    unsupported_methods.sort();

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

    let initial = synthesize_initial(&module);
    let actions = synthesize_actions(&module, &supported_methods, &initial);
    let proposer = DeterministicProposer;
    let proposed = proposer.propose(&module, &initial);

    let mut notes = Vec::new();
    let has_mutex = module
        .state
        .fields
        .iter()
        .any(|f| matches!(f.kind, FieldKind::Mutex));
    if has_mutex && opts.callers == 1 {
        let mu_names: Vec<&str> = module
            .state
            .fields
            .iter()
            .filter(|f| matches!(f.kind, FieldKind::Mutex))
            .map(|f| f.name.as_str())
            .collect();
        notes.push(format!(
            "Target has mutex field(s) ({}); draft starts with callers: 1 for fast exhaustive checking. Consider adding a concurrent contract with model.callers: 2.",
            mu_names.join(", ")
        ));
    }
    if !unsupported_methods.is_empty() {
        notes.push(format!(
            "Excluded unsupported method(s): {} (outside today's Go subset).",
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
        },
        invariants: vec![],
        checks: Checks::default(),
        assumptions: vec![],
    };

    let (outcomes, builtin_findings, effective_actions, ineffective_actions) =
        check_candidates(tlc_cfg, &module, &base_contract, &proposed)?;

    if !ineffective_actions.is_empty() {
        notes.push(format!(
            "Action(s) {} never changed state under the synthesized initial state/domains; review initial values and parameter domains.",
            ineffective_actions.join(", ")
        ));
    }

    let draft_yaml = render_draft_yaml(
        &base_contract,
        &outcomes,
        &builtin_findings,
        &ineffective_actions,
        &notes,
    );

    let draft_path = if let Some(path) = target_path {
        write_draft_exclusively(&path, &draft_yaml)?;
        Some(env.project.relative(&path))
    } else {
        None
    };

    let any_decided = outcomes.iter().any(|c| {
        matches!(
            c.verdict,
            CandidateVerdict::Confirmed
                | CandidateVerdict::ConfirmedBounded
                | CandidateVerdict::DoesNotHold
        )
    });
    let all_inconclusive = !outcomes.is_empty()
        && !any_decided
        && outcomes
            .iter()
            .all(|c| c.verdict == CandidateVerdict::Inconclusive);
    let exit_code = if all_inconclusive { 2 } else { 0 };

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
            effective_actions,
            ineffective_actions,
            candidates: outcomes,
            builtin_findings,
            notes,
            diagnostics,
        },
        exit_code,
    })
}

/// Resolve `<package>.<Type>`, `--package <pkg> <Type>`, or bare `<Type>` via discovery.
fn resolve_target(
    frontend: &potoca_go::Frontend,
    root: &Path,
    type_spec: &str,
    pkg_flag: Option<&str>,
) -> Result<(String, String), SuggestError> {
    if let Some(pkg) = pkg_flag {
        if !potoca_contracts::is_identifier(type_spec) {
            return Err(SuggestError::Usage(format!(
                "`{type_spec}` is not a valid Go type name"
            )));
        }
        return Ok((normalize_package(root, pkg), type_spec.to_string()));
    }
    if let Some((pkg_part, type_part)) = type_spec.rsplit_once('.')
        && !pkg_part.is_empty()
        && potoca_contracts::is_identifier(type_part)
    {
        return Ok((normalize_package(root, pkg_part), type_part.to_string()));
    }
    if !potoca_contracts::is_identifier(type_spec) {
        return Err(SuggestError::Usage(format!(
            "invalid type target `{type_spec}`; pass `<package>.<Type>` (e.g. `./correct/inventory.Inventory`) or `--package <pkg> <Type>`"
        )));
    }
    // Auto-resolve bare type name using `discover` over `./...`.
    let rep =
        discover::run_go_discover(frontend, root, &["./...".into()]).map_err(SuggestError::Tool)?;
    let matches: Vec<&discover::Candidate> = rep
        .candidates
        .iter()
        .filter(|c| c.type_name == type_spec)
        .collect();
    match matches.as_slice() {
        [] => Err(SuggestError::Usage(format!(
            "no candidate type named `{type_spec}` found in `./...`; pass `<package>.{type_spec}` or `--package <pkg> {type_spec}`"
        ))),
        [one] => Ok((one.package.clone(), one.type_name.clone())),
        many => {
            let options: Vec<String> = many
                .iter()
                .map(|c| format!("  {}.{}", c.package, c.type_name))
                .collect();
            Err(SuggestError::Usage(format!(
                "type `{type_spec}` exists in multiple packages; specify one:\n{}",
                options.join("\n")
            )))
        }
    }
}

fn normalize_package(root: &Path, pkg: &str) -> String {
    if pkg == "." || pkg.starts_with("./") || pkg.starts_with("../") {
        return pkg.to_string();
    }
    if root.join(pkg).is_dir() {
        format!("./{}", pkg.trim_end_matches('/'))
    } else {
        pkg.to_string()
    }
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
    package: &str,
    type_name: &str,
    explicit: Option<&Path>,
) -> Result<PathBuf, SuggestError> {
    if let Some(p) = explicit {
        return Ok(if p.is_absolute() {
            p.to_path_buf()
        } else {
            project.root.join(p)
        });
    }
    let slug = draft_slug(package, type_name);
    Ok(project
        .root
        .join(SUGGESTIONS_DIR)
        .join(format!("{slug}.draft.yaml")))
}

/// Ensure drafts are stored apart from approved contracts and never overwrite
/// an existing file.
pub fn validate_draft_output_path(project: &Project, path: &Path) -> Result<(), SuggestError> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if name.ends_with(".proof.yaml") || name.ends_with(".proof.yml") {
        return Err(SuggestError::Usage(format!(
            "refusing to write an unreviewed draft as `{}`: drafts must use a `.draft.yaml` name and live apart from approved `*.proof.yaml` contracts",
            path.display()
        )));
    }
    let norm_path = normalize_lexical(path);
    for dir in &project.config.paths.contracts {
        let contracts_dir = normalize_lexical(&project.root.join(dir));
        if norm_path.starts_with(&contracts_dir) {
            return Err(SuggestError::Usage(format!(
                "refusing to write an unreviewed draft inside contracts directory `{}`: store drafts under `{SUGGESTIONS_DIR}/` until reviewed",
                contracts_dir.display()
            )));
        }
    }
    if path.exists() {
        return Err(SuggestError::Usage(format!(
            "refusing to overwrite existing file `{}`; remove it or pass `--output <new-path>`",
            path.display()
        )));
    }
    Ok(())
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

fn write_draft_exclusively(path: &Path, content: &str) -> Result<(), SuggestError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| SuggestError::Tool(e.to_string()))?;
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                SuggestError::Usage(format!(
                    "refusing to overwrite existing file `{}`",
                    path.display()
                ))
            } else {
                SuggestError::Tool(format!("writing {}: {e}", path.display()))
            }
        })?;
    file.write_all(content.as_bytes())
        .map_err(|e| SuggestError::Tool(format!("writing {}: {e}", path.display())))?;
    Ok(())
}

// ============================================================================
// IR Static Analysis: Initial State, Domains, and Candidate Invariants
// ============================================================================

#[derive(Debug, Clone)]
enum RegOrigin {
    Field(String),
    Index(String),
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
        for b in &proc.blocks {
            for ins in &b.instrs {
                match &ins.kind {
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
        let mut proc_array_zero_checked: BTreeSet<String> = BTreeSet::new();
        let mut proc_array_written: BTreeSet<String> = BTreeSet::new();

        for b in &proc.blocks {
            if let Terminator::Branch { cond, .. } = &b.term {
                inspect_condition(
                    cond,
                    &regs,
                    &proc.name,
                    &mut proc_guarded_fields,
                    &mut proc_array_zero_checked,
                    &mut sum,
                );
            }
        }

        // Inspect stores across blocks.
        let mut proc_inc_fields: BTreeSet<String> = BTreeSet::new();
        let mut proc_dec_fields: BTreeSet<String> = BTreeSet::new();

        for b in &proc.blocks {
            for ins in &b.instrs {
                if let InstrKind::Store { place, value } = &ins.kind {
                    match place {
                        Place::Field { field } => {
                            sum.written_fields.insert(field.clone());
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
                    }
                }
            }
        }

        for f in &proc_dec_fields {
            if proc_guarded_fields.contains(f) {
                sum.guarded_decrement_fields.insert(f.clone());
            }
        }
        // If a procedure increments a field without guarding any integer field > 0, record it.
        if proc_guarded_fields.is_empty() {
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

fn inspect_condition(
    cond: &Expr,
    regs: &BTreeMap<String, RegOrigin>,
    proc_name: &str,
    guarded_fields: &mut BTreeSet<String>,
    array_zero_checked: &mut BTreeSet<String>,
    sum: &mut IrSummary,
) {
    let r = resolve_expr(cond, regs, 0);
    let Expr::Binary { op, lhs, rhs, .. } = r else {
        return;
    };
    let is_ord = matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge);
    let is_cmp = is_ord || matches!(op, BinOp::Eq | BinOp::Ne);
    if !is_cmp {
        return;
    }
    for (a, b) in [(lhs, rhs), (rhs, lhs)] {
        if let Some(f) = resolve_field_name(a, regs) {
            if is_ord {
                guarded_fields.insert(f.clone());
            }
            if let Some(p) = extract_param_name(b, regs)
                && is_seq_name(&f)
            {
                sum.param_seq_fields.insert((proc_name.to_string(), p));
            }
        }
        if let Some(arr) = resolve_index_field_name(a, regs)
            && resolve_const_int(b, regs) == Some(0)
        {
            array_zero_checked.insert(arr);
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
                sum.param_deadlines
                    .entry((proc_name.to_string(), p.clone()))
                    .or_default()
                    .push(c);
            } else if resolve_field_name(br, regs).is_some()
                && let Some(c) = resolve_const_int(bl, regs)
                && c > 0
                && c <= 10_000
            {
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

fn synthesize_actions(
    module: &Module,
    supported_methods: &[String],
    _initial: &BTreeMap<String, Literal>,
) -> Vec<ActionSpec> {
    let sum = analyze_ir(module);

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

    // Compute a shared clock domain if any procedure uses a time/clock parameter.
    let mut all_deadlines: Vec<i128> = sum.param_deadlines.values().flatten().copied().collect();
    all_deadlines.sort();
    all_deadlines.dedup();
    let clock_values: Vec<Literal> = if let Some(&d) = all_deadlines.first() {
        let mut pts = vec![0, d / 2, (d - 1).max(0), d, d + (d / 2).max(1)];
        pts.sort();
        pts.dedup();
        pts.into_iter().map(|v| Literal::Int(v as i64)).collect()
    } else {
        vec![0, 1, 2, 3].into_iter().map(Literal::Int).collect()
    };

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
                Type::Bool => DomainSpec {
                    range: None,
                    values: Some(vec![Literal::Bool(false), Literal::Bool(true)]),
                    clock: None,
                },
                Type::Int {
                    signed,
                    name: type_name,
                    ..
                } => {
                    if let Some(tn) = type_name
                        && let Some(vals) = consts_by_type.get(tn)
                        && !vals.is_empty()
                    {
                        let min_v = vals[0];
                        let max_v = vals[vals.len() - 1];
                        let lo = if *signed {
                            (min_v - 1) as i64
                        } else {
                            (min_v - 1).max(0) as i64
                        };
                        let hi = (max_v + 1) as i64;
                        DomainSpec {
                            range: Some([lo, hi]),
                            values: None,
                            clock: None,
                        }
                    } else if sum.param_deadlines.contains_key(&key) || is_clock_param_name(&p.name)
                    {
                        DomainSpec {
                            range: None,
                            values: Some(clock_values.clone()),
                            clock: Some("wall".into()),
                        }
                    } else if let Some(&len) = sum.param_array_lens.get(&key) {
                        let lo = if *signed { -1 } else { 0 };
                        DomainSpec {
                            range: Some([lo, i64::from(len)]),
                            values: None,
                            clock: None,
                        }
                    } else if sum.param_seq_fields.contains(&key) {
                        DomainSpec {
                            range: Some([1, 3]),
                            values: None,
                            clock: None,
                        }
                    } else if sum.param_nonzero_id.contains(&key) {
                        DomainSpec {
                            range: None,
                            values: Some(vec![Literal::Int(1), Literal::Int(2)]),
                            clock: None,
                        }
                    } else if sum.param_delta_used.contains(&key) {
                        DomainSpec {
                            range: Some([0, 2]),
                            values: None,
                            clock: None,
                        }
                    } else {
                        let lo = 0;
                        let hi = 2;
                        DomainSpec {
                            range: Some([lo, hi]),
                            values: None,
                            clock: None,
                        }
                    }
                }
                _ => DomainSpec {
                    range: Some([0, 2]),
                    values: None,
                    clock: None,
                },
            };
            params.insert(p.name.clone(), spec);
        }
        actions.push(ActionSpec::Full {
            name: name.clone(),
            params,
        });
    }
    actions
}

fn propose_from_ir(module: &Module, initial: &BTreeMap<String, Literal>) -> Vec<Candidate> {
    let sum = analyze_ir(module);
    let mut out: Vec<Candidate> = Vec::new();

    let init_int = |name: &str| -> i64 {
        match initial.get(name) {
            Some(Literal::Int(v)) => *v,
            Some(Literal::UInt(v)) => *v as i64,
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
        let init_sum: i64 = comp.iter().map(|f| init_int(f)).sum();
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
            if pos != neg && init_int(bal) == init_int(pos) - init_int(neg) {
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
            && let FieldKind::Data {
                ty: Type::Array { len, elem },
            } = &f.kind
            && matches!(elem.as_ref(), Type::Int { .. })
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

    // Deterministic sort and deduplication by expression + name.
    out.sort_by(|a, b| {
        a.priority
            .cmp(&b.priority)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.assert.cmp(&b.assert))
    });
    let mut seen_expr = BTreeSet::new();
    let mut seen_name = BTreeSet::new();
    out.retain(|c| seen_expr.insert(c.assert.clone()) && seen_name.insert(c.name.clone()));
    out.truncate(MAX_CANDIDATES);
    out
}

// ============================================================================
// TLC Truth and Vacuity Verification
// ============================================================================

fn check_candidates(
    tlc_cfg: &TlcConfig,
    module: &Module,
    base: &ContractFile,
    proposed: &[Candidate],
) -> Result<
    (
        Vec<CandidateOutcome>,
        Vec<BuiltinFinding>,
        Vec<String>,
        Vec<String>,
    ),
    SuggestError,
> {
    let tmp = tempfile::tempdir().map_err(|e| SuggestError::Tool(e.to_string()))?;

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
    //    synthesized initial state & domains actually exercise the methods.
    let (effective_actions, ineffective_actions) =
        check_action_vacuity(tlc_cfg, module, &resolved_full, tmp.path());

    // 3. Fast path: run TLC once with ALL candidates + built-ins together.
    //    If TLC returns NoError with NO pruning, every candidate holds on the
    //    unpruned model!
    let mut builtin_findings = Vec::new();
    let per_cand_timeout = Duration::from_secs(tlc_cfg.timeout.as_secs().clamp(5, 20));
    let mut fast_cfg = tlc_cfg.clone();
    fast_cfg.timeout = per_cand_timeout;

    let combined_ok =
        if let Ok(model) = codegen::generate(module, &resolved_full, codegen::Options::default()) {
            let names: Vec<&str> = model
                .properties
                .iter()
                .filter(|x| !matches!(x.kind, PropertyKind::Witness(_)))
                .map(|x| x.tla_name.as_str())
                .collect();
            let cfg = model.cfg(&names);
            let dir = tmp.path().join("combined");
            match tlc::run(&fast_cfg, &dir, &model.module_name, &model.tla, &cfg) {
                Ok(run) if matches!(run.outcome, Outcome::NoError) => {
                    let (verdict, status, detail) = if let Some(mc) = resolved_full.max_calls {
                        (
                            CandidateVerdict::ConfirmedBounded,
                            Status::BoundedVerified,
                            format!(
                                "confirmed by TLC up to {mc} calls ({} distinct states)",
                                run.stats.distinct.unwrap_or(0)
                            ),
                        )
                    } else {
                        (
                            CandidateVerdict::Confirmed,
                            Status::ModelChecked,
                            format!(
                                "confirmed exhaustively by TLC ({} distinct states)",
                                run.stats.distinct.unwrap_or(0)
                            ),
                        )
                    };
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
                    true
                }
                _ => false,
            }
        } else {
            false
        };

    // 4. Slow / exact path (when any property failed, overflowed or timed out):
    //    check built-ins and EACH candidate independently with NO pruning from
    //    other failed candidates so no false invariant can ever pass due to
    //    pruning!
    if !combined_ok {
        let mut probe_cfg = tlc_cfg.clone();
        probe_cfg.timeout = Duration::from_secs(tlc_cfg.timeout.as_secs().clamp(1, 5));

        // Check built-in properties alone (no contract invariants).
        if let Ok(resolved_base) = potoca_contracts::resolve("draft.yaml", base, module) {
            builtin_findings = check_builtins_only(
                &probe_cfg,
                module,
                &resolved_base,
                &tmp.path().join("builtins"),
            );
        }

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
            let (outcome, hit_unbounded) = check_one_candidate(
                &probe_cfg,
                module,
                &resolved,
                cand,
                &tmp.path().join(format!("cand_{idx}")),
                model_unbounded,
            );
            if hit_unbounded {
                model_unbounded = true;
            }
            outcomes.insert(cand.name.clone(), outcome);
        }
    }

    // Preserve deterministic candidate ordering.
    let ordered: Vec<CandidateOutcome> = proposed
        .iter()
        .filter_map(|c| outcomes.remove(&c.name))
        .collect();

    Ok((
        ordered,
        builtin_findings,
        effective_actions,
        ineffective_actions,
    ))
}

fn check_one_candidate(
    tlc_cfg: &TlcConfig,
    module: &Module,
    resolved: &potoca_contracts::Resolved,
    cand: &Candidate,
    dir: &Path,
    known_unbounded: bool,
) -> (CandidateOutcome, bool) {
    let tla_inv = format!("Inv_{}", cand.name);
    let run_once = |max_calls: Option<u32>, subdir: &str| -> Result<tlc::Run, String> {
        let model = codegen::generate(
            module,
            resolved,
            codegen::Options {
                track_changes: false,
                max_calls,
            },
        )
        .map_err(|e| e.to_string())?;
        let cfg = model.cfg(&[tla_inv.as_str()]);
        tlc::run(
            tlc_cfg,
            &dir.join(subdir),
            &model.module_name,
            &model.tla,
            &cfg,
        )
        .map_err(|e| e.to_string())
    };

    if known_unbounded && resolved.max_calls.is_none() {
        return (
            bounded_fallback(
                run_once,
                module,
                resolved,
                cand,
                "unbounded state space did not terminate",
            ),
            true,
        );
    }

    match run_once(resolved.max_calls, "unbounded") {
        Ok(run) => match run.outcome {
            Outcome::NoError => {
                let (verdict, status, detail) = if let Some(mc) = resolved.max_calls {
                    (
                        CandidateVerdict::ConfirmedBounded,
                        Status::BoundedVerified,
                        format!(
                            "confirmed by TLC up to {mc} calls ({} distinct states)",
                            run.stats.distinct.unwrap_or(0)
                        ),
                    )
                } else {
                    (
                        CandidateVerdict::Confirmed,
                        Status::ModelChecked,
                        format!(
                            "confirmed exhaustively by TLC ({} distinct states)",
                            run.stats.distinct.unwrap_or(0)
                        ),
                    )
                };
                (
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
                )
            }
            Outcome::Violated { trace, .. } => {
                let summary = summarize_trace(&trace, module, resolved.callers > 1);
                (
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
                )
            }
            Outcome::OutOfRange { message } | Outcome::Error { message }
                if resolved.max_calls.is_none() =>
            {
                // Unbounded buggy models often grow counters forever; retry once
                // with a small explicit call bound so real violations surface
                // quickly and passing checks are honestly marked BOUNDED_VERIFIED.
                (
                    bounded_fallback(run_once, module, resolved, cand, &message),
                    true,
                )
            }
            Outcome::Timeout if resolved.max_calls.is_none() => (
                bounded_fallback(
                    run_once,
                    module,
                    resolved,
                    cand,
                    "unbounded check timed out",
                ),
                true,
            ),
            Outcome::OutOfRange { message } => (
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
            ),
            Outcome::Timeout => (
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
            ),
            Outcome::Error { message } => (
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
            ),
        },
        Err(msg) => (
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
        ),
    }
}

fn bounded_fallback<F>(
    run_once: F,
    module: &Module,
    resolved: &potoca_contracts::Resolved,
    cand: &Candidate,
    unbounded_reason: &str,
) -> CandidateOutcome
where
    F: Fn(Option<u32>, &str) -> Result<tlc::Run, String>,
{
    match run_once(Some(BOUNDED_FALLBACK_CALLS), "bounded") {
        Ok(run) => match run.outcome {
            Outcome::Violated { trace, .. } => {
                let summary = summarize_trace(&trace, module, resolved.callers > 1);
                CandidateOutcome {
                    name: cand.name.clone(),
                    assert: cand.assert.clone(),
                    kind: cand.kind.into(),
                    rationale: cand.rationale.clone(),
                    verdict: CandidateVerdict::DoesNotHold,
                    status: Some(Status::Violated),
                    detail: Some("does not hold: TLC found a counterexample".into()),
                    counterexample_summary: Some(summary),
                }
            }
            Outcome::NoError => CandidateOutcome {
                name: cand.name.clone(),
                assert: cand.assert.clone(),
                kind: cand.kind.into(),
                rationale: cand.rationale.clone(),
                verdict: CandidateVerdict::ConfirmedBounded,
                status: Some(Status::BoundedVerified),
                detail: Some(format!(
                    "confirmed up to {BOUNDED_FALLBACK_CALLS} calls (unbounded check stopped: {unbounded_reason})"
                )),
                counterexample_summary: None,
            },
            _ => CandidateOutcome {
                name: cand.name.clone(),
                assert: cand.assert.clone(),
                kind: cand.kind.into(),
                rationale: cand.rationale.clone(),
                verdict: CandidateVerdict::Inconclusive,
                status: Some(Status::Inconclusive),
                detail: Some(format!(
                    "inconclusive ({unbounded_reason}; bounded retry also did not conclude)"
                )),
                counterexample_summary: None,
            },
        },
        Err(e) => CandidateOutcome {
            name: cand.name.clone(),
            assert: cand.assert.clone(),
            kind: cand.kind.into(),
            rationale: cand.rationale.clone(),
            verdict: CandidateVerdict::Inconclusive,
            status: Some(Status::Inconclusive),
            detail: Some(e),
            counterexample_summary: None,
        },
    }
}

fn check_builtins_only(
    tlc_cfg: &TlcConfig,
    module: &Module,
    resolved: &potoca_contracts::Resolved,
    dir: &Path,
) -> Vec<BuiltinFinding> {
    let mut findings = Vec::new();
    let max_calls = resolved.max_calls.or(Some(BOUNDED_FALLBACK_CALLS));
    let Ok(model) = codegen::generate(
        module,
        resolved,
        codegen::Options {
            track_changes: false,
            max_calls,
        },
    ) else {
        return findings;
    };
    let builtins: Vec<codegen::Property> = model
        .properties
        .iter()
        .filter(|p| matches!(p.kind, PropertyKind::Builtin(_)))
        .cloned()
        .collect();
    for b in builtins {
        let cfg = model.cfg(&[b.tla_name.as_str()]);
        if let Ok(run) = tlc::run(
            tlc_cfg,
            &dir.join(&b.tla_name),
            &model.module_name,
            &model.tla,
            &cfg,
        ) && let Outcome::Violated { trace, .. } = run.outcome
        {
            let summary = summarize_trace(&trace, module, resolved.callers > 1);
            findings.push(BuiltinFinding {
                name: b.tla_name,
                status: Status::Violated,
                message: "built-in safety property does not hold on the extracted model".into(),
                counterexample_summary: Some(summary),
            });
        }
    }
    findings
}

fn check_action_vacuity(
    tlc_cfg: &TlcConfig,
    module: &Module,
    resolved: &potoca_contracts::Resolved,
    workdir: &Path,
) -> (Vec<String>, Vec<String>) {
    let mut all_actions: Vec<String> = resolved.actions.iter().map(|a| a.name.clone()).collect();
    all_actions.sort();

    let max_calls = resolved.max_calls.or(Some(BOUNDED_FALLBACK_CALLS));
    let Ok(model) = codegen::generate(
        module,
        resolved,
        codegen::Options {
            track_changes: true,
            max_calls,
        },
    ) else {
        return (vec![], all_actions);
    };

    let mut remaining: Vec<&codegen::Property> = model
        .properties
        .iter()
        .filter(|p| matches!(p.kind, PropertyKind::Witness(_)))
        .collect();
    let mut effective = BTreeSet::new();
    let mut fast_cfg = tlc_cfg.clone();
    fast_cfg.timeout = Duration::from_secs(tlc_cfg.timeout.as_secs().clamp(5, 15));

    let mut run_no = 0;
    while !remaining.is_empty() && run_no < 64 {
        run_no += 1;
        let names: Vec<&str> = remaining.iter().map(|w| w.tla_name.as_str()).collect();
        let dir = workdir.join(format!("vacuity_{run_no}"));
        let Ok(run) = tlc::run(
            &fast_cfg,
            &dir,
            &model.module_name,
            &model.tla,
            &model.cfg(&names),
        ) else {
            break;
        };
        match run.outcome {
            Outcome::Violated { invariant, .. } => {
                if let Some(pos) = remaining.iter().position(|w| w.tla_name == invariant) {
                    if let PropertyKind::Witness(a) = &remaining[pos].kind {
                        effective.insert(a.clone());
                    }
                    remaining.remove(pos);
                } else {
                    break;
                }
            }
            _ => break,
        }
    }

    let eff: Vec<String> = all_actions
        .iter()
        .filter(|a| effective.contains(*a))
        .cloned()
        .collect();
    let ineff: Vec<String> = all_actions
        .iter()
        .filter(|a| !effective.contains(*a))
        .cloned()
        .collect();
    (eff, ineff)
}

fn summarize_trace(trace: &serde_json::Value, module: &Module, concurrent: bool) -> String {
    match potoca_tlaplus::trace::convert(trace, module, concurrent) {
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
    let _ = writeln!(out, "  package: {}", base.target.package);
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
            ActionSpec::Full { name, params } => {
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

    if base.model.callers != 1 || base.model.max_calls.is_some() {
        let _ = writeln!(out, "model:");
        let _ = writeln!(out, "  callers: {}", base.model.callers);
        if let Some(mc) = base.model.max_calls {
            let _ = writeln!(out, "  max_calls: {mc}");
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
            let _ = writeln!(
                out,
                "# BUILT-IN {} ({}): {}",
                bf.name, bf.status, bf.message
            );
            if let Some(cx) = &bf.counterexample_summary {
                let _ = writeln!(out, "#   counterexample: {cx}");
            }
        }
        for c in &non_confirmed {
            let label = match c.verdict {
                CandidateVerdict::DoesNotHold => "DOES NOT HOLD",
                CandidateVerdict::Vacuous => "VACUOUS",
                CandidateVerdict::Inconclusive => "INCONCLUSIVE",
                CandidateVerdict::Unchecked => "UNCHECKED",
                _ => "NOTE",
            };
            let _ = writeln!(out, "# {label}: {}  ({})", c.name, c.assert);
            if let Some(d) = &c.detail {
                let _ = writeln!(out, "#   detail: {d}");
            }
            if let Some(cx) = &c.counterexample_summary {
                let _ = writeln!(out, "#   counterexample: {cx}");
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
            let _ = writeln!(out, "# NOTE: {n}");
        }
    }

    out
}

fn format_literal(l: &Literal) -> String {
    match l {
        Literal::Bool(b) => b.to_string(),
        Literal::Int(i) => i.to_string(),
        Literal::UInt(u) => u.to_string(),
        Literal::List(items) => {
            let inner: Vec<String> = items.iter().map(format_literal).collect();
            format!("[{}]", inner.join(", "))
        }
    }
}

fn yaml_quote(s: &str) -> String {
    let escaped = s.replace('\\', "\\\\").replace('"', "\\\"");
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
        for d in report.diagnostics.iter().filter(|d| d.severity != "note") {
            let loc = d
                .location
                .as_ref()
                .map(|l| format!("{}:{}: ", l.file, l.line))
                .unwrap_or_default();
            let _ = writeln!(out, "  {} {loc}{}", d.severity, d.message);
        }
        return out;
    }

    let mut confirmed = 0usize;
    let mut does_not_hold = 0usize;
    let mut vacuous = 0usize;
    let mut inconclusive = 0usize;

    for bf in &report.builtin_findings {
        let _ = writeln!(
            out,
            "  {:<18} {}  ({})",
            "DOES NOT HOLD", bf.name, bf.message
        );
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
            CandidateVerdict::Inconclusive => {
                inconclusive += 1;
                "INCONCLUSIVE"
            }
            CandidateVerdict::Unchecked => "UNCHECKED",
        };
        let _ = writeln!(out, "  {:<18} {}  {}", tag, c.name, st.dim(&c.assert));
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
    fn draft_path_protection_refuses_contracts_dir_and_existing_files() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = Project {
            root: tmp.path().to_path_buf(),
            config: crate::config::Config::default(),
        };
        // Refuses .proof.yaml extension anywhere.
        assert!(
            validate_draft_output_path(&proj, &tmp.path().join(".potoca/suggestions/a.proof.yaml"))
                .is_err()
        );
        // Refuses inside .potoca/contracts/.
        assert!(
            validate_draft_output_path(&proj, &tmp.path().join(".potoca/contracts/a.draft.yaml"))
                .is_err()
        );
        // Accepts new .draft.yaml in .potoca/suggestions/.
        let ok_path = tmp.path().join(".potoca/suggestions/a.draft.yaml");
        assert!(validate_draft_output_path(&proj, &ok_path).is_ok());

        // Refuses overwriting an existing file.
        write_draft_exclusively(&ok_path, "draft: true\n").unwrap();
        assert!(validate_draft_output_path(&proj, &ok_path).is_err());
        assert!(write_draft_exclusively(&ok_path, "draft: true\n").is_err());
    }
}
