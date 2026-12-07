---
procedure: remove-empty-workspace
feature: Close an empty workspace
platforms: [linux, macos]
cost: none
destructive: yes
secrets: none
owner: peters
---

# Close an empty workspace

## 1. Purpose

Close an empty workspace from its sidebar row or its canvas header. Examine the
remaining workspace, its panel and the saved session.

## 2. Applicability

- Candidate: a build with a **Close empty workspace** button in the sidebar.
- Platforms: Linux and macOS.

## 3. Safety

Use a private test session. Close only a workspace that you made for this test.

## 4. Equipment and preconditions

- One Horizon window, at least 1000 by 700 pixels, with a saved local board.
- One workspace with one terminal panel.

## 5. Setup

1. Note the count beside **Workspaces** in the sidebar.

   Result: The count shows the number of workspaces on the board, for example
   `1`.

## 6. Tasks

### 6.1 REMOVE-EMPTY-1 — Close from the sidebar

1. Click **+** beside **Workspaces**.

   Result: The count increases by one. The new row shows **×**.

2. Move the pointer onto **×** in the new row.

   Result: The tooltip shows **Close empty workspace**.

> **CAUTION:** CLOSING A WORKSPACE DELETES ITS SAVED LAYOUT.

3. Click **×**.

   Result: The row disappears. The canvas shows the remaining workspace. Its panel stays open.

### 6.2 REMOVE-EMPTY-2 — Close from either menu

1. Click **+** beside **Workspaces**.
2. Select the new sidebar row.
3. Right-click the workspace header on the canvas.

   Result: The menu shows **Close Empty Workspace**.

> **CAUTION:** CLOSING A WORKSPACE DELETES ITS SAVED LAYOUT.

4. Click **Close Empty Workspace**.

   Result: The workspace disappears from the sidebar and the canvas.

5. Repeat steps 1 through 4 with the menu of the new sidebar row.

   Result: The whole menu is visible. The count returns to its value in section 5.

6. Restart Horizon with the same saved session.

   Result: Only the workspace with the terminal panel appears.

### 6.3 REMOVE-EMPTY-3 — Protected workspaces

1. Click **+** beside **Workspaces**.
2. Right-click the row of the workspace that holds a terminal panel.

   Result: **Close Empty Workspace** is dimmed. The workspace row has no close button.

3. On a separate test board, right-click the header of its only empty local workspace.

   Result: **Close Empty Workspace** is dimmed. The board keeps its last local workspace.

## 7. Pass criteria

- The row menu is fully visible outside the sidebar.
- **×** and both menus close the selected empty workspace.
- The board keeps its last local workspace and all workspaces with panels.
- The removed workspace stays removed after a restart.

## 8. Cleanup

> **CAUTION:** CLOSING A WORKSPACE DELETES ITS SAVED LAYOUT.

1. Close the empty workspace from section 6.3 on the first test board.
2. Make sure that the workspace that holds the terminal panel is still on the
   canvas and its panel still runs.

   Result: Nothing else was removed.

## 9. Record of results

Put the results in the pull request. Keep no screenshots of other workspaces.
