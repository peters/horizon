---
procedure: restart-notice-hook
feature: The restart notice that the work hook gives a Claude Code agent and a Pi agent
platforms: [linux, macos]
cost: runs a real agent
destructive: no
secrets: none
owner: peters
---

# Restart notice through the agent work hook test procedure

## 1. Purpose

Prove these results:

1. A real Claude Code agent in a panel of a Horizon home gets the text of a
   restart notice at its next tool result or prompt.
2. The agent gets each notice one time.
3. A notice that is not private gives the agent no text.
4. A real Pi agent in a panel of a Horizon home gets the notice one time,
   before its next model request, and the drain counts the Pi panel as working
   until its turn ends.

## 2. Applicability

- Candidate: a build that has `crates/horizon-core/src/restart_drain.rs`.
- Platforms: Linux and macOS.
- This procedure writes the notice by hand. The command that writes it,
  `horizon home restart`, has its own procedure:
  [the planned restart procedure](home-restart-drain.md), when the candidate has
  it.
- This procedure does not test Codex panels. Codex panels have no Horizon hook
  and do not get the notice.
- NOTICE-03 needs Pi 1.8.0 or later. It uses a scripted model endpoint on
  `127.0.0.1`, so it needs no Pi sign-in and costs no money. The endpoint is
  `pi-mock-model.py`; its text is in step 6.3.1.

## 3. Safety

> **CAUTION:** THIS PROCEDURE RUNS A REAL AGENT WITH THE CLAUDE CODE SIGN-IN OF
> THE TEST COMPUTER. THE AGENT COSTS MONEY. USE A SMALL MODEL AND STOP THE HOME
> AFTER THE TEST.

> **CAUTION:** DO NOT COPY A CLAUDE CODE SIGN-IN TO A RENTED COMPUTER. DO THIS
> PROCEDURE ON A COMPUTER WHERE `claude` IS ALREADY SIGNED IN.

## 4. Equipment and preconditions

- A `horizon` binary built from the candidate, on the test computer.
- The `claude` command, signed in.
- An empty test folder, such as `/var/tmp/hz-notice-work`. The agent works in
  this folder. The agent runs with `claude -p`, so Claude Code does not ask to
  trust the folder.
- No other Horizon home uses the private state folder or the port of this
  procedure.

## 5. Setup

1. Make the private folders and the configuration of one Claude Code panel.
   The agent gets a task of ten short shell commands with a pause between
   them, and it reports each message from Horizon:

   ```bash
   export HZ=/var/tmp/hz-notice
   install -d -m 700 "$HZ" "$HZ/home" /var/tmp/hz-notice-work
   export HORIZON_HOME="$HZ/home"
   cat > "$HZ/horizon.yaml" <<EOF
   {"version": 11,
    "workspaces": [{"name": "Notice", "cwd": "/var/tmp/hz-notice-work",
      "terminals": [{"name": "Agent", "kind": "claude", "command": "claude",
        "args": ["-p", "--model", "haiku", "--allowedTools", "Bash",
          "Run the shell command 'sleep 15; date' ten times, one tool call each. If a message from Horizon reaches you, write it word for word, then stop."]}]}]}
   EOF
   ```

2. Start the home without a service:

   ```bash
   <candidate> --config "$HZ/horizon.yaml" home --no-service --port 0
   ```

   Result: The command prints `Horizon home is running on`. After some seconds,
   the folder `$HORIZON_HOME/agent-work` holds a ledger for the panel.

## 6. Tasks

### 6.1 NOTICE-01 — A real agent gets the notice one time

1. While the agent runs its commands, write a notice by hand:

   ```bash
   python3 - <<'EOF'
   import json, os, time, uuid
   folder = os.path.join(os.environ["HORIZON_HOME"], "restart-drain")
   os.makedirs(folder, mode=0o700, exist_ok=True)
   now = int(time.time() * 1000)
   notice = {"id": str(uuid.uuid4()), "requested_at_ms": now,
             "deadline_ms": now + 180_000, "reason": "notice test"}
   fd = os.open(os.path.join(folder, "notice.json"),
                os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
   os.write(fd, json.dumps(notice).encode())
   os.close(fd)
   EOF
   ```

2. Wait until the agent stops. Find the transcript of its session, the newest
   `.jsonl` file in the Claude Code project folder of the test folder (below
   `~/.claude/projects/`), and count the notice text:

   ```bash
   grep -o 'Horizon restarts in [0-9]* min (notice test)' <transcript> | wc -l
   ```

   Result: The count is `1`. The text in the transcript is `Horizon restarts in
   3 min (notice test). Finish the current step, commit and push, do not start
   long jobs.` or the same text with `2 min`. The agent wrote the message and
   stopped before its tenth command.

3. Read the restart folder:

   ```bash
   ls -la "$HORIZON_HOME/restart-drain"
   ```

   Result: The folder holds `notice.json` and one `delivered-*` file.

### 6.2 NOTICE-02 — A notice that is not private gives no text

1. Stop the home with `<candidate> home stop`, and remove the restart folder:

   ```bash
   rm -rf "$HORIZON_HOME/restart-drain"
   ```

2. Write the notice of step 6.1.1 again, then make it readable for all users:

   ```bash
   chmod 644 "$HORIZON_HOME/restart-drain/notice.json"
   ```

3. Start the home again as in the setup, step 2, and wait until the agent
   stops. Find the new transcript as in step 6.1.2.

   Result: The new transcript has no `Horizon restarts` text, and the restart
   folder holds no `delivered-*` file.

### 6.3 NOTICE-03 — A real Pi agent gets the notice, and the drain waits for it

1. Make the private folders, a Pi agent folder with the scripted model, and
   the configuration of one Pi panel. The panel has no `command`, so Horizon
   starts its own `pi` command and adds the extension:

   ```bash
   export HZ=/var/tmp/hz-notice-pi
   install -d -m 700 "$HZ" "$HZ/home" "$HZ/pi-agent" /var/tmp/hz-notice-pi-work
   export HORIZON_HOME="$HZ/home" HORIZON_HOME_SERVICE_DIR="$HZ/units"
   cat > "$HZ/pi-agent/models.json" <<EOF
   {"providers": {"mock": {"baseUrl": "http://127.0.0.1:18931/v1",
     "api": "openai-completions", "apiKey": "mock",
     "models": [{"id": "scripted", "contextWindow": 32000, "maxTokens": 4000}]}}}
   EOF
   cat > "$HZ/horizon.yaml" <<EOF
   {"version": 11,
    "workspaces": [{"name": "Notice", "cwd": "/var/tmp/hz-notice-pi-work",
      "terminals": [{"name": "Pi", "kind": "pi",
        "args": ["--agent-dir", "$HZ/pi-agent", "--offline",
          "--model", "mock/scripted", "Run sleep commands until told otherwise."]}]}]}
   EOF
   ```

   Write `pi-mock-model.py` to `$HZ`. It is an OpenAI-compatible chat endpoint
   that logs the role and the text of each message of each request to the file
   that its second argument names. It answers with a `bash` tool call of
   `sleep 12; date` until a message holds `Horizon restarts in`, then answers
   `NOTICE SEEN` and ends the turn. Start it:

   ```bash
   python3 "$HZ/pi-mock-model.py" 18931 "$HZ/model.log" &
   ```

2. Start the home without a service:

   ```bash
   <candidate> --config "$HZ/horizon.yaml" home --no-service --port 0
   ```

   Result: After some seconds, `$HZ/model.log` holds the first request, and the
   Pi panel runs `sleep 12; date`.

3. Request a planned restart while Pi works, and read the status:

   ```bash
   <candidate> home restart --drain 3m --reason "pi test"
   <candidate> home restart --status
   ```

   Result: The status names the deadline, the reason `pi test` and `Agent
   panels that work now: 1.` Read the status again every 2 seconds. It shows
   `1` until the Pi turn ends, then `0`.

4. Wait until the home restarts. Read the requests of the scripted model:

   ```bash
   python3 -c "
   import json
   for line in open('$HZ/model.log'):
       r = json.loads(line); print(r['tool_results'], r['notices'])"
   ```

   Result: The requests before step 3 show `0` notices. The first request
   after the next tool result shows `1` notice. The text is `Horizon restarts in 3 min (pi test). Finish the current step,
   commit and push, do not start long jobs.` or the same text with `2 min`.
   The Pi panel shows the message as `[horizon-restart-notice]`, then
   `NOTICE SEEN`.

5. Read the log of the home:

   ```bash
   grep "restart drain ended" "$HORIZON_HOME/logs/home.log"
   ```

   Result: The line shows `cause=Drained`, about 5 seconds after `NOTICE SEEN`,
   not at the deadline. The restart folder holds `notice.json` and one
   `delivered-*` file until the home restarts.

6. Stop the home with `<candidate> home stop`, and stop the scripted model.

## 7. Pass criteria

- NOTICE-01, NOTICE-02 and NOTICE-03 give the results above.
- The automated tests pass:

  ```bash
  cargo nextest run -p horizon-core restart_drain
  cargo nextest run -p horizon-ui agent_work_hook
  cargo nextest run -p horizon-ui a_pi_ledger dedicated_plugin pi_extension
  cargo nextest run -p horizon-core pi_launch
  ```

## 8. Cleanup

1. Stop the home with `<candidate> home stop`.

   Result: The command prints `Stopped Horizon home.`

2. Remove the private folder:

   ```bash
   rm -rf /var/tmp/hz-notice /var/tmp/hz-notice-pi /var/tmp/hz-notice-pi-work
   ```

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
