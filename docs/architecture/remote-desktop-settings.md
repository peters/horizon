# Personal Remote Desktop in Settings

## Context

A person wants to see one screen from a phone or tablet. The person
can give permission on the computer and must be able to withdraw it.
This use needs no home, agent conversation or SSH account.

## Decision

Put **Remote Desktop** in the local section of **Settings** on Linux
and macOS. Initial access is off. The person selects **Turn on** and
uses the system dialog. The default is view only. To change the mode,
the person must turn off access and pair each device again.

The graphical window starts the adjacent `horizon-desktop-host` with
`--personal` when the person opens this page. Resolve the real location
of the running application. Never search the command path. Require a
regular executable without set-ID bits. The user or root must own the
helper and its directory. Reject write access for the group and others.
On a normal start, check the enabled marker on a worker thread after
a persistent session opens. If the session chooser appears, wait for
a successful choice. This keeps the stop control available when the
helper starts. A failed choice must not start a helper. Resume only if
the marker exists. Skip automatic start in tests, in a headless process
and with `--ephemeral`. Only the helper owns the device list, permissions,
connections and the limit of one instance per user.

Use private pipes with bounded messages. Run process operations, reads,
writes and QR encoding outside the UI thread. Use two services from
`BackgroundWork::spawn_service` for `SettingsIo`. One waits for commands.
The other waits for replies. Neither polls when idle. Use a work ticket
for startup, each command and each reply. A reply requests a frame.

Keep the QR texture only during the invitation. Update the time once a
second while the invitation is visible. The window has one status control
during a share. It does no work per panel. No helper output goes to a log,
the clipboard or the settings store.

Use a separate invitation for this screen. Accept only the desktop
format, a supported tunnel address and the selected mode. A scan replaces
the QR code with a six-digit number. The person must compare both screens
and select **Allow**. Both steps share one 120-second limit. A cancellation,
error or exit from the page clears the invitation. Show a device only after
the helper reports it. An unexpected reply or loss of the pipe closes
the connection to that helper. Never start a second route.

The two G3 entries apply to the same fixed deadline. The window cancels
the invitation at expiry. The page shows the time left and checks the
deadline again before approval. A scan cannot extend it. This limit
applies once per invitation. It does not schedule a periodic job.

Closing Settings keeps access on. **Stop sharing** ends the current
session and keeps the pairing. **Remove** revokes one device. **Turn off**
stops sharing and clears all pairings and saved permission. Both removal
actions require local confirmation. Each action takes effect independently
of **Save**. Closing the application closes the private pipes.

## Verification

Run the [Remote Desktop procedure](../testing/procedures/remote-desktop-settings.md).
The first request is view only. Scanning alone gives no access. Check
that **Stop sharing** stays available outside Settings. After removal, the
device cannot reconnect. A stale invitation, refused permission or missing
helper must give no new access.

The tests with `personal_desktop` in their name reject malformed
records and foreign links. The tests with `remote_desktop` in Settings
check the helper path, local approval, expiry, cancellation and removal.
On network recovery, the same access mode and a full device list replace
the previous status. A mode change without approval stops the helper.
These tests use synthetic messages. They cannot establish system permission or network
access on a real desktop.

Run `remote_desktop_resume_waits_for_a_session_choice` and RD-05.
Both chooser variants must request the marker check once after selection.
The waiting window must not request it. With no marker, the worker
exits without starting a helper.

Run `workspace_obeys_background_work_spawn_and_gate_guard` to check the
service and both G3 entries. In the Settings test
`remote_desktop_cancel_expiry_and_failure_drop_the_invitation`, the window
sends **Cancel** when the invitation expires.
