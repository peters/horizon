---
procedure: sync-v2-qualification
feature: Sync v2 impaired-network qualification, deployment bundle, and default-enabled zero-idle rollout
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Sync v2 qualification procedure

## 1. Purpose

This procedure qualifies Horizon Sync v2 end to end for default-enabled rollout:

1. Default startup (`sync.enabled = true`, `sync.hub_url = ""`) and `v13 -> v14` store upgrades show the toolbar **Sync** control (while preserving configured or `v14` opt-outs) and spawn zero `horizon-sync-*` threads and create zero `sync-*` files on disk until configured.
2. Two live PTY publisher nodes, `horizon-hub`, `SyncSubscriber`, and PTY-less mirror terminals maintain 100% scrollback and screen convergence, `< 1 s` post-reconnect catch-up, and `0` lost or duplicated keystrokes across `300 ms` RTT (`150 ms ± 20 ms` each way), `2%` packet loss / retransmit stalls, and `5 s` full link blackouts.
3. Production deployment scripts (`deploy/horizon-hub/install-hub.sh` and `deploy/horizon-hub/provision-hetzner.sh`) validate inputs and support safe `--dry-run` execution without mutating host or cloud state.

## 2. Applicability

- Candidate: builds touching `crates/horizon-core/src/config/sync.rs`, `crates/horizon-core/src/config/sync/**`, `crates/horizon-core/src/config_migration.rs`, `crates/horizon-core/src/sync*`, `crates/horizon-hub/**`, `crates/horizon-netsim/**`, `crates/horizon-ui/src/app/sync*`, `deploy/horizon-hub/**`, `scripts/netsim-profiles.sh`, `scripts/netsim-shape.sh`, or `scripts/qualify-sync-netem.sh`.
- Platforms:
  - Deterministic CI impairment suite + UI smoke: Linux and macOS.
  - Kernel `ip netns` + `tc netem` harness: Linux hosts with `root` / `CAP_NET_ADMIN` and `sch_netem`.

## 3. Safety

> **CAUTION:** DO NOT POINT ISOLATED TEST RUNS AT `~/.horizon`, AND DO NOT PASS `--confirm-create` TO `provision-hetzner.sh` DURING QUALIFICATION. Always use isolated `/tmp` directories and `--dry-run` for cloud provisioning checks.

## 4. Equipment and preconditions

- Rust toolchain and built `horizon` (`horizon-ui`) and `horizon-hub` binaries.
- `shellcheck` for shell-script static verification.
- On Linux desktop smoke hosts: `Xvfb`, `openbox`, `xdotool`, and `ffmpeg`.
- On Linux kernel `netem` hosts (optional hardware/VM step): `iproute2` (`ip`, `tc`) with `CAP_NET_ADMIN`.

## 5. Tasks

### 5.1 `QUAL-01` — Deployment bundle static and dry-run checks

1. Validate shell syntax, `shellcheck`, and `--dry-run` modes:

   ```bash
   bash -n deploy/horizon-hub/install-hub.sh deploy/horizon-hub/provision-hetzner.sh scripts/qualify-sync-netem.sh scripts/netsim-shape.sh scripts/netsim-profiles.sh
   shellcheck deploy/horizon-hub/install-hub.sh deploy/horizon-hub/provision-hetzner.sh scripts/qualify-sync-netem.sh scripts/netsim-shape.sh scripts/netsim-profiles.sh
   ./deploy/horizon-hub/install-hub.sh --dry-run --domain sync.example.com
   ./deploy/horizon-hub/provision-hetzner.sh --dry-run --ssh-cidr 203.0.113.10/32
   ./scripts/qualify-sync-netem.sh --dry-run
   ./scripts/qualify-sync-netem.sh --profile long-haul --dry-run
   ```

   Result: Every command exits `0` with zero warnings, mutates no system files, and creates no cloud resources.

### 5.2 `QUAL-02` — Deterministic 2-PTY `300 ms` RTT + `2%` stall + `5 s` blackout CI suite

1. Run the deterministic qualification integration test:

   ```bash
   cargo test -p horizon-core --test sync netem_qualification::
   ```

   Result: `two_node_pty_qualification_under_300ms_rtt_2pct_stall_and_5s_blackout`, `browser_stream_with_pty_under_300ms_rtt_2pct_stall_and_5s_blackout`, `device_stream_with_pty_under_300ms_rtt_2pct_stall_and_5s_blackout` (all using `horizon-netsim`'s `blackout` profile), and `pty_typing_converges_over_long_haul_satellite_and_lossy_mobile_profiles` each complete in `< 20 s` and verify:
   - Live pairing, 2-node catalog publication, live keystroke echo, and concurrent on-demand browser and VNC device frame streaming over `150 ms ± 20 ms` one-way latency (`300 ms` RTT) and `2%` retransmit stalls.
   - Real `>= 5 s` subscriber blackout plus mid-stream publisher disconnect while both `/bin/sh` PTYs emit ANSI SGR lines, 12 valid offline keystrokes + 1 short-TTL input queue locally, and browser and device frames keep updating.
   - Post-reconnect scrollback and screen catch-up in `< 1 s` (unaffected by concurrent browser or VNC device frame streaming), zero SQLite growth on hub or subscriber from browser or device frames, and fresh single-frame recovery after reconnect.
   - `0` lost keystrokes, `0` duplicated keystrokes (`count == 1` across both PTYs and mirrors even across socket flaps), `0` executions of the TTL-expired input (`InputOutcome::Expired`), and 100% line-for-line convergence.

### 5.3 `QUAL-03` — Kernel `ip netns` + `tc netem` qualification (Linux `CAP_NET_ADMIN`)

1. On a Linux VM or bare-metal host with `CAP_NET_ADMIN`, run:

   ```bash
   sudo ./scripts/qualify-sync-netem.sh --profile blackout --cycles 2 --interval-secs 30 --blackout-secs 5
   ```

   Result: Creates isolated `hz-sync-hub-*` and `hz-sync-edge-*` network namespaces bridged by a `veth` pair with `tc qdisc ... netem` arguments from the selected profile (`delay 150ms 20ms loss 2%` for the default `blackout` profile), injects two `5 s` `100%`-loss blackouts spaced `30 s` apart, verifies 100% PTY/mirror convergence and `0` lost or duplicated keystrokes in `external_hub_netem_qualification_harness`, and tears down all namespaces and temp files on exit. Pass `--profile mid-haul`, `--profile long-haul`, `--profile satellite`, `--profile lossy-mobile`, or `--profile clean` to qualify other canonical profiles.

### 5.4 `QUAL-04` — Zero-idle-overhead default rollout and live desktop pairing smoke

1. Launch candidate `horizon --ephemeral` in a clean isolated `HOME=/tmp/hz-sync-smoke/ui-home` with **no** `HORIZON_SYNC_*` environment variables set.

   Result: The toolbar renders the **Sync** pill, `/proc/<pid>/task/*/comm` contains zero `horizon-sync-*` threads, and `/tmp/hz-sync-smoke/ui-home/.horizon` contains zero `sync-*` files (both before and after opening the **Device Sync** popover prior to entering a Hub URL).

2. Pair with a local `horizon-hub` and live `studio-box` publisher via single-use pairing code in **Device Sync**, verify live `On studio-box` ANSI streaming, stop `studio-box`, verify transition to `On studio-box · Offline` with cached output preserved, and verify `v13 -> v14` store migration and opt-out preservation.

   Result: Matches `SYNC-UI-01` through `SYNC-UI-05` in `docs/testing/procedures/sync-ui-v2.md`.

## 6. Pass criteria

- `QUAL-01`, `QUAL-02`, and `QUAL-04` pass on the candidate commit (`QUAL-03` passes on `CAP_NET_ADMIN` Linux hosts and `--dry-run` passes in unprivileged containers).
- Catch-up after reconnect completes in `< 1 s`, with `0` lost or duplicated keystrokes and 100% scrollback/screen convergence.
- Zero idle `horizon-sync-*` threads or `sync-*` disk files exist when `sync.hub_url` is empty.
