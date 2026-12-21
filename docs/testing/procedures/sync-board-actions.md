# Test Procedure: Sync Protocol, Hub, and Core Board Actions and Machine Catalog

## Purpose

Verify `MachineSummary` catalog storage and `BoardAction` request and status
routing across `horizon-sync-protocol`, `horizon-hub`, and `horizon-core`
before away-device UI controls use them.

## Prerequisites

- Build and test toolchain for the workspace (`cargo`).
- Candidate checkout at the commit under test.
- A private folder for the home. Use a new shell for the procedure.

  ```bash
  export HORIZON_HOME="$(mktemp -d)"
  test -d "$HORIZON_HOME" || exit 1
  ```

  The browser test in step 4 needs this folder before it starts.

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
   cargo test -p horizon-core --test sync board_actions::
   ```

   Result: All tests pass. The subscriber receives sanitized home machines and
   receives `InputStatus` replies for dispatched `BoardAction` requests.

4. Run the protocol and home tests for browser engine choice (`SYNC-90`,
   `SYNC-91`).

   ```bash
   cargo test -p horizon-sync-protocol --test browser_v2 sync_browser_panel_meta_engine_and_available_engines_validation
   cargo test -p horizon-sync-protocol --test board_actions_v2 sync_browser_engine_board_actions_roundtrip_and_validate
   cargo test -p horizon-ui --bin horizon app::sync::actions::tests::browser_engine
   cargo test -p horizon-core --lib browser::sync_mirror::tests::a_replacement_session_starts_with_the_viewport_that_an_away_device_set
   cargo test -p horizon-core --lib browser::backend_switch::tests
   ```

   Result: All tests pass. The protocol validates `BrowserEngine` values on
   `CreatePanelAction`, `SetBrowserEngineAction`, and `BrowserPanelMeta` (at
   most 4 deduplicated available engines, rejecting `Unspecified` on
   `SetBrowserEngineAction`). On the home, creating a browser panel selects the
   requested available engine or refuses an unavailable engine with a detail,
   switching an open live local browser panel calls `switch_backend`, the same
   engine is a delivered no-op, ineligible panels are refused with clear
   details, and `BrowserPanelMeta` publishes `engine` and `available_engines`.
   The home keeps the viewport of the last browser `Resize` action of an away
   device, also when no session accepts the action at that time, and the next
   session of the panel starts with that viewport.
   Before the first frame of that session, the home publishes that viewport
   as the page size. When the new engine cannot start, the panel goes back to
   the engine that it had and stays open.

5. Do this step on a home with Chromium and Firefox and a **Full access** away
   device that sets the viewport of the page, for example to 440 by 754. Open a
   page that shows its viewport size. Change the browser engine of the panel
   from the away device. Do not close the view of the panel.

   Result: The page opens again in the other engine and shows the same
   viewport size as before the change. It does not show the default size of
   1280 by 800.

6. Do this step on a home where one engine is in the list of available engines
   but cannot start, for example because its configured browser command is not
   a browser. Open a page in a panel on the engine that operates. Change the
   browser engine of the panel to the other engine from the away device.

   Result: The panel stays open. After a short time the panel reports the
   first engine again and shows the same page. The log of the home has a
   warning that tells which engine did not start and the cause.

7. Run the protocol, hub and desktop tests for the restart of a mirror panel
   on its home (`SYNC-124`).

   ```bash
   cargo test -p horizon-sync-protocol --test board_actions_v2 restart_panel
   cargo test -p horizon-hub --test board_actions sync_hub_refuses_panel_restart
   cargo test -p horizon-ui --bin horizon app::sync::actions::tests::panel_restart
   cargo test -p horizon-ui --bin horizon full_device_restarts_a_mirror_on_its_online_home
   ```

   Result: All tests pass. The protocol accepts `RestartPanelAction` only with
   a valid `panel_id` and only from a **Full access** device. The hub refuses
   the action for a home without `panel-restart-v1` and forwards it to a home
   with that capability. The home restarts the program of an agent panel in
   the same panel, refuses a panel that is not an agent or SSH panel, and finds
   no target in a panel that it mirrors from another home. The away desktop sends the action
   for a mirror panel and starts no program of its own. Without the home, or
   on a **View & approve** device, it shows a notice and changes nothing.

   Then do `RIG-19` of [the sync contract procedure](sync-contract.md) on an
   isolated desktop.

8. Test the start of a new agent panel on the home (`SYNC-25`).

   ```bash
   cargo test -p horizon-ui --bin horizon app::sync::actions::tests::fresh_agent
   cargo test -p horizon-ui --bin horizon create_panel_matches_home_preset_by_exact_name_and_kind
   ```

   The tests use a private home and a stand-in program. They need no
   agent account. The stand-in uses the alternate screen unless it gets
   `--no-alt-screen`.

   Make sure that all tests pass. A new Codex panel with a unique name
   and no command starts on the main screen. The program gets the
   screen option once and the usual approval option once. A request
   without a name also gets the screen option. A preset match keeps
   its arguments, even if the list is empty. A command in the request
   gets no additional screen option.

9. Check browser startup on the selected computer (`SYNC-90`).

   Use two private profiles on an isolated desktop. Use the same candidate
   for both. Start with a new home and an empty local board. Use the default
   browser engine. Keep its executable outside the test profiles' search paths.

   > **CAUTION:** Use only the private test home. Full access lets a device
   > start programs on the home.

   Pair the test device with **Full access**. Use the
   [private setup for the Welcome procedure](welcome-page.md).

   a. Select **Open a browser** on the empty local board.

      Result: The panel closes. The notice tells you to check the browser
      on this computer. It shows no process output or local file name.

   b. Select the home. Select **Open a browser** on its empty board.

      Result: The away device shows a notice to check the browser on the
      home. The local board has no new panel.

   c. Put the browser executable in the search path of the home. Try
      again. If the workspace is still open, add a browser in it.

      Result: The home shows one browser panel. No failure notice appears.
      Resize the window and fit the workspace. The panel remains visible.

   d. Restart the private client. Check the home and the local board.

      Result: No old launch notice appears. No second browser starts.

   e. Run the tests for a slow start, a new connection and a closed panel.

      ```bash
      cargo test -p horizon-ui --bin horizon app::sync::actions::browser_start
      cargo test -p horizon-ui --bin horizon app::browser_cleanup
      ```

      Result: A slow start confirms only creation. A later connection does
      not get the old result. A normal exit gives no installation notice.

## Pass Criteria

- Each test command exits with status `0`.
- Zero `MachineSummary` fields expose SSH host addresses, ports, usernames, or
  credentials.
