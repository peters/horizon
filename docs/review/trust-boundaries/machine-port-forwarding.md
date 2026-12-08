---
applyTo: "crates/horizon-core/src/machine_forward.rs,crates/horizon-core/src/machine_forward/**,crates/horizon-ui/src/app/machine_forwards.rs"
---

# Trust boundary of machine port forwarding

Horizon lets a person forward a remote TCP port from a registered machine in the
sidebar **MACHINES** section onto `127.0.0.1` and open it in a local Browser
panel. One non-interactive `ssh -N` child process per active forward binds a
loopback listener on this computer.

The module comment of `crates/horizon-core/src/machine_forward.rs` states the
same rules. Machine registration and `machines.json` file checks stay under
[`remote-machine-panels.md`](remote-machine-panels.md).

## What is untrusted

1. Port text typed in the sidebar port prompt (`parse_forward_port`) and machine
   fields from `<home>/machines.json` or `RemoteHostCatalog` (`name`, `host`,
   `user`, `port`, `identity_file`, `known_hosts_file`, `proxy_jump`,
   `extra_args`).
2. Every byte written to standard error by the local `ssh -N` child process,
   such as remote SSH banners, and every HTTP or TCP byte returned through the
   tunnel to the local Browser panel.
3. Other local processes that hold or race for loopback ports on `127.0.0.1`.

## What the code guarantees

1. **Loopback-only local bind (`127.0.0.1`) and nonzero port checks.**
   `parse_forward_port` and `PortForwardTarget::from_ssh_connection` accept only
   `NonZeroU16` ports (`1..=65535`) and refuse port `0`.
   `PortForwardTarget::ssh_args` builds `-L` as
   `127.0.0.1:<local_port>:127.0.0.1:<remote_port>` and never binds `0.0.0.0` or
   `::`. On the worker thread, `pick_local_port` selects `<remote_port>` when it
   is free on `127.0.0.1`, or selects an ephemeral `127.0.0.1` port when busy. If
   `ssh` reports `Local port already in use`, the worker retries one time on an
   ephemeral `127.0.0.1` port.
2. **Non-interactive `ssh -N` option and path checks.** `PortForwardTarget`
   checks `validate_machine_name`, `validate_ssh_host`, `validate_ssh_user`,
   `port != Some(0)`, `validate_local_ssh_path` before and after `expand_tilde`,
   and `validate_proxy_jump`. It starts `ssh` with `-N`,
   `-o ExitOnForwardFailure=yes`, `-o BatchMode=yes`,
   `-o StrictHostKeyChecking=yes`, `-o ConnectTimeout=10`,
   `-o ServerAliveInterval=15`, and `-o ServerAliveCountMax=3`, with
   `Stdio::null()` on standard input and standard output. When `identity_file`
   is set, it pins `-i`, `IdentitiesOnly=yes`, and `IdentityAgent=none`. When
   `UserKnownHostsFile` is set, it pins `GlobalKnownHostsFile=/dev/null`.
   `build_tail_args` refuses other flags (`-R`, `-D`, `-F`) and unsafe `-o`
   options (`ProxyCommand`, `LocalCommand`, `GatewayPorts`,
   `StrictHostKeyChecking=no`).
3. **Bounded tunnel count, bounded stderr, and off-UI-thread lifecycle.**
   `MachinePortForwards` limits active tunnels to `MAX_PORT_FORWARDS` (`16`).
   `spawn_stderr_drain` keeps at most the last `MAX_FORWARD_ERR_BYTES` (`512`)
   bytes of `ssh` stderr, and `sanitize_stderr_bytes` strips control and
   bidirectional override characters. `classify_stderr` maps refusals to fixed
   strings so raw remote SSH banners never enter `ActivePortForward` or logs. The
   worker thread waits up to `CONNECT_TIMEOUT` (`10` seconds) for
   `127.0.0.1:<local_port>` to accept TCP, updates `Arc<Vec<ActivePortForward>>`,
   and wakes `egui` with no idle timer. `start` replaces any tunnel on the same
   `(machine, remote_port)` whose SSH route changed, and `stop`, `stop_where`,
   `retain_hosts` (when a machine leaves `machines.json` or its SSH route
   changes), `stop_all`, and `Drop` stop and reap all `ssh -N` children within
   `STOP_TIMEOUT` (`5` seconds).
4. **Local Browser panel target check.** `open_or_focus_local_browser_url` opens
   or focuses a local `PanelKind::Browser` panel (`follows_browser_host: false`)
   at `http://127.0.0.1:<local_port>` with `url_matches_loopback_origin`, so
   `:3000` never matches `:30000` and never sends a local loopback URL to a
   remote browser host.

## What the code does not guarantee

- **Isolation from other processes on this computer.** Another local process can
  connect to `127.0.0.1:<local_port>` while the tunnel runs.
- **Safety of the remote web page.** The remote service controls the HTTP
  response rendered inside the Browser panel sandbox.
- **Atomic port handoff before `ssh` binds.** A port-bind race between
  `pick_local_port` and `ssh` stops through `ExitOnForwardFailure=yes` and
  retries up to three times on an ephemeral `127.0.0.1` port.
