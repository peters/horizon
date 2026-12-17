---
procedure: restart-updated-agents
feature: restart of an idle agent panel after an update of its agent program (features.restart_updated_agents)
platforms: [linux]
cost: none
destructive: no
secrets: none
owner: peters
---

# Restart of updated agents test procedure

## 1. Purpose

This procedure proves that Horizon restarts an idle agent panel when the
program of its agent was updated on disk, that the panel continues the same
conversation, and that Horizon does not restart a panel that a person can use
now. It also proves that a panel whose agent reports background work waits
until that work has stopped, and that an idle panel waits while its agent
process runs a tool.

## 2. Applicability

- Candidate: a debug or release build of Horizon on Linux, with the setting
  "Restart agent panels after an agent update" (`features.restart_updated_agents`).
- Platforms: Linux. On macOS the setting has no effect, because Horizon reads
  the agent process from `/proc`.
- This procedure does not test: the nightly update of the agent programs (see
  [home-agent-updates](home-agent-updates.md)), the restart of a full home (see
  [home-restart-drain](home-restart-drain.md)), or the sidebar `Update` mark
  and away sync relay (see
  [sync-update-wait-mark](sync-update-wait-mark.md)).

## 3. Safety

> **CAUTION:** A RESTART ENDS THE PROGRAM IN THE PANEL. Do the tasks only with
> a stand-in agent or an agent session that you can lose. Do not use the
> developer's desktop or the developer's Horizon state.

## 4. Equipment and preconditions

- A task-owned isolated desktop (`Xvfb` and a window manager, or the
  [isolated desktop fixture](../../../scripts/device-smoke/README.md#isolated-desktop-fixture)),
  with a private `HOME`.
- A frozen candidate binary. Record its SHA-256.
- A stand-in agent program with two versions, for example a small C program
  compiled two times into `versions/1/claude` and `versions/2/claude`. Each
  version writes its version, its PID and its arguments to a log file, shows a
  working line for some seconds, then shows a prompt and waits. If the
  environment variable `STANDIN_CHILD_AFTER` is set, each version starts
  `sleep 3600` as a child that number of seconds after its start, and shows
  no output for it.
- A folder `bin/` with a symbolic link `bin/claude` to `versions/1/claude`.
  Put `bin/` first in `PATH` of the Horizon process.
- For RUA-6 and RUA-7: a third native stand-in, `versions/bg/claude`. When it
  starts, it sends two hook events to Horizon with
  `"$HORIZON_WORK_EXECUTABLE" --agent-work-hook` (the event on standard
  input): `UserPromptSubmit` with a session id and a prompt id, then `Stop`
  with the same ids and
  `"background_tasks":[{"id":"bg-1","type":"shell","status":"running"}]`.
  Then it waits and uses no CPU time. If the environment variable
  `STANDIN_CHILD_AFTER` is set, it starts `sleep 3600` as a child that number
  of seconds after its start. It sets `SIGCHLD` to `SIG_IGN`, so that a
  stopped child does not stay as a zombie process.

## 5. Setup

1. Write a fixture configuration with one plain terminal panel and one agent
   panel of the kind `claude`. Use the fixture function
   `application_document` in `scripts/device-smoke/serve.py` with an extra
   panels file.
2. Start the candidate with `--config <file> --new-session` on the isolated
   desktop.

   Result: the agent panel shows version 1. The log of the stand-in shows
   `version=1` and a `--session-id <id>` argument.

3. Click the plain terminal panel, so that the agent panel does not have the
   focus.

## 6. Tasks

### 6.1 RUA-1 — Default is off

1. Open Settings > Agents > Local agents.

   Result: "Restart agent panels after an agent update" is clear.

2. Change `bin/claude` to `versions/2/claude` with an atomic rename
   (`ln -sfn versions/2/claude bin/claude.new` and
   `mv -T bin/claude.new bin/claude`). Wait 4 minutes.

   Result: the log of the stand-in has one launch. The panel shows version 1.

3. Change `bin/claude` back to `versions/1/claude`.

### 6.2 RUA-2 — No update, no restart

1. In Settings, set "Restart agent panels after an agent update". Click
   **Save**, then **Close**.

   Result: the status bar shows "Saved". The `features` row of
   `settings.sqlite` has `"restart_updated_agents":true`.

2. Wait 3 minutes. Do not change `bin/claude`.

   Result: the log of the stand-in has one launch. With
   `RUST_LOG=info,horizon::app::agent_updates=debug`, the Horizon log shows a
   check each minute, and `outdated=0` after the agent panel was idle for two
   minutes.

### 6.3 RUA-3 — Restart after an update

1. Change `bin/claude` to `versions/2/claude` with an atomic rename.

   Result: in 60 seconds or less, the Horizon log shows
   `restarting an idle agent panel whose program was updated` with the panel
   id and the old executable. The log of the stand-in shows a second launch
   with `version=2` and the same `--session-id <id>` as the first launch. The
   panel shows version 2.

2. Wait 2 more minutes.

   Result: the log of the stand-in still has two launches. Horizon does not
   restart the panel again.

### 6.4 RUA-4 — A panel that a person can use waits

1. Change `bin/claude` to `versions/1/claude`, and click the agent panel so
   that it has the focus. Wait 3 minutes.

   Result: no new launch. In a window that draws, the focused panel waits.

2. Type a key in the agent panel, so that the stand-in starts to work again,
   then click the plain terminal panel.

   Result: no restart while the agent works. The restart comes only when the
   agent was idle for two minutes.

### 6.5 RUA-6 — Background work that has stopped

1. Change `bin/claude` to `versions/bg/claude`, then restart the agent panel
   from its menu, so that the stand-in sends its hook events.

   Result: the panel row shows "Background".

2. Change `bin/claude` to `versions/2/claude` with an atomic rename. Wait 2
   minutes.

   Result: the Horizon log shows
   `an agent panel on an older program waits for its restart` with
   `reason="the agent still has background work"` one time. No new launch.

3. Wait until 31 minutes have passed since the stand-in started.

   Result: the Horizon log shows
   `restarting an idle agent panel whose program was updated`. The log of the
   stand-in shows a launch with `version=2` and the same session id.

### 6.6 RUA-7 — Background work that still runs

1. Change `bin/claude` to `versions/bg/claude`. Restart the agent panel with
   `STANDIN_CHILD_AFTER=40` in the environment of the Horizon process.

   Result: 40 seconds after the start, `pgrep -P <stand-in pid>` shows the
   `sleep` child.

2. Change `bin/claude` to `versions/2/claude` with an atomic rename. Wait 35
   minutes.

   Result: no new launch. The wait line of the Horizon log shows
   `reason="the agent still has background work"`.

3. Stop the `sleep` child with `kill <pid>`. Wait 12 minutes.

   Result: the panel restarts with `version=2` and the same session id.

### 6.7 RUA-8 — An idle panel with a running tool

1. Change `bin/claude` to `versions/1/claude`. Restart the agent panel with
   `STANDIN_CHILD_AFTER=40` in the environment of the Horizon process. Click
   the plain terminal panel.

   Result: 40 seconds after the start, `pgrep -P <stand-in pid>` shows the
   `sleep` child. The panel row shows idle.

2. Change `bin/claude` to `versions/2/claude` with an atomic rename. Wait 4
   minutes.

   Result: no new launch. The Horizon log shows
   `an agent panel on an older program waits for its restart` with
   `reason="the agent works"`.

3. Stop the `sleep` child with `kill <pid>`. Wait 2 minutes.

   Result: the panel restarts with `version=2` and the same session id.

### 6.8 RUA-5 — Windowless home (optional)

1. Start the candidate as `horizon home` with a private `HORIZON_HOME` and the
   same stand-in agent, then do RUA-3 again.

   Result: the panel restarts with version 2 and the same session id, also
   when it is the focused panel of the saved board.

## 7. Pass criteria

- RUA-1 to RUA-4 and RUA-6 to RUA-8 pass. RUA-5 passes if you do it.
- Each restart keeps the session id of the panel.
- Horizon restarts no panel when the setting is clear, when no update came,
  when the agent works, when a child of the agent still does work, or when the
  panel has the focus in a window.

## 8. Cleanup

1. Close the candidate window normally, and stop the isolated desktop.
2. Remove the private `HOME`, the stand-in agent and the frozen binary.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
