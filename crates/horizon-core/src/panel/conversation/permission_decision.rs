//! The keys of **Allow** and **Deny** below an agent panel (SYNC-28).
//!
//! The buttons come from a hook, and the screen can change before the click arrives. The home therefore reads
//! the live terminal first. Without an open permission prompt no key goes to the agent. **Deny** is Escape and
//! never depends on the marked row. **Allow** is the digit of the one option that permits only this request. A
//! prompt without exactly one such option gets no key, and the person chooses in the terminal. Neither does a tool of
//! an MCP server or a web search: the notice beside the buttons does not show what the person would allow.

use std::hash::{DefaultHasher, Hash, Hasher};

use horizon_conversation::reader::input_field::{AgentInputField, extract_agent_controls};
use horizon_conversation::{AgentKind, ConversationDocument, PermissionPrompt, PermissionPromptKind};

use super::{ConversationScrollTracker, PanelAgentState, active_permission, derive_agent_state};
use crate::{PanelKind, SyncTerminalHandle};

pub const PERMISSION_PROMPT_CLOSED: &str = "the permission prompt is no longer open";
pub const PERMISSION_NEEDS_TERMINAL: &str =
    "this prompt has no option that allows only this request; choose in the terminal";

/// The notice of a tool of an MCP server does not name the tool or show its arguments.
pub const PERMISSION_NOT_SHOWN: &str = "this notice does not show the whole request; choose in the terminal";

/// Escape refuses the request whatever row is marked, and no Enter follows it.
pub const PERMISSION_DENY_KEY: &[u8] = b"\x1b";

/// Option words that give more than this one request.
const WIDER_WORDS: [&str; 11] = [
    "always", "again", "all", "auto", "bypass", "every", "future", "mode", "remember", "session", "settings",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionDecision {
    Allow,
    Deny,
}

/// The agents whose permission keys were checked with the real program. The others get no buttons.
#[must_use]
pub const fn permission_keys_are_known(kind: PanelKind) -> bool {
    matches!(kind, PanelKind::Claude | PanelKind::Codex | PanelKind::Agy)
}

/// The live screen of an agent, read from one copy of its terminal.
pub(crate) struct LiveAgentScreen {
    pub(crate) document: Option<ConversationDocument>,
    pub(crate) state: PanelAgentState,
    pub(crate) field: AgentInputField,
}

impl LiveAgentScreen {
    pub(crate) fn read(kind: AgentKind, terminal: &SyncTerminalHandle) -> Self {
        let snapshot = terminal.extract_conversation_snapshot(&mut ConversationScrollTracker::default());
        let is_alternate_screen = snapshot.is_alternate_screen();
        let (document, field) = if is_alternate_screen {
            (None, AgentInputField::Unavailable)
        } else {
            let extracted = snapshot.into_terminal_lines_with_hrows();
            let screen_start = extracted.line_start_hrows.partition_point(Option::is_some);
            let field = extract_agent_controls(kind, &extracted.lines, screen_start).input_field;
            (
                Some(horizon_conversation::document::build(kind, &extracted.lines, None)),
                field,
            )
        };
        let state = derive_agent_state(document.as_ref(), terminal.process_life(), is_alternate_screen);
        Self { document, state, field }
    }

    fn permission_key(&self, menu: Option<u64>, decision: PermissionDecision) -> Result<Vec<u8>, &'static str> {
        let prompt = match self.state {
            PanelAgentState::PermissionOpen(_) => active_permission(self.document.as_ref()),
            _ => None,
        };
        let shown = prompt.filter(|prompt| menu.is_none_or(|menu| menu == permission_menu(prompt)));
        permission_key(shown.ok_or(PERMISSION_PROMPT_CLOSED)?, decision)
    }
}

/// Tells two permission menus apart by what they ask. The width of the terminal changes only the line breaks, so
/// they do not count.
#[must_use]
pub fn permission_menu(prompt: &PermissionPrompt) -> u64 {
    let mut hasher = DefaultHasher::new();
    prompt.kind.hash(&mut hasher);
    let code = prompt.code.as_ref().map(|code| code.text.as_str());
    let fields = prompt.fields.iter().flat_map(|field| [&field.label, &field.value]);
    let texts = [Some(prompt.title.as_str()), prompt.target.as_deref(), code];
    for text in texts.into_iter().chain(fields.map(|text| Some(text.as_str()))) {
        let text: Option<String> = text.map(|text| text.split_whitespace().collect());
        text.hash(&mut hasher);
    }
    hasher.finish()
}

/// Reads the live terminal of an agent and gives the key for `decision`. `menu` is the [`permission_menu`] that the
/// person answers, when the screen showed it before. Another menu gets no key.
///
/// # Errors
///
/// Returns the reason for the person when no key may go to the agent.
pub fn live_permission_key(
    kind: AgentKind,
    terminal: &SyncTerminalHandle,
    menu: Option<u64>,
    decision: PermissionDecision,
) -> Result<Vec<u8>, &'static str> {
    LiveAgentScreen::read(kind, terminal).permission_key(menu, decision)
}

fn permission_key(prompt: &PermissionPrompt, decision: PermissionDecision) -> Result<Vec<u8>, &'static str> {
    if decision == PermissionDecision::Deny {
        return Ok(PERMISSION_DENY_KEY.to_vec());
    }
    if prompt.is_claude_tool_use() {
        return Err(PERMISSION_NOT_SHOWN);
    }
    let mut once = prompt
        .options
        .iter()
        .filter(|option| allows_only_this_request(prompt.kind, &option.label));
    match (once.next(), once.next()) {
        (Some(option), None) if matches!(option.send_bytes[..], [b'1'..=b'9']) => Ok(option.send_bytes.clone()),
        _ => Err(PERMISSION_NEEDS_TERMINAL),
    }
}

fn allows_only_this_request(kind: PermissionPromptKind, label: &str) -> bool {
    let label = label.to_lowercase();
    let mut words = label
        .split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty());
    if words.next() != Some("yes") {
        return false;
    }
    let verb = words.next();
    match kind {
        // The plain yes of a plan can also start a mode that writes files without a question.
        PermissionPromptKind::Plan => verb == Some("manually") && words.eq(["approve", "edits"]),
        PermissionPromptKind::Command | PermissionPromptKind::Edit | PermissionPromptKind::Tool => {
            matches!(
                verb,
                None | Some("accept" | "allow" | "approve" | "continue" | "proceed" | "run")
            ) && !words.any(|word| WIDER_WORDS.contains(&word))
        }
        PermissionPromptKind::TrustFolder | PermissionPromptKind::AgentOverlay | PermissionPromptKind::Unknown => false,
    }
}

#[cfg(test)]
mod tests;
