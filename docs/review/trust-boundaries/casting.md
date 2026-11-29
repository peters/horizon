---
applyTo: "crates/horizon-core/src/browser/manifest/cast.rs,crates/horizon-ui/src/mcp.rs,crates/horizon-ui/src/app/casting/**,crates/horizon-ui/src/app/settings/remote_devices.rs"
---

# Linux casting

Two inputs cross this boundary:

- The `cast` request of a workspace agent, including `operation`, `receiver_id`,
  `source`, `orientation`, `resolution` and pairing `pin`.
- Local-network receiver advertisements and protocol replies processed by
  `castctl-airplay`.

Both inputs are untrusted.

## What Horizon guarantees

- **Linux only.** Non-Linux builds refuse `cast` calls in
  `crates/horizon-ui/src/mcp.rs` (`dispatch_cast_at`) before enqueueing any
  request file and omit the Linux casting UI.
- **Workspace-scoped agent identity and bounded queue.** `enqueue_at` in
  `crates/horizon-core/src/browser/manifest/cast.rs` requires a Horizon-injected
  workspace-scoped actor and valid `host_instance`, enforces
  `MAX_PENDING_REQUESTS`, and isolates requests and results by `request_id`,
  `actor` and `host_instance`.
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
