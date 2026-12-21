# tlago

- Repository: https://github.com/glycerine/tlago
- Looked at: commit `2d3d8f713d4ebc8c5c73a164ba5908c2c4d364c6`, 2026-11-02 09:56:46 -0600
- Nearest tag context: `v0.1.10-1-g2d3d8f7`
- Research date: 2026-12-21
- Checker executed: no

## Purpose

README: "TLA+ parsing, semantic checking, and the TLC model checker, ported to Go."

## Input language

TLA+ and TLC `.cfg` files. The CLI accepts TLC-like flags. README says ordinary checking does not require Java or the repository checkout, because standard and community modules are bundled.

## What it can actually check

README claims core model checking, simulation, liveness checking, traces, checkpoint/recovery, and distributed roles. Commands include `parse`, `check`, `modelcheck`/`mc`, `repl-expr`, distributed roles, `sany-xml`, and `apalache-json`.

## Soundness and guarantees

`ALPHA.md`: "This is an alpha port. The source inventory and broad historical test passes do not establish complete Java TLC parity."

Other limitations recorded in `ALPHA.md` during research: large fingerprint stress workloads and tests over ten seconds are skipped; distributed execution does not interoperate with Java RMI; recovery is not an atomic transaction; SANY XML and Apalache JSON corpus parity remain incomplete.

## Limitations

Alpha status and the explicit non-parity statement. Last commit in this clone is 2026-11-02, older than the other TLA+ clones inspected on 2026-12-21.

## Maturity and maintenance

GitHub API during research: created 2026-10-18, MIT, last push 2026-11-02. `go.mod` requires Go 1.26. apalache-go depends on `github.com/glycerine/tlago v0.1.10`.

## License

`LICENSE` is MIT, with copyrights including HP, Microsoft, Linux Foundation, and Jason E. Aten, Ph.D. 2026. Compatible with Apache-2.0/MIT redistribution if the notice is retained.

## Runtime, platforms, offline

- Build from source needs Go 1.26 or newer.
- README says to unpack an archive for the operating system and architecture, but does not list the matrix in the section read. Current support for Linux/macOS ARM64 and AMD64: **not verified**.
- `tlc/PORT_PROGRESS.md` contains historical platform notes. Those notes were not treated as a current support matrix.
- Offline use after a local binary: plausible. **not verified**.

## Integration options for Potoca

Subprocess only, as an experimental checker. A stable third-party library API was not documented in the README. Do not use tlago as the reference backend.

## Evidence

- `README.md`, `ALPHA.md`, `LICENSE`, `go.mod`, `cmd/tlago/main.go`
- https://github.com/glycerine/tlago
