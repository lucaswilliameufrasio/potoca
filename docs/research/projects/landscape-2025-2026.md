# Other initiatives, 2025–2026

Research date: 2026-12-21. Unless a clone path is named, these notes come from README or documentation fetches. Source-level behavior is **not verified**. README install one-liners were not executed.

## Native TLA+ checkers not cloned

| Project | Claim | License claim | Why Potoca should wait |
|---|---|---|---|
| tlx, https://github.com/tlaplus-x/tlx | Native checker; `-tlc` mode claims TLC-identical verdicts | MIT | README platforms omit macOS x86_64. Source not read |
| warpspec, https://github.com/praveenperera/warpspec | CPU/GPU checker; `--tlc-ints` selects TLC 32-bit arithmetic | Apache-2.0 | Beta. tlaplus/model-checker-hardening issues 533, 534, and 535 reported TLC disagreements on v0.4.0. Later fixes **not verified** |
| tla-mc, https://github.com/ddalton/tla-mc | Rust checker; README says 64-bit integers | MIT | Different integer width from TLC. Refuses unsupported configs, per README |
| manyan, https://github.com/soasme/manyan | C11 checker with C and Rust APIs | MIT | Promising library shape on paper. Source not read. Windows README mentions a Cygwin LGPLv3 DLL |
| bbcvc/tla-rs | Claims exact TLC answers | MIT | Distinct from fabracht/tla-rs. Low adoption |
| dive, https://github.com/jeffreykentjr/dive | Deterministic checker; `--compat=tlc` | MIT | macOS x86_64 archive not mentioned |
| tla-next, https://github.com/erdos-ai/tla-next | Rust port forked from tla-ts | MIT, plus some LGPL files claimed | 0 stars at fetch |
| fasttlc | Built on everystate | GitHub NOASSERTION | |
| polvi/tlc-rs | Safety subset of TLC | AGPL-3.0 | Linking into Apache-2.0/MIT Potoca is a poor fit |
| tlaplusplus | Rust checker | GPL-3.0 | Linking is a poor fit |
| samuraisatoshi/tlc-rs | Claims byte-for-byte TLC parity | NOASSERTION | Extraordinary claim, not verified |

## Go analysis

- `testing/synctest`: Go documentation describes a fake clock and an isolated bubble. A passing test is one schedule, not all interleavings. https://pkg.go.dev/testing/synctest and https://go.dev/blog/synctest. Web docs only.
- Zorya: concolic execution of Go binaries, papers in 2025 and 2026. Research notes say a live Apache-2.0 repository exists. Source was not cloned in the final pass. It finds bugs; it does not prove a program.
- GoSym: Zenodo titles dated 2026-09-30. No maintained repository was found. The Zenodo pages could not be fetched.
- go2lean, laas/vego, Goose/Perennial, go-lean: README claims of comment specifications or Lean translation. None was cloned. None documents a `.potoca/`-only contract store.

## Deterministic simulation

- madsim: drop-in Tokio replacement. README, web-only, says I/O interfaces must be mocked. https://github.com/madsim-rs/madsim
- Shuttle and Turmoil were cloned; see their notes.
- Go DST remains harder than Rust DST because the scheduler is not a library the test replaces. synctest controls time and waiting, not every goroutine interleaving.

## SMT

- Official Z3 Go bindings: `Z3Prover/z3` `src/api/go`, CGO, shared `libz3`, Go 1.20+. Web-only. https://raw.githubusercontent.com/Z3Prover/z3/master/src/api/go/README.md
- `aclements/go-z3`: unofficial, last push 2022. Not the maintained option.
- Rust options are `z3` and `cvc5`; see their notes.

## Rust verifiers mentioned but not cloned

hax, VeriFast, KRust, and RAPx appeared in 2026 surveys. They were not cloned. Do not treat survey tables as verified capability claims.
