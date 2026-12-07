---
applyTo: "crates/horizon-core/src/browser/manifest/device.rs,crates/horizon-core/src/browser/manifest/device/**,crates/horizon-core/src/browser/manifest/mcp_input.rs,crates/horizon-core/src/browser/manifest/live_host.rs,crates/horizon-core/src/device.rs,crates/horizon-core/src/device/**,crates/horizon-ui/src/mcp.rs,crates/horizon-ui/src/device_widget/**,crates/horizon-ui/src/app/device_requests.rs,crates/horizon-ui/src/app/device_requests/**,crates/horizon-ui/src/app/device_request_pump.rs,crates/horizon-ui/src/app/device_presentation.rs,crates/horizon-ui/src/app/device_reveal_wait.rs,crates/horizon-ui/src/app/headless.rs,crates/horizon-ui/src/app/headless/**"
---

# Native VNC Device panel

Three inputs cross this boundary:

- The `device_panel` request of a caller, which contains `endpoint`, optional
  `ssh` route (`host`, `user`, `port`), optional `identity` labels and lifecycle
  actions.
- Each live-host lease file in `<horizon-home>/runtime/live-hosts/`.
- The RFB stream of an arbitrary VNC server decoded by `appctl-vnc`, which
  contains decoded frames, the server name and desktop dimensions.

All three inputs are untrusted.

## What Horizon guarantees

- **Loopback endpoints only.** `DeviceTarget::parse` in
  `crates/horizon-core/src/device.rs` accepts only a numeric loopback address
  (`127.0.0.1` or `[::1]`) and a nonzero port, with no DNS lookup and no
  default port.
- **Validated SSH route with strict host-key checking.** `SshRoute::normalize`
  in `crates/horizon-core/src/browser/manifest/device.rs` trims `host` (at
  most 253 characters, `SshRoute::MAX_HOST_CHARS`) and `user` (at most 64
  characters, `SshRoute::MAX_USER_CHARS`), rejects empty values, rejects a
  leading `-`, rejects any character outside ASCII letters, digits, `.`, `_`
  and `-` (plus `:` in `host` for IPv6), and rejects port `0`. No option-like
  argument, `%`, `@`, whitespace or shell metacharacter reaches `ssh -W` or
  `ProxyCommand` / `Match exec`. `create_device_viewer` in
  `crates/horizon-ui/src/app/device_requests.rs` passes only those fields and
  pins `-o StrictHostKeyChecking=yes` before the machine's SSH configuration.
  No MCP operation accepts credentials, key paths or extra SSH options, and no
  operation trusts a host key or writes `known_hosts`.
- **Nested arguments as objects or JSON strings, with one validation.** Some
  MCP clients send the `ssh` and `identity` arguments of `create` as a JSON
  string. `deserialize_option_object_or_json_string` in
  `crates/horizon-core/src/browser/manifest/mcp_input.rs` accepts a JSON object,
  or a string that decodes to a JSON object, and refuses all other values
  (a scalar, an array, a string that is not JSON, a string in a string). The
  decoded object goes through the same `serde` types as an object argument, so
  `deny_unknown_fields`, the `SshRoute::normalize` label rules and the numeric
  `ip_addresses` rule apply to the two forms equally. The string form adds no
  field and no option. `flat_tagged_enum_schema` changes only the published
  input schema; it does not change which input the server accepts.
- **Untrusted host refusal.** When `ssh` refuses an unknown or changed host key,
  the viewer stays disconnected and reports `host_not_trusted` or
  `host_key_changed` with the probed fingerprint when the direct probe repeats
  the tunnel's configuration; `observed` is omitted when `ProxyJump`,
  `ProxyCommand` or `HostKeyAlias` prevents an equivalent direct probe.
- **Read-only boundary for agents.** Agents can never turn **Interact** on or
  send pointer or keyboard input through `device_panel`. Only a person can
  toggle **Interact** in the UI (`crates/horizon-ui/src/device_widget/`).
- **Workspace ownership, live-host discovery and navigation protection.** Agent
  panels (`HORIZON_BROWSER_ACTOR`) and local `Shell` or `Command` panels
  (`HORIZON_PANEL_ACTOR`) receive `HORIZON_BROWSER_HOST_INSTANCE` at launch and
  resolve to their own workspace (`crates/horizon-ui/src/mcp.rs`,
  `crates/horizon-ui/src/app/device_requests.rs`). An external local MCP session
  without a Horizon panel actor reads `<horizon-home>/runtime/live-hosts/`
  (`crates/horizon-core/src/browser/manifest/live_host.rs`): the folder must be a
  private `0700` directory owned by `geteuid()`, each record is opened with
  `O_NOFOLLOW | O_NONBLOCK`, checked as a `0600` regular file of at most
  `MAX_RECORD_BYTES` (`4_096`) with `RECORD_VERSION` (`1`) and
  `deny_unknown_fields`, and checked for process liveness (`test_kill_process`,
  plus non-zombie state and `/proc/<pid>/stat` start ticks on Linux). External
  sessions adopt the host only when one live Horizon window exists, receive a
  per-process `horizon:external:<nonce>` actor in the active workspace, and fail
  closed with `host_unavailable` or `ambiguous_host` when zero or multiple
  windows run. `DeviceRequestBridge`
  (`crates/horizon-ui/src/app/device_request_pump.rs`) writes the lease at
  watcher start and removes it off the UI thread when shutdown starts or the
  watcher stops. `HeadlessHomeRunner`
  (`crates/horizon-ui/src/app/headless.rs`) writes the lease at bootstrap and
  removes it at shutdown or drop. Browser screenshots use `browserctl-control`'s separate
  screenshot queue and cannot deserialize through `DevicePanelInput`. Another
  owner's viewer cannot be changed. Restored viewers stay stopped until
  explicitly reconnected. `reveal` applies only before the viewer presents a
  non-discarded image; later reveals return `navigation_preserved`.
- **Bounded frames, exports and recordings.** `appctl-vnc` bounds decoded
  framebuffers to 8,294,400 pixels (3840 × 2160). Viewer screenshots are bounded
  to 8,294,400 pixels and at most 8 private PNG exports per panel. Viewer WebM
  recordings target 5 fps, stop at 300 seconds or 256 MiB, retain at most 4
  private directories per panel, and perform directory creation, encoding and
  removal off the UI thread. Private recordings and screenshots are removed on
  panel close and before normal host exit.
- **Bounded frame bridge off the UI thread.** `DeviceFrame` and `DeviceFrameSlot`
  in `crates/horizon-core/src/device/frame_slot.rs` reject zero dimensions,
  pixel counts above `8_294_400` (`DeviceFrame::MAX_PIXELS`), and mismatched
  `RGBA8` or `RGB8` byte lengths. `DeviceSessionBridge` exposes only validated
  frames and a liveness check off the UI thread, with no RFB sockets,
  credentials or input channels. `Session::bridge_hooks` in
  `crates/horizon-ui/src/device_widget/session.rs` copies pixels only when a
  caller invokes the reader. `DeviceUiState` in
  `crates/horizon-ui/src/device_widget/mod.rs` detaches the live source on
  disconnect, reconnect or drop.
- **Bounded request queue and wire payloads.** The request queue enforces
  `MAX_PENDING_REQUESTS`, `DeviceIdentity` fields are normalized to at most 256
  characters (`MAX_LABEL_CHARS`) without control characters, and wire payloads
  are bounded to 64 KiB (`MAX_WIRE_BYTES`).

## What Horizon does not guarantee

- `identity` labels (`machine_name`, `hostname`, `ip_addresses`,
  `tailscale_name`) are supplied by the creator and are never verified against
  the target machine or tunnel endpoint.
- An observed SSH host-key fingerprint from a refusal probe does not prove
  which machine answered; a person must compare it out of band before trusting
  the host.
- A process of the same operating-system user can read private runtime files,
  screenshots and recordings or write queue requests as any actor.
- The zoom selector (**Fit** and **25%**–**400%**) and **View controls** change
  only the local image view. They do not change remote desktop geometry or VNC
  wire traffic.
