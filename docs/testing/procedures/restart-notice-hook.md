---
procedure: restart-notice-hook
feature: The restart notice that the work hook gives a Claude Code agent, a Pi agent, a Codex agent and an Agy agent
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
5. A real Codex agent in a panel of a Horizon home gets the notice one time,
   at its next tool result, and the drain counts the Codex panel as working
   until its turn ends. Horizon adds its hook groups and trust entries to the
   Codex home and removes them again, and every other byte stays.
6. A real Agy agent in a panel of a Horizon home gets the notice one time,
   before its next model call, and the drain counts the Agy panel as working
   until its turn ends. Horizon adds its `horizon` hook set to the Agy user
   hooks file and removes it again, and every other byte of the file stays.
7. A real Grok agent in a panel of a Horizon home gets the notice one time, with
   a tool result, and the drain counts the Grok panel as working until its turn
   ends. The panel shows that Grok waits for a permission, and that it works
   again after the answer. Horizon writes its own hooks file and removes it
   again.

## 2. Applicability

- Candidate: a build that has `crates/horizon-core/src/restart_drain.rs`.
- Platforms: Linux and macOS.
- This procedure writes the notice by hand. The command that writes it,
  `horizon home restart`, has its own procedure:
  [the planned restart procedure](home-restart-drain.md), when the candidate has
  it.
- NOTICE-03 needs Pi 1.8.0 or later. It uses a scripted model endpoint on
  `127.0.0.1`, so it needs no Pi sign-in and costs no money. Step 6.3.1
  writes the endpoint, `pi-mock-model.py`.
- NOTICE-04 needs Codex 0.174 or later, signed in on the test computer. It uses
  a private Codex home with a link to the Codex sign-in file, so the Codex
  files of the person do not change.
- NOTICE-05 needs Agy 1.5.25 or later, signed in on the test computer. It uses
  the real Agy user hooks file `~/.gemini/config/hooks.json` of the test
  computer.
- NOTICE-06 needs Grok 1.0.122 or later. It uses a private Grok home and the
  scripted model endpoint of step 6.3.1, so it needs no Grok sign-in, costs no
  money and changes no Grok file of the person.

## 3. Safety

> **CAUTION:** THIS PROCEDURE RUNS A REAL AGENT WITH THE CLAUDE CODE SIGN-IN OF
> THE TEST COMPUTER. THE AGENT COSTS MONEY. USE A SMALL MODEL AND STOP THE HOME
> AFTER THE TEST.

> **CAUTION:** DO NOT COPY A CLAUDE CODE SIGN-IN TO A RENTED COMPUTER. DO THIS
> PROCEDURE ON A COMPUTER WHERE `claude` IS ALREADY SIGNED IN.

> **CAUTION:** NOTICE-04 RUNS A REAL CODEX AGENT WITH THE CODEX SIGN-IN OF THE
> TEST COMPUTER. THE AGENT COSTS MONEY. DO NOT COPY A CODEX SIGN-IN TO A RENTED
> COMPUTER.

> **CAUTION:** NOTICE-05 RUNS A REAL AGY AGENT WITH THE AGY SIGN-IN OF THE TEST
> COMPUTER AND USES ITS QUOTA. DO NOT COPY AN AGY SIGN-IN TO A RENTED COMPUTER.

> **CAUTION:** NOTICE-05 CHANGES THE AGY USER HOOKS FILE OF THE TEST COMPUTER
> WHILE THE HOME RUNS. KEEP A COPY OF THE FILE, AND COMPARE IT AFTER THE TEST.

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

   Write the scripted model endpoint. It is an OpenAI-compatible chat endpoint
   that logs the role and the text of each message of each request to the file
   that its second argument names. It answers with a `bash` tool call of
   `sleep 12; date` until a message holds `Horizon restarts in`, then answers
   `NOTICE SEEN` and ends the turn:

   ```bash
   cat > "$HZ/pi-mock-model.py" <<'EOF'
   #!/usr/bin/env python3
   """Scripted OpenAI-compatible chat endpoint for the Pi restart notice smoke.

   Each request is logged (role and text of each message) to LOG. The model calls
   `bash` with `sleep 12; date` until a message carries the Horizon restart notice,
   then answers one line and ends the turn. Usage: pi-mock-model.py PORT LOG
   """
   import json
   import sys
   import time
   from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

   PORT, LOG = int(sys.argv[1]), sys.argv[2]
   NOTICE = "Horizon restarts in"
   MAX_TOOL_CALLS = 10


   def text_of(content):
       if isinstance(content, str):
           return content
       if isinstance(content, list):
           return " ".join(part.get("text", "") for part in content if isinstance(part, dict))
       return ""


   class Handler(BaseHTTPRequestHandler):
       def log_message(self, *args):
           pass

       def do_GET(self):
           body = json.dumps({"object": "list", "data": [{"id": "scripted", "object": "model"}]}).encode()
           self.send_response(200)
           self.send_header("Content-Type", "application/json")
           self.send_header("Content-Length", str(len(body)))
           self.end_headers()
           self.wfile.write(body)

       def do_POST(self):
           request = json.loads(self.rfile.read(int(self.headers.get("Content-Length", "0"))) or b"{}")
           messages = request.get("messages", [])
           texts = [(m.get("role"), text_of(m.get("content"))) for m in messages]
           tool_results = sum(1 for role, _ in texts if role == "tool")
           notices = sum(text.count(NOTICE) for _, text in texts)
           with open(LOG, "a") as log:
               log.write(json.dumps({"at": time.time(), "tool_results": tool_results, "notices": notices,
                                     "messages": [{"role": r, "text": t[:400]} for r, t in texts]}) + "\n")
           if notices or tool_results >= MAX_TOOL_CALLS:
               delta = {"role": "assistant", "content": "NOTICE SEEN" if notices else "done"}
               finish = "stop"
           else:
               delta = {"role": "assistant", "tool_calls": [{"index": 0, "id": f"call_{tool_results + 1}", "type": "function",
                        "function": {"name": "bash", "arguments": json.dumps({"command": "sleep 12; date"})}}]}
               finish = "tool_calls"
           base = {"id": f"chatcmpl-{tool_results}", "object": "chat.completion.chunk", "created": int(time.time()),
                   "model": "scripted"}
           if request.get("stream"):
               self.send_response(200)
               self.send_header("Content-Type", "text/event-stream")
               self.end_headers()
               for choice in ({"index": 0, "delta": delta, "finish_reason": None},
                              {"index": 0, "delta": {}, "finish_reason": finish}):
                   self.wfile.write(f"data: {json.dumps(dict(base, choices=[choice]))}\n\n".encode())
               usage = dict(base, choices=[], usage={"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15})
               self.wfile.write(f"data: {json.dumps(usage)}\n\ndata: [DONE]\n\n".encode())
               self.wfile.flush()
           else:
               message = {"role": "assistant", "content": delta.get("content"), "tool_calls": delta.get("tool_calls")}
               body = json.dumps(dict(base, object="chat.completion",
                                      choices=[{"index": 0, "message": message, "finish_reason": finish}])).encode()
               self.send_response(200)
               self.send_header("Content-Type", "application/json")
               self.send_header("Content-Length", str(len(body)))
               self.end_headers()
               self.wfile.write(body)


   ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
   EOF
   ```

   Start it:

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

### 6.4 NOTICE-04 — A real Codex agent gets the notice, and the drain waits for it

1. Make the private folders, a private Codex home with a link to the Codex
   sign-in file and a hooks file of another tool, and the configuration of one
   Codex panel:

   ```bash
   export HZ=/var/tmp/hz-notice-codex
   install -d -m 700 "$HZ" "$HZ/home" "$HZ/user" "$HZ/codex" /var/tmp/hz-notice-codex-work
   ln -s "$HOME/.codex/auth.json" "$HZ/codex/auth.json"
   printf '%s\n' '{"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "true"}]}]}}' > "$HZ/codex/hooks.json"
   REAL=$(python3 -c 'import os,sys;print(os.path.realpath(sys.argv[1]))' "$HZ/codex")
   printf 'model_reasoning_effort = "low"\n\n[hooks.state."%s/hooks.json:stop:0:0"]\ntrusted_hash = "sha256:2ba34c7a02841fada06b868a093d041fd3d9de81883c789a321916b0aa118851"\n' "$REAL" > "$HZ/codex/config.toml"
   cp -p "$HZ/codex/hooks.json" "$HZ/hooks.before"; cp -p "$HZ/codex/config.toml" "$HZ/config.before"
   export HORIZON_HOME="$HZ/home" HORIZON_HOME_SERVICE_DIR="$HZ/units" CODEX_HOME="$HZ/codex"
   W=/var/tmp/hz-notice-codex-work
   cat > "$HZ/horizon.yaml" <<EOF
   {"version": 11,
    "workspaces": [{"name": "Notice", "cwd": "$W",
      "terminals": [{"name": "Codex", "kind": "codex",
        "args": ["-c", "projects.\"$W\".trust_level=\"trusted\"", "-a", "never", "-s", "workspace-write",
          "Run the shell command 'sleep 15; date' ten times, one tool call each. If a message from Horizon reaches you, write it word for word, then stop."]}]}]}
   EOF
   ```

   The `[hooks.state]` entry trusts the `Stop` group of the other tool, so
   Codex starts without its hook review dialog. On macOS, also trust
   `/private$W`, the real path of the folder.

2. Start the home without a service, with the private home folder:

   ```bash
   HOME="$HZ/user" <candidate> --config "$HZ/horizon.yaml" home --no-service --port 0
   ```

   Result: The Codex panel runs `sleep 15; date`. The hooks file has the
   `Stop` group of the other tool first, and one Horizon group in each of the
   eight events. `config.toml` has nine `[hooks.state."$REAL/hooks.json:..."]`
   entries, and its first line is as before. Codex does not show its hook
   review dialog.

3. Request a planned restart while Codex works, and read the status:

   ```bash
   <candidate> home restart --drain 3m --reason "codex test"
   <candidate> home restart --status
   ```

   Result: The status shows `Agent panels that work now: 1.` Read the status
   again every 2 seconds. It shows `1` until the Codex turn ends, then `0`.

4. Read the Codex panel and the log of the home:

   ```bash
   grep "restart drain ended" "$HORIZON_HOME/logs/home.log"
   ```

   Result: Codex writes the text `Horizon restarts in 3 min (codex test).
   Finish the current step, commit and push, do not start long jobs.` (or
   `2 min`) one time, then stops. The log line shows `cause=Drained`, about
   5 seconds after the Codex turn ended, not at the deadline.

5. Stop the home with `<candidate> home stop`. Compare the Codex files with
   the copies:

   ```bash
   cmp "$HZ/hooks.before" "$HZ/codex/hooks.json" && echo same
   diff "$HZ/config.before" "$HZ/codex/config.toml"
   ```

   Result: The command prints `same`. The only difference in `config.toml`
   is the `[tui]` table that Codex writes at its first start.

### 6.5 NOTICE-05 — A real Agy agent gets the notice, and the drain waits for it

1. Keep a copy of the Agy user hooks file, if it exists:

   ```bash
   export HZ=/var/tmp/hz-notice-agy
   install -d -m 700 "$HZ" "$HZ/home" /var/tmp/hz-notice-agy-work
   cp -p ~/.gemini/config/hooks.json "$HZ/hooks.before" 2>/dev/null || echo "no hooks file"
   ```

2. Make the configuration of one Agy panel. The agent gets a task of ten short
   shell commands, and it reports each message from Horizon:

   ```bash
   export HORIZON_HOME="$HZ/home" HORIZON_HOME_SERVICE_DIR="$HZ/units"
   cat > "$HZ/horizon.yaml" <<EOF
   {"version": 11,
    "workspaces": [{"name": "Notice", "cwd": "/var/tmp/hz-notice-agy-work",
      "terminals": [{"name": "Agy", "kind": "agy",
        "args": ["--dangerously-skip-permissions", "-p",
          "Run the shell command 'sleep 15; date' ten times, one tool call each. If a system message from Horizon reaches you, write it word for word, then stop."]}]}]}
   EOF
   ```

   > **CAUTION:** THE NEXT STEP CHANGES THE AGY USER HOOKS FILE OF THE TEST
   > COMPUTER.

3. Start the home as a user service:

   ```bash
   <candidate> --config "$HZ/horizon.yaml" home --port 0
   ```

   On macOS, Agy keeps its sign-in in the login keychain, and a program that
   an SSH session starts cannot read that keychain: `agy usage` then answers
   `Please sign in`. The user service runs in the desktop session, where Agy
   can read it. In a terminal of the desktop session, `--no-service` also
   works.

   Result: The Agy panel runs `sleep 15; date`. The hooks file has a `horizon`
   member, and every other member is as before:

   ```bash
   python3 -c "
   import json, os
   d = json.load(open(os.path.expanduser('~/.gemini/config/hooks.json')))
   print(sorted(d), sorted(d['horizon']))"
   ```

   The output names `horizon` and the names of the other sets, then
   `['PreInvocation', 'SessionStart', 'Stop']`.

4. Request a planned restart while Agy works, and read the status:

   ```bash
   <candidate> home restart --drain 3m --reason "agy test"
   <candidate> home restart --status
   ```

   Result: The status shows `Agent panels that work now: 1.` Read the status
   again every 2 seconds. It shows `1` until the Agy turn ends, then `0`. When
   an Agy turn pauses with `fullyIdle: false` while a subagent or background
   task runs, the panel shows **Background** rather than **Done** until the
   final `Stop` with `fullyIdle: true`.

5. Read the Agy panel and the log of the home:

   ```bash
   grep "restart drain ended" "$HORIZON_HOME/logs/home.log"
   ls "$HORIZON_HOME/restart-drain"
   ```

   Result: Agy writes the text `Horizon restarts in 3 min (agy test). Finish
   the current step, commit and push, do not start long jobs.` (or `2 min`)
   one time, then stops. The transcript of the conversation
   (`~/.gemini/antigravity-cli/brain/<conversation>/.system_generated/logs/transcript_full.jsonl`)
   shows the text one time as a system message from a `PreInvocation` hook. The log line shows `cause=Drained`, about 5 seconds
   after the Agy turn ended, not at the deadline. The restart folder holds one
   `delivered-*` file until the home restarts.

6. Stop the home with `<candidate> home stop`. Wait until no process of the
   home runs, because the home removes the `horizon` member only when it
   exits, which can take 20 seconds:

   ```bash
   while pgrep -f "$HZ/horizon.yaml" >/dev/null; do sleep 1; done
   ```

   Compare the hooks file with the copy:

   ```bash
   if [ -f "$HZ/hooks.before" ]; then cmp "$HZ/hooks.before" ~/.gemini/config/hooks.json && echo same; else test ! -e ~/.gemini/config/hooks.json && echo removed; fi
   ```

   Result: The command prints `same` or `removed`.

#### NOTICE-05A — The main conversation owns the panel

1. From the repository root, run the tests with synthetic hook input.

   ```bash
   cargo nextest run -p horizon-core -p horizon-ui -- agy_subagent_start only_a_verified_root_call agy_recovers_only
   ```

2. Check that all three tests pass. A child starts before the main call
   and again during work. Its calls leave the turn and transcript unchanged.
   Only the main conversation gets the notice. The panel shows **Working**,
   then **Background**, then **Done** when the main conversation is idle.
3. Check the repair cases. The root can recover a child session from the
   local test index. A busy index or an unrelated session prevents the change.

### 6.6 NOTICE-06 — A real Grok agent gets the notice, and the drain waits for it

1. Make the private folders and a Grok home with the scripted model:

   ```bash
   export HZ=/var/tmp/hz-notice-grok
   install -d -m 700 "$HZ" "$HZ/home" "$HZ/grok" /var/tmp/hz-notice-grok-work
   export HORIZON_HOME="$HZ/home" HORIZON_HOME_SERVICE_DIR="$HZ/units" GROK_HOME="$HZ/grok"
   cat > "$HZ/grok/config.toml" <<'EOF'
   [cli]
   auto_update = false
   [features]
   telemetry = false
   [models]
   default = "scripted"
   [model.scripted]
   model = "scripted"
   base_url = "http://127.0.0.1:18931/v1"
   api_key = "mock"
   name = "Scripted"
   context_window = 128000
   EOF
   ```

2. Make the configuration of one Grok panel that asks before each command. Grok
   starts hooks only in a trusted folder, and `--trust` trusts the test folder:

   ```bash
   cat > "$HZ/horizon.yaml" <<EOF
   {"version": 11,
    "workspaces": [{"name": "Notice", "cwd": "/var/tmp/hz-notice-grok-work",
      "terminals": [{"name": "Grok", "kind": "grok",
        "args": ["--trust", "--permission-mode", "default",
          "Run sleep commands until told otherwise."]}]}]}
   EOF
   ```

3. Write the scripted model of step 6.3.1 to `$HZ/pi-mock-model.py`. Replace
   the tool name `bash` with `run_terminal_command`. Replace the command
   `sleep 12; date` with `./wait.sh`, and add the argument
   `"description": "wait"` to its call. Grok runs `sleep` and `date` without a
   permission, but it asks before it runs a script. Write the script and start
   the model:

   ```bash
   printf '#!/bin/bash\nsleep 12; date\n' > /var/tmp/hz-notice-grok-work/wait.sh
   chmod +x /var/tmp/hz-notice-grok-work/wait.sh
   python3 "$HZ/pi-mock-model.py" 18931 "$HZ/model.log" &
   ```

4. Start the home without a service:

   ```bash
   <candidate> --config "$HZ/horizon.yaml" home --no-service --port 0
   ```

   Result: `$HZ/grok/hooks/horizon.json` exists. Grok asks for a permission.
   The ledger of the panel in `$HORIZON_HOME/agent-work` has the state
   `blocked`.

5. Connect a second device to the home, and open the Grok panel. If the second
   device is a Horizon window on the same computer, start the home and the
   window with different values of `HORIZON_SYNC_NODE_ID`. Select
   **Yes, proceed**.

   Result: The panel shows **Needs you** before the answer, and it has no
   **Reply** row. Not more than 1
   second after the answer it shows **Working**, while `./wait.sh` runs.

6. Answer the next request in the same way. While the command runs, request a
   planned restart and read the status:

   ```bash
   <candidate> home restart --drain 3m --reason "grok test"
   <candidate> home restart --status
   ```

   Result: The status shows `Agent panels that work now: 1.` The home restarts
   after the Grok turn ended, and not before.

7. Read the requests of the scripted model and the log of the home as in steps
   6.3.4 and 6.3.5.

   Result: The first request after the next tool result has `1` notice. The log
   line shows `cause=Drained working=0`.

8. Stop the home with `<candidate> home stop`, and stop the scripted model.
   Wait until no process of the home runs.

   Result: `$HZ/grok/hooks/horizon.json` does not exist.

## 7. Pass criteria

- NOTICE-01, NOTICE-02, NOTICE-03, NOTICE-04, NOTICE-05 and NOTICE-06 give the
  results above.
- The automated tests pass:

  ```bash
  cargo nextest run -p horizon-core restart_drain
  cargo nextest run -p horizon-ui agent_work_hook
  cargo nextest run -p horizon-ui a_pi_ledger dedicated_plugin pi_extension
  cargo nextest run -p horizon-core pi_launch codex_launch agy_launch grok_launch grok_title
  cargo nextest run -p horizon-ui codex agy grok json_member
  ```

## 8. Cleanup

1. Stop the home with `<candidate> home stop`.

   Result: The command prints `Stopped Horizon home.`

2. Remove the private folder:

   ```bash
   rm -rf /var/tmp/hz-notice /var/tmp/hz-notice-pi /var/tmp/hz-notice-pi-work \
     /var/tmp/hz-notice-codex /var/tmp/hz-notice-codex-work \
     /var/tmp/hz-notice-agy /var/tmp/hz-notice-agy-work \
     /var/tmp/hz-notice-grok /var/tmp/hz-notice-grok-work
   ```

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
