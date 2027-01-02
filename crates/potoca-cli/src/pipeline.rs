//! Verification of one contract, end to end.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use potoca_contracts::{ContractFile, Resolved, expr};
use potoca_core::{
    ContractResult, Counterexample, Diagnostic, Exploration, PropertyResult, RESULT_FORMAT_VERSION,
    Replay, SourceLocation, Status, Subject,
};
use potoca_go::Frontend;
use potoca_ir::{FieldKind, Module, Severity, Type, Value};
use potoca_tlaplus::codegen::Witness;
use potoca_tlaplus::tlc::{self, Outcome, TlcConfig};
use potoca_tlaplus::{PropertyKind, codegen};
use sha2::{Digest, Sha256};

use crate::config::Project;
use crate::output::ModelDir;
use crate::{conformance, replay};

pub const BACKEND: &str = "tlc";

/// Everything a verification run needs.
pub struct Env {
    pub project: Project,
    pub frontend: Result<Frontend, String>,
    pub tlc: Result<TlcConfig, String>,
    pub tlc_fingerprint: String,
    pub allow_exec: bool,
    pub trust_project_tools: bool,
    pub rust_frontend: Result<PathBuf, String>,
    pub conformance: bool,
    pub vacuity: bool,
}

/// A contract loaded and checked against its code.
pub struct Prepared {
    pub rel: String,
    pub text: String,
    pub parsed: ContractFile,
    pub module: Module,
    pub resolved: Resolved,
}

pub enum PrepareError {
    /// The contract or code could not be loaded: a finished (ERROR or
    /// UNSUPPORTED) result.
    Result(Box<ContractResult>),
}

fn loc(span: &potoca_ir::Span) -> Option<SourceLocation> {
    (!span.file.is_empty()).then(|| SourceLocation {
        file: span.file.clone(),
        line: span.line,
        column: span.column,
    })
}

pub fn module_diagnostics(m: &Module, actions: &[String]) -> Vec<Diagnostic> {
    m.diagnostics
        .iter()
        .filter(|d| d.procedure.as_ref().is_none_or(|p| actions.contains(p)))
        .map(|d| Diagnostic {
            code: d.code.clone(),
            severity: match d.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
                Severity::Note => "note",
            }
            .into(),
            message: d.message.clone(),
            location: loc(&d.span),
        })
        .collect()
}

/// Reads whose place in the evaluation order matters when calls overlap.
pub fn unordered_reads(m: &Module, actions: &[String]) -> Vec<Diagnostic> {
    m.procedures
        .iter()
        .filter(|p| actions.contains(&p.name))
        .flat_map(|p| &p.unordered_reads)
        .map(|r| Diagnostic {
            code: "go.unsupported.evaluation-order".into(),
            severity: "error".into(),
            message: r.message.clone(),
            location: loc(&r.span),
        })
        .collect()
}

pub fn contract_hash(text: &str) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(text.as_bytes())))
}

/// Everything a result depends on. Two files with the same text are two
/// contracts.
pub fn result_key(rel: &str, text: &str, source_hash: &str, tlc_fp: &str) -> String {
    let mut h = Sha256::new();
    h.update(rel.as_bytes());
    h.update([0]);
    h.update(env!("CARGO_PKG_VERSION").as_bytes());
    h.update([0]);
    h.update(text.as_bytes());
    h.update([0]);
    h.update(source_hash.as_bytes());
    h.update([0]);
    h.update(tlc_fp.as_bytes());
    hex::encode(h.finalize())
}

/// A short name for people. It is too short to tell apart inputs that someone
/// chose to have the same id: compare keys for that.
pub fn result_id(rel: &str, text: &str, source_hash: &str, tlc_fp: &str) -> String {
    id_of(&result_key(rel, text, source_hash, tlc_fp))
}

pub fn id_of(key: &str) -> String {
    format!("r-{}", &key[..12])
}

pub fn reproduce_cmd(id: &str) -> String {
    format!("potoca reproduce {id}")
}

fn bare_result(
    rel: &str,
    name: &str,
    target: &str,
    id: String,
    status: Status,
    message: String,
    diags: Vec<Diagnostic>,
) -> ContractResult {
    ContractResult {
        format_version: RESULT_FORMAT_VERSION,
        reproduce: reproduce_cmd(&id),
        id,
        contract: name.into(),
        contract_file: rel.into(),
        target: target.into(),
        backend: BACKEND.into(),
        backend_version: None,
        status,
        properties: vec![PropertyResult {
            name: "contract".into(),
            origin: "builtin".into(),
            status,
            subject: Subject::ExtractedModel,
            expression: None,
            message: Some(message),
            counterexample: None,
            replay: None,
            location: None,
        }],
        exploration: Exploration::default(),
        assumptions: vec![],
        diagnostics: diags,
        inputs: BTreeMap::new(),
        invalid_contract: false,
    }
}

/// The text of a contract, which belongs to the analysed repository.
pub fn read_contract(file: &Path) -> Result<String, String> {
    potoca_core::files::read_text(file, potoca_contracts::MAX_FILE)
        .map_err(|e| format!("cannot read {}: {e}", file.display()))
}

/// Load a contract, extract its target and resolve every reference.
pub fn prepare(env: &Env, file: &Path) -> Result<Prepared, PrepareError> {
    let rel = env.project.relative(file);
    let fail =
        |status: Status, name: &str, target: &str, message: String, diags: Vec<Diagnostic>| {
            let id = result_id(&rel, &message, "", &env.tlc_fingerprint);
            Box::new(bare_result(&rel, name, target, id, status, message, diags))
        };
    let invalid = |name: &str, target: &str, message: String, diags: Vec<Diagnostic>| {
        let mut r = fail(Status::Error, name, target, message, diags);
        r.invalid_contract = true;
        PrepareError::Result(r)
    };
    let fail = |status: Status, name: &str, target: &str, message: String| {
        PrepareError::Result(fail(status, name, target, message, vec![]))
    };
    let default_name = potoca_contracts::default_name(&rel);
    let text = read_contract(file).map_err(|e| invalid(&default_name, "", e, vec![]))?;
    let parsed = potoca_contracts::parse(&rel, &text)
        .map_err(|e| invalid(&default_name, "", e.to_string(), vec![]))?;
    let name = parsed.name.clone().unwrap_or(default_name);
    let target = format!(
        "{}.{} ({})",
        parsed.target.package, parsed.target.type_name, parsed.target.language
    );
    if parsed.target.language != "go" && parsed.target.language != "rust" {
        return Err(fail(
            Status::Unsupported,
            &name,
            &target,
            format!(
                "language `{}` has no frontend yet (supported: go, rust)",
                parsed.target.language
            ),
        ));
    }
    if parsed.target.language != "rust" {
        let root = &env.project.root;
        crate::discover::from_root(root, root, &parsed.target.package)
            .map_err(|e| invalid(&name, &target, e, vec![]))?;
    }
    let actions: Vec<String> = parsed
        .actions
        .iter()
        .map(|a| a.name().to_string())
        .collect();
    let module = if parsed.target.language == "rust" {
        extract_rust(env, &parsed, &actions).map_err(|e| fail(Status::Error, &name, &target, e))?
    } else {
        let frontend = env
            .frontend
            .as_ref()
            .map_err(|e| fail(Status::Error, &name, &target, e.clone()))?;
        frontend
            .extract(
                &env.project.root,
                &parsed.target.package,
                &parsed.target.type_name,
                &actions,
                None,
            )
            .map_err(|e| match e {
                potoca_go::GoError::Target(why) => invalid(&name, &target, why, vec![]),
                e => fail(Status::Error, &name, &target, e.to_string()),
            })?
    };
    let diags = module_diagnostics(&module, &actions);
    let unsupported: Vec<String> = module
        .procedures
        .iter()
        .filter(|p| actions.contains(&p.name) && !p.supported)
        .map(|p| p.name.clone())
        .collect();
    if !unsupported.is_empty() {
        let id = result_id(&rel, &text, &module.source_hash, &env.tlc_fingerprint);
        let msg = format!(
            "action(s) {} use constructs outside the supported subset; nothing was verified (see diagnostics)",
            unsupported.join(", ")
        );
        return Err(PrepareError::Result(Box::new(bare_result(
            &rel,
            &name,
            &target,
            id,
            Status::Unsupported,
            msg,
            diags,
        ))));
    }
    let mut resolved = potoca_contracts::resolve(&rel, &parsed, &module).map_err(|e| {
        let msg = match &e {
            potoca_contracts::ContractError::Expression {
                source_text,
                span,
                message,
                ..
            } => format!(
                "{e}\n    {source_text}\n    {}{} {message}",
                " ".repeat(span.0),
                "^".repeat((span.1 - span.0).max(1))
            ),
            _ => e.to_string(),
        };
        invalid(&name, &target, msg, diags.clone())
    })?;
    if parsed.target.language == "rust" {
        apply_rust_enum_defaults(&parsed, &module, &mut resolved);
        check_rust_enum_initials(&parsed, &module, &resolved)
            .map_err(|e| invalid(&name, &target, e, diags.clone()))?;
        check_rust_default_initials(&parsed, &module)
            .map_err(|e| invalid(&name, &target, e, diags.clone()))?;
        if module
            .diagnostics
            .iter()
            .any(|d| d.code == "rust.ambiguous.enum")
        {
            return Err(invalid(
                &name,
                &target,
                "two state enums share a short name; the model cannot tell them apart".into(),
                diags.clone(),
            ));
        }
        warn_hand_written_default(&parsed, &module, &mut resolved);
    }
    if resolved.callers > 1 {
        let unordered = unordered_reads(&module, &actions);
        if !unordered.is_empty() {
            let id = result_id(&rel, &text, &module.source_hash, &env.tlc_fingerprint);
            let msg = "with several callers, the result depends on an evaluation order that Go does not specify; nothing was verified (see diagnostics)".to_string();
            let diags = diags.into_iter().chain(unordered).collect();
            return Err(PrepareError::Result(Box::new(bare_result(
                &rel,
                &name,
                &target,
                id,
                Status::Unsupported,
                msg,
                diags,
            ))));
        }
    }
    Ok(Prepared {
        rel,
        text,
        parsed,
        module,
        resolved,
    })
}

fn describe_domain(d: &potoca_contracts::Domain) -> String {
    let vals: Vec<String> = d.values.iter().map(|v| v.to_string()).collect();
    let mut s = if vals.len() > 6 {
        format!(
            "{{{}, …, {}}} ({} values)",
            vals[0],
            vals[vals.len() - 1],
            vals.len()
        )
    } else {
        format!("{{{}}}", vals.join(", "))
    };
    if let Some(c) = &d.clock {
        s.push_str(&format!(" on monotonic clock `{c}`"));
    }
    s
}

fn check_rust_enum_initials(
    parsed: &ContractFile,
    module: &Module,
    resolved: &Resolved,
) -> Result<(), String> {
    for field in &module.state.fields {
        let FieldKind::Data {
            ty: Type::Int {
                name: Some(enum_name),
                ..
            },
        } = &field.kind
        else {
            continue;
        };
        let mut valid = Vec::new();
        for constant in &module.constants {
            if constant.name.starts_with(&format!("{enum_name}::"))
                && let Value::Int(v) = constant.value
                && !valid.contains(&v)
            {
                valid.push(v);
            }
        }
        if valid.is_empty() {
            continue;
        }
        let Some(Value::Int(v)) = resolved.initial.get(&field.name) else {
            continue;
        };
        if valid.contains(v) {
            continue;
        }
        if parsed.initial.contains_key(&field.name) {
            return Err(format!(
                "initial.{}: {v} is not a discriminant of {enum_name}; write a variant name such as {enum_name}::Variant or a declared discriminant",
                field.name
            ));
        }
        return Err(format!(
            "initial.{} is required: {enum_name} has no zero discriminant, and the model does not invent one",
            field.name
        ));
    }
    Ok(())
}

fn check_rust_default_initials(parsed: &ContractFile, module: &Module) -> Result<(), String> {
    let required: Vec<&potoca_ir::Diagnostic> = module
        .diagnostics
        .iter()
        .filter(|d| d.code == "rust.default.requires_initial")
        .collect();
    if required.is_empty() {
        return Ok(());
    }
    for field in &module.state.fields {
        if parsed.initial.contains_key(&field.name) {
            continue;
        }
        let FieldKind::Data {
            ty: Type::Int {
                name: Some(enum_name),
                ..
            },
        } = &field.kind
        else {
            continue;
        };
        let named = required.iter().any(|diagnostic| {
            if diagnostic.procedure.as_deref() == Some(enum_name.as_str()) {
                return true;
            }
            diagnostic.message.starts_with(&format!("{enum_name} "))
        });
        if named {
            return Err(format!(
                "initial.{} is required: {enum_name} has a Default that is not a single constant",
                field.name
            ));
        }
    }
    Ok(())
}

fn warn_hand_written_default(parsed: &ContractFile, module: &Module, resolved: &mut Resolved) {
    let custom = module
        .diagnostics
        .iter()
        .any(|d| d.code == "rust.default.handwritten");
    if !custom {
        return;
    }
    let omitted: Vec<&str> = module
        .state
        .fields
        .iter()
        .filter(|f| matches!(f.kind, FieldKind::Data { .. }))
        .filter(|f| !parsed.initial.contains_key(&f.name))
        .map(|f| f.name.as_str())
        .collect();
    if omitted.is_empty() {
        return;
    }
    resolved.assumptions.push(format!(
        "The model does not start from Default::default(); omitted fields start at zero: {}.",
        omitted.join(", ")
    ));
}

fn apply_rust_enum_defaults(parsed: &ContractFile, module: &Module, resolved: &mut Resolved) {
    for field in &module.state.fields {
        if parsed.initial.contains_key(&field.name) {
            continue;
        }
        let FieldKind::Data {
            ty: Type::Int {
                name: Some(enum_name),
                ..
            },
        } = &field.kind
        else {
            continue;
        };
        let key = format!("default::{enum_name}");
        let Some(constant) = module.constants.iter().find(|c| c.name == key) else {
            continue;
        };
        if let Value::Int(_) = constant.value {
            resolved
                .initial
                .insert(field.name.clone(), constant.value.clone());
        }
    }
}

fn extract_rust(env: &Env, parsed: &ContractFile, actions: &[String]) -> Result<Module, String> {
    let binary = env.rust_frontend.clone()?;
    let profile = env.project.config.rust.profile.clone();
    if profile != "debug" && profile != "release" {
        return Err(format!(
            "rust.profile must be debug or release, not `{profile}`"
        ));
    }
    let fe = potoca_rust::Frontend::new(
        binary,
        Duration::from_secs(env.project.config.rust.timeout_seconds),
        profile,
        env.allow_exec,
        env.trust_project_tools,
    );
    fe.extract(
        &env.project.root,
        &parsed.target.package,
        &parsed.target.type_name,
        actions,
    )
    .map_err(|e| e.to_string())
}

pub fn assumptions(p: &Prepared) -> Vec<String> {
    let r = &p.resolved;
    let rust = p.parsed.target.language == "rust";
    let mut a = vec![if rust {
        format!(
            "Verdicts are about a model extracted from {}.{} by the Rust frontend (IR protocol v{}); they carry over to the implementation for the supported Rust subset (docs/rust-subset.md).",
            p.module.package, p.module.state.name, p.module.protocol_version
        )
    } else {
        format!(
            "Verdicts are about a model extracted from {}.{} by the Go frontend (IR protocol v{}); they carry over to the implementation for the supported Go subset (docs/go-subset.md).",
            p.module.package, p.module.state.name, p.module.protocol_version
        )
    }];
    if r.callers == 1 {
        let unit = if rust { "thread" } else { "goroutine" };
        a.push(format!(
            "Calls never overlap: the value is used by one {unit} at a time (or guarded by the caller). Concurrency was not explored; set model.callers to explore it."
        ));
    } else {
        let race = if rust {
            "weak-memory reorderings of racy Rust code are not modelled"
        } else {
            "weak-memory reorderings of racy Go code are not modelled"
        };
        a.push(format!(
            "Up to {} concurrent callers. Every field read, field write, lock and unlock is a separate atomic step; interleavings are sequentially consistent ({race}).",
            r.callers
        ));
    }
    let mut doms = Vec::new();
    for act in &r.actions {
        if act.params.is_empty() {
            doms.push(format!("{}()", act.name));
        } else {
            let ps: Vec<String> = act
                .params
                .iter()
                .map(|(n, d)| format!("{n} ∈ {}", describe_domain(d)))
                .collect();
            doms.push(format!("{}({})", act.name, ps.join(", ")));
        }
    }
    a.push(format!(
        "Clients call only these actions, with these arguments: {}.",
        doms.join("; ")
    ));
    for act in &r.actions {
        if let Some((source, _)) = &act.requires {
            a.push(format!(
                "Clients call {} only when `{source}` holds: other calls were not checked.",
                act.name
            ));
        }
    }
    let waits = |i: &potoca_ir::InstrKind| matches!(i, potoca_ir::InstrKind::GroupWait { .. });
    if r.callers > 1
        && r.actions
            .iter()
            .filter_map(|act| p.module.procedure(&act.name))
            .any(|proc| proc.instrs().any(waits))
    {
        a.push("A call that waits for a wait group without holding a mutex is not reported as a deadlock: another client is assumed to end the wait.".into());
    }
    let init: Vec<String> = r.initial.iter().map(|(k, v)| format!("{k}={v}")).collect();
    a.push(format!("Initial state: {}.", init.join(", ")));
    match r.max_calls {
        Some(n) => a.push(format!(
            "Exploration is bounded to {n} calls in total: longer behaviours were not checked."
        )),
        None => a.push(
            "Exploration is exhaustive over every reachable state of the model (no call bound)."
                .into(),
        ),
    }
    if let Some(k) = r.clock.filter(|_| stops_clock(p)) {
        let short = potoca_contracts::clock::short;
        a.retain(|a| !a.starts_with("Exploration is exhaustive"));
        a.push(format!(
            "time.Now never goes back. It starts at `start`, moves in whole steps of {}, can move between any two readings, and stops at start+{}: other instants, and what happens later, were not checked.",
            short(k.step),
            short(k.until)
        ));
    }
    if races_unchecked(r) {
        a.push("Data races were not checked: the contract sets checks.no_data_race to false. If the code has one, Go may do more than the interleavings explored.".into());
    }
    a.push("Contract invariants are checked between calls (no call in progress) and before any crash; built-in properties are checked in every state.".into());
    if rust {
        a.push(
            "Integers follow Rust's fixed-width semantics for the profile named below; a value outside TLC's 32-bit range stops the run with an INCONCLUSIVE verdict.".into(),
        );
        let profile = p
            .module
            .diagnostics
            .iter()
            .find(|d| d.code == "rust.assumption.profile")
            .map(|d| d.message.clone())
            .unwrap_or_else(|| "debug".into());
        let overflow = if profile.contains("overflow-checks=on") {
            "overflow-checks are on, so plain +, - and * panic on overflow; that panic is NoPanic and the overflow is also NoOverflow"
        } else if profile.contains("overflow-checks=off") {
            "overflow-checks are off, so plain +, - and * wrap; that overflow is NoOverflow"
        } else {
            "the effective overflow-checks flag was not recorded"
        };
        a.push(format!(
            "Assumed Rust profile: {profile}. {overflow}. Division by zero and out-of-range indexes panic. Only wrapping_* is exempt from NoOverflow."
        ));
    } else {
        a.push("Integers follow Go's fixed-width semantics; a value outside TLC's 32-bit range stops the run with an INCONCLUSIVE verdict.".into());
        if r.actions.iter().any(|act| {
            p.module
                .procedure(&act.name)
                .is_some_and(|pr| pr.defers_effects)
        }) {
            a.push("A panic stops the model at once. Deferred calls that Go would still run while the panic unwinds are not explored.".into());
        }
    }
    for d in &p.module.diagnostics {
        if d.code == "rust.assumption.profile" {
            continue;
        }
        if d.code.starts_with("go.assumption") || d.code.starts_with("rust.assumption") {
            a.push(d.message.clone());
        }
    }
    for extra in &r.assumptions {
        a.push(format!("Stated by the contract: {extra}"));
    }
    a
}

/// Values of interesting sub-terms of a violated invariant in the final state.
fn evaluate_terms(
    e: &expr::Expr,
    st: &BTreeMap<String, potoca_ir::Value>,
) -> Vec<(String, String)> {
    let mut terms = Vec::new();
    expr::interesting_terms(e, &mut terms);
    let mut out = Vec::new();
    for t in terms.iter().filter(|t| !expr::has_free_vars(t)) {
        if let Ok(v) = expr::eval(t, st) {
            out.push((expr::pretty(t), v.to_string()));
        }
    }
    out
}

/// The state in which a postcondition was evaluated at the end of a trace.
fn returned_state(
    cx: &Counterexample,
    e: &expr::Expr,
    m: &Module,
) -> Option<BTreeMap<String, potoca_ir::Value>> {
    let last = cx.steps.last()?;
    let call = cx
        .steps
        .iter()
        .rfind(|s| s.event == "call" && s.caller == last.caller)?;
    let proc = m.procedure(&last.action)?;
    let state = |s: &potoca_core::TraceState| potoca_go::harness::parse_state(&s.fields, m);
    let args = proc.params.iter().map(|p| {
        let v = replay::text_value(call.args.get(&p.name)?, &p.ty, m)?;
        Some((p.name.clone(), v))
    });
    let results = proc.results.iter().zip(last.returned.as_ref()?);
    let facts = expr::CallFacts {
        args: args.collect::<Option<_>>()?,
        before: &state(&call.state)?,
        after: &state(&last.state)?,
        results: results
            .map(|(ty, v)| replay::text_value(v, ty, m))
            .collect::<Option<_>>()?,
    };
    Some(expr::after_call(e, &facts))
}

/// Parse the rendered final state of a trace back into IR values.
fn trace_state_values(
    cx: &Counterexample,
    m: &Module,
) -> Option<BTreeMap<String, potoca_ir::Value>> {
    let last = cx.steps.last().map(|s| &s.state).unwrap_or(&cx.initial);
    if m.language == "rust" {
        potoca_rust::harness::parse_state(&last.fields, m)
    } else {
        potoca_go::harness::parse_state(&last.fields, m)
    }
}

/// Calls overlap and the contract turned the race check off.
fn races_unchecked(r: &Resolved) -> bool {
    r.callers > 1 && !r.checks.no_data_race
}

struct TlcSummary {
    version: Option<String>,
    exploration: Exploration,
    notes: Vec<String>,
    /// Calls explored once a violation had been found.
    auto_bound: Option<u32>,
}

/// Run TLC repeatedly: each run reports the first violated property, which is
/// then removed so the remaining properties are still checked.
fn check_properties(
    env: &Env,
    tlc_cfg: &TlcConfig,
    p: &Prepared,
    model: &codegen::GeneratedModel,
    workdir: &Path,
    results: &mut Vec<PropertyResult>,
    summary: &mut TlcSummary,
) {
    let _ = env;
    let r = &p.resolved;
    let unchecked = races_unchecked(r);
    let mut success = if r.max_calls.is_some() || unchecked || stops_clock(p) {
        Status::BoundedVerified
    } else {
        Status::ModelChecked
    };
    let mut remaining: Vec<codegen::Property> = model
        .properties
        .iter()
        .filter(|x| !matches!(x.kind, PropertyKind::Witness(_)))
        .cloned()
        .collect();
    let mut current = model.clone();
    let mut run_no = 0;
    let mut pruned: Vec<String> = Vec::new();
    let mut pruned_labels: Vec<String> = Vec::new();
    let mut longest_trace = 0usize;
    let mut auto_bound: Option<u32> = None;
    let mut raced = false;
    while !remaining.is_empty() {
        run_no += 1;
        // With concurrent callers, buggy code can diverge without ever
        // returning to a quiescent state, so pruning at quiescent states may
        // not terminate. Re-runs after a violation are then bounded.
        if (!pruned.is_empty() || raced)
            && r.callers > 1
            && r.max_calls.is_none()
            && auto_bound.is_none()
        {
            let bound = ((longest_trace * 2).max(6)) as u32;
            if let Ok(m) = codegen::generate(
                &p.module,
                r,
                codegen::Options {
                    track_changes: false,
                    max_calls: Some(bound),
                },
            ) {
                current = m;
                auto_bound = Some(bound);
                summary.auto_bound = auto_bound;
                summary.exploration.max_calls = auto_bound;
                success = Status::BoundedVerified;
            }
        }
        let model = &current;
        let names: Vec<&str> = remaining.iter().map(|x| x.tla_name.as_str()).collect();
        let prune: Vec<&str> = pruned.iter().map(String::as_str).collect();
        let cfg = model.cfg_pruned(&names, &prune);
        let cut = summary.exploration.max_len;
        let conditional = (!pruned_labels.is_empty() || raced || unchecked || cut.is_some()).then(|| {
            let mut parts = Vec::new();
            if let Some(n) = cut {
                parts.push(format!(
                    "some behaviours need a slice or map longer than model.max_len = {n} and were explored only up to that point"
                ));
            }
            if !pruned_labels.is_empty() {
                let mut m = format!(
                    "checked on every behaviour up to the point where it first violates {}",
                    pruned_labels.join(", ")
                );
                if let Some(b) = auto_bound {
                    m.push_str(&format!("; bounded to {b} calls in total"));
                }
                parts.push(m);
            }
            if raced {
                let lang = if p.parsed.target.language == "rust" {
                    "Rust"
                } else {
                    "Go"
                };
                parts.push(format!(
                    "the code has a data race, so this covers sequentially consistent interleavings only; {lang} may produce other results"
                ));
            }
            if unchecked {
                parts.push(
                    "data races were not checked (checks.no_data_race is false), so this covers sequentially consistent interleavings only".to_string(),
                );
            }
            format!("conditional: {}", parts.join("; "))
        });
        let dir = workdir.join(format!("run{run_no}"));
        let run = match tlc::run(tlc_cfg, &dir, &model.module_name, &model.tla, &cfg) {
            Ok(run) => run,
            Err(e) => {
                for prop in remaining.drain(..) {
                    results.push(prop_result(
                        p,
                        &prop,
                        Status::Error,
                        Some(e.to_string()),
                        None,
                    ));
                }
                break;
            }
        };
        summary.version = run.version.clone().or(summary.version.take());
        let ex = &mut summary.exploration;
        ex.duration_ms += run.elapsed.as_millis();
        if run_no == 1 || run.stats.distinct > ex.distinct_states {
            ex.states_generated = run.stats.generated.or(ex.states_generated);
            ex.distinct_states = run.stats.distinct.or(ex.distinct_states);
            ex.depth = run.stats.depth.or(ex.depth);
        }
        if let Some(fp) = &run.stats.fingerprint_collision
            && !summary.notes.iter().any(|n| n.contains("fingerprint"))
        {
            summary.notes.push(format!(
                "TLC fingerprint collision probability (optimistic estimate): {fp}"
            ));
        }
        if !run.sandboxed && !summary.notes.iter().any(|n| n.contains("sandbox")) {
            summary.notes.push(
                "TLC ran without the network sandbox (unshare unavailable or disabled).".into(),
            );
        }
        match run.outcome {
            Outcome::NoError if !pruned.is_empty() && run.stats.distinct == Some(0) => {
                // Every initial state was pruned: nothing was checked.
                let msg = format!(
                    "nothing left to check: every initial state already violates {}",
                    pruned_labels.join(", ")
                );
                for prop in remaining.drain(..) {
                    results.push(prop_result(
                        p,
                        &prop,
                        Status::Inconclusive,
                        Some(msg.clone()),
                        None,
                    ));
                }
            }
            Outcome::NoError => {
                for prop in remaining.drain(..) {
                    results.push(prop_result(p, &prop, success, conditional.clone(), None));
                }
            }
            Outcome::Violated { invariant, .. }
                if (remaining.iter())
                    .any(|x| x.kind == PropertyKind::Bound && x.tla_name == invariant) =>
            {
                // Not a defect: behaviours that need longer slices were cut,
                // so nothing below is exhaustive.
                remaining.retain(|x| x.tla_name != invariant);
                summary.exploration.max_len = r.max_len;
                success = Status::BoundedVerified;
            }
            Outcome::Violated { invariant, trace } => {
                let Some(idx) = remaining.iter().position(|x| x.tla_name == invariant) else {
                    for prop in remaining.drain(..) {
                        results.push(prop_result(
                            p,
                            &prop,
                            Status::Error,
                            Some(format!("TLC reported unknown invariant {invariant}")),
                            None,
                        ));
                    }
                    break;
                };
                let prop = remaining.remove(idx);
                let prop = &prop;
                // A race is a fact about the schedule, not a bad state: keep
                // exploring racy behaviours so their consequences show up.
                if prop.tla_name == "NoDataRace" {
                    raced = true;
                    // What the language does beyond those interleavings is unknown.
                    success = Status::BoundedVerified;
                } else {
                    pruned.push(prop.tla_name.clone());
                    pruned_labels.push(match &prop.kind {
                        PropertyKind::Contract(n) | PropertyKind::Ensures(n) => n.clone(),
                        _ => prop.tla_name.clone(),
                    });
                }
                let cx = potoca_tlaplus::trace::convert(
                    &trace,
                    &p.module,
                    r.callers > 1,
                    potoca_contracts::clock::unit(&p.module, r),
                );
                match cx {
                    Ok(mut cx) => {
                        longest_trace = longest_trace.max(cx.calls().len());
                        let mut message = None;
                        if let PropertyKind::Contract(name) = &prop.kind
                            && let (Some(inv), Some(st)) = (
                                r.invariants.iter().find(|i| &i.name == name),
                                trace_state_values(&cx, &p.module),
                            )
                        {
                            cx.evaluation = evaluate_terms(&inv.expr, &st);
                        }
                        if let PropertyKind::Ensures(name) = &prop.kind
                            && let Some((a, e)) = r.ensures(name)
                        {
                            message = Some(format!("{} can return without ensuring this", a.name));
                            if let Some(st) = returned_state(&cx, &e.expr, &p.module) {
                                cx.evaluation = evaluate_terms(&e.expr, &st);
                                // Say which one a name shared with a field is.
                                let shared = |n: &str| a.params.iter().any(|(p, _)| p == n);
                                cx.evaluation.retain(|(n, _)| !shared(n));
                                for (k, v) in expr::inputs(&e.expr)
                                    .iter()
                                    .filter_map(|(k, _)| Some((k, st.get(k)?)))
                                {
                                    let name = match k.strip_prefix("param ") {
                                        Some(p) => p.to_string(),
                                        None if shared(k) => format!("self.{k}"),
                                        None => continue,
                                    };
                                    cx.evaluation.push((name, v.to_string()));
                                }
                            }
                        }
                        if let PropertyKind::Builtin(b) = &prop.kind {
                            message = Some(builtin_message(b, &cx, &p.parsed.target.language));
                        }
                        results.push(prop_result(p, prop, Status::Violated, message, Some(cx)));
                    }
                    Err(e) => results.push(prop_result(
                        p,
                        prop,
                        Status::Error,
                        Some(format!("violated, but the trace could not be read: {e}")),
                        None,
                    )),
                }
            }
            Outcome::OutOfRange { message } => {
                for prop in remaining.drain(..) {
                    results.push(prop_result(
                        p,
                        &prop,
                        Status::Inconclusive,
                        Some(message.clone()),
                        None,
                    ));
                }
            }
            Outcome::Timeout => {
                let msg = format!(
                    "TLC did not finish within {}s; set model.max_calls for a bounded check or raise backends.tlc.timeout_seconds",
                    tlc_cfg.timeout.as_secs()
                );
                for prop in remaining.drain(..) {
                    results.push(prop_result(
                        p,
                        &prop,
                        Status::Timeout,
                        Some(msg.clone()),
                        None,
                    ));
                }
            }
            Outcome::Error { message } => {
                let m = format!("{message}\n(model kept in {})", dir.display());
                for prop in remaining.drain(..) {
                    results.push(prop_result(p, &prop, Status::Error, Some(m.clone()), None));
                }
            }
        }
    }
    // It says how far the others reach; it is not a verdict of its own.
    results.retain(|x| x.name != BOUND);
}

/// The result of the property that tells whether `model.max_len` cut
/// anything. Not an identifier, so no property of a contract has this name.
const BOUND: &str = "model.max_len";

fn builtin_message(name: &str, cx: &Counterexample, language: &str) -> String {
    let last = cx.steps.last();
    match name {
        "NoPanic" => match last.and_then(|s| s.returned.as_ref()).and_then(|r| r.first()) {
            Some(m) => {
                let mut msg = format!("a call can {m}");
                for f in last.map(|s| s.call_stack.as_slice()).unwrap_or_default() {
                    msg.push_str(&format!(
                        "\n  in {}, {} at {}:{}",
                        f.function,
                        if f.deferred { "deferred" } else { "called" },
                        f.called_at.file,
                        f.called_at.line
                    ));
                }
                msg
            }
            None => "a call can panic".into(),
        },
        "NoOverflow" if language == "rust" => {
            "an integer operation overflows (the assumed Rust profile is recorded in the result assumptions)".into()
        }
        "NoOverflow" => "an integer operation overflows (Go wraps silently)".into(),
        "NoDeadlock" => "every running call is blocked on a mutex or a wait group".into(),
        "NoLockLeak" => "a call returned while still holding a mutex".into(),
        "NoDataRace" if language == "rust" => "two calls can access the same field at the same time, at least one of them writing, with no synchronisation between them (a data race: Rust does not guarantee the result)".into(),
        "NoDataRace" => "two calls can access the same field at the same time, at least one of them writing, with no synchronisation between them (a data race: Go does not guarantee the result)".into(),
        _ => name.into(),
    }
}

fn prop_result(
    p: &Prepared,
    prop: &codegen::Property,
    status: Status,
    message: Option<String>,
    cx: Option<Counterexample>,
) -> PropertyResult {
    let (name, origin, expression) = match &prop.kind {
        PropertyKind::Contract(n) => (
            n.clone(),
            "contract",
            p.resolved
                .invariants
                .iter()
                .find(|i| &i.name == n)
                .map(|i| i.source.clone()),
        ),
        PropertyKind::Ensures(n) => (
            n.clone(),
            "contract",
            p.resolved.ensures(n).map(|(_, e)| e.source.clone()),
        ),
        PropertyKind::Builtin(b) => (b.to_string(), "builtin", None),
        PropertyKind::Bound => (BOUND.to_string(), "builtin", None),
        PropertyKind::Witness(w) => (witness_name(w), "vacuity", None),
    };
    let location = match &prop.kind {
        PropertyKind::Contract(_) => None,
        _ => cx
            .as_ref()
            .and_then(|c| c.steps.last())
            .and_then(|s| s.location.clone()),
    };
    PropertyResult {
        name,
        origin: origin.into(),
        status,
        subject: Subject::ExtractedModel,
        expression,
        message,
        counterexample: cx,
        replay: None,
        location,
    }
}

/// Invariants and postconditions that hold for every value of what they
/// mention (or for none).
pub fn trivial_invariants(r: &Resolved, m: &Module) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let ensures = r.actions.iter().flat_map(|a| &a.ensures);
    for inv in r.invariants.iter().chain(ensures) {
        let inputs = expr::inputs(&inv.expr);
        let fields: Vec<String> = inputs.iter().map(|(k, _)| k.clone()).collect();
        let mut candidates: Vec<i128> = vec![-100, -2, -1, 0, 1, 2, 3, 5, 10, 100];
        collect_literals(&inv.expr, &mut candidates);
        candidates.sort();
        candidates.dedup();
        let mut domains: Vec<(String, Vec<potoca_ir::Value>)> = Vec::new();
        let mut ok = true;
        for (f, ty) in &inputs {
            let Some(field) = m.field(f) else {
                // A name of the call. Values it cannot have do no harm here.
                domains.push((
                    f.clone(),
                    match ty {
                        expr::Ty::Int => candidates
                            .iter()
                            .map(|v| potoca_ir::Value::Int(*v))
                            .collect(),
                        expr::Ty::Bool => {
                            vec![potoca_ir::Value::Bool(false), potoca_ir::Value::Bool(true)]
                        }
                        expr::Ty::Error => {
                            let ids = m.errors.iter().map(|e| Some(e.id.clone()));
                            let ids = ids.chain([None, Some("?".into())]);
                            ids.map(potoca_ir::Value::Error).collect()
                        }
                        _ => {
                            ok = false;
                            break;
                        }
                    },
                ));
                continue;
            };
            let potoca_ir::FieldKind::Data { ty } = &field.kind else {
                continue;
            };
            let vals: Vec<potoca_ir::Value> = match ty {
                potoca_ir::Type::Int { .. } => {
                    let (lo, hi) = ty.int_range().expect("int");
                    candidates
                        .iter()
                        .filter(|v| **v >= lo && **v <= hi)
                        .map(|v| potoca_ir::Value::Int(*v))
                        .collect()
                }
                potoca_ir::Type::Bool => {
                    vec![potoca_ir::Value::Bool(false), potoca_ir::Value::Bool(true)]
                }
                potoca_ir::Type::String { .. } => {
                    let mut texts = vec![String::new(), "\u{0}".into()];
                    collect_strings(&inv.expr, &mut texts);
                    texts.into_iter().map(potoca_ir::Value::String).collect()
                }
                _ => {
                    ok = false;
                    break;
                }
            };
            domains.push((f.clone(), vals));
        }
        if !ok || domains.is_empty() {
            continue;
        }
        let total = domains
            .iter()
            .try_fold(1usize, |n, (_, v)| n.checked_mul(v.len()));
        if total.is_none_or(|n| n > 200_000) {
            continue;
        }
        let (mut any_true, mut any_false) = (false, false);
        let mut idx = vec![0usize; domains.len()];
        let mut st = r.initial.clone();
        'outer: loop {
            for (k, (f, vals)) in domains.iter().enumerate() {
                st.insert(f.clone(), vals[idx[k]].clone());
            }
            match expr::eval(&inv.expr, &st) {
                Ok(expr::Val::Bool(true)) => any_true = true,
                Ok(expr::Val::Bool(false)) => any_false = true,
                _ => {}
            }
            let mut k = 0;
            loop {
                if k == idx.len() {
                    break 'outer;
                }
                idx[k] += 1;
                if idx[k] < domains[k].1.len() {
                    break;
                }
                idx[k] = 0;
                k += 1;
            }
        }
        if any_true && !any_false {
            out.push(Diagnostic {
                code: "contract.trivial-invariant".into(),
                severity: "warning".into(),
                message: format!(
                    "invariant {} holds for every sampled value of {} — it may be trivially true and check nothing",
                    inv.name,
                    fields.join(", ")
                ),
                location: None,
            });
        } else if any_false && !any_true {
            out.push(Diagnostic {
                code: "contract.unsatisfiable-invariant".into(),
                severity: "warning".into(),
                message: format!(
                    "invariant {} is false for every sampled value of {}",
                    inv.name,
                    fields.join(", ")
                ),
                location: None,
            });
        }
    }
    out
}

fn collect_literals(e: &expr::Expr, out: &mut Vec<i128>) {
    use expr::ExprKind::*;
    match &e.kind {
        Int(i) | Constant(_, potoca_ir::Value::Int(i)) => {
            out.extend([i.saturating_sub(1), *i, i.saturating_add(1)]);
        }
        Index(a, b) | Binary(_, a, b) | In(a, b) => {
            collect_literals(a, out);
            collect_literals(b, out);
        }
        Unary(_, x) | Member(x, _) | Len(x) | IsNil(x) | Old(x) => collect_literals(x, out),
        Quant { lo, hi, body, .. } => {
            collect_literals(lo, out);
            collect_literals(hi, out);
            collect_literals(body, out);
        }
        QuantKeys { map, body, .. } => {
            collect_literals(map, out);
            collect_literals(body, out);
        }
        _ => {}
    }
}

fn collect_strings(e: &expr::Expr, out: &mut Vec<String>) {
    use expr::ExprKind::*;
    match &e.kind {
        Str(s) | Constant(_, potoca_ir::Value::String(s)) => out.push(s.clone()),
        Index(a, b) | Binary(_, a, b) => {
            collect_strings(a, out);
            collect_strings(b, out);
        }
        Unary(_, x) | Member(x, _) | Len(x) | IsNil(x) | Old(x) => collect_strings(x, out),
        In(a, b) => {
            collect_strings(a, out);
            collect_strings(b, out);
        }
        Quant { body, .. } => collect_strings(body, out),
        QuantKeys { map, body, .. } => {
            collect_strings(map, out);
            collect_strings(body, out);
        }
        _ => {}
    }
}

/// Whether the actions read a clock: the model has to stop it somewhere.
fn stops_clock(p: &Prepared) -> bool {
    let actions = p.resolved.actions.iter().map(|a| a.name.as_str());
    p.module.reads_clock(actions)
}

/// Verify one prepared contract.
pub fn verify(env: &Env, p: &Prepared) -> ContractResult {
    let started = Instant::now();
    let r = &p.resolved;
    let actions: Vec<String> = r.actions.iter().map(|a| a.name.clone()).collect();
    let id = result_id(&p.rel, &p.text, &p.module.source_hash, &env.tlc_fingerprint);
    let target = format!(
        "{}.{} ({})",
        p.parsed.target.package, p.parsed.target.type_name, p.parsed.target.language
    );
    let mut diagnostics = module_diagnostics(&p.module, &actions);
    diagnostics.extend(trivial_invariants(r, &p.module));
    let mut inputs = BTreeMap::new();
    inputs.insert("contract".into(), contract_hash(&p.text));
    inputs.insert("source".into(), p.module.source_hash.clone());
    inputs.insert("tlc".into(), env.tlc_fingerprint.clone());
    inputs.insert("potoca".into(), env!("CARGO_PKG_VERSION").into());

    let mut properties = Vec::new();
    let mut summary = TlcSummary {
        version: None,
        exploration: Exploration {
            callers: r.callers,
            max_calls: r.max_calls,
            max_len: None,
            clock_until: p
                .resolved
                .clock
                .filter(|_| stops_clock(p))
                .map(|k| potoca_ir::time::show_time(k.until)),
            ..Default::default()
        },
        notes: Vec::new(),
        auto_bound: None,
    };
    // Work in a private directory so concurrent runs on the same project do
    // not collide; publish it as models/<name> at the end.
    let mut place = None;
    let setup = env.tlc.as_ref().map_err(String::clone).and_then(|tlc| {
        let dir = ModelDir::new(&env.project, &r.name)?;
        Ok((tlc, place.insert(dir).work().to_path_buf()))
    });

    match (
        &setup,
        codegen::generate(&p.module, r, codegen::Options::default()),
    ) {
        (Err(e), _) => properties.push(backend_error(e.clone())),
        (_, Err(e)) => {
            // Values TLC cannot represent leave no verdict; anything else
            // the generator refuses is outside what Potoca supports.
            let (name, status) = match e {
                codegen::GenError::OutOfRange { .. } => ("integer range", Status::Inconclusive),
                codegen::GenError::NoLengthBound(_) => ("slice length", Status::Inconclusive),
                _ => ("translation", Status::Unsupported),
            };
            properties.push(PropertyResult {
                name: name.into(),
                origin: "builtin".into(),
                status,
                subject: Subject::ExtractedModel,
                expression: None,
                message: Some(e.to_string()),
                counterexample: None,
                replay: None,
                location: None,
            });
        }
        (Ok((tlc_cfg, workdir)), Ok(model)) => {
            let _ = std::fs::write(
                workdir.join(format!("{}.tla", model.module_name)),
                &model.tla,
            );
            let all: Vec<&str> = model
                .properties
                .iter()
                .map(|x| x.tla_name.as_str())
                .collect();
            let _ = std::fs::write(
                workdir.join(format!("{}.cfg", model.module_name)),
                model.cfg(&all),
            );
            check_properties(
                env,
                tlc_cfg,
                p,
                &model,
                workdir,
                &mut properties,
                &mut summary,
            );

            // Vacuity guards against false confidence, so it only matters when
            // every property holds.
            let all_hold = properties.iter().all(|x| x.status.is_success());
            if env.vacuity && r.checks.vacuity && all_hold {
                vacuity(tlc_cfg, p, workdir, &mut properties, &mut summary);
            }
        }
    }

    // Replay counterexamples on the implementation.
    if env.allow_exec {
        for prop in properties.iter_mut() {
            if prop.status == Status::Violated
                && let Some(cx) = &prop.counterexample
            {
                let rep = replay::replay(env, p, &prop.name, cx);
                if matches!(rep, Replay::Confirmed { .. }) {
                    prop.subject = Subject::Implementation;
                }
                prop.replay = Some(rep);
            }
        }
        if env.conformance {
            let exploration = &summary.exploration;
            let checked = conformance::run(env, p, &properties, exploration);
            properties.push(checked);
        }
    } else {
        for prop in properties.iter_mut() {
            if prop.status == Status::Violated {
                prop.replay = Some(Replay::NotRun {
                    reason:
                        "project code runs only on request: pass --exec, or run `potoca reproduce`"
                            .into(),
                });
            }
        }
    }

    match place.map(ModelDir::publish) {
        Some(Ok((from, to))) => {
            // Messages written during the run name the private directory.
            let (from, to) = (from.display().to_string(), to.display().to_string());
            let messages = properties.iter_mut().filter_map(|x| x.message.as_mut());
            for m in messages.chain(&mut summary.notes) {
                *m = m.replace(&from, &to);
            }
        }
        Some(Err(e)) => properties.push(backend_error(e)),
        None => {}
    }

    let mut assumptions = assumptions(p);
    if let Some(n) = summary.auto_bound {
        assumptions.retain(|a| !a.starts_with("Exploration is exhaustive"));
        assumptions.push(format!(
            "Exploration is exhaustive up to the first violation; properties checked after it were bounded to {n} calls in total."
        ));
    }
    if let Some(n) = summary.exploration.max_len {
        assumptions.retain(|a| !a.starts_with("Exploration is exhaustive"));
        assumptions.push(format!(
            "Exploration is bounded to slices and maps of {n} elements: behaviours that need longer ones were not checked past that point."
        ));
    }
    assumptions.extend(summary.notes);
    summary.exploration.duration_ms = started.elapsed().as_millis();
    let status = ContractResult::aggregate(&properties);
    let mut result = ContractResult {
        format_version: RESULT_FORMAT_VERSION,
        reproduce: reproduce_cmd(&id),
        id,
        contract: r.name.clone(),
        contract_file: p.rel.clone(),
        target,
        backend: BACKEND.into(),
        backend_version: summary.version,
        status,
        properties,
        exploration: summary.exploration,
        assumptions,
        diagnostics,
        inputs,
        invalid_contract: false,
    };
    if result.may_race() {
        for a in &mut result.assumptions {
            if a.starts_with("Exploration is exhaustive over") {
                *a = "Exploration covers every sequentially consistent interleaving (no call bound).".into();
            }
        }
    }
    result
}

fn backend_error(message: String) -> PropertyResult {
    PropertyResult {
        name: "backend".into(),
        origin: "builtin".into(),
        status: Status::Error,
        subject: Subject::ExtractedModel,
        expression: None,
        message: Some(message),
        counterexample: None,
        replay: None,
        location: None,
    }
}

fn witness_name(w: &Witness) -> String {
    match w {
        Witness::Effective(a) => format!("ActionEffective({a})"),
        Witness::Called(a) => format!("ActionCalled({a})"),
        Witness::Relevant(e) => format!("PostconditionRelevant({e})"),
    }
}

/// Vacuity: an action that never changes state in any reachable behaviour
/// usually means the contract's domains or initial state make it useless.
fn vacuity(
    tlc_cfg: &TlcConfig,
    p: &Prepared,
    workdir: &Path,
    results: &mut Vec<PropertyResult>,
    summary: &mut TlcSummary,
) {
    let model = match codegen::generate(
        &p.module,
        &p.resolved,
        codegen::Options {
            track_changes: true,
            max_calls: None,
        },
    ) {
        Ok(m) => m,
        Err(e) => return summary.notes.push(unfinished(&e.to_string())),
    };
    let mut remaining: Vec<&codegen::Property> = model
        .properties
        .iter()
        .filter(|x| matches!(x.kind, PropertyKind::Witness(_)))
        .collect();
    let mut run_no = 0;
    while !remaining.is_empty() {
        run_no += 1;
        let names: Vec<&str> = remaining.iter().map(|x| x.tla_name.as_str()).collect();
        let dir = workdir.join(format!("vacuity{run_no}"));
        let run = match tlc::run(
            tlc_cfg,
            &dir,
            &model.module_name,
            &model.tla,
            &model.cfg(&names),
        ) {
            Ok(run) => run,
            Err(e) => return summary.notes.push(unfinished(&e.to_string())),
        };
        summary.exploration.duration_ms += run.elapsed.as_millis();
        match run.outcome {
            Outcome::Violated { invariant, .. } => {
                // Witness found: the action does change state.
                let before = remaining.len();
                remaining.retain(|x| x.tla_name != invariant);
                if remaining.len() == before {
                    let why = format!("TLC reported unknown invariant {invariant}");
                    return summary.notes.push(unfinished(&why));
                }
            }
            Outcome::NoError => {
                for w in remaining.drain(..) {
                    if let PropertyKind::Witness(w) = &w.kind {
                        let (action, message) = match w {
                            Witness::Effective(a) => (
                                Some(a.as_str()),
                                format!(
                                    "action {a} never changes state in any explored behaviour: check its argument domains, the initial state, or whether it should be in the contract"
                                ),
                            ),
                            Witness::Called(a) => (
                                Some(a.as_str()),
                                format!(
                                    "no explored call of {a} satisfies its precondition, so nothing about {a} was checked"
                                ),
                            ),
                            Witness::Relevant(e) => {
                                let action = p.resolved.ensures(e).map(|(a, _)| a.name.as_str());
                                (
                                    action,
                                    format!(
                                        "postcondition {e} was never put to the test: {} does not return in any explored behaviour, or the left side of `=>` is false every time",
                                        action.unwrap_or("the action")
                                    ),
                                )
                            }
                        };
                        results.push(PropertyResult {
                            name: witness_name(w),
                            origin: "vacuity".into(),
                            status: Status::Inconclusive,
                            subject: Subject::ExtractedModel,
                            expression: None,
                            message: Some(message),
                            counterexample: None,
                            replay: None,
                            location: action
                                .and_then(|a| p.module.procedure(a))
                                .and_then(|pr| loc(&pr.span)),
                        });
                    }
                }
            }
            Outcome::Timeout => return summary.notes.push(unfinished("TLC ran out of time")),
            Outcome::OutOfRange { message } | Outcome::Error { message } => {
                return summary.notes.push(unfinished(&message));
            }
        }
    }
}

fn unfinished(why: &str) -> String {
    format!(
        "Vacuity checks did not finish, so an action or a condition may never have been exercised: {why}"
    )
}

/// Default timeouts derived from the configuration.
pub fn tlc_config(project: &Project, jar: PathBuf, java: PathBuf) -> TlcConfig {
    let t = &project.config.backends.tlc;
    TlcConfig {
        java,
        jar,
        workers: t.workers.max(1),
        heap_mb: t.heap_mb.max(64),
        timeout: Duration::from_secs(t.timeout_seconds.max(1)),
        sandbox: match t.sandbox {
            crate::config::Sandbox::Off => tlc::Sandbox::Off,
            crate::config::Sandbox::Required => tlc::Sandbox::Required,
            crate::config::Sandbox::Auto => tlc::Sandbox::Auto,
        },
    }
}
