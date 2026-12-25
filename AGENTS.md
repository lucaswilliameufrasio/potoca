# Notes for coding agents

Potoca is a formal verification tool. Its first duty is to never report
confidence it does not have. Read [ARCHITECTURE.md](ARCHITECTURE.md) and
[docs/guarantees.md](docs/guarantees.md) before changing semantics.

## Rules

- **Never fake a verdict.** Do not mark a property as passing without a real
  TLC run, do not catch an error and return success, and do not add a
  command that pretends to do something it does not. Unimplemented features
  stay unimplemented and documented.
- **Nothing is ignored silently.** A Go construct the frontend cannot
  translate must produce a diagnostic with a source location and make the
  procedure unsupported. No `default:` branch may drop an instruction.
- **Never merge two shared-state accesses into one atomic step** in
  `potoca-tlaplus/src/codegen.rs` (ADR 0006).
- **Changing generated TLA+ changes semantics.** Update the golden snapshots
  (`cargo insta review`) only after reading the diff, and say why in the
  commit.
- **Analysed code is untrusted.** Do not add code paths that execute project
  code without `--exec` or `potoca reproduce` (ADR 0016), write into the analysed
  repository, or use the network outside `potoca tools install`.
- Keep the IR protocol, result format, contract format and exit codes
  backwards compatible, or bump their version numbers and document the
  change.

## Commands

```sh
make check          # fmt-check, clippy -D warnings, go vet/test, unit + e2e tests
make test-unit      # no Go/Java/TLC needed
make test-e2e       # needs Go, Java 11+, `potoca tools install tlc`
make examples       # case-study and subset contracts, checks the expected summaries
cargo insta review  # after intentional changes to generated TLA+
```

End-to-end tests skip with a message when tools are missing. Set
`POTOCA_REQUIRE_E2E=1` to make that a failure.

## Where things are

- New Go construct: `frontends/go/internal/extract/translate.go` (calls and
  defers: `calls.go`), then the
  IR (`crates/potoca-ir`) if a new operation is needed, then `codegen.rs`,
  the interpreter (`interp.rs`), and a differential test via `--conformance`
  on an example.
- New built-in property: `codegen.rs` `footer()`, `pipeline.rs`
  `builtin_message`, `replay.rs`, the `checks` struct in
  `potoca-contracts`, the weakening diff, the schema and
  `docs/guarantees.md`.
- New CLI command: `crates/potoca-cli/src/main.rs`, `docs/cli.md`, an e2e
  test.

## Conventions

- Conventional Commits, small and coherent.
- Code, identifiers and main docs in English. Extra docs in Portuguese live
  in `docs/pt-BR/`.
- Dependencies: current stable versions, permissive licences only (ADR 0002),
  no default features that pull in network stacks.

## Business rules

- **Find the existing rule first:** before creating a function, validation or calculation that implements a business rule, load the `lean-implementation` skill (`lucaswilliameufrasio/agent-skills`). Do not load it for routine edits (text, renames, an isolated test).
