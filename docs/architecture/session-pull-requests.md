# Keep every pull request of a session with its repository

## Context

Horizon kept one newest pull request number for an agent session and dropped the
repository name. One session can open several pull requests across more than one
repository. A transcript `pr-link` record also names pull requests that a
session only mentions, and repeats the same record many times in one file.

Later work must know which pull requests each session linked or opened, with the
repository name and the first time the session named each one. This change only
collects those facts in memory. Nothing that a person sees changes.

## Decision

Add `crates/horizon-core/src/agent_work/session_pull_requests.rs` and attach
`pull_requests: SessionPullRequests` to `RawSessionGitFacts` and
`PanelGitFacts`.

Reason: a `pr-link` record is not proof that a session opened a pull request. A
shell tool call that runs `gh pr create` and a non-error result with the same ID
that prints a strict GitHub pull request URL give strong evidence that the
session opened it.

Rules:

- `RepositoryName` accepts only `<owner>/<name>`. The `owner` uses 1 to 39 bytes
  from `[A-Za-z0-9-]`. The `name` uses 1 to 100 bytes from `[A-Za-z0-9._-]` and
  cannot be `.` or `..`. Equality and hash values ignore ASCII case, and each
  entry keeps the first spelling.
- `PullRequestSource` has two ordered values: `Linked` and `Opened`. A later
  `Opened` replaces `Linked`, and `Linked` never replaces `Opened`.
- `SessionPullRequest` stores `repository`, `number`, `branch`,
  `first_seen_at_ms` and `source`. `first_seen_at_ms` comes from the `timestamp`
  of the first record that names the pull request, and it never changes later.
- `SessionPullRequests` uses copy-on-write `Arc` storage so worker polls clone
  and compare unchanged lists in constant time. The key is the repository name
  (without ASCII case) and the number. A record with no repository joins an
  entry with the same number only when exactly one entry has that number. Else
  it makes a new entry with no repository, and a later record with a repository
  fills that entry in.
- `SessionPullRequests` holds at most 64 entries (`MAX_SESSION_PULL_REQUESTS`).
  When the list is full, the oldest `Linked` entry drops first, then the oldest
  `Opened` entry. An evicted key can enter again later.
- `parse_github_pull_request_url` accepts only
  `https://github.com/<owner>/<name>/pull/<n>` with an optional `/files` or
  `/commits` segment and an optional `?` query or `#` fragment. It rejects
  credentials, ports, non-HTTPS schemes and other hosts. `parse_pull_request_str`
  and the desktop `PR #<n>` label do not change.
- `PrCreateTracker` in `JsonlGitScanState` keeps at most 16 open tool-use IDs
  (`MAX_OPEN_PR_CREATE_CALLS`). It tracks shell tool calls whose command runs
  `gh`, `pr` and `create` as unquoted words in that order, with options
  permitted between them. Help calls (`-h`, `--help`), quoted text, comments
  and heredoc bodies do not count. A here-string (`<<<`) has no body. A command
  substitution inside double quotes is a command of its own, at most 8 levels
  deep, so quotes in the text of a pull request do not end the outer quotes. A
  line continuation and a shell word such as `if` or `then` can stand before
  `gh`. Each matching non-error tool result gives at most 4 pull request URLs
  (`MAX_OPENED_PRS_PER_RESULT`). Error results give none.
- `line_may_contain_git_facts` lets tool-result lines pass only while at least
  one `gh pr create` ID is open. Sidechain records (`isSidechain: true`) and
  records with `recordType` never count. A scan that starts again from byte 0
  after a file identity change or truncation resets both the list and the
  tracker.
- Codex database columns and hook fields stay as they are. A pull request from a
  hook or a Codex database row enters `pull_requests` as `Linked`, and
  repository names stay in memory only.

Limits:

- Pull requests opened through a wrapper script, a program that starts `gh`
  (for example `timeout`) or a non-`gh` client do not count as `Opened` here; a later part can compare `first_seen_at_ms` with the
  creation time of the pull request.
- A tool result larger than `MAX_JSONL_LINE_BYTES` (64 KiB) closes its tracked
  ID from the prefix and gives no `Opened` URL.
- Hook events keep only the pull request number in `TurnLedger` on disk; the
  repository name comes from the transcript or the Codex store in memory.

## Verification

Run the following command on Linux or macOS. It uses temporary files only and
needs no network or credential. The
[test procedure](../testing/procedures/session-pull-requests.md) has the tasks
`SESSION-PR-01` and `SESSION-PR-02`.

```bash
cargo nextest run -p horizon-core -- session_pull_requests
```

| ID | Input and expected result | Regression test |
| --- | --- | --- |
| SPR-1 | Valid `owner/name` bounds pass; invalid lengths, characters, `.` and `..` fail; ASCII case differs but equality matches and keeps the first spelling. | `repository_name_validates_bounds_characters_and_case_insensitive_equality` |
| SPR-2 | Only strict `https://github.com/<owner>/<name>/pull/<n>` URLs (with optional `/files`, `/commits`, query or fragment) pass; bad hosts, ports, credentials, `http://` and other paths fail. | `github_pull_request_url_parser_accepts_only_strict_github_pull_urls` and `bad_host_port_and_credentials_are_rejected_in_links_and_tool_results` |
| SPR-3 | `Linked` upgrades to `Opened`, `Opened` never drops to `Linked`, and 5,000 repeated `pr-link` records yield one entry with the first timestamp. | `source_ordering_upgrades_linked_to_opened_and_never_downgrades` and `repeated_pr_links_five_thousand_times_yield_one_entry_with_first_timestamp` |
| SPR-4 | Two repositories with the same number stay separate; a record with no repository joins only a unique match, else makes a repo-less entry that a later repository fills in. | `two_repositories_with_same_number_and_repo_less_joining_rules` |
| SPR-5 | 70 links with 3 opened keep all 3 opened within the 64-entry cap; full `Opened` lists drop the oldest; an evicted key can enter again. | `eviction_keeps_opened_over_linked_evicts_oldest_and_allows_reentry` |
| SPR-6 | Unquoted `gh pr create` (with options between words) matches, also with a quoted `--help` in a body from `"$(cat <<'EOF' … EOF)"`, inside a substitution and after a line continuation; `--help`, `-h`, quoted text, comments and heredoc bodies do not match. Deep nesting ends without a match. | `shell_command_matcher_detects_gh_pr_create_and_rejects_help_and_quotes` and `deeply_nested_substitutions_end_without_a_match_or_a_stack_overflow` |
| SPR-7 | A tool result in a later poll marks up to 4 URLs as `Opened`; error results give none; tracker caps at 16 open IDs; sidechain and `recordType` lines do not count. | `tool_result_in_later_poll_errors_url_cap_tracker_cap_and_sidechain_filtering`, `codex_rollout_function_call_and_error_exit_code_handling` and `pi_tool_call_result_and_case_upgrade_preserve_first_spelling_and_timestamp` |
| SPR-8 | Tool-result lines bypass JSON parse when no `gh pr create` ID is open; truncation or file replacement resets the list and the tracker. | `cheap_filter_skips_tool_results_until_pr_create_id_is_open` and `scan_reset_on_truncation_or_file_replacement_clears_pull_requests_and_tracker` |
| SPR-9 | Hook and Codex database pull requests enter as `Linked`; desktop `PR #<n>` labels keep their branch filter while `pull_requests` keeps all entries. | `hook_pr_url_adds_linked_entry_and_joins_transcript_without_changing_desktop_label`, `read_session_git_facts_records_valid_github_pr_url_as_linked_and_rejects_bad_host` and `session_facts_cache_resolves_claude_codex_pi_and_live_git_branches` |
