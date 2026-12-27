# 0004. Official TLC as the first and reference backend

Date: 2026-12-21 · Status: Accepted, download address changed by [0018](0018-copy-of-the-tested-tlc.md)

## Context

Candidates surveyed ([docs/research/matrix.md](../research/matrix.md)):
official TLC, native re-implementations (tla-ts, tla-rs, tlago, everystate
and others), Apalache (symbolic), and language-level verifiers (Kani, Verus,
Gobra). The first backend has to be trusted, mature, explicit-state (it
produces concrete counterexamples), offline, and licence-compatible.

## Decision

Use official TLC `v1.8.0` (`tla2tools.jar`, SHA-256
`b6cd3c359d6b9f5ee8af6699fb8e0e87606cbbff644954fbe79fd8f4b68da6f7`) as a
subprocess, one JVM per run, with `-tool` output and `-dumpTrace json`, and
`-workers 1 -fp 0 -seed 0` for determinism. `potoca tools install tlc`
downloads it and checks the digest. TLC runs under `unshare -rn` (no network)
when available.

## Consequences

- Java 11+ is a runtime requirement, isolated to this backend.
- TLC's 32-bit integers constrain the integer encoding (ADR 0007).
- Native checkers can be added later as optional backends. They are
  differentially tested against TLC, which stays the oracle.
- Upgrading TLC means changing the pinned version and digest in
  `potoca-tlaplus` and re-running the golden and end-to-end tests.
