//! The plan approval of Claude Code.

use super::NumberedOption;
use super::body::is_dashed_rule;
use crate::model::PermissionPrompt;
use crate::reader::common::trim_spaces;

/// The hint that Claude Code draws below the text field of a plan.
const CHANGE_FIELD_HINT: &str = "shift+tab to approve with";

/// Gives the text field of a plan its name back. Claude Code draws the text of
/// the person in the place of the name, so only the hint below it is constant.
pub(super) fn name_change_field(options: &mut [NumberedOption], tail: &[String]) {
    if let Some(field) = options.last_mut()
        && tail[field.line_idx + 1..]
            .iter()
            .any(|row| trim_spaces(row).starts_with(CHANGE_FIELD_HINT))
    {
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
    options.iter().any(|opt| {
        let lower = trim_spaces(&opt.label).to_lowercase();
        lower == "yes, and use auto mode"
            || lower == "yes, manually approve edits"
            || lower == "yes, auto-accept edits"
            || lower == "no, keep planning"
            || lower.eq_ignore_ascii_case(PermissionPrompt::PLAN_CHANGE_LABEL)
            || lower.starts_with("yes, clear context")
            || lower.starts_with("yes, and bypass permissions")
    })
}
