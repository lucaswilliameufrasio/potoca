# Turmoil

- Repository: https://github.com/tokio-rs/turmoil
- Looked at: commit `5388c6a008a2950c87f1e4f0339f5038236b9a1e`, 2026-12-07 11:27:43 -0800
- Research date: 2026-12-21
- Tests executed: no

## Purpose

Deterministic simulation of multiple hosts in one thread, with a simulated network and optional filesystem faults.

## Input language

Rust hosts written against Turmoil's simulated networking types, typically mirroring Tokio.

## What it can actually check

Behaviors observed in a simulated run, including injected partitions, drops, and crashes. A seed can replay a run. This is not exhaustive model checking.

## Soundness and guarantees

A seeded run is reproducible. It explores the simulated schedule and the injected faults of that run. It is not exhaustive model checking and not a proof of the production network stack.

## Limitations

Requires simulated I/O types. Unmodified production networking code is not what Turmoil schedules.

## Maturity and maintenance

Crate `turmoil` version `0.7.2` in `crates/turmoil/Cargo.toml`. Clone HEAD is 2026-12-07. `.github/workflows/rust.yml` uses `ubuntu-latest`.

## License

`LICENSE` is an MIT-style notice, copyright 2022 Carl Lerche. `crates/turmoil/Cargo.toml` license is MIT. Compatible with Apache-2.0/MIT distribution.

## Runtime, platforms, offline

Rust and Tokio. CI in the clone is Ubuntu only. macOS and ARM64: **not verified**. Offline as a test dependency after the crates are present: plausible.

## Integration options for Potoca

Only for systems already written, or rewritten, against the simulated interfaces. Not a V0.1 backend.

## Evidence

- `README.md`, `LICENSE`
- `crates/turmoil/Cargo.toml`, `crates/turmoil/src/lib.rs`
- `crates/turmoil-net/README.md`
- `.github/workflows/rust.yml`
