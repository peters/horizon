---
procedure: sync-protocol-v2
feature: Sync protocol v2 wire schema and mirror reducers
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Sync protocol v2 test procedure

## 1. Purpose

This procedure tests the `horizon-sync-protocol` crate. It checks pure-Rust
protobuf compilation, frame size guards, SGR sanitization, forward-compatible
decoding, role and prompt checks, and mirror convergence under packet loss,
duplication, reorder, scrollback overflow, and epoch resets.

## 2. Applicability

- Candidate: each build that changes `crates/horizon-sync-protocol`.
- Platforms: Linux and macOS, with no external `protoc` executable required.
- This procedure does not test: network sockets, SQLite hub storage, or
  candidate windows.

## 3. Equipment and preconditions

- A checkout of the candidate commit.
- The Rust toolchain from the repository Quick Start.

## 4. Setup

1. Go to the root of the candidate checkout.

   Result: `Cargo.toml` lists `crates/horizon-sync-protocol` in `workspace.members`.

## 5. Tasks

### 5.1 SYNC-PROTO-UNIT — Wire bounds, sanitization, and convergence

1. Run the `horizon-sync-protocol` integration and documentation test suites.

   ```bash
   cargo test --locked -p horizon-sync-protocol
   cargo test --locked -p horizon-sync-protocol --doc
   ```

   Result: `randomized_loss_duplication_reorder_overflow_and_epoch_resets_converge`,
   `forward_compatibility_preserves_summary_with_unknown_fields_and_enums`,
   `sanitization_bounds_roles_and_outbox_hold`,
   `paged_scrollback_and_u64_max_wire_boundaries_never_panic`,
   `browser_watch_demand_and_frame_roundtrip_and_clamping`,
   `browser_frame_jpeg_webp_dirty_rect_and_ack_roundtrip`,
   `browser_frame_bounds_magic_and_dirty_rect_are_enforced`,
   `browser_action_url_coordinates_ttl_and_role_enforcement`,
   `browser_action_rejects_invalid_and_accepts_valid_variants`,
   `browser_panel_meta_and_backward_compat_with_older_peers`,
<<<<<<< HEAD
   `panel_summary_owner_fields_roundtrip_and_normalize_empty_timestamp`,
   `panel_summary_owner_fields_reject_invalid_self_and_decode_legacy`,
   `device_watch_clamping_and_target_limits`,
   `device_watch_demand_aggregation_roundtrip`,
   `device_frame_and_ack_roundtrip_and_bounds`,
   `device_action_ttl_and_role_enforcement`,
   `device_action_rejects_invalid_and_accepts_valid_variants`,
   `device_panel_meta_and_backward_compat_with_older_peers`, and the crate
   documentation test pass with zero warnings.

## 6. Pass criteria

- SYNC-PROTO-UNIT passes on each platform in the candidate run.

## 7. Cleanup

1. Do nothing. The tests run in memory and create no persistent files.

   Result: No test process stays alive.

## 8. Record of results

Put the results in the pull request. CI runs this task on Linux and macOS.
