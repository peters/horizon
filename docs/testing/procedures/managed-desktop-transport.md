---
procedure: managed-desktop-transport
feature: Managed desktop client transport
platforms: [linux, macos]
cost: none
destructive: yes
secrets: disposable operator key in a private test directory
owner: horizon
---

# Managed desktop client transport

## 1. Purpose

Check that the client can use only a local, approved target. Check that
the client rejects a wrong host key, an incorrect grant and a request
for more access than the profile permits.

## 2. Applicability

Use the client library on Linux or macOS and the
[managed desktop worker](managed-desktop.md) on Linux. These tests
cover the private SSH channel. They do not prove that a viewer displays
a panel or that an installed service restarts correctly.

## 3. Safety

> **CAUTION:** USE A PRIVATE TEST HOME AND A DISPOSABLE TARGET.
> The operator can see all windows on the selected monitor.
> Control can change the active application.

Use synthetic data. Use a separate operating system account for each
operator. All processes that run as that account can use its SSH key.
Use a Home only if the administrator trusts all its paired viewers to
see this screen and all its Full devices to control it when allowed.
Review these permissions before each change to pairing or access.
A panel link determines placement. It does not isolate a viewer.

## 4. Equipment and preconditions

- A private, absolute, canonical `HORIZON_HOME` directory. Use mode
  `0700` and the operator account as the owner. Use only directories
  that the operator or the administrator controls.
- `/usr/bin/ssh` with Ed25519 support. The test SSH account must use
  the restricted relay. Do not use a normal login account.
- A test client that can call `AttendedDesktop::start` with
  `DesktopTarget::Managed`. Use a new bridge for each start.
- A synthetic target with an input field, an unlocked local session
  and an administrator who can observe the worker journal.

## 5. Setup

1. Run the tests without a live SSH target.

   ```sh
   cargo nextest run --locked -p horizon-core -- device::attended
   ```

   Result: The tests pass. They do not need an operator key.

   > **CAUTION:** AUTHORIZE ONLY THE DISPOSABLE OPERATOR.
   > A valid profile can start a share without a local screen picker.

2. Prepare the isolated worker as specified in the
   [worker procedure](managed-desktop.md). Allow only the test operator.
   Get the public host key from the administrator by a trusted route.

   > **CAUTION:** PROTECT THE OPERATOR KEY. Do not copy it to a
   > repository, a log or a report.

3. Below `HORIZON_HOME`, create `managed-desktops` and its child
   `lab-1`. Set mode `0700` on both directories. In `lab-1`, create
   these three regular files. Set mode `0600` on each file. The
   operator must own the directories and the files. Do not use links.

   | File | Contents |
   | --- | --- |
   | `target` | One profile, at most 1,024 bytes. Use the format below. |
   | `identity` | One dedicated, non-interactive Ed25519 private key, at most 16,384 bytes. Omit the public key and certificate sidecars. |
   | `known_hosts` | One line, at most 1,024 bytes. Use `horizon-managed-lab-1 ssh-ed25519 <public-key-data>` and a final LF. Omit comments. |

   Use these six lines in `target`. End each line with LF. Replace the
   sample host, port and operator with the isolated test values.

   ```text
   horizon-managed-v1
   host desktop.example
   port 2222
   user support
   access view
   acknowledge all-paired-devices-can-view-and-full-can-control
   ```

   Use a lowercase DNS name or an IPv4 address. Use a decimal port from
   1 to 65535 without leading zeros. Use a non-root account that matches
   `[a-z][a-z0-9_-]{0,31}`. The directory name is the target ID.
   It must match `[a-z0-9][a-z0-9_-]{0,47}`. Use the same ID in
   `known_hosts` after the `horizon-managed-` prefix.

   Result: The client has a view profile. No session starts.

## 6. Tasks

### 6.1 ROUTE-01 — Verify a view request

1. Parse `lab-1` with `ManagedTargetId::parse`. Start a managed
   session with control set to false. Call `set_local_fps(15)`.
   Wait for `connected()` and `latest_frame()`.

   Result: The worker records admission. The frame dimensions agree
   with the test display. A pointer command returns false.

2. Set the local rate to zero with no other watchers. Resume at 15 fps.
   Stop the session and drop its owner.

   Result: Pause clears the frame. Resume supplies a new frame.
   Stop clears the frame, rejects input and closes the SSH child.

### 6.2 ROUTE-02 — Test refusal

1. Request control with the view profile. Repeat with an unknown alias.

   Result: Both requests fail before SSH starts. No new profile appears.

   > **CAUTION:** CHANGE ONLY THE TEST PROFILE. An incorrect pin
   > prevents access until the operator restores the verified value.

2. Replace the test host key with a different disposable public key.
   Start a view session. Restore the verified pin after the test.

   Result: The channel closes before worker admission. There is no
   prompt, key update, fallback or automatic retry.

### 6.3 ROUTE-03 — Verify control

> **CAUTION:** ALLOW CONTROL ONLY ON THE ISOLATED TEST TARGET.
> Input goes to the active application.

1. Set the client profile to `access control`. Keep the target grant
   at view. Request control.

   Result: The target records a denial. No frame or input is available.

   > **CAUTION:** USE ONLY SYNTHETIC INPUT. A control grant gives the
   > operator the desktop user's access.

2. Allow control in the target policy. Start a new control session.
   After the first frame, click the test field and send a short string.

   Result: The test application receives the click and the exact text.
   The worker identifies the correct operator and access.

   > **CAUTION:** REVOKE ONLY THE TEST GRANT. A policy change can
   > terminate all managed sessions on this target.

3. Remove the operator from the target policy while the client is paused.

   Result: The session stops. A new request fails. An edit to the
   client profile alone would affect only a new connection.

## 7. Pass criteria

All applicable results match. The channel accepts only the versioned
reply for the requested mode. The tests
`managed_never_accepts_attended_or_mismatched_grants` and
`managed_grant_starts_only_the_requested_access_after_ready` check this
boundary without a live host.

## 8. Cleanup

> **CAUTION:** REMOVE ONLY TEST DATA. Do not change the regular Home
> or the operator's usual SSH configuration.

1. Stop the test viewers. Remove the disposable profile and keys.
2. Follow the [worker cleanup procedure](managed-desktop.md#8-cleanup).

## 9. Record of results

Record the build, platform, applicable tasks, first frame time and
refusal results. Mark simulations and untested cases. Omit account
details, keys, private paths, network addresses and user data.
