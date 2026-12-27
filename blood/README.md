# Caldir in Blood

An experimental port of Caldir's calendar diff engine to Blood 0.0.24. Blood makes the sync decisions in both directions, including three-way comparison, deletion history, visibility inheritance, recurring overrides, cancellation tombstones, sequence fallback, and timestamp ties.

## Try it on hal-1

From the worktree root, with Rust and jq on PATH:

```sh
NIX_CONFIG='extra-experimental-features = nix-command flakes' \
  nix-shell blood/shell.nix --run 'bash blood/verify.sh'
```

The verification script runs Blood's tests in the VM and native engine, builds debug and release binaries, and checks both against Rust's CalendarDiff cases. It also runs the CLI and provider with a temporary HOME, config path, and calendar directory, verifies the resulting changes and a missing-provider failure, and checks that the fixture and config are untouched.

After verification, list the bundled local events or preview changes from the fixture provider:

```sh
target/caldir-blood list blood/fixtures/local.ics | jq
PATH="$PWD/target/debug/examples:$PATH" \
  target/caldir-blood preview blood/fixtures/local.ics | jq
```

The preview calls `caldir-provider-blood-fixture` using one JSON `list_events` request. Blood closes the child's stdin, checks the process status and RPC envelope, parses the returned ICS, and prints incoming changes with zero-based indexes into the displayed local and remote arrays. The Rust provider uses Caldir's normal RPC handler and serves embedded fixtures. The example uses no account, credentials, or network.

## Boundaries

The normalized `diff` command takes a JSON array of snapshots on stdin and emits an array of corresponding diffs. It consumes event equivalence classes excluding visibility, normalized recurrence IDs, window membership, timestamps and sequences, and known-ID or full-event bases. The parity adapter derives those inputs with the Rust model and resolves Blood's change indexes back to events for comparison against Rust, including visibility and ordering. The adapter runs only in tests when `CALDIR_BLOOD_BIN` is set.

The preview has an empty sync history and requests a fixed 1970–2100 provider window for the bundled fixtures. The local reader treats supplied fixtures as in-window. Its parser handles a single VCALENDAR containing VEVENTs, line unfolding, and the properties used by the examples. It compares sorted unfolded properties, preserves escaped text as written, and supports raw DATE, floating, and UTC recurrence IDs without timezone conversion. It does not expand recurrence, parse nested components such as alarms or VTIMEZONE, discover a user's calendars, persist state, or apply changes.

## Recurrence differential campaign

Run the bounded matrix and seeded Blood VM tests from the worktree root:

```sh
NIX_CONFIG='extra-experimental-features = nix-command flakes' \
  nix-shell blood/shell.nix --run 'bash blood/campaign.sh'
```

Rust builds 160 cases from two window placements, eight master states, and ten override states. The matrix includes cancelled masters and exceptions, detached in-window exceptions, known-ID-only and full history, visibility changes, and conflicts involving timestamps and sequence. The native Blood test compares every case against Rust's ordered diff. A separate VM test samples the three dimensions independently for 128 seeds, which gives Blood a way to reduce each dimension on failure. The generated oracle is embedded as test-only Blood source under `target/blood-campaign` because the VM cannot run a host subprocess or read the oracle from disk.

To exercise shrinking, run the deliberate mutation using the same shell. Both commands below are expected to fail. The mutation removes incoming cancellation creates from Blood's result and leaves the implementation untouched.

```sh
bash blood/campaign.sh --engine vm --tag mutation --seed 1
cd target/blood-campaign
blood test --engine vm --replay 'bt1_50_caldir.seeded recurrence parity without tombstones_1_z3'
```

Seed 1 initially selected case 150, with an expired local master, full master history, and a remote cancelled override. The reduced replay selected case 0, with an in-window remote master and its cancelled override, an empty local calendar, and no history. Both exposed the dropped cancellation. The model is a finite matrix, so the exhaustive run provides coverage and the seeded run exercises the shrink-and-replay workflow.
