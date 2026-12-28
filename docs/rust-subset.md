# The Rust subset Potoca supports

Potoca verifies **methods with `&self` or `&mut self` on one struct type**:
the type named in the contract's `target.type`. Everything outside this list
produces an explicit diagnostic with a source location. A method that uses an
unsupported construct becomes `UNSUPPORTED`. A field of an unsupported type is
reported, and a method that touches it is `UNSUPPORTED`. Nothing is silently
ignored. `potoca check` lists the diagnostics without running TLC.

Extraction type-checks a temporary copy of the crate with the pinned nightly
in `frontends/rust/rust-toolchain.toml`. The analysed crate itself builds
with the stable toolchain it already uses. See
[ADR 0015](adr/0015-rust-frontend-extraction.md).

## Supported

| Area | Supported |
|---|---|
| State | Fields of the target struct: signed and unsigned integers of every width, `bool`, fixed-size arrays of integers or booleans, fieldless enums stored as integers, and one `std::sync::Mutex<T>` whose payload is a struct with the field types above. A union or enum payload is refused. The mutex is flattened: contracts read the inner fields, not the lock. |
| Methods | `&self` and `&mut self`; parameters of the types above; `()` or `Result<(), E>` where `E` is a fieldless error enum |
| Constants | Fieldless enum variants of enums stored in the state (usable in contracts when the bare variant name belongs to only one of those enums); named integer `const` items |
| Errors | Fieldless error enums; returning `Ok(())` or `Err(E::Variant)` |
| Control flow | `if`/`else`, `match` on fieldless enums, integers and a local `Result<(), E>` without guards, `loop`/`while`, early `return`; `for` over `a..b` and `a..=b` of integers, with `break` and `continue`; `if let`, `let … else` and `while let` on the values below; assignment to a `mut` parameter |
| Arithmetic | `+`, `-` and `*` with the profile below; `/` and `%` with a division-by-zero panic; `wrapping_add`/`wrapping_sub`/`wrapping_mul`; comparisons; `&&`, `\|\|`; integer `!x`; `bool as` integer |
| Bounded arithmetic | `checked_add`/`checked_sub`/`checked_mul` and `saturating_add`/`saturating_sub`/`saturating_mul`, up to 64 bits |
| `Option` and `Result` inside a method | `Option<T>` and `Result<T, E>` in local variables, where `T` is an integer, a `bool` or a fieldless enum and `E` a fieldless enum: `match`, `is_some`, `is_none`, `is_ok`, `is_err`, `unwrap`, `expect` with a constant message, `unwrap_or`, `ok_or`, and `?` when the function returns the same error type |
| Casts | Integer-to-integer `as`; `bool as` integer (false is 0, true is 1) |
| Arrays and tuples | Array literals and repeats assigned to a modelled array field; tuple locals and tuple assignment such as `(self.n, self.m) = (self.m, self.n)` |
| Indexing | Array index with a bounds-check panic; `len()` of a fixed-size array |
| Concurrency | `mutex.lock().unwrap()` on the modelled mutex field; the owned guard unlocks on return and on `drop(guard)`. A panic stops the model, as an unrecovered panic does, and unwind cleanup is not a later step. Dropping a reference to the guard does not unlock. Concurrent callers use `model.callers`. |
| Panics | `panic!`, `assert!`, `unreachable!` and `debug_assert!` with a constant message; overflow in debug; division by zero; index out of bounds; `unwrap` of a poisoned mutex lock |

## Integer profile

Rust panics on overflow when overflow checks are on and wraps when they are
off. Cargo's defaults are checks on for the `dev` profile used by `debug`
and off for `release`, and a profile table can override either. The debug
model follows `[profile.dev]`, not `[profile.test]`. A workspace member
uses the workspace root profile; a crate that declares its own
`[workspace]` is its own root. The workspace root is the one
`cargo metadata --offline --no-deps` reports, so a package excluded from a
parent workspace keeps its own profile. Profiles are read from `Cargo.toml`
only. Every Rust verdict records the profile and the `overflow-checks` and
`debug-assertions` flags that Cargo resolved, including a repository
`-C overflow-checks` or `-C debug-assertions`. Extraction and the harness
use that same value. A repository `-C debug-assertions` is accepted only
when `-C overflow-checks` is in the same rustflags: Cargo otherwise lets
overflow checks follow debug assertions, and Potoca does not model that
coupling.

Cargo settings that change the compiled crate and that Potoca does not
model are refused. The diagnostic names the setting and the file or
environment variable it came from. The list follows the Cargo
configuration and environment reference for 1.100.1, plus `build.profile`
and `CARGO_BUILD_PROFILE`, which Cargo 1.102 honours:

- `[build] target`, unless it is the host triple as a string or as a
  one-element list, and `CARGO_BUILD_TARGET` when it is set and is not the
  host;
- any `[profile]` table in `.cargo/config.toml`, `.cargo/config`, an
  included configuration file, or `$CARGO_HOME`;
- `[profile.<name>.package.<name>]` in `Cargo.toml`;
- `[build] profile` and `CARGO_BUILD_PROFILE`;
- `RUSTFLAGS`, `CARGO_ENCODED_RUSTFLAGS`, `CARGO_BUILD_RUSTFLAGS`,
  `CARGO_TARGET_<triple>_RUSTFLAGS` and `CARGO_PROFILE_*`, when set and
  not empty;
- `RUSTC`, `RUSTC_WRAPPER`, `RUSTC_WORKSPACE_WRAPPER`,
  `CARGO_BUILD_RUSTC`, `CARGO_BUILD_RUSTC_WRAPPER`,
  `CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER`, `CARGO_TARGET_<triple>_LINKER`
  and `CARGO_TARGET_<triple>_RUNNER`, when set and not empty.

These Cargo settings do not change the compiled crate Potoca extracts, and
they are not refused for that reason: `build.jobs`, `build.warnings`,
`build.target-dir`, `build.build-dir`, `build.incremental`,
`build.dep-info-basedir`, `build.rustdoc`, `build.rustdocflags`,
`build.pipelining`, `alias`, `doc`, `env` (a crate that reads the
environment with `env!` is already refused), `future-incompat-report`,
`cache`, `cargo-new`, `http`, `install`, `net`, `registries`, `registry`,
`resolver`, `source`, `patch`, `paths`, `term`, `target.*.rustdocflags`
and the matching environment variables. The same compiler, wrapper, runner
and linker names in a Cargo configuration file (`build.rustc`,
`build.rustc-wrapper`, `build.rustc-workspace-wrapper`, `target.*.runner`
and `target.*.linker`) and `include` stay refused unless
`--trust-project-tools` is set. Repository `rustflags` stay on the
allow-list below. `[profile]` keys in `Cargo.toml` other than
`overflow-checks` and `debug-assertions` do not change those two flags;
`panic`, optimisation and debug-info settings are not modelled, and an
unrecovered panic still stops the model.

`wrapping_*` always wraps, in both profiles, and is not reported as
`NoOverflow`. The programmer asked for wrapping.

Plain `+`, `-` and `*` follow the resolved overflow checks. When the checks
are on they panic on overflow, and that panic is `NoPanic`, including an
unsigned subtraction whose mathematical result is negative. When the checks
are off they wrap in the model, and that overflow is a `NoOverflow`
violation: a property named `NoOverflow` cannot hold when an overflow
happens. Only explicit `wrapping_*` is exempt.
A wrapped `u32` or `u64` value above TLC's 32-bit integers is
`INCONCLUSIVE`, never a wrong verdict.

`checked_*` and `saturating_*` compute the exact result in 64 bits and
branch on whether it fits. They are never a `NoOverflow` violation, for the
same reason. For 64-bit types the only result out of range that the checker
can reach is an unsigned one below zero: any other involves numbers that TLC
cannot hold, and the run stops as `INCONCLUSIVE`. 128-bit integers are
refused.

Debug `*` is checked against the exact mathematical product. For widths of
32 bits or fewer, both operands are widened to 64 bits, multiplied, and
compared with the original type's range. For 64-bit types, every operand
TLC can represent fits in 32 bits, so the product fits in 64 bits and
cannot overflow in any state the checker explores. 128-bit debug multiply
stays diagnosed: the IR multiply wraps, and a 128-bit product does not fit
in the integers TLC uses.

Debug negation and division of `i32` or `i64` compare against that type's
`MIN`. TLC holds every Java `int`, from -2147483648 to 2147483647, but TLA+
cannot write -2147483648. The generator therefore writes `x == i32::MIN` as
`x < -2147483647` and `x != i32::MIN` as `x >= -2147483647`. That rewrite is
exact: TLC holds -2147483648, and it is the only held integer below
-2147483647. `i64::MIN` is outside every integer TLC can hold, so
`x == i64::MIN` is written false and `x != i64::MIN` is written true, and
`x` is still evaluated. A value that leaves TLC's range still stops the run
as `INCONCLUSIVE`; the rewrite does not wrap it. The same constant used as a
stored or returned value stays `INCONCLUSIVE`, because that use is not a
comparison. The IR keeps the original comparison, so the interpreter and
conformance still see `MIN`. `i8` and `i16` minima fit and are checked as
written.

Replay compiles a harness against the analysed crate. The harness uses the
declared Rust type of every state field, array element, parameter and
result, including `usize` and `isize`. Those spellings come from the
compiler, not from the IR width.

Integer `!x` is `-1 - x` for a signed type and `MAX - x` for an unsigned
type. `bool as` an integer is 0 or 1.

## Execution during extraction

The analysed repository is untrusted. Extraction type-checks a temporary
copy with the pinned nightly `rustc` (`rustc_public`); it does not invoke
Cargo. Replay and conformance do invoke Cargo, on that copy.

These inputs name a program or a toolchain and are refused unless
`--trust-project-tools` is passed:

- `rust.frontend` in `potoca.toml`;
- `rust-toolchain.toml` or `rust-toolchain` in the crate;
- `.cargo/config.toml` or `.cargo/config` in the crate or a parent directory,
  for the keys `build.rustc-wrapper`, `build.rustc-workspace-wrapper`,
  `build.rustc`, `target.*.runner` and `target.*.linker`;
- `[env] RUSTC_WRAPPER` or `RUSTC_WORKSPACE_WRAPPER`;
- `include`, which can pull in another Cargo configuration.

Repository `rustflags`, including flags under `[target.<triple>]` and
`[target.'cfg(unix)']`, flags in the legacy `.cargo/config`, flags from
`$CARGO_HOME`, and flags from a trusted `include`, are parsed
and rebuilt. Included files contribute flags before the file that names
them, and `$CARGO_HOME` contributes flags before the directory hierarchy. Only `--cfg <name>[="value"]`, `-C overflow-checks=…` and
`-C debug-assertions=…` are accepted, in their separate and joined
spellings. Any other flag is refused, including with `--exec` and
`--trust-project-tools`. Potoca never passes a repository string through to
`rustc`. A matching target table replaces `[build] rustflags`, as Cargo
does. A `cfg(…)` expression other than `unix` or `windows` is refused.
The effective `overflow-checks` and `debug-assertions` values are the ones
Cargo uses: the `Cargo.toml` profile first, then the last matching
repository flag. A `-C debug-assertions` flag without `-C overflow-checks`
is refused.

These inputs are refused:

- `build.rs`, or a `package.build = "…"` path, even with `--exec`, until
  build-script outputs are applied;
- a crate that declares a proc-macro or a dylib crate type;
- a non-empty `[dependencies]`, `[dev-dependencies]` or
  `[build-dependencies]` table, including the same tables under
  `[target.'cfg(…)'.…]`, unless `--exec` is set.

Extraction itself does not invoke Cargo, so these inputs do not run a
program during type-check. Replay and conformance do invoke Cargo, on a
temporary copy. They are refused so that later Cargo invocation cannot
run them without permission.

Symbolic links in the crate are refused and are not followed. Replay and
conformance always need execution permission.

### Const evaluation

Type-checking evaluates constants: `const` items, associated constants,
promoted references such as `&Shade::B`, `const fn` calls, array lengths
and similar compile-time expressions. Potoca reads the value from that
compiler evaluation. It does not recover a constant from source text.
That evaluation runs the crate's own `const fn` bodies inside `rustc`.

What can happen:

- the `const fn` computes a value, which then appears as a constant in MIR;
- it panics, and `rustc` reports a compile error (`E0080`); extraction then
  fails and no verdict is produced;
- it loops until the frontend timeout.

What cannot happen, on the pinned nightly used here:

- a `const fn` cannot call `std::fs::write` or any other non-`const`
  function: `rustc` rejects the crate (`E0015`);
- it cannot spawn a process or open a network connection;
- a marker file written only from a `const fn` is not created: the write
  does not compile, and a runtime `fn` that writes a file is not executed
  by type-checking.

`env!`, `option_env!`, `include!`, `include_str!` and `include_bytes!` are
refused. After type-check, Potoca reads the compiler source map and the
environment dependencies. A file outside the copied crate is refused, and
so is a non-Rust file the compiler read. The cache key hashes the final
`rustc` command line and every crate source the compiler reported, with
length prefixes.

Replay builds the state with `Default` and then writes every modelled field.
The target type, and the mutex payload when there is one, must implement
`Default`. Replay itself needs `--exec`.

The model does not start from `Default::default()`. Fields missing from
`initial` start at zero, except an enum field whose `Default` body is a
single constant: that field starts at that constant. A `Default` body with
control flow is not evaluated and is not read as its first value; the
contract must give `initial`. If the state type or the mutex payload has a
`Default` that is not the zero value and the contract omits a field, Potoca
warns and names the omitted fields. An enum field whose discriminants do not
include 0 needs an explicit `initial` value. `initial` accepts the
discriminant or the variant name (`Blue`, or `Hue::Blue` when the bare name
belongs to more than one enum). Two state enums with the same short name are
refused.

Const evaluation is therefore not a way to start a program. A crate that
panics or loops in const evaluation can still deny a verdict.

## Not supported (explicit diagnostics)

| Construct | Diagnostic |
|---|---|
| Calls to other functions or methods, except the modelled mutex lock/unlock, `wrapping_*`, `drop` of a modelled guard, the `Option`, `Result` and range operations above, and `PartialEq` only when that impl is derived | `rust.unsupported.construct` |
| Hand-written `PartialEq`, a user `Drop` on the state type, the mutex payload, a local, or `mem::drop`, and `Clone`, `Deref` or `Ord` impls other than the modelled standard ones | `rust.unsupported.construct` |
| `Mutex` payload that is a union or an enum | `rust.unmodelled.field` |
| A reference assigned on more than one path | `rust.unsupported.construct` |
| The same error variant name declared by two error enums | `rust.unsupported.construct` |
| `match` with a guard, range patterns, labelled loops, `loop` that yields a value, `for` over anything but an integer range (also `.rev()`, `.step_by()` and arrays), bitwise `&` `\|` `^` `<<`, `min`/`max`/`abs` | `rust.unsupported.construct` |
| Whole local-array indexing, references other than the modelled receiver and mutex guard | `rust.unsupported.construct` |
| `Option` and `Result<T, E>` as a field, a parameter or a return type, other methods on them (`map`, `take`, `as_mut`, …), a change through a reference to one, `?` that converts the error with `From`, slices, `Vec`, `String`, maps, nested structs other than the flattened mutex payload | `rust.unsupported.construct`, `rust.unmodelled.field` |
| Arrays whose elements are not integers or booleans, including arrays of enums | `rust.unmodelled.field`, `rust.unsupported.construct` |
| More than one mutex field | `rust.unmodelled.field` |
| `async`, traits other than the modelled comparisons, closures, macros that remain after type check | `rust.unsupported.construct` |
| `build.rs` and `package.build` | refused, including with `--exec` |
| proc-macro and dylib crate types | refused |
| dependencies | refused unless `--exec` is passed |
| repository `rustflags` other than rebuilt `--cfg`, overflow-checks and debug-assertions | refused |
| `-C debug-assertions` without `-C overflow-checks` | refused |
| `[build] target` other than the host string or a one-element host list, `[profile]` in a Cargo configuration file, `[build] profile`, `Cargo.toml` `profile.*.package`, and the environment variables listed above | refused |
| `include!`, `include_str!`, `include_bytes!`, `env!`, `option_env!` | refused |
| A bare enum variant name declared by two state enums | `rust.ambiguous.constant` |
| An omitted `initial` for an enum field whose discriminants do not include 0, or whose `Default` is not a single constant | contract error: `initial` is required |
| An `initial` discriminant that the enum does not declare | contract error |
| `rust-toolchain.toml`, Cargo `rustc-wrapper` / `runner` / `linker` / `build.rustc` / `[env] RUSTC_WRAPPER` / `include` | refused unless `--trust-project-tools` |

A field of an unsupported type is reported, and a method that touches it is
`UNSUPPORTED`.
