//! Execute call sequences on a temporary copy of the Rust crate.
//!
//! The analysed tree is never written. The copy receives generated helpers so
//! the harness can set private fields and mutex state, then `cargo test` runs
//! there. Replay needs `--exec`; this module refuses to run without it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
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
        | Value::Keys(_)
        | Value::Time(_)
        | Value::Duration(_) => {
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
        | Type::Keys { .. }
        | Type::Time
        | Type::Duration => None,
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
        | Value::Keys(_)
        | Value::Time(_)
        | Value::Duration(_) => {
            unreachable!("the Rust subset does not produce this IR value")
        }
    }
}

fn crate_root_package(package: &str) -> bool {
    let p = package.trim().trim_start_matches("./");
    p.is_empty() || p == "."
}

fn confined_source(root: &Path, rel: &str) -> Result<PathBuf, RustError> {
    let rel_path = Path::new(rel);
    if rel_path.is_absolute()
        || rel_path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(RustError::Refused(format!(
            "harness source path {rel} is outside the temporary copy"
        )));
    }
    let candidate = root.join(rel_path);
    let root = root
        .canonicalize()
        .map_err(|e| RustError::Refused(format!("temporary copy: {e}")))?;
    let canon = candidate.canonicalize().map_err(|_| {
        RustError::Refused(format!(
            "harness source {rel} was not found in the temporary copy"
        ))
    })?;
    if !canon.starts_with(&root) || !canon.is_file() {
        return Err(RustError::Refused(format!(
            "harness source path {rel} is outside the temporary copy"
        )));
    }
    Ok(canon)
}

fn write_replay_bin(dir: &Path, harness_path: &str) -> Result<(), RustError> {
    let bin_dir = dir.join("src/bin");
    std::fs::create_dir_all(&bin_dir)?;
    let body = format!("fn main() {{\n    {harness_path}::potoca_harness::run();\n}}\n");
    std::fs::write(bin_dir.join("potoca_replay.rs"), body)?;
    Ok(())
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

fn snapshot_read(m: &Module, name: &str, expr: &str) -> String {
    match field_ty(m, name).and_then(enum_name) {
        Some(enum_ty) => format!("potoca_from_{enum_ty}(&{expr})"),
        None => expr.to_string(),
    }
}

fn enum_name(ty: &Type) -> Option<&str> {
    match ty {
        Type::Int {
            name: Some(name), ..
        } => Some(name),
        _ => None,
    }
}

fn variant_name(constant: &str, enum_name: &str) -> Option<String> {
    if constant.starts_with("default::") {
        return None;
    }
    if let Some(rest) = constant.strip_prefix(&format!("{enum_name}::")) {
        return Some(rest.to_string());
    }
    if constant.contains("::") {
        return None;
    }
    Some(constant.to_string())
}

fn enum_variants(m: &Module, name: &str) -> Vec<(String, i128)> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for c in &m.constants {
        if enum_name(&c.ty) != Some(name) {
            continue;
        }
        let Some(variant) = variant_name(&c.name, name) else {
            continue;
        };
        if let Value::Int(v) = c.value
            && seen.insert(variant.clone())
        {
            out.push((variant, v));
        }
    }
    out
}

fn used_enums(m: &Module) -> Vec<String> {
    let mut names = BTreeSet::new();
    for f in &m.state.fields {
        if let FieldKind::Data { ty } = &f.kind
            && let Some(name) = enum_name(ty)
        {
            names.insert(name.to_string());
        }
    }
    for p in &m.procedures {
        for param in &p.params {
            if let Some(name) = enum_name(&param.ty) {
                names.insert(name.to_string());
            }
        }
    }
    names.into_iter().collect()
}

fn enum_lit(fty: &Type, v: &Value) -> String {
    match (enum_name(fty), v) {
        (Some(name), Value::Int(i)) => format!("super::potoca_to_{name}({i})"),
        _ => rust_lit(v),
    }
}

fn module_helpers(m: &Module, types: &BTreeMap<String, String>) -> Result<String, RustError> {
    let mut s = String::new();
    for name in used_enums(m) {
        let variants = enum_variants(m, &name);
        if variants.is_empty() {
            return Err(RustError::Refused(format!(
                "replay needs the variants of enum {name}"
            )));
        }
        let rust_ty = enum_rust_path(m, types, &name)?;
        let _ = writeln!(s, "fn potoca_to_{name}(v: i64) -> {rust_ty} {{");
        let _ = writeln!(s, "    match v {{");
        for (variant, discr) in &variants {
            let _ = writeln!(s, "        {discr} => {rust_ty}::{variant},");
        }
        let _ = writeln!(
            s,
            "        other => panic!(\"unknown {name} discriminant {{other}}\"),"
        );
        let _ = writeln!(s, "    }}");
        let _ = writeln!(s, "}}\n");
        let _ = writeln!(s, "fn potoca_from_{name}(v: &{rust_ty}) -> i64 {{");
        let _ = writeln!(s, "    match v {{");
        for (variant, discr) in &variants {
            let _ = writeln!(s, "        {rust_ty}::{variant} => {discr},");
        }
        let _ = writeln!(s, "    }}");
        let _ = writeln!(s, "}}\n");
    }
    let mut seen = BTreeSet::new();
    for proc in &m.procedures {
        let Some((err, variants)) = error_info(m, &proc.name) else {
            continue;
        };
        if !seen.insert(err.clone()) {
            continue;
        }
        if variants.is_empty() {
            return Err(RustError::Refused(format!(
                "replay needs the variants of error enum {err}"
            )));
        }
        let _ = writeln!(s, "fn potoca_err_{err}(e: {err}) -> String {{");
        let _ = writeln!(s, "    match e {{");
        for variant in &variants {
            let _ = writeln!(
                s,
                "        {err}::{variant} => \"error:{variant}\".to_string(),"
            );
        }
        let _ = writeln!(s, "    }}");
        let _ = writeln!(s, "}}\n");
    }
    Ok(s)
}

struct Layout {
    mutex: Option<String>,
    inner: Vec<String>,
    outer: Vec<String>,
}

fn layout_of(m: &Module) -> Result<Layout, RustError> {
    let mutex = m.state.fields.iter().find_map(|f| match f.kind {
        FieldKind::Mutex => Some(f.name.clone()),
        _ => None,
    });
    let Some(mutex) = mutex else {
        let outer = m
            .state
            .fields
            .iter()
            .filter(|f| matches!(f.kind, FieldKind::Data { .. }))
            .map(|f| f.name.clone())
            .collect();
        return Ok(Layout {
            mutex: None,
            inner: vec![],
            outer,
        });
    };
    let note = m
        .diagnostics
        .iter()
        .find(|d| d.code == "rust.layout")
        .ok_or_else(|| {
            RustError::Refused(
                "replay needs the mutex field layout, and extraction did not record it".into(),
            )
        })?;
    let mut inner = Vec::new();
    let mut outer = Vec::new();
    for part in note.message.split(';') {
        if let Some(list) = part.strip_prefix("inner=") {
            inner = split_names(list);
        } else if let Some(list) = part.strip_prefix("outer=") {
            outer = split_names(list);
        }
    }
    Ok(Layout {
        mutex: Some(mutex),
        inner,
        outer,
    })
}

fn split_names(list: &str) -> Vec<String> {
    list.split(',')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn field_ty<'a>(m: &'a Module, name: &str) -> Option<&'a Type> {
    m.state.fields.iter().find_map(|f| match &f.kind {
        FieldKind::Data { ty } if f.name == name => Some(ty),
        _ => None,
    })
}

fn declared_types(m: &Module) -> Result<BTreeMap<String, String>, RustError> {
    let note = m
        .diagnostics
        .iter()
        .find(|d| d.code == "rust.types")
        .ok_or_else(|| {
            RustError::Refused(
                "replay needs the declared Rust type of every field, parameter and result, and extraction did not record it"
                    .into(),
            )
        })?;
    let mut out = BTreeMap::new();
    for part in note.message.split('\n') {
        if part.is_empty() {
            continue;
        }
        let Some((key, ty)) = part.split_once('=') else {
            return Err(RustError::Refused(format!(
                "declared type record is not `name=type`: {part}"
            )));
        };
        if key.is_empty() || ty.is_empty() {
            return Err(RustError::Refused(format!(
                "declared type record is incomplete: {part}"
            )));
        }
        out.insert(key.to_string(), ty.to_string());
    }
    Ok(out)
}

fn declared_ty<'a>(types: &'a BTreeMap<String, String>, key: &str) -> Result<&'a str, RustError> {
    types.get(key).map(String::as_str).ok_or_else(|| {
        RustError::Refused(format!(
            "replay needs the declared Rust type of {key}, and extraction did not record it"
        ))
    })
}

/// The harness type is the compiler spelling recorded at extraction.
/// Enums use that spelling too, because the IR name is only an identifier
/// and two enums can share a short name.
fn harness_ty(
    types: &BTreeMap<String, String>,
    key: &str,
    _ty: &Type,
) -> Result<String, RustError> {
    Ok(declared_ty(types, key)?.to_string())
}

fn enum_rust_path(
    m: &Module,
    types: &BTreeMap<String, String>,
    name: &str,
) -> Result<String, RustError> {
    for field in &m.state.fields {
        if let FieldKind::Data { ty } = &field.kind
            && enum_name(ty) == Some(name)
        {
            return Ok(declared_ty(types, &format!("field.{}", field.name))?.to_string());
        }
        if let FieldKind::Data {
            ty: Type::Array { elem, .. },
        } = &field.kind
            && enum_name(elem) == Some(name)
        {
            let declared = declared_ty(types, &format!("field.{}", field.name))?;
            if let Some(inner) = declared
                .strip_prefix('[')
                .and_then(|s| s.split_once(';'))
                .map(|(elem, _)| elem.trim().to_string())
            {
                return Ok(inner);
            }
        }
    }
    for proc in &m.procedures {
        for (i, param) in proc.params.iter().enumerate() {
            if enum_name(&param.ty) == Some(name) {
                return Ok(declared_ty(types, &format!("param.{}.{i}", proc.name))?.to_string());
            }
        }
        for result in &proc.results {
            if enum_name(result) == Some(name) {
                return Ok(declared_ty(types, &format!("result.{}", proc.name))?.to_string());
            }
        }
    }
    Err(RustError::Refused(format!(
        "replay needs the declared Rust type of enum {name}, and extraction did not record it"
    )))
}

fn inject_helpers(
    src: &str,
    m: &Module,
    layout: &Layout,
    types: &BTreeMap<String, String>,
) -> Result<String, RustError> {
    let ty = &m.state.name;
    let mut helper = String::new();
    let data: Vec<String> = layout
        .inner
        .iter()
        .chain(layout.outer.iter())
        .cloned()
        .collect();
    let args = data
        .iter()
        .map(|name| {
            let ty = field_ty(m, name)
                .ok_or_else(|| RustError::Refused(format!("state field {name} has no type")))?;
            Ok(format!(
                "{name}: {}",
                harness_ty(types, &format!("field.{name}"), ty)?
            ))
        })
        .collect::<Result<Vec<_>, RustError>>()?
        .join(", ");
    let _ = writeln!(helper, "\nimpl {ty} {{");
    let _ = writeln!(helper, "    fn potoca_restore(&mut self, {args}) {{");
    if let Some(mutex) = &layout.mutex {
        let _ = writeln!(
            helper,
            "        let mut potoca_guard = self.{mutex}.lock().unwrap_or_else(|e| e.into_inner());"
        );
        for name in &layout.inner {
            let assign = match field_ty(m, name) {
                Some(fty) if enum_name(fty).is_some() => {
                    format!("potoca_guard.{name} = {name};")
                }
                _ => format!("potoca_guard.{name} = {name};"),
            };
            let _ = writeln!(helper, "        {assign}");
        }
        let _ = writeln!(helper, "        drop(potoca_guard);");
        for name in &layout.outer {
            let _ = writeln!(helper, "        self.{name} = {name};");
        }
    } else {
        for name in &layout.outer {
            let _ = writeln!(helper, "        self.{name} = {name};");
        }
    }
    let _ = writeln!(helper, "    }}");
    let snap_ty = data
        .iter()
        .map(|name| {
            let ty = field_ty(m, name).expect("field");
            if enum_name(ty).is_some() {
                "i64".into()
            } else {
                harness_ty(types, &format!("field.{name}"), ty).expect("declared field type")
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let _ = writeln!(helper, "    fn potoca_snapshot(&self) -> ({snap_ty}) {{");
    if let Some(mutex) = &layout.mutex {
        let _ = writeln!(
            helper,
            "        let potoca_guard = self.{mutex}.lock().unwrap_or_else(|e| e.into_inner());"
        );
        let reads = layout
            .inner
            .iter()
            .map(|n| snapshot_read(m, n, &format!("potoca_guard.{n}")))
            .chain(
                layout
                    .outer
                    .iter()
                    .map(|n| snapshot_read(m, n, &format!("self.{n}"))),
            )
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(helper, "        ({reads})");
    } else {
        let reads = layout
            .outer
            .iter()
            .map(|n| snapshot_read(m, n, &format!("self.{n}")))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(helper, "        ({reads})");
    }
    let _ = writeln!(helper, "    }}");
    let _ = writeln!(helper, "}}\n");
    let mut out = src.to_string();
    out.push_str(&helper);
    Ok(out)
}

fn error_info(m: &Module, method: &str) -> Option<(String, Vec<String>)> {
    m.diagnostics.iter().find_map(|d| {
        if d.code != "rust.error" || d.procedure.as_deref() != Some(method) {
            return None;
        }
        let rest = d.message.split_once('=')?.1;
        let (name, variants) = rest.split_once('=').unwrap_or((rest, ""));
        let variants = variants
            .split(',')
            .filter(|v| !v.is_empty())
            .map(str::to_string)
            .collect();
        Some((name.to_string(), variants))
    })
}

fn error_enum(m: &Module, method: &str) -> Option<String> {
    error_info(m, method).map(|(name, _)| name)
}

fn generate_test(
    m: &Module,
    crate_name: &str,
    initial: &BTreeMap<String, Value>,
    seqs: &[Vec<Call>],
    layout: &Layout,
    types: &BTreeMap<String, String>,
) -> Result<String, RustError> {
    let mut s = String::new();
    let ty = &m.state.name;
    let _ = crate_name;
    let _ = writeln!(s, "\n// Code generated by potoca; DO NOT EDIT.");
    let _ = writeln!(s, "#[allow(warnings)]");
    let _ = writeln!(s, "pub mod potoca_harness {{");
    let _ = writeln!(s, "    use super::{ty};");
    let _ = writeln!(s, "    use std::collections::BTreeMap;");
    let _ = writeln!(s, "    use std::io::Write;\n");
    let data: Vec<String> = layout
        .inner
        .iter()
        .chain(layout.outer.iter())
        .cloned()
        .collect();
    let _ = writeln!(
        s,
        "fn potoca_state(potoca_self: &{ty}) -> BTreeMap<String, String> {{\n    let mut potoca_fields = BTreeMap::new();"
    );
    let binds = (0..data.len())
        .map(|i| format!("potoca_f{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let _ = writeln!(s, "    let ({binds}) = potoca_self.potoca_snapshot();");
    for (i, name) in data.iter().enumerate() {
        let bind = format!("potoca_f{i}");
        let fty = field_ty(m, name)
            .ok_or_else(|| RustError::Refused(format!("state field {name} has no type")))?;
        let expr = match fty {
            Type::Array { .. } => format!("format!(\"{{:?}}\", {bind})"),
            _ => format!("{bind}.to_string()"),
        };
        let _ = writeln!(s, "    potoca_fields.insert(\"{name}\".into(), {expr});");
    }
    let _ = writeln!(s, "    potoca_fields\n}}\n");
    let _ = writeln!(s, "fn potoca_init() -> {ty} {{");
    let _ = writeln!(s, "    let mut x = {ty}::default();");
    let args = data
        .iter()
        .map(|name| {
            let fty = field_ty(m, name).expect("field");
            let value = initial.get(name);
            match (fty, value) {
                (_, Some(v)) => enum_lit(fty, v),
                (Type::Bool, None) => "false".into(),
                (Type::Array { len, .. }, None) => format!("[0; {len}]"),
                _ => "0".into(),
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let _ = writeln!(s, "    x.potoca_restore({args});");
    let _ = writeln!(s, "    x\n}}\n");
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
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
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
    let _ = writeln!(s, "pub fn run() {{");
    let _ = writeln!(
        s,
        "    let mut out = std::fs::File::create(std::env::var(\"POTOCA_HARNESS_OUT\").unwrap()).unwrap();"
    );
    for (i, seq) in seqs.iter().enumerate() {
        let _ = writeln!(s, "    'seq{i}: {{");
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
                        (Some(fty), _) if enum_name(fty).is_some() => Ok(enum_lit(fty, v)),
                        (Some(Type::Int { .. }), _) => {
                            let declared =
                                declared_ty(types, &format!("param.{}.{k}", call.method))?;
                            Ok(format!("({} as {declared})", rust_lit(v)))
                        }
                        _ => Ok(rust_lit(v)),
                    }
                })
                .collect::<Result<Vec<_>, RustError>>()?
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
                let err = error_enum(m, &call.method).ok_or_else(|| {
                    RustError::Refused(format!(
                        "replay of {} needs the error enum name",
                        call.method
                    ))
                })?;
                let _ = writeln!(s, "                    let ret = match v {{");
                let _ = writeln!(s, "                        Ok(()) => \"nil\".to_string(),");
                let _ = writeln!(
                    s,
                    "                        Err(e) => super::potoca_err_{err}(e),"
                );
                let _ = writeln!(s, "                    }};");
                let _ = writeln!(
                    s,
                    "                    writeln!(out, \"{{{{\\\"seq\\\":{i},\\\"kind\\\":\\\"call\\\",\\\"ret\\\":[\\\"{{}}\\\"],\\\"state\\\":{{}}}}}}\", potoca_escape(&ret), potoca_state_json(&potoca_state(&x))).unwrap();"
                );
            } else if !results.is_empty() {
                let declared = declared_ty(types, &format!("result.{}", call.method))?;
                let _ = writeln!(s, "                    let ret: {declared} = v;");
                let _ = writeln!(s, "                    let ret = ret.to_string();");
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
            let _ = writeln!(s, "                    break 'seq{i};");
            let _ = writeln!(s, "                }}");
            let _ = writeln!(s, "            }}");
            let _ = writeln!(s, "        }}");
        }
        let _ = writeln!(s, "    }}");
    }
    let _ = writeln!(s, "}}");
    let _ = writeln!(s, "}}");
    Ok(s)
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
    if !permission.allow_exec {
        return Err(RustError::Refused(
            "replay executes the analysed crate; pass --exec".into(),
        ));
    }
    crate::gate_execution(
        crate_dir,
        permission.allow_exec,
        permission.trust_project_tools,
    )?;
    let layout = layout_of(m)?;
    let before = crate_fingerprint(crate_dir)?;
    let tmp = tempfile::tempdir()?;
    copy_crate(crate_dir, tmp.path())?;
    let path = confined_source(tmp.path(), &m.state.span.file)
        .or_else(|_| confined_source(tmp.path(), &module_file(&m.package)))?;
    let src = std::fs::read_to_string(&path)?;
    let types = declared_types(m)?;
    let mut injected = inject_helpers(&src, m, &layout, &types)?;
    injected.push_str(&module_helpers(m, &types)?);
    let (crate_name, _) = crate_identity(crate_dir)?;
    injected.push_str(&generate_test(
        m,
        &crate_name,
        initial,
        seqs,
        &layout,
        &types,
    )?);
    std::fs::write(&path, injected)?;
    let cargo = process::which("cargo").ok_or_else(|| {
        RustError::Refused("cargo was not found on PATH (needed to replay Rust code)".into())
    })?;
    let out_file = tmp.path().join("harness.jsonl");
    let mut cmd = process::command(cargo);
    let mut test_name = rust_mod_path(&m.package);
    if !test_name.is_empty() {
        test_name.push_str("::");
    }
    test_name.push_str("potoca_harness::potoca_harness");
    let _ = test_name;
    let mut harness_path = crate_name.clone();
    let module = rust_mod_path(&m.package);
    if !module.is_empty() {
        harness_path.push_str("::");
        harness_path.push_str(&module);
    }
    write_replay_bin(tmp.path(), &harness_path)?;
    cmd.args(["run", "--offline", "--quiet", "--bin", "potoca_replay"]);
    if profile == "release" {
        cmd.arg("--release");
    }
    let manifest = std::fs::read_to_string(crate_dir.join("Cargo.toml"))?;
    let table: toml::Table =
        toml::from_str(&manifest).map_err(|e| RustError::Refused(format!("Cargo.toml: {e}")))?;
    let (overflow, debug) = crate::resolve_effective_flags(crate_dir, &table, profile)?;
    let profile_key = if profile == "release" {
        "RELEASE"
    } else {
        "DEV"
    };
    let rustflags = crate::flags::resolved_rustflags(crate_dir)?;
    cmd.env("POTOCA_HARNESS_OUT", &out_file)
        .env("CARGO_TARGET_DIR", tmp.path().join("target"))
        .env("CARGO_TERM_COLOR", "never")
        .env("CARGO_ENCODED_RUSTFLAGS", crate::flags::encoded(&rustflags))
        .env(
            format!("CARGO_PROFILE_{profile_key}_OVERFLOW_CHECKS"),
            if overflow { "true" } else { "false" },
        )
        .env(
            format!("CARGO_PROFILE_{profile_key}_DEBUG_ASSERTIONS"),
            if debug { "true" } else { "false" },
        );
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
    let mut saw_init = vec![false; seqs.len()];
    for line in text.lines() {
        let l: Line = serde_json::from_str(line)
            .map_err(|e| RustError::Protocol(format!("harness output: {e}: {line}")))?;
        let Some(r) = runs.get_mut(l.seq) else {
            continue;
        };
        if l.kind == "init" {
            r.initial = l.obs.state;
            saw_init[l.seq] = true;
        } else {
            r.calls.push(l.obs);
        }
    }
    if saw_init.iter().any(|seen| !seen) {
        return Err(RustError::Protocol(
            "the harness did not record every sequence".into(),
        ));
    }
    Ok(runs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use potoca_ir::{Module, Span, StateType};

    #[test]
    fn replay_refuses_to_run_without_exec() {
        let module = Module {
            protocol_version: potoca_ir::PROTOCOL_VERSION,
            language: "rust".into(),
            package: ".".into(),
            package_name: String::new(),
            package_dir: String::new(),
            source_hash: "sha256:0".into(),
            state: StateType {
                name: "Cell".into(),
                fields: vec![],
                span: Span {
                    file: "src/lib.rs".into(),
                    line: 1,
                    column: 1,
                    call: 0,
                },
            },
            procedures: vec![],
            constants: vec![],
            errors: vec![],
            diagnostics: vec![],
        };
        let dir = tempfile::tempdir().unwrap();
        let err = run(
            &module,
            dir.path(),
            &BTreeMap::new(),
            &[],
            Duration::from_secs(1),
            "debug",
            crate::Permission {
                allow_exec: false,
                trust_project_tools: false,
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("--exec"), "{err}");
    }
}
