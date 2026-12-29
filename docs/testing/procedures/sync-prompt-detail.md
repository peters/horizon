---
procedure: sync-prompt-detail
feature: Device Sync prompt detail and harmless classification
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device Sync prompt detail test procedure

## 1. Purpose

This procedure proves that a home extracts bounded prompt detail (`prompt_detail`,
`prompt_tool`, and `prompt_harmless`) for a waiting agent off the UI thread,
publishes the fields in `PanelSummary` fields 32 to 34, clears them when the
prompt ends, and shows the detail on a paired away desktop.

## 2. Applicability

- Candidate: a Horizon build that has `SYNC-86`.
- Platforms: Linux and macOS.
- This procedure does not test: away quick-approve list design (`B3`).

## 3. Safety

The test uses a synthetic workspace and a synthetic transcript file in a
private temporary folder. It does not touch the Horizon home or real agent
transcripts of the person.

## 4. Equipment and preconditions

- A candidate `horizon` binary at `$CANDIDATE`.
- A paired home and away Horizon instance, or the automated integration test
  suite in `horizon-sync-protocol`, `horizon-hub`, `horizon-core`, and
  `horizon-ui`.

## 5. Setup

1. Start the home Horizon instance in an isolated `HORIZON_HOME`.

   Result: the home starts and serves the Sync hub on loopback and tailnet
   addresses only.

2. Open one Claude Code or Codex panel in a synthetic workspace on the home.

   Result: the panel appears in the home sidebar.

## 6. Tasks

### 6.1 PROMPT-01 — Home publishes prompt detail and clears it when the prompt ends

1. Trigger a read-only or test command approval prompt (for example `Bash`
   with `cargo test`) in the agent panel on the home.

   Result: the home publishes `PanelSummary` with `active_prompt_id` set,
   `prompt_tool` equal to `Bash`, `prompt_detail` equal to the sanitized
   command, and `prompt_harmless` equal to `true`.

2. Hover the pointer over the prompt bar label on the paired away desktop.

   Result: the hover tooltip shows `Bash: cargo test`.

3. Trigger a mutating or chained command approval prompt (for example `Edit`,
   `Bash` with `cargo test; rm -rf x`, or `Bash` with `git push`).

   Result: the home publishes `prompt_harmless` equal to `false` with the
   sanitized command or file target in `prompt_detail`.

4. Trigger a command approval prompt with a flag outside the fixed allow-list of
   the command (for example `Bash` with `rg --hostname-bin=./run.sh TODO src`,
   `pytest --basetemp=/tmp/p`, `go test -coverprofile=cov.out ./...`, or
   `cargo test -- --nocapture`).

   Result: the home publishes `prompt_harmless` equal to `false` with the
   sanitized command in `prompt_detail`. An unknown flag only costs the quick
   button: the person answers on the answer page.

5. Trigger a command approval prompt with shell quoting, escapes, globs, or
   tilde (for example `git diff '--output=/home/u/.bashrc'`, `fd . "-x" rm`,
   `rg \--pre=./run.sh pattern`, `ls *`, or `git diff --stat HEAD~1`).

   Result: the home publishes `prompt_harmless` equal to `false` with the
   sanitized command in `prompt_detail`.

6. Trigger a command approval prompt with a response file, MSBuild switch, or
   disallowed positional argument (for example `dotnet build /t:Clean`,
   `dotnet build @a.rsp`, `pytest @args.txt`, `cat @x`, `go test /abs/pkg`, or
   `cargo test ../other`).

   Result: the home publishes `prompt_harmless` equal to `false` with the
   sanitized command in `prompt_detail`.

7. Trigger two parallel tool calls in one turn (`Bash` with
   `git push origin main` and `Read` on `src/lib.rs`), then let `Read` finish
   first.

   Result: the home publishes `git push origin main` with `prompt_harmless`
   equal to `false` both before and after the `Read` result arrives.

8. Trigger a tool call whose result line exceeds 64 KiB, then trigger a second
   tool call.

   Result: the home completes the first call from the 4 KiB prefix and
   publishes the second call.

9. Trigger an oversized tool-call line over 64 KiB (for example a large Write).

   Result: the home marks pending state unknown and publishes empty prompt
   fields until the next tool call or turn boundary.

10. Trigger a Claude Code `AskUserQuestion` prompt with one single-select
    question and 2 to 9 options.

    Result: the home publishes `prompt_tool` equal to `AskUserQuestion`,
    `prompt_harmless` equal to `false`, and `prompt_detail` with the flattened
    question on line 1 followed by `1. label` through `N. label` in input order.
    The hover tooltip on the paired away desktop shows all option lines.

11. Trigger a Claude Code `AskUserQuestion` prompt with `multiSelect: true`,
    more than one question, fewer than 2 or more than 9 options, or options
    whose combined text exceeds 512 bytes.

    Result: the home publishes `prompt_harmless` equal to `false` and only the
    flattened question text in `prompt_detail` with no option lines.

12. Approve, answer, or reject the prompt so the agent leaves `NeedsYou`.

    Result: the home clears `active_prompt_id`, `prompt_detail`, `prompt_tool`,
    and sets `prompt_harmless` to `false` on the next publish.

### 6.2 PROMPT-02 — Failed turn and next question

1. Run the catalog and mirror tests.

   ```bash
   cargo nextest run -p horizon-ui -- sync::tests::prompt_detail
   ```

   Result: A failure ends a permission prompt immediately. The next catalog
   has no prompt ID, menu, detail, tool or wait for an answer. The value of
   `prompt_harmless` is `false`. The restart check keeps its internal wait.
   The mirror closes the reply bar. A blocked turn without a cause at
   the same time still gets a prompt.

2. Do step 5 of [A2](agent-attention.md#62-a2--background-work-and-failed-turns)
   with the test panel in terminal view.

   Result: The home and the paired away device show **Needs you**.
   Neither shows a reply bar or a wait for an answer.

3. Resize the window and fit the panels. Then focus the test panel on the home.

   Result: No reply bar appears. Focus clears the mark on the home.

4. Start a new turn and send an `Elicitation` event.

   Result: The new question has a reply bar. It has no detail from the failed turn.

## 7. Pass criteria

- All `PROMPT-01` and `PROMPT-02` results match the expected output.
- The automated tests named in `SYNC-86` pass.

## 8. Cleanup

1. Close the synthetic panel and stop the isolated home and away instances.

   Result: no temporary test process remains.

## 9. Record of results

Put the results in the pull request. Keep private evidence out of the
repository.
