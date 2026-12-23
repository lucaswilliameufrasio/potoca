# Potoca

**Your code makes promises. Potoca checks them.**

*(Teu código tá funcionando mesmo ou é só potoca? — [leia em português](README.pt-BR.md))*

Potoca is an open-source formal verification tool for everyday Go and Rust
code. You write the properties your code promises (*stock never goes
negative*, *a duplicated webhook never charges twice*) in a small YAML
contract that lives outside your code. Potoca extracts a model from the
unmodified source,
explores every reachable state with the official TLA+ model checker, TLC,
and shows a concrete sequence of calls when a promise breaks. It then replays
that sequence on the real code to confirm it.

- **Zero changes to your code.** No annotations, macros, build tags, runtime
  dependencies or `go.mod` edits. To remove Potoca, delete `potoca.toml` and
  `.potoca/`.
- **Deterministic.** The verdict comes from TLC, with a fixed seed and
  fingerprint and a pinned version. No LLM in the loop.
- **Offline.** After `potoca tools install tlc`, nothing touches the network.
  TLC runs in a network-less sandbox where available.
- **Honest results.** `MODEL_CHECKED` means exhaustively explored within the
  stated model. Anything Potoca can't model is reported as `UNSUPPORTED` or
  `INCONCLUSIVE`, never as passing.

> Status: **V0.2 in progress**, experimental. Go and a first Rust subset
> ([docs/go-subset.md](docs/go-subset.md), [docs/rust-subset.md](docs/rust-subset.md)).
> Read [what a verdict means](docs/guarantees.md) before trusting one.

## A two-minute demo

Requirements: Go ≥ 1.27, Java ≥ 11, and either a [prebuilt release](docs/install.md)
(Linux or macOS, amd64 or arm64) or Rust ≥ 1.100 to build from source.

```sh
git clone https://github.com/lucaswilliameufrasio/potoca && cd potoca
make install                     # potoca + potoca-go-frontend into ~/.cargo/bin
potoca tools install tlc         # downloads tla2tools.jar 1.8.0, checks SHA-256
cd examples/tickets
potoca doctor
potoca verify --exec inventory-buggy   # --exec: replay on the real code
```

`examples/tickets/buggy/inventory/inventory.go` is ordinary Go code with no
Potoca annotations, and it contains two bugs. The contract
`.potoca/contracts/inventory-buggy.proof.yaml` says:

```yaml
version: 1
target: { language: go, package: ./buggy/inventory, type: Inventory }
initial: { Capacity: 3, Available: 3 }
actions:
  - name: Confirm
    params: { qty: { range: [0, 2] } }
  # Reserve, Expire, Refund ...
invariants:
  - name: NoOverselling
    assert: Sold <= Capacity
  - name: StockConsistency
    assert: Available + Reserved + Sold + Refunded == Capacity
```

Potoca's output (abridged):

```text
VIOLATED         inventory-buggy  .potoca/contracts/inventory-buggy.proof.yaml
  VIOLATED         NoOverselling  Sold <= Capacity
      counterexample on the model, confirmed on the implementation: 2 call(s), 20 step(s)
      initial: Available=3 Capacity=3 Refunded=0 Reserved=0 Sold=0
        1. Confirm(qty=2)   → nil   Available 3→1, Sold 0→2   buggy/inventory/inventory.go:53,55
        2. Confirm(qty=2)   → nil   Available 1→-1, Sold 2→4  buggy/inventory/inventory.go:53,55
      in the violating state: Sold = 4, Capacity = 3
      replay: CONFIRMED on the implementation — after 2 real call(s) NoOverselling is false (Sold=4, Capacity=3)
  VIOLATED         StockConsistency  Available + Reserved + Sold + Refunded == Capacity
        1. Confirm(qty=1)   → nil   Available 3→2, Sold 0→1
        2. Refund(qty=1)    → nil   Available 2→3, Refunded 0→1, Sold 1→0   buggy/inventory/inventory.go:82,83,85
  explored 849 distinct states (960 generated), depth 32, exhaustive, 1 caller(s), 4.1s
  reproduce: potoca reproduce r-a9e3118507b4
```

The first bug: confirming a payment without a reservation takes stock
straight from `Available`, so two late confirmations oversell. The second: a
refund puts the ticket back on sale. Both were found with no hint beyond the
contract, and both were replayed on the compiled Go code (`go test -overlay`,
with nothing written to your tree) to confirm they really happen.

Run `potoca verify` with no arguments to check all ten case-study contracts.
They cover temporary holds with a 10-minute expiry, late payment confirmation,
duplicated and out-of-order webhooks, concurrent buyers, ticket use and
refunds. The correct variants come out `MODEL_CHECKED`, the buggy and racy
ones `VIOLATED` ([benchmarks](docs/benchmarks.md)).

## How it works

```text
Go source ──go/packages+SSA──▶ IR (typed, versioned JSON) ──▶ TLA+ ──▶ TLC
   ▲                                       │                          │
   └──── go test -overlay (replay) ◀── counterexample ◀── JSON trace ─┘
```

1. The **Go frontend** (`frontends/go`, written in Go) type-checks the
   package and translates the methods named in the contract into Potoca's IR.
   Every field read, write, lock and unlock is a separate operation with its
   source location. Anything outside the supported subset becomes an explicit
   diagnostic.
2. **`potoca-tlaplus`** turns the IR and the contract into a TLA+ module. Each
   caller is a frame with a program counter, and every shared-state access is
   its own atomic step, so concurrent callers interleave the way goroutines
   do. Go's integer semantics (wrapping, truncating division, panics on
   division by zero and out-of-range indexes) are encoded exactly or reported
   as unrepresentable.
3. **TLC** explores the model and writes a JSON trace if it finds a violation.
4. Potoca maps the trace back to Go calls, lines and state changes. With
   `--exec`, it **replays** the calls on the real code, and it can run
   **differential tests** between the model and the compiled code
   (`--conformance`).

Built-in checks run alongside your invariants: `NoPanic`, `NoOverflow`,
`NoDeadlock`, `NoLockLeak`, and `NoDataRace` for concurrent models. Potoca
also flags **vacuous verification**: actions that can never change state and
invariants that are true for every value.

## Commands

| Command | What it does |
|---|---|
| `potoca init` | Create `potoca.toml` and `.potoca/contracts/` |
| `potoca doctor` | Check Go, Java, TLC, the frontend and the sandbox |
| `potoca tools install tlc` | Download TLC 1.8.0 and verify its digest |
| `potoca check` | Validate contracts against the code (no model checking) |
| `potoca verify [contracts…]` | Extract, model check, replay; `--format json\|sarif`, `--changed`, `--exec`, `--conformance` |
| `potoca model-check` | Like `verify` but never executes project code |
| `potoca explain <id\|last>` | Show a stored result in full, including assumptions |
| `potoca reproduce <id\|last>` | Replay counterexamples on the real implementation |
| `potoca report --format sarif` | Re-emit stored results |
| `potoca contracts diff --strict` | Fail (exit 5) if a contract was weakened since a git ref |
| `potoca mutate <contract>` | Mutation testing: do injected bugs get caught? |

Exit codes: `0` all properties hold, `1` a property is violated, `2` no
verdict (inconclusive, unsupported, timeout), `3` usage or configuration
error, `4` tool or internal error, `5` contract weakened. See
[docs/cli.md](docs/cli.md).

## Documentation

- [Writing contracts](docs/contracts.md) and the [JSON Schemas](schemas/)
- [The supported Go subset](docs/go-subset.md)
- [What a verdict guarantees](docs/guarantees.md): read this one
- [CLI reference](docs/cli.md) · [Compatibility](docs/compatibility.md) · [Benchmarks](docs/benchmarks.md)
- [Architecture](ARCHITECTURE.md) · [Decisions (ADRs)](docs/adr/) · [Roadmap](ROADMAP.md)
- [Research behind the design](docs/research/)
- Português: [README](README.pt-BR.md), [guia](docs/pt-BR/guia.md), [garantias](docs/pt-BR/garantias.md)

## Contributing and security

See [CONTRIBUTING.md](CONTRIBUTING.md) and [SECURITY.md](SECURITY.md). Agents
working on this repository: [AGENTS.md](AGENTS.md).

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at
your option. TLC is a separate MIT-licensed program by the TLA+ project. Potoca
downloads it from the official release and does not redistribute it.
