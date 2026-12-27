#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
export CARGO_TARGET_DIR="$PWD/target"
if [[ -n ${BLOOD_CC:-} ]]; then
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER="$BLOOD_CC"
fi
bash blood/build-cli.sh
cargo build --locked -p caldir-core --example caldir-provider-blood-fixture
export CALDIR_CLI_BIN="$PWD/target/blood-cli/caldir"
scratch=$(mktemp -d "$PWD/target/cli-oracle.XXXXXXXX")
trap 'rm -rf -- "$scratch"' EXIT
cp -r Cargo.toml Cargo.lock caldir-* "$scratch/"
# Only pin the host time zone and select the executable under test.
python3 - "$scratch/caldir-cli" <<'PY'
from pathlib import Path
import sys

root = Path(sys.argv[1])
manifest = root / "Cargo.toml"
manifest.write_text(manifest.read_text().replace('name = "caldir"', 'name = "caldir-utc"'))
for cmd in ["events", "invites", "rsvp", "week", "today"]:
    source = root / "src/commands" / f"{cmd}.rs"
    source.write_text(source.read_text().replace("iana_time_zone::get_timezone()?", 'String::from("UTC")'))
for source in (root / "tests").glob("*.rs"):
    source.write_text(source.read_text().replace('env!("CARGO_BIN_EXE_caldir")', 'std::env::var("CALDIR_CLI_BIN").unwrap()'))
PY
cargo test --locked --manifest-path "$scratch/Cargo.toml" -p caldir-cli --test new_command --test error_reporting
export CALDIR_UTC_REF="$PWD/target/debug/caldir-utc"
python3 -B blood/cli_tests.py
python3 -B blood/calendar_corpus.py
if [[ -n ${CALDIR_ICAL_FIXTURES:-} || -n ${CALDIR_REC_FIXTURES:-} ]]; then
    python3 -B blood/calendar_corpus.py "${CALDIR_ICAL_FIXTURES:?}" "${CALDIR_REC_FIXTURES:?}"
fi
