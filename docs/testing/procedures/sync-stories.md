---
procedure: sync-stories
feature: Device Sync story list wire contract and hub relay (stories-v1)
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device Sync story list test procedure

## 1. Purpose

This procedure proves that the `stories-v1` wire contract accepts only valid
story list messages, that `Welcome` accepts up to 64 capabilities while `Hello`
stays at 32, and that the hub relays story list requests in RAM only with its
role, capability, timeout and rate limits.

## 2. Applicability

- Candidate: any build that changes `stories-v1` in
  `crates/horizon-sync-protocol/` or `crates/horizon-hub/`.
- Platforms: Linux and macOS, automated checks only.
- This procedure does not test: a home publisher or a desktop view. No home
  advertises `stories-v1` in this change, so requests from an away device
  receive `UNAVAILABLE`.

## 3. Safety

This procedure runs automated tests only. The tests use synthetic data and a
temporary loopback hub. They do not connect to a real tailnet or real home.

## 4. Equipment and preconditions

- One computer with the candidate checkout and the Rust toolchain.
- `cargo-nextest` is installed.

## 5. Setup

1. Open a shell in the candidate checkout.

   Result: `git rev-parse HEAD` shows the candidate commit.

## 6. Tasks

### 6.1 STORIES-01: Protocol wire format, limits and capability count

1. Run the `stories-v1` protocol tests:

   ```bash
   cargo nextest run --locked -p horizon-sync-protocol --test stories_v1
   ```

   Result: All 10 tests pass. They prove these results:

   - Envelope fields `131` and `132` encode and decode with fixed wire bytes.
   - A full `StoryRow` and loose agents round trip cleanly.
   - `Welcome` accepts up to 64 capabilities and refuses 65, while `Hello`
     accepts up to 32 and refuses 33.
   - Non-`OK` and `unchanged` replies reject rows, loose agents and
     `truncated`.
   - Every count and text bound applies, `words` and `newest_words` keep line
     breaks, `place` drops full folder paths, and unknown token counts clear.
   - Unknown enum values inside rows and loose agents become unspecified.
   - A reply above 768 KiB is refused, the largest fitted reply fits one frame,
     and eviction drops oldest finished rows, then oldest non-live rows, and
     shortens live rows without removing them.
   - A fitted reply stays within 768 KiB after the hub puts back the longest
     `request_id` (`u64::MAX`).

### 6.2 STORIES-02: Hub relay, capability negotiation and log privacy

1. Run the hub `stories-v1` relay integration tests:

   ```bash
   cargo nextest run --locked -p horizon-hub --test stories_relay
   ```

   Result: All 7 tests pass. They prove these results:

   - Two away devices with the same request ID each receive their own reply,
     `unchanged` relays cleanly, and SQLite receives zero writes.
   - Open story list and pull request list requests do not replace each other.
   - The hub refuses non-`Full` roles (`ROLE_DENIED`), missing capabilities,
     absent homes and disconnected homes (`UNAVAILABLE`).
   - Wrong-direction frames and foreign `node_id` replies close with
     `policy_violation`.
   - Newer requests replace older ones, unanswered requests time out, and the
     rate limit refuses excess requests.
   - Old peers stay within 32 `Welcome` capabilities without `stories-v1`, while
     peers with `stories-v1` receive more than 32 capabilities.
   - Hub logs contain no folder name and no story text.

2. Run the hub capability negotiation unit tests:

   ```bash
   cargo nextest run --locked -p horizon-hub --lib longest_welcome legacy_bytes
   ```

   Result: Both tests pass. They prove that a peer without `stories-v1`
   receives the exact `Welcome` bytes of earlier builds, while a peer with
   `stories-v1` receives `direct-desktop-v1`, `github-references-v1` and
   `stories-v1` together.

## 7. Pass criteria

- Each task gives its result.
- No test is skipped, unless its `ignore` text names the reason.

## 8. Cleanup

1. Remove the build output if you do not use the checkout again.

   Result: `git status --short` shows no file from this procedure.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
