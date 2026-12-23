# Keyboard and mouse

This guide gives the default shortcuts, the terminal keys and the mouse actions
of Horizon. It also tells you how to change a shortcut.

This guide describes Horizon on `main`. Release v0.2.7 does not have the terminal
scroll keys, the picture functions, the left-button drag of the board, or the
shortcut for the next agent. Its search has only the list of results, its lowest
zoom is 25%, and its **Advanced** page has the name **YAML**.
See [First steps](../first-steps.md) and
[the platform support](../platform-support.md).

## Board shortcuts

The table shows the defaults. You can change each shortcut with its setting key.
See [Change a shortcut](#change-a-shortcut).

| Action | Linux | macOS | Setting key |
|---|---|---|---|
| Open the command palette | `Ctrl+Shift+K` | `Cmd+Shift+K` | `command_palette` |
| Add a panel from the first preset | `Ctrl+Shift+N` | `Cmd+Shift+N` | `new_terminal` |
| Go to the next agent that needs you | `Ctrl+Shift+G` | `Cmd+Shift+G` | `next_attention` |
| Search the terminals | `Ctrl+Shift+F` | `Cmd+Shift+F` | `search` |
| Open the Remote Hosts overlay | `Ctrl+Shift+H` | `Cmd+Shift+H` | `open_remote_hosts` |
| Open the **Sessions** dialog | `Ctrl+Shift+J` | `Cmd+Shift+J` | `toggle_sessions` |
| Go to the active workspace | `Ctrl+Shift+W` | `Cmd+Shift+W` | `focus_active_workspace` |
| Fit the active workspace in the view | `Ctrl+Shift+9` | `Cmd+Shift+9` | `fit_active_workspace` |
| Arrange the panels and put the workspaces in a row (**Tidy Workspaces**) | `Ctrl+Shift+A` | `Cmd+Shift+A` | `align_workspaces_horizontally` |
| Open or close the settings | `Ctrl+Shift+,` | `Cmd+Shift+,` | `toggle_settings` |
| Show or hide the sidebar | `Ctrl+Shift+B` | `Cmd+Shift+B` | `toggle_sidebar` |
| Show or hide the view data (HUD) | `Ctrl+Shift+U` | `Cmd+Shift+U` | `toggle_hud` |
| Show or hide the minimap | `Ctrl+Shift+M` | `Cmd+Shift+M` | `toggle_minimap` |
| Change an agent panel between **Conversation** and **Terminal** | Not set | Not set | `toggle_conversation_view` |
| Zoom in | `Ctrl+Plus` | `Cmd+Plus` | `zoom_in` |
| Zoom out | `Ctrl+Minus` | `Cmd+Minus` | `zoom_out` |
| Set the zoom to 100% | `Ctrl+0` | `Cmd+0` | `zoom_reset` |
| Show the panel in full screen, or go back | `F11` | `F11` | `fullscreen_panel` |
| Leave the full screen of a panel | `Escape` | `Escape` | `exit_fullscreen_panel` |
| Show the Horizon window in full screen, or go back | `Ctrl+Shift+F11` | `Cmd+Shift+F11` | `fullscreen_window` |

In the command palette, type `>` to see only presets and actions. Type `@` to
see only panels.

In the separate window of a workspace, only the board shortcuts for the fit and
the minimap operate.

## Terminal

You cannot change these keys. On macOS, the scroll keys use the Control key and
not the Command key.

| Action | Linux | macOS |
|---|---|---|
| Copy the selection | `Ctrl+Shift+C` or `Ctrl+Insert` | `Cmd+C` |
| Paste text | `Ctrl+Shift+V` or `Shift+Insert` | `Cmd+V` |
| Paste a picture from the clipboard | The paste keys | `Cmd+V` |
| Scroll one page | `Shift+PageUp`, `Shift+PageDown` | The same keys |
| Scroll one line | `Ctrl+Shift+Up`, `Ctrl+Shift+Down` | `Control+Shift+Up`, `Control+Shift+Down` |
| Go to the top or the bottom | `Shift+Home`, `Shift+End` | The same keys |
| Go to the previous or the next submitted line | `Ctrl+Shift+PageUp`, `Ctrl+Shift+PageDown` | `Control+Shift+PageUp`, `Control+Shift+PageDown` |
| Connect a disconnected SSH panel again | `Ctrl+Shift+R` | `Cmd+Shift+R` |
| Select text | Drag | Drag |
| Select a word or a line | Double-click or triple-click | Double-click or triple-click |
| Select text while a program uses the mouse | `Shift` and drag | `Shift` and drag |
| Open a web address or a file path | `Ctrl` and click | `Cmd` and click |
| Paste the last selection | Middle-click. Hold `Shift` while a program uses the mouse. | Not available |

- On Linux, `Ctrl+C` without `Shift` goes to the program in the terminal.
  `Ctrl+V` without `Shift` pastes.
- The shortcut that connects an SSH panel again does not operate if a board
  shortcut uses the same keys.
- Horizon saves a picture from the clipboard as a file and pastes the path. It
  deletes the file when you close Horizon.
- On macOS and on Linux with X11, Horizon keeps only the last 64 pictures. It does
  not paste a picture with more than 8,294,400 pixels (3840 x 2160).
- A click without a key opens a link that a program marks as a link.
- Horizon opens `http`, `https` and local `file` addresses, and the paths of files
  on this computer. In a local panel, the path of a picture opens a preview in
  Horizon.
- Horizon does not start a program from a path. It opens the folder of the
  program. Release v0.2.7 opens a path without this check.
- When you drop files on a local panel, Horizon pastes the paths.

> **CAUTION:** EXAMINE THE HOST NAME BEFORE YOU CLICK **Start Upload**. When you
> drop files or paste a picture on an SSH panel, this button sends them to that
> host.

### Search

A search reads the last 10,000 lines of each panel. It shows a maximum of 200
matches for each panel.

| Key | In the list of results | After you open a result |
|---|---|---|
| `Enter` | Opens the selected result | Goes to the next match in the panel |
| `Shift+Enter` | Opens the selected result | Goes to the previous match |
| `Down` | Selects the next result | Goes to the next match |
| `Up` | Selects the previous result | Goes to the previous match |
| `Escape` | Clears the search | Clears the search and goes back to the scroll position before the search |

## Mouse and board

On macOS, use `Cmd` where the table shows `Ctrl`, but not for the middle button.

| Action | Mouse or touchpad |
|---|---|
| Move the view | Drag an empty position on the board |
| Move the view from any position | Hold `Space` and drag |
| Move the view with the middle button | Drag with the middle button. On Linux, hold `Ctrl` if you start in a terminal. |
| Move the view with a touchpad or a wheel | Scroll on an empty position |
| Zoom, from 5% to 400% | Hold `Ctrl` and scroll, or pinch |
| Go to a panel or a workspace | Click it in the minimap |
| Fit a workspace in the view | Double-click it in the minimap |
| Add a workspace with a panel | Hold `Ctrl`, double-click an empty position, and select a preset |
| Add an empty workspace | Click the plus icon in the sidebar (**New workspace**) |
| Add a panel to a workspace | Hold `Ctrl`, double-click an empty position in the workspace, and select a preset |
| Select a panel | Click the panel |
| Move a panel | Drag its header. With **Rows**, **Cols** or **Grid**, the panel changes places with another panel. |
| Change the size of a panel | Drag its lower right corner |
| Change the name of a panel | Double-click its header |
| Select a workspace | Click its label |
| Move a workspace | Drag its label |
| Change the name of a workspace | Double-click its label |
| Arrange the panels of a workspace | Click **Rows**, **Cols** or **Grid** in the workspace header |
| Put the panels at any position | Click **Default** in the workspace header. Then drag the headers of the panels. |
| Open a workspace in a separate window | Click **Detach** in the workspace header |
| Put the workspace back on the board | Click **Attach to Main Window** in the separate window |

If Horizon shows a list of folders after you select a preset, select the folder
for the panel. The buttons in the workspace header show only when the workspace
has a panel.

A scroll that starts in a terminal moves the text. At the end of the text, the
same scroll moves the board.

On the content of a device panel or a local Chromium or Firefox panel, the zoom
action changes the zoom of that content.

## Change a shortcut

1. Open the settings with `Ctrl+Shift+,` or `Cmd+Shift+,`.
2. Select **Shortcuts**.
3. Type the names of the new keys in the field of the action, for example
   `Ctrl+Shift+P`.
4. If Horizon shows a red message, correct the keys.
5. Click **Save**. To cancel the change, click **Revert**.

   Result: The new shortcut operates immediately and after a restart.

You can also change the shortcuts as text. Select **Advanced** and edit the
`shortcuts:` block. Then click **Save**. Use the setting keys from the table of
[board shortcuts](#board-shortcuts):

```yaml
shortcuts:
  command_palette: Ctrl+Shift+P
  fullscreen_panel: F10
```

### Rules for a valid key

- Write the modifiers first and then one key, with `+` between them.
- Capital letters and small letters are equal.
- Do not use a modifier two times in one shortcut.
- Do not give two actions the same shortcut.
- Do not use two shortcuts when the only difference is an added `Shift` or `Alt`.
  For example, `Ctrl+B` conflicts with `Ctrl+Shift+B`.
- With the same key, `Ctrl` also conflicts with `Control` and `Cmd`. For example,
  `Ctrl+B` conflicts with `Control+B`.
- Do not make a field empty. Only **Toggle Conversation View** can be empty.

| Part | Valid names |
|---|---|
| `Ctrl` on Linux, `Cmd` on macOS | `Ctrl`, `Primary`, `CmdOrCtrl`, `CommandOrControl` |
| Control key on each platform | `Control` |
| Command key of a Mac | `Cmd`, `Command`, `MacCmd` |
| Other modifiers | `Alt`, `Option`, `Shift` |
| Letters, digits and function keys | `A` to `Z`, `0` to `9`, `F1` to `F35` |
| Arrow keys | `Up`, `Down`, `Left`, `Right`, or `ArrowUp` and equivalent names |
| Other keys | `Escape`, `Esc`, `Enter`, `Return`, `Tab` |
| Signs | `Comma` or `,`, `Minus` or `-`, `Plus`, `Equals` or `=` |
