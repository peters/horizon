//! End-to-end replay tests driving the real conversation reader, state
//! derivation, composer write planner, and checked multi-step write state
//! machine against the recorded terminal fixtures for Claude question cards
//! and all seven agent kinds.

use std::fs;
use std::time::{Duration, Instant};

use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{
    AgentKind, AssetRef, ComposerAction, ComposerAttachment, ComposerDraft, ComposerError, ComposerKey,
    ConversationDocument, DelayedWrite, ForwardedKey, KeyInput, PROMPT_SUBMIT_ENTER_DELAY, PermissionPromptForm,
    PermissionPromptKind, QuestionCardForm, QuestionFocus, TerminalWritePlan, document, resolve_key_action,
};

use super::conversation_fixtures_root;
use crate::panel::PanelId;
use crate::panel::conversation::composer::{
    CheckedWriteSequence, ComposerWriteOutcome, DelayedTerminalWrites, PanelAgentState, StepAdvanceOutcome,
    active_permission, derive_agent_state, follow_up_steps, plan_composer_action, plan_composer_action_with_prompt,
};

pub(super) fn read_fixture_text(name: &str) -> String {
    let path = conversation_fixtures_root().join("terminal").join(name);
    let raw = fs::read_to_string(&path).unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
    raw.replace("\\x1b", "\x1b").replace("\\x20", " ")
}

pub(super) fn parse_screen(kind: AgentKind, screen: &str) -> ConversationDocument {
    let lines: Vec<&str> = screen.split('\n').collect();
    let input = TerminalLines::from_raw_lines(0, &lines);
    document::build(kind, &input, None)
}

pub(super) fn state_from_screen(kind: AgentKind, screen: &str) -> PanelAgentState {
    let doc = parse_screen(kind, screen);
    derive_agent_state(Some(&doc), crate::AgentProcessLife::Alive, false)
}

/// Build the transitional Claude question-card screen produced after the user
/// presses the `"Type something"` digit and pastes `typed` into that row.
///
/// No raw recording of the mid-edit `"Type something"` state exists in
/// `crates/horizon-conversation/tests/fixtures/terminal/`; this constructs the
/// transitional screen from the exact row format of the recorded card, moving
/// the `❯` cursor to the free-text row and replacing only the `"Type something."`
/// / `"Type something"` placeholder text.
fn card_with_typed_free_text(recorded_card: &str, typed: &str) -> String {
    let mut replaced_placeholder = false;
    let lines: Vec<String> = recorded_card
        .split('\n')
        .map(|line| {
            if let Some(after_cursor) = line.strip_prefix("❯ ") {
                format!("  {after_cursor}")
            } else if line.contains("Type something.") {
                replaced_placeholder = true;
                let without_lead = line.strip_prefix("  ").unwrap_or(line);
                format!("❯ {}", without_lead.replacen("Type something.", typed, 1))
            } else if line.contains("Type something") {
                replaced_placeholder = true;
                let without_lead = line.strip_prefix("  ").unwrap_or(line);
                format!("❯ {}", without_lead.replacen("Type something", typed, 1))
            } else {
                line.to_owned()
            }
        })
        .collect();
    assert!(
        replaced_placeholder,
        "recorded card did not contain a Type something row:\n{recorded_card}"
    );
    lines.join("\n")
}

/// Move the cursor of a recorded multi-select card to its Submit row.
fn card_with_cursor_on_submit(card: &str) -> String {
    let without_cursor = card.replace("\n❯ ", "\n  ");
    assert!(without_cursor.contains("\n     Submit"), "no Submit row:\n{card}");
    without_cursor.replacen("\n     Submit", "\n❯    Submit", 1)
}

fn question_focus(state: PanelAgentState) -> Option<QuestionFocus> {
    match state {
        PanelAgentState::QuestionOpen(form) => Some(form.focus()),
        _ => None,
    }
}

/// Toggle the first unchecked checkbox option in a recorded multi-select card.
fn multi_select_after_toggle(recorded_card: &str) -> String {
    let mut toggled = false;
    let lines: Vec<String> = recorded_card
        .split('\n')
        .map(|line| {
            if !toggled && line.contains("[ ] ") && !line.contains("Type something") {
                toggled = true;
                line.replacen("[ ] ", "[✔] ", 1)
            } else {
                line.to_owned()
            }
        })
        .collect();
    assert!(toggled, "multi-select card had no unchecked option to toggle");
    lines.join("\n")
}

pub(super) fn sample_draft(text: &str, with_attachment: bool) -> ComposerDraft {
    let mut draft = ComposerDraft::new();
    draft.set_text(text).expect("valid draft text");
    if with_attachment {
        draft
            .push_attachment(ComposerAttachment {
                asset: AssetRef::new("/home/demo/report.png"),
                name: "report.png".to_owned(),
                byte_size: 4096,
                is_image: true,
                upload_percent: None,
            })
            .expect("valid attachment");
    }
    draft
}

/// Replay a full submit (initial write + delayed Enter against `post_paste_state`),
/// returning `(written_bytes_in_order, remaining_draft, visible_error)`.
pub(super) fn replay_submit(
    kind: AgentKind,
    initial_state: PanelAgentState,
    post_paste_state: PanelAgentState,
    draft: ComposerDraft,
    bracketed_paste: bool,
) -> (Vec<Vec<u8>>, ComposerDraft, Option<ComposerError>) {
    replay_submit_steps(kind, initial_state, &[post_paste_state], draft, bracketed_paste)
}

/// [`replay_submit`] with one terminal state for each delayed write.
fn replay_submit_steps(
    kind: AgentKind,
    initial_state: PanelAgentState,
    step_states: &[PanelAgentState],
    mut draft: ComposerDraft,
    bracketed_paste: bool,
) -> (Vec<Vec<u8>>, ComposerDraft, Option<ComposerError>) {
    let snapshot = draft.clone();
    let action = draft.try_take_submit_action().expect("valid submit draft");
    let mut written = Vec::new();
    let mut queue = DelayedTerminalWrites::new();
    let panel_id = PanelId(1);
    let t0 = Instant::now();

    match plan_composer_action(&action, kind, initial_state, bracketed_paste) {
        ComposerWriteOutcome::Write(plan) => {
            written.push(plan.initial);
            if let Some(follow_up) = plan.follow_up {
                let steps = follow_up_steps(&action, kind, initial_state, follow_up);
                queue.schedule_steps(panel_id, t0, steps, Some(snapshot));
            }
        }
        ComposerWriteOutcome::Refused(err) => {
            if draft.is_empty() {
                draft = snapshot;
            }
            return (written, draft, Some(err));
        }
        ComposerWriteOutcome::NoWrite => return (written, draft, None),
    }

    assert!(
        queue
            .advance_due(t0 + Duration::from_millis(100), |_| step_states.first().copied())
            .is_empty()
    );

    let mut visible_error = None;
    let mut due = t0;
    for step_state in step_states {
        due += PROMPT_SUBMIT_ENTER_DELAY;
        for (_, outcome) in queue.advance_due(due, |_| Some(*step_state)) {
            match outcome {
                StepAdvanceOutcome::Write { bytes, .. } => written.push(bytes),
                StepAdvanceOutcome::Aborted { reason, restore_draft } => {
                    if let Some(restored) = restore_draft
                        && draft.is_empty()
                    {
                        draft = restored;
                    }
                    visible_error = Some(reason);
                }
            }
        }
    }
    assert!(queue.is_empty());
    (written, draft, visible_error)
}

#[test]
fn claude_question_card_fixtures_replay_free_text_through_real_reader() {
    let free_text_fixtures = [
        ("q1-single-two-options.txt", b'3', false),
        ("q2-single-four-options.txt", b'5', false),
        ("q3-multi-select.txt", b'5', true),
        ("q4-two-questions.txt", b'3', false),
        ("q6-multi-long-question.txt", b'5', true),
        ("q8-answered-tab.txt", b'3', true),
        ("q9-border-under-footer.txt", b'5', true),
        ("q10-first-shore.txt", b'3', false),
        ("q11-last-color.txt", b'3', false),
        ("q13-last-colors.txt", b'3', true),
        ("q16-only-shapes.txt", b'3', true),
    ];

    for (fixture, expected_digit, is_multi) in free_text_fixtures {
        let initial_screen = read_fixture_text(fixture);
        let initial_state = state_from_screen(AgentKind::Claude, &initial_screen);
        match initial_state {
            PanelAgentState::QuestionOpen(QuestionCardForm::SingleSelect { free_text_option, .. }) => {
                assert!(!is_multi, "{fixture} should be single-select");
                assert_eq!(free_text_option, Some(usize::from(expected_digit - b'0')), "{fixture}");
            }
            PanelAgentState::QuestionOpen(QuestionCardForm::MultiSelect { free_text_option, .. }) => {
                assert!(is_multi, "{fixture} should be multi-select");
                assert_eq!(free_text_option, Some(usize::from(expected_digit - b'0')), "{fixture}");
            }
            other => panic!("{fixture}: expected parsed question card, got {other:?}"),
        }

        // Feed the transitional screen where "Custom store" replaced "Type something."
        let transitional_screen = card_with_typed_free_text(&initial_screen, "Custom store");
        let transitional_state = state_from_screen(AgentKind::Claude, &transitional_screen);
        // Enter on the typed answer of a multi-select only ticks it, so its
        // Enter goes out on the Submit row.
        let (enter_state, later_writes) = if is_multi {
            assert_eq!(
                question_focus(transitional_state),
                Some(QuestionFocus::OwnAnswer),
                "{fixture}"
            );
            let submit_row = card_with_cursor_on_submit(&transitional_screen);
            let submit_state = state_from_screen(AgentKind::Claude, &submit_row);
            assert_eq!(question_focus(submit_state), Some(QuestionFocus::Submit), "{fixture}");
            (submit_state, vec![b"\t".to_vec(), b"\r".to_vec()])
        } else {
            assert_eq!(
                transitional_state,
                PanelAgentState::QuestionOpen(QuestionCardForm::Fallback),
                "{fixture}: transitional edited row must parse as QuestionOpen(Fallback)"
            );
            (transitional_state, vec![b"\r".to_vec()])
        };

        let (written, draft, err) = replay_submit_steps(
            AgentKind::Claude,
            initial_state,
            &[transitional_state, enter_state],
            sample_draft("Custom store", false),
            true,
        );
        let mut expected = vec![vec![expected_digit]];
        expected[0].extend_from_slice(b"\x1b[200~Custom store\x1b[201~");
        expected.extend(later_writes);
        assert_eq!(written, expected, "{fixture}");
        assert!(draft.is_empty(), "{fixture}: draft must clear after Enter completes");
        assert_eq!(err, None, "{fixture}: no error after completed free-text submit");
    }
}

fn assert_multi_select_checked_sequence() {
    let q3_screen = read_fixture_text("q3-multi-select.txt");
    let q3_state = state_from_screen(AgentKind::Claude, &q3_screen);
    let q3_toggled_state = state_from_screen(AgentKind::Claude, &multi_select_after_toggle(&q3_screen));
    let submit = ComposerAction::SubmitQuestion;
    let ComposerWriteOutcome::Write(plan) = plan_composer_action(&submit, AgentKind::Claude, q3_state, true) else {
        panic!("expected a submit plan for q3");
    };
    assert_eq!(plan.initial, b"\t", "Enter on an option would tick it");
    let enter = plan.follow_up.expect("Enter on the Submit row");
    let steps = follow_up_steps(&submit, AgentKind::Claude, q3_state, enter);
    let mut seq = CheckedWriteSequence::from_steps(steps, None);
    assert_eq!(
        seq.advance(q3_toggled_state),
        Some(StepAdvanceOutcome::Aborted {
            reason: ComposerError::SubmitStateChanged,
            restore_draft: None,
        }),
        "no Enter while the cursor is on an option"
    );
    assert_eq!(
        plan_composer_action(&ComposerAction::SkipQuestion, AgentKind::Claude, q3_state, true),
        ComposerWriteOutcome::Write(horizon_conversation::TerminalWritePlan {
            initial: b"\x1b".to_vec(),
            follow_up: None,
        })
    );
}

#[test]
fn claude_question_card_fixtures_replay_click_key_multiselect_skip_escape_and_refusals() {
    // Single-select (q4-two-questions.txt): option click, option key, Escape.
    let q4_state = state_from_screen(AgentKind::Claude, &read_fixture_text("q4-two-questions.txt"));
    assert_eq!(
        plan_composer_action(
            &ComposerAction::AnswerQuestion { option: 0 },
            AgentKind::Claude,
            q4_state,
            true
        ),
        ComposerWriteOutcome::Write(horizon_conversation::TerminalWritePlan {
            initial: b"1".to_vec(),
            follow_up: None,
        })
    );
    assert_eq!(
        plan_composer_action(
            &ComposerAction::AnswerQuestion { option: 1 },
            AgentKind::Claude,
            q4_state,
            true
        ),
        ComposerWriteOutcome::Write(horizon_conversation::TerminalWritePlan {
            initial: b"2".to_vec(),
            follow_up: None,
        })
    );
    assert_eq!(
        plan_composer_action(
            &ComposerAction::ForwardKey(ForwardedKey::Esc),
            AgentKind::Claude,
            q4_state,
            true
        ),
        ComposerWriteOutcome::Write(horizon_conversation::TerminalWritePlan {
            initial: b"\x1b".to_vec(),
            follow_up: None,
        })
    );

    // Multi-select single-tab (q3-multi-select.txt): Submit goes to the Submit row and holds its Enter there, plus Skip (\x1b).
    assert_multi_select_checked_sequence();

    // Multi-select multi-tab (q8-answered-tab.txt): Skip sends Tab (\t).
    let q8_state = state_from_screen(AgentKind::Claude, &read_fixture_text("q8-answered-tab.txt"));
    assert_eq!(
        plan_composer_action(&ComposerAction::SkipQuestion, AgentKind::Claude, q8_state, true),
        ComposerWriteOutcome::Write(horizon_conversation::TerminalWritePlan {
            initial: b"\t".to_vec(),
            follow_up: None,
        })
    );

    // Review (q7-review.txt, q12-review-color.txt) and Fallback (q5-cut-in-middle.txt):
    // free-text submit is refused immediately, zero bytes written, draft intact.
    for refusal_fixture in ["q7-review.txt", "q12-review-color.txt", "q5-cut-in-middle.txt"] {
        let state = state_from_screen(AgentKind::Claude, &read_fixture_text(refusal_fixture));
        let original = sample_draft("no, use DuckDB", true);
        let (written, draft, err) = replay_submit(AgentKind::Claude, state, state, original.clone(), true);
        assert!(written.is_empty(), "{refusal_fixture}: must not write bytes");
        assert_eq!(
            draft, original,
            "{refusal_fixture}: draft and attachment must be preserved"
        );
        assert_eq!(err, Some(ComposerError::QuestionRequiresChoice), "{refusal_fixture}");
    }
}

#[test]
fn claude_question_card_negative_state_change_drops_enter_and_restores_draft() {
    let q4_state = state_from_screen(AgentKind::Claude, &read_fixture_text("q4-two-questions.txt"));
    let review_state = state_from_screen(AgentKind::Claude, &read_fixture_text("q7-review.txt"));
    let other_card_state = state_from_screen(AgentKind::Claude, &read_fixture_text("q2-single-four-options.txt"));
    let idle_state = state_from_screen(AgentKind::Claude, &read_fixture_text("c20-claude-layout.txt"));
    let working_state = state_from_screen(AgentKind::Claude, &read_fixture_text("c21-claude-wrapped-table.txt"));

    let negative_cases = [
        (
            "dismissed to WaitingForInput",
            idle_state,
            ComposerError::SubmitStateChanged,
        ),
        ("started Working", working_state, ComposerError::AgentBusy),
        (
            "switched to Review card",
            review_state,
            ComposerError::SubmitStateChanged,
        ),
        (
            "switched to different question card",
            other_card_state,
            ComposerError::SubmitStateChanged,
        ),
        ("agent Exited", PanelAgentState::Exited, ComposerError::AgentExited),
        (
            "entered AlternateScreen",
            PanelAgentState::AlternateScreen,
            ComposerError::AlternateScreenActive,
        ),
    ];

    for (label, changed_state, expected_err) in negative_cases {
        let original = sample_draft("Custom store", true);
        let (written, draft, err) = replay_submit(AgentKind::Claude, q4_state, changed_state, original.clone(), true);
        assert_eq!(
            written,
            vec![b"3\x1b[200~/home/demo/report.png Custom store\x1b[201~".to_vec()],
            "{label}: Enter must not be written when state changed"
        );
        assert_eq!(draft, original, "{label}: draft text and attachment must be restored");
        assert_eq!(
            err,
            Some(expected_err),
            "{label}: visible error must match state change"
        );
    }
}

#[test]
fn all_seven_agent_kinds_complete_plain_prompt_paste_then_enter_through_real_reader() {
    let codex_draft = read_fixture_text("c18-codex-draft.txt");
    let codex_empty = codex_draft.replace("› Unsent sample draft", "› ");
    let opencode_draft = read_fixture_text("c18-opencode.txt");
    let opencode_empty = opencode_draft.replace("Unsent sample draft", "                   ");
    let kilo_draft = read_fixture_text("c18-kilo.txt");
    let kilo_empty = kilo_draft.replace("Unsent sample draft", "                   ");

    let cases: [(AgentKind, &str, String, String); 7] = [
        (
            AgentKind::Claude,
            "Claude (c20-claude-layout -> c17-input-draft)",
            read_fixture_text("c20-claude-layout.txt"),
            read_fixture_text("c17-input-draft.txt"),
        ),
        (
            AgentKind::Codex,
            "Codex (empty input box -> c18-codex-draft)",
            codex_empty,
            codex_draft,
        ),
        (
            AgentKind::OpenCode,
            "OpenCode (empty input box -> c18-opencode)",
            opencode_empty,
            opencode_draft,
        ),
        (
            AgentKind::Agy,
            "Agy (c18-agy -> c18-agy-draft)",
            read_fixture_text("c18-agy.txt"),
            read_fixture_text("c18-agy-draft.txt"),
        ),
        (
            AgentKind::KiloCode,
            "KiloCode (empty input box -> c18-kilo)",
            kilo_empty,
            kilo_draft,
        ),
        (
            AgentKind::Pi,
            "Pi (c18-pi-dark -> c18-pi-draft)",
            read_fixture_text("c18-pi-dark.txt"),
            read_fixture_text("c18-pi-draft.txt"),
        ),
        (
            AgentKind::Grok,
            "Grok (c18-grok -> c18-grok-draft)",
            read_fixture_text("c18-grok.txt"),
            read_fixture_text("c18-grok-draft.txt"),
        ),
    ];

    for (kind, label, before_screen, after_paste_screen) in cases {
        let initial_state = state_from_screen(kind, &before_screen);
        assert_eq!(
            initial_state,
            PanelAgentState::WaitingForInput,
            "{label}: initial screen must be WaitingForInput"
        );
        assert!(
            initial_state.accepts_free_text(),
            "{label}: initial must accept free text"
        );

        let post_paste_state = state_from_screen(kind, &after_paste_screen);
        assert_eq!(
            post_paste_state,
            PanelAgentState::WaitingForInput,
            "{label}: post-paste draft screen must still be WaitingForInput"
        );
        assert!(
            post_paste_state.accepts_free_text(),
            "{label}: post-paste draft screen must still accept free text"
        );

        let (written, draft, err) = replay_submit(
            kind,
            initial_state,
            post_paste_state,
            sample_draft("Check the harbour tide table", false),
            true,
        );
        assert_eq!(
            written,
            vec![
                b"\x1b[200~Check the harbour tide table\x1b[201~".to_vec(),
                b"\r".to_vec(),
            ],
            "{label}: exact paste then Enter bytes must complete"
        );
        assert!(draft.is_empty(), "{label}: draft must clear after Enter completes");
        assert_eq!(err, None, "{label}: no error after completed submit");
    }
}

#[test]
fn plain_prompt_negative_state_change_drops_enter_and_restores_draft() {
    let idle = state_from_screen(AgentKind::Claude, &read_fixture_text("c20-claude-layout.txt"));
    let working = state_from_screen(AgentKind::Codex, &read_fixture_text("c18-codex.txt"));
    let question = state_from_screen(AgentKind::Claude, &read_fixture_text("q4-two-questions.txt"));
    assert_eq!(working, PanelAgentState::Working);

    // Claude Code takes a message while it works. OpenCode does not.
    let cases = [
        (
            "started Working",
            AgentKind::OpenCode,
            working,
            ComposerError::AgentBusy,
        ),
        (
            "question card appeared",
            AgentKind::Claude,
            question,
            ComposerError::SubmitStateChanged,
        ),
        (
            "agent Exited",
            AgentKind::Claude,
            PanelAgentState::Exited,
            ComposerError::AgentExited,
        ),
        (
            "entered AlternateScreen",
            AgentKind::Claude,
            PanelAgentState::AlternateScreen,
            ComposerError::AlternateScreenActive,
        ),
    ];

    for (label, kind, changed_state, expected_err) in cases {
        let original = sample_draft("Keep this prompt safe", true);
        let (written, draft, err) = replay_submit(kind, idle, changed_state, original.clone(), true);
        assert_eq!(
            written,
            vec![b"\x1b[200~/home/demo/report.png Keep this prompt safe\x1b[201~".to_vec()],
            "{label}: Enter must be dropped"
        );
        assert_eq!(
            draft, original,
            "{label}: full draft (text + attachment) must be restored"
        );
        assert_eq!(err, Some(expected_err), "{label}: visible reason must match");
    }
}

fn assert_empty_composer_control_keys_write_nothing_on_permission(
    kind: AgentKind,
    state: PanelAgentState,
    prompt: &horizon_conversation::PermissionPrompt,
) {
    let empty_draft = ComposerDraft::new();
    for key in [
        ComposerKey::Enter,
        ComposerKey::Up,
        ComposerKey::Down,
        ComposerKey::Left,
        ComposerKey::Right,
        ComposerKey::Tab,
        ComposerKey::Char(' '),
    ] {
        if let Some(action) = resolve_key_action(KeyInput::plain(key), &empty_draft, state.composer_agent_state()) {
            assert_eq!(
                plan_composer_action_with_prompt(&action, kind, state, Some(prompt), true),
                ComposerWriteOutcome::NoWrite,
                "empty-composer {key:?} must write nothing while a parsed permission prompt is open"
            );
        }
    }
    assert_eq!(
        plan_composer_action_with_prompt(
            &ComposerAction::ForwardKey(ForwardedKey::Esc),
            kind,
            state,
            Some(prompt),
            true,
        ),
        ComposerWriteOutcome::Write(TerminalWritePlan {
            initial: b"\x1b".to_vec(),
            follow_up: None,
        })
    );
}

#[test]
fn permission_prompt_replays_claude_and_codex_answers_and_refuses_typed_text() {
    let claude_cmd = "\
❯ Remove stale build_dir.
● I will remove build_dir now.
──────────────────────────────────────────────────────────
 Bash command

  rm -rf build_dir

 Do you want to proceed?
❯ 1. Yes
  2. Yes, and don't ask again for rm commands
  3. No

Esc to cancel · Tab to amend";
    let claude_doc = parse_screen(AgentKind::Claude, claude_cmd);
    let claude_state = derive_agent_state(Some(&claude_doc), crate::AgentProcessLife::Alive, false);
    assert_eq!(
        claude_state,
        PanelAgentState::PermissionOpen(PermissionPromptForm::Parsed {
            option_count: 3,
            has_default: true,
        })
    );
    assert!(!claude_state.accepts_free_text());
    let prompt = active_permission(Some(&claude_doc)).expect("active permission prompt");
    assert_eq!(prompt.kind, PermissionPromptKind::Command);

    // Click option 0 ("1. Yes") -> exact bytes b"1".
    let allow = plan_composer_action_with_prompt(
        &ComposerAction::AnswerPermission { option: 0 },
        AgentKind::Claude,
        claude_state,
        Some(prompt),
        true,
    );
    assert_eq!(
        allow,
        ComposerWriteOutcome::Write(TerminalWritePlan {
            initial: b"1".to_vec(),
            follow_up: None,
        })
    );

    // Press key '3' ("3. No") -> exact bytes b"3".
    let deny = plan_composer_action_with_prompt(
        &ComposerAction::AnswerQuestion { option: 2 },
        AgentKind::Claude,
        claude_state,
        Some(prompt),
        true,
    );
    assert_eq!(
        deny,
        ComposerWriteOutcome::Write(TerminalWritePlan {
            initial: b"3".to_vec(),
            follow_up: None,
        })
    );

    // Empty-composer Enter, arrows, Tab, and Space write nothing even when a default option is marked.
    assert_empty_composer_control_keys_write_nothing_on_permission(AgentKind::Claude, claude_state, prompt);

    // Typed text is refused and draft is kept intact.
    let original = sample_draft("do not send this into permission prompt", false);
    let (written, draft, err) = replay_submit(AgentKind::Claude, claude_state, claude_state, original.clone(), true);
    assert!(written.is_empty());
    assert_eq!(draft, original);
    assert_eq!(err, Some(ComposerError::PermissionRequiresChoice));

    // Codex command prompt replay.
    let codex_cmd = "\
› Run the web tests.
• I want to run the web tests before I continue.

  Would you like to run the following command?

  $ pnpm --filter web test -- --run

› 1. Yes, proceed
  2. Yes, and don't ask again for commands that start with `pnpm --filter web test`
  3. No, and tell Codex what to do differently

  Press enter to confirm or esc to cancel";
    let codex_doc = parse_screen(AgentKind::Codex, codex_cmd);
    let codex_state = derive_agent_state(Some(&codex_doc), crate::AgentProcessLife::Alive, false);
    let codex_prompt = active_permission(Some(&codex_doc)).expect("codex permission prompt");
    assert_eq!(codex_prompt.kind, PermissionPromptKind::Command);
    assert!(!codex_state.accepts_free_text());
    let codex_allow = plan_composer_action_with_prompt(
        &ComposerAction::AnswerPermission { option: 1 },
        AgentKind::Codex,
        codex_state,
        Some(codex_prompt),
        true,
    );
    assert_eq!(
        codex_allow,
        ComposerWriteOutcome::Write(TerminalWritePlan {
            initial: b"2".to_vec(),
            follow_up: None,
        })
    );

    // Delayed Enter from a plain prompt is dropped and draft restored if a
    // permission prompt opens before Enter fires.
    let idle = state_from_screen(AgentKind::Claude, &read_fixture_text("c20-claude-layout.txt"));
    let draft_before = sample_draft("next prompt", true);
    let (written_race, restored, race_err) =
        replay_submit(AgentKind::Claude, idle, claude_state, draft_before.clone(), true);
    assert_eq!(
        written_race,
        vec![b"\x1b[200~/home/demo/report.png next prompt\x1b[201~".to_vec()]
    );
    assert_eq!(restored, draft_before);
    assert_eq!(race_err, Some(ComposerError::SubmitStateChanged));
}

#[test]
fn unknown_prompt_never_accepts_free_text_or_enter() {
    let screen = "\
❯ Deploy release.
● Ready to deploy.
Proceed with deployment? [y/N]";
    let doc = parse_screen(AgentKind::Claude, screen);
    let state = derive_agent_state(Some(&doc), crate::AgentProcessLife::Alive, false);
    assert_eq!(state, PanelAgentState::PermissionOpen(PermissionPromptForm::Unknown));
    assert!(!state.accepts_free_text());
    assert_eq!(
        plan_composer_action(
            &ComposerAction::ForwardKey(ForwardedKey::Enter),
            AgentKind::Claude,
            state,
            true
        ),
        ComposerWriteOutcome::NoWrite
    );
    assert_eq!(
        plan_composer_action(
            &ComposerAction::AnswerPermission { option: 0 },
            AgentKind::Claude,
            state,
            true
        ),
        ComposerWriteOutcome::NoWrite
    );
    assert_eq!(
        plan_composer_action(
            &ComposerAction::Submit {
                text: "yes".to_owned(),
                attachments: Vec::new(),
            },
            AgentKind::Claude,
            state,
            true,
        ),
        ComposerWriteOutcome::Refused(ComposerError::UnknownPromptRequiresTerminal)
    );
}

#[test]
fn open_model_picker_and_picked_commands_replay_through_total_write_rule_per_kind() {
    let claude_perm = "\
\u{276f} Run rm -rf build_dir.

────────────────────────────────────────────────────
 Bash command

  rm -rf build_dir

 Do you want to proceed?
\u{276f} 1. Yes
  2. Yes, and don't ask again for rm commands
  3. No";
    let perm_doc = parse_screen(AgentKind::Claude, claude_perm);
    let perm_state = derive_agent_state(Some(&perm_doc), crate::AgentProcessLife::Alive, false);
    assert!(!perm_state.allows_slash_popup());

    for kind in [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Agy,
        AgentKind::OpenCode,
        AgentKind::KiloCode,
        AgentKind::Pi,
        AgentKind::Grok,
    ] {
        for (state, bp) in [
            (PanelAgentState::WaitingForInput, true),
            (PanelAgentState::WaitingForInput, false),
            (PanelAgentState::Working, true),
            (perm_state, true),
        ] {
            assert_eq!(
                plan_composer_action(&ComposerAction::OpenModelPicker, kind, state, bp),
                ComposerWriteOutcome::NoWrite,
                "OpenModelPicker({kind:?}, {state:?}, bp={bp}) must never write to the PTY"
            );
        }
    }

    // Picked slash command per kind with recorded commands replays exact bytes,
    // and drops delayed `\r` if a permission prompt opens before Enter fires.
    for (kind, cmd) in [
        (AgentKind::Claude, "/status"),
        (AgentKind::Codex, "/model"),
        (AgentKind::Agy, "/plan"),
        (AgentKind::OpenCode, "/connect"),
    ] {
        let (written, draft, err) = replay_submit(
            kind,
            PanelAgentState::WaitingForInput,
            PanelAgentState::WaitingForInput,
            sample_draft(cmd, false),
            true,
        );
        assert_eq!(err, None, "{kind:?} {cmd}");
        assert!(draft.is_empty());
        assert_eq!(
            written,
            vec![format!("\x1b[200~{cmd}\x1b[201~").into_bytes(), b"\r".to_vec()],
            "{kind:?} {cmd} exact bytes"
        );

        let (written_race, restored, race_err) = replay_submit(
            kind,
            PanelAgentState::WaitingForInput,
            perm_state,
            sample_draft(cmd, false),
            true,
        );
        assert_eq!(
            written_race,
            vec![format!("\x1b[200~{cmd}\x1b[201~").into_bytes()],
            "{kind:?} {cmd} must drop delayed Enter when permission prompt opens"
        );
        assert_eq!(restored.text, cmd);
        assert_eq!(race_err, Some(ComposerError::SubmitStateChanged));
    }
}

#[test]
fn real_claude_ask_question_and_overlays_replay_safely_through_total_write_rule() {
    let q_raw = read_fixture_text("claude-question-ask-open.txt");
    let q_doc = parse_screen(AgentKind::Claude, &q_raw);
    let q_state = derive_agent_state(Some(&q_doc), crate::AgentProcessLife::Alive, false);
    assert_eq!(
        q_state,
        PanelAgentState::QuestionOpen(QuestionCardForm::SingleSelect {
            option_count: 3,
            free_text_option: Some(4),
            tab_count: 0,
            active_tab: None,
            has_cursor: true,
            focus: QuestionFocus::Choice,
        })
    );
    assert_eq!(
        plan_composer_action(
            &ComposerAction::AnswerQuestion { option: 1 },
            AgentKind::Claude,
            q_state,
            true,
        ),
        ComposerWriteOutcome::Write(TerminalWritePlan {
            initial: b"2".to_vec(),
            follow_up: None,
        })
    );

    for fixture in [
        "claude-status-overlay.txt",
        "claude-model-picker-open.txt",
        "claude-model-picker-expanded.txt",
    ] {
        let raw = read_fixture_text(fixture);
        let doc = parse_screen(AgentKind::Claude, &raw);
        let state = derive_agent_state(Some(&doc), crate::AgentProcessLife::Alive, false);
        assert_eq!(state, PanelAgentState::OverlayOpen, "{fixture} must derive OverlayOpen");
        assert!(!state.accepts_free_text());
        assert!(!state.allows_slash_popup());
        assert!(!state.allows_model_control());
        assert_eq!(
            plan_composer_action(
                &ComposerAction::Submit {
                    text: "/effort".to_owned(),
                    attachments: Vec::new(),
                },
                AgentKind::Claude,
                state,
                true,
            ),
            ComposerWriteOutcome::Refused(ComposerError::OverlayRequiresTerminal),
            "{fixture} must refuse free-text submission"
        );
        assert_eq!(
            plan_composer_action(
                &ComposerAction::ForwardKey(ForwardedKey::Esc),
                AgentKind::Claude,
                state,
                true,
            ),
            ComposerWriteOutcome::Write(TerminalWritePlan {
                initial: b"\x1b".to_vec(),
                follow_up: None,
            }),
            "{fixture} must allow Esc to close the overlay"
        );
        assert_eq!(
            crate::panel::conversation::composer::validate_remote_raw_bytes(
                state,
                crate::panel::conversation::composer::RemoteTerminalInputKind::ComposerSubmit,
            ),
            Err(ComposerError::OverlayRequiresTerminal),
            "{fixture} must refuse away composer submit"
        );
    }
}

#[test]
fn real_codex_streaming_busy_and_pickers_replay_safely_through_total_write_rule() {
    let busy_raw = read_fixture_text("codex-streaming-busy.txt");
    let busy_doc = parse_screen(AgentKind::Codex, &busy_raw);
    let busy_state = derive_agent_state(Some(&busy_doc), crate::AgentProcessLife::Alive, false);
    assert_eq!(
        busy_state,
        PanelAgentState::Working,
        "streaming Codex fixture must derive Working state for composer Stop button"
    );
    assert_eq!(
        plan_composer_action(&ComposerAction::Interrupt, AgentKind::Codex, busy_state, true),
        ComposerWriteOutcome::Write(TerminalWritePlan {
            initial: b"\x1b".to_vec(),
            follow_up: None,
        }),
        "Stop on streaming Codex must emit Esc (matching `esc to interrupt`)"
    );
    for (text, expected) in [
        (
            "next prompt",
            ComposerWriteOutcome::Write(TerminalWritePlan {
                initial: b"\x1b[200~next prompt\x1b[201~".to_vec(),
                follow_up: Some(DelayedWrite {
                    delay: PROMPT_SUBMIT_ENTER_DELAY,
                    bytes: b"\r".to_vec(),
                }),
            }),
        ),
        (
            "/compact",
            ComposerWriteOutcome::Refused(ComposerError::CommandWhileWorking),
        ),
    ] {
        let submit = ComposerAction::Submit {
            text: text.to_owned(),
            attachments: Vec::new(),
        };
        assert_eq!(
            plan_composer_action(&submit, AgentKind::Codex, busy_state, true),
            expected
        );
    }

    for fixture in ["codex-model-picker-open.txt", "codex-effort-picker-open.txt"] {
        let raw = read_fixture_text(fixture);
        let doc = parse_screen(AgentKind::Codex, &raw);
        let state = derive_agent_state(Some(&doc), crate::AgentProcessLife::Alive, false);
        assert_eq!(state, PanelAgentState::OverlayOpen, "{fixture} must derive OverlayOpen");
        assert!(!state.accepts_free_text());
        assert!(!state.allows_slash_popup());
        assert!(!state.allows_model_control());
        assert_eq!(
            plan_composer_action(
                &ComposerAction::Submit {
                    text: "hello".to_owned(),
                    attachments: Vec::new(),
                },
                AgentKind::Codex,
                state,
                true,
            ),
            ComposerWriteOutcome::Refused(ComposerError::OverlayRequiresTerminal)
        );
        assert_eq!(
            plan_composer_action(
                &ComposerAction::ForwardKey(ForwardedKey::Esc),
                AgentKind::Codex,
                state,
                true,
            ),
            ComposerWriteOutcome::Write(TerminalWritePlan {
                initial: b"\x1b".to_vec(),
                follow_up: None,
            })
        );
    }
}
