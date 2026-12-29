---
applyTo: "crates/horizon-core/src/personal_desktop.rs,crates/horizon-ui/src/app/settings/remote_desktop/**"
---

# Remote Desktop in Settings

## Local authority

Trust the person at this computer, the operating system and the installed
application and helper. The local account must control the installation
or use a system installation. A program with this account's privileges
can change the files or read the screen. The helper path check prevents
an accidental launch of a different application. It cannot isolate
programs of the same user.

Use a direct child with private pipes. Never find the helper on the
command path. Treat its replies as untrusted. Limit the length of each
line. Accept the desktop invitation format and the expected access mode
only. Reject an unknown error or an unexpected change of mode. End
the exchange on a broken pipe. The helper owns the grant, the identity,
the list of trusted devices and the network connection.

## Invitation and access

A QR code can start a request during its short lifetime. Keep it private.
Never copy it to a log, screenshot, chat or clipboard. A scan alone
does not give permission. Only the person with both screens can compare
the numbers and approve the device. Do not use an agent for this step.
The interface can discard its own data. It cannot remove a copy that a
camera or screen recorder made.

Use view access by default. Check the system permission separately.
A paired viewer can see all windows on the selected screen. On macOS,
this is the main display at the time of connection. Closing Settings
does not stop a share. A stop permits a later connection. Remove the
device to prevent another connection. Require confirmation and wait
for the helper to report the result before showing success. If the
helper stops unexpectedly, verify access on the computer before reuse.
