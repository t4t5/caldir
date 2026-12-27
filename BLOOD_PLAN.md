# Caldir in Blood on hal-1

Continue the implementation in this worktree, on branch `blood` based on `dd7e136` (0.14.13). The user asked to try porting Caldir to https://github.com/anomalyco/blood on a separate branch on hal-1, and to hand off to a persistent Codex session here so their laptop can go offline. You own the work now. Implement and verify a working experimental port. Do not wait for the laptop or another agent. Leave the session available for the user when done.

## Goal

The discussion was about trying Blood's testing and development experience on real calendar logic before considering a production rewrite. The user hasn't picked a narrower scope. Start with a faithful port of CalendarDiff, verify against Rust, then make a runnable read-only demo with fixtures and a real Caldir provider subprocess. Extend into native ICS parsing and a read-only CLI where useful to make the experiment convincing. Keep the Rust implementation as the reference and existing production releases unchanged. Work on fixtures, without credentials or real calendars. Do not commit, push or open a PR. At the end report results, limitations, how to try it on hal-1, and a concise suggested commit title. No other agents.

## Already done

- Remote repository at `/home/t4t5/dev/ren/caldir` is still on main. Work only in `/home/t4t5/.worktrees/caldir/blood`. This terminal belongs to the Omarchy Space named caldir · blood.
- The only source file added so far is `blood/shell.nix`, an isolated Nix shell with the official Linux x86_64 Blood 0.0.24 compiler verified against the release SHA-256, patched for NixOS, and Clang 21. The explicit BLOOD_CC in this shell fixes native linking. No global installation. Rust 1.97 is available. The 36 existing Rust CalendarDiff tests pass. The compiler's sample package in ignored `target/port` built, tested and ran in debug and release. No Caldir Blood implementation yet.
- From the worktree root run the following. The warning about a nonexistent Nix channels path is harmless.

```sh
export NIX_CONFIG="extra-experimental-features = nix-command flakes"
nix-shell blood/shell.nix --run 'cargo test -p caldir-core --lib diff::calendar_diff && blood guide std'
```

Use `blood guide language`, `blood guide testing`, `blood guide packages`, `blood map --sig` and `blood show` as needed. Create the actual package inside `blood/`, pin 0.0.24, and run check, test, build and demo in the Nix shell. Blood has no formatter in this release. Keep generated outputs out of Git. Document reproducible commands. Read repo AGENTS.md and nested instructions first. Never create a Git commit. Write one line per Markdown paragraph.

## Implementation ideas

Look at `caldir-core/src/diff/calendar_diff.rs`, including its tests, `caldir-core/src/event.rs`, `calendar/state/sync_bases.rs` and `connection.rs`. Port the decisions independently in Blood, including grouped (UID, normalized RECURRENCE-ID) identity, known-ID-only vs full sync bases, cancellation tombstones, orphaned overrides and out-of-window protection, visibility inheritance, sequence fallback, timestamp ties and change ordering. The source has three-way base comparisons in addition to last-write-wins. Test safety invariants, ideally with property tests or bounded exhaustive cases. Compare real Rust outputs to Blood on identical inputs. A test-only adapter could feed normalized events, window membership and semantic content identifiers into the Blood binary as JSON and compare incoming/outgoing changes including visibility. Keep decision logic in Blood and disclose which inputs Rust still computes.

For an end-to-end demo, providers are independent executables named caldir-provider-NAME. Caldir sends one JSON request line then closes stdin. The response is a JSON success or error envelope. Events on the wire are ICS strings. See `caldir-core/src/provider/handler.rs`, `rpc/ics.rs`, `rpc/wire.rs`, `caldir-provider-webcal` and the provider-rpc skill. Test with an isolated HOME, XDG_CONFIG_HOME and calendar_dir. Blood's native TLS is unaudited and explicitly discouraged for production. Keep networking and credentials out of the experiment. Use your judgement on the best implementation and keep this handoff file separate from deliverables.
