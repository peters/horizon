---
procedure: removed-agents
feature: Saved data of agents that Horizon does not support
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Removed agents test procedure

## 1. Purpose

This procedure proves that Horizon starts with saved data that names OpenCode or
KiloCode. Refer to [the ADR](../../architecture/agent-kinds.md) for the rule.

## 2. Applicability

- Candidate: a build with configuration version 20 or later.
- Platforms: Linux and macOS.
- This procedure does not test: two computers with different versions. The tests
  in step 1 of `RMA-01` check the messages between them.

## 3. Safety

> **CAUTION:** USE AN ISOLATED `HORIZON_HOME`. Horizon writes the settings store
> and the saved session in that folder. Do not use the folder of a person.

## 4. Equipment and preconditions

- The isolated desktop fixture (`python3 scripts/device-smoke/serve.py --native-view`).
- The candidate binary.
- An empty folder `$T/work`. `$T` is the folder of the test.

## 5. Setup

1. Make the isolated `HORIZON_HOME` private with `chmod 700`. Horizon does not start
   with a folder that is open to other users.

2. Write this text to `config.yaml` in the isolated `HORIZON_HOME`. Write the full
   path of the folder in the place of `$T/work`.

   ```yaml
   version: 19
   presets:
     - name: Shell
       alias: sh
       kind: shell
     - name: OpenCode
       alias: oc
       kind: open_code
     - name: KiloCode
       alias: kc
       kind: kilo_code
     - name: Pi
       alias: pi
       kind: pi
   workspaces:
     - name: Garden
       terminals:
         - name: Old agent
           kind: open_code
           command: touch
           args: [started]
           cwd: $T/work
           position: [80, 120]
           size: [640, 420]
         - name: Other panel
           kind: shell
           position: [760, 120]
           size: [640, 420]
   ```

   Result: The folder has no `settings.sqlite`.

## 6. Tasks

### 6.1 RMA-01: Load a configuration that names the two agents

1. Run this command.

   ```bash
   cargo nextest run -p horizon-core -p horizon-sync-protocol -p horizon-ui -- \
     removed_agent retired removed_panel_kinds does_not_support
   ```

   Result: All tests pass.

2. Start the candidate with the isolated `HORIZON_HOME`.

   Result: The workspace **Garden** has the panels **Old agent** and **Other
   panel** at their places. Each panel shows a shell.

3. Examine the folder `$T/work`.

   Result: The folder has no file `started`.

4. Open the command palette (`Ctrl+Shift+K`) and type `>`.

   Result: The list **Presets** has **Shell** and **Pi**. It does not have OpenCode
   or KiloCode.

5. Open **Settings**, then **Presets**. Open the list **Kind** of a preset.

   Result: The list has the agents Codex, Claude Code, Agy, Pi and Grok only.

### 6.2 RMA-02: Start again

1. Stop the candidate. Start it again with the same `HORIZON_HOME`.

   Result: The two panels have the same names, places and sizes.

2. Write the settings to a file with `horizon --export-config`.

   Result: The file has `version: 20` or a later version. The list `presets` does
   not have `open_code` or `kilo_code`.

## 7. Pass criteria

- No panel, preset or setting of the person is lost, except the two presets.
- Horizon does not start the program of a removed agent.

## 8. Cleanup

1. Stop the candidate and the fixture. Delete the folder of the test.

   Result: No process of the test runs.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
