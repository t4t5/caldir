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
