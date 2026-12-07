# Sync contract

This document is the contract of Horizon Sync v2. It says what a person sees and
can do on a second device. Each requirement has an ID, a check and a status.

A change to sync must keep each requirement that has the status Pass. A change
that makes a requirement pass must add its check and update its status here.

The findings behind the statuses are in
[issue #2147](https://github.com/peters/horizon/issues/2147). The procedure that
gives the results is
[the sync contract procedure](../testing/procedures/sync-contract.md).

## The model

Sync has one home workstation and one or more away devices.

- The **home workstation** is where the work runs. It owns the board, the
  terminals, the agents and the machines.
- An **away device** is a device that a person uses in a different place. When
  sync is on, it works against the home workstation.

Sync is not a merge of two equal boards. An away device shows the home board
and sends its actions to the home workstation.

Two decisions follow from this model:

1. **One board at a time.** With sync on, the away device shows the home board
   as its board. Its local workspaces stay on the device, out of view. A switch
   in the toolbar changes between the home board and the local board.
2. **Scale the view, do not resize the source.** A mirror panel shows the full
   source screen at a scale that fits the panel. The newest row is in view. The
   source terminal keeps its size. A separate action for one panel, **Fit to
   this device**, changes the size of the source terminal while the person works
   from the away device. The source gets its size back when the person releases
   the panel.

The second decision protects the work on the home workstation. An agent draws
its full screen again at each size change, so an automatic resize disturbs
work in progress.

## Status values

| Status | Meaning |
|---|---|
| Pass | The check ran on the commit in the status column and agreed. |
| Fail | The check ran and did not agree. The issue has the detail. |
| Not built | Horizon has no function for this requirement. |
| Not tested | The function exists, but no check ran. |

The statuses below are from `main` at `dc43eca8d` and this change, 2026-12-05.
The workspace folder check for `SYNC-26` uses the candidate based on
`e35ab3b72`. The checks for `SYNC-68` use the candidate based on `a779fa83b`.
The OSC 8 check for `SYNC-12` uses the candidate based on `1719a575b`.
The checks for `SYNC-69` and `SYNC-70` use the candidate based on `ea012835f`.
The checks for `SYNC-72` use the candidate `805d211a6` and the review fix
`46c56bba3` of #2240 (merged as `765e82dd8`). `DRAIN-04` used a real Codex
agent. `SYNC-76` needs a real Claude Code agent and is not run yet.
The check for `SYNC-78` uses the candidate based on `8dc64a40d`. `SYNC-81`
stays Not tested until `DRAIN-07` runs on an isolated desktop.
The automated checks for `SYNC-85` use the candidate based on `790611d785`.

## Check values

| Check | Meaning |
|---|---|
| `RIG-nn` | A task of [the sync contract procedure](../testing/procedures/sync-contract.md). |
| `CTRL-nn` | A task of [the Device Sync control states procedure](../testing/procedures/sync-control-states.md). |
| `AWAY-*` | A task of [the Device Sync away screens procedure](../testing/procedures/sync-away-screens.md). |
| `SETUP-nn` | A task of [the Device Sync guided setup procedure](../testing/procedures/device-sync-setup.md). |
| `PFILE-nn` | A task of [the panel file fetch procedure](../testing/procedures/sync-panel-file-fetch.md). |
| `FDROP-nn` | A task of [the mirrored panel file drop procedure](../testing/procedures/sync-mirror-file-drop.md). |
| `FLIST-nn` | A task of [the folder listing procedure](../testing/procedures/sync-folder-list.md). |
| `SYNC-UI-nn` | A task of [the Sync v2 UI procedure](../testing/procedures/sync-ui-v2.md). |
| `QUAL-nn` | A task of [the Sync v2 qualification procedure](../testing/procedures/sync-v2-qualification.md). |
| `BRIEF-nn` | A task of [the agent brief procedure](../testing/procedures/sync-agent-brief.md). |
| `PROMPT-nn` | A task of [the prompt detail procedure](../testing/procedures/sync-prompt-detail.md). |
| Real | A comparison of a real home board with the catalog that the hub serves. |
| Setup | Seen one time while the test setup was made. No repeatable check exists. |
| None | No check exists. The change that builds the function adds one. |

## Requirements

### Board

| ID | Requirement | Check | Status |
|---|---|---|---|
| SYNC-01 | The away device shows each workspace of the home board, also a workspace with no terminal panel. | `RIG-01` | Pass |
| SYNC-02 | The workspaces have the order of the home board. The order is the same after each start. | `RIG-01` | Pass |
| SYNC-03 | The panels of a workspace have the order of the home board. | `RIG-01` | Pass |
| SYNC-04 | A workspace has the name and the color of the home board, with no device suffix. | `RIG-01` | Pass |
| SYNC-05 | Each workspace and each panel has the position and the size of the home board. | `RIG-02` | Pass |
| SYNC-06 | A layout change on the home board shows on the away device. | `RIG-02` | Pass |
| SYNC-07 | Each panel of the home board shows on the away device. A panel type with no mirror shows a placeholder. | `RIG-01` | Pass |
| SYNC-08 | The away device shows the machines of the home workstation. | `RIG-16` | Pass |
| SYNC-09 | With sync on, the away device shows the home board only. A toolbar switch shows the local board. | `RIG-15` | Pass |

### Terminal

| ID | Requirement | Check | Status |
|---|---|---|---|
| SYNC-10 | A mirror panel shows the full source screen. No column and no row is out of view. | `RIG-03` | Pass |
| SYNC-11 | The newest row of the source screen is in view. | `RIG-03` | Pass |
| SYNC-12 | SGR attributes, 16 colors, 256 colors and true color agree with the source. A click on an exported OSC 8 label opens its URI on the away device. | `RIG-04` | Pass |
| SYNC-13 | Unicode text and box drawing agree with the source. | `RIG-04` | Pass |
| SYNC-14 | The panel name and the terminal title agree with the source. | `RIG-04` | Pass |
| SYNC-15 | Output of the source shows on the mirror in less than two seconds on a good network. | `RIG-05` | Pass |
| SYNC-16 | A mirror shows no character that the source does not show. | `RIG-05` | Pass |
| SYNC-17 | The mirror gets older scrollback when the person scrolls up. | `RIG-06` | Pass |
| SYNC-18 | The scrollback limit and the history meter agree with the source. | `RIG-06` | Pass |
| SYNC-19 | **Search across all terminals** finds text of a mirror panel. | `RIG-07` | Pass |
| SYNC-20 | **Fit to this device** changes the size of the source terminal for one panel and gives the size back on release. | `RIG-16` | Pass |

### Input and actions

The initial size check for SYNC-25 uses this change on `e35ab3b72`.

| ID | Requirement | Check | Status |
|---|---|---|---|
| SYNC-21 | Text that the person types in a mirror panel goes to the source terminal one time. | `RIG-08` | Pass |
| SYNC-22 | Control keys and arrow keys go to the source terminal. | `RIG-08` | Pass |
| SYNC-23 | A full-screen program on the source follows key presses from the mirror. | `RIG-08` | Pass |
| SYNC-24 | Characters outside ASCII that the person types go to the source terminal unchanged. | `RIG-08` | Pass |
| SYNC-73 | The home sends the keyboard and paste modes of each terminal (application cursor keys, application keypad, bracketed paste and the Kitty keyboard flags) in `ScreenSnapshot.input_modes`. The mirror uses them, so a key such as Ctrl+Enter or Shift+Enter goes to a program on the home as it does in a home window. When the program turns a mode off, the mirror turns it off too. | [`KEYS-01`](../testing/procedures/sync-mirror-input-modes.md), `home_keyboard_modes_reach_the_mirror_and_leave_it_again`, `home_modes_survive_the_trip_to_a_mirror`, `reset_clears_modes_that_the_home_turned_off`, `kitty_flags_round_trip_without_touching_other_bits` | Pass |
| SYNC-25 | The home workstation makes the terminal that the person requests from the away device. The home sets the size of the terminal from its panel before it starts the process. | `RIG-09` | Pass |
| SYNC-26 | With **Full access**, the person can create a workspace in a folder on the home. If the home cannot use the path, it uses its default folder and sends the reason. The person can close, rename and move a home panel or workspace. Tidy Workspaces spaces the attached home workspaces in one row and the home publishes their origins. | `RIG-17`, [`TIDY-05`](../testing/procedures/workspace-tidy.md) | Pass |
| SYNC-27 | The person can open a panel on a home machine from the away device. The away device needs no access of its own. | `RIG-16` | Pass |
| SYNC-28 | A device with the **View & approve** role cannot send terminal input. It can answer an active prompt. | [`SYNC-UI-12`](../testing/procedures/sync-ui-v2.md) | Pass |
| SYNC-90 | A home that advertises `browser-engine-v1` publishes the active `engine` and cached `available_engines` (up to 4 deduplicated entries) in `BrowserPanelMeta`. When a **Full access** away device creates a browser panel with `CreatePanelAction.browser_engine`, the home maps Chromium or Firefox to its local backend when available, refuses unavailable engines with an `InputStatus` detail, and keeps the home default for `Unspecified`. `Welcome` advertises `browser-engine-v1` for the hub itself, and the hub refuses a non-`Unspecified` engine choice (and `SetBrowserEngineAction`) at dispatch time with `InputOutcome::Refused` when the target home did not advertise `browser-engine-v1`, while still forwarding `Unspecified`. | [`sync-board-actions`](../testing/procedures/sync-board-actions.md), `sync_browser_panel_meta_engine_and_available_engines_validation`, `sync_browser_engine_board_actions_roundtrip_and_validate`, `sync_hub_refuses_browser_engine_choice_when_node_lacks_capability`, `sync_hub_forwards_browser_engine_actions_when_node_advertises_capability`, `home_create_browser_panel_maps_requested_engine_and_keeps_default_when_unspecified`, `home_create_browser_panel_refuses_unavailable_engine_with_detail`, `home_catalog_publishes_browser_engine_and_available_list_and_republishes_on_switch` | Pass |
| SYNC-91 | A **Full access** away device changes the engine of one live local browser panel on the home with `SetBrowserEngineAction` (field `13` of `BoardAction`), using the same `switch_backend` path as the desktop picker. Protocol validation rejects `Unspecified` and unknown engines; the home treats the current engine as a delivered no-op and refuses unavailable engines, remote sessions, browser-host pages, shared sessions, teach sessions, stopped or non-browser panels, and unknown panels with clear `InputStatus` details. The session that replaces the old one starts with the viewport that an away device set last with a browser `Resize` action, within the protocol limits, so the page keeps its size across the switch; a panel with no such size starts with the default viewport. | [`sync-board-actions`](../testing/procedures/sync-board-actions.md), `sync_browser_engine_board_actions_roundtrip_and_validate`, `home_set_browser_engine_switches_live_local_panel_and_same_engine_is_noop`, `home_set_browser_engine_refuses_ineligible_and_unknown_panels_with_details`, `a_replacement_session_starts_with_the_viewport_that_an_away_device_set` | Pass |
| SYNC-92 | On an away desktop, the toolbar of a mirrored browser panel has one view menu that shows the engine of the home panel and the picture quality in words. The menu offers an engine only when the home published `engine` and a non-empty `available_engines` for the panel, the page is not a page of a browser host, and the device has the **Full access** role; it lists only the published engines. A choice sends one `SetBrowserEngineAction` to the home of the panel. The menu shows the wait, and it shows a refusal of the home or the hub with the `InputStatus` detail as text. An engine that the home did not publish is not sent. The picture quality (**Data saver**, **Balanced**, **Sharp**) sets `max_fps` and `quality` of the `BrowserWatchTarget` of that panel inside the protocol bounds; **Balanced** is the default and keeps the rates from before this requirement (10 fps and quality 75 with focus, 4 fps and quality 55 without). The choice is for one panel on one device and is not stored. | [`sync-mirror-browser-view`](../testing/procedures/sync-mirror-browser-view.md), `the_engine_section_offers_a_choice_only_when_the_home_published_engines`, `a_click_on_the_other_engine_records_one_request_for_the_app`, `an_engine_choice_goes_to_the_home_once_and_a_delivered_outcome_confirms_it`, `a_refusal_of_the_home_reaches_the_menu_with_its_detail`, `an_engine_that_the_home_does_not_list_is_not_sent`, `a_home_without_an_engine_choice_gets_no_engine_action`, `the_picture_quality_of_a_mirror_sets_the_rates_of_its_browser_watch`, `each_preset_requests_rates_that_a_home_applies_without_a_clamp`, `a_mirrored_panel_shows_the_view_menu_in_place_of_record_and_zoom` | Pass |
| SYNC-96 | The page of a mirrored browser panel has one size, on the home, for all devices, and the device in use sets it. A home publishes `BrowserPanelMeta.viewport_control`: `RESIZABLE` when it applies a `BrowserViewportResize`, and `FIXED` for a session without a viewport of its own and for a size that `browser_resize` holds. A home that publishes the field also publishes a new catalog when the size of the page changes. On an away desktop with the **Full access** role, a focus of the panel that follows a click in the window by at most 1 second, a click in the page, or a choice in the **Page size** section of the view menu claims the size. A focus that a start or a reconnect restores claims nothing. The device then sends one `BrowserViewportResize` with the size of the choice: **Fit this panel** (the default) is the content area of the panel in CSS pixels, at least 320 by 120 and scaled to fit in the protocol bounds; **Phone** is 390 by 844; **Desktop** is 1280 by 800. While the device holds the claim, a new panel size is sent after it holds for 300 ms. When the home publishes a different size after it published the requested size, the device releases the claim and sends no resize until the next focus, click or choice. When the home does not publish the requested size in 6 seconds, the device releases the claim and says that the home did not change the page size. A size that this device did not set shows as a note in the menu and, when its picture does not fit the panel, as one line below the toolbar with a button that claims the size. A **View & approve** device sends no resize and the section gives the reason. For `FIXED`, the section shows a note and no choices, and the device sends no resize. For a home that does not publish the field (an older home, or an older hub between), the published size can be an old size: the device shows no size, sends one resize for each focus, click or choice and for each new panel size, and does not wait for an answer. The choice is for one panel on one device and is not stored. | [`sync-mirror-browser-view`](../testing/procedures/sync-mirror-browser-view.md), `a_focus_or_click_requests_the_panel_size_once_and_the_home_confirms_it`, `a_resize_of_the_panel_gives_one_request_after_the_size_holds`, `a_size_that_another_device_takes_back_ends_the_claim_until_the_next_use`, `a_home_that_does_not_follow_a_request_is_asked_once_and_named`, `a_read_only_device_and_a_fixed_page_never_request_a_size`, `a_home_that_does_not_report_its_size_gets_one_request_for_each_use`, `fit_keeps_the_panel_size_inside_the_protocol_bounds_and_keeps_its_shape`, `a_focus_that_the_person_gives_asks_the_home_once_for_the_panel_size`, `a_panel_that_comes_into_view_with_focus_after_a_click_takes_the_size`, `a_choice_in_the_menu_asks_the_home_for_that_size`, `the_section_names_a_size_from_another_device_and_has_no_choice_for_a_fixed_page`, `the_line_under_the_toolbar_takes_the_size_back_with_one_click`, `a_home_publishes_whether_a_resize_changes_the_page`, `home_catalog_publishes_the_page_size_and_republishes_when_it_changes`, `sync_browser_panel_meta_keeps_a_known_viewport_control_and_drops_an_unknown_one` | Pass |

### Lifecycle

| ID | Requirement | Check | Status |
|---|---|---|---|
| SYNC-29 | A new panel on the home board shows on the away device. | `RIG-10` | Pass |
| SYNC-30 | A panel that closes on the home board goes away on the away device. | `RIG-13` | Pass |
| SYNC-31 | When the home workstation stops, each mirror shows `On <device> · Offline` and keeps its output. | `RIG-11` | Pass |
| SYNC-32 | When the home workstation starts again, the away device shows the new board and the same view as before. | `RIG-11` | Pass |
| SYNC-33 | Each close control of a mirror panel closes it. | `RIG-12`, `RIG-18` | Pass |
| SYNC-34 | On a **View & approve** device, a mirror that the person closed can be opened again, and stays closed after a restart. | `RIG-12` | Pass |
| SYNC-78 | On a **Full access** device, each close control of a mirror panel (the title bar `×`, the sidebar close, the panel menu and **Close all panels** of a mirror workspace) closes the panel on its home with `ClosePanel` while the device is connected and the home is online. The device then hides no mirror, so the home and every device keep the same panels. When the home is offline or the close cannot be queued, the control hides the mirror on this device only, the same as on a **View & approve** device, so a close control always closes. Each time a **Full access** device starts its subscriber (at app start and after a sync reconfigure), every mirror that is hidden on that device comes back, so the device again shows the same panels as the home. This restores the mirrors that an older build hid and ends an offline close. | `RIG-18` | Pass |
| SYNC-35 | A mirror panel is not published back to the hub. | `RIG-09` | Pass |

### Pairing, identity and status

| ID | Requirement | Check | Status |
|---|---|---|---|
| SYNC-36 | A person pairs a device in **Device Sync** with no environment variable and no manual token. | [`SYNC-UI-06`](../testing/procedures/sync-ui-v2.md) | Pass |
| SYNC-37 | Each workstation gets its own default identity. Two workstations do not get the same device ID. | [`SYNC-UI-07`](../testing/procedures/sync-ui-v2.md) | Pass |
| SYNC-38 | The person can set the sync identity in **Device Sync** with no restart. | [`SYNC-UI-08`](../testing/procedures/sync-ui-v2.md) | Pass |
| SYNC-39 | The toolbar control shows when sync is configured but the hub refuses the connection. | [`SYNC-UI-09`](../testing/procedures/sync-ui-v2.md) | Pass |
| SYNC-40 | With an empty hub URL, Horizon starts no sync thread and writes no sync file. | [`SYNC-UI-01`](../testing/procedures/sync-ui-v2.md) | Pass |
| SYNC-71 | An away device shows the round-trip time to its hub and up to 15 minutes of answered pings, missed pings and interruptions. Reconnecting to the same hub keeps this history. | [`AWAY-LATENCY`](../testing/procedures/sync-away-screens.md), `sync_hub_latency_observes_real_pongs_and_retains_the_outage_after_retry` | Pass |

The check for SYNC-71 uses the candidate based on `01faf0543`.

### Agents

| ID | Requirement | Check | Status |
|---|---|---|---|
| SYNC-41 | The Threads view of the away device shows the agent sessions of the home board. | [`SYNC-UI-10`](../testing/procedures/sync-ui-v2.md) | Pass |
| SYNC-42 | The attention state of a home panel shows on the away device. | [`SYNC-UI-10`](../testing/procedures/sync-ui-v2.md) | Pass |
| SYNC-58 | The home workstation publishes same-board browser and device ownership links (`owner_panel_id`, `owner_updated_at_ms`) from in-memory state, and the away device resolves links strictly within one `node_id` with a clickable titlebar jump pill. | [`SYNC-UI-16`](../testing/procedures/sync-ui-v2.md) | Pass |
| SYNC-78 | The home workstation extracts an in-memory one-line agent brief (`brief_goal`, `brief_now`, `brief_result`, capped at 140 characters / 160 bytes) from resolvable Claude Code, Codex, and Pi transcripts off the UI thread, throttles brief-only republishes to at most once every 2 seconds per panel, and publishes it in `PanelSummary` fields 29 to 31. The hub relays the fields to paired away devices, the desktop sidebar shows `now` (or `result` for Done) and hover tooltips show Goal, Now, and Result, and older peers ignore fields 29 to 31. | [`BRIEF-01`](../testing/procedures/sync-agent-brief.md), `panel_summary_brief_fields_roundtrip_and_old_peer_ignores_fields_29_to_31`, `hub_relays_panel_summary_brief_fields`, `home_catalog_fingerprint_changes_with_brief_and_throttles_brief_only_updates` | Pass |
| SYNC-86 | When a local agent panel waits in `Attention::NeedsYou` with an active prompt, the home extracts an in-memory prompt detail (`prompt_detail` capped at 12 lines, 512 characters, and 512 bytes; `prompt_tool` capped at 40 characters) and a conservative home-side `prompt_harmless` classification from the agent transcript off the UI thread. For a Claude Code `AskUserQuestion` call with one single-select question and 2 to 9 options with non-empty labels, the home flattens the question text to one line and appends `1. label` through `N. label` in tool input order (each label flattened to one line and capped at 60 characters with `…`, without a cut in the `N. ` prefix). If all options do not fit in 512 UTF-8 bytes, or for multi-question, multi-select, fewer than 2 or more than 9 options, empty option labels, or Codex `request_user_input`, the home sends only the flattened question text with no option lines (never a partial menu). Each question text and option label is flattened to one line, so numbered menu lines come only from the `options` array. Every question sets `prompt_harmless` to `false`. The home assumes that Claude Code lists options in tool input order before its free-text items, so an away device can send digit `N`. The home tracks pending tool calls by ID across parallel calls, removes each call only on its own result, and clears all pending calls at turn end. When more than one call is pending, the home sets `prompt_harmless` to `false` and publishes the first non-harmless pending call (or the first pending call when all are harmless). When the work ledger names one blocked tool call ID, the home selects that pending call and publishes nothing if it is absent. For a transcript line over 64 KiB, the home inspects the first 4 KiB to complete a matching result ID. If an oversized line is a tool call or has no result ID in that prefix, the home clears pending calls and marks the state unknown. In the unknown state, or before a scan reaches the end of the transcript, the home publishes nothing until the next tool call or turn boundary. The classifier marks only read-only tools and single allow-listed read, test, or build shell commands as harmless. It rejects chaining, redirection, environment-variable prefixes, non-space whitespace, quoting, backslash escapes, expansion, comments, subshells, and globs (`'`, `"`, `\`, `$`, `*`, `?`, `[`, `{`, `~`, `#`, `!`, `(`, `)`) so whitespace tokens are the real arguments. After the command name (and subcommand, where present), a flag is accepted only when it is in the fixed list of its command; each other flag, unknown attached value, cluster with a disallowed letter, flag before a `git` subcommand, or bare `--` makes the command not harmless. No command accepts a token that starts with `@`, and `npm`, `pnpm`, `yarn`, and `make` accept no extra arguments. For `cargo`, `go`, `dotnet`, and `pytest`, each positional and flag value uses `[A-Za-z0-9._/-]` with no leading `/` or `..` segment (`,` only in `--features`). A build or test tool still reads its own configuration files and code from the repository, such as `.rsp`, `conftest.py`, `pytest.ini`, or `Cargo.toml`. The `prompt_harmless` flag does not cover repository contents. An unknown flag only costs the quick button: the person answers on the answer page. The home throttles detail-only republishes to at most once every 2 seconds per panel, clears all three fields when the prompt ends, and publishes them in `PanelSummary` fields 32 to 34. The hub relays the fields to paired away devices, the away desktop prompt bar shows the detail in its hover tooltip, older peers ignore fields 32 to 34, and an older peer or separate hub that enforces the previous 4-line cap truncates a question with more than 3 options to 4 lines. | [`PROMPT-01`](../testing/procedures/sync-prompt-detail.md), `panel_summary_prompt_detail_fields_roundtrip_and_old_peer_ignores_fields_32_to_34`, `panel_summary_prompt_detail_question_options_roundtrip`, `hub_relays_panel_summary_prompt_detail_fields`, `build_panel_summaries_preserves_question_options_prompt_detail_and_clears_without_prompt`, `classifier_accepts_read_only_tools_and_safe_commands`, `classifier_rejects_mutating_chained_redirected_and_unknown_actions`, `extracts_claude_code_tool_use_and_clears_on_tool_result_and_end_turn`, `extracts_claude_question_options_and_leaves_codex_as_question_text_only`, `suppresses_question_options_for_multi_question_multi_select_and_invalid_option_counts`, `sanitizes_question_and_option_labels_and_drops_menu_on_byte_overflow`, `extracts_codex_function_call_local_shell_and_custom_tool_call`, `extracts_pi_and_codex_parallel_tool_calls_by_id_and_preserves_waiting_call`, `oversized_tool_result_lines_complete_pending_calls_and_show_next_prompt`, `oversized_codex_and_pi_results_complete_and_unidentified_or_tool_call_lines_mark_unknown`, `handles_eof_truncation_duplicates_unknown_ids_and_interrupts`, `handles_shrink_rotation_mid_turn_resume_and_partial_budget_scans`, `preferred_blocked_tool_use_id_selects_waiting_call_and_hides_unrelated_calls`, `home_catalog_publishes_throttles_and_clears_prompt_detail`, `away_mirror_panel_stores_synced_prompt_detail_and_formats_tooltip` | Pass |

### Setup and home

| ID | Requirement | Check | Status |
|---|---|---|---|
| SYNC-43 | A person makes a computer the home in **Device Sync** with one action. No separate hub program is necessary. | [`SETUP-01`, `SETUP-02`](../testing/procedures/device-sync-setup.md) | Pass |
| SYNC-44 | The home shows a pairing code of eight characters. The code pairs one device and stops after 10 minutes. | [`SETUP-02`, `SETUP-07`](../testing/procedures/device-sync-setup.md) | Pass |
| SYNC-45 | The role of a device is set on the home when the code is made. | [`SETUP-03`, `SETUP-07`](../testing/procedures/device-sync-setup.md) | Pass |
| SYNC-46 | The home shows each paired device with its name, role and online state. **Revoke** disconnects a device at once. | [`SETUP-05`, `SETUP-07`](../testing/procedures/device-sync-setup.md) | Pass |
| SYNC-47 | An away device pairs with a home and a pairing code, or with one pairing link. It needs no URL, node ID or device ID. `horizon home join` pairs it from a shell with the same steps. | [`AWAY-A1-A3-VISUAL`, `AWAY-AUTO`](../testing/procedures/sync-away-screens.md), [`SETUP-08`](../testing/procedures/device-sync-setup.md) | Pass |
| SYNC-48 | An away device shows each home that it finds on the tailnet. | [`AWAY-A1-A3-VISUAL`, `AWAY-AUTO`](../testing/procedures/sync-away-screens.md) | Pass |
| SYNC-49 | An away device keeps more than one home and shows the board of one home at a time. | [`AWAY-A1-A3-VISUAL`, `AWAY-AUTO`, `AWAY-PERSIST`](../testing/procedures/sync-away-screens.md) | Pass |
| SYNC-50 | The toolbar control and the popover show a different state for a refused code, a removed device, a home that is not reachable and a home that is offline. | [`CTRL-01`..`CTRL-07`](../testing/procedures/sync-control-states.md) | Pass |
| SYNC-51 | `horizon home` runs a home on a computer with no display. Its subcommands make a code, list the devices, revoke a device and stop the home. | [`SETUP-04`, `SETUP-07`](../testing/procedures/device-sync-setup.md) | Pass |
| SYNC-52 | The home listens only on the loopback address and on the tailnet address of the computer. | [`SETUP-02`, `SETUP-07`](../testing/procedures/device-sync-setup.md) | Pass |
| SYNC-53 | A setup with a separate hub continues to work after the update. | [`SETUP-06`, `SETUP-07`](../testing/procedures/device-sync-setup.md) | Pass |
| SYNC-68 | An away device with a device ID that the home holds pairs again with a new pairing code, also after **Revoke**. The home keeps one row for the device, with the role of the new code. The earlier token of the device stops at once. A wrong or used code changes nothing. A pairing code does not replace a device that publishes a node. | [`SETUP-09`](../testing/procedures/device-sync-setup.md), the tests in `crates/horizon-hub/tests/repair_known_device.rs`, `home_service_lifecycle_pairing_code_cancellation_device_revocation_and_restart_persistence` | Pass |
| SYNC-95 | The hub advertises `device-self-revoke-v1` in `Welcome.capabilities`. An authenticated away device with the **Full access** or **View & approve** role revokes its own pairing with `DeviceSelfRevoke` (field `70`), which holds no device ID. The hub revokes only that session's device ID, sends `DeviceSelfRevokeResult` (field `71`), disconnects every session of that device, runs the revoke hooks, refreshes online devices, and broadcasts the board summary. Another device is not changed. The hub refuses a node publisher session, a device with a node publish grant, or `HOME_LOCAL_DEVICE_ID` with a fatal `ProtocolError` and makes no change. A second request or a request after a home revoke is harmless. After self-revoke, the old token fails and the device pairs again with a new code (`SYNC-68`). An older home that does not know field `70` rejects it as an empty envelope with a fatal `invalid_frame` error and keeps the device active. | [`SETUP-12`](../testing/procedures/device-sync-setup.md), `device_self_revoke_messages_roundtrip_and_capability_validates`, `sync_self_revoke_policy_allows_away_devices_and_refuses_publishers`, `sync_device_self_revoke_allows_both_roles_keeps_sibling_and_allows_repair`, `sync_device_self_revoke_refuses_publishers_and_internal_home_publisher`, `sync_device_self_revoke_after_home_revoke_or_repeated_request_is_harmless`, `sync_device_self_revoke_result_from_client_changes_nothing_and_closes` | Pass |
| SYNC-85 | The home classifies local Tailscale status as `Ready`, `Missing`, `Stopped`, `SignedOut` (with a validated `https://` `AuthURL`) or `LoopbackOnly`, checks Tailscale in the background while not tailnet-reachable, hides the pairing invitation until a tailnet address is usable, and rebinds its listeners automatically when tailnet addresses appear without a Horizon restart (avoiding a rebind loop for unchanged unbindable IPs until an explicit retry). **Use this computer as a home** starts or reopens the local home from the **Welcome** start page, the **Device Sync** role chooser, and the away **Show in this window** / **Homes** list (keeping the same home service and valid pairing code on repeated activation, identifying the local board first, preserving saved homes, and rolling back on cancel or failed start), and displays **Scan with Horizon on iPhone** above the QR code with **Copy link** and the eight-character code. | [`SETUP-10`](../testing/procedures/device-sync-setup.md), [`SYNC-HOME-AUTO`, `SYNC-HOME-TAILSCALE`](../testing/procedures/sync-home-screens.md), [`AWAY-TO-HOME`](../testing/procedures/sync-away-screens.md), `parse_home_tailnet_status_classifies_all_backend_states`, `bounded_tailscale_runner_distinguishes_missing_stopped_nonzero_json_and_limits`, `sanitize_tailscale_auth_url_enforces_https_length_and_charset_rules`, `build_tailnet_state_respects_overrides_and_loopback_downgrade`, `home_service_tailnet_reachable_tracks_status_and_lifecycle`, the tests in `crates/horizon-ui/src/app/sync/tests/home_recovery.rs`, `the_home_card_renders_exact_copy_below_the_four_tiles_without_extra_layouts`, `clicking_the_home_card_starts_local_home_and_reclicking_preserves_service_and_code`, `clicking_the_home_card_on_connected_away_device_asks_confirmation_before_switching`, `a3_use_local_home_confirms_shares_local_board_and_reconnects_after_stop` | Pass |

### Panel file fetch

| ID | Requirement | Check | Status |
|---|---|---|---|
| SYNC-54 | An away device with the **Full access** role can fetch a PNG, JPEG, GIF, WebP or PDF file of 20 MiB or less when its exact path occurs as a whole path token in the retained output of a home panel and the setting is on. | [`PFILE-01`, `PFILE-05`](../testing/procedures/sync-panel-file-fetch.md) | Pass |
| SYNC-55 | Panel file fetch stays off by default for a new or an existing home, returns `Disabled` with empty detail when off without disclosing file state, and `horizon home files` sets and saves the setting in `settings.sqlite`. | [`PFILE-02`, `PFILE-03`, `PFILE-05`](../testing/procedures/sync-panel-file-fetch.md) | Not built |
| SYNC-56 | The home refuses files outside the home folder and the user temporary folder, dot components under the home folder, symbolic links that leave those folders, special files (devices, sockets, FIFOs) without opening them, files not owned by the Horizon process user in either root, unsupported content bytes, files over 20 MiB and paths absent from panel output with one uniform refusal outcome. | [`PFILE-02`](../testing/procedures/sync-panel-file-fetch.md) | Pass |
| SYNC-57 | The hub relays panel file chunks without storing file bytes, refuses **View & approve** and revoked devices, enforces one active transfer per device, a rate limit and a timeout, and an away device sends no request to a home without the capability. | [`PFILE-04`, `PFILE-05`](../testing/procedures/sync-panel-file-fetch.md) | Pass |

### Panel file transfer

The new rows use the candidate based on `6c5f140fe`. The test procedure uses a home and an away device with synthetic files.

| ID | Requirement | Check | Status |
|---|---|---|---|
| SYNC-59 | An away device with Full access uploads one image or PDF of up to 20 MiB to a local panel. The home acknowledges each chunk through the hub. The home returns a generated path only after it saves the complete file in the private panel folder. | [PFILE-06](../testing/procedures/sync-panel-file-fetch.md) | Pass |
| SYNC-60 | A negotiated preview reads a supported file named in the panel output under its working folder or private upload folder. The home refuses other folders and another panel's uploads. The file setting applies to both operations. | [PFILE-06](../testing/procedures/sync-panel-file-fetch.md) | Pass |
| SYNC-93 | An away desktop sends each file that the person drops or pastes on a mirrored terminal panel to the home with the panel upload, and types the paths that the home saved, quoted as for a local drop. It never types a path of the away desktop into a mirrored panel. It declares `panel-file-transfer-v1`, sends one chunk for each reply, checks the size and the type of all files of a drop before the first send, accepts at most 8 files in one drop, shows the progress, and types nothing and shows the cause when a file fails. A device with **View & approve** sends nothing. A drop on a mirrored browser panel sends nothing and says that the browser runs on the home. | [`FDROP-01` to `FDROP-05`](../testing/procedures/sync-mirror-file-drop.md), `sync_upload_client_*`, `sync_subscriber_uploads_a_multichunk_file_and_reports_each_refusal`, `sync_file_drop_*` | Pass |
| SYNC-94 | On an away desktop, Ctrl+click or Cmd+click on a file path in a mirrored terminal panel opens a preview window and gets the file from the home with the panel file fetch. The away desktop does not give the path of the home to a program of its own. It sends the path that the panel shows, keeps the file in a private folder (mode `0700`, file mode `0600`) under a name that it makes from letters, digits, `-` and `_` and the suffix of the checked type, holds at most 16 files, and removes them when Horizon exits. The window shows the progress, then a PNG, JPEG, GIF or WebP picture that a worker thread decoded with limits on the picture size and on the memory, or a card for a PDF and for a picture that does not decode. From the window the person saves a copy to the Downloads folder under a name that replaces no file, gives the private copy to the program of the desktop for its type, or copies the home path. The away desktop starts no program without that click. The window shows the cause when the home refuses, the home has panel files off, the device has **View & approve** access or the home is offline. A `file://` link in a mirrored panel opens nothing and says why. A path that the terminal of the home wrapped onto more rows opens from each of its rows: the mirror does not record soft wraps, so the away desktop continues a path after each row that has text in its last column. The rules of the home for a fetch (`SYNC-60`) do not change. URLs and local panels open as before. | [`FOPEN-01` to `FOPEN-04`](../testing/procedures/sync-mirror-file-open.md), `sync_fetch_handle_reports_the_received_bytes_and_the_file_size`, `sync_file_open_*`, `sync_file_preview_*`, `picture_preview_*`, `sync_mirror_click_finds_a_path_that_continues_after_a_full_row`, `full_rows_join_*` | Pass |

### Device panels

| ID | Requirement | Check | Status |
|---|---|---|---|
| SYNC-61 | A home VNC device panel mirrors its live desktop frames on demand to a paired away device without exposing VNC credentials, host addresses or SSH targets, and falls back to a placeholder when the hub does not advertise `device-frames-v1`. | [`SYNC-UI-17`](../testing/procedures/sync-ui-v2.md), [`QUAL-02`](../testing/procedures/sync-v2-qualification.md) | Pass |
| SYNC-62 | A mirrored VNC device panel sends zero watch targets when off-screen, writes zero frame bytes to hub or subscriber SQLite stores, and stays out of terminal `SetSubscription` slots. | [`SYNC-UI-17`](../testing/procedures/sync-ui-v2.md), [`QUAL-02`](../testing/procedures/sync-v2-qualification.md) | Pass |
| SYNC-63 | A mirrored VNC device panel opens in **View only** mode by default, enables **Interact** only for a **Full access** viewer when the home panel is not read-only, and forwards pointer, scroll, key and text input only while **Interact** is on. | [`SYNC-UI-17`](../testing/procedures/sync-ui-v2.md) | Pass |

### Workspace layout presets

| ID | Requirement | Check | Status |
|---|---|---|---|
| SYNC-64 | The home workstation publishes each workspace layout preset (`Default`, `Rows`, `Columns`, `Grid`) in `WorkspaceSummary.layout`, and the away device shows the home preset as selected in the mirror workspace toolbar. | [`CTRL-08`](../testing/procedures/sync-control-states.md), `home_catalog_publishes_workspace_layout_preset_and_republishes_on_change`, `away_mirror_workspace_reflects_home_preset_and_gates_arrange_by_role` | Pass |
| SYNC-65 | An away device with the **Full access** role sends `ArrangeWorkspaceAction` to arrange a home workspace or switch it back to `Default`, and waits for the home summary. Protocol validation rejects invalid workspace IDs and `Unspecified` or unknown layout values; the hub refuses **View & approve** devices; the away toolbar disables layout controls for **View & approve**. | [`CTRL-08`](../testing/procedures/sync-control-states.md), `arrange_workspace_action_golden_wire_validation_and_unknown_oneof_rejection`, `home_exec_arrange_workspace_and_move_panel_preserve_preset`, `disabled_layout_toolbar_blocks_arrange_clicks_for_view_only_mirrors` | Pass |
| SYNC-66 | A remote `MovePanelAction` into or inside an arranged workspace keeps the layout preset by moving the panel to the target slot (matching local multi-slot drag order, with away mirror drags kept preview-only until drop) and resizing per preset rules. A remote `MovePanelAction` in a `Default` workspace keeps freeform placement. | `remote_move_panel_inside_arranged_workspace_swaps_slots_and_keeps_preset`, `remote_multi_slot_move_matches_local_drag_order`, `away_arranged_multi_slot_drag_is_preview_only_and_matches_local_drag_on_home`, `remote_move_panel_into_arranged_workspace_and_with_size_keeps_preset`, `remote_move_panel_in_default_workspace_moves_freely`, `home_exec_arrange_workspace_and_move_panel_preserve_preset` | Pass |
| SYNC-67 | Old-peer wire compatibility holds: unknown `WorkspaceLayoutPreset` values in `WorkspaceSummary` sanitize to `Unspecified`, older peers ignore `WorkspaceSummary.layout` and default missing presets to `Unspecified`, and older peers reject unknown `BoardAction` oneof variants cleanly. | `workspace_summary_layout_preset_golden_roundtrip_and_unknown_enum_sanitization`, `arrange_workspace_action_golden_wire_validation_and_unknown_oneof_rejection` | Pass |
| SYNC-74 | An away device with **Full access** sends the new position or size of a mirror panel to the home in `MovePanelAction` when the person releases the pointer. During the drag or the resize, and after the release until the home publishes that layout or for 3 seconds, a board summary does not move the panel back. | [`GEOM-01`, `GEOM-02`](../testing/procedures/sync-away-panel-geometry.md), `a_dragged_mirror_panel_ignores_stale_home_layouts_until_the_home_confirms`, `a_resized_mirror_panel_sends_its_size_and_keeps_it_until_the_home_confirms`, `a_released_hold_ends_when_the_home_confirms_or_times_out` | Pass |
| SYNC-75 | A headless home sets the rows and columns of each terminal from its panel size when that size changes, as a home window does. It calculates the grid in canvas points, so away devices with different screen resolutions get the same grid for the same panel. The grid has at most 500 rows and 1000 columns. A **Fit to this device** lease keeps its own size. | [`GEOM-02`](../testing/procedures/sync-away-panel-geometry.md), `a_resized_panel_gets_the_grid_of_its_new_size`, `a_huge_size_from_an_away_device_keeps_the_grid_within_the_sync_limits`, `a_size_from_an_away_device_resizes_the_home_grid` | Pass |

### Agent models

| ID | Requirement | Check | Status |
|---|---|---|---|
| SYNC-69 | A home publishes the model catalog of Claude Code, Codex and Agy from each agent's own command, or for Claude Code from the model list that Claude Code keeps for its own picker, and the hub relays it in `BoardSummary.agent_models`. A kind whose command fails has no catalog. Protocol validation refuses a model ID or an effort that the agent can read as an option, an unknown or non-agent kind, a duplicate kind or model, and a foreign node. | [`MODEL-01`](../testing/procedures/sync-agent-models.md), `agent_model_catalog_rejects_unsafe_ids_duplicates_foreign_owner_and_non_agent_kinds`, `hub_relays_agent_model_catalogs_and_replaces_them_on_the_next_publish`, `codex_catalog_keeps_listed_models_in_priority_order_with_ordered_levels`, `agy_catalog_groups_the_levels_of_one_model`, `claude_cache_catalog_keeps_names_sections_badges_and_named_levels`, `claude_cache_catalog_that_does_not_parse_gives_no_models`, `newest_claude_cache_catalog_file_wins_and_other_files_are_ignored`, `agent_model_picker_fields_are_capped_and_levels_follow_the_listed_efforts` | Pass |
| SYNC-70 | An away device with Full access changes the model and the effort of a Claude Code, Codex or Agy panel on the home with `SetAgentModelAction`. The home sends only catalog values, completes with `Delivered` after the agent's confirmation line and with `Refused` and a detail otherwise, and keeps the agent's default for new sessions. | [`MODEL-02`](../testing/procedures/sync-agent-models.md), `set_agent_model_action_accepts_catalog_values_and_refuses_option_like_or_spaced_text`, `home_model_switch_types_the_session_command_and_completes_on_the_agent_confirmation`, `home_model_switch_refuses_values_outside_the_catalog_and_missing_panels`, `home_model_switch_accepts_the_claude_switch_question_for_the_requested_model`, `home_model_switch_reports_a_kept_model_at_once`, `claude_switch_question_is_accepted_only_for_the_requested_model`, `claude_full_model_id_is_typed_and_confirmed_by_its_catalog_name`, `a_value_counts_only_as_a_whole_name`, `settings_go_back_byte_for_byte_when_only_model_keys_changed` | Pass |
| SYNC-77 | A home publishes the model ID and the effort level of the last request of each local Claude Code and Codex panel in `PanelSummary.agent_model` and `agent_effort`. It reads them from the agent's own transcript: the `api-request` records of the main conversation of Claude Code and the `turn_context` records of Codex. A side query or a subagent does not change them. Protocol validation clears a model ID or a level that the agent can read as an option. | [`MODEL-03`](../testing/procedures/sync-agent-models.md), `claude_main_request_and_codex_turn_name_the_model_and_effort`, `side_queries_other_records_and_bad_values_name_no_model`, `scan_jsonl_git_facts_follows_the_model_of_the_last_main_request_as_the_transcript_grows`, `panel_summary_keeps_a_valid_model_in_use_and_clears_an_unsafe_one` | Pass |

The check for SYNC-77 uses the candidate based on `b8adb0754`.

### Planned restart

| ID | Requirement | Check | Status |
|---|---|---|---|
| SYNC-72 | `horizon home restart --drain <duration>` writes a private restart notice and starts a drain. The home restarts in place, with the same process ID, when no agent panel works for 5 seconds or when the deadline passes. `--cancel` removes the notice, `--status` shows the deadline, the reason and the working agent panels, and a start or a stop of the home removes the notice. | [`DRAIN-01`, `DRAIN-02`, `DRAIN-04`](../testing/procedures/home-restart-drain.md), `drain_restarts_after_the_settle_time_or_at_the_deadline`, `control_socket_starts_reports_and_cancels_a_drain`, `restart_drain_waits_for_a_working_agent_until_the_deadline_and_stops_the_loop`, `horizon_home_restart_drains_reports_cancels_and_restarts_the_daemon_in_place` | Pass |
| SYNC-76 | Each Claude Code agent session of a home gets the text of a pending restart notice one time, at its next tool result or prompt. A notice that is not private gives no text. | [`DRAIN-03`](../testing/procedures/home-restart-drain.md), [`NOTICE-01`, `NOTICE-02`](../testing/procedures/restart-notice-hook.md), `store_round_trips_a_private_notice_and_delivers_once_per_session`, `store_refuses_unsafe_or_broken_notices`, `restart_notice_reaches_each_session_once_at_a_tool_result_or_prompt` | Not tested |
| SYNC-79 | After a planned restart, the home types a fixed wake prompt into each agent panel that worked during the drain and whose program ran on in its holder, when the agent is idle or done. A kept agent that still worked when the deadline ended the drain, a kept agent that works, and a program that Horizon started again, get no typed prompt. A wake list is used one time and not when it is older than 30 minutes. | [`DRAIN-05`](../testing/procedures/home-restart-drain.md), `wake_list_is_taken_once_and_checked`, `deadline_records_the_agents_that_still_work`, `restart_wake_types_the_prompt_only_into_a_kept_agent_that_is_ready`, `a_typed_prompt_gets_its_enter_after_the_timeout` | Not tested |
| SYNC-80 | After a planned restart, a relaunched Claude Code panel of the wake list gets the wake prompt as the seed of its resumed session, one time, when it has **Continue work after restart** on and the rules of a resume brief allow a seed (Linux, default command, attached work hooks, a session ID, a place in the restore budget) and no resume brief or question applies. Without the opt-in it gets no wake. | [`DRAIN-06`](../testing/procedures/home-restart-drain.md), `a_wake_seed_needs_attached_hooks_and_capacity_and_yields_to_a_brief`, `only_a_restored_claude_session_under_the_opt_in_wakes`, `a_relaunched_panel_of_the_wake_list_takes_the_seed_one_time`, `restored_panels_take_the_seed_wake_that_the_bootstrap_arms` | Not tested |
| SYNC-81 | While a planned restart of a home is pending, the home publishes its deadline and its reason in `NodePublish.pending_restart`, and the next publish after the restart starts or after a cancel leaves the field out. The hub keeps the value in the row of the node until the next publish or registration of that node, and sends it in `NodeSummary.pending_restart`. Protocol validation drops a value without a deadline and makes the reason one line of at most 200 characters. An away device that shows the board of an online home shows the restart of that home only: `Restarts in N min` in its Device Sync chip and the deadline and the reason in its Device Sync window. On the Local board, the window shows the restart of the home that its home row opens. A reader without the field ignores it. | [`DRAIN-07`](../testing/procedures/home-restart-drain.md), `pending_restart_is_bounded_and_dropped_without_a_deadline`, `hub_relays_the_pending_restart_of_a_node_and_clears_it_on_a_new_session_or_publish`, `texts_name_the_time_left_and_the_reason`, `only_the_named_online_node_gives_its_restart`, `a_pending_restart_replaces_the_reading_on_the_home_board_only`, `the_catalog_names_the_pending_restart_until_it_ends`, `an_away_device_shows_the_pending_restart_of_its_online_home` | Not tested |
| SYNC-82 | A Pi panel that Horizon starts with its own `pi` command loads the Horizon Pi extension with `pi -e`, directly after `pi`. The extension reports the start, the tool results and the end of each Pi run to the work hook, so the attention state of the panel and the drain of a planned restart see the open turn. Each Pi session gets the text of a pending restart notice one time, steered into the run before its next model request. A Pi panel with a custom command gets no extension. | [`NOTICE-03`](../testing/procedures/restart-notice-hook.md), `pi_launch_with_its_own_command_loads_the_extension_before_the_message`, `pi_extension_events_open_and_close_the_turn_and_take_the_notice`, `a_pi_ledger_from_the_extension_makes_the_panel_work_and_rest`, `dedicated_plugin_preserves_hook_identity_without_embedded_host_paths` | Not tested |
| SYNC-83 | Each Horizon of a user adds its own group to eight events of the Codex user hooks file and its own trust entry for each group to the Codex `config.toml`, and keeps every other byte of both files, under its own lock. The groups report the turns of a Codex panel to the work hook, so the attention state of the panel and the drain of a planned restart see the open turn, and are inert outside a Horizon Codex panel. Each Codex session gets the text of a pending restart notice one time, at its next prompt or tool result. The last Horizon that exits removes the groups that no other group follows and their trust, unless a holder keeps its agent programs. | [`NOTICE-04`](../testing/procedures/restart-notice-hook.md), `the_last_horizon_removes_its_groups_and_trust_and_keeps_the_other_bytes`, `a_horizon_group_that_another_group_follows_stays_with_its_trust`, `files_that_horizon_cannot_read_stay_unchanged`, `the_hook_command_is_inert_outside_a_horizon_codex_panel`, `horizon_entries_come_and_go_and_keep_the_other_bytes`, `the_hash_matches_the_codex_rule`, `nested_members_and_array_elements_keep_the_other_bytes`, `codex_hooks_open_and_close_the_turn_and_take_the_notice_once`, `codex_launch_reports_through_its_user_hooks_without_changing_the_command` | Not tested |
| SYNC-84 | Each Horizon of a user writes its own `horizon` hook set into the Agy user hooks file `~/.gemini/config/hooks.json` and keeps every other byte of the file, under the Agy configuration lock. The set reports the model calls and stops of an Agy panel to the work hook, so the attention state of the panel and the drain of a planned restart see the open turn, and is inert outside a Horizon Agy panel. Each Agy conversation gets the text of a pending restart notice one time, as a system message before its next model call. The last Horizon that exits removes the set, unless a holder keeps its agent programs. | [`NOTICE-05`](../testing/procedures/restart-notice-hook.md), `the_last_horizon_removes_its_hook_set_and_keeps_the_other_bytes`, `a_held_horizon_keeps_the_hook_set_and_a_created_file_goes_away`, `a_file_that_horizon_cannot_read_stays_unchanged`, `the_hook_command_is_inert_outside_a_horizon_agy_panel`, `a_new_member_follows_the_others_and_keeps_their_bytes`, `the_first_model_call_opens_a_turn_and_stop_closes_it`, `agy_hooks_open_and_close_the_turn_and_inject_the_notice_once`, `agy_launch_reports_through_its_user_hooks_without_changing_the_command` | Not tested |

### Machine activity

| ID | Requirement | Check | Status |
|---|---|---|---|
| SYNC-87 | A home publishes `MachineSummary.started_at_ms` (field `10`, from `machines.json` `started_at_millis`, `0` when unknown) and `MachineSummary.last_agent_activity_ms` (field `11`, newest real agent activity on that machine, `0` when unknown). A first agent observation does not count as activity, and per-machine activity survives after an agent exits. The home republishes when either value changes without per-second floods. Protocol validation clamps values further in the future than `MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS` (`300_000` ms) to `0`. Away devices treat both fields as display hints and never compute billing from them. Older peers ignore both fields. | [`MACH-ACT-01`..`MACH-ACT-04`](../testing/procedures/sync-machine-activity.md), `machine_summary_activity_timestamps_roundtrip_clamp_future_and_old_peer_compat`, `hub_relays_machine_activity_timestamps_and_clamps_future_values`, `publisher_republishes_machine_activity_timestamps_when_changed`, `home_collect_sync_machines_tracks_start_time_and_real_agent_activity_without_flooding` | Pass |

### Folder listing

| ID | Requirement | Check | Status |
|---|---|---|---|
| SYNC-88 | The hub advertises `folder-list-v1` and relays `FolderListRequest` only from a connected away device with the **Full access** role to a connected node that advertised `folder-list-v1`. It refuses **View & approve** devices with `RoleDenied`, rejects node sessions, enforces one in-flight request per device, a rate limit, and a timeout to `Unavailable`, routes each `FolderListReply` only to the asking device in RAM, and drops unknown replies. | [`FLIST-01`, `FLIST-02`](../testing/procedures/sync-folder-list.md), `sync_folder_list_messages_and_capability_round_trip`, `sync_folder_list_validation_rejects_malformed_requests`, `sync_folder_list_validation_rejects_malformed_replies`, `sync_folder_list_hub_routes_only_to_asker_and_drops_unknown_replies`, `sync_folder_list_hub_refuses_view_and_approve_and_node_sessions`, `sync_folder_list_hub_enforces_capability_inflight_rate_and_timeout`, `sync_folder_list_queued_request_expires_with_its_route` | Pass |
| SYNC-89 | A home node lists one level of one directory off the UI thread and off the publisher loop with a time limit, returning directory names only (sorted case-insensitively, up to 500 entries with `truncated`, skipping names over 255 bytes or invalid UTF-8, marking `.git` folders, hiding dot folders unless asked), confining canonicalized paths and symbolic links to the user home folder, and populating up to 12 deduplicated existing `recent` folders inside the home folder on empty-path requests only. | [`FLIST-03`](../testing/procedures/sync-folder-list.md), `sync_folder_list_lists_only_directories_sorted_with_hidden_and_git_flags`, `sync_folder_list_truncates_at_500_sorted_entries`, `sync_folder_list_enforces_home_confinement_and_symlink_rules`, `sync_folder_list_reports_not_found_and_not_a_directory`, `sync_folder_list_recent_is_bounded_deduped_inside_home_and_only_on_empty_path`, `sync_folder_list_worker_service_runs_off_thread_and_returns_reply` | Pass |

## Out of scope

- Browser panel content. See
  [issue #2143](https://github.com/peters/horizon/issues/2143). SYNC-07 covers
  the placeholder only.
- Network impairment benchmarks. See
  [the qualification procedure](../testing/procedures/sync-v2-qualification.md).
- The hub and its trust boundary. See
  [the hub guide](../guides/sync-hub.md) and
  [the hub trust boundary](../review/trust-boundaries/sync-hub.md).

## Rules for a change to sync

1. Before you change sync, read this contract and find the requirements that
   your change touches.
2. Run the checks of those requirements before and after the change.
3. If a requirement with the status Pass fails after the change, the change is
   not ready.
4. When a change makes a requirement pass, add an automatic test where a test
   can cover it. Catalog data (order, layout, published items) needs no display.
5. Update the status and the commit in this document in the same pull request.
