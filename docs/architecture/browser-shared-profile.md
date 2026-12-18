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
| BSP-4 | When a `default` panel reopens while the last panel on the same engine finishes teardown, it defers through `PendingRelaunch` and starts once teardown ends. Another engine on `default` stays unblocked. | `reopening_default_defers_while_last_panel_teardown_is_in_flight` (`crates/horizon-core/src/browser/shared_session.rs`) |
| BSP-5 | When one sibling on `default` closes while another stays open, a new `default` panel joins the active group without delay. | `closing_one_default_sibling_does_not_block_opening_another_default_panel` (`crates/horizon-core/src/browser/shared_session.rs`) |
| BSP-6 | A `default` panel changes from Chromium to Firefox on `default` without effect on a Chromium sibling on `default`. | `default_profile_panels_can_switch_backend_without_disturbing_siblings` (`crates/horizon-core/src/browser/shared_session.rs`) |
| BSP-7 | A `default` panel that changes to a network route detaches to an isolated routed profile (`panel_local_id`) after its old driver stops, while sibling direct `default` panels stay untouched. Non-default shared sessions still refuse with `shared_profile`. | `default_profile_panel_detaches_to_isolated_profile_on_route_switch` and `a_shared_profile_keeps_its_route` (`crates/horizon-core/src/browser/shared_session.rs`) |
| BSP-8 | `browser_profile` `list` reports `active: true` for `default` while a panel or teardown holds it, refuses `clear` and `delete` with `profile_in_use`, and succeeds once all panels close and teardown finishes. | `default_profile_list_clear_and_delete_refuse_while_active_and_succeed_when_closed` (`crates/horizon-core/src/browser/manifest/profile.rs`) and [6.8 DEFAULT-RESET](../testing/procedures/browser-profile-state.md) |
| BSP-9 | Saved Horizon session deletion preserves `default` while it removes ephemeral isolated panel profiles. | `delete_session_preserves_default_persistent_profile_while_removing_ephemeral_profiles` (`crates/horizon-core/src/session_store/tests.rs`) |
| BSP-10 | Whole-session copy keeps `default` on persistent browser panels while it regenerates ephemeral panel profile IDs. | `copying_a_session_preserves_the_default_persistent_browser_profile_identity` (`crates/horizon-core/src/runtime_state/tests/panels.rs`) |
| BSP-11 | Live Chromium and Firefox `default` panels flush cookies and `localStorage` cleanly on shutdown and restore them on the next launch. | [6.5 SHARED and 6.6 PERSIST](../testing/procedures/browser-profile-state.md) on Linux or macOS with real Chromium and Firefox binaries |
