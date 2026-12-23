#!/usr/bin/env bash
# Fail when go version -m on potoca-go-frontend disagrees with licenses/go-third-party.txt.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

NOTICE_FILE="licenses/go-third-party.txt"
BINARY="$ROOT/target/release/potoca-go-frontend"

if [[ ! -f "$NOTICE_FILE" ]]; then
  echo "check-go-third-party: missing $NOTICE_FILE" >&2
  exit 1
fi

if ! grep -q 'Go standard library (linked into potoca-go-frontend)' "$NOTICE_FILE"; then
  echo "check-go-third-party: $NOTICE_FILE must include Go standard library notice" >&2
  exit 1
fi

(
  cd frontends/go
  CGO_ENABLED=0 GOTOOLCHAIN=local go build -trimpath -ldflags="-s -w" \
    -o "$BINARY" ./cmd/potoca-go-frontend
)

expected="$(grep -E '^golang\.org/x/[^ ]+ v[^ ]+' "$NOTICE_FILE" | LC_ALL=C sort -u)"
actual="$(go version -m "$BINARY" | sed -n 's/^	dep	\([^	]*\)	\([^	]*\).*/\1 \2/p' | LC_ALL=C sort -u)"

if [[ "$expected" != "$actual" ]]; then
  echo "check-go-third-party: licenses/go-third-party.txt does not match linked modules" >&2
  echo "--- expected (from $NOTICE_FILE) ---" >&2
  printf '%s\n' "$expected" >&2
  echo "--- actual (go version -m) ---" >&2
  printf '%s\n' "$actual" >&2
  exit 1
fi

echo "check-go-third-party: ok"