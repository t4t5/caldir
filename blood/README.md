# Caldir in Blood

The experimental Linux `caldir` implements the project's 17 commands in Blood 0.0.24 and uses the existing provider protocol. **Use disposable fixtures only.** It reads the normal Caldir configuration and can change or delete remote events. The [evaluation](EVALUATION.md) records which behaviors have been compared with Rust and where they differ. The Rust product and release workflow remain separate.

## Try it on hal-1

From the worktree root, with Rust installed, run the following commands. The first build needs access to the Nix cache, the locked Rust dependencies and the pinned Blood `time` and `toml` packages. Calendar operations use only local fixtures.

```sh
export NIX_CONFIG='extra-experimental-features = nix-command flakes'
nix-shell blood/shell.nix --run 'bash blood/verify.sh'
bash blood/demo.sh --cli
target/blood-cli/caldir --help
```

[`demo.sh --cli`](demo.sh) isolates HOME, XDG configuration and provider storage and restricts PATH to the Rust fixture provider. It seeds two local and four remote events, creates “Review notes” with a reminder, runs `sync`, checks for an empty `status` and verifies six visible occurrences through `events --json`. It removes all temporary state on exit. The demo needs Bash and jq.

## Building the Linux CLI

```sh
nix-shell blood/shell.nix --run 'bash blood/build-cli.sh'
nix-shell blood/shell.nix --run 'bash blood/verify-cli.sh'
```

The first command builds `target/blood-cli/caldir`. [The build script](build-cli.sh) uses Python and the Rust CLI to embed the version, help text and five completion scripts in a temporary Blood entry point. The executable handles commands in Blood without running the Rust CLI or Python. Providers remain separate programs on PATH. Set `TZ` to an IANA zone when the local zone cannot be identified. The Linux CLI uses system zoneinfo first and embeds the build host's IANA files as a fallback. The build requires zoneinfo under `/etc/zoneinfo` or `/usr/share/zoneinfo`. The explicit-path harness reads system data only.

The second command rebuilds the CLI and runs the focused integration suite, including a loopback listener for simulated provider sign-in. The full verification above includes this suite. No account is required. Do not run `update` on the experimental installation. It uses curl, tar and gzip to install upstream releases, which currently replace the Blood binary with Rust. The tests substitute a local archive and a temporary installation.

## Recurrence and timezone comparison

The default verification runs the generated comparisons. Enable the public fixture tests with the following command.

```sh
export NIX_CONFIG='extra-experimental-features = nix-command flakes'
nix-shell blood/shell.nix --arg corpus true --run 'bash blood/verify.sh'
```

Nix fetches hash-pinned test data from [icalendar 6.3.2](https://github.com/collective/icalendar/tree/v6.3.2) and [recurring-ical-events 3.9.0](https://github.com/niccokunzmann/python-recurring-ical-events/tree/v3.9.0). The tests read ICS files offline and never execute upstream package code. [calendar_corpus.py](calendar_corpus.py) uses temporary calendar directories and the UTC Rust reference. It writes comparison reports under `target/blood-*-differences.json` and lists shared rejections in `target/blood-fixtures-rejected.json`. See [evaluation results and limits](EVALUATION.md#recurrence-and-timezone-comparison).

## Explicit-path fixture harness

The full verification also builds `target/caldir-blood-release` for inspecting sync plans and individual files.

```sh
bash blood/demo.sh
target/caldir-blood-release list blood/fixtures/complex.ics
target/caldir-blood-release roundtrip < blood/fixtures/complex.ics
PATH="$PWD/target/debug/examples" target/caldir-blood-release preview blood/fixtures/local.ics
```

Without `--cli`, [the demo](demo.sh) uses the same isolated setup, pulls four changes, pushes one, checks for an empty plan and prints five saved identities. The harness takes explicit paths and leaves the global Caldir configuration alone. Running any provider command outside the demo environment can reach an installed provider and its credentials.

| Command | Effect |
| --- | --- |
| `calendars ROOT` | List non-hidden calendar directories and their provider and read-only settings. |
| `import DIR FILE` | Split a VCALENDAR into one ICS file per VEVENT, preserving shared components. Existing identities fail validation. |
| `status DIR` | Fetch the provider window and report both directions as JSON. |
| `pull DIR` | Apply incoming creates, updates and deletes to the directory. |
| `push DIR` | Send outgoing changes, then save provider responses and assigned UIDs. |

Local-only directories need no metadata. Connected calendars read `.caldir/config.toml`. The `[remote]` table selects `caldir-provider-NAME` through its `provider` field. The remaining fields go into each request’s parameters. A top-level `read_only = true` blocks import and push. Use the same storage environment for each call.

Status, pull and push accept `--from YYYY-MM-DD`, `--to YYYY-MM-DD` and `--tz Europe/Stockholm`. The default interval spans 365 days on either side of today. The final day is inclusive. The provider receives an exclusive upper bound. Use `--from start` for the Unix epoch. The zone defaults to TZ, then /etc/localtime, then UTC.

Reports show the plan before application and the number applied. Status and `--dry-run` call list_events without writing local state or sending provider changes. Push requires `--force` for ten or more creates or ten or more deletes. Updates preserve existing filenames. New files use local dates or a recurring prefix, an ASCII slug and a suffix on collision.

### State and recovery

Successful writes save full ICS bases under `.caldir/state/bases/` and retain identities in `known_event_ids` after deletion. Blood and Rust can use this history in turn. The Blood lock coordinates connected-calendar writes only between Blood processes. Avoid concurrent editors and Rust syncs. A batch can partially succeed.

A provider rejection leaves other changes eligible to run. An interrupted request, malformed reply or local failure after a request can leave `.caldir/state/pending-push.json` containing the attempted command and ICS. Check `pending_push` in status. Compare the marker, the remote fixture and the local file, reconcile the result including any assigned UID, and remove the marker only after resolving the discrepancy. Further writes to that connected calendar stop while it exists. Rust does not check the marker. For a disposable demo, start again with a fresh fixture.

### Read-only harness commands

`list` reads calendar directories or individual VCALENDAR files and emits JSON with the projected VEVENTs. `roundtrip` accepts a single VCALENDAR on stdin and writes normalized ICS. `preview` starts only `caldir-provider-blood-fixture` from PATH, sends one JSON `list_events` request, closes stdin and checks the response, exit status and five-second timeout. The bundled provider uses Caldir’s Rust RPC handler and embedded fixtures. Preview assumes an empty history, treats local fixtures as in-window and fetches the fixed 1970–2100 range. Only incoming changes are shown. These commands never apply changes.

### Diff a snapshot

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
nix-shell blood/shell.nix --run 'bash blood/bench.sh --cli'
nix-shell blood/shell.nix --run 'bash blood/bench.sh --sync'
nix-shell blood/shell.nix --run 'bash blood/bench.sh'
nix-shell blood/shell.nix --arg cross true --run 'bash blood/cross.sh'
nix-shell blood/shell.nix --run 'bash blood/package.sh'
```

`verify.sh` checks the standalone packages, VM and native tests, debug and release parity, isolated provider reads and writes, shared Rust and Blood state, raw snapshots, sync histories, the 160-case matrix and deliberate fault detection. `bench.sh --cli` compares both release CLIs against the same writable local provider. `bench.sh --sync` repeats the comparison with the explicit-path Blood harness. `bench.sh` times fresh processes, release builds and edits in temporary source copies.

`cross.sh` builds static Linux binaries for x86-64 and ARM64 and runs the ARM64 checks under QEMU. It compares harness output and exercises import, push, event creation, JSON output and sync through a local echo provider. The optional cross shell may build a musl sysroot on first use. Linux archives include fixtures and notices. Provider executables ship separately.

`package.sh` creates versioned MIT source archives for [icalendar](icalendar/README.md), [rrule](rrule/README.md) and [tzid](tzid/README.md), extracts each into a clean directory, runs its tests and builds [a separate consumer](experiments/consumer.blood.in) against all three. Archives and checksum lists live under `target/blood-dist/`. Each library directory can be tagged in its own Git repository or consumed as a workspace member. The scripts never publish.

## Reproduce the deliberate failure

The following commands intentionally fail in the Nix shell. The mutation removes incoming cancellation creates only in the test harness. The second command runs the reduced case directly.

```sh
bash blood/campaign.sh --engine vm --tag mutation --seed 1
cd target/blood-campaign/check
blood test --engine vm --replay 'bt1_50_caldir.seeded recurrence parity without tombstones_1_z3'
```

Use `bash blood/campaign.sh` for the passing check that verifies detection and replay. The VM uses a test-only generated oracle under `target/blood-campaign/check`. The independent native runner in `evaluate.py` generates new histories and runs both implementations on their raw inputs.
