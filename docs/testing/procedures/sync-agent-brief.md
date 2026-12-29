---
procedure: sync-agent-brief
feature: Device Sync agent brief (Goal, Now, Result)
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device Sync agent brief test procedure

## 1. Purpose

This procedure proves that a home builds a bounded one-line brief (`Goal`, `Now`,
`Result`) for an agent panel from its transcript off the UI thread, publishes
the brief in `PanelSummary` fields 29 to 31, and shows it on the home desktop
and on a paired away desktop.

## 2. Applicability

- Candidate: a Horizon build that has `SYNC-78`.
- Platforms: Linux and macOS.
- This procedure does not test: prompt approval details (`B2`) or full canvas
  brief layout (`B3`).

## 3. Safety

The test uses a synthetic workspace and a synthetic transcript file in a
private temporary folder. It does not touch the Horizon home or real agent
transcripts of the person.

## 4. Equipment and preconditions

- A candidate `horizon` binary at `$CANDIDATE`.
- A paired home and away Horizon instance, or the automated integration test
  suite in `horizon-sync-protocol`, `horizon-hub`, `horizon-core`, and
  `horizon-ui`.

## 5. Setup

1. Start the home Horizon instance in an isolated `HORIZON_HOME`.

   Result: the home starts and serves the Sync hub on loopback and tailnet
   addresses only.

2. Open one Claude Code or Codex panel in a synthetic workspace on the home.

   Result: the panel appears in the home sidebar.

## 6. Tasks

### 6.1 BRIEF-01 — Home publishes the brief and away desktop shows it

1. Send a short task prompt in the agent panel on the home.

   Result: while the agent works, the home sidebar panel row shows the newest
   assistant text or `<ToolName> <short target>` as its secondary text.

2. Hover the pointer over the panel row in the home sidebar.

   Result: the hover tooltip shows `Goal:` with the first user message and
   `Now:` with the current action.

3. Wait until the agent finishes its turn.

   Result: the `Now:` line clears and the panel row shows the first line of the
   last assistant reply as its `Result` secondary text.

4. Open the paired away desktop connected to that home.

   Result: the mirrored panel row in the away sidebar shows the same `Now` or
   `Result` secondary text, and its hover tooltip shows the synced `Goal`,
   `Now`, and `Result` lines.

### 6.2 BRIEF-02: Background job count in published `brief_now`

1. Run the pure helper tests in `horizon-core`.

   ```sh
   cargo nextest run -p horizon-core -- background_brief
   ```

   Result: all tests pass. `0` jobs, non-`Background` attention states, and a
   non-empty `brief_now` leave the brief unchanged. `1` job gives
   `1 background job` and `3` jobs gives `3 background jobs`.

2. Run the attention board and publisher signature tests in `horizon-core`.

   ```sh
   cargo nextest run -p horizon-core -E 'test(background_tasks_keep_panel_in_background_attention) + test(summaries_preserve_sort_order_and_layout_and_detect_mutations)'
   ```

   Result: all tests pass. `AttentionBoard::observe_ledger` reports a change
   when the background job count drops from `3` to `2`. `SyncPublisher` changes
   its republish signature when `brief_now` changes from `3 background jobs` to
   `2 background jobs`.

3. Run the catalog publication tests in `horizon-ui`.

   ```sh
   cargo nextest run -p horizon-ui -- app::sync::tests::brief
   ```

   Result: all tests pass. The home catalog publishes `1 background job`,
   `3 background jobs`, and `2 background jobs` on the count change. When a
   panel enters `Background` within 2 seconds of a recent `now`, the catalog
   publishes `2 background jobs` in the same pass. The session brief and the
   home desktop stay unchanged. A non-empty `brief_now` stays, and the text
   clears at once when attention leaves `Background`.

4. Run the notification and push prompt check in `horizon-ui`.

   ```sh
   cargo nextest run -p horizon-ui -- background_job_count_change_gives_no_desktop_notification_or_push_prompt
   ```

   Result: the test passes. A changed background job count through
   `apply_attention_values` sends no desktop notification and queues no push
   prompt.

## 7. Cleanup

1. Close the synthetic panel and stop the isolated home and away instances.

   Result: no temporary test process remains.
