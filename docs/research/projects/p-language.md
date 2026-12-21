# P language

- Repository: https://github.com/p-org/P
- Looked at: commit `05038c898acb9a0e25e6c6d878df3111e883991e`, 2026-11-26 21:59:03 -0500
- Research date: 2026-12-21
- Checker executed: no

## Purpose

README: P is a state-machine language for modeling distributed systems, with a compiler and automated reasoning backends. The checker systematically explores message interleavings and failures.

## Input language

P programs. Not existing Go or Rust.

## What it can actually check

README: safety and liveness properties of the modeled system, by systematic exploration of message interleavings and failures. Additional backends named in the README: PEx and PVerifier. Exact command-line modes were not executed.

## Soundness and guarantees

A completed check is about the P program. It is not a check of a Go or Rust implementation unless a separate conformance argument exists. No such argument for Potoca's pipeline was verified. PObserve, described in the README, compares service logs with P monitors; that is runtime monitoring, not a proof of arbitrary application code.

## Limitations

Requires writing or generating P. Does not ingest unmodified application code. The README also describes PeasyAI code generation; that path was not evaluated.

## Maturity and maintenance

README says the project has been collaborative since 2013 and cites industrial use at AWS. Clone HEAD is 2026-11-26. CI badges in the README name Windows, Ubuntu, and macOS. Those jobs were not rerun.

## License

`LICENSE.txt` is the MIT License, copyright 2015 P Developers. Compatible with Apache-2.0/MIT distribution if the notice is retained.

## Runtime, platforms, offline

From `Docs/docs/getstarted/install.md` in the clone:

- The compiler is C# and requires the .NET SDK 8.0.
- Java 11 or newer is also required.
- The page says P can be used on macOS, Linux, and Windows, and gives .NET installers for macOS x64 and Arm64.
- The official Docker image bundles the P CLI, .NET SDK, JDK, Maven, and graphviz, and the README says that image is available for `amd64` and `arm64`.

Native execution on Linux ARM64, Linux AMD64, macOS ARM64, and macOS AMD64: **not verified**. Linux ARM64 is not named in the install sections read.

Offline use after the toolchain is local: plausible. The documented `dotnet tool install` and Docker pull need the network on first use. **not verified** by running.

## Integration options for Potoca

Only if Potoca later emits P. Not a V0.1 backend. A subprocess would need .NET and Java.

## Evidence

- `README.md`, `LICENSE.txt`
- `Docs/docs/getstarted/install.md`
- https://github.com/p-org/P
