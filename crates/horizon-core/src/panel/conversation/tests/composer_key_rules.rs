use std::fs;
use std::path::PathBuf;

use horizon_conversation::{AgentKind, ForwardedKey, PermissionPromptForm};

use super::composer_table::{DECISION_TABLE, DigitRule, TabNavRule};
use crate::panel::conversation::composer::{
    CardNoticeTone, ComposerKeyClass, ComposerKeyRule, ComposerKeyWrite, ComposerLastSendResult, ComposerWriteOutcome,
    PanelAgentState, plan_composer_key_rule, plan_composer_messages, plan_composer_submit_rule, plan_forwarded_key,
};

fn format_key_rule_cell(rule: ComposerKeyRule) -> &'static str {
    match (rule.terminal_write, rule.consume, rule.may_change_draft) {
        (ComposerKeyWrite::Write, true, true) => "`W/C/D`",
        (ComposerKeyWrite::Write, true, false) => "`W/C/N`",
        (ComposerKeyWrite::Refuse, true, false) => "`R/C/N`",
        (ComposerKeyWrite::NoWrite, true, true) => "`-/C/D`",
        (ComposerKeyWrite::NoWrite, true, false) => "`-/C/N`",
        (ComposerKeyWrite::NoWrite, false, true) => "`-/P/D`",
        (ComposerKeyWrite::NoWrite, false, false) => "`-/P/N`",
        other => panic!("unexpected ComposerKeyRule combination: {other:?}"),
    }
}

/// The `SubmitText` cell. A state with one rule for each agent kind shows that
/// rule. `Working` names the kinds that take a message during a turn.
fn submit_cell_per_kind(state: PanelAgentState) -> String {
    let default_cell = format_key_rule_cell(plan_composer_submit_rule(state, None));
    let differing = [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::OpenCode,
        AgentKind::Agy,
        AgentKind::KiloCode,
        AgentKind::Pi,
        AgentKind::Grok,
    ]
    .into_iter()
    .filter(|kind| format_key_rule_cell(plan_composer_submit_rule(state, Some(*kind))) != default_cell)
    .collect::<Vec<_>>();
    if differing.is_empty() {
        return default_cell.to_owned();
    }
    assert_eq!(
        differing,
        [
            AgentKind::Claude,
            AgentKind::Codex,
            AgentKind::OpenCode,
            AgentKind::Agy,
            AgentKind::KiloCode,
            AgentKind::Pi,
            AgentKind::Grok,
        ]
    );
    let cell = format_key_rule_cell(plan_composer_submit_rule(state, Some(AgentKind::Claude)));
    format!("{cell} for agent panels, else {default_cell}")
}

fn parse_markdown_table_under(heading: &str) -> (Vec<String>, Vec<Vec<String>>) {
    let doc_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("docs")
        .join("architecture")
        .join("conversation-view.md");
    let text =
        fs::read_to_string(&doc_path).unwrap_or_else(|err| panic!("failed to read {}: {err}", doc_path.display()));
    let section_start = text
        .find(heading)
        .unwrap_or_else(|| panic!("conversation-view.md must contain `{heading}`"));
    let mut lines = text[section_start..].lines().skip_while(|line| !line.starts_with('|'));
    let header_line = lines.next().expect("table header line");
    let separator_line = lines.next().expect("table separator line");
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

fn tab_nav_cell(rule: TabNavRule, state: PanelAgentState) -> &'static str {
    let tab = plan_composer_key_rule(ComposerKeyClass::Tab, state);
    let arrows = plan_composer_key_rule(ComposerKeyClass::ArrowLeftRight, state);
    match rule {
        TabNavRule::IfTabsGtOne => "`W/C/N` if `tabs > 1`, else `-/C/N`",
        TabNavRule::NoWrite if tab == arrows => format_key_rule_cell(tab),
        TabNavRule::NoWrite => "`-/P/D` (`Tab`), `-/P/N` (arrows)",
    }
}

/// Exhaustive check of the three-column (`write / consume / draft`) key-rule
/// table against `docs/architecture/conversation-view.md`, `DECISION_TABLE`,
/// and `plan_forwarded_key`.
#[test]
fn three_column_key_rule_table_matches_doc_and_write_rules() {
    let (headers, md_rows) = parse_markdown_table_under("#### Composer key consumption and draft-change rules");
    let expected_headers = [
        "Panel state / card form",
        "`SubmitText`",
        "`ShiftEnterEmpty`",
        "`OptionKey`",
        "`Esc` / `CtrlC`",
        "`ShiftTab`",
        "`Tab` / `Left` / `Right`",
        "`EnterEmpty`",
        "`SpaceEmpty`",
        "`ArrowUpDown`",
        "`WhitespaceOnlyInput`",
        "`DraftEdit`",
    ];
    assert_eq!(headers, expected_headers, "3-column key-rule table header mismatch");
    assert_eq!(
        md_rows.len(),
        DECISION_TABLE.len(),
        "3-column key-rule table row count differs from DECISION_TABLE"
    );

    for (idx, (md_row, spec)) in md_rows.iter().zip(DECISION_TABLE.iter()).enumerate() {
        assert_eq!(md_row[0], spec.doc_label, "row {idx} label mismatch");
        for &state in spec.states {
            let label = format!("{} [{state:?}]", spec.doc_label);

            let esc = plan_composer_key_rule(ComposerKeyClass::Esc, state);
            let ctrl_c = plan_composer_key_rule(ComposerKeyClass::CtrlC, state);
            assert_eq!(esc, ctrl_c, "Esc and CtrlC rules must match in {label}");

            let expected_submit_cell = submit_cell_per_kind(state);
            let expected_cells = [
                spec.doc_label,
                expected_submit_cell.as_str(),
                format_key_rule_cell(plan_composer_key_rule(ComposerKeyClass::ShiftEnterEmpty, state)),
                format_key_rule_cell(plan_composer_key_rule(ComposerKeyClass::OptionKey, state)),
                format_key_rule_cell(esc),
                format_key_rule_cell(plan_composer_key_rule(ComposerKeyClass::ShiftTab, state)),
                tab_nav_cell(spec.tab_left_right, state),
                format_key_rule_cell(plan_composer_key_rule(ComposerKeyClass::EnterEmpty, state)),
                format_key_rule_cell(plan_composer_key_rule(ComposerKeyClass::SpaceEmpty, state)),
                format_key_rule_cell(plan_composer_key_rule(ComposerKeyClass::ArrowUpDown, state)),
                format_key_rule_cell(plan_composer_key_rule(ComposerKeyClass::WhitespaceOnlyInput, state)),
                format_key_rule_cell(plan_composer_key_rule(ComposerKeyClass::DraftEdit, state)),
            ];
            for (col, (actual, expected)) in md_row.iter().zip(expected_cells.iter()).enumerate() {
                assert_eq!(
                    actual, expected,
                    "3-column table mismatch at row {idx} ({label}), col {col} ({})",
                    expected_headers[col]
                );
            }

            // Column 1 must always agree with `plan_forwarded_key`.
            for forwarded in [
                ForwardedKey::Esc,
                ForwardedKey::CtrlC,
                ForwardedKey::ShiftTab,
                ForwardedKey::Tab,
                ForwardedKey::ArrowLeft,
                ForwardedKey::ArrowRight,
                ForwardedKey::Enter,
                ForwardedKey::Space,
                ForwardedKey::ArrowUp,
                ForwardedKey::ArrowDown,
            ] {
                let rule = plan_composer_key_rule(ComposerKeyClass::from_forwarded(forwarded), state);
                let writes = matches!(plan_forwarded_key(forwarded, state), ComposerWriteOutcome::Write(_));
                assert_eq!(
                    rule.terminal_write == ComposerKeyWrite::Write,
                    writes,
                    "plan_composer_key_rule and plan_forwarded_key diverged for {forwarded:?} in {label}"
                );
            }

            // Whenever option keys are active, a non-whitespace draft must visibly say they are off
            // on the card without repeating it in the action-row hint.
            let empty_msgs = plan_composer_messages(state, None, false, ComposerLastSendResult::None);
            let draft_msgs = plan_composer_messages(state, None, true, ComposerLastSendResult::None);
            if state.has_option_keys() {
                let (card_text, _) = draft_msgs
                    .card_notice
                    .unwrap_or_else(|| panic!("expected card notice when draft has text in {label}"));
                assert!(
                    card_text.contains("Option keys off"),
                    "card notice must explicitly say option keys are off in {label}, got {card_text:?}"
                );
                assert_eq!(
                    draft_msgs.action_row_hint, None,
                    "action-row hint must not repeat card notice in {label}"
                );
            } else {
                let mut expected = empty_msgs;
                if state == PanelAgentState::Working {
                    assert_eq!(empty_msgs.action_row_hint, Some("Agent is working · Esc interrupts"));
                    expected.action_row_hint = Some("Not queued · Support unknown");
                }
                assert_eq!(draft_msgs, expected, "unexpected draft guidance in {label}");
            }
        }
    }
}

/// Phrases that represent distinct user instructions; no two simultaneously
/// visible strings in any state may both contain the same instruction phrase.
const SHARED_INSTRUCTION_CONCEPTS: &[&str] = &[
    "option keys off",
    "open terminal view",
    "choose an option",
    "choose options",
    "not recognized",
    "enter sends",
    "esc cancels",
    "clear draft",
    "click an option",
    "waiting for",
];

fn assert_no_two_visible_strings_say_the_same_thing(visible: &[(&str, String)], label: &str) {
    for (i, (slot_a, text_a)) in visible.iter().enumerate() {
        let lower_a = text_a.to_ascii_lowercase();
        for (slot_b, text_b) in &visible[i + 1..] {
            let lower_b = text_b.to_ascii_lowercase();
            assert!(
                !lower_a.contains(&lower_b) && !lower_b.contains(&lower_a),
                "visible slots {slot_a}={text_a:?} and {slot_b}={text_b:?} duplicate each other in {label}"
            );
            for concept in SHARED_INSTRUCTION_CONCEPTS {
                assert!(
                    !(lower_a.contains(concept) && lower_b.contains(concept)),
                    "visible slots {slot_a}={text_a:?} and {slot_b}={text_b:?} both repeat {concept:?} in {label}"
                );
            }
        }
    }
}

fn assert_visible_messages_for_cell(
    row: &super::composer_table::DocTableRow,
    state: PanelAgentState,
    has_draft: bool,
    last_send_result: ComposerLastSendResult,
) {
    let label = format!(
        "{} [{state:?}] draft={has_draft} last_send={last_send_result:?}",
        row.doc_label
    );
    let msgs = plan_composer_messages(state, None, has_draft, last_send_result);

    assert!(!msgs.placeholder.is_empty(), "placeholder must be non-empty in {label}");

    let keeps_key_help =
        matches!(state, PanelAgentState::QuestionOpen(_)) && last_send_result == ComposerLastSendResult::RefusedAction;
    let active_guidance_count = usize::from(msgs.card_notice.is_some() && !keeps_key_help)
        + usize::from(msgs.show_inline_refusal)
        + usize::from(msgs.action_row_hint.is_some());
    assert!(
        active_guidance_count <= 1,
        "expected at most 1 guidance/refusal message in {label}, got {msgs:?}"
    );

    let expected_inline_refusal = match last_send_result {
        ComposerLastSendResult::None => false,
        ComposerLastSendResult::RefusedSend => {
            has_draft && !matches!(state, PanelAgentState::Starting | PanelAgentState::Exited)
        }
        ComposerLastSendResult::RefusedAction => !matches!(state, PanelAgentState::Starting | PanelAgentState::Exited),
    };
    assert_eq!(
        msgs.show_inline_refusal, expected_inline_refusal,
        "inline refusal visibility must follow total rule in {label}"
    );
    if expected_inline_refusal {
        let expected_notice = if keeps_key_help {
            plan_composer_messages(state, None, has_draft, ComposerLastSendResult::None).card_notice
        } else {
            None
        };
        assert_eq!(
            msgs.card_notice, expected_notice,
            "only a question card keeps its card_notice beside a refusal in {label}"
        );
        assert_eq!(
            msgs.action_row_hint, None,
            "active refusal must replace action_row_hint in {label}"
        );
    }

    let mut visible: Vec<(&str, String)> = Vec::new();
    if !has_draft {
        visible.push(("placeholder", msgs.placeholder.to_owned()));
    }
    if let Some((card_text, _)) = msgs.card_notice {
        assert!(!card_text.is_empty(), "card_notice must be non-empty in {label}");
        visible.push(("card_notice", card_text.to_owned()));
    }
    if let Some(hint_text) = msgs.action_row_hint {
        assert!(!hint_text.is_empty(), "action_row_hint must be non-empty in {label}");
        visible.push(("action_row_hint", hint_text.to_owned()));
    }
    if msgs.show_inline_refusal
        && !keeps_key_help
        && let Some(err) = state.send_blocked_error()
    {
        visible.push(("inline_refusal", err.to_string()));
    }

    assert_no_two_visible_strings_say_the_same_thing(&visible, &label);

    for (slot, text) in &visible {
        if *slot == "inline_refusal" {
            continue;
        }
        let lower = text.to_ascii_lowercase();
        if text.contains("Enter sends") {
            assert!(
                state.can_send() && row.submit.accepts_free_text(),
                "{slot} promises Enter sends when submit is refused in {label}: {text:?}"
            );
        }
        if text.contains("Esc") {
            assert!(
                row.esc_ctrl_c
                    && matches!(
                        plan_forwarded_key(ForwardedKey::Esc, state),
                        ComposerWriteOutcome::Write(_)
                    ),
                "{slot} promises Esc when Esc writes nothing in {label}: {text:?}"
            );
        }
        if lower.contains("option") && !lower.contains("option keys off") {
            assert_ne!(
                row.digits,
                DigitRule::NoWrite,
                "{slot} tells user to choose an option when options write nothing in {label}: {text:?}"
            );
        }
    }
}

/// Exhaustive table test verifying that `plan_composer_messages` covers every
/// state in `DECISION_TABLE` across all `(has_non_whitespace_draft,
/// refusal_active)` combinations, shows at most one guidance/refusal message
/// at a time, lets a refused Enter replace (not add to) the card/hint notice,
/// agrees with the write rule, and never shows two visible strings that say
/// the same thing.
#[test]
fn visible_messages_table_matches_write_rule_and_never_duplicates() {
    for row in DECISION_TABLE {
        for &state in row.states {
            for has_draft in [false, true] {
                for last_send_result in [
                    ComposerLastSendResult::None,
                    ComposerLastSendResult::RefusedSend,
                    ComposerLastSendResult::RefusedAction,
                ] {
                    assert_visible_messages_for_cell(row, state, has_draft, last_send_result);
                }
            }
        }
    }

    // Spot-check the exact permission-card transitions:
    let parsed = PanelAgentState::PermissionOpen(PermissionPromptForm::Parsed {
        option_count: 3,
        has_default: true,
    });
    let empty_parsed = plan_composer_messages(parsed, None, false, ComposerLastSendResult::None);
    assert_eq!(empty_parsed.card_notice, None);
    assert_eq!(
        empty_parsed.action_row_hint,
        Some("Choose an option above · Esc cancels")
    );
    assert!(!empty_parsed.show_inline_refusal);

    let draft_parsed = plan_composer_messages(parsed, None, true, ComposerLastSendResult::None);
    assert_eq!(
        draft_parsed.card_notice,
        Some((
            "Option keys off while draft has text · clear draft to use keys or click an option",
            CardNoticeTone::Warning
        ))
    );
    assert_eq!(draft_parsed.action_row_hint, None);
    assert!(!draft_parsed.show_inline_refusal);

    let refused_parsed = plan_composer_messages(parsed, None, true, ComposerLastSendResult::RefusedSend);
    assert_eq!(refused_parsed.card_notice, None);
    assert_eq!(refused_parsed.action_row_hint, None);
    assert!(refused_parsed.show_inline_refusal);

    // Empty field with RefusedSend must never show inline refusal in any state.
    let empty_refused = plan_composer_messages(
        PanelAgentState::Working,
        None,
        false,
        ComposerLastSendResult::RefusedSend,
    );
    assert!(!empty_refused.show_inline_refusal);

    let unknown = PanelAgentState::PermissionOpen(PermissionPromptForm::Unknown);
    let empty_unknown = plan_composer_messages(unknown, None, false, ComposerLastSendResult::None);
    assert_eq!(
        empty_unknown.card_notice,
        Some(("Open Terminal view to respond to this prompt.", CardNoticeTone::Body))
    );
    assert_eq!(empty_unknown.action_row_hint, None);
    assert_eq!(empty_unknown.placeholder, "Prompt not recognized");
}

#[test]
fn working_guidance_says_enter_sends_for_all_agents_and_refuses_when_unsupported() {
    let working = PanelAgentState::Working;
    for (kind, takes) in [
        (Some(AgentKind::Claude), true),
        (Some(AgentKind::Codex), true),
        (Some(AgentKind::Agy), true),
        (Some(AgentKind::OpenCode), true),
        (Some(AgentKind::KiloCode), true),
        (Some(AgentKind::Pi), true),
        (Some(AgentKind::Grok), true),
        (None, false),
    ] {
        assert_eq!(working.can_send_to(kind), takes, "{kind:?}");
        let draft = plan_composer_messages(working, kind, true, ComposerLastSendResult::None);
        let hint = draft.action_row_hint.expect("guidance");
        assert_eq!(hint.contains("Enter sends"), takes, "{kind:?}: {hint}");
        let rule = plan_composer_submit_rule(working, kind);
        let waiting = plan_composer_submit_rule(PanelAgentState::WaitingForInput, kind);
        assert_eq!(rule == waiting, takes, "{kind:?}");
        for state in [
            PanelAgentState::OverlayOpen,
            PanelAgentState::PermissionOpen(PermissionPromptForm::Unknown),
            PanelAgentState::Exited,
        ] {
            assert!(!state.can_send_to(kind), "{state:?} {kind:?}");
        }
    }
}
