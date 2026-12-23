# The Rust subset supported by V0.2

Potoca verifies **methods with `&self` or `&mut self` on one struct type**:
the type named in the contract's `target.type`. Everything outside this list
produces an explicit diagnostic with a source location, and the contract
becomes `UNSUPPORTED`. Nothing is silently ignored. `potoca check` lists the
diagnostics without running TLC.

Extraction type-checks a temporary copy of the crate with the pinned nightly
in `frontends/rust/rust-toolchain.toml`. The analysed crate itself builds
with the stable toolchain it already uses. See
[ADR 0015](adr/0015-rust-frontend-extraction.md).

## Supported

| Area | Supported |
|---|---|
| State | Fields of the target struct: signed and unsigned integers of every width, `bool`, fixed-size arrays of integers or booleans, fieldless enums stored as integers, and one `std::sync::Mutex<T>` whose inner struct has the field types above. The mutex is flattened: contracts read the inner fields, not the lock. |
| Methods | `&self` and `&mut self`; parameters of the types above; `()` or `Result<(), E>` where `E` is a fieldless error enum |
| Constants | Fieldless enum variants of enums stored in the state (usable in contracts) |
| Errors | Fieldless error enums; returning `Ok(())` or `Err(E::Variant)` |
| Control flow | `if`/`else`, `match` on fieldless enums and integers, `loop`/`while`, early `return` |
| Arithmetic | `+` and `-` with the profile below; `*` in the release profile (wrapping MIR); `/` and `%` with a division-by-zero panic; `wrapping_add`/`wrapping_sub`/`wrapping_mul`; comparisons; `&&`, `\|\|` |
| Indexing | Array index with a bounds-check panic |
| Concurrency | `mutex.lock().unwrap()` on the modelled mutex field; the guard unlocks on every return and on unwind. Concurrent callers use `model.callers`. |
| Panics | `panic!`, overflow in debug, division by zero, index out of bounds, `unwrap` of a poisoned mutex lock |

## Integer profile

Rust panics on overflow in debug builds and wraps in release builds. Every
Rust verdict records the assumed profile (`debug` by default, or
`rust.profile` / the `[rust] profile` key). Debug extraction keeps the
overflow asserts from MIR. Release extraction compiles with
`overflow-checks=off`, so the same `+` wraps.

`wrapping_*` always wraps. `checked_*` returns `Option`, which this subset
does not model, and is diagnosed. `saturating_*` needs a select operator
that the IR does not have; it is diagnosed rather than approximated.
Debug `*` uses a checked multiply whose overflow flag cannot be recovered
from the IR without a widen operator, so that case is diagnosed.

## Execution during extraction

The analysed repository is untrusted. Extraction type-checks a temporary
copy with the pinned nightly `rustc` (`rustc_public`); it does not invoke
Cargo. Replay and conformance do invoke Cargo, on that copy.

These inputs name a program or a toolchain and are refused unless
`--trust-project-tools` is passed:

- `rust.frontend` in `potoca.toml`;
- `rust-toolchain.toml` or `rust-toolchain` in the crate;
- `.cargo/config.toml` or `.cargo/config` keys `build.rustc-wrapper`,
  `build.rustc-workspace-wrapper`, `build.rustc`, `target.*.runner` and
  `target.*.linker`.

These inputs execute crate code and are refused unless `execution.allow`
or `--exec` is set:

- `build.rs`;
- a crate that declares a proc-macro;
- a non-empty `[dependencies]`, `[dev-dependencies]` or
  `[build-dependencies]` table.

Symbolic links in the crate are refused and are not followed. Replay and
conformance always need execution permission.

### Const evaluation

Type-checking evaluates constants: `const` items, `const fn` calls, array
lengths and similar compile-time expressions. That evaluation runs the
crate's own `const fn` bodies inside `rustc`.

What can happen:

- the `const fn` computes a value, which then appears as a constant in MIR;
- it panics, and `rustc` reports a compile error (`E0080`); extraction then
  fails and no verdict is produced;
- it loops until the frontend timeout.

What cannot happen, on the pinned nightly used here:

- a `const fn` cannot call `std::fs::write` or any other non-`const`
  function: `rustc` rejects the crate (`E0015`);
- it cannot spawn a process, open a network connection, or read the
  environment, because those APIs are not const;
- a marker file written only from a `const fn` is not created: the write
  does not compile, and a runtime `fn` that writes a file is not executed
  by type-checking.

Const evaluation is therefore not a way to run I/O or to start a program.
A crate that panics or loops in const evaluation can still deny a verdict.

## Not supported in V0.2 (explicit diagnostics)

| Construct | Diagnostic |
|---|---|
| Calls to other functions or methods, except the modelled mutex lock/unlock, `wrapping_*`, and fieldless `PartialEq` | `rust.unsupported.construct` |
| `Option`, `checked_*`, `saturating_*`, slices, `Vec`, `String`, maps, nested structs other than the flattened mutex payload | `rust.unsupported.construct`, `rust.unmodelled.field` |
| More than one mutex field | `rust.unmodelled.field` |
| `async`, traits other than the modelled comparisons, closures, macros that remain after type check | `rust.unsupported.construct` |
| `build.rs`, proc-macros, dependencies | refused unless execution is allowed |
| `rust-toolchain.toml`, Cargo `rustc-wrapper` / `runner` / `linker` / `build.rustc` | refused unless `--trust-project-tools` |

A field of an unsupported type is reported, and a method that touches it is
`UNSUPPORTED`.
