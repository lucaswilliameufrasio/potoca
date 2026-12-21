# Loom

- Repository: https://github.com/tokio-rs/loom
- Looked at: commit `d450c264e138d1661721dd194d2dea1bca0e46cb`, 2026-11-30 21:11:57 +0900
- Nearest tag context: `v0.7.3-1-gd450c26`
- Research date: 2026-12-21
- Tests executed: no

## Purpose

README: a testing tool for concurrent Rust code. It runs a test many times, permuting concurrent executions under the C11 memory model, with state reduction.

## Input language

Rust tests that call `loom::model` and use Loom replacement types for atomics, mutexes, and threads. `src/lib.rs` says interception is not automatic: code that does not use Loom types is invisible to Loom. Tests are typically compiled with `RUSTFLAGS="--cfg loom"`.

## What it can actually check

Assertions and panics inside a deterministic Loom test, across the interleavings Loom explores. Default mode is exhaustive for the instrumented test, with equivalent-execution elimination. `LOOM_MAX_PREEMPTIONS` bounds the search and then the check is no longer exhaustive.

## Soundness and guarantees

The README and crate docs state limitations:

- `SeqCst` accesses are treated as `AcqRel`, which can cause false alarms.
- Not all load-buffering executions allowed by C11 are explored, so a clean Loom run can miss a bug.
- Relaxed reordering inside a thread is not fully modeled.

A passing exhaustive Loom test is not a proof of the full C11 model, and it is not a check of uninstrumented code.

## Limitations

- Requires source changes or a rewritten copy.
- `src/lib.rs` documents `MAX_THREADS` as the modeled thread limit.
- Tests must be deterministic. Randomness and system calls must be mocked.
- State space grows quickly with threads.

## Maturity and maintenance

Crate version `0.7.3`. CHANGELOG dates 0.7.3 as 2026-11-07. `rust-version = "1.73"`. Clone CI runs on `ubuntu-latest` only. Last commit 2026-11-30.

## License

`LICENSE` is an MIT-style permission notice, copyright 2019 Carl Lerche. `Cargo.toml` license field is MIT. Compatible with Apache-2.0/MIT distribution.

## Runtime, platforms, offline

Rust library. macOS and ARM64 support: **not verified** from the clone. Offline as a normal test dependency: plausible.

## Integration options for Potoca

- Not usable on unmodified code.
- A temporary copy could be rewritten to Loom types. That rewrite is a code change relative to the analyzed sources, and every concurrent dependency must be rewritten too.
- Useful later as a concurrency test backend for Rust, with results labeled as tests of the instrumented copy.

## Evidence

- `README.md`, `LICENSE`, `Cargo.toml`, `src/lib.rs`, `src/rt/mod.rs`
- `.github/workflows/ci.yml`
