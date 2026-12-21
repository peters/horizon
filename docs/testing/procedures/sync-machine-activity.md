# Test Procedure: Sync Machine Start Time and Agent Activity

## Purpose

Check that a home publishes `MachineSummary.started_at_ms` (field `10`) and
`MachineSummary.last_agent_activity_ms` (field `11`) over Device Sync
(`SYNC-87`). Both fields are home-side display hints. Away devices must clamp
future values and must never compute billing from them.

## Prerequisites

- Candidate checkout at the commit under test.
- Rust toolchain and `cargo nextest`.

## Procedure

### MACH-ACT-01: Protocol round-trip, future clamping, and old-peer compatibility

1. Run the protocol tests for `MachineSummary` activity timestamps.

   ```bash
   cargo nextest run -p horizon-sync-protocol --test board_actions_v2 -E 'test(machine_summary)'
   ```

   Result: All tests pass. Valid timestamps round-trip on fields `10` and `11`.
   Values further in the future than `MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS`
   clamp to `0`. Older peers ignore fields `10` and `11`.

### MACH-ACT-02: Hub storage and relay

1. Run the hub relay tests for `MachineSummary` activity timestamps.

   ```bash
   cargo nextest run -p horizon-hub --test board_actions -E 'test(machine_activity)'
   ```

   Result: All tests pass. The hub relays valid timestamps and `0` values to
   away devices, clamps future values to `0`, and relays updates on the next
   publish.

### MACH-ACT-03: Core publisher and subscriber round-trip

1. Run the core publisher and subscriber tests for `MachineSummary` activity
   timestamps.

   ```bash
   cargo nextest run -p horizon-core --test sync -E 'test(board_actions::machine_activity)'
   ```

   Result: All tests pass. The publisher sends `started_at_ms` and
   `last_agent_activity_ms` to subscribers, clamps future values to `0`, and
   republishes when `last_agent_activity_ms` changes.

### MACH-ACT-04: Home catalog collection, restart rule, and agent exit

1. Run the home catalog tests for `collect_sync_machines` and
   `next_sync_catalog_at`.

   ```bash
   cargo nextest run -p horizon-ui --lib -E 'test(home_collect_sync_machines)'
   ```

   Result: All tests pass. A first agent observation gives `0`. An unknown
   start time gives `0`. A real state change updates `last_agent_activity_ms`
   and triggers one republish. An agent exit keeps the per-machine activity
   time. Unchanged ticks trigger no republish.

## Pass Criteria

- Each test command exits with status `0`.
- Zero `MachineSummary` fields expose SSH host addresses, ports, usernames, or
  credentials.
