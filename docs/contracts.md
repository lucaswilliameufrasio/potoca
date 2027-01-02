# Writing contracts

A contract is a YAML file named `<name>.proof.yaml` in a contracts directory
(`.potoca/contracts/` by default). It says which type to verify, how clients
use it and what must always be true. Contracts live outside your code and
refer to real symbols: if a field or method is renamed, `potoca check` fails
and points at the contract.

The JSON Schema is [`schemas/contract.schema.json`](../schemas/contract.schema.json).
Editors with YAML language servers can use it with a first-line comment:

```yaml
# yaml-language-server: $schema=https://raw.githubusercontent.com/lucaswilliameufrasio/potoca/main/schemas/contract.schema.json
```

## A complete example

```yaml
version: 1
description: "Temporary hold, 10-minute expiry, payment, issuance, use and refund."
target:
  language: go
  package: ./internal/reservation    # Go package pattern, relative to potoca.toml
  type: Reservation                  # struct whose pointer methods are verified
initial:                             # fields not listed start at their zero value
  Status: 0
actions:                             # the methods clients may call
  - name: Hold
    params:
      now: { values: [0, 5, 9, 10, 15], clock: wall }
  - name: ConfirmPayment
    params:
      now: { values: [0, 5, 9, 10, 15], clock: wall }
  - Use                              # no parameters: the bare name is enough
  - Refund
model:
  callers: 1                         # concurrent goroutines (1–8)
  # max_calls: 12                    # optional bound on calls in total
invariants:
  - name: SingleCharge
    description: "A duplicated or late webhook never charges twice."
    assert: Charges <= 1
  - name: NoTicketAfterExpiry
    assert: Status == Expired => (TicketsIssued == 0 && Charges == 0)
checks:                              # built-in properties, all on by default
  no_panic: true
  no_overflow: true
  no_deadlock: true
  no_data_race: true
  vacuity: true
assumptions:                         # recorded in every result, not checked
  - "The payment provider never sends a capture for an unknown order."
```

## Fields

| Field | Required | Meaning |
|---|---|---|
| `version` | yes | Contract format version. Always `1` for now. |
| `name` | no | An identifier. Defaults to the file name without `.proof.yaml`, which cannot start with a dot. |
| `description` | no | Free text. |
| `target.language` | yes | `go` or `rust`. |
| `target.package` | yes | Go: one package, as a `go list` pattern relative to the project root. Rust: a module path such as `correct::inventory`. |
| `target.type` | yes | Struct type. Go pointer-receiver methods, or Rust `&self` / `&mut self` methods, are the actions. |
| `initial` | no | Initial field values: integers, booleans, strings, lists (for arrays and slices) or mappings (for structs, `Quota: { Tier: gold, Max: 2 }`, and for maps, `Stock: { a: 1 }`). A Rust enum field also accepts a variant name, qualified as `Hue::Blue` when the bare name is ambiguous. Unlisted fields start at Go's zero value, as they would after `var x T`. Rust starts at zero, except a derived enum `Default`; a discriminant the enum does not declare is refused, and so is an omitted enum field that has no zero discriminant. |
| `actions` | yes | Methods clients can call. A bare name, or `{name, params}`. |
| `actions[].params.<p>.range` | | `[lo, hi]`, both inclusive. |
| `actions[].params.<p>.values` | | An explicit list of values. |
| `actions[].params.<p>.clock` | | Name of a clock. Across calls, the values of every parameter on the same clock never decrease. Clock parameters must be integers or `time.Time` and share one domain. This is not the clock of `time.Now`. |
| `actions[].requires` | no | A condition on the parameters and the state. Calls that do not satisfy it are not explored. See [below](#conditions-of-an-action). |
| `actions[].ensures[]` | no | Conditions checked when the call returns: `name`, `assert`, optional `description`. Names are shared with `invariants`. |
| `model.callers` | no | Number of concurrent callers, 1 (default) to 8. With more than one, every interleaving of field accesses is explored. |
| `model.max_calls` | no | Bound on the total number of calls. Results become `BOUNDED_VERIFIED`. |
| `model.max_len` | when a slice or map can grow | Longest slice or map explored, 1 to 32. A behaviour that needs a longer one is cut there. If that happens, results become `BOUNDED_VERIFIED`; if it never does, the bound changes nothing. |
| `model.clock` | when an action reads the clock | What `time.Now` returns: `{ step: 1m, until: 10m }`. See [Time](#time). Results are at most `BOUNDED_VERIFIED`. |
| `invariants[]` | no | `name` (an identifier other than a built-in property such as `NoPanic`), `assert` (an expression), optional `description`. |
| `checks` | no | Turn built-in properties off. Turning one off counts as weakening the contract. With several callers and `no_data_race: false`, results are at most `BOUNDED_VERIFIED` and list that data races were not checked. |
| `assumptions` | no | Facts about the environment the verification relies on. They are listed in results. |

Every parameter must have a finite domain of at most 256 values. Every
method parameter needs a domain, and a domain for an unknown parameter is an
error.

## Expressions

Invariants use a small, typed, side-effect-free language:

| Syntax | Meaning |
|---|---|
| `Sold`, `Capacity` | A field of the target type, or a package constant |
| `Seats[2]`, `Seats[s]` | Element of an array or slice |
| `len(Jobs)`, `Jobs == nil` | Length of a slice, array or map; whether a slice or map is nil |
| `"a" in Stock`, `Stock["a"]` | Whether a map has a key; its element, or the zero value if it has not |
| `forall k in Stock: Stock[k] > 0` | Quantifiers over the keys of a map |
| `Quota.Max`, `Rows[0].Name` | Field of a struct |
| `42`, `-1`, `true`, `false`, `"open"` | Literals. In strings, only `\"` and `\\` are escapes. |
| `+ - * / %` | Integer arithmetic, unbounded. Division truncates toward zero, and the divisor must be a non-zero literal. |
| `== != < <= > >=` | Comparisons; strings only have `==` and `!=`. They do not chain: write `a <= b && b <= c`. |
| `! && \|\| =>` | Logic, with `=>` for implication (lowest precedence, right-associative) |
| `forall s in 0..NumSeats - 1: Tickets[s] <= 1` | Bounded quantifier over an inclusive integer range (`exists` too). It is evaluated from the lowest value up to the first that decides the result. |

Expressions are checked against the extracted types before anything runs.
Unknown names, type mismatches, comparisons of whole arrays or structs and quantifier
shadowing are errors, reported with the position in the contract file.

In YAML, quote expressions that contain `: ` (quantifiers) or start with a
symbol YAML treats specially:

```yaml
assert: "forall s in 0..NumSeats - 1: Used[s] <= Tickets[s]"
```

Errors can only be compared with `nil` or with a package-level error of the
code (`result1 == ErrFull`). Two errors made by the same statement are
different in Go but equal in the model.

## Conditions of an action

```yaml
actions:
  - name: Take
    params: { bin: { range: [0, 2] } }
    requires: "bin < NumBins"
    ensures:
      - name: TakeReturnsWhatItRemoved
        assert: "result == old(Bins[bin]) && Bins[bin] == 0"
```

These expressions can also use:

| Syntax | Meaning |
|---|---|
| `bin` | A parameter. It hides a field of the same name. |
| `self.limit` | Always the field |
| `result`; `result0`, `result1`, ... | The result; with several results, each by position (`ensures` only). A parameter with one of these names, or `self.x` with a parameter called `self`, is an error: rename the parameter |
| `old(Bins[bin])` | An integer, boolean, string, error, instant or duration as it was when the call started (`ensures` only) |

- `requires` is about the clients, so it **removes behaviours from the check**.
  Every result lists it as an assumption, and adding one counts as weakening
  the contract. With several callers it can only mention parameters, because
  another call can change the state between a client's check and its call.
- `ensures` is checked on every return, in the state of that moment. With several
  callers, that includes what other calls did in the meantime: `Take` with
  `Bins[bin] == 0` fails if another caller can refill the bin before `Take`
  returns. Say what no other call can undo.
- A postcondition that has no value, because an index is out of range, is
  violated. Put the guard first: `bin < NumBins => Bins[bin] == 0`.
- A call that panics does not return; `no_panic` reports it.

## Time

```yaml
initial: { Until: start+5m, TTL: 5m }   # `zero` is the zero time.Time
actions:
  - Touch                               # calls time.Now
  - name: Extend
    params: { by: { values: [1m, 5m] } }
model:
  clock: { step: 1m, until: 10m }
invariants:
  - name: EndsByTheLimit
    assert: 'Until <= Limit && TTL <= "5m"'
```

- A duration is written as in Go: `30s`, `1h30m`. An instant is `zero`,
  `start`, or a duration from there, `start+5m`. In expressions, both are
  strings, and can only be compared.
- The clock begins at `start`. Each `time.Now` returns any whole number of
  steps from the last reading to `until`, so time can pass between any two
  readings. Choose an `until` past the longest deadline, and remember that
  each step multiplies the states.
- `step` must divide every duration in the code and in the contract. To see
  what happens just before a deadline, use a step smaller than the deadline.
- If the contract has no clock, `potoca verify` says which one fits the code,
  and `potoca suggest` writes it.
- Code that takes the time as a parameter needs no `model.clock`. Give the
  parameter a few instants and a `clock` name.

## Choosing domains

Model checking is exhaustive over the domains you give, so:

- Include **boundary values**: zero, one, the capacity, one past the
  capacity, negative values if the type allows them.
- For time, use a few instants on each side of every deadline. The
  reservation example uses `0, 5, 9, 10, 15` for a 10-minute hold.
- Start with `callers: 1`. Add a second caller when the type is meant to be
  shared between goroutines. Two callers are usually enough to expose a
  missing lock.
- If `ActionEffective(<action>)` comes out `INCONCLUSIVE`, that action never
  changed state under your domains: the domain is probably wrong.

## Keep values small and abstract

TLC, the only backend for now, computes with 32-bit integers (about ±2.1 billion).
Model checking doesn't need realistic magnitudes, only the *relations* that
matter, so write contracts with small, abstract values:

| Instead of | Use |
|---|---|
| Unix timestamps in milliseconds | minutes or ticks from a start: `0, 5, 9, 10, 15` around a 10-minute deadline |
| Amounts in cents (`1999`, `250000`) | a few small units on each side of every threshold |
| Database IDs | `1, 2, 3` |
| Capacity of 50,000 seats | 2 or 3 (bugs show up at the boundaries, not at scale) |

Potoca enforces this. A literal outside TLC's range, in the contract or as
a constant in the verified Go code, makes the result `INCONCLUSIVE` before
TLC runs, and the message names where the value came from. A computation that
leaves the range during exploration (for example a counter that keeps
growing) also gives `INCONCLUSIVE`, never a pass. Code whose correctness
depends on 64-bit wrap-around needs a bit-precise backend, planned in
[ROADMAP.md](../ROADMAP.md).

## Keeping contracts honest

Contracts are code review material. `potoca contracts diff` compares
contracts with a git revision (`--base HEAD` by default) and lists every
change that **weakens** them: a removed or changed invariant, a narrowed
domain, a removed action, fewer callers, a new call bound, a disabled check,
a new assumption. It exits with code 5 when something weakened. With
`--strict` it also fails on changes it cannot classify. Run it in CI next to
`potoca verify` so a red build cannot be "fixed" by deleting the property.

## External TLA+ models

Potoca generates TLA+ only from code. Writing a TLA+ specification by hand and
checking it against the code (refinement) is planned
([ROADMAP.md](../ROADMAP.md)). The generated module for each contract is
kept in `.potoca/out/models/<name>/` so you can read it, run TLC on it
yourself, or use it as a starting point.
