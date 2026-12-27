use std::fs;
use std::path::PathBuf;

use horizon_conversation::{
    AgentKind, ComposerAction, ComposerError, ForwardedKey, PermissionPrompt, PermissionPromptForm,
    PermissionPromptKind, PermissionPromptOption, QuestionCardForm, QuestionFocus, TerminalWritePlan,
};

use crate::panel::conversation::composer::{
    ComposerWriteOutcome, PanelAgentState, plan_composer_action, plan_composer_action_with_prompt, plan_forwarded_key,
    plan_question_submit_bytes,
};

mod remote_input;
mod working_kinds;
use working_kinds::{assert_working_submit_per_kind, plan_in_waiting_state};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SubmitRule {
    PasteDelayedEnter,
    DigitPasteDelayedEnter,
    PasteIfKindQueues,
    RefusedPermissionRequiresChoice,
    RefusedUnknownPromptRequiresTerminal,
    RefusedOverlayRequiresTerminal,
    RefusedQuestionRequiresChoice,
    RefusedAgentStarting,
    RefusedAgentExited,
    RefusedAlternateScreenActive,
}

impl SubmitRule {
    const fn doc_cell(self) -> &'static str {
        match self {
            Self::PasteDelayedEnter => r"Paste + delayed `\r`",
            Self::DigitPasteDelayedEnter => r"Digit + paste + delayed `\r`",
            Self::PasteIfKindQueues => {
                "Paste + delayed `\\r` (Claude Code, Codex, agy; no slash command), else refused (`AgentBusy`)"
            }
            Self::RefusedPermissionRequiresChoice => "Refused (`PermissionRequiresChoice`)",
            Self::RefusedUnknownPromptRequiresTerminal => "Refused (`UnknownPromptRequiresTerminal`)",
            Self::RefusedOverlayRequiresTerminal => "Refused (`OverlayRequiresTerminal`)",
            Self::RefusedQuestionRequiresChoice => "Refused (`QuestionRequiresChoice`)",
            Self::RefusedAgentStarting => "Refused (`AgentStarting`)",
            Self::RefusedAgentExited => "Refused (`AgentExited`)",
            Self::RefusedAlternateScreenActive => "Refused (`AlternateScreenActive`)",
        }
    }

    pub(super) const fn accepts_free_text(self) -> bool {
        matches!(self, Self::PasteDelayedEnter | Self::DigitPasteDelayedEnter)
    }

    const fn expected_error(self) -> Option<ComposerError> {
        match self {
            Self::PasteDelayedEnter | Self::DigitPasteDelayedEnter => None,
            Self::PasteIfKindQueues => Some(ComposerError::AgentBusy),
            Self::RefusedPermissionRequiresChoice => Some(ComposerError::PermissionRequiresChoice),
            Self::RefusedUnknownPromptRequiresTerminal => Some(ComposerError::UnknownPromptRequiresTerminal),
            Self::RefusedOverlayRequiresTerminal => Some(ComposerError::OverlayRequiresTerminal),
            Self::RefusedQuestionRequiresChoice => Some(ComposerError::QuestionRequiresChoice),
            Self::RefusedAgentStarting => Some(ComposerError::AgentStarting),
            Self::RefusedAgentExited => Some(ComposerError::AgentExited),
            Self::RefusedAlternateScreenActive => Some(ComposerError::AlternateScreenActive),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StopRule {
    CtrlCAll,
    EscOrGrokCtrlC,
    NoWrite,
}

impl StopRule {
    const fn doc_cell(self) -> &'static str {
        match self {
            Self::CtrlCAll => r"`\x03`",
            Self::EscOrGrokCtrlC => r"`\x1b` (Grok: `\x03`)",
            Self::NoWrite => "No write",
        }
    }

    const fn claude_bytes(self) -> &'static [u8] {
        match self {
            Self::CtrlCAll => b"\x03",
            Self::EscOrGrokCtrlC => b"\x1b",
            Self::NoWrite => b"",
        }
    }

    const fn grok_bytes(self) -> &'static [u8] {
        match self {
            Self::CtrlCAll | Self::EscOrGrokCtrlC => b"\x03",
            Self::NoWrite => b"",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DigitRule {
    NoWrite,
    PermissionSendBytes,
    QuestionOptionDigit,
}

impl DigitRule {
    const fn doc_cell(self) -> &'static str {
        match self {
            Self::NoWrite => "No write",
            Self::PermissionSendBytes => "Option bytes (`send_bytes`)",
            Self::QuestionOptionDigit => "Option digit (`1`..`n`)",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TabNavRule {
    NoWrite,
    IfTabsGtOne,
}

impl TabNavRule {
    const fn doc_cell(self) -> &'static str {
        match self {
            Self::NoWrite => "No write",
            Self::IfTabsGtOne => "If `tabs > 1`",
        }
    }

    const fn allows(self, state: PanelAgentState) -> bool {
        match self {
            Self::NoWrite => false,
            Self::IfTabsGtOne => match state {
                PanelAgentState::QuestionOpen(
                    QuestionCardForm::SingleSelect { tab_count, .. }
                    | QuestionCardForm::MultiSelect { tab_count, .. }
                    | QuestionCardForm::Review { tab_count, .. },
                ) => tab_count > 1,
                PanelAgentState::QuestionOpen(QuestionCardForm::Queued | QuestionCardForm::Fallback)
                | PanelAgentState::PermissionOpen(_)
                | PanelAgentState::OverlayOpen
                | PanelAgentState::WaitingForInput
                | PanelAgentState::Working
                | PanelAgentState::Starting
                | PanelAgentState::Exited
                | PanelAgentState::AlternateScreen => false,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UpDownRule {
    HistoryLocal,
    Arrows,
    NoWrite,
}

impl UpDownRule {
    const fn doc_cell(self) -> &'static str {
        match self {
            Self::HistoryLocal => "History (local)",
            Self::Arrows => r"`\x1b[A` / `\x1b[B`",
            Self::NoWrite => "No write",
        }
    }

    const fn forwards_to_pty(self) -> bool {
        matches!(self, Self::Arrows)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModelControlRule {
    PasteDelayedEnter,
    RefusedAgentBusy,
    RefusedPermissionRequiresChoice,
    RefusedUnknownPromptRequiresTerminal,
    RefusedOverlayRequiresTerminal,
    RefusedQuestionRequiresChoice,
    RefusedAgentStarting,
    RefusedAgentExited,
    RefusedAlternateScreenActive,
}

impl ModelControlRule {
    const fn doc_cell(self) -> &'static str {
        match self {
            Self::PasteDelayedEnter => r"Paste + delayed `\r` (if recorded)",
            Self::RefusedAgentBusy => "Refused (`AgentBusy`)",
            Self::RefusedPermissionRequiresChoice => "Refused (`PermissionRequiresChoice`)",
            Self::RefusedUnknownPromptRequiresTerminal => "Refused (`UnknownPromptRequiresTerminal`)",
            Self::RefusedOverlayRequiresTerminal => "Refused (`OverlayRequiresTerminal`)",
            Self::RefusedQuestionRequiresChoice => "Refused (`QuestionRequiresChoice`)",
            Self::RefusedAgentStarting => "Refused (`AgentStarting`)",
            Self::RefusedAgentExited => "Refused (`AgentExited`)",
            Self::RefusedAlternateScreenActive => "Refused (`AlternateScreenActive`)",
        }
    }

    const fn expected_error(self) -> Option<ComposerError> {
        match self {
            Self::PasteDelayedEnter => None,
            Self::RefusedAgentBusy => Some(ComposerError::AgentBusy),
            Self::RefusedPermissionRequiresChoice => Some(ComposerError::PermissionRequiresChoice),
            Self::RefusedUnknownPromptRequiresTerminal => Some(ComposerError::UnknownPromptRequiresTerminal),
            Self::RefusedOverlayRequiresTerminal => Some(ComposerError::OverlayRequiresTerminal),
            Self::RefusedQuestionRequiresChoice => Some(ComposerError::QuestionRequiresChoice),
            Self::RefusedAgentStarting => Some(ComposerError::AgentStarting),
            Self::RefusedAgentExited => Some(ComposerError::AgentExited),
            Self::RefusedAlternateScreenActive => Some(ComposerError::AlternateScreenActive),
        }
    }
}

pub(super) struct DocTableRow {
    pub(super) doc_label: &'static str,
    pub(super) states: &'static [PanelAgentState],
    pub(super) submit: SubmitRule,
    stop: StopRule,
    pub(super) digits: DigitRule,
    pub(super) esc_ctrl_c: bool,
    shift_tab: bool,
    pub(super) tab_left_right: TabNavRule,
    enter_empty: bool,
    space_empty: bool,
    up_down: UpDownRule,
    slash_popup: bool,
    model_control: ModelControlRule,
}

impl DocTableRow {
    fn expected_doc_cells(&self) -> [&'static str; 12] {
        [
            self.doc_label,
            self.submit.doc_cell(),
            self.stop.doc_cell(),
            self.digits.doc_cell(),
            if self.esc_ctrl_c {
                r"`\x1b` / `\x03`"
            } else {
                "No write"
            },
            if self.shift_tab { r"`\x1b[Z`" } else { "No write" },
            self.tab_left_right.doc_cell(),
            if self.enter_empty { r"`\r`" } else { "No write" },
            if self.space_empty { "Space" } else { "No write" },
            self.up_down.doc_cell(),
            if self.slash_popup { "Open" } else { "Blocked" },
            self.model_control.doc_cell(),
        ]
    }
}

const MESSAGE_ROW: DocTableRow = DocTableRow {
    doc_label: "`WaitingForInput`",
    states: &[PanelAgentState::WaitingForInput],
    submit: SubmitRule::PasteDelayedEnter,
    stop: StopRule::CtrlCAll,
    digits: DigitRule::NoWrite,
    esc_ctrl_c: true,
    shift_tab: true,
    tab_left_right: TabNavRule::NoWrite,
    enter_empty: false,
    space_empty: false,
    up_down: UpDownRule::HistoryLocal,
    slash_popup: true,
    model_control: ModelControlRule::PasteDelayedEnter,
};

/// Single source of truth mirrored by the Markdown table under
/// `#### Composer PTY write table` in `docs/architecture/conversation-view.md`.
pub(super) const DECISION_TABLE: &[DocTableRow] = &[
    MESSAGE_ROW,
    DocTableRow {
        doc_label: "`Queued`",
        states: &[PanelAgentState::QuestionOpen(QuestionCardForm::Queued)],
        stop: StopRule::EscOrGrokCtrlC,
        slash_popup: false,
        model_control: ModelControlRule::RefusedQuestionRequiresChoice,
        ..MESSAGE_ROW
    },
    DocTableRow {
        doc_label: "`Working`",
        states: &[PanelAgentState::Working],
        submit: SubmitRule::PasteIfKindQueues,
        stop: StopRule::EscOrGrokCtrlC,
        digits: DigitRule::NoWrite,
        esc_ctrl_c: true,
        shift_tab: true,
        tab_left_right: TabNavRule::NoWrite,
        enter_empty: false,
        space_empty: false,
        up_down: UpDownRule::HistoryLocal,
        slash_popup: false,
        model_control: ModelControlRule::RefusedAgentBusy,
    },
    DocTableRow {
        doc_label: "`PermissionOpen(Parsed)`",
        states: &[
            PanelAgentState::PermissionOpen(PermissionPromptForm::Parsed {
                option_count: 3,
                has_default: true,
            }),
            PanelAgentState::PermissionOpen(PermissionPromptForm::Parsed {
                option_count: 2,
                has_default: false,
            }),
        ],
        submit: SubmitRule::RefusedPermissionRequiresChoice,
        stop: StopRule::EscOrGrokCtrlC,
        digits: DigitRule::PermissionSendBytes,
        esc_ctrl_c: true,
        shift_tab: false,
        tab_left_right: TabNavRule::NoWrite,
        enter_empty: false,
        space_empty: false,
        up_down: UpDownRule::NoWrite,
        slash_popup: false,
        model_control: ModelControlRule::RefusedPermissionRequiresChoice,
    },
    DocTableRow {
        doc_label: "`PermissionOpen(Unknown)`",
        states: &[PanelAgentState::PermissionOpen(PermissionPromptForm::Unknown)],
        submit: SubmitRule::RefusedUnknownPromptRequiresTerminal,
        stop: StopRule::EscOrGrokCtrlC,
        digits: DigitRule::NoWrite,
        esc_ctrl_c: true,
        shift_tab: false,
        tab_left_right: TabNavRule::NoWrite,
        enter_empty: false,
        space_empty: false,
        up_down: UpDownRule::NoWrite,
        slash_popup: false,
        model_control: ModelControlRule::RefusedUnknownPromptRequiresTerminal,
    },
    DocTableRow {
        doc_label: "`OverlayOpen`",
        states: &[PanelAgentState::OverlayOpen],
        submit: SubmitRule::RefusedOverlayRequiresTerminal,
        stop: StopRule::EscOrGrokCtrlC,
        digits: DigitRule::NoWrite,
        esc_ctrl_c: true,
        shift_tab: false,
        tab_left_right: TabNavRule::NoWrite,
        enter_empty: false,
        space_empty: false,
        up_down: UpDownRule::NoWrite,
        slash_popup: false,
        model_control: ModelControlRule::RefusedOverlayRequiresTerminal,
    },
    DocTableRow {
        doc_label: "`SingleSelect` (`free_text` `1`..`9`)",
        states: &[
            PanelAgentState::QuestionOpen(QuestionCardForm::SingleSelect {
                option_count: 2,
                free_text_option: Some(3),
                tab_count: 1,
                active_tab: None,
                has_cursor: true,
                focus: QuestionFocus::Choice,
            }),
            PanelAgentState::QuestionOpen(QuestionCardForm::SingleSelect {
                option_count: 2,
                free_text_option: Some(3),
                tab_count: 2,
                active_tab: Some(0),
                has_cursor: true,
                focus: QuestionFocus::Choice,
            }),
        ],
        submit: SubmitRule::DigitPasteDelayedEnter,
        stop: StopRule::EscOrGrokCtrlC,
        digits: DigitRule::QuestionOptionDigit,
        esc_ctrl_c: true,
        shift_tab: true,
        tab_left_right: TabNavRule::IfTabsGtOne,
        enter_empty: true,
        space_empty: false,
        up_down: UpDownRule::Arrows,
        slash_popup: false,
        model_control: ModelControlRule::RefusedQuestionRequiresChoice,
    },
    DocTableRow {
        doc_label: "`SingleSelect` (no free text or `> 9`)",
        states: &[
            PanelAgentState::QuestionOpen(QuestionCardForm::SingleSelect {
                option_count: 2,
                free_text_option: None,
                tab_count: 1,
                active_tab: None,
                has_cursor: true,
                focus: QuestionFocus::Choice,
            }),
            PanelAgentState::QuestionOpen(QuestionCardForm::SingleSelect {
                option_count: 9,
                free_text_option: Some(10),
                tab_count: 1,
                active_tab: None,
                has_cursor: true,
                focus: QuestionFocus::Choice,
            }),
            PanelAgentState::QuestionOpen(QuestionCardForm::SingleSelect {
                option_count: 2,
                free_text_option: None,
                tab_count: 2,
                active_tab: Some(0),
                has_cursor: true,
                focus: QuestionFocus::Choice,
            }),
        ],
        submit: SubmitRule::RefusedQuestionRequiresChoice,
        stop: StopRule::EscOrGrokCtrlC,
        digits: DigitRule::QuestionOptionDigit,
        esc_ctrl_c: true,
        shift_tab: true,
        tab_left_right: TabNavRule::IfTabsGtOne,
        enter_empty: true,
        space_empty: false,
        up_down: UpDownRule::Arrows,
        slash_popup: false,
        model_control: ModelControlRule::RefusedQuestionRequiresChoice,
    },
    DocTableRow {
        doc_label: "`MultiSelect` (`free_text` `1`..`9`)",
        states: &[
            PanelAgentState::QuestionOpen(QuestionCardForm::MultiSelect {
                option_count: 2,
                free_text_option: Some(3),
                tab_count: 1,
                active_tab: None,
                has_cursor: true,
                focus: QuestionFocus::Choice,
                is_answered: false,
            }),
            PanelAgentState::QuestionOpen(QuestionCardForm::MultiSelect {
                option_count: 2,
                free_text_option: Some(3),
                tab_count: 2,
                active_tab: Some(0),
                has_cursor: true,
                focus: QuestionFocus::Choice,
                is_answered: false,
            }),
        ],
        submit: SubmitRule::DigitPasteDelayedEnter,
        stop: StopRule::EscOrGrokCtrlC,
        digits: DigitRule::QuestionOptionDigit,
        esc_ctrl_c: true,
        shift_tab: true,
        tab_left_right: TabNavRule::IfTabsGtOne,
        enter_empty: true,
        space_empty: true,
        up_down: UpDownRule::Arrows,
        slash_popup: false,
        model_control: ModelControlRule::RefusedQuestionRequiresChoice,
    },
    DocTableRow {
        doc_label: "`MultiSelect` (no free text or `> 9`)",
        states: &[
            PanelAgentState::QuestionOpen(QuestionCardForm::MultiSelect {
                option_count: 2,
                free_text_option: None,
                tab_count: 1,
                active_tab: None,
                has_cursor: true,
                focus: QuestionFocus::Choice,
                is_answered: false,
            }),
            PanelAgentState::QuestionOpen(QuestionCardForm::MultiSelect {
                option_count: 9,
                free_text_option: Some(10),
                tab_count: 1,
                active_tab: None,
                has_cursor: true,
                focus: QuestionFocus::Choice,
                is_answered: false,
            }),
            PanelAgentState::QuestionOpen(QuestionCardForm::MultiSelect {
                option_count: 2,
                free_text_option: None,
                tab_count: 2,
                active_tab: Some(0),
                has_cursor: true,
                focus: QuestionFocus::Choice,
                is_answered: false,
            }),
        ],
        submit: SubmitRule::RefusedQuestionRequiresChoice,
        stop: StopRule::EscOrGrokCtrlC,
        digits: DigitRule::QuestionOptionDigit,
        esc_ctrl_c: true,
        shift_tab: true,
        tab_left_right: TabNavRule::IfTabsGtOne,
        enter_empty: true,
        space_empty: true,
        up_down: UpDownRule::Arrows,
        slash_popup: false,
        model_control: ModelControlRule::RefusedQuestionRequiresChoice,
    },
    DocTableRow {
        doc_label: "`Review`",
        states: &[
            PanelAgentState::QuestionOpen(QuestionCardForm::Review {
                option_count: 2,
                tab_count: 1,
                active_tab: None,
                has_cursor: true,
            }),
            PanelAgentState::QuestionOpen(QuestionCardForm::Review {
                option_count: 2,
                tab_count: 2,
                active_tab: Some(2),
                has_cursor: true,
            }),
        ],
        submit: SubmitRule::RefusedQuestionRequiresChoice,
        stop: StopRule::EscOrGrokCtrlC,
        digits: DigitRule::QuestionOptionDigit,
        esc_ctrl_c: true,
        shift_tab: true,
        tab_left_right: TabNavRule::IfTabsGtOne,
        enter_empty: true,
        space_empty: false,
        up_down: UpDownRule::Arrows,
        slash_popup: false,
        model_control: ModelControlRule::RefusedQuestionRequiresChoice,
    },
    DocTableRow {
        doc_label: "`Fallback`",
        states: &[PanelAgentState::QuestionOpen(QuestionCardForm::Fallback)],
        submit: SubmitRule::RefusedQuestionRequiresChoice,
        stop: StopRule::EscOrGrokCtrlC,
        digits: DigitRule::NoWrite,
        esc_ctrl_c: true,
        shift_tab: false,
        tab_left_right: TabNavRule::NoWrite,
        enter_empty: false,
        space_empty: false,
        up_down: UpDownRule::NoWrite,
        slash_popup: false,
        model_control: ModelControlRule::RefusedQuestionRequiresChoice,
    },
    DocTableRow {
        doc_label: "`Starting`",
        states: &[PanelAgentState::Starting],
        submit: SubmitRule::RefusedAgentStarting,
        stop: StopRule::NoWrite,
        digits: DigitRule::NoWrite,
        esc_ctrl_c: false,
        shift_tab: false,
        tab_left_right: TabNavRule::NoWrite,
        enter_empty: false,
        space_empty: false,
        up_down: UpDownRule::NoWrite,
        slash_popup: false,
        model_control: ModelControlRule::RefusedAgentStarting,
    },
    DocTableRow {
        doc_label: "`Exited`",
        states: &[PanelAgentState::Exited],
        submit: SubmitRule::RefusedAgentExited,
        stop: StopRule::NoWrite,
        digits: DigitRule::NoWrite,
        esc_ctrl_c: false,
        shift_tab: false,
        tab_left_right: TabNavRule::NoWrite,
        enter_empty: false,
        space_empty: false,
        up_down: UpDownRule::NoWrite,
        slash_popup: false,
        model_control: ModelControlRule::RefusedAgentExited,
    },
    DocTableRow {
        doc_label: "`AlternateScreen`",
        states: &[PanelAgentState::AlternateScreen],
        submit: SubmitRule::RefusedAlternateScreenActive,
        stop: StopRule::NoWrite,
        digits: DigitRule::NoWrite,
        esc_ctrl_c: false,
        shift_tab: false,
        tab_left_right: TabNavRule::NoWrite,
        enter_empty: false,
        space_empty: false,
        up_down: UpDownRule::NoWrite,
        slash_popup: false,
        model_control: ModelControlRule::RefusedAlternateScreenActive,
    },
];

fn sample_parsed_permission_prompt() -> PermissionPrompt {
    PermissionPrompt {
        kind: PermissionPromptKind::Command,
        title: "Do you want to proceed?".to_owned(),
        target: Some("Bash command".to_owned()),
        environment: None,
        description: None,
        fields: Vec::new(),
        code: None,
        options: vec![
            PermissionPromptOption {
                key: "1".to_owned(),
                send_bytes: b"1".to_vec(),
                label: "Yes".to_owned(),
                is_default: true,
            },
            PermissionPromptOption {
                key: "2".to_owned(),
                send_bytes: b"2".to_vec(),
                label: "No".to_owned(),
                is_default: false,
            },
        ],
        default_option: Some(0),
    }
}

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
    bytes.map_or(ComposerWriteOutcome::NoWrite, expected_write)
}

fn expected_submit_q(state: PanelAgentState) -> ComposerWriteOutcome {
    match state {
        PanelAgentState::QuestionOpen(form @ QuestionCardForm::MultiSelect { .. }) => {
            plan_question_submit_bytes(AgentKind::Claude, form)
        }
        _ => ComposerWriteOutcome::NoWrite,
    }
}

fn expected_skip_q(state: PanelAgentState) -> Option<&'static [u8]> {
    match state {
        PanelAgentState::QuestionOpen(QuestionCardForm::MultiSelect { tab_count, .. }) => {
            if tab_count > 1 {
                Some(b"\t")
            } else {
                Some(b"\x1b")
            }
        }
        PanelAgentState::QuestionOpen(
            QuestionCardForm::SingleSelect { .. }
            | QuestionCardForm::Review { .. }
            | QuestionCardForm::Queued
            | QuestionCardForm::Fallback,
        )
        | PanelAgentState::PermissionOpen(_)
        | PanelAgentState::OverlayOpen
        | PanelAgentState::WaitingForInput
        | PanelAgentState::Working
        | PanelAgentState::Starting
        | PanelAgentState::Exited
        | PanelAgentState::AlternateScreen => None,
    }
}

fn parse_markdown_write_table() -> (Vec<String>, Vec<Vec<String>>) {
    let doc_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("docs")
        .join("architecture")
        .join("conversation-view.md");
    let text =
        fs::read_to_string(&doc_path).unwrap_or_else(|err| panic!("failed to read {}: {err}", doc_path.display()));
    let section_start = text
        .find("#### Composer PTY write table")
        .expect("conversation-view.md must contain `#### Composer PTY write table`");
    let mut lines = text[section_start..].lines().skip_while(|line| !line.starts_with('|'));
    let header_line = lines.next().expect("write table header line");
    let separator_line = lines.next().expect("write table separator line");
    assert!(
        separator_line.starts_with("|---"),
        "expected Markdown table separator, got: {separator_line}"
    );
    let parse_cells = |line: &str| -> Vec<String> {
        let trimmed = line.trim();
        let inner = trimmed
            .strip_prefix('|')
            .and_then(|rest| rest.strip_suffix('|'))
            .unwrap_or_else(|| panic!("malformed Markdown table row: {line}"));
        inner.split('|').map(|cell| cell.trim().to_owned()).collect()
    };
    let headers = parse_cells(header_line);
    let rows = lines
        .take_while(|line| line.starts_with('|'))
        .map(parse_cells)
        .collect();
    (headers, rows)
}

/// Verify that `docs/architecture/conversation-view.md` and `DECISION_TABLE`
/// stay identical cell for cell, so the documented write table and the code
/// cannot drift apart.
#[test]
fn markdown_write_table_matches_decision_table_and_rule() {
    let (headers, md_rows) = parse_markdown_write_table();
    let expected_headers = [
        "Panel state / card form",
        "Submit text",
        "Stop button",
        "Digits `1`..`9` (empty)",
        "`Esc` / `Ctrl+C` (empty)",
        "`Shift+Tab` (empty)",
        "`Tab` / `Left` / `Right` (empty)",
        "`Enter` (empty)",
        "`Space` (empty)",
        "`Up` / `Down` (empty)",
        "Slash popup",
        "Model control",
    ];
    assert_eq!(headers, expected_headers, "write table header mismatch");
    assert_eq!(
        md_rows.len(),
        DECISION_TABLE.len(),
        "Markdown write table row count differs from DECISION_TABLE"
    );

    for (idx, (md_row, spec)) in md_rows.iter().zip(DECISION_TABLE.iter()).enumerate() {
        let expected_cells = spec.expected_doc_cells();
        assert_eq!(
            md_row.len(),
            expected_cells.len(),
            "row {idx} ({}) column count mismatch",
            spec.doc_label
        );
        for (col, (actual, expected)) in md_row.iter().zip(expected_cells.iter()).enumerate() {
            assert_eq!(
                actual, expected,
                "Markdown table mismatch at row {} ({}), col {} ({})",
                idx, spec.doc_label, col, expected_headers[col]
            );
        }
    }
}

fn assert_submit_rule(
    row: &DocTableRow,
    state: PanelAgentState,
    active_prompt: Option<&PermissionPrompt>,
    label: &str,
) {
    let submit_action = ComposerAction::Submit {
        text: "hello".to_owned(),
        attachments: Vec::new(),
    };
    assert_eq!(state.accepts_free_text(), row.submit.accepts_free_text(), "{label}");
    assert_eq!(state.send_blocked_error(), row.submit.expected_error(), "{label}");

    let submit_outcome =
        plan_composer_action_with_prompt(&submit_action, AgentKind::Claude, state, active_prompt, true);
    match row.submit {
        SubmitRule::PasteDelayedEnter => {
            let ComposerWriteOutcome::Write(plan) = submit_outcome else {
                panic!("expected Write for Submit in {label}, got {submit_outcome:?}");
            };
            assert!(
                plan.initial.starts_with(b"\x1b[200~"),
                "expected bracketed paste in {label}"
            );
            assert!(plan.follow_up.is_some(), "expected delayed Enter in {label}");
        }
        SubmitRule::DigitPasteDelayedEnter => {
            let ComposerWriteOutcome::Write(plan) = submit_outcome else {
                panic!("expected Write for Submit in {label}, got {submit_outcome:?}");
            };
            assert!(
                plan.initial.len() > 1 && plan.initial[0].is_ascii_digit(),
                "expected leading free-text digit in {label}"
            );
            assert!(plan.follow_up.is_some(), "expected delayed Enter in {label}");
        }
        SubmitRule::PasteIfKindQueues => {
            assert_eq!(submit_outcome, plan_in_waiting_state(&submit_action), "{label}");
            assert_working_submit_per_kind(&submit_action, state, label);
        }
        _ => {
            assert_eq!(
                submit_outcome,
                ComposerWriteOutcome::Refused(row.submit.expected_error().expect("error")),
                "expected Refused for Submit in {label}"
            );
        }
    }
}

fn assert_forwarded_keys(
    row: &DocTableRow,
    state: PanelAgentState,
    active_prompt: Option<&PermissionPrompt>,
    label: &str,
) {
    let tab_allowed = row.tab_left_right.allows(state);
    let key_expectations = [
        (ForwardedKey::Esc, row.esc_ctrl_c),
        (ForwardedKey::CtrlC, row.esc_ctrl_c),
        (ForwardedKey::ShiftTab, row.shift_tab),
        (ForwardedKey::Tab, tab_allowed),
        (ForwardedKey::Enter, row.enter_empty),
        (ForwardedKey::Space, row.space_empty),
        (ForwardedKey::ArrowUp, row.up_down.forwards_to_pty()),
        (ForwardedKey::ArrowDown, row.up_down.forwards_to_pty()),
        (ForwardedKey::ArrowLeft, tab_allowed),
        (ForwardedKey::ArrowRight, tab_allowed),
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
            plan_forwarded_key(key, state),
            expected,
            "ForwardKey({key:?}) in {label}"
        );
        // Enter submits a multi-select card. It never ticks the option below the cursor.
        let expected = match state {
            PanelAgentState::QuestionOpen(QuestionCardForm::MultiSelect { .. }) if key == ForwardedKey::Enter => {
                expected_submit_q(state)
            }
            _ => expected,
        };
        assert_eq!(
            plan_composer_action_with_prompt(
                &ComposerAction::ForwardKey(key),
                AgentKind::Claude,
                state,
                active_prompt,
                true,
            ),
            expected,
            "plan_composer_action_with_prompt(ForwardKey({key:?})) in {label}"
        );
    }
}

/// Exhaustive table test covering every cell of (`PanelAgentState` x Action/Key).
#[test]
fn decision_table_covers_every_state_and_key_cell() {
    let parsed_prompt = sample_parsed_permission_prompt();

    for row in DECISION_TABLE {
        for &state in row.states {
            let label = format!("{} [{state:?}]", row.doc_label);
            let active_prompt = matches!(
                state,
                PanelAgentState::PermissionOpen(PermissionPromptForm::Parsed { .. })
            )
            .then_some(&parsed_prompt);

            assert_submit_rule(row, state, active_prompt, &label);

            assert_eq!(
                plan_composer_action_with_prompt(
                    &ComposerAction::Interrupt,
                    AgentKind::Claude,
                    state,
                    active_prompt,
                    true,
                ),
                expected_write(row.stop.claude_bytes()),
                "Stop(Claude) in {label}"
            );
            assert_eq!(
                plan_composer_action_with_prompt(
                    &ComposerAction::Interrupt,
                    AgentKind::Grok,
                    state,
                    active_prompt,
                    true,
                ),
                expected_write(row.stop.grok_bytes()),
                "Stop(Grok) in {label}"
            );

            let (expected_q_digit, expected_perm_digit) = match row.digits {
                DigitRule::NoWrite => (None, None),
                DigitRule::PermissionSendBytes => (Some(b"1".as_slice()), Some(b"1".as_slice())),
                DigitRule::QuestionOptionDigit => (Some(b"1".as_slice()), None),
            };
            assert_eq!(
                plan_composer_action_with_prompt(
                    &ComposerAction::AnswerQuestion { option: 0 },
                    AgentKind::Claude,
                    state,
                    active_prompt,
                    true,
                ),
                expected_opt(expected_q_digit),
                "AnswerQuestion(0) in {label}"
            );
            assert_eq!(
                plan_composer_action_with_prompt(
                    &ComposerAction::AnswerPermission { option: 0 },
                    AgentKind::Claude,
                    state,
                    active_prompt,
                    true,
                ),
                expected_opt(expected_perm_digit),
                "AnswerPermission(0) in {label}"
            );

            assert_eq!(
                plan_composer_action(&ComposerAction::SubmitQuestion, AgentKind::Claude, state, true),
                expected_submit_q(state),
                "SubmitQuestion in {label}"
            );
            assert_eq!(
                plan_composer_action(&ComposerAction::SkipQuestion, AgentKind::Claude, state, true),
                expected_opt(expected_skip_q(state)),
                "SkipQuestion in {label}"
            );

            assert_forwarded_keys(row, state, active_prompt, &label);

            assert_eq!(state.allows_slash_popup(), row.slash_popup, "Slash popup in {label}");
            assert_model_control_rule(row, state, active_prompt, &label);
        }
    }
}

fn assert_model_control_rule(
    row: &DocTableRow,
    state: PanelAgentState,
    active_prompt: Option<&PermissionPrompt>,
    label: &str,
) {
    assert_eq!(
        state.allows_model_control(),
        matches!(row.model_control, ModelControlRule::PasteDelayedEnter),
        "allows_model_control mismatch in {label}"
    );
    for kind in [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Agy,
        AgentKind::OpenCode,
        AgentKind::KiloCode,
        AgentKind::Pi,
        AgentKind::Grok,
    ] {
        for bp in [true, false] {
            let outcome =
                plan_composer_action_with_prompt(&ComposerAction::OpenModelPicker, kind, state, active_prompt, bp);
            assert_eq!(
                outcome,
                ComposerWriteOutcome::NoWrite,
                "OpenModelPicker({kind:?}, bp={bp}) must never write to the PTY in {label}"
            );
            assert_eq!(
                plan_composer_action_with_prompt(&ComposerAction::ClearContext, kind, state, active_prompt, bp),
                ComposerWriteOutcome::NoWrite,
                "ClearContext({kind:?}, bp={bp}) must never write through the composer plan in {label}"
            );
            let select_outcome = plan_composer_action_with_prompt(
                &ComposerAction::SelectModel {
                    model_id: "claude-sonnet-5-5".into(),
                    effort: String::new(),
                },
                kind,
                state,
                active_prompt,
                bp,
            );
            match row.model_control.expected_error() {
                None => assert_eq!(
                    select_outcome,
                    ComposerWriteOutcome::NoWrite,
                    "SelectModel({kind:?}) in {label} delegates to decide_model_switch"
                ),
                Some(err) => assert_eq!(
                    select_outcome,
                    ComposerWriteOutcome::Refused(err.clone()),
                    "SelectModel({kind:?}) must refuse with {err:?} in {label}"
                ),
            }
        }
    }
}
