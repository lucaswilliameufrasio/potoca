#!/usr/bin/env bash
# Extract a dist archive outside the repository and run minimal smoke checks.
set -euo pipefail

if [[ $# -lt 1 ]]; then
  echo "usage: smoke-dist.sh <potoca-*.tar.gz>" >&2
  exit 1
fi

archive="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
if [[ ! -f "$archive" ]]; then
  echo "smoke-dist: archive not found: $archive" >&2
  exit 1
fi

extract_root="${SMOKE_ROOT:-$(mktemp -d /tmp/potoca-smoke.XXXXXX)}"
trap 'rm -rf "$extract_root"' EXIT

tar -xzf "$archive" -C "$extract_root"
stage="$(find "$extract_root" -mindepth 1 -maxdepth 1 -type d | head -1)"
bindir="$stage/bin"
export PATH="$bindir:$PATH"

check_no_home_leak() {
  local binpath=$1
  local bad
  bad="$(strings "$binpath" | grep -E '/home/[^/]+/|/Users/[^/]+/' \
    | grep -v '/potoca-build/home/' || true)"
  if [[ -n "${SMOKE_FORBID_PREFIX:-}" ]]; then
    bad="$(printf '%s\n' "$bad" | grep -F "${SMOKE_FORBID_PREFIX}/" || true)"
  fi
  if [[ -n "$bad" ]]; then
    echo "smoke-dist: $binpath embeds a builder path:" >&2
    printf '%s\n' "$bad" | head -5 >&2
    return 1
  fi
  return 0
}

for bin in potoca potoca-go-frontend; do
  if ! [[ -x "$bindir/$bin" ]]; then
    echo "smoke-dist: missing $bindir/$bin" >&2
    exit 1
  fi
  check_no_home_leak "$bindir/$bin"
done

potoca --version
potoca doctor