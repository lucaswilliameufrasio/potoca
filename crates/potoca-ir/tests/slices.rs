//! The interpreter on slices. The fixtures come from
//! `examples/subset/slices/semantics` (see `regen-fixtures.sh`).

use potoca_ir::interp::{self, Outcome, State};
use potoca_ir::{Module, Value};

fn module(json: &str) -> Module {
    let m: Module = serde_json::from_str(json).unwrap();
    m.validate().unwrap();
    m
}

fn list(items: &[i128]) -> Value {
    Value::List(Some(items.iter().map(|i| Value::Int(*i)).collect()))
}

struct Bag {
    m: Module,
    st: State,
}

impl Bag {
    fn new(ints: &[i128]) -> Bag {
        let m = module(include_str!("fixtures/slices.ir.json"));
        let mut st = State::zero(&m);
        st.set("Ints", &list(ints));
        Bag { m, st }
    }

    fn call(&mut self, name: &str, args: &[i128]) -> Outcome {
        let args: Vec<Value> = args.iter().map(|i| Value::Int(*i)).collect();
        interp::call(&self.m, &mut self.st, name, &args, 10_000).unwrap()
    }

    fn get(&self, field: &str) -> Value {
        self.st.deep(&self.st.fields[field])
    }
}

#[test]
fn append_writes_into_a_shared_array_when_it_fits() {
    let mut b = Bag::new(&[1, 2, 3]);
    b.call("Share", &[2]);
    b.call("AppendAlias", &[7]);
    assert_eq!(b.get("Ints"), list(&[1, 2, 7]));
    // Now it is full: the next append moves.
    b.call("AppendAlias", &[8]);
    b.call("Set", &[0, 9]);
    assert_eq!(b.get("Ints"), list(&[9, 2, 7]));
    assert_eq!(b.get("Alias"), list(&[1, 2, 7, 8]));
}

#[test]
fn a_full_slice_expression_stops_sharing() {
    let mut b = Bag::new(&[1, 2, 3]);
    b.call("Limit", &[2]);
    b.call("AppendAlias", &[7]);
    assert_eq!(b.get("Ints"), list(&[1, 2, 3]));
}

#[test]
fn overlapping_copies_do_not_smear() {
    let mut b = Bag::new(&[1, 2, 3]);
    b.call("Insert", &[0, 9]);
    assert_eq!(b.get("Ints"), list(&[9, 1, 2, 3]));
    b.call("Delete", &[1]);
    assert_eq!(b.get("Ints"), list(&[9, 2, 3]));
}

#[test]
fn nil_is_not_empty() {
    let mut b = Bag::new(&[]);
    assert_eq!(b.get("Ints"), list(&[]));
    b.call("Clear", &[0]);
    assert_eq!(b.get("Ints"), Value::List(None));
    // Copying nothing onto nil stays nil.
    b.call("Clear", &[3]);
    assert_eq!(b.get("Ints"), Value::List(None));
    b.call("Clear", &[1]);
    assert_eq!(b.get("Ints"), list(&[]));
}

#[test]
fn bounds_are_checked() {
    for (name, args) in [("Set", vec![3, 0]), ("Share", vec![4]), ("Tail", vec![4])] {
        let o = Bag::new(&[1, 2, 3]).call(name, &args);
        assert!(matches!(o, Outcome::Panicked { .. }), "{name}: {o:?}");
    }
}

#[test]
fn slices_hold_what_the_specification_says() {
    let m = module(include_str!("fixtures/slices-selfcheck.ir.json"));
    let exported = |n: &str| n.starts_with(char::is_uppercase);
    for p in m.procedures.iter().filter(|p| exported(&p.name)) {
        let mut st = State::zero(&m);
        let args = vec![Value::Int(1); p.params.len()];
        let o = interp::call(&m, &mut st, &p.name, &args, 10_000).unwrap();
        assert_eq!(o, Outcome::Returned(vec![]), "{}", p.name);
        assert_eq!(st.fields["Wrong"], Value::Bool(false), "{}", p.name);
    }
}
