# Should Caldir move to Blood?

**Keep the Rust production release while evaluating the Blood CLI on disposable calendars.** Blood implements all 17 command paths and can alternate with Rust on the same fixture. The expanded recurrence and timezone tests match Rust within the cases below. The biggest remaining risks are recovery after interrupted writes, authentication with real providers and support for other platforms.

## Linux CLI compatibility

[`bash blood/demo.sh --cli`](demo.sh) runs the Blood executable with standard Caldir configuration and an isolated Rust provider. The CLI and core logic run in Blood. The build embeds the Rust project's version, help and shell completions. The existing providers still handle service APIs and credential storage in their own processes.

| Commands | Evidence from [CLI tests](cli_tests.py) |
| --- | --- |
| `config`, `calendars`, `doctor` | Compare configuration, calendar discovery, JSON and duplicate detection with Rust. |
| `new`, `events`, `today`, `week` | Check filenames, reminders, descriptions and Stockholm time, compare agenda output and read generated ICS with Rust. |
| `invites`, `rsvp` | Compare invitation views and check the attendee response, sequence and modification time on disk. |
| `status`, `pull`, `push`, `sync`, `discard` | Exercise both directions, change details, bulk guards, per-calendar failures, timeouts, combined confirmation and changed sync history. |
| `connect` | Simulate setup, account and calendar selection, local and hosted callbacks, and rejection of mismatched OAuth state. |
| `update` | Simulate an up-to-date install, a failed checksum and successful replacement of a temporary executable. |
| `completions` | Compare five shells byte for byte along with help for every command and the version. |

[`verify-cli.sh`](verify-cli.sh) runs the two existing Rust CLI integration tests against the Blood binary by changing the executable selection in a temporary source copy. The comparison tests use the ordinary Rust binary except for agenda and invitation commands. On hal-1, both `/etc/localtime` and `/etc/timezone` are absent. In the temporary Rust copy the five commands that query the host zone use UTC, matching the fixture environment. The repository's Rust sources are unchanged.

The tests compare exact output for selected requests and inspect side effects for writes. The date parser accepts a subset of Rust's natural-language inputs. Unicode filename transliteration, argument diagnostics and interactive prompts can differ. Blood prints a sign-in URL for the user to open. Its `status` leaves legacy sync bases untouched. Upstream `update` would install a Rust release over the experimental CLI. The test never downloads a release.

## Recurrence and timezone comparison

The three original failures now match Rust. The agenda expands hourly rules and last-weekday rules with BYSETPOS, and Eastern Standard Time resolves to America/New_York. A spring gap preserves the original RECURRENCE-ID even when the displayed time moves. Fall overlaps distinguish Linux floating times from explicitly zoned times. For an event ending during a repeated hour the Rust implementation resolves the shifted wall time again. The tests include 30-minute changes on Lord Howe and the skipped day in Apia.

| Input | Comparison with Rust |
| --- | --- |
| 232 public ICS files | 24 contained no VEVENT. Of 6,157 components, both readers accepted 6,063 and rejected the same 94. All 11,992 returned agenda rows matched. |
| 439 public recurrence schedules | All 7,024 sync plans matched over 16 one-day windows per schedule. |
| 2,660 generated components | All 42,151 agenda rows matched. Cases include 598 IANA names, 281 Windows names and display labels, clock selectors, DST and year boundaries spanning 1997–2032. |
| Synthetic sync windows | All 7,686 leap-year daily windows and 868 short windows across zone transitions matched. |

The [public corpus](README.md#recurrence-and-timezone-comparison) includes Thunderbird, Etar, calendar subscription and malformed input examples. The runner normalizes doubled CR line endings, separates VEVENTs into Caldir files with a calendar wrapper and shared VTIMEZONEs, and keeps each UID group together. It compares complete JSON rows as multisets, retaining duplicate counts and ignoring output order. Each batch covers two calendar years around the first start year plus two preceding days. If either reader rejects a batch, the runner bisects it to isolate the affected groups. Shared rejections mean both exited with an error. Error messages can differ.

For sync tests the runner extracts DTSTART, the last RRULE, EXDATE and RDATE and supplies fresh UIDs. This isolates window membership from provider metadata, original UIDs and event durations. Rust and Blood each compute plans from ICS. These checks do not write to a remote service. A separate disk regression protects against a false delete when legacy history stores a Windows name. Rust normalizes aliases on ICS ingestion and treats only IANA names as zones when decoding stored IDs.

## Writable sync

[`bash blood/demo.sh`](demo.sh) runs Blood against the Rust fixture provider. The [integration suite](sync_tests.py) checks disk state across separate invocations. In one test Blood pulls an event, Rust pushes a local edit with an artificially old mtime, and Blood pulls a remote edit despite a newer local mtime. Both sides use the shared base to choose the changed version. A final remote deletion removes the local file and retains the known ID.

The suite also covers assigned UIDs, repeated X-properties, privacy inheritance, legacy IDs, cancelled overrides, read-only calendars, dry runs, bulk guards, busy locks and concurrent edits. A provider rejection allows later changes to proceed. A lost or malformed response leaves a pending record and blocks further writes until reconciliation. These tests use local processes and disposable provider storage. The Rust provider binaries for real services have not been exercised with Blood.

### Linux release CLI timings before the timezone and recurrence expansion

`bash blood/bench.sh --cli` measured fresh CLI processes on hal-1 against the same release Rust fixture provider. Both ran with the same CLI arguments, standard configuration and human-readable output. Each trial populated a new temporary directory on the worktree filesystem, pulled it, checked idle status, pushed one edit, pulled one edit and verified convergence. The harness alternated engine order, discarded one warm-up per engine and took the median of seven trials. Times are milliseconds, including subprocess and filesystem work.

| Events | CLI | Initial pull | Idle status | Push one | Pull one |
| ---: | --- | ---: | ---: | ---: | ---: |
| 100 | Rust | 6.35 | 6.61 | 7.97 | 6.62 |
| 100 | Blood | 7.25 | 3.81 | 6.66 | 4.16 |
| 1,000 | Rust | 41.57 | 41.63 | 48.11 | 38.58 |
| 1,000 | Blood | 54.00 | 27.23 | 38.92 | 27.69 |

For 1,000 events, Blood took 35% less time on idle status, 19% less to push one change and 28% less to pull one change. Its initial pull took 30% longer. The release executables at that point were 2,238,856 bytes for Blood and 10,069,368 bytes for Rust, excluding the shared provider. The expanded Blood CLI with embedded zoneinfo is about 3.4 MB. These trials use simple timed events and local storage. Release profiles, timezone support and parser coverage differ. Live service latency could easily exceed the differences here.

Earlier measurements with the explicit-path harness (`bench.sh --sync`) exposed a write bottleneck. The first Blood implementation took 872.69 ms to pull 1,000 events. Its default write flushed each base file and its parent directory. Matching Rust’s atomic replacement of individual bases dropped that to 56.14 ms. Each base is staged with owner-only permissions. The pending push record still uses a durable write. A whole batch has no power-loss atomicity guarantee.

## What ran

The [commands](README.md) use fixtures on hal-1, an AMD Ryzen 9 9955HX Linux host with 32 logical CPUs. The toolchains were Blood 0.0.24, Clang 21 and Rust 1.97.0. The Blood compiler archive is checksum-pinned. The official `time` and `toml` dependencies are locked by commit and content hash. The Nix package set comes from the host. The Rust reference program is an isolated Cargo workspace with a separate lockfile. No credential store, network calendar or production sync was used.

| Check | Outcome |
| --- | --- |
| Rust workspace | `just check` and `just test` passed with 1,027 tests passing. Local loopback was needed for workspace tests. |
| Blood workspace | Zero lint findings, 32 VM tests, 29 native tests and 512 seeds for each of three Tape properties |
| Linux CLI | Two Rust CLI integration tests and 15 Python cases with isolated configuration and local provider processes |
| Disk and provider sync | 18 integration cases per Blood build including Rust interoperation |
| Normalized diff | Rust’s CalendarDiff suite ran against both Blood builds. The adapter supplies normalized identities, equivalence and window membership. |
| Recurrence matrix | 160 cases from two windows, eight master states and ten override states, plus 128 seeded samples |
| Raw inputs | 87 snapshots and 7,686 daily windows over 21 recurrence patterns in leap year 2024 matched Rust |
| Histories | 256 seeds × 36 rounds produced identical ordered plans and simulated states. Every history reached an empty diff. |
| Rejection | Eight malformed documents and 14 invalid snapshot batches failed without partial output. Provider exit, missing executable, malformed JSON, error envelope, missing data, invalid ICS and timeout were exercised. |
| Packaging | All three library archives passed isolated checks, VM and native tests and a separate consumer build. Both Linux archives passed harness checks and a CLI smoke test that creates, lists and syncs an event through an echo provider. |

## Findings from raw data

The raw runner gives both implementations ICS, nanosecond file mtimes, known IDs, full bases and half-open windows. The Rust test constructs temporary calendar events and calls the real `CalendarDiff::compute`. Blood parses and decides independently. The comparison includes ordering, action, both indexes and resulting visibility. The CLI receives already filtered remote items. A window’s local zone is supplied explicitly to Blood and through TZ to the Rust reference.

The tests caught a spurious create on the 23-hour day in Stockholm. Each all-day occurrence now ends at the appropriate local midnight. Tests cover the 25-hour day too, along with ambiguous and nonexistent times in Stockholm, New York and Lord Howe, and equivalence between stored zoned IDs and UTC. Other regressions included parameter order, alarm property order, end-zone changes and properties such as PRIORITY that Rust omits from its comparison. Structural round trips retain those properties.

Six documents passed stable serialization and line-length checks. Five also preserved Rust’s parsed structure. For the sixth, Rust’s icalendar parser rejected a quoted, multi-value MEMBER parameter before and after serialization. [RFC 5545 section 3.2.11](../specs/rfc5545.txt) permits that form. Blood preserves it and tests the decoded list separately. These six structural tests cover nested alarms, VTIMEZONE, mixed line endings, UTF-8 folds and vendor properties. The larger agenda comparison above exercises a separate read path.

Three independent libraries handle [ICS syntax](icalendar/README.md), [civil recurrence](rrule/README.md) and [zone name normalization](tzid/README.md). Caldir owns event identity, window policy, durations and overrides. The Blood time package resolves TZif transitions. Agenda reads can repair broken lines and tolerate duplicate scalar properties. Writes and sync retain stricter document validation.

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

The x86-64 musl archive ran natively. The ARM64 musl archive ran under QEMU. Both are statically linked. The Linux CLI prefers system data and includes a fallback snapshot of 598 IANA zone names from the build host. The explicit-path harness uses system zoneinfo. ARM64 macOS cross-linked to a Mach-O executable but has no runtime result. Intel macOS stopped at the missing Apple codesign tool. Windows linking with LLD lacked the Windows SDK and MSVC import libraries. The compiler, replay format, cross-linker flags and first-party dependencies are version-sensitive. Rerun all checks and test on native hosts before changing the pin.

Real accounts, provider credential stores, live updates, automatic recovery of uncertain pushes and coordination with simultaneous Rust writers remain unverified. The raw projection supports years 1700–2200. The CLI follows Rust’s 50,000 occurrence cap, master-only fallback for minutely, secondly and unparseable rules, and omission of PERIOD-valued RDATEs. Neither reader interprets arbitrary custom VTIMEZONE rules. Unrecognized zone labels retain their text and use local time. The comparisons establish agreement for the tested outputs and windows. They do not establish complete RFC conformance, every historical timezone transition, byte-identical ICS rewrites or production safety.
