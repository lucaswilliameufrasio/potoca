//! The clock that code under verification reads (Go `time.Now`).

use potoca_ir::{Expr, Module, Terminator, Value, time};
use serde::{Deserialize, Serialize};

use crate::Resolved;
use crate::expr::{self, ExprKind};

/// Readings beyond this make the state space hopeless.
pub const MAX_READINGS: i128 = 1_000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClockSpec {
    /// The clock advances by multiples of this, like `1m`.
    pub step: String,
    /// The last reading explored, counted from the first.
    pub until: String,
}

/// A clock in nanoseconds. It starts at 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clock {
    pub step: i128,
    pub until: i128,
}

impl Clock {
    pub fn resolve(spec: &ClockSpec) -> Result<Clock, String> {
        let read = |key: &str, text: &str| {
            time::parse_duration(text)
                .filter(|d| *d > 0)
                .ok_or_else(|| {
                    format!("model.clock.{key}: `{text}` is not a positive duration such as 30s, 5m or 1h30m")
                })
        };
        let (step, until) = (read("step", &spec.step)?, read("until", &spec.until)?);
        if until % step != 0 {
            return Err(format!(
                "model.clock: until ({}) must be a multiple of step ({})",
                spec.until, spec.step
            ));
        }
        if until / step > MAX_READINGS {
            return Err(format!(
                "model.clock: more than {MAX_READINGS} steps from the start to {}; use a longer step",
                spec.until
            ));
        }
        Ok(Clock { step, until })
    }
}

/// A clock for the actions: fine enough for every duration in their code and
/// in `values`, and long enough to pass the longest one.
pub fn propose<'a>(
    m: &Module,
    actions: impl Iterator<Item = &'a str>,
    values: &[&Value],
) -> ClockSpec {
    let mut found = Vec::new();
    values.iter().for_each(|v| lengths(v, &mut found));
    for p in actions.filter_map(|a| m.procedure(a)) {
        each_const(p, &mut |v| lengths(v, &mut found));
    }
    fitting(&found)
}

/// Like [`propose`], for a contract that only lacks a clock.
pub fn propose_for(m: &Module, c: &Resolved) -> ClockSpec {
    fitting(&all_lengths(m, c))
}

fn fitting(found: &[i128]) -> ClockSpec {
    let gcd = found.iter().fold(0, |a, b| gcd(a, *b));
    let longest = found.iter().max().copied().unwrap_or(0);
    const MINUTE: i128 = 60_000_000_000;
    let (step, until) = match gcd {
        0 => (MINUTE, 3 * MINUTE),
        step => (step, (longest + step).min(step * MAX_READINGS)),
    };
    ClockSpec {
        step: short(step),
        until: short(until),
    }
}

/// A duration without the zero parts at its end: `5m`, not `5m0s`.
pub fn short(d: i128) -> String {
    let s = time::show_duration(d);
    let s = s.strip_suffix("m0s").map_or(s.clone(), |m| format!("{m}m"));
    s.strip_suffix("h0m").map_or(s.clone(), |h| format!("{h}h"))
}

/// The unit that makes every instant and duration of a model an integer: the
/// step of its clock or, as only the clock could bring other values in, the
/// greatest common divisor of the values that are there.
pub fn unit(m: &Module, c: &Resolved) -> i128 {
    if let Some(clock) = &c.clock {
        return clock.step;
    }
    all_lengths(m, c).into_iter().fold(0, gcd).max(1)
}

fn all_lengths(m: &Module, c: &Resolved) -> Vec<i128> {
    let mut found = Vec::new();
    c.initial.values().for_each(|v| lengths(v, &mut found));
    for a in &c.actions {
        for (_, d) in &a.params {
            d.values.iter().for_each(|v| lengths(v, &mut found));
        }
        if let Some((_, e)) = &a.requires {
            in_expr(e, &mut found);
        }
        a.ensures.iter().for_each(|e| in_expr(&e.expr, &mut found));
        if let Some(p) = m.procedure(&a.name) {
            each_const(p, &mut |v| lengths(v, &mut found));
        }
    }
    c.invariants
        .iter()
        .for_each(|i| in_expr(&i.expr, &mut found));
    found
}

fn gcd(a: i128, b: i128) -> i128 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// The durations in a value, and the distances of its instants from the start
/// of the clock or from the zero time.
fn lengths(v: &Value, out: &mut Vec<i128>) {
    match v {
        // The ends of the range mean "forever": backends treat them apart.
        Value::Duration(d) if *d == i64::MAX.into() || *d == i64::MIN.into() => {}
        Value::Duration(d) => out.push(d.abs()),
        Value::Time(t) if i64::try_from(*t).is_ok() => out.push(t.abs()),
        Value::Time(t) => out.push((t - time::ZERO_TIME).abs()),
        Value::Array(items) | Value::List(Some(items)) | Value::Keys(items) => {
            items.iter().for_each(|x| lengths(x, out));
        }
        Value::Struct(fields) => fields.values().for_each(|x| lengths(x, out)),
        Value::Dict(Some(items)) => items.iter().for_each(|(k, x)| {
            lengths(k, out);
            lengths(x, out);
        }),
        _ => {}
    }
}

fn in_expr(e: &expr::Expr, out: &mut Vec<i128>) {
    if let ExprKind::Constant(_, v) = &e.kind {
        lengths(v, out);
    }
    expr::children(e).into_iter().for_each(|x| in_expr(x, out));
}

fn each_const(p: &potoca_ir::Procedure, f: &mut dyn FnMut(&Value)) {
    let mut p = p.clone();
    visit_consts(&mut p, &mut |v| f(v));
}

/// Call `f` on every constant of a procedure.
pub fn visit_consts(p: &mut potoca_ir::Procedure, f: &mut dyn FnMut(&mut Value)) {
    for b in &mut p.blocks {
        for i in &mut b.instrs {
            for e in i.kind.exprs_mut() {
                consts(e, f);
            }
        }
        let targets = match &mut b.term {
            Terminator::Jump { target, .. } => vec![target],
            Terminator::Branch {
                cond,
                then_target,
                else_target,
                ..
            } => {
                consts(cond, f);
                vec![then_target, else_target]
            }
            Terminator::Return { values, .. } => {
                values.iter_mut().for_each(|e| consts(e, f));
                vec![]
            }
            Terminator::Panic { .. } => vec![],
        };
        for t in targets {
            t.moves.iter_mut().for_each(|m| consts(&mut m.value, f));
        }
    }
}

fn consts(e: &mut Expr, f: &mut dyn FnMut(&mut Value)) {
    if let Expr::Const { value, .. } = e {
        f(value);
    }
    e.children_mut().into_iter().for_each(|x| consts(x, f));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock(step: &str, until: &str) -> Result<Clock, String> {
        Clock::resolve(&ClockSpec {
            step: step.into(),
            until: until.into(),
        })
    }

    #[test]
    fn clocks_are_finite_and_regular() {
        let s = 1_000_000_000;
        assert_eq!(
            clock("30s", "5m"),
            Ok(Clock {
                step: 30 * s,
                until: 300 * s
            })
        );
        for (step, until, why) in [
            ("0s", "5m", "positive"),
            ("-1s", "5m", "positive"),
            ("1", "5m", "positive"),
            ("1m", "0s", "positive"),
            ("2m", "5m", "multiple"),
            ("10m", "5m", "multiple"),
            ("1ns", "1h", "longer step"),
        ] {
            let e = clock(step, until).unwrap_err();
            assert!(e.contains(why), "{step} {until}: {e}");
        }
    }

    #[test]
    fn proposals_ignore_forever_and_stay_finite() {
        let s = 1_000_000_000;
        let mut found = Vec::new();
        lengths(&Value::Duration(i64::MAX.into()), &mut found);
        assert!(found.is_empty());
        let spec = fitting(&[s, 3600 * s]);
        assert!(Clock::resolve(&spec).is_ok(), "{spec:?}");
    }

    #[test]
    fn durations_lose_only_zero_parts() {
        let s = 1_000_000_000;
        for (d, text) in [
            (0, "0s"),
            (10 * s, "10s"),
            (60 * s, "1m"),
            (600 * s, "10m"),
            (3600 * s, "1h"),
            (36_000 * s, "10h"),
            (3601 * s, "1h0m1s"),
            (5400 * s, "1h30m"),
        ] {
            assert_eq!(short(d), text);
            assert_eq!(time::parse_duration(text), Some(d));
        }
    }
}
