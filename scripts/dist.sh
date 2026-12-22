#!/usr/bin/env bash
# Build a release archive for the host (or POTOCA_PLATFORM) with reproducible metadata.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

if [[ -z "${SOURCE_DATE_EPOCH:-}" ]]; then
  SOURCE_DATE_EPOCH="$(git log -1 --format=%ct)"
fi
export SOURCE_DATE_EPOCH

VERSION="$(cargo metadata --format-version=1 --locked --no-deps \
  | jq -r '.packages[] | select(.name == "potoca-cli") | .version')"
if [[ -z "$VERSION" ]]; then
  echo "dist: could not read potoca-cli version from cargo metadata" >&2
  exit 1
fi

platform="${POTOCA_PLATFORM:-}"
if [[ -z "$platform" ]]; then
  os="$(uname -s)"
  arch="$(uname -m)"
  case "$os/$arch" in
    Linux/x86_64) platform=linux-amd64 ;;
    Linux/aarch64|Linux/arm64) platform=linux-arm64 ;;
    Darwin/x86_64) platform=darwin-amd64 ;;
    Darwin/arm64) platform=darwin-arm64 ;;
    *)
      echo "dist: unsupported host $os/$arch (set POTOCA_PLATFORM)" >&2
      exit 1
      ;;
  esac
fi

export RUSTFLAGS="${RUSTFLAGS:-} -C strip=symbols"

echo "dist: building potoca $VERSION for $platform"
cargo build --release --locked -p potoca-cli
(
  cd frontends/go
  CGO_ENABLED=0 GOTOOLCHAIN=local go build -trimpath -ldflags="-s -w" \
    -o "$ROOT/target/release/potoca-go-frontend" ./cmd/potoca-go-frontend
)

if [[ ! -f THIRD_PARTY_NOTICES.txt ]]; then
  echo "dist: THIRD_PARTY_NOTICES.txt missing; run 'make third-party-notices' first" >&2
  exit 1
fi

STAGE="$ROOT/dist/stage/potoca-$VERSION-$platform"
rm -rf "$STAGE"
mkdir -p "$STAGE/bin"
install -m 755 target/release/potoca "$STAGE/bin/potoca"
install -m 755 target/release/potoca-go-frontend "$STAGE/bin/potoca-go-frontend"
install -m 644 LICENSE-MIT LICENSE-APACHE THIRD_PARTY_NOTICES.txt "$STAGE/"
printf '%s\n' "$VERSION" >"$STAGE/VERSION"

mkdir -p dist
ARCHIVE="dist/potoca-$VERSION-$platform.tar.gz"
rm -f "$ARCHIVE"

(
  cd dist/stage
  tar -czf "$ROOT/$ARCHIVE" \
    --owner=0 --group=0 --numeric-owner \
    --mtime="@${SOURCE_DATE_EPOCH}" \
    --sort=name \
    "potoca-$VERSION-$platform"
)

sha256sum "$ARCHIVE" | tee "${ARCHIVE}.sha256"
echo "dist: wrote $ARCHIVE"