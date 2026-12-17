---
procedure: agent-auto-mode-start
feature: Automatic mode at the start of an agent panel
platforms: [linux, macos]
cost: none
destructive: yes
secrets: none
owner: peters
---

# Agent automatic mode test procedure

## 1. Purpose

This procedure proves that Horizon starts each agent program in its automatic
mode, and that an earlier version of a program still starts. It also proves
that Horizon changes only the presets that are equal to an earlier default.
A separate task checks which mode label the current screen shows.
[The reference](../../architecture/agent-auto-mode.md) gives the rule.

## 2. Applicability

- Candidate: a checkout of the branch under test.
- Platforms: Linux and macOS.
- This procedure does not test: a real agent program, a sign-in, and the
  decisions of the reviewer of a program. The launch tests use a stand-in program
  that records its arguments. The reader tests use synthetic screens.

## 3. Safety

> **CAUTION:** DO NOT PUT A STAND-IN PROGRAM ON THE `PATH` OF YOUR OWN SHELL.
> A stand-in with the name `codex` hides the real program. Each test makes its
> stand-in in a temporary directory, and removes that directory.

> **CAUTION:** DELETE ONLY THE DIRECTORY IN `auto_mode_home`. The setup changes
> `HOME` in one shell. A delete of `$HOME` in a different shell deletes your
> own home.

## 4. Equipment and preconditions

- The Rust toolchain and the system packages in `AGENTS.md`.
- `cargo-nextest`.
- A home directory for the tests that is not group-writable.
- No Horizon window is necessary. The tasks start no window.

## 5. Setup

1. Go to the root of the checkout.

   Result: `git status` shows the branch under test.

2. Set a private home for the tests.

   ```sh
   auto_mode_home="$(mktemp -d)"
   export HOME="$auto_mode_home"
   export HORIZON_HOME="$auto_mode_home/.horizon"
   ```

   Result: The tests do not read your Horizon settings. If `cargo` is not on
   the `PATH` after this step, set `CARGO_HOME` and `RUSTUP_HOME` to their
   directories in your own home.

## 6. Tasks

### 6.1 AAM-1: The rule gives each agent kind its mode

1. Run the tests of the rule.

   ```sh
   cargo nextest run -p horizon-core -E 'test(agent_auto_mode::tests) and not test(programs)'
   ```

   Result: Each test passes. The tests show these facts:

   - Codex, Claude Code, Agy and Grok get the arguments of their mode.
   - OpenCode, KiloCode and Pi get no arguments.
   - No default argument holds `danger`, `yolo`, `bypass`, `skip` or `always`.
   - Arguments that select a mode, and a custom command, stay unchanged.
     `--profile` and a `-c` override of a mode setting select a mode.
   - A Codex launch with `resume` or `fork` gets no mode.

### 6.2 AAM-2: Each start path uses the rule

1. Run the tests of the start paths.

   ```sh
   cargo nextest run -p horizon-core -E 'test(each_default_preset_starts) | test(a_panel_without_a_preset) | test(a_restored_panel) | test(a_restart_of_an_agent_panel) | test(a_codex_row_resumes) | test(an_agent_on_a_machine)'
   ```

   Result: Each test passes. The table gives the start path of each test.

   | Test | Start path |
   |---|---|
   | `each_default_preset_starts_its_agent_in_the_mode` | New-panel menu, command palette, and a panel that MCP or the CLI makes from a preset |
   | `a_panel_without_a_preset_starts_in_the_mode` | A panel from an away device, and each caller that gives only the kind |
   | `a_restored_panel_with_arguments_from_an_earlier_version_starts_in_the_mode` | A restored panel |
   | `a_restored_panel_keeps_the_mode_that_its_arguments_select` | A restored panel with its own mode |
   | `a_restart_of_an_agent_panel_starts_it_in_its_automatic_mode` | A restart of a panel |
   | `a_codex_row_resumes_with_the_subcommand_of_its_program` | A saved session that a person opens |
   | `an_agent_on_a_machine_starts_in_its_automatic_mode` | A workspace on a machine, `machine` `open`, and the Remote Hosts overlay |

### 6.3 AAM-3: An earlier program still starts

1. Run the tests with the stand-in programs.

   ```sh
   cargo nextest run -p horizon-core -E 'test(programs)'
   ```

   Result: Each test passes for each shell that the computer has. A stand-in
   that knows the mode gets the arguments of the mode. A stand-in that refuses
   the mode, and a stand-in whose `--help` fails, start without them. A
   stand-in Codex whose configuration names a reviewer starts without them. An
   owned launch with a continuation brief keeps the check and the brief.

2. Run the test with a real terminal.

   ```sh
   cargo nextest run -p horizon-core -E 'binary(agent_auto_mode_launch)'
   ```

   The stand-in starts in a real panel and restarts with each of the two
   program versions. The next panel starts a stand-in Claude Code without
   arguments. The last panel resumes a saved Codex session with no saved
   options and restarts it. Both launches use `--no-alt-screen` once before
   `resume` and the same session ID. Neither launch adds an approval mode.

3. Check custom arguments, a named program and a panel without a binding.

   ```sh
   cargo nextest run -p horizon-core -- exact_resume a_codex_row_resumes_with_the_subcommand
   ```

   The default program without saved options uses the inline screen for
   an exact resume. A command or options that the person supplied stay in
   place. A fresh start without a binding gets no resume command.

### 6.4 AAM-4: The migration changes only untouched presets

1. Run the tests of the migration.

   ```sh
   cargo nextest run -p horizon-core -E 'test(config_migration::tests::agent_auto_mode)'
   ```

   Result: Each test passes. The tests show these facts:

   - A version 15 store with the default `Codex` preset gets the arguments of
     the mode, and Horizon writes the store.
   - The `Grok` preset keeps its empty arguments. The launch adds the mode.
   - A preset with a changed name, alias, command, argument list or resume mode
     stays unchanged.
   - A version 16 store keeps a preset from which a person removed the
     arguments.

### 6.5 AAM-5: A real program on your computer accepts the check

Do this task only on a computer where the agent program is installed. The task
starts no agent session.

1. Run the check of Codex in your login shell.

   ```sh
   codex --help 2>/dev/null </dev/null | grep -F -e "--approve-for-me" >/dev/null && echo "mode known" || echo "mode not known"
   ```

   Result: Codex 0.147.0 or later prints `mode known`. An earlier Codex prints
   `mode not known`.

2. Run the check of Grok in your login shell.

   ```sh
   grok --help 2>/dev/null </dev/null | grep -F -e "acceptEdits, auto," >/dev/null && echo "mode known" || echo "mode not known"
   ```

   Result: A Grok Build with the automatic mode prints `mode known`.

### 6.6 AAM-6: Read the mode label from the current input box

1. Run the reader and panel tests.

   ```sh
   cargo nextest run --locked --workspace -E 'binary(agent_mode_label) | test(mode_label) | binary(pending_messages)'
   ```

   The reader recognizes the three labels in both color schemes. A partial
   box, old output or a code sample gives no label. The panel keeps the
   draft when the label changes. It gives no old label after a session
   change, even if the new terminal has the same update counter.

## 7. Pass criteria

- Each test of tasks AAM-1 to AAM-4 and AAM-6 passes on Linux and on macOS.
- No test starts a real agent program.
- Task AAM-5 prints `mode known` for each installed program that has the mode.

## 8. Cleanup

> **CAUTION:** DELETE ONLY THE DIRECTORY IN `auto_mode_home`. Do this step in
> the shell of the setup. If the variable is empty, do not delete a directory.

1. Remove the private home of the tests.

   ```sh
   [ -n "$auto_mode_home" ] && rm -rf "$auto_mode_home"
   ```

   Result: The temporary directory is gone.

2. Close the shell that has the changed `HOME`.

   Result: Your own shell has its usual home again.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
