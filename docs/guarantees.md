# What a Potoca verdict guarantees

A formal tool is only useful if you know exactly what it claims. This page
is the contract between Potoca and you.

## The chain of reasoning

A verdict is about three things in sequence:

1. **The source** the contract targets: Go type-checked by `go/packages`, or
   Rust type-checked by the pinned nightly `rustc` used only by the Rust
   frontend. The analysed crate does not need that nightly to build.
2. **The extracted model**: Potoca's IR, translated to TLA+. Extraction is
   meant to be exact for the supported subset
   ([Go](go-subset.md), [Rust](rust-subset.md)). Anything outside it is
   reported, never approximated in silence.
3. **The contract**: which methods can be called, with which arguments, by
   how many concurrent callers, from which initial state, and which
   properties must hold.

`MODEL_CHECKED` means that TLC visited **every reachable state** of the model
under the contract's assumptions and found no violation. It is not a proof
about arguments outside the declared domains, about more callers than
declared, or about code that is not in the model.

## Statuses

| Status | Meaning | Exit code |
|---|---|---|
| `PROVEN` | Holds for all inputs, no bound. *Not produced yet* (needs a deductive backend). | 0 |
| `MODEL_CHECKED` | Exhaustive over the finite model the contract defines. | 0 |
| `BOUNDED_VERIFIED` | Exhaustive up to a bound on the number of calls (`model.max_calls`, or a bound Potoca added after a violation, which the message states) or on the length of slices and maps (`model.max_len`, when some behaviour needed a longer one), or on the readings of the clock (`model.clock`). Also what holds in every sequentially consistent interleaving, when the code has a data race or the contract turned that check off. | 0 |
| `PROPERTY_TESTED` | Held on sampled executions (for example the `Conformance` differential test). Evidence, not proof. | 0 |
| `VIOLATED` | A counterexample exists. Potoca says whether it is on the model only or **confirmed on the implementation** by replay. | 1 |
| `INCONCLUSIVE` | No verdict: the model hit something it cannot represent faithfully (a TLC integer overflow, a value outside the type), or a check was vacuous. | 2 |
| `UNSUPPORTED` | The code uses constructs outside the supported subset. Nothing was checked. | 2 |
| `TIMEOUT` | TLC did not finish in time. Nothing is claimed. | 2 |
| `ERROR` | A tool failed. Nothing is claimed. | 4 |

A contract's status is the worst status among its properties. A passing
`Conformance` test never downgrades an exhaustive verdict, but a failing one
counts.

`INCONCLUSIVE`, `UNSUPPORTED` and `TIMEOUT` are never shown as success.

## Conditional verdicts

Three situations make a passing verdict conditional, and Potoca says so in the
property's message:

- **After a violation.** Once a property is violated, Potoca re-runs TLC for
  the remaining properties and stops exploring past states that violate the
  first one (`CONSTRAINT`). Without that, buggy code often grows the state
  space forever. Remaining properties are then "checked on every behaviour up
  to the point where it first violates X". For concurrent models, those
  re-runs are also bounded in calls, and the bound is stated.
- **After a data race.** A program with a data race has no
  sequentially consistent semantics. Potoca explores sequentially consistent
  interleavings only. So when `NoDataRace` is violated, every other passing
  property is marked as covering those interleavings only, and its status is
  `BOUNDED_VERIFIED`, never `MODEL_CHECKED`.
- **Without the race check.** With several callers and
  `checks.no_data_race: false`, Potoca does not know whether the code has a
  data race. Passing properties are `BOUNDED_VERIFIED` for the same reason,
  and an assumption says that data races were not checked. With one caller,
  calls do not overlap and nothing changes.

## Execution model

- Each **caller** is a goroutine that repeatedly calls one of the contract's
  actions with arguments drawn from the declared domains, waits for it to
  return, and calls again. With `callers: 1` calls never overlap.
- Inside a call, every read of a field, write to a field, `Lock` and `Unlock`
  is its own atomic step. Purely local computation is merged into the
  adjacent step. This is sound because local operations commute with other
  goroutines' steps (Lipton's reduction). Potoca never merges two shared
  accesses into one step.
- A **call** to another function is not a step: the callee's reads, writes and
  lock operations are steps of the caller, so other goroutines can run
  between them. Counterexamples show the call stack of every step.
- `defer`red calls run, in reverse order, when the function that registered
  them returns.
- A **panic** stops the program, as an unrecovered panic does: no caller takes
  another step, and calls that were deferred do not run in the model.
  `NoPanic` reports it. `recover` is not supported.
- For Rust, the assumed profile and the Cargo `overflow-checks` flag are
  part of the verdict. When overflow checks are on, plain `+`, `-` and `*`
  panic on overflow; that panic is `NoPanic`, and the overflow is also
  `NoOverflow`. When overflow checks are off, those operators wrap, and
  that overflow is a `NoOverflow` violation: a property named `NoOverflow`
  cannot hold when an overflow happens. Only explicit `wrapping_*` is
  exempt. A wrapped unsigned value that TLC cannot represent is
  `INCONCLUSIVE`. `wrapping_*` always wraps and is not reported as
  `NoOverflow`. Division by zero and out-of-range indexes panic either way.
  See [rust-subset.md](rust-subset.md).
- Integer arithmetic follows Go: types of 16 bits or fewer wrap exactly.
  32- and 64-bit values are represented exactly as long as they fit TLC's
  32-bit integers. If a computation leaves that range, TLC stops with an
  overflow and the result is `INCONCLUSIVE`, never a wrong verdict. Unsigned
  results that would go negative are flagged as overflow (`NoOverflow`) and
  clamped, or reported as unrepresentable when `no_overflow` is disabled.
  Division truncates toward zero, `%` takes the dividend's sign, and division
  by zero panics.
- **Clocks**: a parameter marked `clock: <name>` never decreases between
  calls. That is how "the payment started before the 10-minute expiry" is
  expressed.

## When invariants are checked

Contract invariants are checked in **quiescent, healthy states**: no call is
in progress and nothing has panicked. Mid-call states legitimately break
invariants (between `Available -= n` and `Reserved += n`). The built-in
properties (`NoPanic`, `NoOverflow`, `NoDeadlock`, `NoLockLeak`,
`NoDataRace`) are checked in every state.

## Replay: model versus implementation

A counterexample is first found on the model. When you ask for it
(`potoca verify --exec` or `potoca reproduce`), Potoca generates
a temporary test (a Go overlay, or a copy of the Rust crate) that makes the
same calls on the real type. The analysed tree is never written. It compares the state after every call and
evaluates the violated property on the real state:

- **Confirmed**: the real code reaches the same states and the property is
  false. The bug is real.
- **Diverged**: the real code behaves differently from the model. That is a
  Potoca extraction bug; please report it. `potoca reproduce` exits with 4.
- **Not replayable**: the trace needs a specific interleaving of concurrent
  calls, or concerns something a test cannot observe (overflow, which Go
  wraps silently; mutex state).

Postconditions (`ensures`) are checked in the step that returns, whatever
other calls are doing, and also after an integer overflow. Preconditions
(`requires`) are assumptions: calls that break them are not explored
([ADR 0014](adr/0014-action-contracts.md)).

## Vacuity

A verification that checks nothing looks the same as one that passes. Potoca
looks for:

- **Actions that can never change state** in the explored model:
  `ActionEffective(<action>)` is `INCONCLUSIVE`. Usually the domain is wrong
  (for example `Expire` can only be called with quantities no reservation
  ever has).
- **Unused conditions:** an action whose `requires` no call satisfies, a
  postcondition of an action that never returns, or a postcondition `A => B`
  whose `A` is never true, makes the contract `INCONCLUSIVE`. An action with
  postconditions does not have to change state.
- **Trivial invariants** that are true for every value of their fields,
  reported as a warning.
- **Unreachable code** inside actions shows up in the mutation score:
  mutants in dead code survive.

## Differential and mutation testing

- `--conformance` runs random call sequences through Potoca's IR interpreter
  and through the compiled Go code, and compares results and states
  (`PROPERTY_TESTED`). It tests the extractor, not your code.
- `potoca mutate` injects small bugs (swapped operators, deleted writes,
  disabled branches) through overlays and checks that verification catches
  them. Surviving mutants point to properties you did not write, domains too
  narrow to exercise the code, or redundant code.

## What Potoca does not claim

- Nothing about constructs outside the [supported subset](go-subset.md).
  They make the contract `UNSUPPORTED`.
- Nothing about argument values, initial states or caller counts outside the
  contract.
- Nothing about weak-memory behaviours of racy code beyond flagging the race.
- Nothing about liveness or termination (Potoca checks safety only, apart from
  deadlock).
- TLC's state fingerprints are 64-bit hashes. A collision could in principle
  hide a state. TLC reports the estimated probability, and Potoca records it
  in the result's notes.
- The Go toolchain, TLC and the JVM are trusted.

Every result lists its assumptions: `potoca explain <id>`.
