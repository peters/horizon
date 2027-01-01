---
procedure: home-restart-drain
feature: Planned restart of a Horizon home with a drain (SYNC-72, SYNC-76, SYNC-79, SYNC-80, SYNC-81)
platforms: [linux, macos]
cost: rents compute
destructive: no
secrets: Claude Code sign-in of the test account (task DRAIN-03 only)
owner: peters
---

# Planned restart of a home with a drain test procedure

## 1. Purpose

Prove these results:

1. `horizon home restart --drain <duration>` writes a private notice, and
   `--status` and `--cancel` show and remove it.
2. The home restarts in place when no agent panel works, and keeps its process
   ID under a `systemd --user` unit and under a `LaunchAgent`.
3. A real Claude Code agent in a panel of the home gets the notice text one
   time, at its next tool call or prompt.
4. A working agent holds the restart until the deadline.
5. After the restart, the home wakes each agent that worked during the drain
   and whose program ran on in its holder.
6. A relaunched Claude Code session with **Continue work after restart** on
   starts with the wake prompt as its seed.
7. An away device shows the pending restart of its home, and clears it after
   a cancel and after the restart.
8. Restored Claude Code sessions get the restart context text one time, and an
   idle panel starts no turn.

## 2. Applicability

- Candidate: a build that has `crates/horizon-core/src/restart_drain.rs`.
- Platforms: Linux (a rented pod) and macOS (the macOS smoke computer).
- Claude Code, Pi, Codex, Agy and Grok panels get the notice. The
  [restart notice procedure](restart-notice-hook.md) tests each of them.
  DRAIN-04 can use any agent panel, because the drain reads the state of each
  agent panel.
- This procedure does not test a desktop window that is a home. Such a window
  has no control socket.

## 3. Safety

> **CAUTION:** TASK DRAIN-03 RENTS A POD AND RUNS A REAL AGENT. THE POD AND THE
> AGENT COST MONEY. USE A SMALL MODEL, ARM THE DELETE TIMERS OF THE POD, AND
> DELETE THE POD AFTER THE TEST.

> **CAUTION:** TASK DRAIN-03 COPIES THE CLAUDE CODE SIGN-IN OF THE TEST ACCOUNT
> TO THE TEST COMPUTER. GET THE APPROVAL OF THE OWNER FIRST. DELETE THE COPY IN
> THE CLEANUP.

> **CAUTION:** DO NOT DO THIS PROCEDURE ON A COMPUTER WHOSE OWN HORIZON HOME
> MUST KEEP RUNNING, SUCH AS THE LIVE HOME OF THE OWNER. A RESTART CLOSES THE
> PANELS OF THAT HOME.

## 4. Equipment and preconditions

- A `horizon` binary built from the candidate, on the test computer.
- A private state folder for the test, such as `/var/tmp/hz-drain`. All
  commands below use `HORIZON_HOME=/var/tmp/hz-drain/home` and
  `HORIZON_HOME_SERVICE_DIR=/var/tmp/hz-drain/units`.
- For DRAIN-02 on Linux: a working `systemd --user` manager. On a pod, start
  one as [the agent kept through restart procedure](agent-kept-through-restart.md)
  task K6 tells.
- For DRAIN-03: the `claude` command, signed in, and a seeded private home as
  `docs/testing/procedures/agent-kept-through-restart.md` task K5 tells.

## 5. Setup

1. Make the private folders:

   ```bash
   install -d -m 700 /var/tmp/hz-drain/home /var/tmp/hz-drain/units
   export HORIZON_HOME=/var/tmp/hz-drain/home
   export HORIZON_HOME_SERVICE_DIR=/var/tmp/hz-drain/units
   ```

   Result: Both folders exist with mode `0700`.

## 6. Tasks

### 6.1 DRAIN-01 — Request, show and cancel a restart

1. Start the home without a service:

   ```bash
   horizon home --no-service --port 0
   ```

   Result: The command prints `Horizon home is running on`.

2. Ask for a restart:

   ```bash
   horizon home restart --drain 3m --reason "test update"
   ```

   Result: The command prints `Horizon home restarts in 3 min (test update),
   or earlier when no agent panel works.` The file
   `$HORIZON_HOME/restart-drain/notice.json` exists with mode `0600`.

3. Show the restart:

   ```bash
   horizon home restart --status
   ```

   Result: The command prints `A restart is pending:` with the time and the
   reason.

4. Cancel the restart:

   ```bash
   horizon home restart --cancel
   horizon home restart --cancel
   ```

   Result: The first command prints `Cancelled the restart (test update).` The
   second command fails with `no restart is pending`. The notice file does not
   exist.

5. Make sure that bad values fail:

   ```bash
   horizon home restart --drain 3
   horizon home restart --drain 25h
   horizon home restart --reason x
   ```

   Result: Each command fails and the home keeps running.

6. Ask for a restart with a long drain, then stop the home:

   ```bash
   horizon home restart --drain 10m --reason "stop test"
   horizon home stop
   ```

   Result: The stop command prints `Stopped Horizon home.` The file
   `$HORIZON_HOME/restart-drain/notice.json` does not exist.

### 6.2 DRAIN-02 — The home restarts in place under its user service

1. Start the home as a user service:

   ```bash
   horizon home --port 0
   ```

   Result: On Linux, `systemctl --user status` shows the unit of the home as
   `active`. On macOS, `launchctl list` shows the label `io.horizon.home.<hash>`.

2. Write down the process ID of the home and the start count of the service:
   on Linux, `MainPID` and `NRestarts` of the unit; on macOS, `pid` and `runs`
   of `launchctl print gui/$(id -u)/io.horizon.home.<hash>`.

3. Ask for a restart with no wait:

   ```bash
   horizon home restart --drain 0s --reason "in place"
   ```

4. Poll the status until it prints `No restart is pending.`:

   ```bash
   horizon home restart --status
   ```

   Result: In less than 30 seconds the status prints `No restart is pending.`
   The process ID of the home did not change, and the start count of the
   service did not change.

5. Do steps 1 to 4 on the other platform.

6. Stop the home with `horizon home stop`.

   Result: The command prints `Stopped Horizon home.` and removes the unit file.

### 6.3 DRAIN-03 — A real agent gets the notice one time

1. Start the home with one Claude Code panel in its saved session, as task K5
   of [the agent kept through restart procedure](agent-kept-through-restart.md)
   tells. Use a small model.

2. In the agent panel, ask for a task that runs about ten short shell commands
   with a pause of 20 seconds between them, and that reports each message
   from Horizon that it gets.

3. While the agent works, ask for a restart:

   ```bash
   horizon home restart --drain 3m --reason "drain test"
   ```

   Result: At its next tool call the agent reports the text `Horizon restarts
   in 3 min (drain test). Finish the current step, commit and push, do not
   start long jobs.` The agent stops its long task.

4. Look at the transcript of the session (`~/.claude/projects/<folder>/<session>.jsonl`
   in the private home of the agent) and count the notice text.

   Result: The notice text is in the transcript one time.

5. Poll `horizon home restart --status`.

   Result: While the agent works, `Agent panels that work now` shows `1`. Five
   seconds after the turn of the agent ends, the home restarts and the status
   prints `No restart is pending.`

### 6.4 DRAIN-04 — A working agent holds the restart until the deadline

1. In the agent panel of DRAIN-03, or in a Codex panel of the home, ask for a
   task that runs `sleep 120` in one shell command.

2. Ask for a restart with a short drain:

   ```bash
   horizon home restart --drain 30s --reason "deadline test"
   ```

   Result: The status shows `Agent panels that work now: 1` until the deadline.
   About 30 seconds after the request, the home restarts while the agent still
   works, and the status prints `No restart is pending.`

### 6.5 DRAIN-05 — The home wakes a kept agent after the restart

1. Write a configuration file with the setting that keeps agent programs
   through a restart, and one agent panel. Use `claude` with a small model, or
   `codex`:

   ```bash
   cat > /var/tmp/hz-drain/horizon.yaml <<'EOF'
   {"version": 11,
    "features": {"keep_agents_through_restart": true},
    "workspaces": [{"name": "Kept",
      "terminals": [{"name": "Kept Agent", "kind": "codex"}]}]}
   EOF
   ```

2. Start the home with that file, and find the holder of the agent:

   ```bash
   horizon --config /var/tmp/hz-drain/horizon.yaml home --no-service --port 0 &
   pgrep -u "$(id -u)" -f -- '--panel-holder'
   ```

   Result: One holder process runs. Write down its process ID.

3. In the agent panel, ask for a task that runs about five short shell
   commands with a pause of 10 seconds between them.

4. While the agent works, ask for a restart:

   ```bash
   horizon home restart --drain 3m --reason "wake test"
   ```

   Result: The agent gets the notice and ends its step. Five seconds after
   the turn ends, the home restarts.

5. Look at the agent panel from an away device, or read the transcript of the
   session.

   Result: Some seconds after the start, the panel shows the prompt `Horizon
   restarted. Continue the task that you worked on before the restart notice.`
   one time, and the agent starts a new turn. The holder has the same process
   ID as in step 2.

6. In the agent panel, ask for a task that runs `sleep 120` in one shell
   command. While it works, ask for a restart with a short drain:

   ```bash
   horizon home restart --drain 30s --reason "kept working"
   ```

   Result: The home restarts at the deadline while the agent works. The agent
   continues its command, and the panel does not get the wake prompt.

7. Ask for a restart again while no agent works:

   ```bash
   horizon home restart --drain 1m
   ```

   Result: The home restarts after about 5 seconds, and the panel does not get
   the wake prompt.

8. Stop the home with `horizon home stop`. Then stop the holder with the
   process ID of step 2. Do not stop other holders: they can belong to another
   Horizon of the same user.

   ```bash
   kill <holder process ID>
   ```

### 6.6 DRAIN-06 — A relaunched Claude Code session starts with the wake prompt

This task needs Linux and a signed-in `claude` command, as DRAIN-03.

1. Start the home with one Claude Code panel in its saved session, with the
   setting that keeps agent programs through a restart off, as task K5 of
   [the agent kept through restart procedure](agent-kept-through-restart.md)
   tells. Use a small model.

2. Before the start of step 1, set `work_resume.enabled` to `true` for the
   agent panel in the saved session. This is the value of **Continue work
   after restart** in the panel menu of a Horizon window.

3. In the agent panel, ask for a task that runs about five short shell
   commands with a pause of 10 seconds between them.

4. While the agent works, ask for a restart:

   ```bash
   horizon home restart --drain 3m --reason "seed test"
   ```

   Result: The agent gets the notice and ends its step. Five seconds after the
   turn ends, the home restarts and starts the agent again.

5. Read the transcript of the session.

   Result: The resumed session starts with the prompt `Horizon restarted.
   Continue the task that you worked on before the restart notice.` one time,
   and the agent starts a new turn. Nothing typed the prompt into the panel.

6. Stop the home, set `work_resume.enabled` to `false` in the saved session,
   start the home again, and do steps 3 and 4 again.

   Result: The home starts the agent again, and the session gets no wake
   prompt.

### 6.7 DRAIN-07 — An away device shows the pending restart

Do this task on [the isolated desktop fixture](../../../scripts/device-smoke/README.md#isolated-desktop-fixture).
Use generic names only, because this task gives the PR GIF.

1. Start a home with `--no-service` in the fixture, as
   [the away screens procedure](sync-away-screens.md) tells, with the display
   name `studio` and one shell panel.

2. Start a desktop window in the fixture with a different private
   `HORIZON_HOME`, and pair it with the home as an away device with
   **Full access**. Show the board of the home in the window.

   Result: The Device Sync chip shows `studio` and the latency in milliseconds.

3. On the home, ask for a restart:

   ```bash
   horizon home restart --drain 3m --reason "deploy"
   ```

   Result: In 2 seconds or less, the chip shows `Restarts in 3 min` with a
   yellow dot. The text counts down.

4. Click the chip.

   Result: The Device Sync window shows a yellow banner:
   `studio restarts in 3 min (deploy), or earlier when no agent works.`

5. Click **Local** in the window.

   Result: The chip shows `Local` and `studio`. The banner stays in the Device
   Sync window.

6. Show the board of the home again, then cancel the restart on the home:

   ```bash
   horizon home restart --cancel
   ```

   Result: The chip shows the latency again, and the banner goes away.

7. Ask for a restart with `--drain 1m` while no agent works.

   Result: The chip shows `Restarts in 1 min`. About 5 seconds later the home
   restarts. The chip shows the home as offline for a short time, then the
   latency again, without `Restarts`.

### 6.8 DRAIN-08 — Restored Claude Code sessions get the restart context without a new turn

This task needs Linux and a signed-in `claude` command, as DRAIN-03.

1. Start the home with two Claude Code panels in its saved session, with
   `features.keep_agents_through_restart` off and `work_resume.enabled` off on
   both panels. Use a small model.

   Result: Both panels start and show as idle.

2. In the first panel, ask for a short reply so the session has a transcript.
   Wait until the turn ends and the panel is idle.

   Result: The first panel shows as idle. Write down the message count of its
   transcript.

3. In the second panel, ask for a task that runs five short shell commands with
   a pause of 10 seconds between them.

   Result: The second panel shows as working.

4. While the second panel works, ask for a restart:

   ```bash
   horizon home restart --drain 3m --reason "context test"
   ```

   Result: The second panel gets the notice and stops its turn. About 5 seconds
   later, the home restarts and starts both panels again.

5. Wait 15 seconds after the restart, then examine both panels and the
   transcript of the first panel.

   Result: The first panel stays idle and its transcript has no new assistant
   turn.

6. In the second panel, ask the agent what Horizon told it at session start.

   Result: The agent reports the start of `RESTART_CONTEXT`.
   `Horizon restarted this panel and resumed this conversation in a new process.`

7. In the second panel, run `/resume` on the same session ID, then examine the
   panel.

   Result: The second `/resume` in the same process does not add
   `RESTART_CONTEXT` again.

## 7. Pass criteria

- DRAIN-01, DRAIN-02 and DRAIN-04 give the results above for `SYNC-72`.
- DRAIN-03 gives the results above for `SYNC-76`.
- DRAIN-05 gives the results above for `SYNC-79`.
- DRAIN-06 gives the results above for `SYNC-80`.
- DRAIN-07 gives the results above for `SYNC-81`.
- DRAIN-08 gives the results above for restored session restart context.
- The automated tests of `SYNC-72`, `SYNC-76`, `SYNC-79`, `SYNC-80`, `SYNC-81`
  and restored session restart context pass:

  ```bash
  cargo nextest run -p horizon-core restart_drain agent_work
  cargo nextest run -p horizon-ui -- restart_drain restart_wake seed_wake home_cli agent_work_hook pending_restart
  cargo nextest run -p horizon-sync-protocol -p horizon-hub -- pending_restart
  cargo test --locked -p horizon-ui --test home_cli
  ```

## 8. Cleanup

1. Stop each home of the test with `horizon home stop`.

   Result: No `horizon home run` process of the test runs.

2. Remove the private folder and each copied sign-in file:

   ```bash
   rm -rf /var/tmp/hz-drain
   ```

3. Delete the pod and make sure that `runpodctl pod list` does not show it.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
