---
procedure: panel-restart-context
feature: Context for the conversation after a manual panel restart
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Manual panel restart test procedure

## 1. Purpose

This procedure tests the [decision for a panel restart](../../architecture/panel-restart-context.md).
A new process can get context once for the same conversation. An idle agent
must stay idle.

## 2. Applicability

- Run the automated tests on Linux and macOS.
- Run the desktop task on Linux. It uses two local stand-ins and the real
  work hook of the candidate. It needs no account or model.
- This procedure does not test a provider service or a home restart.
  [DRAIN-08](home-restart-drain.md) tests the restore of a home.

## 3. Safety

> **CAUTION:** USE ONLY THE ISOLATED DESKTOP. A restart ends the program in
> the selected panel.

## 4. Equipment and preconditions

- The task checkout, the Rust toolchain, Git LFS files and Python 3.
- For PRC-4, the [isolated desktop fixture](../../../scripts/device-smoke/README.md#isolated-desktop-fixture)
  with agent integrations on. Use a frozen candidate.
- A new folder outside the private home that the fixture can read.
  A path under `/var/tmp` works with the Linux fixture.

## 5. Setup

1. Set `candidate` to the absolute path of the frozen candidate.
   Record its commit and SHA-256.
2. Make a stand-in that calls the real hook twice for the same event.

   ```bash
   demo=$(mktemp -d /var/tmp/restart-demo.XXXXXX)
   cat > "$demo/agent" <<'PY'
   #!/usr/bin/python3
   import json, os, pathlib, select, subprocess, sys, textwrap

   args = sys.argv[1:]
   resume = "--resume" in args
   session = args[args.index("--resume" if resume else "--session-id") + 1]
   root = pathlib.Path.home()
   example = pathlib.Path(sys.argv[0]).name[-2:]
   log = root / ("example-" + example + ".log")
   project = root / ".claude" / "projects" / "example"
   project.mkdir(parents=True, exist_ok=True)
   transcript = project / (session + ".jsonl")
   if not resume:
       transcript.write_text("{}\n")
   count = len(log.read_text().splitlines()) + 1 if log.exists() else 1
   event = json.dumps(dict(session_id=session, hook_event_name="SessionStart",
                           source="resume" if resume else "startup",
                           transcript_path=str(transcript), cwd=os.getcwd()))
   hook = [os.environ["HORIZON_WORK_EXECUTABLE"], "--agent-work-hook"]

   def context():
       output = subprocess.check_output(hook, input=event, text=True)
       if not output.strip():
           return ""
       return json.loads(output)["hookSpecificOutput"]["additionalContext"]

   first, repeat = context(), context()
   with log.open("a") as out:
       print(json.dumps([os.getpid(), session, first, repeat]), file=out)
   state = "Resumed" if resume else "New"
   print(f"Launch {count}   |   {state} conversation {example}")
   print("Restart notice" if first else "No restart notice on this launch")
   if first:
       print(textwrap.fill(first, 62))
   print("Duplicate notice" if repeat else "No duplicate notice", flush=True)
   if select.select([sys.stdin], [], [], 5)[0]:
       print("Unexpected input", flush=True)
   else:
       print("Idle   |   No terminal input", flush=True)
   os.execl("/bin/cat", "cat")
   PY
   chmod 700 "$demo/agent"
   ln "$demo/agent" "$demo/agent-01"
   ln "$demo/agent" "$demo/agent-02"
   ```

3. Make two panels. Horizon assigns a new ID to each panel.
   The stand-in makes a test transcript for that ID on the first launch.

   ```bash
   python3 - "$demo" <<'PY'
   import json, pathlib, sys
   root = pathlib.Path(sys.argv[1])
   panels = [dict(name="Example " + str(i), kind="claude",
                  command=str(root / f"agent-{i:02d}"),
                  position=[40 + (i-1)*680, 520], size=[650, 400]) for i in (1, 2)]
   (root / "panels.json").write_text(json.dumps(panels))
   PY
   ```

## 6. Tasks

### 6.1 PRC-1 and PRC-2 — Launch and cancellation

1. Run the tests for panel restarts.

   ```bash
   cargo test --locked -p horizon-ui --bin horizon app::panel_restarts::
   ```

   Result: An initial launch and a fresh conversation get no notice.
   A manual restart marks the same session once. An update, a rebind,
   a cancelled request and a launch without hooks get no notice.

### 6.2 PRC-3 — Delivery

1. Run the hook and work store tests.

   ```bash
   cargo test --locked -p horizon-ui --bin horizon restart_context
   cargo test --locked -p horizon-core restart_context
   cargo test --locked -p horizon-core only_a_restored_claude_or_codex_launch
   ```

   Result: A matching resume gets one notice. A second resume, a different
   ID, a subagent, a clear and a fresh start get none. A resume brief stays
   first when both texts apply.

### 6.3 PRC-4 — Panel and sidebar menus

1. Start the fixture with the frozen candidate and the panels file.

   ```bash
   python3 scripts/device-smoke/serve.py --native-view --horizon "$candidate" \
     --panels "$demo/panels.json" --state "$demo/state" --reuse-state
   ```

   Result: The candidate opens on the isolated desktop.

2. Compare the SHA-256 of `/proc/<candidate-pid>/exe` with the recorded hash.
3. Fit the workspace to the window.
4. If a panel shows the conversation view, select the terminal view.
5. Wait five seconds without input.

   Result: Each example shows `Launch 1` and no restart notice.

6. Right-click the title bar of **Example 1**.

   > **CAUTION:** RESTART ONLY THE EXAMPLE PANEL. The previous process stops.

7. Select **Restart**.
8. Wait five seconds without input.

   Result: **Example 1** shows `Launch 2`, `Resumed conversation 01`,
   `Horizon restarted this panel`, `No duplicate notice` and
   `No terminal input`. **Example 2** stays at `Launch 1`.

9. Right-click **Example 2** in the sidebar.

   > **CAUTION:** RESTART ONLY THE EXAMPLE PANEL. The previous process stops.

10. Select **Restart**.
11. Wait five seconds without input.

    Result: **Example 2** shows the same results for conversation 02.
    **Example 1** stays at `Launch 2`. Both panels keep their size and title.

12. Examine the two `example-*.log` files in the private home.

    Result: Each file has two rows with different process IDs and the same
    conversation ID. Only the first hook call of the second row has text.
    No saved setting changes.

### 6.4 PRC-5 — Restart through a mirror

1. Run the tests for the home and the away device.

   ```bash
   cargo test --locked -p horizon-ui --bin horizon sync::actions::tests::panel_restart
   cargo test --locked -p horizon-ui --bin horizon full_device_restarts_a_mirror_on_its_online_home
   ```

   Result: Only the home can start the replacement. An offline home or a
   device with **View & approve** starts nothing.

2. If the relay changes, also do RIG-19 in [the Sync procedure](sync-contract.md).

## 7. Pass criteria

All applicable rows of the ADR pass. A notice cannot start a turn or type
a command. No other panel gets the notice.

## 8. Cleanup

1. Close the candidate window normally.
2. Stop the fixture.

   > **CAUTION:** REMOVE ONLY THE STATE OF THIS RUN. Other folders can
   > contain saved conversations.

3. Remove the private home, the example folder and the frozen candidate.

## 9. Record of results

Record the results by ID, platform, commit and candidate hash in the PR.
Keep private logs outside the repository.
