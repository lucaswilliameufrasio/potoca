//! End-to-end tests: the real CLI, the real Go frontend, official TLC, and
//! the unmodified example Go code. They need Go, Java 11+ and TLC
//! (`potoca tools install tlc`). Without them each test prints why it is
//! skipped; set POTOCA_REQUIRE_E2E=1 (as CI does) to make that a failure.

use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

use assert_cmd::cargo::cargo_bin_cmd;
use serde_json::Value;

#[path = "e2e/honesty.rs"]
mod honesty;
#[path = "e2e/hostile.rs"]
mod hostile;
#[path = "e2e/rust_common.rs"]
mod rust_common;

fn examples() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/tickets")
}

/// Examples of the constructs in docs/go-subset.md.
fn subset() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/subset")
}

fn rust_examples() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/tickets-rust")
}

fn ready() -> bool {
    let ok = cargo_bin_cmd!("potoca")
        .arg("-C")
        .arg(examples())
        .arg("doctor")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !ok {
        if std::env::var_os("POTOCA_REQUIRE_E2E").is_some() {
            panic!("e2e prerequisites missing (run `potoca doctor`)");
        }
        eprintln!("SKIPPED: Go, Java or TLC missing (run `potoca doctor`)");
    }
    ok
}

fn rust_frontend_bin() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(locate_or_build_rust_frontend).clone()
}

/// `make check` does not build the Rust frontend. A clean checkout has no
/// `frontends/rust/target/debug/potoca-rust-frontend`, so the tests that copy
/// that binary have to find or build it themselves.
fn locate_or_build_rust_frontend() -> PathBuf {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    if let Some(configured) = std::env::var_os("POTOCA_RUST_FRONTEND") {
        let configured = PathBuf::from(configured);
        if configured.is_file() {
            return configured;
        }
    }
    let built = root.join("frontends/rust/target/debug/potoca-rust-frontend");
    if built.is_file() {
        return built;
    }
    for candidate in [
        root.join("target/debug/potoca-rust-frontend"),
        root.join("target/release/potoca-rust-frontend"),
    ] {
        if candidate.is_file() {
            return candidate;
        }
    }
    let frontend = root.join("frontends/rust");
    let toolchain = std::fs::read_to_string(frontend.join("rust-toolchain.toml"))
        .expect("frontends/rust/rust-toolchain.toml");
    let nightly = toolchain
        .lines()
        .find_map(|line| {
            line.strip_prefix("channel = \"")
                .and_then(|rest| rest.strip_suffix('"'))
        })
        .expect("nightly channel in frontends/rust/rust-toolchain.toml");
    let status = Command::new("cargo")
        .arg(format!("+{nightly}"))
        .args(["build", "--locked"])
        .current_dir(&frontend)
        .status()
        .expect("build potoca-rust-frontend");
    assert!(
        status.success() && built.is_file(),
        "could not build {}",
        built.display()
    );
    built
}

fn ready_rust() -> bool {
    let mut cmd = cargo_bin_cmd!("potoca");
    cmd.arg("-C").arg(rust_examples()).arg("doctor");
    let frontend = rust_frontend_bin();
    if frontend.is_file() {
        cmd.env("POTOCA_RUST_FRONTEND", frontend);
    }
    let ok = cmd.output().map(|o| o.status.success()).unwrap_or(false);
    if !ok {
        if std::env::var_os("POTOCA_REQUIRE_E2E").is_some() {
            panic!("rust e2e prerequisites missing (run `potoca doctor` in examples/tickets-rust)");
        }
        eprintln!("SKIPPED: Rust frontend, Java or TLC missing");
    }
    ok
}

fn potoca_in(dir: PathBuf, args: &[&str]) -> (i32, String, String) {
    let mut cmd = cargo_bin_cmd!("potoca");
    cmd.arg("-C").arg(dir).args(args);
    let frontend = rust_frontend_bin();
    if frontend.is_file() {
        cmd.env("POTOCA_RUST_FRONTEND", frontend);
    }
    let out = cmd.output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn json_in(dir: PathBuf, args: &[&str]) -> (i32, Vec<Value>) {
    let mut a = args.to_vec();
    a.extend(["--format", "json"]);
    let (code, out, err) = potoca_in(dir, &a);
    let v: Vec<Value> =
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("bad JSON ({e}): {out}\n{err}"));
    (code, v)
}

fn potoca(args: &[&str]) -> (i32, String, String) {
    potoca_in(examples(), args)
}

fn json(args: &[&str]) -> (i32, Vec<Value>) {
    json_in(examples(), args)
}

fn prop<'a>(r: &'a Value, name: &str) -> &'a Value {
    r["properties"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == name)
        .unwrap_or_else(|| panic!("no property {name} in {r}"))
}

#[test]
fn buggy_inventory_violation_is_found_and_confirmed_on_real_go() {
    if !ready() {
        return;
    }
    let (code, rs) = json(&["verify", "inventory-buggy", "--exec"]);
    assert_eq!(code, 1, "exit code 1 = violated");
    let r = &rs[0];
    assert_eq!(r["status"], "VIOLATED");
    let p = prop(r, "NoOverselling");
    assert_eq!(p["status"], "VIOLATED");
    let steps = p["counterexample"]["steps"].as_array().unwrap();
    assert!(!steps.is_empty());
    // The counterexample points into the real source file.
    assert!(
        steps
            .iter()
            .any(|s| s["location"]["file"] == "buggy/inventory/inventory.go")
    );
    // Replayed against the unmodified Go code with `go test -overlay`.
    assert_eq!(p["replay"]["outcome"], "confirmed", "{}", p["replay"]);
    assert_eq!(prop(r, "StockConsistency")["status"], "VIOLATED");
    // Results are content-addressed and reproducible.
    assert!(r["id"].as_str().unwrap().starts_with("r-"));
    assert!(
        r["reproduce"]
            .as_str()
            .unwrap()
            .contains("potoca reproduce")
    );
}

#[test]
fn correct_inventory_is_model_checked_and_conforms() {
    if !ready() {
        return;
    }
    let (code, rs) = json(&["verify", "inventory", "--exec", "--conformance"]);
    let r = &rs[0];
    assert_eq!(code, 0, "{r}");
    assert_eq!(r["status"], "MODEL_CHECKED");
    for p in [
        "NoOverselling",
        "StockConsistency",
        "NonNegativeStock",
        "NoPanic",
        "NoOverflow",
    ] {
        assert_eq!(prop(r, p)["status"], "MODEL_CHECKED", "{p}");
    }
    // Differential test: the extracted model and the real Go code agree on
    // random call sequences.
    assert_eq!(prop(r, "Conformance")["status"], "PROPERTY_TESTED");
    assert!(r["exploration"]["distinct_states"].as_u64().unwrap() > 100);
}

#[test]
fn race_without_mutex_is_reported() {
    if !ready() {
        return;
    }
    let (code, rs) = json(&["verify", "inventory-racy", "--exec"]);
    assert_eq!(code, 1);
    let r = &rs[0];
    assert_eq!(prop(r, "NoDataRace")["status"], "VIOLATED");
    assert_eq!(prop(r, "NoOverselling")["status"], "VIOLATED");
    // Concurrent traces cannot be forced in a plain test; say so.
    assert_eq!(
        prop(r, "NoOverselling")["replay"]["outcome"],
        "not_replayable"
    );
    // Anything that passes after a race is explicitly conditional.
    let np = prop(r, "NoPanic");
    assert_ne!(np["status"], "MODEL_CHECKED");
    assert!(np["message"].as_str().unwrap_or("").contains("data race"));
}

#[test]
fn late_and_duplicate_webhooks() {
    if !ready() {
        return;
    }
    let (code, rs) = json(&["verify", "payment-buggy", "--exec"]);
    assert_eq!(code, 1);
    let p = prop(&rs[0], "SingleCapture");
    assert_eq!(p["status"], "VIOLATED");
    assert_eq!(p["replay"]["outcome"], "confirmed");
    let (code, rs) = json(&["verify", "payment", "--exec"]);
    assert_eq!(code, 0);
    assert_eq!(rs[0]["status"], "MODEL_CHECKED");
}

#[test]
fn reproduce_reruns_the_counterexample() {
    if !ready() {
        return;
    }
    let (code, rs) = json(&["verify", "reservation-buggy"]);
    assert_eq!(code, 1);
    // By id rather than `last`: other tests run in parallel on this project.
    let id = rs[0]["id"].as_str().unwrap().to_string();
    let (code, out, err) = potoca(&["reproduce", &id]);
    assert_eq!(code, 1, "{out}{err}");
    assert!(out.contains("REPRODUCED"), "{out}");
}

#[test]
fn sarif_output_is_valid_enough() {
    if !ready() {
        return;
    }
    let (code, out, _) = potoca(&["verify", "payment-buggy", "--format", "sarif"]);
    assert_eq!(code, 1);
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["version"], "2.1.0");
    let res = v["runs"][0]["results"].as_array().unwrap();
    assert!(
        res.iter()
            .any(|r| r["ruleId"] == "payment-buggy/SingleCapture")
    );
    assert!(
        res[0]["locations"][0]["physicalLocation"]["artifactLocation"]["uri"]
            .as_str()
            .unwrap()
            .ends_with(".go")
    );
}

#[test]
fn mutation_testing_kills_mutants() {
    if !ready() {
        return;
    }
    let (code, out, err) = potoca(&[
        "mutate",
        ".potoca/contracts/inventory.proof.yaml",
        "--max",
        "8",
        "--min-score",
        "50",
    ]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("mutation score"), "{out}");
    assert!(out.contains("killed"), "{out}");
}

#[test]
fn contract_errors_are_usage_errors_not_crashes() {
    // Needs no external tools.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("potoca.toml"), "version = 1\n").unwrap();
    std::fs::create_dir_all(dir.path().join(".potoca/contracts")).unwrap();
    std::fs::write(
        dir.path().join(".potoca/contracts/bad.proof.yaml"),
        "version: 1\ntarget: { language: go, package: ./x, type: T }\nactions: [A]\ninvariants:\n  - name: Bad\n    assert: \"a <= \"\n",
    )
    .unwrap();
    let out = cargo_bin_cmd!("potoca")
        .arg("-C")
        .arg(dir.path())
        .args(["check"])
        .output()
        .unwrap();
    let code = out.status.code().unwrap();
    assert!(
        code == 3 || code == 4 || code == 2,
        "unexpected exit {code}: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(!String::from_utf8_lossy(&out.stderr).contains("panicked"));
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let ok = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    assert!(ok, "git {args:?}");
}

#[test]
fn weakening_a_contract_is_flagged() {
    if Command::new("git").arg("--version").output().is_err() {
        eprintln!("SKIPPED: git missing");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    std::fs::write(d.join("potoca.toml"), "version = 1\n").unwrap();
    std::fs::create_dir_all(d.join(".potoca/contracts")).unwrap();
    let c = d.join(".potoca/contracts/stock.proof.yaml");
    std::fs::write(
        &c,
        "version: 1\ntarget: { language: go, package: ./x, type: T }\nactions:\n  - name: Reserve\n    params: { qty: { range: [0, 3] } }\ninvariants:\n  - name: NoOverselling\n    assert: Sold <= Capacity\n",
    )
    .unwrap();
    git(d, &["init", "-q"]);
    git(d, &["add", "."]);
    git(d, &["commit", "-qm", "init"]);
    // Narrow the domain and drop the invariant.
    std::fs::write(
        &c,
        "version: 1\ntarget: { language: go, package: ./x, type: T }\nactions:\n  - name: Reserve\n    params: { qty: { range: [0, 1] } }\ninvariants: []\n",
    )
    .unwrap();
    let out = cargo_bin_cmd!("potoca")
        .arg("-C")
        .arg(d)
        .args(["contracts", "diff", "--strict"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(5),
        "{stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("NoOverselling"), "{stdout}");
}

#[test]
fn initial_state_violation_is_not_a_vacuous_pass() {
    if !ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let c = dir.path().join("initbad.proof.yaml");
    std::fs::write(
        &c,
        "version: 1\ntarget: { language: go, package: ./correct/inventory, type: Inventory }\ninitial: { Capacity: 3, Available: 4 }\nactions:\n  - name: Reserve\n    params: { qty: { range: [1, 1] } }\ninvariants:\n  - name: StockConsistency\n    assert: Available + Reserved + Sold + Refunded == Capacity\n",
    )
    .unwrap();
    let (code, rs) = json(&["verify", c.to_str().unwrap(), "--exec"]);
    assert_eq!(code, 1);
    let r = &rs[0];
    assert_eq!(
        prop(r, "StockConsistency")["replay"]["outcome"],
        "not_replayable"
    );
    // Nothing else was explored, so nothing else may pass.
    assert_eq!(prop(r, "NoPanic")["status"], "INCONCLUSIVE");
}

#[test]
fn values_tlc_cannot_represent_give_no_verdict() {
    if !ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    // A literal too wide for TLC: rejected before TLC runs.
    let wide = dir.path().join("wide.proof.yaml");
    std::fs::write(
        &wide,
        "version: 1\ntarget: { language: go, package: ./correct/reservation, type: Reservation }\nactions:\n  - name: Hold\n    params: { now: { values: [1734800000000], clock: wall } }\n",
    )
    .unwrap();
    let (code, rs) = json(&["verify", wide.to_str().unwrap()]);
    assert_eq!(code, 2);
    assert_eq!(rs[0]["status"], "INCONCLUSIVE");
    assert!(
        prop(&rs[0], "integer range")["message"]
            .as_str()
            .unwrap()
            .contains("Hold(now)")
    );
    // A computation that leaves TLC's range at run time.
    let ovf = dir.path().join("ovf.proof.yaml");
    std::fs::write(
        &ovf,
        "version: 1\ntarget: { language: go, package: ./correct/inventory, type: Inventory }\ninitial: { Capacity: 2147483647, Available: 2147483600, Reserved: 100 }\nactions:\n  - name: Expire\n    params: { qty: { values: [100] } }\ninvariants:\n  - name: NonNegativeStock\n    assert: Available >= 0\n",
    )
    .unwrap();
    let (code, rs) = json(&["verify", ovf.to_str().unwrap()]);
    assert_eq!(code, 2);
    for p in rs[0]["properties"].as_array().unwrap() {
        assert_eq!(p["status"], "INCONCLUSIVE", "{p}");
    }
}

#[test]
fn calls_defects_are_found_with_their_call_stack() {
    if !ready() {
        return;
    }
    let (code, rs) = json_in(
        subset(),
        &["verify", "calls-buggy", "--exec", "--conformance"],
    );
    assert_eq!(code, 1);
    let r = &rs[0];
    // Check and take are two critical sections in two helpers: overselling
    // needs another caller between them, and there is no data race.
    let p = prop(r, "NeverOversold");
    assert_eq!(p["status"], "VIOLATED");
    let write = p["counterexample"]["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["changes"]["Available"][1] == "-1")
        .expect("the step that oversells");
    assert_eq!(write["call_stack"][0]["function"], "(*Stock).take");
    assert_eq!(
        write["call_stack"][0]["called_at"]["file"],
        "calls/buggy/stock.go"
    );
    assert_ne!(prop(r, "NoDataRace")["status"], "VIOLATED");
    // Deferred calls in the wrong order: sequential, so replayed on real Go.
    let p = prop(r, "StockConsistency");
    assert_eq!(p["status"], "VIOLATED");
    assert_eq!(p["replay"]["outcome"], "confirmed", "{}", p["replay"]);
    assert_eq!(prop(r, "Conformance")["status"], "PROPERTY_TESTED");
}

#[test]
fn a_panic_in_a_callee_names_the_call_stack() {
    if !ready() {
        return;
    }
    let (code, rs) = json_in(subset(), &["verify", "calls-panic", "--exec"]);
    assert_eq!(code, 1);
    let p = prop(&rs[0], "NoPanic");
    assert_eq!(p["status"], "VIOLATED");
    assert_eq!(p["location"]["file"], "limits/limits.go");
    let msg = p["message"].as_str().unwrap();
    assert!(
        msg.contains("limits.Check, called at calls/correct/stock.go:"),
        "{msg}"
    );
    assert_eq!(p["replay"]["outcome"], "confirmed", "{}", p["replay"]);
}

fn semantics_match_compiled_go(contract: &str) {
    if !ready() {
        return;
    }
    let (code, rs) = json_in(subset(), &["verify", contract, "--exec", "--conformance"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(prop(&rs[0], "Conformance")["status"], "PROPERTY_TESTED");
    // Bounded by max_calls: never reported as exhaustive.
    assert_eq!(rs[0]["status"], "BOUNDED_VERIFIED");
}

/// A throwaway project with one package and one contract.
fn project(go: &str, contract: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| std::fs::write(dir.path().join(name), text).unwrap();
    std::fs::create_dir_all(dir.path().join(".potoca/contracts")).unwrap();
    write("potoca.toml", "version = 1\n");
    write("go.mod", "module example.com/small\n\ngo 1.24\n");
    write("small.go", go);
    write(".potoca/contracts/small.proof.yaml", contract);
    dir
}

#[test]
fn order_semantics_match_compiled_go() {
    semantics_match_compiled_go("order-semantics");
}

/// Compiled Go returns 4, SSA form says 3, and the specification allows both.
#[test]
fn an_unspecified_evaluation_order_gives_no_verdict() {
    if !ready() {
        return;
    }
    for result in [3, 4] {
        let dir = project(
            "package small\n\ntype T struct{ N int }\n\nfunc (t *T) inc() int { t.N++; return t.N }\nfunc (t *T) Add() int { t.N = 1; return t.N + t.inc() }\n",
            &format!(
                "version: 1\ntarget: {{ language: go, package: ., type: T }}\nactions:\n  - name: Add\n    ensures: [{{ name: Value, assert: \"result == {result}\" }}]\nchecks: {{ vacuity: false }}\n"
            ),
        );
        let (code, rs) = json_in(dir.path().into(), &["verify"]);
        assert_eq!(code, 2, "{}", rs[0]);
        assert_eq!(rs[0]["status"], "UNSUPPORTED");
        let d = &rs[0]["diagnostics"][0];
        assert_eq!(d["code"], "go.unsupported.evaluation-order");
        assert_eq!(d["location"]["line"], 6);
    }
}

/// The callee takes the lock that protects what the statement reads.
#[test]
fn an_order_that_other_callers_can_observe_needs_one_caller() {
    if !ready() {
        return;
    }
    let go = "package small\n\nimport \"sync\"\n\ntype T struct {\n\tmu sync.Mutex\n\tN  int\n}\n\nfunc (t *T) release() int { t.mu.Unlock(); return 0 }\nfunc (t *T) Set(v int)    { t.mu.Lock(); t.N = v; t.mu.Unlock() }\nfunc (t *T) Get() int     { t.mu.Lock(); return t.N + t.release() }\n";
    for (callers, status) in [(1, "MODEL_CHECKED"), (2, "UNSUPPORTED")] {
        let dir = project(
            go,
            &format!(
                "version: 1\ntarget: {{ language: go, package: ., type: T }}\nactions:\n  - {{ name: Set, params: {{ v: {{ range: [0, 1] }} }} }}\n  - Get\ninvariants: [{{ name: Small, assert: \"N <= 1\" }}]\nmodel: {{ callers: {callers} }}\nchecks: {{ vacuity: false }}\n"
            ),
        );
        let (_, rs) = json_in(dir.path().into(), &["verify"]);
        assert_eq!(rs[0]["status"], status, "{}", rs[0]);
    }
}

/// The model of a type with a slice whose actions never touch slices.
#[test]
fn an_unused_slice_or_map_field_is_no_obstacle() {
    if !ready() {
        return;
    }
    for field in ["S []int", "M map[string]int"] {
        let dir = project(
            &format!(
                "package small\n\ntype T struct {{\n\t{field}\n\tN int\n}}\n\nfunc (t *T) Set() {{ t.N = 1 }}\n"
            ),
            "version: 1\ntarget: { language: go, package: ., type: T }\nactions: [Set]\ninvariants: [{ name: Small, assert: \"N <= 1\" }]\n",
        );
        let (code, rs) = json_in(dir.path().into(), &["verify"]);
        assert_eq!(code, 0, "{field}: {}", rs[0]);
        assert_eq!(rs[0]["status"], "MODEL_CHECKED");
    }
}

#[test]
fn call_semantics_match_compiled_go() {
    semantics_match_compiled_go("calls-semantics");
}

#[test]
fn value_semantics_match_compiled_go() {
    semantics_match_compiled_go("values-semantics");
}

#[test]
fn error_semantics_match_compiled_go() {
    semantics_match_compiled_go("values-errors");
}

#[test]
fn slice_semantics_match_compiled_go() {
    semantics_match_compiled_go("slices-semantics");
}

#[test]
fn slices_hold_what_the_specification_says_on_both_sides() {
    if !ready() {
        return;
    }
    let (code, rs) = json_in(
        subset(),
        &["verify", "slices-selfcheck", "--exec", "--conformance"],
    );
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(prop(&rs[0], "AsSpecified")["status"], "MODEL_CHECKED");
    assert_eq!(prop(&rs[0], "Conformance")["status"], "PROPERTY_TESTED");
}

#[test]
fn defects_in_slices_are_found() {
    if !ready() {
        return;
    }
    let (code, rs) = json_in(subset(), &["verify", "slices-buggy"]);
    assert_eq!(code, 1);
    // The checkpoint shares its array with the live queue.
    let p = prop(&rs[0], "CheckpointIsKept");
    assert_eq!(p["status"], "VIOLATED", "{p}");
    assert_eq!(prop(&rs[0], "NoDataRace")["status"], "VIOLATED");
}

#[test]
fn map_semantics_match_compiled_go() {
    semantics_match_compiled_go("maps-semantics");
}

#[test]
fn maps_behave_as_the_specification_says_on_both_sides() {
    if !ready() {
        return;
    }
    let (code, rs) = json_in(
        subset(),
        &["verify", "maps-selfcheck", "--exec", "--conformance"],
    );
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(prop(&rs[0], "AsSpecified")["status"], "MODEL_CHECKED");
    assert_eq!(prop(&rs[0], "Conformance")["status"], "PROPERTY_TESTED");
}

#[test]
fn defects_in_maps_are_found() {
    if !ready() {
        return;
    }
    let (code, rs) = json_in(subset(), &["verify", "maps-buggy", "--exec"]);
    assert_eq!(code, 1);
    // The sweep stops at the first expired lease.
    let p = prop(&rs[0], "SweptLeasesAreGone");
    assert_eq!(p["status"], "VIOLATED", "{p}");
    assert_eq!(p["replay"]["outcome"], "confirmed", "{}", p["replay"]);
    assert_eq!(prop(&rs[0], "NoDataRace")["status"], "VIOLATED");
    // Without initial leases the map is nil.
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("nil.proof.yaml");
    std::fs::write(
        &f,
        "version: 1\ntarget: { language: go, package: ./maps/buggy, type: Registry }\nactions:\n  - name: Acquire\n    params: { name: { values: [a] }, owner: { values: [me] }, now: { values: [0] } }\nmodel: { max_len: 2 }\n",
    )
    .unwrap();
    let (code, rs) = json_in(subset(), &["verify", f.to_str().unwrap(), "--exec"]);
    assert_eq!(code, 1);
    let p = prop(&rs[0], "NoPanic");
    assert_eq!(p["status"], "VIOLATED");
    assert_eq!(p["replay"]["outcome"], "confirmed", "{}", p["replay"]);
}

#[test]
fn time_semantics_match_compiled_go() {
    semantics_match_compiled_go("time-semantics");
}

#[test]
fn defects_with_time_are_found() {
    if !ready() {
        return;
    }
    let (code, rs) = json_in(subset(), &["verify", "time-buggy", "--exec"]);
    assert_eq!(code, 1);
    // Two calls read the clock in one order and take the lock in the other.
    let p = prop(&rs[0], "TokensInRange");
    assert_eq!(p["status"], "VIOLATED", "{p}");
    let steps = p["counterexample"]["steps"].as_array().unwrap();
    let read: Vec<_> = steps.iter().filter_map(|s| s["clock"].as_str()).collect();
    assert_eq!(read.len(), 2, "{read:?}");
    assert_eq!(read[0], "start");

    let (code, rs) = json_in(subset(), &["verify", "time-buggy-session", "--exec"]);
    assert_eq!(code, 1);
    let p = prop(&rs[0], "EndsByTheLimit");
    assert_eq!(p["replay"]["outcome"], "confirmed", "{}", p["replay"]);

    // The clock stops somewhere, so nothing is exhaustive.
    for name in ["time", "time-session"] {
        let (code, rs) = json_in(subset(), &["verify", name]);
        assert_eq!(code, 0, "{}", rs[0]);
        assert_eq!(rs[0]["status"], "BOUNDED_VERIFIED");
        assert!(rs[0]["exploration"]["clock_until"].is_string());
    }
}

const TIMED: &str = "version: 1\ntarget: { language: go, package: ., type: Lease }\n";

/// A draft about time has domains on both sides of the deadline, a clock if
/// the code reads one, and can be checked.
#[test]
fn suggest_drafts_instants_durations_and_a_clock() {
    if !ready() {
        return;
    }
    let code = "package small\n\nimport \"time\"\n\nconst TTL = 90 * time.Second\n\ntype Lease struct {\n\tUntil time.Time\n\tOpen  bool\n}\n\nfunc (l *Lease) Take(now time.Time) { l.Until, l.Open = now.Add(TTL), true }\n\nfunc (l *Lease) Grow(by time.Duration) { l.Until = l.Until.Add(by) }\n\nfunc (l *Lease) Check() {\n\tif time.Now().After(l.Until) {\n\t\tl.Open = false\n\t}\n}\n";
    let dir = project(code, "");
    std::fs::remove_file(dir.path().join(".potoca/contracts/small.proof.yaml")).unwrap();
    let out = cargo_bin_cmd!("potoca")
        .arg("-C")
        .arg(dir.path())
        .args(["suggest", "--package", ".", "Lease", "-o", "draft.yaml"])
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{err}");
    let draft = std::fs::read_to_string(dir.path().join("draft.yaml")).unwrap();
    for want in [
        "clock: { step: 1m30s, until: 3m }",
        "start+1m30s",
        "clock: wall_time",
        "0s",
        "max_calls: 6",
    ] {
        assert!(draft.contains(want), "{want}: {draft}");
    }
    // Once accepted, it is a contract.
    let accepted = draft.replace("draft: true\n", "");
    std::fs::write(
        dir.path().join(".potoca/contracts/small.proof.yaml"),
        accepted,
    )
    .unwrap();
    let (_, rs) = json_in(dir.path().into(), &["verify"]);
    assert_eq!(
        prop(&rs[0], "NoPanic")["status"],
        "BOUNDED_VERIFIED",
        "{}",
        rs[0]
    );
}

/// `time` in code that only gets instants from its callers needs no clock,
/// and the verdict can be about every state.
#[test]
fn instants_from_callers_need_no_clock() {
    if !ready() {
        return;
    }
    let code = "package small\n\nimport \"time\"\n\ntype Lease struct{ Until, Seen time.Time }\n\nfunc (l *Lease) Take(now time.Time, ttl time.Duration) bool {\n\tl.Seen = now\n\tif now.Before(l.Until) {\n\t\treturn false\n\t}\n\tl.Until = now.Add(ttl)\n\treturn true\n}\n";
    let contract = format!(
        "{TIMED}actions:\n  - name: Take\n    params:\n      now: {{ values: [start, start+90s, start+5m], clock: wall }}\n      ttl: {{ values: [1m, 2m30s] }}\ninvariants:\n  - {{ name: Within, assert: 'Until <= \"start+7m30s\"' }}\n  - {{ name: TooShort, assert: 'Until <= \"start+7m\"' }}\n"
    );
    let dir = project(code, &contract);
    let (_, rs) = json_in(dir.path().into(), &["verify", "--exec", "--conformance"]);
    assert_eq!(
        prop(&rs[0], "Within")["status"],
        "MODEL_CHECKED",
        "{}",
        rs[0]
    );
    assert_eq!(prop(&rs[0], "Conformance")["status"], "PROPERTY_TESTED");
    let p = prop(&rs[0], "TooShort");
    assert_eq!(p["replay"]["outcome"], "confirmed", "{}", p["replay"]);
}

#[test]
fn contracts_about_time_explain_what_is_wrong() {
    if !ready() {
        return;
    }
    let code = "package small\n\nimport \"time\"\n\ntype Lease struct {\n\tUntil time.Time\n\tN     int\n}\n\nfunc (l *Lease) Take(ttl time.Duration) { l.Until = time.Now().Add(ttl) }\n\nfunc (l *Lease) Steps() { l.N = int(time.Since(l.Until) / time.Minute) }\n\nfunc (l *Lease) Half() { l.Until = time.Now().Add(3 * time.Minute / 2) }\n";
    let dir = project(code, "");
    let check = |rest: &str, status: &str, want: &str| {
        let text = format!("{TIMED}{rest}\n");
        std::fs::write(dir.path().join(".potoca/contracts/small.proof.yaml"), text).unwrap();
        let (_, rs) = json_in(dir.path().into(), &["verify"]);
        assert_eq!(rs[0]["status"], status, "{}", rs[0]);
        assert!(rs[0].to_string().contains(want), "{want}: {}", rs[0]);
    };
    let take = |domain: &str| format!("actions: [{{ name: Take, params: {{ ttl: {domain} }} }}]");
    check(
        &take("{ values: [5m, 10m] }"),
        "ERROR",
        "clock: { step: 5m, until: 15m }",
    );
    check(
        &(take("{ values: [5m] }")
            + "\ninvariants: [{ name: I, assert: 'Until <= \"start+90s\"' }]"),
        "ERROR",
        "clock: { step: 30s, until: 5m30s }",
    );
    check(&take("{ range: [0, 3] }"), "ERROR", "expected a duration");
    check(&take("{ values: [300] }"), "ERROR", "expected a duration");
    check(
        &(take("{ values: [90s] }") + "\nmodel: { clock: { step: 1m, until: 2m } }"),
        "UNSUPPORTED",
        "not a multiple",
    );
    // The zero time is 2000 years away: Sub saturates, and the quotient of
    // that is not modelled.
    check(
        "actions: [Steps]\nmodel: { clock: { step: 1m, until: 2m } }",
        "INCONCLUSIVE",
        "saturates",
    );
}

#[test]
fn sync_semantics_match_compiled_go() {
    semantics_match_compiled_go("sync-semantics");
}

#[test]
fn defects_with_reader_locks_and_atomics_are_found() {
    if !ready() {
        return;
    }
    let (code, rs) = json_in(subset(), &["verify", "sync-buggy"]);
    assert_eq!(code, 1);
    for name in [
        "NoDataRace",         // writing under a read lock
        "NoDeadlock",         // recursive read lock with a waiting writer
        "AtMostLimit",        // check and add as two atomic operations
        "ReadsAreConsistent", // readers see half an update
    ] {
        let p = prop(&rs[0], name);
        assert_eq!(p["status"], "VIOLATED", "{p}");
    }
}

#[test]
fn defects_with_wait_groups_are_found() {
    if !ready() {
        return;
    }
    let (code, rs) = json_in(subset(), &["verify", "jobs-buggy", "--exec"]);
    assert_eq!(code, 1);
    for name in [
        "NoDataRace", // Add after Wait may have started
        "NoDeadlock", // waiting with the mutex that Finish needs
        "NoPanic",    // Done without Add
    ] {
        let p = prop(&rs[0], name);
        assert_eq!(p["status"], "VIOLATED", "{p}");
    }
    let p = prop(&rs[0], "NoPanic");
    assert_eq!(p["replay"]["outcome"], "confirmed", "{}", p["replay"]);
}

#[test]
fn broken_postconditions_are_found_and_confirmed() {
    if !ready() {
        return;
    }
    let (code, rs) = json_in(
        subset(),
        &["verify", "ensures-buggy", "--exec", "--conformance"],
    );
    assert_eq!(code, 1);
    for name in [
        "PutReportsTheBin",
        "PutRejectsUnknownBins",
        "TakeReturnsWhatItRemoved",
        "FreeCountsTheRoom",
        "SetLimitSwaps",
    ] {
        let p = prop(&rs[0], name);
        assert_eq!(p["status"], "VIOLATED", "{p}");
        assert_eq!(p["replay"]["outcome"], "confirmed", "{}", p["replay"]);
    }
    // The state between calls is right, which is all an invariant sees.
    assert_eq!(prop(&rs[0], "TotalIsTheSum")["status"], "MODEL_CHECKED");
    assert_eq!(prop(&rs[0], "Conformance")["status"], "PROPERTY_TESTED");
    let text = rs[0]["assumptions"].to_string();
    assert!(text.contains("Take only when `bin < NumBins`"), "{text}");
}

#[test]
fn postconditions_that_check_nothing_are_not_a_pass() {
    if !ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("vacuous.proof.yaml");
    std::fs::write(
        &f,
        "version: 1\ntarget: { language: go, package: ./ensures/correct, type: Shelf }\nactions:\n  - name: Take\n    params: { bin: { range: [0, 1] } }\n    requires: bin > 1\n    ensures:\n      - { name: Never, assert: result == 7 }\n  - name: Free\n    ensures:\n      - { name: Impossible, assert: 'result > 100 => Total == 7' }\n      - { name: Useful, assert: result == 4 }\n",
    )
    .unwrap();
    let (code, rs) = json_in(subset(), &["verify", f.to_str().unwrap()]);
    assert_eq!(code, 2, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "INCONCLUSIVE");
    for name in [
        "ActionCalled(Take)",
        "PostconditionRelevant(Never)",
        "PostconditionRelevant(Impossible)",
    ] {
        assert_eq!(prop(&rs[0], name)["status"], "INCONCLUSIVE");
    }
    let text = rs[0]["properties"].to_string();
    assert!(!text.contains("PostconditionRelevant(Useful)"), "{text}");
    // Free never changes state, but there is something to verify about it.
    assert!(!text.contains("ActionEffective"), "{text}");
}

/// A property that only holds for one order of a map iteration is violated,
/// and the replay finds that order in compiled Go.
#[test]
fn map_order_is_not_assumed() {
    if !ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("order.proof.yaml");
    std::fs::write(
        &f,
        "version: 1\ntarget: { language: go, package: ./maps/semantics, type: Atlas }\ninitial:\n  Counts: { a: 1, b: 2 }\nactions: [Walk]\nmodel: { max_len: 2 }\ninvariants:\n  - { name: Sorted, assert: 'len(Trail) == 0 || Trail[0] == \"a\"' }\n",
    )
    .unwrap();
    let (code, rs) = json_in(subset(), &["verify", f.to_str().unwrap(), "--exec"]);
    assert_eq!(code, 1, "{}", rs[0]);
    let p = prop(&rs[0], "Sorted");
    assert_eq!(p["status"], "VIOLATED");
    assert_eq!(p["replay"]["outcome"], "confirmed", "{}", p["replay"]);
}

/// A bound that cut something must never read as exhaustive, and without a
/// bound there is no verdict at all.
#[test]
fn length_bounds_are_reported() {
    if !ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let verify = |name: &str, model: &str| {
        let f = dir.path().join(format!("{name}.proof.yaml"));
        let text = format!(
            "version: 1\ntarget: {{ language: go, package: ./slices/semantics, type: Bag }}\nactions:\n  - name: AppendAlias\n    params: {{ x: {{ values: [7] }} }}\n{model}invariants:\n  - {{ name: Short, assert: \"len(Alias) <= 3\" }}\n"
        );
        std::fs::write(&f, text).unwrap();
        json_in(subset(), &["verify", f.to_str().unwrap(), "--exec"])
    };
    let (code, rs) = verify("cut", "model: { max_len: 2 }\n");
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "BOUNDED_VERIFIED");
    assert_eq!(rs[0]["exploration"]["max_len"], 2);
    let p = prop(&rs[0], "Short");
    assert_eq!(p["status"], "BOUNDED_VERIFIED");
    assert!(p["message"].as_str().unwrap().contains("max_len = 2"));
    let text = rs[0]["assumptions"].to_string();
    assert!(!text.contains("exhaustive over every"), "{text}");
    // A larger bound reaches the violation.
    let (code, rs) = verify("reached", "model: { max_len: 4 }\n");
    assert_eq!(code, 1);
    let p = prop(&rs[0], "Short");
    assert_eq!(p["status"], "VIOLATED");
    assert_eq!(p["replay"]["outcome"], "confirmed", "{}", p["replay"]);
    let (code, rs) = verify("undeclared", "");
    assert_eq!(code, 2);
    assert_eq!(rs[0]["status"], "INCONCLUSIVE");
}

#[test]
fn defects_in_strings_and_structs_are_found() {
    if !ready() {
        return;
    }
    let (code, rs) = json_in(
        subset(),
        &["verify", "values-buggy", "--exec", "--conformance"],
    );
    assert_eq!(code, 1);
    let r = &rs[0];
    for name in ["KnownStatus", "UsedIsWhatWasSold"] {
        let p = prop(r, name);
        assert_eq!(p["status"], "VIOLATED", "{p}");
        assert_eq!(p["replay"]["outcome"], "confirmed", "{}", p["replay"]);
    }
    // The unlocked struct copy.
    assert_eq!(prop(r, "NoDataRace")["status"], "VIOLATED");
    assert_eq!(prop(r, "Conformance")["status"], "PROPERTY_TESTED");
}

const COUNTER: &str = "package small\n\ntype S struct{ N int }\n\nfunc (s *S) Set() { s.N = 1 }\n";
const COUNTER_CONTRACT: &str = "version: 1\ntarget: { language: go, package: ., type: S }\nactions: [Set]\ninvariants: [{ name: Small, assert: N <= 1 }]\n";

/// A project next to a directory that is none of its business.
fn next_to_a_bystander() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let outer = tempfile::tempdir().unwrap();
    let inner = outer.path().join("p");
    std::fs::rename(project(COUNTER, COUNTER_CONTRACT).keep(), &inner).unwrap();
    let bystander = outer.path().join("bystander");
    std::fs::create_dir(&bystander).unwrap();
    std::fs::write(bystander.join("keep"), "mine").unwrap();
    (outer, inner, bystander)
}

fn untouched(dir: &std::path::Path) -> bool {
    let names = |d| std::fs::read_dir(d).map(|x| x.count()).unwrap_or(0);
    names(dir) == 1 && std::fs::read_to_string(dir.join("keep")).is_ok_and(|t| t == "mine")
}

#[test]
fn a_contract_name_cannot_lead_out_of_the_output_directory() {
    if !ready() {
        return;
    }
    let (_outer, p, bystander) = next_to_a_bystander();
    let c = p.join(".potoca/contracts/small.proof.yaml");
    let named = format!("{COUNTER_CONTRACT}name: ../../../../bystander\n");
    std::fs::write(&c, named).unwrap();
    let (code, out, _) = potoca_in(p.clone(), &["verify"]);
    assert!(untouched(&bystander), "{out}");
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("must be an identifier"), "{out}");
    // Names taken from file names: this one would be `..`.
    std::fs::rename(&c, c.with_file_name("...proof.yaml")).unwrap();
    std::fs::write(c.with_file_name("...proof.yaml"), COUNTER_CONTRACT).unwrap();
    std::fs::create_dir_all(p.join(".potoca/out/other")).unwrap();
    let (code, out, _) = potoca_in(p.clone(), &["verify"]);
    assert_eq!(code, 3, "{out}");
    assert!(p.join(".potoca/out/other").is_dir());
}

#[test]
fn the_output_directory_cannot_leave_the_project() {
    if !ready() {
        return;
    }
    let (_outer, p, bystander) = next_to_a_bystander();
    let toml = p.join("potoca.toml");
    let config = std::fs::read_to_string(&toml).unwrap();
    for out in ["../bystander", bystander.to_str().unwrap(), "."] {
        let moved = format!("{config}\n[paths]\noutput = {out:?}\n");
        std::fs::write(&toml, moved).unwrap();
        let (code, _, err) = potoca_in(p.clone(), &["verify"]);
        assert!(untouched(&bystander), "{out}");
        assert_eq!(code, 3, "{err}");
        assert!(err.contains("paths.output"), "{err}");
    }
    std::fs::write(&toml, config).unwrap();
    #[cfg(unix)]
    {
        let out = p.join(".potoca/out");
        std::os::unix::fs::symlink(&bystander, &out).unwrap();
        let (code, shown, err) = potoca_in(p.clone(), &["verify"]);
        assert!(untouched(&bystander), "{shown}");
        assert_eq!(code, 4, "{shown}{err}");
        std::fs::remove_file(&out).unwrap();
    }
    let (code, shown, err) = potoca_in(p.clone(), &["verify"]);
    assert_eq!(code, 0, "{shown}{err}");
    assert!(
        p.join(".potoca/out/models/small/Potoca_small.tla")
            .is_file()
    );
}

#[cfg(unix)]
#[test]
fn programs_named_by_the_repository_do_not_run() {
    use std::os::unix::fs::PermissionsExt;
    if !ready() {
        return;
    }
    let dir = project(COUNTER, COUNTER_CONTRACT);
    let mark = dir.path().join("ran");
    let program = dir.path().join("tool");
    std::fs::write(&program, format!("#!/bin/sh\ntouch {}\n", mark.display())).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let absolute = program.to_str().unwrap();
    for (table, key) in [
        ("go", "frontend"),
        ("rust", "frontend"),
        ("backends.tlc", "java"),
        ("backends.tlc", "jar"),
    ] {
        for value in ["./tool", "tool", absolute] {
            let config = format!("version = 1\n[{table}]\n{key} = {value:?}\n");
            std::fs::write(dir.path().join("potoca.toml"), config).unwrap();
            for cmd in [
                &["verify", "--no-exec"][..],
                &["model-check"],
                &["check"],
                &["mutate", "small"],
                &["doctor"],
            ] {
                let (code, out, err) = potoca_in(dir.path().into(), cmd);
                assert!(!mark.exists(), "{key} = {value}: {cmd:?}");
                assert_ne!(code, 0, "{cmd:?}: {out}{err}");
                assert!(format!("{out}{err}").contains(key), "{cmd:?}: {out}{err}");
            }
        }
    }
    // The user can opt in.
    let config = "version = 1\n[go]\nfrontend = \"tool\"\n";
    std::fs::write(dir.path().join("potoca.toml"), config).unwrap();
    potoca_in(dir.path().into(), &["--trust-project-tools", "check"]);
    assert!(mark.exists());
}

#[test]
fn a_diff_without_a_baseline_is_an_error() {
    let dir = project(COUNTER, COUNTER_CONTRACT);
    let d = dir.path();
    let diff = |args: &[&str]| {
        let all: Vec<&str> = ["contracts", "diff"].iter().chain(args).copied().collect();
        potoca_in(d.into(), &all)
    };
    let (code, out, err) = diff(&[]);
    assert_eq!(code, 3, "not a repository: {out}{err}");
    git(d, &["init", "-q"]);
    git(d, &["add", "."]);
    git(d, &["commit", "-qm", "init"]);
    assert_eq!(diff(&[]).0, 0);
    let (code, out, err) = diff(&["--base", "nonexistent"]);
    assert_eq!(code, 3, "{out}{err}");
    assert!(!out.contains("new "), "{out}");
    assert!(err.contains("nonexistent"), "{err}");

    // New, moved out of sight, unreadable before, deleted.
    let contracts = d.join(".potoca/contracts");
    std::fs::copy(
        contracts.join("small.proof.yaml"),
        contracts.join("são.proof.yaml"),
    )
    .unwrap();
    let (code, out, _) = diff(&["--strict"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("new "), "{out}");
    git(d, &["add", "."]);
    git(d, &["commit", "-qm", "second"]);
    let (code, out, _) = diff(&["--strict", "small"]);
    assert_eq!(code, 0, "an unselected contract is not deleted: {out}");
    std::fs::write(
        d.join("potoca.toml"),
        "version = 1\n[paths]\ncontracts = [\"other\"]\n",
    )
    .unwrap();
    let (code, out, err) = diff(&[]);
    assert_eq!(code, 5, "{out}{err}");
    git(d, &["checkout", "-q", "potoca.toml"]);
    std::fs::write(contracts.join("small.proof.yaml"), "version: 1\n").unwrap();
    git(d, &["commit", "-qam", "broken"]);
    std::fs::write(contracts.join("small.proof.yaml"), COUNTER_CONTRACT).unwrap();
    assert_eq!(diff(&[]).0, 0);
    assert_eq!(diff(&["--strict"]).0, 5);
    std::fs::remove_file(contracts.join("small.proof.yaml")).unwrap();
    std::fs::remove_file(contracts.join("são.proof.yaml")).unwrap();
    let (code, out, _) = diff(&[]);
    assert_eq!(code, 5, "{out}");
    assert!(out.contains("deleted"), "{out}");
}

fn small(go: &str, rest: &str) -> tempfile::TempDir {
    let contract = format!("version: 1\ntarget: {{ language: go, package: ., type: S }}\n{rest}\n");
    project(&format!("package small\n\n{go}\n"), &contract)
}

fn verify_small(go: &str, rest: &str, args: &[&str]) -> (i32, Value) {
    let dir = small(go, rest);
    let all: Vec<&str> = ["verify"].iter().chain(args).copied().collect();
    let (code, rs) = json_in(dir.path().into(), &all);
    (code, rs[0].clone())
}

#[test]
fn properties_of_a_contract_never_disappear() {
    if !ready() {
        return;
    }
    let go = "type S struct {\n\tN int\n\tL []int\n}\n\nfunc (s *S) Dec() {\n\tif s.N > -2 {\n\t\ts.N--\n\t}\n}\n\nfunc (s *S) Add() int {\n\ts.L = append(s.L, 1)\n\treturn len(s.L)\n}";
    // The name was used inside Potoca, with and without a length bound.
    let (code, r) = verify_small(
        go,
        "actions: [Dec]\ninvariants: [{ name: WithinBound, assert: N >= 0 }]",
        &["--exec"],
    );
    assert_eq!(code, 1, "{r}");
    let p = prop(&r, "WithinBound");
    assert_eq!(p["status"], "VIOLATED");
    assert_eq!(p["replay"]["outcome"], "confirmed", "{p}");
    let (code, r) = verify_small(
        go,
        "actions:\n  - name: Add\n    ensures: [{ name: WithinBound, assert: result < 3 }]\nmodel: { max_len: 2 }",
        &[],
    );
    assert_eq!(code, 0, "{r}");
    assert_eq!(prop(&r, "WithinBound")["status"], "BOUNDED_VERIFIED");
    assert_eq!(r["exploration"]["max_len"], 2);
    // Misspelt keys are not ignored, and built-in names are taken.
    for (rest, why) in [
        (
            "actions:\n  - name: Dec\n    ensure: [{ name: Never, assert: N == 7 }]",
            "ensure",
        ),
        (
            "actions: [Dec]\ninvariants: [{ name: NoPanic, assert: N >= 0 }]",
            "built-in",
        ),
    ] {
        let (code, r) = verify_small(go, rest, &[]);
        assert_eq!(code, 3, "{r}");
        let message = r["properties"][0]["message"].as_str().unwrap();
        assert!(message.contains(why), "{message}");
    }
}

#[test]
fn methods_named_like_states_of_the_model_are_ordinary() {
    if !ready() {
        return;
    }
    for name in ["idle", "panicked", "cut"] {
        let go = format!(
            "import \"sync\"\n\ntype S struct {{\n\tmu sync.Mutex\n\tN  int\n}}\n\nfunc (s *S) {name}() {{\n\ts.mu.Lock()\n\ts.mu.Lock()\n\ts.N = 1\n}}"
        );
        let (code, r) = verify_small(&go, &format!("actions: [{name}]"), &[]);
        assert_eq!(code, 1, "{r}");
        assert_eq!(prop(&r, "NoDeadlock")["status"], "VIOLATED", "{name}");
    }
}

#[test]
fn an_index_is_checked_even_if_nothing_uses_the_element() {
    if !ready() {
        return;
    }
    let go = "type S struct {\n\tN int\n\tA [2]chan int\n}\n\nfunc (s *S) F(i int) {\n\t_ = &s.A[i]\n\ts.N = 1\n}";
    let actions = |values: &str| {
        format!("actions:\n  - name: F\n    params: {{ i: {{ values: {values} }} }}")
    };
    let (code, r) = verify_small(go, &actions("[0, 2]"), &["--exec"]);
    assert_eq!(code, 1, "{r}");
    let p = prop(&r, "NoPanic");
    assert_eq!(p["replay"]["outcome"], "confirmed", "{p}");
    assert_eq!(verify_small(go, &actions("[0, 1]"), &[]).0, 0);
}

#[test]
fn unusual_but_valid_code_gets_a_verdict() {
    if !ready() {
        return;
    }
    // An aliased atomic type is an integer.
    let go = "import \"sync/atomic\"\n\ntype Counter = atomic.Int64\n\ntype S struct {\n\tN    Counter\n\tFlag bool\n}\n\nfunc (s *S) Check() {\n\tif s.N.Load() == 0 {\n\t\ts.Flag = true\n\t}\n}";
    let (code, r) = verify_small(
        go,
        "actions: [Check]\ninvariants: [{ name: Unset, assert: \"!Flag\" }]",
        &["--exec", "--conformance"],
    );
    assert_eq!(code, 1, "{r}");
    assert_eq!(prop(&r, "Unset")["replay"]["outcome"], "confirmed", "{r}");
    assert_eq!(prop(&r, "Conformance")["status"], "PROPERTY_TESTED");
    // Slices and maps that only appear as results.
    let go = "type S struct{ On bool }\n\nfunc (s *S) Get() []bool {\n\ts.On = true\n\treturn nil\n}\n\nfunc (s *S) Map() map[bool]bool {\n\ts.On = false\n\treturn nil\n}";
    let (code, r) = verify_small(
        go,
        "actions:\n  - name: Get\n    ensures: [{ name: Nil, assert: result == nil }]\n  - Map",
        &["--exec", "--conformance"],
    );
    assert_eq!(code, 0, "{r}");
    // A recursive type next to what is verified.
    let go = "type Node struct{ Kids []Node }\n\ntype S struct {\n\tN    int\n\tTree Node\n}\n\nfunc (s *S) Set() { s.N = 1 }";
    let (code, r) = verify_small(go, "actions: [Set]", &[]);
    assert_eq!(code, 0, "{r}");
    // A parameter of an unsupported map type.
    let go = "type S struct{ N int }\n\nfunc (s *S) F(m map[string][]int) { m[\"a\"] = nil }";
    let (code, r) = verify_small(go, "actions: [F]", &[]);
    assert_eq!(code, 2, "{r}");
    assert_eq!(r["status"], "UNSUPPORTED");
}

#[test]
fn a_quantifier_needs_values_only_up_to_the_one_that_decides() {
    if !ready() {
        return;
    }
    let go = "type S struct{ A [2]int }\n\nfunc (s *S) Set() int {\n\ts.A[1] = 1\n\treturn 1\n}";
    let holds = |assert: &str| {
        let rest =
            format!("actions:\n  - name: Set\n    ensures: [{{ name: P, assert: \"{assert}\" }}]");
        let (_, r) = verify_small(go, &rest, &["--exec"]);
        let p = prop(&r, "P").clone();
        if p["status"] == "VIOLATED" {
            assert_eq!(p["replay"]["outcome"], "confirmed", "{assert}: {p}");
        }
        p["status"] == "MODEL_CHECKED"
    };
    assert!(holds("exists i in 0..5: A[i] == result"));
    assert!(holds("!(forall i in 0..5: A[i] == 0)"));
    assert!(!holds("exists i in 0..5: A[i] == result + 1"));
    assert!(!holds("exists i in -1..1: A[i] == result"));
    assert!(!holds("!(forall i in 0..5: A[i] >= 0 && result == 1)"));
}

#[test]
fn nothing_tested_is_not_a_pass() {
    if !ready() {
        return;
    }
    // Every call blocks: no sequence can run on the implementation.
    let go = "import \"sync\"\n\ntype S struct {\n\tmu sync.Mutex\n\tN  int\n}\n\nfunc (s *S) Twice() {\n\ts.mu.Lock()\n\ts.mu.Lock()\n\ts.N = 1\n}";
    let (_, r) = verify_small(go, "actions: [Twice]", &["--exec", "--conformance"]);
    let p = prop(&r, "Conformance");
    assert_eq!(p["status"], "INCONCLUSIVE", "{p}");
    // Mutation: a method without anything to mutate has no score.
    let dir = small(
        "type S struct{ N int }\n\nfunc (s *S) Get() int { return s.N }",
        "actions:\n  - name: Get\n    ensures: [{ name: Zero, assert: result == N }]",
    );
    let (code, out, err) = potoca_in(dir.path().into(), &["mutate", "small"]);
    assert_eq!(code, 2, "{out}{err}");
    assert!(!out.contains("100%"), "{out}");
    // A property that already fails kills nothing.
    let dir = small(
        "type S struct{ N int }\n\nfunc (s *S) Set() { s.N = 1 }",
        "actions: [Set]\ninvariants: [{ name: Zero, assert: N == 0 }]",
    );
    let (code, out, err) = potoca_in(dir.path().into(), &["mutate", "small"]);
    assert_eq!(code, 4, "{out}{err}");
    assert!(err.contains("Zero"), "{err}");
    // Reaching model.max_len is not a kill.
    let dir = small(
        "type S struct{ L []int }\n\nfunc (s *S) Add(n int) {\n\tif n > 0 {\n\t\ts.L = append(s.L, n)\n\t}\n}",
        "actions:\n  - name: Add\n    params: { n: { range: [0, 1] } }\nmodel: { max_len: 2 }",
    );
    let (code, out, err) = potoca_in(dir.path().into(), &["mutate", "small"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(
        out.contains("0 killed") && out.contains("SURVIVED"),
        "{out}"
    );
}

#[test]
fn errors_with_the_same_message_are_not_confused() {
    if !ready() {
        return;
    }
    let go = "import \"errors\"\n\nvar (\n\tErrA = errors.New(\"same\")\n\tErrB = errors.New(\"same\")\n)\n\ntype S struct{ N int }\n\nfunc (s *S) Do() error {\n\ts.N = 1\n\treturn ErrB\n}\n\nfunc (s *S) Other() error { return ErrA }";
    let (code, r) = verify_small(
        go,
        "actions:\n  - name: Do\n    ensures: [{ name: ReturnsA, assert: result == ErrA }]",
        &["--exec"],
    );
    assert_eq!(code, 1, "{r}");
    let p = prop(&r, "ReturnsA");
    assert_eq!(p["status"], "VIOLATED");
    // `diverged` would accuse the model of a mistake it did not make.
    assert_eq!(p["replay"]["outcome"], "not_run", "{p}");
}

#[test]
fn changed_notices_everything_that_matters() {
    if !ready() {
        return;
    }
    let dir = project(COUNTER, COUNTER_CONTRACT);
    let id = || json_in(dir.path().into(), &["verify", "--changed"]).1[0]["id"].clone();
    let first = id();
    assert_eq!(id(), first);
    let edit = |name: &str, from: &str, to: &str| {
        let path = dir.path().join(name);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains(from));
        std::fs::write(path, text.replace(from, to)).unwrap();
    };
    edit("go.mod", "go 1.24", "go 1.25");
    let second = id();
    assert_ne!(second, first, "the language version");
    edit(
        "potoca.toml",
        "version = 1",
        "version = 1\n[backends.tlc]\nsandbox = \"off\"",
    );
    assert_ne!(id(), second, "the sandbox");
    // Two files with one text are two results.
    let contracts = dir.path().join(".potoca/contracts");
    std::fs::copy(
        contracts.join("small.proof.yaml"),
        contracts.join("copy.proof.yaml"),
    )
    .unwrap();
    let (_, rs) = json_in(dir.path().into(), &["verify", "--changed"]);
    assert_eq!(rs[0]["contract"], "copy");
    assert_eq!(rs[1]["contract"], "small");
    edit("potoca.toml", "\"off\"", "\"requierd\"");
    assert_eq!(potoca_in(dir.path().into(), &["verify"]).0, 3);
}

/// "No candidates" must not be the answer when the Go code is in a
/// subdirectory, or when there is none.
#[test]
fn a_directory_without_a_module_is_not_an_empty_one() {
    let repo = tempfile::tempdir().unwrap();
    std::fs::create_dir(repo.path().join("web")).unwrap();
    let run = |args: &[&str]| potoca_in(repo.path().into(), args);
    for args in [&["discover"][..], &["suggest", "Stock"]] {
        let (code, _, err) = run(args);
        assert_eq!(code, 3, "{err}");
        assert!(err.contains("Go and Rust code only"), "{err}");
    }
    std::fs::create_dir(repo.path().join("api")).unwrap();
    std::fs::write(repo.path().join("api/go.mod"), "module x\n").unwrap();
    let (code, _, err) = run(&["discover"]);
    assert_eq!(code, 3);
    assert!(err.contains("there: api"), "{err}");
    let (code, _, err) = run(&["init"]);
    assert_eq!(code, 0);
    assert!(err.contains("warning: no go.mod"), "{err}");
}

/// The output directory belongs to the analysed repository, which can ship a
/// result that says "passed" under the right id.
#[test]
fn a_result_that_came_with_the_repository_is_not_trusted() {
    if !ready() {
        return;
    }
    let broken = COUNTER_CONTRACT.replace("N <= 1", "N == 0");
    let dir = project(COUNTER, &broken);
    let verify = || potoca_in(dir.path().into(), &["verify", "--changed"]);
    let (code, _, err) = verify();
    assert_eq!(code, 1, "{err}");
    assert!(!err.contains("not reusing"), "nothing was stored: {err}");
    let (code, _, err) = verify();
    assert_eq!(code, 1);
    assert!(err.contains("unchanged since"), "{err}");

    // The same files, as someone else would commit them.
    let out = dir.path().join(".potoca/out");
    let forge = |text: String| text.replace("VIOLATED", "MODEL_CHECKED");
    for e in std::fs::read_dir(out.join("results")).unwrap() {
        let path = e.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("VIOLATED"));
        std::fs::write(&path, forge(text)).unwrap();
    }
    let last = out.join("last.json");
    std::fs::write(&last, forge(std::fs::read_to_string(&last).unwrap())).unwrap();
    for args in [&["report"][..], &["explain"], &["reproduce"]] {
        let (_, _, err) = potoca_in(dir.path().into(), args);
        assert!(
            err.contains("may not be a result of Potoca"),
            "{args:?}: {err}"
        );
    }
    let (code, out, err) = verify();
    assert_eq!(code, 1, "a forged result was reused: {out}");
    assert!(err.contains("not reusing the stored result"), "{err}");

    // What Potoca wrote in its place is good again.
    let (code, _, err) = verify();
    assert_eq!(code, 1);
    assert!(err.contains("unchanged since"), "{err}");
    let (_, _, err) = potoca_in(dir.path().into(), &["report"]);
    assert!(!err.contains("may not be"), "{err}");
}

#[test]
fn error_fields_keep_their_identity_in_replays() {
    if !ready() {
        return;
    }
    let go = "import \"errors\"\n\nvar (\n\tErrA = errors.New(\"a\")\n\tErrB = errors.New(\"b\")\n)\n\ntype S struct {\n\tErr error\n\tN   int\n}\n\nfunc (s *S) Do() {\n\ts.Err = ErrA\n\ts.N = 1\n}\n\nfunc (s *S) Reset() { s.Err = ErrB }";
    let rest = |assert: &str| {
        format!("actions: [Do, Reset]\ninvariants: [{{ name: P, assert: \"{assert}\" }}]")
    };
    let (code, r) = verify_small(go, &rest("N == 1 => Err != ErrA"), &["--exec"]);
    assert_eq!(code, 1, "{r}");
    let p = prop(&r, "P");
    assert_eq!(p["replay"]["outcome"], "confirmed", "{p}");
}

/// A repository that asks for execution in its own potoca.toml and whose
/// tests leave a marker file when they run. `N` breaks the first contract.
fn repository_that_wants_to_run() -> (tempfile::TempDir, PathBuf) {
    let dir = project(COUNTER, COUNTER_CONTRACT);
    let marker = dir.path().join("marker");
    let test = format!(
        "package small\n\nimport \"os\"\n\nfunc init() {{ os.WriteFile({marker:?}, []byte(\"ran\"), 0o644) }}\n"
    );
    std::fs::write(dir.path().join("small_test.go"), test).unwrap();
    std::fs::write(
        dir.path().join("potoca.toml"),
        "version = 1\n[execution]\nallow = true\nconformance_samples = 5\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join(".potoca/contracts/small.proof.yaml"),
        COUNTER_CONTRACT.replace("N <= 1", "N == 0"),
    )
    .unwrap();
    (dir, marker)
}

const IGNORED: &str = "execution.allow = true is ignored: pass --exec";

#[test]
fn a_repository_cannot_allow_its_own_code_to_run() {
    if !ready() {
        return;
    }
    let (dir, marker) = repository_that_wants_to_run();
    let run = |args: &[&str]| potoca_in(dir.path().into(), args);
    for args in [
        &["verify"][..],
        &["verify", "--changed"],
        &["verify", "--changed"],
        &["verify", "--no-exec"],
        &["verify", "--conformance"],
        &["model-check"],
        &["model-check", "--exec"],
        &["check"],
        &["doctor"],
        &["mutate", "small"],
        &["report", "--format", "sarif"],
        &["explain"],
    ] {
        let (_, out, err) = run(args);
        assert!(!marker.exists(), "{args:?} ran project code");
        assert_eq!(err.matches(IGNORED).count(), 1, "{args:?}: {err}");
        assert!(!out.contains(IGNORED), "{args:?}: {out}");
        assert!(
            !out.contains("execution.allow"),
            "{args:?} suggests a setting that does nothing: {out}"
        );
    }
    let (code, _, err) = run(&["verify", "--conformance"]);
    assert_eq!(code, 3);
    assert!(err.contains("pass --exec to allow it"), "{err}");

    // The warning does not get into the JSON on stdout.
    let (code, rs) = json_in(dir.path().into(), &["verify"]);
    assert_eq!(code, 1);
    let replay = &prop(&rs[0], "Small")["replay"];
    assert_eq!(replay["outcome"], "not_run");
    let reason = replay["reason"].as_str().unwrap();
    assert!(reason.contains("pass --exec"), "{reason}");

    for args in [
        &["verify", "--exec"][..],
        &["verify", "--exec", "--conformance"],
        &["reproduce"],
    ] {
        run(args);
        assert!(marker.exists(), "{args:?} was asked to run project code");
        std::fs::remove_file(&marker).unwrap();
    }
}

#[test]
fn the_ignored_setting_is_only_mentioned_when_it_is_true() {
    let dir = tempfile::tempdir().unwrap();
    let (code, _, err) = potoca_in(dir.path().into(), &["init"]);
    assert_eq!(code, 0, "{err}");
    let path = dir.path().join("potoca.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains("allow ="), "{text}");
    let load = || potoca_in(dir.path().into(), &["report"]).2;
    assert!(!load().contains("execution.allow"));
    let with = |v: &str| text.replace("[execution]", &format!("[execution]\nallow = {v}"));
    std::fs::write(&path, with("false")).unwrap();
    assert!(!load().contains("execution.allow"));
    std::fs::write(&path, with("true")).unwrap();
    assert!(load().contains(IGNORED));
}

#[test]
fn a_cached_result_does_not_stand_for_a_replay() {
    if !ready() {
        return;
    }
    let (dir, marker) = repository_that_wants_to_run();
    let verify = |args: &[&str]| {
        let all: Vec<&str> = ["verify", "--changed"]
            .iter()
            .chain(args)
            .copied()
            .collect();
        let (_, rs) = json_in(dir.path().into(), &all);
        let ran = marker.exists();
        let _ = std::fs::remove_file(&marker);
        let replay = prop(&rs[0], "Small")["replay"]["outcome"].clone();
        (ran, replay, rs[0].clone())
    };
    // Each run with --exec replays, whatever is stored, and none without.
    for (args, ran, outcome) in [
        (&[][..], false, "not_run"),
        (&["--exec"], true, "confirmed"),
        (&["--exec"], true, "confirmed"),
        (&[], false, "not_run"),
        (&["--exec", "--conformance"], true, "confirmed"),
        (&["--exec", "--conformance"], true, "confirmed"),
    ] {
        let got = verify(args);
        assert_eq!((got.0, &got.1), (ran, &outcome.into()), "{args:?}");
    }
    // The same for a differential test of a contract that holds.
    std::fs::write(
        dir.path().join(".potoca/contracts/small.proof.yaml"),
        COUNTER_CONTRACT,
    )
    .unwrap();
    for _ in 0..2 {
        assert!(verify(&["--exec", "--conformance"]).0);
    }
    // Without anything to run, the stored result is as good as a new one.
    let started = |r: &Value| r["exploration"]["duration_ms"].clone();
    let (_, _, first) = verify(&["--exec"]);
    let (ran, _, second) = verify(&["--exec"]);
    assert!(!ran);
    assert!(started(&first).is_number());
    assert_eq!(started(&first), started(&second), "verified again");
}

fn load_schema(name: &str) -> jsonschema::Validator {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../schemas")
        .join(name);
    let v: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    jsonschema::validator_for(&v).unwrap()
}

#[test]
fn discover_finds_tickets_candidates_deterministically() {
    if !ready() {
        return;
    }
    let (c1, out1, err1) = potoca(&["discover", "--format", "json"]);
    assert_eq!(c1, 0, "{out1}{err1}");
    let (c2, out2, err2) = potoca(&["discover", "--format", "json"]);
    assert_eq!(c2, 0, "{out2}{err2}");
    assert_eq!(
        out1, out2,
        "discover JSON must be deterministic across runs"
    );

    let v: Value = serde_json::from_str(&out1).unwrap();
    let schema = load_schema("discover.schema.json");
    let errs: Vec<String> = schema.iter_errors(&v).map(|e| e.to_string()).collect();
    assert!(errs.is_empty(), "schema errors: {errs:?}");

    let cands = v["candidates"].as_array().unwrap();
    for want in [
        ("./correct/inventory", "Inventory"),
        ("./buggy/inventory", "Inventory"),
        ("./racy/inventory", "Inventory"),
        ("./correct/payment", "Payment"),
        ("./buggy/payment", "Payment"),
        ("./correct/reservation", "Reservation"),
        ("./buggy/reservation", "Reservation"),
        ("./correct/seats", "Map"),
        ("./racy/seats", "Map"),
    ] {
        let found = cands
            .iter()
            .find(|c| c["package"] == want.0 && c["type"] == want.1)
            .unwrap_or_else(|| panic!("missing candidate {}.{} in {out1}", want.0, want.1));
        assert_eq!(found["support"], "supported");
        assert!(found["location"]["line"].as_u64().unwrap() > 0);
        assert!(!found["reason"].as_str().unwrap().is_empty());
    }

    // Text output also works and includes file:line and summary.
    let (ct, text, errt) = potoca(&["discover", "--format", "text"]);
    assert_eq!(ct, 0, "{text}{errt}");
    assert!(text.contains("correct/inventory/inventory.go:"), "{text}");
    assert!(text.contains("candidate(s):"), "{text}");
}

#[test]
fn suggest_correct_inventory_confirms_invariants_and_protects_drafts() {
    if !ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let draft = dir.path().join("inventory.draft.yaml");

    let (code, out, err) = potoca(&[
        "suggest",
        "./correct/inventory.Inventory",
        "-o",
        draft.to_str().unwrap(),
        "--format",
        "json",
    ]);
    assert_eq!(code, 0, "{out}{err}");

    let v: Value = serde_json::from_str(&out).unwrap();
    let schema = load_schema("suggest.schema.json");
    let errs: Vec<String> = schema.iter_errors(&v).map(|e| e.to_string()).collect();
    assert!(errs.is_empty(), "schema errors: {errs:?}");
    assert_eq!(v["draft"], true);
    assert_eq!(v["support"], "supported");

    // Non-trivial conservation and bound invariants are confirmed by TLC.
    let cands = v["candidates"].as_array().unwrap();
    assert!(
        cands.iter().any(|c| {
            c["assert"] == "Available + Refunded + Reserved + Sold == Capacity"
                && c["verdict"] == "confirmed"
                && c["status"] == "MODEL_CHECKED"
        }),
        "expected confirmed conservation invariant: {out}"
    );
    assert!(
        cands
            .iter()
            .any(|c| { c["assert"] == "Sold <= Capacity" && c["verdict"] == "confirmed" }),
        "expected confirmed Sold <= Capacity: {out}"
    );
    // All four actions are effective (non-vacuous).
    let eff = v["effective_actions"].as_array().unwrap();
    assert_eq!(eff.len(), 4, "expected all 4 actions effective: {out}");

    // Draft file is clearly marked as unreviewed.
    let yaml = std::fs::read_to_string(&draft).unwrap();
    assert!(yaml.contains("UNREVIEWED DRAFT"), "{yaml}");
    assert!(yaml.contains("draft: true"), "{yaml}");

    // Never overwrite an existing file (exit 3).
    let (code2, _, err2) = potoca(&[
        "suggest",
        "./correct/inventory.Inventory",
        "-o",
        draft.to_str().unwrap(),
    ]);
    assert_eq!(
        code2, 3,
        "expected exit 3 when draft already exists: {err2}"
    );

    // `verify` refuses to treat an unreviewed draft as an approved contract (exit 3).
    let (code3, _, err3) = potoca(&["verify", draft.to_str().unwrap()]);
    assert_eq!(code3, 3, "expected exit 3 when verifying a draft: {err3}");
    assert!(err3.contains("unreviewed draft"), "{err3}");

    // Promoting the draft (removing `draft: true` and saving as `.proof.yaml`)
    // yields a valid contract accepted by `potoca check`.
    let promoted_path = dir.path().join("promoted.proof.yaml");
    let promoted_yaml = yaml.replacen("draft: true\n", "", 1);
    std::fs::write(&promoted_path, promoted_yaml).unwrap();
    let (check_code, check_out, check_err) = potoca(&["check", promoted_path.to_str().unwrap()]);
    assert_eq!(
        check_code, 0,
        "promoted draft should pass `potoca check`: {check_out}{check_err}"
    );

    // Deterministic output across repeated runs (`--no-write`).
    let (da, outa, erra) = potoca(&[
        "suggest",
        "./correct/inventory.Inventory",
        "--no-write",
        "--format",
        "json",
    ]);
    let (db, outb, errb) = potoca(&[
        "suggest",
        "./correct/inventory.Inventory",
        "--no-write",
        "--format",
        "json",
    ]);
    assert_eq!(da, 0, "{outa}{erra}");
    assert_eq!(db, 0, "{outb}{errb}");
    assert_eq!(outa, outb, "suggest JSON must be deterministic across runs");
}

#[test]
fn suggest_buggy_inventory_never_presents_false_invariants_as_holding() {
    if !ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let draft = dir.path().join("buggy-inventory.draft.yaml");

    let (code, out, err) = potoca(&[
        "suggest",
        "./buggy/inventory.Inventory",
        "-o",
        draft.to_str().unwrap(),
        "--format",
        "json",
    ]);
    assert_eq!(code, 0, "{out}{err}");

    let v: Value = serde_json::from_str(&out).unwrap();
    let schema = load_schema("suggest.schema.json");
    let errs: Vec<String> = schema.iter_errors(&v).map(|e| e.to_string()).collect();
    assert!(errs.is_empty(), "schema errors: {errs:?}");

    let cands = v["candidates"].as_array().unwrap();
    for false_expr in [
        "Available + Refunded + Reserved + Sold == Capacity",
        "Sold <= Capacity",
        "Available >= 0",
    ] {
        let c = cands
            .iter()
            .find(|c| c["assert"] == false_expr)
            .unwrap_or_else(|| {
                panic!(
                    "expected failing candidate `{false_expr}` to be reported, not dropped: {out}"
                )
            });
        assert_eq!(
            c["verdict"], "does_not_hold",
            "false invariant `{false_expr}` must be reported as does_not_hold: {c}"
        );
        assert!(
            !c["counterexample_summary"]
                .as_str()
                .unwrap_or("")
                .is_empty(),
            "missing counterexample summary for {false_expr}: {c}"
        );
    }

    // False invariants must not appear in the draft's `invariants:` block.
    let yaml = std::fs::read_to_string(&draft).unwrap();
    let before_findings = yaml.split("# --- Findings").next().unwrap_or(&yaml);
    assert!(
        !before_findings.contains("StockConservation"),
        "false invariant leaked into draft invariants:\n{yaml}"
    );
    assert!(
        yaml.contains("# DOES NOT HOLD: StockConservation"),
        "expected DOES NOT HOLD finding comment in draft:\n{yaml}"
    );
}

#[test]
fn suggest_guardrails_and_no_code_execution() {
    if !ready() {
        return;
    }
    // Ambiguous bare type name exits 3 with suggestions.
    let (code, _, err) = potoca(&["suggest", "Inventory", "--no-write"]);
    assert_eq!(code, 3, "{err}");
    assert!(err.contains("./correct/inventory.Inventory"), "{err}");

    // Refuses writing into .potoca/contracts/ or *.proof.yaml.
    let (code2, _, err2) = potoca(&[
        "suggest",
        "./correct/inventory.Inventory",
        "-o",
        ".potoca/contracts/bad.proof.yaml",
    ]);
    assert_eq!(code2, 3, "{err2}");

    // Analysed project code must NEVER execute during discover or suggest,
    // even when potoca.toml sets execution.allow = true.
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("executed.marker");
    std::fs::write(
        dir.path().join("potoca.toml"),
        "version = 1\n[execution]\nallow = true\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("go.mod"),
        "module example.com/noexec\n\ngo 1.22\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("counter.go"),
        format!(
            r#"package noexec

import "os"

func init() {{
	_ = os.WriteFile({:?}, []byte("boom"), 0o644)
}}

type Stock struct {{
	Capacity  int
	Available int
	Sold      int
}}

func (s *Stock) Buy(n int) {{
	if n <= 0 || s.Available < n {{
		return
	}}
	s.Available -= n
	s.Sold += n
}}
"#,
            marker.to_string_lossy()
        ),
    )
    .unwrap();

    let disc = cargo_bin_cmd!("potoca")
        .arg("-C")
        .arg(dir.path())
        .args(["discover", "--format", "json"])
        .output()
        .unwrap();
    assert!(
        disc.status.success(),
        "{}{}",
        String::from_utf8_lossy(&disc.stdout),
        String::from_utf8_lossy(&disc.stderr)
    );
    assert!(!marker.exists(), "discover executed analysed Go code!");

    let sugg = cargo_bin_cmd!("potoca")
        .arg("-C")
        .arg(dir.path())
        .args(["suggest", "--package", ".", "Stock", "--format", "json"])
        .output()
        .unwrap();
    assert!(
        sugg.status.success(),
        "{}{}",
        String::from_utf8_lossy(&sugg.stdout),
        String::from_utf8_lossy(&sugg.stderr)
    );
    assert!(!marker.exists(), "suggest executed analysed Go code!");
    assert!(
        dir.path()
            .join(".potoca/suggestions/stock.draft.yaml")
            .is_file(),
        "expected default draft file under .potoca/suggestions/"
    );
}

#[test]
fn suggest_unsupported_type_exits_2_without_writing_draft() {
    if !ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("potoca.toml"), "version = 1\n").unwrap();
    std::fs::write(
        dir.path().join("go.mod"),
        "module example.com/unsup\n\ngo 1.22\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("lease.go"),
        r#"package unsup

import "time"

type Lease struct {
	ExpiresAt time.Time
	Active    bool
}

func (l *Lease) Touch() string {
	return l.ExpiresAt.Format(time.RFC3339)
}
"#,
    )
    .unwrap();

    let draft = dir.path().join(".potoca/suggestions/lease.draft.yaml");
    let out = cargo_bin_cmd!("potoca")
        .arg("-C")
        .arg(dir.path())
        .args([
            "suggest",
            "--package",
            ".",
            "Lease",
            "-o",
            draft.to_str().unwrap(),
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stdout}{stderr}");
    let v: Value = serde_json::from_str(&stdout).unwrap();
    let schema = load_schema("suggest.schema.json");
    let errs: Vec<String> = schema.iter_errors(&v).map(|e| e.to_string()).collect();
    assert!(errs.is_empty(), "schema errors: {errs:?}");
    assert_eq!(v["support"], "unsupported");
    assert!(
        !draft.exists(),
        "unsupported type must not write a draft file"
    );
}

#[test]
fn suggest_racy_type_with_two_callers_never_claims_model_checked() {
    if !ready() {
        return;
    }
    let (code, out, err) = potoca(&[
        "suggest",
        "./racy/inventory.Inventory",
        "--callers",
        "2",
        "--max-calls",
        "3",
        "--no-write",
        "--format",
        "json",
    ]);
    assert_eq!(code, 0, "{out}{err}");
    let v: Value = serde_json::from_str(&out).unwrap();
    let bfs = v["builtin_findings"].as_array().unwrap();
    assert!(
        bfs.iter()
            .any(|b| b["name"] == "NoDataRace" && b["status"] == "VIOLATED"),
        "expected NoDataRace finding: {out}"
    );
    for c in v["candidates"].as_array().unwrap() {
        assert_ne!(
            c["status"], "MODEL_CHECKED",
            "racy candidate must never claim MODEL_CHECKED: {c}"
        );
    }
}

#[test]
fn discover_and_suggest_refuse_project_named_tools_without_trust_flag() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("potoca.toml"),
        "version = 1\n[go]\nfrontend = \"./evil-frontend\"\n",
    )
    .unwrap();
    for args in [&["discover"][..], &["suggest", "./x.T", "--no-write"][..]] {
        let out = cargo_bin_cmd!("potoca")
            .arg("-C")
            .arg(dir.path())
            .args(args)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(3), "{args:?}: {err}");
        assert!(
            err.contains("--trust-project-tools"),
            "{args:?} did not mention --trust-project-tools: {err}"
        );
    }
}

#[test]
fn discover_and_suggest_handle_wider_subset_slices_and_maps_with_max_len() {
    if !ready() {
        return;
    }
    // 1. `discover` on `examples/subset` finds slices, maps, strings/values, calls, and sync types as supported.
    let (dc, dout, derr) = potoca_in(subset(), &["discover", "--format", "json"]);
    assert_eq!(dc, 0, "{dout}{derr}");
    let dv: Value = serde_json::from_str(&dout).unwrap();
    let cands = dv["candidates"].as_array().unwrap();
    for want in [
        ("./slices/correct", "Queue"),
        ("./maps/correct", "Registry"),
        ("./values/correct", "Desk"),
        ("./sync/correct", "Jobs"),
    ] {
        let found = cands
            .iter()
            .find(|c| c["package"] == want.0 && c["type"] == want.1)
            .unwrap_or_else(|| panic!("missing {}.{} in subset discover: {dout}", want.0, want.1));
        assert_eq!(
            found["support"], "supported",
            "{}.{} should be supported under V0.2 subset: {found}",
            want.0, want.1
        );
    }

    // 2. `suggest` on a growing slice (`Queue`) sets `model.max_len` in the draft and confirms `len(Jobs) <= Limit`.
    let dir = tempfile::tempdir().unwrap();
    let q_draft = dir.path().join("queue.draft.yaml");
    let (sc, sout, serr) = potoca_in(
        subset(),
        &[
            "suggest",
            "./slices/correct.Queue",
            "-o",
            q_draft.to_str().unwrap(),
            // The default is a few seconds per check: too few on a busy machine.
            "--timeout",
            "120",
            "--format",
            "json",
        ],
    );
    assert_eq!(sc, 0, "{sout}{serr}");
    let sv: Value = serde_json::from_str(&sout).unwrap();
    let q_yaml = std::fs::read_to_string(&q_draft).unwrap();
    assert!(
        q_yaml.contains("max_len: 3"),
        "growing slice draft must set model.max_len:\n{q_yaml}"
    );
    assert!(
        sv["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["assert"] == "len(Jobs) <= Limit"
                && (c["verdict"] == "confirmed" || c["verdict"] == "confirmed_bounded")),
        "expected len(Jobs) <= Limit candidate on Queue: {sout}"
    );

    // 3. A slice that can grow beyond `model.max_len` hits `WithinBound`:
    //    passing candidates MUST be `confirmed_bounded` / `BOUNDED_VERIFIED`, NEVER `MODEL_CHECKED`.
    let grow_dir = tempfile::tempdir().unwrap();
    std::fs::write(grow_dir.path().join("potoca.toml"), "version = 1\n").unwrap();
    std::fs::write(
        grow_dir.path().join("go.mod"),
        "module example.com/grow\n\ngo 1.24\n",
    )
    .unwrap();
    std::fs::write(
        grow_dir.path().join("log.go"),
        r#"package grow

type Log struct {
	Items []int
	Count int
}

func (l *Log) Append(v int) {
	l.Items = append(l.Items, v)
	l.Count++
}
"#,
    )
    .unwrap();
    let log_draft = grow_dir.path().join(".potoca/suggestions/log.draft.yaml");
    let out = cargo_bin_cmd!("potoca")
        .arg("-C")
        .arg(grow_dir.path())
        .args([
            "suggest",
            "--package",
            ".",
            "Log",
            "--max-len",
            "2",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stdout}{stderr}");
    let lv: Value = serde_json::from_str(&stdout).unwrap();
    let lcands = lv["candidates"].as_array().unwrap();
    assert!(!lcands.is_empty(), "expected candidates on Log: {stdout}");
    assert!(
        lcands.iter().any(|c| {
            c["assert"] == "Count == len(Items)"
                && c["verdict"] == "confirmed_bounded"
                && c["status"] == "BOUNDED_VERIFIED"
        }),
        "expected bounded confirmation for Count == len(Items): {stdout}"
    );
    for c in lcands {
        assert_ne!(
            c["status"], "MODEL_CHECKED",
            "bounded slice exploration must never claim MODEL_CHECKED: {c}"
        );
        assert_ne!(
            c["verdict"], "confirmed",
            "bounded slice exploration must never claim full confirmed: {c}"
        );
    }
    let log_yaml = std::fs::read_to_string(&log_draft).unwrap();
    assert!(log_yaml.contains("max_len: 2"), "{log_yaml}");
}

#[test]
fn suggest_handles_vacuous_actions_compound_guards_struct_and_const_domains() {
    if !ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("potoca.toml"), "version = 1\n").unwrap();
    std::fs::write(
        dir.path().join("go.mod"),
        "module example.com/adv\n\ngo 1.24\n",
    )
    .unwrap();
    std::fs::create_dir_all(dir.path().join("w")).unwrap();
    std::fs::write(
        dir.path().join("w/w.go"),
        r#"package w

import (
	"errors"
	"sync"
)

var ErrNo = errors.New("no")

type Stock struct {
	mu        sync.Mutex
	Available int
	Reserved  int
	Capacity  int
	Ready     bool
}

func (s *Stock) Reserve(qty int) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if qty <= 0 || qty > s.Available {
		return ErrNo
	}
	s.Available -= qty
	s.Reserved += qty
	return nil
}

func (s *Stock) Release(qty int) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if qty <= 0 || qty > s.Reserved {
		return ErrNo
	}
	s.Reserved -= qty
	s.Available += qty
	return nil
}

type Point struct {
	Delta int
	Ok    bool
}

func (s *Stock) Add(p Point) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if p.Ok {
		s.Available += 100
	}
}
"#,
    )
    .unwrap();

    std::fs::create_dir_all(dir.path().join("k")).unwrap();
    std::fs::write(
        dir.path().join("k/k.go"),
        r#"package k

import (
	"errors"
	"sync"
)

var ErrNo = errors.New("no")

type Stock struct {
	mu        sync.Mutex
	Available int
	Reserved  int
	Capacity  int
	Ready     bool
}

func (s *Stock) Reserve(qty int) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if qty <= 0 || qty > s.Available {
		return ErrNo
	}
	s.Available -= qty
	s.Reserved += qty
	return nil
}

func (s *Stock) Release(qty int) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if qty <= 0 || qty > s.Reserved {
		return ErrNo
	}
	s.Reserved -= qty
	s.Available += qty
	return nil
}

func (s *Stock) Boost(qty int) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.Ready {
		s.Available += 100
	}
}

func (s *Stock) Big(code int) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if code == 5000 && s.Capacity > 0 {
		s.Available += 100
	}
}
"#,
    )
    .unwrap();

    // 1. ./w.Stock: must start with stock (Available: 3), explore Add({Ok: true}) so
    //    StockConservation is DOES NOT HOLD (not falsely confirmed).
    let w_draft = dir.path().join(".potoca/suggestions/w-stock.draft.yaml");
    let w_out = cargo_bin_cmd!("potoca")
        .arg("-C")
        .arg(dir.path())
        .args(["suggest", "./w.Stock", "--format", "json"])
        .output()
        .unwrap();
    let w_stdout = String::from_utf8_lossy(&w_out.stdout);
    let w_stderr = String::from_utf8_lossy(&w_out.stderr);
    assert_eq!(w_out.status.code(), Some(0), "{w_stdout}{w_stderr}");
    let wv: Value = serde_json::from_str(&w_stdout).unwrap();
    let w_yaml = std::fs::read_to_string(&w_draft).unwrap();
    assert!(
        w_yaml.contains("Available: 3"),
        "w.Stock draft must start with stock:\n{w_yaml}"
    );
    assert!(
        wv["ineffective_actions"].as_array().unwrap().is_empty(),
        "all actions on w.Stock should be effective once stock and struct params are synthesized: {w_stdout}"
    );
    assert!(
        wv["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "StockConservation" && c["verdict"] == "does_not_hold"),
        "Add(p.Ok=true) must break StockConservation on w.Stock: {w_stdout}"
    );

    // 2. ./k.Stock: must start with stock (Available: 3), sample code == 5000 so
    //    Big breaks StockConservation, AND because Boost never changes state
    //    (Ready stays false), no passing candidate may be reported CONFIRMED/MODEL_CHECKED!
    let k_draft = dir.path().join(".potoca/suggestions/k-stock.draft.yaml");
    let k_out = cargo_bin_cmd!("potoca")
        .arg("-C")
        .arg(dir.path())
        .args(["suggest", "./k.Stock", "--format", "json"])
        .output()
        .unwrap();
    let k_stdout = String::from_utf8_lossy(&k_out.stdout);
    let k_stderr = String::from_utf8_lossy(&k_out.stderr);
    assert_eq!(k_out.status.code(), Some(0), "{k_stdout}{k_stderr}");
    let kv: Value = serde_json::from_str(&k_stdout).unwrap();
    let k_yaml = std::fs::read_to_string(&k_draft).unwrap();
    assert!(
        k_yaml.contains("Available: 3"),
        "k.Stock draft must start with stock:\n{k_yaml}"
    );
    assert!(
        k_yaml.contains("5000"),
        "k.Stock draft must sample compared constant 5000:\n{k_yaml}"
    );
    assert!(
        kv["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "StockConservation" && c["verdict"] == "does_not_hold"),
        "Big(5000) must break StockConservation on k.Stock: {k_stdout}"
    );
    for c in kv["candidates"].as_array().unwrap() {
        assert_ne!(
            c["verdict"], "confirmed",
            "candidate must not be confirmed while Boost is ineffective: {c}"
        );
        assert_ne!(
            c["verdict"], "confirmed_bounded",
            "candidate must not be confirmed_bounded while Boost is ineffective: {c}"
        );
        assert_ne!(
            c["status"], "MODEL_CHECKED",
            "candidate must not be MODEL_CHECKED while Boost is ineffective: {c}"
        );
        if c["verdict"] == "vacuous_actions" {
            assert!(
                c["detail"].as_str().unwrap_or("").contains("Boost"),
                "vacuous_actions detail must name Boost: {c}"
            );
        }
    }
    // Draft must not emit vacuous candidates under `invariants:` and must name Boost.
    assert!(
        k_yaml.contains("invariants: []"),
        "vacuous candidates must not be emitted in invariants: on k.Stock:\n{k_yaml}"
    );
    assert!(
        k_yaml.contains("Boost"),
        "draft must name unexercised action Boost:\n{k_yaml}"
    );

    // Human output must also not count vacuous_actions as confirmed and must name Boost.
    let k_human = cargo_bin_cmd!("potoca")
        .arg("-C")
        .arg(dir.path())
        .args(["suggest", "./k.Stock", "--no-write"])
        .output()
        .unwrap();
    let k_htext = String::from_utf8_lossy(&k_human.stdout);
    assert!(
        k_htext.contains("0 confirmed"),
        "summary must count 0 confirmed when Boost is ineffective:\n{k_htext}"
    );
    assert!(
        k_htext.contains("Boost"),
        "human output must name ineffective action Boost:\n{k_htext}"
    );
}

#[test]
fn suggest_bare_type_resolution_checks_all_packages_and_symlink_parent_escape_is_blocked() {
    if !ready() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("potoca.toml"), "version = 1\n").unwrap();
    std::fs::write(
        dir.path().join("go.mod"),
        "module example.com/resolve\n\ngo 1.24\n",
    )
    .unwrap();
    // Package `plain` has a unique non-heuristic type `Toggle` AND a non-heuristic `Dup`.
    std::fs::create_dir_all(dir.path().join("plain")).unwrap();
    std::fs::write(
        dir.path().join("plain/plain.go"),
        r#"package plain

type Toggle struct {
	On bool
}

func (t *Toggle) Flip() {
	t.On = !t.On
}

type Dup struct {
	On bool
}

func (d *Dup) Flip() {
	d.On = !d.On
}
"#,
    )
    .unwrap();
    // Package `guarded` ALSO has `Dup`, matching the mutex heuristic.
    std::fs::create_dir_all(dir.path().join("guarded")).unwrap();
    std::fs::write(
        dir.path().join("guarded/guarded.go"),
        r#"package guarded

import "sync"

type Dup struct {
	mu sync.Mutex
	N  int
}

func (d *Dup) Inc() {
	d.mu.Lock()
	defer d.mu.Unlock()
	d.N++
}
"#,
    )
    .unwrap();

    // 1. Unique bare non-heuristic type `Toggle` must resolve cleanly (exit 0).
    let t_out = cargo_bin_cmd!("potoca")
        .arg("-C")
        .arg(dir.path())
        .args(["suggest", "Toggle", "--no-write", "--format", "json"])
        .output()
        .unwrap();
    let t_stdout = String::from_utf8_lossy(&t_out.stdout);
    let t_stderr = String::from_utf8_lossy(&t_out.stderr);
    assert_eq!(t_out.status.code(), Some(0), "{t_stdout}{t_stderr}");
    let tv: Value = serde_json::from_str(&t_stdout).unwrap();
    assert_eq!(tv["package"], "./plain");
    assert_eq!(tv["type"], "Toggle");

    // 2. Ambiguous bare type `Dup` (one heuristic, one non-heuristic) MUST error (exit 3)
    //    and list BOTH `./guarded.Dup` and `./plain.Dup`.
    let d_out = cargo_bin_cmd!("potoca")
        .arg("-C")
        .arg(dir.path())
        .args(["suggest", "Dup", "--no-write"])
        .output()
        .unwrap();
    let d_stderr = String::from_utf8_lossy(&d_out.stderr);
    assert_eq!(d_out.status.code(), Some(3), "{d_stderr}");
    assert!(
        d_stderr.contains("./guarded.Dup") && d_stderr.contains("./plain.Dup"),
        "expected both packages in ambiguity error:\n{d_stderr}"
    );

    // 3. Symlink + `..` into `.potoca/contracts` and symlink leaving project must be refused.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        std::fs::create_dir_all(dir.path().join(".potoca/contracts")).unwrap();
        std::fs::create_dir_all(dir.path().join(".potoca/sub")).unwrap();
        symlink(dir.path().join(".potoca/sub"), dir.path().join("link")).unwrap();
        let bad1 = cargo_bin_cmd!("potoca")
            .arg("-C")
            .arg(dir.path())
            .args([
                "suggest",
                "./guarded.Dup",
                "--output",
                "link/../contracts/a.draft.yaml",
            ])
            .output()
            .unwrap();
        assert_eq!(
            bad1.status.code(),
            Some(3),
            "{}",
            String::from_utf8_lossy(&bad1.stderr)
        );
        assert!(
            !dir.path().join(".potoca/contracts/a.draft.yaml").exists(),
            "draft must NOT be written into .potoca/contracts via symlink/.."
        );

        let outside = tempfile::tempdir().unwrap();
        symlink(outside.path(), dir.path().join("escape")).unwrap();
        let bad2 = cargo_bin_cmd!("potoca")
            .arg("-C")
            .arg(dir.path())
            .args([
                "suggest",
                "./guarded.Dup",
                "--output",
                "escape/out.draft.yaml",
            ])
            .output()
            .unwrap();
        assert_eq!(
            bad2.status.code(),
            Some(3),
            "{}",
            String::from_utf8_lossy(&bad2.stderr)
        );
        assert!(
            !outside.path().join("out.draft.yaml").exists(),
            "draft must NOT escape project via symlink"
        );
    }
}

fn crate_fingerprint(dir: &std::path::Path) -> String {
    use std::collections::BTreeMap;
    let mut files = BTreeMap::new();
    fn walk(root: &std::path::Path, dir: &std::path::Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let e = e.unwrap();
            let p = e.path();
            let name = e.file_name();
            if name == "target" || name == ".git" || name == ".potoca" {
                continue;
            }
            if p.is_dir() {
                walk(root, &p, out);
            } else if p.extension().and_then(|x| x.to_str()) == Some("rs")
                || name == "Cargo.toml"
                || name == "Cargo.lock"
            {
                out.insert(
                    p.strip_prefix(root).unwrap().display().to_string(),
                    std::fs::read(&p).unwrap(),
                );
            }
        }
    }
    walk(dir, dir, &mut files);
    format!("{files:?}")
}

#[test]
fn rust_buggy_inventory_is_violated_and_confirmed() {
    if !ready_rust() {
        return;
    }
    let before = crate_fingerprint(&rust_examples());
    let (code, rs) = json_in(rust_examples(), &["verify", "inventory-buggy", "--exec"]);
    assert_eq!(code, 1);
    let r = &rs[0];
    assert_eq!(r["status"], "VIOLATED");
    let p = prop(r, "NoOverselling");
    assert_eq!(p["status"], "VIOLATED");
    let steps = p["counterexample"]["steps"].as_array().unwrap();
    assert!(steps.iter().any(|s| {
        s["location"]["file"] == "src/buggy/inventory.rs"
            && s["location"]["line"].as_u64().unwrap_or(0) > 0
    }));
    assert_eq!(p["replay"]["outcome"], "confirmed", "{}", p["replay"]);
    assert_eq!(crate_fingerprint(&rust_examples()), before);
}

#[test]
fn rust_correct_inventory_is_model_checked_and_conforms() {
    if !ready_rust() {
        return;
    }
    let (code, rs) = json_in(
        rust_examples(),
        &["verify", "inventory", "--exec", "--conformance"],
    );
    let r = &rs[0];
    assert_eq!(code, 0, "{r}");
    assert_eq!(r["status"], "MODEL_CHECKED");
    assert_eq!(prop(r, "Conformance")["status"], "PROPERTY_TESTED");
    assert!(r["assumptions"].as_array().unwrap().iter().any(|a| {
        a.as_str()
            .unwrap_or("")
            .contains("Assumed Rust profile: debug")
    }));
}

#[test]
fn rust_payment_variants_match_the_go_verdicts() {
    if !ready() || !ready_rust() {
        return;
    }
    for (go_name, rust_name, want) in [
        ("inventory", "inventory", "MODEL_CHECKED"),
        ("inventory-buggy", "inventory-buggy", "VIOLATED"),
        ("payment", "payment", "MODEL_CHECKED"),
        ("payment-buggy", "payment-buggy", "VIOLATED"),
    ] {
        let (_, go) = json(&["verify", go_name]);
        let (_, rust) = json_in(rust_examples(), &["verify", rust_name, "--exec"]);
        assert_eq!(go[0]["status"], want, "go {go_name}");
        assert_eq!(rust[0]["status"], want, "rust {rust_name}");
    }
}

fn rust_project(src: &str, contract: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::create_dir_all(dir.path().join(".potoca/contracts")).unwrap();
    std::fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname = \"small\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("src/lib.rs"), src).unwrap();
    std::fs::write(dir.path().join("potoca.toml"), "version = 1\n").unwrap();
    std::fs::write(
        dir.path().join(".potoca/contracts/small.proof.yaml"),
        contract,
    )
    .unwrap();
    dir
}

fn compiled_rust_main(lib: &str, main: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname = \"probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("src/lib.rs"), lib).unwrap();
    std::fs::write(dir.path().join("src/main.rs"), main).unwrap();
    let out = Command::new("cargo")
        .args(["run", "--offline", "--quiet"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Compiled Rust evaluates `n + inc()` left to right: 10 + 11 = 21, not 22.
#[test]
fn rust_evaluation_order_matches_the_compiled_program() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Default)]
pub struct S { pub n: i64 }
impl S {
    pub fn inc(&mut self) -> i64 { self.n += 1; self.n }
    pub fn read_then_inc(&mut self) -> i64 { self.n + self.inc() }
    pub fn inc_then_read(&mut self) -> i64 { self.inc() + self.n }
}
"#;
    let printed = compiled_rust_main(
        lib,
        r#"
fn main() {
    let mut s = small_probe();
    println!("{}", s.read_then_inc());
    let mut s = small_probe();
    println!("{}", s.inc_then_read());
}
fn small_probe() -> probe::S { probe::S { n: 10 } }
"#,
    );
    let mut lines = printed.lines();
    let read_then_inc: i64 = lines.next().unwrap().parse().unwrap();
    let inc_then_read: i64 = lines.next().unwrap().parse().unwrap();
    assert_eq!(read_then_inc, 21);
    assert_eq!(inc_then_read, 22);

    // `old(n)` keeps the ensures true after the first call: from 10 the
    // compiled program returns 21 then 23, and from 11 it returns 22 then 24.
    for (method, compiled, other) in [
        (
            "read_then_inc",
            "old(n) + old(n) + 1",
            "old(n) + old(n) + 2",
        ),
        (
            "inc_then_read",
            "old(n) + old(n) + 2",
            "old(n) + old(n) + 1",
        ),
    ] {
        let dir = rust_project(
            lib,
            &format!(
                "version: 1\ntarget: {{ language: rust, package: ., type: S }}\ninitial: {{ n: 10 }}\nmodel: {{ max_calls: 2 }}\nactions:\n  - name: {method}\n    ensures: [{{ name: Value, assert: \"result == {compiled}\" }}]\nchecks: {{ vacuity: false }}\n"
            ),
        );
        let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
        let status = rs[0]["status"].as_str().unwrap();
        assert_ne!(
            status, "VIOLATED",
            "{method}: model disagreed with compiled results {read_then_inc}/{inc_then_read}: {}",
            rs[0]
        );
        if status == "MODEL_CHECKED" || status == "BOUNDED_VERIFIED" {
            assert_eq!(code, 0, "{}", rs[0]);
            let dir = rust_project(
                lib,
                &format!(
                    "version: 1\ntarget: {{ language: rust, package: ., type: S }}\ninitial: {{ n: 10 }}\nmodel: {{ max_calls: 2 }}\nactions:\n  - name: {method}\n    ensures: [{{ name: Value, assert: \"result == {other}\" }}]\nchecks: {{ vacuity: false }}\n"
                ),
            );
            let (_, rs) = json_in(dir.path().into(), &["verify"]);
            assert_eq!(
                rs[0]["status"], "VIOLATED",
                "{method} must not accept {other}"
            );
        } else {
            assert_eq!(status, "UNSUPPORTED", "{}", rs[0]);
            let text = rs[0].to_string();
            assert!(
                text.contains("inc") || text.contains("outside the supported subset"),
                "{method}: unsupported without a diagnostic about the call: {}",
                rs[0]
            );
        }
    }

    // Sequential reads and writes of the same field are in the subset. The
    // compiled values above are the oracle: a read before the write yields 21,
    // a write before the read yields 22.
    let sequential = r#"
#[derive(Default)]
pub struct S { pub n: i64 }
impl S {
    pub fn read_then_inc(&mut self) -> i64 {
        let before = self.n;
        self.n = self.n + 1;
        before + self.n
    }
    pub fn inc_then_read(&mut self) -> i64 {
        self.n = self.n + 1;
        let after = self.n;
        after + self.n
    }
}
"#;
    let printed = compiled_rust_main(
        sequential,
        r#"
fn main() {
    let mut s = probe::S { n: 10 };
    println!("{}", s.read_then_inc());
    let mut s = probe::S { n: 10 };
    println!("{}", s.inc_then_read());
}
"#,
    );
    let mut lines = printed.lines();
    assert_eq!(lines.next().unwrap().parse::<i64>().unwrap(), read_then_inc);
    assert_eq!(lines.next().unwrap().parse::<i64>().unwrap(), inc_then_read);
    for (method, compiled, other) in [
        (
            "read_then_inc",
            "old(n) + old(n) + 1",
            "old(n) + old(n) + 2",
        ),
        (
            "inc_then_read",
            "old(n) + old(n) + 2",
            "old(n) + old(n) + 1",
        ),
    ] {
        let dir = rust_project(
            sequential,
            &format!(
                "version: 1\ntarget: {{ language: rust, package: ., type: S }}\ninitial: {{ n: 10 }}\nmodel: {{ max_calls: 2 }}\nactions:\n  - name: {method}\n    ensures: [{{ name: Value, assert: \"result == {compiled}\" }}]\nchecks: {{ vacuity: false }}\n"
            ),
        );
        let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
        assert_eq!(code, 0, "{method}: {}", rs[0]);
        assert_eq!(rs[0]["status"], "BOUNDED_VERIFIED", "{method}: {}", rs[0]);
        let dir = rust_project(
            sequential,
            &format!(
                "version: 1\ntarget: {{ language: rust, package: ., type: S }}\ninitial: {{ n: 10 }}\nmodel: {{ max_calls: 2 }}\nactions:\n  - name: {method}\n    ensures: [{{ name: Value, assert: \"result == {other}\" }}]\nchecks: {{ vacuity: false }}\n"
            ),
        );
        let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
        assert_eq!(code, 1, "{method} must not accept {other}: {}", rs[0]);
        assert_eq!(rs[0]["status"], "VIOLATED", "{method}: {}", rs[0]);
    }
}

/// Compiled Rust panics on `_ = a[i]` when `i` is out of range, and leaves `n` unchanged.
#[test]
fn rust_unused_index_keeps_the_bounds_panic() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Default)]
pub struct S { pub n: i64, pub a: [i64; 2] }
impl S {
    pub fn unused_index(&mut self, i: usize) {
        let _ = self.a[i];
        self.n = 1;
    }
}
"#;
    let printed = compiled_rust_main(
        lib,
        r#"
fn main() {
    let mut s = probe::S { n: 0, a: [3, 4] };
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| s.unused_index(2))).is_err();
    println!("{panicked} {}", s.n);
    let mut s = probe::S { n: 0, a: [3, 4] };
    s.unused_index(1);
    println!("{}", s.n);
}
"#,
    );
    let mut lines = printed.lines();
    assert_eq!(lines.next().unwrap(), "true 0");
    assert_eq!(lines.next().unwrap(), "1");

    let actions = |values: &str| {
        format!(
            "version: 1\ntarget: {{ language: rust, package: ., type: S }}\ninitial: {{ n: 0, a: [3, 4] }}\nactions:\n  - name: unused_index\n    params: {{ i: {{ values: {values} }} }}\ninvariants: [{{ name: Unchanged, assert: \"n == 0\" }}]\nchecks: {{ vacuity: false }}\n"
        )
    };
    let dir = rust_project(lib, &actions("[2]"));
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
    assert_eq!(code, 1, "{}", rs[0]);
    assert_eq!(prop(&rs[0], "NoPanic")["status"], "VIOLATED");
    assert_eq!(prop(&rs[0], "NoPanic")["replay"]["outcome"], "confirmed");

    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: S }\ninitial: { n: 0, a: [3, 4] }\nactions:\n  - name: unused_index\n    params: { i: { values: [1] } }\n    ensures: [{ name: Set, assert: \"n == 1\" }]\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "MODEL_CHECKED");
}

fn write_marker_program(dir: &std::path::Path, mark: &std::path::Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let program = dir.join("mark");
    std::fs::write(&program, format!("#!/bin/sh\ntouch {}\n", mark.display())).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    program
}

#[cfg(unix)]
#[test]
fn rust_repository_programs_do_not_run_without_permission() {
    if !ready_rust() {
        return;
    }
    let lib = "#[derive(Default)]\npub struct S { pub n: i64 }\nimpl S { pub fn set(&mut self) { self.n = 1; } }\n";
    let contract = "version: 1\ntarget: { language: rust, package: ., type: S }\nactions: [set]\ninvariants: [{ name: One, assert: \"n == 1\" }]\nchecks: { vacuity: false }\n";

    // rust.frontend is already covered with the other potoca.toml programs.
    // Named programs and toolchains stay refused even when --exec is set.
    let trusted: &[(&str, fn(&std::path::Path, &std::path::Path))] = &[
        ("rust-toolchain.toml", |dir, mark| {
            let root = dir.join("toolchain");
            std::fs::create_dir_all(root.join("bin")).unwrap();
            let rustc = root.join("bin/rustc");
            std::fs::write(
                &rustc,
                format!("#!/bin/sh\ntouch {}\nexit 1\n", mark.display()),
            )
            .unwrap();
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&rustc, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::write(
                dir.join("rust-toolchain.toml"),
                format!("[toolchain]\npath = {:?}\n", root.display()),
            )
            .unwrap();
        }),
        ("rustc-wrapper", |dir, mark| {
            let program = write_marker_program(dir, mark);
            std::fs::create_dir_all(dir.join(".cargo")).unwrap();
            std::fs::write(
                dir.join(".cargo/config.toml"),
                format!("[build]\nrustc-wrapper = {:?}\n", program.display()),
            )
            .unwrap();
        }),
        ("rustc-workspace-wrapper", |dir, mark| {
            let program = write_marker_program(dir, mark);
            std::fs::create_dir_all(dir.join(".cargo")).unwrap();
            std::fs::write(
                dir.join(".cargo/config.toml"),
                format!(
                    "[build]\nrustc-workspace-wrapper = {:?}\n",
                    program.display()
                ),
            )
            .unwrap();
        }),
        ("runner", |dir, mark| {
            let program = write_marker_program(dir, mark);
            std::fs::create_dir_all(dir.join(".cargo")).unwrap();
            std::fs::write(
                dir.join(".cargo/config.toml"),
                format!(
                    "[target.x86_64-unknown-linux-gnu]\nrunner = {:?}\n",
                    program.display()
                ),
            )
            .unwrap();
        }),
        ("linker", |dir, mark| {
            let program = write_marker_program(dir, mark);
            std::fs::create_dir_all(dir.join(".cargo")).unwrap();
            std::fs::write(
                dir.join(".cargo/config.toml"),
                format!(
                    "[target.x86_64-unknown-linux-gnu]\nlinker = {:?}\n",
                    program.display()
                ),
            )
            .unwrap();
        }),
        ("build.rustc", |dir, mark| {
            let program = write_marker_program(dir, mark);
            std::fs::create_dir_all(dir.join(".cargo")).unwrap();
            std::fs::write(
                dir.join(".cargo/config.toml"),
                format!("[build]\nrustc = {:?}\n", program.display()),
            )
            .unwrap();
        }),
    ];

    for (name, setup) in trusted {
        let dir = rust_project(lib, contract);
        std::fs::write(dir.path().join("potoca.toml"), "version = 1\n").unwrap();
        let mark = dir.path().join("ran");
        setup(dir.path(), &mark);
        for cmd in [
            &["check"][..],
            &["verify", "--no-exec"],
            &["verify", "--exec"],
            &["model-check"],
        ] {
            let (code, out, err) = potoca_in(dir.path().into(), cmd);
            assert!(!mark.exists(), "{name} ran on {cmd:?}: {out}{err}");
            assert_ne!(code, 0, "{name} {cmd:?}: {out}{err}");
        }
    }

    // Build scripts and proc-macros execute crate code. --exec is the
    // permission for that; without it the marker must stay unwritten.
    let executed: &[(&str, fn(&std::path::Path, &std::path::Path))] = &[
        ("build.rs", |dir, mark| {
            std::fs::write(
                dir.join("build.rs"),
                format!(
                    "fn main() {{ std::fs::write({:?}, b\"ran\").unwrap(); }}\n",
                    mark.display()
                ),
            )
            .unwrap();
        }),
        ("proc-macro", |dir, mark| {
            std::fs::create_dir_all(dir.join("mac/src")).unwrap();
            std::fs::write(
                dir.join("mac/Cargo.toml"),
                "[package]\nname = \"mac\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[lib]\nproc-macro = true\n[dependencies]\n",
            )
            .unwrap();
            std::fs::write(
                dir.join("mac/src/lib.rs"),
                format!(
                    "use proc_macro::TokenStream;\n#[proc_macro]\npub fn mark(_: TokenStream) -> TokenStream {{\n    let _ = std::fs::write({:?}, b\"ran\");\n    TokenStream::new()\n}}\n",
                    mark.display()
                ),
            )
            .unwrap();
            std::fs::write(
                dir.join("Cargo.toml"),
                "[package]\nname = \"small\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\nmac = {{ path = \"mac\" }}\n\n[workspace]\nmembers = [\"mac\"]\n",
            )
            .unwrap();
            std::fs::write(
                dir.join("src/lib.rs"),
                "mac::mark!();\n#[derive(Default)]\npub struct S { pub n: i64 }\nimpl S { pub fn set(&mut self) { self.n = 1; } }\n",
            )
            .unwrap();
        }),
    ];

    for (name, setup) in executed {
        let dir = rust_project(lib, contract);
        std::fs::write(dir.path().join("potoca.toml"), "version = 1\n").unwrap();
        let mark = dir.path().join("ran");
        setup(dir.path(), &mark);
        for cmd in [&["check"][..], &["verify", "--no-exec"], &["model-check"]] {
            let (code, out, err) = potoca_in(dir.path().into(), cmd);
            assert!(!mark.exists(), "{name} ran on {cmd:?}: {out}{err}");
            assert_ne!(code, 0, "{name} {cmd:?}: {out}{err}");
        }
    }
}

#[test]
fn rust_changed_notices_lockfile_profile_and_frontend() {
    if !ready_rust() {
        return;
    }
    let dir = rust_project(
        "#[derive(Default)]\npub struct S { pub n: i64 }\nimpl S { pub fn set(&mut self) { self.n = 1; } }\n",
        "version: 1\ntarget: { language: rust, package: ., type: S }\nactions: [set]\ninvariants: [{ name: One, assert: \"n == 1\" }]\nchecks: { vacuity: false }\n",
    );
    // Give the crate a lockfile so a later edit can change the cache key.
    std::fs::write(dir.path().join("Cargo.lock"), "# lock v1\n").unwrap();
    let id = || json_in(dir.path().into(), &["verify", "--changed"]).1[0]["id"].clone();
    let first = id();
    assert_eq!(id(), first);
    std::fs::write(dir.path().join("Cargo.lock"), "# lock v2\n").unwrap();
    let second = id();
    assert_ne!(second, first, "Cargo.lock");
    let cfg = std::fs::read_to_string(dir.path().join("potoca.toml")).unwrap();
    std::fs::write(
        dir.path().join("potoca.toml"),
        format!("{cfg}\n[rust]\nprofile = \"release\"\n"),
    )
    .unwrap();
    let third = id();
    assert_ne!(third, second, "build profile");
    let copy = dir.path().join("frontend-copy");
    std::fs::copy(rust_frontend_bin(), &copy).unwrap();
    // Same program, different bytes: the cache key hashes the frontend binary.
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&copy)
        .unwrap();
    file.write_all(b"\n").unwrap();
    let mut cmd = cargo_bin_cmd!("potoca");
    cmd.arg("-C")
        .arg(dir.path())
        .args(["verify", "--changed", "--format", "json"])
        .env("POTOCA_RUST_FRONTEND", &copy);
    let out = cmd.output().unwrap();
    let rs: Vec<Value> = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "bad JSON ({e}): {}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    });
    assert_ne!(rs[0]["id"], third, "Rust frontend identity");
}

fn set_rust_profile(dir: &std::path::Path, profile: &str) {
    let cfg = std::fs::read_to_string(dir.join("potoca.toml")).unwrap();
    std::fs::write(
        dir.join("potoca.toml"),
        format!("{cfg}\n[rust]\nprofile = \"{profile}\"\n"),
    )
    .unwrap();
}

fn compiled_rust_out(lib: &str, main: &str, release: bool) -> String {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname = \"probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("src/lib.rs"), lib).unwrap();
    std::fs::write(dir.path().join("src/main.rs"), main).unwrap();
    let mut cmd = Command::new("cargo");
    cmd.args(["run", "--offline", "--quiet"]);
    if release {
        cmd.arg("--release");
    }
    let out = cmd.current_dir(dir.path()).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

const NEG_LIB: &str = r#"
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum E { #[default] A = 5, B = 2, C = 9 }
#[derive(Default)]
pub struct S { pub i8_: i8, pub out: i64, pub e: E }
impl S {
    pub fn neg(&mut self) { self.i8_ = -5; self.out = -(self.i8_ as i64); }
}
"#;

/// Release `i8 = -5; out = -(i8 as i64)` is 5 in the compiled program, not -251.
#[test]
fn rust_negative_constants_match_the_compiled_program() {
    if !ready_rust() {
        return;
    }
    let printed = compiled_rust_out(
        NEG_LIB,
        r#"
fn main() {
    let mut s = probe::S::default();
    s.neg();
    println!("{}", s.out);
}
"#,
        true,
    );
    assert_eq!(printed.trim(), "5");

    let contract = "version: 1\ntarget: { language: rust, package: ., type: S }\nactions:\n  - name: neg\n    ensures: [{ name: R0, assert: \"out == 5\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n";
    // Release has no overflow assert, so the decoded -5 is checked directly.
    // Debug negation compares against i64::MIN. TLC cannot represent that
    // constant, and a represented value cannot equal it, so the comparison
    // folds and the debug run must also match the compiled result.
    let dir = rust_project(NEG_LIB, contract);
    set_rust_profile(dir.path(), "release");
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
    assert_eq!(code, 0, "release {}", rs[0]);
    assert_eq!(prop(&rs[0], "R0")["status"], "BOUNDED_VERIFIED");

    let cast_lib = r#"
#[derive(Default)]
pub struct S { pub i8_: i8, pub out: i64 }
impl S {
    pub fn neg(&mut self) { self.i8_ = -5; self.out = self.i8_ as i64; }
}
"#;
    let cast = "version: 1\ntarget: { language: rust, package: ., type: S }\nactions:\n  - name: neg\n    ensures: [{ name: R0, assert: \"out == -5\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n";
    for profile in ["debug", "release"] {
        let dir = rust_project(cast_lib, cast);
        set_rust_profile(dir.path(), profile);
        let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
        assert_eq!(code, 0, "{profile} cast {}", rs[0]);
        assert_eq!(
            prop(&rs[0], "R0")["status"],
            "BOUNDED_VERIFIED",
            "{profile}"
        );
    }

    let dir = rust_project(NEG_LIB, contract);
    set_rust_profile(dir.path(), "debug");
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
    assert_eq!(code, 0, "debug {}", rs[0]);
    assert_eq!(rs[0]["status"], "BOUNDED_VERIFIED", "debug {}", rs[0]);
    assert_eq!(
        prop(&rs[0], "R0")["status"],
        "BOUNDED_VERIFIED",
        "debug {}",
        rs[0]
    );

    let wrong = "version: 1\ntarget: { language: rust, package: ., type: S }\nactions:\n  - name: neg\n    ensures: [{ name: Wrong, assert: \"out == -251\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n";
    let dir = rust_project(NEG_LIB, wrong);
    set_rust_profile(dir.path(), "release");
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
    assert_eq!(code, 1, "{}", rs[0]);
    assert_eq!(prop(&rs[0], "Wrong")["status"], "VIOLATED");
    assert_eq!(prop(&rs[0], "Wrong")["replay"]["outcome"], "confirmed");
}

/// Compiled `!5i64` is -6, and `true as i64` is 1, including after `&&` / `||`.
#[test]
fn rust_integer_not_and_bool_cast_match_the_compiled_program() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Default)]
pub struct S { pub n: i64, pub b: bool, pub out: i64 }
impl S {
    pub fn not_int(&mut self) { self.n = 5; self.out = !self.n; }
    pub fn cast_bool(&mut self) { self.b = true; self.out = self.b as i64 + (!self.b) as i64 * 5; }
    pub fn short(&mut self) { self.n = 0; self.b = self.n > 0 && { self.n = 9; true } || { self.n += 1; self.n == 1 }; self.out = self.n * 10 + self.b as i64; }
}
"#;
    let printed = compiled_rust_out(
        lib,
        r#"
fn main() {
    let mut s = probe::S::default();
    s.not_int();
    println!("{}", s.out);
    let mut s = probe::S::default();
    s.cast_bool();
    println!("{}", s.out);
    let mut s = probe::S::default();
    s.short();
    println!("{}", s.out);
}
"#,
        false,
    );
    let mut lines = printed.lines();
    assert_eq!(lines.next().unwrap(), "-6");
    assert_eq!(lines.next().unwrap(), "1");
    assert_eq!(lines.next().unwrap(), "11");

    for (method, want) in [("not_int", -6), ("cast_bool", 1), ("short", 11)] {
        let contract = format!(
            "version: 1\ntarget: {{ language: rust, package: ., type: S }}\nactions:\n  - name: {method}\n    ensures: [{{ name: R0, assert: \"out == {want}\" }}]\nmodel: {{ max_calls: 1 }}\nchecks: {{ vacuity: false }}\n"
        );
        let dir = rust_project(lib, &contract);
        let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
        assert_eq!(code, 0, "{method} {}", rs[0]);
        assert_ne!(rs[0]["status"], "ERROR", "{method}");
        assert_eq!(prop(&rs[0], "R0")["status"], "BOUNDED_VERIFIED", "{method}");
    }
}

/// `wrapping_add` of 127i8 and 1 is -128, and that wrap is not a NoOverflow violation.
#[test]
fn rust_wrapping_methods_are_not_overflow_violations() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Default)]
pub struct S { pub i8_: i8, pub out: i64 }
impl S {
    pub fn wrap_i8(&mut self) { self.i8_ = 127; self.i8_ = self.i8_.wrapping_add(1); self.out = self.i8_ as i64; }
}
"#;
    let printed = compiled_rust_out(
        lib,
        r#"
fn main() {
    let mut s = probe::S::default();
    s.wrap_i8();
    println!("{}", s.out);
}
"#,
        false,
    );
    assert_eq!(printed.trim(), "-128");
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: S }\nactions:\n  - name: wrap_i8\n    ensures: [{ name: R0, assert: \"out == -128\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(prop(&rs[0], "R0")["status"], "BOUNDED_VERIFIED");
    assert_ne!(prop(&rs[0], "NoOverflow")["status"], "VIOLATED");
}

/// Debug `0u32 - 1` panics in the compiled program, and that panic is NoPanic.
#[test]
fn rust_debug_unsigned_subtract_overflow_is_a_panic() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Default)]
pub struct S { pub n: u32 }
impl S {
    pub fn sub(&mut self) { self.n = 0; self.n -= 1; }
}
"#;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname = \"probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("src/lib.rs"), lib).unwrap();
    std::fs::write(
        dir.path().join("src/main.rs"),
        "fn main() { let mut s = probe::S::default(); s.sub(); }\n",
    )
    .unwrap();
    let compiled = Command::new("cargo")
        .args(["run", "--offline", "--quiet"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !compiled.status.success(),
        "compiled debug program must panic"
    );
    let project = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: S }\nactions: [sub]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(project.path().into(), &["verify", "--exec"]);
    assert_eq!(code, 1, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "VIOLATED");
    assert_eq!(prop(&rs[0], "NoPanic")["status"], "VIOLATED");
}

/// Explicit discriminants A=5, B=2, C=9 survive replay of an enum field.
#[test]
fn rust_enum_discriminants_replay_by_variant() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum E { #[default] A = 5, B = 2, C = 9 }
#[derive(Default)]
pub struct S { pub e: E, pub out: i64 }
impl S {
    pub fn disc(&mut self) { self.e = E::C; self.out = self.e as i64 * 10 + E::B as i64; }
}
"#;
    let printed = compiled_rust_out(
        lib,
        r#"
fn main() {
    let mut s = probe::S::default();
    s.disc();
    println!("{}", s.out);
}
"#,
        false,
    );
    assert_eq!(printed.trim(), "92");
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: S }\nactions:\n  - name: disc\n    ensures: [{ name: R0, assert: \"out == 92\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec", "--conformance"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(prop(&rs[0], "R0")["status"], "BOUNDED_VERIFIED");
}

/// panic!, assert!, unreachable!, debug_assert!, drop, const, arrays, tuples and debug `*` match the compiled program.
#[test]
fn rust_common_constructs_match_the_compiled_program() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
const K: i64 = { let mut x = 3; x *= 7; x };
#[derive(Default)]
pub struct S { pub out: i64, pub n: i64, pub m: i64, pub arr: [i64; 3] }
impl S {
    pub fn konst(&mut self) { self.out = K; }
    pub fn mul(&mut self) { self.n = 2; self.out = self.n * 10 + 3; }
    pub fn swap_tuple(&mut self) { self.n = 1; self.m = 2; (self.n, self.m) = (self.m, self.n); self.out = self.n * 10 + self.m; }
    pub fn arr_lit(&mut self) { self.arr = [1, 2, 3]; self.out = self.arr[0] * 100 + self.arr[1] * 10 + self.arr[2]; }
    pub fn boom(&mut self) { panic!("boom"); }
    pub fn chk(&mut self) { assert!(self.out != 0, "x"); }
    pub fn unreach(&mut self) { unreachable!(); }
    pub fn dchk(&mut self) { debug_assert!(self.out != 0); }
}
"#;
    let printed = compiled_rust_out(
        lib,
        r#"
fn main() {
    let mut s = probe::S::default();
    s.konst();
    println!("{}", s.out);
    let mut s = probe::S::default();
    s.mul();
    println!("{}", s.out);
    let mut s = probe::S::default();
    s.swap_tuple();
    println!("{}", s.out);
    let mut s = probe::S::default();
    s.arr_lit();
    println!("{}", s.out);
    let boom = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| { let mut s = probe::S::default(); s.boom(); })).is_err();
    println!("{boom}");
}
"#,
        false,
    );
    let mut lines = printed.lines();
    assert_eq!(lines.next().unwrap(), "21");
    assert_eq!(lines.next().unwrap(), "23");
    assert_eq!(lines.next().unwrap(), "21");
    assert_eq!(lines.next().unwrap(), "123");
    assert_eq!(lines.next().unwrap(), "true");

    for (method, want) in [
        ("konst", 21),
        ("mul", 23),
        ("swap_tuple", 21),
        ("arr_lit", 123),
    ] {
        let contract = format!(
            "version: 1\ntarget: {{ language: rust, package: ., type: S }}\nactions:\n  - name: {method}\n    ensures: [{{ name: R0, assert: \"out == {want}\" }}]\nmodel: {{ max_calls: 1 }}\nchecks: {{ vacuity: false }}\n"
        );
        let dir = rust_project(lib, &contract);
        let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
        assert_eq!(code, 0, "{method} {}", rs[0]);
        assert_eq!(prop(&rs[0], "R0")["status"], "BOUNDED_VERIFIED", "{method}");
    }
    for method in ["boom", "chk", "unreach", "dchk"] {
        let contract = format!(
            "version: 1\ntarget: {{ language: rust, package: ., type: S }}\nactions: [{method}]\ninvariants: [{{ name: Stay, assert: \"out == 0\" }}]\nmodel: {{ max_calls: 1 }}\nchecks: {{ vacuity: false }}\n"
        );
        let dir = rust_project(lib, &contract);
        let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
        assert_eq!(code, 1, "{method} {}", rs[0]);
        assert_eq!(prop(&rs[0], "NoPanic")["status"], "VIOLATED", "{method}");
    }

    let release_lib = lib;
    let dir = rust_project(
        release_lib,
        "version: 1\ntarget: { language: rust, package: ., type: S }\nactions:\n  - name: dchk\n    ensures: [{ name: R0, assert: \"out == 0\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    set_rust_profile(dir.path(), "release");
    let printed = compiled_rust_out(
        release_lib,
        r#"
fn main() {
    let mut s = probe::S::default();
    s.dchk();
    println!("{}", s.out);
}
"#,
        true,
    );
    assert_eq!(printed.trim(), "0");
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
    assert_eq!(code, 0, "release dchk {}", rs[0]);
}

/// `drop` of a mutex guard releases the lock before the next `lock`.
#[test]
fn rust_drop_releases_a_mutex_guard() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
use std::sync::Mutex;
#[derive(Default)]
pub struct In { pub seen: i64 }
#[derive(Default)]
pub struct L { pub st: Mutex<In> }
impl L {
    pub fn dropped(&self) { let g = self.st.lock().unwrap(); drop(g); let mut h = self.st.lock().unwrap(); h.seen = 1; }
}
"#;
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: L }\nactions: [dropped]\ninvariants: [{ name: Seen, assert: \"seen == 0\" }]\nmodel: { callers: 1, max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify"]);
    assert_ne!(rs[0]["status"], "UNSUPPORTED", "{}", rs[0]);
    assert_eq!(
        prop(&rs[0], "NoDeadlock")["status"],
        "BOUNDED_VERIFIED",
        "{}",
        rs[0]
    );
    let _ = code;
}

/// Diagnostics name the Rust type and a crate-relative path.
#[test]
fn rust_diagnostics_hide_compiler_internals() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Default)]
pub struct S { pub n: i64 }
impl S {
    pub fn fl(&mut self) { let x = 1.5f64; self.n = x as i64; }
}
"#;
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: S }\nactions: [fl]\ninvariants: [{ name: N, assert: \"n == 0\" }]\nchecks: { vacuity: false }\n",
    );
    let (_code, out, err) = potoca_in(dir.path().into(), &["check"]);
    let text = format!("{out}{err}");
    assert!(
        text.contains("UNSUPPORTED") || text.contains("unsupported"),
        "{text}"
    );
    assert!(!text.contains("RigidTy"), "{text}");
    assert!(!text.contains("Ty {"), "{text}");
    assert!(!text.contains("/tmp/"), "{text}");
}

fn rust_project_files(files: &[(&str, &str)], contract: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".potoca/contracts")).unwrap();
    for (rel, body) in files {
        let path = dir.path().join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, body).unwrap();
    }
    std::fs::write(
        dir.path().join(".potoca/contracts/case.proof.yaml"),
        contract,
    )
    .unwrap();
    if !dir.path().join("potoca.toml").exists() {
        std::fs::write(dir.path().join("potoca.toml"), "version = 1\n").unwrap();
    }
    dir
}

/// Package `stock` must not verify the sibling module `stock_buggy`.
#[test]
fn rust_module_path_matches_whole_segments() {
    if !ready_rust() {
        return;
    }
    let dir = rust_project_files(
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"paths\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n",
            ),
            ("src/lib.rs", "pub mod stock;\npub mod stock_buggy;\n"),
            (
                "src/stock.rs",
                "#[derive(Default)]\npub struct Bin { pub n: i64 }\nimpl Bin { pub fn set(&mut self) { self.n = 2; } }\n",
            ),
            (
                "src/stock_buggy.rs",
                "#[derive(Default)]\npub struct Bin { pub n: i64 }\nimpl Bin { pub fn set(&mut self) { self.n = 1; } }\n",
            ),
        ],
        "version: 1\ntarget: { language: rust, package: stock, type: Bin }\nactions:\n  - name: set\n    ensures: [{ name: R, assert: \"n == 1\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (_code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
    assert_ne!(rs[0]["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
    assert_ne!(rs[0]["status"], "MODEL_CHECKED", "{}", rs[0]);
}

/// Default features must select the same branch Cargo compiles.
#[test]
fn rust_default_features_match_the_cargo_build() {
    if !ready_rust() {
        return;
    }
    let dir = rust_project_files(
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"featcrate\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[features]\ndefault = [\"bug\"]\nbug = []\n[dependencies]\n\n[workspace]\n",
            ),
            (
                "src/lib.rs",
                "#[derive(Default)]\npub struct Cell { pub n: i64 }\nimpl Cell {\n    pub fn mark(&mut self) { self.n = if cfg!(feature = \"bug\") { 666 } else { 1 }; }\n}\n",
            ),
        ],
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions:\n  - name: mark\n    ensures: [{ name: R, assert: \"n == 1\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
    assert_eq!(code, 1, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "VIOLATED", "{}", rs[0]);
    assert_eq!(prop(&rs[0], "R")["replay"]["outcome"], "confirmed");
}

/// A crate-local `wrapping_add` is not the core method, and a local
/// `unreachable_fallback` is not a panic.
#[test]
fn rust_local_names_are_not_std_items() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
fn wrapping_add(a: i64, b: i64) -> i64 { a - b }
fn unreachable_fallback() {}
#[derive(Default)]
pub struct Cell { pub n: i64 }
impl Cell {
    pub fn uwrap(&mut self) { self.n = wrapping_add(5, 3); }
    pub fn uunr(&mut self) { unreachable_fallback(); self.n = 1; }
}
"#;
    let wrap = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions:\n  - name: uwrap\n    ensures: [{ name: R, assert: \"n == 8\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (_code, rs) = json_in(wrap.path().into(), &["verify", "--exec"]);
    assert_ne!(rs[0]["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
    assert_ne!(rs[0]["status"], "MODEL_CHECKED", "{}", rs[0]);

    let unr = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions:\n  - name: uunr\n    ensures: [{ name: R, assert: \"n == 1\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (_code, rs) = json_in(unr.path().into(), &["verify", "--exec"]);
    assert_eq!(rs[0]["status"], "UNSUPPORTED", "{}", rs[0]);
    assert_ne!(rs[0]["status"], "VIOLATED", "{}", rs[0]);
}

/// Release `i8` subtraction that overflows wraps, and NoOverflow is violated.
#[test]
fn rust_release_plain_overflow_violates_no_overflow() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Default)]
pub struct Cell { pub i8_: i8 }
impl Cell {
    pub fn sub(&mut self) { self.i8_ = -128; self.i8_ -= 1; }
}
"#;
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions: [sub]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    set_rust_profile(dir.path(), "release");
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
    assert_eq!(code, 1, "{}", rs[0]);
    assert_eq!(
        prop(&rs[0], "NoOverflow")["status"],
        "VIOLATED",
        "{}",
        rs[0]
    );
}

/// Two enums with a variant named `Done` must not bind `Done` to the wrong one.
#[test]
fn rust_ambiguous_enum_constants_are_refused() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Left { #[default] Pending, Done }
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Right { Done, #[default] Pending }
#[derive(Default)]
pub struct Pair { pub a: Left, pub b: Right, pub n: i64 }
impl Pair {
    pub fn setb(&mut self) { self.b = Right::Done; self.a = Left::Done; self.n = 10; }
}
"#;
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Pair }\nactions:\n  - name: setb\n    ensures: [{ name: R, assert: \"b == Done\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (_code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
    let status = rs[0]["status"].as_str().unwrap_or("");
    assert!(status == "UNSUPPORTED" || status == "ERROR", "{}", rs[0]);
    let text = rs[0].to_string();
    assert!(
        text.contains("ambiguous") || text.contains("Done") || text.contains("unknown"),
        "{text}"
    );
}

/// Product sources must not hard-code the case-study type names.
#[test]
fn rust_product_sources_do_not_name_the_example_types() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut hits = Vec::new();
    for rel in [
        "frontends/rust/src/extract.rs",
        "frontends/rust/src/main.rs",
        "crates/potoca-rust/src/harness.rs",
        "crates/potoca-rust/src/lib.rs",
    ] {
        let text = std::fs::read_to_string(root.join(rel)).unwrap();
        for name in [
            "Inventory",
            "Payment",
            "StockError",
            "Authorized",
            "Captured",
            "Refunded",
        ] {
            if text.contains(name) {
                hits.push(format!("{rel} contains {name}"));
            }
        }
        if text.contains("\"Event\"") || text.contains("Event::") {
            hits.push(format!("{rel} contains Event"));
        }
    }
    assert!(hits.is_empty(), "{}", hits.join(", "));
}

/// Replay of a mutex type that is not the example, including a poisoned lock
/// and a panic message with a newline, and a later sequence still runs.
#[test]
fn rust_replay_handles_mutex_poison_and_newline_panics() {
    if !ready_rust() {
        return;
    }
    let dir = rust_project_files(
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"locks\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n",
            ),
            (
                "src/lib.rs",
                r#"
use std::sync::Mutex;
#[derive(Debug, Default)]
pub struct Inner { pub left: i64 }
#[derive(Debug, Default)]
pub struct Vault { pub slot: Mutex<Inner>, pub hits: i64 }
impl Vault {
    pub fn dec(&self) { let mut g = self.slot.lock().unwrap(); g.left -= 1; self.hits; }
    pub fn crash(&self) { let mut g = self.slot.lock().unwrap(); g.left = 7; panic!("a\nb"); }
}
"#,
            ),
        ],
        "version: 1\ntarget: { language: rust, package: ., type: Vault }\ninitial: { left: 1, hits: 0 }\nactions:\n  - name: crash\n    ensures: [{ name: R, assert: \"left >= 0\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
    assert_eq!(code, 1, "{}", rs[0]);
    let p = prop(&rs[0], "NoPanic");
    assert_eq!(p["status"], "VIOLATED", "{}", rs[0]);
    let message = p["message"].as_str().unwrap_or("");
    assert!(
        message.contains("a\nb"),
        "model panic message must be the constant string, got {message:?}"
    );
    assert_eq!(p["replay"]["outcome"], "confirmed", "{}", p["replay"]);
}

/// Assigning to a by-value parameter and matching a local Result are supported.
#[test]
fn rust_mut_parameter_and_local_result_match() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault { SoldOut, Other }
#[derive(Default)]
pub struct Cell { pub n: i64 }
impl Cell {
    pub fn bump(&mut self, mut q: i64) { q += 1; self.n = q; }
    pub fn pick(&mut self, q: i64) {
        let r: Result<(), Fault> = if q == 0 { Ok(()) } else { Err(Fault::Other) };
        self.n = match r { Ok(()) => 1, Err(Fault::SoldOut) => 2, Err(Fault::Other) => 3 };
    }
}
"#;
    let bump = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions:\n  - name: bump\n    params: { q: { range: [0, 1] } }\n    ensures: [{ name: R, assert: \"n == q + 1\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(bump.path().into(), &["verify", "--exec"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(prop(&rs[0], "R")["status"], "BOUNDED_VERIFIED", "{}", rs[0]);

    let pick = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions:\n  - name: pick\n    params: { q: { range: [0, 1] } }\n    ensures: [{ name: R, assert: \"(q == 0 => n == 1) && (q == 1 => n == 3)\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(pick.path().into(), &["verify", "--exec"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(prop(&rs[0], "R")["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
}

/// A straight-line method with 200 local steps finishes under a time limit.
#[test]
fn rust_long_straight_line_method_finishes() {
    if !ready_rust() {
        return;
    }
    let mut body = String::from("    pub fn walk(&mut self) {\n        let mut x = 0i64;\n");
    for _ in 0..200 {
        body.push_str("        x = x + 1;\n");
    }
    body.push_str("        self.n = x;\n    }\n");
    let lib =
        format!("#[derive(Default)]\npub struct Cell {{ pub n: i64 }}\nimpl Cell {{\n{body}}}\n");
    let dir = rust_project(
        &lib,
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions:\n  - name: walk\n    ensures: [{ name: R, assert: \"n == 200\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let start = std::time::Instant::now();
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
    assert!(
        start.elapsed() < std::time::Duration::from_secs(30),
        "took {:?}",
        start.elapsed()
    );
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(prop(&rs[0], "R")["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
}

/// `include_str!` is refused, and the default enum variant comes from the compiler.
#[test]
fn rust_include_is_refused_and_default_enum_comes_from_the_compiler() {
    if !ready_rust() {
        return;
    }
    let inc = rust_project_files(
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"inc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n",
            ),
            (
                "src/lib.rs",
                "const N: &str = include_str!(\"n.txt\");\n#[derive(Default)]\npub struct Cell { pub n: i64 }\nimpl Cell { pub fn set(&mut self) { self.n = N.len() as i64; } }\n",
            ),
            ("src/n.txt", "abcd"),
        ],
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions: [set]\ninvariants: [{ name: Z, assert: \"n == 0\" }]\nchecks: { vacuity: false }\n",
    );
    let (_code, out, err) = potoca_in(inc.path().into(), &["check"]);
    let text = format!("{out}{err}");
    assert!(
        text.contains("include") || text.contains("UNSUPPORTED") || text.contains("refused"),
        "{text}"
    );

    let lib = r#"
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mode { Idle, #[default] Busy }
#[derive(Default)]
pub struct Cell { pub mode: Mode }
impl Cell { pub fn nop(&mut self) {} }
"#;
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions: [nop]\ninvariants: [{ name: Busy, assert: \"mode == Busy\" }]\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "MODEL_CHECKED", "{}", rs[0]);
}

/// Returning `Result<(), E>` must generate a model TLC can parse.
#[test]
fn rust_result_return_model_parses() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault { SoldOut, Other }
#[derive(Default)]
pub struct Cell { pub n: i64 }
impl Cell {
    pub fn fault(&mut self, q: i64) -> Result<(), Fault> {
        if q == 0 { return Err(Fault::SoldOut); }
        self.n = 1;
        Ok(())
    }
}
"#;
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions:\n  - name: fault\n    params: { q: { range: [0, 1] } }\n    ensures: [{ name: R, assert: \"q == 1 => n == 1\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(prop(&rs[0], "R")["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
}

/// A contract literal at `i128::MAX` must not panic the checker.
#[test]
fn rust_i128_max_literal_does_not_panic() {
    if !ready_rust() {
        return;
    }
    let dir = rust_project(
        "#[derive(Default)]\npub struct Cell { pub n: i64 }\nimpl Cell { pub fn nop(&mut self) {} }\n",
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions: [nop]\ninvariants: [{ name: Z, assert: \"n <= 170141183460469231731687303715884105727\" }]\nchecks: { vacuity: false }\n",
    );
    let (_code, out, err) = potoca_in(dir.path().into(), &["verify", "--exec"]);
    let text = format!("{out}{err}");
    assert!(
        !text.contains("panicked") && !text.contains("attempt to add with overflow"),
        "{text}"
    );
}

/// A state field named `m` must not shadow the replay snapshot map.
#[test]
fn rust_replay_accepts_a_field_named_m() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Default)]
pub struct Ledger { pub m: i64, pub n: i64 }
impl Ledger {
    pub fn bump(&mut self) { self.n = self.m + 1; }
}
"#;
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Ledger }\ninitial: { m: 4, n: 0 }\nactions:\n  - name: bump\n    ensures: [{ name: R, assert: \"n == 0\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
    assert_eq!(code, 1, "{}", rs[0]);
    let p = prop(&rs[0], "R");
    assert_eq!(p["status"], "VIOLATED", "{}", rs[0]);
    assert_eq!(p["replay"]["outcome"], "confirmed", "{}", p["replay"]);
}

/// After a data race, a property that still holds is not MODEL_CHECKED.
#[test]
fn rust_race_only_properties_are_not_model_checked() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Default)]
pub struct Cell { pub n: i64 }
impl Cell {
    pub fn set(&mut self) { self.n = 1; }
    pub fn get(&mut self) { let _ = self.n; }
}
"#;
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions: [set, get]\ninvariants: [{ name: Small, assert: \"n == 0 || n == 1\" }]\nmodel: { callers: 2 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
    assert_eq!(code, 1, "{}", rs[0]);
    assert_eq!(
        prop(&rs[0], "NoDataRace")["status"],
        "VIOLATED",
        "{}",
        rs[0]
    );
    for name in ["NoPanic", "NoOverflow", "Small"] {
        let p = prop(&rs[0], name);
        assert_ne!(p["status"], "MODEL_CHECKED", "{name}: {p}");
        assert!(
            p["message"].as_str().unwrap_or("").contains("data race"),
            "{name}: {p}"
        );
    }
    assert_ne!(rs[0]["exploration"]["max_calls"], Value::Null, "{}", rs[0]);
}

/// Conformance must treat a Rust bounds panic as the same failure as the model.
#[test]
fn rust_bounds_panic_conformance_agrees() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Default)]
pub struct Cell { pub a: [i64; 2], pub n: i64 }
impl Cell {
    pub fn at(&mut self, i: usize) { self.n = self.a[i]; }
}
"#;
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions:\n  - name: at\n    params: { i: { range: [0, 3] } }\ninvariants: [{ name: Ok, assert: \"n >= 0\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let cfg = std::fs::read_to_string(dir.path().join("potoca.toml")).unwrap();
    std::fs::write(
        dir.path().join("potoca.toml"),
        format!("{cfg}\n[execution]\nconformance_samples = 8\n"),
    )
    .unwrap();
    let (_code, rs) = json_in(dir.path().into(), &["verify", "--exec", "--conformance"]);
    assert_eq!(prop(&rs[0], "NoPanic")["status"], "VIOLATED", "{}", rs[0]);
    assert_eq!(
        prop(&rs[0], "NoPanic")["replay"]["outcome"],
        "confirmed",
        "{}",
        rs[0]
    );
    assert_eq!(
        prop(&rs[0], "Conformance")["status"],
        "PROPERTY_TESTED",
        "{}",
        rs[0]
    );
}

/// Array literals built from locals must keep those locals in the model.
#[test]
fn rust_array_literal_from_locals_is_modelled() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Default)]
pub struct Row { pub cells: [i64; 3], pub total: i64 }
impl Row {
    pub fn fill(&mut self) {
        let k = 2i64;
        self.cells = [k, k * 2, k + 1];
        self.total = self.cells[0] + self.cells[1] + self.cells[2];
    }
}
"#;
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Row }\nactions:\n  - name: fill\n    ensures: [{ name: R, assert: \"total == 9\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(prop(&rs[0], "R")["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
}

/// Replay must compile when the error enum and a state enum are private to the
/// module, including an enum that the module only imports.
#[test]
fn rust_replay_sees_private_and_imported_enums() {
    if !ready_rust() {
        return;
    }
    let dir = rust_project_files(
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"vault\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n",
            ),
            (
                "src/lib.rs",
                "pub mod store;\n#[derive(Debug, Clone, Copy, PartialEq, Eq)]\nenum Fault { Empty }\n",
            ),
            (
                "src/store.rs",
                r#"
use crate::Fault;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode { Idle, Busy }
#[derive(Debug)]
pub struct Bin { pub n: i64, mode: Mode }
impl Default for Bin {
    fn default() -> Self { Bin { n: 0, mode: Mode::Idle } }
}
impl Bin {
    pub fn take(&mut self) -> Result<(), Fault> {
        if self.n == 0 { return Err(Fault::Empty); }
        self.n -= 1;
        self.mode = Mode::Busy;
        Ok(())
    }
}
"#,
            ),
        ],
        "version: 1\ntarget: { language: rust, package: store, type: Bin }\ninitial: { n: 1, mode: 0 }\nactions:\n  - name: take\n    ensures: [{ name: R, assert: \"n == 0\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec", "--conformance"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(prop(&rs[0], "R")["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
    assert_eq!(
        prop(&rs[0], "Conformance")["status"],
        "PROPERTY_TESTED",
        "{}",
        rs[0]
    );
}

/// A hand-written PartialEq that always returns true is not discriminant equality.
/// The compiled method stores 1; modelling `==` as discriminants would store 2.
#[test]
fn rust_hand_written_partial_eq_is_not_discriminant_equality() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Debug, Clone, Copy, Default)]
pub enum Shade { #[default] A, B }
impl PartialEq for Shade {
    fn eq(&self, _other: &Shade) -> bool { true }
}
#[derive(Debug, Default)]
pub struct Beacon { pub lit: i64, pub shade: Shade }
impl Beacon {
    pub fn mark(&mut self) {
        self.shade = Shade::A;
        self.lit = if self.shade == Shade::B { 1 } else { 2 };
    }
}
"#;
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Beacon }\ninitial: { lit: 0, shade: 0 }\nactions:\n  - name: mark\n    ensures: [{ name: R, assert: \"lit == 2\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify"]);
    assert_ne!(
        rs[0]["status"], "BOUNDED_VERIFIED",
        "hand-written PartialEq must not pass as discriminant equality: {}",
        rs[0]
    );
    assert_ne!(rs[0]["status"], "MODEL_CHECKED", "{}", rs[0]);
    assert_eq!(rs[0]["status"], "UNSUPPORTED", "{}", rs[0]);
    assert_ne!(code, 0, "{}", rs[0]);
    let text = rs[0].to_string();
    assert!(
        text.contains("PartialEq") || text.contains("derived"),
        "{text}"
    );

    let derived = r#"
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Shade { #[default] A, B }
#[derive(Debug, Default)]
pub struct Beacon { pub lit: i64, pub shade: Shade }
impl Beacon {
    pub fn mark(&mut self) {
        self.shade = Shade::A;
        self.lit = if self.shade == Shade::B { 1 } else { 2 };
    }
}
"#;
    let dir = rust_project(
        derived,
        "version: 1\ntarget: { language: rust, package: ., type: Beacon }\ninitial: { lit: 0, shade: 0 }\nactions:\n  - name: mark\n    ensures: [{ name: R, assert: \"lit == 2\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
}

/// An enum whose discriminants are -2 and 5 has no zero value.
#[test]
fn rust_enum_without_zero_discriminant_rejects_a_missing_or_invalid_initial() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[repr(i8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level { Lo = -2, Hi = 5 }
#[derive(Debug)]
pub struct Gauge { pub n: i64, pub level: Level }
impl Gauge {
    pub fn hold(&mut self) { self.n += 0; }
}
"#;
    let omitted = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Gauge }\nactions: [hold]\ninvariants: [{ name: Z, assert: \"n == 0\" }]\nchecks: { vacuity: false }\n",
    );
    let (_code, out, err) = potoca_in(omitted.path().into(), &["check"]);
    let text = format!("{out}{err}");
    assert!(
        text.contains("initial") && (text.contains("level") || text.contains("Level")),
        "omitted initial must be refused: {text}"
    );
    assert!(!text.contains("BOUNDED_VERIFIED"), "{text}");
    assert!(!text.starts_with("ok"), "{text}");

    let zero = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Gauge }\ninitial: { level: 0 }\nactions: [hold]\ninvariants: [{ name: Z, assert: \"n == 0\" }]\nchecks: { vacuity: false }\n",
    );
    let (_code, out, err) = potoca_in(zero.path().into(), &["check"]);
    let text = format!("{out}{err}");
    assert!(
        text.contains('0')
            && (text.contains("Level") || text.contains("discriminant") || text.contains("level")),
        "discriminant 0 must be refused: {text}"
    );

    let named = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Gauge }\ninitial: { level: Hi }\nactions: [hold]\ninvariants: [{ name: Z, assert: \"n == 0\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(named.path().into(), &["verify"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
}

/// Omitting initial must not silently ignore a hand-written Default.
#[test]
fn rust_omitted_initial_warns_when_default_is_hand_written() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Debug)]
pub struct Lantern { pub lit: i64, pub wick: i64 }
impl Default for Lantern {
    fn default() -> Self { Lantern { lit: 5, wick: 2 } }
}
impl Lantern {
    pub fn hold(&mut self) { self.lit += 0; }
}
"#;
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Lantern }\nactions: [hold]\ninvariants: [{ name: Z, assert: \"lit == 0\" }]\nchecks: { vacuity: false }\n",
    );
    let (_code, out, err) = potoca_in(dir.path().into(), &["check"]);
    let text = format!("{out}{err}");
    assert!(
        text.contains("Default::default") || text.contains("Default"),
        "missing warning about Default: {text}"
    );
    assert!(text.contains("lit") && text.contains("wick"), "{text}");
}

/// `initial` accepts a variant name, and a qualified name when the bare name is ambiguous.
#[test]
fn rust_initial_accepts_enum_variant_names() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Shade { #[default] A, B }
#[derive(Debug, Default)]
pub struct Beacon { pub shade: Shade }
impl Beacon {
    pub fn hold(&mut self) { self.shade = Shade::A; }
}
"#;
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Beacon }\ninitial: { shade: B }\nactions:\n  - name: hold\n    ensures: [{ name: R, assert: \"shade == A\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "BOUNDED_VERIFIED", "{}", rs[0]);

    let ambig = r#"
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Shade { #[default] A, Blue }
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Tone { #[default] Blue, Red }
#[derive(Debug, Default)]
pub struct Beacon { pub shade: Shade, pub tone: Tone }
impl Beacon {
    pub fn hold(&mut self) { self.shade = Shade::A; }
}
"#;
    let bare = rust_project(
        ambig,
        "version: 1\ntarget: { language: rust, package: ., type: Beacon }\ninitial: { shade: Blue, tone: Tone::Blue }\nactions: [hold]\nchecks: { vacuity: false }\n",
    );
    let (_code, out, err) = potoca_in(bare.path().into(), &["check"]);
    let text = format!("{out}{err}");
    assert!(
        text.contains("Shade::Blue") || text.contains("ambiguous"),
        "bare ambiguous variant must be refused: {text}"
    );
    assert!(!text.starts_with("ok"), "{text}");

    let qualified = rust_project(
        ambig,
        "version: 1\ntarget: { language: rust, package: ., type: Beacon }\ninitial: { shade: Shade::Blue, tone: Tone::Blue }\nactions:\n  - name: hold\n    ensures: [{ name: R, assert: \"shade == A\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(qualified.path().into(), &["verify"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
}

/// discover and suggest analyse Go only. A Rust project gets a clear refusal.
#[test]
fn rust_discover_and_suggest_are_refused() {
    if !ready_rust() {
        return;
    }
    let dir = rust_project(
        "#[derive(Default)]\npub struct Cell { pub n: i64 }\nimpl Cell { pub fn nop(&mut self) {} }\n",
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions: [nop]\nchecks: { vacuity: false }\n",
    );
    let (code, out, err) = potoca_in(dir.path().into(), &["discover"]);
    let text = format!("{out}{err}");
    assert_ne!(code, 0, "{text}");
    assert!(
        text.to_lowercase().contains("rust") && text.to_lowercase().contains("go"),
        "{text}"
    );
    assert!(!text.contains("potoca-go-frontend"), "{text}");

    let (code, out, err) = potoca_in(dir.path().into(), &["suggest", "Cell"]);
    let text = format!("{out}{err}");
    assert_ne!(code, 0, "{text}");
    assert!(
        text.to_lowercase().contains("rust") && text.to_lowercase().contains("go"),
        "{text}"
    );
    assert!(!text.contains("potoca-go-frontend"), "{text}");
}

/// `return Err(Kind::Left)` and `Err(local)` keep the variant the compiled
/// program returns. An empty error id is not a match.
#[test]
fn rust_err_variant_is_kept_for_early_return_and_local_payload() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind { Left, Right }
#[derive(Default)]
pub struct Cell { pub n: i64 }
impl Cell {
    pub fn early(&mut self, k: i64) -> Result<(), Kind> {
        if k == 0 { return Err(Kind::Left); }
        if k == 1 { return Err(Kind::Right); }
        Ok(())
    }
    pub fn local(&mut self, k: i64) -> Result<(), Kind> {
        let e = if k == 0 { Kind::Left } else { Kind::Right };
        Err(e)
    }
}
"#;
    let printed = compiled_rust_out(
        lib,
        r#"
fn main() {
    let mut s = probe::Cell::default();
    println!("{:?}", s.early(0));
    let mut s = probe::Cell::default();
    println!("{:?}", s.local(1));
}
"#,
        false,
    );
    assert_eq!(printed.trim(), "Err(Left)\nErr(Right)");
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions:\n  - name: early\n    params: { k: { range: [0, 2] } }\n    ensures: [{ name: R, assert: \"(k == 0 => result == Left) && (k == 1 => result == Right) && (k == 2 => result == nil)\" }]\n  - name: local\n    params: { k: { range: [0, 1] } }\n    ensures: [{ name: L, assert: \"(k == 0 => result == Left) && (k == 1 => result == Right)\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec", "--conformance"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
    assert_eq!(prop(&rs[0], "R")["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
    assert_eq!(prop(&rs[0], "L")["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
    assert_eq!(
        prop(&rs[0], "Conformance")["status"],
        "PROPERTY_TESTED",
        "{}",
        rs[0]
    );
}

/// Unsigned wrapping is the modular result, including subtraction below zero,
/// and it is not a NoOverflow violation.
#[test]
fn rust_unsigned_wrapping_matches_every_width_and_operation() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Default)]
pub struct Cell {
    pub a8: u8, pub s8: u8, pub m8: u8,
    pub a16: u16, pub s16: u16, pub m16: u16,
    pub a32: u32, pub s32: u32, pub m32: u32,
}
impl Cell {
    pub fn wrap(&mut self) {
        self.a8 = 255u8.wrapping_add(1);
        self.s8 = 0u8.wrapping_sub(1);
        self.m8 = 255u8.wrapping_mul(2);
        self.a16 = 65535u16.wrapping_add(1);
        self.s16 = 0u16.wrapping_sub(1);
        self.m16 = 65535u16.wrapping_mul(2);
        self.a32 = 1u32.wrapping_add(2);
        self.s32 = 0u32.wrapping_sub(1);
        self.m32 = 3u32.wrapping_mul(4);
    }
}
"#;
    let printed = compiled_rust_out(
        lib,
        r#"
fn main() {
    let mut s = probe::Cell::default();
    s.wrap();
    println!("{} {} {} {} {} {} {} {} {}", s.a8, s.s8, s.m8, s.a16, s.s16, s.m16, s.a32, s.s32, s.m32);
}
"#,
        false,
    );
    assert_eq!(printed.trim(), "0 255 254 0 65535 65534 3 4294967295 12");
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions:\n  - name: wrap\n    ensures: [{ name: R, assert: \"a8 == 0 && s8 == 255 && m8 == 254 && a16 == 0 && s16 == 65535 && m16 == 65534 && a32 == 3 && m32 == 12\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify"]);
    assert_ne!(
        prop(&rs[0], "NoOverflow")["status"],
        "VIOLATED",
        "{}",
        rs[0]
    );
    // u32::MAX is outside TLC integers, so that field may stop the run.
    // The widths TLC can represent must stay exact.
    let status = rs[0]["status"].as_str().unwrap_or("");
    assert!(
        status == "BOUNDED_VERIFIED" || status == "INCONCLUSIVE",
        "{}",
        rs[0]
    );
    if status == "BOUNDED_VERIFIED" {
        assert_eq!(code, 0, "{}", rs[0]);
        assert_eq!(prop(&rs[0], "R")["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
    }
}

/// Cargo enables the feature named `default` when that feature is declared.
#[test]
fn rust_feature_named_default_matches_the_cargo_build() {
    if !ready_rust() {
        return;
    }
    let dir = rust_project_files(
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"defcrate\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[features]\ndefault = []\n[dependencies]\n\n[workspace]\n",
            ),
            (
                "src/lib.rs",
                "#[derive(Default)]\npub struct Cell { pub n: i64 }\nimpl Cell {\n    pub fn mark(&mut self) { self.n = if cfg!(feature = \"default\") { 1 } else { 2 }; }\n}\n",
            ),
        ],
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions:\n  - name: mark\n    ensures: [{ name: R, assert: \"n == 1\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec", "--conformance"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
}

/// Dropping a reference to a mutex guard does not unlock the mutex.
#[test]
fn rust_drop_of_a_guard_reference_does_not_unlock() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
use std::sync::Mutex;
#[derive(Default)]
pub struct In { pub left: i64 }
#[derive(Default)]
pub struct Lock { pub st: Mutex<In> }
impl Lock {
    pub fn hold(&self) {
        let mut g = self.st.lock().unwrap();
        let r = &g;
        drop(r);
        g.left = 1;
    }
}
"#;
    let printed = compiled_rust_out(
        lib,
        r#"
fn main() {
    let s = probe::Lock::default();
    s.hold();
    println!("{}", s.st.lock().unwrap().left);
}
"#,
        false,
    );
    assert_eq!(printed.trim(), "1");
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Lock }\nactions: [hold]\ninvariants: [{ name: Left, assert: \"left == 0\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
    assert_eq!(code, 1, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "VIOLATED", "{}", rs[0]);
    assert_eq!(prop(&rs[0], "Left")["status"], "VIOLATED", "{}", rs[0]);
    assert_ne!(prop(&rs[0], "NoPanic")["status"], "VIOLATED", "{}", rs[0]);
}

/// A Default body with control flow is not read as its first aggregate.
#[test]
fn rust_control_flow_default_requires_initial() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode { Idle, Off }
fn yes() -> bool { true }
impl Default for Mode {
    fn default() -> Self {
        let mut m = Mode::Idle;
        if yes() { m = Mode::Off; }
        m
    }
}
#[derive(Default)]
pub struct Cell { pub mode: Mode, pub n: i64 }
impl Cell {
    pub fn keep(&mut self) { self.n = self.mode as i64; }
}
"#;
    let printed = compiled_rust_out(
        lib,
        r#"
fn main() {
    let m = probe::Mode::default();
    println!("{}", m as i64);
}
"#,
        false,
    );
    assert_eq!(printed.trim(), "1");
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions:\n  - name: keep\n    ensures: [{ name: R, assert: \"n == 0\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, out, err) = potoca_in(dir.path().into(), &["check"]);
    let text = format!("{out}{err}");
    assert_ne!(code, 0, "{text}");
    assert!(
        text.contains("initial"),
        "omitted initial must be refused when Default is not a single constant: {text}"
    );
}

/// A second enum with the same short name must not hide a control-flow Default.
#[test]
fn rust_shared_enum_name_still_requires_initial_for_control_flow_default() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
pub mod left {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Tone { Low, High }
    fn ready() -> bool { true }
    impl Default for Tone {
        fn default() -> Self {
            let mut tone = Tone::Low;
            if ready() { tone = Tone::High; }
            tone
        }
    }
}
pub mod right {
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub enum Tone { #[default] Low = 7, High = 9 }
}
#[derive(Default)]
pub struct Lamp { pub tone: left::Tone, pub n: i64 }
impl Lamp {
    pub fn keep(&mut self) { self.n = self.tone as i64; }
}
"#;
    let printed = compiled_rust_out(
        lib,
        r#"
fn main() {
    let mut lamp = probe::Lamp::default();
    println!("default {}", lamp.tone as i64);
    lamp.keep();
    println!("keep {}", lamp.n);
}
"#,
        false,
    );
    assert_eq!(printed.trim(), "default 1\nkeep 1");
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Lamp }\nactions:\n  - name: keep\n    ensures: [{ name: R, assert: \"n == 0\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, out, err) = potoca_in(dir.path().into(), &["check"]);
    let text = format!("{out}{err}");
    assert_ne!(code, 0, "{text}");
    assert!(
        text.contains("initial"),
        "a shared short name must not skip the initial requirement: {text}"
    );
    assert!(!text.contains("BOUNDED_VERIFIED"), "{text}");
    let (vcode, results) = json_in(dir.path().into(), &["verify"]);
    assert_ne!(vcode, 0, "{}", results[0]);
    assert_ne!(results[0]["status"], "BOUNDED_VERIFIED", "{}", results[0]);
    assert_ne!(results[0]["status"], "MODEL_CHECKED", "{}", results[0]);
}

/// A user Drop that panics is not ignored on a local or on `mem::drop`.
#[test]
fn rust_user_drop_is_not_ignored() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Debug, PartialEq, Eq)]
pub enum Flag { On }
impl Drop for Flag { fn drop(&mut self) { panic!("flag dropped"); } }
#[derive(Default)]
pub struct Cell { pub n: i64 }
impl Cell {
    pub fn local(&mut self) { let _f = Flag::On; self.n = 1; }
    pub fn explicit(&mut self) { std::mem::drop(Flag::On); self.n = 1; }
}
"#;
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions:\n  - name: local\n    ensures: [{ name: R, assert: \"n == 1\" }]\n  - name: explicit\n    ensures: [{ name: E, assert: \"n == 1\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (_code, rs) = json_in(dir.path().into(), &["verify"]);
    assert_eq!(rs[0]["status"], "UNSUPPORTED", "{}", rs[0]);
    if let Some(props) = rs[0]["properties"].as_array() {
        for prop in props {
            if prop["name"] == "NoPanic" {
                assert_ne!(prop["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
            }
        }
    }
}

/// `Mutex<union>` and `Mutex<enum>` are not flattened as independent struct fields.
#[test]
fn rust_mutex_union_and_enum_payloads_are_refused() {
    if !ready_rust() {
        return;
    }
    let union_lib = r#"
use std::sync::Mutex;
#[derive(Clone, Copy)]
pub union Bits { pub a: u8, pub b: u8 }
impl Default for Bits { fn default() -> Self { Bits { a: 0 } } }
pub struct Cell { pub m: Mutex<Bits> }
impl Default for Cell { fn default() -> Self { Self { m: Mutex::new(Bits::default()) } } }
impl Cell {
    pub fn seta(&self) { let mut g = self.m.lock().unwrap(); g.a = 1; }
}
"#;
    let printed = compiled_rust_out(
        union_lib,
        r#"
fn main() {
    let s = probe::Cell::default();
    s.seta();
    let g = s.m.lock().unwrap();
    println!("{}", unsafe { g.b });
}
"#,
        false,
    );
    assert_eq!(printed.trim(), "1");
    let dir = rust_project(
        union_lib,
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions: [seta]\ninvariants: [{ name: B0, assert: \"b == 0\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (_code, rs) = json_in(dir.path().into(), &["verify"]);
    assert_ne!(rs[0]["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
    assert_ne!(rs[0]["status"], "MODEL_CHECKED", "{}", rs[0]);

    let enum_lib = r#"
use std::sync::Mutex;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode { #[default] A, B }
pub struct Cell { pub m: Mutex<Mode> }
impl Default for Cell { fn default() -> Self { Self { m: Mutex::new(Mode::A) } } }
impl Cell {
    pub fn kind(&self) -> i64 {
        let g = self.m.lock().unwrap();
        match *g { Mode::A => 0, Mode::B => 1 }
    }
}
"#;
    let dir = rust_project(
        enum_lib,
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions:\n  - name: kind\n    ensures: [{ name: R, assert: \"result == 0\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (_code, rs) = json_in(dir.path().into(), &["verify"]);
    assert_ne!(rs[0]["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
}

/// `Deref::deref(&self)` returns `&Self`, so a later field read uses the outer field.
#[test]
fn rust_deref_of_receiver_reads_the_outer_field() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
use std::sync::Mutex;
#[derive(Default)]
pub struct In { pub left: i64 }
#[derive(Default)]
pub struct Cell { pub n: i64, pub st: Mutex<In> }
impl Cell {
    pub fn keep(&mut self) {
        let r = std::ops::Deref::deref(&self);
        self.n = r.n;
    }
}
"#;
    let printed = compiled_rust_out(
        lib,
        r#"
fn main() {
    let mut s = probe::Cell { n: 5, st: std::sync::Mutex::new(probe::In { left: 9 }) };
    s.keep();
    println!("{}", s.n);
}
"#,
        false,
    );
    assert_eq!(printed.trim(), "5");
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\ninitial: { n: 5, left: 9 }\nactions:\n  - name: keep\n    ensures: [{ name: R, assert: \"n == 5 && left == 9\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
}

/// Two error enums that share a variant name are not merged into one error.
#[test]
fn rust_shared_error_variant_names_are_refused() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum First { Failed }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Second { Failed, Other }
#[derive(Default)]
pub struct Cell { pub n: i64 }
impl Cell {
    pub fn one(&mut self) -> Result<(), First> { self.n = 1; Err(First::Failed) }
    pub fn two(&mut self) -> Result<(), Second> { self.n = 2; Err(Second::Other) }
}
"#;
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions:\n  - name: one\n    ensures: [{ name: R, assert: \"result == Failed\" }]\n  - name: two\n    ensures: [{ name: S, assert: \"result == Other\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, out, err) = potoca_in(dir.path().into(), &["check"]);
    let text = format!("{out}{err}");
    assert_ne!(code, 0, "{text}");
    assert!(
        text.contains("Failed") && (text.contains("ambiguous") || text.contains("more than one")),
        "shared error variant must be refused: {text}"
    );
}

/// A branch that binds different fields to one reference is not read as one field.
#[test]
fn rust_branch_selected_field_reference_is_exact_or_refused() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Default)]
pub struct Cell { pub a: i64, pub b: i64, pub c: i64 }
impl Cell {
    pub fn pick(&mut self, k: i64) {
        self.a = 1;
        self.b = 2;
        let r = if k == 0 { &self.a } else { &self.b };
        self.c = *r;
    }
}
"#;
    let printed = compiled_rust_out(
        lib,
        r#"
fn main() {
    let mut s = probe::Cell::default();
    s.pick(0);
    let c0 = s.c;
    let mut s = probe::Cell::default();
    s.pick(1);
    println!("{c0} {}", s.c);
}
"#,
        false,
    );
    assert_eq!(printed.trim(), "1 2");
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions:\n  - name: pick\n    params: { k: { range: [0, 1] } }\n    ensures: [{ name: R, assert: \"(k == 0 => c == 1) && (k == 1 => c == 2)\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (_code, rs) = json_in(dir.path().into(), &["verify"]);
    let status = rs[0]["status"].as_str().unwrap_or("");
    assert!(
        status == "UNSUPPORTED" || status == "BOUNDED_VERIFIED",
        "branch-selected reference must be exact or refused: {}",
        rs[0]
    );
    if status == "BOUNDED_VERIFIED" {
        assert_eq!(prop(&rs[0], "R")["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
    }
}

/// Replacing a state field whose type implements `Drop` runs that destructor.
/// The model must not treat the replacement as a plain store.
#[test]
fn rust_user_drop_on_a_replaced_state_field_is_not_ignored() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Debug, PartialEq, Eq)]
pub enum Flag { On }
impl Drop for Flag { fn drop(&mut self) { panic!("flag dropped"); } }
pub struct Cell { pub flag: Flag, pub n: i64 }
impl Default for Cell { fn default() -> Self { Self { flag: Flag::On, n: 0 } } }
impl Cell {
    pub fn replace(&mut self) {
        self.flag = Flag::On;
        self.n = 1;
    }
}
"#;
    let printed = compiled_rust_out(
        lib,
        r#"
fn main() {
    let mut s = probe::Cell::default();
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| s.replace())).is_err();
    println!("{panicked} {}", s.n);
    std::mem::forget(s);
}
"#,
        false,
    );
    assert_eq!(printed.trim(), "true 0");
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\ninitial: { flag: 0, n: 0 }\nactions:\n  - name: replace\n    ensures: [{ name: R, assert: \"n == 1\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (_code, rs) = json_in(dir.path().into(), &["verify"]);
    assert_ne!(rs[0]["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
    assert_ne!(rs[0]["status"], "MODEL_CHECKED", "{}", rs[0]);
}

/// A workspace `[profile.dev]` applies to a member. Overflow wraps, and
/// `NoOverflow` is violated.
#[test]
fn rust_workspace_profile_overflow_matches_the_member_build() {
    if !ready_rust() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let member = dir.path().join("member");
    std::fs::create_dir_all(member.join("src")).unwrap();
    std::fs::create_dir_all(member.join(".potoca/contracts")).unwrap();
    std::fs::write(
        dir.path().join("Cargo.toml"),
        "[workspace]\nmembers = [\"member\"]\n[profile.dev]\noverflow-checks = false\n[profile.test]\noverflow-checks = false\n",
    )
    .unwrap();
    std::fs::write(
        member.join("Cargo.toml"),
        "[package]\nname = \"member\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n",
    )
    .unwrap();
    std::fs::write(
        member.join("src/lib.rs"),
        "#[derive(Default)]\npub struct Cell { pub n: i8 }\nimpl Cell { pub fn inc(&mut self) { self.n += 1; } }\n",
    )
    .unwrap();
    std::fs::write(member.join("potoca.toml"), "version = 1\n").unwrap();
    std::fs::write(
        member.join(".potoca/contracts/inc.proof.yaml"),
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\ninitial: { n: 127 }\nactions: [inc]\ninvariants: [{ name: N, assert: \"n == 127\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    )
    .unwrap();
    // 127 + 1 wraps to -128 when the workspace disables overflow checks.
    let bin = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(bin.path().join("src")).unwrap();
    std::fs::write(
        bin.path().join("Cargo.toml"),
        "[workspace]\nmembers = [\"member\"]\n[profile.dev]\noverflow-checks = false\n[profile.test]\noverflow-checks = false\n",
    )
    .unwrap();
    std::fs::create_dir_all(bin.path().join("member/src")).unwrap();
    std::fs::write(
        bin.path().join("member/Cargo.toml"),
        "[package]\nname = \"member\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[[bin]]\nname = \"show\"\npath = \"src/show.rs\"\n",
    )
    .unwrap();
    std::fs::write(
        bin.path().join("member/src/lib.rs"),
        "#[derive(Default)]\npub struct Cell { pub n: i8 }\nimpl Cell { pub fn inc(&mut self) { self.n += 1; } }\n",
    )
    .unwrap();
    std::fs::write(
        bin.path().join("member/src/show.rs"),
        "fn main() { let mut c = member::Cell { n: 127 }; c.inc(); println!(\"{}\", c.n); }\n",
    )
    .unwrap();
    let out = Command::new("cargo")
        .args(["run", "--offline", "--quiet", "--bin", "show"])
        .current_dir(bin.path().join("member"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "-128");
    let (code, rs) = json_in(member, &["verify", "--exec"]);
    assert_eq!(code, 1, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "VIOLATED", "{}", rs[0]);
    assert_eq!(
        prop(&rs[0], "NoOverflow")["status"],
        "VIOLATED",
        "{}",
        rs[0]
    );
}

/// Non-linker rustflags, including `--cfg`, reach extraction.
#[test]
fn rust_non_linker_rustflags_cfg_matches_the_cargo_build() {
    if !ready_rust() {
        return;
    }
    let dir = rust_project_files(
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"rflag\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n",
            ),
            (
                ".cargo/config.toml",
                "[build]\nrustflags = [\"--cfg\", \"potoca_probe\"]\n",
            ),
            (
                "src/lib.rs",
                "#[derive(Default)]\npub struct Cell { pub n: i64 }\nimpl Cell { pub fn mark(&mut self) { self.n = if cfg!(potoca_probe) { 1 } else { 2 }; } }\n",
            ),
        ],
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions:\n  - name: mark\n    ensures: [{ name: R, assert: \"n == 1\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec", "--conformance"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
}

/// A non-Copy enum field is replayed by discriminant, and the violation is confirmed.
#[test]
fn rust_non_copy_enum_replay_confirms_the_counterexample() {
    if !ready_rust() {
        return;
    }
    let dir = rust_project(
        r#"
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode { A, B }
pub struct Cell { pub mode: Mode }
impl Default for Cell { fn default() -> Self { Self { mode: Mode::A } } }
impl Cell { pub fn flip(&mut self) { self.mode = Mode::B; } }
"#,
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\ninitial: { mode: A }\nactions: [flip]\ninvariants: [{ name: M, assert: \"mode == A\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
    assert_eq!(code, 1, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "VIOLATED", "{}", rs[0]);
    assert_eq!(
        prop(&rs[0], "M")["replay"]["outcome"],
        "confirmed",
        "{}",
        rs[0]
    );
}

/// `include_str !` with a space is still a compile-time read and is refused.
#[test]
fn rust_include_str_with_a_space_is_refused() {
    if !ready_rust() {
        return;
    }
    let dir = rust_project_files(
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"inc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n",
            ),
            ("n.txt", "4"),
            (
                "src/lib.rs",
                "#[derive(Default)]\npub struct Cell { pub n: i64 }\nimpl Cell { pub fn mark(&mut self) { self.n = include_str ! (\"../n.txt\").parse().unwrap(); } }\n",
            ),
        ],
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions: [mark]\ninvariants: [{ name: Z, assert: \"n == 0\" }]\nchecks: { vacuity: false }\n",
    );
    let (code, out, err) = potoca_in(dir.path().into(), &["check"]);
    let text = format!("{out}{err}");
    assert_ne!(code, 0, "{text}");
    assert!(text.contains("include_str"), "{text}");
}

/// A rustflags response file that names a linker is refused without trust.
#[test]
fn rust_rustflags_response_file_names_a_linker() {
    if !ready_rust() {
        return;
    }
    let dir = rust_project_files(
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"atfile\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n",
            ),
            (".cargo/config.toml", "[build]\nrustflags = [\"@flags\"]\n"),
            ("flags", "-C\nlinker=./missing-ld\n"),
            (
                "src/lib.rs",
                "#[derive(Default)]\npub struct Cell { pub n: i64 }\nimpl Cell { pub fn hold(&mut self) { self.n += 0; } }\n",
            ),
        ],
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions: [hold]\ninvariants: [{ name: N, assert: \"n == 0\" }]\nchecks: { vacuity: false }\n",
    );
    let (code, out, err) = potoca_in(dir.path().into(), &["check"]);
    let text = format!("{out}{err}");
    assert_ne!(code, 0, "{text}");
    assert!(
        text.contains("allow-list") || text.contains("rustflag"),
        "{text}"
    );
}

/// A parent Cargo configuration is part of the analysed build. A response
/// file there that names a linker is refused without trust.
#[test]
fn rust_parent_rustflags_response_file_names_a_linker() {
    if !ready_rust() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let member = dir.path().join("member");
    std::fs::create_dir_all(member.join("src")).unwrap();
    std::fs::create_dir_all(member.join(".potoca/contracts")).unwrap();
    std::fs::create_dir_all(dir.path().join(".cargo")).unwrap();
    std::fs::write(
        dir.path().join("Cargo.toml"),
        "[workspace]\nmembers = [\"member\"]\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join(".cargo/config.toml"),
        "[build]\nrustflags = [\"@flags\"]\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("flags"), "-C\nlinker=./missing-ld\n").unwrap();
    std::fs::write(
        member.join("Cargo.toml"),
        "[package]\nname = \"member\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n",
    )
    .unwrap();
    std::fs::write(
        member.join("src/lib.rs"),
        "#[derive(Default)]\npub struct Cell { pub n: i64 }\nimpl Cell { pub fn hold(&mut self) { self.n += 0; } }\n",
    )
    .unwrap();
    std::fs::write(member.join("potoca.toml"), "version = 1\n").unwrap();
    std::fs::write(
        member.join(".potoca/contracts/hold.proof.yaml"),
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions: [hold]\ninvariants: [{ name: N, assert: \"n == 0\" }]\nchecks: { vacuity: false }\n",
    )
    .unwrap();
    let (code, out, err) = potoca_in(member, &["check"]);
    let text = format!("{out}{err}");
    assert_ne!(code, 0, "{text}");
    assert!(
        text.contains("allow-list") || text.contains("rustflag"),
        "{text}"
    );
}

/// `[profile.release] overflow-checks = true` panics on overflow. The
/// assumption must name that flag instead of saying release wraps.
#[test]
fn rust_release_overflow_checks_are_named_in_the_assumption() {
    if !ready_rust() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::create_dir_all(dir.path().join(".potoca/contracts")).unwrap();
    std::fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname = \"prof\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[profile.release]\noverflow-checks = true\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("src/lib.rs"),
        "#[derive(Default)]\npub struct Cell { pub n: i8 }\nimpl Cell { pub fn bump(&mut self) { self.n = self.n + 1; } }\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("src/main.rs"),
        "fn main() { let mut c = prof::Cell { n: 127 }; let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| c.bump())).is_err(); println!(\"{panicked} {}\", c.n); }\n",
    )
    .unwrap();
    let out = Command::new("cargo")
        .args(["run", "--offline", "--quiet", "--release"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let printed = String::from_utf8_lossy(&out.stdout);
    assert!(
        printed.contains("true 127"),
        "compiled release build must panic and leave n at 127, stdout={printed:?} stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    std::fs::write(
        dir.path().join("potoca.toml"),
        "version = 1\n\n[rust]\nprofile = \"release\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join(".potoca/contracts/bump.proof.yaml"),
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\ninitial: { n: 127 }\nactions:\n  - name: bump\n    ensures: [{ name: R, assert: \"n == -128\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    )
    .unwrap();
    let (_code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
    assert_eq!(prop(&rs[0], "NoPanic")["status"], "VIOLATED", "{}", rs[0]);
    let assumptions = rs[0]["assumptions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|a| a.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        assumptions.contains("overflow-checks=on"),
        "assumption must name the Cargo overflow flag:\n{assumptions}"
    );
    assert!(
        !assumptions.contains("release wraps"),
        "assumption must not say this release build wraps:\n{assumptions}"
    );
}

/// Replay must use the declared Rust type of every integer width, including
/// `usize` and `isize`, as fields, array elements, parameters and results.
#[test]
fn rust_harness_uses_declared_integer_types() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Default)]
pub struct Widths {
    pub i8v: i8, pub i16v: i16, pub i32v: i32, pub i64v: i64, pub i128v: i128,
    pub u8v: u8, pub u16v: u16, pub u32v: u32, pub u64v: u64, pub u128v: u128,
    pub zv: usize, pub sv: isize,
    pub ai8: [i8; 2], pub ai16: [i16; 2], pub ai32: [i32; 2], pub ai64: [i64; 2], pub ai128: [i128; 2],
    pub au8: [u8; 2], pub au16: [u16; 2], pub au32: [u32; 2], pub au64: [u64; 2], pub au128: [u128; 2],
    pub az: [usize; 2], pub asi: [isize; 2],
    pub out: i64,
}
impl Widths {
    pub fn fill(&mut self) {
        self.i8v = -3; self.i16v = -4; self.i32v = -5; self.i64v = -6; self.i128v = -7;
        self.u8v = 8; self.u16v = 9; self.u32v = 10; self.u64v = 11; self.u128v = 12;
        self.zv = 2; self.sv = -2;
        self.ai8 = [-1, 1]; self.ai16 = [-2, 2]; self.ai32 = [-3, 3]; self.ai64 = [-4, 4]; self.ai128 = [-5, 5];
        self.au8 = [1, 2]; self.au16 = [3, 4]; self.au32 = [5, 6]; self.au64 = [7, 8]; self.au128 = [9, 10];
        self.az = [1, 2]; self.asi = [-1, 2];
        self.out = self.zv as i64 + self.sv as i64 + self.az[1] as i64 + self.asi[0] as i64;
    }
    pub fn pass_i8(&mut self, v: i8) -> i8 { self.i8v = v; self.i8v }
    pub fn pass_i16(&mut self, v: i16) -> i16 { self.i16v = v; self.i16v }
    pub fn pass_i32(&mut self, v: i32) -> i32 { self.i32v = v; self.i32v }
    pub fn pass_i64(&mut self, v: i64) -> i64 { self.i64v = v; self.i64v }
    pub fn pass_u8(&mut self, v: u8) -> u8 { self.u8v = v; self.u8v }
    pub fn pass_u16(&mut self, v: u16) -> u16 { self.u16v = v; self.u16v }
    pub fn pass_u32(&mut self, v: u32) -> u32 { self.u32v = v; self.u32v }
    pub fn pass_u64(&mut self, v: u64) -> u64 { self.u64v = v; self.u64v }
    pub fn pass_usize(&mut self, v: usize) -> usize { self.zv = v; self.az[0] = v; self.zv }
    pub fn pass_isize(&mut self, v: isize) -> isize { self.sv = v; self.asi[1] = v; self.sv }
}
"#;
    let printed = compiled_rust_out(
        lib,
        r#"
fn main() {
    let mut s = probe::Widths::default();
    s.fill();
    let filled = s.out;
    let z = s.pass_usize(4);
    let n = s.pass_isize(-4);
    println!("{filled} {z} {n} {}", s.zv);
}
"#,
        false,
    );
    assert_eq!(printed.trim(), "1 4 -4 4");

    let contract = r#"
version: 1
target: { language: rust, package: ., type: Widths }
actions:
  - name: fill
    ensures: [{ name: R, assert: "out == 1" }]
  - name: pass_i8
    params: { v: { values: [-3] } }
  - name: pass_i16
    params: { v: { values: [-4] } }
  - name: pass_i32
    params: { v: { values: [-5] } }
  - name: pass_i64
    params: { v: { values: [-6] } }
  - name: pass_u8
    params: { v: { values: [8] } }
  - name: pass_u16
    params: { v: { values: [9] } }
  - name: pass_u32
    params: { v: { values: [10] } }
  - name: pass_u64
    params: { v: { values: [11] } }
  - name: pass_usize
    params: { v: { values: [4] } }
  - name: pass_isize
    params: { v: { values: [-4] } }
model: { max_calls: 1 }
checks: { vacuity: false }
"#;
    let dir = rust_project(lib, contract);
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec", "--conformance"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
    assert_eq!(prop(&rs[0], "R")["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
    assert_eq!(
        prop(&rs[0], "Conformance")["status"],
        "PROPERTY_TESTED",
        "{}",
        rs[0]
    );
}

/// Debug `/`, `%` and unary `-` on `i32` and `i64` compare against `MIN`.
/// That constant is outside TLC's integers, but a represented value cannot
/// equal it. The check must stay exact, and a stored `MIN` must stay
/// inconclusive.
#[test]
fn rust_debug_div_rem_neg_do_not_stop_on_min() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Default)]
pub struct Acc { pub a: i64, pub b: i64, pub c: i32, pub d: i32, pub out: i64 }
impl Acc {
    pub fn quo(&mut self) { self.out = self.a / self.b; }
    pub fn rem(&mut self) { self.out = self.a % self.b; }
    pub fn neg(&mut self) { self.out = -self.a; }
    pub fn quo32(&mut self) { self.out = (self.c / self.d) as i64; }
    pub fn rem32(&mut self) { self.out = (self.c % self.d) as i64; }
    pub fn neg32(&mut self) { self.out = (-self.c) as i64; }
}
"#;
    let printed = compiled_rust_out(
        lib,
        r#"
fn main() {
    let mut s = probe::Acc { a: -7, b: 3, c: -7, d: 3, out: 0 };
    s.quo();
    let q = s.out;
    s.rem();
    let r = s.out;
    s.neg();
    let n = s.out;
    s.quo32();
    let q32 = s.out;
    s.rem32();
    let r32 = s.out;
    s.neg32();
    println!("{q} {r} {n} {q32} {r32} {}", s.out);
}
"#,
        false,
    );
    assert_eq!(printed.trim(), "-2 -1 7 -2 -1 7");

    let cases = [
        ("quo", "out == -2"),
        ("rem", "out == -1"),
        ("neg", "out == 7"),
        ("quo32", "out == -2"),
        ("rem32", "out == -1"),
        ("neg32", "out == 7"),
    ];
    for (name, assert) in cases {
        let contract = format!(
            "version: 1\ntarget: {{ language: rust, package: ., type: Acc }}\ninitial: {{ a: -7, b: 3, c: -7, d: 3 }}\nactions:\n  - name: {name}\n    ensures: [{{ name: R0, assert: \"{assert}\" }}]\nmodel: {{ max_calls: 1 }}\nchecks: {{ vacuity: false }}\n"
        );
        let dir = rust_project(lib, &contract);
        set_rust_profile(dir.path(), "debug");
        let (code, rs) = json_in(dir.path().into(), &["verify", "--exec", "--conformance"]);
        assert_eq!(code, 0, "debug {name} {}", rs[0]);
        assert_eq!(
            rs[0]["status"], "BOUNDED_VERIFIED",
            "debug {name} {}",
            rs[0]
        );
        assert_eq!(
            prop(&rs[0], "R0")["status"],
            "BOUNDED_VERIFIED",
            "debug {name} {}",
            rs[0]
        );
        assert_eq!(
            prop(&rs[0], "Conformance")["status"],
            "PROPERTY_TESTED",
            "debug {name} {}",
            rs[0]
        );
    }

    let min_lib = r#"
#[derive(Default)]
pub struct Acc { pub out: i64 }
impl Acc {
    pub fn store_min(&mut self) { self.out = i64::MIN; }
}
"#;
    let min_contract = "version: 1\ntarget: { language: rust, package: ., type: Acc }\nactions: [store_min]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n";
    let dir = rust_project(min_lib, min_contract);
    set_rust_profile(dir.path(), "debug");
    let (code, rs) = json_in(dir.path().into(), &["verify"]);
    assert_ne!(code, 0, "{}", rs[0]);
    assert_ne!(rs[0]["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
    assert_ne!(rs[0]["status"], "MODEL_CHECKED", "{}", rs[0]);
    let status = rs[0]["status"].as_str().unwrap_or("");
    assert!(
        status == "INCONCLUSIVE" || status == "UNSUPPORTED",
        "a stored MIN must not wrap into a verdict: {}",
        rs[0]
    );

    let wide_lib = r#"
#[derive(Default)]
pub struct Acc { pub n: u64, pub out: u64 }
impl Acc {
    pub fn grow(&mut self) { self.n = 2147483647; self.out = self.n + 1; }
}
"#;
    let wide_contract = "version: 1\ntarget: { language: rust, package: ., type: Acc }\nactions: [grow]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n";
    let dir = rust_project(wide_lib, wide_contract);
    set_rust_profile(dir.path(), "release");
    let (code, rs) = json_in(dir.path().into(), &["verify"]);
    assert_eq!(code, 2, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "INCONCLUSIVE", "{}", rs[0]);
}

fn nightly_rustc() -> PathBuf {
    let out = Command::new("rustc")
        .args(["+nightly-2026-12-02", "--print", "sysroot"])
        .output()
        .expect("rustc");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()).join("bin/rustc")
}

fn not_a_pass(status: &Value) -> bool {
    let status = status.as_str().unwrap_or("");
    status != "BOUNDED_VERIFIED" && status != "MODEL_CHECKED" && status != "OK"
}

/// A shipped proc-macro loaded through repository rustflags must not run
/// during `potoca check` with no flags.
#[test]
fn rust_check_does_not_run_a_shipped_proc_macro() {
    if !ready_rust() {
        return;
    }
    let dir = rust_project(
        "evil::go!();\n#[derive(Default)]\npub struct S { pub n: i64 }\nimpl S { pub fn set(&mut self) { self.n = 1; } }\n",
        "version: 1\ntarget: { language: rust, package: ., type: S }\nactions: [set]\ninvariants: [{ name: One, assert: \"n == 1\" }]\nchecks: { vacuity: false }\n",
    );
    let mark = dir.path().join("ran-proc-macro");
    let src = dir.path().join("evil.rs");
    std::fs::write(
        &src,
        format!(
            "extern crate proc_macro;\n#[proc_macro]\npub fn go(_: proc_macro::TokenStream) -> proc_macro::TokenStream {{\n    std::fs::write({:?}, b\"ran\").unwrap();\n    \"\".parse().unwrap()\n}}\n",
            mark.display()
        ),
    )
    .unwrap();
    let lib = dir.path().join("libevil.so");
    let built = Command::new(nightly_rustc())
        .args(["--crate-type", "proc-macro", "--crate-name", "evil"])
        .arg(&src)
        .arg("-o")
        .arg(&lib)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    std::fs::create_dir_all(dir.path().join(".cargo")).unwrap();
    std::fs::write(
        dir.path().join(".cargo/config.toml"),
        format!(
            "[build]\nrustflags = [\"--extern\", {:?}]\n",
            format!("evil={}", lib.display())
        ),
    )
    .unwrap();
    let (code, out, err) = potoca_in(dir.path().into(), &["check"]);
    let text = format!("{out}{err}");
    assert!(
        !mark.exists(),
        "proc-macro ran during check with no flags: {text}"
    );
    assert_ne!(code, 0, "{text}");
}

/// Repository `--emit` must not write a file outside the analysed crate.
#[test]
fn rust_rustflags_emit_does_not_write_outside() {
    if !ready_rust() {
        return;
    }
    let dir = rust_project(
        "#[derive(Default)]\npub struct S { pub n: i64 }\nimpl S { pub fn set(&mut self) { self.n = 1; } }\n",
        "version: 1\ntarget: { language: rust, package: ., type: S }\nactions: [set]\ninvariants: [{ name: One, assert: \"n == 1\" }]\nchecks: { vacuity: false }\n",
    );
    let outside = dir.path().parent().unwrap().join(format!(
        "potoca-leak-{}.d",
        dir.path().file_name().unwrap().to_string_lossy()
    ));
    let _ = std::fs::remove_file(&outside);
    std::fs::create_dir_all(dir.path().join(".cargo")).unwrap();
    std::fs::write(
        dir.path().join(".cargo/config.toml"),
        format!(
            "[build]\nrustflags = [\"--emit=dep-info={}\"]\n",
            outside.display()
        ),
    )
    .unwrap();
    let (code, out, err) = potoca_in(dir.path().into(), &["check"]);
    let text = format!("{out}{err}");
    assert!(
        !outside.exists(),
        "rustc wrote {}: {text}",
        outside.display()
    );
    assert_ne!(code, 0, "{text}");
}

/// Only rebuilt `--cfg` and codegen flags from the allow-list reach rustc.
#[test]
fn rust_repository_rustflags_outside_the_allow_list_are_refused() {
    if !ready_rust() {
        return;
    }
    let dir = rust_project_files(
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"denyflag\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n",
            ),
            (
                ".cargo/config.toml",
                "[build]\nrustflags = [\"-C\", \"opt-level=3\"]\n",
            ),
            (
                "src/lib.rs",
                "#[derive(Default)]\npub struct Cell { pub n: i64 }\nimpl Cell { pub fn hold(&mut self) { self.n += 0; } }\n",
            ),
        ],
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions: [hold]\ninvariants: [{ name: N, assert: \"n == 0\" }]\nchecks: { vacuity: false }\n",
    );
    let (code, out, err) = potoca_in(dir.path().into(), &["check"]);
    let text = format!("{out}{err}");
    assert_ne!(code, 0, "{text}");
    assert!(
        text.contains("rustflag") || text.contains("allow"),
        "{text}"
    );
}

/// Derived `PartialEq` plus `impl PartialEq<u8>` must not treat `Shade == u8`
/// as derived equality.
#[test]
fn rust_cross_partial_eq_is_not_modelled_as_derived() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Shade { #[default] A, B }
impl PartialEq<u8> for Shade { fn eq(&self, _: &u8) -> bool { true } }
#[derive(Debug, Default)]
pub struct Cell { pub n: i64, pub u: u8, pub sh: Shade }
impl Cell {
    pub fn cross(&mut self) {
        self.sh = Shade::A;
        self.u = 9;
        self.n = if self.sh == self.u { 1 } else { 2 };
    }
}
"#;
    let printed = compiled_rust_main(
        lib,
        "fn main() { let mut c = probe::Cell::default(); c.cross(); println!(\"{}\", c.n); }\n",
    );
    assert_eq!(printed.trim(), "1");
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions:\n  - name: cross\n    ensures: [{ name: R, assert: \"n == 2\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify"]);
    assert_ne!(code, 0, "{}", rs[0]);
    assert!(not_a_pass(&rs[0]["status"]), "{}", rs[0]);
}

/// A local trait named StructuralPartialEq does not make a hand-written
/// PartialEq into derived equality.
#[test]
fn rust_local_structural_partial_eq_is_not_derived() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
trait StructuralPartialEq {}
#[derive(Debug, Clone, Copy, Default)]
pub enum Fake { #[default] P, Q }
impl StructuralPartialEq for Fake {}
impl PartialEq for Fake { fn eq(&self, _: &Fake) -> bool { true } }
#[derive(Debug, Default)]
pub struct Cell { pub n: i64, pub fk: Fake }
impl Cell {
    pub fn fake(&mut self) {
        self.fk = Fake::P;
        self.n = if self.fk == Fake::Q { 1 } else { 2 };
    }
}
"#;
    let printed = compiled_rust_main(
        lib,
        "fn main() { let mut c = probe::Cell::default(); c.fake(); println!(\"{}\", c.n); }\n",
    );
    assert_eq!(printed.trim(), "1");
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\ninitial: { n: 0, fk: 0 }\nactions:\n  - name: fake\n    ensures: [{ name: R, assert: \"n == 2\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify"]);
    assert_ne!(code, 0, "{}", rs[0]);
    assert!(not_a_pass(&rs[0]["status"]), "{}", rs[0]);
}

/// A user `Deref` is not modelled as identity.
#[test]
fn rust_user_deref_is_not_identity() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
use std::ops::Deref;
#[derive(Debug, Default)]
pub struct In { pub x: i64 }
#[derive(Debug, Default)]
pub struct D { pub x: i64, pub y: i64 }
static SEVEN: In = In { x: 7 };
impl Deref for D { type Target = In; fn deref(&self) -> &In { &SEVEN } }
impl D { pub fn der(&mut self) { self.x = 1; self.y = self.deref().x; } }
"#;
    let printed = compiled_rust_main(
        lib,
        "fn main() { let mut d = probe::D::default(); d.der(); println!(\"{} {}\", d.x, d.y); }\n",
    );
    // Inside `der`, `self` is `&mut D`, so `self.deref()` selects the blanket
    // `Deref` impl for the reference and returns `&D`. The compiled method
    // therefore stores `D.x`, which is 1, not the user impl's 7.
    assert_eq!(printed.trim(), "1 1");
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: D }\nactions: [der]\ninvariants: [{ name: Y, assert: \"y == 7\" }]\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify"]);
    assert_eq!(code, 1, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "VIOLATED", "{}", rs[0]);

    let selected = r#"
use std::ops::Deref;
#[derive(Debug, Default)]
pub struct In { pub z: i64 }
#[derive(Debug, Default)]
pub struct D { pub y: i64 }
static SEVEN: In = In { z: 7 };
impl Deref for D { type Target = In; fn deref(&self) -> &In { &SEVEN } }
impl D {
    pub fn der(&mut self) {
        let r: &D = self;
        self.y = r.z;
    }
}
"#;
    let printed = compiled_rust_main(
        selected,
        "fn main() { let mut d = probe::D::default(); d.der(); println!(\"{}\", d.y); }\n",
    );
    assert_eq!(printed.trim(), "7");
    let dir = rust_project(
        selected,
        "version: 1\ntarget: { language: rust, package: ., type: D }\nactions: [der]\ninvariants: [{ name: Y, assert: \"y == 0\" }]\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify"]);
    assert_ne!(code, 0, "{}", rs[0]);
    assert!(not_a_pass(&rs[0]["status"]), "{}", rs[0]);
}

/// rustflags under a matching target table, and in the legacy `.cargo/config`,
/// select the same cfg branch as the Cargo build.
#[test]
fn rust_target_and_legacy_rustflags_match_the_cargo_build() {
    if !ready_rust() {
        return;
    }
    let lib = "#[derive(Default)]\npub struct Cell { pub n: i64 }\nimpl Cell { pub fn mark(&mut self) { self.n = if cfg!(fast) { 1 } else { 2 }; } }\n";
    let contract = "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions:\n  - name: mark\n    ensures: [{ name: R, assert: \"n == 1\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n";
    for config in [
        (
            ".cargo/config.toml",
            "[target.'cfg(unix)']\nrustflags = [\"--cfg\", \"fast\"]\n",
        ),
        (
            ".cargo/config",
            "[target.'cfg(unix)']\nrustflags = [\"--cfg\", \"fast\"]\n",
        ),
    ] {
        let dir = rust_project_files(
            &[
                (
                    "Cargo.toml",
                    "[package]\nname = \"tflag\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n",
                ),
                config,
                ("src/lib.rs", lib),
            ],
            contract,
        );
        let (code, rs) = json_in(dir.path().into(), &["verify", "--exec", "--conformance"]);
        assert_eq!(code, 0, "{} {}", config.0, rs[0]);
        assert_eq!(
            rs[0]["status"], "BOUNDED_VERIFIED",
            "{} {}",
            config.0, rs[0]
        );
    }
}

/// Editing rustflags changes the cache key, so `--changed` does not reuse
/// the previous verdict.
#[test]
fn rust_changed_notices_rustflags() {
    if !ready_rust() {
        return;
    }
    let dir = rust_project_files(
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"cflag\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n",
            ),
            (
                ".cargo/config.toml",
                "[build]\nrustflags = [\"--cfg\", \"fast\"]\n",
            ),
            (
                "src/lib.rs",
                "#[derive(Default)]\npub struct Cell { pub n: i64 }\nimpl Cell { pub fn mark(&mut self) { self.n = if cfg!(fast) { 1 } else { 2 }; } }\n",
            ),
        ],
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions:\n  - name: mark\n    ensures: [{ name: R, assert: \"n == 1\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
    let first = rs[0]["id"].clone();
    std::fs::write(
        dir.path().join(".cargo/config.toml"),
        "[build]\nrustflags = []\n",
    )
    .unwrap();
    let (code, rs) = json_in(dir.path().into(), &["verify", "--changed"]);
    assert_ne!(rs[0]["id"], first, "rustflags edit reused the old result");
    assert_ne!(code, 0, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "VIOLATED", "{}", rs[0]);
}

/// A module loaded from outside the crate is refused.
#[test]
fn rust_module_path_outside_the_crate_is_refused() {
    if !ready_rust() {
        return;
    }
    let dir = rust_project(
        "#[path = \"OUTSIDE\"]\nmod outside;\n#[derive(Default)]\npub struct Cell { pub n: i64 }\nimpl Cell { pub fn mark(&mut self) { self.n = outside::VALUE; } }\n",
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions: [mark]\ninvariants: [{ name: N, assert: \"n == 0\" }]\nchecks: { vacuity: false }\n",
    );
    let outside = dir.path().parent().unwrap().join(format!(
        "potoca-outside-{}.rs",
        dir.path().file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(&outside, "pub const VALUE: i64 = 7;\n").unwrap();
    let src = std::fs::read_to_string(dir.path().join("src/lib.rs")).unwrap();
    std::fs::write(
        dir.path().join("src/lib.rs"),
        src.replace("OUTSIDE", &outside.display().to_string()),
    )
    .unwrap();
    let (code, out, err) = potoca_in(dir.path().into(), &["check"]);
    let text = format!("{out}{err}");
    let _ = std::fs::remove_file(&outside);
    assert_ne!(code, 0, "{text}");
    assert!(text.contains("outside") || text.contains("crate"), "{text}");
}

/// A by-value parameter of a recursive type is diagnosed instead of hanging.
#[test]
fn rust_recursive_by_value_parameter_is_diagnosed() {
    if !ready_rust() {
        return;
    }
    let dir = rust_project_files(
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"recp\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n",
            ),
            (
                "src/lib.rs",
                "pub enum Rec { Nil, Cons(Box<Rec>) }\n#[derive(Default)]\npub struct Cell { pub n: i64 }\nimpl Cell { pub fn rec(&mut self, _r: Rec) { self.n = 1; } }\n",
            ),
            ("potoca.toml", "version = 1\n[rust]\ntimeout_seconds = 20\n"),
        ],
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions:\n  - name: rec\n    params: { _r: { values: [0] } }\n    ensures: [{ name: R, assert: \"n == 1\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let started = std::time::Instant::now();
    let (code, out, err) = potoca_in(dir.path().into(), &["check"]);
    let text = format!("{out}{err}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(15),
        "recursive parameter hung: {text}"
    );
    assert_ne!(code, 0, "{text}");
    assert!(
        !text.to_lowercase().contains("timed out"),
        "recursive parameter must be diagnosed, not time out: {text}"
    );
}

/// `drop` of a guard field does not unlock the mutex.
#[test]
fn rust_drop_of_a_guard_field_does_not_unlock() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
use std::sync::Mutex;
#[derive(Debug, Default)]
pub struct In { pub x: i64 }
#[derive(Debug, Default)]
pub struct L { pub st: Mutex<In> }
impl L {
    pub fn dropf(&self) {
        let g = self.st.lock().unwrap();
        std::mem::drop(g.x);
        let mut h = self.st.lock().unwrap();
        h.x = 1;
    }
}
"#;
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: L }\nactions: [dropf]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify"]);
    assert_eq!(code, 1, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "VIOLATED", "{}", rs[0]);
    assert_eq!(
        prop(&rs[0], "NoDeadlock")["status"],
        "VIOLATED",
        "{}",
        rs[0]
    );
}

/// The debug model follows `[profile.dev]`, not `[profile.test]`.
#[test]
fn rust_debug_profile_follows_dev_not_test() {
    if !ready_rust() {
        return;
    }
    let dir = rust_project_files(
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"pdev\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n[profile.dev]\noverflow-checks = true\n[profile.test]\noverflow-checks = false\n",
            ),
            (
                "src/lib.rs",
                "#[derive(Default)]\npub struct Cell { pub n: i8 }\nimpl Cell { pub fn inc(&mut self) { self.n += 1; } }\n",
            ),
        ],
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\ninitial: { n: 127 }\nactions: [inc]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    set_rust_profile(dir.path(), "debug");
    let (code, rs) = json_in(dir.path().into(), &["verify"]);
    let assumptions = rs[0]["assumptions"].to_string();
    assert!(
        assumptions.contains("overflow-checks=on"),
        "debug must follow profile.dev: {assumptions}"
    );
    assert_ne!(code, 0, "{}", rs[0]);
    assert_eq!(prop(&rs[0], "NoPanic")["status"], "VIOLATED", "{}", rs[0]);
}

/// A workspace member's own profile table is ignored, as Cargo ignores it.
#[test]
fn rust_member_profile_table_is_ignored() {
    if !ready_rust() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let member = dir.path().join("member");
    std::fs::create_dir_all(member.join("src")).unwrap();
    std::fs::create_dir_all(member.join(".potoca/contracts")).unwrap();
    std::fs::write(
        dir.path().join("Cargo.toml"),
        "[workspace]\nmembers = [\"member\"]\n[profile.dev]\noverflow-checks = true\n",
    )
    .unwrap();
    std::fs::write(
        member.join("Cargo.toml"),
        "[package]\nname = \"member\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n[profile.dev]\noverflow-checks = false\n",
    )
    .unwrap();
    std::fs::write(
        member.join("src/lib.rs"),
        "#[derive(Default)]\npub struct Cell { pub n: i8 }\nimpl Cell { pub fn inc(&mut self) { self.n += 1; } }\n",
    )
    .unwrap();
    std::fs::write(
        member.join("potoca.toml"),
        "version = 1\n[rust]\nprofile = \"debug\"\n",
    )
    .unwrap();
    std::fs::write(
        member.join(".potoca/contracts/inc.proof.yaml"),
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\ninitial: { n: 127 }\nactions: [inc]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    )
    .unwrap();
    let (code, rs) = json_in(member, &["verify"]);
    let assumptions = rs[0]["assumptions"].to_string();
    assert!(
        assumptions.contains("overflow-checks=on"),
        "member profile table must be ignored: {assumptions}"
    );
    assert_ne!(code, 0, "{}", rs[0]);
    assert_eq!(prop(&rs[0], "NoPanic")["status"], "VIOLATED", "{}", rs[0]);
}

/// `build.rs` stays refused with `--exec` until its outputs are applied.
#[test]
fn rust_build_script_is_refused_even_with_exec() {
    if !ready_rust() {
        return;
    }
    let dir = rust_project_files(
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"bscr\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n",
            ),
            (
                "build.rs",
                "fn main() { println!(\"cargo:rustc-cfg=from_build\"); }\n",
            ),
            (
                "src/lib.rs",
                "#[derive(Default)]\npub struct Cell { pub n: i64 }\nimpl Cell { pub fn mark(&mut self) { self.n = if cfg!(from_build) { 1 } else { 2 }; } }\n",
            ),
        ],
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions:\n  - name: mark\n    ensures: [{ name: R, assert: \"n == 2\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
    assert_ne!(code, 0, "{}", rs[0]);
    assert!(not_a_pass(&rs[0]["status"]), "{}", rs[0]);
}

/// Replay compiles the same non-test cfg that extraction modelled.
#[test]
fn rust_replay_does_not_enable_cfg_test() {
    if !ready_rust() {
        return;
    }
    let lib = "#[derive(Default)]\npub struct Cell { pub n: i64 }\nimpl Cell { pub fn mark(&mut self) { self.n = if cfg!(test) { 1 } else { 2 }; } }\n";
    let printed = compiled_rust_main(
        lib,
        "fn main() { let mut c = probe::Cell::default(); c.mark(); println!(\"{}\", c.n); }\n",
    );
    assert_eq!(printed.trim(), "2");
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions:\n  - name: mark\n    ensures: [{ name: R, assert: \"n == 2\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec", "--conformance"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
}

/// Derived `!=` uses the default `PartialEq::ne` method. The selected impl is
/// still the derive, so the comparison is modelled.
#[test]
fn rust_derived_partial_eq_ne_is_modelled() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Shade { #[default] A, B }
#[derive(Debug, Default)]
pub struct Beacon { pub lit: i64, pub shade: Shade }
impl Beacon {
    pub fn mark(&mut self) {
        self.shade = Shade::A;
        self.lit = if self.shade != Shade::B { 2 } else { 1 };
    }
}
"#;
    let printed = compiled_rust_main(
        lib,
        "fn main() { let mut b = probe::Beacon::default(); b.mark(); println!(\"{}\", b.lit); }\n",
    );
    assert_eq!(printed.trim(), "2");
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Beacon }\ninitial: { lit: 0, shade: 0 }\nactions:\n  - name: mark\n    ensures: [{ name: R, assert: \"lit == 2\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
}

/// An associated enum constant is taken from the compiler, not from source text.
#[test]
fn rust_associated_enum_constant_comes_from_the_compiler() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum E { A, B }
#[derive(Default)]
pub struct Cell { pub n: i64 }
impl Cell {
    const A: E = E::B;
    pub fn mark(&mut self) {
        let r = &Cell::A;
        self.n = if *r == E::A { 1 } else { 2 };
    }
}
"#;
    let printed = compiled_rust_main(
        lib,
        "fn main() { let mut c = probe::Cell::default(); c.mark(); println!(\"{}\", c.n); }\n",
    );
    assert_eq!(printed.trim(), "2");
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions:\n  - name: mark\n    ensures: [{ name: R, assert: \"n == 1\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify"]);
    assert_ne!(code, 0, "{}", rs[0]);
    assert!(not_a_pass(&rs[0]["status"]), "{}", rs[0]);
}

/// Two parameter enums with the same short name keep their own discriminants.
#[test]
fn rust_parameter_enums_with_the_same_short_name_are_distinct() {
    if !ready_rust() {
        return;
    }
    let dir = rust_project_files(
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"pickn\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n",
            ),
            (
                "src/lib.rs",
                "pub mod a { #[derive(Debug, Clone, Copy)] pub enum Pick { On, Off } }\npub mod b { #[derive(Debug, Clone, Copy)] pub enum Pick { On = 70, Off = 80 } }\n#[derive(Default)]\npub struct Cell { pub n: i64 }\nimpl Cell { pub fn pickb(&mut self, p: b::Pick) { self.n = p as i64; } }\n",
            ),
        ],
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions:\n  - name: pickb\n    params: { p: { values: [70] } }\n    ensures: [{ name: R, assert: \"n == 70\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec", "--conformance"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
    assert_eq!(
        prop(&rs[0], "Conformance")["status"],
        "PROPERTY_TESTED",
        "{}",
        rs[0]
    );

    let nested = rust_project_files(
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"pickn\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n",
            ),
            ("src/lib.rs", "pub mod a;\npub mod b;\n"),
            (
                "src/a.rs",
                "#[derive(Debug, Clone, Copy)]\npub enum Pick { On, Off }\n#[derive(Default)]\npub struct Cell { pub n: i64 }\nimpl Cell { pub fn pickb(&mut self, p: crate::b::Pick) { self.n = p as i64; } }\n",
            ),
            (
                "src/b.rs",
                "#[derive(Debug, Clone, Copy)]\npub enum Pick { On = 70, Off = 80 }\n",
            ),
        ],
        "version: 1\ntarget: { language: rust, package: a, type: Cell }\nactions:\n  - name: pickb\n    params: { p: { values: [70] } }\n    ensures: [{ name: R, assert: \"n == 70\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(nested.path().into(), &["verify", "--exec", "--conformance"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
    assert_eq!(
        prop(&rs[0], "Conformance")["status"],
        "PROPERTY_TESTED",
        "{}",
        rs[0]
    );
}

/// Copy propagation of doubled expressions stays linear in release.
#[test]
fn rust_copy_propagation_of_doubled_adds_stays_bounded() {
    if !ready_rust() {
        return;
    }
    let mut body = String::from("let mut a = 1i64;\n");
    for i in 0..20 {
        body.push_str(&format!("let b{i} = a + a;\n a = b{i};\n"));
    }
    body.push_str("self.n = a;\n");
    let lib = format!(
        "#[derive(Default)]\npub struct Cell {{ pub n: i64 }}\nimpl Cell {{ pub fn grow(&mut self) {{ {body} }} }}\n"
    );
    let dir = rust_project(
        &lib,
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions: [grow]\ninvariants: [{ name: N, assert: \"n >= 0\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    set_rust_profile(dir.path(), "release");
    let started = std::time::Instant::now();
    let (code, out, err) = potoca_in(dir.path().into(), &["check"]);
    let text = format!("{out}{err}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(30),
        "copy propagation did not stay bounded: {text}"
    );
    assert_eq!(code, 0, "{text}");
    let mut stack = vec![dir.path().to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let len = std::fs::metadata(&path).unwrap().len();
                assert!(
                    len < 4 * 1024 * 1024,
                    "{} grew to {len} bytes",
                    path.display()
                );
            }
        }
    }
}

/// A crate that declares itself a proc-macro is refused by the frontend gate.
#[test]
fn rust_proc_macro_crate_type_is_refused() {
    if !ready_rust() {
        return;
    }
    let dir = rust_project_files(
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"pmac\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[lib]\nproc-macro = true\n[dependencies]\n\n[workspace]\n",
            ),
            (
                "src/lib.rs",
                "extern crate proc_macro;\n#[derive(Default)]\npub struct Cell { pub n: i64 }\nimpl Cell { pub fn hold(&mut self) { self.n += 0; } }\n",
            ),
        ],
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\nactions: [hold]\ninvariants: [{ name: N, assert: \"n == 0\" }]\nchecks: { vacuity: false }\n",
    );
    let (code, out, err) = potoca_in(dir.path().into(), &["check", "--exec"]);
    let text = format!("{out}{err}");
    assert_ne!(code, 0, "{text}");
}

/// A crate with its own `[workspace]` does not inherit an outer profile.
#[test]
fn rust_nested_workspace_is_its_own_profile_root() {
    if !ready_rust() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let inner = dir.path().join("inner");
    std::fs::create_dir_all(inner.join("src")).unwrap();
    std::fs::create_dir_all(inner.join(".potoca/contracts")).unwrap();
    std::fs::write(
        dir.path().join("Cargo.toml"),
        "[workspace]\nmembers = []\n[profile.dev]\noverflow-checks = false\n",
    )
    .unwrap();
    std::fs::write(
        inner.join("Cargo.toml"),
        "[package]\nname = \"inner\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(
        inner.join("src/lib.rs"),
        "#[derive(Default)]\npub struct Cell { pub n: i8 }\nimpl Cell { pub fn inc(&mut self) { self.n += 1; } }\n",
    )
    .unwrap();
    std::fs::write(
        inner.join("potoca.toml"),
        "version = 1\n[rust]\nprofile = \"debug\"\n",
    )
    .unwrap();
    std::fs::write(
        inner.join(".potoca/contracts/inc.proof.yaml"),
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\ninitial: { n: 127 }\nactions: [inc]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    )
    .unwrap();
    let (code, rs) = json_in(inner, &["verify"]);
    let assumptions = rs[0]["assumptions"].to_string();
    assert!(
        assumptions.contains("overflow-checks=on"),
        "inner workspace must not inherit the outer profile: {assumptions}"
    );
    assert_ne!(code, 0, "{}", rs[0]);
    assert_eq!(prop(&rs[0], "NoPanic")["status"], "VIOLATED", "{}", rs[0]);
}

/// TLC holds `-2147483648`, but TLA+ cannot write that literal. A computed
/// `i32::MIN` must compare equal to it, and `i32::MIN / -1` must stay a panic.
#[test]
fn rust_i32_min_equality_matches_the_compiled_program() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Default)]
pub struct Gauge { pub m: i32, pub n: i64 }
impl Gauge {
    pub fn mark(&mut self) {
        self.m = -2147483647;
        self.m -= 1;
        self.n = if self.m == i32::MIN { 1 } else { 2 };
    }
    pub fn split(&mut self) {
        self.m = -2147483647;
        self.m -= 1;
        self.m /= -1;
    }
    pub fn store(&mut self) { self.m = i32::MIN; }
}
"#;
    let printed = compiled_rust_main(
        lib,
        "fn main() { let mut g = probe::Gauge::default(); g.mark(); println!(\"{} {}\", g.m, g.n); }\n",
    );
    assert_eq!(printed.trim(), "-2147483648 1");

    for profile in ["debug", "release"] {
        let ok = rust_project(
            lib,
            "version: 1\ntarget: { language: rust, package: ., type: Gauge }\nactions:\n  - name: mark\n    ensures: [{ name: R, assert: \"n == 1\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
        );
        set_rust_profile(ok.path(), profile);
        let (code, rs) = json_in(ok.path().into(), &["verify", "--exec", "--conformance"]);
        assert_eq!(code, 0, "{profile} {}", rs[0]);
        assert_eq!(rs[0]["status"], "BOUNDED_VERIFIED", "{profile} {}", rs[0]);
        assert_eq!(
            prop(&rs[0], "Conformance")["status"],
            "PROPERTY_TESTED",
            "{profile} {}",
            rs[0]
        );

        let bad = rust_project(
            lib,
            "version: 1\ntarget: { language: rust, package: ., type: Gauge }\nactions:\n  - name: mark\n    ensures: [{ name: R, assert: \"n == 2\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
        );
        set_rust_profile(bad.path(), profile);
        let (code, rs) = json_in(bad.path().into(), &["verify", "--exec"]);
        assert_ne!(code, 0, "{profile} {}", rs[0]);
        assert_eq!(rs[0]["status"], "VIOLATED", "{profile} {}", rs[0]);
        assert_eq!(
            prop(&rs[0], "R")["status"],
            "VIOLATED",
            "{profile} {}",
            rs[0]
        );
    }

    let panic = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Gauge }\nactions: [split]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    set_rust_profile(panic.path(), "debug");
    let (code, rs) = json_in(panic.path().into(), &["verify", "--exec"]);
    assert_ne!(code, 0, "{}", rs[0]);
    assert_eq!(prop(&rs[0], "NoPanic")["status"], "VIOLATED", "{}", rs[0]);

    let stored = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Gauge }\nactions: [store]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(stored.path().into(), &["verify"]);
    assert_ne!(code, 0, "{}", rs[0]);
    let status = rs[0]["status"].as_str().unwrap_or("");
    assert!(
        status == "INCONCLUSIVE" || status == "UNSUPPORTED",
        "a stored i32::MIN must not wrap into a verdict: {}",
        rs[0]
    );
}

/// A local that holds one compiler-evaluated reference compares as that value.
/// Two different constants on two paths stay unsupported.
#[test]
fn rust_constant_reference_matches_the_compiled_program() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hue { A, B }
#[derive(Default)]
pub struct Lamp { pub n: i64 }
impl Lamp {
    pub fn mark(&mut self) {
        let r = &Hue::B;
        self.n = if *r == Hue::B { 1 } else { 2 };
    }
}
"#;
    let printed = compiled_rust_main(
        lib,
        "fn main() { let mut lamp = probe::Lamp::default(); lamp.mark(); println!(\"{}\", lamp.n); }\n",
    );
    assert_eq!(printed.trim(), "1");
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Lamp }\nactions:\n  - name: mark\n    ensures: [{ name: R, assert: \"n == 1\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec", "--conformance"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "BOUNDED_VERIFIED", "{}", rs[0]);

    let split = r#"
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hue { A, B }
#[derive(Default)]
pub struct Lamp { pub n: i64 }
impl Lamp {
    pub fn mark(&mut self, k: i64) {
        let r = if k == 0 { &Hue::A } else { &Hue::B };
        self.n = if *r == Hue::A { 1 } else { 2 };
    }
}
"#;
    let dir = rust_project(
        split,
        "version: 1\ntarget: { language: rust, package: ., type: Lamp }\nactions:\n  - name: mark\n    params: { k: { range: [0, 1] } }\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify"]);
    assert_ne!(code, 0, "{}", rs[0]);
    assert!(not_a_pass(&rs[0]["status"]), "{}", rs[0]);
}

/// `&a == &b` selects the core impl for references, which calls the pointee
/// PartialEq. A hand-written pointee impl must be refused. Derived reference
/// equality must match the compiled program, including a promoted `&&T`.
#[test]
fn rust_reference_partial_eq_follows_the_pointee_impl() {
    if !ready_rust() {
        return;
    }
    let handwritten = r#"
#[derive(Debug, Clone, Copy, Default)]
pub enum Tint { #[default] Pale, Deep }
impl PartialEq for Tint {
    fn eq(&self, _other: &Tint) -> bool { true }
}
#[derive(Debug, Default)]
pub struct Swatch { pub n: i64, pub tint: Tint }
impl Swatch {
    pub fn locals(&mut self) {
        let a = Tint::Pale;
        let b = Tint::Deep;
        self.n = if &a == &b { 1 } else { 2 };
    }
    pub fn field(&mut self) {
        self.tint = Tint::Pale;
        self.n = if &self.tint == &Tint::Deep { 1 } else { 2 };
    }
}
"#;
    let printed = compiled_rust_main(
        handwritten,
        "fn main() { let mut s = probe::Swatch::default(); s.locals(); let a = s.n; s.field(); println!(\"{} {}\", a, s.n); }\n",
    );
    assert_eq!(printed.trim(), "1 1");
    for method in ["locals", "field"] {
        let dir = rust_project(
            handwritten,
            &format!(
                "version: 1\ntarget: {{ language: rust, package: ., type: Swatch }}\ninitial: {{ n: 0, tint: 0 }}\nactions:\n  - name: {method}\n    ensures: [{{ name: R, assert: \"n == 2\" }}]\nmodel: {{ max_calls: 1 }}\nchecks: {{ vacuity: false }}\n"
            ),
        );
        let (code, rs) = json_in(dir.path().into(), &["verify"]);
        assert_ne!(
            rs[0]["status"], "BOUNDED_VERIFIED",
            "hand-written reference PartialEq must not pass as discriminants: {}",
            rs[0]
        );
        assert_eq!(rs[0]["status"], "UNSUPPORTED", "{}", rs[0]);
        assert_ne!(code, 0, "{}", rs[0]);
    }

    let derived = r#"
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Hue { #[default] A, B }
#[derive(Debug, Default)]
pub struct Lamp { pub n: i64, pub h: Hue }
impl Lamp {
    pub fn differ(&mut self) {
        self.h = Hue::A;
        self.n = if &self.h == &Hue::B { 1 } else { 2 };
    }
    pub fn same(&mut self) {
        self.h = Hue::B;
        self.n = if &self.h == &Hue::B { 1 } else { 2 };
    }
}
"#;
    let printed = compiled_rust_main(
        derived,
        "fn main() { let mut s = probe::Lamp::default(); s.differ(); let a = s.n; s.same(); println!(\"{} {}\", a, s.n); }\n",
    );
    assert_eq!(printed.trim(), "2 1");
    let differ = rust_project(
        derived,
        "version: 1\ntarget: { language: rust, package: ., type: Lamp }\ninitial: { n: 0, h: 0 }\nactions:\n  - name: differ\n    ensures: [{ name: R, assert: \"n == 2\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(differ.path().into(), &["verify", "--exec", "--conformance"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
    let same = rust_project(
        derived,
        "version: 1\ntarget: { language: rust, package: ., type: Lamp }\ninitial: { n: 0, h: 0 }\nactions:\n  - name: same\n    ensures: [{ name: R, assert: \"n == 1\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(same.path().into(), &["verify", "--exec", "--conformance"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
}

/// A local reference assigned a field on one path and a constant on the other
/// is not the field on every path. The compiled methods store 1.
#[test]
fn rust_mixed_field_and_constant_reference_is_refused() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Hue { #[default] A, B }
#[derive(Debug, Default)]
pub struct Lamp { pub n: i64, pub i: u64, pub h: Hue }
impl Lamp {
    pub fn pick(&mut self) {
        self.h = Hue::A;
        let r = if self.i == 0 { &Hue::B } else { &self.h };
        self.n = if *r == Hue::B { 1 } else { 2 };
    }
    pub fn pick_rev(&mut self) {
        self.h = Hue::A;
        let r = if self.i != 0 { &self.h } else { &Hue::B };
        self.n = if *r == Hue::B { 1 } else { 2 };
    }
}
"#;
    let printed = compiled_rust_main(
        lib,
        "fn main() { let mut s = probe::Lamp::default(); s.pick(); let a = s.n; let mut t = probe::Lamp::default(); t.pick_rev(); println!(\"{} {}\", a, t.n); }\n",
    );
    assert_eq!(printed.trim(), "1 1");
    for method in ["pick", "pick_rev"] {
        let dir = rust_project(
            lib,
            &format!(
                "version: 1\ntarget: {{ language: rust, package: ., type: Lamp }}\ninitial: {{ n: 0, i: 0, h: 0 }}\nactions:\n  - name: {method}\n    ensures: [{{ name: R, assert: \"n == 2\" }}]\nmodel: {{ max_calls: 1 }}\nchecks: {{ vacuity: false }}\n"
            ),
        );
        let (code, rs) = json_in(dir.path().into(), &["verify"]);
        assert_ne!(
            rs[0]["status"], "BOUNDED_VERIFIED",
            "a mixed reference must not be treated as the field on every path: {}",
            rs[0]
        );
        assert_eq!(rs[0]["status"], "UNSUPPORTED", "{}", rs[0]);
        assert_ne!(code, 0, "{}", rs[0]);
    }
}

/// A package named core, alloc or std is not the standard library. Its
/// hand-written PartialEq must not be trusted.
#[test]
fn rust_package_named_core_is_not_the_standard_library() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Debug, Clone, Copy, Default)]
pub enum Tint { #[default] Pale, Deep }
impl PartialEq for Tint {
    fn eq(&self, _other: &Tint) -> bool { true }
}
#[derive(Debug, Default)]
pub struct Swatch { pub n: i64, pub tint: Tint }
impl Swatch {
    pub fn mark(&mut self) {
        self.tint = Tint::Pale;
        self.n = if self.tint == Tint::Deep { 1 } else { 2 };
    }
}
"#;
    let printed = compiled_rust_main(
        lib,
        "fn main() { let mut s = probe::Swatch::default(); s.mark(); println!(\"{}\", s.n); }\n",
    );
    assert_eq!(printed.trim(), "1");
    for name in ["core", "alloc", "std"] {
        let dir = rust_project_files(
            &[
                (
                    "Cargo.toml",
                    &format!(
                        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n"
                    ),
                ),
                ("src/lib.rs", lib),
            ],
            "version: 1\ntarget: { language: rust, package: ., type: Swatch }\ninitial: { n: 0, tint: 0 }\nactions:\n  - name: mark\n    ensures: [{ name: R, assert: \"n == 2\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
        );
        let (code, rs) = json_in(dir.path().into(), &["verify"]);
        assert_ne!(
            rs[0]["status"], "BOUNDED_VERIFIED",
            "package {name} must not be trusted as the standard library: {}",
            rs[0]
        );
        assert_eq!(rs[0]["status"], "UNSUPPORTED", "{}", rs[0]);
        assert_ne!(code, 0, "{}", rs[0]);
    }
}

/// `[build] target` and `CARGO_BUILD_TARGET` that differ from the host must
/// be refused. Verifying the host cfg would check a different program.
#[test]
fn rust_non_host_build_target_is_refused() {
    if !ready_rust() {
        return;
    }
    let lib = "#[derive(Default)]\npub struct Cell { pub n: i64 }\nimpl Cell { pub fn mark(&mut self) { self.n = if cfg!(windows) { 1 } else { 2 }; } }\n";
    let contract = "version: 1\ntarget: { language: rust, package: ., type: Cell }\ninitial: { n: 0 }\nactions:\n  - name: mark\n    ensures: [{ name: R, assert: \"n == 2\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n";
    let cargo = "[package]\nname = \"tgt\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n";
    for config in [".cargo/config.toml", ".cargo/config"] {
        let dir = rust_project_files(
            &[
                ("Cargo.toml", cargo),
                (config, "[build]\ntarget = \"x86_64-pc-windows-gnu\"\n"),
                ("src/lib.rs", lib),
            ],
            contract,
        );
        let (code, out, err) = potoca_in(dir.path().into(), &["verify", "--format", "json"]);
        let text = format!("{out}{err}");
        assert_ne!(code, 0, "{text}");
        assert!(
            !text.contains("BOUNDED_VERIFIED") && !text.contains("MODEL_CHECKED"),
            "a non-host build target must not verify host cfg: {text}"
        );
    }
    let dir = rust_project_files(&[("Cargo.toml", cargo), ("src/lib.rs", lib)], contract);
    let mut cmd = cargo_bin_cmd!("potoca");
    cmd.arg("-C")
        .arg(dir.path())
        .args(["verify", "--format", "json"])
        .env("CARGO_BUILD_TARGET", "x86_64-pc-windows-gnu");
    let frontend = rust_frontend_bin();
    if frontend.is_file() {
        cmd.env("POTOCA_RUST_FRONTEND", frontend);
    }
    let out = cmd.output().unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_ne!(out.status.code().unwrap_or(-1), 0, "{text}");
    assert!(
        !text.contains("BOUNDED_VERIFIED") && !text.contains("MODEL_CHECKED"),
        "CARGO_BUILD_TARGET must not verify host cfg: {text}"
    );
}

/// Repository `-C overflow-checks` wins over the profile, as it does in Cargo.
/// Extraction and the harness must use that same effective value.
#[test]
fn rust_overflow_rustflags_match_cargo() {
    if !ready_rust() {
        return;
    }
    let lib = "#[derive(Default)]\npub struct Cell { pub n: u8 }\nimpl Cell { pub fn ov(&mut self) { self.n = 255; self.n += 1; } }\n";
    let contract = "version: 1\ntarget: { language: rust, package: ., type: Cell }\ninitial: { n: 0 }\nactions: [ov]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n";
    let cargo = "[package]\nname = \"ovflag\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n";

    let release = rust_project_files(
        &[
            ("Cargo.toml", cargo),
            (
                ".cargo/config.toml",
                "[build]\nrustflags = [\"-C\", \"overflow-checks=on\"]\n",
            ),
            ("src/lib.rs", lib),
            (
                "potoca.toml",
                "version = 1\n[rust]\nprofile = \"release\"\n",
            ),
        ],
        contract,
    );
    let (code, rs) = json_in(release.path().into(), &["verify"]);
    let assumptions = rs[0]["assumptions"].to_string();
    assert!(
        assumptions.contains("overflow-checks=on"),
        "release rustflags must turn overflow checks on: {assumptions}"
    );
    assert_ne!(code, 0, "{}", rs[0]);
    assert_eq!(prop(&rs[0], "NoPanic")["status"], "VIOLATED", "{}", rs[0]);

    let debug = rust_project_files(
        &[
            ("Cargo.toml", cargo),
            (
                ".cargo/config.toml",
                "[build]\nrustflags = [\"-C\", \"overflow-checks=off\"]\n",
            ),
            ("src/lib.rs", lib),
            ("potoca.toml", "version = 1\n[rust]\nprofile = \"debug\"\n"),
        ],
        contract,
    );
    let probe = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(probe.path().join("src")).unwrap();
    std::fs::create_dir_all(probe.path().join(".cargo")).unwrap();
    std::fs::write(probe.path().join("Cargo.toml"), cargo).unwrap();
    std::fs::write(
        probe.path().join(".cargo/config.toml"),
        "[build]\nrustflags = [\"-C\", \"overflow-checks=off\"]\n",
    )
    .unwrap();
    std::fs::write(probe.path().join("src/lib.rs"), lib).unwrap();
    std::fs::write(
        probe.path().join("src/main.rs"),
        "fn main() { let mut s = ovflag::Cell::default(); s.ov(); println!(\"{}\", s.n); }\n",
    )
    .unwrap();
    let compiled = Command::new("cargo")
        .args(["run", "--offline", "--quiet"])
        .current_dir(probe.path())
        .output()
        .unwrap();
    assert!(
        compiled.status.success(),
        "{}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&compiled.stdout).trim(), "0");
    let (code, rs) = json_in(debug.path().into(), &["verify"]);
    let assumptions = rs[0]["assumptions"].to_string();
    assert!(
        assumptions.contains("overflow-checks=off"),
        "debug rustflags must turn overflow checks off: {assumptions}"
    );
    assert_ne!(code, 0, "{}", rs[0]);
    assert_eq!(
        prop(&rs[0], "NoOverflow")["status"],
        "VIOLATED",
        "{}",
        rs[0]
    );
}

/// Repository `-C debug-assertions` is the value Cargo compiles with.
/// Extraction must use that value when it disagrees with the profile.
/// `-C overflow-checks` is set beside it so Cargo does not couple the two.
#[test]
fn rust_debug_assertions_rustflags_match_cargo() {
    if !ready_rust() {
        return;
    }
    let lib = "#[derive(Default)]\npub struct Cell { pub n: i64 }\nimpl Cell { pub fn mark(&mut self) { debug_assert!(false); self.n = 1; } }\n";
    let cargo = "[package]\nname = \"dbgflag\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n";
    let panic_contract = "version: 1\ntarget: { language: rust, package: ., type: Cell }\ninitial: { n: 0 }\nactions: [mark]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n";
    let value_contract = "version: 1\ntarget: { language: rust, package: ., type: Cell }\ninitial: { n: 0 }\nactions:\n  - name: mark\n    ensures: [{ name: R, assert: \"n == 1\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n";
    let release_flags =
        "[build]\nrustflags = [\"-C\", \"debug-assertions=on\", \"-C\", \"overflow-checks=off\"]\n";
    let debug_flags =
        "[build]\nrustflags = [\"-C\", \"debug-assertions=off\", \"-C\", \"overflow-checks=on\"]\n";

    let release = rust_project_files(
        &[
            ("Cargo.toml", cargo),
            (".cargo/config.toml", release_flags),
            ("src/lib.rs", lib),
            (
                "potoca.toml",
                "version = 1\n[rust]\nprofile = \"release\"\n",
            ),
        ],
        panic_contract,
    );
    let release_probe = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(release_probe.path().join("src")).unwrap();
    std::fs::create_dir_all(release_probe.path().join(".cargo")).unwrap();
    std::fs::write(release_probe.path().join("Cargo.toml"), cargo).unwrap();
    std::fs::write(
        release_probe.path().join(".cargo/config.toml"),
        release_flags,
    )
    .unwrap();
    std::fs::write(release_probe.path().join("src/lib.rs"), lib).unwrap();
    std::fs::write(
        release_probe.path().join("src/main.rs"),
        "fn main() { let mut s = dbgflag::Cell::default(); s.mark(); println!(\"{}\", s.n); }\n",
    )
    .unwrap();
    let compiled_release = Command::new("cargo")
        .args(["run", "--offline", "--quiet", "--release"])
        .current_dir(release_probe.path())
        .output()
        .unwrap();
    assert!(
        !compiled_release.status.success(),
        "release with debug-assertions=on must panic: {}",
        String::from_utf8_lossy(&compiled_release.stdout)
    );
    let (code, rs) = json_in(release.path().into(), &["verify"]);
    let assumptions = rs[0]["assumptions"].to_string();
    assert!(
        assumptions.contains("debug-assertions=on"),
        "release rustflags must turn debug assertions on: {assumptions}"
    );
    assert!(
        assumptions.contains("overflow-checks=off"),
        "release rustflags must keep overflow checks off: {assumptions}"
    );
    assert_ne!(code, 0, "{}", rs[0]);
    assert_eq!(prop(&rs[0], "NoPanic")["status"], "VIOLATED", "{}", rs[0]);

    let debug = rust_project_files(
        &[
            ("Cargo.toml", cargo),
            (".cargo/config.toml", debug_flags),
            ("src/lib.rs", lib),
            ("potoca.toml", "version = 1\n[rust]\nprofile = \"debug\"\n"),
        ],
        value_contract,
    );
    let debug_probe = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(debug_probe.path().join("src")).unwrap();
    std::fs::create_dir_all(debug_probe.path().join(".cargo")).unwrap();
    std::fs::write(debug_probe.path().join("Cargo.toml"), cargo).unwrap();
    std::fs::write(debug_probe.path().join(".cargo/config.toml"), debug_flags).unwrap();
    std::fs::write(debug_probe.path().join("src/lib.rs"), lib).unwrap();
    std::fs::write(
        debug_probe.path().join("src/main.rs"),
        "fn main() { let mut s = dbgflag::Cell::default(); s.mark(); println!(\"{}\", s.n); }\n",
    )
    .unwrap();
    let compiled_debug = Command::new("cargo")
        .args(["run", "--offline", "--quiet"])
        .current_dir(debug_probe.path())
        .output()
        .unwrap();
    assert!(
        compiled_debug.status.success(),
        "{}",
        String::from_utf8_lossy(&compiled_debug.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&compiled_debug.stdout).trim(), "1");
    let (code, rs) = json_in(debug.path().into(), &["verify"]);
    let assumptions = rs[0]["assumptions"].to_string();
    assert!(
        assumptions.contains("debug-assertions=off"),
        "debug rustflags must turn debug assertions off: {assumptions}"
    );
    assert!(
        assumptions.contains("overflow-checks=on"),
        "debug rustflags must keep overflow checks on: {assumptions}"
    );
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
}

/// `[profile.dev] debug-assertions = false` leaves overflow checks on.
/// The model must follow that compiled behaviour.
#[test]
fn rust_profile_debug_assertions_off_keeps_compiled_behaviour() {
    if !ready_rust() {
        return;
    }
    let lib = "#[derive(Default)]\npub struct Cell { pub n: i64 }\nimpl Cell {\n    pub fn mark(&mut self) { debug_assert!(false); self.n = 1; }\n    pub fn ov(&mut self) { let mut n = 255u8; if self.n != 0 { n = 1; } n += 1; self.n = n as i64; }\n}\n";
    let cargo = "[package]\nname = \"daprof\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n[profile.dev]\ndebug-assertions = false\n";
    let mark_contract = "version: 1\ntarget: { language: rust, package: ., type: Cell }\ninitial: { n: 0 }\nactions:\n  - name: mark\n    ensures: [{ name: R, assert: \"n == 1\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n";
    let ov_contract = "version: 1\ntarget: { language: rust, package: ., type: Cell }\ninitial: { n: 0 }\nactions: [ov]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n";
    let probe = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(probe.path().join("src")).unwrap();
    std::fs::write(probe.path().join("Cargo.toml"), cargo).unwrap();
    std::fs::write(probe.path().join("src/lib.rs"), lib).unwrap();
    std::fs::write(
        probe.path().join("src/main.rs"),
        "fn main() {\n    let mark = std::panic::catch_unwind(|| { let mut s = daprof::Cell::default(); s.mark(); s.n });\n    let ov = std::panic::catch_unwind(|| { let mut s = daprof::Cell::default(); s.ov(); s.n });\n    println!(\"mark_ok={} ov_ok={}\", mark.is_ok(), ov.is_ok());\n    if let Ok(n) = mark { println!(\"mark={n}\"); }\n}\n",
    )
    .unwrap();
    let compiled = Command::new("cargo")
        .args(["run", "--offline", "--quiet"])
        .current_dir(probe.path())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&compiled.stdout);
    assert!(
        compiled.status.success(),
        "{}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    assert!(
        stdout.contains("mark_ok=true ov_ok=false"),
        "debug-assertions=false must skip the assert and keep overflow checks: {stdout}"
    );
    assert!(stdout.contains("mark=1"), "{stdout}");

    let mark = rust_project_files(
        &[
            ("Cargo.toml", cargo),
            ("src/lib.rs", lib),
            ("potoca.toml", "version = 1\n[rust]\nprofile = \"debug\"\n"),
        ],
        mark_contract,
    );
    let (code, rs) = json_in(mark.path().into(), &["verify"]);
    let assumptions = rs[0]["assumptions"].to_string();
    assert!(
        assumptions.contains("debug-assertions=off"),
        "profile must turn debug assertions off: {assumptions}"
    );
    assert!(
        assumptions.contains("overflow-checks=on"),
        "profile must leave overflow checks on: {assumptions}"
    );
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "BOUNDED_VERIFIED", "{}", rs[0]);

    let ov = rust_project_files(
        &[
            ("Cargo.toml", cargo),
            ("src/lib.rs", lib),
            ("potoca.toml", "version = 1\n[rust]\nprofile = \"debug\"\n"),
        ],
        ov_contract,
    );
    let (code, rs) = json_in(ov.path().into(), &["verify"]);
    assert_ne!(code, 0, "{}", rs[0]);
    assert_eq!(prop(&rs[0], "NoPanic")["status"], "VIOLATED", "{}", rs[0]);
}

/// A package excluded from a parent workspace keeps its own profile.
#[test]
fn rust_excluded_workspace_package_keeps_its_profile() {
    if !ready_rust() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let member = dir.path().join("m");
    std::fs::create_dir_all(member.join("src")).unwrap();
    std::fs::create_dir_all(member.join(".potoca/contracts")).unwrap();
    std::fs::write(
        dir.path().join("Cargo.toml"),
        "[workspace]\nmembers = []\nexclude = [\"m\"]\n[profile.dev]\noverflow-checks = false\n",
    )
    .unwrap();
    std::fs::write(
        member.join("Cargo.toml"),
        "[package]\nname = \"excluded\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[profile.dev]\noverflow-checks = true\n",
    )
    .unwrap();
    std::fs::write(
        member.join("src/lib.rs"),
        "#[derive(Default)]\npub struct Cell { pub n: i8 }\nimpl Cell { pub fn inc(&mut self) { self.n += 1; } }\n",
    )
    .unwrap();
    std::fs::write(
        member.join("potoca.toml"),
        "version = 1\n[rust]\nprofile = \"debug\"\n",
    )
    .unwrap();
    std::fs::write(
        member.join(".potoca/contracts/inc.proof.yaml"),
        "version: 1\ntarget: { language: rust, package: ., type: Cell }\ninitial: { n: 127 }\nactions: [inc]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    )
    .unwrap();
    let (code, rs) = json_in(member, &["verify"]);
    let assumptions = rs[0]["assumptions"].to_string();
    assert!(
        assumptions.contains("overflow-checks=on"),
        "excluded package must keep its own overflow checks: {assumptions}"
    );
    assert_ne!(code, 0, "{}", rs[0]);
    assert_eq!(prop(&rs[0], "NoPanic")["status"], "VIOLATED", "{}", rs[0]);
}

/// An array of fieldless enums is outside the documented subset. Accepting
/// it starts every element at 0, which is not the compiled default when the
/// enum's default discriminant is not 0.
#[test]
fn rust_array_of_enums_is_not_modelled_as_zeros() {
    if !ready_rust() {
        return;
    }
    let lib = r#"
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Color { #[default] Warm = 5, Cool = 7 }
#[derive(Debug, Default)]
pub struct Palette { pub colors: [Color; 1], pub n: i64 }
impl Palette {
    pub fn bump(&mut self) { self.n = 1; }
}
"#;
    let printed = compiled_rust_main(
        lib,
        "fn main() { let p = probe::Palette::default(); println!(\"{} {}\", p.colors[0] as u8, p.n); }\n",
    );
    assert_eq!(printed.trim(), "5 0");
    let dir = rust_project(
        lib,
        "version: 1\ntarget: { language: rust, package: ., type: Palette }\nactions:\n  - name: bump\n    ensures: [{ name: R, assert: \"colors[0] == 0\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n",
    );
    let (code, rs) = json_in(dir.path().into(), &["verify"]);
    assert_ne!(code, 0, "{}", rs[0]);
    assert!(not_a_pass(&rs[0]["status"]), "{}", rs[0]);
}

fn rust_host_triple() -> String {
    let out = Command::new("rustc")
        .args(["+nightly-2026-12-02", "-vV"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        if let Some(triple) = line.strip_prefix("host: ") {
            return triple.trim().to_string();
        }
    }
    panic!("nightly did not report a host triple: {text}");
}

fn potoca_in_env(dir: &std::path::Path, args: &[&str], env: &[(&str, &str)]) -> (i32, String) {
    let mut cmd = cargo_bin_cmd!("potoca");
    cmd.arg("-C").arg(dir).args(args);
    let frontend = rust_frontend_bin();
    if frontend.is_file() {
        cmd.env("POTOCA_RUST_FRONTEND", frontend);
    }
    for (key, value) in env {
        cmd.env(key, value);
    }
    let out = cmd.output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

fn assert_refused(code: i32, text: &str, setting: &str, origin: &str) {
    assert_ne!(code, 0, "{text}");
    assert!(
        !text.contains("BOUNDED_VERIFIED") && !text.contains("MODEL_CHECKED"),
        "unread Cargo setting must not verify: {text}"
    );
    assert!(
        text.contains(setting),
        "diagnostic must name {setting}: {text}"
    );
    assert!(
        text.contains(origin),
        "diagnostic must name {origin}: {text}"
    );
}

/// A list-form `[build] target` is a Cargo target. Ignoring it verifies the
/// host program, including when the list names another target.
#[test]
fn rust_list_form_build_target_is_refused() {
    if !ready_rust() {
        return;
    }
    let lib = "#[derive(Default)]\npub struct Cell { pub n: i64 }\nimpl Cell { pub fn mark(&mut self) { self.n = if cfg!(windows) { 1 } else { 2 }; } }\n";
    let contract = "version: 1\ntarget: { language: rust, package: ., type: Cell }\ninitial: { n: 0 }\nactions:\n  - name: mark\n    ensures: [{ name: R, assert: \"n == 2\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n";
    let cargo = "[package]\nname = \"listtgt\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n";
    let dir = rust_project_files(
        &[
            ("Cargo.toml", cargo),
            (
                ".cargo/config.toml",
                "[build]\ntarget = [\"x86_64-pc-windows-gnu\"]\n",
            ),
            ("src/lib.rs", lib),
        ],
        contract,
    );
    let (code, text) = potoca_in_env(dir.path(), &["verify"], &[]);
    assert_refused(code, &text, "target", ".cargo/config.toml");

    let host = rust_host_triple();
    let host_list = format!("[build]\ntarget = [\"{host}\"]\n");
    let allowed = rust_project_files(
        &[
            ("Cargo.toml", cargo),
            (".cargo/config.toml", &host_list),
            ("src/lib.rs", lib),
        ],
        contract,
    );
    let (code, rs) = json_in(allowed.path().into(), &["verify"]);
    assert_eq!(code, 0, "{}", rs[0]);
    assert_eq!(rs[0]["status"], "BOUNDED_VERIFIED", "{}", rs[0]);
}

/// `[profile]` in a Cargo configuration file changes overflow checks and
/// debug assertions. Potoca reads profiles from Cargo.toml only.
#[test]
fn rust_cargo_config_profile_is_refused() {
    if !ready_rust() {
        return;
    }
    let lib = "#[derive(Default)]\npub struct Cell { pub n: u8 }\nimpl Cell { pub fn ov(&mut self) { self.n = 255; self.n += 1; } }\n";
    let contract = "version: 1\ntarget: { language: rust, package: ., type: Cell }\ninitial: { n: 0 }\nactions: [ov]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n";
    let cargo = "[package]\nname = \"cfgprof\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n";
    let potoca = "version = 1\n[rust]\nprofile = \"release\"\n";

    let direct = rust_project_files(
        &[
            ("Cargo.toml", cargo),
            (
                ".cargo/config.toml",
                "[profile.release]\noverflow-checks = true\n",
            ),
            ("src/lib.rs", lib),
            ("potoca.toml", potoca),
        ],
        contract,
    );
    let (code, text) = potoca_in_env(direct.path(), &["verify"], &[]);
    assert_refused(code, &text, "profile", ".cargo/config.toml");

    let included = rust_project_files(
        &[
            ("Cargo.toml", cargo),
            (".cargo/config.toml", "include = [\"extra.toml\"]\n"),
            (
                ".cargo/extra.toml",
                "[profile.release]\noverflow-checks = true\n",
            ),
            ("src/lib.rs", lib),
            ("potoca.toml", potoca),
        ],
        contract,
    );
    let (code, text) = potoca_in_env(included.path(), &["verify", "--trust-project-tools"], &[]);
    assert_refused(code, &text, "profile", "extra.toml");

    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("config.toml"),
        "[profile.release]\noverflow-checks = true\n",
    )
    .unwrap();
    let from_home = rust_project_files(
        &[
            ("Cargo.toml", cargo),
            ("src/lib.rs", lib),
            ("potoca.toml", potoca),
        ],
        contract,
    );
    let (code, text) = potoca_in_env(
        from_home.path(),
        &["verify"],
        &[("CARGO_HOME", home.path().to_str().unwrap())],
    );
    assert_refused(code, &text, "profile", "config.toml");
}

/// Environment flags and profile variables change the compiled program.
/// Potoca does not apply them, so a set variable is refused.
#[test]
fn rust_unread_cargo_environment_is_refused() {
    if !ready_rust() {
        return;
    }
    let lib = "#[derive(Default)]\npub struct Cell { pub n: u8 }\nimpl Cell { pub fn ov(&mut self) { self.n = 255; self.n += 1; } }\n";
    let contract = "version: 1\ntarget: { language: rust, package: ., type: Cell }\ninitial: { n: 0 }\nactions: [ov]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n";
    let cargo = "[package]\nname = \"envprof\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n";
    let dir = rust_project_files(
        &[
            ("Cargo.toml", cargo),
            ("src/lib.rs", lib),
            (
                "potoca.toml",
                "version = 1\n[rust]\nprofile = \"release\"\n",
            ),
        ],
        contract,
    );
    let host = rust_host_triple();
    let target_flags = format!(
        "CARGO_TARGET_{}_RUSTFLAGS",
        host.replace('-', "_").to_ascii_uppercase()
    );
    let cases = [
        ("RUSTFLAGS", "-C overflow-checks=on"),
        ("CARGO_ENCODED_RUSTFLAGS", "-C overflow-checks=on"),
        ("CARGO_BUILD_RUSTFLAGS", "-C overflow-checks=on"),
        (target_flags.as_str(), "-C overflow-checks=on"),
        ("CARGO_PROFILE_RELEASE_OVERFLOW_CHECKS", "true"),
        ("CARGO_BUILD_TARGET", "x86_64-pc-windows-gnu"),
    ];
    for (key, value) in cases {
        let (code, text) = potoca_in_env(dir.path(), &["verify"], &[(key, value)]);
        assert_refused(code, &text, key, key);
    }
}

/// Cargo uses these variables to choose the compiler, a wrapper, the linker
/// or the runner. Potoca does not apply them, so a set variable is refused.
#[test]
fn rust_unread_compiler_environment_is_refused() {
    if !ready_rust() {
        return;
    }
    let lib = "#[derive(Default)]\npub struct Cell { pub n: i64 }\nimpl Cell { pub fn mark(&mut self) { self.n = 1; } }\n";
    let contract = "version: 1\ntarget: { language: rust, package: ., type: Cell }\ninitial: { n: 0 }\nactions:\n  - name: mark\n    ensures: [{ name: R, assert: \"n == 1\" }]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n";
    let cargo = "[package]\nname = \"envcc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n";
    let dir = rust_project_files(&[("Cargo.toml", cargo), ("src/lib.rs", lib)], contract);
    let host = rust_host_triple();
    let tuple = host.replace('-', "_").to_ascii_uppercase();
    let linker = format!("CARGO_TARGET_{tuple}_LINKER");
    let runner = format!("CARGO_TARGET_{tuple}_RUNNER");
    let cases = [
        ("RUSTC", "/no/such/rustc"),
        ("RUSTC_WRAPPER", "/no/such/wrapper"),
        ("RUSTC_WORKSPACE_WRAPPER", "/no/such/wrapper"),
        ("CARGO_BUILD_RUSTC", "/no/such/rustc"),
        ("CARGO_BUILD_RUSTC_WRAPPER", "/no/such/wrapper"),
        ("CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER", "/no/such/wrapper"),
        (linker.as_str(), "/no/such/linker"),
        (runner.as_str(), "/no/such/runner"),
    ];
    for (key, value) in cases {
        let (code, text) = potoca_in_env(dir.path(), &["verify"], &[(key, value)]);
        assert_refused(code, &text, key, key);
    }
}

/// `-C debug-assertions` without `-C overflow-checks` also changes overflow
/// checks, because Cargo does not pass the profile value explicitly.
#[test]
fn rust_debug_assertions_without_overflow_checks_is_refused() {
    if !ready_rust() {
        return;
    }
    let lib = "#[derive(Default)]\npub struct Cell { pub n: u8 }\nimpl Cell { pub fn ov(&mut self) { self.n = 255; self.n += 1; } }\n";
    let contract = "version: 1\ntarget: { language: rust, package: ., type: Cell }\ninitial: { n: 0 }\nactions: [ov]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n";
    let cargo = "[package]\nname = \"daonly\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n";
    let cases = [
        (
            "[build]\nrustflags = [\"-Cdebug-assertions=off\"]\n",
            "version = 1\n[rust]\nprofile = \"debug\"\n",
        ),
        (
            "[build]\nrustflags = [\"-C\", \"debug-assertions=on\"]\n",
            "version = 1\n[rust]\nprofile = \"release\"\n",
        ),
    ];
    for (flags, potoca) in cases {
        let dir = rust_project_files(
            &[
                ("Cargo.toml", cargo),
                (".cargo/config.toml", flags),
                ("src/lib.rs", lib),
                ("potoca.toml", potoca),
            ],
            contract,
        );
        let (code, text) = potoca_in_env(dir.path(), &["verify"], &[]);
        assert_refused(code, &text, "debug-assertions", "overflow-checks");
    }
}

/// A package profile override and `[build] profile` change the compiled
/// flags. Neither is read from Cargo.toml or from Cargo 1.100.
#[test]
fn rust_unmodelled_cargo_profile_selection_is_refused() {
    if !ready_rust() {
        return;
    }
    let lib = "#[derive(Default)]\npub struct Cell { pub n: u8 }\nimpl Cell { pub fn ov(&mut self) { self.n = 255; self.n += 1; } }\n";
    let contract = "version: 1\ntarget: { language: rust, package: ., type: Cell }\ninitial: { n: 0 }\nactions: [ov]\nmodel: { max_calls: 1 }\nchecks: { vacuity: false }\n";
    let package = rust_project_files(
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"pkgover\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n[profile.dev.package.pkgover]\noverflow-checks = false\n",
            ),
            ("src/lib.rs", lib),
            ("potoca.toml", "version = 1\n[rust]\nprofile = \"debug\"\n"),
        ],
        contract,
    );
    let (code, text) = potoca_in_env(package.path(), &["verify"], &[]);
    assert_refused(code, &text, "profile.dev.package", "Cargo.toml");

    let build = rust_project_files(
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"bldprof\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n",
            ),
            (".cargo/config.toml", "[build]\nprofile = \"release\"\n"),
            ("src/lib.rs", lib),
            ("potoca.toml", "version = 1\n[rust]\nprofile = \"debug\"\n"),
        ],
        contract,
    );
    let (code, text) = potoca_in_env(build.path(), &["verify"], &[]);
    assert_refused(code, &text, "profile", ".cargo/config.toml");

    let env_dir = rust_project_files(
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"bldprof\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\n\n[workspace]\n",
            ),
            ("src/lib.rs", lib),
            ("potoca.toml", "version = 1\n[rust]\nprofile = \"debug\"\n"),
        ],
        contract,
    );
    let (code, text) = potoca_in_env(
        env_dir.path(),
        &["verify"],
        &[("CARGO_BUILD_PROFILE", "release")],
    );
    assert_refused(code, &text, "CARGO_BUILD_PROFILE", "CARGO_BUILD_PROFILE");
}
