# Automatic mode of agent panels

Horizon starts each agent program in its automatic mode, when the program has
one. This document gives the mode of each program, the rule that selects it,
and the limits of the rule.

## What an automatic mode is

In an automatic mode the agent program reviews its own approval requests. The
program does not stop for each request, and it keeps its sandbox and its
checks. A mode that removes the sandbox or approves each action without a
review is not an automatic mode. Horizon never selects such a mode.

## Mode of each agent program

| Agent kind | Arguments | First version | Effect |
|---|---|---|---|
| Codex | `--approve-for-me` | Codex 0.147.0 | A reviewer agent decides each approval request. The `workspace-write` sandbox stays on. |
| Claude Code | `--permission-mode auto` | Claude Code 2.1.83 | A classifier model reviews each action before it runs. |
| Agy | `--mode auto` | Agy 1.3.5 | Edits in the workspace and sandboxed commands run. An action with a high risk still asks. |
| Grok | `--permission-mode auto` | Not documented | A classifier checks each tool call. A call that it does not permit asks. |
| OpenCode | None | - | `--auto` approves each action without a review. Horizon does not pass it. |
| KiloCode | None | - | `--auto` approves each action without a review. Horizon does not pass it. |
| Pi | None | - | Pi has no approval requests and no sandbox. |

Sources: the `--help` text of each program, the permission documents of Claude
Code, Codex, Antigravity, Grok Build, OpenCode and Kilo, and the Pi README.

The account or the organization can make a mode unavailable. Claude Code, Agy
and Grok then start in their manual mode. Codex applies the policy of the
organization.

## Rule

One rule in `crates/horizon-core/src/agent_auto_mode.rs` gives each launch its
arguments. `panel::spawn` uses it for a launch on the home, and `place` uses it
for a launch in a `tmux` session on a machine. No other code writes the command
line of an agent program.

The launch gets the arguments of the automatic mode when these two conditions
are true:

- The program is the default program of the agent kind, for example `codex`.
- The arguments of the launch select no approval mode and no sandbox mode.

If the arguments select a mode, the launch passes them unchanged. If the preset
has a custom command, the launch passes its arguments unchanged.

These arguments select a mode:

| Agent kind | Arguments that select a mode |
|---|---|
| Codex | `--sandbox`, `-s`, `--ask-for-approval`, `-a`, `--dangerously-bypass-approvals-and-sandbox`, `--yolo`, `--full-auto`, `--not-so-yolo`, and a `-c` override of `approval_policy`, `approvals_reviewer` or `sandbox_mode` |
| Claude Code | `--permission-mode`, `--dangerously-skip-permissions` |
| Agy | `--mode`, `--dangerously-skip-permissions` |
| Grok | `--permission-mode`, `--always-approve`, `--yolo` |

To start an agent in a different mode, write the arguments of that mode in the
preset. Example: `--permission-mode manual` for Claude Code, or
`--ask-for-approval on-request` for Codex.

## Start paths

The rule applies to each path that starts an agent panel:

- A preset from the new-panel menu or the command palette.
- A panel that an MCP tool or the CLI makes, which includes `machine` `open`.
- A panel that an away device makes, with or without a preset of the home.
- A panel in a workspace on a machine, and a launch from the Remote Hosts
  overlay.
- A session that a person opens from the list of saved sessions.
- A panel that Horizon restores from a saved session, also when its saved
  arguments are from an earlier version.
- A panel that restarts, which includes the restart after a planned restart of
  the home.

## Earlier versions of a program

An earlier version of a program can refuse arguments that it does not know.
Then the panel does not start. To prevent this, a launch of Codex or Grok reads
the `--help` text of the program first. The launch adds the arguments only when
the text names the mode.

The check is part of the command line of the launch, so it runs in the terminal
of the panel and not on the UI thread. Horizon keeps no result of the check.
An update of the program applies at the next launch. If the program is missing,
or `--help` fails, the launch has the arguments that it had before this rule.

On the home, the command line holds a command substitution:

```sh
codex $(codex --help 2>/dev/null </dev/null | grep -F -e "--approve-for-me" >/dev/null && printf %s "--approve-for-me") --no-alt-screen
```

On a machine, `sh` reads the check, because the login shell there is not known:

```sh
sh -c 'if codex --help 2>/dev/null </dev/null | grep -F -e "--approve-for-me" >/dev/null; then exec codex --approve-for-me "$@"; else exec codex "$@"; fi' sh --no-alt-screen
```

The arguments of Claude Code and Agy have no check. Their default presets
passed these arguments before this rule, and each program starts in its manual
mode when the automatic mode is unavailable.

## Limits

- On the home, the check uses the syntax of bash, zsh, sh, dash and ksh. With a
  different login shell, for example fish, a launch of Codex or Grok does not
  add the arguments.
- Claude Code before 2.1.83 and Agy before 1.3.5 do not know their arguments.
  Update the program, or write a different mode in the preset.
- The rule does not read the configuration files of an agent program. A mode
  that only a configuration file selects loses against the arguments of the
  launch.

## Presets and migration

The default presets of Codex, Claude Code and Agy show the arguments of the
mode. Thus the Settings window shows how each of these agents starts. For
Codex, the launch changes these arguments into the checked form.

The default preset of Grok has no arguments. A Grok panel can continue its work
after a restart only when its launch has no arguments. The launch adds the mode
of Grok, as for each launch that selects no mode.

Config version 16 changes one preset, and only when it is equal to the default
of version 15: the `Codex` preset with the arguments `--no-alt-screen` gets
`--approve-for-me --no-alt-screen`.

A preset with a different name, alias, command, argument list, resume mode or
SSH connection stays unchanged. Horizon does the migration when it loads the
settings store, see [the settings store](settings-store.md). Horizon does not
add the arguments again when a person removes them from a preset of version 16.
The rule still applies to the launch.

## Tests

- `agent_auto_mode/tests.rs` tests the rule and each start path on the home.
- `agent_auto_mode/tests/programs.rs` starts a stand-in program through each
  installed shell. One stand-in knows the mode, one refuses it, and one fails
  on `--help`.
- `place.rs` tests the launch on a machine.
- `config_migration/tests/agent_auto_mode.rs` tests the migration.
- [The test procedure](../testing/procedures/agent-auto-mode-start.md) gives
  the steps for a person.
