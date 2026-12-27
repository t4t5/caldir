#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
export CARGO_TARGET_DIR="$PWD/target"
if [[ -n ${BLOOD_CC:-} ]]; then
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER="$BLOOD_CC"
fi
cargo build --release --locked --manifest-path blood/experiments/reference/Cargo.toml
cargo build --release --locked -p caldir-core --example caldir-provider-blood-fixture
(
    cd blood
    blood pkg fetch --frozen
    blood build caldir.main --release -o ../target/caldir-blood-release
    blood build caldir.measure.main --release -o ../target/blood-measure
)
python3 blood/benchmark.py
python3 blood/experiments/build-times.py
