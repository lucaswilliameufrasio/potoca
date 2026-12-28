//! Everyday Rust: `for` over ranges, `len()`, `Option`, `?`, `checked_*` and
//! `saturating_*`. The compiled program decides what is right.

use super::*;

const LIB: &str = r#"
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum E { Full, Empty, Odd }

#[derive(Default)]
pub struct S { pub n: u8, pub i: i8, pub w: u32, pub out: i64, pub arr: [u8; 4] }

impl S {
    pub fn sum(&mut self) { let mut t = 0; for k in 0..self.arr.len() { t += self.arr[k] as i64; } self.out = t; }
    pub fn incl(&mut self, a: u8, b: u8) { let mut t = 0i64; for k in a..=b { t = (t * 3 + k as i64) % 101; } self.out = t; }
    pub fn excl(&mut self, a: i8, b: i8) { let mut c = 0i64; for _ in a..b { c += 1; if c == 3 { break; } } self.out = c; }
    pub fn nested(&mut self) { let mut c = 0; for x in 0..3u8 { for y in x..3 { if y == 1 { continue; } c += 1; } } self.out = c; }
    pub fn add(&mut self, d: u8) -> Result<(), E> { self.n = self.n.checked_add(d).ok_or(E::Full)?; Ok(()) }
    pub fn take(&mut self, d: u8) -> Result<(), E> {
        let Some(left) = self.n.checked_sub(d) else { return Err(E::Empty) };
        if left % 2 == 1 { return Err(E::Odd); }
        self.n = left; Ok(())
    }
    pub fn mul(&mut self, d: u8) { match self.n.checked_mul(d) { Some(v) => self.n = v, None => self.out = -1 } }
    pub fn sat(&mut self, d: u8) { self.n = self.n.saturating_add(d).saturating_sub(3); self.arr[1] = self.n.saturating_mul(2); }
    pub fn sat_i(&mut self, d: i8) { self.i = self.i.saturating_sub(d); }
    pub fn sat_m(&mut self, d: i8) { self.i = self.i.saturating_mul(d); }
    pub fn sat_a(&mut self, d: i8) { self.i = self.i.saturating_add(d); }
    pub fn opt(&mut self, d: i8) { let o = self.i.checked_add(d); self.out = if o.is_some() { o.unwrap() as i64 } else { 1000 }; let q = self.i.checked_mul(d); if q.is_none() { self.out += 1; } self.w = 3u32.checked_sub(self.w).unwrap_or(9); }
    pub fn find(&mut self, v: u8) { let mut hit = None; for k in 0..4 { if self.arr[k] == v { hit = Some(k as i64); break; } } self.out = hit.unwrap_or(-1); }
}
"#;

const CONTRACT: &str = r#"
version: 1
target: { language: rust, package: ., type: S }
initial: { n: 250, i: 100, arr: [1, 2, 3, 4] }
actions:
  - sum
  - name: incl
    params: { a: { values: [0, 3, 253, 255] }, b: { values: [0, 5, 254, 255] } }
  - name: excl
    params: { a: { values: [-128, 1, 126] }, b: { values: [-127, 1, 127] } }
  - nested
  - name: add
    params: { d: { values: [0, 5, 6, 255] } }
  - name: take
    params: { d: { values: [1, 2, 251] } }
  - name: mul
    params: { d: { values: [0, 1, 2] } }
  - name: sat
    params: { d: { values: [0, 1, 200] } }
  - name: sat_i
    params: { d: { values: [-128, -27, 127] } }
  - name: sat_m
    params: { d: { values: [-128, -1, 2] } }
  - name: sat_a
    params: { d: { values: [-128, 27, 28] } }
  - name: opt
    params: { d: { values: [-128, 27, 28] } }
  - name: find
    params: { v: { values: [1, 4, 9] } }
invariants: [{ name: W, assert: "w <= 9" }]
model: { max_calls: 2 }
checks: { vacuity: false }
"#;

/// Domains with values at the limits of the types, against the compiled code.
#[test]
fn rust_ranges_options_and_bounded_arithmetic_match_the_compiled_program() {
    if !ready_rust() {
        return;
    }
    let dir = rust_project(LIB, CONTRACT);
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec", "--conformance"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
    // Asking for a checked or saturating operation is not an overflow.
    assert_eq!(prop(&rs[0], "NoOverflow")["status"], "BOUNDED_VERIFIED");
    assert_eq!(prop(&rs[0], "Conformance")["status"], "PROPERTY_TESTED");
}

fn contract(action: &str) -> String {
    format!(
        "version: 1\ntarget: {{ language: rust, package: ., type: S }}\nactions:\n  - {action}\nmodel: {{ max_calls: 1 }}\nchecks: {{ vacuity: false }}\n"
    )
}

/// One result for each method, worked out by hand.
#[test]
fn rust_everyday_results_are_exact() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum E { A, B, C }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Only { Full }
#[derive(Default)]
pub struct S { pub out: i64, pub n: u8, pub i: i8, pub arr: [i64; 3] }
impl S {
    pub fn last(&mut self) { for k in 253..=255u8 { self.out += k as i64; } }
    pub fn empty(&mut self) { for _ in 5..=4u8 { self.out = 1; } for _ in 5..5u8 { self.out = 1; } }
    pub fn len(&mut self) { let l = [7u8; 5]; self.out = (self.arr.len() * 10 + l.len()) as i64; }
    pub fn low(&mut self) { self.i = -100; self.i = self.i.saturating_sub(100); self.out = self.i as i64; }
    pub fn high(&mut self) { self.i = -100; self.i = self.i.saturating_mul(-2); self.out = self.i as i64; }
    pub fn none(&mut self) { self.out = match 0u64.checked_sub(1) { Some(_) => 1, None => 2 }; }
    fn unused(&self) {}
    pub fn which(&mut self, k: u8) -> Result<(), E> {
        let e = if k == 0 { E::A } else if k == 1 { E::B } else { E::C };
        let v = 250u8.checked_add(k).ok_or(e)?;
        self.out = v as i64;
        Ok(())
    }
    pub fn single(&mut self, k: u8) -> Result<(), Only> { self.out = 250u8.checked_add(k).ok_or(Only::Full)? as i64; Ok(()) }
    pub fn boom(&mut self) { self.n = 0u8.checked_sub(1).unwrap(); }
    pub fn told(&mut self) { self.n = 0u8.checked_sub(1).expect("no stock"); }
}
"#;
    for (action, want) in [
        ("last", "out == 762"),
        ("empty", "out == 0"),
        ("len", "out == 35"),
        ("low", "out == -128"),
        ("high", "out == 127"),
        ("none", "out == 2"),
    ] {
        let action = format!("{{ name: {action}, ensures: [{{ name: R, assert: \"{want}\" }}] }}");
        let dir = rust_project(lib, &contract(&action));
        let (code, rs) = json_in(dir.path().into(), &["verify", "--exec", "--conformance"]);
        assert_eq!(code, 0, "{action}: {}", rs[0]);
    }
    // The error that `?` returns is the one that was given to ok_or.
    let action = "{ name: which, params: { k: { values: [0, 1, 5, 6] } }, ensures: [{ name: R, assert: \"(result == nil) == (k < 6) && (k == 6 => result == C)\" }] }";
    let dir = rust_project(lib, &contract(action));
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec", "--conformance"]);
    assert_eq!(code, 0, "{}", rs[0]);
    // An error enum with one variant takes no space, and MIR shows it.
    let action = "{ name: single, params: { k: { values: [5, 6] } }, ensures: [{ name: R, assert: \"k == 6 => result == Full\" }] }";
    let dir = rust_project(lib, &contract(action));
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec", "--conformance"]);
    assert_eq!(code, 0, "{}", rs[0]);
    for (action, message) in [("boom", "Option::unwrap()"), ("told", "no stock")] {
        let dir = rust_project(lib, &contract(action));
        let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
        assert_eq!(code, 1, "{action}: {}", rs[0]);
        let p = prop(&rs[0], "NoPanic");
        assert_eq!(p["status"], "VIOLATED");
        assert_eq!(p["replay"]["outcome"], "confirmed", "{p}");
        assert!(p.to_string().contains(message), "{p}");
    }
}

/// What is close to the subset, and outside it, is refused and not guessed.
#[test]
fn rust_neighbours_of_the_subset_are_refused() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum E { A }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum F { G }
impl From<E> for F { fn from(_: E) -> F { F::G } }
#[derive(Default)]
pub struct S { pub out: i64, pub n: u8, pub w: u128, pub arr: [i64; 3] }
impl S {
    pub fn converts(&mut self) -> Result<(), F> { self.n = self.n.checked_add(1).ok_or(E::A)?; Ok(()) }
    pub fn end_moves(&mut self) { let mut r = 0..2; r.end = 3; for _ in r { self.out += 1; } }
    pub fn start_moves(&mut self) { let mut r = 0..2; r.start += 1; for _ in r { self.out += 1; } }
    pub fn reversed(&mut self) { for k in (0..3).rev() { self.out = k; } }
    pub fn stepped(&mut self) { for k in (0..3).step_by(2) { self.out = k; } }
    pub fn elements(&mut self) { for x in self.arr { self.out += x; } }
    pub fn borrowed(&mut self) { for x in self.arr.iter() { self.out += x; } }
    pub fn taken(&mut self) { let mut o = Some(1i64); let t = o.take(); self.out = t.unwrap_or(5) + o.unwrap_or(7); }
    pub fn inside(&mut self) { let mut o = Some(1i64); if let Some(v) = o.as_mut() { *v = 9; } self.out = o.unwrap_or(0); }
    pub fn by_ref(&mut self) { let mut o = Some(1i64); if let Some(ref mut v) = o { *v = 9; } self.out = o.unwrap_or(0); }
    pub fn through(&mut self) { let mut o = Some(1i64); let r = &mut o; *r = None; self.out = o.unwrap_or(0); }
    pub fn mapped(&mut self) { self.out = Some(1i64).map(|v| v + 1).unwrap_or(0); }
    pub fn wide(&mut self) { self.w = self.w.saturating_sub(1); }
}
"#;
    for action in [
        "converts",
        "end_moves",
        "start_moves",
        "reversed",
        "stepped",
        "elements",
        "borrowed",
        "taken",
        "inside",
        "by_ref",
        "through",
        "mapped",
        "wide",
    ] {
        let dir = rust_project(lib, &contract(action));
        let (code, rs) = json_in(dir.path().into(), &["verify"]);
        assert_eq!(rs[0]["status"], "UNSUPPORTED", "{action}: {}", rs[0]);
        assert_eq!(code, 2);
    }
}

/// A crate may have its own types and traits with the names of the standard
/// library.
#[test]
fn rust_own_range_and_option_are_not_the_standard_ones() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
pub mod ops { pub struct Range { pub start: i64, pub end: i64 }
  impl Iterator for Range { type Item = i64; fn next(&mut self) -> Option<i64> { if self.start < self.end { self.start += 2; Some(9) } else { None } } } }
pub trait Bounded { fn saturating_add(self, o: i64) -> i64; }
pub struct W(pub i64);
impl Bounded for W { fn saturating_add(self, _: i64) -> i64 { 42 } }
#[derive(Default)]
pub struct S { pub out: i64 }
impl S {
    pub fn own_range(&mut self) { for k in (ops::Range { start: 0, end: 3 }) { self.out += k; } }
    pub fn own_method(&mut self) { self.out = W(1).saturating_add(1); }
}
"#;
    for action in ["own_range", "own_method"] {
        let dir = rust_project(lib, &contract(action));
        let (_, rs) = json_in(dir.path().into(), &["verify"]);
        assert_eq!(rs[0]["status"], "UNSUPPORTED", "{action}: {}", rs[0]);
    }
}

/// At the limits of 32 and 64 bits the interpreter follows the compiled
/// program, and TLC, which cannot hold such numbers, gives no verdict.
#[test]
fn rust_bounded_arithmetic_is_exact_at_the_limits_of_wide_types() {
    if !ready_rust() {
        return;
    }
    for (ty, limits) in [
        ("u32", "0, 1, 2, 65536, 2147483648, 4294967295"),
        (
            "i32",
            "-2147483648, -2147483647, -65536, -1, 0, 1, 2, 65536, 2147483647",
        ),
        (
            "u64",
            "0, 1, 2, 4294967296, 9223372036854775808, 18446744073709551615",
        ),
        (
            "i64",
            "-9223372036854775808, -4294967296, -1, 0, 1, 2, 4294967296, 9223372036854775807",
        ),
    ] {
        let mut lib = "#[derive(Default)]\npub struct S { pub n: TY, pub none: bool }\nimpl S {\n"
            .to_string();
        let mut actions = String::new();
        for op in ["add", "sub", "mul"] {
            lib += &format!(
                "    pub fn c_{op}(&mut self, a: TY, b: TY) {{ let r = a.checked_{op}(b); self.none = r.is_none(); self.n = r.unwrap_or(7); }}\n    pub fn s_{op}(&mut self, a: TY, b: TY) {{ self.n = a.saturating_{op}(b); }}\n    pub fn p_{op}(&mut self, a: TY, b: TY) {{ self.n = a {} b; }}\n",
                match op {
                    "add" => "+",
                    "sub" => "-",
                    _ => "*",
                },
            );
            for kind in ["c", "s", "p"] {
                actions += &format!(
                    "  - {{ name: {kind}_{op}, params: {{ a: {{ values: [LIMITS] }}, b: {{ values: [LIMITS] }} }} }}\n"
                );
            }
        }
        lib += "}\n";
        let contract = format!("version: 1\ntarget: {{ language: rust, package: ., type: S }}\nactions:\n{actions}model: {{ max_calls: 3 }}\nchecks: {{ vacuity: false }}\n").replace("LIMITS", limits);
        let dir = rust_project(&lib.replace("TY", ty), &contract);
        let config = "version = 1\n[execution]\nconformance_samples = 400\n";
        std::fs::write(dir.path().join("potoca.toml"), config).unwrap();
        let (_, rs) = json_in(dir.path().into(), &["verify", "--exec", "--conformance"]);
        let p = prop(&rs[0], "Conformance");
        assert_eq!(p["status"], "PROPERTY_TESTED", "{ty}: {p}");
        assert_eq!(rs[0]["status"], "INCONCLUSIVE", "{ty}: {}", rs[0]);
    }
}

/// Numbers that TLC can hold do get a verdict in the wide types.
#[test]
fn rust_bounded_arithmetic_on_wide_types_gets_a_verdict() {
    if !ready_rust() {
        return;
    }
    for ty in ["u32", "i32", "u64", "i64", "usize"] {
        let lib = "#[derive(Default)]\npub struct S { pub n: TY, pub none: bool }\nimpl S {\n    pub fn go(&mut self, a: TY, b: TY) { let r = a.checked_sub(b); self.none = r.is_none(); self.n = a.saturating_mul(b).saturating_add(3).saturating_sub(b); if let Some(v) = r.unwrap_or(1).checked_mul(2) { self.n = self.n.checked_add(v).unwrap(); } }\n}\n";
        let action = format!(
            "{{ name: go, params: {{ a: {{ values: [0, 1, 5] }}, b: {{ values: [0, 2, 5] }} }}, ensures: [{{ name: R, assert: \"none == ({})\" }}] }}",
            if ty.starts_with('i') {
                "false"
            } else {
                "a < b"
            }
        );
        let dir = rust_project(&lib.replace("TY", ty), &contract(&action));
        let (code, rs) = json_in(dir.path().into(), &["verify", "--exec", "--conformance"]);
        assert_eq!(code, 0, "{ty}: {}", rs[0]);
    }
}

/// The result is not used, so nothing else would stop the checker.
#[test]
fn rust_overflow_that_nothing_uses_is_not_a_pass() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#![allow(arithmetic_overflow)]
#[derive(Default)]
pub struct S { pub out: i64 }
impl S {
    pub fn plain_i(&mut self) { let b = i64::MAX; let d = b * 2; self.out = 2; let _ = d; }
    pub fn plain_u(&mut self) { let b = u64::MAX; let d = b * 2; self.out = 2; let _ = d; }
    pub fn checked(&mut self) { let b = i64::MAX; self.out = if b.checked_add(1).is_none() { 1 } else { 2 }; }
    pub fn product(&mut self) { self.out = if u64::MAX.checked_mul(3).is_none() { 1 } else { 2 }; }
    pub fn narrow(&mut self) { self.out = if 4_000_000_000u32.checked_mul(4_000_000_000).is_none() { 1 } else { 2 }; }
}
"#;
    for action in ["plain_i", "plain_u", "checked", "product", "narrow"] {
        let action =
            format!("{{ name: {action}, ensures: [{{ name: R, assert: \"out == 2\" }}] }}");
        let dir = rust_project(lib, &contract(&action));
        let (code, rs) = json_in(dir.path().into(), &["verify"]);
        assert_ne!(code, 0, "{action}: {}", rs[0]);
        assert_ne!(rs[0]["status"], "BOUNDED_VERIFIED", "{action}");
    }
}

/// A loop assigns the reference after the code that uses it, so the first
/// target is not the only one.
#[test]
fn rust_reference_reassigned_in_a_loop_is_refused() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum E { A }
const ONE: i64 = 1;
const TWO: i64 = 2;
#[derive(Default)]
pub struct S { pub out: i64, pub x: i64, pub y: i64 }
impl S {
    pub fn option(&mut self) { let a = Some(1i64); let b: Option<i64> = None; let mut r = &a; for _ in 0..2 { self.out = if r.is_some() { 1 } else { 2 }; r = &b; } }
    pub fn result(&mut self) { let a: Result<i64, E> = Ok(1); let b: Result<i64, E> = Err(E::A); let mut r = &a; for _ in 0..2 { self.out = if r.is_ok() { 1 } else { 2 }; r = &b; } }
    pub fn matched(&mut self) { let a = Some(1i64); let b = Some(2i64); let mut r = &a; for _ in 0..2 { if let Some(v) = r { self.out = *v; } r = &b; } }
    pub fn copied(&mut self) { let a = Some(1i64); let b = Some(2i64); let mut r = &a; for _ in 0..2 { let o = *r; self.out = o.unwrap_or(0); r = &b; } }
    pub fn int(&mut self) { let a = 1i64; let b = 2i64; let mut r = &a; for _ in 0..2 { self.out = *r; r = &b; } }
    pub fn constant(&mut self) { let mut r = &ONE; for _ in 0..2 { self.out = *r; r = &TWO; } }
    pub fn field(&mut self) { self.x = 1; self.y = 2; let mut o = 0; let mut r = &self.x; for _ in 0..2 { o = *r; r = &self.y; } self.out = o; }
}
"#;
    for action in [
        "option", "result", "matched", "copied", "int", "constant", "field",
    ] {
        let dir = rust_project(lib, &contract(action));
        let (code, rs) = json_in(dir.path().into(), &["verify"]);
        assert_eq!(rs[0]["status"], "UNSUPPORTED", "{action}: {}", rs[0]);
        assert_eq!(code, 2);
    }
    // One target for each reference stays supported, also in a loop.
    let lib = "#[derive(Default)]\npub struct S { pub out: i64 }\nimpl S {\n    pub fn go(&mut self) { let a = Some(1i64); let r = &a; for _ in 0..2 { if r.is_some() { self.out += 1; } } }\n}\n";
    let action = "{ name: go, ensures: [{ name: R, assert: \"out == 2\" }] }";
    let dir = rust_project(lib, &contract(action));
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec", "--conformance"]);
    assert_eq!(code, 0, "{}", rs[0]);
}
