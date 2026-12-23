# 0015. Rust frontend extracts MIR through `rustc_public` on a pinned nightly

Date: 2026-12-21 · Status: Accepted

## Context

V0.2 needs a Rust frontend that emits IR protocol v1 from unmodified crates.
`syn` alone cannot see type-checked semantics: overflow checks, drops, trait
calls and MIR places appear only after rustc. The frontend must not force
Potoca's own build, or the analysed crate, onto nightly. ADR numbers 0011–0014
are reserved by the Go-subset front.

The candidates below were run on 2026-12-21 against a temporary copy of
`examples/tickets-rust` (crate `tickets-rust`, edition 2024). The original
`Cargo.toml` and sources were left unchanged.

## Experiments

Host toolchain: `rustc 1.100.1` (stable). Extra toolchains already present:
`nightly-2026-12-02` (`1.102.0-nightly`, 2026-12-01) with `rustc-dev`,
`llvm-tools` and `rust-src`.

### Textual MIR (`--emit=mir`)

`cargo rustc --lib -- --emit=mir=…` on stable 1.100.1 wrote a 2237-line pretty
MIR file for `tickets-rust`. Debug MIR contained `Mutex::lock`, overflow
asserts, `Deref`/`DerefMut` and `drop` of `MutexGuard`. Release MIR dropped the
overflow asserts and used wrapping arithmetic. `wrapping_add`, `checked_add`,
`saturating_add`, division-by-zero asserts and bounds asserts were visible.

Statement spans were absent on stable. They appeared with
`cargo +nightly-2026-12-02 rustc --emit=mir -Z mir-include-spans=on`
(`src/correct/inventory.rs:41:12`). The same spans appeared on stable with
`RUSTC_BOOTSTRAP=1`; that flag is not acceptable for untrusted crates.

`--emit=mir` is a stable rustc flag. The pretty-printer format is not a
stable interface, and field names appear only as indices unless a second
parser recovers them from the source.

### `rustc_driver` / internal MIR

Walking rustc's internal MIR needs the same nightly + `rustc-dev` constraint
as `rustc_public`, with a less stable API. It was not pursued after
`rustc_public` produced structured bodies.

### `rustc_public`

A probe crate (`#![feature(rustc_private)]`, `extern crate rustc_public`)
built with `cargo +nightly-2026-12-02` after `rustc-dev` was installed. The
first run failed because `--sysroot` was omitted and the sysroot path was
taken as an input file. With rustc-style arguments:

```text
rpprobe rustc --sysroot <nightly sysroot> --crate-name tickets_rust \
  --edition=2024 src/lib.rs --crate-type lib --out-dir <tmp>
```

the probe printed `crate=tickets_rust`, 43 bodies, and spans such as
`src/correct/inventory.rs:39:5: 39:62` for `Inventory::reserve`. Dumping that
body showed `Mutex::lock`, `Result::unwrap`, field projections, `CheckedBinaryOp`,
overflow `Assert`s, `Drop` of the guard, and cleanup blocks. `Payment::handle`
showed `Discriminant`, `SwitchInt`, `PartialEq::eq` and checked addition.

Current documentation (fetched the same day):

- [rustc_public nightly docs](https://doc.rust-lang.org/nightly/nightly-rustc/rustc_public/):
  public API for MIR, types and crate items; not on crates.io; subject to
  breaking changes; entry point `run!`.
- [Initial integration](https://rust-lang.github.io/rustc_public/initial.html):
  nightly, `rustc-dev` and `llvm-tools`; pin a nightly.
- [compiler-team#949](https://github.com/rust-lang/compiler-team/issues/949):
  crates.io publication is still a plan, not a release.

`Span::get_filename` and `Span::get_lines` are public. Pretty-printing a body
through `rustc_public::mir::pretty::function_body` is crate-private.

### Charon / LLBC

Prebuilt Charon `nightly-2026.12.13` (linux x86_64) ran `charon cargo` on the
temporary copy. It installed `nightly-2026-11-25` plus `rustc-dev`,
`llvm-tools`, `rust-src` and `miri`, compiled the crate with that nightly, and
wrote a ~1.2 MiB ULLBC JSON file with field names, spans, overflow asserts and
Mutex operations. The analysed `Cargo.toml` hash was unchanged.

Current documentation:

- [Charon usage](https://aeneasverif.github.io/charon/manual/usage.html):
  Charon builds the analysed crate with its own pinned nightly.
- [Installation](https://aeneasverif.github.io/charon/manual/installation.html):
  prebuilt binaries for Linux aarch64/x86_64 and macOS aarch64.
- Charon is Apache-2.0 (`LICENSE.md` on GitHub). The project describes itself
  as beta, with planned breaking changes.
- GitHub releases on 2026-12-21 listed `nightly-2026.12.20` as the latest
  pre-release. The experiment used `nightly-2026.12.13`.

## Comparison

| Criterion | Textual MIR | `rustc_public` | Charon LLBC |
|---|---|---|---|
| Semantic fidelity | Pretty MIR after type check; format unstable | Structured, type-checked MIR with places, asserts, drops | Structured ULLBC, field names, spans |
| Nightly | Spans need nightly or `RUSTC_BOOTSTRAP` | Frontend build needs pinned nightly + `rustc-dev` | Charon pins and may auto-install its own nightly |
| Offline | Yes, with the project's rustc | Yes, once the pinned nightly and components are installed | First run used the network to install a toolchain |
| Stability | Pretty printer changes between releases | API still breaking; pin one nightly | Beta; nightly Charon releases |
| Licence | rustc: MIT OR Apache-2.0 | same | Apache-2.0 |
| Platforms | rustc hosts | rustc nightly hosts | Prebuilt: Linux x86_64/aarch64, macOS aarch64; no macOS x86_64 binary |

## Decision

Extract with `rustc_public` from a separate binary, `potoca-rust-frontend`,
built only with pinned `nightly-2026-12-02`. Potoca's workspace stays on
stable 1.100. The analysed crate is copied to a temporary directory and
compiled by that nightly for extraction; the crate itself does not need
nightly to build or test.

Charon produced the richest dump, but it compiles the analysed crate with
Charon's nightly, may download that toolchain, and has no macOS x86_64
prebuilt binary. Textual MIR keeps extraction on stable only if statement
spans are dropped or `RUSTC_BOOTSTRAP` is used.

`syn` is not used as the source of semantics.

## Consequences

- Users who verify Rust need the pinned nightly and `rustc-dev` available to
  build the frontend. `potoca tools install` is not extended here; a missing
  toolchain is an error, not a silent download (network stays limited to
  `potoca tools install`).
- The frontend is outside the Cargo workspace so `cargo build` of Potoca does
  not require nightly.
- `build.rs` is refused even with `--exec`, because extraction does not
  apply build-script outputs. Proc-macro and dylib crates are refused by
  the driver and again by the frontend. Repository `rustflags` are parsed
  and rebuilt from an allow-list (`--cfg`, `-C overflow-checks`,
  `-C debug-assertions`); any other flag is refused, and no repository
  string is passed to `rustc`. A crate `rust-toolchain` file and Cargo
  configuration that names a compiler, wrapper, runner or linker —
  including `[env] RUSTC_WRAPPER` and `include` — are refused unless
  `--trust-project-tools` is set. Const evaluation inside `rustc` can run
  a `const fn`. The compiler source map refuses files outside the copied
  crate and compile-time reads of non-Rust files (docs/rust-subset.md).
- `==`, `!=`, `Deref`, `DerefMut`, `Drop`, `Default` and `Mutex::lock`
  are modelled only when the impl rustc selected was loaded from the
  sysroot, or is the derive of exactly that trait and those type
  arguments. The analysed crate is never treated as core, alloc or std,
  even when its package has one of those names. A sysroot `PartialEq`
  impl for a reference or an array is followed to the pointee or element
  impl. A default trait method such as `PartialEq::ne` is resolved to
  that same selected impl. The derive check is the compiler's record
  that a builtin derive produced the impl, not a trait or type name.
- The workspace root, and the effective `overflow-checks` and
  `debug-assertions` flags, are the ones Cargo resolves from `Cargo.toml`
  and allow-listed repository rustflags. A repository
  `-C overflow-checks` or `-C debug-assertions` overrides the profile,
  and extraction and the harness use that value. A `-C debug-assertions`
  flag without `-C overflow-checks` is refused. A build target other
  than the host string or a one-element host list is refused, and so are
  Cargo configuration profiles, package profile overrides, `build.profile`
  and the rustflags, profile, compiler, wrapper, linker and runner
  environment variables listed in docs/rust-subset.md.
- Arrays are modelled only when the element type is an integer or a
  boolean. An array of enums is refused: starting every element at 0 is
  not the compiled value when the enum has no zero discriminant.
- Named constants, associated constants and promoted references are
  evaluated by the compiler. The frontend does not recover their values
  from source text.
- The frontend emits IR protocol v2. Version 1 modules remain accepted by
  the core. Rust fields use `atomic: false`; procedures leave
  `unordered_reads` empty, because Rust specifies evaluation order.
- Replay and conformance compile and run the crate in a temporary copy.
  The harness types fields, parameters and results with the compiler's
  declared Rust type, including `usize` and `isize`, which the IR stores
  only as a width.
- Debug `i32` and `i64` division, remainder and negation compare against
  `MIN`. That comparison is folded in TLA+ as ADR 0007 describes. The IR
  keeps the comparison for the interpreter.
- If `rustc_public` breaks on a later nightly, the pin stays until the
  frontend is ported; the ADR is revisited then.
