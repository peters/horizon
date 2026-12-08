# Conversation contract

This document is the contract of the conversation view of an agent panel. Each
requirement has an ID, a check and a status. The design is in
[the conversation view record](conversation-view.md).

A change to the conversation view must keep each requirement that has the
status Pass. A change that makes a requirement pass must add its check and
update its status here.

## Status values

| Status | Meaning |
|---|---|
| Pass | The check ran on the commit in the status column and agreed. |
| Fail | The check ran and did not agree. |
| Not built | Horizon has no function for this requirement. |
| Not tested | The function exists, but no check ran. |

## Check values

| Check | Meaning |
|---|---|
| `CV-nn` | A task of [the conversation view procedure](../testing/procedures/conversation-view.md). |
| A test name | An automated test of the workspace. |

## Requirements

### Views

| ID | Requirement | Check | Status |
|---|---|---|---|
| CONV-01 | An agent panel of each of the seven agent kinds opens in the Conversation view when the flag is on. A shell, SSH or command panel has no view control. | `CV-01`, `panel_view_defaults_and_toggles_by_kind_and_flag`, `flag_on_shows_control_on_agent_panel_and_hides_on_shell_panel`, `all_seven_agent_kinds_open_in_conversation_and_non_agent_panels_hide_control` | Pass |
| CONV-02 | The segmented control in the title bar, the command palette action, and a user-bound shortcut change the view of the focused panel in one frame. | `toggle_view_by_titlebar_click_palette_and_bound_shortcut`, `CV-02` | Pass |
| CONV-03 | A change of view does not change the size of the terminal and writes nothing to the agent. | `toggle_view_by_titlebar_click_palette_and_bound_shortcut`, `switching_view_keeps_terminal_size_and_writes_nothing_to_pty`, `CV-02` | Pass |
| CONV-04 | Horizon keeps each panel's view and the remembered view for each agent kind through a restart. A new agent panel opens in the stored view of its kind while existing panels keep theirs, fallbacks and defaults write nothing, non-agent panels have no entry, and with the flag off stored choices stay unread and unchanged. | `CV-03`, `runtime_state_round_trips_panel_view_and_migrates_legacy_snapshots`, `view_override_round_trips_through_runtime_state_snapshot`, `conversation_view_preferences_round_trip_migrate_and_filter_non_agents`, `switching_view_remembers_choice_per_kind_for_new_panels_without_changing_existing_panels`, `restart_preserves_per_panel_views_and_per_kind_choices`, `flag_off_keeps_remembered_views_unread_and_untouched`, `fallback_and_programmatic_default_never_write_remembered_view` | Pass |
| CONV-05 | With the flag off, each panel shows the terminal and no view control, and no shortcut, palette command, or settings row changes, as before the feature. | `flag_off_hides_view_control_renders_terminal_and_never_starts_worker`, `flag_off_keeps_remembered_views_unread_and_untouched`, `browser_panel_receives_ctrl_shift_t_when_unbound_or_conversation_view_flag_off`, `settings_store_from_before_conversation_view_keeps_custom_ctrl_shift_t_and_leaves_toggle_unbound`, `action_commands_gate_toggle_conversation_view_and_allow_unbound_shortcut`, `toggle_conversation_view_shortcut_is_hidden_when_flag_off_and_refuses_duplicates_when_on`, `CV-04` | Pass |
| CONV-06 | If the reader finds no conversation, the panel shows the terminal and one line in the view control tooltip with the reason. | `fallback_reasons_fall_back_to_terminal_and_explain_in_tooltip`, `alternate_screen_round_trip_falls_back_to_terminal_and_restores_same_ids`, `CV-05` | Pass |

### Reader

| ID | Requirement | Check | Status |
|---|---|---|---|
| CONV-07 | For each recorded terminal file, the reader gives the expected blocks: kinds, order, IDs and text. | `cargo nextest run -p horizon-conversation`, `all_fixtures_match_expected_json`, `document_snapshots_match_all_fixtures`, `all_conversation_fixtures_match_through_real_200x50_terminal`, `all_conversation_fixtures_match_through_real_60x50_terminal`, `CV-18`, `CV-19` | Pass |
| CONV-08 | The reader finds the messages of the person, the text of the agent, the tool calls and the status line for each of the seven agent kinds with a real agent. | `CV-10` | Not built |
| CONV-09 | A block above the first changed line keeps its ID and its content after a new reader pass. | `blocks_above_changed_line_keep_stable_id_and_content`, `appending_output_to_last_answer_produces_single_block_delta_and_bumps_revision`, `base_line_stays_stable_across_5000_lines_and_history_eviction`, `column_resize_200_to_60_to_200_preserves_lines_base_line_and_block_ids`, `history_eviction_mid_wrapped_line_drops_partial_prefix_and_keeps_base_line_stable`, `rows_grow_with_less_equal_and_more_history_preserves_ids_and_wrapped_boundary`, `rows_shrink_cursor_top_middle_and_bottom_preserves_ids_and_wrapped_boundary`, `columns_change_and_rows_plus_columns_change_together_preserve_ids_with_wrapped_boundary`, `history_at_limit_while_resizing_rows_and_columns_preserves_surviving_ids`, `clear_screen_clear_scrollback_and_reset_follow_transition_table`, `alternate_screen_enter_resize_inside_and_leave_preserves_ids`, `empty_terminal_across_resizes_and_alt_screen_keeps_base_line_zero`, `randomized_200_step_sequences_match_full_grid_model_and_preserve_ids`, `CV-11`, `CV-19` | Not tested |
| CONV-10 | Plain text from the terminal keeps each character through the Markdown step, also `*`, `_`, `\|`, `` ` ``, `#`, `<` and `[`. | `escape_preserves_random_unicode_as_plain_paragraphs`, `escape_neutralizes_markdown_line_starts_and_punctuation`, `person_blocks_preserve_plain_text_without_markdown_injection`, `unmarked_agent_prose_never_injects_block_structure_or_links` | Pass |
| CONV-11 | A table, a code block, a list, a task list, a quote and a heading from each agent kind become the matching block. | `document_snapshots_match_all_fixtures`, `structured_agent_elements_build_expected_nodes`, `CV-12`, `CV-18` | Not tested |
| CONV-12 | Input above a limit (lines, blocks, text length, table size, nesting depth, question text and options, preview lines) is cut. The reader does not stop and does not use more memory than the limit permits. | Reader: `reader_enforces_line_run_and_window_limits`, `reader_enforces_block_limit`, `line_format_enforces_block_and_window_limits`, `boxed_enforces_block_and_window_limits`, `reader_enforces_text_byte_limit`, `line_format_enforces_text_byte_and_status_limits`, `boxed_enforces_text_byte_and_status_limits`, `reader_enforces_table_column_limit`, `reader_enforces_table_row_limit`, `line_format_and_boxed_enforce_table_column_and_row_limits`, `reader_enforces_nesting_depth_limit`, `line_format_and_boxed_enforce_nesting_depth_limit`, `reader_enforces_question_text_and_option_text_limits`, `reader_enforces_question_option_count_limit`, `reader_enforces_preview_line_limit`, `line_format_and_boxed_enforce_preview_line_limit`, `reader_enforces_inline_run_and_paragraph_row_limits`, `line_format_and_boxed_enforce_inline_run_and_paragraph_row_limits`, `reader_2000_lines_max_osc8_link_stays_bounded_in_time_and_memory`, `reader_2000_lines_4096_distinct_sgr_cells_stays_bounded_in_time_and_memory`, `reader_never_panics_on_fixture_prefixes_or_random_bytes`. Extraction: `extraction_preserves_styles_wide_chars_combining_marks_and_osc8_links`, `logical_line_exceeding_cell_cap_is_cut_once_and_tail_is_skipped`, `snapshot_enforces_max_links_per_snapshot_limit`, `bounded_worker_queue_refuses_excess_distinct_panels`, `max_history_24k_x_200_rows_read_under_lock_stays_bounded_for_every_operation`, `max_history_24k_x_200_column_resize_lock_hold_time_meets_budget`, `column_resize_with_anchor_outside_bound_restarts_monotonically_with_valid_document`. Markdown step: `trust_table_of_500_columns_is_bounded`, `trust_nesting_depth_200_is_flattened_without_panic`, `trust_one_mib_paragraph_is_cut_to_text_limit`, `trust_unclosed_fence_is_bounded_and_no_panic`. Document step: `document_enforces_every_limit_through_reader_and_raw_inputs`, `random_raw_documents_never_panic_and_always_validate` | Pass |
| CONV-13 | One reader pass of 2,000 lines takes less than 5 ms in a release build. | `CV-54` (release run of `reader_2000_line_family_passes_meet_timing_budget`, which asserts 5 ms in a release build for each reader family). CI proves only a 100 ms guard with the same test. | Not tested |

### Drawing

| ID | Requirement | Check | Status |
|---|---|---|---|
| CONV-14 | The conversation agrees with the design in the dark theme and in the light theme: the person bubble, prose, headings, lists, task lists, quotes, code with colors, tables and links. | `CV-20`, `conversation_view::tests::all_block_kinds_render_without_panic_in_dark_and_light`, `conversation_view::tests::all_framed_blocks_match_column_width_exactly` | Not tested |
| CONV-15 | The text column is at most 720 points wide and in the center of the panel, also in a panel 2,000 points wide. | `CV-21`, `conversation_view::contract_tests::column_width_is_capped_at_720_and_centered_across_widths_and_zooms` | Not tested |
| CONV-16 | Text is sharp at each canvas zoom from 50 % to 200 %. | `CV-22`, `conversation_view::tests::zoom_levels_from_50_to_200_percent_rekey_cache_cleanly` | Not tested |
| CONV-17 | A run of tool calls shows as one row with the number of calls. A click opens and closes the list. The setting shows each call as a row. | `CV-23`, `conversation_view::contract_tests::tool_run_click_toggles_open_and_closed_and_respects_default_setting` | Not tested |
| CONV-18 | The status line stays in one fixed place above the composer and does not move the conversation. | `CV-24`, `conversation_view::contract_tests::status_line_is_single_line_fixed_height_pinned_below_scroll_with_ellipsis` | Not tested |
| CONV-19 | The view follows new output when it is at the end. After a scroll up it stays, and **Jump to live** returns to the end. | `CV-25`, `conversation_view::contract_tests::tail_follow_scroll_stay_and_jump_to_live_button` | Not tested |
| CONV-20 | A person can select text across blocks and copy it. **Copy** on a code block copies the code only. | `CV-26`, `conversation_view::tests::drag_selection_and_copy_work_in_prose_and_code` | Not tested |
| CONV-21 | A click on an `https` link opens it. A link with another scheme does not open. | `CV-27`, `conversation_view::tests::link_filter_accepts_only_clean_https_urls`, `conversation_view::contract_tests::clicking_https_link_emits_action_and_non_https_link_does_not` | Not tested |

### Composer

| ID | Requirement | Check | Status |
|---|---|---|---|
| CONV-22 | `Enter` sends and `Shift+Enter` adds a line. The field grows to 8 lines, then scrolls. | `CV-30`, `conversation_composer::tests::shortcuts::enter_submits_and_shift_enter_inserts_newline_through_widget`, `conversation_composer::tests::field_grows_up_to_eight_lines_then_scrolls`, `app::panels::conversation_composer_tests::send_single_line_multiline_control_bytes_paste_and_delayed_enter`, `app::panels::conversation_composer_tests::delayed_enter_drops_with_reason_when_terminal_state_changes_after_paste`, `horizon_core::panel::conversation::tests::composer::property_submit_never_emits_bare_enter_unless_state_accepts_free_text`, `horizon_core::panel::conversation::tests::composer_replay::all_seven_agent_kinds_complete_plain_prompt_paste_then_enter_through_real_reader`, `horizon_core::panel::conversation::tests::composer_replay::plain_prompt_negative_state_change_drops_enter_and_restores_draft` | Pass |
| CONV-23 | A message of one line arrives at the agent as that line. A message of more than one line arrives as one paste with each line. | `CV-31`, `horizon_conversation::composer::tests::sanitize_and_plan_submit_bytes_prevent_bracketed_paste_breakout`, `horizon_core::panel::conversation::tests::composer::submit_plan_respects_bracketed_paste_mode_and_control_byte_sanitization`, `horizon_core::panel::conversation::tests::composer_replay::all_seven_agent_kinds_complete_plain_prompt_paste_then_enter_through_real_reader`, `app::panels::conversation_composer_tests::send_single_line_multiline_control_bytes_paste_and_delayed_enter` | Pass |
| CONV-24 | A file from the picker, a file dropped on the panel and an image from the clipboard become tiles. At most 10 files of at most 20 MB each are accepted. | `CV-32`, `horizon_conversation::composer::tests::size_and_count_limits_are_enforced`, `conversation_composer::tests::drops::host_drop_attaches_without_egui_pointer_and_paste_attaches_when_focused`, `conversation_composer::tests::drops::two_composers_host_offers_drop_to_one_only`, `conversation_composer::tests::drops::host_drop_refusals_over_limits_keep_draft`, `app::panels::conversation_composer_tests::file_drop_routes_to_right_panel_enforces_limits_and_clipboard_image_stages` | Not tested |
| CONV-25 | A send with files puts the paths before the text, and the agent reads the files. | `CV-33`, `horizon_conversation::composer::tests::plan_submit_bytes_places_attachment_paths_before_text`, `app::panels::conversation_composer_tests::file_drop_routes_to_right_panel_enforces_limits_and_clipboard_image_stages` | Not tested |
| CONV-26 | `/` opens the command list of the agent, and a choice writes the command into the agent. | `CV-34` | Not built |
| CONV-27 | The model control shows the model and the effort level and changes them. | `CV-35` | Not built |
| CONV-28 | While the agent works, the send button is a stop button that interrupts the agent. | `CV-36`, `conversation_composer::tests::stop_button_only_appears_while_working_and_emits_interrupt`, `horizon_core::panel::conversation::tests::composer::interrupt_bytes_match_agent_kind_and_state`, `horizon_core::panel::conversation::tests::composer_table::decision_table_covers_every_state_and_key_cell`, `app::panels::conversation_composer_tests::send_while_working_keeps_draft_with_reason_and_stop_sends_interrupt` | Pass |
| CONV-29 | With an empty field, `Esc`, `Shift+Tab` and `Ctrl+C` go to the agent. With text in the field they edit the field only. | `CV-37`, `horizon_conversation::composer::tests::empty_field_forwards_esc_shift_tab_and_ctrl_c_to_agent`, `conversation_composer::tests::shortcuts::empty_field_forwards_esc_shift_tab_and_ctrl_c_and_non_empty_does_not`, `conversation_composer::tests::shortcuts::macos_ctrl_c_interrupts_empty_field_while_cmd_c_always_copies`, `horizon_core::panel::conversation::tests::composer_table::decision_table_covers_every_state_and_key_cell`, `app::panels::conversation_composer_tests::send_while_working_keeps_draft_with_reason_and_stop_sends_interrupt` | Pass |
| CONV-30 | A permission prompt shows as a card with the full command. The keys `1`, `2` and `3` and the buttons answer it. | `CV-38` | Not built |
| CONV-31 | A question of Claude Code shows as a card, and the answer arrives at the agent. | `CV-39`, `conversation_composer::tests::question_card_answers_with_digit_key_when_asking`, `horizon_core::panel::conversation::tests::composer::question_card_planners_cover_single_multi_review_and_tabs`, `horizon_core::panel::conversation::tests::composer::reviewer_cases_refuse_free_text_on_review_fallback_and_digit_above_nine`, `horizon_core::panel::conversation::tests::composer_table::decision_table_covers_every_state_and_key_cell`, `horizon_core::panel::conversation::tests::composer_replay::claude_question_card_fixtures_replay_free_text_through_real_reader`, `horizon_core::panel::conversation::tests::composer_replay::claude_question_card_fixtures_replay_click_key_multiselect_skip_escape_and_refusals`, `horizon_core::panel::conversation::tests::composer_replay::claude_question_card_negative_state_change_drops_enter_and_restores_draft`, `app::panels::conversation_composer_tests::question_cards_answer_by_click_and_key_for_single_multi_review_and_free_text`, `app::panels::conversation_composer_tests::question_without_free_text_refuses_typed_submit_and_keeps_draft` | Pass |

### Images and embeds

| ID | Requirement | Check | Status |
|---|---|---|---|
| CONV-32 | An image that the agent makes or that the person attaches shows in the conversation at the correct aspect ratio. The space is reserved before the image is there. | `CV-40`, `horizon_conversation::embeds::tests::finds_embeds_from_attached_markers_across_agent_kinds_and_bounds_count`, `horizon_conversation::embeds::tests::finds_only_image_embeds_in_tool_calls_and_results_and_bounds_count`, `horizon_conversation::embeds::tests::sent_file_markers_parse_each_part_multiple_in_line_and_keep_surrounding_prose`, `horizon_core::conversation_assets::tests::resolve::agent_sent_files_allows_agent_marker_outside_cwd_and_refuses_person_tool_quote_and_symlink_escape` | Not built |
| CONV-33 | An image is decoded off the UI thread and only when its block is in view. The texture memory stays below the budget. | `CV-41`, `horizon_core::conversation_assets::tests::worker::worker_probes_header_decodes_and_wakes_only_on_completion`, `horizon_core::conversation_assets::tests::worker::drop_with_full_queue_of_slow_jobs_returns_promptly_runs_no_more_jobs_and_exits_cleanly` | Not built |
| CONV-34 | An embed of an unknown kind shows the file name and **Open**. | unit tests, `CV-42` | Not built |
| CONV-35 | Horizon makes no network request because of the content of a conversation. | `CV-43`, `horizon_conversation::embeds::tests::syntax_validation_rejects_urls_network_paths_and_control_or_bidi_chars`, `horizon_core::conversation_assets::tests::resolve::refuses_traversal_symlink_escape_urls_control_bidi_and_huge_files`, `horizon_conversation::markdown::trust_remote_and_file_images_become_plain_text_never_embed` | Not tested |

### Performance

| ID | Requirement | Check | Status |
|---|---|---|---|
| CONV-36 | 12 conversation panels in view with no change add less than 0.5 ms for each frame in total. | `CV-50` | Not built |
| CONV-37 | One panel that streams an answer adds less than 1 ms for each frame. | `CV-51` | Not built |
| CONV-38 | A scroll through a conversation of 10,000 blocks has no frame above the frame budget. | `CV-52` | Not built |
| CONV-39 | A pointer move outside a conversation does no work in the conversation. An idle window does not repaint. | `CV-53` | Not built |

### Away devices

| ID | Requirement | Check | Status |
|---|---|---|---|
| CONV-40 | A home workstation with `conversation-v1` sends the blocks of a panel to an away device that asks for them. The away device shows the same blocks in the same order. | `CV-60` | Not built |
| CONV-41 | A change at the home workstation arrives as the changed blocks only. | `CV-61`, unit tests | Not built |
| CONV-42 | If one side does not have the capability, the away device shows the terminal mirror as before. | `CV-62` | Not built |
| CONV-43 | A message from the composer of an away device arrives at the agent as the same bytes as from the desktop. | `CV-63`, unit tests | Not built |
