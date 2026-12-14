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

Put the location above the tiles. On a new client, the button opens the
connection form. On a paired client, it opens the existing list of homes.
The local home status and advanced settings keep their usual routes. Only
the existing controls can pair or change a board. Starting a project does
not require a provider account. A location change, a theme change or a new
size updates the page. Keyboard focus and pointer hover update the button.
The button starts no poll or discovery while the page is idle.

The test button follows the location in keyboard order. It opens the
local browser settings or the selected home's connection page. It never
falls back to local settings for a home. A narrow page stacks the two
buttons. Opening the home connection page starts no plan check.
Local browser settings can refresh usage on existing provider cards.
Neither action starts a test or reserves a device.

When no agent matches the selected computer, keep the terminal fallback.
Use the local preset list and program search for a local start. A home
advertises its installed agent kinds. Show the terminal choice on the
selected board only. A late summary from another board must not put
setup instructions on the current board. Wrap guidance within the sidebar.
Limit unusually long messages to six rows with the full text on hover.
The local folder picker can cover the sidebar at a narrow width, so it
names the fallback until the person chooses a folder or cancels.

## Verification

Use [the Welcome procedure](../testing/procedures/welcome-page.md), W8 to W16.
On an empty local board, a browser opens in a visible local workspace. An
agent can ask for a local folder. With a hidden home workspace, neither action
sends a request to the home. A cancelled search cannot start a terminal there.

The tests in `app::welcome::tests::home` check both board selections, the
terminal fallback and the access limit.
The test `sidebar_keeps_fixed_width_and_caption_at_narrow_viewport`
checks that guidance fits without widening the list or covering a panel.
