//! Input that is hostile or broken: the analysed repository, what is stored
//! in it, and the processes that its code starts.

use std::path::Path;
use std::time::{Duration, Instant};

use super::honesty::{executable, real_java, run_env};
use super::*;

const SET: &str = "type S struct{ N int }\n\nfunc (s *S) Set() { s.N = 2 }";
const MAX_ONE: &str = "actions: [Set]\ninvariants: [{ name: Max, assert: N <= 1 }]";

fn contract(dir: &Path) -> PathBuf {
    dir.join(".potoca/contracts/small.proof.yaml")
}

fn stored(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!(".potoca/out/results/{id}.json"))
}

/// Replace text in a file, which must be there.
fn edit(path: &Path, from: &str, to: &str) {
    let text = std::fs::read_to_string(path).unwrap();
    assert!(text.contains(from), "{from:?} is not in {text}");
    std::fs::write(path, text.replace(from, to)).unwrap();
}

#[test]
fn a_stored_result_does_not_choose_where_to_write() {
    if !ready() {
        return;
    }
    let dir = small(SET, MAX_ONE);
    let (_, rs) = json_in(dir.path().into(), &["verify"]);
    let id = rs[0]["id"].as_str().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("written");
    let file = stored(dir.path(), id);
    let tamper = || {
        edit(
            &file,
            &format!("\"id\": \"{id}\""),
            &format!("\"id\": \"{}\"", target.display()),
        )
    };
    tamper();
    let (code, rs) = json_in(dir.path().into(), &["verify", "--changed"]);
    assert_eq!(code, 1);
    assert_eq!(rs[0]["id"], id);
    assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
    tamper();
    // It is not the result that its name says.
    for command in ["explain", "report", "reproduce"] {
        let (code, out, err) = potoca_in(dir.path().into(), &[command, id]);
        assert_eq!(code, 4, "{command}: {out}{err}");
    }
}

#[test]
fn a_child_that_keeps_the_pipes_open_does_not_defeat_the_limit() {
    if !ready() {
        return;
    }
    let go = "import (\n\t\"os\"\n\t\"os/exec\"\n)\n\nfunc init() {\n\tc := exec.Command(\"sleep\", \"60\")\n\tc.Stdout = os.Stdout\n\tc.Stderr = os.Stderr\n\t_ = c.Start()\n\t_ = c.Wait()\n}\n\ntype S struct{ N int }\n\nfunc (s *S) Set() { s.N = 2 }";
    let dir = small(go, MAX_ONE);
    std::fs::write(
        dir.path().join("potoca.toml"),
        "version = 1\n[execution]\ntimeout_seconds = 2\n",
    )
    .unwrap();
    let start = Instant::now();
    let (code, rs) = json_in(dir.path().into(), &["verify", "--exec"]);
    assert_eq!(code, 1);
    let replay = &prop(&rs[0], "Max")["replay"];
    assert_eq!(replay["outcome"], "not_run", "{replay}");
    assert!(replay.to_string().contains("within 2s"), "{replay}");
    // Most of it is for building the code, which is not running it.
    let took = start.elapsed();
    assert!(took < Duration::from_secs(25), "{took:?}");
}

#[test]
fn an_interrupted_run_leaves_no_process_behind() {
    if !ready() {
        return;
    }
    let dir = small(SET, MAX_ONE);
    let home = tempfile::tempdir().unwrap();
    let pid_file = home.path().join("pid");
    executable(
        &home.path().join("bin/java"),
        &format!(
            "case \"$*\" in *-version*) exec '{}' \"$@\";; esac\necho $$ > '{pid}.new'\nmv '{pid}.new' '{pid}'\nexec sleep 60",
            real_java().display(),
            pid = pid_file.display()
        ),
    );
    let mut run = Command::new(assert_cmd::cargo::cargo_bin!("potoca"))
        .arg("-C")
        .arg(dir.path())
        .arg("verify")
        .env("JAVA_HOME", home.path())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let wait = |done: &mut dyn FnMut() -> bool| {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(30), "gave up");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    wait(&mut || pid_file.exists());
    let java = std::fs::read_to_string(&pid_file).unwrap();
    let kill = |args: &[&str]| {
        let out = Command::new("kill").args(args).output().unwrap();
        out.status.success()
    };
    assert!(kill(&["-INT", &run.id().to_string()]));
    assert!(!run.wait().unwrap().success());
    wait(&mut || !kill(&["-0", java.trim()]));
}

#[test]
fn only_regular_files_of_a_sensible_size_are_read() {
    if !ready() {
        return;
    }
    let dir = small(SET, MAX_ONE);
    let file = contract(dir.path());
    let run = |args: &[&str]| potoca_in(dir.path().into(), args);
    git(dir.path(), &["init", "-q"]);
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "base"]);
    let commands = [
        &["check"][..],
        &["check", "small"],
        &["verify"],
        &["mutate", "small"],
        &["contracts", "diff"],
    ];
    // A device never ends.
    std::fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink("/dev/zero", &file).unwrap();
    for args in commands {
        let (code, out, err) = run(args);
        assert_eq!(code, 3, "{args:?}: {out}{err}");
        assert!(format!("{out}{err}").contains("not a regular file"));
    }
    std::fs::remove_file(&file).unwrap();
    let large = "#\n".repeat(1 << 20);
    std::fs::write(&file, &large).unwrap();
    for args in commands {
        let (code, out, err) = run(args);
        assert_eq!(code, 3, "{args:?}: {out}{err}");
        assert!(format!("{out}{err}").contains("larger than"));
    }
    // A link to a contract is still a contract.
    let real = dir.path().join("real.yaml");
    let text = format!("version: 1\ntarget: {{ language: go, package: ., type: S }}\n{MAX_ONE}\n");
    std::fs::write(&real, text).unwrap();
    std::fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(&real, &file).unwrap();
    assert_eq!(run(&["check"]).0, 0);

    std::fs::write(
        dir.path().join("potoca.toml"),
        format!("version = 1\n{large}"),
    )
    .unwrap();
    let (code, _, err) = run(&["check"]);
    assert_eq!(code, 3, "{err}");
    assert!(err.contains("larger than"), "{err}");
}

#[test]
fn a_contract_that_is_wrong_is_not_a_tool_error() {
    if !ready() {
        return;
    }
    let dir = small(SET, MAX_ONE);
    let head = "version: 1\ntarget: { language: go, package: ., type: S }\n";
    let at = |package: &str, name: &str| {
        format!(
            "version: 1\ntarget: {{ language: go, package: {package}, type: {name} }}\nactions: [Set]\n"
        )
    };
    for (text, why) in [
        ("version: [".to_string(), "small.proof.yaml"),
        (format!("{head}actions: [Set]\nbogus: 1\n"), "bogus"),
        (format!("{head}actions: [Nope]\n"), "Nope"),
        (
            format!("{head}actions: [Set]\ninvariants: [{{ name: X, assert: Zed <= 1 }}]\n"),
            "Zed",
        ),
        (at(".", "Nope"), "Nope"),
        (at("./nope", "S"), "nope"),
    ] {
        std::fs::write(contract(dir.path()), &text).unwrap();
        for command in ["check", "verify"] {
            let (code, out, err) = potoca_in(dir.path().into(), &[command]);
            assert_eq!(code, 3, "{command} {text}: {out}{err}");
            assert!(out.contains(why), "{command} {text}: {out}");
        }
        let (code, out, _) = potoca_in(dir.path().into(), &["report"]);
        assert_eq!(code, 3, "{out}");
        assert_eq!(potoca_in(dir.path().into(), &["mutate", "small"]).0, 3);
    }
    // Code that Go does not accept and a missing tool are not the contract's.
    std::fs::write(contract(dir.path()), at(".", "S")).unwrap();
    let bin = tempfile::tempdir().unwrap();
    let (code, _, _) = run_env(dir.path(), &["check"], &[("PATH", bin.path())]);
    assert_eq!(code, 4);
    std::fs::write(dir.path().join("broken.go"), "package small\n\nvar X = Y\n").unwrap();
    assert_eq!(potoca_in(dir.path().into(), &["check"]).0, 4);
}

#[test]
fn a_replay_that_disagrees_with_the_model_is_not_a_pass() {
    if !ready() {
        return;
    }
    let dir = small(SET, MAX_ONE);
    let (_, rs) = json_in(dir.path().into(), &["verify"]);
    let id = rs[0]["id"].as_str().unwrap();
    // The state that a defect of Potoca would have computed.
    edit(&stored(dir.path(), id), "\"N\": \"2\"", "\"N\": \"3\"");
    let (code, out, err) = potoca_in(dir.path().into(), &["reproduce", id]);
    assert!(out.contains("NOT REPRODUCED"), "{out}{err}");
    assert_eq!(code, 4, "{out}{err}");
    assert!(out.contains("defect in Potoca"), "{out}");
    // Other code may well behave in another way: that says nothing.
    let source = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|x| x == "go"))
        .unwrap();
    edit(&source, "s.N = 2", "s.N = 1");
    let (code, out, err) = potoca_in(dir.path().into(), &["reproduce", id]);
    assert_eq!(code, 2, "{out}{err}");
}

#[test]
fn a_repository_cannot_ask_for_unlimited_tools() {
    if !ready() {
        return;
    }
    let dir = small(SET, MAX_ONE);
    let config = |section: &str, key: &str, value: u64| {
        let text = format!("version = 1\n[{section}]\n{key} = {value}\n");
        std::fs::write(dir.path().join("potoca.toml"), text).unwrap();
        potoca_in(dir.path().into(), &["check"])
    };
    for (section, key, most) in [
        ("backends.tlc", "timeout_seconds", 3_600),
        ("backends.tlc", "workers", 64),
        ("backends.tlc", "heap_mb", 16_384),
        ("go", "timeout_seconds", 3_600),
    ] {
        let (code, out, err) = config(section, key, most);
        assert_eq!(code, 0, "{key}: {out}{err}");
        for value in [most + 1, u64::from(u32::MAX), i64::MAX as u64] {
            let (code, _, err) = config(section, key, value);
            assert_eq!(code, 3, "{key} = {value}: {err}");
            assert!(err.contains(key), "{err}");
        }
    }
    // The user may wait for longer.
    std::fs::write(dir.path().join("potoca.toml"), "version = 1\n").unwrap();
    let (code, _) = json_in(dir.path().into(), &["verify", "--timeout", "7200"]);
    assert_eq!(code, 1);
}

#[test]
fn a_diff_finds_every_deleted_contract() {
    if !ready() {
        return;
    }
    let dir = small(SET, MAX_ONE);
    let root = dir.path();
    let text = std::fs::read_to_string(contract(root)).unwrap();
    for sub in ["old", "specs"] {
        std::fs::create_dir_all(root.join(sub)).unwrap();
        std::fs::write(root.join(sub).join("gone.proof.yaml"), &text).unwrap();
    }
    // Not what this version reads, and it names another directory.
    let old = "version = 1\nfuture = 1\n[paths]\ncontracts = [\"old\", \".potoca/contracts\"]\n";
    std::fs::write(root.join("potoca.toml"), old).unwrap();
    git(root, &["init", "-q"]);
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "base"]);
    std::fs::write(root.join("potoca.toml"), "version = 1\n").unwrap();
    std::fs::remove_dir_all(root.join("old")).unwrap();
    let diff = |args: &[&str]| {
        let args = [&["contracts", "diff"], args].concat();
        potoca_in(root.into(), &args)
    };
    let (code, out, err) = diff(&[]);
    assert_eq!(code, 5, "{out}{err}");
    assert!(out.contains("old/gone.proof.yaml"), "{out}");

    // Outside of paths.contracts it can be named.
    std::fs::remove_file(root.join("specs/gone.proof.yaml")).unwrap();
    let (code, out, err) = diff(&["specs/gone.proof.yaml"]);
    assert_eq!(code, 5, "{out}{err}");
    assert!(out.contains("specs/gone.proof.yaml"), "{out}");
    assert_eq!(diff(&["specs/never.proof.yaml"]).0, 3);
    // From another directory, as for contracts that are still there.
    let args = ["contracts", "diff", "../old/gone.proof.yaml"];
    let (code, out, err) = potoca_in(root.join("specs"), &args);
    assert_eq!(code, 5, "{out}{err}");

    // Without knowing the old directories there is no answer.
    std::fs::write(root.join("potoca.toml"), "version = [\n").unwrap();
    git(root, &["commit", "-qam", "broken"]);
    std::fs::write(root.join("potoca.toml"), "version = 1\n").unwrap();
    let (code, out, err) = diff(&[]);
    assert_eq!(code, 3, "{out}{err}");
    assert!(err.contains("potoca.toml"), "{err}");
}

#[test]
fn a_diff_says_only_what_it_knows() {
    if !ready() {
        return;
    }
    let dir = small(SET, MAX_ONE);
    let root = dir.path();
    git(root, &["init", "-q"]);
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "base"]);
    // A change that cannot be classified.
    edit(&contract(root), "N <= 1", "N * 2 <= 2");
    let (code, out, err) = potoca_in(root.into(), &["contracts", "diff", "--strict"]);
    assert_eq!(code, 5, "{out}{err}");
    assert!(!out.contains("lost guarantees"), "{out}");
    // Git that fails has not looked at the revision.
    std::fs::write(root.join(".git/config"), "[broken\n").unwrap();
    let (code, out, err) = potoca_in(root.into(), &["contracts", "diff"]);
    assert_eq!(code, 4, "{out}{err}");
    assert!(err.contains("config"), "{err}");
}

#[test]
fn conformance_keeps_to_the_contract() {
    if !ready() {
        return;
    }
    // Which key comes first is up to Go. `Use` may only follow one of them.
    let go = "type S struct {\n\tM   map[string]int\n\tTag string\n\tN   int\n}\n\nfunc (s *S) Pick() {\n\tfor k := range s.M {\n\t\ts.Tag = k\n\t}\n}\n\nfunc (s *S) Use() { s.N = 1 }";
    let rest = "initial: { M: { a: 1, b: 1 } }\nactions:\n  - Pick\n  - name: Use\n    requires: Tag == \"b\"\n    ensures: [{ name: Same, assert: Tag == \"b\" }]\nmodel: { max_len: 2 }\nchecks: { vacuity: false }";
    let (code, r) = verify_small(go, rest, &["--exec", "--conformance"]);
    let p = prop(&r, "Conformance");
    assert_eq!(p["status"], "PROPERTY_TESTED", "{p}");
    assert_eq!(code, 0, "{r}");

    // What the model has no answer for was not compared.
    let go = "type S struct{ N int }\n\nfunc (s *S) Boom() {\n\tdefer func() { s.N = 1 }()\n\tpanic(\"boom\")\n}";
    let (_, r) = verify_small(go, "actions: [Boom]", &["--exec", "--conformance"]);
    let p = prop(&r, "Conformance");
    assert_eq!(p["status"], "PROPERTY_TESTED", "{p}");
    let message = p["message"].as_str().unwrap();
    assert!(message.contains("not compared"), "{message}");
}

#[test]
fn a_panic_of_the_model_is_not_one_of_the_implementation() {
    if !ready() {
        return;
    }
    let go = "type S struct{ N int }\n\nfunc (s *S) Boom() { panic(\"boom\") }";
    let (_, r) = verify_small(go, "actions: [Boom]", &[]);
    let p = prop(&r, "NoPanic");
    assert_eq!(p["subject"], "extracted_model");
    let message = p["message"].as_str().unwrap();
    assert!(!message.contains("implementation"), "{message}");
}

#[test]
fn installs_do_not_share_a_partial_file() {
    let home = tempfile::tempdir().unwrap();
    let log = home.path().join("log");
    executable(
        &home.path().join("bin/curl"),
        &format!(
            "while [ $# -gt 0 ]; do\n[ \"$1\" = --output ] && echo \"$2\" >> '{}' && echo x > \"$2\"\nshift\ndone",
            log.display()
        ),
    );
    // Something that cannot run comes first, and is not a program.
    let other = home.path().join("other");
    std::fs::create_dir(&other).unwrap();
    std::fs::write(other.join("curl"), "").unwrap();
    let path = std::env::join_paths([&other, &home.path().join("bin")]).unwrap();
    let env = [("PATH", Path::new(&path)), ("POTOCA_HOME", home.path())];
    for _ in 0..2 {
        let (code, _, err) = run_env(home.path(), &["tools", "install", "tlc"], &env);
        assert_eq!(code, 4, "{err}");
        assert!(err.contains("digest mismatch"), "{err}");
    }
    let log = std::fs::read_to_string(log).unwrap();
    let mut names: Vec<&str> = log.lines().collect();
    names.dedup();
    assert_eq!(names.len(), 2, "{log}");
    assert!(names.iter().all(|n| !Path::new(n).exists()), "{log}");
}
