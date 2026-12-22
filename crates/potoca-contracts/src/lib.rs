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

use potoca_ir::{FieldKind, Module, Type, Value};
use serde::{Deserialize, Serialize};

pub mod expr;
pub mod weaken;

pub const CONTRACT_VERSION: u32 = 1;

/// Upper bound on the size of one argument domain.
pub const MAX_DOMAIN: usize = 256;
/// Upper bound on concurrent callers.
pub const MAX_CALLERS: u32 = 8;
const MAX_LEN: u32 = 32;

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
#[serde(untagged)]
pub enum Literal {
    Bool(bool),
    Int(i64),
    UInt(u64),
    Str(String),
    List(Vec<Literal>),
    /// A struct value; fields not listed hold their zero value.
    Map(BTreeMap<String, Literal>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ActionSpec {
    Name(String),
    Full {
        name: String,
        #[serde(default)]
        params: BTreeMap<String, DomainSpec>,
    },
}

impl ActionSpec {
    pub fn name(&self) -> &str {
        match self {
            ActionSpec::Name(n) | ActionSpec::Full { name: n, .. } => n,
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
    if text.len() > 1 << 20 {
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
    Ok(c)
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
    pub invariants: Vec<ResolvedInvariant>,
    pub checks: Checks,
    pub assumptions: Vec<String>,
    /// Clocks and their domains (sorted values).
    pub clocks: BTreeMap<String, Vec<i128>>,
}

impl Resolved {
    pub fn action(&self, name: &str) -> Option<&ResolvedAction> {
        self.actions.iter().find(|a| a.name == name)
    }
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

fn literal_value(lit: &Literal, ty: &Type, what: &str) -> Result<Value, String> {
    match (lit, ty) {
        (Literal::Bool(b), Type::Bool) => Ok(Value::Bool(*b)),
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
                .map(|(i, it)| literal_value(it, elem, &format!("{what}[{i}]")))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Value::Array(vals))
        }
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
                        Some(lit) => literal_value(lit, &f.ty, &format!("{what}.{}", f.name))?,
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
            .map(|(i, x)| literal_value(x, elem, &format!("{what}[{i}]")))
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
                Ok((key, literal_value(x, elem, &at)?))
            })
            .collect::<Result<Vec<_>, String>>()
            .map(Value::dict),
        (_, Type::Error) => Err(format!(
            "{what}: error values cannot be set from a contract"
        )),
        _ => Err(format!(
            "{what}: expected a value of type {}",
            ty.describe()
        )),
    }
}

/// Check a contract against the IR of its target and resolve every name.
pub fn resolve(file: &str, c: &ContractFile, m: &Module) -> Result<Resolved, ContractError> {
    let invalid = |message: String| ContractError::Invalid {
        file: file.into(),
        message,
    };
    if c.target.language != "go" {
        return Err(invalid(format!(
            "target language `{}` is not supported yet (supported: go)",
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
                "initial: `{name}` is a mutex and starts unlocked"
            )));
        };
        let v = literal_value(lit, ty, &format!("initial.{name}")).map_err(invalid)?;
        initial.insert(name.clone(), v);
    }

    // Actions.
    if c.actions.is_empty() {
        return Err(invalid("a contract needs at least one action".into()));
    }
    let mut actions = Vec::new();
    let mut clocks: BTreeMap<String, Vec<i128>> = BTreeMap::new();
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
                    "action `{name}`: parameter `{}` ({}) needs a domain, e.g. `{}: {{ range: [0, 3] }}`",
                    p.name,
                    p.ty.describe(),
                    p.name
                ))
            })?;
            let what = format!("action `{name}` parameter `{}`", p.name);
            let values: Vec<Value> = match (&spec.range, &spec.values) {
                (Some([lo, hi]), None) => {
                    if lo > hi {
                        return Err(invalid(format!("{what}: empty range [{lo}, {hi}]")));
                    }
                    if (hi - lo) as u64 >= MAX_DOMAIN as u64 {
                        return Err(invalid(format!(
                            "{what}: range has more than {MAX_DOMAIN} values"
                        )));
                    }
                    (*lo..=*hi)
                        .map(|v| literal_value(&Literal::Int(v), &p.ty, &what))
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
                        .map(|v| literal_value(v, &p.ty, &what))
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
                if !matches!(p.ty, Type::Int { .. }) {
                    return Err(invalid(format!(
                        "{what}: only integer parameters can follow a clock"
                    )));
                }
                let mut ints: Vec<i128> = values
                    .iter()
                    .map(|v| match v {
                        Value::Int(i) => *i,
                        _ => unreachable!(),
                    })
                    .collect();
                ints.sort();
                ints.dedup();
                match clocks.get(clock) {
                    Some(existing) if existing != &ints => {
                        return Err(invalid(format!(
                            "{what}: every parameter on clock `{clock}` must use the same domain"
                        )));
                    }
                    _ => {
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
        actions.push(ResolvedAction {
            name: name.to_string(),
            params,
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

    // Invariants.
    let mut invariants = Vec::new();
    for inv in &c.invariants {
        if !is_identifier(&inv.name) {
            return Err(invalid(format!(
                "invariant name `{}` must be an identifier (letters, digits, underscore)",
                inv.name
            )));
        }
        if invariants
            .iter()
            .any(|x: &ResolvedInvariant| x.name == inv.name)
        {
            return Err(invalid(format!(
                "invariant `{}` is declared twice",
                inv.name
            )));
        }
        let e = expr::compile(&inv.assert, m).map_err(|e| ContractError::Expression {
            file: file.into(),
            invariant: inv.name.clone(),
            source_text: inv.assert.clone(),
            message: e.message,
            span: e.span,
        })?;
        if e.ty != expr::Ty::Bool {
            return Err(ContractError::Expression {
                file: file.into(),
                invariant: inv.name.clone(),
                source_text: inv.assert.clone(),
                message: "an invariant must be a boolean expression".into(),
                span: (0, inv.assert.len()),
            });
        }
        invariants.push(ResolvedInvariant {
            name: inv.name.clone(),
            source: inv.assert.clone(),
            expr: e,
            description: inv.description.clone(),
        });
    }

    Ok(Resolved {
        name: c.name.clone().unwrap_or_else(|| default_name(file)),
        file: file.into(),
        target: c.target.clone(),
        initial,
        actions,
        callers: c.model.callers,
        max_calls: c.model.max_calls,
        max_len: c.model.max_len,
        invariants,
        checks: c.checks.clone(),
        assumptions: c.assumptions.clone(),
        clocks,
    })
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
}
