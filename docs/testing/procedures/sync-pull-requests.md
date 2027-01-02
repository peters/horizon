---
procedure: sync-pull-requests
feature: Device Sync pull requests, pictures and GitHub items of a home (pull-requests-v1, pull-request-pictures-v1, github-references-v1)
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device Sync pull request list test procedure

## 1. Purpose

This procedure proves that the `pull-requests-v1`, `pull-request-pictures-v1` and
`github-references-v1` wire contracts accept only valid messages, that the hub
relays them with its limits, and that a home answers from one `gh` call. It also
proves that the home gets a picture only from GitHub, and sends a small copy of
it, and that it finds one item that is not in its list.

## 2. Applicability

- Candidate: any build that changes the messages of these capabilities, their
  validation, the hub relay, the home service or the shared `gh` runner.
- Platforms: Linux and macOS, automated checks only.
- This procedure does not test: a view of the list. Horizon desktop has none.

## 3. Safety

This procedure runs automated tests only. It does not change settings, paired
devices or files outside the build directory. It does not connect to GitHub.
A stand-in program replaces `gh`, and a server on the same computer replaces the
picture host.

## 4. Equipment and preconditions

- One computer with the candidate checkout and the Rust toolchain.
- `cargo-nextest` is installed.

## 5. Setup

1. Open a shell in the candidate checkout.

   Result: `git rev-parse HEAD` shows the candidate commit.

## 6. Tasks

### 6.1 PR-LIST-01: Protocol wire checks

1. Run the protocol tests:

   ```bash
   cargo nextest run --locked -p horizon-sync-protocol --test pull_requests_v1 --test pull_request_pictures_v1 --test github_references_v1
   ```

   Result: All 16 tests pass. They prove the wire bytes of envelope fields
   `119` to `124`, field `13` (`panel_id`) compatibility and sanitization
   (`SYNC-236`), fields `14` (`reach`) and `15` (`test_build`) compatibility
   and sanitization (`SYNC-240`), the round trip of each state, the text
   limits, the refusal of invalid values, that an unknown merge state reads as
   unspecified, that the largest list fits in one frame, and that only an `OK`
   reply has a picture or an item.

### 6.2 PR-LIST-02: Hub relay checks

1. Run the hub relay tests:

   ```bash
   cargo nextest run --locked -p horizon-hub --test pull_requests_relay
   ```

   Result: All 10 tests pass. They prove the route to the device that asked,
   the relay and sanitization of `panel_id` (`SYNC-236`), the relay and
   sanitization of `reach` and `test_build` (`SYNC-240`),
   the refusals for the role, the capability and an absent home, the direction
   checks, the replacement of an older request, the time limit, the rate limit,
   zero writes to the store, and a picture request and a lookup beside an open
   list request.

### 6.3 PR-LIST-03: Home service checks

1. Run the home service tests:

   ```bash
   cargo nextest run --locked -p horizon-core -- sync_pull_requests_node
   ```

   Result: All 35 tests pass. They prove the conversion of each state, that a row
   is ready or in conflict only when GitHub says so, the
   order, the 14-day limit, the mark for an incomplete list, one `gh` call for
   many requests, the status and the wait after a failure, the join of
   `panel_id` across visible agent panels (`SYNC-236`), and the reach of each
   merged row (`SYNC-240`). They also prove
   which sentence of a description becomes the summary, that code, hidden
   comments and lists of names do not, and the length limit. The picture tests
   prove the only permitted host, the size of the copy, one job for one version
   of a pull request, the limit of three jobs, and the wait after a failure.

2. Run the merged pull request reach tests:

   ```bash
   cargo nextest run --locked -p horizon-core -- sync_pull_requests_node_reach sync_pull_requests_node_fetch_list_returns_reach_from_gh
   ```

   Result: All 12 tests pass. They prove test build delivery on the merge
   commit or a newer commit, also on the commit of another person, the first
   build that the home knows (also when the answer does not go back to the
   change), non-delivered statuses and absent statuses. They prove that a row
   waits for a test build only when a full answer about the default branch has
   its merge commit. They also prove repository isolation, same-second commits,
   a merge into another branch, the history of a Horizon build (also of a build
   from another branch), absent commits, non-merged rows, withheld errors, the
   checked parts and limits of the two queries, and `gh` execution
   (`SYNC-240`).

3. Run the tests of the transcript, the session and the panel link.

   ```bash
   cargo nextest run --locked -p horizon-core -- pr_link sync_pull_requests_session session_facts_cache_uses_observed_session sync_pull_requests_node_panel_join
   ```

   All tests must pass. Check that the home keeps the Claude Code `pr-link`
   record and the correct Agy result when two tools run in parallel.
   The Agy log must give the goal and the link when the hook gives no path.
   A background call must wait for its own system result. Check that the
   link appears after an intervening planner response. A different sender,
   a failed result and a repeated result must give no new link.
   Check three completed commands in the same Codex rollout. Each result
   has one address on its own line. A hint repeats it in a command.
   The open and merged rows must give the same panel ID. A fourth row
   must have no ID. Read the log again with an empty cache. The links
   must stay the same. A command that still runs, a failed command and a
   message that copies a result must give no link.
   Check the Pi tool ID and the Grok session index.
   A command in a here-document must give no link. A successful command
   after the end marker must give a link.
   A failed call, an address in prose, a preview and two possible addresses
   must give no link. A partial result must give a link only when complete.
   The tests also check the 64-entry limit and a new or replaced transcript.
   Only open agent panels in the published catalog can give a panel ID
   (`SYNC-236`).

4. Run the UI publisher-wiring and undrawn-pass tests:

   ```bash
   cargo nextest run --locked -p horizon-ui -- replacing_standalone_publisher_pushes_existing_pr_links_to_new_publisher undrawn_logic_pass_pushes_changed_pr_links_to_home_and_standalone_publisher
   ```

   Result: Both tests pass. They prove that standalone publisher replacement
   and undrawn window passes push linked pull requests (`SYNC-236`).

5. Run the tests of the lookup of one item:

   ```bash
   cargo nextest run --locked -p horizon-core -- sync_github_references_node
   ```

   Result: All seven tests pass. They prove the arguments of `gh`, the states of an
   issue, a commit and a workflow run, the difference between a missing item and a
   failure, the time that an answer stays, the limits of three calls and 64
   answers, and that references leave `panel_id`, `reach` and `test_build` empty.

6. Run the tests of the repository list, which uses the same `gh` runner:

   ```bash
   cargo nextest run --locked -p horizon-core -- repo_clone
   ```

   Result: All tests pass.

## 7. Pass criteria

- `PR-LIST-01` through `PR-LIST-03` pass.

## 8. Cleanup

No cleanup is necessary.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request.
