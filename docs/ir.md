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
- **Copy shared structs and arrays by parts.** A `load` or `store` of shared
  state moves one scalar. Whole values may only be moved between registers
  and locals.
- **Errors have a place, not an identity.** An error value is the id of the
  statement that made it. Do not emit a comparison of two errors unless one
  side is `nil` or a sentinel. `error_wrap` prepends its id to the wrapped
  chain, separated by ` <- `, and `error_is` looks for a sentinel in it.
- **Slices are views of heap arrays.** Loading or storing a slice moves the
  view; elements are reached with `elem` places. Emit `bound` before a slice
  gets longer, so that bounded backends can stop there and say so.
- **Maps are references, and iteration order is a choice.** Each `map_*`
  instruction is one visible access. `map_next` may take any key that was not
  seen; a backend must explore all of them.
- **`now` is a choice too.** It may return any instant that is not before the
  previous one. Emit one `now` per reading, where the code reads.
- **Panics end the program.** Set `defers_effects` on a procedure when the
  source language would still run code with effects after a panic.

- **Evaluation order.** The IR has one order. When the source language leaves
  the order of a read and a call open and the call can change what is read, do
  not translate the statement. When only another client could change it in
  between, list the read in the procedure's `unordered_reads`: the core then
  refuses contracts with several callers.

## Versions

The core accepts every version listed here.

| Version | Change |
|---|---|
| 1 | First version (V0.1) |
| 2 | Optional additions: `call` in spans, `calls`, `defers_effects` and `unordered_reads` in procedures; `string` and `struct` types and values; `path` places and the `path` of `load_local` and `store_local`; the expressions `project`, `struct_lit`, `array_lit`, `error_wrap` and `error_is`; `%w` in the message of an error declaration; the `slice` type, `elem` places, the instructions `make_slice` and `bound`, the expressions `reslice` and `grow_cap`, and the unary operators `len`, `cap`, `is_nil`, `array_id` and `offset`; the `map` and `keys` types and the instructions `make_map`, `map_get`, `map_set`, `map_delete`, `map_len`, `map_range` and `map_next`; the field kind `rw_mutex`, the field flag `atomic`, and the instructions `announce_lock`, `lock_shared`, `unlock_shared` and `atomic`; the field kind `wait_group` and the instructions `group_add` and `group_wait`. A version 1 module means the same under version 2. |
| 3 | Optional additions: the `time` and `duration` types and values, in nanoseconds (an instant counts from 2000-01-01 UTC); the instruction `now`; the operators `time_add`, `time_sub` and `time_ratio`. A version 2 module means the same under version 3, but the Go frontend now emits `duration` where it emitted a 64-bit integer. |
