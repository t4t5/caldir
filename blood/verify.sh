#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
root=$PWD
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT

mkdir -p "$root/target" "$scratch/home" "$scratch/config" "$scratch/calendars"
cp blood/fixtures/local.ics "$scratch/calendars/local.ics"
bash blood/package.sh
(
    cd blood
    blood pkg fetch --frozen
    blood check --frozen
    blood lint
    blood test --engine vm
    blood test --engine vm --tag tape --seeds 512
    blood test --engine native --skip-tag tape
    blood build caldir.main -o "$root/target/caldir-blood"
    blood build caldir.main --release -o "$root/target/caldir-blood-release"
)

if [[ -n ${BLOOD_CC:-} ]]; then
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER="$BLOOD_CC"
fi

export CARGO_TARGET_DIR="$root/target"
cargo test --locked -p caldir-core --lib -- diff::
cargo build --release --locked --manifest-path blood/experiments/reference/Cargo.toml
cargo build --locked -p caldir-core --example caldir-provider-blood-fixture --target-dir "$root/target"
cargo build --locked -p caldir-cli --bin caldir

for bin in "$root/target/caldir-blood" "$root/target/caldir-blood-release"; do
    CALDIR_BLOOD_BIN="$bin" python3 -B blood/sync_tests.py
    CALDIR_BLOOD_BIN="$bin" cargo test --locked -p caldir-core --lib diff::calendar_diff
    "$bin" list "$scratch/calendars/local.ics" | jq -e '
        length == 2 and .[0].summary == "Local fixture with a folded title"
    ' > /dev/null
    env -i PATH="$root/target/debug/examples" HOME="$scratch/home" \
        XDG_CONFIG_HOME="$scratch/config" CALDIR_PROVIDER_STORAGE_DIR="$scratch/config/provider" \
        "$bin" preview "$scratch/calendars/local.ics" | jq -e '
        (.incoming | map(.action)) == ["update", "create", "create", "create"] and
        (.incoming | map(.remote)) == [3, 0, 1, 2] and
        .incoming[0].visibility == "confidential" and
        .remote[1].event.cancelled and
        .remote[1].event.id.recurrence_id == "20260106T120000Z"
    ' > /dev/null
    if env -i PATH="$scratch" HOME="$scratch/home" XDG_CONFIG_HOME="$scratch/config" \
        "$bin" preview > "$scratch/failure.out" 2> "$scratch/failure.err"; then
        echo "preview unexpectedly succeeded without a provider" >&2
        exit 1
    fi
    test ! -s "$scratch/failure.out"
done

python3 blood/evaluate.py
if [[ -n ${CALDIR_ICAL_FIXTURES:-} || -n ${CALDIR_REC_FIXTURES:-} ]]; then
    python3 -B blood/calendar_corpus.py --sync "${CALDIR_ICAL_FIXTURES:?}" "${CALDIR_REC_FIXTURES:?}"
fi
bash blood/campaign.sh
bash blood/verify-cli.sh
cmp blood/fixtures/local.ics "$scratch/calendars/local.ics"
test -z "$(find "$scratch/home" "$scratch/config" -mindepth 1 -print -quit)"
echo "Blood tests, Rust parity and offline provider sync passed"
