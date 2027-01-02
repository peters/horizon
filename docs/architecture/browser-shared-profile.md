# Shared persistent default profile for local browser panels

## Context

Earlier Horizon builds gave each local browser panel a separate profile directory keyed by its panel UUID (`panel_local_id`).
People and agents had to sign in again in each workspace and in each new browser panel.
When a person closed a panel, Horizon deleted that panel's profile directory and erased its cookies and site storage.
Hard process kills at browser shutdown also cut off Chromium and Firefox before they wrote cookie and storage databases to disk.

## Decision

### Default persistent profile

Local direct Chromium and Firefox browser panels default to one shared persistent profile (`default`, `DEFAULT_BROWSER_PROFILE_ID`) across all workspaces and Horizon sessions.
Both UI-created panels and agent `browser_create` panels use this rule.
When a Horizon session copies, `regenerate_browser_local_ids` keeps `default` unchanged while it rekeys ephemeral panel profiles.

### Isolation and network routes

If a panel sets `isolated: true` (through `browser_create` or the UI action **New isolated browser**), it uses an ephemeral panel-owned profile (`panel_local_id`).
If a panel starts with a configured network `route`, it also uses an ephemeral panel-owned profile (`panel_local_id`).
A routed panel never claims `default`, so routed traffic never shares a browser process with direct traffic.
The YAML export marks the selected row of `browser_routes` with `default: true`.
The [settings store](settings-store.md#decision) keeps the name in a separate section for older readers.
The mark stays on the row through a rename. Without a mark the default is **Direct**.
Select the route before the first request and before the browser chooses a profile.
Apply it to new local panels from the UI, home actions, workspace templates and `browser_create`.
An explicit route, including `direct`, takes precedence for that panel.
This keeps a routed panel away from the shared sign-in state even when the person omits the route.
Refuse an incompatible proxy. Keep the network of an open, duplicated, restored or remote panel.
A new workspace template uses the restore path after Horizon creates its initial state.
Check the engine before you save a route in that state.
If the engine cannot use the route, log the reason and omit the browser panel.
Keep the workspace and the other panels. Do not start a direct browser in its place.
See [the browser network route trust boundary](../review/trust-boundaries/browser-network-route.md).

### Legacy session restore

When Horizon restores a saved browser panel without a stored `session_id`, it checks whether `<panel_local_id>` already exists under the profile root.
If that directory exists on disk, the panel keeps `<panel_local_id>` so earlier sign-ins stay intact.
Otherwise, the panel adopts `default`.

### Preservation on close and session deletion

Panel closure (`close_permanently`) and saved Horizon session deletion (`remove_browser_profiles`) never delete the persistent `default` profile.
Ephemeral per-panel profiles still delete when their last panel closes or when their saved session deletes.
Only an explicit `browser_profile` `clear` or `delete` removes `default` state, and only when no panel or teardown uses it.
See [the browser profile trust boundary](../review/trust-boundaries/browser-profile-state.md).

### Shutdown guard against profile lock races

When the last open panel on `default` for an engine closes, `shared_session::register_closing` registers a shutdown guard until teardown finishes.
If a new panel opens on `default` for that same engine during teardown, it defers cleanly through `PendingRelaunch` instead of a profile lock race.
Panels on another engine, and panels opened while a sibling on `default` stays open, start without delay.
While teardown is in flight, `browser_profile` `list` reports `active: true`, and `clear` or `delete` refuses with `profile_in_use`.

### Cross-process advisory engine lock

Each persistent `(profile_root, profile_id, engine)` pair is guarded across Horizon processes by a non-blocking OS advisory lock (`std::fs::File::try_lock`) on `<profile_root>/.<encoded-id>-<engine>.lock` (`0o600` on Unix, opened with `O_NOFOLLOW` after verifying `<profile_root>` is a non-symlink directory).
Because the lock file lives directly under `<profile_root>` rather than inside `<profile_root>/<encoded-id>/`, profile listing ignores it and profile `clear`/`delete` never remove a held lock file.
Lock files are never unlinked, avoiding Unix `flock` inode races.

Within one Horizon process, sibling panels on `default` share a single `ProfileSession` and its single lock handle; when the last panel closes, `ClosingProfileState` retains that lock until teardown finishes (and hands it off uninterrupted if the same process reopens `default` during teardown).
When a second Horizon process tries to claim a persistent profile engine whose advisory lock is already held (`WouldBlock`), `shared_session::acquire_for_panel` logs an info message and falls back cleanly to an isolated panel-owned profile (`panel_local_id`), which renders the **Isolated** badge and cleans up on close.
When `browser_profile` runs — including offline calls with `live_host_notified: false` or calls routed to another Horizon window — `list` probes existing `.lock` files with `try_lock_shared` (never creating lock files) and reports `active: true`, while `clear` and `delete` take non-blocking exclusive locks on existing `.lock` files and refuse with `profile_in_use` whenever any Horizon process holds or is closing the profile.

### Engine and route changes on `default`

A `default` panel can change engines (`Chromium` <-> `Firefox`) without effect on sibling `default` panels.
Only that panel moves to `default` on the target engine.
When a `default` panel changes to a network route, `switch_route` stops its old tab and driver first.
It then detaches only that panel to an isolated routed profile (`panel_local_id`), while sibling direct `default` panels stay untouched.
Non-default duplicated shared sessions keep their sticky shared-profile guard and still refuse engine changes and `switch_route` with `shared_profile`.

### Graceful browser shutdown flush

Browser shutdown in `browserctl` flushes cookies and storage cleanly before exit.
For Chromium, shutdown sends `Browser.close`, waits for a bounded period, and sends leader `SIGTERM` before a `SIGKILL` fallback.
For Firefox, shutdown sends `DELETE /session` and waits for graceful teardown.

### Limits

This decision applies to local Chromium and Firefox panels only.
Safari, remote provider targets, and remote browser hosts keep their own profile lifecycles and do not use local `default`.

## Verification

Run `cargo test -p horizon-core --lib browser_routes_refuse_incompatible_template_panels`.
With a SOCKS5 proxy, Firefox keeps the selected route in each workspace.
With an HTTPS proxy, Firefox and Safari have no browser panel in the new state.
The terminal and both workspaces stay in the state.

Run the unit and board regression tests on Linux or macOS without a live browser or external service:

```bash
cargo test -p horizon-core browser::shared_session
cargo test -p horizon-core browser::manifest::profile
cargo test -p horizon-core session_store::tests::delete_session_preserves_default_persistent_profile_while_removing_ephemeral_profiles
cargo test -p horizon-core runtime_state::tests::panels::copying_a_session_preserves_the_default_persistent_browser_profile_identity
```

| ID | Observable result (normal and boundary cases) | Regression test or procedure |
|---|---|---|
| BSP-1 | Two direct local browser panels in different workspaces share `default` (`DEFAULT_BROWSER_PROFILE_ID`). An `isolated: true` panel gets its own `panel_local_id` profile. | `browser_panels_in_different_workspaces_share_default_persistent_profile` (`crates/horizon-core/src/browser/shared_session.rs`) and [6.5 SHARED / 6.7 ISOLATED](../testing/procedures/browser-profile-state.md) |
| BSP-2 | Routed panels always select `panel_local_id` even if `session_id` names `default`. Legacy restored panels keep `<panel_local_id>` when that directory exists on disk and adopt `default` otherwise. | `routed_and_legacy_restore_profile_selection_follow_isolation_rules` (`crates/horizon-core/src/browser/shared_session.rs`) |
| BSP-3 | When the last `default` panel closes, its cookies stay on disk. When an isolated panel closes, its ephemeral directory deletes. | `closing_last_default_panel_preserves_profile_while_isolated_panel_removes_it` (`crates/horizon-core/src/browser/shared_session.rs`) and [6.6 PERSIST / 6.7 ISOLATED](../testing/procedures/browser-profile-state.md) |
| BSP-4 | When a `default` panel reopens while the last panel on the same engine finishes teardown, it defers through `PendingRelaunch` and starts once teardown ends. The test reads the start from the driver handle that stays on the panel, not from the session: the driver can report a missing executable in the same tick, and that report removes the session. If the deferred panel does not start, the test fails. Another engine on `default` stays unblocked. | `reopening_default_defers_while_last_panel_teardown_is_in_flight` (`crates/horizon-core/src/browser/shared_session.rs`) |
| BSP-5 | When one sibling on `default` closes while another stays open, a new `default` panel joins the active group without delay. | `closing_one_default_sibling_does_not_block_opening_another_default_panel` (`crates/horizon-core/src/browser/shared_session.rs`) |
| BSP-6 | A `default` panel changes from Chromium to Firefox on `default` without effect on a Chromium sibling on `default`. | `default_profile_panels_can_switch_backend_without_disturbing_siblings` (`crates/horizon-core/src/browser/shared_session.rs`) |
| BSP-7 | A `default` panel that changes to a network route detaches to an isolated routed profile (`panel_local_id`) after its old driver stops, while sibling direct `default` panels stay untouched. Non-default shared sessions still refuse with `shared_profile`. | `default_profile_panel_detaches_to_isolated_profile_on_route_switch` and `a_shared_profile_keeps_its_route` (`crates/horizon-core/src/browser/shared_session.rs`) |
| BSP-8 | `browser_profile` `list` reports `active: true` for `default` while a panel or teardown holds it, refuses `clear` and `delete` with `profile_in_use`, and succeeds once all panels close and teardown finishes. | `default_profile_list_clear_and_delete_refuse_while_active_and_succeed_when_closed` (`crates/horizon-core/src/browser/manifest/profile.rs`) and [6.8 DEFAULT-RESET](../testing/procedures/browser-profile-state.md) |
| BSP-9 | Saved Horizon session deletion preserves `default` while it removes ephemeral isolated panel profiles. | `delete_session_preserves_default_persistent_profile_while_removing_ephemeral_profiles` (`crates/horizon-core/src/session_store/tests.rs`) |
| BSP-10 | Whole-session copy keeps `default` on persistent browser panels while it regenerates ephemeral panel profile IDs. | `copying_a_session_preserves_the_default_persistent_browser_profile_identity` (`crates/horizon-core/src/runtime_state/tests/panels.rs`) |
| BSP-11 | Live Chromium and Firefox `default` panels flush cookies and `localStorage` cleanly on shutdown and restore them on the next launch. | [6.5 SHARED and 6.6 PERSIST](../testing/procedures/browser-profile-state.md) on Linux or macOS with real Chromium and Firefox binaries |
| BSP-12 | When another Horizon process holds the advisory lock `<profile_root>/.<encoded-id>-<engine>.lock`, a new direct panel (or backend switch onto that engine) falls back cleanly to an isolated `panel_local_id` profile and cleans it up on close; same-process siblings share one lock held through closing teardown until completion; and `browser_profile` (`list`, `clear`, `delete`) with `live_host_notified: false` reports `active: true` and refuses `clear`/`delete` with `profile_in_use` until the external lock drops. | `external_process_lock_makes_new_default_panel_fall_back_to_isolated_profile`, `same_process_siblings_share_single_lock_and_closing_holds_lock_until_teardown` (`crates/horizon-core/src/browser/shared_session.rs`), and `cross_process_lock_marks_profile_active_and_refuses_offline_clear_and_delete` (`crates/horizon-core/src/browser/manifest/profile.rs`) |
| BSP-13 | Normal UI panel close (`HorizonApp::close_panel` via tracked `Board::close_panel`), untracked close/retire (`close_panel_returning_teardown` + `retire_browser_shutdown_signal`), MCP `browser_close` completion, and `ShutdownProgress` teardown all prune idle `closing_registry` entries and release the cross-process advisory lock as soon as teardown completes, without waiting for another registry call in the same process. | `untracked_close_retire_and_board_sweep_release_cross_process_lock_without_registry_call` and `same_process_siblings_share_single_lock_and_closing_holds_lock_until_teardown` (`crates/horizon-core/src/browser/shared_session.rs`) |
| BSP-14 | A new local panel uses the selected route and its own profile. An explicit `direct` overrides it. A restored panel keeps its saved route. | `browser_routes_select_the_profile_before_local_and_agent_panels_start`, `browser_routes_only_affect_new_workspace_templates` and [R12](../testing/procedures/browser-network-route.md#612-r12--select-the-default-route) |
