# ADR for agent processes on an older program

## Context

The nightly `horizon-update-agents` script of the horizon-sync skill updates
the coding agent programs of a home: Claude Code, Codex, Agy and Pi. A
running agent keeps the program that it started with until its panel
restarts. The script reports these processes, and Horizon restarts their
panels when `features.restart_updated_agents` is on (see
[the settings store](settings-store.md#features)).

Claude Code, Codex and Agy replace or remove the program file, so the kernel
shows the old file as `(deleted)`. Pi is different. Pi runs as `node` and
names its process `pi`. A managed Pi install keeps each release in its own
folder under `~/.pi/agent/install/releases` and writes the active release to
`install/current-version`. The old release stays on disk, so no file shows as
`(deleted)`. Pi is also a Node.js program, and the systemd service of the
script has no version manager on `PATH`.

## Decision

A process of an agent panel is on an older program when one of these is true:

- The kernel shows its executable as `(deleted)`.
- Its launch name now resolves to another native program. A launch name that
  resolves to a script counts only as `(deleted)`.
- It is the process of a Pi panel, its `PI_MANAGED_INSTALL_ROOT` variable is an
  absolute folder, and `current-version` in that folder changed more than one
  second after the process started.

The Pi launcher sets `PI_MANAGED_INSTALL_ROOT`, and `pi update` writes
`current-version` only when it activates a release. Only the process of a Pi
panel gets the Pi check, because its child programs inherit the variable. The
one-second margin covers the rounding of the start time to clock ticks and to
whole seconds. A release that activates less than two seconds after the start
can therefore stay unreported, but a process that started on the current
release never counts. `horizon-core` reads the boot time for this check from
the shared `process::linux_boot_time_secs` helper. The check runs on Linux
only, like the other rules.

The script applies the same rules. It updates Pi with
`pi update --all --no-approve`, so the Pi extensions update too and the
project files of the working folder are not trusted. It finds the start time
of a process from the `etime` of `ps`. When it finds no `node` on `PATH` or in
`${XDG_DATA_HOME:-~/.local/share}/pi-node/current/bin`, it skips Pi with a
message and does not fail. The skill tells the person to link that folder to
a Node.js installation once.

These rules do not detect an update of the Pi extensions alone, a Pi install
that is not managed, or a Pi process on macOS that shows as `node`.

### When to show a wait for an answer

The restart check can still report **Needs you** after a failure or a new
turn. The sidebar and the home catalog show this wait only while the agent
waits for input. The program uses the current turn state for this display
check. The restart check keeps its own result until the next check.

### When an idle panel restarts

A panel on an older program restarts only when no person and no work can
lose something. The attention of a panel is not sufficient for this. A Claude
panel showed idle for two minutes while a foreground tool call ran without
output and sub-agents worked in the agent process. The restart stopped that
work (exit code 137).

Thus, at each check Horizon samples the agent process of each panel that is
idle or has background work ([`QuietWatch`](../../crates/horizon-core/src/agent_update/quiet.rs)).
An idle panel restarts only when all of these are true:

- Its attention was idle for two minutes.
- No child of the agent process that started more than 30 seconds after the
  agent runs. Such a child is a tool call, not a server that started with the
  agent.
- The agent process used at most 20 clock ticks of CPU time a minute since
  the check before, if that check sampled the same process.

Otherwise the panel waits with the reason "the agent works". This adds no new
wait value to the sync catalog.

Limits: a sub-agent that waits for a model reply with no child process and no
CPU time looks quiet. A child that the agent starts late and keeps for ever,
for example a server that it starts on demand, makes the panel wait until
that child stops. A wait cannot stop work, so these limits are safe.

## Verification

Run [UWAIT-04](../testing/procedures/sync-update-wait-mark.md#64-uwait-04-home-catalog-away-state-and-sidebar-row).
The wait for an answer appears for an open question and disappears on failure,
even before the next restart check.

Run the following command on Linux:

```sh
cargo test --locked -p horizon-core agent_update
```

| Case | Expected result | Check |
|---|---|---|
| A new version folder or a program replaced in place | The running agent is on an older program. | `a_new_version_folder_makes_the_running_program_outdated`, `a_program_replaced_in_place_is_outdated` |
| A launch name that resolves to a script, another process name or a reused PID | The process does not count. | `a_launch_name_that_resolves_to_a_script_is_not_outdated`, `a_process_with_another_name_or_a_reused_pid_is_not_judged` |
| A managed Pi release activated after the start | The running Pi is on an older program. A release activated before the start does not count. | `a_new_managed_pi_release_makes_the_running_pi_outdated` |
| No `PI_MANAGED_INSTALL_ROOT`, or a process that is not of a Pi panel | The process does not count. | `a_new_release_counts_only_for_a_managed_pi` |
| A change less than two seconds after the start, or a time at the limit of `u64` | The process does not count, and no overflow occurs. | `only_a_change_two_seconds_after_the_start_counts` |
| An idle panel with a tool child, or with CPU use since the check before | The panel waits with "the agent works". It restarts at the first check that finds no tool child and a quiet process. | `an_idle_panel_waits_while_its_agent_process_works` (`cargo test --locked -p horizon-ui agent_updates`), `a_child_or_cpu_use_makes_the_last_sample_busy`, [RUA-8](../testing/procedures/restart-updated-agents.md#67-rua-8--an-idle-panel-with-a-running-tool) |
| The script with Pi and without `node`, and with a stand-in Pi process | The script skips Pi and does not fail. It counts the stand-in only after `current-version` changes. | [AU-5](../testing/procedures/home-agent-updates.md#65-au-5--pi-and-its-nodejs) |
