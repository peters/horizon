---
applyTo: "crates/horizon-core/src/browser/manifest/cast.rs,crates/horizon-core/src/browser/manifest/mcp_input.rs,crates/horizon-core/src/browser/manifest/live_host.rs,crates/horizon-ui/src/mcp.rs,crates/horizon-ui/src/app/casting/**,crates/horizon-ui/src/app/settings/remote_devices.rs"
---

# Linux casting

Three inputs cross this boundary:

- The `cast` request of a caller, which contains `operation`, `receiver_id`,
  `source`, `orientation`, `resolution` and pairing `pin`.
- Each live-host lease file in `<horizon-home>/runtime/live-hosts/`.
- Local-network receiver advertisements and protocol replies processed by
  `castctl-airplay`.

All three inputs are untrusted.

## What Horizon guarantees

- **Linux only.** Non-Linux builds refuse `cast` calls in
  `crates/horizon-ui/src/mcp.rs` (`dispatch_cast_for_at` and `dispatch_cast_at`)
  before any file is queued, and omit the Linux casting UI.
- **Workspace-scoped agent identity, live-host discovery and bounded queue.**
  `enqueue_at` in `crates/horizon-core/src/browser/manifest/cast.rs` requires a
  workspace-scoped `horizon:` actor and a valid `host_instance`, enforces
  `MAX_PENDING_REQUESTS`, and isolates requests and results by `request_id`,
  `actor` and `host_instance`. Board agent panels and local `Shell` or `Command`
  panels use their injected host instance and resolve to their own workspace; an
  external local MCP session without a panel actor adopts the single live host
  from the private `0700` `<horizon-home>/runtime/live-hosts/` directory (checked
  with `O_NOFOLLOW | O_NONBLOCK`, `0600` regular-file ownership,
  `MAX_RECORD_BYTES` and process liveness in
  `crates/horizon-core/src/browser/manifest/live_host.rs`) and refuses when zero
  or multiple Horizon windows run.
- **PIN handling and cancellation.** `CastOperation::Pair` zeroizes `pin` on
  `Drop` and omits it from `Debug`. `PendingCastRequest` in
  `crates/horizon-ui/src/mcp.rs` cancels any unclaimed request file (including
  its PIN) on timeout, read error or async cancellation.
- **Typed source scope and explicit volatile application consent.** `CastSource`
  allows only `panel`, `workspace` and `application`; unknown source kinds and
  fields are rejected (`deny_unknown_fields`). Panel and workspace sources are
  restricted to the calling agent's workspace (`crates/horizon-ui/src/app/casting/requests.rs`).
  Starting `application` through MCP requires explicit in-window user approval
  (`ApplicationCaptureApproval`) in the Cast picker for that workspace. That
  approval is never persisted and cannot be granted by an agent; revoking it,
  approving another workspace, or switching sessions stops agent-controlled
  application casts.
- **Source argument as an object or a JSON string, with one validation.** Some
  MCP clients send the `source` argument of `start` as a JSON string.
  `deserialize_object_or_json_string` in
  `crates/horizon-core/src/browser/manifest/mcp_input.rs` accepts a JSON object,
  or a string that decodes to a JSON object, and refuses all other values. The
  decoded object goes through the same `CastSource` type, so its `kind` tag and
  `deny_unknown_fields` apply to the two forms equally. The published input
  schema of `cast` has a flat root; this does not change which input the
  server accepts.
- **Visible, unobscured main-window capture only.** `cast_source_rect` and
  `cast_obscured` in `crates/horizon-ui/src/app/casting/capture.rs` capture only
  fully visible regions of the main Horizon window, stop casts when a source
  becomes hidden, clipped, overlapping or covered by another overlay, and pause
  frames while the Cast picker covers the source. Horizon never captures the OS
  desktop or detached windows.
- **Per-receiver isolation and private pairing storage.** `castctl-airplay`
  stores long-term receiver credentials in private per-device files under
  `<horizon-home>/cast-pairings` and returns only receiver IDs and names
  (never keys) from `paired`. `forget` is refused while that receiver has an
  active or retiring session.

## What Horizon does not guarantee

- Socket transmission and frame counters (`status.sessions[*].frames`) prove
  output from Horizon, not that the physical TV displayed the image.
- A process of the same operating-system user can read private runtime queue
  files and pairing files or write queue requests as any actor.
- Local network discovery relies on mDNS announcements; receiver display names
  are network-supplied labels.
