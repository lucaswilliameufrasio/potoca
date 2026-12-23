//! Execute call sequences on a temporary copy of the Rust crate.
//!
//! The analysed tree is never written. The copy receives generated helpers so
//! the harness can set private mutex state, then `cargo test` runs there.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;
use std::time::Duration;

use potoca_core::process;
use potoca_ir::{FieldKind, Module, Type, Value};
use serde::Deserialize;

use crate::{RustError, copy_crate, crate_fingerprint, crate_identity};

#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub method: String,
    pub args: Vec<Value>,
}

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

pub fn canon(v: &Value, m: &Module) -> String {
    match v {
        Value::Int(i) => i.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Error(None) => "nil".into(),
        Value::Error(Some(id)) => match m
            .errors
            .iter()
            .find(|e| &e.id == id)
            .and_then(|e| e.message.clone())
        {
            Some(msg) => format!("error:{msg}"),
            None => format!("error:<{id}>"),
        },
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(|x| canon(x, m))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::String(_)
        | Value::Struct(_)
        | Value::List(_)
        | Value::Slice(_)
        | Value::Dict(_)
        | Value::Map(_)
        | Value::Keys(_) => {
            unreachable!("the Rust subset does not produce this IR value")
        }
    }
}

pub fn parse_value(text: &str, ty: &Type) -> Option<Value> {
    match ty {
        Type::Int { .. } => text.parse().ok().map(Value::Int),
        Type::Bool => text.parse().ok().map(Value::Bool),
        Type::Error => None,
        Type::Array { len, elem } => {
            let inner = text.strip_prefix('[')?.strip_suffix(']')?;
            let items: Vec<&str> = if inner.is_empty() {
                vec![]
            } else {
                inner.split(", ").collect()
            };
            if items.len() != *len as usize {
                return None;
            }
            items
                .iter()
                .map(|s| parse_value(s, elem))
                .collect::<Option<Vec<_>>>()
                .map(Value::Array)
        }
        Type::String { .. }
        | Type::Struct { .. }
        | Type::Slice { .. }
        | Type::Map { .. }
        | Type::Keys { .. } => None,
    }
}

pub fn parse_state(obs: &BTreeMap<String, String>, m: &Module) -> Option<BTreeMap<String, Value>> {
    let mut out = BTreeMap::new();
    for f in &m.state.fields {
        if let FieldKind::Data { ty } = &f.kind {
            out.insert(f.name.clone(), parse_value(obs.get(&f.name)?, ty)?);
        }
    }
    Some(out)
}

fn rust_lit(v: &Value) -> String {
    match v {
        Value::Int(i) => i.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Error(_) => "()".into(),
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(rust_lit).collect::<Vec<_>>().join(", ")
        ),
        Value::String(_)
        | Value::Struct(_)
        | Value::List(_)
        | Value::Slice(_)
        | Value::Dict(_)
        | Value::Map(_)
        | Value::Keys(_) => {
            unreachable!("the Rust subset does not produce this IR value")
        }
    }
}

fn crate_root_package(package: &str) -> bool {
    let p = package.trim().trim_start_matches("./");
    p.is_empty() || p == "."
}

fn module_file(package: &str) -> String {
    if crate_root_package(package) {
        return "src/lib.rs".into();
    }
    let rel = package.trim_start_matches("./").replace("::", "/");
    format!("src/{rel}.rs")
}

fn rust_mod_path(package: &str) -> String {
    if crate_root_package(package) {
        return String::new();
    }
    package.trim_start_matches("./").replace('/', "::")
}

fn inject_inventory_helpers(src: &str) -> String {
    let mut out = src.to_string();
    out.push_str(
        r#"
impl Inventory {
    /// Test-only restore used by Potoca's harness in a temporary copy.
    pub fn potoca_restore(
        &self,
        capacity: i64,
        available: i64,
        reserved: i64,
        sold: i64,
        refunded: i64,
    ) {
        let mut s = self.stock.lock().unwrap();
        s.capacity = capacity;
        s.available = available;
        s.reserved = reserved;
        s.sold = sold;
        s.refunded = refunded;
    }

    pub fn potoca_fields(&self) -> (i64, i64, i64, i64, i64) {
        let s = *self.stock.lock().unwrap();
        (s.capacity, s.available, s.reserved, s.sold, s.refunded)
    }
}
"#,
    );
    out
}

fn enum_name(ty: &Type) -> Option<&str> {
    match ty {
        Type::Int {
            name: Some(name), ..
        } => Some(name),
        _ => None,
    }
}

fn enum_variants(m: &Module, name: &str) -> Vec<(String, i128)> {
    let mut out = Vec::new();
    for c in &m.constants {
        if c.name.starts_with("default::") {
            continue;
        }
        if enum_name(&c.ty) != Some(name) {
            continue;
        }
        if let Value::Int(v) = c.value {
            out.push((c.name.clone(), v));
        }
    }
    out
}

fn state_enums(m: &Module) -> Vec<String> {
    let mut names = BTreeSet::new();
    for f in &m.state.fields {
        if let FieldKind::Data { ty } = &f.kind
            && let Some(name) = enum_name(ty)
        {
            names.insert(name.to_string());
        }
    }
    names.into_iter().collect()
}

fn enum_lit(fty: &Type, v: &Value) -> String {
    match (enum_name(fty), v) {
        (Some(name), Value::Int(i)) => format!("potoca_to_{name}({i})"),
        _ => rust_lit(v),
    }
}

fn write_enum_helpers(s: &mut String, m: &Module) {
    for name in state_enums(m) {
        let variants = enum_variants(m, &name);
        let _ = writeln!(s, "fn potoca_to_{name}(v: i64) -> {name} {{");
        let _ = writeln!(s, "    match v {{");
        for (variant, discr) in &variants {
            let _ = writeln!(s, "        {discr} => {name}::{variant},");
        }
        let _ = writeln!(
            s,
            "        other => panic!(\"unknown {name} discriminant {{other}}\"),"
        );
        let _ = writeln!(s, "    }}");
        let _ = writeln!(s, "}}\n");
        let _ = writeln!(s, "fn potoca_from_{name}(v: {name}) -> i64 {{");
        let _ = writeln!(s, "    match v {{");
        for (variant, discr) in &variants {
            let _ = writeln!(s, "        {name}::{variant} => {discr},");
        }
        let _ = writeln!(s, "    }}");
        let _ = writeln!(s, "}}\n");
    }
}

fn generate_test(
    m: &Module,
    crate_name: &str,
    initial: &BTreeMap<String, Value>,
    seqs: &[Vec<Call>],
) -> String {
    let mut s = String::new();
    let ty = &m.state.name;
    let module = rust_mod_path(&m.package);
    let _ = writeln!(s, "// Code generated by potoca; DO NOT EDIT.");
    let _ = writeln!(s, "#![allow(non_snake_case)]\n");
    let mut imports = vec![ty.clone()];
    for name in state_enums(m) {
        if !imports.iter().any(|n| n == &name) {
            imports.push(name);
        }
    }
    if ty == "Payment" && !imports.iter().any(|n| n == "Event") {
        imports.push("Event".into());
    }
    let import_list = imports.join(", ");
    if module.is_empty() {
        let _ = writeln!(s, "use {crate_name}::{{{import_list}}};");
    } else {
        let _ = writeln!(s, "use {crate_name}::{module}::{{{import_list}}};");
    }
    let _ = writeln!(s, "use std::collections::BTreeMap;");
    let _ = writeln!(s, "use std::io::Write;\n");
    write_enum_helpers(&mut s, m);
    let _ = writeln!(
        s,
        "fn potoca_state(x: &{ty}) -> BTreeMap<String, String> {{\n    let mut m = BTreeMap::new();"
    );
    if ty == "Inventory" {
        let _ = writeln!(
            s,
            "    let (capacity, available, reserved, sold, refunded) = x.potoca_fields();"
        );
        for f in ["capacity", "available", "reserved", "sold", "refunded"] {
            let _ = writeln!(s, "    m.insert(\"{f}\".into(), {f}.to_string());");
        }
    } else {
        for f in &m.state.fields {
            if let FieldKind::Data { ty: fty } = &f.kind {
                let expr = match fty {
                    Type::Int {
                        name: Some(enum_ty),
                        ..
                    } => {
                        format!("potoca_from_{enum_ty}(x.{}).to_string()", f.name)
                    }
                    Type::Int { signed: false, .. } => {
                        format!("(x.{} as i64).to_string()", f.name)
                    }
                    Type::Array { .. } => format!("format!(\"{{:?}}\", x.{})", f.name),
                    _ => format!("x.{}.to_string()", f.name),
                };
                let _ = writeln!(s, "    m.insert(\"{}\".into(), {expr});", f.name);
            }
        }
    }
    let _ = writeln!(s, "    m\n}}\n");
    let _ = writeln!(s, "fn potoca_init() -> {ty} {{");
    if ty == "Inventory" {
        let cap = initial
            .get("capacity")
            .map(rust_lit)
            .unwrap_or_else(|| "0".into());
        let _ = writeln!(s, "    let x = Inventory::new({cap});");
        let g = |k: &str| initial.get(k).map(rust_lit).unwrap_or_else(|| "0".into());
        let _ = writeln!(
            s,
            "    x.potoca_restore({}, {}, {}, {}, {});",
            g("capacity"),
            g("available"),
            g("reserved"),
            g("sold"),
            g("refunded")
        );
        let _ = writeln!(s, "    x\n}}\n");
    } else {
        let _ = writeln!(s, "    let mut x = {ty}::default();");
        for f in &m.state.fields {
            if let FieldKind::Data { ty: fty } = &f.kind
                && let Some(v) = initial.get(&f.name)
            {
                let _ = writeln!(s, "    x.{} = {};", f.name, enum_lit(fty, v));
            }
        }
        let _ = writeln!(s, "    x\n}}\n");
    }
    s.push_str(
        r#"fn potoca_panic(p: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = p.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = p.downcast_ref::<String>() {
        s.clone()
    } else {
        "panic".into()
    }
}

fn potoca_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn potoca_state_json(m: &BTreeMap<String, String>) -> String {
    let mut parts = Vec::new();
    for (k, v) in m {
        parts.push(format!("\"{}\":\"{}\"", potoca_escape(k), potoca_escape(v)));
    }
    format!("{{{}}}", parts.join(","))
}

"#,
    );
    let _ = writeln!(s, "#[test]");
    let _ = writeln!(s, "fn potoca_harness() {{");
    let _ = writeln!(
        s,
        "    let mut out = std::fs::File::create(std::env::var(\"POTOCA_HARNESS_OUT\").unwrap()).unwrap();"
    );
    for (i, seq) in seqs.iter().enumerate() {
        let _ = writeln!(s, "    {{");
        let _ = writeln!(s, "        let mut x = potoca_init();");
        let _ = writeln!(
            s,
            "        writeln!(out, \"{{{{\\\"seq\\\":{i},\\\"kind\\\":\\\"init\\\",\\\"state\\\":{{}}}}}}\", potoca_state_json(&potoca_state(&x))).unwrap();"
        );
        for call in seq {
            let args = call
                .args
                .iter()
                .enumerate()
                .map(|(k, v)| {
                    let pty = m
                        .procedure(&call.method)
                        .and_then(|p| p.params.get(k))
                        .map(|p| &p.ty);
                    match (pty, v) {
                        (Some(Type::Int { name: Some(n), .. }), Value::Int(0)) if n == "Event" => {
                            "Event::Authorized".into()
                        }
                        (Some(Type::Int { name: Some(n), .. }), Value::Int(1)) if n == "Event" => {
                            "Event::Captured".into()
                        }
                        (Some(Type::Int { name: Some(n), .. }), Value::Int(2)) if n == "Event" => {
                            "Event::Refunded".into()
                        }
                        (Some(Type::Int { .. }), _) => {
                            format!("({} as _)", rust_lit(v))
                        }
                        _ => rust_lit(v),
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
            let invoke = format!("x.{}({args})", call.method);
            let _ = writeln!(s, "        {{");
            let _ = writeln!(
                s,
                "            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {invoke}));"
            );
            let _ = writeln!(s, "            match r {{");
            let _ = writeln!(s, "                Ok(v) => {{");
            let results = m
                .procedure(&call.method)
                .map(|p| p.results.clone())
                .unwrap_or_default();
            if results.iter().any(|t| matches!(t, Type::Error)) {
                let _ = writeln!(
                    s,
                    "                    let ret = match v {{ Ok(()) => \"nil\".to_string(), Err(e) => format!(\"error:{{:?}}\", e) }};"
                );
                let _ = writeln!(
                    s,
                    "                    writeln!(out, \"{{{{\\\"seq\\\":{i},\\\"kind\\\":\\\"call\\\",\\\"ret\\\":[\\\"{{}}\\\"],\\\"state\\\":{{}}}}}}\", potoca_escape(&ret), potoca_state_json(&potoca_state(&x))).unwrap();"
                );
            } else if !results.is_empty() {
                let _ = writeln!(s, "                    let ret = v.to_string();");
                let _ = writeln!(
                    s,
                    "                    writeln!(out, \"{{{{\\\"seq\\\":{i},\\\"kind\\\":\\\"call\\\",\\\"ret\\\":[\\\"{{}}\\\"],\\\"state\\\":{{}}}}}}\", potoca_escape(&ret), potoca_state_json(&potoca_state(&x))).unwrap();"
                );
            } else {
                let _ = writeln!(s, "                    let _ = v;");
                let _ = writeln!(
                    s,
                    "                    writeln!(out, \"{{{{\\\"seq\\\":{i},\\\"kind\\\":\\\"call\\\",\\\"ret\\\":[],\\\"state\\\":{{}}}}}}\", potoca_state_json(&potoca_state(&x))).unwrap();"
                );
            }
            let _ = writeln!(s, "                }}");
            let _ = writeln!(s, "                Err(p) => {{");
            let _ = writeln!(
                s,
                "                    writeln!(out, \"{{{{\\\"seq\\\":{i},\\\"kind\\\":\\\"call\\\",\\\"panic\\\":\\\"{{}}\\\",\\\"state\\\":{{}}}}}}\", potoca_escape(&potoca_panic(p)), potoca_state_json(&potoca_state(&x))).unwrap();"
            );
            let _ = writeln!(s, "                    return;");
            let _ = writeln!(s, "                }}");
            let _ = writeln!(s, "            }}");
            let _ = writeln!(s, "        }}");
        }
        let _ = writeln!(s, "    }}");
    }
    let _ = writeln!(s, "}}");
    s
}

/// Run sequences on a temporary copy of the crate at `crate_dir`.
pub fn run(
    m: &Module,
    crate_dir: &Path,
    initial: &BTreeMap<String, Value>,
    seqs: &[Vec<Call>],
    timeout: Duration,
    profile: &str,
    permission: crate::Permission,
) -> Result<Vec<SequenceRun>, RustError> {
    crate::gate_execution(
        crate_dir,
        permission.allow_exec,
        permission.trust_project_tools,
    )?;
    let before = crate_fingerprint(crate_dir)?;
    let tmp = tempfile::tempdir()?;
    copy_crate(crate_dir, tmp.path())?;
    if m.state.name == "Inventory" {
        let path = tmp.path().join(module_file(&m.package));
        let src = std::fs::read_to_string(&path)?;
        std::fs::write(&path, inject_inventory_helpers(&src))?;
    }
    let test_dir = tmp.path().join("tests");
    std::fs::create_dir_all(&test_dir)?;
    let (crate_name, _) = crate_identity(crate_dir)?;
    std::fs::write(
        test_dir.join("potoca_harness.rs"),
        generate_test(m, &crate_name, initial, seqs),
    )?;
    let cargo = process::which("cargo").ok_or_else(|| {
        RustError::Refused("cargo was not found on PATH (needed to replay Rust code)".into())
    })?;
    let out_file = tmp.path().join("harness.jsonl");
    let mut cmd = process::command(cargo);
    cmd.args(["test", "--offline"]);
    if profile == "release" {
        cmd.arg("--release");
    }
    cmd.args([
        "--test",
        "potoca_harness",
        "--",
        "--exact",
        "potoca_harness",
    ]);
    cmd.env("POTOCA_HARNESS_OUT", &out_file)
        .env("CARGO_TARGET_DIR", tmp.path().join("target"))
        .env("CARGO_TERM_COLOR", "never");
    let out = process::run(cmd, timeout + Duration::from_secs(30), Some(tmp.path()))?;
    if out.timed_out {
        return Err(RustError::Timeout(timeout));
    }
    if !out.success() {
        return Err(RustError::Exec(format!("{}{}", out.stdout, out.stderr)));
    }
    let after = crate_fingerprint(crate_dir)?;
    if before != after {
        return Err(RustError::Refused(
            "the analysed crate changed during replay; Potoca never writes into it".into(),
        ));
    }
    let text = std::fs::read_to_string(&out_file)?;
    let mut runs: Vec<SequenceRun> = (0..seqs.len())
        .map(|_| SequenceRun {
            initial: BTreeMap::new(),
            calls: Vec::new(),
        })
        .collect();
    for line in text.lines() {
        let l: Line = serde_json::from_str(line)
            .map_err(|e| RustError::Protocol(format!("harness output: {e}: {line}")))?;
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
