//! The keys of **Allow** and **Deny** below an agent panel (SYNC-28).
//!
//! The buttons come from a hook, and the screen can change before the click arrives. The home therefore reads
//! the live terminal first. Without an open permission prompt no key goes to the agent. **Deny** is Escape and
//! never depends on the marked row. **Allow** is the digit of the one option that permits only this request. A
//! prompt without exactly one such option gets no key, and the person chooses in the terminal. Neither does a tool of
//! an MCP server or a web search: the notice beside the buttons does not show what the person would allow.

use std::hash::{DefaultHasher, Hash, Hasher};

use horizon_conversation::reader::input_field::{AgentInputField, extract_agent_controls};
use horizon_conversation::{AgentKind, ConversationDocument, PermissionPrompt, PermissionPromptKind, QuestionCardForm};

use super::command_menu::CommandMenu;
use super::free_field::shows_free_field;
use super::live_menu::{menu_is_above_screen, state_on_live_screen};
use super::transcript_view;
use super::waiting_dialog::dialog_waits_below_view;
use super::{AgentProcessLife, ConversationScrollTracker, PanelAgentState, active_permission, derive_agent_state};
use crate::{PanelKind, SyncTerminalHandle};

pub const PERMISSION_PROMPT_CLOSED: &str = "the permission prompt is no longer open";

/// Another view can cover an open prompt, and a small panel can cut it. The home then does not say that it closed.
pub const PERMISSION_PROMPT_OUT_OF_VIEW: &str =
    "the terminal does not show the permission prompt now; choose in the terminal";
/// A view that covers the prompt takes no text, so the reply would be lost.
pub const PROMPT_OUT_OF_VIEW: &str = "the terminal does not show the prompt now; answer in the terminal";
/// The home reads no menu from the own screen of an agent. The Enter after a "no" can choose a marked "yes" there.
pub const PROMPT_ON_OWN_SCREEN: &str = "this agent asks on its own full screen; answer in the terminal";
/// The message field has the keyboard, so a digit goes into the text of the person.
pub const PERMISSION_BELOW_DRAFT: &str =
    "the message field holds text. Send or clear the text in the message field first";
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
    /// A menu that is not on the live screen counts as another view, so no writer sends it a key.
    pub(crate) state: PanelAgentState,
    pub(crate) field: AgentInputField,
    /// The agent waits for a message, with no open menu.
    pub(super) field_is_free: bool,
    /// The program says that a dialog waits below the view on the screen.
    dialog_waits_below_view: bool,
    /// The detailed transcript view covers the input field and takes no text (SYNC-220).
    pub(crate) shows_transcript_view: bool,
    pub(crate) command_menu: CommandMenu,
    /// The message field below the open prompt has the keyboard.
    draft_has_keys: bool,
}

impl LiveAgentScreen {
    pub(crate) fn read(kind: AgentKind, terminal: &SyncTerminalHandle) -> Self {
        Self::of_program(kind, terminal, terminal.process_life())
    }

    pub(super) fn of_program(kind: AgentKind, terminal: &SyncTerminalHandle, life: AgentProcessLife) -> Self {
        let snapshot = terminal.extract_conversation_snapshot(&mut ConversationScrollTracker::default());
        let is_alternate_screen = snapshot.is_alternate_screen();
        let (document, field, field_is_free, dialog_waits, shows_view, command_menu, is_above) = if is_alternate_screen
        {
            let field = AgentInputField::Unavailable;
            // The snapshot has no rows of this screen.
            let shows_view = shows_view_on_live_rows(kind, terminal);
            (None, field, false, false, shows_view, CommandMenu::default(), false)
        } else {
            let extracted = snapshot.into_terminal_lines_with_hrows();
            let screen_start = extracted.line_start_hrows.partition_point(Option::is_some);
            let field = extract_agent_controls(kind, &extracted.lines, screen_start).input_field;
            let is_free = shows_free_field(kind, &extracted.lines, screen_start, &field);
            let dialog_waits = dialog_waits_below_view(kind, &extracted.lines, screen_start);
            let shows_view = transcript_view::is_on_screen(kind, &extracted.lines, screen_start)
                || (kind == AgentKind::Codex && shows_view_on_live_rows(kind, terminal));
            let command_menu = CommandMenu::read(kind, &extracted.lines, screen_start);
            let document = horizon_conversation::document::build(kind, &extracted.lines, None);
            let is_above = menu_is_above_screen(&document, &extracted.lines, screen_start);
            let document = Some(document);
            (
                document,
                field,
                is_free,
                dialog_waits,
                shows_view,
                command_menu,
                is_above,
            )
        };
        let state = state_on_live_screen(
            derive_agent_state(document.as_ref(), life, is_alternate_screen),
            is_above,
        );
        let prompt = document
            .as_ref()
            .and_then(|document| document.permission_prompt.as_ref());
        let draft_has_keys = prompt.is_some_and(|prompt| draft_has_the_keys(kind, prompt, &field));
        // A box in the rows of the view is not the input field, which the view covers.
        let field = if shows_view {
            AgentInputField::Unavailable
        } else {
            field
        };
        Self {
            document,
            state,
            field,
            field_is_free: field_is_free && !shows_view,
            dialog_waits_below_view: dialog_waits,
            shows_transcript_view: shows_view,
            command_menu,
            draft_has_keys,
        }
    }

    pub(super) fn permission_key(
        &self,
        menu: Option<u64>,
        decision: PermissionDecision,
    ) -> Result<Vec<u8>, &'static str> {
        let prompt = match self.state {
            PanelAgentState::PermissionOpen(_) => active_permission(self.document.as_ref()),
            _ => None,
        };
        let shown = prompt.filter(|prompt| menu.is_none_or(|menu| menu == permission_menu(prompt)));
        let shown = shown.ok_or_else(|| self.missing_prompt())?;
        if self.draft_has_keys {
            return Err(PERMISSION_BELOW_DRAFT);
        }
        permission_key(shown, decision)
    }

    /// Why text for an open prompt must not go to the agent now.
    pub(crate) fn reply_refusal(&self) -> Option<&'static str> {
        self.dialog_waits_below_view.then_some(PROMPT_OUT_OF_VIEW)
    }

    /// The same for the reply of a prompt bar, which a person writes without a look at the terminal.
    pub(crate) fn prompt_reply_refusal(&self) -> Option<&'static str> {
        let on_own_screen = self.state == PanelAgentState::AlternateScreen;
        self.reply_refusal()
            .or_else(|| on_own_screen.then_some(PROMPT_ON_OWN_SCREEN))
    }

    /// Why no key goes to a prompt that the screen does not show. A screen without it is no proof that it closed.
    const fn missing_prompt(&self) -> &'static str {
        match self.state {
            // The reader does not know this menu. It can be a part of the prompt.
            PanelAgentState::QuestionOpen(QuestionCardForm::Fallback) => PERMISSION_PROMPT_OUT_OF_VIEW,
            PanelAgentState::PermissionOpen(_) | PanelAgentState::QuestionOpen(_) | PanelAgentState::Exited => {
                PERMISSION_PROMPT_CLOSED
            }
            _ if self.field_is_free => PERMISSION_PROMPT_CLOSED,
            _ => PERMISSION_PROMPT_OUT_OF_VIEW,
        }
    }
}

fn shows_view_on_live_rows(kind: AgentKind, terminal: &SyncTerminalHandle) -> bool {
    let screen = terminal.live_screen_rows();
    screen.is_some_and(|screen| transcript_view::is_on_live_rows(kind, &screen))
}

/// Whether the message field of Claude Code is open below the menu of `prompt`. The field then has the keyboard.
pub(super) fn draft_has_the_keys(kind: AgentKind, prompt: &PermissionPrompt, field: &AgentInputField) -> bool {
    kind == AgentKind::Claude
        && prompt.options.is_empty()
        && !matches!(
            prompt.kind,
            PermissionPromptKind::AgentOverlay | PermissionPromptKind::Unknown
        )
        && *field != AgentInputField::Unavailable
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

/// Reads the live terminal of an agent. Gives the reason for the person when a text reply to its open prompt must
/// not go out now.
#[must_use]
pub fn live_reply_refusal(kind: AgentKind, terminal: &SyncTerminalHandle) -> Option<&'static str> {
    LiveAgentScreen::read(kind, terminal).prompt_reply_refusal()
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
