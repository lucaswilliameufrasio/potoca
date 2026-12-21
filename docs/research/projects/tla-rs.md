# tla-rs (fabracht/tla-rs)

- Repository: https://github.com/fabracht/tla-rs
- Looked at: commit `07c9ed2e76a5f6bd2ab1a191d24473fc423176d7`, 2026-12-18 21:24:20 -0700
- Research date: 2026-12-21
- Checker executed: no
- Distinct from https://github.com/bbcvc/tla-rs, which was not cloned.

## Purpose

README: "A TLA+ model checker and interactive exploration tool written in Rust." It explores reachable states, checks invariants, and reports counterexamples. It describes itself as a lightweight alternative to TLC for specs that fit its supported subset.

## Input language

TLA+ modules and a TLC-style config. Constants can be supplied on the command line.

## What it can actually check

`TLA_SUPPORT.md` at this commit: Naturals, Integers, Sequences, FiniteSets, TLC, Bags, a Bits module, partial TLCExt, Toolbox, and CommunityModules except `Bitwise`. Randomization and Json load, but their operators are not supported. `INSTANCE`, including parameterized instances, is supported.

`SYNTAX_STATUS.md`: tableau liveness is the default since 0.16.0. Known differences from TLC include bounded `Nat`/`Int` enumeration, integer division without Reals, mixed-kind sets, `CHOOSE`/ordering, ignored `ALIAS`/`POSTCONDITION`, and liveness under `SYMMETRY`.

By default `Nat` is enumerated as `0..100` and `Int` as `-100..100` unless `--symbolic-integers` is used. Unbounded quantifiers and `Seq(S)` enumeration are not supported.

## Soundness and guarantees

`CONFORMANCE.md` treats TLC with `-workers 1` as the authority. Compared items include pass/fail and distinct-state count. Violated property name, search depth, and counterexample length are listed as not yet compared.

`tests/conformance/tlx/expected_failures.json` contains 152 `"id"` entries at this commit. That count is from reading the file, not from running the gate.

`ARCHITECTURE.md`: successor generation, deduplication, and parent bookkeeping are sequential. The checker is single-threaded.

## Limitations

Documented subset, single thread, bounded default integer enumeration, and a non-empty expected-failure list. A tla-rs pass is not a TLC pass.

## Maturity and maintenance

Crate version in `Cargo.toml`: `tla-checker` `0.24.13`. Repository created 2026-02-04 according to GitHub API reads during research. Active on the clone date. crates.io showed `0.24.12` when fetched during research, behind the clone.

## License

`Cargo.toml`: `MIT OR Apache-2.0`. `LICENSE-MIT` and `LICENSE-APACHE` are present. Compatible with Apache-2.0/MIT distribution, including linking the library, if notices are retained.

## Runtime, platforms, offline

- Native CLI, no JVM.
- `.github/workflows/release.yml` builds `linux-amd64`, `macos-amd64`, `macos-arm64`, and `windows-amd64`. No `linux-arm64` target appears in that workflow. Whether the crate builds on Linux ARM64: **not verified**.
- WASM: `WASM.md` says the core library compiles to WASM, with default limits of 1,000,000 states and depth 100.
- Offline after a local binary: plausible. **not verified** by running.

## Integration options for Potoca

- Subprocess: `tla Spec.tla --config Spec.cfg`, optionally JSON output if the pinned CLI documents it. JSON flag details should be re-read from the pinned `--help` before implementation. Help text was not executed here.
- Library: `src/lib.rs` exports checker modules. Public API stability was not fully mapped.
- WASM/npm package `tla-checker`.
- MCP server `tla-mcp`. The repository `.mcp.json` only launches `tla-mcp`. It was read and not executed.

Use only as an optional subset backend, with TLC as the oracle.

## Evidence

- `README.md`, `Cargo.toml`, `TLA_SUPPORT.md`, `SYNTAX_STATUS.md`, `CONFORMANCE.md`, `ARCHITECTURE.md`, `WASM.md`
- `tests/conformance/tlx/expected_failures.json`
- `.github/workflows/release.yml`
- `LICENSE-MIT`, `LICENSE-APACHE`
