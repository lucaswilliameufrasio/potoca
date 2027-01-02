//! Detect changes that reduce the guarantees of a contract.
//!
//! An agent asked to "make verification pass" can do it by weakening the
//! contract instead of fixing the code. `potoca contracts diff` compares two
//! versions of a contract and flags every change that explores fewer
//! behaviours or checks less, so a reviewer (or CI) can refuse it.

use std::collections::BTreeSet;

use serde::Serialize;

use crate::{ActionSpec, Clock, ClockSpec, ContractFile, DomainSpec, Literal, expr};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Impact {
    /// Fewer behaviours or fewer properties are checked.
    Weakening,
    /// Semantics changed in a way Potoca cannot classify; needs human review.
    Modified,
    /// More behaviours or properties are checked.
    Strengthening,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Change {
    pub impact: Impact,
    pub what: String,
}

fn domain_set(d: &DomainSpec) -> Option<BTreeSet<String>> {
    match (&d.range, &d.values) {
        (Some([lo, hi]), None) if hi >= lo && i128::from(*hi) - i128::from(*lo) < 100_000 => {
            Some((*lo..=*hi).map(|v| v.to_string()).collect())
        }
        (None, Some(vals)) => Some(vals.iter().map(lit).collect()),
        _ => None,
    }
}

fn lit(l: &Literal) -> String {
    match l {
        Literal::Bool(b) => b.to_string(),
        Literal::Int(i) => i.to_string(),
        Literal::UInt(u) => u.to_string(),
        Literal::List(items) => {
            format!("[{}]", items.iter().map(lit).collect::<Vec<_>>().join(","))
        }
        Literal::Str(s) => potoca_ir::text::quote(s),
        Literal::Map(items) => {
            let parts: Vec<String> = items
                .iter()
                .map(|(k, v)| format!("{}: {}", potoca_ir::text::quote(k), lit(v)))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
    }
}

fn params(a: &ActionSpec) -> std::collections::BTreeMap<String, DomainSpec> {
    match a {
        ActionSpec::Name(_) => Default::default(),
        ActionSpec::Full { params, .. } => params.clone(),
    }
}

/// Compare `old` (the protected baseline) with `new`.
pub fn diff(old: &ContractFile, new: &ContractFile) -> Vec<Change> {
    let mut out = Vec::new();
    let mut push = |impact, what: String| out.push(Change { impact, what });

    if old.target != new.target {
        push(
            Impact::Modified,
            format!("target changed from {:?} to {:?}", old.target, new.target),
        );
    }
    for (k, v) in &old.initial {
        match new.initial.get(k) {
            None => push(
                Impact::Modified,
                format!("initial value of {k} removed (now the zero value)"),
            ),
            Some(n) if n != v => push(
                Impact::Modified,
                format!("initial value of {k} changed from {} to {}", lit(v), lit(n)),
            ),
            _ => {}
        }
    }
    for k in new.initial.keys().filter(|k| !old.initial.contains_key(*k)) {
        push(Impact::Modified, format!("initial value of {k} added"));
    }

    for a in &old.actions {
        let Some(b) = new.actions.iter().find(|b| b.name() == a.name()) else {
            push(
                Impact::Weakening,
                format!(
                    "action {} removed: its behaviours are no longer explored",
                    a.name()
                ),
            );
            continue;
        };
        match (a.requires(), b.requires()) {
            (None, Some(new)) => push(
                Impact::Weakening,
                format!(
                    "action {}: precondition added, so calls without `{new}` are no longer explored",
                    a.name()
                ),
            ),
            (Some(old), None) => push(
                Impact::Strengthening,
                format!("action {}: precondition `{old}` removed", a.name()),
            ),
            (Some(old), Some(new)) if !expr::same_text(old, new) => push(
                Impact::Modified,
                format!(
                    "action {}: precondition changed from `{old}` to `{new}`",
                    a.name()
                ),
            ),
            _ => {}
        }
        for e in a.ensures() {
            match b.ensures().iter().find(|n| n.name == e.name) {
                None => push(
                    Impact::Weakening,
                    format!("action {}: postcondition {} removed", a.name(), e.name),
                ),
                Some(n) if !expr::same_text(&n.assert, &e.assert) => push(
                    Impact::Modified,
                    format!(
                        "action {}: postcondition {} changed from `{}` to `{}`",
                        a.name(),
                        e.name,
                        e.assert,
                        n.assert
                    ),
                ),
                _ => {}
            }
        }
        for n in b.ensures() {
            if !a.ensures().iter().any(|e| e.name == n.name) {
                push(
                    Impact::Strengthening,
                    format!("action {}: postcondition {} added", a.name(), n.name),
                );
            }
        }
        let (pa, pb) = (params(a), params(b));
        for p in pb.keys().filter(|p| !pa.contains_key(*p)) {
            push(
                Impact::Modified,
                format!("action {}: domain of {p} added", a.name()),
            );
        }
        for (p, da) in &pa {
            let Some(db) = pb.get(p) else {
                push(
                    Impact::Modified,
                    format!("action {}: domain of {p} removed", a.name()),
                );
                continue;
            };
            match (domain_set(da), domain_set(db)) {
                (Some(sa), Some(sb)) => {
                    let lost: Vec<_> = sa.difference(&sb).cloned().collect();
                    let gained: Vec<_> = sb.difference(&sa).cloned().collect();
                    if !lost.is_empty() {
                        push(
                            Impact::Weakening,
                            format!(
                                "action {}: values of {p} no longer explored: {}",
                                a.name(),
                                lost.join(", ")
                            ),
                        );
                    }
                    if !gained.is_empty() {
                        push(
                            Impact::Strengthening,
                            format!(
                                "action {}: new values of {p}: {}",
                                a.name(),
                                gained.join(", ")
                            ),
                        );
                    }
                }
                _ if (&da.range, &da.values) == (&db.range, &db.values) => {}
                _ => push(
                    Impact::Modified,
                    format!("action {}: domain of {p} changed", a.name()),
                ),
            }
            if da.clock != db.clock {
                push(
                    Impact::Modified,
                    format!(
                        "action {}: clock of {p} changed from {:?} to {:?}",
                        a.name(),
                        da.clock,
                        db.clock
                    ),
                );
            }
        }
    }
    for b in new
        .actions
        .iter()
        .filter(|b| !old.actions.iter().any(|a| a.name() == b.name()))
    {
        push(Impact::Strengthening, format!("action {} added", b.name()));
    }

    if new.model.callers < old.model.callers {
        push(
            Impact::Weakening,
            format!(
                "concurrent callers reduced from {} to {}",
                old.model.callers, new.model.callers
            ),
        );
    } else if new.model.callers > old.model.callers {
        push(
            Impact::Strengthening,
            format!(
                "concurrent callers increased from {} to {}",
                old.model.callers, new.model.callers
            ),
        );
    }
    match (old.model.max_calls, new.model.max_calls) {
        (None, Some(n)) => push(
            Impact::Weakening,
            format!("exploration bounded to {n} calls (was exhaustive)"),
        ),
        (Some(a), Some(b)) if b < a => push(
            Impact::Weakening,
            format!("call bound reduced from {a} to {b}"),
        ),
        (Some(a), Some(b)) if b > a => push(
            Impact::Strengthening,
            format!("call bound increased from {a} to {b}"),
        ),
        (Some(a), None) => push(
            Impact::Strengthening,
            format!("call bound {a} removed (now exhaustive)"),
        ),
        _ => {}
    }
    match (old.model.max_len, new.model.max_len) {
        (Some(a), Some(b)) if b < a => push(
            Impact::Weakening,
            format!("slice length bound reduced from {a} to {b}"),
        ),
        (Some(a), Some(b)) if b > a => push(
            Impact::Strengthening,
            format!("slice length bound increased from {a} to {b}"),
        ),
        (None, Some(n)) => push(Impact::Modified, format!("slice length bound {n} added")),
        (Some(n), None) => push(Impact::Modified, format!("slice length bound {n} removed")),
        _ => {}
    }

    let clocks = (&old.model.clock, &new.model.clock);
    if clocks.0 != clocks.1 {
        let resolve = |c: &Option<ClockSpec>| c.as_ref().and_then(|c| Clock::resolve(c).ok());
        let show = |c: &Option<ClockSpec>| match c {
            Some(c) => format!("{{ step: {}, until: {} }}", c.step, c.until),
            None => "none".into(),
        };
        // Every reading of one clock may be a reading of the other.
        let covers = |a: Option<Clock>, b: Option<Clock>| match (a, b) {
            (Some(a), Some(b)) => b.step % a.step == 0 && b.until <= a.until,
            _ => false,
        };
        let (a, b) = (resolve(clocks.0), resolve(clocks.1));
        let impact = match (covers(a, b), covers(b, a)) {
            (true, false) => Impact::Weakening,
            (false, true) => Impact::Strengthening,
            _ => Impact::Modified,
        };
        if !(covers(a, b) && covers(b, a)) {
            push(
                impact,
                format!(
                    "clock changed from {} to {}",
                    show(clocks.0),
                    show(clocks.1)
                ),
            );
        }
    }

    for inv in &old.invariants {
        match new.invariants.iter().find(|n| n.name == inv.name) {
            None => push(Impact::Weakening, format!("invariant {} removed", inv.name)),
            Some(n) if !expr::same_text(&n.assert, &inv.assert) => push(
                Impact::Modified,
                format!(
                    "invariant {} changed from `{}` to `{}`",
                    inv.name, inv.assert, n.assert
                ),
            ),
            _ => {}
        }
    }
    for n in new
        .invariants
        .iter()
        .filter(|n| !old.invariants.iter().any(|o| o.name == n.name))
    {
        push(Impact::Strengthening, format!("invariant {} added", n.name));
    }

    let checks = [
        ("no_panic", old.checks.no_panic, new.checks.no_panic),
        (
            "no_deadlock",
            old.checks.no_deadlock,
            new.checks.no_deadlock,
        ),
        (
            "no_overflow",
            old.checks.no_overflow,
            new.checks.no_overflow,
        ),
        (
            "no_data_race",
            old.checks.no_data_race,
            new.checks.no_data_race,
        ),
        ("vacuity", old.checks.vacuity, new.checks.vacuity),
    ];
    for (name, a, b) in checks {
        if a && !b {
            push(Impact::Weakening, format!("built-in check {name} disabled"));
        } else if !a && b {
            push(
                Impact::Strengthening,
                format!("built-in check {name} enabled"),
            );
        }
    }
    for a in new
        .assumptions
        .iter()
        .filter(|a| !old.assumptions.contains(a))
    {
        push(Impact::Weakening, format!("assumption added: {a}"));
    }
    for a in old
        .assumptions
        .iter()
        .filter(|a| !new.assumptions.contains(a))
    {
        push(Impact::Strengthening, format!("assumption removed: {a}"));
    }
    out.sort_by(|a, b| a.impact.cmp(&b.impact).then(a.what.cmp(&b.what)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse;

    const BASE: &str = r#"
version: 1
target: { language: go, package: ./x, type: Inventory }
initial: { Available: 3 }
actions:
  - name: Reserve
    params: { qty: { range: [1, 3] } }
  - Confirm
model: { callers: 2 }
invariants:
  - { name: NoOverselling, assert: "Sold <= 3" }
  - { name: NonNegative, assert: "Available >= 0" }
"#;

    fn changes(new: &str) -> Vec<Change> {
        diff(&parse("a", BASE).unwrap(), &parse("b", new).unwrap())
    }

    #[test]
    fn nothing_that_matters_is_normalised_away() {
        let with = |from: &str, to: &str| {
            assert!(BASE.contains(from));
            BASE.replace(from, to)
        };
        let named = |text: &str| with("Sold <= 3", &format!("Name == \\\"{text}\\\""));
        let between = |a: &str, b: &str| diff(&parse("a", a).unwrap(), &parse("b", b).unwrap());
        assert_eq!(between(&named("a b"), &named("a  b")).len(), 1);
        assert!(changes(&with("Sold <= 3", "Sold<=  3")).is_empty());
        let wide = with("[1, 3]", &format!("[{}, {}]", i64::MIN, i64::MAX));
        assert!(between(&wide, &wide).is_empty());
        assert_eq!(changes(&wide).len(), 1);
        let more = with("[1, 3] } }", "[1, 3] }, by: { values: [1] } }");
        assert_eq!(changes(&more).len(), 1);
        let values = |v: &str| with("range: [1, 3]", &format!("values: [{v}]"));
        let (a, b) = (values("{a: 1, b: 2}"), values("{'a: 1,b': 2}"));
        assert!(!between(&a, &b).is_empty());
    }

    #[test]
    fn identical_contracts_have_no_changes() {
        assert!(changes(BASE).is_empty());
    }

    #[test]
    fn flags_every_weakening() {
        let weakened = BASE
            .replace("range: [1, 3]", "range: [1, 1]")
            .replace("  - Confirm\n", "")
            .replace("callers: 2", "callers: 1, max_calls: 4")
            .replace(
                "  - { name: NonNegative, assert: \"Available >= 0\" }\n",
                "",
            )
            .replace("Sold <= 3", "Sold <= 30")
            + "checks: { no_overflow: false }\nassumptions: [\"never called\"]\n";
        let cs = changes(&weakened);
        let weak: Vec<_> = cs
            .iter()
            .filter(|c| c.impact == Impact::Weakening)
            .map(|c| c.what.as_str())
            .collect();
        assert!(
            weak.iter()
                .any(|w| w.contains("values of qty no longer explored: 2, 3")),
            "{weak:?}"
        );
        assert!(weak.iter().any(|w| w.contains("action Confirm removed")));
        assert!(weak.iter().any(|w| w.contains("callers reduced")));
        assert!(weak.iter().any(|w| w.contains("bounded to 4 calls")));
        assert!(
            weak.iter()
                .any(|w| w.contains("invariant NonNegative removed"))
        );
        assert!(weak.iter().any(|w| w.contains("no_overflow disabled")));
        assert!(weak.iter().any(|w| w.contains("assumption added")));
        assert!(
            cs.iter()
                .any(|c| c.impact == Impact::Modified && c.what.contains("NoOverselling changed"))
        );
    }

    #[test]
    fn string_values_and_struct_initials_are_compared() {
        let old = BASE
            .replace("range: [1, 3]", "values: [\"a\", \"b\"]")
            .replace("Available: 3", "Quota: { Tier: gold }");
        let new = old
            .replace("[\"a\", \"b\"]", "[\"a\"]")
            .replace("gold", "basic");
        let cs = diff(&parse("a", &old).unwrap(), &parse("b", &new).unwrap());
        assert!(
            cs.iter()
                .any(|c| c.impact == Impact::Weakening
                    && c.what.contains("no longer explored: \"b\"")),
            "{cs:?}"
        );
        assert!(cs.iter().any(|c| c.what.contains("Quota")), "{cs:?}");
    }

    #[test]
    fn conditions_of_actions_are_compared() {
        let with =
            |extra: &str| BASE.replace("  - Confirm\n", &format!("  - name: Confirm\n{extra}"));
        let impact = |old: &str, new: &str| {
            let (old, new) = (with(old), with(new));
            let cs = diff(&parse("a", &old).unwrap(), &parse("b", &new).unwrap());
            assert_eq!(cs.len(), 1, "{cs:?}");
            assert!(cs[0].what.contains("action Confirm"), "{cs:?}");
            cs[0].impact
        };
        let req = "    requires: Sold > 0\n";
        assert_eq!(impact("", req), Impact::Weakening);
        assert_eq!(impact(req, ""), Impact::Strengthening);
        assert_eq!(impact(req, &req.replace('0', "1")), Impact::Modified);
        let ens = "    ensures: [{ name: Sells, assert: result > 0 }]\n";
        assert_eq!(impact(ens, ""), Impact::Weakening);
        assert_eq!(impact("", ens), Impact::Strengthening);
        assert_eq!(impact(ens, &ens.replace('0', "1")), Impact::Modified);
        // A bare name and a name without conditions are the same action.
        assert!(changes(&with("")).is_empty());
    }

    #[test]
    fn a_shorter_length_bound_is_a_weakening() {
        let old = BASE.replace("callers: 2", "callers: 2, max_len: 4");
        let new = old.replace("max_len: 4", "max_len: 2");
        let cs = diff(&parse("a", &old).unwrap(), &parse("b", &new).unwrap());
        assert_eq!(cs.len(), 1);
        assert_eq!(cs[0].impact, Impact::Weakening, "{cs:?}");
    }

    #[test]
    fn a_coarser_or_shorter_clock_is_a_weakening() {
        let with = |step: &str, until: &str| {
            let clock = format!("callers: 2, clock: {{ step: {step}, until: {until} }}");
            parse("a", &BASE.replace("callers: 2", &clock)).unwrap()
        };
        let impact = |a: (&str, &str), b: (&str, &str)| {
            let cs = diff(&with(a.0, a.1), &with(b.0, b.1));
            assert!(cs.len() <= 1, "{cs:?}");
            cs.first().map(|c| c.impact)
        };
        let base = ("1m", "10m");
        assert_eq!(impact(base, ("2m", "10m")), Some(Impact::Weakening));
        assert_eq!(impact(base, ("1m", "5m")), Some(Impact::Weakening));
        assert_eq!(impact(("1m", "5m"), base), Some(Impact::Strengthening));
        assert_eq!(impact(base, ("2m", "20m")), Some(Impact::Modified));
        assert_eq!(impact(base, ("60s", "600s")), None);
    }

    #[test]
    fn whitespace_only_edits_are_not_changes() {
        assert!(changes(&BASE.replace("Sold <= 3", "Sold  <=  3")).is_empty());
    }
}
