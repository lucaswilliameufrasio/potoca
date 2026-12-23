//! The interpreter on code with inlined calls. The IR comes from
//! `examples/subset/calls/semantics` (see `examples/subset/regen-fixtures.sh`);
//! expected values are what compiled Go returns.

use potoca_ir::interp::{self, Outcome, State};
use potoca_ir::{Module, ValidationError, Value};

fn module() -> Module {
    let m: Module = serde_json::from_str(include_str!("fixtures/calls.ir.json")).unwrap();
    m.validate().unwrap();
    m
}

fn call(name: &str, args: &[i128]) -> (Outcome, State) {
    let m = module();
    let mut st = State::zero(&m);
    let args: Vec<Value> = args.iter().map(|i| Value::Int(*i)).collect();
    let o = interp::call(&m, &mut st, name, &args, 10_000).unwrap();
    (o, st)
}

fn ints(o: Outcome) -> Vec<i128> {
    match o {
        Outcome::Returned(vs) => vs
            .iter()
            .map(|v| match v {
                Value::Int(i) => *i,
                other => panic!("not an integer: {other}"),
            })
            .collect(),
        other => panic!("did not return: {other:?}"),
    }
}

#[test]
fn defers_run_last_in_first_out_and_only_when_registered() {
    for (n, trace) in [(0, 561), (1, 5621), (2, 3421), (3, 56421)] {
        let (_, st) = call("Defers", &[n]);
        assert_eq!(st.fields["Trace"], Value::Int(trace), "Defers({n})");
    }
}

#[test]
fn a_defer_flag_does_not_survive_the_call() {
    // step(0) notes 0 then 7, step(1) notes 1, step(2) returns early and
    // notes 7, step(3) notes 3.
    let (o, st) = call("Loop", &[4]);
    assert_eq!(ints(o), [104]);
    assert_eq!(st.fields["Trace"], Value::Int(7173));
}

#[test]
fn deferred_arguments_are_evaluated_at_the_defer_statement() {
    let (_, st) = call("DeferArgs", &[3]);
    assert_eq!(st.fields["Trace"], Value::Int(93));
}

#[test]
fn deferred_closures_change_named_results() {
    let (o, _) = call("NamedResult", &[2]);
    assert_eq!(
        o,
        Outcome::Returned(vec![Value::Int(6), Value::Error(None)])
    );
    let (o, _) = call("NamedResult", &[1]);
    assert_eq!(
        o,
        Outcome::Returned(vec![Value::Int(-1), Value::Error(Some("errOdd".into()))])
    );
}

#[test]
fn several_results_are_assigned_in_parallel() {
    assert_eq!(ints(call("Swap", &[1, 2, 1]).0), [2, 1]);
    assert_eq!(ints(call("Swap", &[1, 2, 2]).0), [1, 2]);
}

#[test]
fn a_panic_in_a_callee_stops_the_caller_and_keeps_its_stack() {
    let (o, st) = call("Nested", &[0]);
    let Outcome::Panicked { message, span } = o else {
        panic!("expected a panic, got {o:?}");
    };
    assert_eq!(message, "runtime error: integer divide by zero");
    assert_eq!(st.fields["Trace"], Value::Int(42));
    let m = module();
    let stack: Vec<&str> = m
        .procedure("Nested")
        .unwrap()
        .call_stack(&span)
        .iter()
        .map(|c| c.function.as_str())
        .collect();
    assert_eq!(stack, ["inner", "outer"]);
}

#[test]
fn version_1_modules_are_accepted_and_unknown_versions_are_not() {
    let mut m = module();
    m.protocol_version = 1;
    assert_eq!(m.validate(), Ok(()));
    m.protocol_version = potoca_ir::PROTOCOL_VERSION + 1;
    assert!(matches!(
        m.validate(),
        Err(ValidationError::Protocol { .. })
    ));
}

#[test]
fn inconsistent_call_tables_are_rejected() {
    let bad = |edit: &dyn Fn(&mut potoca_ir::Procedure)| {
        let mut m = module();
        let p = m
            .procedures
            .iter_mut()
            .find(|p| p.name == "Nested")
            .unwrap();
        edit(p);
        assert!(
            matches!(m.validate(), Err(ValidationError::CallTable { .. })),
            "accepted"
        );
    };
    // A call that is its own parent would make the stack endless.
    bad(&|p| p.calls[0].site.call = 1);
    bad(&|p| p.calls[1].id = 7);
    bad(&|p| p.calls.clear());
}
