use horizon_conversation::{
    AgentKind, ComposerAction, ComposerError, ForwardedKey, PermissionPromptForm, QuestionCardForm, TerminalWritePlan,
};

use crate::panel::conversation::composer::{
    ComposerWriteOutcome, PanelAgentState, plan_composer_action, plan_forwarded_key,
};

struct TableRow {
    name: &'static str,
    state: PanelAgentState,
    submit_allowed: bool,
    expected_submit_err: Option<ComposerError>,
    stop_claude: &'static [u8],
    stop_grok: &'static [u8],
    digit_1: Option<&'static [u8]>,
    submit_q: Option<&'static [u8]>,
    skip_q: Option<&'static [u8]>,
    esc: bool,
    ctrl_c: bool,
    shift_tab: bool,
    tab: bool,
    enter_empty: bool,
    space: bool,
    up_down: bool,
    left_right: bool,
}

const DECISION_TABLE: &[TableRow] = &[
    TableRow {
        name: "WaitingForInput",
        state: PanelAgentState::WaitingForInput,
        submit_allowed: true,
        expected_submit_err: None,
        stop_claude: b"\x03",
        stop_grok: b"\x03",
        digit_1: None,
        submit_q: None,
        skip_q: None,
        esc: true,
        ctrl_c: true,
        shift_tab: true,
        tab: false,
        enter_empty: false,
        space: false,
        up_down: false,
        left_right: false,
    },
    TableRow {
        name: "Working",
        state: PanelAgentState::Working,
        submit_allowed: false,
        expected_submit_err: Some(ComposerError::AgentBusy),
        stop_claude: b"\x1b",
        stop_grok: b"\x03",
        digit_1: None,
        submit_q: None,
        skip_q: None,
        esc: true,
        ctrl_c: true,
        shift_tab: true,
        tab: false,
        enter_empty: false,
        space: false,
        up_down: false,
        left_right: false,
    },
    TableRow {
        name: "SingleSelect(free_text=3, tabs=1)",
        state: PanelAgentState::QuestionOpen(QuestionCardForm::SingleSelect {
            option_count: 2,
            free_text_option: Some(3),
            tab_count: 1,
        }),
        submit_allowed: true,
        expected_submit_err: None,
        stop_claude: b"\x1b",
        stop_grok: b"\x03",
        digit_1: Some(b"1"),
        submit_q: None,
        skip_q: None,
        esc: true,
        ctrl_c: true,
        shift_tab: true,
        tab: false,
        enter_empty: true,
        space: false,
        up_down: true,
        left_right: false,
    },
    TableRow {
        name: "SingleSelect(free_text=3, tabs=2)",
        state: PanelAgentState::QuestionOpen(QuestionCardForm::SingleSelect {
            option_count: 2,
            free_text_option: Some(3),
            tab_count: 2,
        }),
        submit_allowed: true,
        expected_submit_err: None,
        stop_claude: b"\x1b",
        stop_grok: b"\x03",
        digit_1: Some(b"1"),
        submit_q: None,
        skip_q: None,
        esc: true,
        ctrl_c: true,
        shift_tab: true,
        tab: true,
        enter_empty: true,
        space: false,
        up_down: true,
        left_right: true,
    },
    TableRow {
        name: "SingleSelect(no free text)",
        state: PanelAgentState::QuestionOpen(QuestionCardForm::SingleSelect {
            option_count: 2,
            free_text_option: None,
            tab_count: 1,
        }),
        submit_allowed: false,
        expected_submit_err: Some(ComposerError::QuestionRequiresChoice),
        stop_claude: b"\x1b",
        stop_grok: b"\x03",
        digit_1: Some(b"1"),
        submit_q: None,
        skip_q: None,
        esc: true,
        ctrl_c: true,
        shift_tab: true,
        tab: false,
        enter_empty: true,
        space: false,
        up_down: true,
        left_right: false,
    },
    TableRow {
        name: "SingleSelect(free_text=10 > 9)",
        state: PanelAgentState::QuestionOpen(QuestionCardForm::SingleSelect {
            option_count: 9,
            free_text_option: Some(10),
            tab_count: 1,
        }),
        submit_allowed: false,
        expected_submit_err: Some(ComposerError::QuestionRequiresChoice),
        stop_claude: b"\x1b",
        stop_grok: b"\x03",
        digit_1: Some(b"1"),
        submit_q: None,
        skip_q: None,
        esc: true,
        ctrl_c: true,
        shift_tab: true,
        tab: false,
        enter_empty: true,
        space: false,
        up_down: true,
        left_right: false,
    },
    TableRow {
        name: "MultiSelect(free_text=3, tabs=1)",
        state: PanelAgentState::QuestionOpen(QuestionCardForm::MultiSelect {
            option_count: 2,
            free_text_option: Some(3),
            tab_count: 1,
        }),
        submit_allowed: true,
        expected_submit_err: None,
        stop_claude: b"\x1b",
        stop_grok: b"\x03",
        digit_1: Some(b"1"),
        submit_q: Some(b"\r"),
        skip_q: Some(b"\x1b"),
        esc: true,
        ctrl_c: true,
        shift_tab: true,
        tab: false,
        enter_empty: true,
        space: true,
        up_down: true,
        left_right: false,
    },
    TableRow {
        name: "MultiSelect(free_text=3, tabs=2)",
        state: PanelAgentState::QuestionOpen(QuestionCardForm::MultiSelect {
            option_count: 2,
            free_text_option: Some(3),
            tab_count: 2,
        }),
        submit_allowed: true,
        expected_submit_err: None,
        stop_claude: b"\x1b",
        stop_grok: b"\x03",
        digit_1: Some(b"1"),
        submit_q: Some(b"\r"),
        skip_q: Some(b"\t"),
        esc: true,
        ctrl_c: true,
        shift_tab: true,
        tab: true,
        enter_empty: true,
        space: true,
        up_down: true,
        left_right: true,
    },
    TableRow {
        name: "MultiSelect(no free text)",
        state: PanelAgentState::QuestionOpen(QuestionCardForm::MultiSelect {
            option_count: 2,
            free_text_option: None,
            tab_count: 1,
        }),
        submit_allowed: false,
        expected_submit_err: Some(ComposerError::QuestionRequiresChoice),
        stop_claude: b"\x1b",
        stop_grok: b"\x03",
        digit_1: Some(b"1"),
        submit_q: Some(b"\r"),
        skip_q: Some(b"\x1b"),
        esc: true,
        ctrl_c: true,
        shift_tab: true,
        tab: false,
        enter_empty: true,
        space: true,
        up_down: true,
        left_right: false,
    },
    TableRow {
        name: "Review(tabs=1)",
        state: PanelAgentState::QuestionOpen(QuestionCardForm::Review {
            option_count: 2,
            tab_count: 1,
        }),
        submit_allowed: false,
        expected_submit_err: Some(ComposerError::QuestionRequiresChoice),
        stop_claude: b"\x1b",
        stop_grok: b"\x03",
        digit_1: Some(b"1"),
        submit_q: None,
        skip_q: None,
        esc: true,
        ctrl_c: true,
        shift_tab: true,
        tab: false,
        enter_empty: true,
        space: false,
        up_down: true,
        left_right: false,
    },
    TableRow {
        name: "Review(tabs=2)",
        state: PanelAgentState::QuestionOpen(QuestionCardForm::Review {
            option_count: 2,
            tab_count: 2,
        }),
        submit_allowed: false,
        expected_submit_err: Some(ComposerError::QuestionRequiresChoice),
        stop_claude: b"\x1b",
        stop_grok: b"\x03",
        digit_1: Some(b"1"),
        submit_q: None,
        skip_q: None,
        esc: true,
        ctrl_c: true,
        shift_tab: true,
        tab: true,
        enter_empty: true,
        space: false,
        up_down: true,
        left_right: true,
    },
    TableRow {
        name: "Fallback",
        state: PanelAgentState::QuestionOpen(QuestionCardForm::Fallback),
        submit_allowed: false,
        expected_submit_err: Some(ComposerError::QuestionRequiresChoice),
        stop_claude: b"\x1b",
        stop_grok: b"\x03",
        digit_1: None,
        submit_q: None,
        skip_q: None,
        esc: true,
        ctrl_c: true,
        shift_tab: false,
        tab: false,
        enter_empty: false,
        space: false,
        up_down: false,
        left_right: false,
    },
    TableRow {
        name: "PermissionOpen(Parsed, default)",
        state: PanelAgentState::PermissionOpen(PermissionPromptForm::Parsed {
            option_count: 3,
            has_default: true,
        }),
        submit_allowed: false,
        expected_submit_err: Some(ComposerError::PermissionRequiresChoice),
        stop_claude: b"\x1b",
        stop_grok: b"\x03",
        digit_1: Some(b"1"),
        submit_q: None,
        skip_q: None,
        esc: true,
        ctrl_c: true,
        shift_tab: false,
        tab: false,
        enter_empty: true,
        space: false,
        up_down: true,
        left_right: false,
    },
    TableRow {
        name: "PermissionOpen(Parsed, no default)",
        state: PanelAgentState::PermissionOpen(PermissionPromptForm::Parsed {
            option_count: 2,
            has_default: false,
        }),
        submit_allowed: false,
        expected_submit_err: Some(ComposerError::PermissionRequiresChoice),
        stop_claude: b"\x1b",
        stop_grok: b"\x03",
        digit_1: Some(b"1"),
        submit_q: None,
        skip_q: None,
        esc: true,
        ctrl_c: true,
        shift_tab: false,
        tab: false,
        enter_empty: false,
        space: false,
        up_down: true,
        left_right: false,
    },
    TableRow {
        name: "PermissionOpen(Unknown)",
        state: PanelAgentState::PermissionOpen(PermissionPromptForm::Unknown),
        submit_allowed: false,
        expected_submit_err: Some(ComposerError::UnknownPromptRequiresTerminal),
        stop_claude: b"\x1b",
        stop_grok: b"\x03",
        digit_1: None,
        submit_q: None,
        skip_q: None,
        esc: true,
        ctrl_c: true,
        shift_tab: false,
        tab: false,
        enter_empty: false,
        space: false,
        up_down: false,
        left_right: false,
    },
    TableRow {
        name: "Exited",
        state: PanelAgentState::Exited,
        submit_allowed: false,
        expected_submit_err: Some(ComposerError::AgentExited),
        stop_claude: b"",
        stop_grok: b"",
        digit_1: None,
        submit_q: None,
        skip_q: None,
        esc: false,
        ctrl_c: false,
        shift_tab: false,
        tab: false,
        enter_empty: false,
        space: false,
        up_down: false,
        left_right: false,
    },
    TableRow {
        name: "AlternateScreen",
        state: PanelAgentState::AlternateScreen,
        submit_allowed: false,
        expected_submit_err: Some(ComposerError::AlternateScreenActive),
        stop_claude: b"",
        stop_grok: b"",
        digit_1: None,
        submit_q: None,
        skip_q: None,
        esc: false,
        ctrl_c: false,
        shift_tab: false,
        tab: false,
        enter_empty: false,
        space: false,
        up_down: false,
        left_right: false,
    },
];

fn expected_write(bytes: &[u8]) -> ComposerWriteOutcome {
    if bytes.is_empty() {
        ComposerWriteOutcome::NoWrite
    } else {
        ComposerWriteOutcome::Write(TerminalWritePlan {
            initial: bytes.to_vec(),
            follow_up: None,
        })
    }
}

fn expected_opt(bytes: Option<&[u8]>) -> ComposerWriteOutcome {
    match bytes {
        Some(b) => ComposerWriteOutcome::Write(TerminalWritePlan {
            initial: b.to_vec(),
            follow_up: None,
        }),
        None => ComposerWriteOutcome::NoWrite,
    }
}

/// Exhaustive table test covering every cell of (`PanelAgentState` x Action/Key).
#[test]
fn decision_table_covers_every_state_and_key_cell() {
    let submit_action = ComposerAction::Submit {
        text: "hello".to_owned(),
        attachments: Vec::new(),
    };

    for row in DECISION_TABLE {
        assert_eq!(row.state.accepts_free_text(), row.submit_allowed, "row={}", row.name);
        assert_eq!(
            row.state.send_blocked_error(),
            row.expected_submit_err,
            "row={}",
            row.name
        );

        let submit_outcome = plan_composer_action(&submit_action, AgentKind::Claude, row.state, true);
        if row.submit_allowed {
            assert!(
                matches!(submit_outcome, ComposerWriteOutcome::Write(_)),
                "expected Write for Submit in {}",
                row.name
            );
        } else {
            assert_eq!(
                submit_outcome,
                ComposerWriteOutcome::Refused(row.expected_submit_err.clone().expect("error")),
                "expected Refused for Submit in {}",
                row.name
            );
        }

        assert_eq!(
            plan_composer_action(&ComposerAction::Interrupt, AgentKind::Claude, row.state, true),
            expected_write(row.stop_claude),
            "Stop(Claude) in {}",
            row.name
        );
        assert_eq!(
            plan_composer_action(&ComposerAction::Interrupt, AgentKind::Grok, row.state, true),
            expected_write(row.stop_grok),
            "Stop(Grok) in {}",
            row.name
        );
        assert_eq!(
            plan_composer_action(
                &ComposerAction::AnswerQuestion { option: 0 },
                AgentKind::Claude,
                row.state,
                true
            ),
            expected_opt(row.digit_1),
            "AnswerQuestion(0) in {}",
            row.name
        );
        assert_eq!(
            plan_composer_action(&ComposerAction::SubmitQuestion, AgentKind::Claude, row.state, true),
            expected_opt(row.submit_q),
            "SubmitQuestion in {}",
            row.name
        );
        assert_eq!(
            plan_composer_action(&ComposerAction::SkipQuestion, AgentKind::Claude, row.state, true),
            expected_opt(row.skip_q),
            "SkipQuestion in {}",
            row.name
        );

        let key_expectations = [
            (ForwardedKey::Esc, row.esc),
            (ForwardedKey::CtrlC, row.ctrl_c),
            (ForwardedKey::ShiftTab, row.shift_tab),
            (ForwardedKey::Tab, row.tab),
            (ForwardedKey::Enter, row.enter_empty),
            (ForwardedKey::Space, row.space),
            (ForwardedKey::ArrowUp, row.up_down),
            (ForwardedKey::ArrowDown, row.up_down),
            (ForwardedKey::ArrowLeft, row.left_right),
            (ForwardedKey::ArrowRight, row.left_right),
        ];
        for (key, allowed) in key_expectations {
            let expected = if allowed {
                ComposerWriteOutcome::Write(TerminalWritePlan {
                    initial: key.terminal_bytes().to_vec(),
                    follow_up: None,
                })
            } else {
                ComposerWriteOutcome::NoWrite
            };
            assert_eq!(
                plan_forwarded_key(key, row.state),
                expected,
                "ForwardKey({key:?}) in {}",
                row.name
            );
            assert_eq!(
                plan_composer_action(&ComposerAction::ForwardKey(key), AgentKind::Claude, row.state, true),
                expected,
                "plan_composer_action(ForwardKey({key:?})) in {}",
                row.name
            );
        }
    }
}

#[test]
fn remote_raw_bytes_validation_matches_decision_table() {
    for row in DECISION_TABLE {
        assert_eq!(
            crate::validate_remote_raw_bytes(row.state, crate::RemoteTerminalInputKind::DirectTerminalInput),
            Ok(()),
            "DirectTerminalInput must pass in {}",
            row.name
        );
        let expected_remote_submit = match row.state {
            PanelAgentState::PermissionOpen(_) => Err(row.expected_submit_err.clone().expect("permission error")),
            PanelAgentState::WaitingForInput
            | PanelAgentState::Working
            | PanelAgentState::QuestionOpen(_)
            | PanelAgentState::Exited
            | PanelAgentState::AlternateScreen => Ok(()),
        };
        assert_eq!(
            crate::validate_remote_raw_bytes(row.state, crate::RemoteTerminalInputKind::ComposerSubmit),
            expected_remote_submit,
            "ComposerSubmit remote validation in {}",
            row.name
        );
    }
}
