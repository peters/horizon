---
procedure: sync-repo-clone
feature: Device Sync repository clone on a home (repo-clone-v1)
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device Sync repository clone test procedure

## 1. Purpose

This procedure proves that the `repo-clone-v1` wire contract accepts only
valid messages, that the hub relays them with its limits, and that a home node
serves search, probe, start, cancel, workspace creation, and shutdown cleanup
safely. Later changes add the away client and the picker. Each of them adds
its tasks to this procedure.

## 2. Applicability

- Candidate: any build that changes the `repo-clone-v1` wire types, their
  validation, the hub relay, the home repository clone service, the away
  client, or the home workspace picker clone flow.
- Platforms: Linux and macOS, automated checks only.

## 3. Safety

This procedure runs automated tests only. It does not change settings, paired
devices or files outside the build directory.

## 4. Equipment and preconditions

- One computer with the candidate checkout and the Rust toolchain.
- `cargo-nextest` is installed.

## 5. Setup

1. Open a shell in the candidate checkout.

   Result: `git rev-parse HEAD` shows the candidate commit.

## 6. Tasks

### 6.1 REPO-CLONE-01: Protocol wire checks

1. Run the protocol tests:

   ```bash
   cargo nextest run --locked -p horizon-sync-protocol --test repo_clone_v1
   ```

   Result: All six tests pass. They prove the round trip of the seven
   messages, the wire bytes of envelope fields `100` to `106`, each limit, the
   refusal of invalid values, and that an older peer decodes an empty
   envelope.

2. Run the check of the limits against the clone engine:

   ```bash
   cargo nextest run --locked -p horizon-core -- protocol_wire_bounds_cover_core_source_bounds
   ```

   Result: The test passes. The wire limits are not smaller than the limits
   of the clone engine.

### 6.2 REPO-CLONE-02: Hub relay checks

1. Run the hub relay unit and integration tests:

   ```bash
   cargo nextest run --locked -p horizon-hub repo_clone
   ```

   Result: All 10 tests pass. They prove capability declaration, relay ID
   rewrite, direction and role checks, capability and offline home refusals,
   search and probe replacement and timeouts, per-device rate limits,
   per-device and per-home clone limits, progress drop with terminal delivery
   under backpressure, away disconnect, owner-only cancel, device revoke, home
   disconnect, and zero SQLite writes.

### 6.3 REPO-CLONE-03: Home repository search and probe checks

1. Run the home search and probe unit tests:

   ```bash
   cargo nextest run --locked -p horizon-core -- sync_repo_clone_mapping_covers_gh_and_destination sync_repo_clone_search_ sync_repo_clone_probe_
   ```

   Result: All five tests pass. They prove `gh` status and error mapping,
   `LOADING` then `OK` with 5-minute refresh, local ranking with the 50-row
   cap and `local_path`, destination suggestion and every
   `DestinationState`, and that the folder of a running clone gives
   `OCCUPIED`, also through a symlink.

### 6.4 REPO-CLONE-04: Home repository clone execution checks

1. Run the home clone execution, cancel, shutdown, and publisher tests:

   ```bash
   cargo nextest run --locked -p horizon-core -- sync_repo_clone_mapping_covers_phase_and_errors sync_repo_clone_start_ sync_repo_clone_busy_ sync_repo_clone_failed_ sync_repo_clone_real_hub_ sync_repo_clone_publisher_ node_hello_capabilities_retains_every_baseline_and_optional_token
   ```

   Result: All seven tests pass. They prove `ClonePhase` and `CloneError`
   mapping, start refusals (`INVALID_SOURCE`, `DESTINATION`, `BUSY` for 2
   active clones and duplicate destinations), progress rate limiting (at most 4
   updates per second), `FAILED` error sanitization, `CANCELLED` after
   process-group cleanup, bounded cancel on home stop, `repo-clone-v1`
   capability advertisement through the real hub, and the publisher wire round
   trip.

2. Run the headless home workspace creation test:

   ```bash
   cargo nextest run --locked -p horizon-ui -- sync_repo_clone_headless_home_creates_workspace_and_records_recent_folder
   ```

   Result: The test passes. On completion, the headless home creates the
   workspace with the requested name, color, and folder, records the folder in
   recent folders, and publishes the workspace in the sync catalog.

### 6.5 REPO-CLONE-05: Away repository clone client state and validation checks

1. Run the away client state and validation unit tests:

   ```bash
   cargo nextest run --locked -p horizon-core -- sync_repo_clone_client_
   ```

   Result: All tests that the filter selects pass. The six unit tests of the
   client state prove `(node_id, request_id)` reply
   matching and unmatched drops, search and probe supersede, timeouts, and
   disconnect handling, bounded newest-wins progress coalescing, single active
   clone `Busy` refusal, unsent and sent clone cancel, an unsent cancel that is
   kept across a disconnect, disconnect
   `ConnectionLost` with reconnect `needs_probe` recovery, and defense-in-depth
   rejection of malformed untrusted replies and events with single-line
   `error_detail` sanitization.

### 6.6 REPO-CLONE-06: Away repository clone client end-to-end checks

1. Run the away client capability and end-to-end integration tests:

   ```bash
   cargo nextest run --locked -p horizon-core -- sync_repo_clone_client_e2e_ sub_hello_capabilities_declares_folder_list_v1
   ```

   Result: All four tests pass. They prove `repo-clone-v1` capability
   declaration and `HomeTooOld` gating, search `Loading` then rows, probe
   suggestion (`Free`) and post-clone `ExistingSameRepo`, clone start with
   coalesced progress and `Done` with `workspace_id`, local `Busy` refusal,
   cancel cleanup to `Cancelled`, `ViewAndApprove` `RoleDenied`, and mid-clone
   disconnect `ConnectionLost` with reconnect `needs_probe` recovery against
   the real hub and real home publisher.

### 6.7 REPO-CLONE-07: Picker model checks for a clone on a home

1. Run the unit tests of the picker model:

   ```bash
   cargo nextest run --locked -p horizon-core -- repo_clone::tests::flow_remote
   ```

   Result: All seven tests pass. They prove that the picker model shows at most
   eight repository rows from a home, cleans each text from the home to one
   bounded line, and shortens and expands `~` only against the home folder
   that the home reported. They also prove one status text for each search
   error, the rule for a pasted repository address, and one text for each
   destination state, probe error, clone error and refusal, and that a
   suggestion from the home never replaces a destination that the person
   edited.

### 6.8 REPO-CLONE-08: Home workspace picker clone checks

1. Run the home picker clone UI tests:

   ```bash
   cargo nextest run --locked -p horizon-ui -- dir_picker::tests::home_clone
   ```

   Result: All tests pass. They prove the home **GITHUB** section status lines,
   `Loading` retry without a busy loop, existing home checkout open without
   cloning, pasted URL without `gh`, probe states and debounced destination
   edits, start, progress, `Done` with and without workspace ID, `Failed` and
   each refusal, cancel and non-cancelling picker close, disconnect and
   reconnect `needs_probe` recovery, the repeated probe while the clone still
   runs at the home, a new search after a short disconnect, and not-available
   gating.

   ```bash
   cargo nextest run --locked -p horizon-ui -- a_finished_home_clone_selects_the_workspace_that_the_home_made
   ```

   Result: The test passes. It proves that **Open existing folder** selects
   the workspace that the home made for the clone and makes no second
   workspace.

2. Follow tasks `NWP-17`, `NWP-18`, and `NWP-19` in
   [new-workspace-picker.md](new-workspace-picker.md) for interactive desktop
   checks.

   Result: All three tasks produce their expected results.

## 7. Pass criteria

- `REPO-CLONE-01` through `REPO-CLONE-08` pass with zero warnings.

## 8. Cleanup

No cleanup is necessary.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request.
