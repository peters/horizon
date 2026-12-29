---
procedure: session-pull-requests
feature: Pull requests of an agent session (agent work facts)
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Session pull requests test procedure

This feature was removed on 29 December 2026. The procedure is a historical document.

## 1. Purpose

This procedure proves that Horizon keeps each pull request of an agent session
with its repository, and that it knows which ones the session opened. It also
proves that the desktop label of a pull request does not change.

## 2. Applicability

- Candidate: any build that changes the reader of session files, the turn
  ledger or the shell command reader in `crates/horizon-core/src/agent_work/`.
- Platforms: Linux and macOS, automated checks only.
- This procedure does not test: a view of the list. Horizon has none.

## 3. Safety

This procedure runs automated tests only. The tests use made-up session files in
a temporary directory. They do not read the sessions of the person, and they do
not connect to GitHub. No step runs `gh`.

## 4. Equipment and preconditions

- One computer with the candidate checkout and the Rust toolchain.
- `cargo-nextest` is installed.

## 5. Setup

1. Open a shell in the candidate checkout.

   Result: `git rev-parse HEAD` shows the candidate commit.

## 6. Tasks

### 6.1 SESSION-PR-01: Pull requests and their source

1. Run the tests of the list, the command reader and the scan:

   ```bash
   cargo nextest run --locked -p horizon-core -- session_pull_requests
   ```

   Result: All tests pass. They prove these results:

   - A pull request that `gh pr create` opened has the source `Opened`. A pull
     request that the session only names has the source `Linked`.
   - Two repositories with the same number give two entries.
   - A command that fails, a help call, quoted text and a comment give no
     `Opened` entry.
   - An address with another host, a port or credentials gives no entry.
   - A full list keeps 64 entries and drops the oldest `Linked` entry first.
   - A file that starts again from byte 0 gives a new list.

### 6.2 SESSION-PR-02: The other facts of a session

1. Run all tests of the agent work facts:

   ```bash
   cargo nextest run --locked -p horizon-core -- agent_work
   ```

   Result: All tests pass. They prove that the branch, the label `PR #<n>`, the
   hook fields and the records on disk are the same as before.

## 7. Pass criteria

- Each task gives its result.
- No test is skipped, unless its `ignore` text names the reason.

## 8. Cleanup

1. Remove the build output if you do not use the checkout again.

   Result: `git status --short` shows no file from this procedure.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../../../testing/reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
