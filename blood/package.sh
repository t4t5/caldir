#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"
dist=$PWD/../target/blood-dist
mkdir -p "$dist"
archives=()
for package in icalendar rrule; do
    version=$(awk -F'"' '/version:/ {print $2}' "$package/package.blood")
    [[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
    archive="$package-$version.tar.gz"
    tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner \
        -cf - "$package"/{LICENSE,README.md,*.blood} | gzip -n > "$dist/$archive"
    archives+=("$archive")
done
bash check-packages.sh "$dist/${archives[0]}" "$dist/${archives[1]}"
cd "$dist"
sha256sum "${archives[@]}" > SHA256SUMS
sha256sum -c SHA256SUMS
