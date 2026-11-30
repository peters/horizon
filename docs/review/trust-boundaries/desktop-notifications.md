---
applyTo: "crates/horizon-core/src/notify.rs,crates/horizon-core/src/notify/**,crates/horizon-ui/src/app/notify.rs,crates/horizon-ui/src/app/notify/**"
---

# Trust boundary of a desktop notification

Horizon sends one desktop notification when an agent panel starts to need the
person or finishes a turn while no Horizon window has the desktop focus. The
body of that notification names the panel and, when more than one workspace is
open, its workspace. An agent sets its own terminal title, and a person can
type any panel or workspace name, so those names are untrusted text that leaves
Horizon as arguments of a system program.

This page states what is untrusted, what Horizon guarantees and what it does
not guarantee. The module comment in `crates/horizon-core/src/notify.rs` states
the same text rules. `crates/horizon-core/src/notify/bounds.rs` states the rate
limits, `crates/horizon-core/src/notify/sink.rs` starts the system program, and
`crates/horizon-ui/src/app/notify.rs` with
`crates/horizon-ui/src/app/attention.rs` tracks focus and agent attention
changes.

## What is untrusted

- **The panel name and the workspace name.** An agent writes its own terminal
  title. That text can hold line breaks, control characters, notification
  markup such as `<b>` or `&amp;`, any length, or a `-` at the start.

## What the code guarantees

1. **No shell.** Horizon starts `notify-send` on Linux and `osascript` on macOS
   directly with an argument list (`Command::new`), never through a shell. A
   shell metacharacter stays one plain character of an argument.
2. **The option list ends before untrusted text.** On Linux, the argument list
   is `--app-name=Horizon`, `--`, `Horizon`, and the body. On macOS, `osascript`
   takes `-e`, one constant AppleScript, `--`, `Horizon`, and the body, and the
   script reads `item 1 of argv` and `item 2 of argv`. A panel name that starts
   with `-`, such as `--urgency=critical`, arrives as text and never as an
   option or as AppleScript code.
3. **Clean single-line text and length limit.** `clean_name` removes each
   control character and line break, turns each run of whitespace into one
   ASCII space, and cuts each panel or workspace name at `MAX_NAME_CHARS` (`60`
   characters).
4. **Escaped markup on Linux.** Notification servers on Linux read body markup.
   Horizon escapes `&`, `<` and `>` before it passes the body to `notify-send`,
   so an agent title cannot draw a link or an image or break body tags.
5. **No prompt, transcript or tool content.** A notification holds only the
   clean panel and workspace names (or an aggregate count) and the fixed state
   phrase (`needs you` or `is done`), or the one-time notice when the main
   window hides. Prompts, tool arguments, paths and transcripts are never part
   of a notification.
6. **Focus and rate limits.** Horizon queues no agent notification while any
   Horizon window (the main window or a detached workspace window) has focus,
   and it clears notices that wait if focus returns before send. Changes join
   into one notice across `GROUP` (`2` seconds), two notices stay `SPACING`
   (`2` seconds) apart, and at most `CAPACITY` (`20`) notices leave within
   `WINDOW` (`600` seconds). The next change sends `SILENCE` (`More agents
   wait. Open Horizon.`) once and sends no more until a Horizon window gets
   focus again.
7. **Worker threads, minimal environment and bounded wait.** Program lookup,
   agent work-ledger reads and child execution run on background worker
   threads, never on the UI thread. `ProgramEnvironment` clears the inherited
   environment and keeps only the display and session variables that the
   notification daemon needs. A child process that does not exit within `BOUND`
   (`5` seconds) is killed and reaped. Failures write one `INFO` log line and
   change no Horizon state.

## What the code does not guarantee

- **Visible notice or human read.** The desktop notification server decides
  whether to show, group, mute or drop a notification. The sidebar still shows
  every panel state.
- **Plain-text and markup servers on Linux.** A Linux notification server that
  does not read markup shows `&amp;`, `&lt;` and `&gt;` as raw characters.
  Neither case runs a command or injects markup.
- **True agent titles.** An agent can set a title that misleads the person, up
  to `60` characters on one line.
- **Other processes of the same user.** Any process of the same OS user can run
  `notify-send` or `osascript` directly on the desktop session.
