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
- A home answers each request on its own thread. When a test sends the next
  request without the reply, the second request can be complete first.
- A view can continue to change after the value that a test examines. When a
  picture is smaller than its placeholder, the view removes the free space with
  one move. A home publishes one more catalog when the summary of a conversation
  arrives. The line end of a prompt is a separate, later write.
- A limit of two seconds for a group of frames measures the load of the
  computer, not a frame that waits for a lock.
- A test of a quiet view gives each frame a synthetic time, 0.25 seconds after
  the last one. Other parts of the application use the real clock. A missing
  picture is probed again after 2, 4, 8 and 16 real seconds. On a slow computer
  the 30 quiet frames take longer than that, and the probe wakes the view.
- The frames that wait for a worker move the time of egui by 1/60 second each.
  On a slow computer they pass the synthetic time of the test. The next quiet
  frame then set the time back, and an animation did not end.
- Horizon looks for new requests some times each second on the real clock, for
  as long as it runs. When a frame takes 100 ms, the wait for the end of the
  start finds such a look in progress again and again, and does not end.
- The Enter that follows the text of a prompt goes out 250 real milliseconds
  later. When a test examines the text after some slow frames, it reads the
  correct Enter too.
- A test holds the news of a home back with a simulated slow link, and does some
  steps before the news arrives. With a delay of 300 ms, one frame on a busy
  computer can be longer than the delay.
- A test uses the scroll bar before the first older page arrives. The press on the
  bar asks for the page, and a home on the same computer answers quickly. On a
  slow computer the page arrives before the button is released.
- A home can answer a message before the test runs the next frame. When it cannot
  confirm the text in the field, the away device sends the text again as a second
  input, which is correct. A test that then counts the inputs finds 2 and not 1.
- An away device can end a slow connection that is alive, and then connect again
  (`SYNC-113`). This occurs when an answer needs 3 seconds or more after faster
  ones. Over `slow_link`, an answer needs 2 seconds on a fast computer and more on
  a slow one, and a new connection takes 6 seconds.
- A home types the text of a message some milliseconds after the away device sent
  it. When a test shows the text in the field of the agent before that, the home
  finds a text that it did not type. It then writes no Enter, which is correct.
- The hub counts a time limit from the last byte that it receives. When a test
  takes its own start time after it sent that byte, the test can stand still
  between the two. The measured time is then too short, although the hub kept
  the limit.
- When a terminal gives way to the conversation view, the message field takes
  the keys that the terminal had. This move ends in the next frame. A test that
  releases the focus before that frame gets it back, and the caret then blinks
  in frames that must be quiet.
- A test of a simulated link compares the time of one echo with the delay of the
  link. A slow computer can make one echo on the direct link as slow as the
  simulated link.
- When the application cancels the work of a panel, a page job that is still in
  the queue gets no answer. The application then also resets, closes or replaces
  the source of the pages. A test that only cancels keeps a source that waits for
  that answer and never ends its wait. On a slow computer the job is still in
  the queue when the test cancels.
- The conversation and the terminal of a panel come to the away device in separate
  streams. After a restart of the home, the view can return to its message before
  the terminal knows that the program takes a paste. A Send then goes out as two
  inputs, which is correct. A test that expects one input fails.
  One run on the macOS computer of the CI failed in this way. Its cause is not
  proven. There are two explanations. (a) The setup started the home again some
  times, and it did not wait for the terminal after the last start. (b) The paste
  mode that the setup saw was the one of the old terminal, and the first lines of
  the new terminal then removed it before its screen arrived.
- Some tests let a transcript grow slowly by more than a thousand turns. In steps
  of 5 turns with fixed waits, one such test took 52 to 54 seconds on the macOS
  computer of the CI. A test must end in 60 seconds.
- The event loop of a terminal can report output after it took an input, although
  the program wrote nothing. When this occurs during a look at the screen, the
  home looks again 50 ms later, which is correct. A test that examines the first
  look only then finds no answer. One run on the macOS computer of the CI failed at
  the line that fails with a slow event loop, and with the same result. It is not
  proven that this was the cause of that run.
- A test program that ends after 30 seconds can end before its test on a busy
  computer. One copy of 600 found no terminal. This is the probable cause, but it
  is not proven.
- The echo of an input can arrive after a test took the number of the next
  screen. The home then refuses the answer to that screen, which is correct.
- A home can follow a large burst of output in small parts, when it reads while
  the burst arrives. A test of a burst that the home cannot follow then examines
  a different case and still passes.
- Before a clone, Horizon asks `git` if the person chose an SSH command. A
  stand-in for `git` that takes each call as a clone gives a wrong answer. It also
  makes a folder with the name of the setting in the source tree.
- A view that returns to its message after a restart calculates the place again
  with `f32` values. With a scroll position of about 58,000 points, the message can
  be some thousandths of a point beside its old place. The saved offset is a whole
  number of thousandths of the height. When the place is near half a thousandth,
  the offset changes by one. In 400 runs of
  `sync_away_view_loads_older_history_again_after_a_home_restart`, 2 failed for
  this reason: the message moved by 0.001 points, and the offset changed from 922 to
  923 and from 191 to 192. A person cannot see this movement.
- A view that returns past the history limit loads many pages. With 100 busy loops
  on 16 processors, 12 of 100 runs of that test were not complete after 10 seconds.
- When a test thread starts a program, the new process has a copy of each open
  descriptor of the test program until it runs that program. A file lock lives as
  long as one copy of its descriptor. Thus a lock can stay for a moment after the
  test, or Horizon, closed its own descriptor.
- In the same moment, the copy can be a descriptor that writes a stand-in program.
  Linux then refuses to start that program. Two runs of
  `sync_repo_clone_search_reports_gh_missing_signed_out_and_failed` got "failed" from
  the stand-in and not "signed out". The limit of the wait was not the cause: it
  gives "loading". With 16 threads that start programs, the test failed in the same
  way in 20 of 200 runs. When a child process wrote the stand-in, it failed in 0 of
  200 runs. The error number of the refused start was not recorded.
- A notice in the list of remote hosts ends after 4 seconds on the real clock. On a
  busy computer, two frames can take longer than that.
- A shell runs its trap for a signal only after its current command ends. The
  stand-in for `narrow_drag_in_terminal_view_sends_zero_pty_resizes` was in a
  `sleep 1`. The first frame sends one correct resize, for the measured size of a
  cell. The test usually ended before the shell reported it. On a busy computer the
  report came first, and the test failed. For the same reason, the test did not see
  a signal that came during the drag.

## Decision

A test waits for the result that it needs. It does not make a conclusion about
a wakeup from another value that the program shows first.

- For the first text of a terminal program, wait until the screen shows the
  text. No text is lost: the first frame builds the grid from the terminal.
- For later text, a test can also require a poll that found output, because
  only the test reads the channel then.
- For the reports that a program receives, wait until its log has the first
  report. Then examine the later ones.
- For two requests in a fixed order, send the second one after the reply to the
  first one, as the application does.
- For a view that must be quiet, first wait for each result that can still
  change it. For a movement on the clock of the frames, run frames for longer
  than the movement.
- Do not mix two clocks. Hold the real clock of a retry when the frames have a
  synthetic time, and never set the time of egui back. The retry rule has its own
  tests with its own clock.
- Hold the clock of the delayed Enter (`TestClock`) when a test examines only the
  text of a prompt.
- Work that comes back at a fixed interval is not a part of the start. Complete
  it after each frame, before the test examines that the start has ended.
- When a test must act before news arrives, make the delay of the news much
  longer than the steps of the test: `slow_link` uses 1 second.
- When the steps of the test and the news can have a fixed order, hold the link:
  call `LinkProxy::freeze` before the steps and `LinkProxy::unfreeze` after them.
  This order does not depend on the speed of the computer.
- To count the inputs of one key press, count directly after its frame, and let
  this frame have only one pass. An away device uses the answer of a home only
  at the start of a pass, so no answer can change this count.
- Give a wait over `slow_link` enough time for a new connection. `HANG_LIMIT` (60
  seconds) only stops a test that hangs. A result that does not arrive still
  fails the test.
- Before a test shows the text of a message in the field of the agent, wait until
  the home typed it. Take `home_line` before the send, and then wait for
  `home_typed_since`.
- To prove that a limit does not end too early, take the start time before the
  last event that the program counts. The measured time is then never shorter
  than the time of the program, and the check needs no tolerance. Send the last
  bytes directly, because a proxy sends them at a time that the test does not know.
- To prove that a limit does not end too late, count from the start of the wait.
- When a test releases the focus of a message field, first run one frame after
  the first frame of the conversation view.
- To prove that a link has no added delay, use the quickest of some measurements.
  A slow computer can only add time, and a link with a delay adds it to each
  measurement. To prove that a link has the delay, each measurement must have
  it.
- A limit for the start of the application only stops a test that hangs. It is
  not a repair for a wait that does not end.
- To prove that a frame does not wait for a lock, hold the lock for much longer
  than all frames can take, and examine that it is still held after them.
- Before a test cancels the work of a panel and keeps its source, wait until the
  conversation worker is idle. Then no page job is in the queue.
- For the number of wakeups, wait until the worker is idle, then examine the
  exact number. The worker is idle when it has taken each event and asks for the
  next one. For the last wakeup, wait until the worker has ended. Thus a wakeup
  too many also fails.

- Before a test sends a message that must go out as one input, wait until the
  terminal of the away device knows the paste mode. After a restart of the home,
  this must be the mode of the new terminal: wait for a new terminal epoch and for
  its screen, and then for the paste mode.
- When the message must also go out during a return, make the order certain. Do not
  start the home again until the order is correct by chance. Only a frame of the view
  asks for the page of the message. Thus run no frame until the new conversation and
  the new screen are here, then make the link slow, and then run the first frame.
  `restart_with_a_paste` does this. Limits: only a call with `Input::Send`
  waits for the terminal and its screen. A call without it waits for the
  conversation only. A test can also use such a call before a send to a program
  without a paste mode. The wait stops after 20 seconds and says which part did not
  arrive.
- When a test must let a transcript grow slowly, write large steps, and wait until
  the away device shows the last row of a step before the next step. The home
  follows a step line by line when the new rows and the screen are not more than
  `conversation_lock_row_budget`. With a larger step it starts a new line space,
  which is a different case. Thus the test also examines that the stream epoch
  stays the same.
- For a burst, wait until the terminal has the last row before the home reads
  again. Then examine that the stream epoch is a new one.
- When a test draws each screen itself, call `Terminal::ignore_event_loop_wakes`
  before `sync_handle`. Then only the test counts output, and the first look has a
  fixed result. The test does not see the end of the program or its output. Thus
  use this call only for a program that writes nothing, and let the program run
  much longer than the test, for example 600 seconds. Do not wait longer and do not
  look a second time in the test: a second look that the home really needs must
  stay visible.
- Let a stand-in program answer only the command that it stands for. For each other
  command it writes nothing and ends with the exit status that the real program
  has when it finds no value.
- To prove that a view returned to its place, use `assert_same_place`. It requires
  the same message, the same neighbours, an offset that differs by one at most, and
  the unrounded place in the tolerance of the application (`is_at_seen_place`, 0.5
  points). Do not use the difference of one alone: in a tall message it can be more
  than a point. When a test puts the message at exactly half its height, an exact
  comparison is correct, because that place is not near a change of the offset.
- The wait for that return stops after 60 seconds. This only stops a test that hangs.
- A tolerance for each return can hide a walk: a small movement in the same
  direction at each restart. Thus one test restarts the home 5 times and compares
  the last place with the first one. The limit is 0.05 points for all restarts
  together.
- To end a file lock that the test itself holds, unlock it. An unlock ends the lock for
  all copies of the descriptor, but a close does not. When Horizon ends its lock with a
  close, wait until the lock is free. The limit of 10 seconds only stops a test that
  hangs: a lock that Horizon does not end still fails the test.
- Write a stand-in program with `stand_in_program_in`. A child process writes the file,
  thus the test program has no descriptor that writes it.
- Before a test draws a notice, call `RemoteHostsOverlay::hold_notice`. The end of a
  notice has its own test.
- A stand-in that counts signals reports each signal at once. First wait for the
  signals that are correct. To prove that no other signal came, send a line after the
  last step and wait until the program read it. The terminal handles a resize and an
  input in the order of the calls.

Limits: this rule is for tests only. It does not change when the application
sends a wakeup.

Limits of the measurement of the place: the numbers are from Linux only, with one
window size and one scale. In 120 runs of 10 restarts the largest total movement
was 0.013 points. In 30 runs of 100 restarts it was 0.020 points. The single
movements were up and down, thus no walk was found. An application that walks less
than 0.01 points for each restart passes the test of 5 restarts.

Known limits of the application: a wakeup without output can also occur in a real
home. The checks with a slow event loop and with a pause, below, show its two
results in a test home. The effects on a person are from the code. They are not
measured, and no real case is known.

- When the wakeup comes during a look, the digit for a question or the Enter of a
  message goes out at the next look, 50 ms later. The home reads the screen again
  before it writes, and it writes only when no other text went to the program.
  Thus it types nothing wrong. When too many inputs wait already, the home refuses
  the digit and types nothing.
- When the wakeup comes between a prompt from the terminal title and its decision,
  the home can refuse the decision. It types nothing. It offers the prompt again
  after it reads the screen again.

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
| Normal case, probe and clone in a fixed order | The probe finds a free folder and the clone completes. | `cargo nextest run -p horizon-core -- sync_repo_clone_publisher_wire_roundtrip_probe_start_and_done` |
| Boundary case, a slow probe: for this check only, add a sleep of 300 ms before `check_destination` in `run_probe_worker` | The test passes. | the same command |
| Normal case, a view that must be quiet, and a prompt with its line end | All tests pass. | `cargo nextest run -p horizon-ui -- twelve_queued_pictures_settle sync_home_mode_contended_lock copy_shortcut_interrupts_after_a_prompt_sent` |
| Normal case, a missing picture and a narrower panel | All tests pass. | `cargo nextest run -p horizon-ui -- picture_placeholder_settles scroll_anchor_transitions_settle` |
| Boundary case, quiet frames that take 9 seconds: for this check only, add a sleep of 300 ms at the start of `run_idle_step` | All tests pass. | the same command |
| Boundary case, a long wait for a worker: for this check only, run 120 more frames at the end of `wait_for_panels_settled` | All tests pass. | the same command |
| Boundary case, slow frames: for this check only, add a sleep of 150 ms at the start of `run_app_frame_with_input` in `app/test_support.rs` | All tests pass. | `cargo nextest run -p horizon-ui -j 100 -- conversation_composer_tests` |
| Boundary case, a busy computer: run the full group of tests while 350 busy loops run | All tests pass. | `cargo nextest run -p horizon-ui -j 32 -- conversation_composer_tests` |
| Normal case, the result of a message over a slow link | All tests pass. | `cargo nextest run -p horizon-ui -- one_input::` |
| Boundary case, a slower link: for this check only, change `1_000` to `1_200` in `slow_link` | All tests pass. | the same command |
| Boundary case, an answer before the release of the key: for this check only, add a sleep of 50 ms after the frame of the key press in `send` | All tests pass. With the first count moved after the frame of the release, `sync_message_that_the_home_cannot_read_in_the_field_still_arrives_one_time` fails: 2 inputs and not 1. | the same command |
| Boundary case, slow frames after a message: for this check only, add a sleep of 100 ms after each frame of `settle` in `sync_message_on_the_older_way_is_not_a_second_send` | The test passes. When `dead_link_rtt` gives only the p95 and `MIN_ANSWER_WAIT` is zero, it fails each time: 1 input and not 3. | the same command |
| Failure case, an application that sends a message two times: for this check only, call `submit_message` two times in `send_as_one_input` | All tests fail: 2 inputs and not 1. | the same command |
| Boundary case, a home that types late: for this check only, add a sleep of 300 ms before `let count = terminal.input_count();` in `panel_input/text_submit.rs` | All tests pass. Without the wait for `home_typed_since`, the two tests that have it fail each time: the home writes no Enter for a text that it did not type. | `cargo nextest run -p horizon-ui -- one_input:: send_while_scrolled_up::` |
| Failure case, an away device that does not use the result: for this check only, remove the call of `settle_one_input_messages` in `poll_delayed_composer_writes_at` | The test fails after 60 seconds. | `cargo nextest run -p horizon-ui -- sync_result_of_a_message_counts_when_its_panel_is_not_drawn` |
| Normal case, the silence limit and the write limit of the hub | All tests pass. | `cargo nextest run -p horizon-hub -- back_pressure::` |
| Boundary case, a test that stands still: for this check only, add a sleep of 1.5 seconds before each call of `assert_ends_by_silence`, and a sleep of 700 ms at the start of the `current != unread` block in `stall_until_full` | All tests pass. | the same command |
| Failure case, a hub that ends a silent session too early: for this check only, subtract 100 ms from `self.silence_to` in the silence check of `session/connection.rs` | `a_silent_client_ends_after_the_silence_limit_while_output_waits` and `a_client_that_stops_in_a_frame_ends_after_the_silence_limit` fail. | the same command |
| Normal case, a mirrored panel that must be quiet after its first summary | The test passes. | `cargo nextest run -p horizon-ui -- mirrored_panel_first_summary_arrival` |
| Boundary case, a summary that arrives before the first frame of the conversation view: for this check only, add a sleep of 1.5 s after `notify_output` in this test, and run 48 copies at the same time, 4 times | All copies pass. Without the frame before the release of the focus, about a third of the copies fail. | the test program of `horizon-ui` with `--exact` and the full name of the test |
| Normal case, a simulated link that is set and then cleared | The test passes. | `cargo nextest run -p horizon-core -- subscriber_simulated_link_adds_profile_delay` |
| Boundary case, slow echoes on the direct link: for this check only, add a sleep of 250 ms in `measure_echo` after `started`, for the direct tokens that end with `_0`, `_1` or `_2` | The test passes. | the same command |
| Failure case, a clear that does not remove the delay: for this check only, let `run_subscriber_worker` use the last simulated link when `set(None)` gave none | The test fails: no ping reply is quicker than 150 ms. | the same command |
| Normal case, a local page request that ends without a page | The view stops the wait and shows the oldest loaded message. | `cargo nextest run -p horizon-ui -- a_local_page_that_fails_ends_the_wait` |
| Boundary case, a page job that stays in the queue: for this check only, add a sleep of 300 ms in `worker_loop` before it takes a page job, with the lock released | The test passes. Without the wait for the idle worker it fails each time after 20 seconds. | the same command |
| Failure case, a wait that does not end: for this check only, let `older_history_is_stalled` always return `false` | The test fails. | the same command |
| Normal case, the scroll bar before the first older page | The page arrives after the steps, and the view keeps its place. | `cargo nextest run -p horizon-ui -- sync_away_the_scroll_bar_keeps_its_place` |
| Boundary case, slow steps: for this check only, add a sleep of 1 second after each step in `place_with_the_scroll_bar` | The test passes. Without the freeze of the link it fails each time with "the page comes after the scroll bar". | the same command |
| Failure case, a page that moves the view: for this check only, let `placed_by_wheel` always be `true` when a scroll sets it in `virtual_list/scroll_state.rs` | The test fails with "scroll bar place". | the same command |
| Normal case, a transcript that grows in steps of 50 turns | All tests pass, and the stream epoch stays the same during a slow growth. | `cargo nextest run -p horizon-core -- sync_conversation_history_loads_again_after` |
| Boundary case, steps that are too large: for this check only, set `STEP_TURNS` to 150 | The three tests with a slow growth fail with "the home followed each step". | the same command |
| Failure case, a page that crosses a gap: for this check only, compare with `>` in place of `!=` in the last guard of the loop in `slice_loaded_page` | `sync_conversation_history_loads_again_after_the_home_released_the_pages_below_the_tail` fails with "the page must end directly above the live tail". | the same command |
| Failure case, a home that does not load a page in a gap: for this check only, return `NoMoreHistory` from `request_page_containing` for a line in a gap | The same test fails. | the same command |
| Failure case, a source that misses the growth: for this check only, remove the condition `self.feed == SourceFeed::Idle` in front of the submit in `publisher/history.rs` | The three tests with a slow growth fail. | the same command |
| Normal case, a test that draws each screen itself | All tests pass. | `cargo nextest run -p horizon-core -- message_guard publisher::title_tests` |
| Boundary case, an event loop that is slow after an input: for this check only, use a copy of `alacritty_terminal` with a sleep of 2 ms in `event_loop.rs` before the comment "Handle synchronized update timeout", when `events` is not empty | All tests pass. Without the call of `ignore_event_loop_wakes`, `sync_named_digit_answers_each_recorded_question_and_no_other` fails each time: no answer from the first look. | the same command, with the copy set by `--config` |
| Boundary case, a test that stands still between a screen and its answer: for this check only, add a sleep of 20 ms after `TitlePermission::new` in `Recorder::show` | All tests pass. Without the call of `ignore_event_loop_wakes`, `sync_screen_decisions_require_a_current_unconsumed_screen` fails each time: `PromptStale` and not `Delivered`. | `cargo nextest run -p horizon-core -- publisher::title_tests` |
| Failure case, a burst that the home follows: for this check only, let `restarts_line_space` always return `false` | `sync_conversation_history_loads_again_after_one_burst_moved_the_tail` fails with "the home followed the burst". | `cargo nextest run -p horizon-core -- sync_conversation_history_loads_again_after` |
| Normal case, a stand-in for `git` | The tests pass, and `find crates -name 'core.sshCommand*'` finds nothing. | `cargo nextest run -p horizon-core --test sync -- sync_repo_clone_client_e2e` |
| Failure case, a stand-in that takes each call as a clone: for this check only, remove the line with `= clone ]` from the two scripts | The tests pass, but the `find` command shows the folder `crates/horizon-core/core.sshCommand`. | the same command |
| Failure case, a frame that waits for the home lock: for this check only, use `lock()` in place of `try_lock()` in `poll_home_service_and_tailscale` | `sync_home_mode_contended_lock_keeps_model_picker_open_executes_selection_and_idles` fails. | `cargo nextest run -p horizon-ui -- sync_home_mode_contended_lock` |
| Normal case, a message and other inputs during a return after a home restart | All tests pass. | `cargo nextest run -p horizon-ui -- live_end:: send_during_return::` |
| Boundary case, a late screen: for this check only, let the home hold the first screen of each new terminal epoch for 4 seconds, and in a second run for 8 seconds, after it sent the lines | All tests pass. With the earlier setup, which started the home again up to four times, some copies fail with "the mirror must know that the program takes a paste". | the same command |
| Boundary case, a busy computer: run each of these tests 210 times, 90 at the same time, with 40 busy loops on 16 processors | All copies pass. | the test program of `horizon-ui` with `--exact` and the full name of each test |
| Normal case, the same place after 5 restarts of the home | The test passes: the total movement is 0.05 points or less. | `cargo nextest run -p horizon-ui -- sync_away_view_does_not_walk_through_five_home_restarts` |
| Failure case, a small walk: for this check only, add `0.015 / height` of the message to `place.part` at the start of `restore_seen_place`, and in a second run subtract it | The test fails in both directions. The height at that time is an estimate, thus the message moves about 0.02 points at each restart. | the same command |
| Normal case, the check of the place itself | The check accepts a rounded offset that differs by one. It refuses a difference of two, another message or neighbour, and a place one point beside the old one. | `cargo nextest run -p horizon-ui -- sync_away_view_place_check` |
| Failure case, a check that is too weak: for this check only, permit a difference of two, ignore the message, or remove `is_at_seen_place` in `is_same_place` | The test fails each time. | the same command |
| Normal case, the lock of a browser profile | All tests pass. | `cargo nextest run -p horizon-core -- browser::shared_session` |
| Boundary case, other threads that start programs: for this check only, start 16 threads at the start of the three tests that use `hold_external_profile_lock` or `probe_external_lock_busy`. Each thread starts `/bin/true` again and again until the test ends. Run each test 200 times. | All runs pass. With a close and one direct probe, almost all runs fail. | the same command |
| Failure case, a lock that does not end: for this check only, keep a second handle of the file with `std::mem::forget(file.try_clone())` in `try_acquire_lock` | `same_process_siblings_share_single_lock_and_closing_holds_lock_until_teardown` and `untracked_close_retire_and_board_sweep_release_cross_process_lock_without_registry_call` fail. | the same command |
| Normal case, a stand-in for `gh` | The test passes. | `cargo nextest run -p horizon-core -- sync_repo_clone_search_reports_gh` |
| Boundary case, other threads that start programs: as above, 200 runs | All runs pass. When the test program writes the stand-in itself, some runs fail with `left: 5, right: 4`. | the same command |
| Normal case, the notice after a host is pinned or removed | The test passes. | `cargo nextest run -p horizon-ui -- pinning_and_removing_tailscale_host` |
| Boundary case, slow frames: for this check only, add a sleep of 5 seconds at the start of `run_app_frame_with_input` in `app/test_support.rs` | The test passes. Without `hold_notice` it fails each time. | the same command |
| Normal case, a narrow drag | The test passes. | `cargo nextest run -p horizon-ui -- narrow_drag_in_terminal_view_sends_zero_pty_resizes` |
| Boundary case, a slow test: for this check only, add a sleep of 1.5 seconds after the loop of the drag | The test passes. The earlier shell program fails each time with `winch 1`. | the same command |
| Failure case, a resize that Horizon does not count: for this check only, send `Msg::Resize` with a cell that is one point wider when the size did not change in `resize_with_policy` | The test fails with `winch 2`. | the same command |
