# Research behind Potoca

This directory holds the survey of formal-verification tools and of the
semantic risks of translating Go to TLA+ that informed Potoca's design.

- [`matrix.md`](matrix.md): what each surveyed project checks, its
  guarantees, license, runtime, platforms and how Potoca could use it.
- [`risks.md`](risks.md): the Go behaviours a Go → IR → TLA+ → TLC pipeline
  can get wrong, ranked, with the decisions each one forces.
- [`projects/`](projects/): one note per project.

## Provenance and credit

The survey was produced on 2026-12-21 by a separate research session working
from shallow, read-only clones of each upstream repository, the Go
specification and the Go memory model. The commit of every clone is recorded
in `matrix.md`. Credit for the tools themselves belongs to their authors:
TLA+/TLC (Leslie Lamport, Markus Kuppe and the TLA+ Foundation community),
Apalache, Quint, tla-ts, tla-rs, tlago, everystate, Stateright, Loom, Kani,
Verus, Gobra, PGo, P, Noether, ubench, Shuttle, Turmoil, Creusot, Prusti,
Aeneas, Flux, z3.rs and cvc5-rs. Licence statements are summaries, not legal
advice; read each project's own licence.

## What Potoca verified itself

The research marks unconfirmed claims as **not verified**. The claims Potoca's
design relies on were checked hands-on before being used:

| Claim | How it was checked |
|---|---|
| Official TLC `v1.8.0` is MIT and runs offline | `License.txt` inside the jar; TLC ran with the network removed (`unshare -rn`) |
| TLC integers are 32-bit (`IntValue.val` is a Java `int`) and overflow is an error | `javap` on `tlc2/value/impl/IntValue.class`; a model computing past 2^31 stops with TLC message 2178 |
| TLC writes machine-readable counterexamples | `-dumpTrace json` used by `potoca-tlaplus` (`trace.rs`) |
| Go division truncates toward zero; `%` takes the dividend's sign; conversion truncates | property tests in `potoca-ir` and `potoca-contracts`, and differential tests against compiled Go (`--conformance`) |
| A racy Go program is not described by sequentially consistent interleavings | adopted as policy: the `NoDataRace` check, and results after a race are marked conditional |
| `go/packages` + `go/ssa` give a faithful, typed, per-instruction view of a method | the Go frontend (`frontends/go`) and conformance tests against the real code |

Note found while checking: the TLC jar also contains `META-INF/LICENSE.md`
(Eclipse Public License 2.0) for a bundled component. Potoca does not
redistribute the jar; `potoca tools install tlc` downloads it from the
official release and checks its SHA-256 (see ADR 0004).

The risks in `risks.md` map to Potoca's decisions as follows:
interleavings → ADR 0006 and `NoDataRace`; atomicity → ADR 0006; fixed-size
integers and overflow → ADR 0007; early returns and panics → the frame/defer
model in [`../guarantees.md`](../guarantees.md); maps, slices, `select` →
unsupported in V0.1 with explicit diagnostics ([`../go-subset.md`](../go-subset.md)).
