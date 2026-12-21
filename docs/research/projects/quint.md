# Quint

- Repository: https://github.com/quint-co/quint
- Looked at: commit `6cd3bec2566995f74690dd2cb89766ddf2715284`, 2026-12-19 10:26:40 -0300
- Research date: 2026-12-21
- Tool executed: no

## Purpose

README: a specification language based on TLA, with type checking, a simulator, model-based testing, and model checking through external backends.

## Input language

Quint. Not TLA+ and not Go or Rust application source.

## What it can actually check

`docs/content/docs/model-checkers.mdx` in the clone, and the public docs page fetched during research:

- TLC can check Quint after transpilation to TLA+.
- Apalache is the symbolic backend. `quint verify` downloads and invokes Apalache. Checking is bounded by `--max-steps`, default 10.
- The Rust evaluator is the default backend of `quint run`, `quint test`, and `quint repl`. It is a simulator/evaluator, not TLC.

Quint Connect, documented at https://github.com/quint-co/quint-connect, replays Quint traces against a Rust implementation. That repository was not cloned. README claims are **not verified** at source level.

## Soundness and guarantees

The guarantee is the guarantee of the chosen backend. A bounded Apalache pass is not an exhaustive TLC check.

## Limitations

Quint cannot check Potoca's generated TLA+ unless Potoca also emits Quint or uses Quint only as a surface language. Auto-download of Apalache conflicts with offline use unless disabled. Whether fully offline `quint verify` works: **not verified**.

## Maturity and maintenance

Created 2021. Active on 2026-12-19. CLI package version recorded during research: `@informalsystems/quint` `0.35.0`, Node >= 18.

## License

`LICENSE` is Apache-2.0. The Rust evaluator license file is also Apache-2.0. Compatible with Apache-2.0/MIT distribution.

## Runtime, platforms, offline

Node for the CLI. Platform matrix: **not verified**. Offline verify: **not verified**.

## Integration options for Potoca

Not a TLA+ backend. Optional later path only if Potoca emits Quint. Quint Connect is model-based testing for Rust, and it requires the Quint CLI.

## Evidence

- `README.md`, `LICENSE`, `quint/package.json`
- `docs/content/docs/model-checkers.mdx`
- `evaluator/README.md`, `evaluator/Cargo.toml`
- https://quint.sh/docs/model-checkers
