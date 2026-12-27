#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"
: "${BLOOD_MUSL_SYSROOT:?use nix-shell blood/shell.nix --arg cross true}"
dist=$PWD/../target/blood-dist
mkdir -p "$dist"
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
bash build-cli.sh --cross
blood pkg fetch --frozen
blood build caldir.main --release -o "$work/native"
export BLOOD_CLANG="$BLOOD_CC"
export BLOOD_CC="$PWD/experiments/cross-cc.sh"
"$work/native" list fixtures/complex.ics > "$work/expected"
python3 -B -c 'import evaluate, json; print(json.dumps([*evaluate.golden(), *evaluate.local_day("Europe/Stockholm")]))' > "$work/request"
"$work/native" raw-diff < "$work/request" > "$work/diffs"
printf '#!%s\n' "$(command -v python3)" > "$work/caldir-provider-check"
cat >> "$work/caldir-provider-check" <<'PY'
import json, sys
request = json.load(sys.stdin)
assert request["command"] in ("list_events", "create_event")
print(json.dumps({"status": "success", "data": request["params"].get("event", [])}))
PY
chmod 700 "$work/caldir-provider-check"
archives=()
for arch in x86_64 aarch64; do
    triple=$arch-unknown-linux-musl
    name=caldir-blood-0.1.0-$triple
    dir=$work/$name
    mkdir -p "$dir"
    blood build caldir.main --release --target "$triple" -o "$dir/caldir-blood"
    cp "../target/blood-cli/$triple/caldir" "$dir/"
    cp ../LICENSE "$dir/"
    cp -R fixtures "$dir/"
    mkdir "$dir/blood-notices"
    cp "$BLOOD_NOTICES"/* "$dir/blood-notices/"
    cp "$MUSL_COPYRIGHT" "$dir/MUSL-COPYRIGHT"
    cat > "$dir/README.md" <<'README'
# Caldir Blood offline evaluation

This experimental CLI requires Linux. Use only with disposable fixtures. Import, pull and push can change files and push can change remote events. The provider commands require a separate executable on PATH. No provider is bundled. The caldir binary reads the standard config and includes a fallback snapshot of IANA zoneinfo. Its update command installs upstream releases, which currently ship the Rust CLI. The caldir-blood binary is the explicit-path test harness and uses system zoneinfo.

```sh
./caldir-blood list fixtures/complex.ics
./caldir-blood roundtrip < fixtures/local.ics
calendar=$(mktemp -d)
./caldir-blood import "$calendar" fixtures/local.ics
./caldir-blood list "$calendar"
mkdir -p "$calendar/home/caldir"
mkdir -p "$calendar/home/caldir/personal"
HOME="$calendar/home" XDG_CONFIG_HOME="$calendar/home/.config" TZ=UTC ./caldir new Fixture -s 2026-01-05
HOME="$calendar/home" XDG_CONFIG_HOME="$calendar/home/.config" TZ=UTC ./caldir events --from 2026-01-01 --to 2026-01-31
```
README
    runner=()
    if [[ $arch == aarch64 ]]; then runner=(qemu-aarch64); fi
    "${runner[@]}" "$dir/caldir-blood" list fixtures/complex.ics | cmp "$work/expected" -
    "${runner[@]}" "$dir/caldir-blood" raw-diff < "$work/request" | cmp "$work/diffs" -
    calendar="$work/$arch"
    mkdir -p "$calendar/.caldir"
    printf '[remote]\nprovider="check"\n' > "$calendar/.caldir/config.toml"
    TZ=UTC "${runner[@]}" "$dir/caldir-blood" import "$calendar" fixtures/local.ics | jq -e 'length == 2' >/dev/null
    TZ=UTC PATH="$work:$PATH" "${runner[@]}" "$dir/caldir-blood" push "$calendar" --from 2026-01-01 --to 2026-01-31 |
        jq -e '.applied == 2' >/dev/null
    test "$(find "$calendar/.caldir/state/bases" -name '*.ics' | wc -l)" -eq 2
    (
        export HOME="$work/$arch-home" TZ=UTC XDG_CONFIG_HOME="$work/$arch-config"
        mkdir -p "$HOME/caldir/work/.caldir"
        cp "$calendar/.caldir/config.toml" "$HOME/caldir/work/.caldir/"
        export PATH="$work:$PATH"
        "${runner[@]}" "$dir/caldir" new Example -s 2026-01-04T16:30 >/dev/null
        "${runner[@]}" "$dir/caldir" events --json --from 2026-01-01 --to 2026-01-31 |
            jq -e 'length == 1 and .[0].title == "Example"' >/dev/null
        "${runner[@]}" "$dir/caldir" sync -c work --from 2026-01-01 --to 2026-01-31 | grep -q 'Pushed: 1 created'
        test "$(find "$HOME/caldir/work/.caldir/state/bases" -name '*.ics' | wc -l)" -eq 1
        cat > "$HOME/caldir/work/weekday.ics" <<'ICS'
BEGIN:VCALENDAR
VERSION:2.0
PRODID:Caldir test
BEGIN:VEVENT
UID:last-weekday
DTSTAMP:20260101T000000Z
DTSTART;TZID=Eastern Standard Time:20260130T090000
RRULE:FREQ=MONTHLY;COUNT=3;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1
END:VEVENT
END:VCALENDAR
ICS
        "${runner[@]}" "$dir/caldir" events --json --from 2026-02-01 --to 2026-03-31 |
            jq -e 'map(.start) == ["2026-02-27T09:00:00-05:00","2026-03-31T09:00:00-04:00"]' >/dev/null
    )
    tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner -C "$work" -cf - "$name" |
        gzip -n > "$dist/$name.tar.gz"
    archives+=("$name.tar.gz")
done
(
    cd "$dist"
    sha256sum "${archives[@]}" > LINUX-SHA256SUMS
    sha256sum -c LINUX-SHA256SUMS
)
