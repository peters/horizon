---
procedure: sync-panel-activity-order
feature: Home-side panel activity for the sidebar order of away devices
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Sync panel activity order test procedure

## 1. Purpose

This procedure makes sure that a home publishes the activity time of each panel
in `PanelSummary.last_activity_at_ms` (field `35`, `SYNC-146`), and that each
away device of that home shows the same `By last activity` order in its
sidebar.

## 2. Applicability

- Candidate: a build with `PanelSummary.last_activity_at_ms`.
- Platforms: Linux and macOS for tasks `PACT-01` to `PACT-05`. Linux for task
  `PACT-06`.
- This procedure does not test: the order setting (`By last activity` or
  `Manual`), which stays a setting of each device, and the activity of closed
  sessions on the home, which the home does not publish.

## 3. Safety

> **CAUTION:** USE ONLY SYNTHETIC CONTENT AND GENERIC WORKSPACE NAMES.
> Screenshots and recordings show the sidebar and the panels.

## 4. Equipment and preconditions

- Candidate checkout at the commit under test.
- Rust toolchain and `cargo nextest`.
- For task `PACT-06`: a frozen candidate and its SHA-256, the
  [local device smoke fixture](../../../scripts/device-smoke/README.md) with
  `--native-view`, and three private state folders (one home and two away
  devices).

## 5. Setup

1. Build the candidate.

   Result: The build completes with status `0`.

## 6. Tasks

### 6.1 PACT-01 — Protocol round trip, future clamp and older peers

1. Run the protocol test.

   ```bash
   cargo nextest run -p horizon-sync-protocol --test protocol_v2 -E 'test(panel_summary_last_activity)'
   ```

   Result: The test passes. A valid time goes through `NodePublish` and
   `BoardSummary` on field `35`. A time further in the future than
   `MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS` becomes `0`. An older peer ignores
   field `35`.

### 6.2 PACT-02 — Hub relay

1. Run the hub test.

   ```bash
   cargo nextest run -p horizon-hub --test catalog_ordering -E 'test(panel_last_activity)'
   ```

   Result: The test passes. Two away devices get the same time for each panel,
   and a far future time arrives as `0`.

### 6.3 PACT-03 — Publisher and subscriber

1. Run the core test.

   ```bash
   cargo nextest run -p horizon-core --test sync -E 'test(board_actions::panel_last_activity)'
   ```

   Result: The test passes. A change of only the activity time reaches each
   subscriber.

### 6.4 PACT-04 — Activity value and minute rounding

1. Run the unit tests.

   ```bash
   cargo nextest run -p horizon-core --lib -E 'test(published_panel_activity) | test(workspace_panel_activity)'
   ```

   Result: The tests pass. The published value is a full minute, is never older
   than the activity, and is the same for all output in one minute.

### 6.5 PACT-05 — Home catalog and away sidebar order

1. Run the application tests.

   ```bash
   cargo nextest run -p horizon-ui --lib -E 'test(home_catalog_publishes_panel_activity) | test(away_device)'
   ```

   Result: The tests pass. The home publishes the rounded activity of an agent
   panel and `0` for a quiet browser panel. Two away devices with different
   local start times show the same order. An away device of a home that sends
   `0` uses its own times.

### 6.6 PACT-06 — Two away devices on the isolated desktop

1. Start a home with private state and make three workspaces, `alpha`, `beta`
   and `gamma`, with one shell panel in each.

   Result: The home shows three workspaces.

2. Connect the first away device with its own private state.

   Result: Its sidebar shows the three workspaces of the home.

3. Run `echo one` in the shell of `gamma`, then of `alpha`, with one minute or
   more between the two commands. Do not write to `beta`.

   Result: The first away device shows `alpha`, `gamma`, `beta` from the top,
   with the order set to `By last activity`.

4. Connect the second away device with its own private state.

   Result: Its sidebar shows the same order as the first away device: `alpha`,
   `gamma`, `beta`. The start of the second device does not move a workspace.

5. Run `echo two` in the shell of `beta` on the home.

   Result: In less than one minute, `beta` moves to the top on the two away
   devices.

6. Record the two sidebars for the PR GIF.

   Result: The recording shows the same order on the two away devices.

## 7. Pass criteria

- Each test command exits with status `0`.
- In task `PACT-06`, the two away devices show the same order after each step.
- No recording shows a real host name, tailnet name, IP address or local path.

## 8. Cleanup

1. Close the three Horizon windows and stop the home.

   Result: No process of the fixture stays.

2. Delete the three private state folders.

   Result: The folders do not exist.
