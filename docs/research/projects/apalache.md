# Apalache

- Repository: https://github.com/apalache-mc/apalache
- Looked at: commit `3fd4af603d66fa62319b15de1063fca66e140f3b`, 2026-12-14 21:32:17 +0100
- Describe: `v0.63.0-36-g3fd4af6`
- Research date: 2026-12-21
- Checker executed: no

## Purpose

README: symbolic model checker for TLA+. It translates TLA+ into logic supported by Z3 and CVC5. It can check inductive invariants and safety of bounded executions.

## Input language

TLA+, with type annotations expected by the Snowcat type checker. Quint input is also supported by the project. `json-rpc/README.md` says `loadSpec` accepts `tla`, Quint JSON IR (`qnt`), or Apalache JSON IR.

## What it can actually check

`docs/src/apalache/features.md`: state invariants, action invariants, temporal properties, trace invariants, and inductive invariants. Liveness uses a liveness-to-safety transformation.

Unsupported or partial in that file, among others:

- Bags not supported.
- `ASSUME` parsed but not propagated.
- Recursive operators and functions not supported after 0.23.1.
- Parameterized `INSTANCE` not supported.
- `CHOOSE` not supported.
- Unbounded quantifiers not supported.
- `STRING` and `Seq(S)` not supported.
- `ENABLED`, `WF_e(A)`, and `SF_e(A)` not supported.

Getting-started docs: only finite executions of bounded length are analyzed for the bounded modes. The same docs say Apalache is still experimental relative to mature TLC.

## Soundness and guarantees

A bounded check reports safety up to a step bound. That is a different statement from TLC exhausting a finite state graph. Inductive-invariant checking depends on the invariant being checked. Docs say Apalache generally runs under the same assumptions as TLC, while benefiting from constraint solving on larger parameter spaces.

## Limitations

Typed fragment, bounded executions unless an inductive invariant is proved, JVM and solver runtime. Known-issues page still mentions old deadlock and EXCEPT problems for versions `<= 0.15.x`. Whether those remain in 0.63: **not verified**.

## Maturity and maintenance

Created 2015. `CHANGES.md` latest heading recorded during research: `0.63.0 - 2026-11-09`. Active on the clone date. Multi-contributor project, now described as under the TLA+ Foundation.

## License

`LICENSE` is Apache License 2.0. Compatible with Apache-2.0/MIT distribution if the license and NOTICE are retained.

## Runtime, platforms, offline

- Prebuilt package needs a JVM. Installation docs recorded during research: released artifacts maintain Java 21 bytecode compatibility and should run on Java 21 or newer; Java 25 is recommended.
- Z3 is the default solver. `running.md` lists `cvc5` as experimental.
- At least 4 GB memory is recommended in installation docs.
- Official native library matrix for Linux/macOS ARM64 and AMD64: **not verified**.
- Offline after the release archive, JDK, and solver libraries are local: plausible. **not verified**.
- `.envrc` sources `.local-envrc` and extends `PATH`. It was read and not executed.

## Integration options for Potoca

- Subprocess: `apalache-mc check` on generated TLA+, after emitting the type annotations Apalache requires.
- JSON-RPC server exists and is documented as work in progress, not a replacement for the gRPC server SHAI, and not for internet exposure.
- Do not report an Apalache bounded pass as a TLC exhaustive pass.
- Potoca's emitter would need a second, typed TLA+ profile. TLC-oriented specs that use `CHOOSE` or fairness operators are outside the documented fragment.

## Evidence

- `README.md`, `LICENSE`, `CHANGES.md`, `build.sbt`
- `docs/src/apalache/features.md`, `docs/src/apalache/index.md`, `docs/src/apalache/installation/jvm.md`, `docs/src/apalache/running.md`
- `json-rpc/README.md`
- https://apalache-mc.org/
