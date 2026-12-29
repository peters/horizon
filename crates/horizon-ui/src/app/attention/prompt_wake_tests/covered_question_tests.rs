//! Screens of `Claude Code` over an open question. No hook event comes when another view covers the form, and none when
//! the form shows again.
use std::time::Duration;

use horizon_core::{Attention, PanelContent, Terminal};
use serde_json::{Value, json};

use super::covered_tests::REFUSED;
use super::{AGENT, Rig};

const FORM: &str =
    include_str!("../../../../../horizon-conversation/tests/fixtures/claude-2-1-355-single-own-empty.txt");
/// Recorded from `Claude Code` 2.1.358 while the view covered an open question.
const QUESTION_VIEW: &str = include_str!("screens/question-view.txt");
/// The rows and columns of the panel of that recording.
const RECORDED: (u16, u16) = (26, 113);
/// The words in the last row of the view while the program waits for an answer below it.
const WAITS: &str = "dialog waiting · ";

/// The tool call of a question, as the hook events name it.
fn question(id: &str) -> Value {
    json!({"tool_name": "AskUserQuestion", "tool_use_id": id, "tool_input": {"questions": []}})
}

impl Rig {
    /// A `Claude` panel that shows the form of an open question.
    fn with_question() -> Self {
        let mut rig = Self::new();
        rig.hook(1_030, "PostToolUse", Some("one"));
        rig.wait_for(Attention::Working);
        rig.ask(1_040, "first");
        rig
    }

    /// As [`Self::with_question`], with the full transcript over the form for 5 s.
    fn with_covered_question() -> Self {
        let mut rig = Self::with_question();
        rig.paint(QUESTION_VIEW);
        rig.frames(5);
        assert_eq!(rig.attention(), Attention::NeedsYou);
        rig
    }

    fn ask(&mut self, at: i64, id: &str) {
        self.event(at, "PreToolUse", question(id));
        self.wait_for(Attention::NeedsYou);
        self.paint(FORM);
        self.settle();
    }

    fn paint(&mut self, screen: &str) {
        self.show_in(RECORDED, screen);
    }

    /// What an away device knows of the prompt. A new start or a new number is a new alert there.
    fn prompt(&self) -> (Attention, i64, u64) {
        let since = self.app.attention.board().since_millis(&self.local);
        (self.attention(), since, self.number())
    }

    /// Reads hook events that change no state.
    fn read_events(&mut self) {
        let worker = self.app.attention.worker.as_ref().expect("worker");
        assert!(worker.poll_now(self.app.attention.generation, 0));
        self.frame_and_reads(Duration::from_millis(100));
    }
}

#[test]
fn an_open_question_stays_the_same_prompt_below_the_transcript_view() {
    let mut rig = Rig::with_question();
    let open = rig.prompt();
    assert_eq!(open.0, Attention::NeedsYou);
    rig.paint(QUESTION_VIEW);
    rig.frames(10);
    assert_eq!(rig.prompt(), open, "below the view");
    rig.paint(FORM);
    rig.frames(2);
    assert_eq!(rig.prompt(), open, "after the view");
}

#[test]
fn a_view_that_opens_and_closes_two_times_does_not_change_the_question() {
    // Each screen stays for this number of frames, one frame each 100 ms.
    for frames in [1, 3, 15] {
        let mut rig = Rig::with_question();
        let open = rig.prompt();
        for screen in [QUESTION_VIEW, FORM, QUESTION_VIEW, FORM] {
            rig.paint(screen);
            for _ in 0..frames {
                rig.frame_and_reads(Duration::from_millis(100));
                assert_eq!(rig.prompt(), open, "{frames} frames");
            }
        }
        rig.frames(5);
        assert_eq!(rig.prompt(), open, "{frames} frames");
    }
}

#[test]
fn a_question_that_ends_below_the_view_closes() {
    let mut rig = Rig::with_covered_question();
    rig.event(1_050, "PostToolUse", question("first"));
    rig.wait_for(Attention::Working);

    // Without a hook event the words of the program go.
    for words in ["working · ", ""] {
        let mut rig = Rig::with_covered_question();
        let screen = QUESTION_VIEW.replace(WAITS, words);
        assert_ne!(screen, QUESTION_VIEW);
        rig.paint(&screen);
        let elapsed = rig.until(Attention::Idle);
        assert!(elapsed <= Duration::from_secs(2), "{elapsed:?}: {words:?}");
    }
}

/// The document has neither the last row of the view nor the words in it, so only the end of the read can ask for the
/// frame that uses them.
#[test]
fn a_view_that_loses_the_words_asks_for_a_frame() {
    // The program paints the words in an accent color and the rest of the row in a muted one.
    let painted = |words: &str| {
        let (text, row) = QUESTION_VIEW.trim_end().split_once(WAITS).expect("words");
        format!("{text}\x1b[38;2;215;119;87m{words}\x1b[38;2;168;168;168m{row}\x1b[0m")
    };
    let mut rig = Rig::with_covered_question();
    rig.paint(&painted(WAITS));
    rig.settle();
    let document = rig.panel().conversation().current().expect("document");
    rig.paint(&painted(""));
    rig.frame(Duration::from_secs(1));
    assert!(rig.reads_end());
    rig.frame(Duration::ZERO);
    assert_eq!(rig.panel().conversation().current().expect("document"), document);
}

#[test]
fn a_question_that_the_person_cancels_closes() {
    let mut rig = Rig::with_covered_question();
    rig.paint(FORM);
    rig.frames(1);
    let mut cancelled = question("first");
    cancelled["is_interrupt"] = true.into();
    rig.event(1_050, "PostToolUseFailure", cancelled);
    rig.wait_for(Attention::Done);

    for open in [Rig::with_question, Rig::with_covered_question] {
        let mut rig = open();
        rig.paint(REFUSED);
        let elapsed = rig.until(Attention::Idle);
        assert!(elapsed <= Duration::from_secs(2), "{elapsed:?}");
    }
}

#[test]
fn a_program_that_ends_below_the_view_needs_nobody() {
    let mut rig = Rig::with_covered_question();
    let (rows, columns) = RECORDED;
    let ended = Terminal::new_static(rows, columns, 500, false, QUESTION_VIEW.as_bytes(), true);
    rig.panel().content = PanelContent::Terminal(ended);
    rig.frames(1);
    let panel = rig.app.board.panel(AGENT).expect("panel");
    assert_eq!(rig.app.panel_attention_of(panel), Attention::Idle);
}

#[test]
fn a_question_after_a_covered_one_is_a_new_prompt() {
    let mut rig = Rig::with_covered_question();
    let first = rig.prompt();
    rig.event(1_050, "PostToolUse", question("first"));
    rig.wait_for(Attention::Working);
    rig.ask(1_060, "second");
    let second = rig.prompt();
    assert!(second.1 != first.1 && second.2 != first.2, "{first:?} {second:?}");
    rig.paint(QUESTION_VIEW);
    rig.frames(5);
    assert_eq!(rig.prompt(), second);
}

#[test]
fn a_hook_event_below_the_view_does_not_change_the_question() {
    let events = [
        ("PermissionRequest", json!({"tool_name": "AskUserQuestion"})),
        ("Notification", json!({"notification_type": "permission_prompt"})),
        ("Notification", json!({"notification_type": "agent_needs_input"})),
        (
            "PostToolUse",
            json!({"tool_name": "Bash", "tool_use_id": "two", "agent_id": "helper"}),
        ),
    ];
    let mut rig = Rig::with_covered_question();
    let open = rig.prompt();
    for (at, (name, fields)) in (1_050..).zip(events) {
        rig.event(at, name, fields);
        rig.read_events();
        rig.frames(5);
        assert_eq!(rig.prompt(), open, "{name}");
    }
    rig.paint(FORM);
    rig.frames(2);
    assert_eq!(rig.prompt(), open, "after the view");
}

#[test]
fn a_quiet_panel_with_a_covered_question_asks_for_no_frame() {
    let mut rig = Rig::with_covered_question();
    rig.settle();
    let asked = rig.frame(Duration::from_mins(1));
    assert!(asked.is_empty(), "{asked:?}");
}
