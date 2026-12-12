# ADR for browser handoff on a local board and a mirrored board

Accepted on 2026-12-12 for [#2507](https://github.com/peters/horizon/issues/2507).
This decision applies to a browser panel that offers `handoff`.

## Why the panel stayed blocked

A person can use the page of a headless home from an away device.
The browser image contains the page. Horizon draws the toolbar on each device.
The previous catalog had no pending request and browser input had no hand-back
action. Thus the away device could show a live page while the person had no
control to return it. The first call could still be active.

A timeout ends one wait. A person can still enter private data after that
timeout. If a timeout or the loss of the client gave control to an agent, the
agent could act before the person finished.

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
device with a different role must each work. Do not send an agent command to
cancel a person's control. Do not use the reason, the panel ID or a pending
flag as the identity of a request.

## Checks for future changes

Changes to the driver adapter, the catalog, browser actions or the toolbar
must keep [`SYNC-160`](sync-contract.md) and the
[Device Sync verification table](device-sync.md#mandatory-verification-for-changes)
in agreement. Run the tests and
[VIEW-11](../testing/procedures/sync-mirror-browser-view.md#view-11).
Test the first wait and the loss of a waiter separately. Use the same panel
before and after each click. A test of video alone cannot detect this fault.
