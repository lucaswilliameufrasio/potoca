# Shuttle

- Repository: https://github.com/awslabs/shuttle
- Looked at: commit `febe206eb565d68d2da764bb11a333d283c5de26`, 2026-12-11 15:25:56 -0800
- Research date: 2026-12-21
- Tests executed: no

## Purpose

Randomized concurrency testing for Rust. It explores sampled schedules rather than every interleaving.

## Input language

Rust tests that use Shuttle synchronization and thread types instead of `std`. The crate docs say those replacements are required, typically behind a feature flag.

## What it can actually check

Failures found on the schedules it runs. A passing run is not a proof. The project describes itself as not sound in that sense.

## Soundness and guarantees

Shuttle samples schedules. The README describes randomized concurrency testing, including probabilistic guarantees of finding bugs under PCT. A passing run is not an exhaustive proof and is not a check of unmodified `std` concurrency.

## Limitations

Requires instrumentation or a rewritten copy. Randomized coverage can miss bugs.

## Maturity and maintenance

Crate `shuttle` version `0.9.12` in `shuttle/Cargo.toml`. Clone HEAD is 2026-12-11. Workflows under `.github/workflows/` use `ubuntu-latest` only.

## License

`LICENSE` is Apache-2.0. `shuttle/Cargo.toml` license is Apache-2.0. Compatible with Apache-2.0/MIT distribution.

## Runtime, platforms, offline

Rust library. CI in the clone is Ubuntu only. macOS and ARM64: **not verified**. Offline as a test dependency after the crate is present: plausible.

## Integration options for Potoca

Temp-copy instrumentation only. Label results as sampled tests, not model-checking verdicts.

## Evidence

- `README.md`, `LICENSE`, `shuttle/Cargo.toml`, `shuttle/src/lib.rs`
- `.github/workflows/tests.yml`
