# Verus

- Repository: https://github.com/verus-lang/verus
- Looked at: commit `462108d3a767b9538586c705bf3e5b523518f6b8`, 2026-12-21 14:32:20 +0000
- Describe context: `release/rolling/0.2026.12.21.5012ae9-1-g462108d`
- Research date: 2026-12-21
- Verifier executed: no

## Purpose

README: Verus checks that executable Rust satisfies developer-written specifications for all possible executions, using solvers rather than runtime checks. It supports a subset of Rust.

## Input language

Rust plus Verus specification and proof syntax, typically inside `verus! { ... }`. An alternate attribute syntax `#[verus_spec]` / `#[verus_verify]` exists to reduce the surface change. Guide docs say Verus examines only code opted into verification.

## What it can actually check

For opted-in code, `verus-guarantees.md` states that a successful verification means memory safety, panic freedom modulo resource exhaustion, and that the code meets its specification. It does not guarantee termination of executable code, performance, or absence of out-of-memory.

`overflow.md`: executable arithmetic on concrete variables is checked not to overflow.

Concurrency is handled through the VerusSync framework, documented separately.

## Soundness and guarantees

SMT-backed deductive verification of the opted-in subset. External specifications (`assume_specification`, `external_trait_specification`, `external_body`) are assumptions and can subvert the guarantee if they are wrong. See `source/docs/guide/src/tcb.md` and the external-specification guide pages.

## Limitations

- Requires spec syntax in the crate under verification.
- Subset of Rust. README: active development, features may be broken or missing.
- Not a checker of unmodified third-party code.

## Maturity and maintenance

Active. Rolling release naming on the clone date. Multi-contributor research and industry use, per the README's publications page. Pre-1.0 in the sense that the README still describes active development.

## License

`LICENSE` is MIT, copyright 2021 The Verus Contributors. Compatible with Apache-2.0/MIT distribution.

## Runtime, platforms, offline

- `rust-toolchain.toml`: channel `1.100.1`, with `rustc-dev` and `llvm-tools`.
- `BUILD.md` asks for Z3 4.16.0 and `VERUS_Z3_PATH`.
- `INSTALL.md` lists prebuilt artifacts for macOS 14 arm, macOS 15 x86_64, Windows 2022 x86_64, and Ubuntu 24.04 x86_64. Linux ARM64 is not in that list. Source build otherwise.
- Offline use after a complete local install: **not verified**.

## Integration options for Potoca

- Later backend for Rust code that Potoca, or the user, is willing to annotate.
- Conflicts with V0.1's zero-change rule unless verification runs on a generated copy. Generating that copy is itself a translation that must preserve semantics.
- Subprocess invocation of the Verus binary. Do not link Verus into Potoca unless the toolchain story is designed separately.

## Evidence

- `README.md`, `LICENSE`, `INSTALL.md`, `BUILD.md`, `rust-toolchain.toml`
- `source/docs/guide/src/verus-guarantees.md`, `overflow.md`, `verus_macro_intro.md`, `exec_attr.md`, `tcb.md`
