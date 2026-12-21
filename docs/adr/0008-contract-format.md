# 0008. YAML contracts with a typed expression language, serde-saphyr

Date: 2026-12-21 · Status: Accepted

## Context

Contracts must live outside the code, be reviewable in pull requests, refer
to real symbols and be safe to parse from untrusted repositories.
`serde_yaml` is archived. The expression language must be total, free of
side effects and checkable before anything runs.

## Decision

- YAML files `*.proof.yaml`, parsed with `serde-saphyr` (maintained, pure
  Rust, budget-limited), `deny_unknown_fields`, 1 MiB limit.
- A small expression language: integer arithmetic, comparisons, boolean
  logic, implication, array indexing, bounded `forall`/`exists`. It is
  type-checked against the extracted IR, and errors carry positions. The
  nesting depth (64), length (4096) and quantifier ranges are limited.
- Divisors must be non-zero literals, so an invariant never divides by zero.
- A weakening diff (`potoca contracts diff`) classifies changes against a
  git revision.
- JSON Schemas in `schemas/` are tested against the examples.

## Consequences

- No arbitrary code in contracts. Richer properties (temporal, postconditions
  on results) need language extensions, versioned through `version`.
- Renaming a field breaks the contract loudly, which is intended.
