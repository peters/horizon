//! Frame inputs and outputs of the conversation composer widget.

use egui::Rect;
use horizon_conversation::{
    AgentKind, AgentState, ComposerAction, ComposerAttachment, ImageAttachmentData, PermissionPrompt, Question,
};
use horizon_core::sync::SyncAgentModelCatalog;
use horizon_core::{ModelChipState, ModelSelection};

use super::{
    AttachmentTileCacheState, ClearFacts, ComposerFrameLayout, ComposerWidgetState, FieldText, PromptSuggestion,
};

/// Frame inputs for [`super::show`].
pub struct ComposerProps<'a> {
    /// Stable per-panel salt used to derive egui widget IDs.
    pub id_salt: &'a str,
    /// Agent kind for static slash-command lookup and model-picker support.
    pub agent_kind: Option<AgentKind>,
    /// Whether the panel's home holds messages sent while any of the seven agent kinds works.
    pub working_queue_supported: bool,
    /// Current agent activity state (`Idle`, `Working`, or `Asking`).
    pub agent_state: AgentState,
    /// The agent works behind the card of waiting questions: Stop shows beside Send.
    pub stop_behind_card: bool,
    /// Whether text of a transcript is selected and thus owns the copy shortcut.
    pub transcript_selected: bool,
    /// Whether the panel's write rule allows the slash-command popup to open.
    pub slash_popup_allowed: bool,
    /// Observed lifecycle of the underlying agent program.
    pub process_life: horizon_core::AgentProcessLife,
    /// Home fallback shown above the docked draft, if any.
    pub remote_fallback: Option<horizon_core::ConversationFallback>,
    /// Whether a full-screen program is using the terminal's alternate screen buffer.
    pub alternate_screen: bool,
    /// Whether the conversation view is currently active and eligible for focus.
    pub active: bool,
    /// Pending delivery in a full transcript. Use the field hint, or the Send hint while typing.
    pub placeholder: Option<&'a str>,
    /// Untrusted dim prompt suggestion of the agent, accepted on empty `Tab`/`Space`.
    pub prompt_suggestion: Option<PromptSuggestion<'a>>,
    /// Optional model and effort chip label (for example `"Opus 5.5 · high"`).
    pub model_label: Option<&'a str>,
    /// Optional structured model chip state from the home-driven catalog.
    pub model_chip: Option<&'a ModelChipState>,
    /// Untrusted mode label from the current local terminal, if available.
    pub terminal_mode: Option<horizon_conversation::reader::input_field::AgentModeLabel>,
    /// Optional home-driven model catalog for the anchored model picker popup.
    pub model_catalog: Option<&'a SyncAgentModelCatalog>,
    /// Optional effective model and effort selection for the picker popup.
    pub model_selection: Option<&'a ModelSelection>,
    /// Whether a model change is currently in flight for this panel.
    pub model_change_pending: bool,
    /// Whether this panel is a read-only away mirror that cannot change models.
    pub model_read_only: bool,
    /// What the button **Clear context** needs to know of the agent.
    pub clear_facts: ClearFacts,
    /// Active question card shown above the composer when [`Self::agent_state`] is [`AgentState::Asking`].
    pub question: Option<&'a Question>,
    /// Whether the agent asks in its terminal and no card shows the question.
    pub asks_in_terminal: bool,
    /// Active permission or approval prompt shown above the composer when present.
    pub permission_prompt: Option<&'a PermissionPrompt>,
    /// Optional clipboard image supplied by the host for this frame (no clipboard I/O in widget).
    pub pasted_image: Option<ImageAttachmentData>,
    /// Whether the host's file-drop router is hovering an external file drag over
    /// this composer (driven by the host's resolved cursor position, never by
    /// egui pointer state).
    pub file_drop_hovered: bool,
    /// Whether the Send button is temporarily disabled during the post-Stop
    /// cooldown window so a trailing pointer click at the Stop coordinate
    /// cannot fire Send after Stop flips to Send.
    pub send_click_blocked: bool,
    /// Whether `Enter` submission is blocked for a moment after a Stop that
    /// restored the stopped prompt into the composer.
    pub enter_submit_blocked: bool,
    /// Height of the enclosing panel body in logical points, used to clamp the
    /// text field to [`super::focus_height::MAX_PANEL_HEIGHT_SHARE`] of the panel. When `None`,
    /// defaults to the available height of the current `Ui`.
    pub panel_height: Option<f32>,
    /// Pre-planned single-source frame layout computed before the parent panel
    /// reserves space for the composer. When `Some`, [`super::show`] reuses this exact
    /// layout so reservation and field rendering cannot disagree; when `None`,
    /// [`super::show`] computes it once via [`ComposerWidgetState::plan_frame_layout`].
    pub frame_layout: Option<ComposerFrameLayout>,
    /// Font size and line height of the composer text field when `frame_layout`
    /// is `None`. When `frame_layout` is `Some`, its `field_text` wins.
    pub field_text: FieldText,
    /// Per-attachment thumbnail cache states supplied by the host, aligned by
    /// index with [`horizon_conversation::ComposerDraft::attachments`].
    pub attachment_thumbs: &'a [AttachmentTileCacheState],
}

impl<'a> ComposerProps<'a> {
    /// Construct default live, active props for `id_salt`.
    #[must_use]
    pub const fn new(id_salt: &'a str) -> Self {
        Self {
            id_salt,
            agent_kind: None,
            working_queue_supported: true,
            agent_state: AgentState::Idle,
            stop_behind_card: false,
            transcript_selected: false,
            slash_popup_allowed: true,
            process_life: horizon_core::AgentProcessLife::Alive,
            remote_fallback: None,
            alternate_screen: false,
            active: true,
            placeholder: None,
            prompt_suggestion: None,
            model_label: None,
            model_chip: None,
            terminal_mode: None,
            model_catalog: None,
            model_selection: None,
            model_change_pending: false,
            model_read_only: false,
            clear_facts: ClearFacts::NONE,
            question: None,
            asks_in_terminal: false,
            permission_prompt: None,
            pasted_image: None,
            file_drop_hovered: false,
            send_click_blocked: false,
            enter_submit_blocked: false,
            panel_height: None,
            frame_layout: None,
            field_text: FieldText::DEFAULT,
            attachment_thumbs: &[],
        }
    }

    /// Effective agent kind for working-state send eligibility and hints.
    #[must_use]
    pub const fn working_send_kind(&self) -> Option<AgentKind> {
        match self.agent_kind {
            Some(kind) if self.working_queue_supported || kind.accepts_message_while_working() => Some(kind),
            _ => None,
        }
    }

    /// Only the kept field accepts text until the home supplies a new live conversation.
    pub(crate) fn editing_local_draft(&self) -> bool {
        use horizon_core::{AgentProcessLife, ConversationFallback};

        matches!(
            (self.process_life, self.remote_fallback),
            (AgentProcessLife::Ended, Some(ConversationFallback::AgentExited))
                | (
                    AgentProcessLife::NotStarted,
                    Some(ConversationFallback::NotBuiltYet | ConversationFallback::Unavailable)
                )
        )
    }

    pub(crate) fn plain_editor(&self, state: &ComposerWidgetState) -> bool {
        !self.card_open() && !state.recovery_stash.is_some()
    }

    /// Whether a permission card or a question card is open.
    #[must_use]
    pub fn card_open(&self) -> bool {
        self.permission_prompt.is_some() || (self.agent_state == AgentState::Asking && self.question.is_some())
    }
}

/// Result of one composer frame.
#[derive(Clone, Debug, Default)]
pub struct ComposerOutput {
    /// Actions emitted during this frame.
    pub actions: Vec<ComposerAction>,
    /// Whether the composer text field currently holds keyboard focus.
    pub has_focus: bool,
    /// `true` while the anchored model picker popup was open during this frame
    /// (including the frame it opens or closes), so the host keeps keyboard
    /// input out of the underlying terminal.
    pub model_picker_active: bool,
    /// `true` on the frame the user pressed `Ctrl+Escape` to return focus to the terminal.
    pub focus_released: bool,
    /// Rendered height of the text field (clamped at 8 lines).
    pub field_height: f32,
    /// Whether the text field content exceeds the 8-line height cap and scrolls.
    pub is_scrolling: bool,
    /// Whether the primary action button was rendered as the Stop button.
    pub stop_button_visible: bool,
    /// `true` when the person edited the draft text on this frame (typed,
    /// inserted a newline, stepped history, or clicked the `/` button).
    pub user_edited_text: bool,
    /// Validation or submit error currently shown in the widget, if any.
    pub submit_error: Option<String>,
    /// Rendered composer drop target rectangle in viewport-local egui points
    /// (same value stored in [`ComposerWidgetState::last_drop_rect`]).
    pub drop_rect: Option<Rect>,
    /// Staged image attachment whose tile was clicked to open the full picture
    /// preview modal, if any.
    pub preview_attachment: Option<ComposerAttachment>,
    /// Screen rectangle of the primary Send/Stop button, used in UI tests.
    #[cfg(test)]
    pub(crate) primary_button_rect: Option<Rect>,
    /// Screen rectangle of the model control chip, used in UI tests.
    #[cfg(test)]
    pub(crate) model_chip_rect: Option<Rect>,
    /// Screen rectangle of the `/` commands button, used in UI tests.
    #[cfg(test)]
    pub(crate) slash_button_rect: Option<Rect>,
    /// Visible viewport rectangle of the multiline text field, used in UI tests.
    #[cfg(test)]
    pub(crate) field_rect: Option<Rect>,
    /// Vertical scroll offset of the multiline text field, used in UI tests.
    #[cfg(test)]
    pub(crate) scroll_offset_y: f32,
    /// Rendered attachment tile rectangles, aligned with [`horizon_conversation::ComposerDraft::attachments`].
    #[cfg(test)]
    pub(crate) attachment_tile_rects: Vec<Rect>,
    /// Rendered attachment remove-button rectangles, aligned with [`horizon_conversation::ComposerDraft::attachments`].
    #[cfg(test)]
    pub(crate) attachment_remove_rects: Vec<Option<Rect>>,
}
