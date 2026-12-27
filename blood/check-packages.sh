#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"
mkdir -p ../target
scratch=$(mktemp -d "$PWD/../target/consumer.XXXXXXXX")
trap 'rm -rf -- "$scratch"' EXIT
for archive in "$@"; do tar -xzf "$archive" -C "$scratch"; done
for package in icalendar rrule tzid; do
    if (( $# == 0 )); then cp -R "$package" "$scratch/$package"; fi
    (
        cd "$scratch/$package"
        blood check
        blood test --engine vm
        blood test --engine native --skip-tag tape
    )
done
mkdir "$scratch/consumer"
cp experiments/consumer.blood.in "$scratch/consumer/main.blood"
cd "$scratch"
cat > workspace.blood <<'WORKSPACE'
Workspace {
    members: ["consumer", "icalendar", "rrule", "tzid"]
    toolchain: "0.0.24"
}
WORKSPACE
cat > consumer/package.blood <<'PACKAGE'
Package {
    name: "consumer"
    entry: "consumer.main"
    deps: [Dep { name: "icalendar", caps: [] }, Dep { name: "tzid", caps: [] }, Dep { name: "rrule", caps: [] }]
    caps: [.Stdio]
}
PACKAGE
blood build consumer.main -o "$scratch/example"
printf 'BEGIN:VCALENDAR\r\nVERSION:2.0\r\nEND:VCALENDAR\r\n' > expected
./example | cmp expected -
