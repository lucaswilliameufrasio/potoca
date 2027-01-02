//! Human-readable output.

use std::fmt::Write as _;
use std::io::IsTerminal;

use potoca_core::{
    ContractResult, Counterexample, Diagnostic, PropertyResult, Replay, Status, TraceStep,
};

pub struct Style {
    color: bool,
}

impl Style {
    pub fn detect() -> Self {
        Style {
            color: std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none(),
        }
    }

    #[cfg(test)]
    pub fn plain() -> Self {
        Style { color: false }
    }

    fn paint(&self, code: &str, s: &str) -> String {
        if self.color {
            format!("\x1b[{code}m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    }

    pub fn status(&self, s: Status) -> String {
        let text = format!("{:<16}", s.as_str());
        let code = match s {
            Status::Proven | Status::ModelChecked => "32",
            Status::BoundedVerified | Status::PropertyTested => "36",
            Status::Violated | Status::Error => "31;1",
            _ => "33",
        };
        self.paint(code, &text)
    }

    pub fn dim(&self, s: &str) -> String {
        self.paint("2", s)
    }

    pub fn bold(&self, s: &str) -> String {
        self.paint("1", s)
    }
}

fn kv(map: &std::collections::BTreeMap<String, String>) -> String {
    map.iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn changes(step: &TraceStep) -> String {
    step.changes
        .iter()
        .map(|(k, (a, b))| format!("{k} {a}→{b}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn call_text(s: &TraceStep) -> String {
    let args: Vec<String> = s.args.iter().map(|(k, v)| format!("{k}={v}")).collect();
    format!("{}({})", s.action, args.join(", "))
}

/// How the step's function was reached: ` in f ← file:line`.
fn stack_text(s: &TraceStep) -> String {
    s.call_stack
        .iter()
        .map(|f| {
            format!(
                " in {} ← {}{}:{}",
                f.function,
                if f.deferred { "deferred at " } else { "" },
                f.called_at.file,
                f.called_at.line
            )
        })
        .collect()
}

/// How far the exploration went.
fn bounds(r: &ContractResult) -> String {
    let e = &r.exploration;
    let limits: Vec<String> = [
        e.max_calls.map(|n| format!("to {n} calls")),
        e.max_len
            .map(|n| format!("to slices and maps of {n} elements")),
        e.clock_until
            .as_ref()
            .map(|t| format!("to clock readings up to {t}")),
    ]
    .into_iter()
    .flatten()
    .collect();
    if !limits.is_empty() {
        format!("bounded {}", limits.join(" and "))
    } else if r.may_race() {
        "every sequentially consistent interleaving".into()
    } else {
        "exhaustive".into()
    }
}

/// Render a counterexample. Sequential traces are folded per call unless
/// `detailed`; concurrent traces always show every atomic step.
pub fn counterexample(
    out: &mut String,
    cx: &Counterexample,
    concurrent: bool,
    detailed: bool,
    st: &Style,
    indent: &str,
) {
    let _ = writeln!(out, "{indent}initial: {}", kv(&cx.initial.fields));
    if concurrent || detailed {
        for s in &cx.steps {
            let what = match s.event.as_str() {
                "call" => format!("calls {}", call_text(s)),
                "return" => format!(
                    "{} returns {}",
                    s.action,
                    s.returned.clone().unwrap_or_default().join(", ")
                ),
                "panic" => format!(
                    "{} {}",
                    s.action,
                    s.returned.clone().unwrap_or_default().join(", ")
                ),
                _ => match &s.clock {
                    Some(now) => format!("{} reads the clock: {now}", s.action),
                    None => format!("{} step", s.action),
                },
            };
            let loc = s
                .location
                .as_ref()
                .map(|l| format!("{}:{}{}", l.file, l.line, stack_text(s)))
                .unwrap_or_default();
            let ch = changes(s);
            let _ = writeln!(
                out,
                "{indent}{:>3}. caller {} {what:<38} {}{}",
                s.index,
                s.caller,
                st.dim(&loc),
                if ch.is_empty() {
                    String::new()
                } else {
                    format!("  {ch}")
                }
            );
        }
    } else {
        let mut n = 0;
        let mut cur: Option<(
            &TraceStep,
            Vec<String>,
            std::collections::BTreeMap<String, (String, String)>,
        )> = None;
        let flush = |out: &mut String,
                     n: &mut usize,
                     cur: &mut Option<(
            &TraceStep,
            Vec<String>,
            std::collections::BTreeMap<String, (String, String)>,
        )>,
                     ret: String| {
            if let Some((call, lines, ch)) = cur.take() {
                *n += 1;
                let ch: Vec<String> = ch
                    .iter()
                    .map(|(k, (a, b))| format!("{k} {a}→{b}"))
                    .collect();
                let loc = lines.join(" ");
                let _ = writeln!(
                    out,
                    "{indent}{:>3}. {:<26} → {:<28} {}  {}",
                    n,
                    call_text(call),
                    ret,
                    ch.join(", "),
                    st.dim(&loc)
                );
            }
        };
        for s in &cx.steps {
            match s.event.as_str() {
                "call" => cur = Some((s, Vec::new(), Default::default())),
                "step" | "return" | "panic" => {
                    if let Some((_, lines, ch)) = cur.as_mut() {
                        if let Some(now) = &s.clock {
                            let at = format!("at {now}");
                            if !lines.contains(&at) {
                                lines.push(at);
                            }
                        }
                        if !s.changes.is_empty()
                            && let Some(l) = &s.location
                        {
                            // `a.go:10,12`: lines of the same file and call
                            // stack share one entry.
                            let line = l.line.to_string();
                            let (file, stack) = (format!("{}:", l.file), stack_text(s));
                            match lines.last_mut() {
                                Some(e)
                                    if e.starts_with(&file)
                                        && stack.is_empty()
                                        && !e.contains(" in ") =>
                                {
                                    if !e[file.len()..].split(',').any(|x| x == line) {
                                        e.push(',');
                                        e.push_str(&line);
                                    }
                                }
                                _ => {
                                    let e = format!("{file}{line}{stack}");
                                    if !lines.contains(&e) {
                                        lines.push(e);
                                    }
                                }
                            }
                        }
                        for (k, (a, b)) in &s.changes {
                            let entry = ch.entry(k.clone()).or_insert((a.clone(), b.clone()));
                            entry.1 = b.clone();
                        }
                    }
                    if s.event != "step" {
                        let ret = s.returned.clone().unwrap_or_default().join(", ");
                        let ret = if ret.is_empty() { "()".into() } else { ret };
                        flush(out, &mut n, &mut cur, ret);
                    }
                }
                _ => {}
            }
        }
        flush(out, &mut n, &mut cur, "(in progress)".into());
    }
    if !cx.evaluation.is_empty() {
        let ev: Vec<String> = cx
            .evaluation
            .iter()
            .map(|(k, v)| format!("{k} = {v}"))
            .collect();
        let _ = writeln!(out, "{indent}in the violating state: {}", ev.join(", "));
    }
}

fn replay_text(r: &Replay, st: &Style) -> String {
    match r {
        Replay::Confirmed { detail } => format!(
            "{} — {detail}",
            st.paint("31;1", "CONFIRMED on the implementation")
        ),
        Replay::Diverged { detail } => format!(
            "{} — {detail} (the extracted model does not match the code: please report this)",
            st.paint("33", "DIVERGED")
        ),
        Replay::NotReplayable { reason } => format!("not replayable — {reason}"),
        Replay::NotRun { reason } => format!("not run — {reason}"),
    }
}

pub fn property(
    out: &mut String,
    r: &ContractResult,
    p: &PropertyResult,
    st: &Style,
    detailed: bool,
) {
    let expr = p
        .expression
        .as_deref()
        .map(|e| format!("  {}", st.dim(e)))
        .unwrap_or_default();
    let _ = writeln!(out, "  {} {}{expr}", st.status(p.status), p.name);
    if let Some(m) = &p.message {
        for line in m.lines() {
            let _ = writeln!(out, "      {line}");
        }
    }
    if let Some(cx) = &p.counterexample {
        let concurrent = r.exploration.callers > 1;
        let n_calls = cx.calls().len();
        let _ = writeln!(
            out,
            "      counterexample on the {}: {} call(s), {} step(s)",
            match p.subject {
                potoca_core::Subject::Implementation => "model, confirmed on the implementation",
                potoca_core::Subject::ExtractedModel => "extracted model",
            },
            n_calls,
            cx.steps.len()
        );
        counterexample(out, cx, concurrent, detailed, st, "      ");
    }
    if let Some(rep) = &p.replay {
        let _ = writeln!(out, "      replay: {}", replay_text(rep, st));
    }
}

/// A note that must not be missed: part of the type is not in the model.
pub fn is_unmodelled(d: &Diagnostic) -> bool {
    d.code.ends_with(".unmodelled.field")
}

pub fn diagnostic(d: &Diagnostic) -> String {
    let loc = d
        .location
        .as_ref()
        .map(|l| format!("{}:{}:{}: ", l.file, l.line, l.column))
        .unwrap_or_default();
    format!("  {} {loc}{} [{}]", d.severity, d.message, d.code)
}

pub fn contract(r: &ContractResult, st: &Style, verbose: bool, detailed: bool) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{} {}  {}",
        st.status(r.status),
        st.bold(&r.contract),
        st.dim(&r.contract_file)
    );
    let _ = writeln!(
        out,
        "  {}",
        st.dim(&format!(
            "target {} · backend {} {} · result {}",
            r.target,
            r.backend,
            r.backend_version.clone().unwrap_or_default(),
            r.id
        ))
    );
    for p in &r.properties {
        property(&mut out, r, p, st, detailed);
    }
    let errors: Vec<_> = r
        .diagnostics
        .iter()
        .filter(|d| d.severity != "note")
        .collect();
    for d in if verbose {
        r.diagnostics.iter().collect()
    } else {
        errors
    } {
        let _ = writeln!(out, "{}", diagnostic(d));
    }
    let e = &r.exploration;
    if e.distinct_states.is_some() {
        let _ = writeln!(
            out,
            "  explored {} distinct states ({} generated), depth {}, {}, {} caller(s), {:.1}s",
            e.distinct_states
                .map(|v| v.to_string())
                .unwrap_or("?".into()),
            e.states_generated
                .map(|v| v.to_string())
                .unwrap_or("?".into()),
            e.depth.map(|v| v.to_string()).unwrap_or("?".into()),
            bounds(r),
            e.callers,
            e.duration_ms as f64 / 1000.0
        );
    }
    if verbose {
        let _ = writeln!(out, "  assumptions:");
        for a in &r.assumptions {
            let _ = writeln!(out, "    - {a}");
        }
    } else if !r.assumptions.is_empty() {
        let _ = writeln!(
            out,
            "  {}",
            st.dim(&format!(
                "{} assumptions apply: potoca explain {}",
                r.assumptions.len(),
                r.id
            ))
        );
    }
    if r.status == Status::Violated {
        let _ = writeln!(out, "  reproduce: {}", r.reproduce);
    }
    out
}

pub fn summary(results: &[ContractResult]) -> String {
    let mut counts: std::collections::BTreeMap<Status, usize> = Default::default();
    for r in results {
        *counts.entry(r.status).or_default() += 1;
    }
    let parts: Vec<String> = counts.iter().map(|(s, n)| format!("{n} {s}")).collect();
    format!("{} contract(s): {}", results.len(), parts.join(", "))
}
