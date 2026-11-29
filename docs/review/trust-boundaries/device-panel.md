---
applyTo: "crates/horizon-core/src/browser/manifest/device.rs,crates/horizon-core/src/browser/manifest/device/**,crates/horizon-core/src/device.rs,crates/horizon-ui/src/mcp.rs,crates/horizon-ui/src/device_widget/**,crates/horizon-ui/src/app/device_requests.rs,crates/horizon-ui/src/app/device_requests/**,crates/horizon-ui/src/app/device_presentation.rs,crates/horizon-ui/src/app/device_reveal_wait.rs"
---

# Native VNC Device panel

Two inputs cross this boundary:

- The `device_panel` request of a workspace agent, including `endpoint`,
  optional `ssh` route (`host`, `user`, `port`), optional `identity` labels and
  lifecycle actions.
- The RFB stream of an arbitrary VNC server decoded by `appctl-vnc`, including
  decoded frames, the server name and desktop dimensions.

Both inputs are untrusted.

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
- **Untrusted host refusal.** When `ssh` refuses an unknown or changed host key,
  the viewer stays disconnected and reports `host_not_trusted` or
  `host_key_changed` with the probed fingerprint when the direct probe repeats
  the tunnel's configuration; `observed` is omitted when `ProxyJump`,
  `ProxyCommand` or `HostKeyAlias` prevents an equivalent direct probe.
- **Read-only boundary for agents.** Agents can never turn **Interact** on or
  send pointer or keyboard input through `device_panel`. Only a person can
  toggle **Interact** in the UI (`crates/horizon-ui/src/device_widget/`).
- **Workspace ownership and navigation protection.** Requests are scoped to the
  calling agent's workspace and host instance (`crates/horizon-ui/src/mcp.rs`).
  Browser screenshots use `browserctl-control`'s separate screenshot queue and
  cannot be deserialized through `DevicePanelInput`. Another owner's viewer cannot be
  mutated. Restored viewers stay stopped until explicitly reconnected. `reveal`
  applies only before the viewer has presented a non-discarded image; later
  reveals return `navigation_preserved`.
- **Bounded frames, exports and recordings.** `appctl-vnc` bounds decoded
  framebuffers to 8,294,400 pixels (3840 × 2160). Viewer screenshots are bounded
  to 8,294,400 pixels and at most 8 private PNG exports per panel. Viewer WebM
  recordings target 5 fps, stop at 300 seconds or 256 MiB, retain at most 4
  private directories per panel, and perform directory creation, encoding and
  removal off the UI thread. Private recordings and screenshots are removed on
  panel close and before normal host exit.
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
- Local **View controls** (Fit, 1:1, crop, frame-rate and size limits) change
  only local rendering; they do not change the remote desktop geometry or limit
  VNC wire bandwidth.
