//! What Potoca says about its own runs: statuses, bounds, stored results,
//! exit codes and prerequisites.

use std::path::{Path, PathBuf};

use super::*;

/// Runs with extra environment variables.
pub fn run_env(dir: &Path, args: &[&str], env: &[(&str, &Path)]) -> (i32, String, String) {
    let mut cmd = cargo_bin_cmd!("potoca");
    cmd.arg("-C").arg(dir).args(args);
    cmd.envs(env.iter().copied());
    let out = cmd.output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

pub fn executable(path: &Path, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(path, PermissionsExt::from_mode(0o755)).unwrap();
}

pub fn real_java() -> PathBuf {
    let home = std::env::var_os("JAVA_HOME").map(|h| PathBuf::from(h).join("bin/java"));
    let path = std::env::var_os("PATH").unwrap();
    home.into_iter()
        .chain(std::env::split_paths(&path).map(|d| d.join("java")))
        .find(|p| p.is_file())
        .unwrap()
}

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

#[test]
fn a_tool_error_is_never_reused() {
    if !ready() {
        return;
    }
    let dir = project(COUNTER, COUNTER_CONTRACT);
    let home = tempfile::tempdir().unwrap();
    let broken = home.path().join("broken");
    // The same program every time: only a file says whether it works.
    executable(
        &home.path().join("bin/java"),
        &format!(
            "if [ -e '{}' ]; then echo no; exit 1; fi\nexec '{}' \"$@\"",
            broken.display(),
            real_java().display()
        ),
    );
    let verify = |home: Option<&Path>| {
        let env: Vec<_> = home.iter().map(|h| ("JAVA_HOME", *h)).collect();
        let args = ["verify", "--changed", "--format", "json"];
        let (_, out, err) = run_env(dir.path(), &args, &env);
        let v: Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {err}"));
        v[0].clone()
    };
    std::fs::write(&broken, "").unwrap();
    assert_eq!(verify(Some(home.path()))["status"], "ERROR");
    std::fs::remove_file(&broken).unwrap();
    let works = verify(Some(home.path()));
    assert_eq!(works["status"], "MODEL_CHECKED", "{works}");
    assert_eq!(verify(Some(home.path())), works, "a verdict is reused");
    // Another Java is another input.
    let real = verify(None);
    assert_eq!(real["status"], "MODEL_CHECKED");
    assert_ne!(real["id"], works["id"]);

    // The key does not notice everything a tool depends on. An error stored
    // under the same key is not an answer either.
    let id = real["id"].as_str().unwrap();
    let stored = dir.path().join(format!(".potoca/out/results/{id}.json"));
    let mut error = real.clone();
    error["status"] = "ERROR".into();
    error["properties"][0]["status"] = "ERROR".into();
    std::fs::write(&stored, error.to_string()).unwrap();
    assert_eq!(verify(None)["status"], "MODEL_CHECKED");
}

#[test]
fn bad_flags_are_usage_errors() {
    let dir = tempfile::tempdir().unwrap();
    for args in [
        &["verify", "--nope"][..],
        &["nope"],
        &["verify", "--format", "xml"],
        &["verify", "--exec", "--no-exec"],
        &["mutate"],
        &[],
    ] {
        let (code, out, err) = potoca_in(dir.path().into(), args);
        assert_eq!(code, 3, "{args:?}: {err}");
        assert!(out.is_empty() && !err.is_empty(), "{args:?}: {out}");
    }
    for args in [&["--help"][..], &["--version"], &["verify", "--help"]] {
        let (code, out, _) = potoca_in(dir.path().into(), args);
        assert_eq!(code, 0, "{args:?}");
        assert!(!out.is_empty(), "{args:?}");
    }
}

const PARTLY_MODELLED: &str = "type S struct {\n\tN  int\n\tF  func() int\n\tCh chan int\n}\n\nfunc (s *S) Set() { s.N = 1 }\n\nfunc (s *S) Call() { s.N = s.F() }";

#[test]
fn check_shows_what_is_not_modelled() {
    if !ready() {
        return;
    }
    let dir = small(PARTLY_MODELLED, "actions: [Set]");
    let (code, out, _) = potoca_in(dir.path().into(), &["check"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out.matches("[go.unmodelled.field]").count(), 2, "{out}");
    assert!(out.contains("small.go:"), "{out}");
    let (_, rs) = json_in(dir.path().into(), &["check"]);
    let codes = rs[0]["diagnostics"].to_string();
    assert_eq!(codes.matches("go.unmodelled.field").count(), 2, "{codes}");
}

#[test]
fn check_writes_sarif() {
    if !ready() {
        return;
    }
    let sarif = |rest: &str| {
        let dir = small(PARTLY_MODELLED, rest);
        let (code, out, _) = potoca_in(dir.path().into(), &["check", "--format", "sarif"]);
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["version"], "2.1.0", "{out}");
        let run = &v["runs"][0];
        let rules = run["tool"]["driver"]["rules"].as_array().unwrap().clone();
        let results = run["results"].as_array().unwrap().clone();
        for r in &results {
            assert!(rules.iter().any(|x| x["id"] == r["ruleId"]), "{r}");
        }
        (code, results)
    };
    let level = |rs: &[Value], rule: &str| {
        let r = rs.iter().find(|r| r["ruleId"] == rule);
        r.unwrap_or_else(|| panic!("no {rule} in {rs:?}")).clone()
    };
    let (code, rs) = sarif("actions: [Set]");
    assert_eq!(code, 0);
    let note = level(&rs, "go.unmodelled.field");
    assert_eq!(note["level"], "note");
    let at = &note["locations"][0]["physicalLocation"];
    assert_eq!(at["artifactLocation"]["uri"], "small.go");
    let (code, rs) = sarif("actions: [Call]");
    assert_eq!(code, 2);
    assert!(rs.iter().any(|r| r["level"] == "error"), "{rs:?}");
    // Nothing to reproduce: no counterexample was looked for.
    let (code, rs) = sarif("actions: [Missing]");
    assert_ne!(code, 0);
    assert!(!rs.is_empty());
    assert!(!format!("{rs:?}").contains("reproduce"), "{rs:?}");
}

#[test]
fn contract_paths_are_relative_to_the_given_directory() {
    if !ready() {
        return;
    }
    let dir = project(COUNTER, COUNTER_CONTRACT);
    let sub = dir.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    std::fs::write(sub.join("local.proof.yaml"), COUNTER_CONTRACT).unwrap();
    for (from, arg, rel) in [
        (&sub, "local.proof.yaml", "sub/local.proof.yaml"),
        (&sub, "./local.proof.yaml", "sub/local.proof.yaml"),
        (
            &sub,
            "../.potoca/contracts/small.proof.yaml",
            ".potoca/contracts/small.proof.yaml",
        ),
        (&sub, "small", ".potoca/contracts/small.proof.yaml"),
        (
            &sub,
            ".potoca/contracts/small.proof.yaml",
            ".potoca/contracts/small.proof.yaml",
        ),
    ] {
        let (code, rs) = json_in(from.clone(), &["check", arg]);
        assert_eq!(code, 0, "{arg}: {rs:?}");
        assert_eq!(rs[0]["contract"], rel, "{arg}");
    }
}

#[test]
fn doctor_fails_when_verification_cannot_run() {
    if !ready() {
        return;
    }
    let empty = tempfile::tempdir().unwrap();
    let (code, out, _) = potoca_in(empty.path().into(), &["doctor"]);
    assert_eq!(code, 4, "{out}");
    assert!(out.contains("FAIL potoca.toml"), "{out}");
    assert!(out.contains("potoca init"), "{out}");

    let dir = project(COUNTER, COUNTER_CONTRACT);
    assert_eq!(potoca_in(dir.path().into(), &["doctor"]).0, 0);
    let bin = empty.path().join("bin");
    executable(&bin.join("go"), "echo broken >&2; exit 1");
    let mut path = vec![bin];
    path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let path = std::env::join_paths(path).unwrap();
    let (code, out, _) = run_env(dir.path(), &["doctor"], &[("PATH", Path::new(&path))]);
    assert_eq!(code, 4, "{out}");
    assert!(out.contains("FAIL go "), "{out}");
    assert!(out.contains("broken"), "{out}");

    // `verify` refuses to run without a sandbox that is required.
    let required = "version = 1\n[backends.tlc]\nsandbox = \"required\"\n";
    std::fs::write(dir.path().join("potoca.toml"), required).unwrap();
    let only = empty.path().join("only");
    let go = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|d| d.join("go"))
        .find(|p| p.is_file())
        .unwrap();
    executable(&only.join("go"), &format!("exec '{}' \"$@\"", go.display()));
    let java = real_java();
    let home = java.parent().unwrap().parent().unwrap();
    let env = [("PATH", only.as_path()), ("JAVA_HOME", home)];
    let (code, out, _) = run_env(dir.path(), &["doctor"], &env);
    assert_eq!(code, 4, "{out}");
    assert!(out.contains("FAIL network sandbox"), "{out}");
    assert_eq!(out.matches("FAIL").count(), 1, "{out}");
    std::fs::write(dir.path().join("potoca.toml"), "version = 1\n").unwrap();
    assert_eq!(run_env(dir.path(), &["doctor"], &env).0, 0);

    // A jar that cannot be read is not a custom one.
    use std::os::unix::fs::PermissionsExt;
    let jar = empty.path().join("tlc.jar");
    std::fs::write(&jar, "x").unwrap();
    std::fs::set_permissions(&jar, PermissionsExt::from_mode(0o000)).unwrap();
    if std::fs::read(&jar).is_err() {
        let (code, out, _) = run_env(dir.path(), &["doctor"], &[("POTOCA_TLC_JAR", &jar)]);
        assert_eq!(code, 4, "{out}");
        assert!(out.contains("FAIL tlc"), "{out}");
    }
}

#[test]
fn a_repository_cannot_ask_for_unlimited_execution() {
    let dir = project(COUNTER, COUNTER_CONTRACT);
    let load = |setting: &str| {
        let text = format!("version = 1\n[execution]\n{setting}\n");
        std::fs::write(dir.path().join("potoca.toml"), text).unwrap();
        // Loads the configuration and finds no result.
        potoca_in(dir.path().into(), &["report"])
    };
    for (key, most) in [
        ("conformance_samples", 10_000u64),
        ("timeout_seconds", 3_600),
    ] {
        assert!(load(&format!("{key} = {most}")).2.contains("no result"));
        for v in [most + 1, u32::MAX.into(), i64::MAX as u64] {
            let (code, _, err) = load(&format!("{key} = {v}"));
            assert_eq!(code, 3, "{err}");
            assert!(err.contains(key), "{key} = {v}: {err}");
        }
        let (_, _, err) = load(&format!("{key} = {}", most + 1));
        assert!(err.contains(&format!("at most {most}")), "{err}");
    }
}

#[test]
fn checking_a_contract_handles_every_literal() {
    if !ready() {
        return;
    }
    let go = "type S struct{ N int }\n\nfunc (s *S) Set() { s.N = 42 }";
    let max = i128::MAX;
    let rest = format!("actions: [Set]\ninvariants: [{{ name: Big, assert: N <= {max} }}]");
    let dir = small(go, &rest);
    let (code, _, err) = potoca_in(dir.path().into(), &["check"]);
    assert_eq!(code, 0, "{err}");
    // 42 is worth trying for old(N) too.
    let dir = small(
        go,
        "actions:\n  - name: Set\n    ensures: [{ name: Kept, assert: old(N) == 42 && N == 42 }]",
    );
    let (_, out, _) = potoca_in(dir.path().into(), &["check"]);
    assert!(!out.contains("is false for every"), "{out}");
}

#[test]
fn a_panic_that_mentions_sync_is_compared() {
    if !ready() {
        return;
    }
    let go = "type S struct{ N int }\n\nfunc (s *S) Do() {\n\ts.N = 1\n\tpanic(\"sync: mine\")\n}";
    let (_, r) = verify_small(go, "actions: [Do]", &["--exec", "--conformance"]);
    let p = prop(&r, "Conformance");
    assert_eq!(p["status"], "PROPERTY_TESTED", "{p}");
}

#[test]
fn a_diff_is_about_the_selected_contracts() {
    let dir = project(COUNTER, COUNTER_CONTRACT);
    let contracts = dir.path().join(".potoca/contracts");
    std::fs::write(contracts.join("other.proof.yaml"), COUNTER_CONTRACT).unwrap();
    git(dir.path(), &["init", "-q"]);
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "base"]);
    std::fs::remove_file(contracts.join("other.proof.yaml")).unwrap();
    let diff = |args: &[&str]| {
        let all: Vec<&str> = ["contracts", "diff"].iter().chain(args).copied().collect();
        potoca_in(dir.path().into(), &all)
    };
    assert_eq!(diff(&[]).0, 5);
    assert_eq!(diff(&["./..."]).0, 5);
    let (code, out, _) = diff(&["small"]);
    assert_eq!(code, 0, "{out}");
    for arg in ["other", ".potoca/contracts/other.proof.yaml"] {
        let (code, out, err) = diff(&[arg]);
        assert_eq!(code, 5, "{arg}: {out}{err}");
    }
    assert_eq!(diff(&["missing"]).0, 3);
    // Without git, the revision is not to blame.
    let args = ["contracts", "diff"];
    let (code, _, err) = run_env(dir.path(), &args, &[("PATH", dir.path())]);
    assert_eq!(code, 4, "{err}");
    assert!(err.contains("git"), "{err}");
}

#[test]
fn a_refused_program_says_what_to_remove() {
    let dir = project(COUNTER, COUNTER_CONTRACT);
    let text = "version = 1\n[backends.tlc]\njar = \"x.jar\"\n";
    std::fs::write(dir.path().join("potoca.toml"), text).unwrap();
    let (code, _, err) = potoca_in(dir.path().into(), &["verify"]);
    assert_eq!(code, 3);
    assert!(err.contains("remove it"), "{err}");
}

#[test]
fn notes_name_the_model_that_was_kept() {
    if !ready() {
        return;
    }
    let dir = project(COUNTER, COUNTER_CONTRACT);
    let home = tempfile::tempdir().unwrap();
    executable(
        &home.path().join("bin/java"),
        &format!(
            "case \"$*\" in *vacuity1*) echo '@!@!@STARTMSG 1000:1 @!@!@'; echo \"failed in $PWD\"; echo '@!@!@ENDMSG 1000 @!@!@'; exit 1;; esac\nexec '{}' \"$@\"",
            real_java().display()
        ),
    );
    let args = ["verify", "--format", "json"];
    let (_, out, _) = run_env(dir.path(), &args, &[("JAVA_HOME", home.path())]);
    assert!(out.contains("Vacuity checks did not finish"), "{out}");
    assert!(out.contains("models/small/vacuity1"), "{out}");
    assert!(!out.contains("models/.small."), "{out}");
}

#[test]
fn races_that_were_not_looked_for_are_mentioned() {
    if !ready() {
        return;
    }
    const UNCHECKED: &str = "Data races were not checked";
    let racy = LOCKED.replace("\ts.mu.Lock()\n", "\ts.N = 1\n\ts.mu.Lock()\n");
    // Potoca cannot tell whether there is a race, so both get the same status.
    for go in [racy.as_str(), LOCKED] {
        let rest = |callers: u32, most: u32| {
            format!(
                "actions: [Inc]\nmodel: {{ callers: {callers} }}\nchecks: {{ no_data_race: false }}\ninvariants: [{{ name: Max, assert: N <= {most} }}]"
            )
        };
        let dir = small(go, &rest(2, 3));
        let (code, rs) = json_in(dir.path().into(), &["verify"]);
        assert_eq!(code, 0, "{}", rs[0]);
        assert_eq!(rs[0]["status"], "BOUNDED_VERIFIED");
        for p in rs[0]["properties"].as_array().unwrap() {
            assert_eq!(p["status"], "BOUNDED_VERIFIED", "{p}");
            let message = p["message"].as_str().unwrap_or_default();
            assert!(message.contains("data races were not checked"), "{p}");
        }
        let assumptions = rs[0]["assumptions"].to_string();
        assert!(assumptions.contains(UNCHECKED), "{assumptions}");
        assert!(!assumptions.contains("exhaustive over every"));
        let report = |args: &[&str]| potoca_in(dir.path().into(), args).1;
        let out = report(&["report"]);
        assert!(!out.contains("MODEL_CHECKED"), "{out}");
        assert!(!out.contains(", exhaustive,"), "{out}");
        assert!(out.contains("data races were not checked"), "{out}");
        assert!(report(&["explain"]).contains(UNCHECKED));
        let sarif = report(&["report", "--format", "sarif"]);
        assert!(sarif.contains(UNCHECKED), "{sarif}");
        assert!(!sarif.contains("MODEL_CHECKED"), "{sarif}");

        // It is said next to a violation as well.
        let dir = small(go, &rest(2, 0));
        let (code, rs) = json_in(dir.path().into(), &["verify"]);
        assert_eq!(code, 1);
        assert!(rs[0]["assumptions"].to_string().contains(UNCHECKED));
        assert_eq!(prop(&rs[0], "NoPanic")["status"], "BOUNDED_VERIFIED");

        // Calls of one caller do not overlap: nothing was left out.
        let dir = small(go, &rest(1, 3));
        let (code, rs) = json_in(dir.path().into(), &["verify"]);
        assert_eq!(code, 0);
        assert_eq!(rs[0]["status"], "MODEL_CHECKED");
        assert!(!rs[0].to_string().to_lowercase().contains("data races were"));
        let (_, out, _) = potoca_in(dir.path().into(), &["report"]);
        assert!(out.contains(", exhaustive,"), "{out}");
    }
}

/// The default is a few seconds per check: too few on a busy machine.
const SLOW: [&str; 2] = ["--timeout", "120"];

/// A project with a type in `./in` and one in `./sub/in`.
fn two_packages() -> tempfile::TempDir {
    let dir = small(LOCKED, "actions: [Inc]");
    let shelf = "package in\n\ntype Shelf struct {\n\tAvailable int\n\tSold      int\n\tHook      func()\n}\n\nfunc (s *Shelf) Buy() {\n\tif s.Available > 0 {\n\t\ts.Available--\n\t\ts.Sold++\n\t}\n}\n";
    for (at, name) in [("in", "Shelf"), ("sub/in", "Stock")] {
        let at = dir.path().join(at);
        std::fs::create_dir_all(&at).unwrap();
        std::fs::write(at.join("in.go"), shelf.replace("Shelf", name)).unwrap();
    }
    dir
}

#[test]
fn suggest_is_not_exhaustive_next_to_a_data_race() {
    if !ready() {
        return;
    }
    let dir = two_packages();
    let run = |format: &str| {
        let args = ["suggest", "./in.Shelf", "--callers", "2", "--no-write"];
        let args = [&args[..], &SLOW, &["--format", format]].concat();
        potoca_in(dir.path().into(), &args).1
    };
    let out = run("human");
    assert!(out.contains("NoDataRace"), "{out}");
    assert!(out.contains("CONFIRMED (BOUND)"), "{out}");
    for out in [out, run("json")] {
        assert!(!out.contains("exhaustively"), "{out}");
        assert!(
            out.contains("every sequentially consistent interleaving"),
            "{out}"
        );
    }
}

#[test]
fn suggest_shows_what_is_not_modelled() {
    if !ready() {
        return;
    }
    let dir = two_packages();
    let args = [&["suggest", "./in.Shelf", "--no-write"][..], &SLOW].concat();
    let (code, out, err) = potoca_in(dir.path().into(), &args);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("note in/in.go:6:2: field Hook"), "{out}");
    assert!(out.contains("[go.unmodelled.field]"), "{out}");
}

#[test]
fn discover_and_suggest_use_the_given_directory() {
    if !ready() {
        return;
    }
    let dir = two_packages();
    let sub = dir.path().join("sub");
    let names = |args: &[&str]| {
        let args = [&["discover", "--format", "json"], args].concat();
        let (code, out, err) = potoca_in(sub.clone(), &args);
        assert_eq!(code, 0, "{args:?}: {err}");
        let v: Value = serde_json::from_str(&out).unwrap();
        let mut names: Vec<String> = (v["candidates"].as_array().unwrap().iter())
            .map(|c| format!("{}.{}", c["package"], c["type"]).replace('"', ""))
            .filter(|n| n.contains("/in."))
            .collect();
        names.sort();
        names
    };
    // Packages are named from the project's root, as contracts do.
    assert_eq!(names(&["./in"]), ["./sub/in.Stock"]);
    assert_eq!(names(&["./..."]), ["./sub/in.Stock"]);
    assert_eq!(names(&["../in"]), ["./in.Shelf"]);
    // Without arguments it is the whole project.
    assert_eq!(names(&[]), ["./in.Shelf", "./sub/in.Stock"]);

    for (target, package) in [
        (&["./in.Stock"][..], "./sub/in"),
        (&["in.Stock"], "./sub/in"),
        (&["--package", "./in", "Stock"], "./sub/in"),
        // Not in the given directory: what `discover` prints works as well.
        (&["./sub/in.Stock"], "./sub/in"),
    ] {
        let args = ["suggest", "--no-write", "--format", "json"];
        let args = [&args[..], &SLOW, target].concat();
        let (code, out, err) = potoca_in(sub.clone(), &args);
        assert_eq!(code, 0, "{target:?}: {err}");
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["package"], package, "{target:?}");
    }

    let args = [
        &["suggest", "./in.Stock", "-o", "mine.draft.yaml"][..],
        &SLOW,
    ]
    .concat();
    let (code, out, err) = potoca_in(sub.clone(), &args);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("sub/mine.draft.yaml"), "{out}");
    assert!(sub.join("mine.draft.yaml").is_file());
    assert!(!dir.path().join("mine.draft.yaml").exists());
}

#[test]
fn discover_and_suggest_tell_usage_from_tool_errors() {
    if !ready() {
        return;
    }
    let dir = two_packages();
    for args in [
        &["discover", "./nope"][..],
        &["discover", "./nope/..."],
        &["discover", "--bogus"],
        &["suggest"],
        &["suggest", "./nope.T", "--no-write"],
        &["suggest", "./in.Nope", "--no-write"],
        &["suggest", "./in.Shelf", "--no-write", "--callers", "9"],
        // TLC has 32-bit integers.
        &[
            "suggest",
            "./in.Shelf",
            "--no-write",
            "--max-calls",
            "2147483648",
        ],
    ] {
        let (code, out, err) = potoca_in(dir.path().into(), args);
        assert_eq!(code, 3, "{args:?}: {out}{err}");
    }

    // The limits of potoca.toml hold for every command.
    let config = dir.path().join("potoca.toml");
    let before = std::fs::read_to_string(&config).unwrap();
    std::fs::write(
        &config,
        "version = 1\n[execution]\ntimeout_seconds = 3601\n",
    )
    .unwrap();
    for args in [&["discover"][..], &["suggest", "./in.Shelf", "--no-write"]] {
        assert_eq!(potoca_in(dir.path().into(), args).0, 3, "{args:?}");
    }
    std::fs::write(&config, before).unwrap();

    let home = tempfile::tempdir().unwrap();
    executable(
        &home.path().join("bin/java"),
        &format!(
            "case \"$*\" in *combined_*|*cand_*|*builtins*) echo '@!@!@STARTMSG 1000:1 @!@!@'; echo broken; echo '@!@!@ENDMSG 1000 @!@!@'; exit 1;; esac\nexec '{}' \"$@\"",
            real_java().display()
        ),
    );
    let args = ["suggest", "./in.Shelf", "--no-write"];
    let (code, out, err) = run_env(dir.path(), &args, &[("JAVA_HOME", home.path())]);
    assert!(out.contains("broken"), "{out}{err}");
    assert_eq!(code, 4, "{out}{err}");
}
