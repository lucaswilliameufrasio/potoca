# Gobra

- Repository: https://github.com/viperproject/gobra
- Looked at: commit `baa53cceb32035d0edf36bad9f132a92a16d8d06`, 2026-12-17 17:59:34 +0100
- Describe context: `v26.09-20-gbaa53cc`
- Research date: 2026-12-21
- Verifier executed: no

## Purpose

README: prototype verifier for Go programs, based on the Viper verification infrastructure. Annotated programs are called Gobra programs and use the extension `.gobra`.

## Input language

Go, plus Gobra specifications.

Evidence that plain `.go` is accepted:

- `src/main/scala/viper/gobra/frontend/PackageResolver.scala` line 26: `inputFilePattern` matches files ending in the Gobra extension or the Go extension. The comment on the next line shows the regex `(?:gobra|go)`.
- Tests include `.go` files with `// @` specifications, for example `src/test/resources/regressions/features/go_programs/simple-1.go`.
- Specs can also live in a sibling file of the same package, as in `fib.go` plus `fib_spec.gobra` under `src/test/resources/same_package/pkg_init/fib/`.

Whether specs can be loaded from a directory that is not part of the package under verification: **not verified**.

## What it can actually check

Tutorial: automated modular verification of heap-manipulating concurrent Go. Claimed properties include memory safety, crash safety, data-race freedom, and partial correctness against user specifications. The program is translated to Viper and discharged with SMT, default backend Silicon.

Omitted preconditions and postconditions default to `true` (tutorial).

Overflow checking is off by default. `Config.scala` line 49: `val DefaultCheckOverflows: Boolean = false`.

## Soundness and guarantees

The tutorial states what a successful verification means. A formal soundness theorem was not found in the clone markdown searched during research. Trusted computing base includes Gobra, Viper, and Z3.

A December 2026 paper on VerifiedSCION reports using Gobra on about 4,700 lines of concurrent Go, with overflow and permission specifications written for that project. That paper is evidence of use, not a re-verification here: https://arxiv.org/pdf/2612.07538

## Limitations

- Prototype, per the README.
- Specifications are required for the interesting properties. Unannotated concurrent `.go` is not documented as a race-freedom check. Tutorial concurrency examples use permissions.
- Strings and some integer types such as `rune` have limited support (tutorial).
- `goto` is rejected by statement typing. `break` inside a critical region is rejected.
- Standard library support is via shipped stubs, not the real standard library sources.

## Maturity and maintenance

Active. Clone HEAD 2026-12-17. Research prototype with published case studies.

## License

`LICENSE`: Gobra source is MPL-2.0, with listed exceptions, including public-domain tests and some Go-Authors files. MPL-2.0 is file-level copyleft. Invoking Gobra as a separate process is a weaker coupling than shipping modified Gobra sources inside Potoca. This is not legal advice.

## Runtime, platforms, offline

README preliminaries: Java 64-bit, tested with versions 11 and 15; SBT; Z3. CI Z3 version recorded in the README is 4.16.0. The README notes that Z3 4.15.0 and newer are published as glibc 2.39 builds and need a sufficiently new glibc. Carbon backend needs Boogie, and Mono on Linux and macOS.

OS/CPU matrix: **not verified**. JVM plus Z3 native binaries are the portability constraint.

Offline after Java, Z3, and a Gobra jar are local: plausible. **not verified**.

## Integration options for Potoca

- Later Go backend, subprocess.
- A temporary copy of the package could receive `// @` comments or a sibling spec file generated from `.potoca/`. The original sources stay unchanged. Gobra would then verify the copy.
- Enable `--overflow` explicitly if overflow findings are required. The default will not look for overflow.
- Do not treat a Gobra pass as a TLC result. The tools answer different questions.

## Evidence

- `README.md`, `LICENSE`, `docs/tutorial.md`
- `src/main/scala/viper/gobra/frontend/PackageResolver.scala`
- `src/main/scala/viper/gobra/frontend/Config.scala`
- `src/test/resources/regressions/features/go_programs/simple-1.go`
- `src/test/resources/same_package/pkg_init/fib/fib.go`
