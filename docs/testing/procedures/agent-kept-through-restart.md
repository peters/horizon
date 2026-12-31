---
procedure: agent-kept-through-restart
feature: The program of an agent panel that outlives a restart of Horizon
platforms: [linux]
cost: none
destructive: no
secrets: none
owner: peters
---

# Agent program kept through a restart test procedure

This procedure proves that the setting `Keep agent programs running when Horizon
restarts` runs the program of a local agent panel in a holder, that the program
keeps running when Horizon ends, and that a new Horizon attaches to the same
program and shows its last output.

## 1. Purpose

Prove these results:

1. A local agent panel runs its program in a holder, and the panel shows the
   output of that program.
2. The program keeps its PID when Horizon ends and starts again in the same
   session.
3. A closed panel ends its program.
4. A panel restart replaces the held program with a new PID.
5. A `horizon home` that runs as a systemd user service keeps the program and
   its PID through `systemctl --user restart`, and its panel attaches again.
   `horizon home stop` ends the program.
6. A panel that starts after an update of the program file, and before the
   restart of Horizon, runs in a holder and gets a hook path that works.
7. A Pi panel shows its earlier messages after a restart of Horizon, also when
   the output of Pi filled the ring of the holder.

## 2. Applicability

- Candidate: a build that holds the setting `features.keep_agents_through_restart`.
- Platforms: Linux.
- This procedure does not test a machine panel or an SSH panel. No panel of
  those kinds uses a holder.
- Task K5 needs a real agent program and a Horizon that installs its agent
  integrations. The synthetic stand-in panel has no hooks and no tools.
- Task K6 needs a Linux computer with a systemd user manager. It needs no
  display. Do not do K6 on a computer whose own Horizon home you must keep
  running, such as the live home of the owner.
- macOS: launchd ends only the process group of a `LaunchAgent` job, and a
  holder leads a process group of its own. No macOS task applies to the scope
  of a holder.

## 3. Safety

> **CAUTION:** A HOLDER KEEPS AN AGENT PROGRAM RUNNING AFTER HORIZON ENDS. AN
> AGENT THAT RUNS WITH NOBODY LOOKING AT IT CAN COST MONEY AND CAN CHANGE FILES.
> CLOSE THE PANEL BEFORE YOU END THE TASK. THE PROCEDURE STOPS EVERY HOLDER IN
> ITS CLEANUP.

## 4. Equipment and preconditions

- A debug or release `horizon` binary built from the candidate.
- The isolated desktop fixture `scripts/device-smoke/serve.py`.
- A private state path for this task, such as `/var/tmp/hz-kept-1`.
- A native VNC Device panel in your workspace that shows the isolated desktop of
  the fixture.

## 5. Setup

1. Write a panels file for one synthetic local agent panel:

   ```bash
   cat > /var/tmp/hz-kept-panels.json <<'EOF'
   [
     {
       "name": "Kept Agent",
       "kind": "claude",
       "command": "/bin/sh",
       "args": ["-c", "printf 'HELD_PID=%s\\n' \"$$\"; exec cat"]
     }
   ]
   EOF
   ```

2. Start the fixture with a saved session, state reuse, and the synthetic agent
   panel:

   ```bash
   python3 scripts/device-smoke/serve.py \
     --horizon target/debug/horizon \
     --state /var/tmp/hz-kept-1 \
     --saved-session --reuse-state \
     --panels /var/tmp/hz-kept-panels.json \
     --native-view
   ```

   Result: The fixture starts its own desktop, and Horizon opens with the
   `Kept Agent` panel.

3. Open **Settings > Agents > Local agents**, turn on **Keep agent programs
   running when Horizon restarts**, click **Save**, and close Settings.

4. Open the menu of the `Kept Agent` panel and click **Restart** so the panel
   restarts inside a holder process.

5. Check the holder socket folder inside the private home of the fixture:

   ```bash
   ls /var/tmp/hz-kept-1/data/home/.horizon/panel-holders
   ```

   The private home of the fixture holds the folder `panel-holders`, and its
   socket is named by 32 hexadecimal characters of the SHA-256 of the local id
   of the panel.

   Result: The folder exists and holds one `.sock` file.

## 6. Tasks

### 6.1 K1 — The program of a local agent panel runs in a holder

1. Read the `HELD_PID=<pid>` line in the `Kept Agent` panel and verify its
   parent process is `horizon --panel-holder`:

   ```bash
   ps -o pid,ppid,pgid,cmd -p <held pid>
   ps -o pid,ppid,pgid,cmd -p <parent pid>
   ```

   Result: The parent process is `horizon --panel-holder`, and the program of
   the panel is a child of that holder.

2. Keep `<held pid>` as the value of this task.

### 6.2 K2 — Horizon ends and the program keeps running

The first run of the fixture ends when the candidate ends. Because `--reuse-state`
and `--saved-session` were set, the fixture keeps the private home, the settings
store, and the saved session at `/var/tmp/hz-kept-1`.

1. Quit Horizon with the close request of its window. Focus the window and send
   `alt+F4`:

   ```bash
   DISPLAY=<display> xdotool search --onlyvisible --name Horizon
   DISPLAY=<display> xdotool windowfocus <window id>
   DISPLAY=<display> xdotool key --window <window id> alt+F4
   ```

   Do not use `xdotool windowclose`: it destroys the window instead of sending
   a normal close request.

   Result: The candidate and the fixture end. The holder process and `<held pid>`
   still run, and the `.sock` file stays in
   `/var/tmp/hz-kept-1/data/home/.horizon/panel-holders`.

2. Start the candidate again on a task-owned isolated X11 display with VNC
   against the reused private home and the **same** `--config` path as step 5.2
   (`/var/tmp/hz-kept-1/data/horizon.yaml`), **without** `--new-session` or
   `--ephemeral`, so Horizon reads `/var/tmp/hz-kept-1/data/settings.sqlite` and
   resumes the saved session for that profile (do not use
   `serve.py --saved-session` for this step, because `serve.py --saved-session`
   passes `--new-session` and creates a fresh board with new panel IDs):

   ```bash
   Xvfb :99 -screen 0 1280x800x24 &
   XVFB_PID=$!
   x11vnc -display :99 -localhost -nopw -rfbport 5999 -forever &
   VNC_PID=$!
   DISPLAY=:99 \
   HOME=/var/tmp/hz-kept-1/data/home \
   HORIZON_HOME=/var/tmp/hz-kept-1/data/home/.horizon \
   target/debug/horizon --config /var/tmp/hz-kept-1/data/horizon.yaml &
   ```

   Connect the VNC viewer to `127.0.0.1:5999`.

   Result: Horizon reads the same settings store and session profile as step
   5.2, restores the saved session from `/var/tmp/hz-kept-1/data/home/.horizon`,
   and the `Kept Agent` panel reattaches to the existing holder and shows the
   `HELD_PID=<held pid>` text from before the quit.

3. Check that `<held pid>` is still alive and is the program attached to the
   panel:

   ```bash
   ps -o pid,ppid,cmd -p <held pid>
   ```

   Result: The PID is the same as in step 6.1. Horizon attached to the existing
   holder and did not start a new program.

4. Type a line into the `Kept Agent` panel and press Enter.

   Result: `cat` echoes the line back inside the panel.

### 6.3 K3 — A closed panel ends its program

1. Close the `Kept Agent` panel with its menu item **Close**.
2. Check the folder `/var/tmp/hz-kept-1/data/home/.horizon/panel-holders`.

   Result: The `.sock` file of the panel is gone.

3. Check `ps -p <held pid>`.

   Result: Both the holder process and `<held pid>` are gone.

### 6.4 K4 — A restart of the panel starts a new program

1. Open a new local agent panel or start the fixture again with
   `--panels /var/tmp/hz-kept-panels.json`.
2. Read the `HELD_PID=<before>` line in the panel.
3. Click **Restart** in the menu of the panel.
4. Read the `HELD_PID=<after>` line in the panel.

   Result: `<after>` differs from `<before>`, `<before>` is gone, and the panel
   shows the output of the new program.

> **CAUTION:** A HOLDER OF A PANEL THAT THIS STEP LEAVES OPEN KEEPS RUNNING AFTER
> HORIZON ENDS. DO STEP 8 BEFORE YOU END THE TASK.

### 6.5 K5 — The hooks and the tools of a real agent after a restart

Do this task with a real agent program, a Horizon that installs its agent
integrations, and a private Horizon home of this task.

1. Turn on **Keep agent programs running when Horizon restarts** in Settings,
   open a Claude panel, and send it one message. Read the folder
   `runtime/agent-plugins` of the Horizon home.

   Result: The folder holds one host folder, its `.lock` file, and its `.held`
   file.

2. Quit Horizon as in step 6.2.1, and read the folder again.

   Result: The host folder and its files remain because the holder of the panel
   still runs.

3. Start Horizon again in the same session. Read the folder and the log.

   Result: The folder holds the same host folder and no second one. The log has
   the line `agent programs of an earlier Horizon run on in holders` with
   `taken=true`.

4. Send the agent one message.

   Result: The panel shows no `hook error` line.

5. Tell the agent to call `device_panel` with the operation `list`.

   Result: The call returns in less than 10 seconds.

6. Close the panel and quit Horizon. Read the folder again.

   Result: The folder holds no host folder because no holder runs.

### 6.6 K6 — A restart of the `horizon home` service keeps the program

Do this task as an account that is not `root`, with a private Horizon home and a
port that no other home uses. The commands use the account `agent`, the folder
`~/hz` and the port `8790`.

1. Make sure that the account has a systemd user manager:

   ```bash
   export XDG_RUNTIME_DIR=/run/user/$(id -u)
   export DBUS_SESSION_BUS_ADDRESS=unix:path=$XDG_RUNTIME_DIR/bus
   systemctl --user is-system-running
   ```

   Result: The command writes `running` or `degraded`.

   > **NOTE:** A container with no systemd as process 1, such as a RunPod pod,
   > can start a user manager when its cgroup v2 file system is writable. As
   > `root`: make `/run/systemd/system` and `/run/user/<uid>` (owner `agent`,
   > mode 0700), make the cgroup
   > `/sys/fs/cgroup/user.slice/user-<uid>.slice/user@<uid>.service` with owner
   > `agent`, move a shell into its `cgroup.procs`, and run
   > `/lib/systemd/systemd --user` as `agent` with `setpriv`, with
   > `XDG_RUNTIME_DIR` and `DBUS_SESSION_BUS_ADDRESS` set as above.

2. Write a synthetic agent that writes a line each second, and a configuration
   with the setting on and one agent panel that runs it. The agent ignores its
   arguments, because an agent panel adds arguments such as `--plugin-dir`:

   ```bash
   export HORIZON_HOME=$HOME/hz/home
   mkdir -p "$HORIZON_HOME" && chmod 700 "$HORIZON_HOME"
   cat > ~/hz/fake-agent <<'AGENT'
   #!/bin/sh
   printf 'HELD_PID=%s\n' "$$"
   i=0
   while :; do i=$((i+1)); printf 'tick %s\n' "$i"; sleep 1; done
   AGENT
   chmod 755 ~/hz/fake-agent
   cat > ~/hz/horizon.yaml <<EOF
   {"version": 11,
    "features": {"keep_agents_through_restart": true},
    "workspaces": [{"name": "Kept",
      "terminals": [{"name": "Kept Agent", "kind": "claude", "command": "$HOME/hz/fake-agent"}]}]}
   EOF
   ```

3. Install and start the home service with the candidate:

   ```bash
   <candidate> --config ~/hz/horizon.yaml home --port 8790
   UNIT=$(systemctl --user list-units --plain --no-legend 'horizon-home*' | awk '{print $1}')
   systemctl --user show "$UNIT" -p KillMode
   curl -fsS http://127.0.0.1:8790/sync/probe
   ```

   Result: The unit has `KillMode=control-group`, and the probe answers.

4. Find the holder and its program, and read their control groups:

   ```bash
   HOLDER=$(pgrep -u "$(id -u)" -f -- '--panel-holder')
   AGENT=$(pgrep -u "$(id -u)" -f -- "$HOME/hz/fake-agent")
   cat /proc/$HOLDER/cgroup /proc/$AGENT/cgroup
   systemctl --user list-units 'horizon-panel-holder-*'
   ```

   Result: The holder and the program are in one
   `horizon-panel-holder-<hex>-<hex>.scope`, not in the control group of
   `$UNIT`. Keep `$HOLDER` and `$AGENT`.

5. Restart the service and wait for the probe:

   ```bash
   systemctl --user restart "$UNIT"
   until curl -fsS http://127.0.0.1:8790/sync/probe >/dev/null; do sleep 0.5; done
   ```

6. Check the program and the link of the new home:

   ```bash
   ps -o pid,args -p "$HOLDER,$AGENT"
   MAIN=$(systemctl --user show "$UNIT" -p MainPID --value)
   PEER=$(ss -xpn | grep -F "$HORIZON_HOME/panel-holders" | awk '{print $8}')
   ss -xpn | awk -v p="$PEER" '$6 == p'
   ```

   Result: `$HOLDER` and `$AGENT` still run. The last command shows the peer
   end of the socket of the holder, and its `users:` field names `pid=$MAIN`:
   the new home holds the link.

7. Wait 10 seconds and do step 6 again.

   Result: The new home still holds the link. The program writes a line each
   second, and a holder detaches a client that takes no output for 5 seconds,
   so the reattached panel reads the live output.

8. Stop the home:

   ```bash
   <candidate> --config ~/hz/horizon.yaml home stop
   ps -p "$AGENT"; systemctl --user list-units 'horizon-panel-holder-*'
   ```

   Result: The command writes `Ended 1 kept agent program(s).` The program has
   ended, and no holder scope is left.

9. Delete `~/hz`.

### 6.7 K7 — A panel starts between an update and the restart

Do this task on Linux with the fixture of section 5. Start the fixture with a
copy of the candidate, because the task replaces that file.

1. Copy the candidate and start the fixture with
   `--horizon /var/tmp/hz-kept-bin/horizon`:

   ```bash
   mkdir -p /var/tmp/hz-kept-bin
   cp target/debug/horizon /var/tmp/hz-kept-bin/horizon
   ```

2. Replace the program file while Horizon runs:

   ```bash
   cp target/debug/horizon /var/tmp/hz-kept-bin/horizon.new
   mv /var/tmp/hz-kept-bin/horizon.new /var/tmp/hz-kept-bin/horizon
   APP=$(pgrep -u "$(id -u)" -fo '^/var/tmp/hz-kept-bin/horizon')
   readlink "/proc/$APP/exe"
   ```

   Result: The path ends with ` (deleted)`.

3. Open the menu of the `Kept Agent` panel and click **Restart**. Read the new
   `HELD_PID` in the panel.
4. Read the parent and the hook path of the new program:

   ```bash
   AGENT=<HELD_PID>
   ps -o args= -p "$(ps -o ppid= -p "$AGENT" | tr -d ' ')"
   HOOK=$(tr '\0' '\n' <"/proc/$AGENT/environ" | sed -n 's/^HORIZON_WORK_EXECUTABLE=//p')
   echo "$HOOK"
   echo '{}' | "$HOOK" --agent-work-hook; echo "exit $?"
   ```

   Result: The parent is `/var/tmp/hz-kept-bin/horizon --panel-holder`. The hook
   path is `/var/tmp/hz-kept-bin/horizon`, without ` (deleted)`. The exit code is
   not 127. The panel does not show `This program runs in this window and ends
   with Horizon`.

5. Close the panel, stop the fixture and delete `/var/tmp/hz-kept-bin`.

### 6.8 K8 — Pi shows its earlier messages after a restart

This task needs the real Pi program, with `tuiMode` set to `regular`, and a session
log of Pi with synthetic content and no compaction. The log must give more than 200
rows. The task sends no message to a model.

1. Start Horizon with the setting on, and open a Pi panel that continues that
   session.
2. Make sure that the conversation shows the first message of the session.
3. Fill the ring of the holder: hold the Up and Down keys in the `/model` list of
   Pi until the program wrote more than 2 MiB (`wchar` in `/proc/<pid>/io`). Then
   close the list with Escape.
4. End Horizon, and start it again in the same session.
5. Scroll to the start of the conversation of the Pi panel.

Expected result: The PID of Pi did not change. The conversation shows the first
message of the session, and each message is there one time.

## 7. Pass criteria

- K1 proves that the program of a local agent panel is a child of a holder.
- K2 proves the same PID and the same text after the quit and restart.
- K3 proves that a closed panel leaves no holder and no program.
- K4 proves that a panel restart starts a new program and ends the old one.
- K5 proves that the hooks and the tools of a real agent work after a restart.
- K6 proves the same PID through `systemctl --user restart` of the home
  service, a holder scope outside the control group of the service, a link of
  the new home to the holder that stays for more than the client write bound,
  and no program after `horizon home stop`.
- K7 proves that a panel that starts after an update and before the restart has
  a holder and a hook path that names the new program file.
- K8 proves the same PID of Pi and each message one time, from the first one.
- No holder of the task is left after cleanup.

## 8. Cleanup

1. Close every agent panel of the fixture, or open **Settings > Agents >
   Local agents**, turn off **Keep agent programs running when Horizon restarts**,
   click **Save**, quit Horizon, and start the fixture once more in the same
   state path so startup closes any unshown holders.

   Result: `/var/tmp/hz-kept-1/data/home/.horizon/panel-holders` holds no `.sock`
   file.

2. Stop the fixture and the K2 isolated display processes (`kill "$VNC_PID" "$XVFB_PID"`).
3. Delete `/var/tmp/hz-kept-1` and `/var/tmp/hz-kept-panels.json`.

   Result: The private home, panels file, and evidence of the task are gone.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
