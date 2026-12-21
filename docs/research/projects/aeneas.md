# Aeneas

- Repository: https://github.com/AeneasVerif/aeneas
- Looked at: commit `6aaefc2be07fd1dc53a4074c383c29b33ff369fb`, 2026-12-20 08:57:27 +0000
- Research date: 2026-12-21
- Translator executed: no

## Purpose

Translate Rust, via Charon LLBC, into a pure model that can be proved in Lean, HOL4, F*, or Rocq. The README describes Lean and HOL4 as the most mature backends.

## Input language

Safe Rust crates. The tutorial crate uses ordinary Rust with no verification attributes. Proofs are written in the proof assistant.

## What it can actually check

Whatever theorem a user or agent proves after translation. The tutorial Lean model exposes machine-integer operations as results that can fail, so overflow is a proof obligation rather than a silent wrap. Aeneas is not an automatic model checker.

## Soundness and guarantees

The guarantee is whatever theorem is proved in the backend about the translated model. Aeneas itself does not emit a push-button verdict about the original crate. The trusted path includes Charon, the translation, and the proof assistant.

## Limitations

README: Aeneas currently functionalizes a subset of safe Rust. Unsafe code and concurrency are listed as unsupported, pending separation-logic work. Nested-loop control flow and some mutable-reference generic instantiations are also listed as unsupported.

## Maturity and maintenance

Clone HEAD is 2026-12-20. The README says Lean and the other backends exist; backend maturity beyond that sentence was not re-ranked here. Active maintenance beyond the commit date: **not separately measured**.

## License

`LICENSE.md` is Apache-2.0. Compatible with Apache-2.0/MIT distribution.

## Runtime, platforms, offline

README build path: OCaml 5 via opam, Charon at the commit in `charon-pin`, then `make`. A proof assistant is required for the proof step. Platform matrix: **not verified**. `.envrc` contains `use flake`. It was read and not executed. First Charon or opam setup may need the network. Later offline use: **not verified**.

## Integration options for Potoca

Later path for deep proofs of safe Rust, with proofs stored outside the analyzed crate. Not a V0.1 backend. Contracts in `.potoca/` would have to be translated into proof-assistant statements.

## Evidence

- `README.md`, `LICENSE.md`
- `tests/src/tutorial/src/lib.rs`
- `tests/lean/Tutorial/Tutorial.lean`
