# ADR: Wait for a result in a test, not for a wakeup that another thread can take

- **Status:** Accepted
- **Date:** 2026-12-24

## Context

A thread shows its result and calls its wakeup in two steps. A test can run
between them, and another reader can take the wakeup. Such a test fails at
random on a slow machine, although the application is correct.

- The spawn of a terminal reads the event channel once before it returns. It
  can take the wakeup of a program that prints its first text quickly.
- The worker that saves a sent file shows an event or a progress value before
  it calls its wakeup.
- A test program writes the input that it receives to a log. Horizon can send a
  report before the program starts to write the log.

## Decision

A test waits for the result that it needs. It does not make a conclusion about
a wakeup from another value that the program shows first.

- For the first text of a terminal program, wait until the screen shows the
  text. No text is lost: the first frame builds the grid from the terminal.
- For later text, a test can also require a poll that found output, because
  only the test reads the channel then.
- For the reports that a program receives, wait until its log has the first
  report. Then examine the later ones.
- For the number of wakeups, wait until the worker is idle, then examine the
  exact number. The worker is idle when it has taken each event and asks for the
  next one. For the last wakeup, wait until the worker has ended. Thus a wakeup
  too many also fails.

Limits: this rule is for tests only. It does not change when the application
sends a wakeup.

## Verification

| Case | Expected result | Command |
|---|---|---|
| Normal case, first text of a program | All tests pass. | `cargo nextest run -p horizon-ui -- terminal_widget::cache_tests` |
| Boundary case, the spawn takes the wakeup: for this check only, add a sleep of 300 ms before the last `process_events` call in `Terminal::on_pty` | All tests pass. | the same command |
| Normal case, number of wakeups | The test finds exactly 3 wakeups. | `cargo nextest run -p horizon-core -- conversation_file_save_worker_rate_limits_progress_wakes_and_always_wakes_on_last_event` |
| Boundary case, a late wakeup: for this check only, add a sleep of 60 ms before each `wake()` call in `conversation_file_save/worker.rs` | The test passes. | the same command |
| Failure case, a wakeup too many: for this check only, call `wake()` two times in `wake_terminal` | The test fails. | the same command |
| Normal case, focus reports of a panel | All tests pass. | `cargo nextest run -p horizon-ui -- tab_click_in_the_focused_panel_sends_no_focus_report focused_composer_emits_zero_pty_focus_chatter_across_frames` |
| Boundary case, a program that starts its log late: for this check only, add `sleep 0.3;` before `exec cat` in `spawn_focus_logging_panel` | All tests pass. | the same command |
