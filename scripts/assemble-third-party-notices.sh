#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

RUST_OUT="target/third-party-rust.txt"
mkdir -p target
cargo about generate about.hbs --manifest-path Cargo.toml --workspace -o "$RUST_OUT"

{
  head -n 3 "$RUST_OUT"
  echo
  cat licenses/go-third-party.txt
  echo
  tail -n +5 "$RUST_OUT"
} >THIRD_PARTY_NOTICES.txt

echo "assembled THIRD_PARTY_NOTICES.txt"