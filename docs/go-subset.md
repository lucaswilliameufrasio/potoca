# The supported Go subset

Potoca verifies **the methods of one struct type**, called through a
pointer: the type named in the contract's `target.type`. Everything outside this list
produces an explicit diagnostic with a source location, and the contract
becomes `UNSUPPORTED`. Nothing is silently ignored. `potoca check` lists the
diagnostics without running TLC.

## Supported

| Area | Supported |
|---|---|
| State | Fields of the target struct: signed and unsigned integers of every width (`int`, `int8`…`int64`, `uint`…`uint64`, named integer types such as `type Status int`), `bool`, `string`, `error`, `time.Time`, `time.Duration`, structs and fixed-size arrays of those (nested, but without errors or mutexes inside them), slices of those and maps to those (not of other slices or maps); `sync.Mutex`, `sync.RWMutex`, `sync.WaitGroup` and `sync/atomic` types (see below) |
| Methods | Pointer and value receivers, and methods promoted from embedded structs; parameters and results of the types above; named and multiple results |
| Constants | Package-level constants of those types (usable in contracts) |
| Strings | Opaque values: constants, copies, `==`, `!=` and `switch` ([ADR 0013](adr/0013-strings-structs-and-errors.md)) |
| Structs and arrays as values | Local variables, literals, copies, parameters, results, `==`. Copying one from or to the receiver is one separate read or write per scalar, up to 64, as in Go |
| Errors | Package-level sentinels `var ErrX = errors.New("…")`; `errors.New` with a constant message; `fmt.Errorf` with a constant format, at most one `%w`, and integers, booleans, strings and errors as arguments; `errors.Is` with a sentinel or `nil`; comparing with `nil` and with sentinels |
| Control flow | `if`/`else`, `for` loops, `switch`, early `return`, `break`/`continue` (everything that compiles to SSA branches and φ-nodes) |
| Arithmetic | `+ - * / %` with Go's wrapping, truncation and division-by-zero panic; unary `-`, `!`; comparisons; `&&`, `\|\|`; integer conversions |
| Arrays | Indexing with Go's bounds-check panic; non-escaping local variables |
| Slices | `nil` and empty, indexing, `a[i:j]` and `a[i:j:k]`, `len`, `append`, `copy`, `make`, literals, `range`, variadic calls, comparing with `nil`; shared backing arrays, growth and overlapping copies behave as in Go ([ADR 0012](adr/0012-bounded-collections.md)). A contract whose actions can make a slice longer must set `model.max_len` |
| Maps | Keys that are integers, booleans or strings. `m[k]`, `v, ok := m[k]`, writing, `delete`, `len`, `make`, literals, `range`, comparing with `nil`; writing to a nil map panics. Every iteration order is explored, with Go's rules for entries deleted or added during the loop. Any two unsynchronised accesses to one map race if one writes. `model.max_len` bounds maps too |
| Time | `time.Now`, `time.Since`, `time.Until`; `Add`, `Sub`, `Before`, `After`, `Equal` and `IsZero` of `time.Time`, and `UTC` and `Local`, which keep the instant. Durations: constants, comparisons, `+`, `-`, a product with an integer (`time.Duration(n) * time.Second`), division by a constant (`d / 2`), and whole units as an integer (`int(d / time.Second)`). An action that reads the clock needs [`model.clock`](contracts.md#time) ([ADR 0020](adr/0020-time-is-counted-in-steps-of-a-clock.md)) |
| Reader/writer locks | `sync.RWMutex` fields: `Lock`, `Unlock`, `RLock`, `RUnlock`, also deferred. A waiting writer keeps new readers out, so recursive read locks can deadlock, as in Go |
| Atomics | `Load`, `Store`, `Add`, `Swap` and `CompareAndSwap`, on fields of type `atomic.Bool`, `Int32`, `Int64`, `Uint32`, `Uint64` and `Uintptr`, and as functions on plain fields. Each is one step. Atomic operations do not race with each other, but do with plain accesses. Contracts read an atomic field like a plain one |
| Wait groups | `sync.WaitGroup` fields: `Add`, `Done`, `Wait`. A negative counter panics. `Add` on a counter of zero while another call is in `Wait` is a data race, as Go documents. With several callers, waiting is a deadlock only while holding a mutex, because any other client could end the wait |
| Calls | Static calls to methods and functions of the main module (any package, generic functions included) and to closures that are called or deferred where they are written, inlined with their call stack ([ADR 0011](adr/0011-static-calls-are-inlined.md)). Pointer arguments that denote the receiver, one of its fields, an array element, a mutex field or a local variable |
| Defers | `defer` of any supported call, outside loops, in the action or in a callee: last in, first out, arguments evaluated by the `defer` statement, closures can change named results. In a loop: only `defer mu.Unlock()`, and only in a method under contract that defers nothing else |
| Concurrency | `mu.Lock()` and `mu.Unlock()` on mutex fields of the receiver; concurrent callers via `model.callers` |
| Panics | `panic(…)`, runtime panics (index out of range, division by zero, unlock of unlocked mutex) |

## Not supported (explicit diagnostics)

| Construct | Diagnostic |
|---|---|
| Calls into the standard library (except `errors.New`, `errors.Is`, `fmt.Errorf`, `sync/atomic`, the functions of `time` and the locks and wait groups above) and into third-party modules; calls through interfaces and function values; builtins | `go.unsupported.call` |
| A statement that reads a variable and calls a function that can change it, when Go does not specify which comes first (see below) | `go.unsupported.evaluation-order` |
| Recursion, direct or mutual (no depth is explored; the message prints the cycle) | `go.unsupported.recursion` |
| More than 1000 inlined calls in one action | `go.unsupported.call-limit` |
| Concatenating, indexing, ordering or measuring strings; the `strings` package | `go.unsupported.string`, `go.unsupported.call` |
| String constants that are not valid UTF-8 | `go.unsupported.operand` |
| Copying or comparing a whole struct that has an unmodelled field (its other fields can be used), or copying more than 64 scalars | `go.unsupported.copy`, `go.unsupported.binop` |
| Comparing two errors when neither is `nil` or a sentinel | `go.unsupported.error-compare` |
| Other uses of `fmt.Errorf`, such as arguments with a `String` or `Error` method | `go.unsupported.errorf` |
| Recursive types (`type Node struct { Kids []Node }`); arrays of more than 65,536 scalars; slices and maps of slices, maps, pointers or errors; map keys of other types; a loop over a map that unlocks a mutex; slicing an array that is a field or that is also used directly; slice and map parameters of an action (parameters of called functions are fine); conversions between strings and byte slices | `go.unmodelled.field`, `go.unsupported.slice`, `go.unsupported.map`, `go.unsupported.param`, `go.unsupported.convert` |
| `==` on `time.Time` or on a struct with one (use `Equal`); `int64(d)`, `time.Duration(n)` that is not a factor, `%` and the product or quotient of two durations | `go.unsupported.time` |
| `Format`, `Parse`, `Unix`, `AddDate`, `Truncate`, `Seconds` and the rest of `time`; timers, tickers and `time.Sleep`; `*time.Time`; instants and durations as map keys | `go.unsupported.call`, `go.unmodelled.field` |
| `TryLock`, `TryRLock`, `RLocker`, `WaitGroup.Go`; `sync.Once`, `Cond`, `Map`, `Pool` | `go.unsupported.call`, `go.unmodelled.field` |
| `atomic.Value`, `atomic.Pointer`, atomic `And`/`Or`; atomics inside nested structs, on slice elements or on local variables | `go.unsupported.atomic`, `go.unmodelled.field` |
| `cap`, `clear`, `min`, `max` and other builtins | `go.unsupported.call` |
| Pointers, interfaces other than `error`, floats | `go.unmodelled.field`, `go.unsupported.access`, `go.unsupported.interface` |
| Channels, `select`, goroutines started inside a method | `go.unsupported.channel`, `go.unsupported.instruction` |
| Closures used as values (stored, passed, returned) | `go.unsupported.closure` |
| `defer` in a loop, except as above | `go.unsupported.defer` |
| Pointers as values: stored, compared, returned | `go.unsupported.pointer`, `go.unsupported.receiver-escape`, `go.unsupported.access` |
| Bitwise operators and shifts | `go.unsupported.bitwise` |
| `recover` | `go.unsupported.recover` |
| Allocations of types that are not modelled | `go.unsupported.alloc`, `go.unsupported.local` |
| Package-level variables other than error sentinels | `go.unsupported.global` |
| cgo, assembly | not loaded (`CGO_ENABLED=0`) |

A field of an unsupported type is reported (`go.unmodelled.field`), and it is
fine as long as no verified method touches it. A method that touches it is
`UNSUPPORTED`.

A diagnostic inside a called function is located in that function, and its
message says how the action reaches it: `(in (*T).helper, called at
file.go:12)`.

## Evaluation order

Go runs the calls of a statement from left to right, but
[does not specify](https://go.dev/ref/spec#Order_of_evaluation) when variables
are read relative to them: `t.N + t.inc()` may read `N` before or after `inc`
changes it, and compilers do differ. Potoca does not pick an order. Such a
statement is `go.unsupported.evaluation-order`, in operands, arguments,
literals, `return`, assignments and indexes, for fields, elements and local
variables. Read the variable in a statement of its own:

```go
n := t.N
return n + t.inc()
```

Statements where the call cannot change what is read are fine, and so are
those where Go fixes the order: operands of a call are read before it, hence
before the calls to its right (`f(t.N) + t.inc()`); `&&` and `||` evaluate the
left side first; a `switch` evaluates its tag before its cases.

With several callers, another call can also change a field in between. If the
called function synchronises (locks, atomics, wait groups), the statement is
refused with `model.callers` above 1, unless nothing writes the field or one
mutex, which the called function leaves alone, protects the read and every
write. A called function that does not synchronise cannot make a difference
without a data race.

One order remains that Potoca does pick: when evaluating an operand panics (an
index out of range, say), Go may run a call of the same statement first. The
panic is reported either way, but the state it leaves can differ.

## Panics and deferred calls

A panic stops the model at once and `NoPanic` reports it. Go would still run
deferred calls while the panic unwinds. What they do is not explored, which
results list as an assumption when a deferred call does more than unlock.

## Assumptions the frontend records

- Exported error sentinels are assumed never to be reassigned by other
  packages (`go.assumption.sentinel`).
- `int` and `uint` have the width of the analysing platform (`go/types`
  sizes for the current `GOARCH`). Both supported platforms (amd64 and
  arm64) use 64 bits.

- Go does not specify the capacity that `append` gives a new array. The model
  uses what the Go runtime picks (`go.assumption.append`). The compiler may
  pick another one for a slice that never leaves the function.
- Callers do not modify a slice or map an action returns, nor read it while
  other calls run (`go.assumption.returned-slice`,
  `go.assumption.returned-map`).

## Roadmap

See [ROADMAP.md](../ROADMAP.md). A new construct ships with differential tests
against compiled Go before it counts as supported.
