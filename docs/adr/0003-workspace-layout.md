# 0003. One Cargo workspace, six crates, a Go frontend

Date: 2026-12-21 · Status: Accepted

## Context

The brief asks for a monorepo and warns against premature fragmentation.
Some boundaries are real, though: the IR is a wire format shared with
frontends in other languages, results are a stable output format, and each
verifier backend brings its own concerns (process management, output
parsing).

## Decision

One workspace (`resolver = "3"`, edition 2024) with crates split only where a
stable interface lives:

- `potoca-ir`: the IR wire format and reference interpreter
- `potoca-contracts`: contract format, expressions, weakening diff
- `potoca-tlaplus`: the TLC backend
- `potoca-go`: the Go frontend driver and replay harness
- `potoca-core`: results, SARIF, process sandbox
- `potoca-cli`: the binary

The Go frontend lives in `frontends/go` as its own Go module (ADR 0005).

## Consequences

- A backend or frontend can be added as one crate without touching the
  others.
- Splitting further (for example the expression language) waits until
  something outside the workspace needs it.
