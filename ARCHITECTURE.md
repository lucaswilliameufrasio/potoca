# Architecture

Potoca turns ordinary code plus an external contract into a model, checks the
model with an established verifier, and maps the verifier's answer back to
the code. Each stage is its own component with a typed, versioned interface,
so a new language frontend or backend can be added without touching the
others.

```text
                     ┌────────────────────── potoca (Rust CLI) ───────────────────────┐
 .potoca/contracts/  │  potoca-contracts        potoca-tlaplus        potoca-core      │
 *.proof.yaml ──────▶│  parse · resolve  ──▶    codegen ─▶ TLC ─▶     results · SARIF  │──▶ human / JSON / SARIF
                     │  expr · weaken            trace ◀── JSON        process sandbox  │
                     │        ▲                                                         │
                     │        │ IR (JSON, protocol v2)                                  │
                     │  potoca-go ── spawn ──▶ potoca-go-frontend (Go: packages + SSA)  │
                     │        │                                                         │
                     │        └── go test -overlay (replay, conformance, mutants)       │
                     └──────────────────────────────────────────────────────────────────┘
```

## Components

| Path | Language | Responsibility |
|---|---|---|
| `crates/potoca-ir` | Rust | The intermediate representation: types, values, procedures as basic blocks of operations, each with a source span. `validate()` checks references. `interp` is the reference interpreter used for differential tests. |
| `crates/potoca-contracts` | Rust | Contract format (YAML via serde-saphyr), resolution against an IR module (symbols, domains, clocks, initial state), the expression language (lexer, Pratt parser, type checker, evaluator) and the weakening diff. |
| `crates/potoca-tlaplus` | Rust | TLA+ generation from IR + resolved contract (`codegen`), the TLC runner (`tlc`: argument building, sandbox, tool-mode message parsing) and trace conversion (`trace`). |
| `crates/potoca-go` | Rust | Drives the Go frontend (locating or building it), applies mutants through overlays, and generates and runs the replay harness (`harness`). |
| `crates/potoca-core` | Rust | Language-neutral results: statuses, counterexamples, replay outcomes, aggregation, exit codes, SARIF, and the process runner (scrubbed environment, timeouts). |
| `crates/potoca-cli` | Rust | The `potoca` binary: configuration, pipeline orchestration, rendering, conformance sampling, mutation testing, tool installation. |
| `frontends/go` | Go | `potoca-go-frontend`: loads one package and the main-module packages it imports with `go/packages`, builds SSA with `golang.org/x/tools/go/ssa`, translates the target type's methods to IR, inlining static calls (`calls.go`, ADR 0011), and emits JSON; also lists mutants. |
| `crates/potoca-rust` | Rust | Drives `potoca-rust-frontend`, copies the analysed crate to a temporary directory, and runs replay/conformance there. |
| `frontends/rust` | Rust (nightly) | `potoca-rust-frontend`: type-checks one crate with `rustc_public` and translates the target type's methods to IR. Built only with the pinned nightly. |
| `examples/tickets` | Go | The case study: correct, buggy and racy implementations and their contracts. |
| `examples/subset` | Go | One example per construct of the Go subset, with seeded defects and differential tests. |
| `examples/tickets-rust` | Rust | The same case study in Rust, with contracts. |

The Rust workspace keeps one crate per stable boundary (IR, results) or
isolated backend or language driver. ADR 0003 explains the original split;
the Rust driver is `crates/potoca-rust`.

## The pipeline for one contract

1. **Parse** the contract (`potoca-contracts::parse`): size limits, version,
   `deny_unknown_fields`.
2. **Extract** (`potoca-go::Frontend::extract`): run the frontend for the
   target package, type and action methods. The frontend type-checks with the
   local Go toolchain (`CGO_ENABLED=0`, `GOTOOLCHAIN=local`, scrubbed
   environment). If any action is unsupported, the contract is
   `UNSUPPORTED`, with the frontend's diagnostics.
3. **Resolve** (`potoca-contracts::resolve`): bind initial values, parameter
   domains and clocks to the IR, and type-check every invariant against the
   module's fields and constants.
4. **Generate** (`potoca-tlaplus::codegen`): one TLA+ module per contract,
   written to `.potoca/out/models/<name>/`.
5. **Check** (`potoca-tlaplus::tlc`): run TLC with `-tool -dumpTrace json`,
   with a fixed seed and fingerprint and one worker, in a network-less
   namespace when available. After each violation, re-run without the
   violated property and with a `CONSTRAINT` that prunes states violating it,
   until every property has a verdict.
6. **Vacuity runs**: witnesses that each action can change state.
7. **Map back** (`potoca-tlaplus::trace`): the trace's `last` record names
   the caller, event, action, arguments, return values and source line of
   every step.
8. **Replay** (`potoca-go::harness`), only with `--exec`: a generated
   `potoca_harness_test.go`, added through `go test -overlay`, makes the same
   calls on the real type and prints the observed state after each call.
9. **Report** (`potoca-core`): aggregate statuses, store the result as JSON
   keyed by a content hash, render as text, JSON or SARIF.

## The model

`codegen` produces a TLA+ module with these variables:

| Variable | Meaning |
|---|---|
| `st` | Record of the target type's data fields |
| `fr` | Per-caller frame: `proc` (idle, an action, or panicked), `pc` (block/step label), `r` (registers, parameters, locals, pending defers) |
| `locks` | Mutex fields: 0 or the holding caller |
| `calls` | Number of calls started (only with `max_calls`) |
| `clk` | Last value seen on each clock |
| `pnc`, `ovf` | First panic and first overflow, with message and location |
| `last` | What the last step did: trace-only, excluded from fingerprints by `VIEW` |

Each action becomes a `Call_<Action>(c, args…)` action plus one
`S_<Action>_b<block>s<k>(c)` action per atomic step. Steps are cut so that
each contains **at most one shared-state operation** (field load or store,
lock, unlock, run defers). Local computation is merged into the
neighbouring step, which is sound by Lipton's reduction. Two shared accesses
are never merged. `Next` is the disjunction of every caller's possible steps
and calls, guarded by "nothing has panicked".

Properties:

- Contract invariants: `Inv_<name> == (Quiescent /\ Healthy) => <expr>`.
- `NoPanic`, `NoOverflow` (every state).
- `NoDeadlock`, `NoLockLeak` when the type has mutexes.
- `NoDataRace` with several callers: two callers both about to access the
  same field, one of them writing.
- `Vac_<action>`: witness that a call of the action changed state.

Integers: Go types of 16 bits or fewer wrap exactly (`Wrap`). Wider types use
TLC's integers directly, and a TLC overflow (message 2178) makes the result
`INCONCLUSIVE`. Division and remainder use `GoDiv`/`GoRem`, and their
operands are guarded by the division-by-zero panic emitted by the frontend.

## Interfaces and versioning

- **IR protocol** (`potoca_ir::PROTOCOL_VERSION`, now 2): JSON over stdout
  from the frontend, described in [docs/ir.md](docs/ir.md). The Rust side
  also accepts version 1 and rejects anything else. A new frontend
  (Rust, in V0.2) emits the same IR.
- **Result format** (`RESULT_FORMAT_VERSION`, now 1): the JSON written to
  `.potoca/out/results/` and printed by `--format json`.
- **Contract format** `version: 1`, **config** `version = 1`, both with JSON
  Schemas in `schemas/`.
- **Exit codes**: stable, documented in [docs/cli.md](docs/cli.md).

## Determinism and caching

A result id is the SHA-256 (truncated) of the Potoca version, the contract
text, the source hash reported by the frontend (overlay-aware, over the
compiled files of the package and of the main-module packages it imports), and the TLC fingerprint (jar digest and
settings). TLC runs with `-fp 0 -seed 0 -workers 1`. `--changed` reuses a
stored result when the id matches. Conformance sampling uses a seed derived
from the contract name.

## Security boundaries

The analysed repository is untrusted input ([SECURITY.md](SECURITY.md)):

- Contracts are parsed with size, depth and domain limits. The expression
  language has no side effects and no I/O.
- Extraction runs the Go toolchain's type checker. It does not run project
  code, except that `go/packages` may invoke `go list`, which honours the
  module's toolchain settings: `GOTOOLCHAIN=local` blocks toolchain
  downloads, and `CGO_ENABLED=0` blocks cgo.
- Running project code (replay, conformance) takes `--exec` or
  `potoca reproduce` on the command line; nothing in the analysed repository
  can turn it on (ADR 0016). It always goes through `go test` in a temporary
  overlay. Nothing is written into the repository.
- Every subprocess gets a scrubbed environment, a timeout and a process group
  that is killed at the end. TLC runs
  without network access when user namespaces are available
  (`sandbox = "required"` makes that mandatory).
- No network access except `potoca tools install`, which verifies a pinned
  SHA-256.

## Adding a backend or a frontend

- **Frontend**: emit the IR protocol for a target type. The rest of the
  pipeline is language-neutral, apart from the replay harness, which needs a
  per-language generator.
- **Backend**: consume IR + `Resolved` contract, produce `PropertyResult`s
  with `Counterexample`s in `potoca-core` terms. Apalache (symbolic, bounded)
  and Kani (Rust, bit-precise) are the planned ones (see
  [ROADMAP.md](ROADMAP.md) and [docs/research/](docs/research/)).
