#!/usr/bin/env bash
# Build a reproducible release archive for the host (or POTOCA_PLATFORM).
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

remap_build="${POTOCA_REMAP_PREFIX:-/potoca-build}"
export RUSTFLAGS="${RUSTFLAGS:-} -C strip=symbols \
  --remap-path-prefix=${HOME}=${remap_build}/home \
  --remap-path-prefix=${ROOT}=${remap_build}/src"

echo "dist: building potoca $VERSION for $platform"
cargo build --release --locked -p potoca-cli
(
  cd frontends/go
  CGO_ENABLED=0 GOTOOLCHAIN=local go build -trimpath -ldflags="-s -w" \
    -o "$ROOT/target/release/potoca-go-frontend" ./cmd/potoca-go-frontend
)

if [[ ! -f THIRD_PARTY_NOTICES.txt ]]; then
  echo "dist: THIRD_PARTY_NOTICES.txt missing (committed file required)" >&2
  exit 1
fi

STAGE="$ROOT/dist/stage/potoca-$VERSION-$platform"
rm -rf "$STAGE"
mkdir -p "$STAGE/bin"
install -m 755 target/release/potoca "$STAGE/bin/potoca"
install -m 755 target/release/potoca-go-frontend "$STAGE/bin/potoca-go-frontend"
install -m 644 LICENSE-MIT LICENSE-APACHE THIRD_PARTY_NOTICES.txt "$STAGE/"
printf '%s\n' "$VERSION" >"$STAGE/VERSION"

set_tree_mtime() {
  local epoch=$1
  local root=$2
  local touch_ts
  if date -u -d "@0" '+%Y' >/dev/null 2>&1; then
    touch_ts="$(TZ=UTC date -u -d "@${epoch}" +%Y%m%d%H%M.%S)"
  else
    touch_ts="$(TZ=UTC date -u -r "${epoch}" +%Y%m%d%H%M.%S)"
  fi
  while IFS= read -r path; do
    TZ=UTC touch -t "$touch_ts" "$path"
  done < <(find "$root" -depth -print)
}

set_tree_mtime "$SOURCE_DATE_EPOCH" "$STAGE"

mkdir -p dist
ARCHIVE="dist/potoca-$VERSION-$platform.tar.gz"
ARCHIVE_NAME="$(basename "$ARCHIVE")"
TAR_LIST="dist/tar-list.txt"
TMP_TAR="dist/archive.tar"
rm -f "$ARCHIVE" "$TAR_LIST" "$TMP_TAR" "${ARCHIVE}.sha256"

(
  cd dist/stage
  find "potoca-$VERSION-$platform" -type f -print | LC_ALL=C sort
) >"$TAR_LIST"

tar_bin="${POTOCA_TAR:-tar}"
if [[ ! -x "$tar_bin" ]] && command -v "$tar_bin" >/dev/null 2>&1; then
  tar_bin="$(command -v "$tar_bin")"
fi

if ! "$tar_bin" --version 2>/dev/null | grep -qi gnu; then
  # bsdtar (macOS and libarchive on Linux)
  COPYFILE_DISABLE=1 "$tar_bin" -C dist/stage -cf "$TMP_TAR" \
    --uid=0 --gid=0 --uname=root --gname=wheel \
    -n \
    -T "$TAR_LIST"
else
  "$tar_bin" -C dist/stage -cf "$TMP_TAR" \
    --owner=0 --group=0 --numeric-owner \
    --sort=name \
    --no-recursion \
    -T "$TAR_LIST"
fi

# Omit gzip timestamp (portable reproducibility).
GZIP=-n gzip -nf9 -c "$TMP_TAR" >"$ARCHIVE"
rm -f "$TMP_TAR"

sha256_digest() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$@"
  else
    shasum -a 256 "$@"
  fi
}

(
  cd dist
  sha256_digest "$ARCHIVE_NAME" | tee "${ARCHIVE_NAME}.sha256"
)
echo "dist: wrote $ARCHIVE"