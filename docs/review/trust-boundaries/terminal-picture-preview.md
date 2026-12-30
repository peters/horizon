---
applyTo: "crates/horizon-ui/src/terminal_widget/open_target.rs,crates/horizon-ui/src/app/sync/file_open/local.rs"
---

# Trust boundary of local terminal picture preview

The modules `crates/horizon-ui/src/terminal_widget/open_target.rs` and
`crates/horizon-ui/src/app/sync/file_open/local.rs` open the preview window
when a person clicks a picture path in a local terminal panel. The design is in
`docs/architecture/terminal-picture-preview.md`.

## Untrusted: terminal text

All text in a terminal panel is untrusted input. Any local program, any tool
output and any remote host that a person reaches over `ssh` inside a local
shell can print any path or link.

## What the code guarantees

- **Explicit person click only.** Horizon never reads or decodes a path from
  terminal output by itself. Only a Ctrl+click (Cmd+click on macOS) of the
  person starts a preview.
- **Panels of this computer only.** Only a panel that is not a mirror, is not
  an SSH panel, has no SSH connection and is not on a machine
  (`shows_this_computer` in `open_target.rs`) uses this path. A mirrored panel
  keeps the Device Sync home file path. The other panels and the other
  targets go on to the click gate, whose boundary is in
  `docs/review/trust-boundaries/terminal-click-targets.md`.
- **Plain local picture paths only.** `local_picture_target` in
  `open_target.rs` accepts only a plain path whose final extension matches
  `horizon_conversation::SUPPORTED_IMAGE_EXTENSIONS` (ASCII case-insensitive).
  The path starts with `/` (not `//`) or `~/`, or it is a relative path that
  starts with no `~` and no URI scheme. A `file:` URL, a network path or an
  OSC 8 hyperlink with a scheme never enters the local preview path.
- **Relative paths need a working directory of this computer.** A relative
  path joins `Panel::local_working_directory` only when that directory is
  absolute. That method gives no directory for an SSH panel or a mirror.
  `horizon_core::lexical_folder_identity` folds `.` and `..` from the text
  alone, so the UI thread does no file I/O and the resolver gets an absolute
  path without `..`. Without a usable directory, the target goes on to the
  click gate as before.
- **Confined regular file and size cap.** `file_open/local.rs` submits the
  expanded path through the shared
  `horizon_core::conversation_assets::ConversationImageWorker` with
  `ConversationAssetRoots` restricted to `attached_files` and
  `MAX_CONVERSATION_ASSET_BYTES`. The resolver in
  `crates/horizon-core/src/conversation_assets/resolve.rs` accepts only a
  regular file inside the canonical parent folder, refuses symlinks that leave
  that folder, refuses special files and enforces the byte-size cap.
  A picture that the person clicks in a local Conversation view uses the same
  window with the roots of its picture card instead
  (`file_open/conversation.rs`); that boundary is in
  `docs/review/trust-boundaries/conversation.md`.
- **Bounded off-thread decode.** Decoding runs off the UI thread with the
  decode limits of `horizon_core::picture`. The UI thread performs no
  filesystem `metadata`, `exists` or `canonicalize` calls.
- **Display only and no network.** Horizon makes no network request, sends no
  bytes and copies no file. A missing, oversized, refused or undecodable file
  shows the failure card in the preview window and does not fall back to the
  desktop opener.

## What the code does not guarantee

- **Remote programs inside a local shell.** If a person runs `ssh` inside a
  local shell panel and a remote program prints a path, Horizon reads the file
  at that path on this computer. The preview window shows the path in its
  header so the person sees which file Horizon opened.
- **Folder of a relative path.** A relative path names a file in the
  working directory that Horizon has for the panel. A remote program inside
  a local shell, or a program that changed its own directory without output,
  can print a relative path that names another file on this computer. A
  working directory from the configuration that ends in a symbolic link can
  make a lexical `..` name another folder than the shell does, and so can a
  `..` after a symbolic link in the printed path. The resolver
  examines that file as for an absolute path, and the preview header shows the
  absolute path that Horizon opened.
- **Content truthfulness.** A valid local picture file can contain arbitrary
  pixels within the decode bounds.
- **System viewer behavior.** If the person clicks **Open in the image viewer**
  in the preview window, Horizon hands the resolved local path to the system
  viewer of the desktop.
