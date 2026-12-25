# Sync v2 Subscriber, SQLite Cache & Mirror Terminals (`horizon-core::sync`) Test Procedure

Validates the off-UI-thread Sync v2 subscriber, single-use pairing code
redemption, visibility-scoped `SetSubscription` streaming, PTY-less mirror
terminals (`Terminal::spawn_synced_mirror`), private per-row SQLite cache,
durable `InputOutbox` TTL expiry and deduplicated replay, on-demand dead-node
scrollback paging, and `store_id` rollover resets across two live publisher nodes
and an in-process `horizon-hub`.

## Automated Verification

```bash
cargo fmt --all -- --check
./scripts/check-maintainability.sh
RUSTFLAGS="-D warnings" cargo nextest run --locked -p horizon-core --test sync -E 'test(subscriber_e2e::) | test(publisher_pty::) | test(browser::) | test(device::)'
HORIZON_CI_SHARD=libs bash scripts/ci-cargo-test-shard.sh
cargo clippy --locked --all-targets --features trace-profiling -- -D warnings
cargo clippy --locked --workspace --lib --bins --examples -- -D warnings -D clippy::unwrap_used -D clippy::expect_used
cargo clippy --locked -p horizon-core --all-targets -- -W clippy::pedantic
```

## Scenarios Covered

1. **Pairing-code redemption, multi-node board, and visibility-scoped mirrors (`sync::subscriber_e2e`):**
   Starts two live `SyncPublisher` nodes (`node-a`, `node-b`) backed by real
   `/bin/sh` PTYs against an in-process `horizon-hub` behind `FaultProxy`, redeems
   a single-use pairing code over HTTP 101 into a persistent bearer token, verifies
   `sub-cache.sqlite` is created with `0600` permissions, verifies subscribing only
   to `node-a/pa-1` (`initial_catchup_lines = 10`) converges `term_a` while keeping
   hidden `node-b/pb-1` unstreamed until added to `visible_panels`, and verifies
   scrolled-up `display_offset` stays pinned during live appends.
2. **Offline durable `InputOutbox`, TTL expiry, mirror input sink, and single execution:**
   Severs the subscriber WebSocket via `FaultProxy`, verifies `board_summary()`
   marks all nodes offline, enqueues a short-TTL `RawBytes` input (`80` ms) that
   transitions to `InputOutcome::Expired` locally without ever executing on reconnect,
   and enqueues `Terminal::write_input` mirror bytes plus stale and valid
   `PromptAction` inputs (`30_000` ms TTL) that replay on reconnect with identical
   `(device_id, input_seq)` values, returning `PromptStale` for the stale prompt
   and executing valid `RawBytes` and `PromptAction` commands once on `node-a`'s PTY.
3. **Node death isolation, offline SQLite cold-start hydration, dead-node paging, and `store_id` rollover:**
   Stops `node-a` while `node-b` stays online (`node-a.online == false`,
   `node-b.online == true`), writes offline mirror input on `term_b` immediately
   before `sub1.shutdown`, starts a fresh `SyncSubscriber` from the existing
   SQLite cache while the hub is unreachable so cached board, mirror terminal
   state, and durable pending outbox records render immediately offline with
   `online == false`, reconnects to verify `SHUTDOWN-DURABLE-OK` executes on
   `node-b` and pages `node-a`'s older scrollback (`0..base_before`) into both
   `PanelMirrorState` and `term_a2` via `request_scrollback_page`, verifies
   offline mirror input saturation (`65` inputs -> `last_input_error` reports
   `sync input outbox is full`) and `DeviceRole::ViewAndApprove` mirror rejection,
   and connects against a second hub with a new `store_id` to verify stale cached
   mirrors, outbox records, and attached `SyncMirrorHandle`s clear atomically.
4. **Synced VNC device mirrors, header-checked decode, and read-only default (`sync_device`):**
   Verifies `CAPABILITY_DEVICE_FRAMES_V1` negotiation, RAM-only `DeviceFrame`
   decoding into `DeviceFrameSlot` with zero SQLite growth on hub and
   subscriber caches, pre-allocation rejection of corrupt, oversized, and
   geometry-mismatched JPEGs, safe read-only default on `SyncDeviceMirrorHandle`,
   and `DeviceRole::Full` vs `ViewAndApprove` and home `view_only` action gating.

## Check a mirror write receipt

Run `cargo nextest run --locked -p horizon-core -- sync::subscriber::input_receipt`.
A paste that spans two chunks stays pending until both delivery outcomes arrive.
The Enter key has its own receipt. Ordinary terminal typing in between uses the
direct path and cannot complete either receipt. Equal inputs have independent
outcomes. A failed chunk, a gap in history, an expired wait or a store change
cannot produce a successful receipt. A full outbox refuses the entire write.
The [connection cut](#recover-input-results-after-a-connection-cut) checks recovery.

## Recover input results after a connection cut

These checks use temporary databases, a loopback hub, and a real home PTY.
They cover result recovery for the input path in `RIG-08` (SYNC-21 through SYNC-24).

1. Run the connection-cut test.

   ```sh
   cargo test --locked -p horizon-core --test sync subscriber_e2e::input_status::sync_recovers_64_lost_results_and_accepts_write_65
   ```

   Result: The hub acknowledges 64 separate mirror writes before the publisher starts.
   The test holds the first result on the socket. The home PTY receives all 64 bytes.
   The away device keeps all 64 slots past the input TTL. The test cuts the connection.
   On reconnect, the away device recovers all 64 results and accepts write 65.
   The first receipt is pending after the acknowledgement and reports delivery
   after recovery. The full outbox refuses the extra write before the cut.
   The home PTY receives exactly 65 bytes.

2. Run the same-store history test.

   ```sh
   cargo test --locked -p horizon-core --test sync subscriber_e2e::input_status::sync_same_store_reconciles_legacy_results
   ```

   Result: The away device recovers a retained failure and its original detail.
   It releases a pruned sequence with an unknown outcome.
   A pending sequence and a missing sequence inside the retention window keep their slots.

3. Run the hub receipt tests.

   ```sh
   cargo test --locked -p horizon-hub --lib session::input_status::tests
   ```

   Result: Results wait for space in the control queue. A matching reply confirms only the sequences in its batch.
   The hub clears legacy delivery flags once on upgrade.
   Results without a receipt go before the confirmed results.

4. Run the test of the order after a reconnect for SYNC-200.

   ```sh
   cargo test --locked -p horizon-hub --test input_results
   cargo test --locked -p horizon-hub --lib outbound::tests::results
   ```

   Result: The first command runs two tests, and the second command runs one test.
   The hub has 200 confirmed results and one result without a receipt.
   The new connection gets the one result first and then the confirmed results in batches of 64.
   A new result goes out before the next batch of confirmed results.
   Each result arrives with its own outcome and detail, also after two cuts and with a full control queue.

5. Run the separate-hub compatibility test for SYNC-53.

   ```sh
   cargo test --locked -p horizon-core --test sync subscriber_e2e::input_status::sync_old_hub_watermark
   ```

   Result: An earlier hub can send the receipt watermark and use the normal heartbeat.
   The acknowledged input keeps its slot. The away device sends no query or input replay.
