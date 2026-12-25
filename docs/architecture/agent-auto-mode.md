# Automatic mode of agent panels

## Context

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

## Decision

### The mode on a live screen

Launch arguments give the requested mode. A program can refuse that mode,
or a person can change it during the session. Read the label and the input
field from the same terminal snapshot.

`ConversationSource::observed_mode_label` returns the label only for a
current, settled screen of a live panel. The terminal must be the same
instance that supplied the screen. A new session can have the same update
counter as an earlier one. The Claude Code reader recognizes
`auto mode on`, `manual mode on` and `plan mode on` below a complete input
box with known colors and a cursor. For other programs, missing rows, an
old snapshot or an uncertain match, the result is unknown (`None`). Keep
the draft even when the label cannot be read.

A program can draw a copy of the input box. The label describes only the
screen. It cannot prove a permission, an available choice or a change in
access. Never use the label to change a setting, approve a request or send
input. Do not save it or send it to another device.

When the model picker is available, **Agent access** shows **Access unknown**.
If a current screen label is available, show it separately as text from
the terminal. Neither the catalog of models nor the launch arguments give
the current permissions or the choices for this session.

**Open Terminal** changes the view of the same panel. It keeps the draft
and sends no keys. Wait for the release of `Enter` before the switch.
Otherwise a repeat can reach the prompt and approve a request.
The person checks the controls in that program and
chooses **Conversation** to return. For example, an idle Codex prompt has
[commands to check access](https://learn.chatgpt.com/docs/developer-commands#update-permissions-with-permissions).
In Claude Code, [the mode shortcut](https://code.claude.com/docs/en/permission-modes)
can also approve an open plan. Never send it to discover the mode.
A change to the launch arguments requires a new session.

### The mode at launch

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
| Codex | `--sandbox`, `-s`, `--ask-for-approval`, `-a`, `--dangerously-bypass-approvals-and-sandbox`, `--yolo`, `--full-auto`, `--not-so-yolo`, `--profile`, `-p`, and a `-c` override of `approval_policy`, `approvals_reviewer`, `sandbox_mode` or `default_permissions` |
| Claude Code | `--permission-mode`, `--dangerously-skip-permissions` |
| Agy | `--mode`, `--dangerously-skip-permissions` |
| Grok | `--permission-mode`, `--always-approve`, `--yolo` |

To start an agent in a different mode, write the arguments of that mode in the
preset. Example: `--permission-mode manual` for Claude Code, or
`--ask-for-approval on-request` for Codex.

## Codex

`--approve-for-me` is three overrides of the Codex configuration:
`approvals_reviewer = "auto_review"`, `approval_policy = "on-request"` and
`sandbox_mode = "workspace-write"`
(`SharedCliOptions::take_auto_review_config_overrides` in
`codex-rs/utils/cli/src/shared_options.rs`). An override has precedence over
`config.toml`. Thus three more conditions apply to a launch of Codex:

- **The configuration names a reviewer.** The launch does not add the mode when
  a line of the Codex configuration sets `approvals_reviewer`. The launch reads
  `config.toml` in `CODEX_HOME` (or in `~/.codex`) and `.codex/config.toml` in
  the working directory, with `grep`, in the same check as `--help`. Horizon
  itself does not read these files. The mode still has precedence over an
  `approval_policy` and a `sandbox_mode` in the configuration.
- **The launch resumes or forks a conversation.** A launch with the `resume` or
  `fork` subcommand does not get the mode. Codex can stop with an error when it
  cannot apply the mode to a saved conversation
  (`resume_thread_with_permission_overrides` in
  `codex-rs/tui/src/app_server_session/rollout_history.rs`, and
  `initial_resume_update` in `codex-rs/tui/src/resume_permissions.rs`), for
  example a conversation from a different directory. Without the mode, Codex
  restores the settings that the conversation had. A conversation that started
  in the mode thus continues in it.
- **The organization forbids the reviewer.** Codex still starts. When
  `allowed_approvals_reviewers` in the requirements does not permit
  `auto_review`, Codex uses the required reviewer and shows a warning
  (`apply_requirement_constrained_value` in `codex-rs/core/src/config/mod.rs`,
  and `resolve_guardian_reviewer` in
  `codex-rs/core/src/config/guardian_policy.rs`).

The source files are from Codex 0.174.0.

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

  A Codex launch on these two paths that resumes a conversation does not get
  the mode, see the Codex section.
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
codex $(codex --help 2>/dev/null </dev/null | grep -F -e "--approve-for-me" >/dev/null && { grep -q -s -E -e "^[[:space:]]*approvals_reviewer[[:space:]]*=" "${CODEX_HOME:-$HOME/.codex}/config.toml" .codex/config.toml || printf %s "--approve-for-me"; }) --no-alt-screen
```

For an interactive Codex launch on the home, one `--help` result also selects
`--no-daemon`, see [the ADR](codex-hook-owner.md). A launch that resumes or
forks a conversation then reads `--help` too, but only for `--no-daemon`.

On a machine, `sh` reads the check, because the login shell there is not known:

```sh
sh -c 'if codex --help 2>/dev/null </dev/null | grep -F -e "--approve-for-me" >/dev/null && { grep -q -s -E -e "^[[:space:]]*approvals_reviewer[[:space:]]*=" "${CODEX_HOME:-$HOME/.codex}/config.toml" .codex/config.toml; test $? -ne 0; }; then exec codex --approve-for-me "$@"; else exec codex "$@"; fi' sh --no-alt-screen
```

The check adds approximately 15 ms to a launch of Codex and 40 ms to a launch
of Grok (one run of `--help` on a Linux x64 computer). Horizon does not show
the command line of a launch in a window or in a log. The arguments in the
panel details and in the saved session are the arguments of the preset.

The arguments of Claude Code and Agy have no check. Their default presets
passed these arguments before this rule, and each program starts in its manual
mode when the automatic mode is unavailable.

## Limits

- On the home, the check uses the syntax of bash, zsh, sh, dash and ksh. With a
  different login shell, for example fish, a launch of Codex or Grok does not
  add the arguments.
- Claude Code before 2.1.83 and Agy before 1.3.5 do not know their arguments.
  Update the program, or write a different mode in the preset.
- Horizon does not read the configuration files of an agent program. Only a
  reviewer in the Codex configuration stops the mode, see the Codex section.
  Each other mode that only a configuration file selects loses against the
  arguments of the launch.
- The launch of Codex finds a `.codex/config.toml` only in the working
  directory, not in a parent directory.
- The source of Codex does not show what the service does when the account
  cannot use the automatic reviewer. The start of Codex does not depend on it.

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

## Verification

- Run `cargo test -p horizon-ui model_picker::access`. Check the draft
  and focus after return from **Terminal**. The terminal must receive zero
  input bytes. Remove the mode label and check that the hint
  disappears. A new approval must receive no answer.
- `agent_mode_label` checks the three labels in light and dark colors.
  An old box, a code sample, a partial box and an unknown program must
  give no label.
- `panel::conversation::tests::worker::mode_label` checks a change of mode
  with the same draft. The old label must disappear as soon as the screen
  changes. Closing the panel or replacing the session must clear it, even
  when two terminals have the same update counter.

- `agent_auto_mode/tests.rs` tests the rule and each start path on the home.
- `agent_auto_mode/tests/programs.rs` starts a stand-in program through each
  installed shell. One stand-in knows the mode, one refuses it, and one fails
  on `--help`. The tests also write a Codex configuration with and without a
  reviewer, and they start an owned launch with a continuation brief.
- `place.rs` tests the launch on a machine.
- `config_migration/tests/agent_auto_mode.rs` tests the migration.
- [The test procedure](../testing/procedures/agent-auto-mode-start.md) gives
  the steps for a person.
