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

## 7. Cleanup

1. Close the synthetic panel and stop the isolated home and away instances.

   Result: no temporary test process remains.
