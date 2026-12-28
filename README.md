# Potoca

**Your code makes promises. Potoca checks them.**

*([Leia em português](README.pt-BR.md))*

Potoca finds bugs that tests tend to miss, in Go and Rust code. You write down
what the code promises, such as *we never sell more tickets than we have*, and
Potoca tries every order of calls that can happen, within limits you set. If
one of them breaks the promise, it shows you the exact calls.

This is real output, for a ticket shop with a planted bug (shortened with `…`):

```text
$ potoca verify --exec inventory-buggy
VIOLATED         inventory-buggy  .potoca/contracts/inventory-buggy.proof.yaml
  VIOLATED         NoOverselling  Sold <= Capacity
      counterexample on the model, confirmed on the implementation: 2 call(s), 20 step(s)
      initial: Available=3 Capacity=3 Refunded=0 Reserved=0 Sold=0
        1. Confirm(qty=2)   → nil   Available 3→1, Sold 0→2   buggy/inventory/inventory.go:53,55
        2. Confirm(qty=2)   → nil   Available 1→-1, Sold 2→4  buggy/inventory/inventory.go:53,55
      in the violating state: Sold = 4, Capacity = 3
      replay: CONFIRMED on the implementation — after 2 real call(s) NoOverselling is false on the implementation (Sold=4, Capacity=3)
  …
```

Two late payment confirmations sold 4 tickets for an event that has 3. Potoca
found that sequence by itself, then ran it on the compiled code to confirm it.

## What it is for

Code that keeps state and has rules that must always hold:

- **Stock and seats:** never sell more than you have, never lose an item.
- **Payments:** a webhook that arrives twice, late or out of order never
  charges twice.
- **Status flows:** a refunded order never goes back to paid.
- **Shared data:** goroutines or threads that call the same object never
  deadlock, race or see a broken total.
- **Limits and counters:** a quota is never exceeded, a balance never goes
  negative.

It is not for I/O, whole services or user interfaces: Potoca checks one type
and its methods at a time.

## What it solves

A test checks the sequences someone thought of. The expensive bugs are in the
ones nobody did: the payment that is confirmed after the hold expired, the
second webhook, two buyers in the same instant.

Formal verification covers those cases, but it usually means learning a
specification language and keeping a second version of the system by hand.
Potoca builds the model from the code you already have, and hands it to
[TLC](https://github.com/tlaplus/tlaplus), the official TLA+ model checker.

- **Your code does not change.** No annotations, macros, build tags or new
  dependencies. The promises live in a small YAML file outside the code. To
  remove Potoca, delete `potoca.toml` and `.potoca/`.
- **It says what it does not know.** Code that Potoca cannot model is
  `UNSUPPORTED` or `INCONCLUSIVE`, never "passed".
- **It runs project code only when you ask**, with `--exec` or
  `potoca reproduce`.
- **Same input, same verdict.** No LLM takes part, and after TLC is
  installed Potoca itself does not use the network.

## Why the name

*Potoca* (po-TO-ca) is popular Brazilian Portuguese for a lie or a tall tale.
Code that says "stock never goes negative" may be telling one, and this tool
finds out. In Portuguese the motto is *"teu código tá funcionando mesmo ou é
só potoca?"*: is your code really working, or is it just potoca?

## Status

**V0.2, experimental.** The contract format and the output can still change.

| | |
|---|---|
| Go | [A subset of the language](docs/go-subset.md), with slices, maps, mutexes, atomics and calls between functions |
| Rust | **Experimental**, and a [much smaller subset](docs/rust-subset.md). `for` over anything but a range, bit operations, `Vec` and `String`, among others, are refused with a diagnostic. It has to be built from source |
| Systems | Linux and macOS, amd64 and arm64. No Windows. See [compatibility](docs/compatibility.md) |

Read [what a verdict means](docs/guarantees.md) before you trust one.

## Try it

You need Go 1.27 or newer and Java 11 or newer. Install a
[prebuilt release](docs/install.md), or build from source with Rust 1.100 or
newer:

```sh
git clone https://github.com/lucaswilliameufrasio/potoca && cd potoca
make install                     # potoca + potoca-go-frontend into ~/.cargo/bin
potoca tools install tlc         # downloads TLC 1.8.0 and checks its SHA-256
cd examples/tickets
potoca verify --exec inventory-buggy
```

`examples/tickets/buggy/inventory/inventory.go` is ordinary Go code. Its
contract, `.potoca/contracts/inventory-buggy.proof.yaml`, says what must hold
(shortened):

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

`potoca verify` with no name checks all ten contracts of the example: expiring
holds, late, duplicated and reordered webhooks, concurrent buyers and refunds.
The correct versions pass and the buggy ones do not.

**In your own Go project:** `potoca init` creates the configuration,
`potoca discover` lists the types worth checking, and `potoca suggest` writes a
first draft of a contract for you to review.

**For Rust**, build the extra frontend, which needs a pinned nightly compiler
(your project stays on stable). From the root of the repository:

```sh
rustup toolchain install nightly-2026-12-02 --component rustc-dev,llvm-tools,rust-src,clippy,rustfmt
make install-rust-frontend
potoca -C examples/tickets-rust verify --exec inventory-buggy
```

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
   diagnostic. The **Rust frontend** (`frontends/rust`) does the same from the
   compiler's own representation of the code (MIR).
2. **`potoca-tlaplus`** turns the IR and the contract into a TLA+ module. Each
   caller is a frame with a program counter, and every shared-state access is
   its own atomic step, so concurrent callers interleave the way goroutines
   do. Go's integer semantics (wrapping, truncating division, panics on
   division by zero and out-of-range indexes) are encoded exactly or reported
   as unrepresentable.
3. **TLC** explores the model and writes a JSON trace if it finds a violation.
4. Potoca maps the trace back to calls, lines and state changes. With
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
| `potoca discover [packages…]` | List the Go types worth verifying |
| `potoca suggest <type>` | Draft a contract, for review, with invariants that TLC checked |
| `potoca tools install tlc` | Download TLC 1.8.0 and verify its digest |
| `potoca check` | Validate contracts against the code (no model checking) |
| `potoca verify [contracts…]` | Extract and model check; `--exec` also replays counterexamples on the real code; `--format json\|sarif`, `--changed`, `--conformance` |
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
- [The supported Go subset](docs/go-subset.md) and [Rust subset](docs/rust-subset.md)
- [Installing a release](docs/install.md)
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
downloads an unmodified copy of it from its own releases, with the
[notices](licenses/tlc-third-party.txt) of the libraries inside.
