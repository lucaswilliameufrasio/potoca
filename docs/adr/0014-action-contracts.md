# 0014. Preconditions and postconditions of actions

Date: 2026-12-21 · Status: Accepted

## Context

Invariants only see the state between calls. They cannot say what a call must
return, how the state after a call relates to the state before it, or that
clients never make some calls. The last one is dangerous: a precondition
removes behaviours, so a wrong one hides defects.

## Decision

An action in a contract can have one `requires` expression and named
`ensures` expressions, in the language of the invariants plus:

- parameters by name. As in Go, a parameter hides a field of the same name;
  `self.name` is always the field;
- in `ensures`, `result` (or `result0`, `result1`, ... with several results)
  and `old(e)`, the value of `e` when the call started. `e` must be an integer,
  boolean, string or error, and cannot use quantifier variables from outside.

**`requires` restricts clients.** Calls that do not satisfy it are not
explored. Every result therefore lists it as an assumption, and adding one is
a weakening in `potoca contracts diff`. With several callers it can only
mention parameters: another call may change the state between a client's check
and its call, so assuming otherwise would hide a real race.

**`ensures` is checked in the step that returns,** with the state of that
moment. With several callers, this includes what other calls did since the
call started. That is literal, never optimistic: a postcondition that ignores
interference fails, with a trace. A call that panics does not return, and is
the business of `NoPanic`. Unlike invariants, postconditions are also checked
after an integer overflow.

In TLA+, the values of `old` are stored in the caller's frame, and the names of
violated postconditions in a variable, `bad`. A property that read the
trace-only variable `last` would be unsound, because TLC does not check
invariants again on states that are equal under the `VIEW`. Models without
these features do not change.

A postcondition can have no value, like `Slots[i] == 0` for an `i` outside the
array. Then it ensures nothing and is violated, with a trace. `&&`, `||` and
`=>` are read from left to right, so `i < N => Free == old(Slots[i])` has a
value for every `i`. A `requires` without a value stops the run with an error.

**Vacuity.** When everything holds, these are INCONCLUSIVE:

- an action whose `requires` no explored call satisfies;
- a postcondition of an action that never returns;
- a postcondition `A => B` whose `A` is never true on return.

An action with postconditions does not need to change state: reading actions
have something to verify now. A postcondition that mentions neither a result
nor the current state is rejected.

**Errors are compared with `nil` or with a package-level error,** in all
contract expressions. The model identifies an error by the statement that made
it (ADR 0013), so comparing two arbitrary errors could call two different ones
equal.

## Consequences

- The contract format stays at version 1: the fields are optional. The one
  thing that was accepted and no longer is, comparing two error fields, could
  give a wrong verdict.
- Postconditions are checked again on the interpreter's outcomes in the
  differential test. A postcondition that TLC accepts and an agreeing run of
  the implementation breaks is reported as an error of Potoca.
