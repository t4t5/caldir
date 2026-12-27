#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
root=$PWD
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT

mkdir -p "$root/target" "$scratch/home" "$scratch/config" "$scratch/calendars"
cp blood/fixtures/local.ics "$scratch/calendars/local.ics"
(
    cd blood
    blood check
    blood test --engine vm
    blood test --engine native
    blood build -o "$root/target/caldir-blood"
    blood build --release -o "$root/target/caldir-blood-release"
)

if [[ -n ${BLOOD_CC:-} ]]; then
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER="$BLOOD_CC"
fi

cargo test --locked -p caldir-core --lib -- diff::
cargo build --locked -p caldir-core --example caldir-provider-blood-fixture --target-dir "$root/target"

for bin in "$root/target/caldir-blood" "$root/target/caldir-blood-release"; do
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

cmp blood/fixtures/local.ics "$scratch/calendars/local.ics"
test -z "$(find "$scratch/home" "$scratch/config" -mindepth 1 -print -quit)"
echo "Blood tests, Rust parity and offline provider preview passed"
