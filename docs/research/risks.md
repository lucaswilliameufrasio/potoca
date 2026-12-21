# Potoca V0.1 semantic risks

Research date: 2026-12-21. Scope: the hypothesis that Go code can be translated to a typed IR, then to TLA+, then checked by official TLC, while preserving the Go behaviors that the checked properties depend on.

Evidence:

- Go specification, language version go1.27, fetched 2026-12-21: https://go.dev/ref/spec
- Go memory model, version of 2022-06-06: https://go.dev/ref/mem
- TLC clone `tlaplus/tlaplus` at `7c00e6c4f31e587b17fdd8a9a619ddd150d2bd6e` (`v1.8.0`)
- Translator and verifier clones used only as contrast: tla-ts `e5a55b38`, PGo `401674a6`, Gobra `baa53cce`, Kani `3100197f`

No checker was executed. Potoca's own source was not read. Items without a located source are marked **not verified**.

## Ranked risks

1. Interleavings of racy programs. Go's sequentially consistent story applies to race-free programs. TLC explores every enabled action. A sequentially consistent model of a racy Go program is not Go's semantics.
2. Atomicity grain. Go does not define a statement, call, channel operation, or mutex critical section as one TLA+ action. Collapsing or splitting steps changes which interleavings exist.
3. Fixed-size integers versus TLC. TLC stores integers in a Java `int`. Go `uint32`, `int64`, and `uint64` values do not fit in that range.
4. Overflow. Go wraparound is defined. TLA+ arithmetic is mathematical. TLC overflow is an evaluation error.
5. Panics. A Go panic runs defers and may be recovered. A TLC evaluation error stops the checker.
6. Early returns. A return sets results and then runs defers, which can change named results.
7. Maps, slices, nil, `defer`, and `select`. Several of these behaviors are unspecified, aliasing, or nil-sensitive.

## 1. Interleavings and data races

**Hypothesis.** TLC's interleaving of generated actions preserves Go's concurrent semantics.

**What upstream says.**

- The memory model defines a data race as a write concurrent with another access to the same location, unless both are `sync/atomic` accesses. In the absence of data races, programs behave as if goroutines were multiplexed onto one processor.
- A race-free program has only outcomes explained by some sequentially consistent interleaving.
- A racy program can observe non-sequentially-consistent results. Reads wider than a machine word may tear.
- Channel operations, mutex lock and unlock, and `sync/atomic` operations are synchronizing operations. Ordinary reads and writes are not.
- TLC finds successors by evaluating the next-state action. A disjunction of process steps lets any enabled step occur.

**Why the hypothesis can fail.** If Potoca emits sequentially consistent interleavings for a racy program, it can invent outcomes Go does not require and miss outcomes Go allows. If Potoca assumes race freedom and misses a race, a later "no violation" result is unsound relative to Go.

**Decision required.** V0.1 needs an explicit race policy: reject racy programs, report a race as a failed check, or model the memory model's limited race outcomes. Race detection itself depends on happens-before rules, including package-documented synchronization. Synchronization that lives only in package docs: **not verified**.

**Residual risk.** The memory model does not specify a deterministic scheduler. A single replayed schedule is not the Go semantics.

## 2. Atomicity

**Hypothesis.** One Go statement, call, channel operation, or mutex critical section can be one TLA+ action without changing observable behavior.

**What upstream says.**

- A `go` statement starts an independent call. The callee does not run as part of the caller's next sequential step.
- A send evaluates the channel and the value, then blocks until the send can proceed. A receive blocks until a value is available.
- Assignment evaluates operands, then assigns left to right. Some evaluation orders are unspecified.
- Lamport's *Specifying Systems* and the PlusCal manual say the grain of atomicity is a modeling choice. There is no built-in notion of a program step.
- PGo, which compiles in the opposite direction, makes each PlusCal label one critical section in Go and one action in TLA+. That shows a workable grain for generated code. It does not show that arbitrary Go statements match those labels.
- tla-ts's race guide splits a read and a write into separate actions so a lost update can appear. That is a modeling lesson, not a Go semantics.

**Why the hypothesis can fail.** TLC does not interleave inside an action. If a call, blocking channel operation, or lock region contains points where another goroutine can run, collapsing them hides interleavings. Splitting a region whose intermediate states no Go observer can see invents behaviors.

**Decision required.** Choose a default grain: statement, basic block, synchronization point, or a region declared atomic in `.potoca/`. Decide whether a blocking channel operation is one action or an attempt plus a completion. Decide whether a mutex region with no other synchronization may be collapsed.

**Residual risk.** The Go specification does not say that an assignment or a mutex body is atomic. No such rule was found.

## 3. Fixed-size integers

**Hypothesis.** Go integers can be stored as TLA+ integers and checked by TLC without changing values.

**What upstream says.**

- Go integer types have fixed widths and two's-complement representation. `int` and `uint` are 32 or 64 bits depending on the implementation. Constants have arbitrary precision until they are used as a typed value.
- TLA+ integers, as used by the standard modules, are mathematical integers. TLC overrides those operators in Java.
- `IntValue.val` is `public final int val` at TLC `7c00e6c4`.
- `SpecProcessor` rejects a numeral TLC cannot represent. The historical bug, recorded in that source, was treating an oversized numeral as 0.
- tla-ts copies the same 32-bit bounds, so switching from TLC to tla-ts does not lift the limit.
- Gobra supports Go integer types including `int64` and `uint64`, with separate 32-bit and 64-bit overflow tests. That is evidence that a Go verifier must know the width. It is not evidence that TLC can store those values.

**Why the hypothesis can fail.** `uint32` max is 4294967295, which is greater than 2147483647. `int64` and `uint64` are farther outside. 64-bit `int` does not fit either. If the emitter writes such a literal, TLC errors. If Potoca truncates to 32 bits, the model is not the Go program.

**Decision required.** V0.1 must either restrict supported values to the range TLC can evaluate, or encode wider integers in a form TLC can evaluate, such as bounded limbs. The width of `int` must be a model parameter. Values outside the chosen encoding should be a translation error, not a surprise TLC error.

**Residual risk.** A limb encoding can itself overflow TLC's 32-bit arithmetic if limb operations are not bounded. No encoding was designed or checked here. Apalache integer limits: **not verified**.

## 4. Overflow

**Hypothesis.** Go arithmetic can be modeled as mathematical integer arithmetic, and wrap needs to be modeled only when a property mentions overflow.

**What upstream says.**

- For unsigned integers, `+`, `-`, `*`, and `<<` are computed modulo 2^n. Programs may rely on wraparound.
- For signed integers, those operations may overflow. The result is defined by the representation. Overflow does not panic. The spec's overflow section does not spell a separate signed-modulo formula; the numeric-types section says the representation is two's complement.
- Go `/` truncates toward zero. Go `%` has the sign of the dividend. Division by zero panics. `MinInt / -1` is defined to yield `MinInt`.
- Conversion between integer types truncates and always yields a valid value.
- TLC `Naturals.Plus`, `Minus`, `Times`, and exponentiation throw `TLC_MODULE_OVERFLOW` when the mathematical result is outside the Java `int` range.
- TLC `%` requires a positive divisor and returns a remainder in `[0, y)`. TLC integer division through `Integers` is floor division. Both differ from Go for negative operands.
- Gobra's overflow checks are off by default. That is a verifier option, not evidence that Go wrap is absent.
- Kani reports Rust overflow as a failure unless the program uses an explicit wrapping operation. Rust's rule is not Go's rule.

**Why the hypothesis can fail.** After `uint8` 255, Go `+ 1` is 0. A mathematical model that keeps 256 changes later comparisons and indexes. Treating signed overflow as a panic or as a TLC error invents a failure Go does not have. Using unbounded integers and never wrapping misses the Go result.

**Decision required.** Emit modular arithmetic of the operand width whenever a result can leave the type and later be observed. Wrap may be omitted only with a bound, proved or contracted, that every intermediate stays in range. Translate `/`, `%`, shifts, and conversions separately from TLA+ `\div` and `%`. Decide whether overflow is also reported as a finding without changing the wrapped successor.

**Residual risk.** A negative shift count panics in Go. A shift count has no small upper limit. Modeling a shift as repeated multiplication can overflow the TLA+ encoding even when the Go result has wrapped. That interaction was not tested.

## 5. Early returns

**Hypothesis.** An early return can be encoded as a control-flow update that leaves all other state unchanged.

**What upstream says.**

- `return` ends the function and optionally provides results.
- Deferred functions run before the caller observes the return, in reverse order of deferral.
- Defers run after result parameters are set. A deferred function can change named results. The specification's example returns 42 after a deferred update of a named result that had been set to 6.
- A `defer` evaluates its function and arguments when the `defer` statement runs. A nil deferred function panics when it is invoked, not when it is deferred.
- tla-ts treats an early return that changes no state as "not a step". That is a TypeScript modeling convention, not Go.

**Why the hypothesis can fail.** The observable state after `return` includes result values and deferred side effects. A return expression can call functions, receive on channels, or panic. Encoding return as a program-counter jump drops that state.

**Decision required.** Decide whether function bodies are inlined or represented by an explicit call stack. Decide whether `defer` is part of the return action or a separate unwind sequence. Allow a pure program-counter return only when there are no defers, no effectful result expressions, and no named-result mutation.

**Residual risk.** `goto`, labeled `break`, and `continue` have the same control-flow problem. Their full interaction with `defer` was not separately extracted. Gobra rejects `goto`.

## 6. Panics

**Hypothesis.** A Go panic can be represented as a TLA+ evaluation error, as a stutter, or as an ordinary successor, without changing the checked behavior.

**What upstream says.**

- `panic`, and runtime panics such as out-of-bounds index, nil dereference, send on a closed channel, and division by zero, stop the current function. Deferred functions run. If nothing recovers, the program terminates.
- `recover` works only when called directly by a deferred function during a panic. After a successful recover, panicking stops and execution resumes.
- Runtime panic values are implementation-defined `runtime.Error` values.
- Integer overflow does not panic.
- TLC reports an evaluation error and stops when it cannot evaluate an expression. Guard order matters because `/\` and `\/` are evaluated left to right.
- A stutter leaves the subscripted variables unchanged.
- tla-ts and Kani sometimes treat throws or panics as checker failures. That is a bug-finding policy. It is not Go's recover semantics.

**Why the hypothesis can fail.** An evaluation error does not run defers or `recover`. A stutter leaves state unchanged, while a panic changes control state and may run defers that mutate shared state. Treating every panic as a failed check reports a bug even when the program recovers. Ignoring a panic explores states after Go has unwound or terminated.

**Decision required.** Represent panicking, the defer stack, and recover in the IR. Decide whether an unrecovered panic is a terminal state, a property violation, or both. Keep TLC evaluation errors for translator bugs and unsupported constructs, not for Go panics. Model implementation-defined panic values as opaque tokens if equality on them is required.

**Residual risk.** Effects on other goroutines before program termination: **not verified** beyond the spec sentence that the program is terminated. Gobra's `recover` encoding: **not verified**.

## 7. Other Go behaviors that change the outcome set

These were easy to confirm in the specification. A deterministic translator must either explore the specified nondeterminism or document that it checks only one allowed behavior.

- Map iteration order is not specified and need not be stable across iterations.
- Slices share backing arrays. `append` may reuse or replace that array.
- A nil map reads as empty, but assignment to a nil map panics.
- `select` chooses uniformly among ready communications. Operand side effects happen whichever case is chosen.
- Defers run in reverse order, including during panic.
- Some operand evaluation orders are unspecified.

**Decision required.** Explore map order and `select` as nondeterministic choices, or state that the verdict covers only the orders explored. Represent slice headers and backing arrays. Distinguish nil from empty. If only some orders are explored, a pass is incomplete relative to Go, and "deterministic" means deterministic exploration of a documented subset.

**Not verified.** Full interface nil rules, `sync.Map`, finalizers, and floating-point details were not analyzed as a V0.1 encoding plan.

## Cross-cutting implication

A V0.1 that assumes race-free code, declares an atomic grain, encodes integers in a form TLC can evaluate, models wrap, represents panic as a state, and documents map order and `select` can preserve a stated subset of Go. A V0.1 that maps Go `+` to TLA+ `+`, maps panic to a TLC error, and treats each function as one action will not preserve those semantics.

Official TLC remains the right reference checker for that pipeline. It does not remove these translation risks. Alternative checkers, including tla-ts, inherit the 32-bit integer limit and add their own compatibility and license constraints; see `projects/tla-ts.md` and `matrix.md`.
