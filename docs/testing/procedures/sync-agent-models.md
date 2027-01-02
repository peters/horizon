---
procedure: sync-agent-models
feature: Device Sync agent model catalogs
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device Sync agent models test procedure

## 1. Purpose

This procedure proves that a home publishes the model catalogs of its coding
agents, that the hub keeps them for away devices, and that an away device can
change the model of a home agent.

## 2. Applicability

- Candidate: a Horizon build that has `SYNC-69`. MODEL-04 needs `SYNC-123`.
  MODEL-05 needs the end of the process group of a model-list command.
  MODEL-06 needs `SYNC-195`. MODEL-07 needs `SYNC-194`.
- Platforms: Linux and macOS.
- This procedure does not test: the model list on an away device screen.

## 3. Safety

The test home uses a private Horizon folder and fake agent commands. It does
not touch the Horizon home of the person, and it does not call an agent
account.

## 4. Equipment and preconditions

- A candidate `horizon` binary at `$CANDIDATE`.
- `sqlite3`.
- No other Horizon home on port `18797`.
- For MODEL-02: an away client with the **Full access** role that can send a
  `SetAgentModelAction`, and Claude Code, Codex, Agy and Pi signed in on the
  home computer.

## 5. Setup

1. Make a private folder and four fake agent commands:

   ```sh
   export T="$(mktemp -d)"; mkdir -p "$T/bin"; mkdir -p -m 700 "$T/home/.horizon"
   printf '#!/bin/sh\necho "claude 1.0"\n' > "$T/bin/claude"
   printf '#!/bin/sh\necho "note"\necho "{\\"models\\":[{\\"slug\\":\\"gpt-test\\",\\"display_name\\":\\"GPT Test\\",\\"visibility\\":\\"list\\",\\"priority\\":1,\\"default_reasoning_level\\":\\"low\\",\\"supported_reasoning_levels\\":[{\\"effort\\":\\"low\\"},{\\"effort\\":\\"high\\"}]}]}"\n' > "$T/bin/codex"
   printf '#!/bin/sh\necho "Fetching available models..."\nprintf "gemini-test-low\\tGemini Test (Low)\\ngemini-test-high\\tGemini Test (High)\\n"\n' > "$T/bin/agy"
   printf '#!/bin/sh\ncat >/dev/null\nprintf "%s\\n" "{\\"id\\":\\"models\\",\\"type\\":\\"response\\",\\"command\\":\\"get_available_models\\",\\"success\\":true,\\"data\\":{\\"models\\":[{\\"provider\\":\\"demo\\",\\"id\\":\\"pi-test\\",\\"name\\":\\"Pi Test\\",\\"reasoning\\":true}]}}" "{\\"id\\":\\"state\\",\\"type\\":\\"response\\",\\"command\\":\\"get_state\\",\\"success\\":true,\\"data\\":{\\"thinkingLevel\\":\\"medium\\"}}"\n' > "$T/bin/pi"
   chmod +x "$T/bin/"*
   ```

   Result: `"$T/bin/codex" debug models` prints one line of text and then the JSON.

2. Start the test home with the fake commands first on `PATH`:

   ```sh
   HOME="$T/home" PATH="$T/bin:$PATH" SHELL=/bin/sh \
     "$CANDIDATE" home run --port 18797 > "$T/home.log" 2>&1 &
   echo $! > "$T/home.pid"
   ```

   Result: the process runs. `curl -fsS http://127.0.0.1:18797/sync/probe` gives JSON.

## 6. Tasks

### 6.1 MODEL-01 — The home publishes the catalogs

1. Wait 10 seconds. Then read the catalog rows of the hub:

   ```sh
   sqlite3 "$T/home/.horizon/sync-home.sqlite" \
     "SELECT kind, length(proto) FROM agent_models ORDER BY kind"
   ```

   Result: four rows, with the kinds `3` (Codex), `4` (Claude Code), `6` (Agy)
   and `8` (Pi). Each length is more than 0.

2. Remove the fake `agy` command. Stop and start the test home again, as in
   setup step 2.

   Result: after 10 seconds, the query of step 1 gives three rows: `3`, `4`
   and `8`.

3. Write a model list for Claude Code in the private home folder, as Claude
   Code writes it for its own picker:

   ```sh
   mkdir -p "$T/home/.claude/cache/model-catalog"
   printf '%s' '{"catalog":{"config":{"models":[{"id":"claude-test-9-1","name":"Test 9.1","description":"Test model","section":"main","thinking":{"type":"effort","effort_options":[{"id":"low","name":"Low"},{"id":"medium","name":"Medium","badge":{"message":"Recommended","variant":"neutral"}}]},"runtime":{"default_effort":"medium"}},{"id":"claude-old-8","name":"Old 8","section":"overflow","badge":{"message":"Available until March 3","variant":"neutral"}}]}}}' \
     > "$T/home/.claude/cache/model-catalog/test-cc.json"
   ```

   Result: the file is in `$T/home/.claude/cache/model-catalog`.

4. Wait 70 seconds. Then read the Claude Code catalog row:

   ```sh
   sqlite3 "$T/home/.horizon/sync-home.sqlite" \
     "SELECT hex(proto) LIKE '%' || hex('Test 9.1') || '%', hex(proto) LIKE '%' || hex('Available until March 3') || '%', hex(proto) LIKE '%' || hex('opus') || '%' FROM agent_models WHERE kind = 4"
   ```

   Result: `1|1|0`. The home publishes the names, the tag and the further
   model from the file, without a restart, and no longer the fixed names.

### 6.2 MODEL-02 — An away device changes the model of a home agent

> **CAUTION:** USE A NEW TEST PANEL FOR EACH AGENT. When the home does not find
> the input line of the agent, it still types Ctrl-U before the command, which
> removes unsent text.

1. On the home, back up the agent settings files:

   ```sh
   cp ~/.claude/settings.json "$T/claude.json"
   cp ~/.gemini/antigravity-cli/settings.json "$T/agy.json"
   ```

   Result: two copies in `$T`.

2. Open a Claude Code panel, a Codex panel, an Agy panel and a Pi panel on the
   home. Wait until each agent shows its input line.

3. From the away client, send `SetAgentModelAction` for each panel with a
   model and an effort from its catalog that differ from the current values.

   Result: each action completes with `Delivered`. The status line of each
   agent shows the new model and level. Claude Code shows
   `Set model to …` and `Set effort level to …`, Codex shows
   `Model changed to … for this session only`, Agy shows `Model set to …`, and
   Pi shows `Model: …` and `Thinking level: …`.

4. Compare the settings files with the backups:

   ```sh
   cmp ~/.claude/settings.json "$T/claude.json"
   cmp ~/.gemini/antigravity-cli/settings.json "$T/agy.json"
   ```

   Result: both files are the same as the backups.

5. Send `SetAgentModelAction` in each refused state: a model outside the
   catalog, a working agent, an open permission prompt or agent menu, and
   unsent text in the agent terminal input field.

   Result: each completes with `Refused` and a detail. The agents get zero keys.

6. In the Claude Code panel, send one short prompt and wait for the answer.
   Then, from the away client, send `SetAgentModelAction` with another model.

   Result: Claude Code shows `Switch model?` for a short time, the home
   accepts it, and the action completes with `Delivered`. The panel shows
   `Set model to …`, not `Kept model as …`.

7. From the away client, send `SetAgentModelAction` for the Claude Code panel
   with a further model, with its full ID, for example `claude-opus-4-6`.

   Result: the action completes with `Delivered`. The panel shows
   `Set model to` and the name of that model from the catalog, for example
   `Opus 4.6`.

8. Give the Claude Code panel a height of 15 rows. From the away client, send
   `SetAgentModelAction` for it six times with the same model: first with the
   effort `max`, then `high`, `max`, `high`, `max` and `high`. Wait for the
   result of each action before you send the next one. Then do the same with the
   Codex panel, with the levels `high` and `low`.

   Result: each action completes with `Delivered`. Claude Code shows
   `Set effort level to …` and Codex shows `Model changed to …` with the new
   level after each action. No action
   completes with `the agent did not confirm the change`.

9. Run the automatic checks:

   ```sh
   cargo nextest run -p horizon-sync-protocol -p horizon-core -p horizon-ui -- agent_model model_switch model_in_use
   ```

   Result: all tests pass.

### 6.3 MODEL-03 — The home publishes the model in use of each agent

This task needs a home where Claude Code and Codex are signed in, for example
the home of MODEL-02.

1. On the home, open a new Claude Code panel and a new Codex panel. Do not
   send a prompt.

2. Read the panel rows of the hub:

   ```sh
   sqlite3 ~/.horizon/sync-home.sqlite \
     "SELECT panel_id, hex(proto) LIKE '%' || hex('claude-') || '%', hex(proto) LIKE '%' || hex('gpt-') || '%' FROM panels"
   ```

   Result: the rows of the two new panels give `0|0`. The home does not know
   a model before the first request.

3. Send one short prompt to each agent and wait for the answers. Wait 2
   seconds, then do step 2 again.

   Result: the Claude Code row gives `1|0` and the Codex row gives `0|1`. An
   away device shows the model name and the level of each agent in the
   conversation header and on the model button, without a model line on the
   screen of the agent.

4. From the away client, change the model of the Claude Code panel as in
   MODEL-02 step 3. Send one more short prompt and wait for the answer.

   Result: the away device shows the new model and level. The Claude Code
   transcript has an `api-request` record with the new `params.model`.

5. Run the tests of the other record formats.

   ```sh
   cargo nextest run -p horizon-core -p horizon-ui -- session_usage agy_session_context pi_model_and_thinking agy_catalog
   ```

   Check that the Agy model ID and its level match the catalog. A record
   with a side conversation or a running request must leave them unchanged.
   Pi must keep the provider with the model ID when the level changes.
   Grok must show the model of the last assistant message. A user message
   and the most frequent model in the session must not change this value.
   The list of model choices must stay the same.

### 6.4 MODEL-04 — Input to the agent waits while its model changes

This task needs the home and the away client of MODEL-02.

> **CAUTION:** USE A NEW TEST PANEL. When the home does not find the input line
> of the agent, it still types Ctrl-U before the command, which removes unsent
> text.

1. On the home, open a new Claude Code panel. Wait until it shows its input
   line.

2. From the away client, send `SetAgentModelAction` for that panel with a model
   and an effort from the catalog. Within 1 second, send the text
   `say the word ready` and then Enter to the same panel, as two inputs.

   Result: the model change completes with `Delivered`. After that, the text
   input and the Enter input complete with `Delivered`. The panel shows
   `/model …`, `Set model to …`, `/effort …` and `Set effort level to …` on
   their own lines, and then `say the word ready` as a separate prompt. No
   input line holds a model command and the text together.

3. Send `SetAgentModelAction` for a model that is not in the catalog, and at
   once a short text and Enter to the same panel.

   Result: the action completes with `Refused`. The text and the Enter then
   complete with `Delivered` and reach the agent.

4. Run the automatic checks:

   ```sh
   cargo nextest run -p horizon-core -- panel_input model_change home_input_hold
   ```

   Result: all tests pass. The tests of `home_input_hold` show that input also
   waits for a hold that the home starts itself, and that each end of that hold
   delivers the input one time and in order, or refuses it.

### 6.5 MODEL-05 — A model-list command that hangs leaves no process

This task uses the private folder of the setup. It does not need an away
client.

1. Stop the test home. Replace the fake `agy` command with a command that
   hangs. The command and its helper ignore the hangup and `SIGTERM`:

   ```sh
   kill "$(cat "$T/home.pid")"
   cp "$(command -v sleep)" "$T/bin/agy-helper"
   printf '#!/bin/sh\ntrap "" HUP TERM\n"%s/bin/agy-helper" 600 &\n"%s/bin/agy-helper" 601\n' "$T" "$T" > "$T/bin/agy"
   chmod +x "$T/bin/agy"
   ```

   Result: `pgrep -c -x agy-helper` gives `0`.

2. Start the test home again, as in setup step 2. Wait 10 seconds. Then count
   the helpers:

   ```sh
   pgrep -c -x agy-helper
   ```

   Result: `2`. The command runs and has not reached its timeout.

3. Wait 20 seconds more. Then count the helpers again.

   Result: `0`. The home ended the command and the helper that it started.
   The query of MODEL-01 step 1 gives no row for kind `6`.

4. Wait 11 minutes. Then count the helpers once a second for 30 seconds:

   ```sh
   for i in $(seq 30); do pgrep -c -x agy-helper; sleep 1; done | sort -n | tail -1
   ```

   Result: the highest count is `2` or less. Each read starts at most 2
   helpers, and no helper of the first read stays.

### 6.6 MODEL-06: The live input line decides a model change

This task needs the home and the away client of MODEL-02. Close the Conversation
view of the panel on the home, and do not select the panel there.

> **CAUTION:** USE A NEW TEST PANEL. The test puts a draft in the input line of
> the agent, and a fault of the home removes it.

1. On the home, open a new Claude Code panel. From the away client, send a short
   prompt and wait for the answer.

2. Send `SetAgentModelAction` for the panel with an effort that differs from the
   current one. Wait 8 seconds after the result. Do this 48 times, with a short
   prompt before each fourth change.

   Result: all 48 actions complete with `Delivered`. No action completes with a
   detail about unsent text.

3. Wait 12 seconds. From the away client, type `unsent sample draft` in the
   terminal of the panel without Enter. After 1 second, send
   `SetAgentModelAction`. Then remove the draft with Ctrl-U. Do this step 10
   times.

   Result: each action completes with `Refused` and a detail about unsent text.
   The draft is in the input line after each action, and no model command is
   there.

4. Send two `SetAgentModelAction` for the panel directly after each other, with
   different efforts.

   Result: the first action completes with `Delivered` and the second one with
   `Refused`. The panel shows one model command.

5. Run the automatic checks:

   ```sh
   cargo nextest run -p horizon-core -p horizon-ui -- live_line
   ```

   Result: all tests pass.

### 6.7 MODEL-07: A model change waits until the agent is done

This task needs the home and the away client of MODEL-02. The away client must be
able to send `wait` in `SetAgentModelAction` and to show
`PanelSummary.agent_model_wait`.

> **CAUTION:** USE A NEW TEST PANEL IN A FOLDER WITHOUT REAL WORK. The test
> changes the model of the agent and stops its work.

1. On the home, back up `~/.claude/settings.json` to `$T/claude.json` and open a
   new Claude Code panel. From the away client, send a prompt that runs four
   shell commands of 10 seconds each, one after the other.

   Result: the agent works, with a short pause between two commands.

2. During the first command, send `SetAgentModelAction` with another model and
   effort and with `SET_AGENT_MODEL_WAIT_WHEN_DONE`. Then close the away client.

   Result: the action completes with `Waiting`. The panel shows no model command
   until the agent wrote its last answer. Then it shows the model command one
   time and the confirmation of the agent.

3. Open the away client again.

   Result: `agent_model_wait` has the state `DONE` and the chosen model, or it is
   absent because `agent_model` has the new model for more than 10 seconds. After
   the next prompt and its answer, and 10 seconds or more after the state `DONE`
   started, the field is absent and `agent_model` has the new model.

4. Send the prompt of step 1 again. During the first command, send a change with
   one model, then a change with another model.

   Result: both actions complete with `Waiting`. `change_id` is different. At the
   end of the work, only the second model gets a command.

5. Send the prompt of step 1 again. Send a change that waits, and then
   `SET_AGENT_MODEL_WAIT_KEEP_CURRENT` without a model and effort.

   Result: the action completes with `Delivered` and the state is `KEPT`. After
   the end of the work, wait 10 seconds. The panel shows no model command.

6. Send a prompt that makes the agent ask for a permission. While the prompt is
   open, send a change that waits. Wait 10 seconds, then answer the prompt.

   Result: the panel gets no key while the prompt is open. The change goes out
   after the agent is done.

7. Send the prompt of step 1 again and a change that waits. During the work, send
   a text message from the away client. The agent queues it.

   Result: the agent answers the message first. The change goes out after that
   answer, and the message and the command are on separate lines.

8. Send the prompt of step 1 again and a change that waits. Then type
   `unsent sample draft` in the terminal of the panel without Enter. Wait until
   the agent is done and 15 seconds more, then remove the draft with Ctrl-U.

   Result: the draft stays until you remove it, and the state stays `WAITING`
   without a change to `CHANGING`.
   After that, the change goes out in less than 15 seconds.

9. Send the prompt of step 1 again and a change that waits. During the first
   command, stop the agent with Escape.

   Result: the change goes out after the Stop.

10. Send the prompt of step 1 again and a change that waits. Stop the test home
    and start it again.

    Result: `agent_model_wait` is absent, and no model command goes to the agent.

11. Compare `~/.claude/settings.json` with the backup.

    Result: `cmp` gives no difference.

12. Run the automatic checks:

    ```sh
    cargo nextest run -p horizon-sync-protocol -p horizon-core -p horizon-ui -- model_
    ```

    Result: all tests pass.

## 7. Pass criteria

- MODEL-01 step 1 gives the four kinds.
- MODEL-01 step 2 gives no row for a kind whose command is missing.
- MODEL-01 step 4 gives `1|1|0`.
- MODEL-02 gives `Delivered` with the new model on each agent, unchanged
  settings files, and `Refused` with zero keys for each refused action.
- MODEL-03 gives `0|0` before the first prompt, then `1|0` for Claude Code and
  `0|1` for Codex, and the new model after the change.
- MODEL-04 gives the model command lines and the text on separate lines, with
  `Delivered` for the text after the outcome of the model change.
- MODEL-05 gives `2` while the command runs and `0` after its timeout, and no
  helper stays after the second read.
- MODEL-06 gives `Delivered` for each change on an empty input line, and `Refused`
  with an unchanged draft for each change on a line with text.
- MODEL-07 types each model command one time, only after the agent is done, and
  never into a draft, a message or an open prompt.

## 8. Cleanup

1. Stop the test home and remove the folder:

   ```sh
   kill "$(cat "$T/home.pid")"; rm -rf "$T"
   ```

   Result: no process of the test home runs.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
