# Installing Potoca from a release

Prebuilt archives ship `potoca` and `potoca-go-frontend` together. You still
need **Go** (to analyse projects) and **Java 11+** with TLC (`potoca tools
install tlc`) to run verification. Rust is not required to use a release
binary.

On Linux, the `potoca` binary is linked against **GNU libc**. Builds are
produced on Ubuntu 24.04 today; `objdump -T` on those binaries shows symbols
up to **GLIBC_2.39**, so you need glibc **2.39 or newer** on the host (for
example Ubuntu 24.04, Debian trixie, Fedora 40+). `potoca-go-frontend` is a
static Go executable and does not add a separate libc requirement. A musl
static build or an older glibc baseline is not offered yet; see
[compatibility.md](compatibility.md).

After the first version tag, archives will appear on the
[GitHub Releases](https://github.com/lucaswilliameufrasio/potoca/releases) page.
Each tagged release is expected to publish:

- `potoca-<version>-<platform>.tar.gz` for `linux-amd64`, `linux-arm64`,
  `darwin-amd64`, and `darwin-arm64`
- `SHA256SUMS.txt` listing every archive hash

Release archives also receive a build provenance attestation (GitHub's artifact
attestations) when published from a matching version tag.

## Verify the download

Pick the archive for your platform, then check it against `SHA256SUMS.txt`
before extracting.

```sh
VERSION=0.1.0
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
potoca doctor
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