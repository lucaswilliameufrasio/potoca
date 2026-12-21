# PGo

- Repository: https://github.com/UBC-NSS/pgo
- Looked at: commit `401674a6901d6d306ce4ca22566880e876f2708f`, 2025-12-17 22:51:44 +0000
- Research date: 2026-12-21
- Compiler executed: no

## Purpose

README: source-to-source compiler from Modular PlusCal to Go. The same tree can produce TLA+ for model checking. TraceLink validates MPCal models against traces from instrumented implementations.

## Input language

Modular PlusCal, a superset of PlusCal. Not Go source.

## What it can actually check

PGo itself compiles. Model checking is done on the generated TLA+ with TLC. TraceLink checks that an execution trace of a PGo-generated system is a behavior of the model. The OOPSLA 2025 TraceLink paper reports bugs found this way, including a PGo compiler bug: https://doi.org/10.1145/3763128

## Soundness and guarantees

The README says PGo aims at a semantically equivalent Go program. The TraceLink paper's trusted base excludes the Go runtime, the compiler, and manual edits to generated code. PGo does not verify arbitrary existing Go.

## Limitations

Opposite direction from Potoca: specification to implementation. Last commit in this clone is 2025-12-17, about a year before this research date. Whether development continued on another remote: **not verified**. The clone remote is `https://github.com/UBC-NSS/pgo.git`. The README badge points at `DistCompiler/pgo`.

## Maturity and maintenance

Research compiler. README: actively under development, no stable releases, experimental Maven snapshot `com.fhackett::pgo:0.1.0`. The clone's last commit date does not match "active in December 2026".

## License

`LICENSE` is Apache License 2.0. Compatible with Apache-2.0/MIT distribution if notices are retained.

## Runtime, platforms, offline

Compiler build uses Mill. Generated output is Go plus the `distsys` library. Platform matrix: **not verified**. Offline: **not verified**.

## Integration options for Potoca

- Not a backend for analyzing existing Go.
- Useful as prior art for atomic steps: generated Go wraps each PlusCal label in a critical section, and the generated TLA+ makes that label one action. See `systems/shcounter/shcounter.go` and `systems/shcounter/shcounter.tla`.
- Trace validation is a possible later technique if Potoca instruments a generated model. It does not replace checking the model.

## Evidence

- `README.md`, `LICENSE`
- `systems/shcounter/shcounter.go`, `systems/shcounter/shcounter.tla`
- `pgo/src/trans/MPCalGoCodegenPass.scala`
- https://doi.org/10.1145/3763128
