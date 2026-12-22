# Compatibility

## Platforms

| Platform | Status in V0.1 |
|---|---|
| Linux x86_64 (amd64) | Tested: the full test suite and all examples (CachyOS, kernel 7.3) |
| Linux aarch64 (arm64) | Expected to work (pure Rust, pure Go, JVM), **not yet tested** |
| macOS arm64 | Expected to work, **not yet tested**. No network sandbox: `unshare` is Linux-only, so `sandbox = "auto"` runs TLC without it, and `"required"` refuses to run. |
| macOS x86_64 | Expected to work, **not yet tested**. Same sandbox note. |
| Windows | Not supported |

"Not yet tested" means no run has been recorded. Reports are welcome.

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
