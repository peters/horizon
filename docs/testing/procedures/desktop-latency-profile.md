---
procedure: desktop-latency-profile
feature: Desktop latency profiling
platforms: [linux]
cost: none
destructive: no
secrets: none
owner: peters
---

# Measure desktop latency

## 1. Purpose

Check that a desktop capture identifies slow startup steps, input, menus and panel creation. Check that a second process cannot mix its timings into the first capture.

## 2. Applicability

Use a Linux source checkout and the native X11 test fixture. Timings start in the executable after the build. Input-to-redraw ends when the native redraw handler returns. The compositor can present the result later.

## 3. Safety

> **CAUTION:** USE THE PRIVATE TEST DISPLAY. Closing a window or ending its programs on the normal desktop can interrupt the developer's work.

## 4. Equipment and preconditions

Use the Rust build tools, Python 3, the [isolated desktop fixture](../../../scripts/device-smoke/README.md) and a native VNC viewer. Run the commands from the repository root. Keep the two test terminals in this directory.

## 5. Setup

1. Build the release executable. Make a private directory outside your home and copy the executable there.

   ```sh
   cargo build --locked --release --bin horizon
   lab=$(mktemp -d /var/tmp/horizon-profile.XXXXXX)
   target=$(cargo metadata --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')
   install -m 700 "$target/release/horizon" "$lab/candidate"
   printf '%s\n' "$lab"
   ```

   Result: The last line shows the private directory. Set `lab` to this path in the second terminal.

2. Make a launcher for the test modes.

   ```sh
   cat > "$lab/start" <<'SH'
   #!/bin/sh
   dir=$(dirname "$0")
   case "$PROFILE_TEST_MODE" in
     flag) set -- --profile-ui "$@" ;;
     file) set -- --profile-ui-file "$dir/state/capture.log" "$@" ;;
     launcher)
       export HORIZON_UI_PROFILE="$dir/state/launcher.log"
       export HORIZON_UI_PROFILE_PID=$$
       ;;
   esac
   exec "$dir/candidate" "$@"
   SH
   chmod 700 "$lab/start"
   ```

   Result: The launcher can select a capture for one process.

3. For each task, set `mode` to the value in that task. Start the fixture in the first terminal.

   ```sh
   PROFILE_TEST_MODE="$mode" HORIZON_AGENT_INTEGRATIONS=off python3 scripts/device-smoke/serve.py \
     --native-view --saved-session --reuse-state --state "$lab/state" --horizon "$lab/start"
   ```

   Result: `$lab/state/lab.json` shows the private display and its viewer address. The viewer is read-only. Use native input on this display, for example `DISPLAY=<display> xdotool key ctrl+shift+n`. The fixture home is `$lab/state/data/home/.horizon`. Each run uses that same home.

## 6. Tasks

### UI-01 — Disabled baseline

1. Start with `mode=off`. Wait for the board. Close the private window and select **End them and quit** if Horizon asks.

   Result: No `run-*.log` exists in the fixture home's `diagnostics/ui` directory.

### UI-02 — Explicit file and wake

1. Start with `mode=file`. Wait for the board. Read `$lab/state/capture.log` in the second terminal. If you repeat this task, select a new file name in the launcher. An existing file cannot be used with `--profile-ui-file`.

   Result: The file has mode 0600, one `process_epoch_ms` header, startup steps and a `first_ui` line.

2. In a shell panel on the private board, run the candidate with no arguments. Use the absolute path to `$lab/candidate` from setup.

   Result: The command wakes the existing window and returns. The number of headers in `capture.log` stays at one. Close the window.

### UI-03 — Menus and panel creation

1. Start with `mode=flag`. Move the pointer over the panel title for ten seconds. Open its context menu and repeat the pointer movements. Close the menu.

   Result: A new `run-*.log` in `diagnostics/ui` contains both `frames menu=closed` and an open-menu summary. Compare UI duration with `menu_avg_us` and `menu_max_us`. Overlapping UI and redraw times must not be added.

2. Press Ctrl+Shift+N. Wait for the new shell. Close the window normally.

   Result: A `panel=Shell` line shows placement time, creation time and `ok=true`. The final partial frame group is present after shutdown. The directory has mode 0700 and the file has mode 0600.

### UI-04 — Persistent marker and live reader

1. Create `diagnostics/ui/enabled` in the private fixture home. Start the reader in the second terminal.

   ```sh
   diag="$lab/state/data/home/.horizon/diagnostics/ui"
   touch "$diag/enabled"
   HORIZON_HOME="$lab/state/data/home/.horizon" python3 scripts/ui-stalls.py --follow --min-ms 0
   ```

2. Start with `mode=off`. Add a shell panel. Close the window. Start another run with the same mode.

   Result: The reader prints new startup and panel events. Each launch gets a distinct file. Stop the reader, close the window and remove the fixture's `enabled` file. A further launch in this mode creates no capture.

### UI-05 — Nested launcher environment

1. Start with `mode=launcher`. In a shell panel, run the candidate with no arguments. Then run the same candidate with `--profile-ui --blank`. Close the blank window.

   Result: The wake command returns. `$lab/state/launcher.log` contains one process header. The blank window writes its own `run-*.log`. The child uses its own capture even though its terminal inherited the launcher's variables.

## 7. Pass criteria

All five tasks produce their stated results. An explicit path belongs to one launch. Each automatic capture belongs to one process. No capture contains keys, terminal output or panel titles.

## 8. Cleanup

1. Close the private window and stop the reader. Remove the private test directory when you have recorded the results.

   Result: The fixture exits and its private display closes.

## 9. Record of results

Report the task IDs, build revision and pass or fail in the pull request. Keep workstation captures local. For a developer's already profiled window, run `python3 scripts/ui-stalls.py --follow` from the source checkout.
