# Window size and workspace layout at startup

## Context

The window manager can report the normal window size before it maximizes
the main window. **Tidy Workspaces** uses the size of the canvas to put the
active workspace in view. A later change of size or a saved canvas position
can move that workspace out of view.

## Decision

The main window starts maximized by default. The default for automatic
organization stays on. Each device stores the two choices separately in
the `features` section of the [settings store](settings-store.md).
An older store without `start_maximized` gets the new default. An explicit
choice for `organize_workspaces_on_session_load` still applies.

The native window uses the normal size and position as its restore bounds.
The window manager controls maximization. On Linux, Horizon repeats the
request when the first frame makes the window visible. On macOS, Horizon
reads the native zoom state during startup and when the window bounds
change. The initial zoom state can become stale after a manual restore.

Horizon waits for the maximized state and a stable size for 48 ms.
If the window manager does not meet the target in one second, Horizon
uses the observed size. This second wait ends after 250 ms at most.
A window manager that cannot maximize the window must not block startup.

On a maximized start with both switches on, Horizon restores the local
board view and then runs the same command as **Ctrl+Shift+A** once. It applies the final
position before the first interactive frame. This sequence keeps the
active workspace in view at the restored zoom. Only attached, local
workspaces participate. A session load never sends a layout request to
a connected home.

With automatic organization off, the window can still start maximized.
The board keeps its layout and accepts input during the wait.
With **Start maximized** off, the main window uses the normal bounds
and the usual session view. A session switch in an open window keeps
its current window state. A later resize cannot run the startup command
again. Maximized, minimized and full-screen bounds do not replace the
normal bounds of the session.

## Verification

- `maximize_waits_for_confirmation_then_for_the_final_size` checks that
  a stable normal size or a change of size cannot release the wait early.
- `unsupported_maximize_falls_back_to_observed_size_once` checks that
  a missing or negative answer permits only one retry.
- `maximized_launch_tidies_once_and_matches_the_shortcut_on_the_active_workspace`
  checks the layout, active workspace, zoom and normal size across a resize.
- `choosing_a_session_restores_its_bounds_only_on_windowed_launch` checks
  that the session chooser cannot resize a maximized window.
- `startup_choices_belong_to_this_device_only` checks that the two local
  controls stay out of the home menu.
- [TIDY-03 and TIDY-06](../testing/procedures/workspace-tidy.md) check
  the two independent switches across restarts. [VIEW-03](../testing/procedures/canvas-view-restore.md)
  checks a saved selection outside the first workspace.
