# ADR for picture preview from a local terminal panel

Accepted on 2026-12-18.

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
   `shows_this_computer` is true and that the clicked target is a plain path
   that starts with `/` (not `//`) or `~/` and whose extension is in
   `horizon_conversation::SUPPORTED_IMAGE_EXTENSIONS` (ASCII case-insensitive).
   When all conditions are true, it stores a one-shot `LocalPictureClick` in
   egui temp data and requests a repaint. All other targets go on to the
   click gate of [terminal click targets](terminal-click-targets.md).
3. `crates/horizon-ui/src/app/sync/file_open/local.rs` takes the click in
   `HorizonApp::advance_mirror_file_opens` (also called from `poll_sync` when
   Device Sync is off), expands `~/` with `horizon_core::user_home_dir()`, and
   opens the existing preview window in `PreviewState::DecodingLocal` through a
   helper shared with `open_composer_attachment_preview`.
4. `PreviewOrigin::TerminalPath` identifies a local terminal picture preview.
   It restores no composer focus on close, omits Device Sync **Save to
   Downloads** and home-only text, and keeps **Open in the image viewer** and
   **Copy path**.
5. Missing, oversized, non-regular, symlink-escaping or undecodable files show
   the failure card of the preview window and never fall back to the desktop
   opener.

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
- Plain click without Ctrl/Cmd, relative paths, `file:` URLs, OSC 8 hyperlinks
  with a scheme, PDF files in local panels and mirrored panels are out of scope
  and keep their existing behavior. A relative picture name such as `shot.png`
  follows the rule for relative paths in
  [terminal click targets](terminal-click-targets.md) and opens in the viewer
  of the desktop.
- The preview does not use `open_gate::check_file`, because the click starts
  no desktop program. The resolver of rule 3 examines the file. The button
  **Open in the image viewer** is a second action of the person, and the
  window shows it only for a file that decoded as a picture.
- The trust boundary is in
  `docs/review/trust-boundaries/terminal-picture-preview.md`.

## Verification

Run the unit tests on Linux or macOS:

```bash
cargo nextest run -p horizon-ui -- local_picture_click local_terminal_picture_click
```

| ID | Input and expected result | Regression test |
|---|---|---|
| TPP-1 | Supported picture paths (`png`, `jpg`, `jpeg`, `gif`, `webp`, `bmp`, uppercase extensions and `~/`) in a local panel produce one `LocalPictureClick` and do not call the desktop opener. | `local_picture_click_accepts_supported_picture_paths` |
| TPP-2 | `file:` URLs, `https:` URLs, non-picture paths, paths without an extension, `//` network paths, a relative picture name, SSH panels, panels on a machine and mirrored panels store no `LocalPictureClick` and go on to their other routing. | `local_picture_click_leaves_non_picture_and_non_local_targets_unchanged` |
| TPP-3 | A local click for a valid small PNG reaches `PreviewState::Ready` with the image size and local wording (no home wording), even when Device Sync is off. | `local_terminal_picture_click_reaches_ready_with_local_wording` |
| TPP-4 | A missing file and a file larger than `MAX_CONVERSATION_ASSET_BYTES` reach `PreviewState::Failed` with local failure wording. | `local_terminal_picture_click_reports_missing_and_oversized_files` |
| TPP-5 | On Unix, a symlink whose target lies outside the parent folder is refused and reaches `PreviewState::Failed`. | `local_terminal_picture_click_refuses_symlink_outside_parent` |

For interactive desktop verification, follow
[the local terminal picture preview procedure](../testing/procedures/terminal-picture-preview.md).
