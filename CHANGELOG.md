# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project
uses [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- Go: static calls to methods, functions and closures of the main module are
  inlined, in any package, with call stacks in counterexamples and
  diagnostics; `defer` of any supported call; pointer arguments to fields,
  elements, mutexes and locals (ADR 0011). Recursion is an explicit
  diagnostic. `potoca mutate` also mutates called functions.
- Go: strings as opaque values, nested structs, structs and arrays as values
  (copied field by field, so torn copies are visible), value receivers,
  promoted methods, `error` fields, `fmt.Errorf` with `%w` and `errors.Is`
  (ADR 0013). Contracts gain string literals, struct field access and maps
  for struct values. Comparing two errors when neither is `nil` or a sentinel
  is now a diagnostic: it was modelled as equal when both came from the same
  statement, which Go does not do.
- Go: a statement that reads a variable and calls a function that can change
  it is a diagnostic when Go does not specify the order
  (`go.unsupported.evaluation-order`, ADR 0011).
- Go: slices, with shared backing arrays, `append` growth, overlapping `copy`,
  `nil` versus empty and bounds panics (ADR 0012). Contracts gain
  `model.max_len`, `len(x)` and `x == nil`. Reaching the bound turns results
  into `BOUNDED_VERIFIED`.
- Go: maps, with nil maps, every iteration order and changes during a loop
  (ADR 0012). Contracts gain `k in M`, `M[k]`, `len(M)` and quantifiers over
  keys. The differential test accepts any outcome the language allows.
- Go: `sync.RWMutex` with writer preference, `sync/atomic` types and
  functions, and `sync.WaitGroup`.
- Contracts: `requires` and `ensures` per action, with `result`, `old(..)` and
  parameters, vacuity checks, replay on the implementation and coverage by
  `potoca contracts diff`. Errors can be compared with package-level errors.
- IR protocol 2 (additive; version 1 is still accepted), documented in
  `docs/ir.md`. Result steps gain an optional `call_stack`.
- The source fingerprint covers the main-module packages the target imports,
  so `--changed` notices edits there.
- First version of Potoca: Rust CLI, Go frontend, typed IR, TLA+ generation,
  official TLC backend, YAML contracts with JSON Schemas, counterexamples in
  text, JSON and SARIF, replay on the real implementation, differential and
  mutation testing, contract weakening detection, built-in panic, overflow,
  deadlock, lock-leak and data-race checks, vacuity checks, and the
  ticket-platform case study. See [ROADMAP.md](ROADMAP.md) (V0.1).
- Values outside TLC's 32-bit integers are reported as `INCONCLUSIVE` before
  TLC runs, naming where the value came from.
