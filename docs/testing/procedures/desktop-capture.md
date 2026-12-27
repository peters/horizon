---
procedure: desktop-capture
feature: Local Wayland capture
platforms: [linux]
cost: none
destructive: no
secrets: none
owner: peters
---

# Desktop capture test procedure

## 1. Purpose

Check the first frame and a pause with immediate resume on a static output.
Check that a wrong name cannot select another output.

## 2. Applicability

Use this procedure for the Linux `horizon-desktop` crate. It does not test
a viewer, network transport, VNC or input.

## 3. Safety

> **CAUTION:** USE ONLY THE ISOLATED DESKTOP FOR THIS TEST. A capture can
> include all visible windows on an output.

## 4. Equipment and preconditions

- Use an unprivileged account on a Linux test machine.
- Install Rust, the Wayland client library, Sway and `swaymsg`.
- Start a Bash shell at the root of the candidate checkout.

## 5. Setup

1. Build the example.

   ```bash
   cargo build --locked -p horizon-desktop --example capture
   example="${CARGO_TARGET_DIR:-target}/debug/examples/capture"
   ```

   Result: Cargo builds the example without a desktop connection.

2. Start a private Sway instance with one headless output.

   ```bash
   runtime=$(mktemp -d /tmp/horizon-capture.XXXXXXXX)
   env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET -u DISPLAY -u SWAYSOCK \
     XDG_RUNTIME_DIR="${runtime:?}" WLR_BACKENDS=headless WLR_RENDERER=pixman \
     WLR_HEADLESS_OUTPUTS=1 sway --config /dev/null &
   sway_pid=$!
   ```

   Result: Sway starts without a physical display.

3. After Sway starts, examine the output and socket.

   ```bash
   swaymsg -s "$runtime"/sway-ipc.*.sock -t get_outputs
   socket=$(find "${runtime:?}" -maxdepth 1 -type s -name 'wayland-*')
   test -S "$socket"
   ```

   Result: The output is `HEADLESS-1`. The socket test passes.

## 6. Tasks

### 6.1 DC-1 — First frame and resume

1. Run the example on the private socket.

   ```bash
   env -u WAYLAND_SOCKET -u WAYLAND_DEBUG WAYLAND_DISPLAY="${socket:?}" "$example" HEADLESS-1
   ```

   Result: The example exits with status zero. Both `frames` and
   `resumed_frames` are positive. The width and height match the output.
   One frame per watch is enough for a static screen.

### 6.2 DC-2 — Output selection

1. Run the example without an output name.

   ```bash
   env -u WAYLAND_SOCKET WAYLAND_DISPLAY="${socket:?}" "$example"
   ```

   Result: The example prints the usage and exits with a nonzero status.

2. Specify an output that does not exist.

   ```bash
   env -u WAYLAND_SOCKET -u WAYLAND_DEBUG WAYLAND_DISPLAY="${socket:?}" "$example" NO-SUCH-OUTPUT
   ```

   Result: The example reports a capture failure and exits with a nonzero status.

## 7. Pass criteria

Both tasks give the specified results. The example writes no image file
and changes no saved settings.

## 8. Cleanup

1. Stop only the private Sway instance.

   ```bash
   swaymsg -s "${runtime:?}"/sway-ipc.*.sock exit
   wait "$sway_pid"
   ```

   Result: The private Sway process stops.

> **CAUTION:** REMOVE ONLY THE EMPTY TEST DIRECTORY. Other directories can
> contain active sockets.

2. Remove the empty directory.

   ```bash
   rmdir "${runtime:?}"
   ```

   Result: The private directory no longer exists.

## 9. Record of results

Record the candidate, counts, dimensions and exit status in the pull request
or a [test report](../reports/TEMPLATE.md). Keep images and local paths private.
