# ADR for picture preview from a local terminal panel

Accepted on 2026-12-18. Changed on 2026-12-21: a relative picture path
resolves against the working directory of the panel.

## Context

People run agents, test scripts and build tools in local terminal panels. These
programs often write a screenshot or chart to a file and print its path in the
terminal. Before this change, Ctrl+click (Cmd+click on macOS) on a picture path
in a local terminal panel sent the path to the desktop opener, which opened an
external viewer window outside Horizon. Mirrored Device Sync panels and staged
composer attachments already used the in-app preview modal.

## Decision

When a person holds Ctrl (Cmd on macOS) and clicks a plain picture path in a
local terminal panel, Horizon opens the existing modal preview window instead
of the desktop opener.

### Rule

1. `shows_this_computer` in
   `crates/horizon-ui/src/terminal_widget/open_target.rs` is true for a panel
   that is not an SSH panel, has no SSH connection and is not on a machine.
   The text of such a panel comes from a process on this computer.
2. `open_target.rs` checks that the panel is not a synced mirror, that
   `shows_this_computer` is true and that `local_picture_target` gives a
   path for the clicked target. The final name of the target must have an
   extension in `horizon_conversation::SUPPORTED_IMAGE_EXTENSIONS` (ASCII
   case-insensitive). Then:
   - A path that starts with `/` (not `//`) or `~/` stays as it is.
   - A relative path (no `/`, `~` or URI scheme at the start) joins
     `Panel::local_working_directory`. `horizon_core::lexical_folder_identity`
     folds `.` and `..` from the text alone, so the click stores an absolute
     path without `..`. The UI thread does no file I/O for this.
   - A relative path gets no local path when the panel has no working
     directory, when the directory is not absolute or when the result is not
     UTF-8.

   When `local_picture_target` gives a path, `open_target.rs` stores it in a
   one-shot `LocalPictureClick` in egui temp data and requests a repaint. All
   other targets go on to the click gate of
   [terminal click targets](terminal-click-targets.md), which is the behavior
   before this rule.
3. `crates/horizon-ui/src/app/sync/file_open/local.rs` takes the click in
   `HorizonApp::advance_mirror_file_opens` (also called from `poll_sync` when
   Device Sync is off), expands `~/` with `horizon_core::user_home_dir()`, and
   opens the existing preview window in `PreviewState::DecodingLocal` through a
   helper shared with `open_composer_attachment_preview`.
4. `PreviewOrigin::LocalPicture` identifies the preview of a local terminal
   picture, and of a picture in a local Conversation
   ([the rule](conversation-view.md#7-embeds-are-the-extension-point)).
   It restores no composer focus on close, omits Device Sync **Save to
   Downloads** and home-only text, and keeps **Open in the image viewer** and
   **Copy path**.
5. Missing, oversized, non-regular, symlink-escaping or undecodable files show
   the failure card of the preview window and never fall back to the desktop
   opener.

### Working directory of a relative path

`Panel::local_working_directory` gives `launch_cwd` for a panel that runs a
local process and is not a mirror. A Shell or Command panel updates
`launch_cwd` from the live working directory of its shell after output: on
Linux from `/proc/<pid>/cwd`, on macOS from `lsof`. The click gate uses the
same directory for relative paths, so a relative picture path and a relative
text file path name a file in the same folder.

The kernel reports the live working directory with no symbolic link in it, so
a lexical `..` gives the same folder as the kernel. A directory that comes from
the configuration (an agent panel, or a shell before its first output) can end
in a symbolic link. Then a lexical `..` can name a different folder than the
shell does. The same occurs when the printed path has `..` after a symbolic
link, for example `link/../shot.png`. The resolver still examines the result
as for an absolute path, and the preview header shows the path that Horizon opened.

### Reason

Reusing the existing modal preview window and the shared
`ConversationImageWorker` adds zero new threads, caches, decoders or per-frame
work, and keeps all filesystem checks and decoding off the UI thread under the
existing resolver rules.

### Scope and limits

- Terminal graphics protocols (kitty, sixel, iTerm) and inline pictures between
  terminal lines are out of scope. Agents and tools print file paths, not
  picture data, so path-based preview serves the common workflow without
  terminal protocol complexity.
- Plain click without Ctrl/Cmd, `file:` URLs, OSC 8 hyperlinks with a scheme,
  PDF files in local panels and mirrored panels are out of scope and keep
  their existing behavior.
- A relative picture path in a panel without a working directory keeps the
  rule for relative paths in
  [terminal click targets](terminal-click-targets.md), which refuses it.
- An absolute path that contains `..` stays as it is. The resolver refuses it,
  as before this change.
- The preview does not use `open_gate::check_file`, because the click starts
  no desktop program. The resolver of rule 3 examines the file. The button
  **Open in the image viewer** is a second action of the person, and the
  window shows it only for a file that decoded as a picture.
- The trust boundary is in
  `docs/review/trust-boundaries/terminal-picture-preview.md`.

## Verification

Run the unit tests on Linux or macOS:

```bash
cargo nextest run -p horizon-ui -- local_picture_click local_picture_target local_terminal_picture_click
```

| ID | Input and expected result | Regression test |
|---|---|---|
| TPP-1 | Supported picture paths (`png`, `jpg`, `jpeg`, `gif`, `webp`, `bmp`, uppercase extensions and `~/`) in a local panel produce one `LocalPictureClick` and do not call the desktop opener. | `local_picture_click_accepts_supported_picture_paths` |
| TPP-2 | `file:` URLs, `https:` URLs, non-picture paths, paths without an extension, `//` network paths, a relative picture name in a panel without a working directory, SSH panels, panels on a machine and mirrored panels store no `LocalPictureClick` and go on to their other routing. | `local_picture_click_leaves_non_picture_and_non_local_targets_unchanged` |
| TPP-3 | A local click for a valid small PNG reaches `PreviewState::Ready` with the image size and local wording (no home wording), even when Device Sync is off. | `local_terminal_picture_click_reaches_ready_with_local_wording` |
| TPP-4 | A missing file and a file larger than `MAX_CONVERSATION_ASSET_BYTES` reach `PreviewState::Failed` with local failure wording. | `local_terminal_picture_click_reports_missing_and_oversized_files` |
| TPP-5 | On Unix, a symlink whose target lies outside the parent folder is refused and reaches `PreviewState::Failed`. | `local_terminal_picture_click_refuses_symlink_outside_parent` |
| TPP-6 | With the working directory `/work/sub`, `shot.png` and `./shot.png` store `/work/sub/shot.png`, `../shot.png` stores `/work/shot.png`, `img/./a/../shot.PNG` stores `/work/sub/img/shot.PNG` and too many `..` stop at `/`. Absolute and `~/` picture paths stay as they are. Relative non-picture paths, `~user/` paths and targets with a URI scheme store no click and keep the click gate. | `local_picture_click_resolves_relative_paths_against_the_working_directory` |
| TPP-7 | A relative picture path gets no local path with no working directory, a relative working directory or a working directory that is not UTF-8, and in an SSH panel. | `local_picture_target_keeps_the_click_gate_without_a_usable_working_directory` and `local_picture_click_keeps_the_click_gate_for_a_relative_path_on_a_remote_panel` |
| TPP-8 | A click on `../chart.png` in a local panel whose working directory is a subfolder reaches `PreviewState::Ready` with the picture size, and the preview shows the absolute path. | `local_terminal_picture_click_opens_a_relative_path_from_the_working_directory` |

For interactive desktop verification, follow
[the local terminal picture preview procedure](../testing/procedures/terminal-picture-preview.md).
