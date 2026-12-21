# The Go subset supported by V0.1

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
| Concurrency | `mu.Lock()`, `mu.Unlock()`, `defer mu.Unlock()` on mutex fields of the receiver; concurrent callers via `model.callers` |
| Panics | `panic(…)`, runtime panics (index out of range, division by zero, unlock of unlocked mutex) |

## Not supported in V0.1 (explicit diagnostics)

| Construct | Diagnostic |
|---|---|
| Calls to other functions or methods, including methods of the same type | `go.unsupported.call` |
| Maps, slices, strings, pointers, structs-in-structs, interfaces other than `error`, floats | `go.unmodelled.field`, `go.unsupported.access`, `go.unsupported.interface` |
| Channels, `select`, goroutines started inside a method | `go.unsupported.channel`, `go.unsupported.instruction` |
| Closures, function values, `defer` of anything other than `mu.Unlock()` | `go.unsupported.closure`, `go.unsupported.defer` |
| Bitwise operators and shifts | `go.unsupported.bitwise` |
| `recover` (needs a deferred closure) | `go.unsupported.defer`, `go.unsupported.closure` |
| Values that escape to the heap | `go.unsupported.alloc` |
| Package-level variables other than error sentinels | `go.unsupported.global` |
| Value receivers, embedded (promoted) methods | `go.unsupported.receiver`, `go.unsupported.promoted` |
| `sync.RWMutex`, `sync/atomic`, `sync.WaitGroup` | `go.unmodelled.field` |
| cgo, assembly | not loaded (`CGO_ENABLED=0`) |

A field of an unsupported type is reported (`go.unmodelled.field`), and it is
fine as long as no verified method touches it. A method that touches it is
`UNSUPPORTED`.

## Assumptions the frontend records

- Exported error sentinels are assumed never to be reassigned by other
  packages (`go.assumption.sentinel`).
- `int` and `uint` have the width of the analysing platform (`go/types`
  sizes for the current `GOARCH`). Both supported platforms (amd64 and
  arm64) use 64 bits.

## Roadmap

V0.2 widens the subset to calls to other methods and functions (inlined),
slices and maps with bounded models, `sync.RWMutex` and `sync/atomic`
([ROADMAP.md](../ROADMAP.md)). A new construct ships with differential tests
against compiled Go before it counts as supported.
