---
procedure: sync-update-wait-mark
feature: sidebar update-wait mark for agent panels on an older program (PanelSummary.agent_update_wait, SYNC-150)
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Sync update-wait mark test procedure

## 1. Purpose

This procedure makes sure that a Linux home publishes
`PanelSummary.agent_update_wait` (field `36`, `SYNC-150`) when an agent panel on
an older program waits for its restart, and that the home and each away device
show the `Update` mark and its reason in the sidebar.

## 2. Applicability

- Candidate: a build with `PanelSummary.agent_update_wait` and the sidebar
  `Update` mark.
- Platforms: Linux and macOS for tasks `UWAIT-01` to `UWAIT-04`. Linux for task
  `UWAIT-05` (the restart check reads `/proc`, so a macOS home always publishes
  `0`).
- This procedure does not test: the panel restart itself (see
  [restart-updated-agents](restart-updated-agents.md)), the panel title bar, or
  Inbox views.

## 3. Safety

> **CAUTION:** USE ONLY SYNTHETIC CONTENT AND GENERIC WORKSPACE NAMES.
> Screenshots and recordings show the sidebar and the panels.

## 4. Equipment and preconditions

- Candidate checkout at the commit under test.
- Rust toolchain and `cargo nextest`.
- For task `UWAIT-05`: a frozen candidate and its SHA-256, an isolated desktop
  fixture with private state folders for one home and one away device, and the
  stand-in agent programs from
  [restart-updated-agents](restart-updated-agents.md) (`versions/1/claude`,
  `versions/2/claude`, and `versions/bg/claude`).

## 5. Setup

1. Build the candidate.

   Result: The build completes with status `0`.

## 6. Tasks

### 6.1 UWAIT-01: Protocol round trip, unknown values, and older peers

1. Run the protocol test.

   ```bash
   cargo nextest run -p horizon-sync-protocol --test protocol_v2 -E 'test(panel_summary_agent_update_wait)'
   ```

   Result: The test passes. Every `AgentUpdateWait` value goes through
   `NodePublish` and `BoardSummary` on field `36`. An unknown value becomes `0`.
   An older peer ignores field `36`.

### 6.2 UWAIT-02: Hub relay

1. Run the hub test.

   ```bash
   cargo nextest run -p horizon-hub --test catalog_ordering -E 'test(panel_agent_update_wait)'
   ```

   Result: The test passes. The away device gets the published wait value for
   each panel, and an unknown value arrives as `0`.

### 6.3 UWAIT-03: Publisher and subscriber

1. Run the core test.

   ```bash
   cargo nextest run -p horizon-core --test sync -E 'test(board_actions::panel_agent_update_wait)'
   ```

   Result: The test passes. A change of only `agent_update_wait`, including a
   clear to `0`, reaches each subscriber.

### 6.4 UWAIT-04: Home catalog, away state, and sidebar row

1. Run the UI tests.

   ```bash
   cargo nextest run -p horizon-ui -E 'test(agent_update_wait) | test(paint_panel_row_draws_update_pill)'
   ```

   Result: The tests pass. The home publishes the wait value and changes its
   catalog fingerprint only when the wait changes. The away device keeps the
   value for a mirror panel. The sidebar row draws the `Update` pill only when a
   wait exists, and the tooltip includes `Agent update waits: <reason>`.

2. Run step 1 of [PROMPT-02](sync-prompt-detail.md#62-prompt-02--failed-turn-and-next-question).

   Result: After a failure, the home hides the wait for an answer during
   the next turn. The hint returns only when a new question waits for input.

### 6.5 UWAIT-05: Windowless home and an away device on the isolated desktop

1. Start a windowless Linux home (`horizon home run`) with private state and
   `features.restart_updated_agents` enabled. Put one agent panel of kind
   `claude` in a workspace named `acme`. Set the command of the panel to
   `bin/claude`, a link to the stand-in `versions/bg/claude`.

   Result: The agent panel starts and reports background work.

2. Connect an away device with its own private state to the home
   (`horizon home code` on the home, `horizon home join` on the away device),
   and start the away device.

   Result: The away sidebar shows the `acme` workspace and the agent panel with
   no `Update` mark.

3. Point `bin/claude` to `versions/2/claude` with an atomic rename. Wait up to
   70 seconds.

   Result: The away sidebar shows the `Update` pill after the panel title. The
   full panel title stays visible. In the default sidebar width, the state text
   `Background` goes away and the state mark at the right end stays. The home log has the line
   `an agent panel on an older program waits for its restart` with the reason
   `the agent still has background work`.

4. Hover the agent panel row on the away device.

   Result: The tooltip includes
   `Agent update waits: the agent still has background work`.

5. Stop the stand-in agent process on the home. Wait up to 70 seconds.

   Result: The `Update` mark disappears from the away sidebar.

6. Optional, on a home with a window: do steps 1 to 4 again with a home that
   shows its window. Click the agent panel on the home so that it has the
   focus, and wait up to 70 seconds.

   Result: The home sidebar shows the same `Update` mark. Both tooltips change
   to `Agent update waits: the panel has the focus`.

## 7. Pass criteria

- Each test command exits with status `0`.
- In task `UWAIT-05`, the away device shows the `Update` mark and its tooltip
  reason while the panel waits, and the mark disappears when the agent stops.
- No screenshot or recording shows a real host name, tailnet name, IP address,
  or local path.

## 8. Cleanup

1. Close the Horizon window of the away device and stop the home.

   Result: No process of the fixture stays.

2. Delete the two private state folders and the stand-in folder.

   Result: The folders do not exist.

## 9. Record of results

Put the test results in the pull request. Keep private evidence out of the
repository.
