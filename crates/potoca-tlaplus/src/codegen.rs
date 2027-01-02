//! Translation of IR + resolved contract into a TLA+ module for TLC.
//!
//! # Execution model
//!
//! * `Callers` concurrent callers each run one method call at a time. A caller
//!   is a frame with a program counter (`pc`) and thread-local registers.
//! * Every method is split into **atomic steps**. A step contains at most one
//!   shared effect (field load, field store, lock, unlock, deferred unlock);
//!   thread-local computations are attached to the neighbouring shared effect.
//!   Grouping thread-local work with one shared access is sound (such work is
//!   both a left and right mover in Lipton's reduction), and two shared effects
//!   are never merged. So `if inv.Available >= q { inv.Available -= q }` is
//!   three steps (read, read, write) and other callers may interleave between
//!   them, exactly as goroutines can.
//! * Contract invariants are checked in *quiescent* states (no call in
//!   progress) and before any crash. Built-in properties (no panic, no overflow,
//!   no deadlock) are checked in every state.
//! * Integer arithmetic follows Go: 8/16-bit types wrap exactly. TLC integers
//!   are 32-bit, so values outside that range make TLC stop with an overflow
//!   error, which Potoca reports as INCONCLUSIVE (never as success). Unsigned
//!   wrap-around below zero is reported as an overflow violation when the
//!   `no_overflow` check is on, and as INCONCLUSIVE otherwise.

use std::fmt::Write as _;

use potoca_contracts::expr::{self, BinaryOp, Expr as CExpr, ExprKind, Ty, UnaryOp};
use potoca_contracts::{Resolved, clock};
use potoca_ir::{
    BinOp, Expr, FieldKind, Instr, InstrKind, Module, Place, Procedure, Span, Terminator, Type,
    UnOp, Value,
};

#[derive(Debug, thiserror::Error)]
pub enum GenError {
    #[error(
        "identifier `{0}` cannot be used in TLA+ (reserved word or non-ASCII); rename it to verify this type"
    )]
    Identifier(String),
    #[error("procedure {0} is not supported; see the frontend diagnostics")]
    Unsupported(String),
    #[error(
        "action `{action}` binds two parameters to clock `{clock}`; use one parameter per clock"
    )]
    ClockTwice { action: String, clock: String },
    #[error(
        "{value} ({origin}) is outside the integers TLC can represent (-2147483647..2147483647). \
Model checking needs small, abstract values: time as minutes or ticks from a start (0, 5, 10, 15), \
money in small units, IDs as 1, 2, 3. Verifying code that needs wider values is planned for \
bit-precise backends (see ROADMAP.md)"
    )]
    OutOfRange { value: i128, origin: String },
    #[error(
        "action `{0}` can make a slice or map longer, so the contract must say how long they may get: set model.max_len"
    )]
    NoLengthBound(String),
    #[error(
        "{value} is not a multiple of the step of the clock ({step}); set model.clock.step to a duration that divides every duration in the code and in the contract"
    )]
    Step { value: String, step: String },
    #[error(
        "{value} is too long for a clock that moves in steps of {step}; use a longer model.clock.step"
    )]
    TooLong { value: String, step: String },
}

/// TLC integers are Java `int`s. A numeral cannot be `2^31`, so TLA+ cannot
/// write `-2^31`. TLC still holds that value: subtracting 1 from `-2^31+1`
/// yields `-2147483648`, and subtracting again overflows.
pub const TLC_INT_MIN: i128 = -(i32::MAX as i128);
pub const TLC_INT_MAX: i128 = i32::MAX as i128;
/// The one integer TLC holds that TLA+ cannot write.
pub const TLC_HELD_MIN: i128 = i32::MIN as i128;

fn check_value(v: &Value, origin: &dyn Fn() -> String) -> Result<(), GenError> {
    match v {
        Value::Int(i) if !(TLC_INT_MIN..=TLC_INT_MAX).contains(i) => Err(GenError::OutOfRange {
            value: *i,
            origin: origin(),
        }),
        Value::Array(items) => items.iter().try_for_each(|x| check_value(x, origin)),
        Value::Struct(fields) => fields.values().try_for_each(|x| check_value(x, origin)),
        Value::List(Some(items)) => items.iter().try_for_each(|x| check_value(x, origin)),
        Value::Dict(Some(items)) => items.iter().try_for_each(|(k, v)| {
            check_value(k, origin)?;
            check_value(v, origin)
        }),
        _ => Ok(()),
    }
}

fn check_ir_expr(e: &Expr, origin: &dyn Fn() -> String) -> Result<(), GenError> {
    match e {
        Expr::Const { value, .. } => check_value(value, origin),
        Expr::Binary {
            op: BinOp::Eq | BinOp::Ne,
            lhs,
            rhs,
            ..
        } => check_eq_operands(lhs, rhs, origin),
        Expr::Binary { lhs, rhs, .. } => {
            check_ir_expr(lhs, origin)?;
            check_ir_expr(rhs, origin)
        }
        Expr::Unary { operand, .. }
        | Expr::Convert { operand, .. }
        | Expr::ErrorWrap { inner: operand, .. }
        | Expr::ErrorIs { operand, .. } => check_ir_expr(operand, origin),
        Expr::Reslice {
            operand,
            low,
            high,
            max,
        } => [operand, low, high, max]
            .into_iter()
            .try_for_each(|x| check_ir_expr(x, origin)),
        Expr::GrowCap { cap, need, .. } => {
            check_ir_expr(cap, origin)?;
            check_ir_expr(need, origin)
        }
        Expr::Project { operand, path } => {
            check_ir_expr(operand, origin)?;
            check_indexes(potoca_ir::step_indexes(path), origin)
        }
        Expr::StructLit { fields: es, .. } | Expr::ArrayLit { elems: es } => {
            es.iter().try_for_each(|x| check_ir_expr(x, origin))
        }
        Expr::Reg { .. } | Expr::Param { .. } => Ok(()),
    }
}

fn int_const(e: &Expr) -> Option<i128> {
    match e {
        Expr::Const {
            value: Value::Int(i),
            ..
        } => Some(*i),
        _ => None,
    }
}

fn outside_tlc(v: i128) -> bool {
    !(TLC_INT_MIN..=TLC_INT_MAX).contains(&v)
}

fn unheld_by_tlc(v: i128) -> bool {
    !(TLC_HELD_MIN..=TLC_INT_MAX).contains(&v)
}

/// `==` and `!=` against a constant TLC cannot write.
///
/// TLC holds every integer from `-2^31` to `2^31-1`. TLA+ cannot write
/// `-2^31`, so `x == -2^31` is `x < -2^31+1` and `x != -2^31` is
/// `x >= -2^31+1`. A constant outside the held interval is unequal to every
/// integer TLC can evaluate, so that comparison folds exactly. The other
/// operand is still checked, and later emitted, so a value that leaves the
/// range still stops the run. The constant is not folded when it is used as
/// a value.
fn check_eq_operands(lhs: &Expr, rhs: &Expr, origin: &dyn Fn() -> String) -> Result<(), GenError> {
    match (int_const(lhs), int_const(rhs)) {
        (Some(a), Some(b)) if outside_tlc(a) || outside_tlc(b) => Ok(()),
        (Some(a), _) if outside_tlc(a) => check_ir_expr(rhs, origin),
        (_, Some(b)) if outside_tlc(b) => check_ir_expr(lhs, origin),
        _ => {
            check_ir_expr(lhs, origin)?;
            check_ir_expr(rhs, origin)
        }
    }
}

fn check_indexes(indexes: Vec<&Expr>, origin: &dyn Fn() -> String) -> Result<(), GenError> {
    indexes
        .into_iter()
        .try_for_each(|i| check_ir_expr(i, origin))
}

fn check_contract_expr(e: &CExpr, origin: &dyn Fn() -> String) -> Result<(), GenError> {
    match &e.kind {
        ExprKind::Int(i) => check_value(&Value::Int(*i), origin),
        ExprKind::Constant(_, v) => check_value(v, origin),
        ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) | ExprKind::In(a, b) => {
            check_contract_expr(a, origin)?;
            check_contract_expr(b, origin)
        }
        ExprKind::Unary(_, x)
        | ExprKind::Member(x, _)
        | ExprKind::Len(x)
        | ExprKind::IsNil(x)
        | ExprKind::Old(x) => check_contract_expr(x, origin),
        ExprKind::Quant { lo, hi, body, .. } => {
            check_contract_expr(lo, origin)?;
            check_contract_expr(hi, origin)?;
            check_contract_expr(body, origin)
        }
        ExprKind::QuantKeys { map, body, .. } => {
            check_contract_expr(map, origin)?;
            check_contract_expr(body, origin)
        }
        ExprKind::Bool(_)
        | ExprKind::Str(_)
        | ExprKind::Nil
        | ExprKind::Field(_)
        | ExprKind::Param(_)
        | ExprKind::Result(..)
        | ExprKind::Var(_) => Ok(()),
    }
}

/// Every literal the module will contain must fit TLC's integers; report the
/// first one that does not, with where it came from, before running TLC.
fn check_ranges(m: &Module, c: &Resolved) -> Result<(), GenError> {
    for (field, v) in &c.initial {
        check_value(v, &|| format!("initial value of `{field}` in the contract"))?;
    }
    for a in &c.actions {
        for (param, d) in &a.params {
            for v in &d.values {
                check_value(v, &|| {
                    format!("domain of `{}({param})` in the contract", a.name)
                })?;
            }
        }
        if let Some((_, e)) = &a.requires {
            check_contract_expr(e, &|| format!("requires of `{}`", a.name))?;
        }
    }
    let ensures = c.actions.iter().flat_map(|a| &a.ensures);
    for inv in c.invariants.iter().chain(ensures) {
        check_contract_expr(&inv.expr, &|| format!("invariant `{}`", inv.name))?;
    }
    let actions: Vec<&str> = c.actions.iter().map(|a| a.name.as_str()).collect();
    for p in m
        .procedures
        .iter()
        .filter(|p| actions.contains(&p.name.as_str()))
    {
        for b in &p.blocks {
            for ins in &b.instrs {
                let at = || {
                    format!(
                        "constant in {} at {}:{}",
                        p.name, ins.span.file, ins.span.line
                    )
                };
                match &ins.kind {
                    InstrKind::Let { value, .. } => check_ir_expr(value, &at)?,
                    InstrKind::StoreLocal { path, value, .. } => {
                        check_indexes(potoca_ir::step_indexes(path), &at)?;
                        check_ir_expr(value, &at)?;
                    }
                    InstrKind::LoadLocal { path, .. } => {
                        check_indexes(potoca_ir::step_indexes(path), &at)?;
                    }
                    InstrKind::Store { place, value } => {
                        check_indexes(place.indexes(), &at)?;
                        check_ir_expr(value, &at)?;
                    }
                    InstrKind::Load { place, .. } => check_indexes(place.indexes(), &at)?,
                    InstrKind::PanicIf { cond, .. } => check_ir_expr(cond, &at)?,
                    InstrKind::MakeSlice { len, cap, .. } => {
                        check_ir_expr(len, &at)?;
                        check_ir_expr(cap, &at)?;
                    }
                    InstrKind::Bound { len } => check_ir_expr(len, &at)?,
                    InstrKind::GroupAdd { delta, .. } => check_ir_expr(delta, &at)?,
                    InstrKind::Atomic {
                        place,
                        value,
                        expect,
                        ..
                    } => {
                        check_indexes(place.indexes(), &at)?;
                        check_indexes(value.iter().chain(expect).collect(), &at)?;
                    }
                    map => {
                        check_indexes(map.map_operands().unwrap_or_default(), &at)?;
                    }
                }
            }
            let sp = b.term.span();
            let at = || format!("constant in {} at {}:{}", p.name, sp.file, sp.line);
            let targets: Vec<&potoca_ir::Target> = match &b.term {
                Terminator::Jump { target, .. } => vec![target],
                Terminator::Branch {
                    cond,
                    then_target,
                    else_target,
                    ..
                } => {
                    check_ir_expr(cond, &at)?;
                    vec![then_target, else_target]
                }
                Terminator::Return { values, .. } => {
                    for v in values {
                        check_ir_expr(v, &at)?;
                    }
                    vec![]
                }
                Terminator::Panic { .. } => vec![],
            };
            for t in targets {
                for mv in &t.moves {
                    check_ir_expr(&mv.value, &at)?;
                }
            }
        }
    }
    Ok(())
}

/// What a vacuity witness looks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Witness {
    /// A call of this action that changes the state.
    Effective(String),
    /// A call of this action, which has a precondition.
    Called(String),
    /// A return that this postcondition says something about.
    Relevant(String),
}

/// Kind of a property in the generated module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PropertyKind {
    /// A contract invariant (by contract name).
    Contract(String),
    /// A built-in safety property.
    Builtin(&'static str),
    /// A postcondition of an action (by contract name).
    Ensures(String),
    /// Vacuity witness: expected to be violated.
    Witness(Witness),
    /// Holds unless some behaviour was cut at `model.max_len`.
    Bound,
}

#[derive(Debug, Clone)]
pub struct Property {
    /// Name of the TLA+ operator.
    pub tla_name: String,
    pub kind: PropertyKind,
}

#[derive(Debug, Clone)]
pub struct GeneratedModel {
    pub module_name: String,
    pub tla: String,
    pub properties: Vec<Property>,
    /// Whether the cfg may use `VIEW` (exclude the trace-only `last`
    /// variable from fingerprints). Must be false when a property reads
    /// `last`: TLC does not re-check invariants on states it has seen.
    pub use_view: bool,
}

impl GeneratedModel {
    /// TLC configuration checking the given properties (by TLA+ name).
    pub fn cfg(&self, check: &[&str]) -> String {
        self.cfg_pruned(check, &[])
    }

    /// Like [`cfg`](Self::cfg), but states violating any of `prune` are not
    /// explored further (used after those properties were already reported
    /// as violated, so buggy behaviour cannot grow the state space forever).
    pub fn cfg_pruned(&self, check: &[&str], prune: &[&str]) -> String {
        let mut s = String::from("INIT Init\nNEXT Next\n");
        if self.use_view {
            s.push_str("VIEW View\n");
        }
        for p in &self.properties {
            if check.contains(&p.tla_name.as_str()) {
                let _ = writeln!(s, "INVARIANT {}", p.tla_name);
            }
        }
        for p in prune {
            let _ = writeln!(s, "CONSTRAINT {p}");
        }
        s
    }
}

#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Record per-call state snapshots so vacuity witnesses can tell whether a
    /// call changed state. Doubles the state of busy callers.
    pub track_changes: bool,
    /// Bound the total number of calls even if the contract does not.
    pub max_calls: Option<u32>,
}

const RESERVED: &[&str] = &[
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
    "UNCHANGED",
    "UNION",
    "VARIABLE",
    "VARIABLES",
    "WF_",
    "WITH",
    "BY",
    "COROLLARY",
    "DEF",
    "DEFINE",
    "DEFS",
    "HAVE",
    "HIDE",
    "LAMBDA",
    "LEMMA",
    "NEW",
    "OBVIOUS",
    "OMITTED",
    "ONLY",
    "PICK",
    "PROOF",
    "PROPOSITION",
    "PROVE",
    "QED",
    "RECURSIVE",
    "STATE",
    "ACTION",
    "TEMPORAL",
    "SUFFICES",
    "TAKE",
    "USE",
    "WITNESS",
    "TRUE",
    "FALSE",
    "BOOLEAN",
    "STRING",
];

fn ident(s: &str) -> Result<&str, GenError> {
    let ok = !s.is_empty()
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && s.chars().any(|c| c.is_ascii_alphabetic())
        && !RESERVED.contains(&s)
        && !s.starts_with("WF_")
        && !s.starts_with("SF_");
    if ok {
        Ok(s)
    } else {
        Err(GenError::Identifier(s.to_string()))
    }
}

/// Text for a comment, which ends with its line.
fn comment(s: &str) -> String {
    s.replace(
        |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'),
        " ",
    )
}

/// Escape a string literal for TLA+.
pub fn tla_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if c.is_ascii() && !c.is_ascii_control() => out.push(c),
            _ => out.push('?'),
        }
    }
    out.push('"');
    out
}

/// Escape every character that a TLA+ string cannot hold, and the escape
/// character itself, so that different strings stay different.
fn encode_text(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\u{5c}"),
            ' '..='~' => out.push(c),
            _ => {
                let _ = write!(out, "\\u{{{:x}}}", c as u32);
            }
        }
    }
    out
}

/// Inverse of [`encode_text`].
pub fn decode_text(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("\\u{") {
        out.push_str(&rest[..i]);
        let tail = &rest[i + 3..];
        let decoded = tail.split_once('}').and_then(|(hex, after)| {
            let c = char::from_u32(u32::from_str_radix(hex, 16).ok()?)?;
            Some((c, after))
        });
        match decoded {
            Some((c, after)) => {
                out.push(c);
                rest = after;
            }
            None => {
                out.push_str(&rest[i..i + 3]);
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Marks source-level strings, so that no string equals an error value.
pub const STRING_TAG: &str = "s:";

fn error_id(id: &str) -> String {
    tla_string(&encode_text(id))
}

fn int_lit(i: i128) -> String {
    if i < 0 {
        format!("(-{})", -i)
    } else {
        i.to_string()
    }
}

pub fn value(v: &Value) -> String {
    match v {
        // The zero values; `scaled` has replaced the others.
        Value::Time(_) => int_lit(ZERO_TIME),
        Value::Duration(d) => int_lit(*d),
        Value::Int(i) => int_lit(*i),
        Value::Bool(true) => "TRUE".into(),
        Value::Bool(false) => "FALSE".into(),
        Value::Error(None) => "\"nil\"".into(),
        Value::Error(Some(id)) => error_id(id),
        Value::String(s) => tla_string(&format!("{STRING_TAG}{}", encode_text(s))),
        Value::Struct(fields) => record(fields.iter().map(|(k, v)| (k.as_str(), value(v)))),
        Value::List(None) => "NilSlice".into(),
        Value::Dict(None) => "NilMap".into(),
        Value::Keys(keys) => {
            let keys: Vec<String> = keys.iter().map(value).collect();
            format!("{{{}}}", keys.join(", "))
        }
        Value::List(Some(_)) | Value::Slice(_) | Value::Dict(Some(_)) | Value::Map(_) => {
            unreachable!("slices and maps with contents live in the heap")
        }
        Value::Array(items) => {
            if items.is_empty() {
                return "<<>>".into();
            }
            let parts: Vec<String> = items
                .iter()
                .enumerate()
                .map(|(i, v)| format!("{i} :> {}", value(v)))
                .collect();
            format!("({})", parts.join(" @@ "))
        }
    }
}

/// A TLA+ record. Records cannot be empty, so an empty struct gets a filler.
fn record<'s>(fields: impl Iterator<Item = (&'s str, String)>) -> String {
    let parts: Vec<String> = fields.map(|(k, v)| format!("{k} |-> {v}")).collect();
    if parts.is_empty() {
        "[z_ |-> 0]".into()
    } else {
        format!("[{}]", parts.join(", "))
    }
}

/// Struct field names become record fields, so they must be TLA+ identifiers.
fn check_type(t: &Type) -> Result<(), GenError> {
    match t {
        Type::Array { elem, .. } | Type::Slice { elem } | Type::Map { elem, .. } => {
            check_type(elem)
        }
        Type::Struct { fields, .. } => fields.iter().try_for_each(|f| {
            // `z_` is the filler of empty records.
            if f.name == "z_" {
                return Err(GenError::Identifier(f.name.clone()));
            }
            ident(&f.name)?;
            check_type(&f.ty)
        }),
        _ => Ok(()),
    }
}

/// Whether any expression of the used procedures needs the error helpers.
fn uses_error_chains(m: &Module) -> bool {
    fn in_expr(e: &Expr) -> bool {
        match e {
            Expr::ErrorWrap { .. } | Expr::ErrorIs { .. } => true,
            Expr::Unary { operand, .. }
            | Expr::Convert { operand, .. }
            | Expr::Reslice { operand, .. }
            | Expr::Project { operand, .. } => in_expr(operand),
            Expr::GrowCap { .. } => false,
            Expr::Binary { lhs, rhs, .. } => in_expr(lhs) || in_expr(rhs),
            Expr::StructLit { fields: es, .. } | Expr::ArrayLit { elems: es } => {
                es.iter().any(in_expr)
            }
            Expr::Const { .. } | Expr::Reg { .. } | Expr::Param { .. } => false,
        }
    }
    // The frontend gives every wrap and `errors.Is` its own register.
    m.procedures.iter().flat_map(|p| &p.blocks).any(|b| {
        b.instrs
            .iter()
            .any(|i| matches!(&i.kind, InstrKind::Let { value, .. } if in_expr(value)))
    })
}

/// The clock that the code reads, next to the clocks of parameters.
const NOW: &str = "z_now";

// Instants and durations are counted in units (the step of the clock). Go's
// zero time is so far from the clock that `Time.Sub` saturates, and there are
// fewer units between them here, so both ends of that range have a value that
// no other duration may reach.
const ZERO_TIME: i128 = -FOREVER;
const FOREVER: i128 = 1_000_000_000;

/// Units that an instant may be away from the start, or from the zero time.
fn reach(unit: i128) -> i128 {
    (i128::from(1u64 << 61) / unit).min(100_000_000)
}

fn time_operators(unit: i128) -> String {
    let reach = reach(unit);
    format!(
        r#"\* Instants and durations in units of {}. Instants near 0 are near the
\* start of the clock; instants near ZeroTime are near Go's zero time.
ZeroTime == -{FOREVER}
Forever == {FOREVER}
Reach == {reach}
OutOfTime(x) == Assert(FALSE, "potoca:time")
Span(x) == IF Abs(x) <= 2 * Reach THEN x ELSE OutOfTime(x)
SpanDiv(a, b) == IF Span(a) % Abs(b) = 0 THEN GoDiv(a, b) ELSE OutOfTime(a)
Instant(x) == IF Abs(x) <= Reach \/ Abs(x - ZeroTime) <= Reach THEN x ELSE OutOfTime(x)
TimeAdd(t, d) == Instant(t + Span(d))
NearZeroTime(t) == t < -2 * Reach
\* Time.Sub saturates.
TimeSub(a, b) == IF NearZeroTime(a) = NearZeroTime(b) THEN a - b ELSE IF a < b THEN -Forever ELSE Forever"#,
        potoca_ir::time::show_duration(unit)
    )
}

fn has_time(m: &Module, c: &Resolved) -> bool {
    let state = m
        .state
        .fields
        .iter()
        .any(|f| matches!(&f.kind, FieldKind::Data { ty } if ty.has_time()));
    state
        || c.clock.is_some()
        || c.actions
            .iter()
            .filter_map(|a| m.procedure(&a.name))
            .any(|p| {
                let regs = p.registers.iter().map(|r| &r.ty);
                regs.chain(p.locals.iter().map(|l| &l.ty))
                    .chain(p.params.iter().map(|x| &x.ty))
                    .chain(&p.results)
                    .any(Type::has_time)
            })
}

/// Nanoseconds as units.
fn to_units(
    ns: i128,
    unit: i128,
    limit: i128,
    text: &dyn Fn() -> String,
) -> Result<i128, GenError> {
    let step = clock::short(unit);
    if ns % unit != 0 {
        return Err(GenError::Step {
            value: text(),
            step,
        });
    }
    if (ns / unit).abs() > limit {
        return Err(GenError::TooLong {
            value: text(),
            step,
        });
    }
    Ok(ns / unit)
}

fn instant(t: i128, unit: i128) -> Result<i128, GenError> {
    let text = || potoca_ir::time::show_time(t);
    if i64::try_from(t).is_ok() {
        to_units(t, unit, reach(unit), &text)
    } else {
        let from_zero = t - potoca_ir::time::ZERO_TIME;
        Ok(ZERO_TIME + to_units(from_zero, unit, reach(unit), &text)?)
    }
}

fn scale(v: &mut Value, unit: i128) -> Result<(), GenError> {
    match v {
        Value::Time(t) => *v = Value::Int(instant(*t, unit)?),
        Value::Duration(d) => {
            let d = *d;
            *v = Value::Int(if d == i128::from(i64::MAX) {
                FOREVER
            } else if d == i128::from(i64::MIN) {
                -FOREVER
            } else {
                to_units(d, unit, 2 * reach(unit), &|| {
                    potoca_ir::time::show_duration(d)
                })?
            });
        }
        Value::Array(items) | Value::List(Some(items)) | Value::Keys(items) => {
            items.iter_mut().try_for_each(|x| scale(x, unit))?;
        }
        Value::Struct(fields) => fields.values_mut().try_for_each(|x| scale(x, unit))?,
        Value::Dict(Some(items)) => items.iter_mut().try_for_each(|(k, x)| {
            scale(k, unit)?;
            scale(x, unit)
        })?,
        _ => {}
    }
    Ok(())
}

fn scale_expr(e: &mut CExpr, unit: i128) -> Result<(), GenError> {
    if let ExprKind::Constant(_, v) = &mut e.kind {
        scale(v, unit)?;
    }
    if let Ty::Map(_, _, zero) = &mut e.ty {
        scale(zero, unit)?;
    }
    expr::children_mut(e)
        .into_iter()
        .try_for_each(|x| scale_expr(x, unit))
}

/// The module and the contract with every instant and duration in units.
fn scaled(m: &Module, c: &Resolved, unit: i128) -> Result<(Module, Resolved), GenError> {
    let (mut m, mut c) = (m.clone(), c.clone());
    let mut done = std::collections::BTreeMap::new();
    for p in &mut m.procedures {
        if c.actions.iter().any(|a| a.name == p.name) {
            let mut failed = Ok(());
            clock::visit_consts(p, &mut |v| {
                if failed.is_ok() {
                    failed = scale(v, unit);
                }
            });
            failed?;
        }
    }
    c.initial.values_mut().try_for_each(|v| scale(v, unit))?;
    for a in &mut c.actions {
        for (_, d) in &mut a.params {
            if let (Some(name), Some(Value::Time(_))) = (&d.clock, d.values.first())
                && let Some(readings) = c.clocks.remove(name)
            {
                let readings = readings.into_iter().map(|t| instant(t, unit));
                let readings = readings.collect::<Result<_, _>>()?;
                done.insert(name.clone(), readings);
            }
            d.values.iter_mut().try_for_each(|v| scale(v, unit))?;
        }
        if let Some((_, e)) = &mut a.requires {
            scale_expr(e, unit)?;
        }
        for e in &mut a.ensures {
            scale_expr(&mut e.expr, unit)?;
        }
    }
    c.clocks.append(&mut done);
    for i in &mut c.invariants {
        scale_expr(&mut i.expr, unit)?;
    }
    if let Some(k) = &mut c.clock {
        k.until = instant(k.until, unit)?;
        k.step = 1;
    }
    Ok((m, c))
}

/// Inverse of the scaling, for traces.
pub fn time_of(units: i128, unit: i128) -> Value {
    Value::Time(if units < -2 * reach(unit) {
        potoca_ir::time::ZERO_TIME + (units - ZERO_TIME) * unit
    } else {
        units * unit
    })
}

/// Inverse of the scaling, for traces.
pub fn duration_of(units: i128, unit: i128) -> Value {
    Value::Duration(match units {
        FOREVER => i64::MAX.into(),
        u if u == -FOREVER => i64::MIN.into(),
        u => u * unit,
    })
}

/// Whether values of type `t` refer to the heap in a way `kind` accepts.
fn refers(t: &Type, kind: fn(&Type) -> bool) -> bool {
    match t {
        Type::Struct { fields, .. } => fields.iter().any(|f| refers(&f.ty, kind)),
        Type::Array { elem, .. } => refers(elem, kind),
        _ => kind(t),
    }
}

fn is_ref(t: &Type) -> bool {
    matches!(t, Type::Slice { .. } | Type::Map { .. })
}

fn is_map(t: &Type) -> bool {
    matches!(t, Type::Map { .. })
}

/// The slices and maps inside a value of type `t` written `base`.
fn refs_in<'t>(t: &'t Type, base: &str, out: &mut Vec<(String, &'t Type)>) {
    match t {
        Type::Slice { .. } | Type::Map { .. } => out.push((base.to_string(), t)),
        Type::Struct { fields, .. } => {
            for f in fields {
                refs_in(&f.ty, &format!("{base}.{}", f.name), out);
            }
        }
        _ => {}
    }
}

/// `e` with every slice and map replaced by its contents in heap `h`.
fn deep(t: &Type, e: &str, h: &str) -> String {
    match t {
        Type::Slice { .. } => format!("Contents({e}, {h})"),
        Type::Map { .. } => format!("MapContents({e}, {h})"),
        Type::Struct { fields, .. } if refers(t, is_ref) => record(
            fields
                .iter()
                .map(|f| (f.name.as_str(), deep(&f.ty, &format!("{e}.{}", f.name), h))),
        ),
        _ => e.to_string(),
    }
}

/// Whether the model has values of a kind.
fn uses(m: &Module, c: &Resolved, kind: fn(&Type) -> bool) -> bool {
    let state = m
        .state
        .fields
        .iter()
        .any(|f| matches!(&f.kind, FieldKind::Data { ty } if refers(ty, kind)));
    state
        || c.actions
            .iter()
            .filter_map(|a| m.procedure(&a.name))
            .any(|p| {
                let regs = p.registers.iter().map(|r| &r.ty);
                regs.chain(p.locals.iter().map(|l| &l.ty))
                    .chain(p.params.iter().map(|x| &x.ty))
                    .chain(&p.results)
                    .any(|t| refers(t, kind))
            })
}

const HEAP: &str = r#"\* Slices: a view [a: array, o: offset, n: length, c: capacity] of an array in
\* `hp`, a sequence of sequences where <<>> marks a free slot. Array 0 is nil;
\* array -1 is any array without room for an element.
NilSlice == [a |-> 0, o |-> 0, n |-> 0, c |-> 0]
EmptySlice == [a |-> -1, o |-> 0, n |-> 0, c |-> 0]
Contents(s, h) == IF s.a = 0 THEN "nil" ELSE [i \in 1..s.n |-> h[s.a][s.o + i]]
Reslice(s, l, h, m) == IF s.a = 0 THEN s ELSE IF l = m THEN EmptySlice ELSE [a |-> s.a, o |-> s.o + l, n |-> h - l, c |-> m - l]
GrowCap(c, n, sizes) == sizes[(IF n > 2 * c THEN n ELSE 2 * c) + 1]
FreeSlot(h) == CHOOSE i \in 1..(Len(h) + 1) : (IF i > Len(h) THEN TRUE ELSE h[i] = <<>>) /\ \A j \in 1..(i - 1) : h[j] # <<>>
Put(h, i, x) == IF i > Len(h) THEN Append(h, x) ELSE [h EXCEPT ![i] = x]
\* Free the arrays that nothing refers to, so equal states are equal.
Collect(h, live) ==
    LET top == {i \in 1..Len(h) : i \in live}
    IN IF top = {} THEN <<>>
       ELSE [i \in 1..(CHOOSE m \in top : \A j \in top : j <= m) |-> IF i \in live THEN h[i] ELSE <<>>]"#;

const MAPS: &str = r#"\* Maps: a reference [a: slot of `hp`] to a cell <<f>>, where f is a function
\* from the keys. Slot 0 is nil. An unsynchronised read and write of the same
\* map race whatever the keys, as in Go.
NilMap == [a |-> 0]
Keys(m, h) == IF m.a = 0 THEN {} ELSE DOMAIN h[m.a][1]
MapContents(m, h) == IF m.a = 0 THEN "nil" ELSE h[m.a][1]
Without(f, x) == [k \in DOMAIN f \ {x} |-> f[k]]
MapAt(m, c) == <<IF m.a = 0 THEN -c ELSE m.a, 0, "">>
\* What an iteration may do next: visit a key it has not seen, or end when all
\* the keys it started with were seen or deleted.
NextKeys(keys, todo, seen) ==
    {<<k>> : k \in keys \ seen} \cup (IF keys \cap todo \subseteq seen THEN {<<>>} ELSE {})"#;

fn set_of(values: &[Value]) -> String {
    let ints: Option<Vec<i128>> = values
        .iter()
        .map(|v| match v {
            Value::Int(i) => Some(*i),
            _ => None,
        })
        .collect();
    if let Some(mut ints) = ints {
        ints.sort();
        ints.dedup();
        if ints.len() > 2 && ints.windows(2).all(|w| w[1] == w[0] + 1) {
            return format!("{}..{}", int_lit(ints[0]), int_lit(ints[ints.len() - 1]));
        }
    }
    let parts: Vec<String> = values.iter().map(value).collect();
    format!("{{{}}}", parts.join(", "))
}

macro_rules! g_max_calls {
    ($g:expr) => {
        $g.opts.max_calls.or($g.c.max_calls)
    };
}

struct Gen<'a> {
    m: &'a Module,
    c: &'a Resolved,
    opts: Options,
    out: String,
    mutexes: Vec<String>,
    rw_mutexes: Vec<String>,
    groups: Vec<String>,
    /// Steps that add to a group, and steps that wait for it.
    group_steps: std::collections::BTreeMap<String, [Vec<(String, String)>; 2]>,
    step_actions: Vec<String>,
    blocked: Vec<String>,
    /// field -> (steps that read it, steps that write it), as
    /// (procedure, step label) pairs. A step is "about to access" a field
    /// when a caller's frame sits at it.
    accesses: std::collections::BTreeMap<String, (Vec<(String, String)>, Vec<(String, String)>)>,
    /// Like `accesses`, for atomic operations.
    atomics: std::collections::BTreeMap<String, (Vec<(String, String)>, Vec<(String, String)>)>,
    heap: bool,
    maps: bool,
    heap_accesses: Vec<HeapAccess>,
    /// The unit of instants and durations, in models that have any.
    unit: Option<i128>,
    /// The step being written reads the clock.
    reading: bool,
}

struct HeapAccess {
    proc: String,
    label: String,
    /// TLA+ expression, over caller `c`, of the location about to be accessed.
    location: String,
    write: bool,
}

/// The visible effect of one atomic step.
enum Effect<'a> {
    None,
    Store(&'a Place, &'a Expr, &'a Span),
    Lock(&'a str),
    Unlock(&'a str, &'a Span),
    AnnounceLock(&'a str),
    LockShared(&'a str),
    UnlockShared(&'a str, &'a Span),
    /// The amount is a TLA+ expression.
    GroupAdd(&'a str, String, &'a Span),
    GroupWait(&'a str),
    /// Write a value (a TLA+ expression over the registers named second) if
    /// a condition holds.
    Atomic(&'a Place, String, String, String),
    /// The step defines `nhp` itself.
    Heap,
    /// Like `Heap`, for writing to a map (a TLA+ expression).
    MapSet(String, &'a Span),
}

/// How a step ends.
enum End<'a> {
    Next(String),
    PanicIf {
        cond: &'a Expr,
        message: &'a str,
        span: &'a Span,
        next: String,
    },
    /// Stop exploring when `len` exceeds the bound.
    Bound {
        len: &'a Expr,
        span: &'a Span,
        next: String,
    },
    Term(&'a Terminator),
}

struct Step<'a> {
    label: String,
    instrs: Vec<&'a Instr>,
    end: End<'a>,
    run_defers: Option<&'a Span>,
}

pub fn generate(m: &Module, c: &Resolved, opts: Options) -> Result<GeneratedModel, GenError> {
    let unit = clock::unit(m, c);
    let timed = has_time(m, c);
    let (m, c) = &if timed {
        scaled(m, c, unit)?
    } else {
        (m.clone(), c.clone())
    };
    check_ranges(m, c)?;
    for f in &m.state.fields {
        ident(&f.name)?;
        if let FieldKind::Data { ty } = &f.kind {
            check_type(ty)?;
        }
    }
    for a in &c.actions {
        let p = m
            .procedure(&a.name)
            .ok_or_else(|| GenError::Unsupported(a.name.clone()))?;
        if !p.supported {
            return Err(GenError::Unsupported(a.name.clone()));
        }
        ident(&p.name)?;
        for prm in &p.params {
            ident(&prm.name)?;
            check_type(&prm.ty)?;
        }
        let inner = p.registers.iter().map(|r| &r.ty);
        inner
            .chain(p.locals.iter().map(|l| &l.ty))
            .try_for_each(check_type)?;
        if p.instrs().any(InstrKind::grows) && c.max_len.is_none() {
            return Err(GenError::NoLengthBound(a.name.clone()));
        }
        let mut seen = Vec::new();
        for (_, d) in &a.params {
            if let Some(clock) = &d.clock {
                if seen.contains(&clock) {
                    return Err(GenError::ClockTwice {
                        action: a.name.clone(),
                        clock: clock.clone(),
                    });
                }
                seen.push(clock);
                ident(clock)?;
                if clock == NOW {
                    return Err(GenError::Identifier(clock.clone()));
                }
            }
        }
    }
    let mut g = Gen {
        m,
        c,
        opts,
        out: String::new(),
        mutexes: m
            .state
            .fields
            .iter()
            .filter(|f| matches!(f.kind, FieldKind::Mutex))
            .map(|f| f.name.clone())
            .collect(),
        rw_mutexes: m
            .state
            .fields
            .iter()
            .filter(|f| matches!(f.kind, FieldKind::RwMutex))
            .map(|f| f.name.clone())
            .collect(),
        groups: m
            .state
            .fields
            .iter()
            .filter(|f| matches!(f.kind, FieldKind::WaitGroup))
            .map(|f| f.name.clone())
            .collect(),
        group_steps: Default::default(),
        atomics: Default::default(),
        step_actions: Vec::new(),
        blocked: Vec::new(),
        accesses: Default::default(),
        heap: uses(m, c, is_ref),
        maps: uses(m, c, is_map),
        heap_accesses: Vec::new(),
        unit: timed.then_some(unit),
        reading: false,
    };
    let module_name = format!(
        "Potoca_{}",
        c.name
            .chars()
            .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
            .collect::<String>()
    );
    g.header(&module_name);
    for a in &c.actions {
        let p = m.procedure(&a.name).expect("checked above");
        g.call_action(p, a);
        g.procedure_steps(p);
    }
    let properties = g.footer();
    Ok(GeneratedModel {
        module_name,
        tla: g.out,
        properties,
        use_view: !g.opts.track_changes,
    })
}

impl<'a> Gen<'a> {
    fn w(&mut self, s: impl AsRef<str>) {
        self.out.push_str(s.as_ref());
        self.out.push('\n');
    }

    fn header(&mut self, name: &str) {
        let c = self.c;
        self.w(format!(
            "---------------------------- MODULE {name} ----------------------------"
        ));
        self.w(format!(
            "\\* Generated by Potoca {} from contract {} and {}.{}.",
            env!("CARGO_PKG_VERSION"),
            comment(&c.file),
            comment(&self.m.package),
            self.m.state.name
        ));
        self.w(format!(
            "\\* Source fingerprint: {}",
            comment(&self.m.source_hash)
        ));
        self.w("\\* Do not edit: regenerate with `potoca verify`.");
        self.w(if self.maps {
            "EXTENDS Integers, Sequences, FiniteSets, TLC"
        } else {
            "EXTENDS Integers, Sequences, TLC"
        });
        self.w("");
        self.w(format!("Callers == 1..{}", c.callers));
        let hp = self.hp();
        let bad = if self.has_ensures() { ", bad" } else { "" };
        self.w(format!(
            "VARIABLES st{hp}, fr, locks, calls, clk, pnc, ovf{bad}, last"
        ));
        self.w(format!(
            "vars == <<st{hp}, fr, locks, calls, clk, pnc, ovf{bad}, last>>"
        ));
        self.w(format!(
            "View == <<st{hp}, fr, locks, calls, clk, pnc, ovf{bad}>>"
        ));
        self.w("");
        self.w("Abs(x) == IF x < 0 THEN -x ELSE x");
        self.w("\\* Go integer division truncates toward zero.");
        self.w("GoDiv(a, b) == IF (a >= 0) = (b > 0) THEN Abs(a) \\div Abs(b) ELSE -(Abs(a) \\div Abs(b))");
        self.w("GoRem(a, b) == a - b * GoDiv(a, b)");
        self.w("\\* Exact two's-complement wrap for types narrower than TLC's integers.");
        self.w("Wrap(x, lo, m) == lo + ((x - lo) % m)");
        self.w(
            "Unrepresentable(x) == IF x < 0 THEN Assert(FALSE, \"potoca:unrepresentable\") ELSE x",
        );
        self.w("ClampNonNeg(x) == IF x < 0 THEN 0 ELSE x");
        if let Some(unit) = self.unit {
            self.w(time_operators(unit));
        }
        if uses_error_chains(self.m) {
            let sep = tla_string(potoca_ir::ERROR_CHAIN);
            let n = potoca_ir::ERROR_CHAIN.len();
            self.w("\\* Errors that wrap others are chains, outermost first.");
            self.w(format!(
                "WrapErr(id, e) == IF e = \"nil\" THEN id ELSE id \\o {sep} \\o e"
            ));
            self.w(format!(
                "ErrIs(e, t) == e = t \\/ (t # \"nil\" /\\ Len(e) >= Len(t) + {n} /\\ SubSeq(e, Len(e) - Len(t) - {}, Len(e)) = {sep} \\o t)",
                n - 1
            ));
        }
        if self.heap {
            self.w(HEAP);
            if self.maps {
                self.w(MAPS);
            }
            self.roots();
        }
        if !self.rw_mutexes.is_empty() {
            self.w(
                "\\* A reader/writer lock: the writer that has or awaits it, whether it is held",
            );
            self.w("\\* for writing, and the number of readers.");
            self.w("RwFree == [w |-> 0, h |-> FALSE, r |-> 0]");
        }
        self.w("NoFault == [c |-> 0, msg |-> \"\", file |-> \"\", line |-> 0]");
        let idle = if self.opts.track_changes {
            "[proc |-> \"<idle>\", pc |-> \"\", r |-> [z_ |-> 0], s0 |-> \"none\"]"
        } else {
            "[proc |-> \"<idle>\", pc |-> \"\", r |-> [z_ |-> 0]]"
        };
        // Brackets: no method can have these names.
        self.w(format!("Idle == {idle}"));
        self.w("");

        let mut init_fields = Vec::new();
        let mut heap: Vec<String> = Vec::new();
        for (k, v) in &c.initial {
            let v = init_value(v, &mut heap);
            init_fields.push(format!("{k} |-> {v}"));
        }
        let st = if init_fields.is_empty() {
            "[z_ |-> 0]".to_string()
        } else {
            format!("[{}]", init_fields.join(", "))
        };
        let locks = if !self.has_locks() && self.groups.is_empty() {
            "<<>>".to_string()
        } else {
            let rw = self.rw_mutexes.iter().map(|m| format!("{m} |-> RwFree"));
            format!(
                "[{}]",
                self.mutexes
                    .iter()
                    .map(|m| format!("{m} |-> 0"))
                    .chain(rw)
                    .chain(self.groups.iter().map(|g| format!("{g} |-> 0")))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        let clocks: Vec<String> = c
            .clocks
            .iter()
            .map(|(k, vals)| format!("{k} |-> {}", int_lit(vals[0])))
            .chain(c.clock.map(|_| format!("{NOW} |-> 0")))
            .collect();
        let clk = if clocks.is_empty() {
            "<<>>".to_string()
        } else {
            format!("[{}]", clocks.join(", "))
        };
        self.w("Init ==");
        self.w(format!("    /\\ st = {st}"));
        if self.heap {
            self.w(format!("    /\\ hp = <<{}>>", heap.join(", ")));
        }
        self.w("    /\\ fr = [c \\in Callers |-> Idle]");
        self.w(format!("    /\\ locks = {locks}"));
        self.w("    /\\ calls = 0");
        self.w(format!("    /\\ clk = {clk}"));
        self.w("    /\\ pnc = NoFault");
        self.w("    /\\ ovf = NoFault");
        if self.has_ensures() {
            self.w("    /\\ bad = {}  \\* postconditions violated so far");
        }
        self.w("    /\\ last = [c |-> 0, ev |-> \"init\", act |-> \"\", args |-> <<>>, ret |-> <<>>, file |-> \"\", line |-> 0, chg |-> FALSE]");
        self.w("");
    }

    fn last_record(
        &self,
        ev: &str,
        act: &str,
        args: &str,
        ret: &str,
        span: &Span,
        chg: &str,
    ) -> String {
        // The inlined call a step is in, only when there is one: `last` is
        // trace-only, and code without calls keeps its model unchanged.
        let call = if span.call == 0 {
            String::new()
        } else {
            format!(", call |-> {}", span.call)
        };
        let now = if self.reading { ", now |-> ch" } else { "" };
        format!(
            "[c |-> c, ev |-> {}, act |-> {}, args |-> {args}, ret |-> {ret}, file |-> {}, line |-> {}, chg |-> {chg}{call}{now}]",
            tla_string(ev),
            tla_string(act),
            tla_string(&span.file),
            span.line
        )
    }

    fn call_action(&mut self, p: &Procedure, a: &potoca_contracts::ResolvedAction) {
        let formals: Vec<String> = p.params.iter().map(|x| format!("a_{}", x.name)).collect();
        let head = if formals.is_empty() {
            format!("Call_{}(c)", p.name)
        } else {
            format!("Call_{}(c, {})", p.name, formals.join(", "))
        };
        let mut regs = vec!["z_ |-> 0".to_string(), "zd |-> <<>>".to_string()];
        for prm in &p.params {
            regs.push(format!("p_{} |-> a_{}", prm.name, prm.name));
        }
        for l in &p.locals {
            regs.push(format!("{} |-> {}", l.id, value(&Value::zero(&l.ty))));
        }
        for r in &p.registers {
            regs.push(format!("{} |-> {}", r.id, value(&Value::zero(&r.ty))));
        }
        let snapshot = if self.opts.track_changes {
            format!(", s0 |-> {}", self.observed("st", "hp"))
        } else {
            String::new()
        };
        let args = if p.params.is_empty() {
            "<<>>".to_string()
        } else {
            format!(
                "<<{}>>",
                p.params
                    .iter()
                    .map(|x| format!("<<{}, a_{}>>", tla_string(&x.name), x.name))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        let mut olds = Vec::new();
        for o in a.ensures.iter().flat_map(|e| expr::olds(&e.expr)) {
            let ExprKind::Old(x) = &o.kind else { continue };
            let v = tr(x, &At::NOW);
            olds.push(match defined(x, &At::NOW) {
                None => format!("<<{v}>>"),
                Some(d) => format!("IF {d} THEN <<{v}>> ELSE <<>>"),
            });
        }
        let olds = if olds.is_empty() {
            String::new()
        } else {
            format!(", o |-> <<{}>>", olds.join(", "))
        };
        self.w(format!("{head} =="));
        self.w("    /\\ fr[c].proc = \"<idle>\"");
        if let Some((source, e)) = &a.requires {
            self.w(format!("    \\* requires {}", comment(source)));
            self.w(format!("    /\\ {}", tr(e, &At::NOW)));
        }
        if let Some(max) = g_max_calls!(self) {
            self.w(format!("    /\\ calls < {max}"));
        }
        let mut clock_updates = Vec::new();
        for (name, d) in &a.params {
            if let Some(clock) = &d.clock {
                self.w(format!("    /\\ a_{name} >= clk.{clock}"));
                clock_updates.push(format!("!.{clock} = a_{name}"));
            }
        }
        self.w(format!(
            "    /\\ fr' = [fr EXCEPT ![c] = [proc |-> {}, pc |-> \"b0s0\", r |-> [{}]{snapshot}{olds}]]",
            tla_string(&p.name),
            regs.join(", ")
        ));
        if clock_updates.is_empty() {
            self.w("    /\\ clk' = clk");
        } else {
            self.w(format!(
                "    /\\ clk' = [clk EXCEPT {}]",
                clock_updates.join(", ")
            ));
        }
        if g_max_calls!(self).is_some() {
            self.w("    /\\ calls' = calls + 1");
        } else {
            self.w("    /\\ calls' = calls");
        }
        let rec = self.last_record("call", &p.name, &args, "<<>>", &p.span, "FALSE");
        self.w(format!("    /\\ last' = {rec}"));
        self.w(format!(
            "    /\\ UNCHANGED <<st{}, locks, pnc, ovf{}>>",
            self.hp(),
            if self.has_ensures() { ", bad" } else { "" }
        ));
        self.w("");
        let quantified = if p.params.is_empty() {
            format!("Call_{}(c)", p.name)
        } else {
            let binders: Vec<String> = a
                .params
                .iter()
                .map(|(n, d)| format!("a_{n} \\in {}", set_of(&d.values)))
                .collect();
            format!("\\E {} : {head}", binders.join(", "))
        };
        self.step_actions.push(quantified);
    }

    fn split(&self, p: &'a Procedure) -> Vec<Vec<Step<'a>>> {
        let mut out = Vec::new();
        for b in &p.blocks {
            let mut steps: Vec<Step<'a>> = Vec::new();
            let mut cur: Vec<&'a Instr> = Vec::new();
            let mut visible = false;
            let mut k = 0;
            let label = |b: u32, k: usize| format!("b{b}s{k}");
            for ins in &b.instrs {
                if matches!(ins.kind, InstrKind::RunDefers) {
                    if !cur.is_empty() {
                        steps.push(Step {
                            label: label(b.id, k),
                            instrs: std::mem::take(&mut cur),
                            end: End::Next(label(b.id, k + 1)),
                            run_defers: None,
                        });
                        k += 1;
                    }
                    steps.push(Step {
                        label: label(b.id, k),
                        instrs: Vec::new(),
                        end: End::Next(label(b.id, k + 1)),
                        run_defers: Some(&ins.span),
                    });
                    k += 1;
                    visible = false;
                    continue;
                }
                // The choice of the next key, or of how much time passed,
                // quantifies over its whole step.
                let chooses = matches!(ins.kind, InstrKind::MapNext { .. } | InstrKind::Now { .. });
                let first = chooses && !cur.is_empty();
                if (ins.kind.is_visible() && visible) || first {
                    steps.push(Step {
                        label: label(b.id, k),
                        instrs: std::mem::take(&mut cur),
                        end: End::Next(label(b.id, k + 1)),
                        run_defers: None,
                    });
                    k += 1;
                    visible = false;
                }
                cur.push(ins);
                if ins.kind.is_visible() {
                    visible = true;
                }
                let ends = match &ins.kind {
                    InstrKind::PanicIf { cond, message } => Some(End::PanicIf {
                        cond,
                        message,
                        span: &ins.span,
                        next: label(b.id, k + 1),
                    }),
                    InstrKind::Bound { len } => Some(End::Bound {
                        len,
                        span: &ins.span,
                        next: label(b.id, k + 1),
                    }),
                    InstrKind::Unlock { .. }
                    | InstrKind::UnlockShared { .. }
                    | InstrKind::GroupAdd { .. } => Some(End::Next(label(b.id, k + 1))),
                    _ => None,
                };
                if let Some(end) = ends {
                    steps.push(Step {
                        label: label(b.id, k),
                        instrs: std::mem::take(&mut cur),
                        end,
                        run_defers: None,
                    });
                    k += 1;
                    visible = false;
                }
            }
            steps.push(Step {
                label: label(b.id, k),
                instrs: cur,
                end: End::Term(&b.term),
                run_defers: None,
            });
            out.push(steps);
        }
        out
    }

    fn procedure_steps(&mut self, p: &'a Procedure) {
        let blocks = self.split(p);
        for steps in &blocks {
            for s in steps {
                let name = format!("S_{}_{}(c)", p.name, s.label);
                self.step_actions.push(name.clone());
                for ins in &s.instrs {
                    if let InstrKind::Atomic { place, value, .. } = &ins.kind {
                        let field = access_key(place).expect("validated");
                        let e = self.atomics.entry(field).or_default();
                        let to = if value.is_some() { &mut e.1 } else { &mut e.0 };
                        to.push((p.name.clone(), s.label.clone()));
                    }
                    let group = match &ins.kind {
                        InstrKind::GroupAdd { group, .. } => Some((group, 0)),
                        InstrKind::GroupWait { group } => Some((group, 1)),
                        _ => None,
                    };
                    if let Some((group, i)) = group {
                        let steps = self.group_steps.entry(group.clone()).or_default();
                        steps[i].push((p.name.clone(), s.label.clone()));
                    }
                    let (place, write) = match &ins.kind {
                        InstrKind::Load { place, .. } => (place, false),
                        InstrKind::Store { place, .. } => (place, true),
                        _ => continue,
                    };
                    let Some(field) = access_key(place) else {
                        continue; // see `HeapAccess`
                    };
                    let e = self.accesses.entry(field).or_default();
                    let at = (p.name.clone(), s.label.clone());
                    if write { e.1.push(at) } else { e.0.push(at) }
                }
                if let Some(span) = s.run_defers {
                    self.run_defers_step(p, s, span);
                } else {
                    self.step(p, s);
                }
            }
        }
    }

    fn run_defers_step(&mut self, p: &Procedure, s: &Step<'_>, span: &Span) {
        let End::Next(next) = &s.end else {
            unreachable!()
        };
        let step_rec = self.last_record("step", &p.name, "<<>>", "<<>>", span, "FALSE");
        let panic = self.panic_outcome(p, "sync: unlock of unlocked mutex", span);
        let same = self.same_bad();
        self.w(format!("S_{}_{}(c) ==", p.name, s.label));
        self.w(format!("    /\\ fr[c].proc = {}", tla_string(&p.name)));
        self.w(format!("    /\\ fr[c].pc = {}", tla_string(&s.label)));
        self.w(format!(
            "    /\\ UNCHANGED <<st{}, calls, clk, ovf>>",
            self.hp()
        ));
        self.w("    /\\ LET d == fr[c].r.zd IN");
        self.w("       IF d = <<>>");
        self.w(format!(
            "       THEN fr' = [fr EXCEPT ![c].pc = {}] /\\ locks' = locks /\\ pnc' = pnc{same} /\\ last' = {step_rec}",
            tla_string(next)
        ));
        self.w("       ELSE LET m == d[Len(d)] IN");
        self.w(format!(
            "            IF locks[m] = 0 THEN locks' = locks /\\ {panic}"
        ));
        self.w(format!(
            "            ELSE locks' = [locks EXCEPT ![m] = 0] /\\ fr' = [fr EXCEPT ![c].r.zd = SubSeq(d, 1, Len(d) - 1)] /\\ pnc' = pnc{same} /\\ last' = {step_rec}"
        ));
        self.w("");
    }

    fn panic_outcome(&self, p: &Procedure, message: &str, span: &Span) -> String {
        let rec = self.last_record("panic", &p.name, "<<>>", "<<>>", span, "FALSE");
        format!(
            "(fr' = [fr EXCEPT ![c].proc = \"<panicked>\", ![c].pc = \"\"] /\\ pnc' = [c |-> c, msg |-> {}, file |-> {}, line |-> {}]{} /\\ last' = {rec})",
            tla_string(message),
            tla_string(&span.file),
            span.line,
            self.same_bad()
        )
    }

    fn step(&mut self, p: &'a Procedure, s: &Step<'a>) {
        let mut lets: Vec<String> = Vec::new();
        let mut cur = "r0".to_string();
        let mut ovf_conds: Vec<(String, Span)> = Vec::new();
        let mut effect = Effect::None;
        let mut loc: Option<&Span> = None;
        let mut choice: Option<String> = None;
        let mut n = 0;
        let mut bind = |lets: &mut Vec<String>, cur: &mut String, expr: String| {
            n += 1;
            let name = format!("r{n}");
            lets.push(format!("{name} == {expr}"));
            *cur = name;
        };
        for ins in &s.instrs {
            if ins.kind.is_visible() || loc.is_none() {
                loc = Some(&ins.span);
            }
            match &ins.kind {
                InstrKind::Let { dst, value } => {
                    let e = self.ir_expr(value, &cur, &mut ovf_conds, &ins.span);
                    {
                        let e = format!("[{cur} EXCEPT !.{dst} = {e}]");
                        bind(&mut lets, &mut cur, e);
                    }
                }
                InstrKind::Now { dst } => {
                    self.reading = true;
                    let until = self.c.clock.map_or(0, |k| k.until);
                    choice = Some(format!("clk.{NOW}..{}", int_lit(until)));
                    let e = format!("[{cur} EXCEPT !.{dst} = ch]");
                    bind(&mut lets, &mut cur, e);
                }
                InstrKind::Load { dst, place } => {
                    self.heap_access(p, s, place, &lets, &cur, false);
                    let src = self.place_read(place, &cur, &mut ovf_conds, &ins.span);
                    {
                        let e = format!("[{cur} EXCEPT !.{dst} = {src}]");
                        bind(&mut lets, &mut cur, e);
                    }
                }
                InstrKind::LoadLocal { dst, local, path } => {
                    let at = self.steps(path, &cur, &mut ovf_conds, &ins.span);
                    let e = format!("[{cur} EXCEPT !.{dst} = {cur}.{local}{at}]");
                    bind(&mut lets, &mut cur, e);
                }
                InstrKind::StoreLocal { local, path, value } => {
                    let e = self.ir_expr(value, &cur, &mut ovf_conds, &ins.span);
                    let at = self.steps(path, &cur, &mut ovf_conds, &ins.span);
                    {
                        let e = format!("[{cur} EXCEPT !.{local}{at} = {e}]");
                        bind(&mut lets, &mut cur, e);
                    }
                }
                InstrKind::DeferUnlock { mutex } => {
                    let e = format!(
                        "[{cur} EXCEPT !.zd = Append({cur}.zd, {})]",
                        tla_string(mutex)
                    );
                    bind(&mut lets, &mut cur, e);
                }
                InstrKind::Store { place, value } => {
                    // Evaluate operands with the registers as they are now.
                    let snap = cur.clone();
                    effect = Effect::Store(place, value, &ins.span);
                    lets.push(format!("rs == {snap}"));
                    self.heap_access(p, s, place, &lets, "rs", true);
                }
                InstrKind::MakeSlice {
                    dst,
                    elem,
                    len,
                    cap,
                } => {
                    let n = self.ir_expr(len, &cur, &mut ovf_conds, &ins.span);
                    let k = self.ir_expr(cap, &cur, &mut ovf_conds, &ins.span);
                    effect = Effect::Heap;
                    lets.push("slot == FreeSlot(hp)".into());
                    lets.push(format!(
                        "nhp == IF {k} = 0 THEN hp ELSE Put(hp, slot, [i \\in 1..{k} |-> {}])",
                        value(&Value::zero(elem))
                    ));
                    let e = format!(
                        "[{cur} EXCEPT !.{dst} = IF {k} = 0 THEN EmptySlice ELSE [a |-> slot, o |-> 0, n |-> {n}, c |-> {k}]]"
                    );
                    bind(&mut lets, &mut cur, e);
                }
                InstrKind::MakeMap { dst } => {
                    effect = Effect::Heap;
                    lets.push("slot == FreeSlot(hp)".into());
                    lets.push("nhp == Put(hp, slot, <<[k \\in {} |-> 0]>>)".into());
                    let e = format!("[{cur} EXCEPT !.{dst} = [a |-> slot]]");
                    bind(&mut lets, &mut cur, e);
                }
                InstrKind::MapGet {
                    dst,
                    ok,
                    map,
                    key,
                    elem,
                } => {
                    let m = self.ir_expr(map, &cur, &mut ovf_conds, &ins.span);
                    let k = self.ir_expr(key, &cur, &mut ovf_conds, &ins.span);
                    self.map_access(p, s, &m, &lets, false);
                    let found = format!("{k} \\in Keys({m}, hp)");
                    let ok = ok
                        .as_ref()
                        .map(|r| format!(", !.{r} = ({found})"))
                        .unwrap_or_default();
                    let e = format!(
                        "[{cur} EXCEPT !.{dst} = IF {found} THEN hp[{m}.a][1][{k}] ELSE {}{ok}]",
                        value(&Value::zero(elem))
                    );
                    bind(&mut lets, &mut cur, e);
                }
                InstrKind::MapSet { map, key, value } => {
                    let m = self.ir_expr(map, &cur, &mut ovf_conds, &ins.span);
                    let k = self.ir_expr(key, &cur, &mut ovf_conds, &ins.span);
                    let v = self.ir_expr(value, &cur, &mut ovf_conds, &ins.span);
                    self.map_access(p, s, &m, &lets, true);
                    lets.push(format!(
                        "nhp == [hp EXCEPT ![{m}.a][1] = ({k} :> {v}) @@ @]"
                    ));
                    effect = Effect::MapSet(m, &ins.span);
                }
                InstrKind::MapDelete { map, key } => {
                    let m = self.ir_expr(map, &cur, &mut ovf_conds, &ins.span);
                    let k = self.ir_expr(key, &cur, &mut ovf_conds, &ins.span);
                    self.map_access(p, s, &m, &lets, true);
                    lets.push(format!(
                        "nhp == IF {m}.a = 0 THEN hp ELSE [hp EXCEPT ![{m}.a][1] = Without(@, {k})]"
                    ));
                    effect = Effect::Heap;
                    // A key added again later is a new entry.
                    let mut forget = Vec::new();
                    for it in p.map_iterations() {
                        let same = self.ir_expr(it.map, &cur, &mut ovf_conds, &ins.span);
                        for r in [it.todo, it.seen] {
                            forget.push(format!(
                                "!.{r} = IF {same}.a = {m}.a THEN @ \\ {{{k}}} ELSE @"
                            ));
                        }
                    }
                    if !forget.is_empty() {
                        let e = format!("[{cur} EXCEPT {}]", forget.join(", "));
                        bind(&mut lets, &mut cur, e);
                    }
                }
                InstrKind::MapLen { dst, map } => {
                    let m = self.ir_expr(map, &cur, &mut ovf_conds, &ins.span);
                    self.map_access(p, s, &m, &lets, false);
                    let e = format!("[{cur} EXCEPT !.{dst} = Cardinality(Keys({m}, hp))]");
                    bind(&mut lets, &mut cur, e);
                }
                InstrKind::MapRange { map, todo, seen } => {
                    let m = self.ir_expr(map, &cur, &mut ovf_conds, &ins.span);
                    self.map_access(p, s, &m, &lets, false);
                    let e = format!("[{cur} EXCEPT !.{todo} = Keys({m}, hp), !.{seen} = {{}}]");
                    bind(&mut lets, &mut cur, e);
                }
                InstrKind::MapNext {
                    map,
                    todo,
                    seen,
                    ok,
                    key,
                    value: val,
                } => {
                    // First in its step, so the registers are the caller's.
                    let m = self.ir_expr(map, "fr[c].r", &mut ovf_conds, &ins.span);
                    self.map_access(p, s, &m, &lets, false);
                    choice = Some(format!(
                        "NextKeys(Keys({m}, hp), fr[c].r.{todo}, fr[c].r.{seen})"
                    ));
                    let zero = |r: &String| {
                        let ty = p.registers.iter().find(|x| x.id == *r);
                        value(&Value::zero(&ty.expect("validated").ty))
                    };
                    let mut end = vec![format!("!.{ok} = FALSE")];
                    let mut go = vec![
                        format!("!.{ok} = TRUE"),
                        format!("!.{seen} = @ \\cup {{ch[1]}}"),
                        format!("!.{key} = ch[1]"),
                    ];
                    if let Some(v) = val {
                        go.push(format!("!.{v} = hp[{m}.a][1][ch[1]]"));
                    }
                    for r in [todo, seen, key].into_iter().chain(val) {
                        end.push(format!("!.{r} = {}", zero(r)));
                    }
                    let e = format!(
                        "IF ch = <<>> THEN [{cur} EXCEPT {}] ELSE [{cur} EXCEPT {}]",
                        end.join(", "),
                        go.join(", ")
                    );
                    bind(&mut lets, &mut cur, e);
                }
                InstrKind::Lock { mutex } => effect = Effect::Lock(mutex),
                InstrKind::AnnounceLock { mutex } => effect = Effect::AnnounceLock(mutex),
                InstrKind::LockShared { mutex } => effect = Effect::LockShared(mutex),
                InstrKind::GroupWait { group } => effect = Effect::GroupWait(group),
                InstrKind::GroupAdd { group, delta } => {
                    let d = self.ir_expr(delta, &cur, &mut ovf_conds, &ins.span);
                    effect = Effect::GroupAdd(group, d, &ins.span);
                }
                InstrKind::UnlockShared { mutex } => {
                    effect = Effect::UnlockShared(mutex, &ins.span);
                }
                InstrKind::Atomic {
                    place,
                    old,
                    value,
                    expect,
                    swapped,
                } => {
                    let src = self.place_read(place, &cur, &mut ovf_conds, &ins.span);
                    let hit = expect.as_ref().map(|e| {
                        let e = self.ir_expr(e, &cur, &mut ovf_conds, &ins.span);
                        format!("({src} = {e})")
                    });
                    let hit = hit.unwrap_or_else(|| "TRUE".into());
                    let ok = swapped
                        .as_ref()
                        .map(|r| format!(", !.{r} = {hit}"))
                        .unwrap_or_default();
                    // The place is evaluated with the registers before this.
                    let before = cur.clone();
                    let e = format!("[{cur} EXCEPT !.{old} = {src}{ok}]");
                    bind(&mut lets, &mut cur, e);
                    if let Some(v) = value {
                        let v = self.ir_expr(v, &cur, &mut ovf_conds, &ins.span);
                        effect = Effect::Atomic(place, before, hit, v);
                    }
                }
                InstrKind::Unlock { mutex } => effect = Effect::Unlock(mutex, &ins.span),
                InstrKind::PanicIf { .. } | InstrKind::Bound { .. } | InstrKind::RunDefers => {}
            }
        }
        let fallback = match &s.end {
            End::Term(t) => t.span().clone(),
            End::PanicIf { span, .. } | End::Bound { span, .. } => (*span).clone(),
            End::Next(_) => p.span.clone(),
        };
        let loc = loc.cloned().unwrap_or(fallback);

        let mut new_hp = None;
        let new_st = match &effect {
            Effect::Atomic(place, regs, hit, v) => {
                let new = self.field_write(place, v, regs, &mut ovf_conds, &loc);
                let new = new.expect("validated");
                if hit == "TRUE" {
                    new
                } else {
                    format!("IF {hit} THEN {new} ELSE st")
                }
            }
            Effect::Store(place, value, span) => {
                let v = self.ir_expr(value, "rs", &mut ovf_conds, span);
                match place {
                    Place::Field { .. } | Place::Index { .. } | Place::Path { .. } => self
                        .field_write(place, &v, "rs", &mut ovf_conds, span)
                        .expect("not a heap place"),
                    Place::Elem { slice, index, path } => {
                        let x = self.ir_expr(slice, "rs", &mut ovf_conds, span);
                        let i = self.ir_expr(index, "rs", &mut ovf_conds, span);
                        let at = self.steps(path, "rs", &mut ovf_conds, span);
                        new_hp = Some(format!("[hp EXCEPT ![{x}.a][{x}.o + {i} + 1]{at} = {v}]"));
                        "st".to_string()
                    }
                }
            }
            _ => "st".to_string(),
        };
        let new_locks = match &effect {
            Effect::Lock(m) if self.is_rw(m) => format!("[locks EXCEPT !.{m}.h = TRUE]"),
            Effect::Lock(m) => format!("[locks EXCEPT !.{m} = c]"),
            Effect::Unlock(m, _) if self.is_rw(m) => format!("[locks EXCEPT !.{m} = RwFree]"),
            Effect::Unlock(m, _) => format!("[locks EXCEPT !.{m} = 0]"),
            Effect::AnnounceLock(m) => format!("[locks EXCEPT !.{m}.w = c]"),
            Effect::LockShared(m) => format!("[locks EXCEPT !.{m}.r = @ + 1]"),
            Effect::GroupAdd(g, d, _) => format!("[locks EXCEPT !.{g} = ClampNonNeg(@ + {d})]"),
            Effect::UnlockShared(m, _) => format!("[locks EXCEPT !.{m}.r = ClampNonNeg(@ - 1)]"),
            _ => "locks".to_string(),
        };

        // Compute the outcome first: it may add overflow conditions.
        let outcome = match &effect {
            Effect::Unlock(m, span) | Effect::UnlockShared(m, span) => {
                let next = match &s.end {
                    End::Next(l) => l.clone(),
                    _ => unreachable!("unlock always ends a step with Next"),
                };
                let cont = self.continue_outcome(p, &next, &cur, &loc);
                let (free, message) = match &effect {
                    Effect::UnlockShared(..) => (
                        format!("locks.{m}.r = 0"),
                        potoca_ir::interp::RUNLOCK_OF_UNLOCKED,
                    ),
                    _ if self.is_rw(m) => (
                        format!("~locks.{m}.h"),
                        potoca_ir::interp::UNLOCK_OF_UNLOCKED_RW,
                    ),
                    _ => (format!("locks.{m} = 0"), "sync: unlock of unlocked mutex"),
                };
                let panic = self.panic_outcome(p, message, span);
                format!("IF {free} THEN {panic} ELSE {cont}")
            }
            Effect::GroupAdd(g, d, span) => {
                let cont = self.end_outcome(p, s, &cur, &loc, &mut ovf_conds);
                let panic = self.panic_outcome(p, potoca_ir::interp::NEGATIVE_GROUP, span);
                format!("IF locks.{g} + {d} < 0 THEN {panic} ELSE {cont}")
            }
            Effect::MapSet(m, span) => {
                let max = self.c.max_len.expect("checked in generate");
                let cut = self.cut_outcome(p, span);
                let cont = self.end_outcome(p, s, &cur, &loc, &mut ovf_conds);
                format!("IF Cardinality(Keys({m}, nhp)) > {max} THEN {cut} ELSE {cont}")
            }
            _ => self.end_outcome(p, s, &cur, &loc, &mut ovf_conds),
        };

        self.w(format!("S_{}_{}(c) ==", p.name, s.label));
        self.w(format!("    /\\ fr[c].proc = {}", tla_string(&p.name)));
        self.w(format!("    /\\ fr[c].pc = {}", tla_string(&s.label)));
        let waits_for = match &effect {
            Effect::Lock(m) if self.is_rw(m) => Some(format!("locks.{m}.r")),
            Effect::Lock(m) => Some(format!("locks.{m}")),
            Effect::AnnounceLock(m) | Effect::LockShared(m) => Some(format!("locks.{m}.w")),
            Effect::GroupWait(g) => Some(format!("locks.{g}")),
            _ => None,
        };
        // An idle caller can still make the call that ends the wait. With
        // several callers so can other clients, unless this one keeps a lock.
        let stuck = match &effect {
            Effect::GroupWait(_) if self.c.callers > 1 => {
                let mut held: Vec<String> = self
                    .mutexes
                    .iter()
                    .map(|m| format!("locks.{m} = c"))
                    .collect();
                for m in &self.rw_mutexes {
                    held.push(format!("locks.{m}.w = c \\/ locks.{m}.r > 0"));
                }
                if held.is_empty() {
                    held.push("FALSE".into());
                }
                format!(
                    " /\\ (\\A d \\in Callers : fr[d].proc # \"idle\") /\\ ({})",
                    held.join(" \\/ ")
                )
            }
            _ => String::new(),
        };
        if let Some(lock) = waits_for {
            self.w(format!("    /\\ {lock} = 0"));
            self.blocked.push(format!(
                "(fr[c].proc = {} /\\ fr[c].pc = {} /\\ {lock} # 0{stuck})",
                tla_string(&p.name),
                tla_string(&s.label)
            ));
        }
        self.w(if self.reading {
            "    /\\ calls' = calls"
        } else {
            "    /\\ UNCHANGED <<calls, clk>>"
        });
        let choose = choice
            .map(|set| format!("\\E ch \\in {set} :\n       "))
            .unwrap_or_default();
        let mut lets_all = vec!["r0 == fr[c].r".to_string()];
        lets_all.extend(lets);
        lets_all.push(format!("nst == {new_st}"));
        if self.heap && !matches!(effect, Effect::Heap | Effect::MapSet(..)) {
            lets_all.push(format!("nhp == {}", new_hp.as_deref().unwrap_or("hp")));
        }
        self.w(format!(
            "    /\\ {choose}LET {}",
            lets_all.join("\n           ")
        ));
        self.w("       IN");
        self.w("       /\\ st' = nst");
        if self.reading {
            self.w(format!("       /\\ clk' = [clk EXCEPT !.{NOW} = ch]"));
        }
        if self.heap {
            let returns = matches!(&s.end, End::Term(Terminator::Return { .. }));
            self.w(if returns {
                "       /\\ hp' = Collect(nhp, Live(nst, c))"
            } else {
                "       /\\ hp' = nhp"
            });
        }
        self.w(format!("       /\\ locks' = {new_locks}"));
        if ovf_conds.is_empty() {
            self.w("       /\\ ovf' = ovf");
        } else {
            let mut e = "ovf".to_string();
            for (cond, span) in ovf_conds.iter().rev() {
                e = format!(
                    "IF {cond} THEN [c |-> c, msg |-> \"integer overflow\", file |-> {}, line |-> {}] ELSE {e}",
                    tla_string(&span.file),
                    span.line
                );
            }
            self.w(format!("       /\\ ovf' = IF ovf.c # 0 THEN ovf ELSE {e}"));
        }
        self.w(format!("       /\\ ({outcome})"));
        self.w("");
        self.reading = false;
    }

    fn cut_outcome(&self, p: &Procedure, span: &Span) -> String {
        let rec = self.last_record("cut", &p.name, "<<>>", "<<>>", span, "FALSE");
        format!(
            "(fr' = [fr EXCEPT ![c].proc = \"<cut>\", ![c].pc = \"\"] /\\ pnc' = pnc{} /\\ last' = {rec})",
            self.same_bad()
        )
    }

    fn continue_outcome(&self, p: &Procedure, label: &str, regs: &str, loc: &Span) -> String {
        let rec = self.last_record("step", &p.name, "<<>>", "<<>>", loc, "FALSE");
        format!(
            "(fr' = [fr EXCEPT ![c].pc = {}, ![c].r = {regs}] /\\ pnc' = pnc{} /\\ last' = {rec})",
            tla_string(label),
            self.same_bad()
        )
    }

    fn jump_outcome(
        &self,
        p: &Procedure,
        t: &potoca_ir::Target,
        regs: &str,
        loc: &Span,
        ovf: &mut Vec<(String, Span)>,
    ) -> String {
        let r = if t.moves.is_empty() {
            regs.to_string()
        } else {
            let parts: Vec<String> = t
                .moves
                .iter()
                .map(|mv| format!("!.{} = {}", mv.dst, self.ir_expr(&mv.value, regs, ovf, loc)))
                .collect();
            format!("[{regs} EXCEPT {}]", parts.join(", "))
        };
        self.continue_outcome(p, &format!("b{}s0", t.block), &r, loc)
    }

    fn end_outcome(
        &self,
        p: &Procedure,
        s: &Step<'_>,
        regs: &str,
        loc: &Span,
        ovf: &mut Vec<(String, Span)>,
    ) -> String {
        match &s.end {
            End::Next(label) => self.continue_outcome(p, label, regs, loc),
            End::Bound { len, span, next } => {
                let n = self.ir_expr(len, regs, ovf, span);
                let max = self.c.max_len.expect("checked in generate");
                let cut = self.cut_outcome(p, span);
                let cont = self.continue_outcome(p, next, regs, loc);
                format!("IF {n} > {max} THEN {cut} ELSE {cont}")
            }
            End::PanicIf {
                cond,
                message,
                span,
                next,
            } => {
                let c = self.ir_expr(cond, regs, ovf, span);
                let panic = self.panic_outcome(p, message, span);
                let cont = self.continue_outcome(p, next, regs, loc);
                format!("IF {c} THEN {panic} ELSE {cont}")
            }
            End::Term(t) => match t {
                Terminator::Jump { target, .. } => self.jump_outcome(p, target, regs, loc, ovf),
                Terminator::Branch {
                    cond,
                    then_target,
                    else_target,
                    span,
                } => {
                    let c = self.ir_expr(cond, regs, ovf, span);
                    let a = self.jump_outcome(p, then_target, regs, loc, ovf);
                    let b = self.jump_outcome(p, else_target, regs, loc, ovf);
                    format!("IF {c} THEN {a} ELSE {b}")
                }
                Terminator::Return { values, span } => {
                    let raw: Vec<String> = values
                        .iter()
                        .map(|v| self.ir_expr(v, regs, ovf, span))
                        .collect();
                    let vals: Vec<String> = raw
                        .iter()
                        .enumerate()
                        .map(|(i, e)| match p.results.get(i) {
                            Some(ty) => deep(ty, e, "nhp"),
                            None => e.clone(),
                        })
                        .collect();
                    let (bad, hit) = self.ensures_outcome(p);
                    let chg = if self.opts.track_changes {
                        format!("{} # fr[c].s0", self.observed("nst", "nhp"))
                    } else {
                        "FALSE".to_string()
                    };
                    let mut rec = self.last_record(
                        "return",
                        &p.name,
                        "<<>>",
                        &format!("<<{}>>", vals.join(", ")),
                        span,
                        &chg,
                    );
                    if !hit.is_empty() {
                        rec = format!("({rec} @@ [hit |-> {hit}])");
                    }
                    let out = format!(
                        "(fr' = [fr EXCEPT ![c] = Idle] /\\ pnc' = pnc{bad} /\\ last' = {rec})"
                    );
                    let used = self
                        .c
                        .action(&p.name)
                        .is_some_and(|a| !a.ensures.is_empty());
                    if !used || raw.is_empty() {
                        return out;
                    }
                    let lets: Vec<String> = (1..)
                        .zip(&raw)
                        .map(|(i, e)| format!("res_{i} == {e}"))
                        .collect();
                    format!("(LET {} IN {out})", lets.join(" "))
                }
                Terminator::Panic { message, span } => self.panic_outcome(p, message, span),
            },
        }
    }

    fn place_read(
        &self,
        place: &Place,
        regs: &str,
        ovf: &mut Vec<(String, Span)>,
        span: &Span,
    ) -> String {
        match place {
            Place::Field { field } => format!("st.{field}"),
            Place::Index { field, index } => {
                format!("st.{field}[{}]", self.ir_expr(index, regs, ovf, span))
            }
            Place::Path { field, path } => {
                format!("st.{field}{}", self.steps(path, regs, ovf, span))
            }
            Place::Elem { slice, index, path } => {
                let x = self.ir_expr(slice, regs, ovf, span);
                let i = self.ir_expr(index, regs, ovf, span);
                let at = self.steps(path, regs, ovf, span);
                format!("hp[{x}.a][{x}.o + {i} + 1]{at}")
            }
        }
    }

    fn has_ensures(&self) -> bool {
        self.c.actions.iter().any(|a| !a.ensures.is_empty())
    }

    /// ` /\\ bad' = bad` in models with postconditions.
    fn same_bad(&self) -> &'static str {
        if self.has_ensures() {
            " /\\ bad' = bad"
        } else {
            ""
        }
    }

    /// The update of `bad` when `p` returns and, to look for vacuity, the
    /// postconditions that say something about this return.
    fn ensures_outcome(&self, p: &Procedure) -> (String, String) {
        let Some(a) = self.c.action(&p.name).filter(|a| !a.ensures.is_empty()) else {
            return (self.same_bad().into(), String::new());
        };
        let (mut bad, mut hit) = (String::from(" /\\ bad' = bad"), Vec::new());
        // Offsets are unique within one expression only.
        let mut first = 0;
        for e in &a.ensures {
            let olds: Vec<usize> = std::iter::repeat_n(usize::MAX, first)
                .chain(expr::olds(&e.expr).iter().map(|o| o.span.0))
                .collect();
            first = olds.len();
            let at = At {
                st: "nst",
                hp: "nhp",
                param: "fr[c].r.p_",
                result: "res_",
                olds: &olds,
            };
            let name = tla_string(&e.name);
            // Without a value it ensures nothing.
            let holds = match defined(&e.expr, &at) {
                None => tr(&e.expr, &at),
                Some(d) => format!("{d} /\\ {}", tr(&e.expr, &at)),
            };
            let _ = write!(bad, " \\cup (IF {holds} THEN {{}} ELSE {{{name}}})");
            hit.push(match &e.expr.kind {
                ExprKind::Binary(BinaryOp::Implies, when, _) => {
                    format!("(IF {} THEN {{{name}}} ELSE {{}})", tr(when, &at))
                }
                _ => format!("{{{name}}}"),
            });
        }
        let hit = if self.opts.track_changes {
            hit.join(" \\cup ")
        } else {
            String::new()
        };
        (bad, hit)
    }

    fn has_locks(&self) -> bool {
        !(self.mutexes.is_empty() && self.rw_mutexes.is_empty())
    }

    fn is_rw(&self, mutex: &str) -> bool {
        self.rw_mutexes.iter().any(|m| m == mutex)
    }

    /// The state after writing `v` to a place in it; `None` for the heap.
    fn field_write(
        &self,
        place: &Place,
        v: &str,
        regs: &str,
        ovf: &mut Vec<(String, Span)>,
        span: &Span,
    ) -> Option<String> {
        Some(match place {
            Place::Field { field } => format!("[st EXCEPT !.{field} = {v}]"),
            Place::Index { field, index } => {
                let i = self.ir_expr(index, regs, ovf, span);
                format!("[st EXCEPT !.{field}[{i}] = {v}]")
            }
            Place::Path { field, path } => {
                let at = self.steps(path, regs, ovf, span);
                format!("[st EXCEPT !.{field}{at} = {v}]")
            }
            Place::Elem { .. } => return None,
        })
    }

    /// `, hp` in models with a heap, for lists of variables.
    fn hp(&self) -> &'static str {
        if self.heap { ", hp" } else { "" }
    }

    /// What a client can observe of the state, to tell whether a call changed
    /// it: with slices and maps, that includes the elements they refer to.
    fn observed(&self, st: &str, hp: &str) -> String {
        if !self.heap {
            return st.to_string();
        }
        let mut refs = Vec::new();
        for f in &self.m.state.fields {
            if let FieldKind::Data { ty } = &f.kind {
                refs_in(ty, &format!("{st}.{}", f.name), &mut refs);
            }
        }
        let mut parts = vec![st.to_string()];
        parts.extend(refs.iter().map(|(e, ty)| deep(ty, e, hp)));
        format!("<<{}>>", parts.join(", "))
    }

    /// The arrays that the state and the running calls refer to.
    fn roots(&mut self) {
        let ids = |refs: Vec<(String, &Type)>| {
            let v: Vec<String> = refs.iter().map(|(e, _)| format!("{e}.a")).collect();
            format!("{{{}}}", v.join(", "))
        };
        let mut state = Vec::new();
        for f in &self.m.state.fields {
            if let FieldKind::Data { ty } = &f.kind {
                refs_in(ty, &format!("s.{}", f.name), &mut state);
            }
        }
        let mut cases = Vec::new();
        for a in &self.c.actions {
            let p = self.m.procedure(&a.name).expect("checked in generate");
            let mut regs = Vec::new();
            for r in &p.registers {
                refs_in(&r.ty, &format!("fr[d].r.{}", r.id), &mut regs);
            }
            for l in &p.locals {
                refs_in(&l.ty, &format!("fr[d].r.{}", l.id), &mut regs);
            }
            if !regs.is_empty() {
                cases.push(format!(
                    "fr[d].proc = {} -> {}",
                    tla_string(&p.name),
                    ids(regs)
                ));
            }
        }
        if cases.is_empty() {
            // No action refers to an array, and CASE cannot start with OTHER.
            self.w("FrameRoots(d) == {}");
        } else {
            cases.push("OTHER -> {}".into());
            self.w(format!("FrameRoots(d) == CASE {}", cases.join("\n    [] ")));
        }
        self.w(format!(
            "Live(s, c) == {} \\cup UNION {{FrameRoots(d) : d \\in Callers \\ {{c}}}}",
            ids(state)
        ));
    }

    fn map_access(&mut self, p: &Procedure, s: &Step<'_>, map: &str, lets: &[String], write: bool) {
        let mut all = vec!["r0 == fr[c].r".to_string()];
        all.extend_from_slice(lets);
        self.heap_accesses.push(HeapAccess {
            proc: p.name.clone(),
            label: s.label.clone(),
            location: format!("LET {} IN MapAt({map}, c)", all.join(" ")),
            write,
        });
    }

    fn heap_access(
        &mut self,
        p: &Procedure,
        s: &Step<'_>,
        place: &Place,
        lets: &[String],
        regs: &str,
        write: bool,
    ) {
        let Place::Elem { slice, index, path } = place else {
            return;
        };
        let mut ignored = Vec::new();
        let span = Span::default();
        let x = self.ir_expr(slice, regs, &mut ignored, &span);
        let i = self.ir_expr(index, regs, &mut ignored, &span);
        let mut all = vec!["r0 == fr[c].r".to_string()];
        all.extend_from_slice(lets);
        self.heap_accesses.push(HeapAccess {
            proc: p.name.clone(),
            label: s.label.clone(),
            location: format!(
                "LET {} IN <<{x}.a, {x}.o + {i}, {}>>",
                all.join(" "),
                tla_string(&field_path(path))
            ),
            write,
        });
    }

    /// `.a[i].b`, as used after a value and in `EXCEPT`.
    fn steps(
        &self,
        path: &[potoca_ir::Step],
        regs: &str,
        ovf: &mut Vec<(String, Span)>,
        span: &Span,
    ) -> String {
        path.iter()
            .map(|s| match s {
                potoca_ir::Step::Field { name } => format!(".{name}"),
                potoca_ir::Step::Index { index } => {
                    format!("[{}]", self.ir_expr(index, regs, ovf, span))
                }
            })
            .collect()
    }

    fn wrap(&self, raw: String, ty: &Type, ovf: &mut Vec<(String, Span)>, span: &Span) -> String {
        if *ty == Type::Duration {
            return format!("Span({raw})");
        }
        let Type::Int { bits, signed, .. } = ty else {
            return raw;
        };
        // Plain `+`, `-` and `*` wrap to the type. When NoOverflow is on, a
        // result outside the type is a violation in every language, including
        // Rust release builds. Explicit `wrapping_*` is lowered as Convert,
        // which wraps without this check.
        let check = self.c.checks.no_overflow;
        if *bits <= 16 {
            let (lo, hi) = ty.int_range().expect("int");
            if check {
                ovf.push((
                    format!("({raw} < {} \\/ {raw} > {})", int_lit(lo), int_lit(hi)),
                    span.clone(),
                ));
            }
            format!("Wrap({raw}, {}, {})", int_lit(lo), 1i128 << bits)
        } else if *signed {
            // 32/64-bit signed: TLC itself stops with an overflow error past
            // 2^31, which Potoca reports as INCONCLUSIVE.
            raw
        } else if check {
            ovf.push((format!("({raw} < 0)"), span.clone()));
            format!("ClampNonNeg({raw})")
        } else {
            format!("Unrepresentable({raw})")
        }
    }

    fn ir_expr(&self, e: &Expr, regs: &str, ovf: &mut Vec<(String, Span)>, span: &Span) -> String {
        match e {
            Expr::Const { value: v, .. } => value(v),
            Expr::Reg { id } => format!("{regs}.{id}"),
            Expr::Param { name } => format!("{regs}.p_{name}"),
            Expr::Unary { op, ty, operand } => {
                let x = self.ir_expr(operand, regs, ovf, span);
                match op {
                    UnOp::Neg => self.wrap(format!("(-{x})"), ty, ovf, span),
                    UnOp::Not => format!("(~{x})"),
                    UnOp::Len => format!("{x}.n"),
                    UnOp::Cap => format!("{x}.c"),
                    UnOp::IsNil => format!("({x}.a = 0)"),
                    UnOp::ArrayId => format!("{x}.a"),
                    UnOp::Offset => format!("{x}.o"),
                }
            }
            Expr::Reslice {
                operand,
                low,
                high,
                max,
            } => {
                let args: Vec<String> = [operand, low, high, max]
                    .into_iter()
                    .map(|e| self.ir_expr(e, regs, ovf, span))
                    .collect();
                format!("Reslice({})", args.join(", "))
            }
            Expr::GrowCap { cap, need, sizes } => {
                // `need` is within the bound, and `cap` below it.
                let max = 2 * self.c.max_len.unwrap_or(0) as usize;
                let table: Vec<String> = (0..=max)
                    .map(|n| sizes.get(n).map_or(n, |s| *s as usize).to_string())
                    .collect();
                format!(
                    "GrowCap({}, {}, <<{}>>)",
                    self.ir_expr(cap, regs, ovf, span),
                    self.ir_expr(need, regs, ovf, span),
                    table.join(", ")
                )
            }
            Expr::Project { operand, path } => {
                let x = self.ir_expr(operand, regs, ovf, span);
                // A literal must be parenthesised before it is applied.
                let x = match **operand {
                    Expr::Reg { .. } | Expr::Param { .. } => x,
                    _ => format!("({x})"),
                };
                format!("{x}{}", self.steps(path, regs, ovf, span))
            }
            Expr::StructLit { ty, fields } => {
                let Type::Struct { fields: decl, .. } = ty else {
                    unreachable!("the frontend builds structs only")
                };
                record(
                    decl.iter()
                        .zip(fields)
                        .map(|(d, e)| (d.name.as_str(), self.ir_expr(e, regs, ovf, span))),
                )
            }
            Expr::ArrayLit { elems } => {
                if elems.is_empty() {
                    return "<<>>".into();
                }
                let parts: Vec<String> = elems
                    .iter()
                    .enumerate()
                    .map(|(i, e)| format!("{i} :> {}", self.ir_expr(e, regs, ovf, span)))
                    .collect();
                format!("({})", parts.join(" @@ "))
            }
            Expr::ErrorWrap { id, inner } => format!(
                "WrapErr({}, {})",
                error_id(id),
                self.ir_expr(inner, regs, ovf, span)
            ),
            Expr::ErrorIs { operand, target } => format!(
                "ErrIs({}, {})",
                self.ir_expr(operand, regs, ovf, span),
                value(&Value::Error(target.clone()))
            ),
            Expr::Convert { to, operand } => {
                let x = self.ir_expr(operand, regs, ovf, span);
                // Conversions wrap silently in Go and are not overflow bugs.
                let Type::Int { bits, .. } = to else { return x };
                if *bits <= 16 {
                    let (lo, _) = to.int_range().expect("int");
                    format!("Wrap({x}, {}, {})", int_lit(lo), 1i128 << bits)
                } else if matches!(to, Type::Int { signed: false, .. }) {
                    format!("Unrepresentable({x})")
                } else {
                    x
                }
            }
            Expr::Binary { op, ty, lhs, rhs } => {
                if matches!(op, BinOp::Eq | BinOp::Ne)
                    && let Some(folded) =
                        self.fold_unrepresentable_eq(*op, lhs, rhs, regs, ovf, span)
                {
                    return folded;
                }
                let a = self.ir_expr(lhs, regs, ovf, span);
                let b = self.ir_expr(rhs, regs, ovf, span);
                let unsigned = matches!(ty, Type::Int { signed: false, .. });
                match op {
                    BinOp::Add => self.wrap(format!("({a} + {b})"), ty, ovf, span),
                    BinOp::Sub => self.wrap(format!("({a} - {b})"), ty, ovf, span),
                    BinOp::Mul => self.wrap(format!("({a} * {b})"), ty, ovf, span),
                    BinOp::TimeAdd => format!("TimeAdd({a}, {b})"),
                    BinOp::TimeSub => format!("TimeSub({a}, {b})"),
                    BinOp::TimeRatio => {
                        self.wrap(format!("GoDiv(Span({a}), Span({b}))"), ty, ovf, span)
                    }
                    BinOp::Div if *ty == Type::Duration => format!("SpanDiv({a}, {b})"),
                    // Without a sign neither can overflow. A check would also
                    // divide where the program does not, as next to `b # 0`.
                    BinOp::Div if unsigned => format!("GoDiv({a}, {b})"),
                    BinOp::Rem if unsigned => format!("GoRem({a}, {b})"),
                    BinOp::Div => self.wrap(format!("GoDiv({a}, {b})"), ty, ovf, span),
                    BinOp::Rem => self.wrap(format!("GoRem({a}, {b})"), ty, ovf, span),
                    BinOp::Eq => format!("({a} = {b})"),
                    BinOp::Ne => format!("({a} # {b})"),
                    BinOp::Lt => format!("({a} < {b})"),
                    BinOp::Le => format!("({a} <= {b})"),
                    BinOp::Gt => format!("({a} > {b})"),
                    BinOp::Ge => format!("({a} >= {b})"),
                    BinOp::And => format!("({a} /\\ {b})"),
                    BinOp::Or => format!("({a} \\/ {b})"),
                }
            }
        }
    }

    fn fold_unrepresentable_eq(
        &self,
        op: BinOp,
        lhs: &Expr,
        rhs: &Expr,
        regs: &str,
        ovf: &mut Vec<(String, Span)>,
        span: &Span,
    ) -> Option<String> {
        let left = int_const(lhs);
        let right = int_const(rhs);
        let left_out = left.is_some_and(outside_tlc);
        let right_out = right.is_some_and(outside_tlc);
        if !left_out && !right_out {
            return None;
        }
        if let (Some(a), Some(b)) = (left, right) {
            let equal = a == b;
            let holds = match op {
                BinOp::Eq => equal,
                BinOp::Ne => !equal,
                _ => return None,
            };
            if holds {
                return Some("TRUE".into());
            }
            return Some("FALSE".into());
        }
        let (constant, other) = if left_out {
            (left?, rhs)
        } else {
            (right?, lhs)
        };
        let x = self.ir_expr(other, regs, ovf, span);
        // `-2^31` is held by TLC and is the only held integer below `-2^31+1`.
        if constant == TLC_HELD_MIN {
            return match op {
                BinOp::Eq => Some(format!("({x} < {})", int_lit(TLC_INT_MIN))),
                BinOp::Ne => Some(format!("({x} >= {})", int_lit(TLC_INT_MIN))),
                _ => None,
            };
        }
        if !unheld_by_tlc(constant) {
            return None;
        }
        // Evaluate the other operand. A held integer equals itself, and a
        // value outside TLC's range stops the run instead of wrapping.
        match op {
            BinOp::Eq => Some(format!("(({x} = {x}) /\\ FALSE)")),
            BinOp::Ne => Some(format!("({x} = {x})")),
            _ => None,
        }
    }

    fn footer(&mut self) -> Vec<Property> {
        let bounded = self.c.actions.iter().any(|a| {
            let p = self.m.procedure(&a.name).expect("checked in generate");
            p.instrs().any(InstrKind::grows)
        });
        if bounded {
            self.w("WithinBound == \\A c \\in Callers : fr[c].proc # \"<cut>\"");
        }
        self.w("Next ==");
        self.w("    /\\ pnc.c = 0  \\* an unrecovered panic stops the whole program");
        if bounded {
            self.w("    /\\ WithinBound  \\* explored no further than model.max_len");
        }
        self.w("    /\\ \\E c \\in Callers :");
        let actions = std::mem::take(&mut self.step_actions);
        for a in &actions {
            self.w(format!("        \\/ {a}"));
        }
        self.w("");
        self.w("Quiescent == \\A c \\in Callers : fr[c].proc = \"<idle>\"");
        self.w("Healthy == pnc.c = 0 /\\ ovf.c = 0");
        self.w(if bounded {
            "Busy(c) == fr[c].proc \\notin {\"<idle>\", \"<panicked>\"} \\/ ~WithinBound"
        } else {
            "Busy(c) == fr[c].proc \\notin {\"<idle>\", \"<panicked>\"}"
        });
        let blocked = if self.blocked.is_empty() {
            "FALSE".to_string()
        } else {
            self.blocked.join("\n    \\/ ")
        };
        self.w(format!("Blocked(c) ==\n    \\/ {blocked}"));
        self.w("");

        let mut props = Vec::new();
        if bounded {
            props.push(Property {
                tla_name: "WithinBound".into(),
                kind: PropertyKind::Bound,
            });
        }
        let checks = &self.c.checks;
        self.w("\\* Built-in properties.");
        if checks.no_panic {
            self.w("NoPanic == pnc.c = 0");
            props.push(Property {
                tla_name: "NoPanic".into(),
                kind: PropertyKind::Builtin("NoPanic"),
            });
        }
        if checks.no_overflow {
            self.w("NoOverflow == ovf.c = 0");
            props.push(Property {
                tla_name: "NoOverflow".into(),
                kind: PropertyKind::Builtin("NoOverflow"),
            });
        }
        if checks.no_deadlock && (self.has_locks() || !self.groups.is_empty()) {
            self.w("NoDeadlock == (pnc.c = 0 /\\ \\E c \\in Callers : Busy(c)) => (\\E c \\in Callers : Busy(c) /\\ ~Blocked(c))");
            if !self.has_locks() {
                // A wait group may be left above zero: another call ends it.
            } else if self.rw_mutexes.is_empty() && self.groups.is_empty() {
                self.w(
                    "NoLockLeak == (Quiescent /\\ Healthy) => (\\A m \\in DOMAIN locks : locks[m] = 0)",
                );
            } else {
                let free: Vec<String> = (self.mutexes.iter().map(|m| format!("locks.{m} = 0")))
                    .chain(
                        self.rw_mutexes
                            .iter()
                            .map(|m| format!("locks.{m} = RwFree")),
                    )
                    .collect();
                self.w(format!(
                    "NoLockLeak == (Quiescent /\\ Healthy) => ({})",
                    free.join(" /\\ ")
                ));
            }
            props.push(Property {
                tla_name: "NoDeadlock".into(),
                kind: PropertyKind::Builtin("NoDeadlock"),
            });
            if self.has_locks() {
                props.push(Property {
                    tla_name: "NoLockLeak".into(),
                    kind: PropertyKind::Builtin("NoLockLeak"),
                });
            }
        }
        if checks.no_data_race && self.c.callers > 1 {
            // Two callers both about to access the same field, one of them
            // writing: neither access happens-before the other, so the Go
            // memory model calls it a data race. Mutex-protected accesses
            // can never be pending together. Arrays are compared per field,
            // not per element (conservative).
            let at = |v: &[(String, String)], c: &str| -> String {
                if v.is_empty() {
                    return "FALSE".into();
                }
                v.iter()
                    .map(|(pr, l)| {
                        format!(
                            "(fr[{c}].proc = {} /\\ fr[{c}].pc = {})",
                            tla_string(pr),
                            tla_string(l)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" \\/ ")
            };
            let mut terms = Vec::new();
            let mut defs = Vec::new();
            for (group, [adds, waits]) in &self.group_steps {
                if !adds.is_empty() && !waits.is_empty() {
                    terms.push(format!(
                        "    \\* {group}: the first Add must happen before Wait\n    \\/ locks.{group} = 0 /\\ \\E c1, c2 \\in Callers : c1 # c2 /\\ ({}) /\\ ({})",
                        at(adds, "c1"),
                        at(waits, "c2")
                    ));
                }
            }
            let none = Default::default();
            for (field, (reads, writes)) in &self.accesses {
                // Atomic operations race with plain ones only.
                let (loads, updates) = self.atomics.get(field).unwrap_or(&none);
                if !updates.is_empty() && !reads.is_empty() {
                    terms.push(format!(
                        "    \\* {field}, atomic and not\n    \\/ \\E c1, c2 \\in Callers : c1 # c2 /\\ ({}) /\\ ({})",
                        at(updates, "c1"),
                        at(reads, "c2")
                    ));
                }
                if writes.is_empty() {
                    continue;
                }
                let all = [reads, writes, loads, updates];
                let all: Vec<_> = all.into_iter().flatten().cloned().collect();
                terms.push(format!(
                    "    \\* {field}\n    \\/ \\E c1, c2 \\in Callers : c1 # c2 /\\ ({}) /\\ ({})",
                    at(writes, "c1"),
                    at(&all, "c2")
                ));
            }
            if self.heap_accesses.iter().any(|a| a.write) {
                let when = |a: &HeapAccess| {
                    format!(
                        "fr[c].proc = {} /\\ fr[c].pc = {}",
                        tla_string(&a.proc),
                        tla_string(&a.label)
                    )
                };
                let cases: Vec<String> = self
                    .heap_accesses
                    .iter()
                    .map(|a| format!("{} -> {}", when(a), a.location))
                    .collect();
                let writes: Vec<String> = self
                    .heap_accesses
                    .iter()
                    .filter(|a| a.write)
                    .map(|a| format!("({})", when(a)))
                    .collect();
                defs.push(format!(
                    "HeapAt(c) == CASE {}\n    [] OTHER -> <<0, 0, \"\">>",
                    cases.join("\n    [] ")
                ));
                defs.push(format!("HeapWrite(c) == {}", writes.join(" \\/ ")));
                let what = if self.maps {
                    "elements of slices and whole maps"
                } else {
                    "elements of slices"
                };
                terms.push(format!(
                    "    \\* {what}, by address\n    \\/ \\E c1, c2 \\in Callers : c1 # c2 /\\ HeapWrite(c1) /\\ HeapAt(c1) = HeapAt(c2)"
                ));
            }
            let body = if terms.is_empty() {
                "    FALSE".to_string()
            } else {
                terms.join("\n")
            };
            for d in defs {
                self.w(d);
            }
            self.w(format!("Race ==\n{body}"));
            self.w("NoDataRace == ~Race");
            props.push(Property {
                tla_name: "NoDataRace".into(),
                kind: PropertyKind::Builtin("NoDataRace"),
            });
        }
        self.w("");
        self.w("\\* Contract invariants, checked between calls.");
        for inv in &self.c.invariants {
            let body = contract_expr(&inv.expr);
            self.w(format!("\\* {}: {}", inv.name, comment(&inv.source)));
            self.w(format!(
                "Inv_{} == (Quiescent /\\ Healthy) => {body}",
                inv.name
            ));
            props.push(Property {
                tla_name: format!("Inv_{}", inv.name),
                kind: PropertyKind::Contract(inv.name.clone()),
            });
        }
        for (a, e) in (self.c.actions.iter()).flat_map(|a| a.ensures.iter().map(move |e| (a, e))) {
            self.w(format!(
                "\\* {} ensures {}: {}",
                a.name,
                e.name,
                comment(&e.source)
            ));
            self.w(format!(
                "Post_{} == {} \\notin bad",
                e.name,
                tla_string(&e.name)
            ));
            props.push(Property {
                tla_name: format!("Post_{}", e.name),
                kind: PropertyKind::Ensures(e.name.clone()),
            });
        }
        if self.opts.track_changes {
            self.w("");
            self.w("\\* Vacuity witnesses: each is expected to be violated.");
            for a in &self.c.actions {
                let act = tla_string(&a.name);
                let returns = format!("last.ev = \"return\" /\\ last.act = {act}");
                let mut found = Vec::new();
                // Reading is a purpose too, when something is said about it.
                if a.ensures.is_empty() {
                    let name = format!("Vac_{}", a.name);
                    let e = format!("{returns} /\\ last.chg");
                    found.push((name, e, Witness::Effective(a.name.clone())));
                }
                if a.requires.is_some() {
                    let name = format!("VacCall_{}", a.name);
                    let e = format!("last.ev = \"call\" /\\ last.act = {act}");
                    found.push((name, e, Witness::Called(a.name.clone())));
                }
                for e in &a.ensures {
                    let hit = format!("{returns} /\\ {} \\in last.hit", tla_string(&e.name));
                    let w = Witness::Relevant(e.name.clone());
                    found.push((format!("VacPost_{}", e.name), hit, w));
                }
                for (tla_name, e, w) in found {
                    self.w(format!("{tla_name} == ~({e})"));
                    props.push(Property {
                        tla_name,
                        kind: PropertyKind::Witness(w),
                    });
                }
            }
        }
        self.w("");
        self.w("=============================================================================");
        props
    }
}

/// The location a race is about: the path of struct fields. All elements of
/// an array are one location (conservative).
fn access_key(place: &Place) -> Option<String> {
    let mut key = place.field()?.to_string();
    if let Place::Path { path, .. } = place {
        key.push_str(&field_path(path));
    }
    Some(key)
}

fn field_path(path: &[potoca_ir::Step]) -> String {
    path.iter()
        .filter_map(|s| match s {
            potoca_ir::Step::Field { name } => Some(format!(".{name}")),
            potoca_ir::Step::Index { .. } => None,
        })
        .collect()
}

/// TLA+ for an initial value; the contents of slices and maps go to `heap`.
fn init_value(v: &Value, heap: &mut Vec<String>) -> String {
    match v {
        Value::List(Some(items)) if items.is_empty() => "EmptySlice".into(),
        Value::List(Some(items)) => {
            let parts: Vec<String> = items.iter().map(value).collect();
            heap.push(format!("<<{}>>", parts.join(", ")));
            format!(
                "[a |-> {}, o |-> 0, n |-> {n}, c |-> {n}]",
                heap.len(),
                n = items.len()
            )
        }
        Value::Dict(Some(items)) => {
            let parts: Vec<String> = items
                .iter()
                .map(|(k, v)| format!("({} :> {})", value(k), value(v)))
                .collect();
            heap.push(if parts.is_empty() {
                "<<[k \\in {} |-> 0]>>".into()
            } else {
                format!("<<{}>>", parts.join(" @@ "))
            });
            format!("[a |-> {}]", heap.len())
        }
        Value::Struct(fields) => {
            let parts: Vec<(&str, String)> = fields
                .iter()
                .map(|(k, v)| (k.as_str(), init_value(v, heap)))
                .collect();
            record(parts.into_iter())
        }
        other => value(other),
    }
}

/// Translate a contract expression into TLA+ over the state record `st`.
pub fn contract_expr(e: &CExpr) -> String {
    tr(e, &At::NOW)
}

/// Where the names of a contract expression are, in TLA+.
struct At<'a> {
    st: &'a str,
    hp: &'a str,
    /// What precedes the name of a parameter.
    param: &'a str,
    /// What precedes the position of a result.
    result: &'a str,
    /// Positions in the source of the `old` values stored in the frame.
    olds: &'a [usize],
}

impl At<'_> {
    const NOW: At<'static> = At {
        st: "st",
        hp: "hp",
        param: "a_",
        result: "",
        olds: &[],
    };
}

/// When `e` has a value: every index that is needed, from left to right, is in
/// range. `None` if it always has one.
fn defined(e: &CExpr, at: &At) -> Option<String> {
    let both = |a: Option<String>, b: Option<String>| match (a, b) {
        (Some(a), Some(b)) => Some(format!("({a} /\\ {b})")),
        (a, b) => a.or(b),
    };
    match &e.kind {
        ExprKind::Index(b, i) => {
            let inner = both(defined(b, at), defined(i, at));
            let n = match &b.ty {
                Ty::Array(_, n) => n.to_string(),
                Ty::Slice(_) => format!("{}.n", tr(b, at)),
                _ => return inner, // a missing key gives the zero value
            };
            both(inner, Some(format!("{} \\in 0..({n} - 1)", tr(i, at))))
        }
        ExprKind::Binary(op, a, b) => {
            let right = defined(b, at).map(|d| match op {
                BinaryOp::And | BinaryOp::Implies => format!("({} => {d})", tr(a, at)),
                BinaryOp::Or => format!("({} \\/ {d})", tr(a, at)),
                _ => d,
            });
            both(defined(a, at), right)
        }
        ExprKind::In(a, b) => both(defined(a, at), defined(b, at)),
        ExprKind::Unary(_, x) | ExprKind::Member(x, _) | ExprKind::Len(x) | ExprKind::IsNil(x) => {
            defined(x, at)
        }
        ExprKind::Old(_) => Some(format!("{} # <<>>", old(e, at))),
        ExprKind::Quant {
            forall,
            var,
            lo,
            hi,
            body,
        } => {
            // From the lowest value up to the first that decides the result:
            // what comes after it needs no value.
            let range = format!("{}..{}", tr(lo, at), tr(hi, at));
            let k = e.span.0;
            let inner = defined(body, at).map(|d| {
                let decides = format!("{}{}", if *forall { "~" } else { "" }, tr(body, at));
                format!(
                    "(LET def_{k} == [q_{var} \\in {range} |-> {d}] IN \\A n_{k} \\in {range} : def_{k}[n_{k}] \\/ \\E m_{k} \\in {{q_{var} \\in {range} : def_{k}[q_{var}] /\\ {decides}}} : m_{k} < n_{k})"
                )
            });
            both(both(defined(lo, at), defined(hi, at)), inner)
        }
        ExprKind::QuantKeys { var, map, body, .. } => {
            let keys = format!("Keys({}, {})", tr(map, at), at.hp);
            let inner = defined(body, at).map(|d| format!("(\\A q_{var} \\in {keys} : {d})"));
            both(defined(map, at), inner)
        }
        ExprKind::Int(_)
        | ExprKind::Bool(_)
        | ExprKind::Str(_)
        | ExprKind::Nil
        | ExprKind::Field(_)
        | ExprKind::Constant(..)
        | ExprKind::Var(_)
        | ExprKind::Param(_)
        | ExprKind::Result(..) => None,
    }
}

/// Where the frame keeps the value of an `old`: `<<v>>`, or `<<>>` if it had
/// none when the call started.
fn old(e: &CExpr, at: &At) -> String {
    let k = at.olds.iter().position(|x| *x == e.span.0);
    format!("fr[c].o[{}]", k.expect("collected with `olds`") + 1)
}

fn tr(e: &CExpr, at: &At) -> String {
    let (st, hp) = (at.st, at.hp);
    match &e.kind {
        ExprKind::Int(i) => int_lit(*i),
        ExprKind::Bool(true) => "TRUE".into(),
        ExprKind::Bool(false) => "FALSE".into(),
        ExprKind::Str(s) => value(&Value::String(s.clone())),
        ExprKind::Nil => "\"nil\"".into(),
        ExprKind::Member(b, name) => format!("{}.{name}", tr(b, at)),
        ExprKind::Field(f) => format!("{st}.{f}"),
        ExprKind::Constant(_, v) => value(v),
        ExprKind::Var(v) => format!("q_{v}"),
        ExprKind::Param(p) => format!("{}{p}", at.param),
        ExprKind::Result(_, i) => format!("{}{}", at.result, i + 1),
        ExprKind::Old(_) => format!("{}[1]", old(e, at)),
        ExprKind::Index(b, i) if matches!(b.ty, Ty::Map(..)) => {
            let (m, k) = (tr(b, at), tr(i, at));
            let Ty::Map(_, _, zero) = &b.ty else {
                unreachable!()
            };
            format!(
                "(IF {k} \\in Keys({m}, {hp}) THEN {hp}[{m}.a][1][{k}] ELSE {})",
                value(zero)
            )
        }
        ExprKind::Len(m) if matches!(m.ty, Ty::Map(..)) => {
            format!("Cardinality(Keys({}, {hp}))", tr(m, at))
        }
        ExprKind::In(k, m) => format!("({} \\in Keys({}, {hp}))", tr(k, at), tr(m, at)),
        ExprKind::QuantKeys {
            forall,
            var,
            map,
            body,
        } => format!(
            "({} q_{var} \\in Keys({}, {hp}) : {})",
            if *forall { "\\A" } else { "\\E" },
            tr(map, at),
            tr(body, at)
        ),
        ExprKind::Index(b, i) if matches!(b.ty, Ty::Slice(_)) => {
            let s = tr(b, at);
            format!("{hp}[{s}.a][{s}.o + {} + 1]", tr(i, at))
        }
        ExprKind::Index(b, i) => format!("{}[{}]", tr(b, at), tr(i, at)),
        ExprKind::Len(x) => format!("{}.n", tr(x, at)),
        ExprKind::IsNil(x) => format!("({}.a = 0)", tr(x, at)),
        ExprKind::Unary(UnaryOp::Neg, x) => format!("(-{})", tr(x, at)),
        ExprKind::Unary(UnaryOp::Not, x) => format!("(~{})", tr(x, at)),
        ExprKind::Binary(op, l, r) => {
            let (a, b) = (tr(l, at), tr(r, at));
            match op {
                BinaryOp::Add => format!("({a} + {b})"),
                BinaryOp::Sub => format!("({a} - {b})"),
                BinaryOp::Mul => format!("({a} * {b})"),
                BinaryOp::Div => format!("GoDiv({a}, {b})"),
                BinaryOp::Rem => format!("GoRem({a}, {b})"),
                BinaryOp::Eq => format!("({a} = {b})"),
                BinaryOp::Ne => format!("({a} # {b})"),
                BinaryOp::Lt => format!("({a} < {b})"),
                BinaryOp::Le => format!("({a} <= {b})"),
                BinaryOp::Gt => format!("({a} > {b})"),
                BinaryOp::Ge => format!("({a} >= {b})"),
                BinaryOp::And => format!("({a} /\\ {b})"),
                BinaryOp::Or => format!("({a} \\/ {b})"),
                BinaryOp::Implies => format!("({a} => {b})"),
            }
        }
        ExprKind::Quant {
            forall,
            var,
            lo,
            hi,
            body,
        } => format!(
            "({} q_{var} \\in {}..{} : {})",
            if *forall { "\\A" } else { "\\E" },
            tr(lo, at),
            tr(hi, at),
            tr(body, at)
        ),
    }
}
