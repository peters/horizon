use std::fs;
use std::path::PathBuf;

use horizon_conversation::ForwardedKey;

use super::composer_table::{DECISION_TABLE, TabNavRule};
use crate::panel::conversation::composer::{
    ComposerKeyClass, ComposerKeyRule, ComposerKeyWrite, ComposerWriteOutcome, plan_composer_key_rule,
    plan_forwarded_key,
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

            let tab = plan_composer_key_rule(ComposerKeyClass::Tab, state);
            let arrows = plan_composer_key_rule(ComposerKeyClass::ArrowLeftRight, state);
            let expected_tab_cell = match spec.tab_left_right {
                TabNavRule::IfTabsGtOne => "`W/C/N` if `tabs > 1`, else `-/C/N`",
                TabNavRule::NoWrite if tab == arrows => format_key_rule_cell(tab),
                TabNavRule::NoWrite => "`-/P/D` (`Tab`), `-/P/N` (arrows)",
            };

            let expected_cells = [
                spec.doc_label,
                format_key_rule_cell(plan_composer_key_rule(ComposerKeyClass::SubmitText, state)),
                format_key_rule_cell(plan_composer_key_rule(ComposerKeyClass::ShiftEnterEmpty, state)),
                format_key_rule_cell(plan_composer_key_rule(ComposerKeyClass::OptionKey, state)),
                format_key_rule_cell(esc),
                format_key_rule_cell(plan_composer_key_rule(ComposerKeyClass::ShiftTab, state)),
                expected_tab_cell,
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

            // Whenever option keys are active, a non-whitespace draft must visibly say they are off.
            if state.has_option_keys() {
                let draft_hint = state
                    .composer_hint_for_draft(true)
                    .unwrap_or_else(|| panic!("expected draft hint in {label}"));
                assert!(
                    draft_hint.contains("Option keys off"),
                    "draft hint must explicitly say option keys are off in {label}, got {draft_hint:?}"
                );
            } else {
                assert_eq!(
                    state.composer_hint_for_draft(true),
                    state.composer_hint(),
                    "states without option keys must keep their normal hint in {label}"
                );
            }
        }
    }
}
