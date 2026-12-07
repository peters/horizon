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
- At least one of `claude`, `codex` and `agy` installed on each home. On macOS,
  one agent installed as a Homebrew cask, if possible.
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

## 7. Pass criteria

- AU-1, AU-2 and AU-3 pass on the applicable platform.
- No step restarts the home or stops an agent.
- AU-4 counts each process whose executable shows as `(deleted)`, and each
  process of a native agent whose executable differs from the current file.
  It does not count a process of a script install that runs the current file.

## 8. Cleanup

1. On a test machine that must not keep the update, follow "To remove the
   update" in the skill.

   Result: the timer or the LaunchAgent is gone, and
   `~/.local/bin/horizon-update-agents` is gone.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
