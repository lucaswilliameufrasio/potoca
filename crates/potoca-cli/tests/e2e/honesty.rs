//! What Potoca says about its own runs: statuses, bounds, stored results,
//! exit codes and prerequisites.

use std::path::{Path, PathBuf};

use super::*;

/// Runs with extra environment variables.
fn run_env(dir: &Path, args: &[&str], env: &[(&str, &Path)]) -> (i32, String, String) {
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

fn executable(path: &Path, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(path, PermissionsExt::from_mode(0o755)).unwrap();
}

fn real_java() -> PathBuf {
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
