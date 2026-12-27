#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
export CARGO_TARGET_DIR="$PWD/target"
if [[ -n ${BLOOD_CC:-} ]]; then
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER="$BLOOD_CC"
fi
cargo build --locked -p caldir-cli --bin caldir
out="$PWD/target/blood-cli"
cross_cc="$PWD/blood/experiments/cross-cc.sh"
mkdir -p "$out"
work=$(mktemp -d "$out/build.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
cp -r blood/{workspace.blood,package.lock,caldir,icalendar,rrule,tzid} "$work/"
HOME="$work" XDG_CONFIG_HOME="$work/.config" python3 -B blood/cli_assets.py target/debug/caldir > "$work/caldir/entry.blood"
python3 -B blood/zone_assets.py > "$work/caldir/bundled.blood"
cd "$work"
blood pkg fetch --frozen
blood check --frozen
blood lint
blood test --engine native -k "embedded TZif fallback"
blood build caldir.cli.main --release -o "$out/caldir"
if [[ ${1:-} == --cross ]]; then
    export BLOOD_CLANG="$BLOOD_CC"
    export BLOOD_CC="$cross_cc"
    for arch in x86_64 aarch64; do
        triple=$arch-unknown-linux-musl
        mkdir -p "$out/$triple"
        blood build caldir.cli.main --release --target "$triple" -o "$out/$triple/caldir"
    done
fi
