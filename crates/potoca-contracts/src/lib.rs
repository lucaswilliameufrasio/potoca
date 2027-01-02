//! Potoca contracts: external, versioned property files (`*.proof.yaml`).
//!
//! A contract names a real type of the target code, the actions (methods) a
//! client may call, the domains of their arguments, the initial state and the
//! invariants that must hold. Contracts never live in production code.
//!
//! Loading happens in two phases: [`parse`] reads YAML into a [`ContractFile`]
//! without knowing the code; [`resolve`] checks every reference against the IR
//! extracted from the real implementation and produces a [`Resolved`] contract.

use std::collections::BTreeMap;

pub use clock::{Clock, ClockSpec};
use potoca_ir::{FieldKind, Module, Type, Value};
use serde::{Deserialize, Serialize};

pub mod clock;
pub mod expr;
pub mod weaken;

pub const CONTRACT_VERSION: u32 = 1;

/// Upper bound on the size of one argument domain.
pub const MAX_DOMAIN: usize = 256;
/// Upper bound on concurrent callers.
pub const MAX_CALLERS: u32 = 8;
const MAX_LEN: u32 = 32;
/// Largest contract file, in bytes.
pub const MAX_FILE: u64 = 1 << 20;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContractFile {
    pub version: u32,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    pub target: TargetSpec,
    #[serde(default)]
    pub initial: BTreeMap<String, Literal>,
    pub actions: Vec<ActionSpec>,
    #[serde(default)]
    pub model: ModelSpec,
    #[serde(default)]
    pub invariants: Vec<InvariantSpec>,
    #[serde(default)]
    pub checks: Checks,
    /// Extra hypotheses stated by the author; they are copied verbatim into
    /// every result so readers know what the verdict depends on.
    #[serde(default)]
    pub assumptions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetSpec {
    pub language: String,
    pub package: String,
    #[serde(rename = "type")]
    pub type_name: String,
}

/// A literal value in YAML (initial state, argument domains).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    untagged,
    expecting = "expected a value; the keys of a mapping must differ even without quotes"
)]
pub enum Literal {
    Bool(bool),
    Int(i64),
    UInt(u64),
    Str(String),
    List(Vec<Literal>),
    /// A struct value; fields not listed hold their zero value. Or a map.
    Map(#[serde(deserialize_with = "text_keys")] BTreeMap<String, Literal>),
}

/// Keys of a mapping as text: maps can have integer and boolean keys.
fn text_keys<'de, D>(d: D) -> Result<BTreeMap<String, Literal>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize, PartialEq, Eq, PartialOrd, Ord)]
    #[serde(untagged)]
    enum Key {
        Bool(bool),
        Int(i64),
        UInt(u64),
        Str(String),
    }
    let entries = BTreeMap::<Key, Literal>::deserialize(d)?.into_iter();
    let mut named = BTreeMap::new();
    for (k, v) in entries {
        let k = match k {
            Key::Bool(b) => b.to_string(),
            Key::Int(i) => i.to_string(),
            Key::UInt(i) => i.to_string(),
            Key::Str(s) => s,
        };
        if named.insert(k.clone(), v).is_some() {
            return Err(serde::de::Error::custom(format!(
                "the key {k} is given twice, with and without quotes"
            )));
        }
    }
    Ok(named)
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum ActionSpec {
    Name(String),
    Full {
        name: String,
        params: BTreeMap<String, DomainSpec>,
        /// Calls that do not satisfy this are not explored.
        requires: Option<String>,
        /// Checked when the call returns.
        ensures: Vec<InvariantSpec>,
    },
}

/// Written by hand because `untagged` would ignore unknown keys: a misspelt
/// `ensures` must not go unnoticed.
impl<'de> Deserialize<'de> for ActionSpec {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Full {
            name: String,
            #[serde(default)]
            params: BTreeMap<String, DomainSpec>,
            #[serde(default)]
            requires: Option<String>,
            #[serde(default)]
            ensures: Vec<InvariantSpec>,
        }
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = ActionSpec;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("the name of a method, or a mapping with `name`")
            }

            fn visit_str<E>(self, name: &str) -> Result<ActionSpec, E> {
                Ok(ActionSpec::Name(name.into()))
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                map: A,
            ) -> Result<ActionSpec, A::Error> {
                let map = serde::de::value::MapAccessDeserializer::new(map);
                let a = Full::deserialize(map)?;
                Ok(ActionSpec::Full {
                    name: a.name,
                    params: a.params,
                    requires: a.requires,
                    ensures: a.ensures,
                })
            }
        }
        d.deserialize_any(Visitor)
    }
}

impl ActionSpec {
    pub fn name(&self) -> &str {
        match self {
            ActionSpec::Name(n) | ActionSpec::Full { name: n, .. } => n,
        }
    }

    pub fn requires(&self) -> Option<&str> {
        match self {
            ActionSpec::Name(_) => None,
            ActionSpec::Full { requires, .. } => requires.as_deref(),
        }
    }

    pub fn ensures(&self) -> &[InvariantSpec] {
        match self {
            ActionSpec::Name(_) => &[],
            ActionSpec::Full { ensures, .. } => ensures,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DomainSpec {
    /// Inclusive integer range `[lo, hi]`.
    #[serde(default)]
    pub range: Option<[i64; 2]>,
    /// Explicit values.
    #[serde(default)]
    pub values: Option<Vec<Literal>>,
    /// Name of a monotonic clock: every argument bound to the same clock is
    /// chosen at or after the clock's current value, which then advances.
    #[serde(default)]
    pub clock: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelSpec {
    /// Number of concurrent callers. 1 means calls never overlap (the
    /// sequential-access hypothesis is then reported in every result).
    #[serde(default = "one")]
    pub callers: u32,
    /// Optional bound on the total number of calls. When set, results are
    /// BOUNDED_VERIFIED instead of MODEL_CHECKED.
    #[serde(default)]
    pub max_calls: Option<u32>,
    /// Longest slice explored.
    pub max_len: Option<u32>,
    /// What the code reads with `time.Now`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clock: Option<ClockSpec>,
}

fn one() -> u32 {
    1
}

impl Default for ModelSpec {
    fn default() -> Self {
        ModelSpec {
            callers: 1,
            max_calls: None,
            max_len: None,
            clock: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InvariantSpec {
    pub name: String,
    pub assert: String,
    #[serde(default)]
    pub description: Option<String>,
}

/// Built-in properties. All are on by default; turning one off is recorded
/// as a weakening by `potoca contracts diff`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checks {
    #[serde(default = "yes")]
    pub no_panic: bool,
    #[serde(default = "yes")]
    pub no_deadlock: bool,
    #[serde(default = "yes")]
    pub no_overflow: bool,
    /// With several callers, report two unsynchronised accesses to the same
    /// field, at least one a write (Go memory model data race).
    #[serde(default = "yes")]
    pub no_data_race: bool,
    /// Detect vacuous verification: actions that never change state,
    /// invariants that hold for every value of their fields.
    #[serde(default = "yes")]
    pub vacuity: bool,
}

fn yes() -> bool {
    true
}

impl Default for Checks {
    fn default() -> Self {
        Checks {
            no_panic: true,
            no_deadlock: true,
            no_overflow: true,
            no_data_race: true,
            vacuity: true,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ContractError {
    #[error("{file}: invalid YAML: {message}")]
    Yaml { file: String, message: String },
    #[error("{file}: {message}")]
    Invalid { file: String, message: String },
    #[error("{file}: invariant `{invariant}`: {message}")]
    Expression {
        file: String,
        invariant: String,
        source_text: String,
        message: String,
        span: (usize, usize),
    },
}

/// Parse a contract file. Does not consult the code.
pub fn parse(file: &str, text: &str) -> Result<ContractFile, ContractError> {
    if text.len() as u64 > MAX_FILE {
        return Err(ContractError::Invalid {
            file: file.into(),
            message: "contract is larger than 1 MiB".into(),
        });
    }
    let c: ContractFile = serde_saphyr::from_str(text).map_err(|e| ContractError::Yaml {
        file: file.into(),
        message: e.to_string(),
    })?;
    if c.version != CONTRACT_VERSION {
        return Err(ContractError::Invalid {
            file: file.into(),
            message: format!(
                "unsupported contract version {} (this Potoca reads version {CONTRACT_VERSION})",
                c.version
            ),
        });
    }
    let named = match &c.name {
        Some(name) if is_identifier(name) => Ok(()),
        Some(name) => Err(format!(
            "name: {name:?} must be an identifier (letters, digits, underscore)"
        )),
        None => check_file_name(&default_name(file)),
    };
    named.map_err(|message| ContractError::Invalid {
        file: file.into(),
        message,
    })?;
    Ok(c)
}

/// The name of a contract names files too: it must be one plain component of
/// a path.
pub fn check_file_name(name: &str) -> Result<(), String> {
    let plain = |c: char| !c.is_control() && !matches!(c, '/' | '\\' | ':');
    if name.is_empty() || name.starts_with('.') || !name.chars().all(plain) {
        return Err(format!(
            "{name:?} cannot name a contract: rename the file, or give the contract a `name`"
        ));
    }
    Ok(())
}

/// An argument domain after resolution.
#[derive(Debug, Clone, PartialEq)]
pub struct Domain {
    pub values: Vec<Value>,
    pub clock: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedAction {
    pub name: String,
    pub params: Vec<(String, Domain)>,
    /// Source and expression.
    pub requires: Option<(String, expr::Expr)>,
    pub ensures: Vec<ResolvedInvariant>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedInvariant {
    pub name: String,
    pub source: String,
    pub expr: expr::Expr,
    pub description: Option<String>,
}

/// A contract checked against the extracted code.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    pub name: String,
    pub file: String,
    pub target: TargetSpec,
    /// Complete initial state (unspecified fields hold Go zero values).
    pub initial: BTreeMap<String, Value>,
    pub actions: Vec<ResolvedAction>,
    pub callers: u32,
    pub max_calls: Option<u32>,
    /// Longest slice explored.
    pub max_len: Option<u32>,
    pub clock: Option<Clock>,
    pub invariants: Vec<ResolvedInvariant>,
    pub checks: Checks,
    pub assumptions: Vec<String>,
    /// Clocks that parameters follow, and their domains (sorted values;
    /// nanoseconds if the parameters are instants).
    pub clocks: BTreeMap<String, Vec<i128>>,
}

impl Resolved {
    pub fn action(&self, name: &str) -> Option<&ResolvedAction> {
        self.actions.iter().find(|a| a.name == name)
    }

    /// The postcondition called `name`, and its action.
    pub fn ensures(&self, name: &str) -> Option<(&ResolvedAction, &ResolvedInvariant)> {
        self.actions
            .iter()
            .find_map(|a| Some((a, a.ensures.iter().find(|e| e.name == name)?)))
    }
}

/// Built-in properties, as results name them.
pub const BUILTIN_PROPERTIES: &[&str] = &[
    "NoPanic",
    "NoOverflow",
    "NoDeadlock",
    "NoLockLeak",
    "NoDataRace",
    "Conformance",
];

/// Invariants and postconditions share one set of names.
fn check_name(name: &str, seen: &mut Vec<String>) -> Result<(), String> {
    if !is_identifier(name) {
        return Err(format!(
            "invariant name `{name}` must be an identifier (letters, digits, underscore)"
        ));
    }
    if BUILTIN_PROPERTIES.contains(&name) {
        return Err(format!(
            "`{name}` is a built-in property: give the invariant another name"
        ));
    }
    if seen.iter().any(|x| x == name) {
        return Err(format!("invariant `{name}` is declared twice"));
    }
    seen.push(name.into());
    Ok(())
}

/// Compile an expression that must be boolean.
fn compile_named(
    file: &str,
    name: &str,
    source: &str,
    names: &expr::Names,
) -> Result<expr::Expr, ContractError> {
    let fail = |message: String, span| ContractError::Expression {
        file: file.into(),
        invariant: name.into(),
        source_text: source.into(),
        message,
        span,
    };
    let e = expr::compile_in(source, names).map_err(|e| fail(e.message, e.span))?;
    if e.ty != expr::Ty::Bool {
        return Err(fail(
            "an invariant must be a boolean expression".into(),
            (0, source.len()),
        ));
    }
    Ok(e)
}

/// Name a contract from its file name: `inventory.proof.yaml` -> `inventory`.
pub fn default_name(file: &str) -> String {
    let base = std::path::Path::new(file)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| file.to_string());
    base.trim_end_matches(".yaml")
        .trim_end_matches(".yml")
        .trim_end_matches(".proof")
        .to_string()
}

fn literal_value(
    lit: &Literal,
    ty: &Type,
    what: &str,
    constants: &[potoca_ir::Constant],
) -> Result<Value, String> {
    match (lit, ty) {
        (Literal::Bool(b), Type::Bool) => Ok(Value::Bool(*b)),
        (
            Literal::Str(name),
            Type::Int {
                name: Some(enum_name),
                ..
            },
        ) => enum_literal(constants, enum_name, name, what),
        (Literal::Int(_) | Literal::UInt(_), Type::Int { .. }) => {
            let v: i128 = match lit {
                Literal::Int(i) => i128::from(*i),
                Literal::UInt(u) => i128::from(*u),
                _ => unreachable!(),
            };
            let (lo, hi) = ty.int_range().expect("int type");
            if v < lo || v > hi {
                return Err(format!("{what}: {v} does not fit in {}", ty.describe()));
            }
            Ok(Value::Int(v))
        }
        (Literal::List(items), Type::Array { len, elem }) => {
            if items.len() != *len as usize {
                return Err(format!(
                    "{what}: expected {len} elements, found {}",
                    items.len()
                ));
            }
            let vals = items
                .iter()
                .enumerate()
                .map(|(i, it)| literal_value(it, elem, &format!("{what}[{i}]"), constants))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Value::Array(vals))
        }
        (Literal::Str(s), Type::Duration) => potoca_ir::time::parse_duration(s)
            .map(Value::Duration)
            .ok_or_else(|| {
                format!("{what}: `{s}` is not a duration such as 30s, 5m or 1h30m")
            }),
        (Literal::Str(s), Type::Time) => potoca_ir::time::parse_time(s)
            .map(Value::Time)
            .ok_or_else(|| {
                format!("{what}: `{s}` is not an instant: write `start`, `start+5m` or `zero` (the zero time.Time)")
            }),
        (_, Type::Duration) => Err(format!(
            "{what}: expected a duration in quotes or with a unit, such as 30s, 5m or 1h30m"
        )),
        (_, Type::Time) => Err(format!(
            "{what}: expected an instant: `start`, `start+5m` or `zero` (the zero time.Time)"
        )),
        (Literal::Str(s), Type::String { .. }) => Ok(Value::String(s.clone())),
        (Literal::Map(items), Type::Struct { fields, .. }) => {
            if let Some(k) = items.keys().find(|k| !fields.iter().any(|f| &f.name == *k)) {
                return Err(format!(
                    "{what}: {} has no modelled field `{k}`",
                    ty.describe()
                ));
            }
            fields
                .iter()
                .map(|f| {
                    let v = match items.get(&f.name) {
                        Some(lit) => {
                            literal_value(lit, &f.ty, &format!("{what}.{}", f.name), constants)?
                        }
                        None => Value::zero(&f.ty),
                    };
                    Ok((f.name.clone(), v))
                })
                .collect::<Result<_, String>>()
                .map(Value::Struct)
        }
        (Literal::List(items), Type::Slice { elem }) => items
            .iter()
            .enumerate()
            .map(|(i, x)| literal_value(x, elem, &format!("{what}[{i}]"), constants))
            .collect::<Result<_, _>>()
            .map(|v| Value::List(Some(v))),
        (Literal::Map(items), Type::Map { key, elem }) => items
            .iter()
            .map(|(k, x)| {
                let at = format!("{what}[{k}]");
                let key = potoca_ir::text::parse(
                    &match **key {
                        Type::String { .. } => potoca_ir::text::quote(k),
                        _ => k.clone(),
                    },
                    key,
                )
                .filter(|v| match (v, key.int_range()) {
                    // One spelling per key, and only values the type has.
                    (Value::Int(i), Some((lo, hi))) => (lo..=hi).contains(i) && v.to_string() == *k,
                    _ => true,
                })
                .ok_or_else(|| format!("{at}: the key is not a {}", key.describe()))?;
                Ok((key, literal_value(x, elem, &at, constants)?))
            })
            .collect::<Result<Vec<_>, String>>()
            .map(Value::dict),
        (_, Type::Error) => Err(format!(
            "{what}: error values cannot be set from a contract"
        )),
        _ => Err(format!(
            "{what}: expected a value of type {}{}",
            ty.describe(),
            variant_hint(ty)
        )),
    }
}

/// A domain to show for a parameter that has none.
fn example_domain(ty: &Type) -> &'static str {
    match ty {
        Type::Bool => "{ values: [false, true] }",
        Type::String { .. } => "{ values: [\"a\", \"b\"] }",
        Type::Duration => "{ values: [0s, 5m] }",
        Type::Time => "{ values: [start, start+5m] }",
        Type::Struct { .. } => "{ values: [{}] }",
        _ => "{ range: [0, 3] }",
    }
}

fn variant_hint(ty: &Type) -> String {
    match ty {
        Type::Int {
            name: Some(enum_name),
            ..
        } => format!(", a discriminant, or a variant name such as {enum_name}::Variant"),
        _ => String::new(),
    }
}

fn enum_literal(
    constants: &[potoca_ir::Constant],
    enum_name: &str,
    text: &str,
    what: &str,
) -> Result<Value, String> {
    let belongs = |c: &potoca_ir::Constant| matches!(&c.ty, Type::Int { name: Some(n), .. } if n == enum_name);
    if let Some(c) = constants.iter().find(|c| belongs(c) && c.name == text) {
        return Ok(c.value.clone());
    }
    let qualified = format!("{enum_name}::{text}");
    if !text.contains("::") && constants.iter().any(|c| belongs(c) && c.name == qualified) {
        return Err(format!(
            "{what}: variant `{text}` is ambiguous; write `{qualified}`"
        ));
    }
    Err(format!(
        "{what}: `{text}` is not a variant of {enum_name}; write a discriminant or `{enum_name}::Variant`"
    ))
}

/// Check a contract against the IR of its target and resolve every name.
pub fn resolve(file: &str, c: &ContractFile, m: &Module) -> Result<Resolved, ContractError> {
    let invalid = |message: String| ContractError::Invalid {
        file: file.into(),
        message,
    };
    if c.target.language != "go" && c.target.language != "rust" {
        return Err(invalid(format!(
            "target language `{}` is not supported yet (supported: go, rust)",
            c.target.language
        )));
    }
    if m.state.name != c.target.type_name {
        return Err(invalid(format!(
            "the extracted type is {} but the contract targets {}",
            m.state.name, c.target.type_name
        )));
    }

    // Initial state.
    let mut initial = BTreeMap::new();
    for f in &m.state.fields {
        if let FieldKind::Data { ty } = &f.kind {
            initial.insert(f.name.clone(), Value::zero(ty));
        }
    }
    for (name, lit) in &c.initial {
        let field = m.field(name).ok_or_else(|| {
            invalid(format!(
                "initial: `{name}` is not a modelled field of {} (see `potoca discover` for fields)",
                m.state.name
            ))
        })?;
        let FieldKind::Data { ty } = &field.kind else {
            return Err(invalid(format!(
                "initial: `{name}` is a mutex or wait group, which starts unlocked or at zero"
            )));
        };
        let v =
            literal_value(lit, ty, &format!("initial.{name}"), &m.constants).map_err(invalid)?;
        initial.insert(name.clone(), v);
    }

    // Actions.
    if c.actions.is_empty() {
        return Err(invalid("a contract needs at least one action".into()));
    }
    let mut actions = Vec::new();
    let mut names = Vec::new();
    let mut clocks: BTreeMap<String, Vec<i128>> = BTreeMap::new();
    let mut timed = std::collections::BTreeSet::new();
    for a in &c.actions {
        let name = a.name();
        if actions.iter().any(|x: &ResolvedAction| x.name == name) {
            return Err(invalid(format!("action `{name}` is listed twice")));
        }
        let proc = m.procedure(name).ok_or_else(|| {
            invalid(format!(
                "action `{name}` is not a method of *{}",
                m.state.name
            ))
        })?;
        let specs = match a {
            ActionSpec::Name(_) => BTreeMap::new(),
            ActionSpec::Full { params, .. } => params.clone(),
        };
        for key in specs.keys() {
            if !proc.params.iter().any(|p| &p.name == key) {
                return Err(invalid(format!("action `{name}` has no parameter `{key}`")));
            }
        }
        let mut params = Vec::new();
        for p in &proc.params {
            let spec = specs.get(&p.name).ok_or_else(|| {
                invalid(format!(
                    "action `{name}`: parameter `{}` ({}) needs a domain, e.g. `{}: {}`",
                    p.name,
                    p.ty.describe(),
                    p.name,
                    example_domain(&p.ty)
                ))
            })?;
            let what = format!("action `{name}` parameter `{}`", p.name);
            let values: Vec<Value> = match (&spec.range, &spec.values) {
                (Some([lo, hi]), None) => {
                    if lo > hi {
                        return Err(invalid(format!("{what}: empty range [{lo}, {hi}]")));
                    }
                    if i128::from(*hi) - i128::from(*lo) >= MAX_DOMAIN as i128 {
                        return Err(invalid(format!(
                            "{what}: range has more than {MAX_DOMAIN} values"
                        )));
                    }
                    (*lo..=*hi)
                        .map(|v| literal_value(&Literal::Int(v), &p.ty, &what, &m.constants))
                        .collect::<Result<_, _>>()
                        .map_err(invalid)?
                }
                (None, Some(vals)) => {
                    if vals.is_empty() {
                        return Err(invalid(format!(
                            "{what}: `values` is empty (the action could never be called)"
                        )));
                    }
                    if vals.len() > MAX_DOMAIN {
                        return Err(invalid(format!("{what}: more than {MAX_DOMAIN} values")));
                    }
                    vals.iter()
                        .map(|v| literal_value(v, &p.ty, &what, &m.constants))
                        .collect::<Result<_, _>>()
                        .map_err(invalid)?
                }
                _ => {
                    return Err(invalid(format!(
                        "{what}: give exactly one of `range` or `values`"
                    )));
                }
            };
            if let Some(clock) = &spec.clock {
                if !matches!(p.ty, Type::Int { .. } | Type::Time) {
                    return Err(invalid(format!(
                        "{what}: only integers and instants can follow a clock"
                    )));
                }
                let mut ints: Vec<i128> = values
                    .iter()
                    .map(|v| match v {
                        Value::Int(i) | Value::Time(i) => *i,
                        _ => unreachable!(),
                    })
                    .collect();
                ints.sort();
                ints.dedup();
                let instants = p.ty == Type::Time;
                match clocks.get(clock) {
                    Some(existing) if existing != &ints || timed.contains(clock) != instants => {
                        return Err(invalid(format!(
                            "{what}: every parameter on clock `{clock}` must use the same domain"
                        )));
                    }
                    _ => {
                        if instants {
                            timed.insert(clock.clone());
                        }
                        clocks.insert(clock.clone(), ints);
                    }
                }
            }
            params.push((
                p.name.clone(),
                Domain {
                    values,
                    clock: spec.clock.clone(),
                },
            ));
        }
        let mut requires = None;
        if let Some(src) = a.requires() {
            let what = format!("requires of {name}");
            let names = expr::Names::requires(m, &proc.params);
            let e = compile_named(file, &what, src, &names)?;
            let mut used = Vec::new();
            expr::fields(&e, &mut used);
            let problem = if expr::inputs(&e).is_empty() {
                Some("a precondition must mention a parameter or a field".to_string())
            } else if c.model.callers > 1 && !used.is_empty() {
                Some(format!(
                    "with several callers a precondition can only mention parameters, not {}: another call can change the state between a client's check and its call",
                    used.join(", ")
                ))
            } else {
                None
            };
            if let Some(message) = problem {
                return Err(ContractError::Expression {
                    file: file.into(),
                    invariant: what,
                    source_text: src.into(),
                    message,
                    span: (0, src.len()),
                });
            }
            requires = Some((src.to_string(), e));
        }
        let mut ensures = Vec::new();
        for spec in a.ensures() {
            check_name(&spec.name, &mut names).map_err(invalid)?;
            let scope = expr::Names::ensures(m, &proc.params, &proc.results);
            let e = compile_named(file, &spec.name, &spec.assert, &scope)?;
            let inputs = expr::inputs(&e);
            if inputs
                .iter()
                .all(|(k, _)| k.starts_with("param ") || k.starts_with("old "))
            {
                return Err(ContractError::Expression {
                    file: file.into(),
                    invariant: spec.name.clone(),
                    source_text: spec.assert.clone(),
                    message: "a postcondition must mention a result or a field outside `old`; this one says nothing about what the call did".into(),
                    span: (0, spec.assert.len()),
                });
            }
            ensures.push(ResolvedInvariant {
                name: spec.name.clone(),
                source: spec.assert.clone(),
                expr: e,
                description: spec.description.clone(),
            });
        }
        actions.push(ResolvedAction {
            name: name.to_string(),
            params,
            requires,
            ensures,
        });
    }

    if c.model.callers == 0 || c.model.callers > MAX_CALLERS {
        return Err(invalid(format!(
            "model.callers must be between 1 and {MAX_CALLERS}"
        )));
    }
    if c.model.max_calls == Some(0) {
        return Err(invalid("model.max_calls must be at least 1".into()));
    }
    if c.model.max_len.is_some_and(|n| n == 0 || n > MAX_LEN) {
        return Err(invalid(format!(
            "model.max_len must be between 1 and {MAX_LEN}"
        )));
    }

    let clock = c.model.clock.as_ref().map(Clock::resolve).transpose();
    let clock = clock.map_err(invalid)?;

    // Invariants.
    let mut invariants = Vec::new();
    for inv in &c.invariants {
        check_name(&inv.name, &mut names).map_err(invalid)?;
        let e = compile_named(file, &inv.name, &inv.assert, &expr::Names::state(m))?;
        invariants.push(ResolvedInvariant {
            name: inv.name.clone(),
            source: inv.assert.clone(),
            expr: e,
            description: inv.description.clone(),
        });
    }

    let resolved = Resolved {
        name: c.name.clone().unwrap_or_else(|| default_name(file)),
        file: file.into(),
        target: c.target.clone(),
        initial,
        actions,
        callers: c.model.callers,
        max_calls: c.model.max_calls,
        max_len: c.model.max_len,
        clock,
        invariants,
        checks: c.checks.clone(),
        assumptions: c.assumptions.clone(),
        clocks,
    };
    if clock.is_none() && m.reads_clock(c.actions.iter().map(ActionSpec::name)) {
        let eg = clock::propose_for(m, &resolved);
        return Err(invalid(format!(
            "an action reads the clock (time.Now), so the contract must say how time passes, e.g. `model: {{ clock: {{ step: {}, until: {} }} }}`",
            eg.step, eg.until
        )));
    }
    Ok(resolved)
}

pub fn is_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_documented_example() {
        let text = r#"
version: 1
target:
  language: go
  package: ./internal/reservation
  type: Inventory
initial:
  Available: 10
actions:
  - Confirm
  - name: Reserve
    params:
      qty: { range: [1, 3] }
  - name: Expire
    params:
      now: { values: [0, 10, 20], clock: wall }
invariants:
  - name: NoOverselling
    assert: Sold <= 10
"#;
        let c = parse("inventory.proof.yaml", text).unwrap();
        assert_eq!(c.actions.len(), 3);
        assert_eq!(c.actions[1].name(), "Reserve");
        assert_eq!(c.model.callers, 1);
        assert!(c.checks.no_panic);
        assert_eq!(default_name("x/inventory.proof.yaml"), "inventory");
    }

    #[test]
    fn rejects_unknown_keys_and_versions() {
        let base = "version: 1\ntarget: {language: go, package: ., type: T}\nactions: [A]\n";
        assert!(parse("c.yaml", &format!("{base}invariant: []\n")).is_err());
        assert!(parse("c.yaml", &base.replace("version: 1", "version: 2")).is_err());
    }

    #[test]
    fn names_are_one_plain_path_component() {
        let base = "version: 1\ntarget: {language: go, package: ., type: T}\nactions: [A]\n";
        for file in ["c.proof.yaml", "x/late-and-duplicate.proof.yml", "a.b.yaml"] {
            assert!(parse(file, base).is_ok(), "{file}");
        }
        for file in [
            ".proof.yaml",
            "..proof.yaml",
            "...proof.yaml",
            ".hidden.yaml",
        ] {
            assert!(parse(file, base).is_err(), "{file}");
            assert!(parse(file, &format!("{base}name: Fine_1\n")).is_ok());
        }
        for name in ["../x", "/x", "a/b", "..", ".", "''", "a-b", "'a b'", "1a"] {
            let e = parse("c.yaml", &format!("{base}name: {name}\n")).unwrap_err();
            assert!(e.to_string().contains("identifier"), "{name}: {e}");
        }
    }

    fn module() -> Module {
        let int = r#"{ "kind": "int", "bits": 64, "signed": true }"#;
        let span = r#""span": { "file": "x.go", "line": 1, "column": 1 }"#;
        let map = |key: &str| format!(r#"{{ "kind": "map", "key": {key}, "elem": {int} }}"#);
        let text = format!(
            r#"{{ "protocol_version": 2, "language": "go", "package": "x", "package_name": "x",
              "package_dir": "x", "source_hash": "sha256:0",
              "state": {{ "name": "T", {span}, "fields": [
                {{ "name": "N", "field_kind": "data", "ty": {int}, {span} }},
                {{ "name": "S", "field_kind": "data", "ty": {}, {span} }},
                {{ "name": "I", "field_kind": "data", "ty": {}, {span} }} ] }},
              "procedures": [ {{ "name": "Do", "params": [ {{ "name": "x", "ty": {int} }} ],
                "results": [ {int} ], "blocks": [], "supported": true, {span} }} ] }}"#,
            map(r#"{ "kind": "string" }"#),
            map(r#"{ "kind": "int", "bits": 8, "signed": true }"#),
        );
        serde_saphyr::from_str(&text).unwrap() // JSON is YAML
    }

    fn resolved(initial: &str, action: &str, rest: &str) -> Result<Resolved, String> {
        let text = format!(
            "version: 1\ntarget: {{ language: go, package: ., type: T }}\ninitial: {initial}\nactions:\n  - name: Do\n    params: {{ x: {{ values: [1] }} }}\n{action}{rest}"
        );
        let c = parse("c.yaml", &text).map_err(|e| e.to_string())?;
        resolve("c.yaml", &c, &module()).map_err(|e| e.to_string())
    }

    #[test]
    fn unknown_keys_of_an_action_are_errors() {
        let parsed = |action: &str| {
            let base = "version: 1\ntarget: {language: go, package: ., type: T}\nactions:\n";
            parse("c.yaml", &format!("{base}  - {action}\n")).map_err(|e| e.to_string())
        };
        assert!(parsed("Do").is_ok());
        assert!(parsed("{ name: Do, requires: x > 0, ensures: [] }").is_ok());
        for key in ["ensure", "require", "param", "Ensures"] {
            let e = parsed(&format!("{{ name: Do, {key}: [] }}")).unwrap_err();
            assert!(e.contains(key), "{e}");
        }
        assert!(parsed("{ ensures: [] }").is_err());
        assert!(parsed("[Do]").is_err());
    }

    #[test]
    fn built_in_properties_keep_their_names() {
        let named = |name: &str| {
            let rest = format!("invariants: [{{ name: {name}, assert: N > 0 }}]\n");
            resolved("{}", "", &rest)
        };
        for name in BUILTIN_PROPERTIES {
            assert!(named(name).unwrap_err().contains("built-in"), "{name}");
        }
        assert!(named("WithinBound").is_ok());
    }

    #[test]
    fn keys_and_ranges_lose_nothing() {
        let e = resolved("{ I: { 1: 2, '1': 3 } }", "", "").unwrap_err();
        assert!(e.contains("must differ"), "{e}");
        let wide = format!(
            "version: 1\ntarget: {{ language: go, package: ., type: T }}\nactions:\n  - name: Do\n    params: {{ x: {{ range: [{}, {}] }} }}\n",
            i64::MIN,
            i64::MAX
        );
        let c = parse("c.yaml", &wide).unwrap();
        let e = resolve("c.yaml", &c, &module()).unwrap_err().to_string();
        assert!(e.contains("more than"), "{e}");
    }

    #[test]
    fn initial_maps_have_typed_keys() {
        let r = resolved("{ S: { a: 1 }, I: { 3: 4, -1: 2 } }", "", "").unwrap();
        assert_eq!(r.initial["S"].to_string(), "{\"a\": 1}");
        assert_eq!(r.initial["I"].to_string(), "{-1: 2, 3: 4}");
        assert!(resolved("{ I: { a: 1 } }", "", "").is_err());
        assert!(resolved("{ I: { 300: 1 } }", "", "").is_err());
    }

    #[test]
    fn conditions_of_actions_are_checked() {
        let ok = "    requires: x > 0 && N < 3\n    ensures:\n      - { name: Adds, assert: result == old(N) + x }\n";
        let r = resolved("{}", ok, "").unwrap();
        assert!(r.actions[0].requires.is_some());
        assert_eq!(r.ensures("Adds").unwrap().0.name, "Do");
        let fails = |action: &str, rest: &str, why: &str| {
            let e = resolved("{}", action, rest).unwrap_err();
            assert!(e.contains(why), "{action}: {e}");
        };
        fails(
            ok,
            "model: { callers: 2 }\n",
            "only mention parameters, not N",
        );
        fails(
            ok,
            "invariants: [{ name: Adds, assert: N > 0 }]\n",
            "declared twice",
        );
        fails("    requires: 1 < 2\n", "", "must mention a parameter");
        fails("    requires: x\n", "", "boolean");
        fails("    requires: result > 0\n", "", "unknown name");
        fails(
            "    ensures: [{ name: Idle, assert: x == old(N) }]\n",
            "",
            "says nothing about what the call did",
        );
    }
}
