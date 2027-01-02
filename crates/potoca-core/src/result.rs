use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Outcome of checking one property. The order of variants is meaningful:
/// see [`Status::is_success`] and [`Status::severity_rank`].
///
/// A status never upgrades: an inconclusive run is never reported as a proof,
/// and a bounded run is never reported as exhaustive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Status {
    /// Deductively proven for all inputs (no backend offers this yet).
    Proven,
    /// Every reachable state of the finite model was explored and satisfies
    /// the property.
    ModelChecked,
    /// The property holds for every behaviour up to the stated bound, or for
    /// every sequentially consistent one if the code has, or may have, a
    /// data race.
    BoundedVerified,
    /// The property held on sampled executions only.
    PropertyTested,
    /// A counterexample was found.
    Violated,
    /// The run finished without a verdict (for example the backend's integer
    /// range was exceeded).
    Inconclusive,
    /// The code or contract uses constructs that cannot be translated faithfully.
    Unsupported,
    Timeout,
    Error,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Proven => "PROVEN",
            Status::ModelChecked => "MODEL_CHECKED",
            Status::BoundedVerified => "BOUNDED_VERIFIED",
            Status::PropertyTested => "PROPERTY_TESTED",
            Status::Violated => "VIOLATED",
            Status::Inconclusive => "INCONCLUSIVE",
            Status::Unsupported => "UNSUPPORTED",
            Status::Timeout => "TIMEOUT",
            Status::Error => "ERROR",
        }
    }

    /// Statuses that count as "the property holds" (with differing strength).
    pub fn is_success(self) -> bool {
        matches!(
            self,
            Status::Proven
                | Status::ModelChecked
                | Status::BoundedVerified
                | Status::PropertyTested
        )
    }

    /// Process exit code contribution; the CLI exits with the maximum.
    /// 0 = holds, 1 = violated, 2 = no verdict, 4 = tool error.
    pub fn exit_code(self) -> i32 {
        match self {
            Status::Proven
            | Status::ModelChecked
            | Status::BoundedVerified
            | Status::PropertyTested => 0,
            Status::Violated => 1,
            Status::Inconclusive | Status::Unsupported | Status::Timeout => 2,
            Status::Error => 4,
        }
    }
}

impl std::fmt::Display for Status {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What a result is about: the model, or the original implementation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Subject {
    /// The property was checked on a model extracted from the code. It
    /// transfers to the implementation only under the listed assumptions.
    ExtractedModel,
    /// The counterexample was replayed on the real implementation.
    Implementation,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceLocation {
    pub file: String,
    pub line: u32,
    pub column: u32,
}

/// A function that was active when a step happened, and where it was called.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallFrame {
    pub function: String,
    pub called_at: SourceLocation,
    /// Called by a `defer`, when the function containing it returned.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deferred: bool,
}

/// One state of a counterexample: shared fields plus, for concurrent models,
/// what each caller is doing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TraceState {
    pub fields: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub callers: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TraceStep {
    pub index: usize,
    /// Caller (thread) that took the step; 1 in sequential models.
    pub caller: u32,
    /// `call`, `step`, `return` or `panic`.
    pub event: String,
    pub action: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub args: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub returned: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<SourceLocation>,
    /// Functions between the action and `location`, innermost first. Empty
    /// when the location is in the action itself.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub call_stack: Vec<CallFrame>,
    /// Field changes caused by this step: name -> (before, after).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub changes: BTreeMap<String, (String, String)>,
    pub state: TraceState,
    /// What the clock showed, in steps that read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clock: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Counterexample {
    pub initial: TraceState,
    pub steps: Vec<TraceStep>,
    /// Values of the property's sub-expressions in the violating state.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evaluation: Vec<(String, String)>,
}

impl Counterexample {
    /// The sequence of completed calls (for replay on the implementation).
    pub fn calls(&self) -> Vec<&TraceStep> {
        self.steps.iter().filter(|s| s.event == "call").collect()
    }
}

/// Outcome of replaying a counterexample on the real implementation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Replay {
    /// The implementation reached the same violation.
    Confirmed {
        detail: String,
    },
    /// The implementation diverged from the model (a frontend bug).
    Diverged {
        detail: String,
    },
    /// Replay is not possible for this trace (e.g. it needs a specific
    /// interleaving of concurrent calls).
    NotReplayable {
        reason: String,
    },
    NotRun {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PropertyResult {
    pub name: String,
    /// `contract`, or `builtin` for properties Potoca always checks
    /// (no panics, no deadlocks, ...).
    pub origin: String,
    pub status: Status,
    pub subject: Subject,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expression: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counterexample: Option<Counterexample>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay: Option<Replay>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<SourceLocation>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Exploration {
    pub states_generated: Option<u64>,
    pub distinct_states: Option<u64>,
    pub depth: Option<u64>,
    /// Bound on the number of calls, when the run was bounded by the contract
    /// or by Potoca after a violation.
    pub max_calls: Option<u32>,
    /// Longest slice explored, when some behaviour needed a longer one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_len: Option<u32>,
    /// Last reading of the clock, when the code reads one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clock_until: Option<String>,
    /// Concurrent callers in the model.
    pub callers: u32,
    pub duration_ms: u128,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub code: String,
    pub severity: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<SourceLocation>,
}

/// Result of verifying one contract.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContractResult {
    pub format_version: u32,
    /// Content-derived identifier, stable for identical inputs.
    pub id: String,
    pub contract: String,
    pub contract_file: String,
    pub target: String,
    pub backend: String,
    pub backend_version: Option<String>,
    pub status: Status,
    pub properties: Vec<PropertyResult>,
    pub exploration: Exploration,
    /// Hypotheses under which model results transfer to the implementation.
    pub assumptions: Vec<String>,
    pub diagnostics: Vec<Diagnostic>,
    pub reproduce: String,
    /// Fingerprints of every input that influenced the result.
    pub inputs: BTreeMap<String, String>,
    /// The `ERROR` is in the contract, not in a tool.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub invalid_contract: bool,
}

impl ContractResult {
    /// Whether verdicts cover sequentially consistent interleavings only:
    /// calls overlap, and nothing shows that the code has no data race.
    pub fn may_race(&self) -> bool {
        let check =
            (self.properties.iter()).find(|p| p.origin == "builtin" && p.name == "NoDataRace");
        self.exploration.callers > 1
            && check.is_none_or(|p| !matches!(p.status, Status::Proven | Status::ModelChecked))
    }

    /// Exit code of the CLI for this result: that of the status, except that
    /// an invalid contract is a usage error (3).
    pub fn exit_code(&self) -> i32 {
        match self.status {
            Status::Error if self.invalid_contract => 3,
            status => status.exit_code(),
        }
    }

    /// Aggregate status: the worst property status, where an error beats a
    /// timeout, which beats an unsupported construct, which beats a violation...
    pub fn aggregate(properties: &[PropertyResult]) -> Status {
        // A passing conformance test is a separate signal about the
        // extraction; it must not downgrade an exhaustive verdict. A failing
        // one does count.
        properties
            .iter()
            .filter(|p| {
                !(p.name == "Conformance" && p.origin == "builtin" && p.status.is_success())
            })
            .map(|p| p.status)
            .max_by_key(|s| s.severity_rank())
            .unwrap_or(Status::Inconclusive)
    }
}

impl Status {
    /// Ranking used to aggregate: higher is worse.
    pub fn severity_rank(self) -> u8 {
        match self {
            Status::Proven => 0,
            Status::ModelChecked => 1,
            Status::BoundedVerified => 2,
            Status::PropertyTested => 3,
            Status::Inconclusive => 4,
            Status::Unsupported => 5,
            Status::Timeout => 6,
            Status::Violated => 7,
            Status::Error => 8,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prop(status: Status) -> PropertyResult {
        PropertyResult {
            name: "p".into(),
            origin: "contract".into(),
            status,
            subject: Subject::ExtractedModel,
            expression: None,
            message: None,
            counterexample: None,
            replay: None,
            location: None,
        }
    }

    #[test]
    fn inconclusive_never_aggregates_to_success() {
        let s =
            ContractResult::aggregate(&[prop(Status::ModelChecked), prop(Status::Inconclusive)]);
        assert_eq!(s, Status::Inconclusive);
        assert!(!s.is_success());
    }

    #[test]
    fn bounded_never_upgrades_to_exhaustive() {
        let s =
            ContractResult::aggregate(&[prop(Status::ModelChecked), prop(Status::BoundedVerified)]);
        assert_eq!(s, Status::BoundedVerified);
    }

    #[test]
    fn violation_dominates() {
        let s = ContractResult::aggregate(&[prop(Status::Unsupported), prop(Status::Violated)]);
        assert_eq!(s, Status::Violated);
        assert_eq!(s.exit_code(), 1);
    }

    #[test]
    fn passing_conformance_does_not_downgrade() {
        let mut c = prop(Status::PropertyTested);
        c.name = "Conformance".into();
        c.origin = "builtin".into();
        assert_eq!(
            ContractResult::aggregate(&[prop(Status::ModelChecked), c.clone()]),
            Status::ModelChecked
        );
        c.status = Status::Error;
        assert_eq!(
            ContractResult::aggregate(&[prop(Status::ModelChecked), c]),
            Status::Error
        );
    }

    #[test]
    fn empty_is_inconclusive() {
        assert_eq!(ContractResult::aggregate(&[]), Status::Inconclusive);
    }

    #[test]
    fn statuses_serialize_in_screaming_case() {
        assert_eq!(
            serde_json::to_string(&Status::BoundedVerified).unwrap(),
            "\"BOUNDED_VERIFIED\""
        );
    }

    #[test]
    fn only_a_race_check_that_holds_rules_a_race_out() {
        let mut r = ContractResult {
            format_version: 1,
            id: "r-0".into(),
            contract: "c".into(),
            contract_file: "c".into(),
            target: "t".into(),
            backend: "tlc".into(),
            backend_version: None,
            status: Status::Inconclusive,
            properties: vec![],
            exploration: Exploration {
                callers: 2,
                ..Default::default()
            },
            assumptions: vec![],
            diagnostics: vec![],
            reproduce: String::new(),
            inputs: BTreeMap::new(),
            invalid_contract: false,
        };
        assert!(r.may_race(), "nobody looked");
        for (status, may_race) in [
            (Status::ModelChecked, false),
            (Status::BoundedVerified, true),
            (Status::Violated, true),
            (Status::Inconclusive, true),
            (Status::Unsupported, true),
            (Status::Timeout, true),
            (Status::Error, true),
        ] {
            r.properties = vec![PropertyResult {
                name: "NoDataRace".into(),
                origin: "builtin".into(),
                ..prop(status)
            }];
            assert_eq!(r.may_race(), may_race, "{status}");
        }
        r.exploration.callers = 1;
        assert!(!r.may_race(), "calls do not overlap");
    }
}
