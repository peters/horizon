# Test Procedure: Sync Protocol, Hub, and Core Board Actions and Machine Catalog

## Purpose

Verify `MachineSummary` catalog storage and `BoardAction` request and status
routing across `horizon-sync-protocol`, `horizon-hub`, and `horizon-core`
before away-device UI controls use them.

## Prerequisites

- Build and test toolchain for the workspace (`cargo`).
- Candidate checkout at the commit under test.

## Procedure

1. Run the protocol round-trip and validation tests for `MachineSummary` and
   `BoardAction`.

   ```bash
   cargo test -p horizon-sync-protocol --test board_actions_v2
   ```

   Result: All tests pass. Sanitization bounds machine labels, rejects invalid
   target identifiers, and preserves all `BoardAction` variants.

2. Run the hub storage, role enforcement, and routing tests for machines and
   board actions.

   ```bash
   cargo test -p horizon-hub --test board_actions
   ```

   Result: All tests pass. The hub stores non-secret `MachineSummary` records
   with no SSH host or credential fields, rejects `BoardAction` frames from a
   `ViewAndApprove` device with `RoleDenied`, and routes `Full`-role
   `BoardAction` frames (including frames with an empty `target_panel_id`) to
   the target node.

3. Run the `horizon-core` publisher and subscriber end-to-end tests for board
   actions and machine catalog updates.

   ```bash
   cargo test -p horizon-core --test sync_board_actions
   ```

   Result: All tests pass. The subscriber receives sanitized home machines and
   receives `InputStatus` replies for dispatched `BoardAction` requests.

4. Run the protocol and home tests for browser engine choice (`SYNC-90`,
   `SYNC-91`).

   ```bash
   cargo test -p horizon-sync-protocol --test browser_v2 sync_browser_panel_meta_engine_and_available_engines_validation
   cargo test -p horizon-sync-protocol --test board_actions_v2 sync_browser_engine_board_actions_roundtrip_and_validate
   cargo test -p horizon-ui --lib app::sync::actions::tests::browser_engine
   ```

   Result: All tests pass. The protocol validates `BrowserEngine` values on
   `CreatePanelAction`, `SetBrowserEngineAction`, and `BrowserPanelMeta` (at
   most 4 deduplicated available engines, rejecting `Unspecified` on
   `SetBrowserEngineAction`). On the home, creating a browser panel selects the
   requested available engine or refuses an unavailable engine with a detail,
   switching an open live local browser panel calls `switch_backend`, the same
   engine is a delivered no-op, ineligible panels are refused with clear
   details, and `BrowserPanelMeta` publishes `engine` and `available_engines`.

## Pass Criteria

- Each test command exits with status `0`.
- Zero `MachineSummary` fields expose SSH host addresses, ports, usernames, or
  credentials.
