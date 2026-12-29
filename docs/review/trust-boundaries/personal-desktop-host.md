---
applyTo: "crates/horizon-desktop-host/src/direct/**,crates/horizon-desktop-host/src/main.rs,crates/horizon-desktop-host/src/adapter.rs"
---

# Personal desktop host

## Authority and limits

Treat all network bytes and viewer input as untrusted. A private network
does not authenticate a device. A matching interface name and address
do not validate a tunnel provider. The operator owns the route and network
policy. The listener accepts only eligible private IPv4 peers. The only
loopback exception is in a unit test build.

Trust the local desktop user, controller, operating system and installed
helper. A process with that user's privileges may read or replace the
account files. The SSH environment test prevents an accidental launch.
It is not isolation from other programs of this user. Do not run this
mode for shared desktop accounts.

Use pinned TLS 1.3. Never log the QR payload, comparison, device key,
private key, screen content or input. A viewer must store its device key
in private credential storage. A stolen key permits its holder to connect
as that device until removal. A copied invitation can request a comparison
during its short lifetime. Only confirm a number on a trusted device in
front of you. Never ask an agent to compare the numbers. Reject additional
pairing data and late confirmation. Do not continue an invitation as a
display session.

## Storage and failure

Keep `~/.horizon-desktop/personal` private. Require owner-only directories
and single-link regular files. Reject links and unsafe permissions. Keep
the certificate, private key, mode and device digests in `enabled` with
mode `0600`. The ID is the first six digest bytes. It is for display and
removal only. An unreadable record must never start a share. A failed
write is not a successful removal. Stop the process and correct storage
before restarting it if a removal fails.

Keep the operating system permission separate. See the [adapter
boundary](personal-desktop-capture.md). Capture needs a fresh authenticated
connection and a local sharing notice. A local stop permits a later
connection. Revoke the device to prevent that connection. A network
attacker can delay a connection or cause it to fail. Do not fall back
to another transport or display on failure.
