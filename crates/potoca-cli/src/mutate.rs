//! Mutation testing: inject small bugs into the verified methods (through Go
//! build overlays, never touching the files) and check that verification
//! reports each one. A surviving mutant points at a missing property or at a
//! domain too narrow to exercise the code.

use std::path::{Path, PathBuf};

use potoca_core::Status;
use potoca_tlaplus::tlc::Outcome;
use potoca_tlaplus::{PropertyKind, codegen, tlc};

use crate::pipeline::{self, Env, PrepareError, unordered_reads};
use crate::{Failure, tool};

#[derive(Debug, PartialEq)]
enum Verdict {
    Killed(String),
    Survived,
    Invalid(String),
}

pub fn run(env: &Env, file: &Path, max: Option<usize>, min_score: u32) -> Result<u8, Failure> {
    let prep = match pipeline::prepare(env, file) {
        Ok(p) => p,
        Err(PrepareError::Result(r)) => {
            let why = r.properties[0].message.clone().unwrap_or_default();
            return Err(Failure(r.exit_code() as u8, why));
        }
    };
    if prep.parsed.target.language != "go" {
        return Err(tool(
            "mutation testing currently supports Go contracts only".into(),
        ));
    }
    let tlc_cfg = env.tlc.as_ref().map_err(tool)?;
    let frontend = env.frontend.as_ref().map_err(tool)?;
    let actions: Vec<String> = prep
        .resolved
        .actions
        .iter()
        .map(|a| a.name.clone())
        .collect();
    let target = &prep.parsed.target;
    let mutants = frontend
        .mutants(
            &env.project.root,
            &target.package,
            &target.type_name,
            &actions,
        )
        .map_err(|e| tool(e.to_string()))?;
    let mutants: Vec<_> = mutants
        .into_iter()
        .take(max.unwrap_or(usize::MAX))
        .collect();
    println!(
        "mutation testing {} ({} mutants of {}.{})",
        prep.rel,
        mutants.len(),
        prep.module.package,
        prep.module.state.name
    );
    let tmp = tempfile::tempdir().map_err(|e| tool(e.to_string()))?;
    // Properties that already fail would "kill" every mutant.
    let original = codegen::generate(&prep.module, &prep.resolved, codegen::Options::default())
        .map_err(|e| tool(e.to_string()))?;
    match judge(tlc_cfg, &tmp.path().join("tlc-original"), &original) {
        Verdict::Survived => {}
        Verdict::Killed(by) => {
            return Err(tool(format!(
                "the unmodified code already violates {by}: fix that before testing mutants"
            )));
        }
        Verdict::Invalid(why) => {
            return Err(tool(format!("no verdict for the unmodified code: {why}")));
        }
    }
    let (mut killed, mut survived, mut invalid) = (0usize, 0usize, 0usize);
    for m in &mutants {
        let verdict = (|| -> Verdict {
            let Ok(src) = std::fs::read_to_string(&m.file) else {
                return Verdict::Invalid("cannot read source".into());
            };
            let Some(mutated) = m.apply(&src) else {
                return Verdict::Invalid("mutant does not apply".into());
            };
            let mfile = tmp.path().join(format!("{}.go", m.id));
            if std::fs::write(&mfile, mutated).is_err() {
                return Verdict::Invalid("cannot write mutant".into());
            }
            let Ok(overlay) =
                potoca_go::write_overlay(tmp.path(), &[(PathBuf::from(&m.file), mfile)])
            else {
                return Verdict::Invalid("cannot write overlay".into());
            };
            let module = match frontend.extract(
                &env.project.root,
                &target.package,
                &target.type_name,
                &actions,
                Some(&overlay),
            ) {
                Ok(module) => module,
                Err(e) => return Verdict::Invalid(first_line(&e.to_string())),
            };
            if module.procedures.iter().any(|p| !p.supported) {
                return Verdict::Invalid("mutant leaves the supported subset".into());
            }
            let resolved = match potoca_contracts::resolve(&prep.rel, &prep.parsed, &module) {
                Ok(r) => r,
                Err(e) => return Verdict::Invalid(first_line(&e.to_string())),
            };
            if resolved.callers > 1 && !unordered_reads(&module, &actions).is_empty() {
                return Verdict::Invalid("mutant leaves the supported subset".into());
            }
            let model = match codegen::generate(&module, &resolved, codegen::Options::default()) {
                Ok(m) => m,
                Err(e) => return Verdict::Invalid(e.to_string()),
            };
            judge(tlc_cfg, &tmp.path().join(format!("tlc-{}", m.id)), &model)
        })();
        let rel = Path::new(&m.file)
            .strip_prefix(&env.project.root)
            .unwrap_or(Path::new(&m.file))
            .display()
            .to_string();
        let desc = format!(
            "{}:{} {} `{}` → `{}`",
            rel,
            m.line,
            m.method,
            m.original.replace('\n', " "),
            if m.replacement.is_empty() {
                "<deleted>"
            } else {
                &m.replacement
            }
        );
        match &verdict {
            Verdict::Killed(by) => {
                killed += 1;
                println!("  killed    {desc}  (by {by})");
            }
            Verdict::Survived => {
                survived += 1;
                println!("  SURVIVED  {desc}");
            }
            Verdict::Invalid(why) => {
                invalid += 1;
                println!("  invalid   {desc}  ({why})");
            }
        }
    }
    let valid = killed + survived;
    let counts = format!("{killed} killed, {survived} survived, {invalid} invalid");
    let Some(score) = (killed * 100).checked_div(valid) else {
        println!("\nmutation score: none, no mutant could be judged ({counts})");
        return Ok(Status::Inconclusive.exit_code() as u8);
    };
    println!("\nmutation score: {score}% ({counts})");
    Ok(if score < min_score as usize { 1 } else { 0 })
}

/// Whether some property fails. Reaching `model.max_len` or the integers of
/// TLC is not a failure: it says nothing about the code.
fn judge(cfg: &tlc::TlcConfig, dir: &Path, model: &codegen::GeneratedModel) -> Verdict {
    let checked = |k: &PropertyKind| !matches!(k, PropertyKind::Witness(_) | PropertyKind::Bound);
    let props = model.properties.iter().filter(|x| checked(&x.kind));
    let names: Vec<&str> = props.map(|x| x.tla_name.as_str()).collect();
    let text = model.cfg(&names);
    match tlc::run(cfg, dir, &model.module_name, &model.tla, &text) {
        Ok(run) => match run.outcome {
            Outcome::Violated { invariant, .. } => {
                let name = invariant.strip_prefix("Inv_");
                let name = name.or_else(|| invariant.strip_prefix("Post_"));
                Verdict::Killed(name.unwrap_or(&invariant).to_string())
            }
            Outcome::NoError => Verdict::Survived,
            Outcome::OutOfRange { message } => Verdict::Invalid(first_line(&message)),
            Outcome::Timeout => Verdict::Invalid(Status::Timeout.to_string()),
            Outcome::Error { message } => Verdict::Invalid(first_line(&message)),
        },
        Err(e) => Verdict::Invalid(e.to_string()),
    }
}

fn first_line(s: &str) -> String {
    s.lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .chars()
        .take(160)
        .collect()
}
