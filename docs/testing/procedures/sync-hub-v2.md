---
procedure: sync-hub-v2
feature: Multi-node Sync v2 persistence and routing hub
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Sync hub v2 test procedure

## 1. Purpose

This procedure tests the `horizon-hub` crate, tailnet home discovery, and the
shared short pairing code and pairing link contract. It checks multi-node
ownership isolation, SHA-256 device token and 40-bit `XXXX-XXXX` short pairing
code verification, 20-attempt pairing code cancellation, unauthenticated
`/sync/probe` discovery with zero rate-limit or pairing-attempt penalty,
`horizon://pair` link checks, half-open silence timeouts, offline SQLite reads,
`PanelSyncCursor` catch-up, 1-slot screen coalescing, and durable `ClientInput`
deduplication and TTL expiry across a fault-injecting loopback TCP proxy. It
also checks `X-Horizon-Device-Role` HTTP `101` headers, subscriber
granted-role adoption, and that urgent messages go before bulk data on a slow
link.

## 2. Applicability

- Candidate: each build that changes `crates/horizon-sync-protocol`,
  `crates/horizon-hub`, or `crates/horizon-core/src/sync`.
- Platforms: Linux and macOS.
- This procedure does not test: external TLS reverse proxies, PTY execution, or
  candidate windows.

## 3. Equipment and preconditions

- A checkout of the candidate commit.
- The Rust toolchain from the repository Quick Start.

## 4. Setup

1. Go to the root of the candidate checkout.

   Result: `Cargo.toml` lists `crates/horizon-hub` in `workspace.members`.

## 5. Tasks

### 5.1 SYNC-HUB-PROXY — Fault-injecting proxy, persistence, and role checks

1. Run the `horizon-hub` integration and documentation test suites.

   ```bash
   cargo test --locked -p horizon-hub
   cargo test --locked -p horizon-hub --doc
   cargo test --locked -p horizon-core --test sync discovery::
   ```

   Result: `half_open_node_times_out_while_sibling_and_offline_reads_survive`,
   `cross_node_isolation_and_stalled_subscriber_catch_up_converge`,
   `pairing_code_redemption_hashing_rate_limit_and_live_revocation`,
   `sync_probe_answers_without_leaking_secrets_or_penalizing_auth_limiter`,
   `durable_input_dedup_role_enforcement_and_ttl_expiry_under_outage`,
   `browser_demand_aggregation_zero_sqlite_growth_and_owner_isolation`,
   `fault_proxy_1_in_flight_coalescing_blackout_recovery_and_role_enforcement`,
   `browser_frame_cache_enforces_lru_cap_and_monotonic_revisions`,
   `device_demand_aggregation_zero_sqlite_growth_and_owner_isolation`,
   `fault_proxy_1_in_flight_coalescing_and_blackout_recovery`,
   `device_action_role_enforcement_ttl_and_expiry`,
   `takeover_reconnect_resets_device_frame_revisions`,
   `terminal_traffic_has_priority_over_device_frame_bursts`,
   `device_frame_cache_enforces_lru_cap_and_monotonic_revisions`,
   `device_slot_in_flight_recovers_after_timeout`,
   `probe_home_endpoint_distinguishes_valid_hubs_dead_ports_and_never_triggers_rate_limiter`,
   `probe_peers_and_worker_handle_discover_and_sort_tailnet_homes_off_ui_thread`,
   and the crate documentation test pass with zero warnings.

### 5.2 SYNC-SHORT-PAIRING — Short pairing codes, 20-attempt cancellation, and pairing links

1. Run the short pairing code and pairing link unit and integration tests.

   ```bash
   cargo test --locked -p horizon-sync-protocol
   cargo test --locked -p horizon-hub --test short_pairing_codes
   cargo test --locked -p horizon-core --lib sync::pairing_link
   cargo test --locked -p horizon-core --test sync subscriber_e2e::short_pairing_code_and_pairing_link_redeem_via_subscriber
   ```

   Result: 40-bit `XXXX-XXXX` short-code roundtrips, lowercase and hyphenless
   redemption, single-use rules, 10-minute default expiry, legacy SQLite
   migration, 20-attempt active-code cancellation, and `horizon://pair` link
   checks with bracketed IPv6 and hostile URL refusal pass.

### 5.3 SYNC-ROLE-HEADER — Granted role header on HTTP 101 and subscriber adoption

1. Run the hub role-header tests and the subscriber role-adoption tests.

   ```bash
   cargo test --locked -p horizon-hub --test short_pairing_codes http_101_upgrade_sets_device_role_header_for_pairing_and_bearer_auth
   cargo test --locked -p horizon-core --test sync subscriber_e2e::adopt_granted_role_adopts_hub_role_before_hello_and_explicit_mode_keeps_strict_role
   ```

   Result: Each accepted HTTP `101` upgrade sets `X-Horizon-Device-Role` to
   `full` or `view_and_approve` for pairing codes and bearer tokens. When
   `adopt_granted_role` is `true`, `SyncSubscriber` adopts the granted role
   before `Hello` and reports it from `role()` and `granted_role()`. Under
   `ViewAndApprove`, `SyncSubscriber` refuses raw terminal bytes and delivers
   prompt actions. When `adopt_granted_role` is `false`, `SyncSubscriber` keeps
   the configured explicit role.

### 5.4 SYNC-HUB-BOARD: One waiting board for each session

1. Run the tests for the delivery of the board.

   ```bash
   cargo test --locked -p horizon-hub --test fault_proxy board_delivery:: -- --nocapture
   cargo test --locked -p horizon-hub --lib a_newer_board_takes_the_place_of_the_one_that_waits
   ```

   Result: The first command prints `boards after 50 publishes: 1` and the
   number of bytes. `a_blocked_client_gets_only_the_newest_board`,
   `a_client_that_connects_gets_the_board_alone` and
   `a_newer_board_takes_the_place_of_the_one_that_waits` pass.

### 5.5 SYNC-HUB-CHUNKS: Small chunks of a conversation document

1. Run the tests for the size and for the order of the chunks.

   ```bash
   cargo nextest run --locked -p horizon-sync-protocol --test conversation_v1
   cargo nextest run --locked -p horizon-hub -E 'test(conversation::outbound::)'
   ```

   Result: All tests pass on Linux and macOS.

### 5.6 SYNC-HUB-CATCH-UP: A long history on a very slow link

1. Run the tests for the batches and for the position of a client.

   ```bash
   cargo nextest run --locked -p horizon-hub -E 'test(session::outbound::) + test(queue::)'
   ```

   Result: All tests pass on Linux and macOS.

2. Run the test with a long history.

   ```bash
   cargo test --locked -p horizon-hub --test fault_proxy a_long_history -- --nocapture
   ```

   Result: The test passes on Linux and macOS. It prints the size of the largest
   message. The size is less than 56,250 bytes, which is three quarters of the data
   that a link of 24 kbit/s brings in 25 seconds.

3. Run the tests for a terminal that starts a new epoch with a long history.

   ```bash
   cargo test --locked -p horizon-hub --test fault_proxy new_epoch
   ```

   Result: The three tests pass on Linux and macOS. A client that answers after 0 ms
   or 50 ms gets only the last 256 lines. A client that answers after 200 ms gets no
   line two times.

### 5.7 SYNC-HUB-ORDER: Urgent messages before bulk data

1. Run the tests for the order in one step and in each lane.

   ```bash
   cargo nextest run --locked -p horizon-hub -E 'test(session::outbound::) + test(conversation::outbound::) + test(queue::) + test(frame_relay::) + test(network_share::) + test(repo_clone::outbound::)'
   ```

   Result: All tests pass on Linux and macOS.

2. On Linux, run the tests with a slow link.

   ```bash
   cargo test --locked -p horizon-hub --test fault_proxy urgent_first:: -- --nocapture --test-threads 1
   ```

   Result: The three tests pass. They print the longest wait at 200, 500 and
   3000 kbit/s and the number of document bytes that came before the answer. The
   number is less than 196,608.

## 6. Pass criteria

- SYNC-HUB-PROXY, SYNC-SHORT-PAIRING, SYNC-ROLE-HEADER, SYNC-HUB-BOARD,
  SYNC-HUB-CHUNKS, SYNC-HUB-CATCH-UP, and SYNC-HUB-ORDER pass on each platform in
  the candidate run.

## 7. Cleanup

1. Do nothing. Temporary SQLite files and loopback listeners close when each
   test finishes.

   Result: No test process or temporary folder stays alive.

## 8. Record of results

Put the results in the pull request. CI runs this task in the `libs` shard on
Linux and macOS.
