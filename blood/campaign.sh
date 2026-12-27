#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
campaign="$PWD/target/blood-campaign"
mkdir -p "$campaign"
cp blood/{diff.blood,package.blood,main.blood,ics.blood,provider.blood} "$campaign/"
cp blood/experiments/campaign_tests.blood.in "$campaign/campaign_tests.blood"
if [[ -n ${BLOOD_CC:-} ]]; then
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER="$BLOOD_CC"
fi
CALDIR_BLOOD_ORACLE="$campaign/corpus.blood" \
    cargo test --locked -p caldir-core --lib export_recurrence_oracle

cd "$campaign"
if (( $# > 0 )); then
    blood test "$@"
else
    blood test --engine native -k 'all generated recurrence cases match Rust'
    blood test --engine vm --tag seeded --seeds 128
fi
