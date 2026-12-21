# 0005. Go frontend written in Go on go/packages + SSA, JSON IR protocol

Date: 2026-12-21 · Status: Accepted

## Context

Faithful Go semantics need Go's own type checker: untyped constants, method
sets, integer sizes per `GOARCH`, build tags, modules, workspaces. Parsing Go
from Rust would mean re-implementing all of that. `golang.org/x/tools/go/ssa`
already lowers Go to explicit loads, stores, branches, φ-nodes, defers and
panics, which is close to the IR Potoca needs.

## Decision

Write the frontend in Go (`frontends/go`, binary `potoca-go-frontend`) using
`go/packages` and `go/ssa`. It emits IR protocol v1 as JSON on stdout. The
Rust CLI spawns it with a scrubbed environment, `CGO_ENABLED=0` and
`GOTOOLCHAIN=local`. In a development checkout, the CLI builds the frontend
on demand into `~/.cache/potoca/go-frontend/<source hash>/`. Installed
copies sit next to the `potoca` binary.

## Consequences

- Users need a Go toolchain, which they already have to build their code.
- The IR is the contract between languages. The Rust frontend (V0.2) emits
  the same IR.
- Every unsupported SSA instruction becomes an explicit diagnostic with a
  location. There is no default case that drops an instruction.
