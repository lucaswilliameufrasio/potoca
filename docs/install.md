# Installing Potoca from a release

Prebuilt archives ship `potoca` and `potoca-go-frontend` together. You still
need **Go** (to analyse projects) and **Java 11+** with TLC (`potoca tools
install tlc`) to run verification. Rust is not required to verify Go code.

**To verify Rust code** you also need `potoca-rust-frontend`, which is not in
the archives: it links against a pinned nightly compiler. Build it from a
checkout of the same version:

```sh
rustup toolchain install nightly-2026-12-02 --component rustc-dev,llvm-tools,rust-src,clippy,rustfmt
make install-rust-frontend   # into ~/.cargo/bin, which must be on your PATH
```

On Linux, the `potoca` binary is linked against **GNU libc**. Builds are
produced on Ubuntu 24.04 today; `objdump -T` on those binaries shows symbols
up to **GLIBC_2.39**, so you need glibc **2.39 or newer** on the host (for
example Ubuntu 24.04, Debian trixie, Fedora 40+). `potoca-go-frontend` is a
static Go executable and does not add a separate libc requirement. A musl
static build or an older glibc baseline is not offered yet; see
[compatibility.md](compatibility.md).

Archives are on the
[GitHub Releases](https://github.com/lucaswilliameufrasio/potoca/releases) page.
Each release has:

- `potoca-<version>-<platform>.tar.gz` for `linux-amd64`, `linux-arm64`,
  `darwin-amd64`, and `darwin-arm64`
- `SHA256SUMS.txt` listing every archive hash

Every archive also has a build provenance attestation:
`gh attestation verify <archive> --repo lucaswilliameufrasio/potoca`.

## Verify the download

Pick the archive for your platform, then check it against `SHA256SUMS.txt`
before extracting.

```sh
VERSION=0.2.0
PLATFORM=linux-amd64   # or linux-arm64, darwin-amd64, darwin-arm64
curl -fL -o "potoca-${VERSION}-${PLATFORM}.tar.gz" \
  "https://github.com/lucaswilliameufrasio/potoca/releases/download/v${VERSION}/potoca-${VERSION}-${PLATFORM}.tar.gz"
curl -fL -o SHA256SUMS.txt \
  "https://github.com/lucaswilliameufrasio/potoca/releases/download/v${VERSION}/SHA256SUMS.txt"
grep "potoca-${VERSION}-${PLATFORM}.tar.gz" SHA256SUMS.txt | sha256sum -c -
```

On macOS without GNU `sha256sum`, use `shasum -a 256` instead:

```sh
grep "potoca-${VERSION}-${PLATFORM}.tar.gz" SHA256SUMS.txt | shasum -a 256 -c -
```

(`curl` downloads a file; it does not pipe a remote script into your shell.)

## Install

```sh
tar xzf "potoca-${VERSION}-${PLATFORM}.tar.gz"
install_dir="$HOME/.local/potoca/${VERSION}"
mkdir -p "$install_dir"
mv "potoca-${VERSION}-${PLATFORM}/bin/"* "$install_dir/"
```

Add the directory to your `PATH` (for example in `~/.bashrc` or `~/.zshrc`):

```sh
export PATH="$HOME/.local/potoca/${VERSION}:$PATH"
```

Confirm:

```sh
potoca --version
potoca tools install tlc
potoca doctor            # inside a project, after `potoca init`
```

Licences for Potoca, for third-party Rust crates linked into `potoca`, and for
the Go toolchain pieces linked into `potoca-go-frontend` are in `LICENSE-MIT`,
`LICENSE-APACHE` and `THIRD_PARTY_NOTICES.txt` inside the archive.

## Uninstall

Remove the install directory and delete its `PATH` entry:

```sh
rm -rf "$HOME/.local/potoca/${VERSION}"
```

No other global files are created by the archive itself. TLC and caches under
`$POTOCA_HOME` (if you ran `potoca tools install tlc`) are separate; remove
them only if you no longer need them.

## Build from source

To hack on Potoca or run the full test suite, clone the repository and use
`make install` (see [CONTRIBUTING.md](../CONTRIBUTING.md)).
