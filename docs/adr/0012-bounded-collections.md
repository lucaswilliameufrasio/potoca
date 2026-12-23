# 0012. Slices and maps are references into a bounded heap

Date: 2026-12-21 · Status: Accepted

## Context

Slices alias: `b := a[:1]` shares a's array, and `append` writes into it or
moves to a new one depending on the capacity. Maps are references. Treating
either as a plain value would hide real bugs and invent others. Both are
also unbounded, while explicit-state model checking needs finite states.

## Decision

- **A heap.** A slice value is `(array, offset, length, capacity)`, a map
  value is a reference, and `nil` is a value of its own, different from
  empty. Arrays and map contents live in a heap shared by all callers.
  Models that use neither do not get a heap and stay as they were.
- **Every element access is its own atomic step** (ADR 0006), including each
  one that `append` and `copy` make.
- **`append` follows Go**: in place when the capacity suffices, otherwise into
  a new array. The spec leaves the new capacity open, so the frontend takes it
  from the runtime it is built with and records that as an assumption. `cap`
  itself is a diagnostic, because its value is not specified.
- **Races** on elements are compared by address: array, position and struct
  field. A map is one location whatever the key, as for Go's race detector.
  Collections that a call keeps to itself never race.
- **Bounds are declared**: a contract whose actions can grow a collection
  must set `model.max_len`; without it there is no verdict. A behaviour that
  would exceed it is cut there. If any behaviour was cut, every property is at
  best `BOUNDED_VERIFIED`, with the bound in the message; if none was, the
  bound did not limit the result.
- **Map iteration order is a choice** made at every step of the loop, and all
  choices are explored. Deleted entries are not visited, and entries added
  during the loop may or may not be, as in Go. A visited key that the loop
  deletes and adds back is a new entry. Only the call's own deletions are
  followed, so a loop that unlocks a mutex is a diagnostic.
- **Garbage is dropped** when a call returns and object numbers are reused, so
  states that differ only in unreachable objects are the same state.

## Consequences

- Elements are integers, booleans, strings and structs of those. Collections
  of collections are diagnostics for now.
- A slice returned to the caller is reported by value. That callers do not
  write through it is recorded as an assumption.
- The reference interpreter can meet several allowed outcomes with maps; the
  differential test accepts the implementation if it matches one of them.

## Alternatives considered

- **Values with an ownership check**: smaller states, but code that really
  aliases becomes unsupported, and that code is where the bugs are.
- **Treating `append` as always moving**: hides aliasing bugs.
