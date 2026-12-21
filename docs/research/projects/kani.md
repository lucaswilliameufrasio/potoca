# Kani

- Repository: https://github.com/model-checking/kani
- Looked at: commit `3100197fbb7bec2c3a74ab260a21e9d4cca34fd2`, 2026-12-21 10:57:15 +0000
- Research date: 2026-12-21
- Verifier executed: no

## Purpose

README: bit-precise model checker for Rust. Safety checks cover many kinds of undefined behavior. Correctness checks cover panics, arithmetic overflow, assertions, and experimental function contracts.

## Input language

Rust. Proof harnesses are functions annotated `#[kani::proof]`. Harnesses can be wrapped in `#[cfg(kani)]`, including under `tests/`, so a normal build can ignore them (`docs/src/usage.md`).

## What it can actually check

`docs/src/soundness.md`, enabled by default:

- arithmetic overflow
- division by zero
- pointer dereference validity
- array bounds
- panics
- shift distance
- float-to-integer conversion
- memory leaks

Opt-in unstable checks include valid-value and uninitialized-memory checks.

Kani verifies sequential code. Concurrent programs are outside the supported model; concurrent code is compiled as sequential and warned about (`docs/src/rust-feature-support.md`, `docs/src/soundness.md`).

## Soundness and guarantees

Bounded model checking on CBMC. Loop results are sound only if unwinding assertions succeed. This is a bit-precise check of the harness, not an unbounded proof.

Experimental autoharness (`-Z autoharness`) generates internal harnesses. Docs say Kani does not change source code. Caveats include a single monomorphization, no aliasing between arguments, and bounded generation for some types.

## Limitations

- Needs harnesses, except for the experimental autoharness path.
- Sequential only.
- Nightly toolchain pin.
- Whether a harness can live in a temporary copy of the crate, or in a separate crate, is **not verified** from the docs read.

## Maturity and maintenance

Active. Clone HEAD is 2026-12-21. README cites published use, including industrial cases. Monthly releases track a recent nightly (`docs/src/getting-started.md`).

## License

`LICENSE-MIT` and `LICENSE-APACHE`. Compatible with Apache-2.0/MIT distribution.

## Runtime, platforms, offline

- `rust-toolchain.toml`: `nightly-2026-12-18`, with `llvm-tools`, `rustc-dev`, `rust-src`, `rustfmt`.
- `docs/src/install-guide.md` lists easy installs for `x86_64-unknown-linux-gnu`, `x86_64-apple-darwin`, and `aarch64-apple-darwin`. Other platforms need a source build.
- `.github/workflows/release.yml` builds and tests `aarch64-unknown-linux-gnu` bundles. That is build evidence, not a runtime confirmation.
- `cargo kani setup` downloads the compiler and dependencies into `~/.kani/` by default. A first install is not offline.
- Source builds need CBMC and solvers, including Z3 and cvc5 (`docs/src/build-from-source.md`).

## Integration options for Potoca

- Later Rust backend, subprocess `cargo kani`.
- Keep analyzed library sources unchanged by placing harnesses in `tests/` or a `cfg(kani)` module. That still adds files to the crate under check, or requires a copy. A `.potoca/`-only harness story is **not verified**.
- Do not use Kani for Go, and do not use it as the concurrency checker.

## Evidence

- `README.md`, `LICENSE-MIT`, `LICENSE-APACHE`, `rust-toolchain.toml`
- `docs/src/soundness.md`, `docs/src/usage.md`, `docs/src/install-guide.md`, `docs/src/rust-feature-support.md`
- `docs/src/reference/experimental/autoharness.md`
- `.github/workflows/release.yml`
