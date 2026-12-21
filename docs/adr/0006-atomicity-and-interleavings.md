# 0006. One shared access per atomic step; race detection

Date: 2026-12-21 · Status: Accepted

## Context

Go defines no statement-level atomicity. TLC never interleaves inside an
action, so the grain of actions decides which interleavings exist. A grain
that is too coarse hides real bugs (lost updates). One that is too fine
invents behaviours no observer can see. The Go memory model gives racy
programs no sequentially consistent semantics ([risks.md](../research/risks.md)
§1–2).

## Decision

- Every field load, field store, `Lock`, `Unlock` and deferred-unlock run is
  its own atomic step. Local computation is merged into the adjacent step,
  which is sound by Lipton's reduction because local operations are both
  left- and right-movers. Two shared accesses are never merged.
- Concurrency is modelled as `model.callers` goroutines, each calling the
  contract's actions repeatedly.
- With more than one caller, `NoDataRace` reports two callers both about to
  access the same field, at least one writing, with no lock ordering them.
  When it is violated, every passing property is marked as covering
  sequentially consistent interleavings only, and is not reported as
  `MODEL_CHECKED`.
- Arrays are compared per field for races: conservative, possibly
  over-reporting accesses to distinct elements.

## Consequences

- Lost updates and check-then-act races appear as real interleavings, as in
  `examples/tickets/racy`.
- State spaces grow with callers. Two callers are the practical default.
- Weak-memory outcomes of racy code are flagged, not explored.
