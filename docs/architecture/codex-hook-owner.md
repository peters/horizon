# ADR for the panel of a Codex hook event

## Context

A Codex panel reports its turns through hooks. The hook program reads the panel
and the owner value from its environment, `HORIZON_WORK_PANEL` and
`HORIZON_WORK_OWNER`. The environment comes from the Codex process that runs
the hook.

Codex 0.160.0 and later can run conversations in one shared background process
(the daemon). The first Codex program that uses it starts it, and later programs
connect to it. The daemon keeps the environment of the program that started it,
and it runs the hooks of each conversation itself. Thus an event of one panel
can have the owner value of a different panel, or of a panel that is closed. The
hook input of Codex names no client and no panel.

Codex does not use the daemon when its command line has a `-c` option. Horizon
gives such options for its browser tools to a panel with the default command.
Thus the fault shows in panels that have their own command without `-c`.

The order of the turns decides what the fault shows. A work record keeps the
first Codex session that it gets, and it takes a different session only under
the rules for a [new session](../review/trust-boundaries/agent-work-ledger.md).
For example, panel L started the daemon and panel M uses it. When M has the
first turn, the record of L follows M, and the later turns of L change nothing.
When L has the first turn, its record refuses the events of M, and the fault
does not show.

The Codex documentation gives `--no-daemon` and the fields of the hook input. It
does not tell which process runs a hook. These facts about the daemon come from
the source and the behavior of Codex 0.180.0 and are not a documented contract:

- The daemon runs the hooks as its own children.
- The daemon has its own session without a terminal.
- A `-c` option keeps a conversation out of the daemon.

If a later version changes them, do task A15 again.

## Decision

1. **The launch names the terminal session of the panel.** The command line of
   a Codex panel starts with `HORIZON_WORK_SESSION=$$`. `$$` is the login shell
   of the panel. It leads the terminal session of the panel, also below a
   [panel holder](panel-holder.md). Each launch without a value clears the
   variable, so a nested launch does not get the value of a different panel.
2. **The hook compares the session of the Codex process.** The hook command
   uses `exec`, so the parent of the hook program is the Codex process. The
   hook accepts the event only when the session ID of that process is
   `HORIZON_WORK_SESSION`. Reason: a daemon starts its own session, so it is in
   the session of no panel. Codex starts each hook in a new session, so the
   session of the hook itself shows nothing.
3. **Without a value, the terminal decides.** The value is missing in a panel
   that started before this rule, and with a login shell that does not read
   this syntax, for example fish. The hook then accepts the event only when the
   Codex process has a controlling terminal. A daemon has none. The rule does
   not use "leads its own session": a shell that has one command to run can
   replace itself with Codex, and Codex then leads the session of the panel.
4. **An event without a certain panel is dropped.** The hook writes one line to
   standard error, gives exit code `0` and changes no file. The line has no
   value from the environment. The screen and the title of the terminal then
   give the state, as for a panel without a record.
5. **An interactive Codex panel runs without the daemon.** The launch adds
   `--no-daemon` when the `--help` text of the program names it. It uses the
   same `--help` result as the
   [automatic mode](agent-auto-mode.md#earlier-versions-of-a-program), in the
   terminal of the panel. The launch adds the option only for the program
   `codex` and for a new, resumed or forked conversation. It does not add the
   option when the arguments have a different subcommand, such as `exec` or
   `agents`, or `--remote`, or name a daemon. The saved command and the panel
   details do not change.

Rules 1 to 4 give the safety. Rule 5 keeps the reports of a panel that otherwise
uses the daemon. A default panel gets the option too. Its reports then do not
depend on the `-c` options of the browser tools.

Limits:

- A panel that uses the daemon has no hook reports. This applies to a preset
  with a different program name or a program path, to an unknown argument, and
  to `--remote`.
- The session check stops a wrong report from a shared process. It is not a
  protection from a hostile process of the same user. The owner value stays
  the capability of the panel.
- A `codex app-server` that a person starts in the terminal of a Codex panel is
  in the session of that panel. Its events count for that panel.
- A process ID can be used again after its process ends. The panel shell is
  alive while its panel is alive, so no other session has its ID.

## Verification

- `cargo test -p horizon-core --lib codex_session` does the launch through a
  real panel holder and each installed shell, with Codex as a child of the
  shell and in place of the shell. The session agrees after a new link to the
  holder. A process in a new session without a terminal is refused with a value
  of a different panel, an empty value and no value.
- `cargo test -p horizon-ui --test agent_work_hook` runs the hook program from a
  process in a different session with the current owner value of one of two
  panels in one folder. The two work records do not change, the exit code is
  `0` and there is one line on standard error. The hooks of Claude Code do not
  use the check.
- `cargo test -p horizon-core --lib agent_auto_mode` gives the arguments for a
  Codex version with and without the option, with one `--help` run, and the
  launches that do not get the option.
- [The agent attention procedure](../testing/procedures/agent-attention.md),
  task A15, uses real Codex panels and a daemon that a different panel started.
  The first turn is in the second panel with its own command. No record changes
  with this rule. Without it, the record of the first panel changes. The
  procedure also does turns in two default panels, before and after a restart of
  the home.
