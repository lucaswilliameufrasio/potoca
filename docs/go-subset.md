# The supported Go subset

Potoca verifies **methods with a pointer receiver on one struct type**: the
type named in the contract's `target.type`. Everything outside this list
produces an explicit diagnostic with a source location, and the contract
becomes `UNSUPPORTED`. Nothing is silently ignored. `potoca check` lists the
diagnostics without running TLC.

## Supported

| Area | Supported |
|---|---|
| State | Fields of the target struct: signed and unsigned integers of every width (`int`, `int8`…`int64`, `uint`…`uint64`, named integer types such as `type Status int`), `bool`, `error`, fixed-size arrays of integers or booleans, `sync.Mutex` |
| Methods | Pointer receivers; parameters and results of the types above; named and multiple results |
| Constants | Package-level constants of those types (usable in contracts) |
| Errors | Package-level sentinels `var ErrX = errors.New("…")`; `errors.New` with a constant message inside methods; returning, comparing with `nil` and with sentinels |
| Control flow | `if`/`else`, `for` loops, `switch` on integers, early `return`, `break`/`continue` (everything that compiles to SSA branches and φ-nodes) |
| Arithmetic | `+ - * / %` with Go's wrapping, truncation and division-by-zero panic; unary `-`, `!`; comparisons; `&&`, `\|\|`; integer conversions |
| Arrays | Indexing with Go's bounds-check panic; non-escaping local variables |
| Calls | Static calls to methods and functions of the main module (any package, generic functions included) and to closures that are called or deferred where they are written, inlined with their call stack ([ADR 0011](adr/0011-static-calls-are-inlined.md)). Pointer arguments that denote the receiver, one of its fields, an array element, a mutex field or a local variable |
| Defers | `defer` of any supported call, outside loops, in the action or in a callee: last in, first out, arguments evaluated by the `defer` statement, closures can change named results. In a loop: only `defer mu.Unlock()`, and only in a method under contract that defers nothing else |
| Concurrency | `mu.Lock()` and `mu.Unlock()` on mutex fields of the receiver; concurrent callers via `model.callers` |
| Panics | `panic(…)`, runtime panics (index out of range, division by zero, unlock of unlocked mutex) |

## Not supported (explicit diagnostics)

| Construct | Diagnostic |
|---|---|
| Calls into the standard library (except `errors.New` with a constant message and `sync.Mutex`) and into third-party modules; calls through interfaces and function values; builtins | `go.unsupported.call` |
| Recursion, direct or mutual (no depth is explored; the message prints the cycle) | `go.unsupported.recursion` |
| More than 1000 inlined calls in one action | `go.unsupported.call-limit` |
| Maps, slices, strings, pointers, structs-in-structs, interfaces other than `error`, floats | `go.unmodelled.field`, `go.unsupported.access`, `go.unsupported.interface` |
| Channels, `select`, goroutines started inside a method | `go.unsupported.channel`, `go.unsupported.instruction` |
| Closures used as values (stored, passed, returned) | `go.unsupported.closure` |
| `defer` in a loop, except as above | `go.unsupported.defer` |
| Pointers as values: stored, compared, returned | `go.unsupported.pointer`, `go.unsupported.receiver-escape`, `go.unsupported.access` |
| Bitwise operators and shifts | `go.unsupported.bitwise` |
| `recover` | `go.unsupported.recover` |
| Allocations other than integer, boolean or error variables | `go.unsupported.alloc`, `go.unsupported.local` |
| Package-level variables other than error sentinels | `go.unsupported.global` |
| Value receivers, embedded (promoted) methods | `go.unsupported.receiver`, `go.unsupported.promoted` |
| `sync.RWMutex`, `sync/atomic`, `sync.WaitGroup` | `go.unmodelled.field` |
| cgo, assembly | not loaded (`CGO_ENABLED=0`) |

A field of an unsupported type is reported (`go.unmodelled.field`), and it is
fine as long as no verified method touches it. A method that touches it is
`UNSUPPORTED`.

A diagnostic inside a called function is located in that function, and its
message says how the action reaches it: `(in (*T).helper, called at
file.go:12)`.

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

## Roadmap

V0.2 also widens the subset to slices and maps with bounded models, `sync.RWMutex` and `sync/atomic`
([ROADMAP.md](../ROADMAP.md)). A new construct ships with differential tests
against compiled Go before it counts as supported.
