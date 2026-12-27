//! The session summary stays while the agent works on one message for longer
//! than the reader input.

use std::time::Instant;

use horizon_conversation::WHY_MAX_ASKS;

use super::super::worker::SteppedWorkerHarness;
use super::super::{CONVERSATION_MIN_BUILD_INTERVAL, ConversationSource, ConversationWorker, PageRequestStatus};
use super::{feed_lines, make_mirror_terminal};
use crate::panel::{PANEL_SCROLLBACK_LIMIT, PanelId, PanelKind};
use crate::terminal::Terminal;

const BANNER: [&str; 4] = [
    " \x1b[38;5;209m▐▛███▛█\x1b[0m   Claude Code v2.1.99",
    " \x1b[38;5;209m▝▜█████▛\x1b[0m  Opus 5.5 · Claude Max",
    " \x1b[38;5;209m  ▘▘ ▝▝\x1b[0m    /work/tides",
    "",
];
const PLAN: &str = "[lane tide] working | title: Tide report | plan: read; compare; report";

struct Session {
    harness: SteppedWorkerHarness,
    terminal: Terminal,
    source: ConversationSource,
    clock: Instant,
    lines: usize,
}

impl Session {
    fn new(panel: u64) -> Self {
        Self {
            harness: ConversationWorker::new_stepped(),
            terminal: make_mirror_terminal(40, 120, PANEL_SCROLLBACK_LIMIT),
            source: ConversationSource::new(PanelId(panel), PanelKind::Claude),
            clock: Instant::now(),
            lines: 0,
        }
    }

    fn write(&mut self, lines: &[&str]) {
        if self.lines > 0 {
            self.terminal.feed_test_bytes(b"\r\n");
        }
        feed_lines(&self.terminal, lines);
        self.lines += lines.len();
        self.clock += CONVERSATION_MIN_BUILD_INTERVAL;
        self.source
            .update_at(&self.terminal, self.harness.worker(), true, true, self.clock);
        self.harness.drain_all();
        self.source.poll();
    }

    fn write_tool_calls(&mut self, lines: usize) {
        for part in 0..lines / 100 {
            let raw: Vec<String> = (0..25)
                .flat_map(|call| {
                    [
                        format!("● Bash(echo station{part:02}{call:02})"),
                        "  ⎿  nominal".to_owned(),
                        String::new(),
                        String::new(),
                    ]
                })
                .collect();
            let refs: Vec<&str> = raw.iter().map(String::as_str).collect();
            self.write(&refs);
        }
    }

    /// The terminal of the panel starts again, as after a restart.
    fn restart_terminal(&mut self) {
        self.source.reset(Some(self.harness.worker()));
        self.terminal = make_mirror_terminal(40, 120, PANEL_SCROLLBACK_LIMIT);
        self.lines = 0;
    }

    fn newest_ask(&self) -> Option<String> {
        let summary = self.source.why_summary()?;
        summary.asks.first().map(|ask| ask.text.clone())
    }

    fn asks(&self) -> usize {
        self.source.why_summary().map_or(0, |summary| summary.asks.len())
    }

    /// `(done, all)` steps of the plan.
    fn steps(&self) -> Option<(usize, usize)> {
        let summary = self.source.why_summary()?;
        let lane = summary.lane.as_ref()?;
        Some((lane.done_count(), lane.steps.len()))
    }
}

#[test]
fn summary_stays_while_one_turn_is_longer_than_the_reader_input() {
    let mut session = Session::new(23_011);
    session.write(&[
        "❯ Write the tide report",
        "",
        "● I start now.",
        "",
        &format!("  {PLAN}"),
        "",
    ]);
    assert_eq!((session.asks(), session.steps()), (1, Some((0, 3))));
    session.write_tool_calls(2_200);
    session.write(&["● The first part is ready.", "", "  [lane tide] working | 1 done"]);
    let live = (session.asks(), session.steps());

    // The person scrolls to the start of the turn.
    while session.source.has_more_history_above() {
        let status = session
            .source
            .request_older_page(&session.terminal, session.harness.worker());
        assert_eq!(status, PageRequestStatus::Scheduled);
        session.harness.drain_all();
        session.source.poll();
    }
    session.write(&["", "● The work continues."]);
    let with_history = (session.asks(), session.steps());
    assert_eq!(
        (live, with_history),
        ((1, Some((1, 3))), (1, Some((1, 3)))),
        "(messages, (done, steps)) live, and with the full turn loaded"
    );
}

#[test]
fn plan_stays_when_a_later_message_is_still_in_the_reader_input() {
    let mut session = Session::new(23_012);
    session.write(&[
        "❯ Write the tide report",
        "",
        "● I start now.",
        "",
        &format!("  {PLAN}"),
        "",
    ]);
    session.write_tool_calls(600);
    session.write(&["❯ Continue", ""]);
    session.write_tool_calls(1_600);
    session.write(&["● The first part is ready.", "", "  [lane tide] working | 1 done"]);
    assert_eq!((session.asks() >= 1, session.steps()), (true, Some((1, 3))));
}

/// A session with one message and one plan, both above the reader input.
fn session_with_a_long_turn(panel: u64) -> Session {
    let mut session = Session::new(panel);
    session.write(&[
        "❯ Write the tide report",
        "",
        "● I start now.",
        "",
        &format!("  {PLAN}"),
        "",
    ]);
    session.write_tool_calls(2_200);
    assert_eq!((session.asks(), session.steps()), (1, Some((0, 3))));
    session
}

#[test]
fn message_and_plan_of_an_older_agent_session_do_not_come_back_after_a_restart_of_the_agent() {
    let mut session = session_with_a_long_turn(23_013);
    session.write(&["", "$ claude"]);
    session.write(&BANNER);
    assert_eq!((session.asks(), session.steps()), (0, None), "empty new session");
    session.write(&["❯ Start a new report", "", "● The new report is empty."]);
    let new_session = (1, None, Some("Start a new report".to_owned()));
    assert_eq!((session.asks(), session.steps(), session.newest_ask()), new_session);
    session.write_tool_calls(2_200);
    assert_eq!((session.asks(), session.steps(), session.newest_ask()), new_session);
}

#[test]
fn done_mark_of_a_new_session_does_not_take_the_plan_of_an_older_session() {
    let mut session = session_with_a_long_turn(23_014);
    session.write(&["", "$ claude"]);
    session.write(&BANNER);
    session.write(&["❯ Start a new report", "", "● [lane tide] working | 1 done"]);
    assert_eq!((session.asks(), session.steps()), (1, Some((0, 0))));
}

#[test]
fn message_and_plan_do_not_come_back_after_clear() {
    let mut session = session_with_a_long_turn(23_015);
    let clear_row = session.terminal.clear_row_for_test();
    session.write(&["", &clear_row]);
    session.write(&BANNER);
    assert_eq!((session.asks(), session.steps()), (0, None), "empty after a clear");
    session.write(&["❯ Start a new report", "", "● The new report is empty."]);
    assert_eq!((session.asks(), session.steps()), (1, None));
    session.write_tool_calls(2_200);
    assert_eq!((session.asks(), session.steps()), (1, None));
}

/// A new start of the agent draws only its banner: no mark and no divider.
#[test]
fn a_banner_ends_the_message_and_plan_that_are_still_in_the_reader_input() {
    let mut session = Session::new(23_019);
    session.write(&BANNER);
    session.write(&["❯ Write the tide report", "", &format!("● {PLAN}"), ""]);
    assert_eq!((session.asks(), session.steps()), (1, Some((0, 3))));
    session.write(&BANNER);
    assert_eq!((session.asks(), session.steps()), (0, None), "empty new session");
    session.write(&["❯ Draw a map", "", "● The map is ready."]);
    let newest = Some("Draw a map".to_owned());
    assert_eq!(
        (session.asks(), session.steps(), session.newest_ask()),
        (1, None, newest)
    );
}

#[test]
fn message_and_plan_stay_after_a_cancelled_resume_and_end_at_the_banner_of_a_resumed_session() {
    let mut session = session_with_a_long_turn(23_020);
    let resume = "\x1b[48;5;236;38;5;248m❯ \x1b[38;5;231m/resume\x1b[39m          \x1b[0m";
    session.write(&["", resume, "  ⎿  Resume cancelled", ""]);
    assert_eq!((session.asks(), session.steps()), (1, Some((0, 3))));
    session.write_tool_calls(2_200);
    assert_eq!(
        (session.asks(), session.steps()),
        (1, Some((0, 3))),
        "the command is above"
    );
    session.write(&BANNER);
    session.write(&["❯ Draw a map", "", "● The map is ready."]);
    let newest = Some("Draw a map".to_owned());
    assert_eq!(
        (session.asks(), session.steps(), session.newest_ask()),
        (1, None, newest)
    );
}

#[test]
fn message_and_plan_do_not_come_back_after_a_terminal_restart() {
    let mut session = session_with_a_long_turn(23_016);
    session.restart_terminal();
    session.write_tool_calls(100);
    assert_eq!((session.asks(), session.steps()), (0, None));
    session.write(&["❯ Start a new report", "", "● The new report is empty."]);
    assert_eq!((session.asks(), session.steps()), (1, None));
}

#[test]
fn message_and_plan_stay_when_the_agent_compacts_its_session() {
    let mut session = session_with_a_long_turn(23_017);
    session.write(&BANNER[..3]);
    session.write(&["\x1b[2m∷ \x1b[3mConversation compacted\x1b[0m", "", "● I continue.", ""]);
    assert_eq!((session.asks(), session.steps()), (1, Some((0, 3))));
    session.write_tool_calls(2_200);
    session.write(&["● The first part is ready.", "", "  [lane tide] working | 1 done"]);
    assert_eq!((session.asks(), session.steps()), (1, Some((1, 3))));
}

#[test]
fn kept_messages_have_the_limit_of_the_summary() {
    let mut session = Session::new(23_018);
    for turn in 0..2 * WHY_MAX_ASKS {
        session.write(&[&format!("❯ Read station {turn:02}"), "", "● I read it.", ""]);
        session.write_tool_calls(200);
    }
    session.write_tool_calls(2_200);
    assert_eq!(session.asks(), WHY_MAX_ASKS);
    let newest = format!("Read station {:02}", 2 * WHY_MAX_ASKS - 1);
    assert_eq!(session.newest_ask(), Some(newest));
}
