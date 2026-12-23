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

# `doctor` needs a project. The second check runs a real verification with
# only the binaries of the archive.
project="$extract_root/project"
mkdir -p "$project"
printf 'module smoke\n\ngo 1.27\n' >"$project/go.mod"
cat >"$project/counter.go" <<'GO'
package smoke

type Counter struct{ N int }

func (c *Counter) Add() {
	if c.N < 3 {
		c.N++
	}
}
GO
potoca -C "$project" init
rm -f "$project"/.potoca/contracts/*.yaml
contract() {
  printf 'version: 1\ntarget: { language: go, package: ., type: Counter }\nactions: [Add]\ninvariants:\n  - name: Limit\n    assert: N <= %s\n' "$1" \
    >"$project/.potoca/contracts/counter.proof.yaml"
}
potoca -C "$project" doctor
contract 3
potoca -C "$project" verify
contract 2
status=0
potoca -C "$project" verify || status=$?
if [[ "$status" -ne 1 ]]; then
  echo "smoke-dist: a broken contract must exit with 1, got $status" >&2
  exit 1
fi
echo "smoke-dist: ok"
