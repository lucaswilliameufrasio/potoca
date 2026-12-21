# apalache-go

- Repository: https://github.com/glycerine/apalache-go
- Looked at: commit `9f57749450056cc3a38f963e8ac368738b678cf3`, 2026-12-14 17:40:22 -0500
- Research date: 2026-12-21
- Checker executed: no

## Purpose

README: a port of Apalache to Go. It uses `g3`, described as a port of Z3. The repository also contains a Scala Apalache snapshot. The README says that Scala tree is probably already out of date.

## Input language

TLA+, parsed with tlago according to the port plan.

## What it can actually check

`pkg/PLAN_PORT.md` claims a standalone checker without JVM, Scala, or SBT, covering the declared g3 scope, including temporal modes. `pkg/CODE_REVIEW.md` records an audit dated 2026-10-29 at commit `9e80e40f9052ee36d5749c8f633f4a601c44cfe0`, including a Scala oracle gate on 50 cases. Those results were not rerun. Clone HEAD is later than that audit.

## Soundness and guarantees

Only the project's own audit claims. tlago, the parser dependency, says Java TLC parity is not established. apalache-go inherits that frontend risk.

## Limitations

GitHub API during research: 1 star, created 2026-10-27. `pkg/DEPENDENCY_AUDIT.md` lists `g3` `v0.0.9` while `pkg/go.mod` requires `v0.1.9`. That mismatch was not resolved.

## Maturity and maintenance

Very early public adoption. Active on 2026-12-14.

## License

Apache-2.0, same as Scala Apalache. Compatible with Apache-2.0/MIT distribution if notices are retained.

## Runtime, platforms, offline

Claims a CGO-free binary. Platform matrix and offline behavior: **not verified**. `.envrc` is the same direnv pattern as Scala Apalache. It was read and not executed.

## Integration options for Potoca

Subprocess only if a later source audit and differential test against Scala Apalache succeed. Not a first-line backend.

## Evidence

- `README.md`, `LICENSE`, `pkg/PLAN_PORT.md`, `pkg/CODE_REVIEW.md`, `pkg/go.mod`, `pkg/DEPENDENCY_AUDIT.md`
