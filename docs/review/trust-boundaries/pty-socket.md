---
applyTo: "crates/horizon-pty-tap/src/frames.rs,crates/horizon-pty-tap/src/socket.rs,crates/horizon-pty-tap/src/panel.rs,crates/horizon-pty-tap/src/stop.rs,crates/horizon-core/src/terminal/lifecycle.rs,crates/horizon-core/src/terminal/content.rs,crates/horizon-core/src/terminal/clear_keep/**"
---

# Trust boundary of the PTY socket transport

`crates/horizon-pty-tap` adapts an `alacritty_terminal` PTY or a private local Unix
socket (`PanelPty`) so a terminal can talk either to a local child PTY or to a
panel holder over a framed Unix socket.

## Untrusted: bytes read from a socket peer

- **The peer can send malformed, truncated, unknown, or oversized frames.**
  `frames.rs` rejects any frame whose payload length exceeds `MAX_PAYLOAD` (1 MiB)
  or whose frame kind is unknown.
- **The bytes of program output reach `alacritty_terminal` unchanged.**
  `socket.rs` copies output frame payloads into the terminal parser under the same
  rules that apply to a local PTY. It parses no commands, paths, or escape
  sequences.
- **The peer can close the socket at any time.**
  `LinkReader` surfaces `Frame::Exit(status)` or EOF cleanly to `EventedPty` so
  the terminal event loop stops without panicking.

- **A Claude Code program can ask for a stop of its own output.** `stop.rs`
  compares the output with one fixed marker, a title with the launch token of the
  panel. Each program in the panel has that token in its environment, so each one
  can print the marker. Then Horizon copies the rows in view of this terminal into its
  history and adds one row (`terminal/clear_keep/`).

## The guarantees

- **A screen check has a separate bound.** For an unhooked permission
  (`CONV-130`), the terminal reads at most 32,768 live cells. The window
  never waits for the lock of the grid, also not for a click on **Allow**
  or **Deny**. An answer from an away device waits at most 50 ms, on the
  thread of the publisher.
  A busy grid, alternate screen, hidden cell or excessive combining
  sequence gives no proof and lets no answer out. The digest and the last
  title stay in memory and add no data to socket frames.
- **Every frame and attach replay is bounded.** Payload length is checked
  against `MAX_PAYLOAD` (1 MiB) before allocation. `holder_hello` rejects
  `ring_len > MAX_REPLAY_BYTES` (2 MiB), empty `Replay` frames, and any
  `Replay` chunk that exceeds the declared `ring_len`.
- **Serialized close framing.** `HolderClose::close` shares a mutex with
  `LinkWriter` so `Frame::Close` flushes any in-progress `Input`/`Resize` frame
  first and never interleaves bytes inside another frame.
- **A stop loses no output.** The reader gives each byte to the parser one time
  and in its order, with the marker and also at the end of the program. It keeps
  at most the bytes of one read. A marker that the parser does not report, for
  example in a synchronized update, stops nothing.
- **Only Horizon writes the row that proves a clear.** Each cell of the row has a
  link with a random value of this terminal, and Horizon gives that value to no
  program. The same text in the output of a program is not that row. A program
  that prints the marker gets a copy of its own rows and one line, and nothing
  else.
- **No unsafe code outside `EventedReadWrite::register`.** `horizon-pty-tap` uses
  `#![deny(unsafe_code)]` and restricts `#[allow(unsafe_code)]` to forwarding
  `EventedReadWrite::register` on sources owned by `PanelPty`.
- **No silent panics.** Library code passes `-D clippy::unwrap_used -D clippy::expect_used`.

## What the guarantees do not cover

- **Peer authentication or encryption.** Socket permissions and peer isolation
  belong to the panel holder boundary (`panel_holder`, added in the follow-up PR).
- **Terminal sandboxing.** Bytes written by the attached program have the same
  terminal surface as a local PTY.
