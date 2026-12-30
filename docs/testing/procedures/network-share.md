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
that shares its local network (`SYNC-97`), and that the home loopback SOCKS5
proxy and `horizon home network` commands obey requirement `SYNC-98`.

## 2. Applicability

- Candidate: a Horizon build that has `SYNC-97` and `SYNC-98`.
- Platforms: Linux and macOS.
- Automated tasks `NETSHARE-01` through `NETSHARE-07` run without a real away
  device. Task `NETSHARE-08` is a manual task that needs a real away device
  that can share its network.
- This procedure does not test UDP.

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

1. Run the relay tests:

   ```bash
   cargo nextest run -p horizon-hub -- sync_network_share_echo_above_window_and_close_from_both_sides sync_network_share_half_close_drains_and_receives_reply
   ```

   Result: All tests pass. A scripted away device shares a range. The hub
   opens a stream through it to a local TCP echo server. More bytes than one
   window of 256 KiB go in each direction and come back the same. A close
   from the home and a close from the device each end the stream on the
   other side. A local write shutdown (`shutdown_write`) drains buffered
   outbound bytes without sending `NetworkStreamClose`, keeps the stream open
   for device-to-home data until device close yields EOF, and a full close
   after a write shutdown sends `NetworkStreamClose`.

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

### 6.5 NETSHARE-05 — SOCKS5 protocol parsing and reply mapping

1. Run the proxy unit tests:

   ```bash
   cargo nextest run -p horizon-core -- sync_network_proxy_parses sync_network_proxy_maps
   ```

   Result: All tests pass. The tests show that:

   - The greeting parser accepts method `0x00` (no authentication) and refuses
     requests without method `0x00` or with a wrong SOCKS version.
   - The request parser accepts `CONNECT` for IPv4, IPv6, and domain names,
     refuses `BIND` and `UDP ASSOCIATE` with reply `0x07`, refuses unknown
     address types with `0x08`, and refuses malformed reserved or domain bytes
     with `0x01`.
   - Each `NetworkStreamOpenError` and `NetworkStreamOutcome` maps to its exact
     SOCKS5 reply code (`0x02` for no share or scope refusal, `0x04` for
     unreachable, `0x06` for timeout, `0x01` for limit or other failure).

### 6.6 NETSHARE-06 — Home SOCKS5 proxy relay, refusals, limits, and startup

1. Run the proxy integration tests:

   ```bash
   cargo nextest run -p horizon-core --test sync -E 'test(network_proxy::)'
   ```

   Result: All tests pass. The tests show that:

   - `sync.network_proxy_port` defaults to `8789` and round-trips `0` and
     custom ports.
   - Port `0` disables the proxy. A busy port logs a warning, reports the bind
     failure, and does not stop the home from starting.
   - `CONNECT` by IPv4 and by domain name echoes bytes in both directions.
   - `CONNECT` returns `0x02` with no active share and outside the offered
     ranges, `0x04` on unreachable, and `0x06` on timeout.
   - `BIND` and `UDP ASSOCIATE` return `0x07`.
   - The 17th concurrent connection is refused at once while 16 streams are
     open.
   - A client that writes its request and immediately half-closes its write
     direction still delivers the full request and receives the full response
     before EOF.
   - A locally half-closed stream whose remote peer never answers closes after
     the half-close idle timeout (`120 s` in production, shortened in the test)
     and frees its slot.

### 6.7 NETSHARE-07 — `horizon home network` commands and IPC

1. Run the CLI and IPC tests:

   ```bash
   cargo nextest run -p horizon-ui -- sync_network_cli
   ```

   Result: All tests pass. The tests show that:

   - `horizon home network` and `horizon home network stop` parse cleanly and
     reject unexpected arguments.
   - Output formatting shows active share details (device, network, ranges,
     open streams, bytes in each direction, proxy address, and examples),
     inactive state, disabled proxy, and bind-failed proxy.
   - The control socket serves `network_status` and `network_stop` and reports
     when no share is active.

### 6.8 NETSHARE-08 — Live check with a real away device (manual)

This manual task needs a real away device that can share its network, paired
with the home with **Full access**.

> **CAUTION:** SHARE ONLY A LOCAL NETWORK THAT YOU HAVE PERMISSION TO USE.
> Each local OS user and each local process of the home computer can use the
> proxy while a share is active; on a computer with more than one user, set
> `sync.network_proxy_port` to `0` or stop the share (`horizon home network stop`)
> if that is not acceptable; a restriction to the home user is a follow-up
> candidate.

1. Start the home (`horizon home`) and pair an away device that can share its
   network.

   Result: `horizon home network` shows `Network share: inactive` and
   `Proxy         socks5h://127.0.0.1:8789`.

2. On the away device, start sharing its local private network (for example
   `192.168.10.0/24`).

   Result: `horizon home network` shows `Network share: active`, the device
   label, the network label, the offered ranges, `Open streams`, `Traffic`, and
   the proxy address.

3. From a shell on the home, connect to a TCP service on the shared network
   through the loopback proxy:

   ```bash
   curl --socks5-hostname 127.0.0.1:8789 http://192.168.10.20/
   ```

   Result: The command receives the reply from the remote service.
   `horizon home network` shows non-zero bytes sent and received.

4. Stop the share from the home:

   ```bash
   horizon home network stop
   ```

   Result: The command prints `Stopped the active network share.` A second
   `horizon home network stop` prints `No network share is active.`, and the
   same `curl` command fails because the proxy replies `0x02`.

### 6.9 NETSHARE-09 — Agent discovery of the shared network (manual)

This manual task checks the `horizon-sync` skill. It needs a home and an away
device that can share its network.

1. With the share off, ask an agent that uses the `horizon-sync` skill which
   devices are on your local network.

   Result: The agent first runs `horizon home network`. It sees
   `Network share: inactive`, does not probe a LAN of the home or another
   computer, and asks you to open the Horizon app on the away device, go to
   **Home → Local network**, switch on **Share this network**, and keep the app
   open. After you do this and answer, the agent runs `horizon home network`
   again before it connects.

2. With the share on, ask the agent to find devices on the shared network.

   Result: The agent uses the ranges and the proxy address printed by
   `horizon home network`. It opens TCP connections through the SOCKS5 proxy in
   batches of at most 16 streams, closes each socket after the probe, and does
   not use ICMP echo or UDP. It reports the addresses, ports and names that
   answered and does not treat a missing common port as proof that a device is
   absent.

3. Run `python3 -B scripts/check-horizon-mcp-skills.py`.

   Result: Both bundled skill copies have the same files, references, and
   embedded assets.

## 7. Pass criteria

- Tasks `6.1` through `6.7` pass with zero failed tests.
- Task `6.8` passes when a real away device that can share its network is
  available.
- Task `6.9` passes with the bundled `horizon-sync` skill and an away device
  that can share its network.
- `cargo nextest run -p horizon-sync-protocol -p horizon-hub -p horizon-core -p horizon-ui -- sync`
  passes, so the other sync requirements have no regression.

## 8. Cleanup

1. No cleanup is necessary. The tests delete their temporary stores.

   Result: `git status` shows no new file.
