//! Replay a model counterexample on the real implementation.

use std::collections::BTreeSet;
use std::time::Duration;

use potoca_core::{Counterexample, Replay};
use potoca_go::harness::{self, Call};
use potoca_ir::{FieldKind, Type, Value};

use crate::pipeline::{Env, Prepared};

const MAP_ORDER_TRIES: usize = 64;

/// Calls of the trace, in order, if they never overlap.
pub fn sequential_calls(cx: &Counterexample, p: &Prepared) -> Result<Vec<Call>, String> {
    let mut busy = BTreeSet::new();
    let mut calls = Vec::new();
    for s in &cx.steps {
        match s.event.as_str() {
            "call" => {
                busy.insert(s.caller);
                if busy.len() > 1 {
                    return Err("the violation needs concurrent calls to interleave in a specific order; a plain test cannot force that schedule (the model trace lists every step)".into());
                }
                let proc = p
                    .module
                    .procedure(&s.action)
                    .ok_or_else(|| format!("unknown action {}", s.action))?;
                let mut args = Vec::new();
                for prm in &proc.params {
                    let raw = s
                        .args
                        .get(&prm.name)
                        .ok_or_else(|| format!("missing argument {}", prm.name))?;
                    let v = match &prm.ty {
                        Type::Error => None,
                        ty => harness::parse_value(raw, ty),
                    }
                    .ok_or_else(|| format!("cannot replay argument {}={raw}", prm.name))?;
                    args.push(v);
                }
                calls.push(Call {
                    method: s.action.clone(),
                    args,
                });
            }
            "return" | "panic" => {
                busy.remove(&s.caller);
            }
            _ => {}
        }
    }
    Ok(calls)
}

pub fn replay(env: &Env, p: &Prepared, property: &str, cx: &Counterexample) -> Replay {
    if cx.calls().is_empty() {
        return Replay::NotReplayable {
            reason: "violated before any call: the contract's `initial` state already breaks this property".into(),
        };
    }
    let calls = match sequential_calls(cx, p) {
        Ok(c) => c,
        Err(reason) => return Replay::NotReplayable { reason },
    };
    if matches!(property, "NoDeadlock" | "NoLockLeak") {
        return Replay::NotReplayable {
            reason: "mutex state is not observable from outside the type".into(),
        };
    }
    if property == "NoOverflow" {
        return Replay::NotReplayable {
            reason: "Go wraps integer overflow silently, so a test cannot observe the overflow itself; the model trace shows the operation".into(),
        };
    }
    // Go picks the order of a map iteration at random: run the calls often
    // enough to meet the order the counterexample needs.
    let iterates = calls.iter().any(|c| {
        let proc = p.module.procedure(&c.method);
        proc.is_some_and(|x| !x.map_iterations().is_empty())
    });
    let tries = if iterates { MAP_ORDER_TRIES } else { 1 };
    let timeout = Duration::from_secs(env.project.config.execution.timeout_seconds.max(1));
    let runs = match harness::run(
        &p.module,
        &env.project.root,
        &p.resolved.initial,
        &vec![calls.clone(); tries],
        timeout,
    ) {
        Ok(r) => r,
        Err(e) => {
            return Replay::NotRun {
                reason: e.to_string(),
            };
        }
    };
    if !iterates {
        return match runs.first() {
            Some(run) => judge(p, property, cx, &calls, run),
            None => Replay::NotRun {
                reason: "the harness produced no output".into(),
            },
        };
    }
    let mut verdicts: Vec<Replay> = runs
        .iter()
        .map(|run| judge(p, property, cx, &calls, run))
        .collect();
    if let Some(i) = verdicts
        .iter()
        .position(|r| matches!(r, Replay::Confirmed { .. }))
    {
        return verdicts.swap_remove(i);
    }
    verdicts
        .into_iter()
        .find(|r| matches!(r, Replay::NotRun { .. }))
        .unwrap_or_else(|| Replay::NotReplayable {
            reason: format!(
                "the counterexample depends on the order of a map iteration, and Go did not pick that order in {tries} runs of the same calls"
            ),
        })
}

/// Compare one run of the implementation with the counterexample.
fn judge(
    p: &Prepared,
    property: &str,
    cx: &Counterexample,
    calls: &[Call],
    run: &harness::SequenceRun,
) -> Replay {
    // Model states after each completed call.
    let model_after: Vec<(&str, Option<&std::collections::BTreeMap<String, String>>)> = cx
        .steps
        .iter()
        .filter(|s| s.event == "return" || s.event == "panic")
        .map(|s| (s.event.as_str(), Some(&s.state.fields)))
        .collect();
    for (k, obs) in run.calls.iter().enumerate() {
        let Some((event, model_state)) = model_after.get(k) else {
            break;
        };
        let real_panicked = obs.panic.is_some();
        if (*event == "panic") != real_panicked {
            return Replay::Diverged {
                detail: format!(
                    "call {} ({}): the model {} but the implementation {}",
                    k + 1,
                    calls[k].method,
                    if *event == "panic" {
                        "panicked"
                    } else {
                        "returned"
                    },
                    match &obs.panic {
                        Some(m) => format!("panicked: {m}"),
                        None => "returned".into(),
                    }
                ),
            };
        }
        if *event == "return"
            && let Some(ms) = model_state
        {
            for (field, mv) in ms.iter() {
                // Errors are written differently on the two sides; only
                // whether there is one is compared.
                let differs = |rv: &String| {
                    let is_error = p
                        .module
                        .field(field)
                        .is_some_and(|f| matches!(f.kind, FieldKind::Data { ty: Type::Error }));
                    if is_error {
                        (rv == "nil") != (mv == "nil")
                    } else {
                        rv != mv
                    }
                };
                if let Some(rv) = obs.state.get(field)
                    && differs(rv)
                {
                    return Replay::Diverged {
                        detail: format!(
                            "after call {} ({}), {field} is {rv} in the implementation but {mv} in the model",
                            k + 1,
                            calls[k].method
                        ),
                    };
                }
            }
        }
    }
    let Some(last) = run.calls.last() else {
        return Replay::Diverged {
            detail: "the implementation did not run any call".into(),
        };
    };
    if property == "NoPanic" {
        return match &last.panic {
            Some(m) => Replay::Confirmed {
                detail: format!(
                    "call {} ({}) panicked on the implementation: {m}",
                    run.calls.len(),
                    calls[run.calls.len() - 1].method
                ),
            },
            None => Replay::Diverged {
                detail: "the implementation did not panic".into(),
            },
        };
    }
    if let Some((_, e)) = p.resolved.ensures(property) {
        return judge_ensures(p, e, calls, run);
    }
    let Some(inv) = p.resolved.invariants.iter().find(|i| i.name == property) else {
        return Replay::NotRun {
            reason: format!("no replay check for property {property}"),
        };
    };
    let Some(state) = harness::parse_state(&last.state, &p.module) else {
        return Replay::NotRun {
            reason: "could not read the implementation's final state".into(),
        };
    };
    match potoca_contracts::expr::eval(&inv.expr, &state) {
        Ok(potoca_contracts::expr::Val::Bool(false)) => {
            let shown: Vec<String> = {
                let mut fields = Vec::new();
                potoca_contracts::expr::fields(&inv.expr, &mut fields);
                fields
                    .iter()
                    .filter_map(|f| state.get(f).map(|v| format!("{f}={}", show(v))))
                    .collect()
            };
            Replay::Confirmed {
                detail: format!(
                    "after {} real call(s) {property} is false on the implementation ({})",
                    run.calls.len(),
                    shown.join(", ")
                ),
            }
        }
        Ok(_) => Replay::Diverged {
            detail: format!("{property} holds on the implementation after the same calls"),
        },
        Err(e) => Replay::NotRun {
            reason: e.to_string(),
        },
    }
}

/// Read a value written by the trace or by the harness. Errors are told
/// apart by their message; one that is not declared keeps its text.
pub fn text_value(text: &str, ty: &Type, m: &potoca_ir::Module) -> Option<Value> {
    if !matches!(ty, Type::Error) {
        return harness::parse_value(text, ty);
    }
    if text == "nil" {
        return Some(Value::Error(None));
    }
    let known = m.errors.iter().find(|e| {
        let id = Value::Error(Some(e.id.clone()));
        e.message.is_some() && harness::canon(&id, m) == text
    });
    Some(Value::Error(Some(match known {
        Some(e) => e.id.clone(),
        None => text.to_string(),
    })))
}

/// Evaluate a postcondition on the last call of a run.
fn judge_ensures(
    p: &Prepared,
    e: &potoca_contracts::ResolvedInvariant,
    calls: &[Call],
    run: &harness::SequenceRun,
) -> Replay {
    use potoca_contracts::expr;
    let unreadable = || Replay::NotRun {
        reason: "could not read what the implementation returned".into(),
    };
    let n = run.calls.len();
    let (Some(obs), Some(call)) = (run.calls.last(), calls.get(n.wrapping_sub(1))) else {
        return unreadable();
    };
    let before = match n {
        1 => &run.initial,
        _ => &run.calls[n - 2].state,
    };
    let facts = (|| {
        let proc = p.module.procedure(&call.method)?;
        let names = proc.params.iter().map(|x| x.name.clone());
        let results = proc.results.iter().zip(&obs.ret);
        Some((
            names.zip(call.args.iter().cloned()).collect::<Vec<_>>(),
            harness::parse_state(before, &p.module)?,
            harness::parse_state(&obs.state, &p.module)?,
            results
                .map(|(ty, v)| text_value(v, ty, &p.module))
                .collect::<Option<Vec<_>>>()?,
        ))
    })();
    let Some((args, before, after, results)) = facts else {
        return unreadable();
    };
    let st = expr::after_call(
        &e.expr,
        &expr::CallFacts {
            args,
            before: &before,
            after: &after,
            results,
        },
    );
    match expr::eval(&e.expr, &st) {
        Ok(expr::Val::Bool(false)) => Replay::Confirmed {
            detail: format!(
                "call {n} ({}) returned {} on the implementation, and {} is false",
                call.method,
                match obs.ret.is_empty() {
                    true => "nothing".into(),
                    false => obs.ret.join(", "),
                },
                e.name
            ),
        },
        Ok(_) => Replay::Diverged {
            detail: format!(
                "{} holds on the implementation after the same calls",
                e.name
            ),
        },
        // An index out of range: it ensures nothing.
        Err(err) => Replay::Confirmed {
            detail: format!(
                "after call {n} ({}) on the implementation, {} has no value: {err}",
                call.method, e.name
            ),
        },
    }
}

fn show(v: &Value) -> String {
    v.to_string()
}
