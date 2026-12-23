//! What Potoca says about its own runs: statuses, bounds, stored results,
//! exit codes and prerequisites.

use super::*;

const LOCKED: &str = "import \"sync\"\n\ntype S struct {\n\tmu sync.Mutex\n\tN  int\n}\n\nfunc (s *S) Inc() {\n\ts.mu.Lock()\n\tdefer s.mu.Unlock()\n\tif s.N < 3 {\n\t\ts.N++\n\t}\n}";

#[test]
fn nothing_is_model_checked_next_to_a_data_race() {
    if !ready() {
        return;
    }
    let go = LOCKED.replace("\ts.mu.Lock()\n", "\ts.N = 1\n\ts.mu.Lock()\n");
    let dir = small(
        &go,
        "actions: [Inc]\nmodel: { callers: 2 }\ninvariants: [{ name: Max, assert: N <= 3 }]",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify"]);
    assert_eq!(code, 1);
    assert_eq!(prop(&rs[0], "NoDataRace")["status"], "VIOLATED");
    for name in ["NoPanic", "NoOverflow", "NoDeadlock", "NoLockLeak", "Max"] {
        let p = prop(&rs[0], name);
        assert_eq!(p["status"], "BOUNDED_VERIFIED", "{p}");
        let message = p["message"].as_str().unwrap();
        assert!(message.contains("sequentially consistent"), "{message}");
    }
    let assumptions = rs[0]["assumptions"].to_string();
    assert!(
        !assumptions.contains("exhaustive over every"),
        "{assumptions}"
    );
    let (_, out, _) = potoca_in(dir.path().into(), &["report"]);
    assert!(!out.contains("MODEL_CHECKED"), "{out}");
    assert!(!out.contains(", exhaustive,"), "{out}");
    let (_, out, _) = potoca_in(dir.path().into(), &["report", "--format", "sarif"]);
    let sarif: Value = serde_json::from_str(&out).unwrap();
    let rules = sarif["runs"][0]["tool"]["driver"]["rules"]
        .as_array()
        .unwrap();
    let rule = rules.iter().find(|r| r["name"] == "NoPanic").unwrap();
    assert_eq!(rule["properties"]["status"], "BOUNDED_VERIFIED", "{rule}");
}

#[test]
fn a_bound_that_potoca_added_is_not_exhaustive() {
    if !ready() {
        return;
    }
    let dir = small(
        LOCKED,
        "actions: [Inc]\nmodel: { callers: 2 }\ninvariants: [{ name: Max, assert: N <= 1 }]",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify"]);
    assert_eq!(code, 1);
    assert_eq!(prop(&rs[0], "Max")["status"], "VIOLATED");
    let p = prop(&rs[0], "NoPanic");
    assert_eq!(p["status"], "BOUNDED_VERIFIED");
    let bound = rs[0]["exploration"]["max_calls"].as_u64();
    let bound = bound.unwrap_or_else(|| panic!("no bound in {}", rs[0]["exploration"]));
    // The model is explored again from the start with this bound.
    let message = p["message"].as_str().unwrap();
    let says = format!("bounded to {bound} calls in total");
    assert!(message.contains(&says), "{message}");
    let (_, out, _) = potoca_in(dir.path().into(), &["report"]);
    assert!(out.contains(&format!("bounded to {bound} calls,")), "{out}");
    assert!(!out.contains(", exhaustive,"), "{out}");
}
