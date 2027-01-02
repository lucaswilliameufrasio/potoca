//! Execute call sequences on the real Go implementation.
//!
//! A test file is generated into a temporary directory and injected into the
//! target package with `go test -overlay`, so it can construct the state type
//! (including unexported fields) without any change to the repository. Each
//! sequence starts from the contract's initial state, performs the calls in
//! order and reports return values, panics and the state after every call.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;
use std::time::Duration;

use potoca_core::{files, process};
use potoca_ir::time::ZERO_TIME;
use potoca_ir::{ERROR_CHAIN, FieldKind, Module, Type, Value};
use serde::Deserialize;

use crate::{GoError, go_command, write_overlay};

#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub method: String,
    pub args: Vec<Value>,
    /// What the clock shows during the call, in nanoseconds from its start.
    pub now: i128,
}

/// What the implementation did on one call.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Observation {
    #[serde(default)]
    pub ret: Vec<String>,
    #[serde(default)]
    pub panic: Option<String>,
    pub state: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SequenceRun {
    pub initial: BTreeMap<String, String>,
    pub calls: Vec<Observation>,
}

#[derive(Deserialize)]
struct Line {
    seq: usize,
    kind: String,
    #[serde(flatten)]
    obs: Observation,
}

/// Canonical text of a value, identical to what the generated Go code prints,
/// except for errors whose message is not known: see [`matches`].
pub fn canon(v: &Value, m: &Module) -> String {
    match v {
        Value::Error(None) => "nil".into(),
        Value::Error(Some(id)) => match error_message(id, m) {
            Some(msg) => format!("error:{msg}"),
            None => ANY_ERROR.into(),
        },
        other => other.to_string(),
    }
}

/// The model knows that an error is returned but not its message.
const ANY_ERROR: &str = "error:*";

/// Whether the text observed on the implementation agrees with the model's.
pub fn matches(model: &str, observed: &str) -> bool {
    model == observed || (model == ANY_ERROR && observed.starts_with("error:"))
}

/// The message of an error value, when every part of it is known.
fn error_message(chain: &str, m: &Module) -> Option<String> {
    let mut out: Option<String> = None;
    for id in chain.split(ERROR_CHAIN) {
        let msg = m.errors.iter().find(|e| e.id == id)?.message.clone()?;
        out = Some(match out {
            Some(outer) => outer.replacen("%w", &msg, 1),
            None => msg,
        });
    }
    // `%w` is left over when the wrapped error was nil.
    if chain.starts_with("fmt.Errorf@") {
        out = out.map(|m| m.replacen("%w", "%!w(<nil>)", 1));
    }
    out
}

pub use potoca_ir::text::parse as parse_value;

/// The error that a text written by the harness or by a trace stands for.
/// `None` if several could have it: the harness only sees their message. One
/// that is not declared keeps its text.
pub fn error_value(text: &str, m: &Module) -> Option<Value> {
    if text == "nil" {
        return Some(Value::Error(None));
    }
    let traced = |e: &potoca_ir::ErrorDecl| match &e.message {
        Some(msg) => text.strip_prefix(&e.id) == Some(&format!(" ({msg:?})")),
        None => text == e.id,
    };
    if let Some(e) = m.errors.iter().find(|e| traced(e)) {
        return Some(Value::Error(Some(e.id.clone())));
    }
    let mut known = m
        .errors
        .iter()
        .filter(|e| error_message(&e.id, m).is_some_and(|msg| text == format!("error:{msg}")));
    let id = known.next().map_or(text, |e| &e.id).to_string();
    match known.next() {
        Some(_) => None,
        None => Some(Value::Error(Some(id))),
    }
}

/// Parse an observed state into IR values (data fields only). A field that
/// holds an error which cannot be told from another one is left out.
pub fn parse_state(obs: &BTreeMap<String, String>, m: &Module) -> Option<BTreeMap<String, Value>> {
    let mut out = BTreeMap::new();
    for f in &m.state.fields {
        if let FieldKind::Data { ty } = &f.kind {
            let text = obs.get(&f.name)?;
            if !matches!(ty, Type::Error) {
                out.insert(f.name.clone(), parse_value(text, ty)?);
            } else if let Some(v) = error_value(text, m) {
                out.insert(f.name.clone(), v);
            }
        }
    }
    Some(out)
}

/// A Go string literal.
fn go_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            ' '..='~' => out.push(c),
            _ => {
                let _ = write!(out, "\\U{:08x}", c as u32);
            }
        }
    }
    out.push('"');
    out
}

/// A Go expression for an argument. Struct types must be nameable from inside
/// the package under test.
fn go_literal(v: &Value, ty: &Type) -> Result<String, GoError> {
    match (v, ty) {
        (Value::Int(i), _) => Ok(i.to_string()),
        (Value::Bool(b), _) => Ok(b.to_string()),
        (Value::Time(_) | Value::Duration(_), _) => Ok(moment(v)),
        (Value::String(s), _) => Ok(go_string(s)),
        (Value::Struct(vals), Type::Struct { name, fields })
            if !name.is_empty() && !name.contains('.') =>
        {
            let parts = fields
                .iter()
                .map(|f| {
                    Ok(format!(
                        "{}: {}",
                        f.name,
                        go_literal(&vals[&f.name], &f.ty)?
                    ))
                })
                .collect::<Result<Vec<_>, GoError>>()?;
            Ok(format!("{name}{{{}}}", parts.join(", ")))
        }
        _ => Err(GoError::Exec(format!(
            "Potoca cannot write an argument of type {} in a test of this package",
            ty.describe()
        ))),
    }
}

/// A Go expression for an instant or a duration.
fn moment(v: &Value) -> String {
    match v {
        Value::Time(t) if i64::try_from(*t).is_ok() => {
            format!("potocaHarnessStart.Add(potocaHarnessTime.Duration({t}))")
        }
        Value::Time(t) => format!(
            "potocaHarnessTime.Time{{}}.Add(potocaHarnessTime.Duration({}))",
            t - ZERO_TIME
        ),
        Value::Duration(d) => format!("potocaHarnessTime.Duration({d})"),
        _ => unreachable!("only for instants and durations"),
    }
}

/// Assign an initial value leaf by leaf, so no type has to be named.
fn read_field(f: &potoca_ir::Field) -> String {
    let load = if f.atomic { ".Load()" } else { "" };
    format!("x.{}{load}", f.name)
}

fn assign(s: &mut String, place: &str, v: &Value) {
    match v {
        Value::Array(items) => {
            for (j, it) in items.iter().enumerate() {
                assign(s, &format!("{place}[{j}]"), it);
            }
        }
        Value::Struct(fields) => {
            for (k, it) in fields {
                assign(s, &format!("{place}.{k}"), it);
            }
        }
        Value::List(None) => {}
        Value::List(Some(items)) => {
            let _ = writeln!(s, "\tpotocaHarnessMake(&{place}, {})", items.len());
            for (j, it) in items.iter().enumerate() {
                assign(s, &format!("{place}[{j}]"), it);
            }
        }
        Value::Dict(None) => {}
        Value::Dict(Some(items)) => {
            let _ = writeln!(s, "\tpotocaHarnessMap(&{place})");
            for (k, it) in items {
                let key = match k {
                    Value::String(t) => go_string(t),
                    other => other.to_string(),
                };
                // Struct elements of a map are not addressable.
                let _ = writeln!(s, "\t{{\n\tv := potocaHarnessElem({place})");
                assign(s, "v", it);
                let _ = writeln!(s, "\t{place}[{key}] = v\n\t}}");
            }
        }
        Value::Slice(_) | Value::Map(_) | Value::Keys(_) => {
            unreachable!("contracts give the contents of slices and maps")
        }
        // Contracts cannot set errors: they start as nil.
        Value::Error(_) => {}
        Value::Int(i) => {
            let _ = writeln!(s, "\t{place} = {i}");
        }
        Value::Time(_) | Value::Duration(_) => {
            let _ = writeln!(s, "\t{place} = {}", moment(v));
        }
        Value::Bool(b) => {
            let _ = writeln!(s, "\t{place} = {b}");
        }
        Value::String(t) => {
            let _ = writeln!(s, "\t{place} = {}", go_string(t));
        }
    }
}

fn format_expr(ty: &Type, expr: &str) -> String {
    match ty {
        Type::Int { signed: true, .. } => format!("strconv.FormatInt(int64({expr}), 10)"),
        Type::Int { signed: false, .. } => format!("strconv.FormatUint(uint64({expr}), 10)"),
        Type::Bool => format!("strconv.FormatBool(bool({expr}))"),
        Type::Error => format!("potocaHarnessErr({expr})"),
        Type::Time => format!("potocaHarnessInstant({expr})"),
        Type::Duration => format!("potocaHarnessSpan({expr})"),
        Type::String { .. } => format!("potocaHarnessStr(string({expr}))"),
        Type::Slice { elem } => format!(
            "func() string {{ s := {expr}; if s == nil {{ return \"nil\" }}; parts := []string{{}}; for _, e := range s {{ parts = append(parts, {}) }}; return \"[\" + strings.Join(parts, \", \") + \"]\" }}()",
            format_expr(elem, "e")
        ),
        // Sorted like `Value::dict`.
        Type::Map { key, elem } => format!(
            "func() string {{ m := {expr}; if m == nil {{ return \"nil\" }}; parts := []string{{}}; for k, e := range m {{ _ = e; parts = append(parts, {} + \": \" + {}) }}; sort.Strings(parts); return \"{{\" + strings.Join(parts, \", \") + \"}}\" }}()",
            format_expr(key, "k"),
            format_expr(elem, "e")
        ),
        Type::Keys { .. } => unreachable!("only registers hold sets of keys"),
        Type::Array { elem, .. } => format!(
            "func() string {{ parts := []string{{}}; for _, e := range {expr} {{ parts = append(parts, {}) }}; return \"[\" + strings.Join(parts, \", \") + \"]\" }}()",
            format_expr(elem, "e")
        ),
        Type::Struct { fields, .. } => {
            // In name order, like `Value`'s Display.
            let mut sorted: Vec<_> = fields.iter().collect();
            sorted.sort_by(|a, b| a.name.cmp(&b.name));
            let parts: Vec<String> = sorted
                .iter()
                .map(|f| {
                    format!(
                        "\"{}: \" + {}",
                        f.name,
                        format_expr(&f.ty, &format!("v.{}", f.name))
                    )
                })
                .collect();
            format!(
                "func() string {{ v := {expr}; _ = v; return \"{{\" + strings.Join([]string{{{}}}, \", \") + \"}}\" }}()",
                parts.join(", ")
            )
        }
    }
}

/// The clock of a `testing/synctest` bubble starts at this instant. Instants
/// and durations are written like `potoca_ir::time` does.
const TIME_HELPERS: &str = r#"var potocaHarnessStart = potocaHarnessTime.Unix(946684800, 0).UTC()

func potocaHarnessSpan(d potocaHarnessTime.Duration) string {
	return strings.ReplaceAll(d.String(), "\u00b5", "u")
}

func potocaHarnessInstant(t potocaHarnessTime.Time) string {
	base, from := "start", potocaHarnessStart
	if !from.Add(t.Sub(from)).Equal(t) {
		base, from = "zero", potocaHarnessTime.Time{}
	}
	d := t.Sub(from)
	switch {
	case d == 0:
		return base
	case d > 0:
		return base + "+" + potocaHarnessSpan(d)
	}
	return base + potocaHarnessSpan(d)
}
"#;

/// Generate the Go test file for the given sequences.
pub fn generate(
    m: &Module,
    initial: &BTreeMap<String, Value>,
    seqs: &[Vec<Call>],
) -> Result<String, GoError> {
    let mut s = String::new();
    let t = &m.state.name;
    // Only code that reads the clock needs one that the test controls.
    let called = seqs.iter().flatten().map(|c| c.method.as_str());
    let timed = m.reads_clock(called);
    let bubble = if timed {
        "\t\"testing/synctest\"\n"
    } else {
        ""
    };
    let _ = writeln!(
        s,
        "// Code generated by potoca; DO NOT EDIT. Injected with go test -overlay.\n"
    );
    let _ = writeln!(s, "package {}\n", m.package_name);
    let _ = writeln!(
        s,
        "import (\n\t\"encoding/json\"\n\t\"fmt\"\n\t\"os\"\n\t\"sort\"\n\t\"strconv\"\n\t\"strings\"\n\t\"testing\"\n{bubble}\tpotocaHarnessTime \"time\"\n)\n"
    );
    let _ = writeln!(s, "{TIME_HELPERS}");
    let _ = writeln!(
        s,
        "var _ = strings.Join\n\nvar _ = sort.Strings\n\nvar _ = strconv.Itoa\n"
    );
    let _ = writeln!(
        s,
        "func potocaHarnessErr(err error) string {{\n\tif err == nil {{\n\t\treturn \"nil\"\n\t}}\n\treturn \"error:\" + err.Error()\n}}\n"
    );
    let _ = writeln!(
        s,
        "func potocaHarnessStr(s string) string {{\n\tvar b strings.Builder\n\tb.WriteByte('\"')\n\tfor _, c := range s {{\n\t\tswitch {{\n\t\tcase c == '\"' || c == '\\\\':\n\t\t\tb.WriteByte('\\\\')\n\t\t\tb.WriteRune(c)\n\t\tcase c >= ' ' && c <= '~':\n\t\t\tb.WriteRune(c)\n\t\tdefault:\n\t\t\tfmt.Fprintf(&b, \"\\\\u{{%x}}\", c)\n\t\t}}\n\t}}\n\tb.WriteByte('\"')\n\treturn b.String()\n}}\n"
    );
    let _ = writeln!(
        s,
        "func potocaHarnessMake[S ~[]T, T any](p *S, n int) {{ *p = make(S, n) }}\n\nfunc potocaHarnessMap[M ~map[K]V, K comparable, V any](p *M) {{ *p = M{{}} }}\n\nfunc potocaHarnessElem[M ~map[K]V, K comparable, V any](M) (v V) {{ return v }}\n"
    );
    let _ = writeln!(
        s,
        "func potocaHarnessRecover(f func()) (p *string) {{\n\tdefer func() {{\n\t\tif r := recover(); r != nil {{\n\t\t\tmsg := fmt.Sprint(r)\n\t\t\tp = &msg\n\t\t}}\n\t}}()\n\tf()\n\treturn nil\n}}\n"
    );
    let _ = writeln!(
        s,
        "func potocaHarnessState(x *{t}) map[string]string {{\n\treturn map[string]string{{"
    );
    for f in &m.state.fields {
        if let FieldKind::Data { ty } = &f.kind {
            let _ = writeln!(s, "\t\t{:?}: {},", f.name, format_expr(ty, &read_field(f)));
        }
    }
    let _ = writeln!(s, "\t}}\n}}\n");
    for (i, seq) in seqs.iter().enumerate() {
        let _ = writeln!(
            s,
            "func potocaHarnessSeq{i}(emit func(map[string]any)) {{\n\tx := &{t}{{}}"
        );
        for (k, v) in initial {
            if m.field(k).is_some_and(|f| f.atomic) {
                let _ = writeln!(s, "\tx.{k}.Store({v})");
            } else {
                assign(&mut s, &format!("x.{k}"), v);
            }
        }
        let _ = writeln!(
            s,
            "\temit(map[string]any{{\"seq\": {i}, \"kind\": \"init\", \"state\": potocaHarnessState(x)}})"
        );
        for call in seq {
            let Some(proc) = m.procedure(&call.method) else {
                continue;
            };
            let args = proc
                .params
                .iter()
                .zip(&call.args)
                .map(|(p, a)| go_literal(a, &p.ty))
                .collect::<Result<Vec<_>, _>>()?;
            let invoke = format!("x.{}({})", call.method, args.join(", "));
            let tmps: Vec<String> = (0..proc.results.len()).map(|k| format!("t{k}")).collect();
            let shown: Vec<String> = proc
                .results
                .iter()
                .zip(&tmps)
                .map(|(ty, t)| format_expr(ty, t))
                .collect();
            let body = if tmps.is_empty() {
                invoke
            } else {
                format!(
                    "{} := {invoke}; ret = []string{{{}}}",
                    tmps.join(", "),
                    shown.join(", ")
                )
            };
            if timed {
                let _ = writeln!(
                    s,
                    "\tpotocaHarnessTime.Sleep(potocaHarnessStart.Add({}).Sub(potocaHarnessTime.Now()))",
                    call.now
                );
            }
            let _ = writeln!(s, "\t{{\n\t\tret := []string{{}}");
            let _ = writeln!(s, "\t\tpnc := potocaHarnessRecover(func() {{ {body} }})");
            let _ = writeln!(
                s,
                "\t\temit(map[string]any{{\"seq\": {i}, \"kind\": \"call\", \"ret\": ret, \"panic\": pnc, \"state\": potocaHarnessState(x)}})"
            );
            let _ = writeln!(s, "\t\tif pnc != nil {{\n\t\t\treturn\n\t\t}}\n\t}}");
        }
        let _ = writeln!(s, "}}\n");
    }
    let _ = writeln!(
        s,
        "func TestPotocaHarness(t *testing.T) {{\n\tf, err := os.Create(os.Getenv(\"POTOCA_HARNESS_OUT\"))\n\tif err != nil {{\n\t\tt.Fatal(err)\n\t}}\n\tdefer f.Close()\n\tenc := json.NewEncoder(f)\n\temit := func(v map[string]any) {{\n\t\tif err := enc.Encode(v); err != nil {{\n\t\t\tt.Fatal(err)\n\t\t}}\n\t}}"
    );
    for i in 0..seqs.len() {
        let _ = if timed {
            writeln!(
                s,
                "\tsynctest.Test(t, func(*testing.T) {{ potocaHarnessSeq{i}(emit) }})"
            )
        } else {
            writeln!(s, "\tpotocaHarnessSeq{i}(emit)")
        };
    }
    let _ = writeln!(s, "}}");
    Ok(s)
}

/// More time to build the code than to run it.
const BUILD_EXTRA: Duration = Duration::from_secs(30);

/// Run sequences on the implementation in `module_dir`.
pub fn run(
    m: &Module,
    module_dir: &Path,
    initial: &BTreeMap<String, Value>,
    seqs: &[Vec<Call>],
    timeout: Duration,
) -> Result<Vec<SequenceRun>, GoError> {
    let go = process::which("go").ok_or(GoError::NoGo)?;
    let tmp = tempfile::tempdir()?;
    let pkg_dir = module_dir.join(&m.package_dir);
    let target = pkg_dir.join("potoca_harness_test.go");
    if target.exists() {
        return Err(GoError::Frontend(format!(
            "{} already exists; refusing to shadow it",
            target.display()
        )));
    }
    let src = tmp.path().join("potoca_harness_test.go");
    std::fs::write(&src, generate(m, initial, seqs)?)?;
    let overlay = write_overlay(tmp.path(), &[(target, src)])?;
    // Building does not run the code, so it has a limit of its own.
    let binary = tmp.path().join("potoca-harness.test");
    let mut cmd = go_command(go);
    cmd.args(["test", "-c", "-vet=off", "-o"])
        .arg(&binary)
        .arg("-overlay")
        .arg(&overlay)
        .arg(format!("./{}", m.package_dir));
    let limit = timeout + BUILD_EXTRA;
    let out = process::run(cmd, limit, Some(module_dir))?;
    if out.timed_out {
        return Err(GoError::Exec(format!("it did not build within {limit:?}")));
    }
    if !out.success() {
        return Err(GoError::Exec(format!("{}{}", out.stdout, out.stderr)));
    }
    let out_file = tmp.path().join("harness.jsonl");
    let mut cmd = go_command(&binary);
    cmd.args(["-test.run=^TestPotocaHarness$", "-test.timeout=0"])
        .env("POTOCA_HARNESS_OUT", &out_file)
        // `testing/synctest` refuses the timers of modules before Go 1.23.
        .env("GODEBUG", "asynctimerchan=0");
    let out = process::run(cmd, timeout, Some(&pkg_dir))?;
    if out.timed_out {
        return Err(GoError::ExecTimeout(timeout));
    }
    if !out.success() {
        return Err(GoError::Exec(format!("{}{}", out.stdout, out.stderr)));
    }
    let text = files::read_text(&out_file, process::MAX_OUTPUT as u64)?;
    let mut runs: Vec<SequenceRun> = (0..seqs.len())
        .map(|_| SequenceRun {
            initial: BTreeMap::new(),
            calls: Vec::new(),
        })
        .collect();
    for line in text.lines() {
        let l: Line = serde_json::from_str(line)
            .map_err(|e| GoError::Protocol(format!("harness output: {e}")))?;
        let Some(r) = runs.get_mut(l.seq) else {
            continue;
        };
        if l.kind == "init" {
            r.initial = l.obs.state;
        } else {
            r.calls.push(l.obs);
        }
    }
    Ok(runs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_canonical_values() {
        let int = Type::Int {
            bits: 64,
            signed: true,
            name: None,
        };
        assert_eq!(parse_value("-3", &int), Some(Value::Int(-3)));
        let arr = Type::Array {
            len: 2,
            elem: Box::new(Type::Bool),
        };
        assert_eq!(
            parse_value("[true, false]", &arr),
            Some(Value::Array(vec![Value::Bool(true), Value::Bool(false)]))
        );
        assert_eq!(parse_value("[true]", &arr), None);
    }

    #[test]
    fn unknown_messages_match_any_error_but_not_nil() {
        assert!(matches(ANY_ERROR, "error:x"));
        assert!(!matches(ANY_ERROR, "nil"));
        assert!(!matches("nil", "error:x"));
        assert!(!matches("error:y", "error:x"));
    }
}
