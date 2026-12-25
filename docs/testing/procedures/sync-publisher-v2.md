# Sync v2 Node Publisher (`horizon-core::sync`) Test Procedure

Validates the off-UI-thread Sync v2 node publisher, terminal grid SGR export,
monotonic scrollback line tracking across ring-buffer rotation and offline
overruns, epoch resets on terminal resize, and `ClientInput` (`RawBytes` and
`PromptAction`) delivery against an in-process `horizon-hub` and a real Unix PTY.

## Automated Verification

```bash
cargo fmt --all -- --check
./scripts/check-maintainability.sh
RUSTFLAGS="-D warnings" cargo nextest run --locked -p horizon-core --test sync -E 'test(publisher_pty::) | test(browser::) | test(device::) | test(input_with_enter::) | test(ended_program_input::)'
HORIZON_CI_SHARD=libs bash scripts/ci-cargo-test-shard.sh
cargo clippy --locked --all-targets --features trace-profiling -- -D warnings
cargo clippy --locked --workspace --lib --bins --examples -- -D warnings -D clippy::unwrap_used -D clippy::expect_used
cargo clippy --locked -p horizon-core --all-targets -- -W clippy::pedantic
```

## Scenarios Covered

1. **Real PTY mid-output sever, scrollback rotation, and overrun recovery (`sync::publisher_pty`):**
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
6. **A message and its Enter in one input (`sync::input_with_enter`, `SYNC-183`):**
   A shell program draws the input field of an agent on a real PTY. The first
   test cuts the link of the away device after the text arrived. With two
   inputs, the text stays in the field without its Enter. With one input, the
   program gets the text and the Enter one time, and the repeat of the input
   gives the result again. The second test cuts the link of the home between
   the text and the Enter.
7. **Input after the program ended (`sync::ended_program_input`, `SYNC-196`):**
   The program of a panel ends on a real PTY, and the panel stays in the catalog.
   The next inputs of the away device get `TargetMissing`. After a new terminal
   starts in the panel, an input is `Delivered` again. A second test ends a program
   in a shell and makes sure that the shell still takes input.

## One Input for a Message and Its Enter

Use synthetic text only. The first two tasks belong to `SYNC-183`. The third task
belongs to `SYNC-204`.

### ONE-INPUT-01: Automated part

1. Run `cargo nextest run -p horizon-sync-protocol -p horizon-hub -p horizon-core -- submit enter placeholder longest_welcome`.

   Result: Each test passes. The tests read recorded screens of Claude Code,
   Codex and Agy.

### ONE-INPUT-02: Agents at a home

Equipment:

- A home of this build with one panel for each agent: Claude Code, Codex, Agy
  and OpenCode. Each agent runs in its own empty folder.
- An away device that uses the capability `input-submit-v1`.

> **CAUTION:** DO NOT USE A FOLDER WITH REAL WORK. The agents can change files
> in the folder where they run.

1. Send a message of one line to Claude Code.

   Result: The agent starts to work. The away device shows the message as
   delivered.

2. Write `draft` in the input field of the agent at the home. Then send a
   message from the away device.

   Result: The away device gives the text back with a reason. The field shows
   only `draft`.

3. Delete `draft` at the home.

   Result: The input field is empty.

4. Send a message, and disconnect the network of the away device less than one
   second later.

   Result: The agent starts to work.

5. Connect the network again.

   Result: The away device shows the message as delivered. The agent got it one
   time.

6. Ask the agent to make the file `sample.txt`. Wait until the agent asks for a
   permission. Then send a different message.

   Result: The away device gives the text back with a reason. The question of
   the agent stays open, and the file `sample.txt` does not exist.

7. Select **No** at the home. Then send a message of 40 lines. Use 30 characters
   or more in each line.

   Result: The agent gets the full message. The away device sent it as one input.

8. Paste a text of 40 lines into the input field at the home. Then send the
   message of step 7 again.

   Result: The away device gives the text back with a reason. The field shows
   only the placeholder of the paste at the home.

9. Delete the text at the home. Then send a message of one line with 2000
   characters.

   Result: The agent gets the full message. For Claude Code, the away device sent
   the text and its Enter as two inputs. For Codex, it sent one input.

10. Send a message with one picture and one line of words.

    Result: The agent starts to work. Its input field is empty.

11. Wait 10 seconds after the agent stops. Then send a message with two pictures
    and no words.

    Result: The agent got the two pictures. The away device sent them as one
    input.

12. Do steps 1 to 11 with Codex.

    Result: The results are the same. In the terminal, the message of step 11 is
    `[Image #1] [Image #2]`.

13. Do steps 1 to 11 with Agy.

    Result: The results are the same, but the away device sends the two long
    messages and the two messages with pictures as two inputs.

14. Send a message of one line to OpenCode.

    Result: The agent gets the message. The away device sent the text and its
    Enter as two inputs.

### ONE-INPUT-03: Messages from an away desktop

Equipment:

- A home of this build with one panel of Claude Code and one panel of Pi. Each
  agent runs in its own empty folder. Set `"tuiMode": "regular"` in the settings of
  Pi. In its full-screen mode, and for OpenCode, a desktop shows only the Terminal
  view, and that view has no composer.
- An away desktop of this build with **Full access** and the Conversation view.
- An away desktop of this build that uses an older hub without `input-submit-v1`.

1. Run `cargo nextest run -p horizon-core -p horizon-ui -- sync_ mirrored_panel`.

   Result: Each test passes.

2. Send a message of one line to Claude Code from the composer.

   Result: The composer shows **Sent to terminal**. The agent starts to work. The
   agent got the message one time.

3. Write `draft` in the input field of the agent at the home. Then send a message
   from the composer.

   Result: The message comes back into the composer with a reason. The field shows
   only `draft`.

4. Delete `draft` at the home. Then send a message, and disconnect the network of
   the away desktop less than one second later. Connect it again after 10 seconds.

   Result: The agent got the message one time and started to work.

5. Send a message to Pi from the composer.

   Result: The agent gets the message one time. The away desktop shows no banner
   about an input that was not delivered.

6. Send a second message to Pi from the composer.

   Result: The agent gets the message one time.

7. On the away desktop, call `sync_simulated_link` with
   `{"operation": "start", "custom": {"delay_ms": 1000}, "duration_secs": 900}`.
   Wait until the away desktop is connected again. Send a message to Pi from the
   composer. Disconnect the network of the away desktop between one and two seconds
   later. Connect it again after 10 seconds.

   Result: The agent gets the message one time. The composer is empty and does not
   show **Draft not queued. Send it when connected.**

8. Call `sync_simulated_link` with `{"operation": "stop"}`.

   Result: The away desktop connects again.

9. Send a message to Claude Code, and select a different panel immediately. Wait
   10 seconds. Then select the panel of Claude Code.

   Result: The agent got the message one time. The composer is empty.

10. Do step 2 on the away desktop that uses the older hub.

    Result: The agent gets the message one time.
