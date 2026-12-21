---
applyTo: "crates/horizon-terminal/src/links.rs,crates/horizon-terminal/src/links/**,crates/horizon-ui/src/terminal_widget/open_target.rs,crates/horizon-ui/src/terminal_widget/open_gate.rs,crates/horizon-ui/src/terminal_widget/link_hover.rs"
---

# Trust boundary of terminal click targets

Horizon detects clickable URLs, file paths, and OSC 8 hyperlinks in terminal output, underlines hovered targets, and opens or reveals clicked targets with the platform opener. Any program, log file, or remote host that writes to a terminal controls both the visible text and the hidden OSC 8 URI, so all terminal target text is untrusted input.

This page states what is untrusted, what Horizon guarantees, and what it does not guarantee. See `docs/architecture/terminal-click-targets.md` for the full design and verification list.

## What is untrusted

- **Terminal text and OSC 8 URIs.** Any local tool, agent, log output, or remote host can emit arbitrary URI schemes (`mailto:`, `ssh:`, `javascript:`, custom handlers), remote `file://host/...` URLs, paths that start with `-`, symlinks to devices or executables, or misleading relative paths.

## What the code guarantees

1. **Text-only classification.** `open_gate::decide` in `crates/horizon-ui/src/terminal_widget/open_gate.rs` classifies every target by its text alone, never by which detector produced it. Only `http://`, `https://`, local `file:` URLs (empty host or `localhost`), and local paths pass. One target does not reach this gate: a plain picture path in a panel of this computer goes to the preview window in the application (a relative picture path only when the panel has a local working directory), and that click starts no desktop program. Its boundary is in `docs/review/trust-boundaries/terminal-picture-preview.md`.
2. **Unsupported URI schemes are refused.** Any other RFC 3986 URI scheme is refused. The warning log records only the scheme name, never the full target.
3. **Relative paths stay local.** Relative paths resolve only when `Panel::local_working_directory` returns `Some` (local panels only, never SSH panels or synced mirrors). `Terminal::clickable_span_at_point` also filters out relative paths on synced mirrors.
4. **Regular files only, checked off the UI thread.** `open_gate::spawn_local_open` runs `open_gate::check_file` on a named worker thread (`terminal-open-target`). `std::fs::metadata` (follows symlinks) must report a regular file; missing paths, directories, sockets, FIFOs, and devices open nothing.
5. **No execution of clicked files.** Any regular file with a Unix execute permission bit (`0o111`) or a launcher extension (`desktop`, `command`, `app`, `exe`, `appimage`, `jar`, `terminal`, `workflow`, `action`, `scpt`, ASCII case-insensitive) is revealed (`horizon_core::reveal_path`: `open -R` on macOS, `xdg-open <parent>` on Linux) instead of opened.
6. **Canonical absolute path arguments.** Horizon passes the canonical absolute path to the opener, never the raw terminal text, so a filename that starts with `-` cannot become an opener option. A canonical path that is not UTF-8 opens nothing.
7. **No I/O on hover.** `link_hover::hover_link_span` and `link_hover::paint_hover_underline` perform text and grid span lookups only. A target that the text check of item 1 refuses gets no hand cursor and no underline.

## What the code does not guarantee

- **Behavior of the default desktop program.** Horizon does not control how a browser, editor, or viewer handles a web page or file content after the opener starts it.
- **Origin of a relative path inside a nested remote shell.** If a user runs `ssh` inside a local shell panel, that panel still has a local `launch_cwd`, so a relative path printed by the remote host resolves against the local directory.
- **A file that changes after the check.** The opener starts after the check, so a file or a symlink that another program replaces between the check and the opener is opened as it is then.
- **Paths of a remote shell.** An absolute path or a `~/` path is always examined on this computer, also when the panel shows a shell of a remote computer.
- **Existence on hover.** Hover underline reflects a text match on the terminal grid and does not prove that a file exists on disk.
