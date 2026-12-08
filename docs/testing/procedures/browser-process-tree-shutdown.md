---
procedure: browser-process-tree-shutdown
feature: Browser process tree shutdown on desktop and headless home stop paths
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Browser process tree shutdown test procedure

## 1. Purpose

This procedure proves that a stopped Horizon process stops every local browser
process tree that it started. It tests `SIGTERM`, `SIGINT`, `SIGKILL`, and
normal window close on the desktop app. It also tests `SIGTERM`, `SIGKILL`, and
`horizon home stop` on the headless home.

## 2. Applicability

- Candidate: Any build of the `horizon` binary on Linux or macOS.
- Platforms: Linux (with Xvfb and openbox, or a desktop session) and macOS.
- Watchdog: On `SIGKILL`, the operating system stops the Horizon process
  immediately, without signal handlers or exit cleanup. Each local browser
  process group holds one watchdog process (`/bin/sh`) that reads a pipe from
  the Horizon process. When the Horizon process stops, the pipe closes and the
  watchdog stops the browser process group.
- This procedure does not test: a second `SIGTERM` or `SIGINT` during desktop
  shutdown. The second signal makes the Horizon process exit immediately with
  status `128 + signal number`. That exit also closes the pipe to the
  watchdog.
- Limits: The watchdog is available on Linux and macOS only. The Safari
  application is not a child process of its driver, so the watchdog stops the
  driver and not the application.

## 3. Equipment and preconditions

- The candidate `horizon` binary.
- A local Chromium or Google Chrome installation on `PATH` (or set in
  `browser.command`).
- On Linux without a display: `Xvfb`, `openbox`, and `xdotool`.
- An empty temporary directory `<work>` for each task.

## 4. Setup

1. Create a private home directory `<work>/home` and a profile directory
   `<work>/profiles` with mode `0700`.

   Result: Both directories exist.

2. Write `<work>/config.yaml` with one local Chromium browser panel and
   `when_window_closes: quit`:

   ```yaml
   version: 11
   features:
     when_window_closes: quit
   browser:
     profile_root: <work>/profiles
   workspaces:
     - name: ShutdownCheck
       terminals:
         - name: Browser
           kind: browser
           command: about:blank
   ```

   Result: `<work>/config.yaml` exists.

3. On headless Linux, start an isolated display and window manager on an unused
   display number such as `:77`:
   `Xvfb :77 -screen 0 1400x900x24` and `DISPLAY=:77 openbox`.

   Result: Display `:77` accepts X11 clients.

## 5. Tasks

### 5.1 S01: Desktop app on SIGTERM

1. Start the desktop candidate with `HORIZON_HOME=<work>/home`, `DISPLAY=:77`
   on Linux, and `--config <work>/config.yaml --ephemeral`. Record the Horizon
   PID.

   Result: Horizon starts and spawns a Chromium process tree with
   `--user-data-dir=<work>/profiles/...`.

2. List the Horizon process and its Chromium process tree with
   `ps -o pid,ppid,pgid,sid,args`. Make sure that Chromium runs in its own
   process group (`PGID == chrome_pid`) and record `<browser_pgid>`.

   Result: The process table shows Horizon, the Chromium parent and helper
   processes, and one `/bin/sh` watchdog process in `<browser_pgid>`.

   Note: The watchdog is a child process of Horizon, not of Chromium. It
   stops together with the browser.

3. Send `SIGTERM` to the Horizon PID (`kill -TERM <horizon_pid>`). Wait up to
   15 s for Horizon to exit, then wait 2 s.

   Result: Horizon exits with status 0.

4. Inspect all previously recorded Chromium PIDs and search for `<work>/profiles`
   in `ps -eo pid,ppid,pgid,sid,args`.

   Result: Zero Chromium processes remain alive.

### 5.2 S02: Desktop app on SIGINT

1. Repeat steps 1 and 2 of S01 in a fresh `<work>` directory.

   Result: Horizon and its Chromium process tree are running.

2. Send `SIGINT` to the Horizon PID (`kill -INT <horizon_pid>`). Wait up to 15 s
   for Horizon to exit, then wait 2 s.

   Result: Horizon exits with status 0, and zero Chromium processes remain
   alive.

### 5.3 S03: Desktop app on normal window close

1. Repeat steps 1 and 2 of S01 in a fresh `<work>` directory.

   Result: Horizon and its Chromium process tree are running.

2. Close the main Horizon window normally (for example,
   `DISPLAY=:77 xdotool search --pid <horizon_pid> windowclose` on Linux, or
   the window close button). Wait up to 15 s for Horizon to exit, then wait 2 s.

   Result: Horizon exits with status 0, and zero Chromium processes remain
   alive.

### 5.4 S04: Headless home on SIGTERM

1. Start `horizon --config <work>/config.yaml home run --port 19771` with
   `HORIZON_HOME=<work>/home` and a unique `HORIZON_SYNC_NODE_ID`. Wait until
   Chromium starts with `--user-data-dir=<work>/profiles/...`.

   Result: The headless home and its Chromium process tree are running.

2. Send `SIGTERM` to the headless home PID (`kill -TERM <home_pid>`). Wait up
   to 15 s for the process to exit, then wait 2 s.

   Result: The headless home exits with status 0, and zero Chromium processes
   remain alive.

### 5.5 S05: Headless home on horizon home stop

1. Repeat step 1 of S04 in a fresh `<work>` directory on an unused port.

   Result: The headless home and its Chromium process tree are running.

2. Run `horizon --config <work>/config.yaml home stop` with the same
   `HORIZON_HOME`. Wait up to 15 s for the headless home to exit, then wait 2 s.

   Result: `horizon home stop` exits with status 0, the headless home exits
   with status 0, and zero Chromium processes remain alive.

### 5.6 S06: Desktop app on SIGKILL

1. Repeat steps 1 and 2 of S01 in a fresh `<work>` directory.

   Result: Horizon and the browser process group `<browser_pgid>` are running.

2. Send `SIGKILL` to the exact Horizon PID (`kill -KILL <horizon_pid>`). Wait
   5 s.

   Result: The Horizon process stops with signal status 9.

3. List the processes of the browser process group with
   `ps -eo pid,pgid,args | awk '$2 == <browser_pgid>'`.

   Result: The list is empty: zero Chromium processes and no watchdog process
   remain in `<browser_pgid>`.

4. Search for `<work>/profiles` in `ps -eo pid,ppid,pgid,sid,args`.

   Result: Zero Chromium processes remain alive.

### 5.7 S07: Headless home on SIGKILL

1. Repeat step 1 of S04 in a fresh `<work>` directory on an unused port. List
   the headless home and its Chromium process tree with
   `ps -o pid,ppid,pgid,sid,args` and record `<browser_pgid>`.

   Result: The headless home, the Chromium processes and one `/bin/sh`
   watchdog process in `<browser_pgid>` are running.

2. Send `SIGKILL` to the exact headless home PID (`kill -KILL <home_pid>`).
   Wait 5 s.

   Result: The headless home stops with signal status 9.

3. List the processes of the browser process group with
   `ps -eo pid,pgid,args | awk '$2 == <browser_pgid>'`, then search for
   `<work>/profiles` in `ps -eo pid,ppid,pgid,sid,args`.

   Result: The list is empty, and zero Chromium processes remain alive.

## 6. Pass criteria

- Tasks S01 through S05 each end with Horizon exit status 0 and zero surviving
  browser processes.
- Tasks S06 and S07 each end with Horizon stopped by `SIGKILL` and, 5 s later,
  no process in the browser process group.
- Unrelated processes on the machine stay running.

## 7. Cleanup

1. Stop `openbox` and `Xvfb` if started for this run, and remove each temporary
   `<work>` directory.

   Result: No test helper processes or temporary directories remain.

## 8. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the
before-and-after process counts and command outputs in the pull request. Keep
private host names, IP addresses, and local paths out of the repository.

