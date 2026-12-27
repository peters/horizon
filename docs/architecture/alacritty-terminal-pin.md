# ADR: Pin `alacritty_terminal` to upstream commit `5421470`

- **Status:** Accepted
- **Date:** 2026-12-02
- **Tracking issue:** [#2010](https://github.com/peters/horizon/issues/2010)

## Context

`alacritty_terminal` `0.26.0` (released 2026-04-06) panics when a terminal receives more than 4096 Kitty keyboard mode pushes (`CSI > <flags> u`). In `alacritty_terminal/src/term/mod.rs`, `push_keyboard_mode` checks `self.keyboard_mode_stack.len() >= KEYBOARD_MODE_STACK_MAX_DEPTH` (4096) and then removes from `self.title_stack` instead of `self.keyboard_mode_stack`:

```rust
if self.keyboard_mode_stack.len() >= KEYBOARD_MODE_STACK_MAX_DEPTH {
    let removed = self.title_stack.remove(0);
```

When `title_stack` is empty, the 4097th push panics with `removal index (is 0) should be < len (is 0)`, terminating either the PTY event loop thread or `Terminal::spawn` during saved-transcript replay (`replay_terminal_bytes`).

Upstream fixed this defect in `alacritty/alacritty` commit [`542147067dd016fc5f49120ef0ba605a98a4e3a7`](https://github.com/alacritty/alacritty/commit/542147067dd016fc5f49120ef0ba605a98a4e3a7) on 2026-10-16 (closing `alacritty#9071`), changing `self.title_stack.remove(0)` to `self.keyboard_mode_stack.remove(0)`. As of 2026-12-02, `0.26.0` remains the latest published release on crates.io and `v0.17.0` remains the latest upstream tag.

A terminal can receive one UTF-8 character in two reads. With `vte` 0.15.0,
the parser can then skip the next letter. For example, split `sjøløve`
after the first byte of the first `ø`. The terminal shows `sjøøve`.
Both the terminal and the conversation use the resulting grid.

## Decision

Pin the workspace `alacritty_terminal` dependency in `Cargo.toml` to the exact upstream git revision containing the fix:

```toml
alacritty_terminal = { git = "https://github.com/alacritty/alacritty.git", rev = "542147067dd016fc5f49120ef0ba605a98a4e3a7" }
```

Locking to a full 40-character commit SHA keeps builds reproducible and avoids pulling unreviewed upstream commits.

The workspace pins [the parser fix](https://github.com/alacritty/vte/commit/80d98771184e0c159f47cd899e4ba15896d3bbd0).
This pin applies to the existing transitive dependency. It changes no
terminal permissions or limits. Use the same parser for live and saved text.

### Close of a terminal at this revision

At this revision, a dropped PTY sends one `SIGHUP` to its child and then waits
for the child without a limit. The master stays open during this wait. Thus
`Terminal::shutdown_with_timeout` answers `true` only after the child ended,
and `false` when the limit passes first.

An interactive `bash` 5.3 can lose a `SIGHUP` that arrives about 2 ms after its
start. That shell then stays at its prompt. For this reason, a test of the
close does not start an interactive shell. It starts a child that reports that
its `SIGHUP` trap is set, and only then closes the terminal.

Known limit: an interactive `bash` can lose a hangup in about the first 2 ms
after its start, so a panel without a holder that closes in that window leaves
its shell and one helper thread until Horizon ends. A panel with a holder does
not have this gap, because its holder sends `SIGTERM` and then `SIGKILL`.

### Reads of the event loop at this revision

[The clear of Claude Code](claude-panel-rendering.md) stops the output of a
program at a marker. The stop in `crates/horizon-pty-tap/src/stop.rs` uses these
properties of `EventLoop::pty_read`. Read that function again before you change
the pin.

- It reads into the free part of one buffer. Bytes that it did not parse make the
  free part shorter. After a parse, it offers the full buffer again. The length
  of the offer is thus the proof that the parser took the marker. The number of
  reads is not a proof, because the function reads again each time that the lock
  of the grid is busy.
- A read that would block ends the call when no bytes wait for the parser. The
  loop then lets go of the grid. It keeps the lease of the lock, so the copy uses
  `lock_unfair`. `lock` would wait forever.
- The parser sends the title event while it parses the marker, except in a
  synchronized update.
- After the child ended, the loop calls the function one time. It can stop after
  one read of 65535 bytes, so the last read gives the kept bytes and the output
  after them together.

## Removal criteria

Remove the git pin and switch back to a crates.io version constraint as soon as any release of `alacritty_terminal` strictly newer than `0.26.0` (for example `0.26.1` or `0.27.0`) is published on crates.io containing commit `542147067dd016fc5f49120ef0ba605a98a4e3a7`. Keep the 8200-push replay regression tests in `crates/horizon-core/src/terminal/replay.rs` after removing the pin.

Remove only the `vte` patch when a compatible release includes the fix.
Update the lockfile. Keep the two pins independent.

## Verification

Run the following checks on Linux and macOS.

- Run `cargo test -p horizon-core 8200`. After 8,200 mode pushes,
  the terminal must stay alive and keep the keyboard mode.
- Run the command below. The grid must show `sjøløve og blåbær`
  for every split, both between letters and inside a letter.

```sh
cargo test -p horizon-core terminal_reads_keep_text_when_a_multibyte_character_straddles_two_reads
```
- Run the command below. The child needs 0.3 seconds to end after the hangup.
  The shutdown must answer `true`, and the PTY must be released at that time.
  If the shutdown does not wait for the child, the test fails.

```sh
cargo test -p horizon-core shutdown_with_timeout_waits_for_pty_exit
```
- Run `cargo nextest run -p horizon-pty-tap` and
  `cargo nextest run -p horizon-core -E 'test(clear_keep::tests::output)'` after
  each change of the pin. The first command uses a model of the event loop. The
  second command uses the event loop itself, also with a busy lock and a program
  that ends.
