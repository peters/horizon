# ADR for the agents that Horizon supports

Accepted on 2027-01-01.

## Context

Horizon knows each coding agent by a panel kind. The kind selects the program,
the mode of the program, the reader of the conversation, the Stop key and the
sessions that a panel can continue. Each kind needs tests with the real program,
and the program changes often. OpenCode and KiloCode had no check with a real
program, no report of a turn and no browser tools. Their screens also needed
code that no other agent uses.

A kind has a name in files that belong to a person, and a number in messages
between computers. Thus the removal of a kind must not damage a saved file, and
it must not mislead a computer with an older Horizon.

## Decision

### Supported agents

Horizon supports five coding agents: Claude Code, Codex, Agy, Pi and Grok. It
supports OpenCode and KiloCode no more. A person can still start these programs
in a Shell panel or from a preset of the kind `command`. Horizon then shows a
terminal. It gives no conversation, no state and no continued session.

### Saved data

`crates/horizon-core/src/retired_panel_kinds.rs` rewrites the text of a saved
file before the typed parse. It applies to an imported configuration, to the
settings store and to a saved session.

- **A preset of a removed agent goes.** The other presets stay in their order.
  Configuration version 20 writes the shorter list to the store one time.
- **A panel of a removed agent becomes a Shell panel.** It keeps its name, ID,
  folder, position, size and place in the workspace. It does not keep the
  program, the arguments, the session or the settings for continued work. Thus
  Horizon does not start the old program. The panel stays, because its name and
  its folder show the person where the work was.
- **Other data stays unchanged.** Only an entry in `presets`, `terminals` or
  `panels`, a `template` and a `session_binding` can change. Text that the
  rewrite cannot read goes to the typed parse, which reports the problem.

The earlier migration steps of these two presets do nothing now. The steps of
the other agents stay as they are, so a configuration of each earlier version
still loads.

### Messages between computers

- **The numbers stay reserved.** `PanelKind` in `horizon_sync_v2.proto` reserves
  the numbers `5` and `7` and the two names. A new kind never uses them. An older
  computer would show the new kind as the old agent.
- **An older home can publish such a panel.** The decoder changes an unknown
  number to `Unspecified` and keeps the other panels. The device shows the name
  of the panel and the placeholder of a panel type with no mirror (`SYNC-07`).
- **An older device can ask for such a panel.** The home answers `Refused` with
  the text `This home does not support this kind of panel.` and starts nothing.
  This applies to a new panel without a known kind, and to a panel on a machine
  with an unknown program name. Before, the home started a Shell in such a case.
  That looked like a successful start of the agent.

### Limits

- Horizon does not remove the sessions, the settings or the programs of the two
  agents from the computer.
- An SSH panel whose own remote command starts one of the two programs keeps that
  command. Its kind is `ssh`.
- `plugin_install` still removes the skills that an older Horizon wrote in the
  folders of the two agents. It writes nothing there.

## Verification

| Rule | Check |
|---|---|
| A configuration of each version from 1 to 19 loses only the presets of the two agents. | `a_config_of_each_older_version_loses_only_the_presets_of_the_removed_agents` |
| A settings store of version 19 loads and is written again without them. | `a_store_of_v19_with_the_removed_agents_loads_and_is_written_back_without_them` |
| A saved panel comes back as a plain Shell panel, and the other panels do not change. | `a_saved_panel_of_a_removed_agent_comes_back_as_a_plain_shell_in_its_place`, `a_panel_row_of_a_removed_agent_loads_as_a_shell_and_the_next_save_replaces_the_row` |
| The rewrite does not change other data with the same name. | `a_binding_to_a_removed_agent_goes_and_other_data_with_its_name_stays` |
| Text that is not YAML or JSON stays unchanged. | `content_that_is_not_yaml_comes_back_untouched`, `json_without_retired_kinds_or_malformed_comes_back_untouched` |
| No kind has the reserved numbers or names, and a catalog of an older home keeps all its panels. | `no_panel_kind_takes_the_number_or_the_name_of_a_removed_agent`, `a_catalog_of_an_older_home_keeps_all_its_panels_and_sessions` |
| A device shows a placeholder for the panel of an older home. | `a_panel_of_a_removed_agent_on_an_older_home_shows_a_placeholder_beside_the_other_panels` |
| A home refuses the request of an older device and starts nothing. | `home_refuses_a_new_panel_of_a_kind_that_it_does_not_support`, `home_refuses_a_machine_panel_with_a_program_that_it_does_not_support` |

Run the checks on Linux or macOS:

```bash
cargo nextest run -p horizon-core -p horizon-sync-protocol -p horizon-ui -- \
  removed_agent retired removed_panel_kinds does_not_support
```

[The test procedure](../testing/procedures/removed-agents.md) gives the steps
with the program.
