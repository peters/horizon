# Local permission for personal desktop sharing

## Context

A person can choose to share one display with paired devices. Pairing alone
does not give screen or input permission. A local choice must survive an
adapter restart without changing the existing [SSH paths](native-desktop.md).
The operating system can revoke its permission at any time.

## Decision

Keep the adapter interface private. It has no network listener, device list
or pairing authority. The parent must require an explicit local setup action.
It must authenticate a paired device before it starts a share. The adapter
does not establish these conditions. It trusts its local parent and the
desktop account. These interfaces alone do not enable a product feature.

- Use separate input and output pipes for setup and sharing. Keep input
  open and empty until approval. Allow up to two minutes for local consent.
- Use `--personal-setup` for view access. Add `--control` for control.
  Only successful setup writes `READY view` or `READY control` with LF
  and exits with status zero. Setup sends no image and accepts no input.
- Use `--personal` with the exact enrolled mode. Optional `--video`
  requests the existing video path. Require a local sharing notice with
  a stop action before readiness. Start at zero demand. Use the existing
  frame, input and pause protocol. Do not select another mode on failure.
- Use `--personal-forget` to remove the local registration. Success has
  status zero and no output. Stop the adapter and remove the paired-device
  authorizations before a mode change. Forget does not revoke OS permission.

On macOS, use the public ScreenCaptureKit filter for the main display.
Use a separate local confirmation for enrollment. Ask the OS for missing
Screen Recording permission. Control also needs Accessibility and permission
to post events. Only setup requests these permissions. Check them again at
connection and during use. Stop on a change of main display, display
mirroring, lock, sleep, console switch or permission loss. The helper owns
a visible stop panel and a menu bar item. Keep the attended picker separate.
Serialize registration changes with an exclusive directory lock. A reader
checks the mode and generation of one open marker without that lock.
A competing directory lock alone must not end the share. Stop on a
missing, invalid or replaced marker.

On GNOME Wayland, require the desktop user's single active, local, unlocked
session. Use the portal picker for one monitor. ScreenCast owns a view grant.
RemoteDesktop owns a combined grant for the screen, keyboard and pointer.
Reject clipboard access. Setup closes the portal without opening PipeWire.
A reusable token must come from the portal. The portal can still prompt
again. Consume each saved token once and require a replacement on success.
Cancellation after consumption or a missing replacement requires setup
again. Stop on session loss, lock, portal closure or local notification
dismissal. Neither platform unlocks the screen or reconnects the viewer.

## Verification

Follow the [personal desktop procedure](../testing/procedures/personal-desktop-capture.md).
`PersonalTest` checks mode separation, token rotation, cancellation, notification
failure and independence from the SSH grant. The Swift `personal` test checks
the option combinations, permissions, registration generation and unsafe files.
Hold the directory lock on a second descriptor. A read must still return
the same generation. A concurrent removal must fail.
The isolated live cases check OS prompts, local stop and revocation separately.
