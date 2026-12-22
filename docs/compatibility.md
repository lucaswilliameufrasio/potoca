# Compatibility

## Platforms

Recorded CI evidence is from GitHub Actions run
[50912732792](https://github.com/lucaswilliameufrasio/potoca/actions/runs/50912732792)
on commit `3928cd6` (2026-12-21). Each matrix job ran `make check` (format,
clippy, Go `vet`/test, the `examples/tickets-rust` checks, workspace unit tests
and TLC end-to-end tests) and `make examples` (all ten case-study contracts).

| Platform | Status in V0.1 |
|---|---|
| Linux x86_64 (amd64) | **Tested** on `ubuntu-24.04` in CI run 50912732792 |
| Linux aarch64 (arm64) | **Tested** on `ubuntu-24.04-arm` in CI run 50912732792 |
| macOS arm64 | **Tested** on `macos-15` in CI run 50912732792. No network sandbox: `unshare` is Linux-only, so `sandbox = "auto"` runs TLC without it, and `"required"` refuses to run. |
| macOS x86_64 | **Not yet tested** in recorded CI. Prebuilt `darwin-amd64` archives are built on `macos-15-intel` in the release workflow; behaviour matches other POSIX targets in principle. Same sandbox note as arm64. |
| Windows | Not supported |

Prebuilt release binaries are published for all four POSIX targets above; see [install.md](install.md).

## Toolchain

| Component | Required | Tested with |
|---|---|---|
| Rust (to build Potoca) | 1.100+ (edition 2024) | 1.100.1 |
| Go | 1.27+ (frontend and examples declare `go 1.27.0`) | 1.27.3, 1.27.5 |
| Java | 11+ (TLC requirement) | OpenJDK 21.0.2 |
| TLC | exactly 1.8.0 (pinned digest) | `tla2tools.jar` 1.8.0, rev `7c00e6c` |

## Analysed code

| | Supported |
|---|---|
| Language | Go (the subset in [go-subset.md](go-subset.md)) |
| Modules | Go modules and workspaces, as resolved by `go list` from the project root |
| cgo | Not loaded (`CGO_ENABLED=0`); packages that need cgo fail to load |
| Build tags | The default tags for the host `GOOS`/`GOARCH` |
| Rust | Planned for V0.2; the case study's Rust variants are already in `examples/tickets-rust` |

## Formats

| Format | Version |
|---|---|
| IR protocol | 2 (1 is still accepted) |
| Result JSON | 1 |
| Contract `version` | 1 |
| `potoca.toml` `version` | 1 |
| SARIF | 2.1.0 |