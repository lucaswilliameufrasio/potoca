//! Conversion of TLC's JSON counterexamples into Potoca counterexamples.

use std::collections::BTreeMap;

use potoca_core::{CallFrame, Counterexample, SourceLocation, TraceState, TraceStep};
use potoca_ir::{ERROR_CHAIN, FieldKind, Module, Span, Type};
use serde_json::Value as J;

use crate::codegen::{STRING_TAG, decode_text, duration_of, time_of};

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

/// Elements of a TLA+ sequence, however TLC dumped it.
fn sequence(v: &J) -> Vec<&J> {
    match v {
        J::Array(items) => items.iter().collect(),
        J::Object(map) => {
            let mut items: Vec<(usize, &J)> = map
                .iter()
                .filter_map(|(k, v)| Some((k.parse().ok()?, v)))
                .collect();
            items.sort_by_key(|(k, _)| *k);
            items.into_iter().map(|(_, v)| v).collect()
        }
        _ => Vec::new(),
    }
}

/// Render a value of a known type, following slices into the heap.
fn render_typed(v: &J, ty: &Type, heap: &J, module: &Module, unit: i128) -> String {
    match (ty, v) {
        (Type::Time, J::Number(n)) => match n.as_i64() {
            Some(n) => time_of(n.into(), unit).to_string(),
            None => "?".into(),
        },
        (Type::Duration, J::Number(n)) => match n.as_i64() {
            Some(n) => duration_of(n.into(), unit).to_string(),
            None => "?".into(),
        },
        (Type::Slice { .. }, J::String(_)) => "nil".into(),
        (Type::Slice { elem }, _) => {
            let int = |k: &str| v.get(k).and_then(J::as_i64);
            let list = |items: &[&J]| {
                let parts: Vec<String> = items
                    .iter()
                    .map(|x| render_typed(x, elem, heap, module, unit))
                    .collect();
                format!("[{}]", parts.join(", "))
            };
            // A view, or its contents (in returned values).
            let (Some(a), Some(o), Some(n)) = (int("a"), int("o"), int("n")) else {
                return list(&sequence(v));
            };
            if a == 0 {
                return "nil".into();
            }
            let arrays = sequence(heap);
            let array = usize::try_from(a - 1)
                .ok()
                .and_then(|i| arrays.get(i))
                .map(|x| sequence(x))
                .unwrap_or_default();
            let (o, n) = (o as usize, n as usize);
            list(array.get(o..o + n).unwrap_or_default())
        }
        (Type::Map { .. }, J::String(_)) => "nil".into(),
        (Type::Map { key, elem }, _) => {
            // A reference, or the contents (in returned values). A map with
            // the single string key "a" is told apart by its tagged key.
            let entries = match v.get("a").and_then(J::as_i64) {
                Some(0) => return "nil".into(),
                Some(slot) => {
                    let cells = sequence(heap);
                    let cell = usize::try_from(slot - 1).ok().and_then(|i| cells.get(i));
                    match cell.and_then(|c| sequence(c).first().copied()) {
                        Some(f) => f,
                        None => return "?".into(),
                    }
                }
                None => v,
            };
            render_entries(entries, key, elem, heap, module, unit)
        }
        (Type::Struct { fields, .. }, J::Object(map)) => {
            let mut sorted: Vec<_> = fields.iter().collect();
            sorted.sort_by(|a, b| a.name.cmp(&b.name));
            let parts: Vec<String> = sorted
                .iter()
                .map(|f| {
                    let x = map.get(&f.name).unwrap_or(&J::Null);
                    format!("{}: {}", f.name, render_typed(x, &f.ty, heap, module, unit))
                })
                .collect();
            format!("{{{}}}", parts.join(", "))
        }
        _ => render(v, module),
    }
}

/// The entries of a TLA+ function. TLC writes keys as text, or leaves them
/// out when they are 1..n.
fn render_entries(f: &J, key: &Type, elem: &Type, heap: &J, module: &Module, unit: i128) -> String {
    let pairs: Vec<(String, &J)> = match f {
        J::Array(items) => (1..).map(|i: usize| i.to_string()).zip(items).collect(),
        J::Object(map) => map
            .iter()
            .map(|(k, v)| {
                let k = match key {
                    Type::String { .. } => {
                        let inner = k.strip_prefix('"').and_then(|k| k.strip_suffix('"'));
                        render(&J::String(inner.unwrap_or(k).into()), module)
                    }
                    Type::Bool => k.to_lowercase(),
                    _ => k.clone(),
                };
                (k, v)
            })
            .collect(),
        _ => Vec::new(),
    };
    let mut parts: Vec<String> = pairs
        .iter()
        .map(|(k, v)| format!("{k}: {}", render_typed(v, elem, heap, module, unit)))
        .collect();
    parts.sort();
    format!("{{{}}}", parts.join(", "))
}

fn fields(st: &J, heap: &J, module: &Module, unit: i128) -> BTreeMap<String, String> {
    st.as_object()
        .map(|o| {
            o.iter()
                .filter(|(k, _)| k.as_str() != "z_")
                .map(|(k, v)| {
                    let text = match module.field(k).map(|f| &f.kind) {
                        Some(FieldKind::Data { ty }) => render_typed(v, ty, heap, module, unit),
                        _ => render(v, module),
                    };
                    (k.clone(), text)
                })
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
            let desc = match proc.strip_prefix('<').and_then(|p| p.strip_suffix('>')) {
                Some(state) => state.to_string(),
                None => format!("in {proc} at {pc}"),
            };
            out.insert((i + 1).to_string(), desc);
        }
    }
    out
}

/// Convert a TLC JSON trace dump into a counterexample. `unit` is what
/// instants and durations are counted in ([`potoca_contracts::clock::unit`]).
pub fn convert(
    trace: &J,
    module: &Module,
    multi_caller: bool,
    unit: i128,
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
        fields: fields(
            o.get("st").unwrap_or(&J::Null),
            o.get("hp").unwrap_or(&J::Null),
            module,
            unit,
        ),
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
                    let ty = module
                        .procedure(last.get("act").and_then(J::as_str).unwrap_or_default())
                        .and_then(|p| p.params.iter().find(|x| x.name == k))
                        .map(|x| &x.ty);
                    let text = match ty {
                        Some(ty) => render_typed(v, ty, &J::Null, module, unit),
                        None => render(v, module),
                    };
                    args.insert(k.to_string(), text);
                }
            }
        }
        let returned = if event == "return" {
            last.get("ret").and_then(J::as_array).map(|vs| {
                let types = last
                    .get("act")
                    .and_then(J::as_str)
                    .and_then(|a| module.procedure(a))
                    .map(|p| p.results.as_slice())
                    .unwrap_or_default();
                vs.iter()
                    .enumerate()
                    .map(|(i, v)| match types.get(i) {
                        Some(ty) => render_typed(v, ty, &J::Null, module, unit),
                        None => render(v, module),
                    })
                    .collect()
            })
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
            clock: last
                .get("now")
                .and_then(J::as_i64)
                .map(|n| time_of(n.into(), unit).to_string()),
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
