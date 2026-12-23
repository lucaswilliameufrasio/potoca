# Roadmap

Versions are milestones, not dates. Each one ships only with tests and
honest documentation of its limits.

## V0.1: Go, TLC, counterexamples

- [x] Rust core, CLI (`init`, `doctor`, `tools install`, `check`, `verify`,
      `model-check`, `explain`, `reproduce`, `report`, `contracts diff`,
      `mutate`)
- [x] External YAML contracts with a typed expression language and JSON Schemas
- [x] Go frontend (go/packages + SSA) for a documented subset
- [x] Typed, versioned IR with a reference interpreter
- [x] TLA+ generation with explicit atomic steps, concurrency, defers, panics
      and Go integer semantics
- [x] Official TLC 1.8.0, pinned and verified, sandboxed, deterministic
- [x] Counterexamples mapped to calls, lines and state changes; JSON and SARIF
- [x] Replay on the real code; differential tests (model vs compiled Go)
- [x] Built-ins: NoPanic, NoOverflow, NoDeadlock, NoLockLeak, NoDataRace;
      vacuity checks
- [x] Mutation testing of the verification
- [x] Contract weakening detection
- [x] Ticket-platform case study (correct, buggy, racy)

## V0.2: wider Go, discovery, Rust frontend (this release)

- [x] Calls to other methods and functions (inlining with call stacks)
- [x] Strings as opaque values, nested structs, value receivers, `fmt.Errorf`
      and `errors.Is`
- [x] Slices, with aliasing and a declared length bound
- [x] Maps, with every iteration order and the same bound
- [x] `sync.RWMutex`, `sync/atomic` and `sync.WaitGroup`
- [x] Postconditions on return values (`ensures`) and per-action preconditions
- [x] `potoca discover`: heuristics that find state types, mutexes, status
  enums, counters, time/expiry fields, idempotency guards, retries and
  money-like operations
- [x] `potoca suggest`: draft contracts with deterministic candidate invariants
  checked by TLC for truth and vacuity (stored apart from approved contracts;
  extension point for future proposers where TLC always decides)
- [x] Rust frontend (`rustc_public` on a pinned nightly), emitting the same IR
- [x] Prebuilt binaries for Linux and macOS, ARM64 and AMD64, with checksums

## V0.3: more backends, coverage, generated tests

- Apalache (symbolic, bounded) as an optional backend
- Kani for Rust (bit-precise, panics and overflow)
- `potoca generate-tests`: emit counterexamples as regular Go/Rust tests
- `potoca coverage`: which blocks and branches the model reached
- Refinement against hand-written TLA+ specifications
- Liveness properties (eventually, leads-to) with fairness assumptions

## V0.4: integrations

- `potoca mcp`: an MCP server over the CLI (deterministic tools only)
- The `formal-verification` agent skill, built on the CLI and MCP server
- Editor integration through the JSON Schemas and SARIF

## Later

- Deductive proofs (`PROVEN`) for unbounded properties
- Distributed TLC, larger state spaces
- Other languages through the IR protocol
