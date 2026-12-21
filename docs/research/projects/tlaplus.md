# tlaplus / TLC

- Repository: https://github.com/tlaplus/tlaplus
- Looked at: commit `7c00e6c4f31e587b17fdd8a9a619ddd150d2bd6e`, 2026-12-15 18:11:07 -0800
- Tags on that commit: `v1.8.0`, `rolling`, `2026.12.16.022133`
- Research date: 2026-12-21
- Checker executed: no

## Purpose

Official TLA+ command-line tools and the Toolbox IDE. TLC is the explicit-state model checker. README: the tools require Java 11+. Managed by the TLA+ Foundation.

## Input language

TLA+ modules, optional PlusCal translated by `pcal.trans`, and a `.cfg` file. `USE.md` shows `java tlc2.TLC` and says `java -jar tla2tools.jar` runs `tlc2.TLC`.

## What it can actually check

From clone docs `docs/invariants-and-properties.md` and `docs/assumptions-and-invariants.md`:

- `ASSUME`: constant-level, checked before exploration.
- `INVARIANT` / `INVARIANTS`: must hold in every reached state.
- `PROPERTY` / `PROPERTIES`: temporal formulas. A property written without `[]` checks only initial states.
- Deadlock checking is on unless disabled.
- Evaluation failures stop the check.

## Soundness and guarantees

TLC checks a finite model produced from the spec and config. Success output includes an estimate of the probability that two distinct states shared a fingerprint. That estimate is part of TLC's own success message (`MP.java`, cited from the clone during research). A clean exit is evidence for that finite model, not a machine-checked proof of the TLA+ language.

`USE.md`: "TLC cannot be run twice in a row from within the same process as it maintains global static state."

## Limitations relevant to Potoca

- Integers inside TLC are Java `int`. `tlatools/org.lamport.tlatools/src/tlc2/value/impl/IntValue.java` line 48: `public final int val`.
- `Naturals.java` throws `EvalException(EC.TLC_MODULE_OVERFLOW, ...)` for `+` (line 61), `-` (line 73), `*` (line 91), and `^` (line 217). Overflow is an error, not wraparound.
- Lamport's current-tools note, as cited in research notes from the clone and the public tools page, states TLC cannot handle natural numbers greater than 2^31-1. The implementation evidence above is the signed 32-bit `int`.
- Multi-worker BFS can change the reported diameter. Clone docs `general/docs/current-tools.md` recommend care with multiple workers on smaller models. Exact wording was recorded in research notes; the determinism recommendation for Potoca is to pin `-workers 1`.
- Default fingerprint polynomial after tool version 1.5.7 is documented as randomly chosen unless `-fp` is set. **Runtime default on v1.8.0 was not confirmed by execution.**

## Maturity and maintenance

Repository created 2016. Clone HEAD is the `v1.8.0` release commit. README says every master commit is built into the `v1.8.0` Clarke release. Toolbox GUI is described as unmaintained; CLI tools are the supported path. Contributor graph is multi-person. Active as of the clone date.

## License

`LICENSE` is the MIT License. Copyright lines: HP Corporation, Microsoft Corporation, Linux Foundation. Compatible with Apache-2.0/MIT redistribution if the notice is retained.

## Runtime, platforms, offline

- Java 11+. Maven compiler release 11 in `pom.xml`.
- `tla2tools.jar` is the CLI artifact. The jar is not itself an OS/arch binary; the JRE is.
- GitHub release `v1.8.0` (published 2026-12-16, fetched during research) includes `tla2tools.jar` and Toolbox zips for Linux and macOS aarch64 and x86_64. Running TLC on each of those targets was **not verified**.
- Offline: yes, once the jar and a JRE are local. Runtime network use was not audited by execution.
- Maven snapshots exist at the Sonatype snapshot repository named in the README. Maven Central release search during research returned no `org.lamport:tla2tools` hits. Prefer the GitHub release jar for a pinned distribution.

## Integration options for Potoca

1. Generate `Spec.tla` and `Spec.cfg`.
2. Spawn one process: `java -jar <pinned>/tla2tools.jar -tool -workers 1 -fp 0 -config Spec.cfg Spec.tla`.
3. Read the process exit status. Documented classes include 0 success, 11 deadlock, 12 safety, 13 liveness, 75/76/77 evaluation failure, 150/151 parse/config. Full `-tool` grammar was **not** extracted.
4. Optional `-dumpTrace json` for counterexamples (`USE.md`).
5. Do not embed TLC by calling `TLC.main` twice in one JVM.

Record the jar identity in Potoca's result. Keep generated integers inside the 32-bit range TLC can evaluate.

## Evidence

- `README.md`, `USE.md`, `LICENSE`, `pom.xml` at `7c00e6c4`
- `tlatools/org.lamport.tlatools/src/tlc2/value/impl/IntValue.java`
- `tlatools/org.lamport.tlatools/src/tlc2/module/Naturals.java`
- https://github.com/tlaplus/tlaplus/releases/tag/v1.8.0
- https://github.com/tlaplus/tlaplus/issues/507 (arbitrary-precision integers; still open when fetched during research)
