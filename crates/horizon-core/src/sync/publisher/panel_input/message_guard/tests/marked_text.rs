//! An Enter without the mark of the Terminal view behind a paste that has it (SYNC-167, SYNC-172).
use horizon_sync_protocol::OpenWaitingQuestions;

use super::permission::{CLAUDE_CUT_MENU, CLAUDE_TRANSCRIPT_VIEW, CODEX_COMMAND, CODEX_TRANSCRIPT_VIEW};
use super::*;
use crate::panel::conversation::permission_decision::PROMPT_OUT_OF_VIEW;

const CLAUDE_QUESTION: &str = screen!("claude-2-1-355-tabs-open");
const CLAUDE_NEXT_QUESTION: &str = screen!("claude-2-1-355-tabs-second");
const CLAUDE_OVERLAY: &str = screen!("terminal/claude-status-overlay");
const CODEX_OWN_ROW: &str = screen!("codex-0-179-0-form-other-empty");
const PERMISSION: &str = "choose a permission option above or press Esc to cancel";
const UNKNOWN_PROMPT: &str = "unrecognized prompt; switch to Terminal view to respond";
const CODEX_UNKNOWN: &str = "\x1b[2m• \x1b[0mAll done.\n\n  Delete the parcel? [y/N]\n";
const AGY_UNKNOWN: &str = "> Deploy change\n● Waiting for approval.\nProceed with deployment?\nesc to cancel\n";

/// The slow link brings the Enter this much later than its text.
const LATE: Duration = Duration::from_secs(4);

fn from_device(device: &str, input: ClientInput) -> ClientInput {
    ClientInput {
        device_id: device.into(),
        ..input
    }
}

/// Some recorded screens write the escape byte as text.
fn screen(recorded: &str) -> String {
    recorded.replace("\\x1b", "\x1b")
}

/// The agent of `kind` shows `before` when the marked text comes, and `after` when its Enter comes.
fn late_enter(kind: PanelKind, before: &str, after: &str) -> Home {
    let mut home = Home::new(kind, &screen(before));
    assert_eq!(home.input(&raw(PASTE, true)), Ok(()), "{kind:?}");
    home.show(&screen(after));
    home.wait(LATE);
    home
}

#[test]
fn sync_late_enter_of_marked_text_never_answers_a_permission() {
    for (kind, before, prompt, reason) in [
        (PanelKind::Claude, CLAUDE_FIELD, CLAUDE_COMMAND, PERMISSION),
        (PanelKind::Claude, CLAUDE_FIELD, CLAUDE_EDIT, PERMISSION),
        (PanelKind::Codex, CODEX_FIELD, CODEX_COMMAND, PERMISSION),
        (PanelKind::Agy, AGY_FIELD, AGY_COMMAND, PERMISSION),
        // The home cannot read these.
        (PanelKind::Codex, CODEX_FIELD, CODEX_UNKNOWN, UNKNOWN_PROMPT),
        (PanelKind::Agy, AGY_FIELD, AGY_UNKNOWN, UNKNOWN_PROMPT),
        (PanelKind::Claude, CLAUDE_FIELD, CLAUDE_CUT_MENU, CHOOSE),
        // The text was for the question, and the permission opened after it.
        (PanelKind::Codex, CODEX_FORM, CODEX_COMMAND, PERMISSION),
        (PanelKind::Claude, CLAUDE_QUESTION, CLAUDE_CUT_MENU, CHOOSE),
        // The permission was open before the text.
        (PanelKind::Codex, CODEX_COMMAND, CODEX_COMMAND, PERMISSION),
    ] {
        let mut home = late_enter(kind, before, prompt);
        assert_eq!(home.send(b"\r"), refused(reason), "{kind:?}: {prompt}");
        assert_eq!(home.writes(), PASTE, "no byte of the Enter goes out");
        assert!(home.held.active_pastes.is_empty(), "a model change waits for no Enter");
    }
}

#[test]
fn sync_late_enter_of_marked_text_never_answers_a_question_that_opened_after_it() {
    for (kind, before, question) in [
        (PanelKind::Claude, CLAUDE_FIELD, CLAUDE_QUESTION),
        (PanelKind::Claude, CLAUDE_FIELD, CLAUDE_MULTI),
        (PanelKind::Claude, CLAUDE_FIELD, CLAUDE_REVIEW),
        (PanelKind::Codex, CODEX_FIELD, CODEX_FORM),
        (PanelKind::Agy, AGY_FIELD, AGY_QUESTION),
        (PanelKind::Agy, AGY_FIELD, AGY_TEXT_FIELD),
        // The question of the text closed, and the next one opened.
        (PanelKind::Claude, CLAUDE_QUESTION, CLAUDE_NEXT_QUESTION),
        (PanelKind::Claude, CLAUDE_QUESTION, CLAUDE_REVIEW),
    ] {
        let mut home = late_enter(kind, before, question);
        assert_eq!(home.send(b"\r"), refused(CHOOSE), "{kind:?}: {question}");
        assert_eq!(home.writes(), PASTE);
    }
}

/// Claude Code says that a dialog waits below its detailed view.
#[test]
fn sync_late_enter_of_marked_text_stops_at_a_view_above_a_dialog() {
    let mut home = late_enter(PanelKind::Claude, CLAUDE_FIELD, CLAUDE_TRANSCRIPT_VIEW);
    assert_eq!(home.send(b"\r"), refused(PROMPT_OUT_OF_VIEW));
    assert_eq!(home.writes(), PASTE);
}

#[test]
fn sync_late_enter_of_marked_text_passes_where_it_answers_no_new_prompt() {
    let no_dialog = CLAUDE_TRANSCRIPT_VIEW.replace("dialog waiting · ", "");
    let overlay = CLAUDE_OVERLAY.replace("\\x20", " ");
    let overlay = &overlay[overlay.rfind("/status").expect("the fixture opens /status")..];
    for (kind, before, after) in [
        // No prompt is open.
        (PanelKind::Claude, CLAUDE_FIELD, CLAUDE_FIELD),
        (PanelKind::Codex, CODEX_FIELD, CODEX_FIELD),
        (PanelKind::Codex, CODEX_FIELD, IDLE),
        (PanelKind::Agy, AGY_FIELD, AGY_FIELD),
        // The question was open when the text came, so the text can be its answer.
        (PanelKind::Codex, CODEX_FORM, CODEX_FORM),
        (PanelKind::Codex, CODEX_OWN_ROW, CODEX_OTHER_TEXT),
        (PanelKind::Claude, CLAUDE_MULTI_ROW, CLAUDE_MULTI_FILLED),
        (PanelKind::Claude, CLAUDE_OWN_ANSWER, CLAUDE_OWN_ANSWER),
        (PanelKind::Claude, CLAUDE_REVIEW, CLAUDE_REVIEW),
        (PanelKind::Agy, AGY_QUESTION, AGY_TEXT_FIELD),
        (PanelKind::Agy, AGY_TEXT_FIELD, AGY_TEXT_FIELD),
        // The question closed.
        (PanelKind::Codex, CODEX_FORM, CODEX_FIELD),
        // A sign-in code goes into an overlay.
        (PanelKind::Claude, overlay, overlay),
        // The home cannot read what a full-screen program shows.
        (PanelKind::Codex, CODEX_FIELD, CODEX_TRANSCRIPT_VIEW),
        (PanelKind::Claude, CLAUDE_FIELD, &no_dialog),
        // A panel without an agent.
        (PanelKind::Shell, IDLE, CODEX_COMMAND),
    ] {
        let mut home = late_enter(kind, before, after);
        assert_eq!(home.send(b"\r"), Ok(()), "{kind:?}: {after}");
        assert_eq!(home.writes(), [PASTE, b"\r"].concat());
    }
}

/// The number of the own-answer row can be in the same input as the paste.
#[test]
fn sync_late_enter_of_a_marked_own_answer_stays_with_its_question() {
    for (after, enter) in [(CODEX_OTHER_TEXT, Ok(())), (CODEX_COMMAND, refused(PERMISSION))] {
        let mut home = Home::new(PanelKind::Codex, CODEX_FORM);
        assert_eq!(home.input(&raw(KEY_AND_PASTE, true)), Ok(()));
        home.show(&screen(after));
        home.wait(LATE);
        assert_eq!(home.send(b"\r"), enter);
    }
}

/// A person pressed this key at the terminal.
#[test]
fn sync_marked_enter_behind_marked_text_answers_the_prompt() {
    for (kind, before, prompt) in [
        (PanelKind::Claude, CLAUDE_FIELD, CLAUDE_COMMAND),
        (PanelKind::Codex, CODEX_FIELD, CODEX_COMMAND),
        (PanelKind::Codex, CODEX_FIELD, CODEX_FORM),
        (PanelKind::Agy, AGY_FIELD, AGY_COMMAND),
        (PanelKind::Claude, CLAUDE_FIELD, CLAUDE_TRANSCRIPT_VIEW),
    ] {
        let mut home = late_enter(kind, before, prompt);
        assert_eq!(home.input(&raw(b"\r", true)), Ok(()), "{kind:?}: {prompt}");
        assert_eq!(home.writes(), [PASTE, b"\r"].concat());
    }
}

#[test]
fn sync_second_enter_behind_a_refused_one_is_a_key() {
    let mut home = late_enter(PanelKind::Codex, CODEX_FIELD, CODEX_COMMAND);
    assert_eq!(home.send(b"\r"), refused(PERMISSION));
    assert_eq!(home.send(b"\r"), Ok(()));
    assert_eq!(home.writes(), [PASTE, b"\r"].concat());
}

#[test]
fn sync_late_enter_of_marked_text_in_more_than_one_input() {
    let parts: [&[&[u8]]; 3] = [
        &[b"\x1b[200~Fig and ", b"plum", b" now\x1b[201~"],
        &[b"\x1b[200~Fig\x1b[20", b"1~"],
        &[b"4\x1b[200~Fig", b"\x1b[201~"],
    ];
    for parts in parts {
        let mut home = Home::new(PanelKind::Codex, CODEX_FIELD);
        for part in parts {
            assert_eq!(home.input(&raw(part, true)), Ok(()));
            home.wait(LATE);
        }
        home.show(&screen(CODEX_COMMAND));
        assert_eq!(home.send(b"\r"), refused(PERMISSION), "{parts:?}");
        assert_eq!(home.writes(), parts.concat());
    }
    // The question opened between two parts, so the text is not its answer.
    let mut home = Home::new(PanelKind::Codex, CODEX_FIELD);
    assert_eq!(home.input(&raw(b"\x1b[200~Fig ", true)), Ok(()));
    home.show(CODEX_FORM);
    assert_eq!(home.input(&raw(b"and plum\x1b[201~", true)), Ok(()));
    assert_eq!(home.send(b"\r"), refused(CHOOSE));
}

/// Without the end of the paste, or with keys behind it, the Enter is not the Enter of this text.
#[test]
fn sync_enter_behind_no_complete_marked_paste_is_a_key() {
    for bytes in [
        b"\x1b[200~Fig".as_slice(),
        b"\x1b[200~Fig\x1b[201~\x1b[A",
        b"\x1b[200~Fig\x1b[201~\r",
        b"Fig",
        b"\x1b[B",
    ] {
        let mut home = Home::new(PanelKind::Codex, CODEX_FIELD);
        assert_eq!(home.input(&raw(bytes, true)), Ok(()));
        home.show(&screen(CODEX_COMMAND));
        assert_eq!(home.send(b"\r"), Ok(()), "{bytes:?}");
    }
}

#[test]
fn sync_enter_of_marked_text_is_checked_for_sixty_seconds() {
    for (delay, enter) in [
        (Duration::from_millis(59_900), refused(PERMISSION)),
        (Duration::from_secs(60), Ok(())),
    ] {
        let mut home = Home::new(PanelKind::Codex, CODEX_FIELD);
        assert_eq!(home.input(&raw(PASTE, true)), Ok(()));
        home.show(&screen(CODEX_COMMAND));
        home.wait(delay);
        assert_eq!(home.send(b"\r"), enter, "{delay:?}");
    }
}

/// The person did something else in this panel after the text, so the Enter is a new key.
#[test]
fn sync_other_input_of_the_device_ends_the_pair_of_marked_text_and_enter() {
    let open_questions = ClientInput {
        payload: Some(ClientInputPayload::OpenWaitingQuestions(OpenWaitingQuestions {
            count: 1,
        })),
        ..raw(b"", false)
    };
    let decision = ClientInput {
        payload: Some(ClientInputPayload::PromptAction(PromptAction {
            prompt_id: "closed".into(),
            decision: PromptDecision::Reject as i32,
            reply_text: String::new(),
        })),
        ..raw(b"", false)
    };
    let submit = ClientInput {
        submit: true,
        ..raw(PASTE, false)
    };
    for (other, ends) in [
        (raw(b"\x1b[A", true), true),
        (raw(b"\x1b[A", false), true),
        (raw(b"2", false), true),
        (submit, true),
        (open_questions, true),
        // The home does not take a decision for a prompt that is not open.
        (decision, false),
    ] {
        let mut home = late_enter(PanelKind::Codex, CODEX_FIELD, CODEX_COMMAND);
        let now = home.now;
        let _ = evaluate_panel_input(&other, Some(&home.panel), 1_000, &mut home.held, false, now);
        // One character of the same device has its own rule for the next Enter.
        home.held.messages.close("p1", "away-1");
        let expected = if ends { Ok(()) } else { refused(PERMISSION) };
        assert_eq!(home.send(b"\r"), expected, "{:?}", other.payload);
    }
}

#[test]
fn sync_two_devices_on_one_panel_keep_their_own_marked_text() {
    let mut home = Home::new(PanelKind::Codex, CODEX_FIELD);
    assert_eq!(home.input(&raw(PASTE, true)), Ok(()));
    home.show(&screen(CODEX_COMMAND));
    // The Enter of another device is a key of that device.
    assert_eq!(home.input(&from_device("away-2", raw(b"\r", false))), Ok(()));
    // Its keys do not turn the late Enter of the first device into an answer.
    assert_eq!(home.input(&from_device("away-2", raw(b"\x1b[A", true))), Ok(()));
    assert_eq!(home.send(b"\r"), refused(PERMISSION));
    assert_eq!(home.writes(), [PASTE, b"\r\x1b[A"].concat());

    let mut home = Home::new(PanelKind::Codex, CODEX_FIELD);
    assert_eq!(home.input(&raw(PASTE, true)), Ok(()));
    assert_eq!(home.input(&from_device("away-2", raw(PASTE, true))), Ok(()));
    home.show(&screen(CODEX_COMMAND));
    for device in ["away-1", "away-2"] {
        assert_eq!(
            home.input(&from_device(device, raw(b"\r", false))),
            refused(PERMISSION),
            "{device}"
        );
    }
    assert_eq!(home.writes(), [PASTE, PASTE].concat());
}

/// The state of an ordinary message stays apart from the state of a marked one.
#[test]
fn sync_ordinary_message_keeps_its_own_check_behind_marked_text() {
    let mut home = Home::new(PanelKind::Codex, &CODEX_FIELD.replace("DRAFT", ""));
    assert_eq!(home.input(&raw(PASTE, true)), Ok(()));
    assert_eq!(home.send(PASTE), Ok(()));
    home.show(&screen(CODEX_COMMAND));
    assert_eq!(home.send(b"\r"), refused(PERMISSION));
    assert_eq!(home.writes(), [PASTE, PASTE].concat());
}
