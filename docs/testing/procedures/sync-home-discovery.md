---
procedure: sync-home-discovery
feature: Tailnet home discovery and unauthenticated /sync/probe check (SYNC-48)
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Sync home discovery test procedure

## 1. Purpose

This procedure tests tailnet home discovery in `horizon-core::sync` and the
unauthenticated `GET /sync/probe` responder in `horizon-hub`. It proves that
online tailnet peers with a Sync v2 hub are found off the UI thread with no
secret exposure and no authentication rate-limit penalty.

## 2. Applicability

- Candidate: each build that changes `crates/horizon-hub/src/probe.rs` or
  `crates/horizon-core/src/sync/discover.rs`.
- Platforms: Linux and macOS.
- This procedure does not test: a live external tailnet or candidate windows.

## 3. Equipment and preconditions

- A checkout of the candidate commit.
- The Rust toolchain from the repository Quick Start.

## 4. Setup

1. Go to the root of the candidate checkout.

   Result: `Cargo.toml` lists `crates/horizon-hub` and `crates/horizon-core` in
   `workspace.members`.

## 5. Tasks

### 5.1 `SYNC-DISC-01` — `tailscale status --json` peer parsing and bounds

1. Run the `horizon-core::sync::discover` unit tests.

   ```bash
   cargo test --locked -p horizon-core --lib sync::discover
   ```

   Result: The tests pass. Online peers keep MagicDNS names without a trailing
   dot, personal and workstation peers rank ahead of tagged fleet nodes and
   report `prioritized_count`, offline peers and `self_ips` are skipped,
   `BackendState` values other than `Running` mark the tailnet offline, peer
   counts stop at `1024`, invalid JSON fails cleanly, and cancelled probe calls
   stop immediately.

### 5.2 `SYNC-DISC-02` — Multi-hub `/sync/probe` checks and zero auth penalty

1. Run the hub probe and tailnet discovery integration tests.

   ```bash
   cargo test --locked -p horizon-hub --test auth_and_inputs sync_probe_answers_without_leaking_secrets_or_penalizing_auth_limiter
   cargo test --locked -p horizon-core --test sync discovery::
   ```

   Result: Only the two valid `horizon-hub` listeners appear as
   `DiscoveredHome` entries sorted by `(name, host)`. Dead ports, non-Horizon
   TCP listeners, and mismatched protocol versions are ignored. When a tailnet
   contains both prioritized peers (`prioritized_count`) and tagged fleet
   peers, `SyncHomeDiscovery` streams prioritized results first and then scans
   the remaining peers off the UI thread with immediate cancellation when
   `cancel()` runs or the handle drops. Fifty consecutive `/sync/probe` checks
   leak no `store_id`, `device_id`, catalog names, or tokens, and cause zero
   HTTP `429` blocks during pairing.

## 6. Pass criteria

- `SYNC-DISC-01` and `SYNC-DISC-02` pass with zero compiler warnings.

## 7. Cleanup

1. Do nothing. Each test closes its loopback sockets and deletes its temporary
   directory when it ends.

   Result: No test process or temporary directory remains.

## 8. Record of results

Put the results in the pull request. Keep private evidence out of the
repository.
