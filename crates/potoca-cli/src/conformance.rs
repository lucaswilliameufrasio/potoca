//! Differential testing between the extracted IR and the real implementation.
//!
//! Random call sequences (deterministic seed) are executed by the IR reference
//! interpreter and by the compiled Go code; return values, panics and the
//! state after every call must agree. A disagreement is a frontend bug and
//! invalidates model-checking verdicts for that contract.

use std::collections::BTreeMap;
use std::time::Duration;

use potoca_core::{PropertyResult, Status, Subject};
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

#[derive(Debug, Clone, PartialEq)]
pub struct Expected {
    pub ret: Vec<String>,
    pub panic: Option<String>,
    pub state: BTreeMap<String, String>,
}

fn canon_state(s: &State, p: &Prepared) -> BTreeMap<String, String> {
    s.fields
        .iter()
        .map(|(k, v)| (k.clone(), harness::canon(&s.deep(v), &p.module)))
        .collect()
}

/// Strip variable parts of Go runtime panic messages ("[5] ").
pub fn normalize_panic(msg: &str) -> String {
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

/// Generate `n` sequences and their IR-predicted observations.
pub fn sample(p: &Prepared, n: usize, max_len: usize) -> Vec<(Vec<Call>, Vec<Expected>)> {
    let mut rng = Rng::new(seed_for(&p.resolved.name));
    let mut out = Vec::new();
    for _ in 0..n {
        let len = 1 + rng.below(max_len);
        let mut st = State::zero(&p.module);
        for (k, v) in &p.resolved.initial {
            st.set(k, v);
        }
        let mut clocks: BTreeMap<String, i128> = p
            .resolved
            .clocks
            .iter()
            .map(|(k, v)| (k.clone(), v[0]))
            .collect();
        let mut calls = Vec::new();
        let mut expected = Vec::new();
        'seq: for _ in 0..len {
            let action = &p.resolved.actions[rng.below(p.resolved.actions.len())];
            let mut args = Vec::new();
            let mut advance = Vec::new();
            for (_, d) in &action.params {
                let candidates: Vec<&Value> = match &d.clock {
                    Some(c) => d
                        .values
                        .iter()
                        .filter(|v| matches!(v, Value::Int(i) if *i >= clocks[c]))
                        .collect(),
                    None => d.values.iter().collect(),
                };
                if candidates.is_empty() {
                    break 'seq;
                }
                let v = candidates[rng.below(candidates.len())].clone();
                if let (Some(c), Value::Int(i)) = (&d.clock, &v) {
                    advance.push((c.clone(), *i));
                }
                args.push(v);
            }
            let mut next = st.clone();
            let outcome = match interp::call(&p.module, &mut next, &action.name, &args, 100_000) {
                Ok(o) => o,
                Err(_) => break,
            };
            let (ret, panic) = match outcome {
                Outcome::Returned(vals) => (
                    vals.iter().map(|v| harness::canon(v, &p.module)).collect(),
                    None,
                ),
                // Unlocking an unlocked mutex is a fatal, unrecoverable error in Go.
                Outcome::Panicked { message, .. } if message.starts_with("sync:") => break,
                Outcome::Panicked { message, .. } => (Vec::new(), Some(message)),
                Outcome::Deadlock { .. } | Outcome::OutOfFuel => break,
            };
            for (c, i) in advance {
                clocks.insert(c, i);
            }
            st = next;
            let stop = panic.is_some();
            expected.push(Expected {
                ret,
                panic,
                state: canon_state(&st, p),
            });
            calls.push(Call {
                method: action.name.clone(),
                args,
            });
            if stop {
                break;
            }
        }
        if !calls.is_empty() {
            out.push((calls, expected));
        }
    }
    out
}

pub fn run(env: &Env, p: &Prepared) -> PropertyResult {
    let n = env.project.config.execution.conformance_samples.max(1) as usize;
    let samples = sample(p, n, 8);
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
    let seqs: Vec<Vec<Call>> = samples.iter().map(|(c, _)| c.clone()).collect();
    let timeout = Duration::from_secs(env.project.config.execution.timeout_seconds.max(1));
    let runs = match harness::run(
        &p.module,
        &env.project.root,
        &p.resolved.initial,
        &seqs,
        timeout,
    ) {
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
    for (i, ((calls, expected), run)) in samples.iter().zip(&runs).enumerate() {
        if run.calls.len() != expected.len() {
            return mk(
                Status::Error,
                format!(
                    "sequence {i}: the implementation ran {} calls, the model {}",
                    run.calls.len(),
                    expected.len()
                ),
            );
        }
        for (k, (exp, obs)) in expected.iter().zip(&run.calls).enumerate() {
            total_calls += 1;
            let call = &calls[k];
            let args: Vec<String> = call.args.iter().map(|a| a.to_string()).collect();
            let label = format!(
                "sequence {i}, call {} {}({})",
                k + 1,
                call.method,
                args.join(", ")
            );
            match (&exp.panic, &obs.panic) {
                (Some(a), Some(b)) if normalize_panic(a) != normalize_panic(b) => {
                    return mk(
                        Status::Error,
                        format!("{label}: model panics with {a:?}, implementation with {b:?}"),
                    );
                }
                (Some(a), None) => {
                    return mk(
                        Status::Error,
                        format!("{label}: model panics ({a}), implementation returns"),
                    );
                }
                (None, Some(b)) => {
                    return mk(
                        Status::Error,
                        format!("{label}: implementation panics ({b}), model returns"),
                    );
                }
                _ => {}
            }
            let agree = exp.ret.len() == obs.ret.len()
                && exp
                    .ret
                    .iter()
                    .zip(&obs.ret)
                    .all(|(a, b)| harness::matches(a, b));
            if exp.panic.is_none() && !agree {
                return mk(
                    Status::Error,
                    format!(
                        "{label}: model returns {:?}, implementation {:?}",
                        exp.ret, obs.ret
                    ),
                );
            }
            // Go ran deferred calls while panicking; the model stopped before
            // them, so there is nothing to compare (ADR 0011).
            if exp.panic.is_some()
                && p.module
                    .procedure(&call.method)
                    .is_some_and(|pr| pr.defers_effects)
            {
                continue;
            }
            for f in &data_fields {
                let same = match (exp.state.get(*f), obs.state.get(*f)) {
                    (Some(a), Some(b)) => harness::matches(a, b),
                    _ => false,
                };
                if !same {
                    return mk(
                        Status::Error,
                        format!(
                            "{label}: {f} is {:?} in the model but {:?} in the implementation",
                            exp.state.get(*f),
                            obs.state.get(*f)
                        ),
                    );
                }
            }
        }
    }
    mk(
        Status::PropertyTested,
        format!(
            "the IR and the implementation agreed on {} random sequences ({} calls): return values, panics and every field after every call",
            samples.len(),
            total_calls
        ),
    )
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
