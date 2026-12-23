//! Replay of the recorded Claude Code multi-question `Ask <tabs> Submit`
//! screens through the real reader, state derivation and composer planner.

use horizon_conversation::reader::TerminalLine;
use horizon_conversation::{
    AgentKind, BlockBody, ComposerAction, ComposerError, ForwardedKey, QuestionCardForm, QuestionFocus,
    TerminalWritePlan,
};

use super::composer_replay::{parse_screen, read_fixture_text, state_from_screen};
use crate::panel::conversation::composer::{
    ComposerLastSendResult, ComposerWriteOutcome, PanelAgentState, plan_composer_action, plan_composer_messages,
    plan_question_tab_switch_bytes,
};

/// Independently locate the 1-based option number carrying the terminal cursor
/// (`❯ <n>. `) in the trailing form of a recorded screen.
fn terminal_cursor_row(raw_screen: &str) -> Option<usize> {
    let lines: Vec<String> = raw_screen.lines().map(|l| TerminalLine::from_raw(l).text).collect();
    let tail_start = lines
        .iter()
        .rposition(|l| l.trim().starts_with("───"))
        .map_or(0, |i| i + 1);
    let mut found = Vec::new();
    for line in &lines[tail_start..] {
        let trimmed = line.trim_start();
        if let Some(after_cursor) = trimmed.strip_prefix('❯') {
            let rest = after_cursor.trim_start();
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            if digits > 0
                && rest[digits..].starts_with(". ")
                && let Ok(num) = rest[..digits].parse::<usize>()
            {
                found.push(num);
            }
        }
    }
    if found.len() == 1 { Some(found[0]) } else { None }
}

#[test]
fn real_claude_multi_question_tabs_answer_by_digit_through_every_recorded_screen() {
    let plan = |action: ComposerAction, state| plan_composer_action(&action, AgentKind::Claude, state, true);
    let write = |bytes: &[u8]| {
        ComposerWriteOutcome::Write(TerminalWritePlan {
            initial: bytes.to_vec(),
            follow_up: None,
        })
    };
    let single = |tab_count, active_tab| QuestionCardForm::SingleSelect {
        option_count: 2,
        free_text_option: Some(3),
        tab_count,
        active_tab,
        has_cursor: true,
        focus: QuestionFocus::Choice,
    };
    let review_form = QuestionCardForm::Review {
        option_count: 2,
        tab_count: 3,
        active_tab: Some(3),
        has_cursor: true,
    };
    for (fixture, form, option, digit) in [
        ("claude-question-multi-open.txt", single(2, Some(0)), 0, b"1"),
        ("claude-question-multi-next.txt", single(3, Some(1)), 1, b"2"),
        ("claude-question-multi-review.txt", review_form, 0, b"1"),
    ] {
        let state = state_from_screen(AgentKind::Claude, &read_fixture_text(fixture));
        assert_eq!(state, PanelAgentState::QuestionOpen(form), "{fixture}");
        let answer = plan(ComposerAction::AnswerQuestion { option }, state);
        assert_eq!(answer, write(digit), "{fixture} must answer with the option digit");
        let arrow = plan(ComposerAction::ForwardKey(ForwardedKey::ArrowRight), state);
        assert_eq!(
            arrow,
            write(b"\x1b[C"),
            "{fixture} must switch tabs with the arrow keys"
        );
    }

    let submit = |text: &str| ComposerAction::Submit {
        text: text.to_owned(),
        attachments: Vec::new(),
    };
    let first_tab = state_from_screen(AgentKind::Claude, &read_fixture_text("claude-question-multi-open.txt"));
    let ComposerWriteOutcome::Write(free_text) = plan(submit("Midday low tide"), first_tab) else {
        panic!("free text on a tab must write");
    };
    assert!(
        free_text.initial.starts_with(b"3"),
        "free text opens the Type something else row first"
    );
    assert_eq!(free_text.follow_up.map(|delayed| delayed.bytes), Some(b"\r".to_vec()));

    let review = state_from_screen(
        AgentKind::Claude,
        &read_fixture_text("claude-question-multi-review.txt"),
    );
    assert_eq!(
        plan(submit("later"), review),
        ComposerWriteOutcome::Refused(ComposerError::QuestionRequiresChoice)
    );
}

fn assert_recorded_mq_screen(fixture: &str, expected_active_tab: usize, expected_tab_count: usize) {
    let raw = read_fixture_text(fixture);
    let expected_cursor =
        terminal_cursor_row(&raw).unwrap_or_else(|| panic!("{fixture} must have one terminal cursor row"));
    let doc = parse_screen(AgentKind::Claude, &raw);
    let Some(BlockBody::Question(question)) = doc.blocks.last().map(|b| &b.body) else {
        panic!("{fixture} must end with a Question block");
    };

    // Property 1: card selection == terminal cursor row (exact 1-based index).
    let selected_indices: Vec<usize> = question
        .options
        .iter()
        .enumerate()
        .filter_map(|(idx, opt)| opt.selected.then_some(idx + 1))
        .collect();
    assert_eq!(
        selected_indices,
        vec![expected_cursor],
        "{fixture}: card selection must equal terminal cursor row"
    );

    // Property 2: active tab equals the SGR-inverted tab in the recorded header.
    assert_eq!(question.tabs.len(), expected_tab_count, "{fixture}: tab count");
    assert_eq!(
        question.active_tab,
        Some(expected_active_tab),
        "{fixture}: active tab must match SGR inverse tab"
    );

    // Property 3: every card action writes the exact recorded bytes.
    let state = state_from_screen(AgentKind::Claude, &raw);
    let PanelAgentState::QuestionOpen(form) = state else {
        panic!("{fixture}: expected QuestionOpen state");
    };
    for idx in 0..question.options.len() {
        let expected_digit = vec![b'1' + u8::try_from(idx).expect("small option index")];
        assert_eq!(
            plan_composer_action(
                &ComposerAction::AnswerQuestion { option: idx },
                AgentKind::Claude,
                state,
                true
            ),
            ComposerWriteOutcome::Write(TerminalWritePlan {
                initial: expected_digit,
                follow_up: None,
            }),
            "{fixture}: option {idx} must emit its exact ASCII digit"
        );
    }
    assert_eq!(
        plan_composer_action(
            &ComposerAction::ForwardKey(ForwardedKey::Enter),
            AgentKind::Claude,
            state,
            true
        ),
        ComposerWriteOutcome::Write(TerminalWritePlan {
            initial: b"\r".to_vec(),
            follow_up: None,
        }),
        "{fixture}: Enter with proved cursor must emit CR"
    );
    assert_eq!(
        plan_composer_action(
            &ComposerAction::ForwardKey(ForwardedKey::Esc),
            AgentKind::Claude,
            state,
            true
        ),
        ComposerWriteOutcome::Write(TerminalWritePlan {
            initial: b"\x1b".to_vec(),
            follow_up: None,
        }),
        "{fixture}: Esc must emit ESC"
    );

    assert_tab_click_bytes(fixture, state, form, expected_active_tab, expected_tab_count);

    let messages = plan_composer_messages(state, None, false, ComposerLastSendResult::None);
    let notice = messages.card_notice.expect("card notice must exist").0;
    assert!(
        notice.contains("Enter to select") && notice.contains("←/→ to switch"),
        "{fixture}: notice must advertise Enter and ←/→ to switch, got {notice:?}"
    );
}

fn assert_tab_click_bytes(
    fixture: &str,
    state: PanelAgentState,
    form: QuestionCardForm,
    expected_active_tab: usize,
    expected_tab_count: usize,
) {
    for target in 0..expected_tab_count {
        let planned = plan_composer_action(
            &ComposerAction::SwitchQuestionTab { tab: target },
            AgentKind::Claude,
            state,
            true,
        );
        if target == expected_active_tab {
            assert_eq!(
                planned,
                ComposerWriteOutcome::NoWrite,
                "{fixture}: clicking active tab {target} must write nothing"
            );
        } else {
            let (step, count) = if target < expected_active_tab {
                (b"\x1b[D".as_slice(), expected_active_tab - target)
            } else {
                (b"\x1b[C".as_slice(), target - expected_active_tab)
            };
            let expected_bytes = step.repeat(count);
            assert_eq!(
                planned,
                ComposerWriteOutcome::Write(TerminalWritePlan {
                    initial: expected_bytes.clone(),
                    follow_up: None,
                }),
                "{fixture}: clicking tab {target} from {expected_active_tab} must emit exact arrow bytes"
            );
            assert_eq!(
                plan_question_tab_switch_bytes(form, target).map(|p| p.initial),
                Some(expected_bytes)
            );
        }
    }
}

#[test]
fn property_every_recorded_mq_screen_card_selection_equals_terminal_cursor_and_tab_bytes() {
    let recorded_screens: &[(&str, usize, usize)] = &[
        ("claude-question-multi-open.txt", 0, 2),
        ("claude-question-multi-next.txt", 1, 3),
        ("claude-question-multi-review.txt", 3, 3),
        ("claude-question-mq-open.txt", 0, 2),
        ("claude-question-mq-tab2.txt", 1, 2),
        ("claude-question-mq-after-left.txt", 0, 2),
        ("claude-question-mq-review.txt", 2, 2),
        ("claude-question-mq-down-tab1.txt", 0, 2),
    ];

    for &(fixture, expected_active_tab, expected_tab_count) in recorded_screens {
        assert_recorded_mq_screen(fixture, expected_active_tab, expected_tab_count);
    }
}

#[test]
fn uncertain_cursor_on_review_shows_no_selection_and_disables_enter_shortcut() {
    let raw = read_fixture_text("claude-question-mq-review.txt");
    // Cursor moved to Cancel (option 2): card must highlight Cancel only.
    let cursor_on_cancel = raw
        .replace(
            "\x1b[38;2;177;185;249m❯\x1b[39m \x1b[38;2;153;153;153m1. \x1b[38;2;177;185;249mSubmit answers\x1b[39m",
            "  \x1b[38;2;153;153;153m1. \x1b[39mSubmit answers",
        )
        .replace(
            "  \x1b[38;2;153;153;153m2. \x1b[39mCancel",
            "\x1b[38;2;177;185;249m❯\x1b[39m \x1b[38;2;153;153;153m2. \x1b[38;2;177;185;249mCancel\x1b[39m",
        );
    let cancel_doc = parse_screen(AgentKind::Claude, &cursor_on_cancel);
    let Some(BlockBody::Question(cancel_q)) = cancel_doc.blocks.last().map(|b| &b.body) else {
        panic!("expected Question block");
    };
    assert!(!cancel_q.options[0].selected, "Submit answers must not be selected");
    assert!(
        cancel_q.options[1].selected,
        "Cancel must be selected when cursor is on 2"
    );
    assert_eq!(cancel_q.active_tab, Some(2));

    // Cursor absent (0 cursors): card must show NO selection and block Enter shortcut.
    let no_cursor = raw.replace("\x1b[38;2;177;185;249m❯\x1b[39m ", "  ");
    let no_cursor_doc = parse_screen(AgentKind::Claude, &no_cursor);
    let Some(BlockBody::Question(no_cursor_q)) = no_cursor_doc.blocks.last().map(|b| &b.body) else {
        panic!("expected Question block");
    };
    assert!(
        no_cursor_q.options.iter().all(|o| !o.selected),
        "unknown cursor must never guess a selected option"
    );
    let no_cursor_state = state_from_screen(AgentKind::Claude, &no_cursor);
    assert_eq!(
        plan_composer_action(
            &ComposerAction::ForwardKey(ForwardedKey::Enter),
            AgentKind::Claude,
            no_cursor_state,
            true
        ),
        ComposerWriteOutcome::NoWrite,
        "Enter must not write when cursor row is uncertain"
    );
    let notice = plan_composer_messages(no_cursor_state, None, false, ComposerLastSendResult::None)
        .card_notice
        .expect("notice")
        .0;
    assert!(
        !notice.contains("Enter to select"),
        "hint must not offer Enter to select when cursor is uncertain: {notice:?}"
    );

    // Plain-text legacy review without SGR: active_tab is None, tab clicks write nothing.
    let legacy_raw = read_fixture_text("q7-review.txt");
    let legacy_doc = parse_screen(AgentKind::Claude, &legacy_raw);
    let Some(BlockBody::Question(legacy_q)) = legacy_doc.blocks.last().map(|b| &b.body) else {
        panic!("expected legacy review Question block");
    };
    assert_eq!(legacy_q.active_tab, None);
    let legacy_state = state_from_screen(AgentKind::Claude, &legacy_raw);
    assert_eq!(
        plan_composer_action(
            &ComposerAction::SwitchQuestionTab { tab: 0 },
            AgentKind::Claude,
            legacy_state,
            true
        ),
        ComposerWriteOutcome::NoWrite,
        "unproved tab bar without SGR active marker must not emit tab-switch keys"
    );
}
