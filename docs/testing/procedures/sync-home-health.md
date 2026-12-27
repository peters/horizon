---
procedure: sync-home-health
feature: Device Sync home health
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device Sync home health test procedure

## 1. Purpose

This procedure proves that a home samples its own home health off the UI
thread and publishes bounded values to paired away devices. It also proves
that the hub and each away device keep home health in memory only and clear it
on disconnect.

## 2. Applicability

- Candidate: a source build or release build that includes `SYNC-208`.
- Platforms: Linux and macOS.
- This procedure does not test: alert banners or custom thresholds on an away
  device.

## 3. Safety

This procedure uses temporary folders and loopback sockets only. It rents no
compute, changes no tailnet, sends no secret and deletes no user data.

## 4. Equipment and preconditions

- Rust and `cargo-nextest` installed on the computer.
- A clean checkout of the repository.

## 5. Setup

1. Open a terminal in the repository root.

   Result: the shell prompt shows the repository root folder.

## 6. Tasks

### 6.1 HHEALTH-01 — Wire bounds, hub RAM-only relay and spoof refusal

1. Run the protocol validation tests for home health:

   ```bash
   cargo nextest run -p horizon-sync-protocol --test home_health_v2
   ```

   Result: all tests in `home_health_v2` pass. Out-of-range CPU, core count,
   load, memory, disk and future timestamps clamp to the protocol limits. An
   empty snapshot becomes absent, and an offline node summary keeps no home
   health.

2. Run the hub relay tests for home health:

   ```bash
   cargo nextest run -p horizon-hub --test home_health_relay
   ```

   Result: all tests in `home_health_relay` pass. Both **Full access** and
   **View & approve** away devices receive home health on `BoardSummary` and
   `Pong`. The hub writes no home health to SQLite, ignores `Ping.node_health`
   from an away device and removes home health at once on home disconnect.

### 6.2 HHEALTH-02 — Host sampler, threshold evaluation and away cache isolation

1. Run the core sampler, threshold and subscriber tests:

   ```bash
   cargo nextest run -p horizon-core --lib home_health node_health
   ```

   Result: all matched tests pass. The host sampler reads non-zero memory and
   disk totals on the current platform without a process scan. Shared threshold
   rules classify normal, busy and overloaded states. The away device receives
   live home health, writes none to its SQLite cache and clears it on
   disconnect.

## 7. Pass criteria

- `home_health_v2` passes with zero failures.
- `home_health_relay` passes with zero failures.
- The `horizon-core` `home_health` and `node_health` unit and loopback tests
  pass with zero failures.

## 8. Cleanup

1. Make sure that `cargo nextest` finished and left no background test process.

   Result: no test process or temporary directory from the run remains.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
