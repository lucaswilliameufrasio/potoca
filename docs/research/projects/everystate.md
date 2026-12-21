# everystate

- Repository: https://github.com/mattzcarey/everystate
- Looked at: commit `76d8caab2acd72e00c83fb7c816bf9503b7ae78b`, 2026-12-20 20:13:41 +0000
- Research date: 2026-12-21
- Checker executed: no

## Purpose

README: a TLA+ model checker that reads `.tla` specs and TLC `.cfg` files, checks reachable states, and reports results in TLC's format. No Java needed.

## Input language

TLA+ and TLC configuration files. A PlusCal translator is also claimed.

## What it can actually check

README claims safety and liveness, fairness, symmetry, `VIEW`, `ALIAS`, simulation, parallel workers, trace conformance, and built-in standard and community modules. An invariant violation is documented as exit 12, as with TLC. `-json` output is documented.

These capability claims were not rerun.

## Soundness and guarantees

`CONFORMANCE.md` claims matches against TLC corpora, including exact state counts on a subset of `tlaplus/Examples`. Those numbers are the project's claims. They were not rerun.

README: everystate follows TLC development build `tlaplus/tlaplus@d8fb231` of 6 November 2026, which is newer than the TLC 2.19 release. Where that build and 2.19 differ, everystate follows the newer build, including `SUBSET`/`UNION`/`DOMAIN` precedence.

## Limitations

README limitations recorded during research:

- Fingerprint set stays in memory. SQLite can store states, but fingerprints remain in memory.
- TLC can spill states to disk; everystate does not, so a model that fits in TLC may not fit here.
- No Java module overrides.
- No TLAPS proof checking.
- Prebuilt npm and Homebrew binaries are built without the SQLite feature.

`src/lib.rs` and the README say the Rust library is made for one check per process. A second check in the same process can inherit string-table order, which affects `CHOOSE`.

## Maturity and maintenance

Crate version `0.4.13`. GitHub API during research: created 2026-11-12, active on 2026-12-20. Young.

## License

`LICENSE` is MIT, copyright 2026 Matt Carey. `Cargo.toml` license is MIT. Compatible with Apache-2.0/MIT distribution.

## Runtime, platforms, offline

`.github/workflows/release.yml` builds:

- `x86_64-unknown-linux-musl`
- `aarch64-unknown-linux-musl`
- `x86_64-apple-darwin`
- `aarch64-apple-darwin`
- `x86_64-pc-windows-msvc`

That covers the four Potoca targets as release targets. Execution on those targets: **not verified**.

Offline after a local binary: plausible, because the README says no Java is needed and modules are built in. **not verified**.

## Integration options for Potoca

- Best cloned optional TLA+ backend after TLC, invoked as a subprocess with `-json`.
- Do not link the Rust library into a long-lived Potoca process unless the one-check-per-process limit is respected.
- Pin both TLC and everystate versions. A precedence difference against TLC 2.19 can be version skew.
- Compare verdicts with official TLC before treating everystate as authoritative.

## Evidence

- `README.md`, `LICENSE`, `Cargo.toml`, `CONFORMANCE.md`, `src/lib.rs`
- `.github/workflows/release.yml`
