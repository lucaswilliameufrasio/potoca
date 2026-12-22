//! The interpreter on maps. The fixtures come from
//! `examples/subset/maps/semantics` (see `regen-fixtures.sh`).

use std::collections::BTreeSet;

use potoca_ir::interp::{self, Outcome, State};
use potoca_ir::{Module, Value};

fn module(json: &str) -> Module {
    let m: Module = serde_json::from_str(json).unwrap();
    m.validate().unwrap();
    m
}

fn atlas(keys: &[&str]) -> (Module, State) {
    let m = module(include_str!("fixtures/maps.ir.json"));
    let mut st = State::zero(&m);
    st.set("Counts", &counts(keys));
    (m, st)
}

fn counts(keys: &[&str]) -> Value {
    Value::dict(keys.iter().map(|k| (text(k), Value::Int(1))).collect())
}

fn text(s: &str) -> Value {
    Value::String(s.into())
}

fn returned(m: &Module, st: &State, name: &str, args: &[Value]) -> BTreeSet<String> {
    interp::outcomes(m, st, name, args, 10_000, 1_000)
        .unwrap()
        .into_iter()
        .map(|(_, o)| match o {
            Outcome::Returned(v) => v[0].to_string(),
            o => format!("{o:?}"),
        })
        .collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(ToString::to_string).collect()
}

#[test]
fn every_order_of_an_iteration_is_an_outcome() {
    let (m, st) = atlas(&["a", "b", "c"]);
    assert_eq!(
        returned(&m, &st, "First", &[]),
        set(&[r#""a""#, r#""b""#, r#""c""#])
    );
    let trails: BTreeSet<String> = interp::outcomes(&m, &st, "Walk", &[], 10_000, 1_000)
        .unwrap()
        .iter()
        .map(|(st, _)| st.deep(&st.fields["Trail"]).to_string())
        .collect();
    assert_eq!(trails.len(), 6);
    assert_eq!(returned(&m, &st, "Sum", &[]), set(&["3"]));
}

#[test]
fn changes_during_an_iteration() {
    let (m, st) = atlas(&["a", "b", "c"]);
    // Deleted before being reached: never visited.
    assert_eq!(returned(&m, &st, "Prune", &[]), set(&["1"]));
    // Added during the loop: visited or not.
    let (m, st) = atlas(&["a"]);
    assert_eq!(returned(&m, &st, "Extend", &[text("x")]), set(&["1", "2"]));
    // Deleted and added again: a new entry each time.
    assert_eq!(returned(&m, &st, "Readd", &[]), set(&["1", "2", "3", "4"]));
}

#[test]
fn too_many_outcomes_are_an_error() {
    let (m, st) = atlas(&["a", "b", "c"]);
    let r = interp::outcomes(&m, &st, "Walk", &[], 10_000, 5);
    assert_eq!(r, Err(interp::InterpError::TooManyOutcomes(5)));
}

#[test]
fn nil_maps_can_be_read_but_not_written() {
    let (m, mut st) = atlas(&[]);
    interp::call(&m, &mut st, "Reset", &[Value::Int(0)], 100).unwrap();
    assert_eq!(st.deep(&st.fields["Counts"]), Value::Dict(None));
    let get = interp::call(&m, &mut st, "Get", &[text("a")], 100).unwrap();
    assert_eq!(
        get,
        Outcome::Returned(vec![Value::Int(0), Value::Bool(false)])
    );
    let add = interp::call(&m, &mut st, "Add", &[text("a")], 100).unwrap();
    assert!(
        matches!(&add, Outcome::Panicked { message, .. } if message == "assignment to entry in nil map"),
        "{add:?}"
    );
}

#[test]
fn maps_are_references() {
    let (m, mut st) = atlas(&["a"]);
    interp::call(&m, &mut st, "Share", &[], 100).unwrap();
    interp::call(&m, &mut st, "Add", &[text("b")], 100).unwrap();
    assert_eq!(st.deep(&st.fields["Other"]), counts(&["a", "b"]));
}

#[test]
fn maps_behave_as_the_specification_says() {
    let m = module(include_str!("fixtures/maps-selfcheck.ir.json"));
    let exported = |n: &str| n.starts_with(char::is_uppercase);
    for p in m.procedures.iter().filter(|p| exported(&p.name)) {
        let all = interp::outcomes(&m, &State::zero(&m), &p.name, &[], 10_000, 1_000).unwrap();
        for (st, o) in all {
            assert_eq!(o, Outcome::Returned(vec![]), "{}", p.name);
            assert_eq!(st.fields["Wrong"], Value::Bool(false), "{}", p.name);
        }
    }
}
