---
procedure: managed-desktop
feature: Managed desktop worker on GNOME 50
platforms: [linux]
cost: none
destructive: yes
secrets: disposable SSH keys in a private test fixture
owner: horizon
---

# Managed desktop test procedure

## 1. Purpose

Check that only an authorized operator can view or control a managed
computer. Check the notification, **Stop sharing**, revocation and the service journal.

## 2. Applicability

Use an isolated Ubuntu computer with GNOME 50 on Wayland.
Use `--managed-session` only for this private worker test over SSH.
A conversation desktop cannot use this service profile.
For a direct share, use the [panel procedure](managed-desktop-panel.md)
and its separate service prerequisite. The site supplies
the access policy, SSH accounts, sockets, service and log collection.
The worker uses private GNOME interfaces. A result on GNOME 50 does
not establish compatibility with another version.

## 3. Safety

> **CAUTION:** USE ONLY A DISPOSABLE COMPUTER WITH EXPLICIT ADMINISTRATOR APPROVAL.
> The managed worker can share the entire monitor without a local picker.
> Control can change the active application.

Use synthetic data and separate test accounts. Keep the screen lock
active. Never use a personal session or an existing support account.
Use a private network and strict SSH host key checks. Do not copy
credentials, pictures or keyboard input into logs or reports.

## 4. Equipment and preconditions

- One active, local, unlocked seat for the desktop user. Use one
  logical monitor with one output. Use a regular desktop account.
  Keep notification banners and the screen lock available.
- GNOME Shell 50 with the private Mutter ScreenCast interface version 4.
  Control needs RemoteDesktop version 1 with keyboard and pointer support.
  Use the [Linux adapter dependencies](../../../crates/horizon-desktop-host/platform/linux/VERIFY.md).
- A private test viewer that uses SSH pipes and the
  [host protocol](attended-desktop.md). It must read bounded JPEG frames
  and send demand and input records. Keep the channel open and empty
  until the worker replies. Keep binary output out of terminals.
- A test administrator with access to the service journal and a trusted
  clock. Use distinct test operators with separate keys. Give only the
  designated operator access to each key.

## 5. Setup

1. Run the host checks on the isolated Linux machine.

   ```sh
   cargo test --locked -p horizon-desktop-host
   cargo build --locked -p horizon-desktop-host
   ```

   Result: The tests pass. The build supplies the worker. It sets no policy.
   In `managed_session_keeps_diagnostics_off_both_desktop_descriptors`,
   the worker refuses an invalid socket. The caller receives zero bytes.
   Only a separate error channel gets the denial record.

   > **CAUTION:** PROVISION ONLY THE DISPOSABLE FIXTURE. The operator
   > account can reach the desktop if the policy permits it.

2. Have the administrator prepare the following test configuration.

   | Item | Required value |
   | --- | --- |
   | Worker | `/usr/libexec/horizon-desktop-host`, under administrator control |
   | SSH | One restricted account per operator, with key authentication only |
   | Forced SSH command | `ForceCommand /usr/libexec/horizon-desktop-host --managed-relay` |
   | SSH restrictions | No general shell, PTY, agent, forwarding, user startup commands or other services |
   | Directories | `/etc`, `/etc/horizon`, `/run` and `/run/horizon-desktop`, each owned by root with mode `0755` |
   | Local stream sockets | `/run/horizon-desktop/view.sock` and `/run/horizon-desktop/control.sock`, each owned by root with mode `0660` and a dedicated operator group |
   | Listener | The system service manager as root, with one service instance per accepted stream |
   | Service | The desktop user with `ExecStart=/usr/libexec/horizon-desktop-host --managed-session` |
   | Service I/O | The same accepted socket on standard input and output, standard error to the journal |

   Use the [isolated service example](#51-isolated-service-example).
   The example does not start a service at boot.

   Result: The service has no policy yet. The relay has no general command access.

3. Prepare the test policy outside the active policy directory.

   ```text
   horizon-managed-v1
   desktop 1000
   operator 2001 support view 1800000000
   ```

   Replace the example UIDs with the disposable account UIDs.
   Replace the example expiry with a future test time in Unix seconds.
   Use positive decimal numbers without leading zeros. Use one space
   between fields and LF line endings. Include 1 to 64 operator lines.
   Keep the file at or below 8192 bytes.

   Each operator line has the UID, a pseudonymous ASCII label, maximum
   access and expiry. The label must match `[A-Za-z0-9][A-Za-z0-9_-]{0,31}`.
   Each UID and label must be unique. Neither root nor the desktop user
   can be an operator. Put no secrets in this file.

   Use `view` for view access only. Use `control` for both modes.
   The worker checks the UID of the socket peer. The label only
   identifies the operator in the notification.

   Result: The first operator has view access in the proposed policy only.

### 5.1 Isolated service example

> **CAUTION:** USE ONLY NEW ACCOUNTS ON AN ISOLATED TEST SYSTEM.
> Access to the control group and a valid policy can permit keyboard
> and pointer input without a local picker.

1. Give each operator a separate key and restricted account. Keep
   the authorized keys and all startup files under administrator
   control. Use a shell that can run the fixed command. Apply these
   [SSH restrictions](https://man.openbsd.org/sshd_config#ForceCommand)
   to each test account. Replace `<operator>` with its name.

   ```text
   Match User <operator>
       AuthenticationMethods publickey
       ForceCommand /usr/libexec/horizon-desktop-host --managed-relay
       DisableForwarding yes
       PermitTunnel no
       PermitTTY no
       PermitUserRC no
   ```

2. Use a separate system socket and service template for each mode.
   Use systemd 249 or later. Replace `<mode>` with `view` or `control`.
   Use a different operator group for each socket. Exclude the desktop
   user from both groups. Give a view operator only the view group.
   Give both groups to a test operator who needs both modes.

   Use this [socket template](https://www.freedesktop.org/software/systemd/man/latest/systemd.socket.html#Accept=)
   for `horizon-test-<mode>.socket`.

   ```ini
   [Socket]
   ListenStream=/run/horizon-desktop/<mode>.sock
   SocketUser=root
   SocketGroup=<group>
   SocketMode=0660
   DirectoryMode=0755
   Accept=yes
   MaxConnections=1
   RemoveOnStop=yes
   ```

3. Use this template for `horizon-test-<mode>@.service`.
   Replace `<desktop>` with the non-root test desktop account.

   ```ini
   [Unit]
   StopPropagatedFrom=horizon-test-<mode>.socket
   CollectMode=inactive-or-failed

   [Service]
   Type=exec
   User=<desktop>
   ExecStart=/usr/libexec/horizon-desktop-host --managed-session
   StandardInput=socket
   StandardOutput=inherit
   StandardError=journal
   NoNewPrivileges=yes
   CapabilityBoundingSet=
   UMask=0077
   KillMode=control-group
   TimeoutStopSec=5s
   Restart=no
   ```

   Keep [standard error](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html#StandardError=)
   separate. Keep the system bus, the user bus and PipeWire accessible
   to the desktop account. Do not copy the session environment.
   Keep the socket directory under root control.

4. Verify all four files with `systemd-analyze verify`. Do not add an
   `[Install]` section or enable the units at boot.

   > **CAUTION:** START ONLY THE TEST SOCKETS. A valid policy can
   > let an assigned operator share the monitor without a local picker.

5. With no active policy, load the test units and start the two sockets.

   ```sh
   systemctl daemon-reload
   systemctl start horizon-test-view.socket horizon-test-control.socket
   ```

   Result: The sockets have the specified group and mode. No service
   instance starts until a client connects. Each socket accepts at most
   one connection at a time.

## 6. Tasks

### 6.1 MANAGED-01 — Check denial and identity

1. With no policy, request the exact SSH command below through the test viewer.

   ```text
   horizon-desktop managed-v1 view
   ```

   Result: The worker sends zero bytes. Check the separate journal
   for the denial. No diagnostic text goes to the viewer.

2. Repeat the request with an extra argument.

   Result: The relay refuses the command. No other transport starts.

   > **CAUTION:** GIVE ACCESS ONLY TO THE TEST OPERATOR. Anyone with
   > access to the operator key can request the same share.

3. Have the administrator place the test policy at `/etc/horizon/managed-desktop.conf`.

   Result: Root owns the regular file. Its mode is `0644`. It has no other link.

4. Make the view request as a second restricted operator absent from the policy.

   Result: The worker refuses access. A label cannot replace the socket peer UID.

5. As the first operator, request the exact command below.

   ```text
   horizon-desktop managed-v1 control
   ```

   Result: The worker denies control. It does not open a view as a fallback.

### 6.2 MANAGED-02 — Check the display and local stop

1. As the first operator, request the exact view command from MANAGED-01.

   Result: The viewer receives `READY managed-v1 view`. GNOME shows a share indicator.
   The notification shows the operator label and **Stop sharing**. No image
   arrives before positive demand.

2. Send `rate 5`.

   Result: The viewer decodes the test monitor. No portal picker opens.

3. Send input to the synthetic document.

   Result: The document does not change.

4. Select **Stop sharing** on the desktop.

   Result: The worker ends the share. No connection resumes by itself.

5. Repeat the view request with the screen locked.

   Result: No frame arrives. The worker cannot unlock the screen.

6. After a local unlock, repeat with each condition below.

   - Two logical monitors or a cloned layout.
   - No unique active seat for the desktop user.
   - No notification service with action support.

   Result: Each request fails. The worker cannot choose a different
   monitor or session.

### 6.3 MANAGED-03 — Check control and revocation

> **CAUTION:** LIMIT CONTROL TO THE TEST ACCOUNT. The operator can
> change any active application in the desktop session.

1. Restore the initial desktop and notification settings.
2. Have the administrator replace `view` with `control` for the first operator.
3. Request control with the exact command from MANAGED-01.

   Result: The viewer receives `READY managed-v1 control`. Input before the first
   image has no effect. The notification identifies the operator.

4. Send `rate 5`.
5. After the first image, type in the synthetic document.

   Result: The text appears once.

6. Lock the desktop with a test key down.

   Result: The worker releases the key and closes the stream.
   A local unlock does not resume the connection.

   > **CAUTION:** CHANGE ONLY THE TEST POLICY AND SOCKETS. A policy
   > change ends other active managed sessions on this computer.

7. After local unlock, repeat the control test once for each condition below.
   Start a fresh session with valid test settings before each change.

   - Add an expired operator entry with a distinct test UID and label.
   - Remove the test policy.
   - Let the operator grant expire.
   - Remove the active socket path or change its required permissions.
   - Close the SSH channel.
   - Keep the connection open until the one-hour limit with a later expiry.

   Result: Each session ends. Any change to the policy text affects all
   managed sessions. The normal policy check interval is 500 ms.
   Allow time for bounded shutdown. The worker does not select another
   transport. A new request needs valid settings.

8. Repeat the policy removal with demand at `rate 0`.

   Result: The idle session also closes.

   > **CAUTION:** USE ONLY THE DISPOSABLE GRANT FROM THIS TEST.
   > Restoring the policy can give the operator access again.

9. Restore the test policy and start one new view session.
   Stop `horizon-test-view.socket`.

   Result: The accepted worker stops. No picture remains.
   Check the [stop relation](https://www.freedesktop.org/software/systemd/man/latest/systemd.unit.html#StopPropagatedFrom=)
   if a worker remains active.

### 6.4 MANAGED-04 — Check the audit record

1. Examine the service journal for the test period.

   Result: The journal receives target events from standard error.
   Match the following values to the cases that you ran.

   | Target event | Journal value |
   | --- | --- |
   | Invalid channel | `invalid-channel` |
   | Policy denial | `denied` |
   | Admission | `authorized` |
   | Loss of authorization | `revoked` |
   | End of an admitted session | `closed` or `terminated` |

   Records include the operator UID and requested mode when known.
   A rejected channel need not identify a peer. An authorization
   record alone does not prove that a frame arrived.

2. Check that the journal contains no test keys, typed text or image data.

## 7. Pass criteria

All applicable tasks give the specified results. Ordinary SSH login,
an attended share and a saved portal grant cannot enable managed access.
A simulated seat or lock cannot prove the GNOME indicator or lock behavior.

## 8. Cleanup

> **CAUTION:** REMOVE ONLY THE DISPOSABLE FIXTURE. Other accounts or
> services can lose access if you change their settings.

1. Stop the test viewer.
2. Have the administrator remove the test policy, sockets, service and accounts.
3. Remove the disposable keys and private fixture.

   Result: No managed test process, socket or access remains.

## 9. Record of results

Record the build revision, GNOME version and result of each task.
Distinguish a real desktop from a simulation. Report an untested case
explicitly. Use the [report template](../reports/TEMPLATE.md) if the
run needs a permanent record. Keep account and machine details private.
