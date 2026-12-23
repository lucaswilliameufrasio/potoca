# 0011. Static calls are inlined by the frontend, with call stacks

Date: 2026-12-21 · Status: Accepted

## Context

In V0.1 a method that calls any other function is `UNSUPPORTED`, which
excludes most real code. There are two ways to model calls:

1. **A call stack in the model**: the IR gets `call`/`return` operations and
   every backend keeps a stack of frames. It supports recursion up to a
   bound, but each backend and the interpreter must implement frames, and
   the frames enlarge every TLC state.
2. **Inlining in the frontend**: the callee's body is copied into the
   caller's procedure. Backends stay unchanged and keep the atomicity rules
   of ADR 0006 for free, but recursion cannot be expressed.

## Decision

Inline, in the frontend, every call whose callee is known statically.

- **What is inlined.** Methods and functions with a Go body in the analysed
  package or in another package of the main module(s) (`go list`'s
  `Module.Main`, so workspaces work). The standard library and third-party
  modules are not inlined and give `go.unsupported.call`. Calls through
  interfaces and function values are dynamic and give the same diagnostic.
- **Atomicity is untouched.** The callee's loads, stores and lock operations
  are ordinary IR operations in the caller's blocks, so each stays its own
  atomic step. A call is not a step and does not hide interleavings.
- **Arguments are substituted, not copied.** SSA parameters and registers are
  immutable while a call runs, so a value argument is the caller's
  expression. A pointer argument is bound to the *place* it denotes: the
  receiver, one of its fields, an array element, a mutex, or a local
  variable. No pointer value exists in the IR. Any other use of a pointer
  (storing it, comparing it, returning it) is a diagnostic.
- **Results** are assigned to the caller's registers on the edge that leaves
  the callee, one per result, as a parallel move.
- **Panics** in a callee stop the program, as in the caller: `recover` is
  still unsupported, so no frame can intercept one.
- **Defers belong to the function that declares them.** Each function's
  defers run at its own returns, last registered first. The frontend lowers
  them to explicit operations: a `defer` outside a loop runs at most once per
  activation, so a boolean local records whether it was registered (omitted
  when the `defer` dominates the return) and its call is inlined at every
  return. SSA operands keep the values they had when `defer` was evaluated.
  A `defer` inside a loop needs a dynamic stack. That is supported only
  where V0.1 supported it (a method under contract whose defers are all
  `mu.Unlock()`), and is a diagnostic elsewhere.
- **Recursion** is a diagnostic, `go.unsupported.recursion`, that prints the
  cycle. A bound was rejected for now: cutting recursion at depth *k* needs
  a state that means "unknown from here", and a verdict that says so.
- **Evaluation order** (added 2026-12-22). Go orders calls among themselves,
  not reads relative to calls. SSA form reads `t.N` first in `t.N + t.inc()`
  and the Go compiler calls first, so following SSA gave a false pass, and
  copying one compiler would turn an accident into a guarantee. Exploring both
  orders was rejected for now: it needs a choice per read in the IR and the
  backends, for code that should be rewritten anyway. The frontend walks the
  syntax of every translated function, finds each read whose order relative to
  a call is open, and compares it with what the inlined call writes. A conflict
  is `go.unsupported.evaluation-order`. The comparison uses field paths, and
  treats all slices of one element type, and all maps of one type, as one
  location; an unknown pointer conflicts with every write.
  A call that synchronises can also expose the read to other callers. Whether
  that matters depends on `model.callers`, which the frontend does not know, so
  it lists such reads in `unordered_reads` and the core refuses the contract
  when there are several callers. A read is left out when no action writes the
  location, or when a mutex held around the statement, and not touched by the
  call, protects every write.
- **Size.** At most 1000 inlined calls per action. Beyond that:
  `go.unsupported.call-limit`.
- **Call context.** Each inlined call gets an entry in the procedure's
  `calls` table (function, call site). A span carries the id of the call it
  belongs to, and the call site's own span carries its parent, so any
  location expands to a full stack. Diagnostics and counterexamples print it.
- The IR protocol becomes **version 2**. The additions are optional fields,
  so the core accepts version 1 modules unchanged.

## Consequences

- The TLA+ of code without calls does not change.
- A callee called from two places is checked twice, and its registers appear
  twice in the frame. Model size grows with call sites, not with depth alone.
- When a call panics, Go still runs deferred calls before the process dies.
  The model stops at the panic: `NoPanic` reports it, and what deferred calls
  do afterwards is not explored. Procedures where this matters are marked
  (`defers_effects`), and the differential test does not compare the state
  left behind by a panic for them.
- The source fingerprint covers every main-module package the target imports,
  because a change in any of them can change the model.
- Mutation testing covers inlined functions as well as the actions.
