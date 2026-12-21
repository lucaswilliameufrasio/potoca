# 0001. Repository under the author's personal account, private until the first release

Date: 2026-12-21 · Status: Accepted

## Context

The author keeps open-source developer tools (for example `japu` and
`acari`) under the personal GitHub account `lucaswilliameufrasio`, with the
same conventions: Rust, MIT-compatible licences, public. The company
organisation is for products. The name `potoca` was free in both places when
checked on 2026-12-21.

## Decision

Host Potoca at `github.com/lucaswilliameufrasio/potoca`. Create it private
and make it public only after the author confirms, once V0.1 is reviewed.

## Consequences

- Hosted CI stays off while the repository is private, following the
  author's cost policy. Checks run locally (`make check`), and evidence is
  reported against a commit SHA. Workflows are manual-only until the
  repository is public, when Actions is free.
- Links in documentation already point at the final public URL.
