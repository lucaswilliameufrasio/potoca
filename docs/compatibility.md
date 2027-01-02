# Compatibility

## Platforms

Recorded CI evidence is from GitHub Actions run
[51426419683](https://github.com/lucaswilliameufrasio/potoca/actions/runs/51426419683)
on merge commit `8a60259` (2026-12-23). Each matrix job ran
`make check` (format, clippy, Go `vet`/test including `examples/subset`, the
`examples/tickets-rust` checks, workspace unit tests and TLC end-to-end tests)
and `make examples` (all case-study contracts and the Go subset examples).

| Platform | Status in V0.2 |
|---|---|
| Linux x86_64 (amd64) | **Tested** on `ubuntu-24.04` in CI run 51426419683. Release `potoca` binaries need **glibc ≥ 2.39** (highest `GLIBC_*` symbol in the ubuntu-24.04 build is 2.39). `potoca-go-frontend` is statically linked. |
| Linux aarch64 (arm64) | **Tested** on `ubuntu-24.04-arm` in CI run 51426419683. Same glibc note as amd64 (release builds use the same Ubuntu 24.04 baselines). |
| macOS arm64 | **Tested** on `macos-15` in CI run 51426419683. No network sandbox: `unshare` is Linux-only, so `sandbox = "auto"` runs TLC without it, and `"required"` refuses to run. |
| macOS x86_64 | **Built, not fully tested.** The release workflow builds the archive on `macos-15-intel` and runs `potoca doctor` with it, but the test suite does not run there; behaviour is expected to match other POSIX targets. Same sandbox note as arm64. |
| Windows | Not supported |

Prebuilt archives cover all four POSIX targets above; see
[install.md](install.md). They do not include `potoca-rust-frontend`, which
links against the pinned nightly compiler and is built from source.

**Follow-up (not in V0.2):** ship Linux `potoca` against an older glibc
baseline (for example manylinux / `rustup` build images) or as a **musl**
static binary so hosts below glibc 2.39 can run releases without building from
source.

## Toolchain

| Component | Required | Tested with |
|---|---|---|
| Rust (to build Potoca) | 1.100+ (edition 2024) | 1.100.1 |
| Rust nightly (Rust frontend only) | `nightly-2026-12-02` with `clippy`, `rustfmt`, `rustc-dev`, `llvm-tools`, `rust-src` | `1.102.0-nightly` (2026-12-01) |
| Go | 1.27+ (frontend and examples declare `go 1.27.0`) | 1.27.3, 1.27.5 |
| Java | 11+ (TLC requirement) | OpenJDK 21.0.2 |
| TLC | exactly 1.8.0 (pinned digest) | `tla2tools.jar` 1.8.0, rev `7c00e6c` |

## Analysed code

| | Supported |
|---|---|
| Language | Go (the subset in [go-subset.md](go-subset.md)) and Rust (the subset in [rust-subset.md](rust-subset.md)) |
| Modules | Go modules and workspaces, as resolved by `go list` from the project root. Rust: one crate whose `Cargo.toml` sits at the project root |
| cgo | Not loaded (`CGO_ENABLED=0`); packages that need cgo fail to load |
| Build tags | The default tags for the host `GOOS`/`GOARCH` |
| Rust toolchain for extraction | Pinned `nightly-2026-12-02` with `clippy`, `rustfmt`, `rustc-dev`, `llvm-tools` and `rust-src`, used only to build, lint and run `potoca-rust-frontend`. Potoca itself and the analysed crate stay on stable. |

## Formats

| Format | Version |
|---|---|
| IR protocol | 3 (1 and 2 are accepted) |
| Result JSON | 1 |
| Contract `version` | 1 |
| `potoca.toml` `version` | 1 |
| SARIF | 2.1.0 |