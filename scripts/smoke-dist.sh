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

created_extract_root=false
if [[ -n "${SMOKE_ROOT:-}" ]]; then
  extract_root="$SMOKE_ROOT"
else
  extract_root="$(mktemp -d /tmp/potoca-smoke.XXXXXX)"
  created_extract_root=true
fi

cleanup() {
  if [[ "$created_extract_root" == true ]]; then
    rm -rf "$extract_root"
  fi
}
trap cleanup EXIT

members="$(tar -tzf "$archive")"
dupes="$(printf '%s\n' "$members" | LC_ALL=C sort | uniq -d)"
if [[ -n "$dupes" ]]; then
  echo "smoke-dist: archive has duplicate member names:" >&2
  printf '%s\n' "$dupes" | head -20 >&2
  exit 1
fi

tar -xzf "$archive" -C "$extract_root"
stage="$(find "$extract_root" -mindepth 1 -maxdepth 1 -type d | head -1)"
bindir="$stage/bin"
export PATH="$bindir:$PATH"

check_no_home_leak() {
  local binpath=$1
  local bad
  bad="$(strings "$binpath" | grep -E '/home/[^/]+/|/Users/[^/]+/' \
    | grep -v '/potoca-build/home/' || true)"
  if [[ -n "${HOME:-}" ]]; then
    local extra
    extra="$(strings "$binpath" | grep -F "$HOME" || true)"
    if [[ -n "$extra" ]]; then
      bad="$(printf '%s\n%s' "$bad" "$extra" | sed '/^$/d' | LC_ALL=C sort -u)"
    fi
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