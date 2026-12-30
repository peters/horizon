---
applyTo: "crates/horizon-core/src/device/attended/**,crates/horizon-ui/src/remote_hosts_overlay/desktop.rs,crates/horizon-ui/src/app/remote_hosts/desktops.rs,crates/horizon-ui/src/home_cli/desktops.rs,crates/horizon-desktop-host/platform/linux/unattended.py,crates/horizon-desktop-host/platform/linux/host.py,crates/horizon-desktop-host/src/main.rs,crates/horizon-desktop-host/src/direct/mod.rs"
---

# Unattended desktop

## Authority

The Home can already sign in over SSH as the desktop user. That account
can unlock its own session and replace its own files. The unattended mode
gives no new operating system permission. It makes the existing permission
easy to use. The attended and managed modes must stay unchanged: they
refuse a locked screen and need a local approval or an administrator policy.

The profile in `managed-desktops/<id>` is the only local permission. The
owner of the Home writes it, or answers the question of **Allow desktop** or
`horizon home desktops allow`. A request can name an alias, but it cannot
make a profile or change a route, a key, a pin or an access level. An
agent in a conversation can use a registered alias. It cannot get a
picture or send input. All full devices of the Home can take control.
A full device can also open a registered alias from the list of the Home.

## Guarantees

- No profile exists by default. The first line of the profile selects the
  mode. A managed profile cannot start this mode, and the Home accepts
  only the reply of the mode in the profile.
- SSH uses one pinned host key and no user configuration, agent or
  default key. The remote commands contain only fixed text, the name of
  the processor type and the SHA-256 digest of the helper.
- **Allow desktop** takes the host key from the private network and never
  from the computer itself. It stores a target only after a sign-in with that
  pin. Its draft folder has a name that no request can use. It never replaces
  a target, and no MCP tool, board action or away device can start it.
- **Allow and open** is one answer for the permission and the first session.
  The session starts only if the same overlay is still open after the check. The
  port check sends no data and gives no permission by itself.
- The target runs only the file that has the digest of the helper beside
  Horizon. A partial or changed copy does not get that name.
- The worker locks the screen again if it removed the lock. It ends the
  session after two minutes without an authorized viewer, so a lost Home
  or network does not leave the screen open.
- Video and input keep the pinned TLS connection and the short grant of
  the direct desktop.

## Limits

A person near the screen can see and use the open desktop. A process of
the desktop user can stop the relock, replace the helper or read the
screen. A process that the system kills cannot lock the screen, and then
only the idle lock of GNOME applies. A person with the SSH access of the
Home has the same access without Horizon. A process of the operator account on the
Home can write a profile or start a terminal for the command: the foreground
terminal stops a mistake, not an attacker. Do not report these limits as
findings unless the change makes one of them worse.

## Failure

Refuse the session on a different system or processor, an absent GNOME
login, a denied unlock or a denied inhibitor. Give no picture. Do not
retry with another mode, route or access level. Never log screen content,
input, a private key or a digest of a viewer.
