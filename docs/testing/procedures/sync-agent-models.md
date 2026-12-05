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
agents and that the hub keeps them for away devices.

## 2. Applicability

- Candidate: a Horizon build that has `SYNC-69`.
- Platforms: Linux and macOS.
- This procedure does not test: the model list on an away device screen. The
  app that shows the list has its own procedure.

## 3. Safety

The test home uses a private Horizon folder and fake agent commands. It does
not touch the Horizon home of the person, and it does not call an agent
account.

## 4. Equipment and preconditions

- A candidate `horizon` binary at `$CANDIDATE`.
- `sqlite3`.
- No other Horizon home on port `18797`.

## 5. Setup

1. Make a private folder and three fake agent commands:

   ```sh
   export T="$(mktemp -d)"; mkdir -p "$T/bin"; mkdir -p -m 700 "$T/home/.horizon"
   printf '#!/bin/sh\necho "claude 1.0"\n' > "$T/bin/claude"
   printf '#!/bin/sh\necho "note"\necho "{\\"models\\":[{\\"slug\\":\\"gpt-test\\",\\"display_name\\":\\"GPT Test\\",\\"visibility\\":\\"list\\",\\"priority\\":1,\\"default_reasoning_level\\":\\"low\\",\\"supported_reasoning_levels\\":[{\\"effort\\":\\"low\\"},{\\"effort\\":\\"high\\"}]}]}"\n' > "$T/bin/codex"
   printf '#!/bin/sh\necho "Fetching available models..."\nprintf "gemini-test-low\\tGemini Test (Low)\\ngemini-test-high\\tGemini Test (High)\\n"\n' > "$T/bin/agy"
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

   Result: three rows, with the kinds `3` (Codex), `4` (Claude Code) and
   `6` (Agy). Each length is more than 0.

2. Remove the fake `agy` command. Stop and start the test home again, as in
   setup step 2.

   Result: after 10 seconds, the query of step 1 gives two rows, `3` and `4`.

## 7. Pass criteria

- MODEL-01 step 1 gives the three kinds.
- MODEL-01 step 2 gives no row for a kind whose command is missing.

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
