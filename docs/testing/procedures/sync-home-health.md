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
that the hub and each away device keep home health in memory only, clear it on
disconnect, show **HOME HEALTH** and strained toolbar states cleanly in desktop
**Device Sync**, and report read-only health through `horizon home status`.

## 2. Applicability

- Candidate: a source build or release build that includes `SYNC-208` and
  `SYNC-209`.
- Platforms: Linux and macOS.
- This procedure does not test: custom resource thresholds or historical charts.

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

### 6.3 HHEALTH-03 — Read-only `horizon home status` CLI and wire compatibility

1. Run the `horizon-ui` unit and CLI integration tests for `horizon home status`:

   ```bash
   cargo nextest run -p horizon-ui home_status status_response horizon_home_cli_binary
   ```

   Result: all matched tests pass. `horizon home status` prints the home name,
   listen addresses, Tailscale state, paired and online device counts, any
   pending restart and the four-line home health block. Optional wire fields
   stay compatible with older peers, `horizon home devices` stays unchanged, and
   `horizon home status` does not cancel an active pairing code.

### 6.4 HHEALTH-04 — Desktop Home and Away `HOME HEALTH` card and toolbar states

1. Run the desktop UI layout, theme contrast and wake tests for home health:

   ```bash
   cargo nextest run -p horizon-ui home_health healthy_home_health_stays_calm
   ```

   Result: all matched tests pass. **HOME HEALTH** fits within `364` pt in dark
   and light themes with at least `4.5:1` pill contrast. The Home popover pins
   **Stop being home** inside short windows, Connected Away shows **HOME
   HEALTH** above **CONNECTION TO `<HOME>`**, absent health omits the section,
   and `Healthy` leaves the toolbar chip calm while `Busy` and `Overloaded`
   show the badge.

> **CAUTION:** USE A PRIVATE `HORIZON_HOME` AND AN ISOLATED DESKTOP ONLY. If a
> test uses `~/.horizon` or the developer desktop, it can change saved operator
> settings or interrupt open windows.

2. On Linux or macOS, start a home candidate and a paired away candidate on an
   isolated desktop with private homes, open **Device Sync** on each window,
   and capture a screenshot.

   Result: Both windows show a calm toolbar chip while `Healthy`, show the
   one-line health summary on toolbar hover, and show **HOME HEALTH** with
   **CPU**, **Memory** and **Disk** rows without clipping.

## 7. Pass criteria

- `home_health_v2` passes with zero failures.
- `home_health_relay` passes with zero failures.
- The `horizon-core` `home_health` and `node_health` unit and loopback tests
  pass with zero failures.
- The `horizon-ui` `home_health`, `chip`, and `horizon home status` CLI tests
  pass with zero failures, and isolated-desktop frames show zero clipping.

## 8. Cleanup

1. Make sure that `cargo nextest` finished and left no background test process.

   Result: no test process or temporary directory from the run remains.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
