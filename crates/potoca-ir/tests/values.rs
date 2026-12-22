//! The interpreter on strings, structs and wrapped errors. The fixtures come
//! from `examples/subset/values/semantics` (see `regen-fixtures.sh`).

use std::collections::BTreeMap;

use potoca_ir::interp::{self, Outcome, State};
use potoca_ir::{ERROR_CHAIN, Module, Value, error_is};

fn module(json: &str) -> Module {
    let m: Module = serde_json::from_str(json).unwrap();
    m.validate().unwrap();
    m
}

fn board() -> Module {
    module(include_str!("fixtures/values.ir.json"))
}

fn returned(m: &Module, st: &mut State, name: &str, args: &[Value]) -> Vec<Value> {
    match interp::call(m, st, name, args, 10_000).unwrap() {
        Outcome::Returned(v) => v,
        other => panic!("did not return: {other:?}"),
    }
}

fn point(x: i128, y: i128) -> Value {
    Value::Struct(BTreeMap::from([
        ("X".to_string(), Value::Int(x)),
        ("Y".to_string(), Value::Int(y)),
    ]))
}

#[test]
fn changing_a_copy_does_not_change_the_original() {
    let m = board();
    let mut st = State::zero(&m);
    let before = st.clone();
    let r = returned(&m, &mut st, "Move", &[Value::Int(1)]);
    assert_eq!(st, before);
    let Value::Struct(moved) = &r[0] else {
        panic!("{}", r[0])
    };
    assert_eq!(moved["At"], point(1, 0));
    assert_eq!(r[1], Value::Bool(false));
    // Without a change the copy equals the original.
    let r = returned(&m, &mut st, "Move", &[Value::Int(0)]);
    assert_eq!(r[1], Value::Bool(true));
    assert_eq!(returned(&m, &mut st, "ByValue", &[]), [Value::Int(1)]);
    assert_eq!(st, before);
}

#[test]
fn swapping_structs_reads_both_before_writing() {
    let m = board();
    let mut st = State::zero(&m);
    returned(&m, &mut st, "Rename", &[Value::String("é".into())]);
    let (a, b) = (st.fields["Shape"].clone(), st.fields["Other"].clone());
    assert_ne!(a, b);
    returned(&m, &mut st, "Swap", &[]);
    assert_eq!((&st.fields["Shape"], &st.fields["Other"]), (&b, &a));
}

#[test]
fn nested_places_are_bounds_checked() {
    let m = board();
    let mut st = State::zero(&m);
    let o = interp::call(&m, &mut st, "Put", &[point(1, 2), Value::Int(2)], 10_000).unwrap();
    assert!(matches!(o, Outcome::Panicked { .. }), "{o:?}");
    returned(&m, &mut st, "Put", &[point(1, 2), Value::Int(1)]);
    assert!(st.fields["Other"].to_string().contains("{X: 2, Y: 1}"));
}

#[test]
fn errors_is_walks_the_chain() {
    let m = module(include_str!("fixtures/errors.ir.json"));
    // (is ErrA, is ErrB, is nil)
    for (n, want) in [
        (0, [false, false, true]),
        (1, [true, false, false]),
        (2, [false, true, false]),
        (3, [true, false, false]),
        (4, [false, false, false]),
    ] {
        let mut st = State::zero(&m);
        let r = returned(&m, &mut st, "Fail", &[Value::Int(n)]);
        assert_eq!(r[..3], want.map(Value::Bool), "Fail({n})");
        assert_eq!(st.fields["Wrong"], Value::Bool(false));
    }
    let r = returned(&m, &mut State::zero(&m), "WrapNil", &[]);
    assert_ne!(r[0], Value::Error(None));
}

#[test]
fn a_sentinel_is_not_found_by_a_suffix_of_its_name() {
    let chain = format!("w{ERROR_CHAIN}pkg.ErrX");
    assert!(error_is(Some(&chain), Some("pkg.ErrX")));
    assert!(!error_is(Some(&chain), Some("ErrX")));
    assert!(!error_is(None, Some("ErrX")));
    assert!(!error_is(Some("ErrX"), None));
}
