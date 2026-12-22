//! Conversion of TLC's JSON counterexamples into Potoca counterexamples.

use std::collections::BTreeMap;

use potoca_core::{CallFrame, Counterexample, SourceLocation, TraceState, TraceStep};
use potoca_ir::{ERROR_CHAIN, Module, Span};
use serde_json::Value as J;

use crate::codegen::{STRING_TAG, decode_text};

#[derive(Debug, thiserror::Error)]
#[error("malformed TLC trace: {0}")]
pub struct TraceError(pub String);

/// An error value: each error of the chain, outermost first.
fn error_text(id: &str, module: &Module) -> String {
    id.split(ERROR_CHAIN)
        .map(|s| match module.errors.iter().find(|e| e.id == s) {
            Some(e) => match (&e.message, s.split_once('@')) {
                (Some(m), Some((func, _))) => format!("{func}({m:?})"),
                (Some(m), None) => format!("{s} ({m:?})"),
                (None, _) => s.to_string(),
            },
            None => s.to_string(),
        })
        .collect::<Vec<_>>()
        .join(" wrapping ")
}

/// Render a TLC JSON value as Go-like text. Error values are shown with their
/// message when the module declares it.
pub fn render(v: &J, module: &Module) -> String {
    match v {
        J::Bool(b) => b.to_string(),
        J::Number(n) => n.to_string(),
        J::String(s) if s == "nil" => "nil".into(),
        J::String(s) => match s.strip_prefix(STRING_TAG) {
            Some(text) => potoca_ir::text::quote(&decode_text(text)),
            None => error_text(&decode_text(s), module),
        },
        J::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(|x| render(x, module))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        J::Object(map) => {
            // A Go array is a function 0..n-1 in TLA+, dumped as {"0": .., "1": ..}.
            if map.keys().all(|k| k.parse::<usize>().is_ok()) {
                let mut items: Vec<(usize, &J)> = map
                    .iter()
                    .map(|(k, v)| (k.parse().unwrap_or(0), v))
                    .collect();
                items.sort_by_key(|(k, _)| *k);
                format!(
                    "[{}]",
                    items
                        .iter()
                        .map(|(_, x)| render(x, module))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            } else {
                // A struct. `z_` fills the record of an empty one.
                let sorted: BTreeMap<_, _> = map.iter().collect();
                let parts: Vec<String> = sorted
                    .iter()
                    .filter(|(k, _)| k.as_str() != "z_")
                    .map(|(k, v)| format!("{k}: {}", render(v, module)))
                    .collect();
                format!("{{{}}}", parts.join(", "))
            }
        }
        J::Null => "null".into(),
    }
}

fn fields(st: &J, module: &Module) -> BTreeMap<String, String> {
    st.as_object()
        .map(|o| {
            o.iter()
                .filter(|(k, _)| k.as_str() != "z_")
                .map(|(k, v)| (k.clone(), render(v, module)))
                .collect()
        })
        .unwrap_or_default()
}

fn callers(fr: &J) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Some(frames) = fr.as_array() {
        for (i, f) in frames.iter().enumerate() {
            let proc = f.get("proc").and_then(J::as_str).unwrap_or("?");
            let pc = f.get("pc").and_then(J::as_str).unwrap_or("");
            let desc = if proc == "idle" || proc == "panicked" {
                proc.to_string()
            } else {
                format!("in {proc} at {pc}")
            };
            out.insert((i + 1).to_string(), desc);
        }
    }
    out
}

/// Convert a TLC JSON trace dump into a counterexample.
pub fn convert(
    trace: &J,
    module: &Module,
    multi_caller: bool,
) -> Result<Counterexample, TraceError> {
    let states = trace
        .get("counterexample")
        .and_then(|c| c.get("state"))
        .and_then(J::as_array)
        .ok_or_else(|| TraceError("no counterexample.state array".into()))?;
    let mut parsed = Vec::new();
    for s in states {
        let obj = s
            .as_array()
            .and_then(|a| a.get(1))
            .ok_or_else(|| TraceError("state entry is not [index, {..}]".into()))?;
        parsed.push(obj);
    }
    let first = parsed
        .first()
        .ok_or_else(|| TraceError("empty trace".into()))?;
    let state_of = |o: &J| TraceState {
        fields: fields(o.get("st").unwrap_or(&J::Null), module),
        callers: if multi_caller {
            callers(o.get("fr").unwrap_or(&J::Null))
        } else {
            BTreeMap::new()
        },
    };
    let initial = state_of(first);
    let mut steps = Vec::new();
    let mut prev = initial.clone();
    for (i, o) in parsed.iter().enumerate().skip(1) {
        let last = o
            .get("last")
            .ok_or_else(|| TraceError("state without `last`".into()))?;
        let st = state_of(o);
        let mut changes = BTreeMap::new();
        for (k, v) in &st.fields {
            if prev.fields.get(k) != Some(v) {
                changes.insert(
                    k.clone(),
                    (prev.fields.get(k).cloned().unwrap_or_default(), v.clone()),
                );
            }
        }
        let event = last
            .get("ev")
            .and_then(J::as_str)
            .unwrap_or("?")
            .to_string();
        let mut args = BTreeMap::new();
        if let Some(pairs) = last.get("args").and_then(J::as_array) {
            for p in pairs {
                if let (Some(k), Some(v)) = (p.get(0).and_then(J::as_str), p.get(1)) {
                    args.insert(k.to_string(), render(v, module));
                }
            }
        }
        let returned = if event == "return" {
            last.get("ret")
                .and_then(J::as_array)
                .map(|vs| vs.iter().map(|v| render(v, module)).collect())
        } else {
            None
        };
        let file = last.get("file").and_then(J::as_str).unwrap_or("");
        let line = last.get("line").and_then(J::as_u64).unwrap_or(0) as u32;
        let location = (!file.is_empty()).then(|| SourceLocation {
            file: file.to_string(),
            line,
            column: 0,
        });
        let action = last.get("act").and_then(J::as_str).unwrap_or("");
        let call = last.get("call").and_then(J::as_u64).unwrap_or(0) as u32;
        let call_stack = module
            .procedure(action)
            .map(|p| {
                let at = Span {
                    call,
                    ..Span::default()
                };
                p.call_stack(&at)
                    .into_iter()
                    .map(|c| CallFrame {
                        function: c.function.clone(),
                        called_at: SourceLocation {
                            file: c.site.file.clone(),
                            line: c.site.line,
                            column: c.site.column,
                        },
                        deferred: c.deferred,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut step = TraceStep {
            index: i,
            caller: last.get("c").and_then(J::as_u64).unwrap_or(0) as u32,
            event: event.clone(),
            action: action.to_string(),
            args,
            returned,
            location,
            call_stack,
            changes,
            state: st.clone(),
        };
        if event == "panic"
            && let Some(msg) = o.get("pnc").and_then(|p| p.get("msg")).and_then(J::as_str)
        {
            step.returned = Some(vec![format!("panic: {msg}")]);
        }
        steps.push(step);
        prev = st;
    }
    Ok(Counterexample {
        initial,
        steps,
        evaluation: Vec::new(),
    })
}
