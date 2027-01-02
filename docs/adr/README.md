# Architecture decision records

Each record states a decision, the context that forced it and its
consequences. Records are immutable once accepted: a change of mind is a new
record that supersedes the old one.

| # | Decision | Status |
|---|---|---|
| [0001](0001-repository-and-visibility.md) | Repository under the author's personal account, public since V0.1 | Accepted |
| [0002](0002-license.md) | Dual license MIT OR Apache-2.0 | Accepted |
| [0003](0003-workspace-layout.md) | One Cargo workspace, six crates, a Go frontend | Accepted |
| [0004](0004-tlc-first-backend.md) | Official TLC as the first and reference backend | Accepted |
| [0005](0005-go-frontend-in-go.md) | Go frontend written in Go on go/packages + SSA, JSON IR protocol | Accepted |
| [0006](0006-atomicity-and-interleavings.md) | One shared access per atomic step; race detection | Accepted |
| [0007](0007-integer-semantics.md) | Exact Go integers, INCONCLUSIVE outside TLC's range | Accepted |
| [0008](0008-contract-format.md) | YAML contracts with a typed expression language, serde-saphyr | Accepted |
| [0009](0009-execution-off-by-default.md) | Running project code is opt-in; replay through overlays | Accepted, partly superseded by 0016 |
| [0010](0010-honest-statuses.md) | Status vocabulary, conditional results, vacuity | Accepted |
| [0011](0011-static-calls-are-inlined.md) | Static calls are inlined by the frontend, with call stacks | Accepted |
| [0012](0012-bounded-collections.md) | Slices and maps are references into a bounded heap | Accepted |
| [0013](0013-strings-structs-and-errors.md) | Strings, structs and wrapped errors as values | Accepted |
| [0014](0014-action-contracts.md) | Preconditions and postconditions of actions, with vacuity checks | Accepted |
| [0015](0015-rust-frontend-extraction.md) | Rust frontend extracts MIR through `rustc_public` on a pinned nightly | Accepted |
| [0016](0016-only-the-command-line-runs-project-code.md) | Only the command line runs project code | Accepted |
| [0017](0017-stored-results-need-a-receipt.md) | Stored results need a receipt from outside the project | Accepted |
| [0018](0018-copy-of-the-tested-tlc.md) | Potoca publishes a copy of the TLC build it was tested with | Accepted |
| [0019](0019-typescript-classes-across-await.md) | TypeScript: classes whose methods race across `await` | Rejected |
| [0020](0020-time-is-counted-in-steps-of-a-clock.md) | Instants and durations are counted in steps of a declared clock | Accepted |
