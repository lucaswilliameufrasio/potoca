//! `potoca-rust-frontend`: type-check one crate with rustc and emit IR protocol v2.
//!
//! Built only with the pinned nightly in `rust-toolchain.toml`. Potoca's own
//! workspace does not compile this crate.

#![feature(rustc_private)]
extern crate rustc_driver;
extern crate rustc_interface;
extern crate rustc_middle;
extern crate rustc_public;
extern crate rustc_session;
extern crate rustc_span;

mod extract;
mod flags;

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use extract::{ExtractRequest, extract_module};

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.len() >= 2 && args[1] == "version" {
        println!(
            "{}",
            serde_json::json!({ "protocol_version": potoca_ir::PROTOCOL_VERSION })
        );
        return ExitCode::SUCCESS;
    }
    let mut req = match parse_args(&args) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    if let Err(e) = apply_crate_inputs(&mut req) {
        eprintln!("{e}");
        return ExitCode::from(2);
    }
    let rustc_args = rustc_args_for(&req);
    let mut module_json = None;
    let mut extract_err = None;
    let result = rustc_public::run_with_tcx!(&rustc_args, |tcx| {
        match extract::compiler_inputs(tcx, &req.dir) {
            Ok(files) => match extract_module(&req, tcx, &rustc_args, &files) {
                Ok(m) => module_json = Some(m),
                Err(e) => extract_err = Some(e),
            },
            Err(e) => extract_err = Some(e),
        }
        std::ops::ControlFlow::<(), ()>::Continue(())
    });
    if let Some(e) = extract_err {
        eprintln!("{e}");
        return ExitCode::from(1);
    }
    match (result, module_json) {
        (Ok(()), Some(m)) => {
            println!("{}", serde_json::to_string(&m).expect("IR serializes"));
            ExitCode::SUCCESS
        }
        (Err(_), _) => {
            eprintln!("rustc failed while extracting the crate");
            ExitCode::from(1)
        }
        _ => {
            eprintln!("extraction produced no module");
            ExitCode::from(1)
        }
    }
}

fn parse_args(args: &[String]) -> Result<ExtractRequest, String> {
    let mut dir = None;
    let mut module = None;
    let mut ty = None;
    let mut methods = Vec::new();
    let mut profile = "debug".to_string();
    let mut crate_name = None;
    let mut edition = "2015".to_string();
    let mut crate_root = "src/lib.rs".to_string();
    let mut features = Vec::new();
    let mut rustflags = Vec::new();
    let mut overflow_checks = None;
    let mut debug_assertions = None;
    let mut i = 1;
    if args.get(1).map(String::as_str) == Some("extract") {
        i = 2;
    }
    while i < args.len() {
        let a = args[i].as_str();
        let mut take = |name: &str| -> Result<String, String> {
            i += 1;
            args.get(i)
                .cloned()
                .ok_or_else(|| format!("missing value for {name}"))
        };
        match a {
            "--dir" => dir = Some(PathBuf::from(take("--dir")?)),
            "--module" => module = Some(take("--module")?),
            "--type" => ty = Some(take("--type")?),
            "--methods" => {
                methods = take("--methods")?
                    .split(',')
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
            }
            "--profile" => profile = take("--profile")?,
            "--crate-name" => crate_name = Some(take("--crate-name")?),
            "--edition" => edition = take("--edition")?,
            "--crate-root" => crate_root = take("--crate-root")?,
            "--features" => {
                features = take("--features")?
                    .split(',')
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
            }
            "--rustflags" => {
                rustflags = take("--rustflags")?
                    .split('\u{1f}')
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
            }
            "--overflow-checks" => overflow_checks = Some(take("--overflow-checks")?),
            "--debug-assertions" => debug_assertions = Some(take("--debug-assertions")?),
            other => return Err(format!("unknown argument {other}")),
        }
        i += 1;
    }
    let dir = dir.ok_or("missing --dir")?;
    let module = module.ok_or("missing --module")?;
    let ty = ty.ok_or("missing --type")?;
    if profile != "debug" && profile != "release" {
        return Err("--profile must be debug or release".into());
    }
    let default_checks = profile != "release";
    Ok(ExtractRequest {
        dir,
        module,
        type_name: ty,
        methods,
        profile,
        crate_name: crate_name.unwrap_or_else(|| "crate".into()),
        edition,
        crate_root,
        features,
        rustflags,
        overflow_checks: match overflow_checks.as_deref() {
            Some("on") => true,
            Some("off") => false,
            Some(other) => return Err(format!("--overflow-checks must be on or off, not {other}")),
            None => default_checks,
        },
        debug_assertions: match debug_assertions.as_deref() {
            Some("on") => true,
            Some("off") => false,
            Some(other) => {
                return Err(format!("--debug-assertions must be on or off, not {other}"));
            }
            None => default_checks,
        },
    })
}

fn apply_crate_inputs(req: &mut ExtractRequest) -> Result<(), String> {
    let inputs = flags::crate_inputs(&req.dir)?;
    if req.crate_name != inputs.crate_name {
        return Err(format!(
            "crate name {} does not match Cargo.toml",
            req.crate_name
        ));
    }
    if inputs.edition.is_empty() {
        if !flags::known_edition(&req.edition) {
            return Err(format!("edition {} is not accepted", req.edition));
        }
    } else if req.edition != inputs.edition {
        return Err(format!("edition {} does not match Cargo.toml", req.edition));
    }
    if req.crate_root != inputs.crate_root {
        return Err(format!(
            "library root {} does not match Cargo.toml",
            req.crate_root
        ));
    }
    if req.features != inputs.features {
        return Err("features do not match the default features in Cargo.toml".into());
    }
    let rebuilt = flags::rebuild(&req.rustflags)?;
    if rebuilt != inputs.rustflags && !inputs.rustflags.is_empty() {
        // Parent Cargo configuration is resolved before the crate is copied.
        // The copy may omit those files, so the rebuilt caller flags are kept
        // only when the copy itself declares none.
        if req.dir.join(".cargo/config.toml").is_file() || req.dir.join(".cargo/config").is_file() {
            return Err("rustflags do not match the crate Cargo configuration".into());
        }
    }
    req.rustflags = rebuilt;
    req.crate_name = inputs.crate_name;
    req.crate_root = inputs.crate_root;
    req.features = inputs.features;
    if !inputs.edition.is_empty() {
        req.edition = inputs.edition;
    }
    Ok(())
}

fn rustc_args_for(req: &ExtractRequest) -> Vec<String> {
    let sysroot = env::var("POTOCA_RUST_SYSROOT").unwrap_or_default();
    let overflow = if req.overflow_checks {
        "overflow-checks=on"
    } else {
        "overflow-checks=off"
    };
    let debug_assertions = if req.debug_assertions {
        "debug-assertions=on"
    } else {
        "debug-assertions=off"
    };
    let mut args = vec!["rustc".into()];
    // Repository flags are rebuilt and placed first. The overflow and debug
    // values passed in are the ones Cargo resolved, including those flags.
    let mut i = 0;
    while i < req.rustflags.len() {
        args.push(req.rustflags[i].clone());
        i += 1;
    }
    args.extend([
        "--crate-name".into(),
        req.crate_name.clone(),
        "--edition".into(),
        req.edition.clone(),
        req.dir.join(&req.crate_root).display().to_string(),
        "--crate-type".into(),
        "lib".into(),
        "-C".into(),
        overflow.into(),
        "-C".into(),
        debug_assertions.into(),
        "--out-dir".into(),
        req.dir.join("target/potoca-extract").display().to_string(),
    ]);
    for feature in &req.features {
        args.push("--cfg".into());
        args.push(format!("feature=\"{feature}\""));
    }
    if !sysroot.is_empty() {
        args.insert(1, sysroot);
        args.insert(1, "--sysroot".into());
    }
    args
}
