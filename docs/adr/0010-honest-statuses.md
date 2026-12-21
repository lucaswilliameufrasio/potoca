# 0010. Status vocabulary, conditional results, vacuity

Date: 2026-12-21 · Status: Accepted

## Context

The most damaging failure of a verification tool is false confidence:
reporting "verified" for something that was not checked. Typical causes are
unsupported constructs dropped in silence, timeouts shown as passes,
properties checked only on a pruned state space, vacuous checks, and
properties that hold only because nothing ever happens.

## Decision

- Nine statuses: `PROVEN`, `MODEL_CHECKED`, `BOUNDED_VERIFIED`,
  `PROPERTY_TESTED`, `VIOLATED`, `INCONCLUSIVE`, `UNSUPPORTED`, `TIMEOUT`,
  `ERROR`. Only the first four are success, and the contract status is the
  most severe one.
- Results distinguish the **model** from the **implementation**
  (`subject`, replay outcome).
- After a violation, remaining properties are checked with the violating
  states pruned, and their message says so. If pruning leaves nothing to
  explore, they are `INCONCLUSIVE`.
- After a data race, passing properties are conditional (ADR 0006).
- Vacuity: per-action witnesses (`ActionEffective`), trivial-invariant
  detection, and mutation testing.
- Every result lists its assumptions (`potoca explain`).

## Consequences

- More statuses and messages to read, in exchange for a "pass" that means
  what it says.
- `PROVEN` is reserved for a deductive backend and is never produced by V0.1.
