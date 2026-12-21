# z3.rs

- Repository: https://github.com/prove-rs/z3.rs
- Looked at: commit `dac96deb4c51c8ec47008671791f7d82dcd49f40`, 2026-11-23 11:24:27 -0500
- Research date: 2026-12-21
- Crate built: no

## Purpose

Rust bindings for the Z3 SMT solver. Crates: `z3`, `z3-sys`, `z3-src`.

## Input language

SMT terms constructed by the host program. This is not a Go or Rust verifier.

## What it can actually check

Satisfiability of formulas the caller builds. No program semantics are included.

## Soundness and guarantees

The result is Z3's answer for the formula the host built. Binding bugs and solver bugs are outside that statement. No Go or Rust guarantee follows from the bindings alone.

## Limitations

The host must encode the program semantics. Default builds need a system Z3 library. The `gh-release` feature downloads a prebuilt solver.

## Maturity and maintenance

Clone HEAD is 2026-11-23. Crate version recorded in the clone: `z3` 0.25.0. Maintenance beyond that commit: **not separately measured**.

## License

`z3/LICENSE.txt` and `z3-sys/LICENSE.txt` are MIT. `z3/Cargo.toml` license is MIT. Z3 itself is MIT. Compatible with Apache-2.0/MIT distribution.

## Runtime, platforms, offline

- `z3` 0.25.0, `rust-version = "1.88.0"`.
- Default link is a system Z3 library. Minimum Z3 recorded in the README is 4.13.3 from crate version 0.21.0.
- Feature `vendored` builds Z3 from `z3-src`. The README says a vendored build needs no network. This git clone's `z3-src/z3` submodule directory was empty. Whether the published crate tarball contains the sources: crates.io metadata cited in research notes is consistent with that, but the tarball was not unpacked here.
- Feature `gh-release` downloads a prebuilt Z3 and needs the network unless cached. `z3-sys/build.rs` lists linux, macos, and windows, and x86_64 and aarch64.
- CI covers Linux, macOS, and Windows for some link modes.

## Integration options for Potoca

Library dependency only if Potoca later adds its own SMT backend. Prefer `vendored` for offline builds, after confirming the published `z3-src` contents. Not a V0.1 dependency.

## Evidence

- `README.md`, `z3/Cargo.toml`, `z3/LICENSE.txt`, `z3-sys/Cargo.toml`, `z3-sys/build.rs`, `z3-src/README.md`
- https://crates.io/crates/z3
