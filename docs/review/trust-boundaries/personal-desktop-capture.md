---
applyTo: "crates/horizon-desktop-host/platform/**,crates/horizon-desktop-host/src/adapter.rs"
---

# Personal desktop capture

## Local authority

The parent owns pairing and permission for each connection. An adapter
flag is not proof of pairing. Require a local user action for enrollment.
Never let a remote request enable sharing, change modes or run setup.
The parent must cancel the child when the connection ends. Close the
pipes before removing a registration. Remove device access separately.
A local stop ends the current session. It does not remove a pairing.

Trust processes that run as the desktop user. The SSH environment check
prevents an accidental launch. It cannot isolate two processes that run
as the same account. Do not use shared accounts. Keep personal grants
out of the ordinary SSH path and the managed service.

## Operating system

- The private directory is `~/.horizon-personal-desktop` in the account's
  real home. Require mode `0700` and regular single-link files with mode
  `0600`. Reject links and other owners. Never log the GNOME token.
- GNOME stores one portal token and mode in `portal`. The control grant
  must include both pointer and keyboard. The adapter cannot replace a
  denied grant with private compositor access. Keep the local notification
  and the portal's own controls available.
- The Mac file `mac` stores a mode and registration ID. It cannot grant
  OS permission. Screen Recording can authorize more than one screen.
  Select only the main display and end on a display change. Keep control
  unavailable without Accessibility and event access.
- Sharing exposes all windows on the selected display. Control can change
  any active application. Close on loss of the local desktop, account,
  OS grant or parent. Never log images or events.

Use the [test procedure](../../testing/procedures/personal-desktop-capture.md)
with separate accounts. A synthetic test cannot prove a real OS prompt.
