# ADR for session tokens and helpers

Accepted on 2026-12-28. This decision applies to local agent panels on Linux
and macOS.

## Context

Horizon showed only the context size of the last request of an agent session.
A person could not see which session used the most tokens across all requests.

An agent session can also start other agents ("helpers" or subagents). Horizon
showed only a background count at the end of a turn. A person could not see
which helpers ran, how long ago they gave a sign, or how many tokens they
used.

Claude Code stores the main transcript in `<project>/<session>.jsonl`. A
resumed or forked session copies older parent records into the new file with
the old `sessionId`. Claude Code stores helper transcripts in
`<project>/<session>/subagents/` and in nested folders such as
`workflows/<run>/`. Each helper has an `agent-<id>.jsonl` file and an optional
`agent-<id>.meta.json` file. Codex stores main-session `token_count` events
and `session_meta` records in its rollout JSONL file, and stores spawn edges
and child thread rows in its SQLite state database. Other agent kinds, such as
Antigravity and Pi, do not expose compatible session token or helper records.

## Decision

1. **Report known sources only; report unknown sources as not known.**
   Horizon reads helpers for `Claude` and `Codex` panels only. For Antigravity
   and all other agent kinds, the lookup returns `None` ("not known"), never
   zero. A Codex state database without the `thread_spawn_edges` table also
   returns `None`.
2. **Share saturating token totals in `agent_work/tokens.rs`.** `TokenTotals`
   holds `input`, `cache_write`, `cache_read`, and `output` counts with
   saturating sums and `new_tokens` (`input + cache_write + output`). Both
   main-session totals and helper totals use this type. Horizon shows no price,
   because price tables go stale and subscriptions have none.
3. **Count main-session tokens in the existing transcript scan in memory only.**
   `SessionTokenTracker` (`agent_work/session_tokens.rs`) runs inside the
   existing `JsonlGitScanState` scan in `agent_work/repository.rs`, not in a
   second reader. `PanelGitFacts` carries `tokens: Option<TokenTotals>` and
   `tokens_complete: bool` (`false` until a pass reaches the end of the file).
   - **Claude Code:** Add `input_tokens`, `cache_creation_input_tokens`,
     `cache_read_input_tokens`, and `output_tokens` one time for each request.
     Request identity uses `requestId`, else `message.id`. Keep the newest
     request separate, replace its counts while the identity stays the same,
     and commit it when the identity changes. Ignore sidechain records
     (`isSidechain: true`), `recordType` records, and records whose `sessionId`
     does not match the file stem.
   - **Codex:** Add `payload.info.last_token_usage` of a `token_count` event
     each time that `payload.info.total_token_usage` changes. Set `input` to
     `input_tokens - cached_input_tokens` (saturating), `cache_read` to
     `cached_input_tokens`, and `output` to `output_tokens`. Codex writes the
     same total more than once, and a repeat adds nothing. Horizon does not
     show the running total: it starts with the total of the parent when Codex
     copies a conversation, and it goes down when the person goes back in the
     conversation or when the context is full.
     Codex writes the copied records of a parent in one burst at the start of
     the file. Do not count a `token_count` event in the first second after the
     first `session_meta` record. No request ends in that time: in a check of
     more than 10,000 session files, each burst ended in 0.11 seconds, and the
     fastest request ended after 1.14 seconds. Read the start time from the
     4 KiB prefix when the `session_meta` line is above the limit of the scan.
     Codex can also continue a session without copied records, and then repeat
     the total of the parent before the first own request ends. So the first
     total in a file counts only after an own output: an answer, a reasoning
     record or a tool call. Horizon has a list of these kinds, because Codex
     also writes other records before the model answers, for example a snapshot.
     Codex writes an output as a `response_item` record and as an
     `item_completed` event. Read both: in about 1 of 10 checked main sessions,
     only the event came before the first count. `codex_counts.rs` has these
     rules for sessions and for helpers.
   - **Unsupported agent kinds:** Antigravity, Pi, and all other agent kinds
     keep `tokens` as `None` and `tokens_complete` as `false`.
4. **Classify Claude Code helpers from parent liveness, metadata, record
   state, and age.** A helper is `Ended` when `meta.json` sets `finished: true`,
   when the parent session does not live, or when the last `user`, `assistant`,
   or `result` record closed the turn (`assistant` with `stop_reason`
   `end_turn` or `stop_sequence`, or `result`). Otherwise work is open: the
   helper is `Running` when the file changed in the last 60 minutes, and
   `Unknown` when it is older. A helper that answered and then receives a new
   `user` record becomes `Running` again.
5. **Classify Codex helpers from parent liveness and `updated_at_ms`, and
   subtract the copied parent base from `tokens_used`.** The `status` column
   stays `open` on most old rows, so Horizon ignores it. A Codex helper is
   `Running` when the parent session lives and `updated_at_ms` is in the last
   10 minutes, and `Ended` otherwise.
   When Codex copies the conversation of the parent into a helper,
   `threads.tokens_used` starts with the total of the parent. `codex_base.rs`
   reads the rollout file line by line with the 64 KiB line limit. It stops at
   the first `token_count` event of an own request. That event is at or after
   one second from the first `session_meta` line. Its total is different from
   the newest total before it, because Codex also writes events that only
   repeat a total. When the file has no total before it, the helper must have an
   own output first (step 3). The inherited base is
   `total_token_usage.total_tokens - last_token_usage.total_tokens`
   (saturating), which works both with and without copied records. Helper
   tokens are `tokens_used - base` in `input`, so only the total is correct
   for a Codex helper. When no own `token_count` exists yet, when
   `tokens_used` is below the base, or when `rollout_path` or `tokens_used` is
   absent, the tokens are not known (`None`). The helper row still shows.
   Horizon caches each known base in memory by helper ID and never opens that
   file again. When the base is not known yet, Horizon keeps the byte offset.
   It reads again only when the size or time of the file changed or the
   previous pass stopped at the budget. Horizon accepts only a `rollout_path`
   under `<home>/.codex/sessions` or `<home>/.codex/archived_sessions`
   without `..`. It opens only regular files of the same user with
   `open_regular_owned`, and writes no database path to a log.
6. **Sanitize untrusted helper names and bound output rows.** For Claude Code,
   Horizon picks `name`, else `description`, else `agentType`, else the file
   ID. For Codex, Horizon picks `agent_nickname`, else `agent_role`, else the
   row ID. Sanitization collapses whitespace to one line, removes control and
   Unicode direction characters, and caps the result at 80 characters. Output
   rows list all `Running` helpers, then all `Unknown` helpers, then the 20
   newest `Ended` helpers, up to 64 rows total. All ended helpers count toward
   `ended_count` and `ended_tokens`.
7. **Keep all scans bounded, incremental, and off the UI thread.** The
   `AttentionWorker` reads helper files only for open panels. It lists each
   Claude Code `subagents/` folder at most every 10 seconds, up to 3 folder
   levels and 2,000 entries, with no symbolic links and regular files of the
   same user only. It reads from the last byte offset up to 16 MiB per session
   in one pass, reuses the 64 KiB line limit and `requestId` or `message.id`
   deduplication rules, and sets `complete` to `false` until all bytes are
   read or when limits truncate discovery. A pass with less than one full line
   of budget left does not start on the next file, because it would cut a
   normal line. A Claude Code helper has no row until its file is read to the
   end one time, because the start of a file does not show a later answer.
   Codex helper base scans share one 16 MiB per-session per-pass budget. They
   scan `Running` and `Unknown` helpers first, then the newest `Ended`
   helpers. They set `complete` to `false` only while a helper waits for the
   budget, not when a file reaches the end without an own `token_count`.
   Unchanged files and unchanged Codex databases are not opened again. A
   shrunk or replaced file resets to byte 0. Nothing writes to disk, and no
   helper text enters a field except the name.
8. **Draw cached models in the desktop Details drawer.** For local agent
   panels, the drawer shows one **Tokens** line formatted with
   `format_context_tokens`. It shows `41.2M (1.9M new)` when complete, plus
   `and helpers 12.0M` when helpers hold tokens. It shows `counting` while a
   scan did not reach the end of the file, and `not known` for Antigravity,
   Pi, or sessions with no usage. Non-agent panels omit **Tokens**. `AttentionState`
   builds `HelpersReadout` only when worker helper facts change. The activity
   time in it has steps of 15 seconds, so a busy helper does not ask for a frame
   on each write. Frames with a closed drawer do no work. When a session has
   helpers, the drawer shows one **Helpers** part with active counts (such as
   `2 run now`), active names and ages (such as `no sign for 2 h`), ended
   counts (such as `18 ended`), and compact tokens (such as `1.2M`).

## Verification

| Check | Expected result | Test |
| --- | --- | --- |
| Token sums and overflow | Categories sum and saturate without panic. | `totals_sum_and_saturate_without_overflow`, `max_fields_keeps_the_larger_count_in_each_category` |
| Name sanitization and direction characters | Control and direction characters drop; text fits one line and 80 characters. | `name_sanitization_removes_control_and_direction_chars_flattens_and_caps_at_80` |
| Claude Code nested folders, name priority, and state rules | Nested `workflows/<run>/` scans; depth above 3 drops; `Running`, `Unknown`, and `Ended` match parent liveness, `finished`, `stop_reason`, `result`, and age. | `claude_discovers_nested_workflows_picks_name_priority_and_classifies_states` |
| Helper that answers and starts again | State returns from `Ended` to `Running` when a new `user` record arrives. | `a_helper_that_answers_and_starts_again_returns_to_running` |
| Half-written last line | Partial trailing line does not advance offset or double-count once completed. | `half_written_last_line_is_completed_on_the_next_poll_without_double_counting` |
| Line above 64 KiB limit | Oversized line skips safely; later lines still scan. | `oversized_line_is_skipped_and_following_lines_still_scan` |
| Repeated request usage across three lines | One `requestId` or `message.id` counts once. | `one_request_on_three_lines_counts_one_time_by_request_id_or_message_id` |
| Folder with 2,500 files | Walk stops at 2,000 entries and sets `complete` to `false`. | `folder_with_2500_files_stops_at_limit_and_marks_incomplete` |
| Symbolic links | Symlinked files, metadata, and directories are ignored. | `symbolic_links_are_ignored_for_files_meta_and_directories` |
| File that shrinks | Offset and sums reset and scan starts again from byte 0. | `file_that_shrinks_or_is_replaced_starts_again_from_zero` |
| Session without a `subagents/` folder | Returns empty `SessionHelpers` with `complete` equal to `true`. | `session_without_subagents_folder_returns_empty_complete` |
| Per-pass scan budget | Returns `complete` equal to `false` and no row for the helper until a pass reaches the end of its file. | `multi_pass_budget_continues_from_offset_and_sets_complete_only_when_all_read` |
| Small rest of the scan budget | A normal line is not cut and not skipped; the next pass reads it. | `a_small_rest_of_the_budget_never_skips_a_normal_line` |
| Frequent activity of a helper | The readout changes one time in each step of 15 seconds. | `frequent_activity_of_a_helper_changes_the_readout_only_once_in_each_step` |
| Many polls without file change | Subsequent polls open zero files. | `many_polls_without_a_change_open_no_file`, `folder_listing_respects_10_second_interval` |
| Row order and 64-row cap | Active rows first, then 20 newest ended, capped at 64; `ended_count` and `ended_tokens` include all ended rows. | `rows_keep_running_unknown_then_20_newest_ended_and_cap_at_64` |
| Codex database query, `updated_at_ms`, and cache | `status` is ignored; 10-minute window and parent liveness decide state; missing `rollout_path` or `tokens_used` leaves tokens not known; unchanged DB is not re-opened. | `codex_helpers_use_updated_at_ms_ignore_status_and_cache_unchanged_db`, `codex_database_without_rollout_path_or_tokens_used_still_shows_rows` |
| Codex helper base with copied counts, continued total, normal helper, and only copied records | Subtracts parent base (`total - last`) for copied counts (also with oversized `session_meta` and `archived_sessions`), continued totals, and normal helpers (`base = 0`); reports not known and `complete` when only copied records exist. | `codex_helper_subtracts_copied_parent_base_from_tokens_used`, `codex_helper_base_when_total_continues_without_copied_records`, `codex_helper_with_normal_first_request_has_zero_base`, `codex_helper_with_only_copied_records_reports_not_known_and_complete` |
| Codex helper that repeats the inherited total before its first own request ends | The repeat is not an own request, with and without copied records. The base is the total of the parent. Without an own request, the tokens are not known. | `codex_helper_base_skips_a_repeat_of_the_inherited_total` |
| Codex helper offset continuation and known-base cache | Late own record continues from saved byte offset and reads no earlier bytes again; known base never opens the file again when `tokens_used` grows. | `codex_helper_continues_from_offset_when_own_record_arrives_later`, `codex_helper_known_base_never_reopens_file_when_tokens_used_grows` |
| Codex helper shared budget and scan order | `Running` helpers scan first, then newest `Ended` helpers; budget stop sets `complete` to `false` and continues on later passes. | `codex_helper_budget_prioritizes_active_then_newest_ended_and_continues` |
| Codex helper rollout path bounds and `tokens_used` below base | Paths outside `sessions` or `archived_sessions`, paths with `..`, and symlinks are refused with zero file opens; `tokens_used < base` reports not known. | `codex_helper_refuses_outside_paths_parent_traversal_and_symlinks`, `codex_helper_tokens_used_below_base_reports_not_known` |
| Codex database without `thread_spawn_edges` | Returns `None` ("not known"), never zero. | `codex_database_without_spawn_edges_table_returns_not_known` |
| Antigravity and other agent kinds | Returns `None` ("not known"), never zero. | `antigravity_and_other_agents_report_not_known_never_zero`, `session_facts_cache_resolves_open_panels_and_omits_unsupported_kinds` |
| Details drawer formatting and rendering | Shows **Helpers** with active counts, names, ages, ended count, and `1.2M` tokens only when a session has helpers. | `running_unknown_and_ended_helpers_format_names_ages_and_tokens`, `details_drawer_shows_helpers_part_only_when_session_has_helpers`, [`SHP-01` to `SHP-04`](../testing/procedures/session-helpers.md) |
| Three lines of one Claude Code request | One request counts once with the final output count by `requestId` or `message.id`. | `three_lines_of_one_request_count_once_with_final_output_by_request_id_and_message_id` |
| Claude Code request still open at pass end | Appended final line replaces the open request counts and does not count them twice. | `a_request_still_open_at_end_of_pass_replaces_without_double_counting` |
| Copied parent record and sidechain record | Records with another `sessionId`, no `sessionId`, or `isSidechain: true` do not count. | `a_copied_record_of_a_parent_session_and_sidechain_do_not_count` |
| Codex repeated total, and a total that goes down | A repeat adds nothing; each request counts once, also after the total goes down. | `codex_adds_each_request_once_and_continues_after_the_running_total_goes_down` |
| Codex session with a copied conversation | Copied requests do not count, also with an oversized `session_meta` line; a session with only copies has no count. | `codex_does_not_count_the_requests_that_were_copied_from_another_session` |
| Codex session that repeats the inherited total before its first own request ends | The repeat does not count, with and without copied records, and also after input and a `ghost_snapshot` record. The first own request counts once, also when only the `item_completed` event shows the answer before the count. | `codex_does_not_count_a_repeat_of_the_inherited_total_before_the_first_own_answer` |
| Main transcript line above 64 KiB limit | Oversized line skips safely; later lines still count. | `a_line_above_the_limit_skips_safely_and_later_lines_still_count` |
| Main transcript file that shrinks | Offset and sums reset and scan starts again from byte 0. | `a_file_that_shrinks_or_is_replaced_resets_tokens_from_zero` |
| Main session saturating token sums | Claude Code and Codex totals saturate at `u64::MAX` without overflow. | `saturating_sums_do_not_overflow_for_claude_or_codex` |
| Multi-pass scan completion flag | `tokens_complete` stays `false` until the scan reaches EOF. | `multi_pass_scan_marks_tokens_complete_only_after_reaching_end_of_file` |
| Supported and unsupported kinds in cache | Claude Code and Codex resolve totals; Pi and Antigravity return `None` and `tokens_complete` equal to `false`. | `session_facts_cache_counts_claude_and_codex_and_reports_none_for_pi_and_agy` |
| Desktop Details drawer **Tokens** text | Formats complete, with helpers, `counting`, `not known`, and omits non-agents. | `desktop_tokens_text_covers_complete_with_helpers_counting_not_known_and_non_agents`, `details_drawer_shows_session_tokens_for_complete_helpers_counting_and_not_known`, [`PTB-13`](../testing/procedures/panel-title-bar.md) |
