//! The interpreter on `sync.RWMutex` and `sync/atomic`. The fixture comes from
//! `examples/subset/sync/semantics` (see `regen-fixtures.sh`).

use potoca_ir::interp::{self, Outcome, State};
use potoca_ir::{InstrKind, Module, Place, ValidationError, Value};

fn gauge() -> (Module, State) {
    let m: Module = serde_json::from_str(include_str!("fixtures/sync.ir.json")).unwrap();
    m.validate().unwrap();
    let st = State::zero(&m);
    (m, st)
}

fn call(m: &Module, st: &mut State, name: &str, args: &[i128]) -> Outcome {
    let args: Vec<Value> = args.iter().map(|i| Value::Int(*i)).collect();
    interp::call(m, st, name, &args, 1_000).unwrap()
}

#[test]
fn readers_share_and_writers_do_not() {
    let (m, mut st) = gauge();
    assert_eq!(
        call(&m, &mut st, "TwoReaders", &[]),
        Outcome::Returned(vec![Value::Int(0)])
    );
    st.readers.insert("mu".into(), 1);
    assert!(matches!(
        call(&m, &mut st, "Read", &[]),
        Outcome::Returned(_)
    ));
    assert!(matches!(
        call(&m, &mut st, "Write", &[1]),
        Outcome::Deadlock { .. }
    ));
    st.readers.clear();
    st.mutexes.insert("mu".into(), true);
    assert!(matches!(
        call(&m, &mut st, "Read", &[]),
        Outcome::Deadlock { .. }
    ));
}

#[test]
fn wait_groups_count() {
    let (m, mut st) = gauge();
    assert_eq!(call(&m, &mut st, "Group", &[2]), Outcome::Returned(vec![]));
    assert_eq!(st.groups["wg"], 1);
    assert_eq!(call(&m, &mut st, "Group", &[0]), Outcome::Returned(vec![]));
    assert!(st.groups.is_empty());
    let Outcome::Panicked { message, .. } = call(&m, &mut st, "Group", &[-1]) else {
        panic!("the counter cannot be negative");
    };
    assert_eq!(message, "sync: negative WaitGroup counter");
    // Nobody is left to end this wait.
    st.groups.insert("wg".into(), 1);
    assert!(matches!(
        call(&m, &mut st, "Group", &[0]),
        Outcome::Deadlock { .. }
    ));
}

#[test]
fn compare_and_swap_writes_only_on_a_match() {
    let (m, mut st) = gauge();
    let miss = call(&m, &mut st, "Exchange", &[5, 9]);
    assert_eq!(
        miss,
        Outcome::Returned(vec![Value::Bool(false), Value::Int(0)])
    );
    let hit = call(&m, &mut st, "Exchange", &[0, 9]);
    assert_eq!(
        hit,
        Outcome::Returned(vec![Value::Bool(true), Value::Int(9)])
    );
    assert_eq!(
        call(&m, &mut st, "Add", &[-2]),
        Outcome::Returned(vec![Value::Int(7)])
    );
}

#[test]
fn atomics_need_a_field_and_shared_locks_the_right_mutex() {
    let (mut m, _) = gauge();
    let first = |m: &mut Module, name: &str, new: InstrKind| {
        let p = m.procedures.iter_mut().find(|p| p.name == name).unwrap();
        p.blocks[0].instrs[0].kind = new;
    };
    let zero = potoca_ir::Expr::Const {
        value: Value::List(None),
        ty: potoca_ir::Type::Bool,
    };
    let old = m
        .procedures
        .iter()
        .find(|p| p.name == "Add")
        .unwrap()
        .registers[0]
        .id
        .clone();
    first(
        &mut m,
        "Add",
        InstrKind::Atomic {
            place: Place::Elem {
                slice: zero.clone(),
                index: zero,
                path: vec![],
            },
            old,
            value: None,
            expect: None,
            swapped: None,
        },
    );
    assert!(matches!(
        m.validate(),
        Err(ValidationError::AtomicPlace { .. })
    ));
    let (mut m, _) = gauge();
    first(&mut m, "Add", InstrKind::DeferUnlock { mutex: "mu".into() });
    assert!(matches!(
        m.validate(),
        Err(ValidationError::NotAMutex { .. })
    ));
}
