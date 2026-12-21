# Sync v2 Node Publisher (`horizon-core::sync`) Test Procedure

Validates the off-UI-thread Sync v2 node publisher, terminal grid SGR export,
monotonic scrollback line tracking across ring-buffer rotation and offline
overruns, epoch resets on terminal resize, and `ClientInput` (`RawBytes` and
`PromptAction`) delivery against an in-process `horizon-hub` and a real Unix PTY.

## Automated Verification

```bash
cargo fmt --all -- --check
./scripts/check-maintainability.sh
RUSTFLAGS="-D warnings" cargo nextest run --locked -p horizon-core --test sync_publisher_pty --test sync -E 'test(browser::) | test(device::) | binary(sync_publisher_pty)'
HORIZON_CI_SHARD=libs bash scripts/ci-cargo-test-shard.sh
cargo clippy --locked --all-targets --features trace-profiling -- -D warnings
cargo clippy --locked --workspace --lib --bins --examples -- -D warnings -D clippy::unwrap_used -D clippy::expect_used
cargo clippy --locked -p horizon-core --all-targets -- -W clippy::pedantic
```

## Scenarios Covered

1. **Real PTY mid-output sever, scrollback rotation, and overrun recovery (`sync_publisher_pty`):**
   Spawns a real `/bin/sh` PTY (`8x60`, `scrollback_limit = 50`) behind a
   loopback `FaultProxy` connected to `horizon-hub`, severs the socket mid-stream
   while styled SGR lines rotate past `scrollback_limit`, verifies
   `PanelMirrorState` converges to all `80` lines (`row-00..row-79`) in order
   after automatic reconnect with zero dropped or duplicated lines, and verifies
   a subsequent `70`-line offline ring-buffer overrun advances `base_line_no`
   cleanly without wedging catch-up.
2. **Alternate-screen polling suppression & primary scrollback flush:** Enters
   `\x1b[?1049h` after accumulating unsent offline primary history, verifies
   `SyncTerminalHandle::export_count` stays constant across idle poll ticks while
   on the alternate screen, and verifies pending primary scrollback flushes on
   `\x1b[?1049l`.
3. **Process restarts, catalog re-entries, and resize epoch transitions:**
   Verifies restarting `SyncPublisher` and `Terminal` on the same `(node_id, panel_id)`
   rebases `epoch` above stored hub watermarks (both at `epoch = 1` with prior
   `acked_line_no` and at `epoch = 4` after offline initialization) without
   adopting stale line cursors, verifies removing and re-registering a panel
   advances `epoch`, and verifies `resize_immediately(14, 90, ...)` increments
   `epoch` with updated screen dimensions.
4. **Live PTY `ClientInput` & stale prompt rejection:** Verifies a stale
   `PromptAction` returns `InputOutcome::PromptStale` without writing to the
   PTY, while matching `PromptAction` and `RawBytes` inputs execute once on the
   PTY and report `InputOutcome::Delivered`.
5. **On-demand VNC device frame export and input dispatch (`sync_device`):**
   Verifies zero live frame reads and zero hub cache bytes while
   `active_watchers == 0`, proportional JPEG downscale and 64-bit word-hash
   unchanged-frame deduplication under `512 KiB`, quality step-down on high-entropy
   frames, and `DeviceAction` coordinate mapping and `RoleDenied` enforcement
   for `view_only` device panels.
