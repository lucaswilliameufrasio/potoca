//! Differential testing between the extracted IR and the real implementation.
//!
//! Random call sequences (deterministic seed) are executed by the IR reference
//! interpreter and by the compiled Go code; return values, panics and the
//! state after every call must agree. A disagreement is a frontend bug and
//! invalidates model-checking verdicts for that contract.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use potoca_contracts::expr;
use potoca_core::{Exploration, PropertyResult, Status, Subject};
use potoca_go::harness::{self, Call};
use potoca_ir::interp::{self, Outcome, State};
use potoca_ir::{FieldKind, Value};

use crate::pipeline::{Env, Prepared};

/// xorshift64*: tiny, deterministic, dependency-free.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed.max(1))
    }

    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

fn seed_for(name: &str) -> u64 {
    name.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    })
}

fn canon_state(s: &State, p: &Prepared) -> BTreeMap<String, String> {
    s.fields
        .iter()
        .map(|(k, v)| (k.clone(), canon_value(&s.deep(v), p)))
        .collect()
}

fn canon_value(v: &Value, p: &Prepared) -> String {
    if p.parsed.target.language == "rust" {
        potoca_rust::harness::canon(v, &p.module)
    } else {
        harness::canon(v, &p.module)
    }
}

fn values_agree(p: &Prepared, model: &str, observed: &str) -> bool {
    if p.parsed.target.language == "rust" {
        model == observed
    } else {
        harness::matches(model, observed)
    }
}

/// Whether a model panic and an implementation panic describe the same failure.
pub fn panics_agree(language: &str, model: &str, observed: &str) -> bool {
    if language == "rust" {
        rust_panic_kind(model) == rust_panic_kind(observed)
    } else {
        normalize_panic(model) == normalize_panic(observed)
    }
}

/// Rustc adds the index and length to a bounds panic, and reports
/// `unreachable!` as an internal error. The model records the kind.
fn rust_panic_kind(msg: &str) -> String {
    if msg == "index out of bounds" || msg.starts_with("index out of bounds:") {
        return "index out of bounds".into();
    }
    if msg == "unreachable" || msg == "internal error: entered unreachable code" {
        return "unreachable".into();
    }
    msg.to_string()
}

/// Strip variable parts of Go runtime panic messages ("[5] ").
pub fn normalize_panic(msg: &str) -> String {
    if !msg.starts_with("runtime error:") {
        return msg.to_string();
    }
    let mut out = String::new();
    let mut skip = false;
    for c in msg.chars() {
        match c {
            '[' => skip = true,
            ']' if skip => skip = false,
            _ if !skip => out.push(c),
            _ => {}
        }
    }
    let out = out.split_whitespace().collect::<Vec<_>>().join(" ");
    // Go prints "[i] with length n" for i >= 0 but only "[i]" for negative
    // indices; the model records the length. Compare the panic kind.
    // The same goes for the bounds and lengths of slices.
    const KINDS: [&str; 2] = [
        "runtime error: index out of range",
        "runtime error: slice bounds out of range",
    ];
    match KINDS.iter().find(|k| out.starts_with(*k)) {
        Some(kind) => kind.to_string(),
        None => out,
    }
}

/// Errors that end a Go process: `recover` does not see them.
const FATAL: [&str; 3] = [
    interp::UNLOCK_OF_UNLOCKED,
    interp::UNLOCK_OF_UNLOCKED_RW,
    interp::RUNLOCK_OF_UNLOCKED,
];

fn too_slow(limit: Duration) -> String {
    format!("it did not finish within {}s", limit.as_secs())
}

/// Steps an interpreted call may take.
const FUEL: usize = 100_000;
/// Outcomes of one call, or states after it, worth comparing.
const LIMIT: usize = 5_000;

fn initial_state(p: &Prepared) -> State {
    let mut st = State::zero(&p.module);
    for (k, v) in &p.resolved.initial {
        st.set(k, v);
    }
    st
}

/// The state as contracts see it.
fn contents(st: &State) -> BTreeMap<String, Value> {
    let fields = st.fields.iter();
    fields.map(|(k, v)| (k.clone(), st.deep(v))).collect()
}

/// A postcondition of the call that its outcome breaks. The implementation
/// did the same, so this holds for it too.
fn broken<'p>(
    p: &'p Prepared,
    call: &Call,
    before: &State,
    after: &State,
    outcome: &Outcome,
) -> Option<&'p str> {
    let Outcome::Returned(results) = outcome else {
        return None;
    };
    let action = p.resolved.action(&call.method)?;
    if action.ensures.is_empty() {
        return None;
    }
    let named = action.params.iter().map(|(n, _)| n.clone());
    let facts = expr::CallFacts {
        args: named.zip(call.args.iter().cloned()).collect(),
        before: &contents(before),
        after: &contents(after),
        results: results.clone(),
    };
    let fails = |e: &&potoca_contracts::ResolvedInvariant| {
        matches!(
            expr::eval(&e.expr, &expr::after_call(&e.expr, &facts)),
            Ok(expr::Val::Bool(false)) | Err(expr::EvalError::NoValue(_))
        )
    };
    action.ensures.iter().find(fails).map(|e| e.name.as_str())
}

/// Whether the contract lets clients make this call now.
fn permitted(p: &Prepared, call: &str, args: &[Value], st: &State) -> Result<bool, String> {
    let Some(action) = p.resolved.action(call) else {
        return Ok(true);
    };
    let Some((_, e)) = &action.requires else {
        return Ok(true);
    };
    let named = action.params.iter().map(|(n, _)| n.clone());
    let at = expr::before_call(&contents(st), named.zip(args.iter().cloned()));
    match expr::eval(e, &at) {
        Ok(v) => Ok(v == expr::Val::Bool(true)),
        Err(e) => Err(format!("requires of {call}: {e}")),
    }
}

/// Call sequences to compare, and why others stopped early.
#[derive(Default)]
pub struct Sample {
    pub seqs: Vec<Vec<Call>>,
    /// Sequences cut before a call that never returns or that kills the
    /// process, which a test cannot observe.
    pub cut: usize,
    /// The first call the interpreter could not run.
    pub error: Option<String>,
}

/// Generate `n` call sequences that the model can follow to the end.
pub fn sample(p: &Prepared, n: usize, max_len: usize, limit: Duration) -> Sample {
    let start = Instant::now();
    let mut rng = Rng::new(seed_for(&p.resolved.name));
    let mut out = Sample::default();
    for _ in 0..n {
        let len = 1 + rng.below(max_len);
        let mut st = initial_state(p);
        let mut clocks: BTreeMap<String, i128> = p
            .resolved
            .clocks
            .iter()
            .map(|(k, v)| (k.clone(), v[0]))
            .collect();
        let mut calls = Vec::new();
        'seq: for _ in 0..len {
            if start.elapsed() > limit {
                out.error = Some(too_slow(limit));
                return out;
            }
            let action = &p.resolved.actions[rng.below(p.resolved.actions.len())];
            let mut args = Vec::new();
            let mut advance = Vec::new();
            for (_, d) in &action.params {
                let candidates: Vec<&Value> = match &d.clock {
                    Some(c) => d
                        .values
                        .iter()
                        .filter(|v| matches!(v, Value::Int(i) | Value::Time(i) if *i >= clocks[c]))
                        .collect(),
                    None => d.values.iter().collect(),
                };
                if candidates.is_empty() {
                    break 'seq;
                }
                let v = candidates[rng.below(candidates.len())].clone();
                if let (Some(c), Value::Int(i) | Value::Time(i)) = (&d.clock, &v) {
                    advance.push((c.clone(), *i));
                }
                args.push(v);
            }
            match permitted(p, &action.name, &args, &st) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(why) => {
                    out.error.get_or_insert(why);
                    break;
                }
            }
            if let Some(k) = &p.resolved.clock {
                // Mostly short waits, so that long sequences stay possible.
                let left = (k.until - st.now) / k.step;
                let most = if rng.below(4) == 0 { left } else { left.min(2) };
                st.now += k.step * rng.below(most as usize + 1) as i128;
            }
            let mut next = st.clone();
            let outcome = match interp::call(&p.module, &mut next, &action.name, &args, FUEL) {
                Ok(o) => o,
                Err(e) => {
                    out.error.get_or_insert(format!("{}: {e}", action.name));
                    break;
                }
            };
            let stop = match outcome {
                Outcome::Returned(_) => false,
                Outcome::Panicked { message, .. } if FATAL.contains(&message.as_str()) => {
                    out.cut += 1;
                    break;
                }
                Outcome::Panicked { .. } => true,
                Outcome::Deadlock { .. } | Outcome::OutOfFuel => {
                    out.cut += 1;
                    break;
                }
            };
            for (c, i) in advance {
                clocks.insert(c, i);
            }
            calls.push(Call {
                method: action.name.clone(),
                args,
                now: next.now,
            });
            st = next;
            if stop {
                break;
            }
        }
        if !calls.is_empty() {
            out.seqs.push(calls);
        }
    }
    out
}

pub fn run(
    env: &Env,
    p: &Prepared,
    verdicts: &[PropertyResult],
    explored: &Exploration,
) -> PropertyResult {
    // Calls that the model checker covered, if it found everything to hold.
    let covered = match explored.max_calls {
        _ if explored.max_len.is_some() || !verdicts.iter().all(|v| v.status.is_success()) => 0,
        Some(n) => n as usize,
        None => usize::MAX,
    };
    let n = env.project.config.execution.conformance_samples.max(1) as usize;
    let timeout = Duration::from_secs(env.project.config.execution.timeout_seconds.max(1));
    let Sample { seqs, cut, error } = sample(p, n, 8, timeout);
    let mk = |status, message: String| PropertyResult {
        name: "Conformance".into(),
        origin: "builtin".into(),
        status,
        subject: Subject::Implementation,
        expression: None,
        message: Some(message),
        counterexample: None,
        replay: None,
        location: None,
    };
    if let Some(e) = error {
        return mk(
            Status::Inconclusive,
            format!("the interpreter of the model could not run every sampled call: {e}"),
        );
    }
    if seqs.is_empty() {
        return mk(
            Status::Inconclusive,
            format!(
                "none of {n} random sequences has a call that can be compared, so the implementation was not tested"
            ),
        );
    }
    let runs = match run_implementation(env, p, &seqs, timeout) {
        Ok(r) => r,
        Err(e) => {
            return mk(
                Status::Inconclusive,
                format!("could not execute the implementation: {e}"),
            );
        }
    };
    let data_fields: Vec<&str> = p
        .module
        .state
        .fields
        .iter()
        .filter(|f| matches!(f.kind, FieldKind::Data { .. }))
        .map(|f| f.name.as_str())
        .collect();
    let mut total_calls = 0;
    let mut chose = false;
    // Sequences that left the contract, and calls that panicked while the
    // model has no state to compare.
    let (mut outside, mut unseen) = (0, 0);
    let start = Instant::now();
    for (i, (calls, run)) in seqs.iter().zip(&runs).enumerate() {
        // Every state the model allows so far: with map iterations there can
        // be more than one, and the implementation must match one of them.
        let mut states = vec![initial_state(p)];
        for (k, call) in calls.iter().enumerate() {
            let args: Vec<String> = call.args.iter().map(|a| a.to_string()).collect();
            let label = format!(
                "sequence {i}, call {} {}({})",
                k + 1,
                call.method,
                args.join(", ")
            );
            let Some(obs) = run.calls.get(k) else {
                return mk(
                    Status::Error,
                    format!("{label}: the implementation did not run this call"),
                );
            };
            // The implementation may have taken another path than the sample,
            // one from which the contract does not allow this call.
            let mut allowed = Vec::new();
            for mut st in states {
                st.now = call.now;
                match permitted(p, &call.method, &call.args, &st) {
                    Ok(true) => allowed.push(st),
                    Ok(false) => {}
                    Err(why) => return mk(Status::Inconclusive, format!("{label}: {why}")),
                }
            }
            states = allowed;
            if states.is_empty() {
                outside += 1;
                break;
            }
            total_calls += 1;
            let mut next: Vec<State> = Vec::new();
            let mut tried = 0;
            let mut mismatch = None;
            let mut kept = false;
            let mut contradiction = None;
            for st in &states {
                if start.elapsed() > timeout {
                    let why = too_slow(timeout);
                    return mk(
                        Status::Inconclusive,
                        format!("comparing with the interpreter of the model: {why}"),
                    );
                }
                if next.len() > LIMIT {
                    return mk(
                        Status::Inconclusive,
                        format!("{label}: {}", interp::InterpError::TooManyOutcomes(LIMIT)),
                    );
                }
                let allowed =
                    match interp::outcomes(&p.module, st, &call.method, &call.args, FUEL, LIMIT) {
                        Ok(a) => a,
                        Err(e) => return mk(Status::Inconclusive, format!("{label}: {e}")),
                    };
                for (after, outcome) in allowed {
                    tried += 1;
                    let why = differs(p, call, &after, &outcome, obs, &data_fields);
                    if why.is_none() && k < covered {
                        match broken(p, call, st, &after, &outcome) {
                            Some(name) => contradiction = Some(name),
                            None => kept = true,
                        }
                    }
                    match why {
                        None if next.contains(&after) => {}
                        None => next.push(after),
                        Some(why) => {
                            mismatch.get_or_insert(why);
                        }
                    }
                }
            }
            chose |= tried > 1;
            if next.is_empty() {
                let why = mismatch.unwrap_or_default();
                let among = if tried > 1 {
                    format!(" (and none of the {tried} outcomes the model allows matches)")
                } else {
                    String::new()
                };
                return mk(Status::Error, format!("{label}: {why}{among}"));
            }
            if let Some(name) = contradiction.filter(|_| !kept) {
                return mk(
                    Status::Error,
                    format!(
                        "{label}: the implementation and the model agree on a result that breaks {name}, but the model checker did not report it; this is a defect in Potoca"
                    ),
                );
            }
            if next.len() > LIMIT {
                return mk(
                    Status::Inconclusive,
                    format!("{label}: {}", interp::InterpError::TooManyOutcomes(LIMIT)),
                );
            }
            states = next;
            if obs.panic.is_some() {
                let proc = p.module.procedure(&call.method);
                unseen += usize::from(proc.is_some_and(|pr| pr.defers_effects));
                break; // the harness stops here too
            }
        }
    }
    mk(
        Status::PropertyTested,
        format!(
            "the IR and the implementation agreed on {} random sequences ({} calls): return values, panics and every field after every call{}{}{}{}",
            seqs.len(),
            total_calls,
            if cut > 0 {
                format!(
                    "; {cut} sequences stop before a call that blocks, does not finish or kills the process"
                )
            } else {
                String::new()
            },
            if outside > 0 {
                format!(
                    "; {outside} sequences stop where the implementation took a path from which the contract does not allow the next call"
                )
            } else {
                String::new()
            },
            if unseen > 0 {
                format!(
                    "; the fields after {unseen} panics were not compared, because deferred calls ran that the model leaves out"
                )
            } else {
                String::new()
            },
            if chose {
                "; where map iteration order matters, the implementation took one of the outcomes the model allows"
            } else {
                ""
            }
        ),
    )
}

/// How an outcome of the model differs from what the implementation did.
fn differs(
    p: &Prepared,
    call: &Call,
    after: &State,
    outcome: &Outcome,
    obs: &ImplObs,
    data_fields: &[&str],
) -> Option<String> {
    match (outcome, &obs.panic) {
        (Outcome::Panicked { message, .. }, Some(b)) => {
            if !panics_agree(&p.parsed.target.language, message, b) {
                return Some(format!(
                    "model panics with {message:?}, implementation with {b:?}"
                ));
            }
            // Go ran deferred calls while panicking; the model stopped before
            // them, so there is nothing to compare (ADR 0011).
            let proc = p.module.procedure(&call.method);
            if proc.is_some_and(|pr| pr.defers_effects) {
                return None;
            }
        }
        (Outcome::Panicked { message, .. }, None) => {
            return Some(format!("model panics ({message}), implementation returns"));
        }
        (Outcome::Returned(_), Some(b)) => {
            return Some(format!("implementation panics ({b}), model returns"));
        }
        (Outcome::Returned(vals), None) => {
            let ret: Vec<String> = vals.iter().map(|v| canon_value(v, p)).collect();
            let agree = ret.len() == obs.ret.len()
                && ret.iter().zip(&obs.ret).all(|(a, b)| values_agree(p, a, b));
            if !agree {
                return Some(format!(
                    "model returns {ret:?}, implementation {:?}",
                    obs.ret
                ));
            }
        }
        (Outcome::Deadlock { mutex }, _) => {
            return Some(format!("model blocks on {mutex}, implementation does not"));
        }
        (Outcome::OutOfFuel, _) => {
            return Some("model does not finish, implementation does".into());
        }
    }
    let state = canon_state(after, p);
    data_fields.iter().find_map(|f| {
        let (a, b) = (state.get(*f), obs.state.get(*f));
        let same = matches!((a, b), (Some(a), Some(b)) if values_agree(p, a, b));
        (!same).then(|| format!("{f} is {a:?} in the model but {b:?} in the implementation"))
    })
}

struct ImplRun {
    calls: Vec<ImplObs>,
}

struct ImplObs {
    ret: Vec<String>,
    panic: Option<String>,
    state: BTreeMap<String, String>,
}

fn run_implementation(
    env: &Env,
    p: &Prepared,
    seqs: &[Vec<Call>],
    timeout: std::time::Duration,
) -> Result<Vec<ImplRun>, String> {
    if p.parsed.target.language == "rust" {
        let rust_seqs: Vec<Vec<potoca_rust::harness::Call>> = seqs
            .iter()
            .map(|seq| {
                seq.iter()
                    .map(|c| potoca_rust::harness::Call {
                        method: c.method.clone(),
                        args: c.args.clone(),
                    })
                    .collect()
            })
            .collect();
        let runs = potoca_rust::harness::run(
            &p.module,
            &env.project.root,
            &p.resolved.initial,
            &rust_seqs,
            timeout,
            &env.project.config.rust.profile,
            potoca_rust::Permission {
                allow_exec: env.allow_exec,
                trust_project_tools: env.trust_project_tools,
            },
        )
        .map_err(|e| e.to_string())?;
        Ok(runs
            .into_iter()
            .map(|r| ImplRun {
                calls: r
                    .calls
                    .into_iter()
                    .map(|o| ImplObs {
                        ret: o.ret,
                        panic: o.panic,
                        state: o.state,
                    })
                    .collect(),
            })
            .collect())
    } else {
        let runs = harness::run(
            &p.module,
            &env.project.root,
            &p.resolved.initial,
            seqs,
            timeout,
        )
        .map_err(|e| e.to_string())?;
        Ok(runs
            .into_iter()
            .map(|r| ImplRun {
                calls: r
                    .calls
                    .into_iter()
                    .map(|o| ImplObs {
                        ret: o.ret,
                        panic: o.panic,
                        state: o.state,
                    })
                    .collect(),
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_index_panics() {
        assert_eq!(
            normalize_panic("runtime error: index out of range [5] with length 3"),
            normalize_panic("runtime error: index out of range [-1]")
        );
        assert_ne!(normalize_panic("bad [a]"), normalize_panic("bad [b]"));
    }

    #[test]
    fn rust_bounds_and_unreachable_panics_agree_with_the_model() {
        assert!(panics_agree(
            "rust",
            "index out of bounds",
            "index out of bounds: the len is 2 but the index is 2"
        ));
        assert!(panics_agree(
            "rust",
            "unreachable",
            "internal error: entered unreachable code"
        ));
        assert!(!panics_agree("rust", "index out of bounds", "boom"));
        assert!(!panics_agree(
            "go",
            "index out of bounds",
            "index out of bounds: the len is 2 but the index is 2"
        ));
    }

    #[test]
    fn rng_is_deterministic() {
        let mut a = Rng::new(42);
        let mut b = Rng::new(42);
        for _ in 0..10 {
            assert_eq!(a.next(), b.next());
        }
    }
}
