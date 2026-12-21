# 0001. Repository under the author's personal account, public since V0.1

Date: 2026-12-21 · Status: Accepted

## Context

The author keeps open-source developer tools (for example `japu` and
`acari`) under the personal GitHub account `lucaswilliameufrasio`, with the
same conventions: Rust, MIT-compatible licences, public. The company
organisation is for products. The name `potoca` was free in both places when
checked on 2026-12-21.

## Decision

Host Potoca at `github.com/lucaswilliameufrasio/potoca`. It was created
private and made public on 2026-12-21, after the author confirmed it, once
V0.1 passed the full local gate.

## Consequences

- While private, hosted CI was off and checks ran locally (`make check`),
  with evidence reported against a commit SHA. Now that the repository is
  public, where Actions is free, CI runs on pushes to `main` and on pull
  requests. The local gate stays the same, so contributors can run it first.
- Links in documentation already point at the final public URL.
