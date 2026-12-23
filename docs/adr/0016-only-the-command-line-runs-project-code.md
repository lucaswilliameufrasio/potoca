# 0016. Only the command line runs project code

Date: 2026-12-22 · Status: Accepted · Supersedes the `execution.allow` part of [0009](0009-execution-off-by-default.md)

## Context

ADR 0009 made running project code opt-in and called that a safe default for
CI on untrusted pull requests. One of the ways to opt in was
`execution.allow = true` in `potoca.toml`. That file belongs to the
repository under analysis, so a pull request could give itself permission:
the default was safe only until the analysed side changed it.

## Decision

- Project code runs only with `potoca verify --exec` or `potoca reproduce`:
  a person, or a script a person wrote, asks for it on each run.
- `execution.allow` permits nothing. The key still parses, so older files
  load, and Potoca prints one warning on stderr when it is `true`.
  `potoca init` does not write it. The configuration version stays at 1.
- `--conformance` without `--exec` is a usage error. `--no-exec` stays
  accepted and states the default.
- With `--exec`, `--changed` does not reuse a result that involves running
  project code (a replayed counterexample or a differential test). It runs
  again, so a report never shows an old replay as one of this run.
- There is no environment variable or user-level setting for this. It would
  apply to every repository, including the ones it should not.

The rest of ADR 0009 stands: replay through overlays, nothing written to the
repository, and `model-check` never runs project code.

## Consequences

- `potoca verify` does not run the code of a repository nobody has read,
  whatever its `potoca.toml` says.
- Projects that relied on `execution.allow = true` must add `--exec` to their
  scripts. Until then, counterexamples are reported on the model with replay
  "not run", which is weaker but never wrong.
