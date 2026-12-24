//! Typed permission and approval prompt model for the conversation view.
//!
//! Permission prompts are untrusted terminal output. Every field is bounded by
//! [`super::DocumentLimits`], and [`escape_untrusted_display_text`] renders
//! control, bidi, and invisible formatting characters as visible escapes so a
//! harmful command can never be disguised.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

/// Classification of a detected permission or approval prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PermissionPromptKind {
    /// Approval to run a shell or tool command.
    Command,
    /// Approval to edit or create a file, optionally with a diff preview.
    Edit,
    /// Approval to proceed with a proposed plan.
    Plan,
    /// Startup workspace or folder trust confirmation.
    TrustFolder,
    /// General tool or confirmation prompt (for example a model-switch check).
    Tool,
    /// Interactive menu, picker, or dialog of the agent's own UI that the
    /// conversation view does not model (for example `/model` or `/status`).
    /// Not a permission prompt; blocks free-text submission and offers Terminal view.
    AgentOverlay,
    /// A prompt-like tail was detected, but its exact format is unrecognized.
    /// The composer refuses free-text submission and offers Terminal view.
    Unknown,
}

/// Bounded command or diff preview attached to a [`PermissionPrompt`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionPromptCode {
    /// Optional language tag for syntax or diff highlighting (for example
    /// `"bash"` or `"diff"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Exact bounded command or diff text.
    pub text: String,
    /// Whether the source terminal lines were truncated at the size or line cap.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

/// One selectable option on a [`PermissionPrompt`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionPromptOption {
    /// Short key label shown on the option button (for example `"1"`).
    pub key: String,
    /// Exact terminal bytes sent when the person chooses this option.
    pub send_bytes: Vec<u8>,
    /// Human-readable option label.
    pub label: String,
    /// Whether this option is currently highlighted as the default choice.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_default: bool,
}

/// One named key-value field attached to a structured [`PermissionPrompt`]
/// (for example `url` and `prompt` on a web-fetch approval card).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionPromptField {
    /// Short field label (for example `"url"` or `"prompt"`).
    pub label: String,
    /// Field value shown beside or below the label.
    pub value: String,
}

/// Typed permission or approval prompt waiting for a person's decision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionPrompt {
    /// Prompt category.
    pub kind: PermissionPromptKind,
    /// Short heading or question title.
    pub title: String,
    /// Optional target summary (tool name, file path, or subtitle).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// Optional execution environment label shown as a quiet metadata field
    /// outside the command block (for example `"local"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    /// Optional agent-supplied description shown outside the command block in prose style.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Structured key-value fields (for example `url` and `prompt` on a fetch card).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<PermissionPromptField>,
    /// Optional command, diff, or plan preview.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<PermissionPromptCode>,
    /// Selectable options with their keys and exact terminal bytes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<PermissionPromptOption>,
    /// Zero-based index of the default (highlighted) option in `options`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_option: Option<usize>,
}

impl PermissionPrompt {
    /// Display label for a complete open form. It confers no input permission.
    pub const TERMINAL_QUESTION_TITLE: &str = "Question in Terminal";

    /// The reader marks a complete terminal form this way for display only.
    #[must_use]
    pub fn is_terminal_question(&self) -> bool {
        self.kind == PermissionPromptKind::Unknown
            && self.title == Self::TERMINAL_QUESTION_TITLE
            && self.options.is_empty()
            && self.default_option.is_none()
    }

    /// The label of the plan option that is a text field in Claude Code.
    pub(crate) const PLAN_CHANGE_LABEL: &str = "Tell Claude what to change";

    /// Whether the choice of `option` needs the terminal. The last option of a
    /// Claude Code plan does not answer: it moves the cursor to a text field.
    /// While the cursor is in that field, each key is text for the field.
    #[must_use]
    pub fn choice_needs_terminal(&self, option: usize) -> bool {
        self.is_plan_change(option) || self.cursor_is_in_plan_change()
    }

    /// Whether the cursor of the agent program is in the text field of a plan.
    #[must_use]
    pub fn cursor_is_in_plan_change(&self) -> bool {
        self.default_option.is_some_and(|option| self.is_plan_change(option))
    }

    fn is_plan_change(&self, option: usize) -> bool {
        self.kind == PermissionPromptKind::Plan
            && self
                .options
                .get(option)
                .is_some_and(|option| option.label.trim().eq_ignore_ascii_case(Self::PLAN_CHANGE_LABEL))
    }
}

/// Whether `ch` is a control, bidi override, or invisible formatting character
/// that could disguise command text in a permission prompt.
#[must_use]
pub const fn is_deceptive_display_char(ch: char) -> bool {
    let code = ch as u32;
    if ch == '\n' || ch == '\t' {
        return false;
    }
    matches!(
        code,
        0x00..=0x1F
            | 0x7F
            | 0x80..=0x9F
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2069
            | 0xFEFF
    )
}

/// Render untrusted permission-prompt text with control, bidi, and invisible
/// formatting characters replaced by visible escapes (`\xNN` or `\u{XXXX}`).
///
/// Ordinary printable Unicode text, `\n`, and `\t` are preserved verbatim so
/// the person reads the exact command or diff before approving it.
#[must_use]
pub fn escape_untrusted_display_text(text: &str) -> String {
    if !text.chars().any(is_deceptive_display_char) {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len() + 16);
    for ch in text.chars() {
        if is_deceptive_display_char(ch) {
            let code = ch as u32;
            if code <= 0xFF {
                let _ = write!(out, "\\x{code:02x}");
            } else {
                let _ = write!(out, "\\u{{{code:04X}}}");
            }
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_plain_command_and_escapes_control_and_bidi_chars() {
        assert_eq!(escape_untrusted_display_text("rm -rf build_dir"), "rm -rf build_dir");
        assert_eq!(escape_untrusted_display_text("echo ok\n\t# next"), "echo ok\n\t# next");
        let tricky = "git status\x1b[31m\u{202E}rm -rf /\u{200B}\r";
        assert_eq!(
            escape_untrusted_display_text(tricky),
            "git status\\x1b[31m\\u{202E}rm -rf /\\u{200B}\\x0d"
        );
    }
}
