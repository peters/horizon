---
procedure: sync-conversation-files
feature: Device Sync conversation sent files (conversation-files-v1)
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device Sync conversation sent files test procedure

## 1. Purpose

This procedure proves that the wire messages of `conversation-files-v1` obey
their limits, and that a home serves only a file that an agent sent in a
conversation and that passes the home checks. `conversation-files-v1` is the
transfer of such a file from a home to an away device.

## 2. Applicability

- Candidate: any build that changes the `conversation-files-v1` wire types,
  their sanitizers, the home file service, the hub relay, the away client
  engine, or the away save engine.
- Platforms: Linux and macOS. The tasks are automated checks, and task 5.8 also
  has manual steps on an isolated desktop.
- This procedure does not test: Conversation UI rows, the automatic-save
  setting, or a transfer between two physical computers. The change that adds
  the UI rows and the setting adds those tasks.

## 3. Equipment and preconditions

- A checkout of the candidate with the Rust toolchain of the repository.
- `cargo nextest` (`cargo install cargo-nextest --locked`).

## 4. Setup

1. Open a shell in the root of the candidate checkout.

   Result: `git rev-parse HEAD` shows the candidate commit.

## 5. Tasks

### 5.1 CONVO-FILE-01: Protocol wire checks

1. Run the protocol unit tests of the sent-file messages:

   ```bash
   cargo nextest run --locked -p horizon-sync-protocol -- conversation_file
   ```

   Result: Six tests run and all pass. The names start with
   `conversation_file_` or `conversation_files_`.

2. Read the names of the tests in the output.

   Result: The output shows a test for the envelope round trip of the four
   messages, for the bounds of the request, for the edges of an OK chunk, for
   the shape of an error chunk, for the bounds of the ack and the cancel, and
   for the capability rule.

### 5.2 CONVO-FILE-02: Other transfers do not change

1. Run the protocol unit tests of the picture transfer and of the envelope
   sanitizer:

   ```bash
   cargo nextest run --locked -p horizon-sync-protocol -- conversation_picture
   cargo nextest run --locked -p horizon-sync-protocol -- sanitize
   ```

   Result: All tests pass.

### 5.3 CONVO-FILE-03: Home file checks

1. Run the unit tests of the home file service and of its session gate:

   ```bash
   cargo nextest run --locked -p horizon-core -- sync_conversation_file
   ```

   Result: Fourteen tests run and all pass.

2. Read the names of the tests in the output.

   Result: The output shows a test for each of these: a file of one chunk at
   the exact size limit, a file of more than one chunk with one ack for each
   chunk, the refusals by document identity, the groups of the refuse list,
   the refusals by the file checks (refuse list, owner, sizes) with the
   `NotFound` answer for a file that is not there, the idle and total
   timeouts, the ends of a transfer (cancel, unsubscribe, reset, new
   stream epoch, rate limit), a file that changes size between chunks, a home
   that sends no chunk without a request, and a request on a hub connection
   with and without the capability.

3. Check a subscriber that joins after the file left the live tail.

   ```bash
   cargo nextest run --locked -p horizon-core -- sync_history_sent
   ```

   The first subscriber loads the older page and receives the original
   document bytes and a picture. The second subscriber has the same live
   document. A request from it for that page position returns `NotFound`.
   Confirm the same refusal for a stale revision, a wrong index and a new
   subscription with the old ID. Check line zero, changed membership,
   overlapping pages and eviction at the shared position limit.
   Request the same file and picture while the home makes and sends newer
   revisions. A retained revision sent to that reader still works. A
   revision that the home skipped between sends must return `NotFound`.

### 5.4 CONVO-FILE-04: Capability of the home and of the away desktop

1. Run the capability tests:

   ```bash
   cargo nextest run --locked -p horizon-core -- hello_capabilities
   ```

   Result: All tests pass. `node_hello_capabilities_retains_every_baseline_and_optional_token`
   shows that a home declares `conversation-files-v1`.
   `sub_hello_capabilities_declares_conversation_files_with_conversation` shows
   that an away desktop declares `conversation-files-v1` alongside
   `conversation-v1`.

### 5.5 CONVO-FILE-05: Thread of the file work

1. Run the background work guard:

   ```bash
   cargo nextest run --locked -p horizon-ui --test background_work_guard
   ```

   Result: All tests pass. The table of the guard has an entry for
   `ConversationFileService` with the class `NotWindow`: the file work of the
   home does not run on the thread of a window.

### 5.6 CONVO-FILE-06: Hub relay, away engine, and three-party transfer

1. Run the hub relay tests:

   ```bash
   cargo nextest run --locked -p horizon-hub -- conversation_file
   ```

   Result: All tests pass. The nine tests show the capability in `Welcome`,
   the order of the five `begin` checks, the slot and the rate window of each
   device, the closed session when the lane of answers is full, the chunk and
   empty-file rules, the pacing and the owner of an ack or a cancel, the idle
   and total limits, the end of a transfer on disconnect, revoke,
   unsubscribe, and a removed panel, and the last chunk that holds the slot
   until the hub sends it.

2. Run the away engine unit tests and three-party integration tests:

   ```bash
   cargo nextest run --locked -p horizon-core -- away_engine
   cargo nextest run --locked -p horizon-core --test sync -E 'test(conversation_files::)'
   ```

   Result: All tests pass, covering consumer-driven acks, queue of 8, timeouts,
   cancel and drop, outcome mapping, real-file transfers, refusals, hostile home
   pacing and size errors, disconnect ends, and old hub or old home capability
   gates.

### 5.7 CONVO-FILE-07: Away save engine and automatic-save decision

1. Run the away save engine, automatic-save decision, and Downloads helper
   tests:

   ```bash
   cargo nextest run --locked -p horizon-core -- conversation_file_save
   cargo nextest run --locked -p horizon-core -- conversation_file_auto_save
   cargo nextest run --locked -p horizon-core -- downloads_folder_reads_xdg_user_dirs_and_falls_back_to_downloads
   ```

   Result: All 24 tests pass on Linux and all 25 tests pass on macOS. The
   output proves safe file name sanitization, the value of the macOS download
   mark and, on macOS, the mark on a saved file,
   private `0600` part-file writes and `0700` folder creation, collision
   numbering without replacement of files, symlinks, or folders, stale part
   cleanup capped at 64 entries, refusal of symlink target folders, worker
   streaming for empty and multi-chunk files, engine error and short-count
   cleanup, cancel and drop cleanup, 10 Hz progress wake rate limit with
   unconditional final wake, the 9-thread bound (`Busy` on the tenth request),
   and every automatic-save decision rule, epoch reset, and map bound.

### 5.8 CONVO-FILE-08: Text while a large file arrives

1. Run the tests of the chunk size:

   ```bash
   cargo nextest run --locked -p horizon-core -- sync_file_part
   ```

   Result: 13 tests run and all pass. They show a slow link, a small file, a
   fast link with a long delay, one slow chunk, repeated failed tries, the limit
   of 1,024 chunks, the time limit, and large messages and a large change in parts
   at the same time.

2. Do steps 3 to 6 on a task-owned isolated desktop, with a home and an away
   device that have private state. Follow
   [the isolated desktop fixture](../../../scripts/device-smoke/README.md#isolated-desktop-fixture).
   Prepare an agent panel that sent a file of 10 MiB with synthetic content.
3. Connect the away device through `horizon-netsim --profile weak-cell --seed 1`.
   Let the agent write three short lines. Measure the time from each line on the
   home to the same line on the away device.

   Result: This is the delay without a file.

4. Click **Download** for the file. While the file arrives, let the agent write
   one short line every 10 seconds. Measure each delay again.

   Result: The median of the delays is not more than 2 seconds above step 3.
   Record the median, the largest delay and the time of the complete file.

5. Compare the saved file with the file on the home with `sha256sum`.

   Result: The two values are equal.

6. Do steps 3 to 5 with the profile `long-haul`.

   Result: The file is complete, and the two values are equal. Record the same
   times.

## 6. Pass criteria

- Each test of task 5.1 to task 5.8 passes.
- The six tests of task 5.1, the 14 tests of task 5.3, the 24 tests
  (25 on macOS) of task 5.7, and the 13 tests of task 5.8 are in the output.
- In task 5.8, each file is complete and equal to the file on the home.

## 7. Cleanup

1. After task 5.8, close the test windows. Stop the `horizon-netsim` process and
   the hub that you started, and delete the private state and the saved files of
   the task. The other tasks do not start Horizon and do not write outside the
   build folder.

   Result: No test process remains, and the checkout has no new files outside
   `target/`.

## 8. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
