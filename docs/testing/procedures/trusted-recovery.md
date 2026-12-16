---
procedure: trusted-recovery
feature: Recover active away pairings with one trusted computer
platforms: [linux, macos]
cost: none
destructive: yes
secrets: none
owner: peters
---

# Recover active away pairings

## 1. Purpose

Check that one approval can replace a group of active pairings. Check each
home separately. An offline home keeps its old pairing until it accepts the
replacement.

## 2. Applicability

Use this procedure for the recovery commands and the hub upgrade on Linux
and macOS. The desktop signs approvals. Its **Pair & Connect** workflow
does not restore the list for an away device.

## 3. Safety

> **CAUTION:** USE ONLY TEST HOMES. A replacement closes all connections of
> the old pairing. It does not cancel input that has reached a node.

## 4. Equipment and preconditions

Use a private terminal on a trusted computer. Use a separate private
`HORIZON_HOME` on each test system. Use a test away device that supports
the [wire format](#wire-format), or use the integration tests below.
Keep both computers on the same private network. Check their clocks.

## 5. Setup

1. Run `cargo nextest run --locked -p horizon-hub -p horizon-ui -- sync_recovery`.
   The tests start seven homes. They exercise both roles, another away
   device, a publisher and a restart.
2. Run `horizon recovery approve` on a computer that has no signing key.
   The command fails. It does not create a key.
3. For manual checks, start a test home as in
   [SETUP-07](device-sync-setup.md). Pair two test away devices. Check
   that both can connect.

## 6. Tasks

### 6.1 TRUST-01 — Set up the trusted computer

> **CAUTION:** KEEP THE QR CODE PRIVATE. Confirm only a computer that the
> owner controls. Anyone with access to that account can use its key.

1. Run `horizon recovery setup` in the private terminal.
2. Read the QR code on the paired away device. Compare the fingerprints.
   Check the list of homes. Confirm the list once.
3. Repeat with the same key. Check that the home returns the same
   recovery handle. Repeat with a different key. The home must refuse it.
4. Save the list, the public key and each recovery handle for the
   replacement. Keep the signing key on the trusted computer.

### 6.2 TRUST-02 — Replace the pairings

> **CAUTION:** ENTER ONLY THE REFERENCE ON YOUR OWN REPLACEMENT DEVICE.
> An approval for another person's reference can give that person access.

1. Keep one home offline. Make one request on the replacement device.
2. Run `horizon recovery approve` in the same private terminal. Enter
   the reference. Check the home count. Enter `APPROVE`.
3. Read the QR code on the replacement device. Check each result.
   Each available home closes the old connection. It refuses the old
   credential. A second paired device still connects. The hub cancels
   input in the old queue. Other queues do not change.
4. Connect with the new credential. Check the role and the initial
   input sequence. With **Full access**, send a test line to a terminal.
   Check the reply, SGR colors, Unicode characters and box drawing.

### 6.3 TRUST-03 — Retry and revoke

1. Discard one reply. Restart the test home. Check the new credential
   with `horizon-check-v1`. The home confirms the same pairing.
2. Start the offline home. Retry the pending request. If the approval
   expired, sign the same reference again. Check that other homes keep
   their new pairings.
3. Repeat an old approval. Change one entry. Use an expired approval.
   The home must refuse each attempt.

> **CAUTION:** CHECK THE TEST DEVICE ID BEFORE YOU REVOKE IT. This step
> removes its access.

4. Run `horizon home revoke <device>` for the replacement. Check that
   a new approval cannot restore that pairing.

## 7. Pass criteria

All focused tests pass. Each home changes its pairing only after a valid
approval. A restart preserves the result. A failed request grants no
access. Both commands show a readable code in the private terminal.

## 8. Cleanup

> **CAUTION:** STOP ONLY THE TEST HOMES. Check the private state path
> before you remove a test key.

Run `horizon home stop` for each test home. Verify that the user services
stop. Remove the test state. Keep QR codes and credentials out of reports.

## Wire format

Use an isolated WebSocket upgrade to the saved address on `/sync`. Send one `Authorization: Bearer` value and one `X-Horizon-Recovery` value. Never follow a redirect. Close this socket after the upgrade. Send no terminal frames on it.

All strings below use ASCII. All hex is lowercase. Use SHA-256 and Ed25519. Time is decimal Unix seconds without leading zeros. A signed value ends in a colon and the 128 hex digits of the signature of the exact preceding text, without that last colon. Accept only `now < expiry <= now + 600`. The computer sets the expiry 570 seconds ahead so a small clock difference still fits the limit.

- The setup QR and enrollment header have the form `horizon-trust-v1:<publicKey>:<expiry>:<signature>`. The public key has 64 hex digits. Use the original bearer.
- A handle is the first 32 hex digits of the digest of `horizon-handle-v1:<token>`. Generate each new token from 32 random bytes, as 64 hex digits. The replacement device ID is `recovered-<newHandle>`.
- A leaf is the 64 hex digits of the digest of `horizon-replace-v1:<oldHandle>:<tokenHash>`. The token hash is the 64 hex digits of the digest of the new token. Concatenate the distinct leaves in the request order with no separator. The reference is the first 32 hex digits of the digest of `horizon-batch-v1:<leaves>`. Copy `<count>-<reference>` to the computer. The count is one digit from 1 through 8.
- The approval QR has the form `horizon-approve-v1:<count>:<reference>:<expiry>:<signature>`. For each home, use the staged new bearer and append `:<oldHandle>:<leaves>` to the QR data in the header. Each home checks its own leaf against that list. A retry can check the new bearer with the header `horizon-check-v1` without a change.
- Require HTTP 101 and the exact `X-Horizon-Recovery` reply `horizon-trusted-v1:<handle>:<publicKey>`, the expected `X-Horizon-Device-Id` and a valid `X-Horizon-Device-Role`. For enrollment, use the current ID and handle. For recovery and its check, use the replacement ID and handle. A normal upgrade from an older home has no receipt.

The fingerprint is the first 12 hex digits of the digest of the 32 public
key bytes, in three groups of four. Keep recovery records separate from
the signing key and from bearer tokens. The handle and the public key
alone confer no authority. See [the trust boundary](../../review/trust-boundaries/sync-hub.md).
