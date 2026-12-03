---
procedure: sync-homes-settings
feature: Saved homes list, sync mode, per-home token files, and separate-hub compatibility
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Sync homes and settings test procedure

## 1. Purpose

This procedure proves that `SyncConfig` stores up to 32 homes and isolates each
home credential in a `0600` file. It also proves that a setup with a separate
hub stays valid after the update. This procedure covers requirements `SYNC-40`,
`SYNC-49`, and `SYNC-53`.

## 2. Applicability

- Candidate: a source build that includes
  `crates/horizon-core/src/config/sync/homes.rs` and
  `crates/horizon-core/src/config/sync/tokens.rs`.
- Platforms: Linux and macOS.
- This procedure does not test: the **Device Sync** popover, tailnet peer
  discovery, and live mirror panels.

## 3. Safety

> **CAUTION:** USE A PRIVATE HOME ONLY. If a test writes into `~/.horizon`, it
> changes the saved settings or credentials of the operator.

## 4. Equipment and preconditions

- Rust toolchain version 1.95 or newer.
- Clean checkout of the candidate repository.
- Write access to the host temporary directory (each Rust test makes its own
  private home with `tempfile::tempdir`).

## 5. Setup

1. Change to the root directory of the candidate checkout.

   ```bash
   cd /path/to/horizon
   ```

   Result: `Cargo.toml` is in the current directory.

## 6. Tasks

### 6.1 HOMES-01 — Home endpoint normalization

1. Run the home endpoint normalization unit test.

   ```bash
   cargo test -p horizon-core normalize_home_ws_url_accepts_hosts_ipv6_and_ws_schemes_and_rejects_hostile_inputs -- --nocapture
   ```

   Result: The test passes. Bare host names, IPv4 endpoints, `[<ipv6>]`
   endpoints, `ws://` URLs, and `wss://` URLs normalize to `/sync` URLs.
   Unbracketed IPv6 addresses, credentials, fragments, queries, and control
   characters fail.

### 6.2 HOMES-02 — Saved homes list, active switch, and fallback removal

1. Run the saved homes list unit tests.

   ```bash
   cargo test -p horizon-core saved_homes_ -- --nocapture
   ```

   Result: The test passes. `SyncConfig` deduplicates entries by ID and URL and
   refuses home 33 past `MAX_SAVED_HOMES` (`32`). A home switch changes
   `fingerprint()`, active removal selects the newest home, and last removal
   sets `SyncMode::Off`.

### 6.3 HOMES-03 — Per-home `0600` credential files and path safety

1. Run the per-home credential storage unit test.

   ```bash
   cargo test -p horizon-core per_home_token_files_enforce_0600_isolate_homes_and_reject_traversal_or_symlinks -- --nocapture
   ```

   Result: The test passes. Each home writes `sync-home-token-<home_id>` with
   mode `0600`, and single-home removal keeps other files intact. Symlinks,
   widened file modes, and path-traversal IDs fail with an error.

### 6.4 HOMES-04 — Separate-hub upgrade continuity and idle default

1. Run the separate-hub YAML and SQLite store upgrade tests.

   ```bash
   cargo test -p horizon-core legacy_separate_hub_ -- --nocapture
   ```

   Result: The test passes. Default `Config` keeps `is_configured() == false`
   (`SYNC-40`). Legacy YAML and `settings.sqlite` rows keep `SyncMode::Off`,
   `is_advanced_hub_configured() == true`, and the configured `hub_url`
   (`SYNC-53`).

2. Run the popover route input unit test.

   ```bash
   cargo test -p horizon-ui app_popover_route_input_reflects_guided_setup_mode_homes_and_legacy_hub -- --nocapture
   ```

   Result: Default `guided_setup: true` routes fresh installs to `ChooseRole`,
   routes existing separate-hub configs (`hub_url` set) to `Advanced`, and
   routes `SyncMode::Home` and saved homes to `Home` and `ConnectedAway`.
   Explicit `guided_setup: false` forces `SyncPopoverRoute::Advanced`.

## 7. Pass criteria

- Tasks `HOMES-01` through `HOMES-04` pass with exit code `0`.
- Default `SyncConfig` reports `guided_setup == true`, `is_configured() == false`,
  and an empty `effective_hub_url()`.
- Per-home file operations reject invalid `home_id` values and keep legacy
  credential files unchanged.
- Separate-hub configurations in YAML and `settings.sqlite` stay active without
  manual edits.

## 8. Cleanup

1. Make sure `git status` shows no leftover test files in the checkout.

   ```bash
   git status --short
   ```

   Result: No untracked test state files exist in the repository.

## 9. Record of results

Put the test results in the pull request body. If a formal qualification record
is necessary, write a report in `docs/testing/reports/` from
[the report template](../reports/TEMPLATE.md). Keep private evidence out of the
repository.
