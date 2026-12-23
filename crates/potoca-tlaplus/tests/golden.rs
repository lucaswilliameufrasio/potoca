//! Golden tests: the TLA+ generated for fixed IR and contracts. A change in
//! the snapshots is a change in the semantics Potoca checks, so review it as
//! such (`cargo insta review`).

use potoca_ir::Module;
use potoca_tlaplus::{Options, generate};

fn module(name: &str) -> Module {
    let path = format!(
        "{}/tests/fixtures/{name}.ir.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let m: Module = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    m.validate().unwrap();
    m
}

fn model(ir: &str, contract: &str) -> potoca_tlaplus::GeneratedModel {
    let m = module(ir);
    let c = potoca_contracts::parse("contract.proof.yaml", contract).unwrap();
    let r = potoca_contracts::resolve("contract.proof.yaml", &c, &m).unwrap();
    generate(&m, &r, Options::default()).unwrap()
}

const PAYMENT: &str = r#"
version: 1
target: { language: go, package: ./correct/payment, type: Payment }
actions:
  - name: Handle
    params:
      seq: { range: [1, 3] }
      kind: { range: [0, 4] }
invariants:
  - name: SingleCapture
    assert: Captures <= 1
  - name: BalanceMatchesEffects
    assert: Balance == Captures - Refunds
"#;

const INVENTORY: &str = r#"
version: 1
target: { language: go, package: ./correct/inventory, type: Inventory }
initial: { Capacity: 2, Available: 2 }
actions:
  - name: Reserve
    params: { qty: { range: [1, 2] } }
  - name: Expire
    params: { qty: { range: [1, 2] } }
model: { callers: 2 }
invariants:
  - name: StockConsistency
    assert: Available + Reserved + Sold + Refunded == Capacity
"#;

#[test]
fn payment_single_caller() {
    let g = model("payment", PAYMENT);
    insta::assert_snapshot!("payment_tla", g.tla);
    let names: Vec<&str> = g.properties.iter().map(|p| p.tla_name.as_str()).collect();
    insta::assert_snapshot!("payment_cfg", g.cfg(&names));
}

#[test]
fn inventory_two_callers_with_mutex() {
    let g = model("inventory", INVENTORY);
    insta::assert_snapshot!("inventory_tla", g.tla);
    // Mutex and race properties are generated for concurrent models.
    for p in [
        "NoDeadlock",
        "NoLockLeak",
        "NoDataRace",
        "Inv_StockConsistency",
    ] {
        assert!(g.properties.iter().any(|x| x.tla_name == p), "missing {p}");
    }
}

const CALLS: &str = r#"
version: 1
target: { language: go, package: ./calls/buggy, type: Stock }
initial: { Available: 2 }
actions:
  - name: Reserve
    params: { qty: { range: [1, 2] } }
  - Release
model: { callers: 2 }
invariants:
  - name: StockConsistency
    assert: Available + Held == 2
"#;

#[test]
fn inlined_calls_keep_one_shared_access_per_step() {
    let g = model("calls", CALLS);
    insta::assert_snapshot!("calls_tla", g.tla);
    // ADR 0006 holds inside callees: a step reads or writes `st` once. The
    // whole-record copy in `nst ==` is the only other mention.
    for step in g.tla.split("\n\n").filter(|s| s.starts_with("S_")) {
        let reads = step.matches(" = st.").count();
        let writes = step.matches("nst == [st EXCEPT").count();
        let locks = step.matches("locks' = [locks EXCEPT").count();
        assert!(reads + writes + locks <= 1, "{step}");
    }
    // The trace says which call each step is in.
    assert!(g.tla.contains("chg |-> FALSE, call |-> 1]"));
}

const VALUES: &str = r#"
version: 1
target: { language: go, package: ./values/buggy, type: Desk }
initial:
  Status: open
  Quota: { Tier: "é", Max: 2 }
actions:
  - name: Place
    params: { n: { values: [1] } }
  - name: SetQuota
    params: { tier: { values: [basic] }, max: { values: [1] } }
  - Snapshot
model: { callers: 2 }
invariants:
  - name: KnownTier
    assert: 'Quota.Tier == "basic" || Quota.Tier == "é"'
"#;

#[test]
fn struct_copies_take_one_step_per_field() {
    let g = model("values", VALUES);
    insta::assert_snapshot!("values_tla", g.tla);
    let mut writes = 0;
    for step in g.tla.split("\n\n").filter(|s| s.starts_with("S_")) {
        let reads = step.matches(" = st.").count();
        let w = step.matches("nst == [st EXCEPT").count();
        let locks = step.matches("locks' = [locks EXCEPT").count();
        assert!(reads + w + locks <= 1, "{step}");
        writes += step.matches("nst == [st EXCEPT !.Quota.").count();
    }
    // Tier, Max and Used in SetQuota, and Used in Place.
    assert_eq!(writes, 4);
}

const SLICES: &str = r#"
version: 1
target: { language: go, package: ./slices/buggy, type: Queue }
initial:
  Jobs: [{ ID: 1, Owner: me }]
actions:
  - name: Push
    params: { id: { values: [2] } }
  - Peek
model: { callers: 2, max_len: 3 }
invariants:
  - name: FirstJob
    assert: 'len(Jobs) > 0 && Jobs != nil && Jobs[0].ID == 1'
"#;

#[test]
fn slice_elements_live_in_a_heap() {
    let g = model("slices", SLICES);
    insta::assert_snapshot!("slices_tla", g.tla);
    for step in g.tla.split("\n\n").filter(|s| s.starts_with("S_")) {
        let reads = step.matches(" = st.").count() + step.matches(" = hp[").count();
        let writes = step.matches("nst == [st EXCEPT").count()
            + step.matches("nhp == [hp EXCEPT").count()
            + step.matches("nhp == IF").count();
        let locks = step.matches("locks' = [locks EXCEPT").count();
        assert!(reads + writes + locks <= 1, "{step}");
    }
}

const MAPS: &str = r#"
version: 1
target: { language: go, package: ./maps/buggy, type: Registry }
initial:
  Leases: { a: { Owner: me, Until: 1 } }
actions:
  - name: Acquire
    params: { name: { values: [b] }, owner: { values: [me] }, now: { values: [0] } }
  - name: Expire
    params: { now: { values: [1] } }
  - name: Owner
    params: { name: { values: [a] } }
model: { callers: 2, max_len: 3 }
invariants:
  - name: Known
    assert: '"a" in Leases && len(Leases) > 0 && (forall k in Leases: Leases[k].Owner == "me")'
"#;

#[test]
fn map_iterations_choose_the_next_key() {
    let g = model("maps", MAPS);
    insta::assert_snapshot!("maps_tla", g.tla);
    // Each step touches a map at most once.
    for step in g.tla.split("\n\n").filter(|s| s.starts_with("S_")) {
        let writes = step.matches("nhp == ").count() - step.matches("nhp == hp\n").count();
        let reads = step.matches(", hp)").count();
        assert!(writes + usize::from(reads > 0) <= 1, "{step}");
    }
}

const JOBS: &str = r#"
version: 1
target: { language: go, package: ./sync/buggy, type: Jobs }
actions: [Start, Finish, Close]
model: { callers: 2 }
"#;

#[test]
fn wait_groups() {
    let g = model("jobs", JOBS);
    insta::assert_snapshot!("jobs_tla", g.tla);
    // A counter above zero between calls is not a leaked lock.
    let leak = g.tla.lines().find(|l| l.starts_with("NoLockLeak"));
    assert!(!leak.unwrap().contains("wg"));
}

const ENSURES: &str = r#"
version: 1
target: { language: go, package: ./ensures/correct, type: Shelf }
actions:
  - name: Put
    params: { bin: { range: [0, 2] }, n: { range: [1, 2] } }
    ensures:
      - name: PutAdds
        assert: "result1 == nil => result0 == old(Bins[bin]) + n"
  - name: Take
    params: { bin: { range: [0, 2] } }
    requires: "bin < NumBins"
    ensures:
      - name: TakeReturnsWhatItRemoved
        assert: "result == old(Bins[bin]) && Bins[bin] == 0"
"#;

#[test]
fn conditions_of_actions() {
    let g = model("ensures", ENSURES);
    insta::assert_snapshot!("ensures_tla", g.tla);
    // TLC skips states that are equal under the view, so it must have `bad`.
    let view = g.tla.lines().find(|l| l.starts_with("View ==")).unwrap();
    assert!(view.contains(", bad>>"), "{view}");
}

const SYNC: &str = r#"
version: 1
target: { language: go, package: ./sync/buggy, type: Cache }
actions:
  - name: Set
    params: { v: { values: [1] } }
  - Get
  - Enter
  - Reset
model: { callers: 2 }
"#;

#[test]
fn reader_writer_locks_and_atomics() {
    let g = model("sync", SYNC);
    insta::assert_snapshot!("sync_tla", g.tla);
    // Atomic operations do not race with each other.
    assert!(!g.tla.contains("\\* Active"));
    assert!(g.tla.contains("\\* Value"));
}

#[test]
fn growing_needs_a_declared_bound() {
    let m = module("slices");
    let text = SLICES.replace(", max_len: 3", "");
    let c = potoca_contracts::parse("c.proof.yaml", &text).unwrap();
    let r = potoca_contracts::resolve("c.proof.yaml", &c, &m).unwrap();
    let e = generate(&m, &r, Options::default()).unwrap_err();
    assert!(e.to_string().contains("model.max_len"), "{e}");
}

#[test]
fn generation_is_deterministic() {
    assert_eq!(model("payment", PAYMENT).tla, model("payment", PAYMENT).tla);
    assert_eq!(
        model("inventory", INVENTORY).tla,
        model("inventory", INVENTORY).tla
    );
}

#[test]
fn reserved_words_are_rejected_not_emitted() {
    let mut m = module("payment");
    m.state.fields[0].name = "ENABLED".into();
    let c = potoca_contracts::parse("c.proof.yaml", PAYMENT).unwrap();
    // Resolution or generation must fail loudly rather than emit a module TLC
    // would misparse.
    let failed = match potoca_contracts::resolve("c.proof.yaml", &c, &m) {
        Err(_) => true,
        Ok(r) => generate(&m, &r, Options::default()).is_err(),
    };
    assert!(failed);
}

#[test]
fn values_outside_tlc_integers_are_rejected_with_their_origin() {
    let m = module("payment");
    let wide = PAYMENT.replace(
        "seq: { range: [1, 3] }",
        "seq: { values: [1, 1734800000000] }",
    );
    let c = potoca_contracts::parse("c.proof.yaml", &wide).unwrap();
    let r = potoca_contracts::resolve("c.proof.yaml", &c, &m).unwrap();
    let err = generate(&m, &r, Options::default())
        .unwrap_err()
        .to_string();
    assert!(err.contains("1734800000000"), "{err}");
    assert!(err.contains("domain of `Handle(seq)`"), "{err}");
    // The boundary itself is representable.
    let edge = PAYMENT.replace("seq: { range: [1, 3] }", "seq: { values: [1, 2147483647] }");
    let c = potoca_contracts::parse("c.proof.yaml", &edge).unwrap();
    let r = potoca_contracts::resolve("c.proof.yaml", &c, &m).unwrap();
    assert!(generate(&m, &r, Options::default()).is_ok());
}

/// `CASE OTHER -> {}` is not TLA+: an earlier arm is required.
#[test]
fn a_slice_field_no_action_uses_needs_no_case() {
    let mut m = module("payment");
    let mut field = m.state.fields[0].clone();
    field.name = "Unused".into();
    field.kind = potoca_ir::FieldKind::Data {
        ty: potoca_ir::Type::Slice {
            elem: Box::new(potoca_ir::Type::Bool),
        },
    };
    m.state.fields.push(field);
    let c = potoca_contracts::parse("c.proof.yaml", PAYMENT).unwrap();
    let r = potoca_contracts::resolve("c.proof.yaml", &c, &m).unwrap();
    let tla = generate(&m, &r, Options::default()).unwrap().tla;
    assert!(tla.contains("FrameRoots(d) == {}"), "{tla}");
    assert!(!tla.contains("CASE OTHER"), "{tla}");
}
