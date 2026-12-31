---
procedure: remote-create-timeout
feature: remote browser create timeout and late session cleanup
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Remote browser create timeout test procedure

## 1. Purpose

This procedure proves that a remote browser create timeout reports a safe allocation reference without a false panel-close prompt. It also proves that Horizon holds capacity while an outcome is uncertain and releases a late session answer at once.

## 2. Applicability

- Candidate: Horizon desktop builds and the `horizon-browser` standalone remote host.
- Platforms: Linux and macOS builds with a loopback `WebDriver` stub.
- This procedure does not test: paid cloud device farms or physical mobile devices.

## 3. Equipment and preconditions

- Rust toolchain and `cargo nextest` in a Horizon checkout.
- For `RCT-05` on Linux: one frozen candidate and one isolated desktop with a loopback `WebDriver` stub.
- No provider credential or external network connection.

## 4. Setup

1. Open a terminal at the root of the Horizon checkout.

   Result: The current directory is the repository root.

## 5. Tasks

### 5.1 RCT-01: Delayed allocation past create and provider timeouts

1. Run the delayed-timeout host check:

```bash
cargo nextest run -p horizon-ui -- remote_create_timeout_closes_panel_reports_safe_reference_and_transitions_pending_to_identity_unavailable
```

   Result: The test passes. `browser_create` fails with `remote_allocation_pending` and names the safe `reference` and `browser_remote_allocations`. `browser_list` shows no panel. Before the provider timeout, `browser_remote_allocations` reports `pending` with no panel-close prompt. After the provider timeout, the record changes to `identity_unavailable`, the hold stays active, and `POST /session` ran once.

### 5.2 RCT-02: Late session answer released at once

1. Run the late-session release check:

```bash
cargo nextest run -p horizon-ui -- remote_create_timeout_with_late_session_response_releases_exact_session_and_frees_lease
```

   Result: The test passes. After the create timeout, the late `200 OK` session answer triggers `DELETE /wd/hub/session/late-host-1` once, changes the record to `released`, frees the slot lease and local hold, and sends no second `POST /session`.

### 5.3 RCT-03: Refused delete and boundary timeouts

1. Run the refused-delete and boundary timeout checks:

```bash
cargo nextest run -p horizon-ui -- remote_create_timeout_with_late_session_and_refused_delete_keeps_hold_until_exact_reconcile
cargo nextest run -p horizon-ui -- prelaunch_slot_lease_timeout_drops_lease_and_records_no_hold
cargo nextest run -p horizon-ui -- unpublished_startup_manifest_preserves_admitted_requester_on_timeout_and_publish_expiry
```

   Result: All three tests pass. A pre-launch deadline drops the lease and opens no panel. An unpublished startup manifest keeps the admitted requester scope. A refused delete keeps the record `unresolved` until exact reconciliation probes `GET /wd/hub/session/late-host-2/url` and frees the hold.

### 5.4 RCT-04: Panel close prompt and settings card

1. Run the panel availability and settings card checks:

```bash
cargo nextest run -p horizon-ui -- ready_remote_panel_shows_in_use_until_shutdown_clears_panel_availability
cargo nextest run -p horizon-ui -- remote_recovery_card_disables_reconcile_while_pending_or_in_use_and_omits_close_prompt
```

   Result: Both tests pass. The status is `pending` before publication, `in_use` with the close-panel prompt while a panel is live, and `pending` when the panel closes or stops. **Reconcile** stays disabled for `pending` and `in_use`, and becomes enabled for `unresolved`.

### 5.5 RCT-05: Isolated desktop check of Settings › Browsers

1. Start a loopback `WebDriver` stub that holds `POST /wd/hub/session` on a gate and refuses the first `DELETE /wd/hub/session/<id>`.

   Result: The stub listens on `127.0.0.1` with synthetic session data only.

2. Start the frozen candidate on the isolated desktop with a private home configured for that loopback provider and target.

   Result: The candidate window opens on the isolated desktop.

3. From the agent panel of the fixture, call `browser_create` for the synthetic target with `timeout_millis: 5000`.

   Result: `browser_create` fails with `remote_allocation_pending` and the unpublished browser panel closes.

4. Open **Settings** › **Browsers** in the candidate window.

   Result: **REMOTE ALLOCATIONS** shows the allocation with the `pending` message, no panel-close prompt, and a disabled **Reconcile** button.

5. Release the stub gate so the late `POST /wd/hub/session` answer arrives and the first `DELETE` fails.

   Result: **REMOTE ALLOCATIONS** updates from `pending` to `unresolved` and enables **Reconcile**.

6. Click **Reconcile** in **REMOTE ALLOCATIONS**.

   Result: Exact reconciliation probes `GET /wd/hub/session/<id>/url`, finds the session absent, and updates the row to `released`.

## 6. Pass criteria

- Tasks `RCT-01` through `RCT-04` pass, and `RCT-05` passes on Linux UI runs.
- No check replays `POST /session` or frees capacity from a timer or aggregate usage count.

## 7. Cleanup

1. If you started the isolated desktop and loopback stub for `RCT-05`, close the candidate window and stop the stub and fixture.

   Result: No candidate, stub, or fixture process remains, and the repository checkout is clean.

## 8. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with [the report template](../reports/TEMPLATE.md). If not, put the results in the pull request. Keep private evidence out of the repository.
