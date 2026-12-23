# 0009. Running project code is opt-in; replay through overlays

Date: 2026-12-21 · Status: Accepted; `execution.allow` superseded by [0016](0016-only-the-command-line-runs-project-code.md)

## Context

Replaying a counterexample on the real code proves the bug is real and
catches extraction bugs. But running a repository's code (its tests,
`init()` functions, `TestMain`) is code execution, and an analysed
repository may be untrusted, for example a pull request from a fork.

## Decision

- `execution.allow` defaults to `false`. `potoca verify` then reports
  counterexamples on the model, with replay "not run".
- Execution happens only with `execution.allow = true`, `--exec`,
  `potoca reproduce` (an explicit request), `--conformance` or `potoca mutate`
  with execution allowed.
- Replay generates a `_test.go` file and passes it through
  `go test -overlay`. Nothing is written to the repository, and Potoca
  refuses to run if a file with that name already exists.
- `model-check` never executes project code.

## Consequences

- Safe default for CI on untrusted pull requests.
- In trusted repositories (like the examples), enabling execution gives
  confirmed counterexamples and differential tests.
