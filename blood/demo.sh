#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
bin="$PWD/target/caldir-blood-release"
providers="$PWD/target/debug/examples"
if [[ ! -x $bin || ! -x $providers/caldir-provider-blood-fixture ]]; then
    echo 'Run bash blood/verify.sh in the Nix shell first.' >&2
    exit 1
fi

work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
calendar="$work/calendars/work"
mkdir -p "$work/home" "$work/config" "$work/provider/events" "$calendar/.caldir"
printf '[remote]\nprovider = "blood-fixture"\nfixture_id = "writable"\n' > "$calendar/.caldir/config.toml"

run_fixture() {
    env -i PATH="$providers" HOME="$work/home" XDG_CONFIG_HOME="$work/config" TZ=UTC \
        CALDIR_PROVIDER_STORAGE_DIR="$work/provider" "$bin" "$@"
}

run_fixture import "$calendar" blood/fixtures/local.ics >/dev/null
run_fixture import "$work/provider/events" blood/fixtures/remote.ics >/dev/null
if [[ ${1:-} == --cli ]]; then
    bin="$PWD/target/blood-cli/caldir"
    mkdir -p "$work/config/caldir"
    printf 'calendar_dir = "%s"\ndefault_calendar = "work"\n' "$work/calendars" > "$work/config/caldir/config.toml"
    dates=(--from 2026-01-01 --to 2026-01-31)
    run_fixture calendars
    run_fixture new "Review notes" -s 2026-01-08T14:00 -d 30m -r 10m
    run_fixture sync "${dates[@]}"
    run_fixture status "${dates[@]}" | tee "$work/status"
    grep -q 'No changes' "$work/status"
    run_fixture events "${dates[@]}"
    run_fixture events --json "${dates[@]}" | jq -e 'length == 6 and any(.title == "Review notes")' >/dev/null
    exit
fi
for step in status pull push status; do
    report=$(run_fixture "$step" "$calendar" --from 2026-01-01 --to 2026-01-31)
    jq -r --arg step "$step" '
        "\($step)    \(.incoming | length) incoming    \(.outgoing | length) outgoing    \(.applied) applied",
        (if $step == "status" then (.incoming + .outgoing)[] |
            "    \(.action) \(.id.uid) \(.id.recurrence_id // "")" else empty end)
    ' <<<"$report"
done
jq -e '.incoming == [] and .outgoing == [] and .pending_push == false' <<<"$report" >/dev/null
echo 'Synced event identities'
cat "$calendar/.caldir/state/known_event_ids"
printf '\n'
