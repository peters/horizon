---
procedure: sync-home-screens
feature: Device Sync home controller and Choose Role screen (H1)
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device Sync home screens test procedure

## 1. Purpose

This procedure proves that **Device Sync** shows the first-run role choice (`H1`)
with no background threads or sync files (`SYNC-40`) and starts the in-process
home service off the UI thread (`SYNC-43`) when the person chooses **Make this
the home**, publishing the local board and executing inbound remote board
actions.

## 2. Applicability

- Candidate: any Horizon build that changes `crates/horizon-ui/src/app/sync/home_ctrl.rs`,
  `crates/horizon-ui/src/app/sync/ui/popover/choose_role.rs`, or
  `crates/horizon-ui/src/app/sync/ui/popover/widgets.rs`.
- Platforms: Linux and macOS.
- This procedure does not test: `H2`/`H3` pairing-code and device-list screens
  (added in follow-up `W10b`) or away-device discovery and home switching (`A1`, `A3`).

## 3. Equipment and preconditions

- Rust toolchain and repository checkout.

## 4. Setup

1. Create a clean temporary Horizon home folder for an isolated run with
   `sync.guided_setup = true` and `sync.mode = off`.

   Result: The temporary folder contains no `sync-*` database or token file.

## 5. Tasks

### 5.1 SYNC-HOME-H1 — First-run role choice and zero-idle check

1. Run the automated `H1` check:

   ```bash
   cargo test --locked -p horizon-ui h1_choose_role_renders_exact_copy_zero_io_and_routes_to_advanced_or_away -- --nocapture
   ```

   Result: The test passes. Before a role choice, the toolbar shows `Sync`, the
   `400` pt popover shows `Not set up`, **Make this the home**, **Connect to a home**,
   and **Advanced setup**, no `horizon-sync-*` worker starts, and no `sync-*`
   file exists on disk.

### 5.2 SYNC-HOME-CTRL — Off-UI-thread home startup and inbound board actions

1. Run the home controller end-to-end check:

   ```bash
   cargo test --locked -p horizon-ui home_ctrl_starts_home_service_from_h1_publishes_board_and_executes_inbound_action -- --nocapture
   ```

   Result: The test passes. Selecting **Make this the home** persists
   `sync.mode = home`, starts `SyncHomeService` on `horizon-sync-ctrl`,
   publishes the local board catalog to a paired away subscriber, and executes
   inbound `CreateWorkspace` actions through `SyncHomeService::take_board_actions`.

## 6. Pass criteria

- Tasks 5.1 and 5.2 pass with zero errors and zero warnings.
- Blocking and strict Clippy tiers pass on the candidate commit.

## 7. Cleanup

1. Delete any temporary Horizon home folder created for manual checks.

   Result: No test process or temporary sync database remains.

## 8. Record of results

Put the test output in the pull request. Keep private host names and addresses
out of the repository.
