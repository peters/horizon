---
procedure: sync-conversation-poor-link
feature: Mirrored conversation behavior on an away device over poor network links
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Mirrored conversation over poor network links test procedure

## 1. Purpose

This procedure proves that a mirrored conversation on an away device stays usable, responsive, and exact across poor links (`clean`, `weak-cell`, `train`, `geo-satellite`), blackouts, reordering, duplication, and concurrent away devices.

## 2. Applicability

- Candidate: builds that change `crates/horizon-netsim/**`, `crates/horizon-sync-protocol/src/conversation/**`, `crates/horizon-hub/src/conversation/**`, `crates/horizon-hub/src/session.rs`, `crates/horizon-hub/src/session/**`, `crates/horizon-core/src/sync/conversation/**`, `crates/horizon-core/src/sync/subscriber/conversation.rs`, `crates/horizon-core/src/sync/subscriber/conversation_history.rs`, or `crates/horizon-core/src/sync/ws_poll.rs`.
- Platforms: Linux and macOS.
- This procedure does not test: TLS termination or tailnet ACL rules.

## 3. Safety

> **CAUTION:** USE A PRIVATE `HORIZON_HOME` AND AN ISOLATED DESKTOP ONLY. Do not point test runs at `~/.horizon`.

## 4. Equipment and preconditions

- Built `horizon`, `horizon-hub`, and `horizon-netsim` executables with recorded SHA-256 hashes.
- Synthetic agent fixtures only (no real session transcripts).
- For the cross-machine task: one Linux computer and one macOS computer on the same local network or tailnet.

## 5. Tasks

### 5.1 CONVO-LINK-01: Run the deterministic conversation qualification suite

1. Run the `horizon-netsim` profile tests and the conversation qualification suite:

   ```bash
   cargo nextest run --locked -p horizon-netsim -p horizon-core --test sync -E 'test(conversation_qualification::)'
   ```

   Result: All canonical profiles (`clean`, `mid-haul`, `long-haul`, `satellite`, `lossy-mobile`, `blackout`, `train`, `weak-cell`, `geo-satellite`) match `scripts/netsim-profiles.sh`, and every conversation qualification test passes with exact home-to-away document equality.

### 5.2 CONVO-LINK-02: Measure tail time, streaming latency, and input priority over `weak-cell` and `train`

1. Start a home workstation with a synthetic agent panel holding a full conversation history (1,500 or more lines).
2. Connect an away device through `horizon-netsim --profile weak-cell --seed 1`.
3. Subscribe to the agent panel and measure the time until the conversation tail is visible.

   Result: The tail is usable in less than 1.5 seconds on `weak-cell` and less than 3.0 seconds on `train`, and the complete history converges to match the home document.

4. Stream a long synthetic answer while typing messages and sending stop (`Esc`) from the away device.

   Result: Streamed changes appear on the away device within link latency plus 250 ms at p95. Away input reaches the home agent within link latency plus 150 ms at p95 with zero lost or duplicated inputs.

### 5.3 CONVO-LINK-03: Verify blackout recovery, stall state, and stale prompt refusal

1. While the away device views an active conversation, drop the link for 30 seconds and then restore it.
2. Repeat with a 5-minute blackout while the home continues publishing.

   Result: During each blackout, the away device keeps the last good document in a quiet reconnecting state (never blank) and refuses answers to any stale prompt or question card. After recovery, the away document matches the home document with zero duplicated or missing turns.

### 5.4 CONVO-LINK-04: Verify two-device isolation on Linux and macOS

1. Connect two away devices to one home workstation: one on a direct link and one through `horizon-netsim --profile weak-cell`.
2. Stream output on four or more agent panels at the same time.

   Result: The impaired away device does not slow the home UI or the direct away device. Both away devices converge to match the home document on every panel.

### 5.5 CONVO-LINK-05: Keep one session through short gaps

1. Run the tests of the hub session with a link that stands still or is slow:

   ```bash
   cargo nextest run --locked -p horizon-hub -E 'test(back_pressure::) + test(session::writer::) + test(session::connection::)'
   ```

   Result: All tests pass. A stop of 5 seconds does not end the session, and each frame arrives complete, one time and in order.

2. Connect an away device through `horizon-netsim --profile weak-cell --seed 1`. Subscribe to an agent panel that streams a long answer.
3. Stop the `horizon-netsim` process for 10 seconds with `kill -STOP <pid>`, and then continue it with `kill -CONT <pid>`. Do this three times, with 30 seconds between the stops.

   Result: The log of the hub shows no new session of the away device. After each stop, the output continues and matches the home document.

4. Type a message on the away device immediately after a stop, while the hub still sends the output that waited.

   Result: The message arrives at the agent one time. It does not wait until all output is on the away device.

5. Stop the `horizon-netsim` process for 40 seconds, and then continue it.

   Result: The hub ends the session after the silence limit of 25 seconds. The away device connects again and matches the home document.

6. Keep output waiting on the home, for example with a command that prints lines without a pause. Keep the away device on `weak-cell` for 3 minutes. Do this with a home on Linux and with a home on macOS.

   Result: The link is slow, but it works. The hub keeps one session for the 3 minutes. All output arrives, one time and in order. Record the longest time between two arrivals.

7. Do step 6 again on a link of 24 kbit/s. Use a disposable Linux computer or a network namespace, and shape its interface with `tc qdisc` and `netem rate 24kbit`. Write the `tc` command in the record of results. Do not type on the away device during this step.

   Result: The same as in step 6. The longest time between two arrivals is less than 25 seconds.

8. On `weak-cell`, send a file of 1 MiB from the away device to an agent panel. Do the steps of [the file drop procedure](sync-mirror-file-drop.md). When the upload starts, stop the `horizon-netsim` process for 10 seconds, and then continue it. One frame of 256 KiB takes about 18 seconds on this link, and about 28 seconds with the stop.

   Result: The hub keeps the session, and the file arrives complete. If the session ends, record the side that ended it.

### 5.6 CONVO-LINK-06: Type while a large document loads

1. Prepare an agent panel with a conversation of 1 MiB or more, and a terminal panel with a shell.
2. Connect an away device through `horizon-netsim --profile weak-cell --seed 1`. Open the terminal panel, and then subscribe to the agent panel.
3. When the document starts to load, type one key in the terminal panel. Measure the time from the key to the character on the screen, and the time until the document is complete.

   Result: The character is on the screen before the document is complete. The document arrives complete, and its text is the same as on the home.

4. Do steps 2 and 3 again. While the document loads, let the agent write on the home without a pause.

   Result: The document arrives complete at the first try. The away device then gets a new document or the missing changes, and it matches the home.

### 5.7 CONVO-LINK-07: Send urgent messages before a large document

Do this task with a home on Linux. On macOS the order is the same, but the send buffer of the system still holds data in front of an urgent message.

1. Prepare an agent panel with a conversation of 2 MiB or more, and a terminal panel with a shell.
2. Connect an away device through `horizon-netsim --profile weak-cell --seed 1`. Open the terminal panel, and then subscribe to the agent panel.
3. While the document loads, type one key in the terminal panel each second. Measure the time from the key to the character on the screen.

   Result: The document does not stop the answers. Each answer arrives after the delay of the link in both directions and the time for one step of the hub. A step has about 64 KiB and one more chunk of the document. The document arrives complete.

4. Do steps 2 and 3 again with the profiles `train` and `long-haul`.

   Result: The same as in step 3.

5. Use a disposable Linux computer or a network namespace. Shape its interface with `tc qdisc` and `netem rate 50mbit delay 100ms`, and then do the same with 200 ms and 300 ms. Load a document of 8 MiB from the candidate and from the version before it. Write the `tc` commands in the record of results.

   Result: The time of the candidate is at most 5 percent longer.

### 5.8 CONVO-LINK-08: Stop the link while an agent writes

1. Run the tests for changes that wait:

   ```bash
   cargo nextest run --locked -p horizon-sync-protocol -p horizon-core -p horizon-hub -E 'test(join::) + test(joined_)'
   ```

   Result: All tests pass.

2. Prepare an agent panel with a conversation of 300 KB or more. Connect an away device through `horizon-netsim --profile lossy-mobile --seed 1`, and subscribe to the panel. Wait until the document is complete.
3. Let the agent write a long answer on the home. During the answer, stop the `horizon-netsim` process for 5 seconds with `kill -STOP <pid>`, and then continue it with `kill -CONT <pid>`. Do this three times, with 10 seconds between the stops. Record the bytes that `horizon-netsim` sent to the away device.

   Result: After each stop, the answer on the away device continues and matches the home. The device does not load the complete document again: the bytes after a stop are much less than the size of the document.

4. Do steps 2 and 3 again with the profile `long-haul`.

   Result: The same as in step 3.

5. While the link stands still, clear the conversation of the agent, and let the agent write a new answer.

   Result: The away device shows the new conversation and no block of the old one.

### 5.9 CONVO-LINK-09: Keep one session while a large message arrives

1. Run the tests for a message that arrives slowly:

   ```bash
   cargo nextest run --locked -p horizon-core -E 'test(ws_poll::) + test(sync_part_of_a_message) + test(slow_message::)'
   ```

   Result: All tests pass.

2. Prepare a synthetic agent panel with a short conversation, and a terminal panel with a shell. Use a disposable Linux computer or a network namespace for the away device. Shape the traffic in the two directions with `tc qdisc` and `netem rate 24kbit delay 200ms`. Write the `tc` commands in the record of results.
3. Connect the away device. Open the terminal panel, subscribe to the agent panel, and wait until the document is complete.
4. Add 25 paragraphs of 8,000 characters to the conversation of the synthetic agent in one step (about 200 KB). Do not type on the away device.

   Result: The text arrives after about 70 seconds and matches the home. The log of the hub shows no new session of the away device.

5. Do step 4 again. Two seconds after the change, type one key in the terminal panel.

   Result: The character is on the screen one time, and the text matches the home. The away device can end the session one or more times, because the receipt of the key waits behind the change (`SYNC-113`). The change then starts again.

6. Do step 4 again. Ten seconds after the change, stop all packets with `netem loss 100%`. After 40 seconds, restore the shape of step 2.

   Result: The away device ends the session 25 seconds after the last byte. It connects again and matches the home.

### 5.10 CONVO-LINK-10: Load older pages on a slow link

1. Run the tests for an older page that arrives slowly:

   ```bash
   cargo nextest run --locked -p horizon-core --lib -E 'test(slow_history::) + test(away_history_)'
   ```

   Result: All tests pass.

2. Run the measurement. It has 56 simulated links at the same time and needs about 10 minutes. Use a computer that does no other work. The links need about 1,500 open files, so set the limit first.

   ```bash
   ulimit -n 4096
   cargo test --locked -p horizon-core --test sync -- --ignored --nocapture sync_older_pages_load_on_a_slow_link
   ```

   Result: The test passes and prints one table row for each scenario. All pages load in each scenario, except in the two rows `lossy-mobile` with 1600 KiB and `lossy-mobile` with 3 panels. These two rows are above the longest answer time. Record their numbers.

3. Prepare a synthetic agent panel with a conversation of 3,000 or more lines. Connect an away device through `horizon-netsim --profile weak-cell --seed 1`. Scroll up in the conversation until the row for earlier messages shows.

   Result: The older messages show. Each older message shows one time and in order.

4. Scroll up again. While the row shows, stop the `horizon-netsim` process for 20 seconds with `kill -STOP <pid>`, and then continue it with `kill -CONT <pid>`.

   Result: The older messages show without an action of the person.

### 5.11 CONVO-LINK-11: A large change on a slow link

1. Run the tests for a change that goes in parts:

   ```bash
   cargo nextest run --locked -p horizon-core --lib -E 'test(conversation::tests::parts::) + test(revisions::tests::)'
   ```

   Result: All tests pass.

2. Prepare a synthetic agent panel with a short conversation, and a terminal panel with a shell. Use a disposable Linux computer or a network namespace for the away device. Shape the traffic in the two directions with `tc qdisc` and `netem rate 24kbit delay 200ms`. Write the `tc` commands in the record of results.
3. Connect the away device. Open the terminal panel, subscribe to the agent panel, and wait until the document is complete.
4. Add 125 paragraphs of 1,000 characters to the conversation of the synthetic agent in one step (about 128 KB). Do not type on the away device.

   Result: The first new paragraphs show after some seconds, and more follow in steps from the top to the bottom. After about one minute, the text matches the home. Each paragraph shows one time.

5. Do step 4 again. While the text arrives, type one key each second in the terminal panel.

   Result: Each character is on the screen one time. If the away device ends the session, the paragraphs that arrived stay, and the next ones follow. The text does not start again. At the end, it matches the home.

6. Do step 4 again. While the text arrives, disconnect the away device for 60 seconds, and connect it again.

   Result: The paragraphs that arrived stay on the screen. The next ones follow, and the text matches the home.

7. Do step 4 again with a text that ends with a question of the agent, and answer the question on the home while the text arrives.

   Result: The away device shows no open question that already has its answer. At the end, it matches the home.

### 5.12 CONVO-LINK-12: A tool run in pieces

1. Run the tests for a tool run that goes in pieces and that comes in pieces:

   ```bash
   cargo nextest run --locked -p horizon-core --lib -E 'test(parts::tool_runs::) + test(publisher::pieces::tests::) + test(above_a_tool_run_in_pieces)'
   cargo nextest run --locked -p horizon-core --lib -E 'test(conversation::tests::run_pieces::)'
   cargo nextest run --locked -p horizon-sync-protocol --test conversation_tool_run_pieces
   ```

   Result: All tests pass.

2. Prepare a synthetic agent panel, and shape the traffic as in step 2 of CONVO-LINK-11, with `rate 200kbit delay 200ms loss 3%` to the away device and `rate 120kbit delay 200ms loss 3%` from it. Connect the away device, and open the agent panel.
3. Let the synthetic agent make 12 edits of 64 lines, one directly after the other, with 5 seconds between them and no text between them. After the second edit, open the tool run on the away device.

   Result: The away device shows one tool run. Its number of calls increases. The run stays open. When the view is above the end, it does not move. Each edit shows one time and in the correct order.

4. Close the tool run, and let the agent make 4 more edits.

   Result: The run stays closed, and its number of calls is 16.

5. Disconnect the away device for 30 seconds while the agent makes 4 more edits, and connect it again.

   Result: The away device shows one run with 20 calls. The text matches the home.

6. Let the agent write one paragraph and then run 40 commands with a short output.

   Result: The away device shows the first run, the paragraph and one new run with 40 calls.

## 6. Pass criteria

- `CONVO-LINK-01` through `CONVO-LINK-12` pass.
- All `SYNC-01` through `SYNC-134` (and new conversation-link rows) remain `Pass`.
- No private host names, IP addresses, or credentials appear in logs or reports.

## 7. Cleanup

1. Stop all test `horizon`, `horizon-hub`, and `horizon-netsim` processes.
2. Delete temporary `/tmp` test directories.

   Result: No test process or temporary state remains.

## 8. Record of results

Put the candidate binary SHA-256 hash, measured numbers, and test output in the pull request body or in `docs/testing/reports/`.
