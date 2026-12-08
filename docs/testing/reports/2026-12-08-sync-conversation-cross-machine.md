---
procedure: sync-conversation.md
candidate_commit: e28bd4957b652b32ebeedeea4910389d46ce456b
candidate_sha256: d1b21098c75911ebed9c2d5ec704c8ac053de33691c02a3151d975dd8815331a
date: 2026-12-08
lanes: [sync-conversation, cross-machine]
issue: https://github.com/peters/horizon/pull/2353
---

# Conversation sync cross-machine test report, 2026-12-08

## 1. Summary

The run tested `conversation-v1` and `conversation-epoch-v1` across a Linux host
and a macOS host with candidate binaries built from the same commit. All
automated suites and all cross-machine tasks passed on the final candidate.

The first home-restart check found one product defect: a restarted home
publisher rejected replayed conversation subscriptions with `PanelClosed`
before its first board catalog arrived. Commit `e28bd4957` fixed the defect
with a regression test, and the rerun passed all tasks.

## 2. Results

The Linux host ran `horizon-hub` and the desktop `horizon` binary inside an
isolated X display and a private `HORIZON_HOME`. The macOS host ran the
candidate `horizon` binary for `horizon home join` pairing and a headless
`horizon-core` `SyncSubscriber` harness with file tokens inside a private
`HORIZON_HOME`. Transport between the two hosts used SSH port-forward tunnels
rather than Tailscale.

| Task ID | Result | Note | Defect |
|---|---|---|---|
| CONVO-SYNC-01 | pass | Protocol suite `conversation_v1` passed 18 of 18 tests in 0.036 s. | None |
| CONVO-SYNC-02 | pass | Hub relay suite passed 7 of 7 integration tests and 4 of 4 outbound unit tests. Core suites passed 12 of 12 integration tests, 14 of 14 publisher/receiver tests, and 2 of 2 subscriber tests. Full sync suite passed 581 of 581 tests in 6.764 s after the fix. | None |
| CONVO-SYNC-03 | pass | Paired through `horizon home join` with an eight-character code (`Full access`). `Welcome.capabilities` advertised `conversation-v1` and `conversation-epoch-v1`. First `ConversationFull` arrived in 88 ms (`rev=1`, code block, status line). Follow-up turns arrived as `ConversationDelta` frames (`rev=2` table and question card, `rev=3` sent image reference and status line). Canonical document SHA-256 hashes matched the Linux home at all three quiet points. | None |
| CONVO-SYNC-04 | pass | Cut the tunnel for 20 s while the Linux home printed a new turn, then restored the tunnel. The macOS host reconnected and converged to the exact home document hash (`blocks=10`, zero duplicate turns, RSS 14.1 MB). | None |
| CONVO-SYNC-05 | pass | Alternate-screen entry emitted `ConversationFallback::AlternateScreen` and exit resumed the matching document (`rev=3`). With `features.conversation_view = false` on the Linux home, the macOS host received `ConversationFallback::Unavailable`, the home emitted 0 full or delta frames, and the terminal mirror stayed intact. | None |
| CONVO-SYNC-06 | pass | Submitted a multi-line prompt with an attached path through `plan_submit_bytes`. The Linux home PTY captured the 87-byte bracketed paste and trailing carriage return byte-for-byte identical in order with a 254 ms Enter delay. | None |
| CONVO-SYNC-07 | pass | Revoked the macOS device during an active subscription (`revoked=true`). The away connection dropped immediately with HTTP `401`, the hub sent 1 `ConversationUnsubscribe` frame to the home, and 0 further conversation events arrived. | None |
| Forced resync (home restart) | pass | Restarted the Linux home while the macOS host stayed attached. Stream epoch rotated (`2013296433644439508` to `12747524261155903648`), canonical hash matched (`blocks=3`), zero duplicate turns, RSS 13.8 MB. | Fixed in `e28bd4957` |
| Forced resync (hub restart) | pass | Restarted `horizon-hub` while both peers stayed running. Both reconnected, live delta arrived (`rev=2`, `blocks=6`), canonical hash matched, RSS 14.0 MB. | None |
| Capability matrix (old hub) | pass | Ran `horizon-hub` built from parent commit `c50eb98a8` with the new Linux home and new macOS away (`features.conversation_view = true`). `hub_supports_conversation` was `false`, wire proxy counted 0 conversation frames (tags 90 to 95), idle traffic was 4 ping/pong frames in 3.5 s, macOS CPU was 0.1%, and terminal mirror rendered all color and Unicode checks. | None |
| Rendering bytes | pass | With conversation sync active, the macOS terminal mirror received SGR 16-color, 256-color, 24-bit RGB, Unicode, and box-drawing bytes cleanly across 70 lines. | None |
| Latency (20 samples) | pass | First full document arrived in 88 ms after attach (budget 2000 ms). Across 20 incremental delta samples, skew-corrected latency was 112.5 ms median, 106 ms minimum, and 185 ms worst (budget 300 ms). | None |

## 3. Defects

- Home restart before the first board catalog: on restart, `SyncPublisher`
  connected to `horizon-hub` and received replayed `ConversationSubscribe`
  frames before the first UI frame published the restored catalog.
  `handle_conversation_subscribe` treated `catalog = None` as an empty board
  and replied `ConversationFallback::PanelClosed`, leaving the attached away
  device stuck in `PanelClosed`. Commit `e28bd4957` fixed this by deferring
  conversation subscribes until the first catalog arrives, with bounded
  per-subscriber and total limits and regression test
  `sync_conversation_home_restart_before_first_catalog_defers_subscribe`.

## 4. Deviations from the procedure

- Transport used SSH port-forward tunnels between the Linux host and the macOS
  host because the Linux host had no Tailscale network.
- The macOS host paired through the real `horizon home join` CLI and attached
  through a headless `horizon-core` `SyncSubscriber` harness with file tokens
  instead of a desktop GUI window so the run did not disturb active sessions on
  the macOS host.
- Updated `docs/testing/procedures/sync-conversation.md` to match the current
  automated test counts (18 tests in `conversation_v1`, 11 tests across the hub
  relay and outbound suites) and to name both `conversation-v1` and
  `conversation-epoch-v1`.

## 5. Cleanup

- macOS host build directory and private state directory: deleted, and no test
  process remained.
- SSH port-forward tunnels: stopped.
- Linux host temporary state, wire proxy, `Xvfb`, `horizon-hub`, `horizon`, and
  the older hub build directory: stopped and deleted.
- Linux host candidate checkout: kept as requested.

## 6. Evidence

Private notes, binary SHA-256 digests, wire frame counts, and raw 20-sample
latency data live in the private lane report outside this repository. No
secrets, tokens, private host names, or addresses are recorded in this file.
