# Should Caldir move to Blood?

**Keep the Rust production release and continue evaluating the Blood CLI with the existing provider protocol.** Blood now handles local files, sync history and bidirectional changes in disposable calendars. It can alternate with the Rust CLI on the same fixture. On this machine Blood was quicker for steady-state operations and Rust was quicker for the initial pull. The differences are small compared with the remaining uncertainty about calendar semantics, recovery and platform support.

## Writable sync

[`bash blood/demo.sh`](demo.sh) runs Blood against the Rust fixture provider. The [integration suite](sync_tests.py) checks disk state across separate invocations. In one test Blood pulls an event, Rust pushes a local edit with an artificially old mtime, and Blood pulls a remote edit despite a newer local mtime. Both sides use the shared base to choose the changed version. A final remote deletion removes the local file and retains the known ID.

The suite also covers assigned UIDs, repeated X-properties, privacy inheritance, legacy IDs, cancelled overrides, read-only calendars, dry runs, bulk guards, busy locks and concurrent edits. A provider rejection allows later changes to proceed. A lost or malformed response leaves a pending record and blocks further writes until reconciliation. These tests use local processes and disposable provider storage. The Rust provider binaries for real services have not been exercised with Blood.

### Release CLI timings

`bash blood/bench.sh --sync` measured fresh CLI processes on hal-1 against the same release Rust fixture provider. Each trial populated a new temporary directory on the worktree filesystem, pulled it, checked idle status, pushed one edit, pulled one edit and verified convergence. The harness alternated engine order, discarded one warm-up per engine and took the median of seven trials. Times are milliseconds, including subprocess and filesystem work.

| Events | CLI | Initial pull | Idle status | Push one | Pull one |
| ---: | --- | ---: | ---: | ---: | ---: |
| 100 | Rust | 6.48 | 6.70 | 7.95 | 6.52 |
| 100 | Blood | 7.26 | 3.79 | 7.26 | 4.84 |
| 1,000 | Rust | 42.05 | 42.15 | 47.36 | 38.94 |
| 1,000 | Blood | 56.14 | 27.76 | 40.90 | 28.71 |

The first Blood implementation took 872.69 ms to pull 1,000 events. Its default write flushed each base file and its parent directory. Matching Rust’s atomic replacement of individual bases dropped that to 56.14 ms. Each base is staged with owner-only permissions. The pending push record still uses a durable write. A whole batch has no power-loss atomicity guarantee.

These trials use simple timed events, local storage and no network. Rust handles global configuration and human-readable output. Blood takes an explicit directory, prints JSON and checks for concurrent file edits. The results measure those implementations as shipped in this experiment. They do not establish a language-wide speed advantage.

## What ran

The [commands](README.md) use fixtures on hal-1, an AMD Ryzen 9 9955HX Linux host with 32 logical CPUs. The toolchains were Blood 0.0.24, Clang 21 and Rust 1.97.0. The Blood compiler archive is checksum-pinned. The official `time` and `toml` dependencies are locked by commit and content hash. The Nix package set comes from the host. The Rust reference program is an isolated Cargo workspace with a separate lockfile. No credential store, network calendar or production sync was used.

| Check | Outcome |
| --- | --- |
| Rust workspace | `just check` and `just test` passed with 1,027 tests passing. Local loopback was needed for workspace tests. |
| Blood workspace | Zero lint findings, 22 VM tests, 19 native tests and 512 seeds for each of three Tape properties |
| Disk and provider sync | 17 integration cases per Blood build including Rust interoperation |
| Normalized diff | Rust’s CalendarDiff suite ran against both Blood builds. The adapter supplies normalized identities, equivalence and window membership. |
| Recurrence matrix | 160 cases from two windows, eight master states and ten override states, plus 128 seeded samples |
| Raw inputs | 79 distinct snapshots and 3,660 daily windows over ten recurrence patterns in leap year 2024 matched Rust |
| Histories | 256 seeds × 36 rounds produced identical ordered plans and simulated states. Every history reached an empty diff. |
| Rejection | Eight malformed documents and 14 invalid snapshot batches failed without partial output. Provider exit, missing executable, malformed JSON, error envelope, missing data, invalid ICS and timeout were exercised. |
| Packaging | Both library archives passed isolated checks, VM and native tests and a separate consumer build. Both Linux binaries matched the native fixture and snapshot output and passed import and push checks using an echo provider. |

## Findings from raw data

The raw runner gives both implementations ICS, nanosecond file mtimes, known IDs, full bases and half-open windows. The Rust test constructs temporary calendar events and calls the real `CalendarDiff::compute`. Blood parses and decides independently. The comparison includes ordering, action, both indexes and resulting visibility. The CLI receives already filtered remote items. A window’s local zone is supplied explicitly to Blood and through TZ to the Rust reference.

The tests caught a spurious create on the 23-hour day in Stockholm. Each all-day occurrence now ends at the appropriate local midnight. Tests cover the 25-hour day too, along with ambiguous and nonexistent times in Stockholm, New York and Lord Howe, and equivalence between stored zoned IDs and UTC. Other regressions included parameter order, alarm property order, end-zone changes and properties such as PRIORITY that Rust omits from its comparison. Structural round trips retain those properties.

Six documents passed stable serialization and line-length checks. Five also preserved Rust’s parsed structure. For the sixth, Rust’s icalendar parser rejected a quoted, multi-value MEMBER parameter before and after serialization. [RFC 5545 section 3.2.11](../specs/rfc5545.txt) permits that form. Blood preserves it and tests the decoded list separately. The corpus includes nested alarms, VTIMEZONE, mixed line endings, UTF-8 folds and vendor properties. It is small and synthetic.

The independent [icalendar](icalendar/README.md) and [rrule](rrule/README.md) packages have no Caldir dependency. They handle content syntax and civil-day rules respectively. The event projection, identity, window policy and reminder interpretation live in the app. The timezone adapter uses the existing Blood time package with system TZif data. This avoided maintaining another timezone library.

## Testing experience

Blood Tape provides shrinking and an explicit replay token. A deliberately dropped incoming cancellation reduced from case 150 to case 0 in nine shrink probes. The minimal calendar has an incoming master and its cancelled override with empty local history. The default campaign requires a real assertion failure, then replays the reduced token. The independently seeded history test uses Tape scopes so the shrinker can remove operations.

Rust proptest 1.11 reduced the same missing cancellation to the same three zero indices in 25 total probes. Its assertion printed both arrays. Blood’s VM printed a stack and numbered locals. The standalone Blood campaign is 45 lines including its exhaustive test. The Rust test module takes about 36 lines excluding the common exporter. With warmed builds and pre-generated data, five-run median command times were 248 ms for Blood shrinking, 239 ms for Blood replay and 69 ms for the Rust proptest check. Probe counts have different denominators. Rust mutates the precomputed plan while Blood computes and mutates a plan in the VM, so these times describe the workflow only.

The native simulation uses two independent states with identical seeded edits, deletions, conflicts, visibility changes, cancellations, dormant windows and partial application budgets. A shared Python model applies both plans and checks state after each round, then allows four uninterrupted rounds. It checks convergence under this model. Actual sync-base migration, filesystem interruption and provider writes remain untested in Blood.

## Earlier read-only benchmarks

The following parser, preview and edit timings predate writable sync. The original preview binary sizes and build times apply to that version only.

The following values are fresh-process median and p95 in milliseconds. Peak resident memory in KiB comes from a separate GNU time run. Each size used one warmup followed by eleven alternating trials, so p95 is the slowest sample. Preview used 51 measured trials. Startup includes parsing an empty calendar. Files mode reads NUL-separated documents from one input stream and excludes directory I/O. The query uses one UTC day and short daily series, half ending before the window. The harness checks result counts on every timed run.

| Input | Rust median / p95 | Blood median / p95 | Rust / Blood peak KiB |
| --- | ---: | ---: | ---: |
| Empty calendar | 0.533 / 0.801 | 0.402 / 0.544 | 4,392 / 2,204 |
| Provider preview | 1.708 / 2.707 | 1.294 / 1.569 | — |
| Individual documents × 100 | 1.264 / 1.598 | 0.595 / 1.082 | 4,368 / 2,208 |
| Individual documents × 1,000 | 6.457 / 7.557 | 1.984 / 2.905 | 4,688 / 2,700 |
| Individual documents × 10,000 | 54.473 / 58.952 | 16.655 / 17.911 | 6,616 / 7,104 |
| One feed × 100 | 1.339 / 1.574 | 0.552 / 0.707 | 4,688 / 2,448 |
| One feed × 1,000 | 37.834 / 40.470 | 2.074 / 3.907 | 7,000 / 3,484 |
| One feed × 10,000 | 3,190.599 / 3,205.953 | 13.313 / 15.564 | 30,852 / 14,048 |
| Daily query × 100 | 2.362 / 2.751 | 0.647 / 1.667 | 5,996 / 2,496 |
| Daily query × 1,000 | 60.333 / 65.110 | 3.346 / 6.134 | 8,472 / 3,828 |
| Daily query × 10,000 | 4,977.131 / 5,030.670 | 21.485 / 25.309 | 34,480 / 19,836 |

The Rust parser benchmark constructs full Caldir events. Blood projects only the fields needed for this experiment. The 10,000-document case was about 3.3 times faster in Blood with slightly higher peak RSS. For a single feed, the Rust time rose from about 38 ms to 3.19 s when the event count increased tenfold. That shape warrants investigation independent of the port. No benchmark here measures real provider latency.

Preview used two individual local files, the same release fixture provider and four expected incoming changes. Rust uses the public Connection API with discovery and prints a count. Blood uses explicit paths, has no persistent state and returns JSON. The release preview executables measured 6,613,848 bytes in Rust and 965,000 bytes in Blood. They have different feature sets and release profiles. The provider binary is excluded from both.

With fresh local build directories, cached dependencies and the installed standard libraries, a single clean Blood release build took 1.78 s and the Rust preview build took 6.44 s. After a private helper rename, running one selected diff test took a median 0.44 s in the Blood VM, 0.61 s in native Blood and 1.61 s in Rust across five edits. The projects and test bodies differ in size. These figures reflect this worktree and machine.

## Release boundary

The x86-64 musl archive ran natively. The ARM64 musl archive ran under QEMU. Both are statically linked and still require system zoneinfo for named zones. ARM64 macOS cross-linked to a Mach-O executable but has no runtime result. Intel macOS stopped at the missing Apple codesign tool. Windows linking with LLD lacked the Windows SDK and MSVC import libraries. The compiler, replay format, cross-linker flags and first-party dependencies are version-sensitive. Rerun all checks and test on native hosts before changing the pin.

The Blood CLI requires explicit calendar paths and preconfigured provider settings. Account setup, credential management, production provider tests, automatic recovery of uncertain pushes and coordination with simultaneous Rust writers remain outside the experiment. The raw projection supports years 1700–2200 and a bounded recurrence subset. Unsupported frequencies, BYSETPOS, PERIOD-valued RDATEs, Windows zone aliases and custom timezone definitions without system IANA data remain gaps. Rust has broader normalization, fallback behavior and a bundled timezone database. The content library preserves unknown syntax without attempting full schema validation. The release decision applies to the offline evaluation only.
