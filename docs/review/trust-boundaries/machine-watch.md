---
applyTo: "crates/horizon-core/src/machine_watch.rs,crates/horizon-core/src/machine_watch/**,crates/horizon-core/src/place.rs,crates/horizon-ui/src/app/machine_watch.rs,crates/horizon-ui/src/app/machine_watch/**,crates/horizon-ui/src/app/attention.rs,crates/horizon-ui/src/app/attention/**,crates/horizon-ui/src/app/sidebar/list.rs,crates/horizon-ui/src/app/sidebar/machine_sessions.rs"
---

# Trust boundary of the machine watch

Horizon shows remote `tmux` sessions and agent states under each registered
machine in the sidebar, and on open SSH panels that attach to those sessions.
One `ssh` process per machine runs a constant POSIX `sh` script on the machine
and reads bounded reports.

Every byte that the machine returns on standard output and standard error is
untrusted. A compromised machine controls the whole output of its `ssh` child.
The watch reads one fixed report format, drops any report that breaks a bound,
drops malformed session names, and stores no raw screen lines.

The module comment of `crates/horizon-core/src/machine_watch.rs` states the same
rules. Machine records, routes, key paths, and `machines.json` file checks stay
under [`remote-machine-panels.md`](remote-machine-panels.md). Desktop
notification sanitization and rate limits stay under
[`desktop-notifications.md`](desktop-notifications.md).

## What Horizon starts, and what it does not

- **One `ssh` process per machine, up to `MAX_WATCHED_MACHINES` (`8`).** The
  watcher starts `ssh` from `RegisteredMachine::to_ssh_connection()` through
  `WatchTarget`. It sets `BatchMode=yes`, `StrictHostKeyChecking=yes`,
  `ConnectTimeout=10`, `ServerAliveInterval=15`, and `ServerAliveCountMax=3`.
  It omits `-t` so no pseudo-terminal allocates. When a machine binds an
  identity file or `known_hosts` file, the watcher pins `-i`,
  `IdentitiesOnly=yes`, `IdentityAgent=none`, `UserKnownHostsFile`, and
  `GlobalKnownHostsFile=/dev/null`. It rejects unknown SSH options such as
  `ProxyCommand`, `StrictHostKeyChecking=no`, or
  `StrictHostKeyChecking=accept-new`.
- **The remote command is the single word `sh` (`REMOTE_PROGRAM`).** No machine
  field takes part in the remote command word. The reader writes `REMOTE_TEXT`
  to the standard input of the `ssh` child and closes that pipe at once.
- **The remote text is one build constant (`REMOTE_TEXT`).** It uses POSIX `sh`,
  `tmux -u`, and `ps`. No machine name, path, key, or report value enters it.
  It prints a full report only when output changes, and prints one `B` line
  otherwise (`WATCH_INTERVAL_SECS = 2`, `SLOW_INTERVAL_SECS = 30`).
- **Remote `Claude` launches use one constant `--settings` JSON value
  (`REMOTE_CLAUDE_SETTINGS_JSON`).** When `crates/horizon-core/src/place.rs`
  builds a remote command for `PanelKind::Claude` and `args` has no `--settings`
  argument, Horizon appends `--settings` and `REMOTE_CLAUDE_SETTINGS_JSON`. Each
  hook runs a constant POSIX `sh` command that sets `@horizon_state` on
  `$TMUX_PANE` to `working`, `blocked`, `done`, or `idle`. Horizon writes no
  remote file and puts no untrusted value into the hook JSON.
- **Nothing is installed on the machine.** The watcher opens no local port,
  writes no remote file, and accepts no inbound connection from the machine.
- **The setting `features.watch_machine_sessions` disables the watch.** It
  defaults to `true`. When it is `false`, or when zero registered machines
  exist, the watcher starts zero reader threads and zero `ssh` processes.
- **Reconcile and teardown stay off the UI thread.** `MachineWatchController`
  runs `MachineWatch::reconcile_hosts` on a lazy coordinator worker thread. On
  exit or disable, each child stops within `STOP_TIMEOUT` (`5` seconds).

## Untrusted: every byte that the machine returns

- **One fixed format version (`WATCH_FORMAT_VERSION = 1`).** Each report starts
  with `HZ\t1` and ends with `Z`. A report with another version drops whole with
  `ReportError::Version`.
- **Every wire bound drops the whole report.** `parse_report` and the stream
  reader enforce `MAX_LINE_BYTES` (`8192`), `MAX_REPORT_BYTES` (`262144`),
  `MAX_REPORT_LINES` (`768`), `MAX_SESSIONS` (`64`), `MAX_PANES` (`64`),
  `MAX_ROWS` (`6`), and `MAX_COMMAND_LINES` (`3`). Unknown record kinds, invalid
  UTF-8, bad `%<digits>` pane IDs, wrong field counts, and duplicate `X` notes
  drop the whole report.
- **Overlong lines never grow memory.** `read_line_bounded` reads at most
  `MAX_LINE_BYTES` bytes of a line and discards the rest through the fixed
  `BufRead` buffer with no memory growth.
- **Malformed `tmux` session names drop individually.** Every `S` and `P`
  session name passes `machines_file::validate_session_name`
  (`[a-z0-9_-]{1,64}`, no initial `-`). Any other session name drops and never
  enters `MachineWatchSnapshot`.
- **Raw screen lines, pane titles, and `ps` command lines never enter the
  snapshot.** The watcher inspects pane `@horizon_state` (`working`, `blocked`,
  `done`, `idle`), `Codex` title states (`agent_work::title::title_state`),
  interpreter command lines, and the last `MAX_ROWS` screen lines only at parse
  time, then drops them. `WatchedSession` stores only the validated session
  name, optional `WatchedAgent` (`kind`, `state`, sanitized `label`), optional
  sanitized `folder` basename, and optional foreground `command` name, each
  control-stripped and capped at `MAX_NAME_CHARS` (`64`).
- **Standard error of `ssh` stays bounded to `MAX_REFUSAL_BYTES` (`1024`).**
  The reader keeps at most the last `1024` bytes of stderr to classify
  `WatchRefusal` (`HostKeyChanged`, `HostNotTrusted`, `AuthFailed`, `Other`),
  then discards the text. No log line quotes raw `ssh` stderr. Permanent SSH
  refusals (`HostNotTrusted`, `HostKeyChanged`, `AuthFailed`) stop automatic
  retries until the machine configuration changes or a local SSH panel connects
  to that machine.

## What the window does with watched sessions

- **Sidebar rows draw plain text only.** Session names, state badges, and muted
  link labels draw as single-line text cut with an ellipsis. Open SSH panels
  read only the mapped `Attention` enum (`NeedsYou`, `Done`, `Working`, `Idle`)
  for workspace and panel rows. No report field becomes a file path, setting, or
  shell argument.
- **One-click attach and the jump shortcut use only the validated session name
  and the machine record.** `go_to_next_attention` orders open panels and
  unattached watched sessions by `NeedsYou` before `Done` and calls
  `open_watched_machine_session`. That helper checks `validate_session_name`
  again. If a local panel attaches to that `(machine, session)`, Horizon focuses
  that panel. Otherwise, `attach_session_options` opens an SSH panel from the
  machine's validated `SshConnection` with the constant command
  `tmux -u new-session -A -s <session> \; set-option status off`. It leaves
  `machine_session` unset so a panel close detaches without a `tmux` kill.
- **Unfocused desktop notifications follow the panel notification path.** When a
  watched session changes to `NeedsYou` or `Done` while no Horizon window has
  focus, Horizon emits one notification. An attached session routes through
  `HorizonApp::note_attention_changes` with the panel label and workspace name.
  An unattached session routes through `HorizonApp::note_panel_changes` with
  `<machine> · <session>`. Both paths apply `features.notifications`, focus
  suppression, sanitization, markup escape rules, and rate bounds.

## What the machine watch does not guarantee

- **That a remote state is true.** A compromised machine can claim false
  sessions, false agent kinds, or false `NeedsYou` and `Done` states within the
  wire bounds.
- **That every remote process is visible.** Agents outside the user's `tmux`
  server, or renamed binaries whose preset command differs, stay unseen.
- **Instant state updates.** Reports poll every `WATCH_INTERVAL_SECS` (`2`
  seconds), or every `SLOW_INTERVAL_SECS` (`30` seconds) when no `tmux` server
  runs.
- **Isolation from another local process of the same OS user.** Another process
  of the same user can read or edit `<horizon_home>/machines.json` or start
  `tmux` sessions directly.
