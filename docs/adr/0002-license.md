# 0002. Dual license MIT OR Apache-2.0

Date: 2026-12-21 · Status: Accepted, the paragraph on TLC superseded by [0018](0018-copy-of-the-tested-tlc.md)

## Context

Potoca should be usable by companies and embeddable by other tools. The Rust
ecosystem's convention is `MIT OR Apache-2.0`: Apache-2.0 adds an explicit
patent grant, MIT is short and compatible with GPLv2. Dependencies must stay
compatible with that. The research survey ([docs/research](../research/))
flagged tools with incompatible or unusual terms: tla-ts adds
prior-permission clauses to MIT text, Creusot is LGPL, Gobra and Prusti are
MPL-2.0, and some TLA+ checkers are GPL/AGPL.

## Decision

License Potoca under MIT OR Apache-2.0. Use only dependencies under MIT,
Apache-2.0, BSD, ISC, Unicode or similarly permissive terms. Tools with other
licences are only ever invoked as separate processes, never linked, and only
after a licence review recorded in an ADR.

TLC (MIT, by the TLA+ project) is downloaded by `potoca tools install` from
the official release and checked against a pinned SHA-256. It is not
redistributed. The jar also bundles a component under EPL-2.0
(`META-INF/LICENSE.md`). Because Potoca does not redistribute the jar, that
places no obligation on Potoca.

## Consequences

- `LICENSE-MIT` and `LICENSE-APACHE` at the root. Contributions are accepted
  under both (CONTRIBUTING.md).
- A future binary distribution that bundles TLC must ship TLC's licence
  files, including the EPL-2.0 notice.
