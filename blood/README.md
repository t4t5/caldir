# Caldir in Blood

This is a read-only port of Caldir’s diff and fixture preview to Blood 0.0.24. The [evaluation](EVALUATION.md) records the migration decision, measured results and gaps. The Rust product and release workflow remain separate.

## Try it on hal-1

From the worktree root, with Rust installed, run the following commands. The first build needs access to the Nix cache, the locked Rust dependencies and the pinned Blood `time` package. Calendar operations use only local fixtures.

```sh
export NIX_CONFIG='extra-experimental-features = nix-command flakes'
nix-shell blood/shell.nix --run 'bash blood/verify.sh'
target/caldir-blood-release list blood/fixtures/complex.ics
target/caldir-blood-release roundtrip < blood/fixtures/complex.ics
PATH="$PWD/target/debug/examples" target/caldir-blood-release preview blood/fixtures/local.ics
```

`list` reads one or more VCALENDAR files and emits JSON with the projected VEVENTs. `roundtrip` accepts a single VCALENDAR on stdin and writes normalized ICS. `preview` starts only `caldir-provider-blood-fixture` from PATH, sends one JSON `list_events` request, closes stdin and checks the response, exit status and five-second timeout. The bundled provider uses Caldir’s Rust RPC handler and embedded fixtures. Preview assumes an empty history, treats local fixtures as in-window and fetches the fixed 1970–2100 range. Only incoming changes are shown. These commands never apply changes.

## Diff a snapshot

`raw-diff` consumes a JSON array of snapshots and returns one ordered incoming and outgoing plan for each. Each local file, remote item and full base must contain exactly one VEVENT. Use Unix seconds for the half-open window and seconds plus nanoseconds for file mtimes. The remote array represents the provider’s already filtered response. Set `window.local_zone` to an IANA name for DATE and floating times. It defaults to UTC.

```sh
target/caldir-blood-release raw-diff <<'JSON'
[{
  "local": [],
  "remote": ["BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:a\r\nDTSTAMP:20260101T000000Z\r\nDTSTART:20260110T090000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"],
  "known": [],
  "bases": [],
  "window": {"from":1767225600,"to":1769904000,"local_zone":"Europe/Stockholm"}
}]
JSON
```

This returns an incoming create at remote index 0. A local item has shape `{"ics":"…","modified":{"seconds":1767225600,"nanos":0}}`. A known ID has shape `{"uid":"a","recurrence_id":null}`. Stored recurrence IDs accept DATE, floating, UTC and `TZID=Europe/Stockholm:20260110T100000` values. Full bases are ICS strings and take precedence over known IDs. Changes refer to zero-based local and remote indexes, carry the resulting visibility and use null for an absent side. A malformed batch fails as a unit. Each input file or stdin batch is limited to 16 MiB.

`diff` is the lower-level test interface. It accepts normalized snapshots from [the Rust parity adapter](../caldir-core/src/diff/blood_parity.rs). Rust supplies event equivalence classes, recurrence identity, window membership and history. Blood chooses changes. The `raw-diff` command derives those inputs from ICS, mtimes and the requested window.

## Reproduce the evaluation

```sh
nix-shell blood/shell.nix --run 'bash blood/bench.sh'
nix-shell blood/shell.nix --arg cross true --run 'bash blood/cross.sh'
nix-shell blood/shell.nix --run 'bash blood/package.sh'
```

`verify.sh` checks the standalone packages, VM and native tests, debug and release parity, isolated provider behavior, raw snapshots, sync histories, the 160-case matrix and deliberate fault detection. `bench.sh` times fresh processes, release builds and edits in temporary source copies. `cross.sh` builds static Linux binaries for x86-64 and ARM64, verifies the latter under QEMU and checks both against native output. The optional cross shell may build a musl sysroot on first use. Linux archives include fixtures and notices. Preview needs the separate fixture provider.

`package.sh` creates versioned MIT source archives for [icalendar](icalendar/README.md) and [rrule](rrule/README.md), extracts each into a clean directory, runs its tests and builds [a separate consumer](experiments/consumer.blood.in) against both. Archives and checksum lists live under `target/blood-dist/`. Each library directory can be tagged in its own Git repository or consumed as a workspace member. The scripts never publish.

## Reproduce the deliberate failure

The following commands intentionally fail in the Nix shell. The mutation removes incoming cancellation creates only in the test harness. The second command runs the reduced case directly.

```sh
bash blood/campaign.sh --engine vm --tag mutation --seed 1
cd target/blood-campaign/check
blood test --engine vm --replay 'bt1_50_caldir.seeded recurrence parity without tombstones_1_z3'
```

Use `bash blood/campaign.sh` for the passing check that verifies detection and replay. The VM uses a test-only generated oracle under `target/blood-campaign/check`. The independent native runner in `evaluate.py` generates new histories and runs both implementations on their raw inputs.
