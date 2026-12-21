# Prusti

- Repository cloned: https://github.com/viperproject/prusti-dev
- Looked at: commit `682edd0677366365f2ea07c1c20cd11c5762dcab`, 2026-11-27 12:05:11 +0000
- Research date: 2026-12-21
- Verifier executed: no

## Purpose

Prototype Rust verifier on Viper. It aims to prove absence of bugs and correctness of contracts.

## Input language

Rust. Richer contracts use attributes such as `#[requires]` and `#[ensures]`. External specifications use `#[extern_spec]` in the verifying crate.

## What it can actually check

`docs/user-guide/src/verify/overflow.md` says overflow checks are enabled by default. `prusti-utils/src/config.rs` sets both `check_overflows` and `check_panics` to `true`. `docs/user-guide/src/verify/summary.md` also says "By default, Prusti only checks absence of panics." The config defaults and the overflow chapter agree that overflow checks are on; the summary sentence is narrower.

Unannotated functions can still be checked for the default safety goals. Functional properties need annotations. Omitted specs default to `true`.

## Soundness and guarantees

A successful check is a Viper proof of the goals Prusti generated, relative to Prusti, Viper, and the solver. The user guide describes panic and overflow checks. This note does not treat that as an independently audited soundness theorem.

## Limitations

Prototype. Nightly pin `nightly-2026-08-15`. JVM, Viper jars, and Z3. Concurrency support was not documented in the user-guide pages searched. Relationship between `viperproject/prusti-dev` and `prusti/prusti`: **not verified**.

## Maturity and maintenance

Clone HEAD is 2026-11-27. The user guide still describes a prototype workflow. Maintenance beyond that commit: **not separately measured**.

## License

`LICENSE`: main crates are MPL-2.0, with public-domain tests and some Apache-2.0 OR MIT files. Same subprocess-versus-linking caution as Gobra. Not legal advice.

## Runtime, platforms, offline

`docs/user-guide/src/install.md` says precompiled binaries exist for Windows and macOS, both x64 and arm64, and for Ubuntu. That page does not name the Ubuntu CPU architecture. Linux ARM64: **not verified**. Offline: **not verified**.

## Integration options for Potoca

Later optional Rust backend for panic and overflow checks, as a subprocess. Functional contracts are in-crate attributes, which conflicts with unmodified sources unless Potoca verifies a generated copy.

## Evidence

- `README.md`, `LICENSE`, `rust-toolchain`
- `docs/user-guide/src/verify/summary.md`, `overflow.md`, `panic.md`, `external.md`
- `docs/user-guide/src/install.md`
- `prusti-utils/src/config.rs`
