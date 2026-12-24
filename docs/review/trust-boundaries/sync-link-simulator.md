---
applyTo: "crates/horizon-netsim/**,crates/horizon-core/src/sync/subscriber/simulated_link.rs,crates/horizon-core/src/browser/manifest/sync_sim.rs,crates/horizon-ui/src/mcp/sync_sim_dispatch.rs,crates/horizon-ui/src/app/sync_sim_requests.rs,scripts/netsim-profiles.sh,scripts/netsim-shape.sh,scripts/qualify-sync-netem.sh"
---

# Trust boundary of the sync link simulator

The `horizon-netsim` crate runs a userspace TCP proxy for network impairment
testing, both as a standalone CLI and in-process inside the away
`SyncSubscriber`. `scripts/netsim-shape.sh` and `scripts/qualify-sync-netem.sh`
apply the same nine profiles (`clean`, `mid-haul`, `long-haul`, `satellite`,
`lossy-mobile`, `blackout`, `train`, `weak-cell`, `geo-satellite`) through Linux `tc netem`. The files live in
`crates/horizon-netsim/src/lib.rs`, `crates/horizon-netsim/src/profile.rs`,
`crates/horizon-netsim/src/model.rs`, `crates/horizon-netsim/src/path.rs`,
`crates/horizon-netsim/src/tcp.rs`, `crates/horizon-netsim/src/tcp/`,
`crates/horizon-netsim/src/proxy.rs`,
`crates/horizon-netsim/src/proxy/`, `crates/horizon-netsim/src/control.rs`,
`crates/horizon-netsim/src/main.rs`,
`crates/horizon-core/src/sync/subscriber/simulated_link.rs`,
`scripts/netsim-profiles.sh`, `scripts/netsim-shape.sh`, and
`scripts/qualify-sync-netem.sh`.

## Untrusted: TCP peer bytes and CLI arguments

Every TCP connection and byte stream that enters `LinkProxy` is untrusted
input. CLI arguments to `horizon-netsim` and the netem shell scripts are also
untrusted until validated.

- **The proxy forwards bytes opaquely and parses nothing.** `LinkProxy` never
  parses HTTP, WebSocket, or protobuf frames. It copies byte chunks between
  each accepted client socket and its configured target socket while applying
  delay, jitter, loss, rate limits, and periodic gaps. A loss is a time in the
  model of a TCP sender. The proxy never discards a byte of a live connection.
  A client that ends during a freeze, or that resets, before its connection is
  open is gone, and the target gets nothing from it.
- **The listener binds to loopback by default and caps connections.**
  `DEFAULT_LISTEN_ADDR` is `127.0.0.1:18787`, and `ProxyConfig::for_target`
  binds `127.0.0.1:0`. If the operator passes a non-loopback `--listen`
  address, the CLI writes a warning to stderr. `LinkProxy` caps concurrent
  connections at `DEFAULT_MAX_CONNECTIONS` (`128`), uses a `5 s` upstream
  connect timeout, and removes a connection from its tracking map when both
  directions are closed. Each direction holds at most one round trip at its
  rate plus `64 KiB`, or `4 MiB` without a rate, in at most `256` pieces. A
  fast sender gets back pressure and memory stays bounded.
- **The commands on standard input come from the operator who started the
  program.** `ControlCommand` accepts six fixed words and one profile name.
  Each other line gets an `error` answer and changes nothing. A command cannot
  change the listen address or the target, and no network peer can send one.
- **A stranded connection keeps its two sockets until the proxy stops.** It does
  not count in the connection limit, its threads stop, and its queues stay
  bounded. Only the operator or a test can strand a connection.
- **In-process away subscriber proxies accept one connection and stop on drop.**
  When a developer turns on a simulated link on `SyncSubscriber`
  (`crates/horizon-core/src/sync/subscriber/simulated_link.rs`), `connect_sub_ws`
  starts `LinkProxy` with `ProxyConfig::for_target` (`127.0.0.1:0`) and
  `ProxyConfig::with_single_connection()`. `LinkProxy` binds loopback only,
  accepts one TCP connection, closes its listening socket immediately before
  forwarding so no other local process can connect, and stops and severs the
  socket when the session drops the proxy handle. `SimulatedLinkRequest`
  accepts a canonical profile, a validated custom `LinkSpec`, or a schedule of
  `1` to `16` steps (`MAX_SCHEDULE_STEPS = 16`). Each step is at least `1`
  second, and the total duration clamps to `1` minute through `8` hours
  (default `1` hour). The subscriber keeps state in memory only (never on disk)
  and reconnects on set, step change, clear, stop, or expiry. One bounded
  `Arc<LinkMetrics>` collector stays shared across reconnects and schedule
  steps; a replacement starts a fresh collector. `simulated_link` reads status
  with no histogram scan. `simulated_link_report` and
  `reset_simulated_link_measurements` snapshot and reset the active collector.
  `stop_simulated_link` stops the run, clears `blackout_in_progress`, and
  returns the final snapshot.
- **MCP requests validate profile, custom parameters, schedule, and duration bounds before host dispatch.**
  `sync_simulated_link` (`crates/horizon-core/src/browser/manifest/sync_sim.rs`,
  `crates/horizon-ui/src/mcp/sync_sim_dispatch.rs`,
  `crates/horizon-ui/src/app/sync_sim_requests.rs`) validates canonical profile
  names, explicit custom parameter ranges (`delay_ms` `0..=5000`, `jitter_ms`
  `0..=2000`, `loss_percent` `0..=50`, optional `down_kbit`/`up_kbit`
  `10..=1000000`, paired optional `blackout_every_secs` `5..=3600` and
  `blackout_for_secs` `1..=300`), schedules of `1..=16` steps (each step at
  least `1` second), and total duration bounds (`60..=28800` seconds) before
  enqueueing a private JSON request (`0600`) to the live Horizon host. The host
  checks `host_instance`, request deadline, and active away subscriber presence
  on the UI thread while queue I/O stays on the coordination worker. Custom
  parameters and schedules inherit the same loopback-only single-accept proxy,
  memory-only lifetime, and automatic turn-off limits as canonical profiles and
  never add any capability to reach other hosts. Proxy measurements use bounded
  fixed-size atomic counters and histograms (`~2.7 KiB` per active simulation,
  zero per-frame heap allocation) updated only on proxy threads and snapshotted
  only on MCP `status`, `reset`, or `stop`. Inactive MCP outcomes (including
  `stop`) always clear `blackout_in_progress`.
- **Netem scripts validate inputs and arm an automatic clear.**
  `scripts/netsim-shape.sh` validates the interface name against
  `^[a-zA-Z0-9._:-]{1,15}$`, requires a positive integer for
  `--auto-clear-secs` (default `600`), supports `--dry-run` without root, and
  always arms a background timer to clear egress and `ifb` ingress shaping.
  The script keeps the timer record in `/run/horizon-netsim`, a directory
  that only root owns (mode `0700`, no symlink). Before it stops a recorded
  timer, it makes sure that the process has the same start time and runs
  `netsim-shape.sh`, so a stale or planted PID cannot make root stop an
  unrelated process.
  `scripts/qualify-sync-netem.sh` isolates kernel netem inside dedicated
  network namespaces and removes them on exit.

## What the guarantees do not cover

- **No authentication or transport encryption.** `horizon-netsim` is a
  development and testing tool. It does not authenticate clients or encrypt
  traffic. In standalone CLI mode, any local process on the same host can
  connect to its loopback port. In single-connection mode used by
  `SyncSubscriber`, the listener closes immediately after the subscriber's
  connect, but a local process on the same host could still race that brief
  window before the first accept.
- **Root privileges for kernel netem.** Running `scripts/netsim-shape.sh` or
  `scripts/qualify-sync-netem.sh` without `--dry-run` requires `root` or
  `CAP_NET_ADMIN` and trusts the local `ip` and `tc` executables on `PATH`.
