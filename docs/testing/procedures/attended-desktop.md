---
procedure: attended-desktop
feature: One selected desktop with optional control
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Attended desktop test procedure

## 1. Purpose

Check that the host shares only one display. Verify local consent, viewer
access, picture updates and the release of held input.

## 2. Applicability

Use the source build on GNOME Wayland or macOS 15.2 or later.
Use a private pair of pipes. No Home or network listener is necessary.
This procedure does not enable unattended access or a login screen.

## 3. Safety

> **CAUTION:** Use only a disposable account and a synthetic display.
> All windows on that display are visible. Control can change the account
> and type in the active app on another display. Use no real data.

Keep the machine unlocked for consent. Never disable a lock or use a
personal desktop to perform the test. Do not store keyboard input or captured images in logs.

## 4. Equipment and preconditions

Use the [build tools](../../agents/build.md). On GNOME, use the
[adapter requirements and tests](../../../crates/horizon-desktop-host/platform/linux/VERIFY.md).
On macOS, install the command line tools for the system SDK. For control,
use a disposable machine with Accessibility access for the helper.
If the system requests screen recording access, use only the test account.

## 5. Setup

1. Run these commands in the repository root.

   ```sh
   cargo test --locked -p horizon-desktop-host
   cargo build --locked -p horizon-desktop-host
   ```

2. On macOS, build the local companion in the same private directory.

   ```sh
   bash crates/horizon-desktop-host/platform/macos/test.sh
   bash crates/horizon-desktop-host/platform/macos/build.sh target/debug
   ```

3. Run `target/debug/horizon-desktop-host --help`.
4. Prepare a synthetic document on a disposable desktop.

## 6. Tasks

### 6.1 HOST-01 — Check the protocol and local selection

1. Run `target/debug/horizon-desktop-host --tailnet`. Check that it
   refuses the old option. It must not issue a code or start a Home.
2. Run `target/debug/horizon-desktop-host --stdio` from an interactive
   terminal. It must refuse terminal input.
3. Save this test as `probe.py` outside the repository.

   ```python
   import subprocess
   import sys

   with subprocess.Popen(["target/debug/horizon-desktop-host", "--stdio"],
                         stdin=subprocess.PIPE, stdout=subprocess.PIPE) as host:
       def send(line):
           host.stdin.write(line + b"\n")
           host.stdin.flush()
       reply = host.stdout.readline(64)
       if "cancel" in sys.argv:
           assert not reply and host.wait(timeout=5) != 0
           sys.exit(0)
       assert reply == b"READY view\n"
       send(b"rate 5")
       def frame(line):
           kind, width, height, size = line.split()
           assert kind == b"JPEG" and 0 < int(size) <= 16 * 1024 * 1024
           assert 0 < int(width) <= 3840 and 0 < int(height) <= 2160
           data = host.stdout.read(int(size))
           assert len(data) == int(size) and data.startswith(b"\xff\xd8")
       frame(host.stdout.readline(64))
       send(b"rate 0")
       while (line := host.stdout.readline(64)) != b"PAUSED\n":
           frame(line)
       send(b"stop")
       host.wait(timeout=5)
   ```

4. Run `timeout 150s python3 /path/to/probe.py cancel`. Click **Cancel**.
   The probe must finish without a frame.

   > **CAUTION:** Select only the synthetic screen. All windows on that screen are visible.

5. Run `timeout 150s python3 /path/to/probe.py`. Select one screen.
   The probe must read a JPEG and a pause reply. The worker must exit.
6. Run the probe again. A new selection must be necessary.

### 6.2 HOST-02 — Check the input boundary

1. Run the tests from section 5. Check the command limits and consent mode.
2. On GNOME, follow the [adapter procedure](../../../crates/horizon-desktop-host/platform/linux/VERIFY.md).
   On macOS, follow the [input checks](../../../crates/horizon-desktop-host/platform/macos/VERIFY.md).
3. Close the parent process during selection. Check that the picker closes.
   Lock the test session after selection. The host must stop.

## 7. Pass criteria

All tasks give the specified results. No separate Home or code appears.
A new session requires local selection. View mode does not request input.

## 8. Cleanup

Close the test document and the private desktop. Remove the test script.
