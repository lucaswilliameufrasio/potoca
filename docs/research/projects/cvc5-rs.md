# cvc5-rs

- Repository: https://github.com/cvc5/cvc5-rs
- Looked at: commit `1da9373d620f376c8be01445d511699616c0b217`, 2026-11-16 09:43:00 -0800
- Research date: 2026-12-21
- Crate built: no

## Purpose

Safe Rust bindings for the cvc5 SMT solver. Crates: `cvc5` and `cvc5-sys`.

## Input language

SMT terms constructed by the host program.

## What it can actually check

Satisfiability of formulas the caller builds. No Go or Rust program semantics are included.

## Soundness and guarantees

The result is the solver's answer for the formula the host built. Binding bugs and solver bugs are outside that statement. No program-level guarantee follows from the bindings alone.

## Limitations

Requires a cvc5 install, or a static build that is Unix-only in `cvc5-sys/build.rs`. A static build may clone cvc5 and download dependencies.

## Maturity and maintenance

Clone HEAD is 2026-11-16. Crate version recorded in the clone: `cvc5` 0.6.1. Maintenance beyond that commit: **not separately measured**.

## License

`LICENSE` is BSD 3-Clause. `Cargo.toml` license is BSD-3-Clause. BSD-3-Clause can be redistributed with Apache-2.0/MIT software if the notice is retained. cvc5's own COPYING, fetched during research, says the default build links no GPL libraries, and that optional GPL dependencies would change the combined license. Default builds also link GMP, which is LGPL. The COPYING text says the combined work can remain under the modified BSD license. That is the project's statement, not a new legal opinion.

## Runtime, platforms, offline

- `cvc5` 0.6.1, `rust-version = "1.85.1"`.
- Version 0.6 requires cvc5 >= 1.4.0. `cvc5-sys/README.md` still says 1.3.1; treat that README line as stale relative to `cvc5-sys/Cargo.toml` metadata `1.4.0`.
- Without `static`, cvc5 must be installed or `CVC5_LIB_DIR` set.
- With `static`, the build script builds cvc5. On non-Unix it panics: static builds are Unix-only.
- A static build may `git clone` cvc5 and run `configure.sh --auto-download`, so a first static build may need the network.
- CI runs on ubuntu-latest and macos-latest. No Windows job was seen in the workflow read.

## Integration options for Potoca

Second SMT library if Potoca later adds a solver backend. Z3 bindings are the more established Rust option recorded in this research. Not a V0.1 dependency.

## Evidence

- `README.md`, `LICENSE`, `Cargo.toml`
- `cvc5-sys/Cargo.toml`, `cvc5-sys/build.rs`, `cvc5-sys/README.md`
- `.github/workflows/build.yaml`
- https://raw.githubusercontent.com/cvc5/cvc5/main/COPYING
