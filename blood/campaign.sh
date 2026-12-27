#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
campaign="$PWD/target/blood-campaign/check"
mkdir -p "$campaign"
cp blood/caldir/diff.blood "$campaign/"
cat > "$campaign/package.blood" <<'PACKAGE'
Package { name: "caldir", toolchain: "0.0.24", caps: [] }
PACKAGE
cp blood/experiments/campaign_tests.blood.in "$campaign/campaign_tests.blood"
if [[ -n ${BLOOD_CC:-} ]]; then
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER="$BLOOD_CC"
fi
CALDIR_BLOOD_ORACLE="$campaign/corpus.blood" \
    cargo test --locked -p caldir-core --lib export_recurrence_oracle

if (( $# == 0 )); then
    CALDIR_BLOOD_ROWS="$campaign/corpus.json" CARGO_TARGET_DIR="$PWD/target" \
        cargo test --locked --manifest-path blood/experiments/reference/Cargo.toml \
        shrink_missing_tombstone -- --ignored --nocapture
fi

cd "$campaign"
if (( $# > 0 )); then
    blood test "$@"
else
    blood test --engine native -k 'all generated recurrence cases match Rust'
    blood test --engine vm --tag seeded --seeds 128
    expect_mutation() {
        local log=$1
        shift
        if blood test --engine vm "$@" > "$log" 2>&1; then
            echo "Missing cancellation escaped detection" >&2
            exit 1
        fi
        grep -q 'seed=1: assertion_failed' "$log" || { cat "$log" >&2; exit 1; }
    }
    expect_mutation mutation.log --tag mutation --seed 1
    replay=$(sed -n 's/^  reduced: //p' mutation.log)
    test -n "$replay"
    expect_mutation replay.log --replay "$replay"
    grep -q 'local0 = 0$' replay.log
    echo "Mutation reduced and replayed at case 0 with $replay"
fi
