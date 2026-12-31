# ADR for browser handoff on a local board and a mirrored board

Accepted on 2026-12-12 for [#2507](https://github.com/peters/horizon/issues/2507).
This decision applies to a browser panel that offers `handoff`.

## Context

A person can use the page of a headless home from an away device.
The browser image contains the page. Horizon draws the toolbar on each device.
The previous catalog had no pending request and browser input had no hand-back
action. Thus the away device could show a live page while the person had no
control to return it. The first call could still be active.

A timeout ends one wait. A person can still enter private data after that
timeout. If a timeout or the loss of the client gave control to an agent, the
agent could act before the person finished.

When a home starts again with two or more shared-profile Chromium panels, tabs
in one browser window make earlier panels hidden. A hidden panel stops frame
callbacks and wheel scroll while script evaluation still answers. If the
watching device disconnects and the agent already stopped its wait, the panel
also needs an explicit way out of `handoff_pending: true` that keeps the panel
and its session.

## Decision

The home browser owns the request. The person ends it on the local panel or on
a mirror with **Full access**. Use the same control and the same driver
acknowledgement in both places. Keep the existing page and browser session.

| Event | Required behavior |
|---|---|
| The driver observes a new request ID. | Give this request a new nonzero token. Keep the request ID and the reason on the home. Show **Done — hand back to agent** below the toolbar. |
| A wait stops, times out or resumes for the same ID. | Keep the request, its token and the control. Continue to block agent actions on the page. |
| An away device attaches or reconnects. | Read the current request from the catalog, even if the page has no new frame. A **View & approve** device shows why it cannot act. |
| A person clicks **Done — hand back to agent**. | Check the token on the panel. On a mirror, send a browser action with that token. Keep the request visible until the home reports a change. |
| A new request replaces the first one. | Give the control a new identity, even when both reasons are the same. Discard a click for the first request. |
| An input expires or the driver cannot save the change. | Keep the action available for another attempt. The home sends only a failure flag for a local error. |
| An agent calls `browser_handoff` with `cancel: true` after the wait stopped. | Clear the request only when `mirror` has 0 watchers and `user_active` is `false`. Keep the panel, its session and ownership, and write one `handoff_cancelled` audit record. Refuse with `handoff_active` while a person watches or controls the panel. |
| A home disconnects or starts again while a mirror watches. | Show that the connection to the home is lost and disable remote controls on the mirror until the home connects again. Open each shared-profile Chromium panel in its own browser window so every restored panel stays visible and takes input. |
| The driver clears the request. | Remove the control on all panels. The agent can use the same session if it still owns the panel. |

### Keep the identity through the last check

`HandoffRequested` carries only text. `HandoffDone` carries no ID. A check at
the time of the click alone leaves a race in the driver queue.

1. The adapter in `crates/horizon-core/src/browser/handoff.rs` observes the request through the
   existing driver coordinator. It pairs the reason and the token in one
   snapshot. A new driver starts with no confirmation.
2. The home compares a click with the request on the panel and with the
   request that the driver last observed. It permits one acknowledgement for
   that request. A failed send removes this permission.
3. At the driver callback, the adapter consumes the permission only for the
   same request ID. The manifest coordinator compares the ID again at the
   write. A change before either check cannot release the replacement.

Keep file operations outside the lock. The coordinator remains responsible for
the manifest and the audit. A queued command or a Sync delivery result cannot
replace a successful write.

### Device Sync and compatibility

`BrowserPanelMeta.handoff` contains a random correlation token and one
failure flag. Include both in the catalog hash. A click uses
`BrowserAction.hand_back` with the normal role, target and expiry checks.
The token gives no access rights. A device with **Full access** can send
browser input. The home cannot prove that a physical mouse made the click.

The new fields are optional in protocol version 2. An older peer can omit or
discard them. Update the home, the hub and the away desktop before a handoff on
a headless home. If the mirror lacks the control, use an updated peer or the
local panel when available. Keep the original panel open.

Do not draw the control in the video. A stopped stream, a static page and a
device with a different role must each work. Do not cancel a handoff while a
mirror watches or `user_active` is `true`. Do not use the reason, the panel ID
or a pending flag as the identity of a request.

## Verification

Changes to the driver adapter, the catalog, browser actions or the toolbar
must keep [`SYNC-160`](sync-contract.md) and the
[Device Sync verification table](device-sync.md#mandatory-verification-for-changes)
in agreement. Run the automated checks below and
[VIEW-11](../testing/procedures/sync-mirror-browser-view.md#view-11).

```bash
cargo nextest run -p horizon-sync-protocol -p horizon-hub -p horizon-core -p horizon-ui -- sync browser_widget mcp::tests::browser_handoff
```

| Case | Observable result | Check |
|---|---|---|
| Normal hand-back and unwatched cancel | A **Full access** mirror returns a pending request with **Done — hand back to agent**. When no mirror watches and `user_active` is `false`, `cancel: true` clears `handoff_pending`, writes `handoff_cancelled`, and keeps the panel and its URL. | `sync_browser_handoff_round_trips_without_a_frame_or_page_change`, `unwatched_handoff_cancellation_clears_published_handoff_and_keeps_panel_session_alive`, `browser_handoff_schema_advertises_unwatched_cancel_option`, [VIEW-11](../testing/procedures/sync-mirror-browser-view.md#view-11) |
| Boundary: watched cancel, read-only mirror, or home restart | `cancel: true` fails while `watchers > 0` or `user_active` is `true`. A **View & approve** mirror cannot send hand-back. While the home is offline, the mirror shows the connection-lost notice and refuses stale commands; when the home starts again, picture, wheel scroll, reload and hand-back work again. | `mirrored_browser_panel_recovers_picture_and_input_after_home_restart_and_reports_offline_during_outage`, `sync_mirror_offline_notice_shows_and_disables_remote_actions_until_home_reconnects`, `sync_mirror_offline_placeholder_shows_when_unframed_and_clears_when_online`, `sync_handoff_rejects_stale_clicks_and_keeps_retry_until_the_home_clears` |
