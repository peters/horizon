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

1. Build the release executable with the features of the desktop under test.
   Copy the executable to a private test directory.
2. Start the isolated desktop fixture from the repository root. Set
   `HORIZON_UI_PROFILE` to an absolute file path inside the fixture state
   directory. Use `--native-view` and the frozen executable.
3. Wait for the board. Check the profile for the startup steps and
   `first_ui`. The `app_ms` value gives the time since the process started.
   It excludes launcher updates and the build.
4. Move the pointer over the same area for ten seconds with the menu
   closed, then with the panel title menu open. Repeat both passes.
   Check that the profile identifies the menu and the closed state.
   Compare the average and maximum UI pass durations and the menu timings.
   A pass measures the application UI callback. It excludes the GPU present.
5. Press Ctrl+Shift+N to add a shell panel. Wait until its prompt appears.
   Check that one panel creation record shows its type, both durations and
   the result. Repeat with the preset picker.
6. Close the test window normally. Verify that the last partial group of
   UI passes is in the profile. Run a second time with the variable unset.
   Verify that the app starts and that it adds no lines to the previous file.

## Monitor a workstation

Start `./horizon --profile-ui` in a source checkout to profile one launch.
An installed release uses `horizon --profile-ui`. If a window already runs,
the ordinary launch wakes it. Enable profiling when that window starts to
measure its UI. The startup clock starts when the binary runs, after any
build step.

Create `diagnostics/ui` under the selected Horizon home with mode 0700.
Create the empty file `diagnostics/ui/enabled` there to enable captures in a
build with desktop profiling. The default home is `~/.horizon`.
Each graphical launch opens a private `run-*.log`. An explicit
`HORIZON_UI_PROFILE` path selects the output file for one run.

Run `python3 scripts/ui-stalls.py --follow` while the window is in use.
The reader prints existing slow events and follows new runs. Use
`--min-ms 50` to show only events of at least 50 ms. The app records slow
UI and native callbacks from 16.667 ms. Creation and startup durations are
recorded at all speeds. `native_redraw` includes the application UI and the
native graphics handler. Overlapping durations must not be added.
The input-to-redraw events measure time from the first native input dispatched
to a window until its next redraw handler returns. They exclude time before
dispatch and time until the screen presents the result.
