# Creusot

- Repository: https://github.com/creusot-rs/creusot
- Looked at: commit `af05655677ba3c7b871349f0ecf5c2c45075df02`, 2026-12-20 00:43:40 +0100
- Research date: 2026-12-21
- Verifier executed: no

## Purpose

Deductive verifier for Rust. It translates programs to Why3 and uses SMT solvers. README says it verifies safety from panics, overflows, and assertion failures, and that annotations extend this to functional correctness.

## Input language

Mostly safe Rust, annotated with contracts such as `requires` and `ensures`. Guide material also includes an `unsafe` linked-list tutorial, so "safe Rust only" is not the whole current story.

## What it can actually check

Partial correctness by default. Termination is opt-in. Tutorial goals include integer overflow. Machine integers are distinguished from unbounded specification integers.

## Limitations

Some `Vec` capacity panics are not prevented. Proofs can be architecture-specific. Early changelog notes say it is less suited to concurrency. Whether a function with no contract still receives panic and overflow goals: **not verified** beyond the README claim.

## Maturity and maintenance

Active on 2026-12-20. Nightly pin `nightly-2026-12-06`.

## License

Repository `LICENSE` is LGPL-2.1. Several crates declare LGPL-2.1-or-later. `pearlite-syn` declares MIT OR Apache-2.0. LGPL is a poor fit for linking into an Apache-2.0/MIT Potoca binary. Subprocess use is a separate question and was not given a legal opinion.

## Runtime, platforms, offline

Nightly Rust, opam, OCaml, Why3, and solvers. Installation downloads provers. Platform matrix: **not verified**.

## Integration options for Potoca

Later optional backend, preferably as a subprocess, after a license review. Contracts are in the Rust source.

## Evidence

- `README.md`, `LICENSE`, `ARCHITECTURE.md`, `CHANGELOG.md`
- `guide/src/limitations.md`, `guide/src/installation.md`
- `rust-toolchain`, `creusot/Cargo.toml`, `pearlite-syn/Cargo.toml`
