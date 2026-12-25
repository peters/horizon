//! An `Esc` before the first word of the answer. The titles, the order of the
//! events and the times are those of recordings of Claude Code 2.1.358.

use std::time::Duration;

use horizon_conversation::{InterruptMarker, InterruptMarkerKind};

use super::super::{Attention, AttentionBoard, TerminalStateObservation};
use crate::PanelAgentState;
use crate::agent_work::{HookEvent, PanelMark, TurnLedger, TurnState, title_shows_working_spinner};

const PANEL: &str = "panel";
const REST: &str = "\u{2733} Status check";
const SPIN_A: &str = "\u{25D0} Status check";
const SPIN_B: &str = "\u{25D1} Status check";
const STEP: i64 = 100;

/// One Claude Code panel whose turn before this one ended with `Stop`.
struct Claude {
    board: AttentionBoard,
    ledger: TurnLedger,
    title: &'static str,
    escape_at: Option<i64>,
    marker: Option<InterruptMarker>,
    screen: PanelAgentState,
    now: i64,
}

impl Claude {
    fn after_a_turn(background_tasks: Option<u32>) -> Self {
        let mut claude = Self {
            board: AttentionBoard::default(),
            ledger: TurnLedger::default(),
            title: REST,
            escape_at: None,
            marker: None,
            screen: PanelAgentState::WaitingForInput,
            now: 1_000,
        };
        claude.start_turn("before");
        claude.now += 500;
        claude.stop("before", background_tasks);
        claude.shows_title(REST);
        claude.board.note_look(PANEL, claude.now);
        claude
    }

    /// The program writes its first spinner before the hook event of the prompt.
    fn start_turn(&mut self, prompt: &str) {
        self.shows_title(REST);
        self.now += STEP;
        self.shows_title(SPIN_A);
        self.now += 14;
        self.event("UserPromptSubmit", prompt);
        assert_eq!(self.state(), Attention::Working);
    }

    fn event(&mut self, name: &str, prompt: &str) {
        self.unread_event(name, prompt);
        self.read();
    }

    /// An event that is in the file, and that no read of Horizon took yet.
    fn unread_event(&mut self, name: &str, prompt: &str) {
        let tool = name.contains("Tool") || name == "PermissionRequest";
        let event = HookEvent {
            session_id: "session".into(),
            hook_event_name: name.into(),
            prompt_id: Some(prompt.into()),
            tool_use_id: tool.then(|| "tool-1".into()),
            tool_name: tool.then(|| "Bash".into()),
            ..HookEvent::default()
        };
        self.ledger.apply(&event, self.now);
    }

    fn stop(&mut self, prompt: &str, background_tasks: Option<u32>) {
        let event = HookEvent {
            session_id: "session".into(),
            hook_event_name: "Stop".into(),
            prompt_id: Some(prompt.into()),
            background_tasks,
            ..HookEvent::default()
        };
        self.ledger.apply(&event, self.now);
        self.read();
    }

    fn read(&mut self) {
        self.board.observe_ledger(PANEL, &self.ledger, self.now);
    }

    /// A key that Horizon sent, from this device or an away device.
    fn esc(&mut self) {
        self.escape_at = Some(self.now);
    }

    fn shows_title(&mut self, title: &'static str) {
        self.title = title;
        self.pass();
    }

    fn pass(&mut self) {
        self.board
            .observe_claude_title(PANEL, self.title, self.escape_at, self.now);
        let observation = TerminalStateObservation {
            panel_state: self.screen,
            settled: true,
            terminal_working: false,
            title_working: title_shows_working_spinner(crate::PanelKind::Claude, self.title),
            interrupt_marker: self.marker,
        };
        self.board.reconcile_terminal_state(PANEL, observation, self.now);
        if let Some(seq) = self.board.begin_fresh_ledger_read() {
            self.board.observe_ledger(PANEL, &self.ledger, self.now);
            self.board.finish_fresh_ledger_read(seq);
        }
    }

    /// The panel gets passes, but the program writes nothing.
    fn wait(&mut self, millis: i64) {
        for _ in 0..millis / STEP {
            self.now += STEP;
            self.pass();
        }
    }

    /// The program works and its title turns.
    fn spin(&mut self, millis: i64) {
        for turn in 0..millis / 1_000 {
            self.now += 960;
            self.shows_title(if turn % 2 == 0 { SPIN_B } else { SPIN_A });
        }
    }

    /// `Esc`, and the title that answers it after 62 ms.
    fn esc_stops_the_program(&mut self) {
        self.esc();
        self.now += 62;
        self.shows_title(REST);
    }

    /// Ends the next turn directly after its prompt.
    fn early_stop(prompt: &str) -> Self {
        let mut claude = Self::after_a_turn(None);
        claude.start_turn(prompt);
        claude.spin(1_000);
        claude.esc_stops_the_program();
        claude.wait(5_000);
        claude
    }

    fn restart_horizon(&mut self) {
        let mark: Option<PanelMark> = self.board.take_changed_marks().pop().map(|(_, mark)| mark);
        self.board = AttentionBoard::default();
        self.escape_at = None;
        if let Some(mark) = mark {
            self.board.restore_mark(PANEL, mark);
        }
        self.board.observe_ledger(PANEL, &self.ledger, self.now);
    }

    fn state(&self) -> Attention {
        self.board.state(PANEL)
    }
}

#[test]
fn an_esc_before_the_answer_ends_working() {
    let mut claude = Claude::after_a_turn(None);
    claude.start_turn("stopped");
    claude.spin(2_000);
    claude.esc_stops_the_program();
    let idle_at = claude.now;
    claude.wait(2_900);
    assert_eq!(claude.state(), Attention::Working, "the state holds for three seconds");
    claude.wait(400);
    assert_eq!(claude.state(), Attention::Idle);
    assert_eq!(claude.board.turn_state(PANEL), TurnState::Interrupted);
    assert!(claude.board.since_millis(PANEL) >= idle_at + 3_000);
    assert_eq!(claude.ledger.state, TurnState::Working, "the record keeps its facts");

    // The stopped turn started no work, so the next one can stop in the same way.
    claude.start_turn("stopped-too");
    claude.spin(1_000);
    claude.esc_stops_the_program();
    claude.wait(3_500);
    assert_eq!(claude.state(), Attention::Idle);
}

#[test]
fn an_esc_that_comes_before_the_read_of_the_prompt_ends_working() {
    let mut claude = Claude::after_a_turn(None);
    claude.now += STEP;
    claude.shows_title(SPIN_A);
    let prompt_at = claude.now;
    claude.now += 200;
    claude.esc_stops_the_program();
    let stopped_at = claude.now;
    claude.now = prompt_at + 14;
    claude.unread_event("UserPromptSubmit", "stopped");
    claude.now = stopped_at + 300;
    claude.read();
    assert_eq!(claude.state(), Attention::Working);
    claude.wait(3_500);
    assert_eq!(claude.state(), Attention::Idle);
}

#[test]
fn the_wait_names_the_time_of_the_next_change() {
    let mut claude = Claude::after_a_turn(None);
    claude.start_turn("stopped");
    claude.spin(1_000);
    assert_eq!(claude.board.early_stop_wait(claude.now), None);
    claude.esc_stops_the_program();
    assert_eq!(
        claude.board.early_stop_wait(claude.now),
        Some(Duration::from_millis(3_000))
    );
    claude.wait(1_000);
    assert_eq!(
        claude.board.early_stop_wait(claude.now),
        Some(Duration::from_millis(2_000))
    );
    claude.wait(3_000);
    assert_eq!(claude.state(), Attention::Idle);
    assert_eq!(claude.board.early_stop_wait(claude.now), None);
}

#[test]
fn an_idle_title_without_our_esc_keeps_working() {
    // The key is absent, from an earlier moment, or too old for this title.
    for escape_before_title in [None, Some(2_001), Some(-1)] {
        let mut claude = Claude::after_a_turn(None);
        claude.start_turn("open");
        claude.spin(4_000);
        claude.escape_at = escape_before_title.map(|before| claude.now + 62 - before);
        claude.now += 62;
        claude.shows_title(REST);
        claude.wait(20_000);
        assert_eq!(claude.state(), Attention::Working, "{escape_before_title:?}");
    }

    let mut claude = Claude::after_a_turn(None);
    claude.esc();
    claude.now += 50;
    claude.start_turn("open");
    claude.now += 62;
    claude.shows_title(REST);
    claude.wait(20_000);
    assert_eq!(claude.state(), Attention::Working, "the key came before the prompt");
}

#[test]
fn a_title_that_never_spun_proves_nothing() {
    for title in [REST, "", "bash", "Claude Code"] {
        let mut claude = Claude::after_a_turn(None);
        claude.title = title;
        claude.now += STEP;
        claude.event("UserPromptSubmit", "open");
        claude.wait(1_000);
        claude.esc();
        claude.wait(20_000);
        assert_eq!(claude.state(), Attention::Working, "{title:?}");
    }
    // The spinner goes, and the sign of a program at rest does not come.
    for title in ["", "bash"] {
        let mut claude = Claude::after_a_turn(None);
        claude.start_turn("open");
        claude.spin(1_000);
        claude.esc();
        claude.now += 62;
        claude.shows_title(title);
        claude.wait(20_000);
        assert_eq!(claude.state(), Attention::Working, "{title:?}");
    }
}

#[test]
fn an_esc_that_claude_ignores_keeps_working() {
    let mut claude = Claude::after_a_turn(None);
    claude.start_turn("open");
    claude.esc();
    claude.spin(30_000);
    assert_eq!(claude.state(), Attention::Working);
    // The answer ends much later. Its hook event is not read yet.
    claude.now += 16;
    claude.shows_title(REST);
    claude.wait(10_000);
    assert_eq!(claude.state(), Attention::Working);
    claude.stop("open", None);
    assert_eq!(claude.state(), Attention::Done);
}

#[test]
fn an_esc_during_a_tool_keeps_working_without_the_line() {
    let mut claude = Claude::after_a_turn(None);
    claude.start_turn("open");
    claude.now += 500;
    claude.event("PreToolUse", "open");
    claude.spin(1_000);
    claude.esc_stops_the_program();
    claude.wait(20_000);
    assert_eq!(claude.state(), Attention::Working, "a tool is open");

    claude.event("PostToolUse", "open");
    claude.spin(1_000);
    claude.esc_stops_the_program();
    claude.wait(20_000);
    assert_eq!(claude.state(), Attention::Working, "the turn did work");

    claude.marker = Some(InterruptMarker {
        kind: InterruptMarkerKind::ToolInterrupted,
        line_id: 40,
    });
    claude.wait(200);
    assert_eq!(claude.state(), Attention::Idle, "the line needs no wait");
}

#[test]
fn an_answered_permission_is_not_a_new_prompt() {
    let mut claude = Claude::after_a_turn(None);
    claude.start_turn("open");
    claude.now += 500;
    claude.event("PreToolUse", "open");
    claude.now += 20;
    claude.event("PermissionRequest", "open");
    assert_eq!(claude.state(), Attention::NeedsYou);
    claude.shows_title(REST);
    claude.now += 5_000;
    claude.event("PostToolUse", "open");
    assert_eq!(claude.state(), Attention::Working);
    assert_eq!(claude.ledger.updated_at_millis, claude.ledger.state_changed_at_millis);
    assert_eq!(claude.ledger.open_tool_use_count(), 0);
    claude.spin(2_000);
    claude.esc_stops_the_program();
    claude.wait(20_000);
    assert_eq!(claude.state(), Attention::Working);
}

#[test]
fn a_queued_prompt_keeps_working() {
    let mut claude = Claude::after_a_turn(None);
    claude.start_turn("open");
    claude.now += 500;
    claude.event("UserPromptSubmit", "open");
    claude.spin(1_000);
    claude.esc_stops_the_program();
    claude.wait(20_000);
    assert_eq!(claude.state(), Attention::Working);
}

#[test]
fn background_work_from_the_turn_before_keeps_working() {
    let mut claude = Claude::after_a_turn(Some(1));
    claude.start_turn("open");
    claude.spin(1_000);
    claude.esc_stops_the_program();
    claude.wait(20_000);
    assert_eq!(claude.state(), Attention::Working, "one background task");

    // The turn before that one was not read as ended, so its work is unknown.
    claude.start_turn("next");
    claude.spin(1_000);
    claude.esc_stops_the_program();
    claude.wait(20_000);
    assert_eq!(claude.state(), Attention::Working, "nothing told how the turn ended");

    // `Interrupt` carries no count.
    claude.event("Interrupt", "next");
    assert_eq!(claude.ledger.state, TurnState::Interrupted);
    claude.start_turn("third");
    claude.spin(1_000);
    claude.esc_stops_the_program();
    claude.wait(20_000);
    assert_eq!(claude.state(), Attention::Working, "no count");
}

#[test]
fn a_turn_that_no_read_showed_counts_as_work() {
    let mut claude = Claude::after_a_turn(None);
    claude.now += STEP;
    claude.unread_event("UserPromptSubmit", "unread");
    claude.unread_event("PreToolUse", "unread");
    claude.now += 1_000;
    claude.start_turn("open");
    claude.spin(1_000);
    claude.esc_stops_the_program();
    claude.wait(20_000);
    assert_eq!(claude.state(), Attention::Working);
}

#[test]
fn work_that_comes_with_the_first_read_of_the_prompt_keeps_working() {
    for (later, step) in [
        (&["PreToolUse"][..], STEP),
        (&["PreToolUse", "PostToolUse"], STEP),
        (&["UserPromptSubmit"], STEP),
        (&["UserPromptSubmit"], 0),
    ] {
        let mut claude = Claude::after_a_turn(None);
        claude.now += STEP;
        claude.shows_title(SPIN_A);
        claude.unread_event("UserPromptSubmit", "open");
        for event in later {
            claude.now += step;
            claude.unread_event(event, "open");
        }
        claude.read();
        claude.spin(1_000);
        claude.esc_stops_the_program();
        claude.wait(20_000);
        assert_eq!(claude.state(), Attention::Working, "{later:?} after {step} ms");
    }
}

#[test]
fn a_spinner_or_a_hook_event_in_the_wait_starts_it_again() {
    // The program works again: the same frame is a change after the idle title.
    let mut claude = Claude::after_a_turn(None);
    claude.start_turn("open");
    claude.spin(1_000);
    claude.esc_stops_the_program();
    claude.wait(2_500);
    claude.now += STEP;
    claude.shows_title(SPIN_B);
    claude.wait(20_000);
    assert_eq!(claude.state(), Attention::Working, "a spinner stands");
    claude.shows_title(REST);
    claude.wait(20_000);
    assert_eq!(claude.state(), Attention::Working, "the key was for an earlier change");

    // A working row on the screen, and then the input field again.
    let mut claude = Claude::after_a_turn(None);
    claude.start_turn("stopped");
    claude.spin(1_000);
    claude.esc_stops_the_program();
    claude.wait(2_500);
    claude.screen = PanelAgentState::Working;
    claude.wait(STEP);
    claude.screen = PanelAgentState::WaitingForInput;
    claude.wait(2_900);
    assert_eq!(claude.state(), Attention::Working, "the wait started again");
    claude.wait(400);
    assert_eq!(claude.state(), Attention::Idle);

    // A hook event after the key: something runs.
    let mut claude = Claude::after_a_turn(None);
    claude.start_turn("open");
    claude.spin(1_000);
    claude.esc_stops_the_program();
    claude.wait(2_500);
    claude.event("PreToolUse", "open");
    claude.wait(20_000);
    assert_eq!(claude.state(), Attention::Working, "a hook event came");
}

#[test]
fn a_hook_event_in_the_last_read_keeps_working() {
    let mut claude = Claude::after_a_turn(None);
    claude.start_turn("open");
    claude.spin(1_000);
    claude.esc_stops_the_program();
    claude.now += 1_000;
    claude.unread_event("PreToolUse", "open");
    claude.wait(20_000);
    assert_eq!(claude.state(), Attention::Working);
}

#[test]
fn a_live_spinner_after_an_early_stop_shows_working_again() {
    let mut claude = Claude::early_stop("stopped");
    assert_eq!(claude.state(), Attention::Idle);
    claude.now += STEP;
    claude.shows_title(SPIN_A);
    claude.wait(5_000);
    assert_eq!(claude.state(), Attention::Idle, "one frame can be a leftover");
    claude.shows_title(REST);
    claude.shows_title(SPIN_A);
    assert_eq!(claude.state(), Attention::Idle, "the same frame again");
    claude.now += 960;
    claude.shows_title(SPIN_B);
    assert_eq!(claude.state(), Attention::Working);
    assert_eq!(claude.board.turn_state(PANEL), TurnState::Working);

    // No hook event tells the end of that work, so the title does.
    claude.spin(3_000);
    claude.shows_title(REST);
    assert_eq!(
        claude.board.early_stop_wait(claude.now),
        Some(Duration::from_millis(3_000))
    );
    claude.wait(2_900);
    assert_eq!(claude.state(), Attention::Working);
    claude.wait(200);
    assert_eq!(claude.state(), Attention::Idle);
    assert_eq!(claude.board.since_millis(PANEL), claude.now - 100);
}

#[test]
fn a_live_spinner_after_an_interrupt_line_shows_working_again() {
    let mut claude = Claude::after_a_turn(None);
    claude.start_turn("open");
    claude.event("PreToolUse", "open");
    claude.marker = Some(InterruptMarker {
        kind: InterruptMarkerKind::ToolInterrupted,
        line_id: 40,
    });
    claude.shows_title(REST);
    claude.wait(200);
    assert_eq!(claude.state(), Attention::Idle);
    claude.spin(2_000);
    assert_eq!(claude.state(), Attention::Working);
}

#[test]
fn a_spinner_after_a_stop_never_shows_working() {
    // Claude Code spins its title for a background agent after `Stop`.
    for (background_tasks, expected) in [(Some(1), Attention::Background), (None, Attention::Idle)] {
        let mut claude = Claude::after_a_turn(background_tasks);
        claude.spin(10_000);
        assert_eq!(claude.state(), expected);
        assert_eq!(claude.board.turn_state(PANEL), TurnState::Finished);
    }

    // The same after a turn that was early idle, and that `Stop` ended then.
    let mut claude = Claude::early_stop("stopped");
    claude.stop("stopped", Some(1));
    claude.spin(10_000);
    assert_eq!(claude.state(), Attention::Background);

    // `Stop` ended the turn, a late tool event showed it as working, and the
    // line on the screen ended that.
    let mut claude = Claude::after_a_turn(None);
    claude.now += STEP;
    claude.event("PreToolUse", "before");
    assert_eq!(claude.state(), Attention::Working);
    assert_eq!(claude.ledger.state, TurnState::Finished);
    claude.marker = Some(InterruptMarker {
        kind: InterruptMarkerKind::ToolInterrupted,
        line_id: 40,
    });
    claude.wait(200);
    assert_eq!(claude.state(), Attention::Idle);
    claude.spin(10_000);
    assert_eq!(claude.state(), Attention::Idle);
}

#[test]
fn an_early_stop_stays_idle_over_a_home_restart() {
    let mut claude = Claude::early_stop("stopped");
    let since = claude.board.since_millis(PANEL);
    // The saved title is an old spinner. The first title of the terminal is no spin.
    claude.title = SPIN_A;
    claude.restart_horizon();
    claude.wait(2_000);
    claude.shows_title(REST);
    claude.wait(5_000);
    assert_eq!(claude.state(), Attention::Idle);
    assert_eq!(claude.board.since_millis(PANEL), since);
}

#[test]
fn a_restart_between_the_esc_and_the_result_keeps_working() {
    let mut claude = Claude::after_a_turn(None);
    claude.start_turn("open");
    claude.spin(1_000);
    claude.esc_stops_the_program();
    claude.wait(1_000);
    claude.restart_horizon();
    claude.wait(20_000);
    assert_eq!(claude.state(), Attention::Working);
}

#[test]
fn a_spinner_from_before_a_home_restart_is_no_sign_of_this_turn() {
    let mut claude = Claude::after_a_turn(None);
    claude.title = SPIN_A;
    claude.restart_horizon();
    claude.wait(STEP);
    claude.now += STEP;
    claude.event("UserPromptSubmit", "open");
    claude.wait(1_000);
    claude.esc_stops_the_program();
    claude.wait(20_000);
    assert_eq!(claude.state(), Attention::Working);
}

#[test]
fn the_first_early_stop_after_a_home_restart_ends_working() {
    for (background_tasks, expected) in [(None, Attention::Idle), (Some(1), Attention::Working)] {
        let mut claude = Claude::after_a_turn(background_tasks);
        claude.restart_horizon();
        claude.start_turn("stopped");
        claude.spin(1_000);
        claude.esc_stops_the_program();
        claude.wait(5_000);
        assert_eq!(claude.state(), expected, "{background_tasks:?}");
    }
}
