# The IR protocol

A frontend describes one target type as JSON on standard output. The Rust
types in `crates/potoca-ir` are the definition; this page records the rules
that types cannot express and the version history.

## Rules for frontends

- **Report, never drop.** A construct that cannot be translated exactly makes
  its procedure `supported: false` and adds an `error` diagnostic with a
  location.
- **One operation per shared access.** `load`, `store`, `lock`, `unlock` and
  `run_defers` are visible to other callers. Backends make each its own
  atomic step (ADR 0006), so a frontend must not fold two of them into one.
- **Guard partial operations.** Emit `panic_if` before a division and before
  an indexed access.
- **Registers are per activation.** They are reset when an action starts, not
  when a block is entered again.
- **Inlined calls** are listed in `calls`, with `calls[i].id == i + 1`. A span
  whose `call` is `n` is inside call `n`; `calls[n-1].site.call` is the
  enclosing call, which must have a smaller id. `0`, or no `call`, is the
  procedure itself.
- **Panics end the program.** Set `defers_effects` on a procedure when the
  source language would still run code with effects after a panic.

## Versions

The core accepts every version listed here.

| Version | Change |
|---|---|
| 1 | First version (V0.1) |
| 2 | Optional additions: `call` in spans, `calls` and `defers_effects` in procedures. A version 1 module means the same under version 2. |
