---
procedure: network-share
feature: Network share of an away device (Device Sync)
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Network share test procedure

## 1. Purpose

This procedure shows that the hub relays TCP streams through an away device
that shares its local network, and that the hub obeys the rules of
requirement `SYNC-97`.

## 2. Applicability

- Candidate: a Horizon build that has `SYNC-97`.
- Platforms: Linux and macOS.
- This procedure does not test: the SOCKS5 proxy of the home and the
  `horizon home network` commands (`SYNC-98`, not built), a real away device
  on a real local network, or UDP.

## 3. Safety

No step rents compute, deletes data, sends a secret or changes access. The
tests use temporary stores and the loopback address only.

## 4. Equipment and preconditions

- A checkout of the candidate with the Rust toolchain of the repository.
- `cargo-nextest`.
- No Horizon home is necessary. Do not start one for this procedure.

## 5. Setup

1. Go to the root of the checkout.

   Result: `cargo metadata` shows the crates `horizon-sync-protocol` and
   `horizon-hub`.

## 6. Tasks

### 6.1 NETSHARE-01 — Messages and validation

1. Run the protocol tests:

   ```bash
   cargo nextest run -p horizon-sync-protocol -- sync_network_share
   ```

   Result: All tests pass. The tests show that:

   - The six messages go through the codec without a change, and the
     capability is `network-share-v1`.
   - An active offer must have 1 to 8 ranges. Each range must be a private
     range with a prefix of at least `/16` for IPv4 and `/48` for IPv6. The
     decoder refuses public ranges, loopback and `100.64.0.0/10`.
   - The decoder refuses a stream ID of `0`, a port of `0`, a host that is
     not an IP literal or a DNS name, and a data message above 32 KiB.

### 6.2 NETSHARE-02 — Relay of a stream

1. Run the relay test:

   ```bash
   cargo nextest run -p horizon-hub -- sync_network_share_echo_above_window_and_close_from_both_sides
   ```

   Result: The test passes. A scripted away device shares a range. The hub
   opens a stream through it to a local TCP echo server. More bytes than one
   window of 256 KiB go in each direction and come back the same. A close
   from the home and a close from the device each end the stream on the
   other side.

### 6.3 NETSHARE-03 — Refusals and limits

1. Run the refusal tests:

   ```bash
   cargo nextest run -p horizon-hub -- sync_network_share_refuses sync_network_share_enforces
   ```

   Result: All tests pass. The tests show that:

   - The hub refuses an offer from a **View & approve** device and a stream
     message from a device that does not share.
   - The hub refuses a message in the wrong direction.
   - The hub refuses an IP literal outside the offered ranges, and it
     ignores a message for an unknown stream.
   - A device that sends more than its window loses that stream.
   - The 17th stream is refused.
   - A slow local client does not block a second stream.

### 6.4 NETSHARE-04 — End of a share

1. Run the lifecycle tests:

   ```bash
   cargo nextest run -p horizon-hub -- sync_network_share_replacement sync_network_share_control_queue sync_network_share_end_active_share sync_network_share_stream_ids
   ```

   Result: All tests pass. The tests show that:

   - An active offer from a second device replaces the share of the first
     device. The first device gets a close for each stream and then
     `NetworkShareOffer { active: false }`.
   - A stop from the home gives the same two messages to the device.
   - An inactive offer from the device, the close of its session and a
     revoke each end the share and close the local streams. The device gets
     no `NetworkShareOffer` in these three cases.
   - A stream ID is not used again after a new offer on the same session.
     A late message for an earlier stream does not close a new stream.
   - A device that does not read fills the queue of 256 control messages.
     The hub then ends the share and disconnects only that session.

## 7. Pass criteria

- Tasks `6.1` through `6.4` pass with zero failed tests.
- `cargo nextest run -p horizon-sync-protocol -p horizon-hub -p horizon-core -p horizon-ui -- sync`
  passes, so the other sync requirements have no regression.

## 8. Cleanup

1. No cleanup is necessary. The tests delete their temporary stores.

   Result: `git status` shows no new file.
