# Terminal click targets

Accepted on 2026-12-18. This decision applies to terminal target detection, hover feedback, and target open behavior in `horizon-terminal`, `horizon-core`, and `horizon-ui`.

## Context

Terminal output comes from local tools, remote shells, logs, and AI agents. Before this change, `open_terminal_target` passed any non-pairing, non-mirror target straight to `horizon_core::open_url` without a scheme check or a file check. That allowed untrusted OSC 8 hyperlinks with arbitrary URI schemes or executable file paths to reach the desktop opener, and it left relative file paths (such as `crates/x/y.rs:12` or `Cargo.toml`) unclickable and hovered links without an underline.

## Decision

1. **Classify clicked targets strictly by text.** After Device Sync handles pairing links and mirrored home files, and after the picture preview takes a plain picture path in a panel of this computer (a relative picture path only when the panel has a local working directory) ([terminal picture preview](terminal-picture-preview.md)), `open_gate::decide` in `crates/horizon-ui/src/terminal_widget/open_gate.rs` classifies the target string by its text alone, never by which detector found it.
   - `http://` and `https://` (ASCII case-insensitive) open with `horizon_core::open_url`.
   - `file:` URLs with an empty host or `localhost` convert to a local path with `horizon_core::file_url_to_path` (`url::Url`) and follow the local path rule below. Any `file:` URL with a different host is refused.
   - Paths that start with `/` or `~/` follow the local path rule. `~/` expands with `horizon_core::user_home_dir`.
   - Any other string with an RFC 3986 URI scheme (`^[A-Za-z][A-Za-z0-9+.-]*:`) is refused (`mailto:`, `ssh:`, `javascript:`, custom handlers). Horizon logs only the scheme name at `WARN` level, never the full target.
   - Any remaining string is a relative path. It resolves against `Panel::local_working_directory`, which returns `launch_cwd` only for panels that run a local process and never for SSH panels or synced mirrors. Without a local working directory, Horizon refuses the target.
2. **Validate local files on a worker thread and never execute them.** `open_gate::spawn_local_open` starts one named worker thread (`terminal-open-target`) per click so the UI thread does no file I/O. On the worker, `open_gate::check_file` calls `std::fs::metadata` (follows symlinks) and `std::fs::canonicalize`:
   - A missing path, directory, socket, FIFO, or device opens nothing (`FileAction::Nothing`).
   - A regular file with any Unix execute bit (`0o111`) or a launcher extension (`desktop`, `command`, `app`, `exe`, `appimage`, `jar`, `terminal`, `workflow`, `action`, `scpt`, ASCII case-insensitive) is revealed instead of opened (`FileAction::Reveal` through `horizon_core::reveal_path`: `open -R <path>` on macOS, `xdg-open <parent>` on Linux).
   - Any other regular file opens with `horizon_core::open_url` using its canonical absolute path (`FileAction::Open`). Because the argument is canonical and absolute, it never starts with `-` and cannot become an opener option. A canonical path that is not UTF-8 opens nothing, because a lossy conversion can name a file that the check did not examine.
3. **Detect relative paths in `horizon-terminal`.** `links::find_file_path_range_at_column` checks absolute and `~/` paths first, then relative path tokens that start at column 0 or a path boundary with an alphanumeric, `.`, or `_` character, strip trailing colons (a compiler diagnostic prints `main.c:12:5: error`) and then a trailing `:line[:col]`, contain no other `:` and no `@`, and either contain `/` with non-empty text on both sides or end with `.` plus 1 to 10 ASCII alphanumerics with at least one letter (excluding single-letter abbreviations followed by a stripped period such as `e.g.`). `Terminal::clickable_span_at_point` filters out relative paths on synced mirrors so a path from a remote home never resolves locally.
4. **Underline hovered targets across every visible row.** `horizon_terminal::target_span_at` and `path_span_at_joining_full_rows` return the grid cell ranges of the target (excluding `:line[:col]`, covering wide-character spacers and wrapped rows). `Terminal::clickable_span_at_point` projects those rows into the viewport and drops scrolled-out rows. `link_hover::hover_link_span` finds the span only when the hand cursor applies (plain hover on OSC 8, or Ctrl/Cmd hover on any target) and when `open_target::target_is_clickable` reports that a click passes the text check of item 1, so a refused URI scheme shows no hand cursor and no underline. Then `link_hover::paint_hover_underline` draws a 1 px underline in `theme::FG()` outside the cached grid shapes.

### Limits

- Hover underline is a pure text match. It does not check the filesystem or prove that a path exists, so a word such as `and/or` or a missing file gets an underline with `Ctrl` and a click on it opens nothing. A relative path gets no hover feedback in a panel without a local working directory.
- An absolute path or a `~/` path is always examined on this computer, also when the panel shows a shell of a remote computer.
- The stripped `:line` and `:col` numbers are not passed to the desktop opener.
- A local shell panel that runs `ssh` still has a local `launch_cwd`, so a relative path printed by a remote host resolves against the local directory if a local file with the same relative path exists.
- Horizon does not control what the default desktop program does with a file's content or what a web page does after opening.

## Verification

Run the unit tests on Linux or macOS:

```bash
cargo test -p horizon-terminal
cargo test -p horizon-core -- terminal
cargo test -p horizon-ui -- open_gate
cargo test -p horizon-ui --test background_work_guard
```

| ID | Input and expected result | Regression test or procedure |
|---|---|---|
| TCT-1 | `http://`, `https://`, and `HTTPS://` open; `mailto:`, `ssh://`, `javascript:`, `vscode://`, and `file://otherhost/x` refuse. | `terminal_widget::open_gate::tests::http_and_https_schemes_open_case_insensitively`, `disallowed_uri_schemes_and_remote_file_urls_refuse` and `text_gate_for_hover_agrees_with_the_click_decision` (the hover check and the click decision agree) |
| TCT-2 | Local `file:` URLs and `~/` paths resolve; relative paths join a local working directory and refuse without one; `../` resolves and still needs a regular file. | `terminal_widget::open_gate::tests::local_file_urls_and_home_paths_resolve` and `relative_paths_require_working_directory_and_allow_parent_segments` |
| TCT-3 | Missing paths and directories open nothing; executables and `.desktop` files reveal instead of execute; plain files open with canonical paths. | `terminal_widget::open_gate::tests::check_file_distinguishes_plain_executable_launcher_directory_and_missing` |
| TCT-4 | Relative paths match (`crates/x/y.rs:12`, `./a.txt`, `../a/b`, `Cargo.toml`, `src/main.rs:10:5`, `main.c:12:5: error`); non-paths (`1.5`, `v2.3.1`, `e.g.`, `user@host:dir/x`, `key:value`, `and`, `...`) do not; URLs win over paths. | `horizon_terminal::links::tests::relative_paths_detected_and_line_col_stripped` and `non_path_tokens_not_detected_as_relative_paths` |
| TCT-5 | Soft-wrapped URL spans cover both rows; path spans exclude `:12`; OSC 8 spans cover exact linked cells; wide-character spans include the spacer cell. | `horizon_terminal::links::tests::target_span_of_soft_wrapped_url_covers_both_rows`, `target_span_of_path_excludes_line_suffix`, `target_span_of_osc8_covers_exact_linked_cells`, and `target_span_covers_wide_character_and_spacer` |
| TCT-6 | End-to-end desktop hover underline and click gate with a fake `xdg-open` script on Linux. | [Terminal click targets test procedure](../testing/procedures/terminal-click-targets.md) |
