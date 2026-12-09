---
procedure: agent-host-role
feature: Host role of a panel program (HORIZON_HOST_ROLE)
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Host role of a panel program test procedure

## 1. Purpose

This procedure makes sure that a program in a panel can read whether its
Horizon is a headless home or the desktop app. It also makes sure that a new
Claude Code or Codex session of a headless home gets that fact as context.

## 2. Applicability

- Candidate: a build that sets `HORIZON_HOST_ROLE`.
- Platforms: Linux and macOS.
- This procedure does not test these functions:
  - A real Claude Code or Codex session. Task R1 examines the hook output
    with unit tests, because a real session needs a signed-in agent.
  - The desktop app. The unit tests of task R1 examine the value `desktop`.
  - Pi and Agy sessions. They can read the variable, and they get no context.

## 3. Safety

> **CAUTION:** SET `HOME` AND `HORIZON_HOME` TO THE TEST FOLDERS IN TASK R2.
> Horizon writes agent skills to the home directory when it starts, and a home
> without `HORIZON_HOME` uses the state of the person.

> **CAUTION:** STOP ONLY THE HOME OF THIS RUN. Other Horizon processes can
> hold the work of a person.

## 4. Equipment and preconditions

- A checkout of the candidate and a `horizon` binary built from it
  (`cargo build -p horizon-ui`), as `<bin>/horizon`.
- A new task-owned folder `<run>`, outside `/tmp`. Do not use a computer that
  runs the Horizon home of a person, unless that person agrees.

## 5. Setup

1. Make the private folders:

   ```bash
   install -d -m 700 <run> <run>/home <run>/state
   ```

   Result: The folders exist with mode `0700`.

2. Write the settings file `<run>/horizon.yaml` with one **Command** panel
   that records its variable and then waits:

   ```yaml
   workspaces:
     - name: Host role
       cwd: <run>
       terminals:
         - name: Role probe
           kind: command
           command: sh
           args:
             - -c
             - printf '%s\n' "role=${HORIZON_HOST_ROLE-unset}" > <run>/role.txt; exec cat
   ```

   Result: The file exists.

## 6. Tasks

### 6.1 R1 — The unit tests of the role, the environment and the hook

1. Run the tests:

   ```bash
   cargo test -p horizon-core --lib -- host_role panel::spawn
   cargo test -p horizon-ui -- agent_work_hook
   ```

   Result: All tests pass. They include
   `local_panel_programs_learn_the_host_role_and_other_panels_get_an_empty_value`
   and `each_session_start_of_a_home_tells_claude_and_codex_where_they_run`.

### 6.2 R2 — A panel of a headless home reads `home`

1. Start the home in the foreground with the private state:

   ```bash
   HOME=<run>/home HORIZON_HOME=<run>/state \
     <bin>/horizon --config <run>/horizon.yaml home run --port 0 &
   ```

   Result: The process continues to run.

2. Wait until the file `<run>/role.txt` exists, at most 30 seconds. Then read
   it:

   ```bash
   cat <run>/role.txt
   ```

   Result: The file holds `role=home`.

### 6.3 R3 — A program that Horizon did not start has no value

1. Run the same command line in your own shell, without Horizon:

   ```bash
   env -u HORIZON_HOST_ROLE sh -c 'printf "%s\n" "role=${HORIZON_HOST_ROLE-unset}"'
   ```

   Result: The command prints `role=unset`.

## 7. Pass criteria

- All tests of R1 pass.
- R2 gives `role=home`.
- R3 gives `role=unset`.

## 8. Cleanup

1. Stop the home of this run by its process ID:

   ```bash
   kill <pid of the home>
   ```

   Result: The home process and the `sh` and `cat` processes of the panel are
   gone.

2. Delete `<run>`.

   Result: The folder is gone.

## 9. Record of results

Put the results in the pull request. Keep private evidence out of the
repository.
