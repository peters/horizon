---
procedure: home-agent-updates
feature: horizon-sync skill, nightly update of the agent programs on a home
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Home agent update test procedure

## 1. Purpose

This procedure proves that the update script and the nightly timer in the
`horizon-sync` skill (section "Keep the agent programs up to date") update the
agent programs of a home, and that the script finds agent processes that run
an older program.

## 2. Applicability

- Candidate: the `horizon-sync` skill in `assets/plugins/claude-code/skills/`
  and `assets/plugins/codex/skills/`.
- Platforms: a Linux home with `systemd --user` and linger, and a macOS home
  with a GUI login.
- This procedure does not test: the restart of the home
  (`horizon home restart --drain`), or a Horizon build.

## 3. Safety

> **CAUTION:** THE UPDATE TASK INSTALLS NEW VERSIONS OF THE AGENT PROGRAMS.
> Do it only on a home where the person approved the nightly update. The
> running agents keep their old program, so the task does not stop them.

## 4. Equipment and preconditions

- A Linux home and a macOS home that you can open in a shell.
- At least one of `claude`, `codex`, `agy` and `pi` installed on each home. On
  macOS, one agent installed as a Homebrew cask, if possible.
- For AU-5: a Linux home with a managed Pi install
  (`~/.pi/agent/install/current-version` exists) and Node.js.
- At least one running agent panel on each home.

## 5. Setup

1. Copy the script from the skill into `~/.local/bin/horizon-update-agents`
   as the skill tells you ("Install the script").

   Result: `bash -n ~/.local/bin/horizon-update-agents` gives no output.

## 6. Tasks

### 6.1 AU-1 — Report only

1. Run `horizon-update-agents --status`.

   Result: one line for each installed agent, with its version, the number of
   running processes, and `0 on an older program`. The script changes no file
   except `~/.local/state/horizon-agent-updates/last`.

### 6.2 AU-2 — Linux timer and update

1. Install the service and the timer as the skill tells you ("Run it each
   night on Linux").

   Result: `systemctl --user list-timers horizon-update-agents.timer` shows a
   next run between 04:00 and 04:30.

2. Run `systemctl --user start horizon-update-agents.service`.

   Result: the journal (`journalctl --user -u horizon-update-agents`) shows one
   line for each agent with its update command and `ok`, then the report
   lines. The service ends with the status `0`.

### 6.3 AU-3 — macOS LaunchAgent and Homebrew

1. Install the LaunchAgent as the skill tells you ("Run it each night on
   macOS").

   Result: `launchctl print "gui/$(id -u)/io.horizon.update-agents"` shows the
   job.

2. Run `launchctl kickstart "gui/$(id -u)/io.horizon.update-agents"` and wait
   until the log file has a line for each agent.

   Result: `~/Library/Logs/horizon-update-agents.log` shows `ok` for each
   agent. An agent under `Caskroom` shows `brew upgrade --cask <cask>`. If
   `--version` does not answer, the line shows the path of the agent file in
   place of the version.

### 6.4 AU-4 — An agent on an older program

1. Find an agent panel that started before the last update of its agent. If
   no update came, compare the executable of a running agent with the file
   that its command resolves to now.

   Result: when they are different, `horizon-update-agents --status` counts
   that process as `on an older program`.

2. If an agent is an npm install (its command is a script), make sure that
   its running processes are not counted as `on an older program` when no
   update came.

   Result: the count is `0` for that agent.

3. If a helper process of an agent starts from its own folder (for example
   the Codex app-server daemon, which has the full path of its file as its
   launch name), make sure that it is not counted when no update came. Use
   `tr '\0' '\n' </proc/<pid>/cmdline | head -n1` to read the launch name on
   Linux, or `ps -o comm= -p <pid>` on macOS.

   Result: the count is `0` for that agent.

### 6.5 AU-5 — Pi and its Node.js

1. Run the script once with no `node` on `PATH` and no
   `pi-node/current` folder:

   ```sh
   env -i HOME="$(mktemp -d)" PATH="$(dirname "$(command -v pi)"):/usr/bin:/bin" \
     HORIZON_UPDATE_AGENTS=pi XDG_STATE_HOME="$(mktemp -d)" horizon-update-agents
   ```

   Result: the output has the line `pi skipped: no node on PATH or in
   pi-node/current`, and the exit status is `0`.

2. Do the steps in "Node.js for Pi" of the skill, then run
   `systemctl --user start horizon-update-agents.service`.

   Result: the journal shows `pi (pi update --all --no-approve) ok`.

3. Start a stand-in Pi process: a copy of `/bin/sh` with the name `pi` and a
   test install folder. Use a folder of your own, not `~/.pi`:

   ```sh
   d=$(mktemp -d); mkdir -p "$d/bin" "$d/install"
   cp "$(readlink -f /bin/sh)" "$d/bin/pi"
   echo 1.0.0 >"$d/install/current-version"
   touch -d '-1 hour' "$d/install/current-version"
   PI_MANAGED_INSTALL_ROOT="$d/install" "$d/bin/pi" -c 'sleep 300; :' &
   HORIZON_UPDATE_AGENTS=pi XDG_STATE_HOME="$d" horizon-update-agents --status
   ```

   Result: the stand-in counts as running, and the count `on an older
   program` does not include it.

4. Run `touch -d '+60 sec' "$d/install/current-version"`, then run the
   `--status` command again.

   Result: the count `on an older program` is one more than in step 3.
   Stop the stand-in with `kill %1`.

5. Find a Pi panel that started after the last `pi update`.

   Result: `horizon-update-agents --status` does not count its process as
   `on an older program`.

## 7. Pass criteria

- AU-1, AU-2 and AU-3 pass on the applicable platform.
- No step restarts the home or stops an agent.
- AU-4 counts each process whose executable shows as `(deleted)`, and each
  process of a native agent whose executable differs from the current file.
  It does not count a process of a script install that runs the current file.
- AU-5 skips Pi without `node` and does not fail. It counts a managed Pi
  process only when `install/current-version` changed after the process
  started.

## 8. Cleanup

1. On a test machine that must not keep the update, follow "To remove the
   update" in the skill.

   Result: the timer or the LaunchAgent is gone, and
   `~/.local/bin/horizon-update-agents` is gone.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
