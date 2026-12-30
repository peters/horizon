# Test procedure: Device Sync conversation stream (`conversation-v1`)

This procedure verifies the `conversation-v1` capability.

## Automated checks

### CONVO-SYNC-01: Protocol wire schema, bounds, chunking, and old-peer compatibility

Run both test suites.

```bash
cargo nextest run --locked -p horizon-sync-protocol --test conversation_v1 --test conversation_divider --test conversation_fallback_approval
```

All tests must pass. Check these results for `SYNC-163`.

- A new client receives the same divider ID and label from a full document,
  a delta and an older page.
- An older client reads the label as an italic agent paragraph.
  A new client reads the same paragraph from an older home as agent text.
- A label at the byte limit passes. A longer label fails. A flag on another
  block kind, a link, a second inline or a blank label also fails.

Check pending previews (`SYNC-166`).

1. Run `cargo nextest run -p horizon-conversation -p horizon-sync-protocol -p horizon-core -- pending_previews conversation_full_chunk_boundaries_exact_at_size_limit`.
2. Fill the first chunk exactly. Two identical pending lines must go
   on the final chunk. Reassembly restores both. A nonfinal preview,
   a blank or multiline preview and a list over the bound must fail.
3. Hold the original full snapshot. Two deltas with no block changes
   take the live list from two identical items to one and then zero.
   Expect the held snapshot, blocks and status to remain unchanged.
4. In CONVO-SYNC-02, `hub_relays_conversation_full_delta_resync_and_revoke_unsubscribe`
   forwards the duplicate lines and the replacement on the same panel.
   An older relay can drop the extra fields. Never infer delivery.
5. Run `pending_previews_wait_for_the_whole_reply_on_reconnect`. Reconnect
   to the same store with two identical pending lines. Keep the last
   document visible but treat the list as stale. Check one subscription
   with a zero base. Withhold the last chunk at the same revision and
   check that the list is still stale. Finish the full reply and check
   the two entries. Remove both. A new connection must now resume with
   the saved epoch and revision. Repeat with no disconnect event.

Check the other protocol results.

- Round-trip and lossless model conversion for every block, node, inline, code
  token, embed, and question type.
- Golden byte stability for all six messages (fields `90` to `95`).
- Multi-chunk `ConversationFull` splitting (up to `16` chunks), exact size
  boundary handling, linear-time packing at `MAX_BLOCKS`, and oversized
  `ConversationDelta` fallback.
- Bounded in-order chunk reassembly round-trip equality and refusal of
  out-of-order, duplicate, or over-limit chunks without growing memory.
- Boundary checks for every `DocumentLimits` constant, disallowed link target,
  unused variant field, and invalid revision or chunk index.
- Fuzz-like truncated, oversized, and random payloads never panic.
- Capability negotiation and older-peer `WireCodecError::EmptyEnvelope`
  behavior.
- The receiver accepts `approval_open = true` only with `Unavailable`.
  An older client ignores the flag. A client that gets a fallback from
  an older home reads `false`.
- Run `sync_question_fallback_keeps_the_epoch_and_only_flags_the_approval`
  in `horizon-core`. Two subscribers see a clear flag for a complete open
  question, a set flag for permission and a clear flag on return. The
  first document after the form closes keeps the epoch.
- The receiver accepts `start_page = true` only with `NoConversationForm`
  (`SYNC-246`). An older client ignores the flag. Run
  `sync_start_page_goes_to_the_away_device_and_ends_with_a_sign_in_or_the_first_turn`
  in `horizon-core`.

### CONVO-SYNC-02: Hub RAM-only relay, isolation, direction, per-device limits, and loss-free queue bounds

Run the hub relay integration tests and outbound queue unit/property tests:

```bash
cargo nextest run --locked -p horizon-hub --test conversation_relay
cargo nextest run --locked -p horizon-hub --lib conversation
```

Confirm that all tests pass (integration tests in `tests/conversation_relay.rs`,
and unit and property tests in `src/conversation/`):

- Full, delta, and resync relay between a home node and an away device
  (including `View & approve` role), with immediate `ConversationUnsubscribe`
  to the home on device revocation and zero SQLite persistence.
- Capability isolation for an older home node without `conversation-v1`
  (replying `ConversationFallback::Unavailable`) and fatal `policy_violation`
  on wrong-direction frames.
- Per-panel bounded outbound state (`8` deltas per panel, `512` data frames,
  `8 MiB`, and `128` tracked panels per session): the hub joins a delta without
  room with the last waiting one of its panel and sends no
  `ConversationResync`. A lost delta on a noisy panel keeps an idle panel's
  delta and `ConversationFallback::PanelClosed` intact, emits one
  `ConversationResync` (`last_revision = 0`) for that panel, never delivers a
  later chunk of an old full assembly after chunk `0` of a new one, and resumes
  a consistent state after the home sends a fresh full document.
- Randomized property test across interleavings of full documents, deltas,
  fallbacks, closes, and slow/fast drains asserting zero silent gaps,
  convergence to the home's latest state (or explicit resync/fallback), and
  strict frame/byte/panel bounds.
- Per-device subscription (`64`) and control rate (`128` per `10` s) limits
  shared across multiple sessions of one device, released on session close and
  immediate device revocation (with delivery stopping at once), and isolated
  between independent devices.

Run the home publisher and away receiver automated suite before the
two-machine checks:

```bash
cargo nextest run --locked -p horizon-core --test sync -E 'test(conversation::)'
cargo nextest run --locked -p horizon-core --lib -- sync::conversation
cargo nextest run --locked -p horizon-core --lib -- sync::subscriber::conversation
```

## Two-machine checks

These tasks verify `conversation-v1` across two real computers over a private
network (one Linux computer and one macOS computer). Do not record private host
names, tailnet names, IP addresses, or local paths in any report.

### Prerequisites

- Two computers on the same private network (for example Linux as the home
  workstation and macOS as the away device, then repeat with roles swapped if
  needed).
- The same candidate Horizon build on both computers (and on any separate
  `horizon-hub` if used).
- One supported coding agent installed on the home workstation (for example
  Claude Code, Codex, OpenCode, or Agy).
- An isolated `HORIZON_HOME` directory on each computer so user settings stay
  untouched.

### CONVO-SYNC-03: Initial full document and live streaming across machines

1. On the home workstation, use the isolated settings store
   (`features.conversation_view` is `true` by default) and start Horizon in
   Home mode (or `horizon home` headless).
2. Open one agent panel on the home workstation and start a short conversation.
   Keep the panel hidden or in Terminal view on the home workstation to make
   sure that the away subscription drives the reader independently.
3. On the away device, use the default settings (`features.conversation_view`
   is `true` by default), pair with the home workstation with an
   eight-character pairing code, and connect.
4. Make sure `Welcome.capabilities` includes both `conversation-v1` and
   `conversation-epoch-v1` and that the away device receives `ConversationFull`
   with the same blocks and order as the home workstation.
5. Send a follow-up prompt to the agent so it streams an answer. Confirm that
   subsequent updates arrive as `ConversationDelta` frames and converge to the
   exact document on the home workstation.

### CONVO-SYNC-04: Reconnect and resume (including during a large multi-chunk document)

1. While the agent panel is subscribed on the away device, pause or drop the
   network link on the away device for 5 seconds while the agent prints one new
   reply on the home workstation.
2. Restore the network link on the away device.
3. Confirm that the away device reconnects, sends `ConversationSubscribe` with
   its last applied revision, receives a `ConversationDelta` (without a full
   document resend when the revision is in the history of 16 documents), and matches
   the home document.
4. Repeat with a large conversation that splits across 3 or more
   `ConversationFull` chunks: drop the network link on the away device after
   chunk `0` arrives and before the last chunk arrives, then restore the link
   to the same home store.
5. Confirm that the away device clears the incomplete partial assembly on
   disconnect and reconnect, accepts chunk `0` of the resent full document for
   the same `(stream_epoch, revision)` without triggering a resync storm, and
   converges to the complete home document.

Do this part for `SYNC-184`. The away device must be the only device that reads
the panel.

6. Run `cargo nextest run -p horizon-core -p horizon-hub -- sync_resume`.

   Result: All the tests pass. They cover a return after 3 seconds, 20 minutes,
   29 minutes and 30 minutes, five new turns during a pause, three changed
   blocks, two devices with different cursors, a cleared conversation and the
   memory limit with 50 panels.
7. On the home workstation, open an agent panel with a conversation of at least
   600 turns. Give the agent no work.
8. On the away device, open the same panel in Conversation view. Scroll up until
   one older page loads. Record the message at the top of the view.
9. Disconnect the network link of the away device for 3 seconds. Then connect
   it again.

   Result: The recorded message stays at the top of the view. The older page
   does not load again. The view does not become empty.
10. Record the number of bytes that the new connection received. On Linux, use
    `ss -tin` for the connection to the hub.
11. Disconnect the network link for 10 minutes. During this time, let the agent
    write five replies. Then connect the link again, wait until the view is
    current, and record the received bytes again.

    Result: The five replies show one time each, in the correct order. The
    number of bytes increases only by approximately the size of the five replies.
12. Stop Horizon on the home workstation. Start it again while the network link
    of the away device is disconnected, and start the same agent session again.
    Then connect the link, wait until the view is current, and record the
    received bytes again.

    Result: The conversation is complete and correct. This connection received
    more bytes than the connections in steps 10 and 11. The difference is
    approximately the size of the conversation document.
13. Disconnect the network link again. While it is disconnected, clear the
    conversation in the agent on the home workstation. After 10 seconds, connect
    the network link again.

    Result: The away device shows the cleared conversation. No earlier message
    comes back.
14. Connect a second away device and open the same panel. Disconnect the first
    away device for 10 seconds while the agent writes one reply. Connect it
    again.

    Result: The two away devices and the home show the same reply one time.

Do this part for `SYNC-197`. Use one away device and an agent panel in
Conversation view with at least 600 turns.

15. Run `cargo nextest run -p horizon-core -p horizon-ui -- off_screen back_on_screen`.

    Result: All the tests pass. They cover the held cursor, the limits of time,
    count and size, a new connection, and a panel that closed.
16. On the away device, scroll up until one older page loads. Record the message
    at the top of the view.
17. Move the canvas until the panel is fully off the screen. Let the agent write
    one reply. After 10 seconds, move the canvas back.

    Result: The recorded message is at the top of the view immediately. The older
    page does not load again. The terminal can show for one frame.
18. Scroll to the end of the conversation.

    Result: The new reply shows one time.
19. Move the canvas until the panel is off the screen again. Clear the
    conversation in the agent on the home workstation. After 10 seconds, move the
    canvas back.

    Result: The view shows the cleared conversation after the home answers. No
    earlier message stays on the screen.
20. Move the canvas until the panel is off the screen again. Disconnect the
    network link for 5 seconds and connect it again. Then move the canvas back.

    Result: The away device gets the complete document again, and the
    conversation is correct.

### CONVO-SYNC-05: Capability off and fallback states

1. On the home workstation, enter an alternate-screen program in the agent
   terminal (for example `less` or `vim`). Confirm the away device receives
   `ConversationFallback::AlternateScreen` and falls back to the terminal
   mirror. Exit the alternate-screen program and confirm the conversation
   document resumes.
2. Close the agent panel on the home workstation. Confirm the away device
   receives `ConversationFallback::PanelClosed`.
3. Restart the home workstation with `features.conversation_view = false`.
   Confirm that the home does not advertise `conversation-v1`, the away device
   receives `ConversationFallback::Unavailable`, and the terminal mirror works
   unchanged (colors, Unicode, box drawing, and live input).
4. Enable the feature again. Do [CV-136](conversation-view.md#67-away-devices).
   Check the approval notice while the prompt is open. Check that the
   notice goes away when the prompt closes.
5. Open a new Claude Code panel on the home and send no message. Confirm that
   the away desktop shows **No messages** with the composer (`SYNC-246`).
   Send a message from the away desktop. Confirm that the message and the
   reply replace the page, and that the terminal mirror does not show.

### CONVO-SYNC-06: Composer bytes and Enter delay

1. From the away device with **Full access**, submit a multi-line message with
   an attached home path through the composer path (`plan_submit_bytes` over
   `ClientInputPayload::RawBytes`). With `input-submit-v1`, this is one input
   and the home writes the `\r` (`SYNC-204`). With an older hub or home, the
   device sends the `\r` as a second input after `250 ms`.
2. Confirm that the agent on the home workstation receives the exact bracketed
   paste bytes in order and submits only after the delayed carriage return.

### CONVO-SYNC-07: Revocation during active subscription

1. With the away device subscribed to a live agent panel, run **Revoke** (or
   `horizon home revoke <device_id>`) on the home workstation.
2. Confirm that the away device disconnects at once, receives no further
   conversation updates, and the home workstation stops building conversation
   updates for the unsubscribed panel.

### CONVO-SYNC-08: Older history wire messages (`conversation-history-v1`)

1. Run the `horizon-sync-protocol` tests `conversation_history_messages_roundtrip_and_validate`,
   `older_away_client_decodes_conversation_full_and_delta_with_history_extent_fields`, and
   `conversation_history_envelope_roundtrip_and_rejects_malformed_or_out_of_order_chunks`.
2. Confirm that `ConversationHistoryRequest` (envelope field `111`) and
   `ConversationHistoryPage` (envelope field `112`) round-trip through
   `decode_and_sanitize_envelope`, reject invalid identifiers, malformed chunks,
   and out-of-order chunks, and keep `ConversationFull` and `ConversationDelta`
   backward-compatible for older away devices that ignore fields `12..14` and `11..13`.

### CONVO-SYNC-09: Older history home and hub relay (`conversation-history-v1`)

1. Start the hub and a home workstation with `features.conversation_view = true`.
   Confirm that the hub advertises `conversation-history-v1` in `Welcome` and
   that the home advertises `conversation-history-v1` in `NodeHello`.
2. Subscribe an away client to a 600-turn agent panel. Confirm that
   `ConversationFull` carries `has_more_above = true`, `unloaded_older_rows > 0`,
   and `loaded_history_rows > 0`. On a short panel with no scrollback above the
   tail, confirm `has_more_above = false` and `loaded_history_rows > 0`.
3. Send `ConversationHistoryRequest` from the away client through the hub to the
   home. Confirm that the hub rewrites `subscriber_id` on the request, the home
   returns chunked `ConversationHistoryPage` blocks strictly below `before_line`
   while live output streams, and the hub clears `subscriber_id` on delivery.
4. Confirm that the hub rejects wrong-direction frames with a fatal error, and
   returns `ConversationHistoryOutcome::Unavailable` for unsubscribed panels or
   when the home does not advertise `conversation-history-v1`.
5. Confirm that the hub drops late pages for superseded requests, duplicate or
   late pages after a request ended, and stale pages after `stream_epoch`
   rotates, without replacing or disrupting the next request.
6. Confirm that the home returns `StaleEpoch` for mismatched epochs and ignores
   `ConversationHistoryRequest` when `Welcome` omits `conversation-history-v1`.
7. Start a panel with a scrollback limit of 3000 rows and 300 turns. Subscribe,
   then stream 500 more turns, so that the scrollback reaches its limit. Send
   the first `ConversationHistoryRequest` with `before_line` set to the first
   block line of the live tail. Confirm that each block of the page starts
   below `before_line`, that the page ends directly above the live tail, and
   that only the last page block can repeat rows of the first live tail block.
8. Send a request with `before_line` above the first block line of the live
   tail. Confirm that the home returns `Unavailable` with no blocks.
9. Clear the scrollback of the panel (`CSI 3 J`) and send a request with the
   old `stream_epoch` and the old `before_line`. Confirm that the home returns
   `StaleEpoch` with no blocks, and that the next `ConversationFull` carries a
   new `stream_epoch`.

### CONVO-SYNC-09: Forward prompt suggestions to away devices (`SYNC-171`)

Run the protocol, hub, core, and away-mirror UI tests.

```bash
cargo nextest run -p horizon-sync-protocol --test conversation_v1 -- prompt_suggestion
cargo nextest run -p horizon-hub --test conversation_relay -- hub_relays_conversation_full_delta_resync_and_revoke_unsubscribe
cargo nextest run -p horizon-core -- sync_conversation_prompt_suggestion receiver_prompt_suggestion
cargo nextest run -p horizon-ui --bin horizon -- away_mirror_displays_and_accepts_home_prompt_suggestion_without_pty_writes
```

All tests must pass. Check these results.

1. `ConversationFull` carries `prompt_suggestion` (field `16`) only on the final
   chunk (`chunk_index + 1 == chunk_count`). A non-empty value on a non-final
   chunk fails validation.
2. `ConversationDelta` carries `prompt_suggestion` (field `15`) as a complete
   replacement. An empty string clears the active suggestion on the receiver.
3. Values over `MAX_PROMPT_SUGGESTION_BYTES` (1,024 bytes), whitespace-only
   non-empty values, C0/DEL/C1 control characters, and deceptive display
   characters (`is_deceptive_display_char`) fail validation.
4. Changing or clearing only `prompt_suggestion` on the home panel advances the
   published revision and sends a `ConversationDelta` even when the document
   blocks and status are unchanged.
5. An away mirror displays the live `prompt_suggestion` in its empty composer
   while waiting for input, fills the local draft on plain `Space` or `Tab`
   with zero PTY or wire writes, and withholds the suggestion on fallback,
   working, card, or offline-cache states.
6. An older home that omits field `16` / `15` leaves `prompt_suggestion` as
   `None`, and an older away client ignores the additive fields.

### CONVO-SYNC-10: Messages and own answers against the live home screen (`SYNC-172`, `SYNC-190`, `SYNC-220`, `SYNC-221`)

```bash
cargo nextest run -p horizon-core -- message_guard question_answer transcript_view
cargo nextest run -p horizon-ui -- mirrored_question
```

All tests must pass. Then do this check with a home, an away desktop with
**Full access**, and a test folder that has no private data.

1. On the home, start Claude Code. Ask it for one question with three options.
2. On the away desktop, type `Fig` as your own answer on the card and send it.
   Result: the agent receives `Fig` as the answer. It selects no option.
3. Ask for one more question. While the agent works, write a message on the
   away desktop. Send it at the moment that the question opens. Do this step
   five times.
   Result: each message goes to the agent as a message before the question, or
   the away desktop shows why it did not go. No message selects an option.
4. Ask for one more question. Answer it in the terminal of the home. Then send
   an answer from the old card on the away desktop before the card closes.
   Result: the agent receives one answer only. The late answer does not become
   a message.
5. On the home, open the Terminal view and type `left over`. Do not press
   Enter. On the away desktop, write a message and send it.
   Result: the agent receives nothing. The away desktop shows that the
   terminal input field is not empty. The message is in the composer again.
   Clear the field on the home and send again. The agent receives the message
   one time, without `left over`.
6. Make a permission prompt open on the home at the moment that you send a
   message from the away desktop (`CONV-163`).
   Result: the prompt stays open. The away desktop shows the reason of the
   home, and the message is in the composer again.
7. On the home, ask Claude Code for one multi-select question with three
   options. On an away device with the released version, tick the second option,
   type `Fig` as your own answer and submit. At the same moment, move the cursor
   in the terminal of the home with `Up`.
   Result: the agent receives the second option and `Fig`, or it receives
   nothing and the away device shows the reason. It never receives the second
   option alone.
8. Do step 7 again on an away device with the candidate, and do not move the
   cursor on the home.
   Result: the agent receives the second option and `Fig` one time. The
   composer of the away device is empty and shows no error.
9. On the home, ask Claude Code to make a new file, and wait for the file
   prompt. On the away desktop, put the focus in the empty composer of the
   conversation and press `Shift+Tab`.
   Result: the prompt stays open, the file does not exist and the mode of the
   agent is the same. The away desktop shows the reason. After you answer the
   prompt with `3`, `Shift+Tab` changes the mode again.
10. Do steps 1 to 6 with Codex and with Agy.
11. On the home, ask Claude Code for one question with three options. On the
    away desktop, open the Terminal view of that panel. Type `2` in the `Reply…`
    field of the prompt bar and select **Send**.
    Result: the agent takes the second option one time. The away desktop shows
    no reason, and the next input field of the agent is empty.
    Do this step with Codex too, and ask it for two questions in one request.
    Result: the first question gets the second option and the second question
    stays open, or the away desktop shows why the answer did not go. No question
    gets an answer that you did not send.
12. On the home, ask Claude Code for one more question and put the cursor on its
    own-answer row. On the away desktop, send `Fig` with the `Reply…` field. When
    `Fig` shows in the terminal of the home, press `Escape` there immediately.
    The home writes the Enter 0.25 seconds after the text. Do this step again
    until `Escape` comes before the Enter.
    Result: `Fig` does not go to the agent as a message. The away desktop shows
    that somebody typed in this terminal before the Enter.
13. On the away desktop, call `sync_simulated_link` with
    `{"operation": "start", "custom": {"delay_ms": 1000}, "duration_secs": 900}`.
    Do not use a delay of 1250 or more. With such a delay, the start of a
    connection takes longer than its limit of 5 seconds, and the away desktop does
    not connect again.
    On the home, ask Claude Code for one question with three options. Wait until
    the away desktop shows the card. Answer the question in the terminal of the
    home. Less than one second later, click an option on the old card of the away
    desktop.
    Result: the away desktop shows that the question changed or closed. The input
    field of the agent is empty. The next message of the away desktop goes to the
    agent.
    Do this step again with two questions in one request. Answer only the first
    question at the home.
    Result: the second question stays open. It gets no answer from the away
    desktop.
    Call `sync_simulated_link` with `{"operation": "stop"}`.
14. On the home, ask Claude Code for two questions in one request. Each question
    has three options. On the away desktop, select the second option on the card
    of the first question. Wait for the next card, and select the third option on
    it. If a review page opens, submit the answers there.
    Result: the agent gets the second option for the first question and the third
    option for the second question. The away desktop shows no reason for a refusal.
    Do this step again with Codex and with Agy.
15. This step sends one character and an Enter as two inputs without a name. An
    older away device sends a message of one character in this form. An away desktop
    does not do this. Use an away device with an older version, or a test client that
    sends the two inputs less than 0.1 seconds apart.
    CAUTION: Use a test folder without private data. Before this rule, the Enter
    approved the command of the agent.
    a. Ask Claude Code for two questions in one request. Send `1` and an Enter.
       Result: the first question gets the first option. The second question stays
       open. The device shows that Enter was not sent. Send one more Enter: it
       selects the option under the cursor.
    b. Ask Claude Code to run `touch digit-test`, and wait for the permission
       prompt. Send `0` and an Enter.
       Result: the prompt stays open and the file does not exist. Press `Escape`.
    c. Ask Agy for a question with more than one answer. Send `1` and an Enter.
       Result: Agy receives the first option.
    d. Wait until the agent is idle and its input field is empty. Send `1` and an
       Enter.
       Result: the agent receives the message `1` one time.
    Do a, b and d with Codex and with Agy too.
16. This step sends a paste with `direct_terminal_input` and then an Enter without
    it, as two inputs. An away desktop marks both inputs, so it does not do this. Use
    a test client that can set the time between the two inputs.
    CAUTION: Use a test folder without private data. Before this rule, the Enter
    approved the command of the agent.
    a. Ask Codex to run `touch late-enter-test` in a mode that asks for permission.
       Send the paste `Fig` before the permission prompt opens. Send the Enter after
       the prompt opened, less than 60 seconds after the paste.
       Result: the prompt stays open and the file does not exist. The outcome of the
       Enter is `Refused`, and its reason tells you to choose a permission option.
    b. Do step a again, but send the Enter with the mark.
       Result: the agent takes the option under the cursor. This is a key in the
       terminal.
    c. Ask the agent for a question with three options. Send the paste before the
       question opens and the Enter after it opened.
       Result: the question stays open. The outcome of the Enter is `Refused`.
    d. Put the cursor of an open question on its own-answer row. With Agy, open the
       text field of that row. Send the paste `Fig` and then the Enter 4 seconds later.
       Result: the agent receives the answer `Fig`.
    e. Wait until the agent is idle and its input field is empty. Send the paste and
       then the Enter 4 seconds later.
       Result: the agent receives the message one time.
    Do a and c to e with Claude Code and with Agy too.
17. Use Codex, and an away device with **Full access**. The panel on the home must
    have 80 columns or more, unless a step gives another width. Wait until the agent is
    idle and its input field is empty.
    a. On the home, press `Ctrl+T` in the terminal of the agent. The detailed
       transcript view opens. On the away device, send the message `Fig`.
       Result: the view does not change. The away device says that the terminal shows
       the detailed view and that nothing was typed. `Fig` is in the composer again.
    b. On the home, press `q`. Send the message again.
       Result: the agent receives `Fig` one time.
    c. Open the view again. In the Terminal view of the away device, press `Up`,
       `PageUp`, `PageDown` and then `q`.
       Result: the view scrolls and then closes. The away device shows no reason.
    d. Open the view again. In the Terminal view of the away device, paste a text of
       two lines and press `Enter`.
       Result: the view does not change. After you close it, the input field of the
       agent is empty.
    e. Ask the agent to write the words of the title row, `/ T R A N S C R I P T`, in
       its reply. Close the view, and send a message.
       Result: the agent receives the message one time.
    f. On the home, start `less` with a text file in a panel without an agent. In the
       Terminal view of the away device, paste `/word` and press `Enter`.
       Result: `less` searches for `word`.
    g. Do a and b again while the agent works, after you scroll the view up with
       `PageUp`, and in a panel of about 45 columns. Change the width of the panel one
       time while the view is open, and wait until the agent draws it again.
       Result: the same as in a and b.
    h. Do a and b with a Codex panel that starts with `--no-alt-screen`, and with one
       that starts without this option. The default Codex presets of Horizon have it.
       Result: the same as in a and b.
    i. CAUTION: when the home does not refuse the text in this step, the Enter takes the
       conversation back to an earlier prompt. Use a conversation without work that you
       need.
       Send two short messages to Codex and wait for the replies. On the home, press
       `Ctrl+T` and then `Esc`. The last row starts with `Browsing`. On the away device,
       send the message `Fig`. Do this in a panel of about 120, 80 and 45 columns.
       Result: the same as in a. The conversation keeps all its messages.
    j. On the home, press `Ctrl+T` and then `F3`, and type `note`. On the away device,
       send the message `Fig`.
       Result: the same as in a. The search text is still `note`.
    Do a to e and g with Claude Code too. Its view opens and closes with `Ctrl+O`. In
    step e, use the words `Showing detailed transcript`.
18. Use Codex with an empty input field. Use an away device with **Full access** that
    shows the conversation.
    a. Give the agent a task of one minute or more. On the home, press `Ctrl+T` while the
       agent works. On the away device, tap **Stop** two times.
       Result: the view does not change, and the agent works on. The away device says
       that the terminal shows the detailed view and that the agent was not stopped.
    b. On the home, press `q`. Tap **Stop** on the away device.
       Result: the agent stops.
    c. Give a new task and open the view again. In the Terminal view of the away device,
       press `q`.
       Result: the view closes, and the agent works on.
    d. Wait until the agent is idle, and open the view. In the Terminal view of the away
       device, press `Esc`.
       Result: the key goes to the view. The away device shows no reason.
    Do a to d with Claude Code too, with `Ctrl+O`. Before you do a, type `Fig` in the
    input field on the home. Do not submit it.
    Result: `Fig` is still in the input field after a.

### CONVO-SYNC-11: Only the end of a conversation (`SYNC-244`)

1. Run the automated tests.

   ```bash
   cargo nextest run -p horizon-sync-protocol -p horizon-hub -p horizon-core -- sync_tail_ sync_subscribe_with_a_tail
   ```

   Result: all tests pass.
2. Use a home and an away device on two computers. The away device must send
   `ConversationSubscribe.tail`. The away desktop of this repository does not send
   it, so use a test client. On the home, open an agent panel with 300 turns or
   more. Subscribe with `max_bytes = 16384`, and one more time without `tail`.
   Result: the first document has blocks of 16 KiB at most and `has_more_above =
   true`. Its last block, status and queued messages are the same as in the
   complete document.
3. While the agent writes an answer, send `ConversationHistoryRequest` with
   `before_line` set to the first line of the document. Do this again with the first
   line of each page, until `has_more_above` is `false`.
   Result: each page comes, and the pages and the document together have each
   block one time. The answer of the agent continues to come as
   `ConversationDelta`.
4. Stop the client, let the agent write one more answer and connect again. Send
   the last epoch and revision, and the first line of the document.
   Result: the client gets a `ConversationDelta` with the new text only. After a
   restart of the home, the client gets a new `ConversationFull` of 16 KiB at
   most.
