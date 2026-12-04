---
applyTo: "crates/horizon-sync-protocol/src/device.rs,crates/horizon-hub/src/device.rs"
---

# Trust boundary of synced VNC device panels

The Sync v2 device frame path streams native VNC panel frames and interactive
actions between a home node, a sync hub, and paired away devices. The wire
validators live in `crates/horizon-sync-protocol/src/device.rs`, and the
hub relay lives in `crates/horizon-hub/src/device.rs`. Follow-up publisher
and mirror modules will extend `applyTo` as each file lands.
The module boundary notes live in `docs/architecture/maintainability.md`.

## Untrusted: device frames, watch demands, desktop names, and device actions

Every `DevicePanelMeta`, `DeviceWatch`, `DeviceWatchDemand`, `DeviceFrame`,
`DeviceFrameAck`, and `DeviceAction` from a network peer is untrusted input.

- **Metadata carries no secrets or network endpoints.** `DevicePanelMeta`
  (`PanelSummary` field `26`) contains only `framebuffer_width`,
  `framebuffer_height`, `connected`, `desktop_name`, and `view_only`. It never
  contains a VNC host, port, password, or SSH target.
  `sanitize_device_panel_meta` clamps framebuffer dimensions to `3_840` by
  `2_160` (`MAX_DEVICE_PIXELS = 8_294_400`) and strips control and
  bidi-formatting characters from `desktop_name` up to `MAX_LABEL_CHARS`
  (`128`).
- **Frame delivery stays RAM-only and on demand.** `DeviceWatch` caps targets
  at `MAX_DEVICE_WATCH_TARGETS` (`16`), refuses duplicate `(node_id, panel_id)`
  pairs, and clamps width to `[160, 3_840]`, height to `[120, 2_160]`, frame
  rate to `[1, 15]`, and quality to `[30, 90]`. `aggregate_device_watch_demand`
  returns `active_watchers = 0` when no subscriber watches a panel, so unwatched
  panels send zero bytes and use zero encoder CPU. In
  `crates/horizon-hub/src/device.rs`, `DeviceFrameCache` keeps only the newest
  `DeviceFrame` per `(node_id, panel_id)` in memory under a global `32 MiB`
  (`MAX_DEVICE_HUB_FRAME_BYTES`) LRU cap and writes zero bytes to SQLite.
  `DeviceSlotState` enforces per-subscriber 1-in-flight `DeviceFrameAck`
  pacing with a `3` s timeout, resets per-node state on node disconnect or
  takeover reconnect, and clears watches to `active_watchers = 0` on
  subscriber disconnect. In `crates/horizon-hub/src/session.rs`, `DeviceFrame`
  sends only on the lower-priority media lane after control, screen, and
  terminal scrollback traffic.
- **Encoded frames enforce strict size, pixel, and magic-byte bounds.**
  `sanitize_device_frame` requires `frame_rev > 0`, framebuffer and encoded
  dimensions within `3_840` by `2_160` and `MAX_DEVICE_PIXELS` (`8_294_400`),
  `encoded_width <= framebuffer_width`, `encoded_height <= framebuffer_height`,
  non-empty `data` up to `MAX_DEVICE_FRAME_BYTES` (`524_288` bytes),
  `DeviceFrameFormat::Jpeg`, and JPEG magic bytes (`FF D8 FF`).
- **Interactive actions require `DeviceRole::Full` and short TTLs.**
  `authorize_input_for_role` and `evaluate_node_input` refuse
  `ClientInputPayload::DeviceAction` from `DeviceRole::ViewAndApprove` and
  `DeviceRole::Unspecified` with `InputOutcome::RoleDenied`.
  `effective_client_input_ttl_ms` sets `DEFAULT_DEVICE_ACTION_TTL_MS`
  (`5_000` ms) and caps TTL at `MAX_DEVICE_ACTION_TTL_MS` (`5_000` ms).
  `sanitize_device_action` requires finite `[0.0, 1.0]` normalized pointer and
  scroll coordinates, `button_mask <= 0xFF`, non-zero scroll deltas within
  `[-32, 32]`, non-zero X11 `keysym`, and non-empty `text` up to `4_096` bytes
  with no NUL byte. Mirrored device panels stay view-only by default.

## What the guarantees do not cover

- **Transport encryption belongs to the network layer.** This module runs in
  memory and relies on the surrounding tunnel or TLS proxy for transport
  confidentiality.
- **An authenticated `Full` peer can send arbitrary bounded VNC input.** A
  paired peer with `DeviceRole::Full` can send valid pointer, scroll, key, and
  text actions to a connected interactive device panel.
- **An authenticated node controls its published desktop pixels.** A node with
  a valid grant can publish arbitrary valid JPEG frames and bounded desktop
  names for its own panels.
