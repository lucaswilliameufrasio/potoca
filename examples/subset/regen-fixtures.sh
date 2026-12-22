#!/bin/sh
# Regenerates the IR fixtures used by the Rust unit and golden tests from the
# example packages. Usage: regen-fixtures.sh <potoca-go-frontend binary>
set -eu
cd "$(dirname "$0")"
fe=$1
crates=../../crates
extract() { "$fe" extract -dir . -package "$1" -type "$2" ${4:+-methods "$4"} > "$3"; }
# Large modules are stored on one line.
compact() { extract "$1" "$2" /dev/stdout | tr -d '\n' | sed 's/  */ /g' > "$3"; }
compact ./calls/semantics Log $crates/potoca-ir/tests/fixtures/calls.ir.json
extract ./calls/buggy Stock $crates/potoca-tlaplus/tests/fixtures/calls.ir.json Reserve,Release
compact ./values/semantics Board $crates/potoca-ir/tests/fixtures/values.ir.json
compact ./values/semantics Failures $crates/potoca-ir/tests/fixtures/errors.ir.json
extract ./values/buggy Desk $crates/potoca-tlaplus/tests/fixtures/values.ir.json Place,SetQuota,Snapshot
compact ./slices/semantics Bag $crates/potoca-ir/tests/fixtures/slices.ir.json
compact ./slices/semantics SelfCheck $crates/potoca-ir/tests/fixtures/slices-selfcheck.ir.json
extract ./slices/buggy Queue $crates/potoca-tlaplus/tests/fixtures/slices.ir.json Push,Peek
