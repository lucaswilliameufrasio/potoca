# Stateright

- Repository: https://github.com/stateright/stateright
- Looked at: commit `5cea78f232c199244bf50dcc12b5f1c420b49060`, 2026-12-20 17:14:38 -0800
- Research date: 2026-12-21
- Checker executed: no

## Purpose

README: a Rust actor library with an embedded model checker, an explorer UI, a lightweight actor runtime, and a linearizability tester.

## Input language

Rust. Systems implement the `Model` trait (`init_states`, `actions`, `next_state`) or the actor traits. Examples in the repository are Stateright models, not arbitrary crates.

## What it can actually check

README and `src/lib.rs`: safety and liveness-style properties including `always`, `sometimes`, `eventually`, and `leads_to` with fairness; symmetry reduction; linearizability and sequential consistency testers. `Model::check` defaults to breadth-first search. Parallel checkers and a simulator exist.

It checks the model it is given. It does not read an existing Rust application and infer that model.

## Soundness and guarantees

A completed exhaustive search is a check of the supplied model's state graph. `src/lib.rs` requires `init_states` and `actions` to be deterministic in order, because paths are reconstructed from action indices. No separate formal soundness theorem was found in the clone.

## Limitations

The user or the tool must rewrite the system as a Stateright model. The book compares Stateright with TLA+ and notes that TLC has symmetry, richer temporal properties, and refinement mappings, while Stateright models are Rust. That comparison is the project's own documentation: https://www.stateright.rs/comparison-with-tlaplus.html

## Maturity and maintenance

Crate `stateright` `0.31.0`, edition 2024, `rust-version = "1.85"`. Clone HEAD is a documentation commit after 0.31.0. Active on 2026-12-20. The clone has no `.github/workflows` directory.

## License

`LICENSE` and `Cargo.toml`: MIT. Compatible with Apache-2.0/MIT distribution.

## Runtime, platforms, offline

Pure Rust library. Supported OS/CPU triples are not stated in the clone. Linux/macOS ARM64 and AMD64: **not verified**. Offline library use after the crate is present: plausible. **not verified**.

## Integration options for Potoca

- Library dependency, if Potoca generates a Rust model that implements `Model`.
- Not a checker of unmodified analyzed code.
- Useful later as a native checker for Potoca's own IR, with TLC remaining the reference for generated TLA+.

## Evidence

- `README.md`, `LICENSE`, `Cargo.toml`, `src/lib.rs`, `src/checker.rs`
- https://www.stateright.rs/comparison-with-tlaplus.html
