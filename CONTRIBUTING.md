# Contributing to Potoca

Thanks for helping! Potoca checks other people's promises, so it has to keep
its own: correctness and honest reporting come before features.

## Setup

- Rust 1.100+ (`rustup` or `mise install`, see `mise.toml`)
- For the Rust frontend only: `nightly-2026-12-02` with `rustc-dev`,
  `llvm-tools`, `rust-src`, `clippy` and `rustfmt`
  (`rustup toolchain install nightly-2026-12-02 --component rustc-dev,llvm-tools,rust-src,clippy,rustfmt`)
- Go 1.27+
- Java 11+ (21 recommended) for TLC
- `cargo run -p potoca-cli -- tools install tlc`

```sh
make check
```

runs formatting checks, clippy with warnings denied, `go vet` and `go test`
for the frontend and examples, unit tests, golden tests, property-based tests
and the end-to-end tests against real TLC.

## Making a change

1. Open an issue first for anything larger than a fix, especially a new Go
   construct, a new backend or a change to a format (IR, results, contracts).
2. Add tests with the change:
   - frontend: a case in `frontends/go/internal/extract/testdata` and
     `extract_test.go`, including the diagnostic for what stays unsupported;
   - semantics: a golden snapshot (`crates/potoca-tlaplus/tests`), an
     interpreter test, and an end-to-end or conformance check against
     compiled Go;
   - CLI: an end-to-end test in `crates/potoca-cli/tests/e2e.rs`.
3. Run `make check` locally and paste the summary and `git rev-parse HEAD`
   into the pull request.
4. Use [Conventional Commits](https://www.conventionalcommits.org/).

## What we will not merge

- Anything that can turn an unverified situation into a success status.
- Silent approximations of Go semantics.
- Network access outside `potoca tools install`, telemetry, or any upload of
  analysed code.
- Dependencies with non-permissive licences linked into the binary.

## Licence

By contributing you agree that your contribution is licensed under both the
MIT and the Apache-2.0 licences, as the project is (ADR 0002).
