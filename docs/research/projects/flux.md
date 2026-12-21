# Flux

- Repository: https://github.com/flux-rs/flux
- Looked at: commit `94a22733fc198adc88b5f84855c2846dea4874d6`, 2026-12-17 21:32:09 -0300
- Research date: 2026-12-21
- Checker executed: no

## Purpose

README: "Flux is a refinement type checker for Rust." Users add refined signatures, and the checker discharges the resulting constraints with a solver.

## Input language

Rust plus refinement attributes. The package must enable Flux. The install guide says enabling Flux will likely produce refinement errors that need annotations. Extern specs exist for external crates (`book/src/tutorial/07-externs.md`).

## What it can actually check

Refinements the user writes. Overflow and panic checks are optional and off by default:

- `book/src/reference/manifest.md`: `check-overflow` default is `none`; `no-panic` default is `false`.
- `crates/flux-config/src/flags.rs`: `check_overflow` default value `"none"` (lines 127–132). The same comment says that when the mode is `none`, Flux still checks underflow on unsigned integer subtraction. `no_panic` defaults to `false` (lines 220–226 and 297).

A crate with Flux enabled and no refinements is not documented as a useful automatic verifier.

## Soundness and guarantees

A successful Flux check is a refinement check of the annotated program, relative to the solver and Flux itself. No independent soundness theorem was read in this pass. Overflow and panic absence are not part of the default check.

## Limitations

Needs annotations and a Flux-enabled crate. Nightly toolchain pin in `rust-toolchain.toml`: `nightly-2026-11-23`. Default overflow mode does not prove that signed arithmetic stays in range.

## Maturity and maintenance

Clone HEAD is 2026-12-17. CI workflow `.github/workflows/ci.yml` runs on `ubuntu-latest`, `ubuntu-24.04-arm`, `macos-latest`, and `windows-latest`. Release cadence claimed by the install guide: a release for every commit to `main`, kept as `nightly-yyyy-mm-dd` for 30 days. That claim was not rerun.

## License

Root `LICENSE` is the MIT permission notice, without a leading "MIT License" title and without a copyright line in the file read. No `license` field was found in the Cargo.toml files searched. Compatible with Apache-2.0/MIT distribution if this file is the project license and the notice is retained. SPDX confirmation beyond the file text: **not separately recorded**.

## Runtime, platforms, offline

- Nightly Rust, liquid-fixpoint, and Z3. CI installs Z3 4.15.3.
- `book/src/guide/install.md`: prebuilt releases for x86_64 Linux, aarch64 macOS, and x86_64 Windows. Other platforms build from source. Linux ARM64 and macOS x86_64 prebuilts are not in that list. CI does run `ubuntu-24.04-arm`, which is build evidence, not a published prebuilt.
- The documented install uses `curl | sh` or `irm | iex`. Those commands were not run.
- Offline first install: **not verified**. The install guide says `--bundle-solvers` downloads liquid-fixpoint and Z3 when prebuilt binaries exist.

## Integration options for Potoca

Later optional backend. Conflicts with unmodified sources unless refinements are injected into a copy. Invoke as a subprocess after a local install. Do not treat a default Flux run as an overflow or panic check.

## Evidence

- `README.md`, `LICENSE`, `rust-toolchain.toml`
- `book/src/guide/install.md`
- `book/src/reference/manifest.md`
- `book/src/tutorial/07-externs.md`
- `crates/flux-config/src/flags.rs`
- `.github/workflows/ci.yml`
