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

Check that a desktop capture identifies slow startup steps, input, menus and panel creation. Check that a second process cannot mix its timings into the first capture. Check that a headless home capture identifies a slow pass, its slow part and the load of the host.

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

### UI-06 — Headless home

1. Make a private home with the marker, and start a headless home in the second terminal. No window opens.

   ```sh
   home="$lab/home"
   (umask 077 && mkdir -p "$home/.horizon/diagnostics/ui" "$home/services")
   touch "$home/.horizon/diagnostics/ui/enabled"
   env -u DISPLAY -u WAYLAND_DISPLAY HOME="$home" HORIZON_HOME="$home/.horizon" \
     HORIZON_HOME_SERVICE_DIR="$home/services" HORIZON_AGENT_INTEGRATIONS=off \
     "$lab/candidate" home run --port 0 --tailnet-ip 127.0.0.1 &
   ```

   Result: A new `run-*.log` in `$home/.horizon/diagnostics/ui` has one `process_epoch_ms` header, startup steps and one `first_home_tick` line. The line shows the time of the pass and of its six parts: `prepare`, `output`, `host`, `sync`, `panels` and `persist`.

2. Wait for 20 seconds. Read the capture.

   ```sh
   HORIZON_HOME="$home/.horizon" python3 scripts/ui-stalls.py --min-ms 0
   ```

   Result: A quiet home adds no line for each window. A pass of 16.7 ms or more adds a `slow_home_tick` line, and its window adds one `home_ticks` summary. On Linux, a window with a slow pass, or with a pressure share of 10 or more, adds one `host` line with `load1` and the `some avg10` share of each pressure file that the host has.

3. Stop the headless home.

   ```sh
   HOME="$home" HORIZON_HOME="$home/.horizon" HORIZON_HOME_SERVICE_DIR="$home/services" "$lab/candidate" home stop
   wait
   ```

   Result: The process exits. The capture has mode 0600 and contains no keys, terminal output or panel titles.

### UI-07 — Input after a Ctrl-click

1. Start a fresh fixture with `mode=file`.
2. Click an empty position on the board outside the workspace.
3. Click in the fixture terminal.
4. Type `typing after clicking the board` over three seconds while you move the pointer continuously.

   Result: Each character appears once in order. The text keeps up with the keys.

5. Repeat steps 2 to 4 with Ctrl down for the first click only.
   Release Ctrl immediately after the click. Keep the pointer in motion.
   Keep the candidate window in focus throughout the test.

   Result: No menu opens. The characters appear as in step 4.
   The last characters do not wait for the pointer to stop.

6. Hold Ctrl and double-click an empty position in the workspace.

   Result: The menu for a new panel opens once. Click outside it to close it.

7. Run the tests for the intervals between clicks.

   ```sh
   cargo test --locked -p horizon-ui --bin horizon app::canvas_gesture
   ```

   Result: All tests pass. The test with 240 redraws delivers the text and
   pointer events in order on each redraw. A delay in the input queue can
   occur without a long redraw in the capture.

## 7. Pass criteria

All seven tasks produce their stated results. An explicit path belongs to one launch. Each automatic capture belongs to one process. No capture contains keys, terminal output or panel titles.

## 8. Cleanup

1. Close the private window and stop the reader. Remove the private test directory when you have recorded the results.

   Result: The fixture exits and its private display closes.

## 9. Record of results

Report the task IDs, build revision and pass or fail in the pull request. Keep workstation captures local. For a developer's already profiled window, run `python3 scripts/ui-stalls.py --follow` from the source checkout. For a headless home that has the `enabled` marker, run the same command on the computer of the home.
