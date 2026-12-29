# Pair a personal viewer with one computer

## Context

An owner needs access to a local desktop without a Home, an SSH host
or a fleet account. The operating system controls access to the display.
A saved device must survive a restart and an owner must be able to
remove it from the computer.

## Decision

Keep pairing and the display connection in `horizon-desktop-host`. Use the
existing direct video, picture, acknowledgement and input protocol. There
is no network path to a Home, a shell, a setup command or VNC in this mode.
Keep attended and managed connections separate.

### Authority

The local desktop controller starts `--personal` with private pipes. Only
this controller can change local permission or confirm a viewer. Require
a non-root user and reject an SSH environment. Keep one controller per
user. If its pipe closes, close the listener and the share. A separate
foreground invocation with `--personal-serve` needs a previous enrollment
and at least one device. It cannot grant access. Stop it before you use
the local controller. Do not install a service.

Use the [local permission contract](personal-desktop-capture.md) for
setup and removal. Require the exact access mode for each share. Close the
native adapter on stop, permission loss, disconnection or timeout. A viewer
must acknowledge an image before it can control the desktop. An input
command in a view session closes the connection. The session limit is one
hour. Local stop ends the current share. Revoke removes a device and ends
the share. Disable removes the identity, all devices and the local choice.
It does not change system permissions.

### Network and pairing

Listen on TCP 33589 on one eligible local tunnel IPv4 address. Do not
bind to a wildcard, a public address or a LAN interface. Recheck the
address every two seconds. End the share or invitation if it changes.
The viewer needs a route and permission on the private network. Use TLS
1.3 with a pinned server certificate on each new connection. Disable
session tickets. Do not use the network address as proof of identity.

1. The controller requests a QR code. It contains a name, address,
   certificate fingerprint, mode and random 32-byte invitation. It expires
   in 120 seconds. A new invitation requires a local action.
2. The viewer checks the certificate before sending the invitation.
   The host returns a six-digit comparison and the access mode. The viewer
   sends the SHA-256 digest of a new random 32-byte device key.
3. Only the local controller can accept the matching number. Save the
   device before sending the acknowledgement. Close the pairing connection.
   An invitation alone cannot start capture. A cancellation, incorrect
   number, disconnect or timeout ends the comparison.
4. The viewer opens a new connection and checks the same certificate.
   It sends the device key inside TLS. The host checks its digest against
   the local list. Only then can it start the adapter. Keep one share
   at a time. Reject concurrent connections during comparison and sharing.

Keep at most 16 device digests, the access mode and the server identity in
one private record. Replace it atomically under an exclusive lock. Display
only a short device ID. Reject duplicate IDs. Compare all 32 digest bytes
for access. A changed address or certificate requires a fresh pairing
if the viewer cannot reach the saved endpoint with its original pin.

## Verification

Run [the host procedure](../testing/procedures/personal-desktop-host.md).
Check that `mismatched_local_identity_fails_before_network_setup` rejects
a saved key that does not match the certificate. The helper must report
a storage error even when the network is unavailable.

The `direct::personal` tests use a private loopback listener with a
synthetic display. They prove that a saved device connects after a restart
and loses access after revocation. They also check expiry, view-only
input, concurrent connections, tunnel loss and unsafe storage. The
[trust boundary](../review/trust-boundaries/personal-desktop-host.md)
lists the local and network assumptions.
