# ADR for the warnings about the context of an agent

Accepted on 2026-12-27. This decision applies to local agent panels on
Linux and macOS.

## Context

An agent sends its whole context with each request. When the context reaches
a limit, the agent compacts the conversation to a summary and continues. Each
compaction costs tokens and drops detail. A session that starts almost full
after a compaction compacts again after a few requests. The person sees a
slow and expensive agent, but not the reason.

Codex reads the project instructions (`AGENTS.md`) up to a limit, which is
32 KiB by default, and drops the rest without a message. An agent then breaks
a rule that it never saw, and the person does not know why.

Horizon showed the context size for Claude Code only. A person could not
compare a Codex panel with it.

## Decision

1. **Use a recorded size.** Read the input counts from the main session.
   Agy gives new and cached input on a completed planner response. Pi
   gives input, cache reads and cache writes on an assistant message.
   Add these counts with an overflow check. The output and the summary
   request do not give the size of the next input. Clear the count after
   an Agy system checkpoint or a Pi compaction. Grok gives the size
   in a small file in the indexed session folder. Ignore an old file.
   None of these three programs gives a cache lifetime. Their sizes give
   no cache warning or estimate of the compaction rate.
2. **Codex shows the same readout as Claude Code.** The size is
   `last_token_usage.input_tokens` of the newest `token_count` event. This
   count holds the cached part. Codex does not give the lifetime of its prompt
   cache, so its readout never says `cold`. A compaction removes the size
   until the next request, because its record does not give the new size.
3. **Only full cycles between automatic compactions count.** The first cycle
   of a session starts with an empty context, so it is longer than the others.
   A Claude Code compaction with the trigger `manual` is the choice of the
   person. It ends the cycle, and neither that cycle nor the next one counts.
   Codex does not mark a manual compaction, so each Codex compaction counts as
   automatic.
4. **Records with the same identity that follow each other are one request.**
   Claude Code writes one record for each part of an answer. Codex can write a
   `token_count` event again with the same token total.
5. **The warning needs three cycles and a median below 20 requests.** The
   median of the newest five cycles gives the pace. One large file cannot
   cause the warning, and an old limit stops to count after five cycles.
6. **The head shows one short warning, and Details explains it.** The words
   `compacts often` stand after the context readout in the caution color. In a
   narrow head, the readout leaves first and the session id next. The warning
   stays longest, because it is the only item that asks for an action. The
   readout and the session id also leave when the title would have less than
   140 px, so a warning does not shorten the title to a few letters.
7. **The instructions are cut only when the files prove it.** The transcript of
   Codex holds the project text that the model got. Horizon compares it with
   the instruction files from the Git root to the folder of the session. In
   each folder, `AGENTS.override.md` comes before `AGENTS.md`. The head shows
   `rules cut` when the recorded text is the start of the files, the files have
   more text, and no file changed after the record. Without the last condition,
   a section that somebody adds at the end of the file later looks the same as
   a cut. The comparison runs once for each record, on the worker thread that
   reads the transcript.
8. **An uncertain result shows nothing.** This applies when a file changed or
   is larger than 1 MiB, when Codex uses other file names or another root, and
   when the record is longer than the 64 KiB line limit of the scan. Such a
   record also removes the result of an older record. The
   transcript of Claude Code does not hold this text, so a Claude Code panel
   never shows how much it read.
9. **`rules cut` comes before `compacts often` in the head.** Only one warning
   has room there. An agent without its rules can do wrong work; an agent that
   compacts often is only slower. Details explains both.
10. **The warnings change no behavior.** Horizon does not change a limit, stop
    an agent or type a command.

A mirrored agent panel shows the last known context size through the existing
fields of [`SYNC-151`](sync-contract.md). It does not show the pace,
the instructions or a warning: that needs a change of the sync protocol.

## Verification

| Check | Expected result | Test |
| --- | --- | --- |
| Agy and Pi input with cache reads, then a summary | Only the request gives a size. No cache time appears. | `agy_request_reports_model_effort_and_input_until_a_checkpoint`, `pi_request_uses_only_assistant_input_and_resets_on_large_compactions` |
| A new Grok size, an old file and a symbolic link | Only the new size in the indexed session appears. | `indexed_grok_session_refreshes_only_valid_context_and_reads_the_last_assistant_model` |
| A Codex request, then a compaction | The size is the input count with no cache time. The compaction removes it. | `a_codex_request_gives_its_input_size_without_a_cache_state_until_a_compaction` |
| Claude Code and Codex records with repeated identities | Both give the same pace. | `both_agents_give_a_compaction_pace_from_their_records` |
| A `compacted` record longer than the line limit | The scan counts the compaction from the start of the line. A nested type does not count. | `a_codex_compaction_longer_than_the_line_limit_counts`, `only_the_type_of_a_long_line_makes_it_a_codex_compaction` |
| Fewer than three full cycles, or a manual compaction | No pace. | `three_full_cycles_give_the_median_and_the_newest_sizes`, `a_compaction_that_the_person_asked_for_ends_and_starts_no_counted_cycle` |
| A session with 20 requests or more in a cycle | Details shows the pace. The head shows no warning. | `a_session_with_room_does_not_compact_often_and_old_cycles_leave`, `a_healthy_session_shows_its_pace_without_a_warning_and_an_unknown_one_shows_nothing` |
| A head that becomes narrower | The readout leaves first, then the session id, then the warning. The title keeps 140 px while the session id shows. | `the_context_leaves_first_then_the_session_id_and_the_warning_stays_longest` |
| Recorded text that is only the start of an unchanged file | The two sizes and the first three unread sections. A `#` line in a code block is no section. | `a_cut_file_gives_its_sizes_and_the_names_of_the_unread_sections`, `a_cut_inside_a_character_or_a_code_block_is_still_a_cut` |
| Text added after the session started, other text, no file, a file above the limit | No result. | `a_file_that_changed_after_the_session_started_gives_no_answer`, `a_large_file_or_a_pipe_gives_no_answer` |
| A newer record, also one above the line limit | The newest record decides. A record above the limit removes the result. | `the_scan_uses_the_newest_record_and_a_record_above_the_line_limit_removes_the_result` |
| Files in more than one folder, and an override | They count in the order of Codex. | `the_files_from_the_root_to_the_folder_count_and_an_override_wins` |
| Both warnings apply | The head shows `rules cut`. Details shows both notes after all pairs. | `cut_rules_win_the_head_and_details_name_the_unread_sections_after_all_pairs` |
| The full flow in a real window | The head and the drawer agree in both themes. | [`PTB-09`, `PTB-11` and `PTB-12`](../testing/procedures/panel-title-bar.md) |
