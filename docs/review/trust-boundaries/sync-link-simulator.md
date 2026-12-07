---
applyTo: "crates/horizon-netsim/**,scripts/netsim-profiles.sh,scripts/netsim-shape.sh,scripts/qualify-sync-netem.sh"
---

# Trust boundary of the sync link simulator

The `horizon-netsim` crate runs a userspace TCP proxy for network impairment
testing, and `scripts/netsim-shape.sh` and `scripts/qualify-sync-netem.sh`
apply the same profiles through Linux `tc netem`. The files live in
`crates/horizon-netsim/src/lib.rs`, `crates/horizon-netsim/src/profile.rs`,
`crates/horizon-netsim/src/model.rs`, `crates/horizon-netsim/src/proxy.rs`,
`crates/horizon-netsim/src/main.rs`, `scripts/netsim-profiles.sh`,
`scripts/netsim-shape.sh`, and `scripts/qualify-sync-netem.sh`.

## Untrusted: TCP peer bytes and CLI arguments

Every TCP connection and byte stream that enters `LinkProxy` is untrusted
input. CLI arguments to `horizon-netsim` and the netem shell scripts are also
untrusted until validated.

- **The proxy forwards bytes opaquely and parses nothing.** `LinkProxy` never
  parses HTTP, WebSocket, or protobuf frames. It copies byte chunks between
  each accepted client socket and its configured target socket while applying
  delay, jitter, RTO stalls, rate limits, and periodic gaps.
- **The listener binds to loopback by default and caps connections.**
  `DEFAULT_LISTEN_ADDR` is `127.0.0.1:18787`, and `ProxyConfig::for_target`
  binds `127.0.0.1:0`. If the operator passes a non-loopback `--listen`
  address, the CLI writes a warning to stderr. `LinkProxy` caps concurrent
  connections at `DEFAULT_MAX_CONNECTIONS` (`128`), uses a `5 s` upstream
  connect timeout, holds at most `256` chunks in flight for each direction
  (so a fast sender gets back pressure and memory stays bounded), and removes
  a connection from its tracking map when both directions are closed.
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
  traffic; any local process of the same host can connect to its loopback
  port.
- **Root privileges for kernel netem.** Running `scripts/netsim-shape.sh` or
  `scripts/qualify-sync-netem.sh` without `--dry-run` requires `root` or
  `CAP_NET_ADMIN` and trusts the local `ip` and `tc` executables on `PATH`.
