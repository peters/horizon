# First actions on the Welcome start page

## Context

The board stores local workspaces and the workspaces of paired homes together.
The Welcome start page counts only the workspaces and panels of the selected
board. A local page can appear while a home has an active workspace.

## Decision

Use the board on which the person selects the action. On an empty local board,
create and show the first local workspace. Give its ID to the browser, agent
or terminal. Keep this ID during the search for an agent program. If the
workspace disappears or the person leaves the board, cancel the pending start.
The first workspace in the full list can belong to a different computer.

On a live home with **Full access**, use the existing request to create a
workspace on that home. Wait for its summary before the panel request.
**View & approve** gives no start actions. These rules apply to the Welcome
start page. They do not change the selection of a workspace for other commands.

## Verification

Use [the Welcome procedure](../testing/procedures/welcome-page.md), W8 to W13.
On an empty local board, a browser opens in a visible local workspace. An
agent can ask for a local folder. With a hidden home workspace, neither action
sends a request to the home. A cancelled search cannot start a terminal there.

The tests in `app::welcome::tests::home` check both board selections, the
terminal fallback and the access limit.
