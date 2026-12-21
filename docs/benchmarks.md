# Benchmarks

Measured on 2026-12-21 on an AMD Ryzen 9 7900 (12 cores, 24 threads), 61 GiB
RAM, Linux 7.3 (CachyOS), OpenJDK 21.0.2, Go 1.27.3, TLC 1.8.0, Potoca built
with `cargo build --release`. TLC ran with one worker (the deterministic
default) and 1 GiB of heap. The numbers are wall-clock times for
`potoca verify <contract> --no-exec`, including Go extraction, TLA+
generation, every TLC run (re-runs after violations, vacuity witnesses) and
reporting. Reproduce with:

```sh
make build && cd examples/tickets
for c in inventory inventory-buggy inventory-concurrent inventory-racy payment payment-buggy reservation reservation-buggy seats seats-racy; do
  /usr/bin/env time -f "$c %e s" ../../target/release/potoca verify $c --no-exec --format json > /dev/null
done
```

## The ticket case study

| Contract | Callers | Result | Distinct states | States generated | Depth | Wall time |
|---|---|---|---|---|---|---|
| inventory | 1 | MODEL_CHECKED | 1,548 | 1,769 | 67 | 6.0 s |
| inventory-buggy | 1 | VIOLATED (3 properties) | 849 | 960 | 32 | 5.2 s |
| inventory-concurrent | 2 | MODEL_CHECKED | 4,887 | 10,189 | 39 | 3.2 s |
| inventory-racy | 2 | VIOLATED (race + 3 properties) | 463,547 | 959,063 | 42 | 12.9 s |
| payment | 1 | MODEL_CHECKED | 814 | 983 | 36 | 1.7 s |
| payment-buggy | 1 | VIOLATED | 1,064 | 1,241 | 41 | 1.9 s |
| reservation | 1 | MODEL_CHECKED | 1,423 | 2,283 | 30 | 7.0 s |
| reservation-buggy | 1 | VIOLATED (4 properties) | 1,629 | 2,489 | 33 | 5.3 s |
| seats | 2 | MODEL_CHECKED | 1,272,020 | 2,712,841 | 93 | 49.9 s |
| seats-racy | 2 | VIOLATED (panic, race, double ticket) | 2,345,108 | 5,432,173 | 54 | 63.7 s |

The reservation rows predate the two invariants added after mutation testing
(below). Each TLC run pays roughly 0.5–1 s of JVM start-up, so contracts with
several properties violated (one re-run each) or several actions (one
vacuity witness each) pay it several times. Two callers multiply the state
space by the number of interleavings of field accesses. `seats`, with three
array fields, five seat values and two buyers, is the largest example.

`potoca verify --changed` on an unchanged contract reuses the stored result
in about 0.13 s.

The release binary is 5.8 MB (Linux x86_64, not stripped). The Go frontend
is built separately.

## Mutation scores

`potoca mutate <contract>` on the correct variants:

| Contract | Mutants | Killed | Survived | Score |
|---|---|---|---|---|
| inventory | 32 | 20 | 12 | 62% |
| payment | 26 | 14 | 12 | 53% |
| reservation (original contract) | 41 | 20 | 21 | 48% |
| reservation (with `StatusMatchesEffects`, `ExpiredOnlyAfterDeadline`) | 41 | 25 | 16 | 60% |

The survivors are informative rather than noise:

- **Error results.** For example, `qty <= 0` → `false` in `Reserve`: with
  `qty = 0` the mutant changes only the returned error, and invariants in
  V0.1 talk about state, not results. Postconditions on results (`ensures`,
  V0.2) will kill these.
- **Behaviour that is allowed but different.** `Available < qty` →
  `Available <= qty` refuses an exact-fit reservation. That is a functional
  bug, not a safety violation: no invariant about stock can catch it.
- **Defence in depth.** In `payment`, the sequence-number check and the state
  machine both prevent a double capture, so mutating either one alone is
  caught by nothing. The code is redundant with respect to these properties.
- **Missing invariants.** In `reservation`, deleting `r.Refunds++` survived
  the original contract. Adding `StatusMatchesEffects`, which links each
  status to the money and ticket effects behind it, killed it and four other
  mutants. That is the workflow mutation testing is for.

The time per mutant is one extraction plus one TLC run: about 1 s for these
examples.
