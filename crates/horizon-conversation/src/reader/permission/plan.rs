//! The plan approval of Claude Code.

use super::NumberedOption;
use super::body::is_dashed_rule;
use super::rows::label_column;
use crate::model::PermissionPrompt;
use crate::reader::common::trim_spaces;

/// The hint that Claude Code draws directly below the text field of a plan.
const CHANGE_FIELD_HINT: &str = "shift+tab to approve with this feedback";

/// Gives the text field of a plan its name back. Claude Code draws the text of
/// the person in the place of the name, so only the hint below it is constant.
/// The text and the hint wrap to rows that start at the column of the label.
/// The first option proves the form also when the terminal is too short for the
/// rows above it.
pub(super) fn name_change_field(options: &mut [NumberedOption], tail: &[String]) {
    let [first, .., field] = options else {
        return;
    };
    if !PermissionPrompt::is_plan_answer(&first.label) {
        return;
    }
    let Some(column) = label_column(&tail[field.line_idx]) else {
        return;
    };
    let indent = " ".repeat(column);
    let below: Vec<&str> = tail[field.line_idx + 1..]
        .iter()
        .map_while(|row| row.strip_prefix(&indent))
        .map(trim_spaces)
        .take_while(|row| !row.is_empty())
        .collect();
    if (0..below.len()).any(|row| below[row..].join(" ") == CHANGE_FIELD_HINT) {
        PermissionPrompt::PLAN_CHANGE_LABEL.clone_into(&mut field.label);
    }
}

/// Match only the structurally proved Claude Code plan-approval forms so body
/// text inside a Bash command, diff, or tool payload can never reclassify the
/// card into Plan approval and rewrite the command as Markdown prose.
pub(super) fn is_claude_plan_prompt(title_lower: &str, non_border: &[&str], options: &[NumberedOption]) -> bool {
    if !has_claude_plan_options(options) {
        return false;
    }
    let non_empty: Vec<&str> = non_border.iter().copied().filter(|l| !l.trim().is_empty()).collect();

    // Short plan prompt without an inline plan preview body.
    if non_empty.is_empty() {
        return title_lower == "ready to code?";
    }

    // Recorded full plan approval form:
    //   Ready to code?
    //   Here is Claude's plan:
    //   ╌╌╌...╌╌╌
    //   <plan markdown>
    //   ╌╌╌...╌╌╌
    //   Would you like to proceed?
    if title_lower != "would you like to proceed?" || non_empty.len() < 4 {
        return false;
    }
    let header_ok = trim_spaces(non_empty[0]).eq_ignore_ascii_case("ready to code?")
        && trim_spaces(non_empty[1]).eq_ignore_ascii_case("here is claude's plan:");
    let rules_ok = is_dashed_rule(non_empty[2]) && non_empty.last().is_some_and(|last| is_dashed_rule(last));
    header_ok && rules_ok
}

fn has_claude_plan_options(options: &[NumberedOption]) -> bool {
    if options.len() < 2 {
        return false;
    }
    options.iter().any(|option| {
        PermissionPrompt::is_plan_answer(&option.label) || PermissionPrompt::is_plan_change(&option.label)
    })
}
