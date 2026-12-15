# Local isolated desktop smoke fixture

The public fixture demonstrates Horizon using only disposable terminals and
synthetic text. Keep application-specific scenarios, screenshots, recordings,
identifiers and operational details outside the repository and public review.
This workflow is Linux-only; native macOS qualification is deferred.

Build from the intended worktree using its own Cargo target directory. Do not
build different worktrees into the same target directory during qualification:
stale local dependency artifacts can make a candidate differ from its source.
Finish the build, then freeze the executable before starting a fixture:

```sh
export CARGO_TARGET_DIR="$PWD/target/device-smoke"
cargo build -p horizon-ui --bin horizon
smoke_bin=$(mktemp -d /tmp/horizon-smoke-bin.XXXXXX)
cp "$CARGO_TARGET_DIR/debug/horizon" "$smoke_bin/horizon"
sha256sum "$smoke_bin/horizon" > "$smoke_bin/SHA256SUMS"
```

Reuse the same `smoke_bin` directory in every terminal used for this run.
Do not overwrite the frozen copy while its fixtures are alive.

Prerequisites are Xvfb, Openbox, x11vnc, bubblewrap (`bwrap`), `dbus-daemon`,
and Python 3. The scripts do not install prerequisites. An optional
`--tools ROOT` accepts unpacked Debian tools under `ROOT/usr`.

## Isolated desktop fixture

Start an isolated target desktop in a terminal and leave the fixture running:

```sh
python3 scripts/device-smoke/serve.py --horizon "$smoke_bin/horizon" \
  --native-view --state /tmp/horizon-device-target
```

Use a new state path if it already exists. Pass `--reuse-state` to start a run
in the private home that the earlier run at that state path left, and to keep
that home when the run stops. Use it only for a state path that this task owns.

The isolated desktop is 1600 by 1000 pixels. `--screen WIDTHxHEIGHT`, such as
`--screen 2800x1000`, gives it another size, for a procedure that needs a wide
or a tall screen.

### Restart the candidate in the same state

A procedure that quits the candidate and starts it again needs `--reuse-state`
in both runs. The first run leaves its private home, so sessions and saved
records stay. The second run starts in that home and shows the boards
of the earlier run.

1. Start the fixture with `--saved-session`, `--reuse-state` and a state path that
   this task owns. An ephemeral run writes no session file, so a later run has no
   board to open.
2. Quit the candidate with the close button of the window manager.
   Result: The candidate exits. The harness also exits, and it keeps the private
   home.
3. Start the fixture again with the same state path, `--saved-session` and
   `--reuse-state`.
   Result: The harness uses a new display and viewer endpoint, and the candidate
   reads the private home of the earlier run.
4. Open the saved board through **Menu** › **Sessions** when the candidate starts
   in a new session.

> **CAUTION:** A reused private home holds the credentials, sessions and records
> of the earlier run. Delete the state path when the task ends.

Pass `--firefox-system-access` only with the Firefox disclosure procedure. The
flag sets `browser.backend` to `firefox` and `browser.firefox_system_access` to
true. It also opens the Google sign-in page and the X login page. Other runs
keep that field false explicitly. Mozilla documents the matching geckodriver
flag as full system access for clients that reach the fixture driver port.

The harness atomically allocates an unused Xvfb display of the `--screen` size,
disables MIT-SHM and starts its own window manager. It launches an ephemeral
Horizon with a heartbeat terminal and a plain Bash input terminal. Pass
`--saved-session` to keep the session of the fixture in its private home
instead, so a reused run can reopen the saved board.
The flag changes no file outside the fixture. A filesystem namespace masks the
developer's home with private state for this child; it does not change the real
HOME value or existing sessions. The harness removes `HORIZON_HOME` from the
child environment, so the fixture keeps its state in `.horizon` of the masked
home. The same namespace gives namespaced processes a private writable `/tmp`
and a session bus at the standard `/run/user/<uid>/bus` path, backed by fixture
runtime, so native applications and `dbus-run-session` can bind sockets. Host
`/tmp/.X11-unix` is re-bound read-only when bwrap starts, after Xvfb has created
it, so the fixture X server stays reachable even if that directory was missing
when the harness prepared the namespace. `--horizon` and `--tools` paths are
re-bound after that `/tmp` overlay so a frozen binary under
`/tmp/horizon-smoke-bin.*` remains executable. When AppArmor's query file
exists, only that file is bound writable so policy checks reach the host LSM;
policy load and remove stay read-only, host enforcement is unchanged, and the
developer's session bus is not used. The fixture starts and stops its own
`dbus-daemon`. `LIBGL_ALWAYS_SOFTWARE` does not disable Vulkan, so the debug
app may use the available GPU.

The harness starts its X server on the host, not inside that namespace, so the
host `/tmp` must accept writes: Xvfb keeps its keymap files there. A `/tmp` that
is a tmpfs with a per-user quota can refuse the write even when `df` reports
free space, because every process of the same user counts against one quota.
Before it creates its state, the harness writes and removes one probe file in
`/tmp` and stops with a message that names `/tmp` when that write fails. During
a run, keep the state directory and any frozen binary on a filesystem with
space. Remove the binary copies of earlier runs; the harness does not reuse
them.

Before accepting smoke results, find the actual Horizon child within this
fixture's owned process tree. The recorded launcher PID may refer to `bwrap`.
On Linux, verify `/proc/<actual-horizon-pid>/exe` points at the frozen executable
and compare `sha256sum /proc/<actual-horizon-pid>/exe` with `SHA256SUMS`. Record
the child PID and hash with the evidence. Do not infer the running version from
the current build output path, process name, or successful build alone.

Independent application fixtures may run in parallel when requested. Give each
its own state directory, private config/home, display, and viewer ports; keep an
explicit owner and PID-to-display mapping. This harness allocates its own
display and ports. It launches Horizon only; other applications require an
equivalent isolated launcher.

With `--native-view`, the printed manifest and `lab.json` contain `vnc_address`
(read-only loopback `x11vnc`), `display`, and owned process IDs; `viewer_url` is
null. Connect an external VNC viewer to `vnc_address` to watch the isolated
desktop live, and drive UI input with X11 tooling (such as `xdotool` or an
external controller) explicitly scoped to `DISPLAY=<display>` and the candidate
PID.

`--presets FILE` sets the New Workspace presets of the fixture from a JSON list
with the fields of `presets:` in the configuration, for example two presets of
one agent with different `args`. Leave it out to keep the default menu of
Horizon. The fixture replaces only the menu: it does not add a login, a
credential or another program.

The fixture checks the file before it starts Horizon. A preset without a `name`
or `kind` stops the fixture with an error. So does a `resume` value that Horizon
does not read: it accepts `fresh`, `last`, or the map form
`{"session": {"session_id": "<id>"}}`, and not the plain string `session`.
Horizon itself starts with its own defaults when a configuration does not load,
and an unchecked file would then show an empty board instead of the presets of
the test.

`--panels FILE` opens extra workspace panels at start from a JSON list of
terminal entries, so a procedure that needs an agent panel, a scripted client or
another command needs no manual click. An entry without a `position` is placed
in a column to the right of every panel the fixture places, including the board
that `--firefox-system-access` replaces. The fixture checks the file before it
starts Horizon, the same way `TerminalConfig` reads it: a panel needs a string
`name`, a `kind` from the panel kinds, string `command`, `cwd` and `args` items,
two numbers for `position` and `size`, and a `resume` value Horizon reads. Any
other value stops the fixture with an error.

`--ssh-config FILE` and `--ssh-identity FILE` give the app in the fixture an
SSH configuration and an identity, so a feature that names a host over SSH can
reach it. Give the two flags together, or give neither one:

```sh
python3 scripts/device-smoke/serve.py --horizon "$smoke_bin/horizon" \
  --native-view --state /tmp/horizon-device-target \
  --ssh-config /tmp/fixture-ssh/config --ssh-identity /tmp/fixture-ssh/fixture_key
```

The app reads `ssh` from its private home, and that home starts empty: it holds
no alias, no identity and no known host. The fixture copies the configuration to
`~/.ssh/config` and the identity to `~/.ssh/<file name of the identity>` of that
home. The folder mode is 0700 and the file mode is 0600, because `ssh` refuses a
configuration that another user can read. The identity keeps its own file name,
so the configuration names it:

```
Host browser-vm
  HostName 127.0.0.1
  Port 2225
  User runner
  IdentityFile ~/.ssh/fixture_key
  StrictHostKeyChecking accept-new
```

The fixture stops with an error before it creates its state when it gets one of
the two flags alone, when a path is not a regular file, or when the identity is
named `config`. Without the two flags the fixture seeds nothing, and a board
that needs no SSH host stays as it is. `ssh` writes `known_hosts` into the same
private home, and the fixture removes that file with the rest of its state.

The fixture never reads `~/.ssh` of the developer. Give an explicit path for
each file, and keep the source copy in the evidence directory of the task. A
run must not pass because a configuration of this computer happened to hold the
host. The app log states the words of `ssh` when a host is not reachable, so a
refused host names its reason instead of an empty one.

`--browser-host TARGET` names a browser host in the fixture settings, so a
browser panel that the fixture creates opens on that host instead of the local
browser. `--browser-host-profile PROFILE` adds the profile of that host, and it
needs `--browser-host`. The target is one name that `ssh` resolves, such as an
SSH config alias; the fixture does not start the host. Leave both out to keep
the local browser.

## Video evidence and cleanup

For visible feature additions or behavior changes, record a short clip directly
from the task-owned isolated desktop (`DISPLAY=<display>`). `browser_video`
records browser pages only.

1. Select a native recorder explicitly scoped to the fixture's display and
   private evidence directory. Verify it can capture that display before relying
   on it. This fixture disables MIT-SHM; do not assume any particular X11 recorder
   works, or that process liveness proves it is capturing frames.
2. Start before the interaction, perform the synthetic flow scoped to the
   fixture display and candidate PID, verify the application result, then stop
   and finalize the recording.
3. Play back or decode representative frames before, during and after the flow.
   Check that changes and movement are visible. Record the candidate hash,
   scenario, duration and available frame/drop statistics with the evidence.
4. If recording is unavailable, stalls or has no usable frames, report the
   recording lane as blocked. Screenshots are still required after launch and
   resize/fit but cannot replace motion evidence.

Keep evidence private until publication is authorized. Only generic Horizon
fixtures and synthetic content are eligible for a public demonstration; inspect
the actual frames before any separately authorized publication.

Close the test application normally and confirm it exited, then close any
external VNC viewer. Ctrl-C stops only the harness's owned children, expires
`target.json`, and removes private application state. A run with `--reuse-state`
keeps that state instead, so a later run can start in it. Logs and evidence
remain: the first run writes `<name>.log`, and a later run in the same state
writes `<name>.2.log`, `<name>.3.log` and so on, so no run truncates the log of
another. Normal application exit also completes the harness; unexpected child
failure fails it and triggers cleanup.
