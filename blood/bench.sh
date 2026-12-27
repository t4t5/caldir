#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
export CARGO_TARGET_DIR="$PWD/target"
if [[ -n ${BLOOD_CC:-} ]]; then
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER="$BLOOD_CC"
fi
cargo build --release --locked -p caldir-core --example caldir-provider-blood-fixture
if [[ ${1:-} == --cli ]]; then
    bash blood/build-cli.sh
    cargo build --release --locked -p caldir-cli --bin caldir
    python3 -B blood/sync_bench.py --cli
    exit
fi
(
    cd blood
    blood pkg fetch --frozen
    blood build caldir.main --release -o ../target/caldir-blood-release
)
if [[ ${1:-} == --sync ]]; then
    cargo build --release --locked -p caldir-cli --bin caldir
    python3 -B blood/sync_bench.py
    exit
fi
cargo build --release --locked --manifest-path blood/experiments/reference/Cargo.toml
(cd blood && blood build caldir.measure.main --release -o ../target/blood-measure)
python3 blood/benchmark.py
python3 blood/experiments/build-times.py
