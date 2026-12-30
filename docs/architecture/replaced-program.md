# ADR for the program path after an update

## Context

An update replaces the program file of Horizon while Horizon runs. The old
process continues until its restart. During this time, Linux gives the path of
its program as `<path> (deleted)`. No file has that name. The new build is at
`<path>`.

A home restarts some minutes after the update, so that the agents can finish
their work. A panel can start in these minutes. Horizon gave the path with
`(deleted)` to such a panel, with two results:

- Each work hook of the agent stopped with exit code 127. Horizon got no turn
  state from that agent.
- The [holder of the panel](panel-holder.md) did not start. The agent ran in the
  process of Horizon, and the restart ended it.

## Decision

`installed_program` in `crates/horizon-core/src/program_path.rs` gives the path
of the program of this process. When no file has the path from the system and the
path ends with ` (deleted)`, it removes that suffix. These parts use it:

- The value of `HORIZON_WORK_EXECUTABLE` for the work hooks of a panel.
- The start of the holder of a panel.
- The restart of `horizon home` in place.

Reason: a hook and a holder can live longer than the Horizon that started them.
Thus they need a path on the disk. The browser tools use `/proc/<pid>/exe`,
which names no file after that Horizon ends.

Limits:

- The hook and the holder can be of a newer build than the Horizon that runs.
  A holder refuses a launch document or a protocol that it does not know. The
  panel then runs its program in the process of Horizon and shows one line.
- A panel that started with the incorrect path keeps it until the panel restarts.
- When an update removes the program and installs no new file, the path names no
  file. The hooks and the holder then do not start.
- macOS adds no suffix to the path, so the function does not change it.

## Verification

- `cargo test -p horizon-core --lib program_path` starts a program, replaces its
  file and reads the path that Linux gives. The result is the path of the new
  file. A file that is on the disk keeps its path, also when its name ends with
  ` (deleted)`. A path without the suffix does not change.
- Task K7 of
  [the procedure for kept agents](../testing/procedures/agent-kept-through-restart.md)
  replaces the program file of a running Horizon and restarts an agent panel.
  The new program has a holder, and its hook path names a file that runs.
