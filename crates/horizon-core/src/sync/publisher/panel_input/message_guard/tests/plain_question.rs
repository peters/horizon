//! Plain-text question replies against the live screens of Claude Code and Codex (SYNC-239).
use horizon_sync_protocol::QuestionReply;

use super::permission::{CLAUDE_TRANSCRIPT_VIEW, CODEX_TRANSCRIPT_VIEW};
use super::submit::{
    CODEX_COMMAND, LONG_AFTER, NO_PROOF_SCREEN, NO_PROOF_TEXT, NOT_SHOWN, SETTLE_TIME, SOMEBODY_TYPED, delivered,
    ended, not_submitted, paste, paste_and_enter, recorded,
};
use super::transcript_view::{CODEX_KEYS, claude_view_with_box, codex_view_on_ordinary_screen};
use super::*;
use crate::SYNC_PROMPT_LABEL_PERMISSION;
use crate::agent_work::sync_why::plain_question_id;
use crate::sync::publisher::panel_input::text_submit::{SubmitPurpose, type_submitted_at_count};

const SLUG: &str = "harbor";
const QUESTION: &str = "Should I merge #218?";
const QUESTION_STALE: &str = "the agent went on or asks something else; nothing was typed";
const AGENTS: [PanelKind; 2] = [PanelKind::Claude, PanelKind::Codex];

fn body(question: &str) -> String {
    format!("{question}\n\n[lane {SLUG}] needs_you | waits: your yes")
}

fn screen(kind: PanelKind, text: &str, draft: &str) -> String {
    match kind {
        PanelKind::Claude => format!(
            "\x1b[2m⏺ \x1b[0m{text}\n\n\
             ────────────────────────────────────────\n\
             ❯ {draft}\n\
             ────────────────────────────────────────\n\
               ? for shortcuts\n"
        ),
        PanelKind::Codex => format!("\x1b[2m• \x1b[0m{text}\n\n› {draft}\n\n  gpt-5.5 low · /work\n"),
        other => panic!("unexpected agent kind {other:?}"),
    }
}

fn working(kind: PanelKind) -> String {
    let text = body(QUESTION);
    match kind {
        PanelKind::Claude => format!(
            "\x1b[2m⏺ \x1b[0m{text}\n\n\
             ✻ Working… (8s · ↓ 5 tokens)\n\n\
             ────────────────────────────────────────\n\
             ❯\u{a0}\n\
             ────────────────────────────────────────\n\
               ⏸ manual mode on · esc to interrupt\n"
        ),
        PanelKind::Codex => format!(
            "\x1b[2m• \x1b[0m{text}\n\n\
             • Working (8s • esc to interrupt)\n\n\n\
             › \x1b[2mAsk Codex to do anything\x1b[0m\n\n  gpt-5.5 low · /work\n"
        ),
        other => panic!("unexpected agent kind {other:?}"),
    }
}

fn person_after(kind: PanelKind) -> String {
    let text = body(QUESTION);
    match kind {
        PanelKind::Claude => format!(
            "\x1b[2m⏺ \x1b[0m{text}\n\n\
             ❯ Hold on until tomorrow\n\n\
             ────────────────────────────────────────\n\
             ❯ \n\
             ────────────────────────────────────────\n\
               ? for shortcuts\n"
        ),
        PanelKind::Codex => format!(
            "\x1b[2m• \x1b[0m{text}\n\n\
             › Hold on until tomorrow\n\n\
             › \n\n  gpt-5.5 low · /work\n"
        ),
        other => panic!("unexpected agent kind {other:?}"),
    }
}

fn question_reply(question_id: &str, text: &str) -> ClientInput {
    ClientInput {
        device_id: "away-1".into(),
        input_seq: 7,
        target_node_id: "home".into(),
        target_panel_id: "p1".into(),
        created_at_ms: 1_000,
        ttl_ms: 30_000,
        payload: Some(ClientInputPayload::QuestionReply(QuestionReply {
            question_id: question_id.into(),
            text: text.into(),
        })),
        ..ClientInput::default()
    }
}

#[test]
fn sync_plain_question_reply_types_text_and_enter_when_question_matches() {
    let id = plain_question_id(SLUG, QUESTION);
    let text = body(QUESTION);
    for kind in AGENTS {
        let mut home = Home::new(kind, &screen(kind, &text, ""));
        assert_eq!(home.submit(&question_reply(&id, "Yes, go ahead")), None, "{kind:?}");
        assert_eq!(home.writes(), paste("Yes, go ahead"), "{kind:?}");
        home.show(&screen(kind, &text, "Yes, go ahead"));
        assert_eq!(home.pass(SETTLE_TIME), [delivered()], "{kind:?}");
        assert_eq!(home.writes(), paste_and_enter("Yes, go ahead"), "{kind:?}");
        assert!(home.pass(LONG_AFTER).is_empty(), "{kind:?}");
    }
}

#[test]
fn sync_plain_question_reply_types_text_while_background_work_runs() {
    let id = plain_question_id(SLUG, QUESTION);
    // The rows of Claude Code after a turn whose own tasks still run.
    for row in [
        "\x1b[38;5;246m✻\x1b[39m \x1b[38;5;246mWaiting for \x1b[1m1\x1b[0m\x1b[38;5;246m background agent to finish\x1b[39m",
        "\x1b[38;5;246m✻\x1b[39m \x1b[38;5;246mCooked for 2s · done 6:10 AM · 1 shell still running\x1b[39m",
    ] {
        let text = format!("{}\n\n{row}", body(QUESTION));
        let mut home = Home::new(PanelKind::Claude, &screen(PanelKind::Claude, &text, ""));
        assert_eq!(home.submit(&question_reply(&id, "Yes")), None, "{row}");
        assert_eq!(home.writes(), paste("Yes"), "{row}");
        home.show(&screen(PanelKind::Claude, &text, "Yes"));
        assert_eq!(home.pass(SETTLE_TIME), [delivered()], "{row}");
        assert_eq!(home.writes(), paste_and_enter("Yes"), "{row}");
    }
}

#[test]
fn sync_plain_question_reply_trailing_list_word_adds_space_and_arrives() {
    let id = plain_question_id(SLUG, QUESTION);
    let text = body(QUESTION);
    for kind in AGENTS {
        let mut home = Home::new(kind, &screen(kind, &text, ""));
        assert_eq!(home.submit(&question_reply(&id, "Yes, merge #218")), None, "{kind:?}");
        assert_eq!(home.writes(), paste("Yes, merge #218 "), "{kind:?}");
        home.show(&screen(kind, &text, "Yes, merge #218 "));
        assert_eq!(home.pass(SETTLE_TIME), [delivered()], "{kind:?}");
        assert_eq!(home.writes(), paste_and_enter("Yes, merge #218 "), "{kind:?}");
    }
}

#[test]
fn sync_plain_question_reply_rejects_commands_and_unsupported_agents() {
    let id = plain_question_id(SLUG, QUESTION);
    let text = body(QUESTION);
    for kind in AGENTS {
        let mut home = Home::new(kind, &screen(kind, &text, ""));
        for cmd in ["/clear", "!ls", "#218", "&bg", "?", "line\\"] {
            assert_eq!(
                home.submit(&question_reply(&id, cmd)),
                Some(ended(InputOutcome::SubmitUnavailable, NO_PROOF_TEXT)),
                "{kind:?} {cmd:?}"
            );
        }
        assert!(home.writes().is_empty(), "{kind:?}");
    }
    let mut unsupported = Home::new(PanelKind::OpenCode, IDLE);
    let outcome = unsupported.submit(&question_reply(&id, "Yes")).map(|(o, _)| o);
    assert_eq!(outcome, Some(InputOutcome::SubmitUnsupported));
    assert!(unsupported.writes().is_empty());
}

#[test]
fn sync_plain_question_reply_returns_stale_when_screen_moved_on() {
    let id = plain_question_id(SLUG, QUESTION);
    let other = body("Should I close #219 instead?");
    for kind in AGENTS {
        let perm = if kind == PanelKind::Claude {
            recorded(CLAUDE_COMMAND)
        } else {
            recorded(CODEX_COMMAND)
        };
        for (name, view) in [
            ("another question", screen(kind, &other, "")),
            ("working agent", working(kind)),
            ("open permission prompt", perm),
            ("person message after question", person_after(kind)),
        ] {
            let mut home = Home::new(kind, &view);
            assert_eq!(
                home.submit(&question_reply(&id, "Yes")),
                Some(ended(InputOutcome::PromptStale, QUESTION_STALE)),
                "{kind:?} {name}"
            );
            assert!(home.writes().is_empty(), "{kind:?} {name}");
        }
        let mut home = Home::new(kind, &screen(kind, &body(QUESTION), ""));
        home.panel.active_prompt = Some(SyncActivePrompt {
            prompt_id: "prompt:p1:1".into(),
            label: SYNC_PROMPT_LABEL_PERMISSION.into(),
            approve_bytes: b"1".to_vec(),
            reject_bytes: b"\x1b".to_vec(),
        });
        assert_eq!(
            home.submit(&question_reply(&id, "Yes")),
            Some(ended(InputOutcome::PromptStale, QUESTION_STALE)),
            "{kind:?} hook"
        );
        assert!(home.writes().is_empty(), "{kind:?} hook");
    }
}

#[test]
fn sync_plain_question_reply_refuses_non_empty_input_field() {
    let id = plain_question_id(SLUG, QUESTION);
    let text = body(QUESTION);
    for kind in AGENTS {
        let mut home = Home::new(kind, &screen(kind, &text, "existing draft"));
        assert_eq!(
            home.submit(&question_reply(&id, "Yes")),
            Some(ended(InputOutcome::Refused, FIELD_NOT_EMPTY)),
            "{kind:?}"
        );
        assert!(home.writes().is_empty(), "{kind:?}");
    }
}

#[test]
fn sync_plain_question_reply_types_nothing_when_input_count_changes() {
    let id = plain_question_id(SLUG, QUESTION);
    let text = body(QUESTION);
    for kind in AGENTS {
        let mut home = Home::new(kind, &screen(kind, &text, ""));
        let stale_count = home.terminal.sync_handle().input_count();
        home.terminal.write_input(b"x");
        let input = question_reply(&id, "Yes");
        let purpose = SubmitPurpose::QuestionReply {
            question_id: &id,
            text: "Yes",
        };
        let eval = type_submitted_at_count(
            &input,
            purpose,
            Some(&home.panel),
            1_000,
            &mut home.held,
            home.now,
            stale_count,
        );
        assert_eq!(eval.outcome, InputOutcome::Refused, "{kind:?}");
        assert!(eval.delayed_submit.is_none() && home.writes().is_empty(), "{kind:?}");

        let mut home = Home::new(kind, &screen(kind, &text, ""));
        assert_eq!(home.submit(&question_reply(&id, "Yes")), None, "{kind:?}");
        home.show(&screen(kind, &text, "Yes"));
        home.terminal.write_input(b"y");
        assert_eq!(home.pass(SETTLE_TIME), [not_submitted(SOMEBODY_TYPED)], "{kind:?}");
        assert_eq!(home.writes(), paste("Yes"), "{kind:?}");
    }
}

/// The detailed transcript view shows the question, but it covers the input field (SYNC-220).
#[test]
fn sync_plain_question_reply_is_not_typed_into_the_detailed_view() {
    let id = plain_question_id(SLUG, QUESTION);
    let text = body(QUESTION);
    let claude = |label: &str| {
        CLAUDE_TRANSCRIPT_VIEW
            .replace("Bash(make tide)\n  ⎿  Waiting…", &text)
            .replace("dialog waiting · ", label)
    };
    for (kind, view) in [
        (PanelKind::Claude, claude("")),
        (PanelKind::Claude, claude("working · ")),
        (PanelKind::Claude, claude("dialog waiting · ")),
        (PanelKind::Claude, claude_view_with_box("").replace("All done.", &text)),
        (
            PanelKind::Claude,
            claude_view_with_box("Yes").replace("All done.", &text),
        ),
        (
            PanelKind::Codex,
            CODEX_TRANSCRIPT_VIEW.replace("Running make tide", &text),
        ),
        (
            PanelKind::Codex,
            codex_view_on_ordinary_screen((60, 200), CODEX_KEYS).replace("Running make tide", &text),
        ),
    ] {
        assert!(view.contains(&text));
        // The rows above a message box in the view still show the question.
        let result = if view.contains('❯') {
            ended(InputOutcome::SubmitUnavailable, NO_PROOF_SCREEN)
        } else {
            ended(InputOutcome::PromptStale, QUESTION_STALE)
        };
        let mut home = Home::new(kind, &view);
        assert_eq!(home.submit(&question_reply(&id, "Yes")), Some(result), "{view}");
        assert!(home.writes().is_empty(), "{view}");

        // The view opens between the text and its Enter.
        let mut home = Home::new(kind, &screen(kind, &text, ""));
        assert_eq!(home.submit(&question_reply(&id, "Yes")), None, "{view}");
        home.show(&view);
        assert_eq!(home.pass(LONG_AFTER), [not_submitted(NOT_SHOWN)], "{view}");
        assert_eq!(home.writes(), paste("Yes"), "{view}");
    }
}
