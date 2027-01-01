//! Input, byte-limit buffer, and cursor helpers for the conversation composer.

use std::any::TypeId;
use std::ops::Range;
use std::time::{Duration, Instant};

use egui::{
    Color32, ColorImage, Event, EventFilter, Id, ImeEvent, Key, Modifiers, TextBuffer, TextEdit, Ui,
    text::{CCursor, CCursorRange, CharIndex},
};
use horizon_conversation::{
    AgentKind, AgentState, ComposerError, ComposerKey, ComposerLimits, ImageAttachmentData, PermissionPromptForm,
    PermissionPromptKind, QuestionCardForm, truncate_str_to_byte_limit,
};
use horizon_core::PanelAgentState;

use super::{ComposerProps, ComposerWidgetState};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SubmitHold {
    Offline { message: &'static str, pasting: bool },
    Pasting,
    DraftsFull,
}

impl SubmitHold {
    pub(super) const fn message(self) -> &'static str {
        match self {
            Self::Offline { message, .. } => message,
            Self::Pasting => "Wait for the paste or the file. Check the draft, then send again.",
            Self::DraftsFull => "Draft storage full. Restore a saved draft in an empty field first.",
        }
    }

    pub(super) const fn hint(self, empty: bool) -> &'static str {
        match self {
            Self::Offline { .. } if empty => "Offline",
            Self::Offline { .. } => "Offline · Not queued",
            Self::Pasting => "Adding…",
            Self::DraftsFull => "Draft storage full",
        }
    }
}

const ATTACHMENT_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Debug)]
pub(super) struct PendingAttachment {
    sequence: u64,
    deadline: Instant,
}

impl ComposerWidgetState {
    /// Keep Send on hold until the picture or file `sequence` has an answer.
    pub(crate) fn expect_attachment(&mut self, ctx: &egui::Context, sequence: u64) {
        // The first file of a delivery clears an old reason. A file that is
        // accepted later must not clear the reason of a refused one.
        if self.pending_attachments.is_empty() {
            self.clear_submit_error();
        }
        self.pending_attachments.push(PendingAttachment {
            sequence,
            deadline: Instant::now() + ATTACHMENT_TIMEOUT,
        });
        ctx.request_repaint_after(ATTACHMENT_TIMEOUT);
    }

    pub(crate) fn expire_attachments_at(&mut self, now: Instant) {
        let count = self.pending_attachments.len();
        self.pending_attachments.retain(|paste| paste.deadline > now);
        if count != self.pending_attachments.len() {
            self.received_native_paste = true;
            self.set_submit_error("A picture or a file timed out. Check the draft before sending.");
        }
    }

    pub(crate) fn expects_attachment(&mut self, sequence: u64) -> bool {
        self.expire_attachments_at(Instant::now());
        self.pending_attachments.iter().any(|paste| paste.sequence == sequence)
    }

    pub(crate) fn finish_attachment(&mut self, sequence: u64) -> bool {
        if !self.expects_attachment(sequence) {
            return false;
        }
        self.pending_attachments.retain(|paste| paste.sequence != sequence);
        self.received_native_paste = true;
        true
    }

    pub(crate) fn update_submit_hold(&mut self, offline: Option<&'static str>, pasting: bool) {
        if !self.pending_attachments.is_empty() {
            self.expire_attachments_at(Instant::now());
        }
        let pasting = pasting || !self.pending_attachments.is_empty();
        let hold = offline
            .map(|message| SubmitHold::Offline { message, pasting })
            .or(pasting.then_some(SubmitHold::Pasting))
            .or(self
                .unsent
                .full(self.deliveries.outstanding())
                .then_some(SubmitHold::DraftsFull));
        // The line of a hold ends with that hold. A change of the panel state does not end it.
        let ended = self.submit_hold.map(SubmitHold::message);
        if ended.is_some() && ended != hold.map(SubmitHold::message) && self.submit_error() == ended {
            self.clear_submit_error();
        }
        self.submit_hold = hold;
    }

    /// True while the home of a mirrored panel is not reachable. The draft stays editable. A card, a Stop and a model
    /// choice would act on a screen that can be gone when the link returns.
    pub(crate) fn home_offline(&self) -> bool {
        matches!(self.submit_hold, Some(SubmitHold::Offline { .. }))
    }

    pub(crate) fn waiting_for_paste(&self) -> bool {
        matches!(
            self.submit_hold,
            Some(SubmitHold::Pasting | SubmitHold::Offline { pasting: true, .. })
        )
    }
}

/// Focus-lock filter used by both the composer wrapper and the inner `TextEdit`
/// so `Tab`/`Shift+Tab`, `Escape`, and arrow keys never trigger egui focus
/// traversal or focus surrender while the composer is active.
pub(super) const COMPOSER_EVENT_FILTER: EventFilter = EventFilter {
    tab: true,
    horizontal_arrows: true,
    vertical_arrows: true,
    escape: true,
};

/// Platform-normalized keyboard or clipboard-copy input observed in one frame.
#[derive(Clone, Copy, Debug)]
pub(super) enum ComposerFrameEvent {
    Key {
        key: Key,
        modifiers: Modifiers,
        repeat: bool,
    },
    /// `Event::Copy` produced by `egui-winit` when `Ctrl+C` (Linux/Windows)
    /// matches `is_copy_command`, carrying the modifiers active when it fired.
    PlainCtrlCCopy { modifiers: Modifiers },
}

/// [`TextBuffer`] wrapper around a [`String`] that enforces a strict UTF-8 byte
/// limit on every insertion (typing, paste, IME commit, replace).
pub(super) struct ByteLimitedBuffer<'a> {
    text: &'a mut String,
    max_bytes: usize,
    truncated: bool,
}

impl<'a> ByteLimitedBuffer<'a> {
    pub(super) fn new(text: &'a mut String, max_bytes: usize) -> Self {
        Self {
            text,
            max_bytes,
            truncated: false,
        }
    }

    pub(super) const fn was_truncated(&self) -> bool {
        self.truncated
    }
}

impl TextBuffer for ByteLimitedBuffer<'_> {
    fn is_mutable(&self) -> bool {
        true
    }

    fn as_str(&self) -> &str {
        self.text.as_str()
    }

    fn insert_text(&mut self, text: &str, char_index: CharIndex) -> usize {
        let remaining = self.max_bytes.saturating_sub(self.text.len());
        let allowed = truncate_str_to_byte_limit(text, remaining);
        if allowed.len() < text.len() {
            self.truncated = true;
        }
        if allowed.is_empty() {
            return 0;
        }
        self.text.insert_text(allowed, char_index)
    }

    fn delete_char_range(&mut self, char_range: Range<CharIndex>) {
        self.text.delete_char_range(char_range);
    }

    fn type_id(&self) -> TypeId {
        TypeId::of::<ByteLimitedBuffer<'static>>()
    }
}

pub(super) fn map_egui_key(key: Key) -> Option<ComposerKey> {
    match key {
        Key::Enter => Some(ComposerKey::Enter),
        Key::Escape => Some(ComposerKey::Escape),
        Key::Tab => Some(ComposerKey::Tab),
        Key::ArrowUp => Some(ComposerKey::Up),
        Key::ArrowDown => Some(ComposerKey::Down),
        Key::ArrowLeft => Some(ComposerKey::Left),
        Key::ArrowRight => Some(ComposerKey::Right),
        Key::Space => Some(ComposerKey::Char(' ')),
        Key::C => Some(ComposerKey::Char('c')),
        Key::Num1 => Some(ComposerKey::Char('1')),
        Key::Num2 => Some(ComposerKey::Char('2')),
        Key::Num3 => Some(ComposerKey::Char('3')),
        Key::Num4 => Some(ComposerKey::Char('4')),
        Key::Num5 => Some(ComposerKey::Char('5')),
        Key::Num6 => Some(ComposerKey::Char('6')),
        Key::Num7 => Some(ComposerKey::Char('7')),
        Key::Num8 => Some(ComposerKey::Char('8')),
        Key::Num9 => Some(ComposerKey::Char('9')),
        _ => None,
    }
}

pub(super) const fn is_plain_ctrl_c_modifiers(modifiers: Modifiers) -> bool {
    modifiers.ctrl && !modifiers.mac_cmd && !modifiers.shift && !modifiers.alt
}

/// Whether `egui::Event::Copy` can represent a plain `Ctrl+C` interrupt in the
/// composer on `os`.
///
/// Mirrors `egui-winit`'s `is_copy_command` and the terminal widget's
/// `is_plain_ctrl_c_copy_command`: on Linux and Windows, `Ctrl+C` arrives as
/// `Event::Copy` (followed by a released `Key::C`), whereas on macOS
/// `Command+C` produces `Event::Copy` (clipboard copy only, never an
/// interrupt) and `Ctrl+C` arrives as a normal pressed `Key::C`.
pub(crate) fn copy_event_forwards_ctrl_c(os: egui::os::OperatingSystem) -> bool {
    !os.is_mac()
}

/// Collect pressed key events and non-macOS plain-Ctrl `Event::Copy` events
/// in frame order.
pub(super) fn collect_composer_frame_events(ctx: &egui::Context) -> Vec<ComposerFrameEvent> {
    let allow_copy_as_ctrl_c = copy_event_forwards_ctrl_c(ctx.os());
    ctx.input(|input| {
        let mut out = Vec::new();
        let mut active_modifiers: Option<Modifiers> = None;
        for (idx, event) in input.events.iter().enumerate() {
            match event {
                Event::ModifiersChanged(mods) => {
                    active_modifiers = Some(*mods);
                }
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    repeat,
                    ..
                } => {
                    out.push(ComposerFrameEvent::Key {
                        key: *key,
                        modifiers: *modifiers,
                        repeat: *repeat,
                    });
                }
                Event::Copy if allow_copy_as_ctrl_c => {
                    let tail = &input.events[idx + 1..];
                    if is_non_c_copy_release(tail) {
                        continue;
                    }
                    let mods = active_modifiers
                        .or_else(|| released_c_modifiers(tail))
                        .or_else(|| input.modifiers.any().then_some(input.modifiers))
                        .unwrap_or(Modifiers::NONE);
                    if is_plain_ctrl_c_modifiers(mods) {
                        out.push(ComposerFrameEvent::PlainCtrlCCopy { modifiers: mods });
                    }
                }
                _ => {}
            }
        }
        out
    })
}

fn is_non_c_copy_release(tail: &[Event]) -> bool {
    for event in tail {
        if let Event::Key {
            key, pressed: false, ..
        } = event
        {
            return matches!(key, Key::Copy | Key::Insert);
        }
    }
    false
}

fn released_c_modifiers(tail: &[Event]) -> Option<Modifiers> {
    tail.iter().find_map(|event| match event {
        Event::Key {
            key: Key::C,
            pressed: false,
            modifiers,
            ..
        } => Some(*modifiers),
        _ => None,
    })
}

pub(super) fn consume_copy_event(ctx: &egui::Context) {
    ctx.input_mut(|input| {
        if let Some(pos) = input.events.iter().position(|event| matches!(event, Event::Copy)) {
            input.events.remove(pos);
        }
    });
}

/// Whether the text of a label is selected. egui keeps one label selection per
/// context, so this is also `true` for a selection in another visible panel.
pub(super) fn has_label_selection(ctx: &egui::Context) -> bool {
    ctx.plugin::<egui::text_selection::LabelSelectionState>()
        .lock()
        .has_selection()
}

pub(super) fn has_text_selection(ctx: &egui::Context, id: Id) -> bool {
    TextEdit::load_state(ctx, id)
        .and_then(|state| state.cursor.char_range())
        .is_some_and(|range| !range.is_empty())
}

pub(super) fn take_pasted_images(ctx: &egui::Context) -> Vec<ImageAttachmentData> {
    let mut images = Vec::new();
    ctx.input_mut(|input| {
        input.events.retain(|event| {
            if let Event::PasteImage(image) = event {
                if let Some(rgba) = color_image_to_rgba(image) {
                    images.push(rgba);
                }
                false
            } else {
                true
            }
        });
    });
    images
}

fn color_image_to_rgba(image: &ColorImage) -> Option<ImageAttachmentData> {
    let width = u32::try_from(image.resolution()[0]).ok()?;
    let height = u32::try_from(image.resolution()[1]).ok()?;
    if width == 0 || height == 0 {
        return None;
    }
    let pixels: Vec<u8> = image.pixels().iter().flat_map(Color32::to_srgba_unmultiplied).collect();
    Some(ImageAttachmentData::Rgba { width, height, pixels })
}

pub(super) fn consume_key_event(ctx: &egui::Context, target_key: Key) {
    ctx.input_mut(|input| {
        input.events.retain(|event| {
            !matches!(
                event,
                Event::Key {
                    key,
                    pressed: true,
                    ..
                } if *key == target_key
            )
        });
    });
}

pub(super) fn consume_text_event(ctx: &egui::Context, target_char: char) {
    let mut buf = [0u8; 4];
    let needle = target_char.encode_utf8(&mut buf);
    ctx.input_mut(|input| {
        input
            .events
            .retain(|event| !matches!(event, Event::Text(text) if text == needle));
    });
}

pub(super) fn consume_one_key_event(ctx: &egui::Context, target_key: Key) {
    let mut removed = false;
    ctx.input_mut(|input| {
        input.events.retain(|event| {
            if !removed
                && matches!(
                    event,
                    Event::Key {
                        key,
                        pressed: true,
                        ..
                    } if *key == target_key
                )
            {
                removed = true;
                false
            } else {
                true
            }
        });
    });
}

pub(super) fn consume_one_text_event(ctx: &egui::Context, target_char: char) {
    let mut buf = [0u8; 4];
    let needle = target_char.encode_utf8(&mut buf);
    let mut removed = false;
    ctx.input_mut(|input| {
        input.events.retain(|event| {
            if !removed && matches!(event, Event::Text(text) if text == needle) {
                removed = true;
                false
            } else {
                true
            }
        });
    });
}

/// Consume leading whitespace-only `Event::Text` and `Event::Paste` events
/// before any non-whitespace text or paste arrives in the same frame.
pub(super) fn consume_leading_whitespace_events(ctx: &egui::Context) {
    ctx.input_mut(|input| {
        let mut saw_non_whitespace = false;
        input.events.retain(|event| {
            if saw_non_whitespace {
                return true;
            }
            match event {
                Event::Text(text) | Event::Paste(text) => {
                    if text.trim().is_empty() {
                        false
                    } else {
                        saw_non_whitespace = true;
                        true
                    }
                }
                _ => true,
            }
        });
    });
}

#[cfg(target_os = "linux")]
impl ComposerWidgetState {
    /// A native offer can return plain text after the editor's key event.
    /// Keep the edit local to this field, including its cursor and selection.
    pub(crate) fn paste_native_text(&mut self, ctx: &egui::Context, text: &str) {
        let Some(id) = self.last_text_edit_id else { return };
        if !self.accepts_input || self.ime_composing || self.card_owned_body || self.popup_has_keys() {
            return;
        }
        match insert_at_cursor(ctx, id, self, None, text) {
            Ok(()) => {
                self.request_focus();
                super::clear_error_if_valid(self);
            }
            Err(error) => self.set_submit_error(error.to_string()),
        }
    }
}

pub(super) fn insert_newline_at_cursor(
    ctx: &egui::Context,
    id: Id,
    state: &mut ComposerWidgetState,
    cursor_char_idx: Option<usize>,
) -> Result<(), ComposerError> {
    insert_at_cursor(ctx, id, state, cursor_char_idx, "\n")
}

fn insert_at_cursor(
    ctx: &egui::Context,
    id: Id,
    state: &mut ComposerWidgetState,
    cursor_char_idx: Option<usize>,
    text: &str,
) -> Result<(), ComposerError> {
    let char_count = state.draft.text.chars().count();
    let (start_char, end_char) = TextEdit::load_state(ctx, id)
        .and_then(|edit_state| edit_state.cursor.char_range())
        .map_or_else(
            || {
                let idx = cursor_char_idx.unwrap_or(char_count).min(char_count);
                (idx, idx)
            },
            |range| {
                let [min_c, max_c] = range.sorted_cursors();
                let start: usize = min_c.index.min(CharIndex(char_count)).into();
                let end: usize = max_c.index.min(CharIndex(char_count)).into();
                (start, end)
            },
        );
    let start_byte = char_to_byte_index(&state.draft.text, start_char);
    let end_byte = char_to_byte_index(&state.draft.text, end_char);
    let removed_bytes = end_byte.saturating_sub(start_byte);
    let next_len = state
        .draft
        .text
        .len()
        .saturating_sub(removed_bytes)
        .saturating_add(text.len());
    if next_len > ComposerLimits::MAX_DRAFT_BYTES {
        return Err(ComposerError::DraftTooLong {
            len: next_len,
            max: ComposerLimits::MAX_DRAFT_BYTES,
        });
    }
    state.draft.text.replace_range(start_byte..end_byte, text);

    if let Some(mut edit_state) = TextEdit::load_state(ctx, id) {
        edit_state
            .cursor
            .set_char_range(Some(CCursorRange::one(CCursor::new(start_char + text.chars().count()))));
        edit_state.store(ctx, id);
    }
    Ok(())
}

pub(super) fn set_cursor_to_end(ctx: &egui::Context, id: Id, text: &str) {
    set_cursor(ctx, id, text.chars().count());
}

pub(super) fn set_cursor(ctx: &egui::Context, id: Id, char_idx: usize) {
    if let Some(mut edit_state) = TextEdit::load_state(ctx, id) {
        edit_state
            .cursor
            .set_char_range(Some(CCursorRange::one(CCursor::new(char_idx))));
        edit_state.store(ctx, id);
    }
}

fn char_to_byte_index(text: &str, char_idx: usize) -> usize {
    text.char_indices()
        .nth(char_idx)
        .map_or(text.len(), |(byte_idx, _)| byte_idx)
}

pub(super) fn collect_clipboard_image_pastes(
    ui: &Ui,
    state: &mut ComposerWidgetState,
    props: &super::ComposerProps<'_>,
    actions: &mut Vec<horizon_conversation::ComposerAction>,
) {
    let used = state.draft.attachments.len() + state.pending_attachments.len();
    let mut remaining_slots = ComposerLimits::MAX_ATTACHMENTS.saturating_sub(used);

    for image in take_pasted_images(ui.ctx()) {
        if remaining_slots > 0 {
            remaining_slots -= 1;
            actions.push(horizon_conversation::ComposerAction::AttachImage(image));
        } else {
            state.set_submit_error(
                ComposerError::TooManyAttachments {
                    count: used + 1,
                    max: ComposerLimits::MAX_ATTACHMENTS,
                }
                .to_string(),
            );
            break;
        }
    }
    if let Some(pasted) = &props.pasted_image {
        if remaining_slots > 0 {
            actions.push(horizon_conversation::ComposerAction::AttachImage(pasted.clone()));
        } else {
            state.set_submit_error(
                ComposerError::TooManyAttachments {
                    count: used + 1,
                    max: ComposerLimits::MAX_ATTACHMENTS,
                }
                .to_string(),
            );
        }
    }
}

pub(super) fn pointer_in_rect(ui: &Ui, rect: Option<egui::Rect>) -> bool {
    let Some(rect) = rect else {
        return false;
    };
    let from_global = ui.ctx().layer_transform_from_global(ui.layer_id());
    ui.input(|input| {
        input.events.iter().any(|event| {
            matches!(
                event,
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    ..
                } if rect.contains(from_global.map_or(*pos, |transform| transform * *pos))
            )
        })
    })
}

pub(super) fn lock_composer_focus(ui: &Ui, text_edit_id: Id) {
    ui.memory_mut(|mem| {
        mem.set_focus_lock_filter(text_edit_id, COMPOSER_EVENT_FILTER);
    });
}

pub(super) fn return_focus_to_composer(ctx: &egui::Context, state: &mut ComposerWidgetState, text_edit_id: Id) {
    state.request_focus();
    ctx.memory_mut(|mem| {
        mem.request_focus(text_edit_id);
        mem.set_focus_lock_filter(text_edit_id, COMPOSER_EVENT_FILTER);
    });
    ctx.request_repaint();
}

pub(super) fn panel_agent_state(props: &ComposerProps<'_>) -> PanelAgentState {
    match props.process_life {
        horizon_core::AgentProcessLife::NotStarted => return PanelAgentState::Starting,
        horizon_core::AgentProcessLife::Ended => return PanelAgentState::Exited,
        horizon_core::AgentProcessLife::Alive => {}
    }
    if props.alternate_screen {
        return PanelAgentState::AlternateScreen;
    }
    if props.asks_in_terminal {
        return PanelAgentState::OverlayOpen;
    }
    if let Some(prompt) = props.permission_prompt {
        if prompt.kind == PermissionPromptKind::AgentOverlay {
            return PanelAgentState::OverlayOpen;
        }
        return PanelAgentState::PermissionOpen(PermissionPromptForm::from_prompt(prompt));
    }
    match props.agent_state {
        AgentState::Working => PanelAgentState::Working,
        AgentState::Asking => match props.question {
            Some(question) => PanelAgentState::QuestionOpen(QuestionCardForm::from_question(question)),
            None => PanelAgentState::QuestionOpen(QuestionCardForm::Fallback),
        },
        AgentState::Idle => PanelAgentState::WaitingForInput,
    }
}

const WORKING_DRAFT_NOTICE: &str = "Not queued. Wait for Send.";

/// This attempt came from the field, before any paste or delayed key.
pub(super) fn blocked_send_message(panel_state: PanelAgentState, kind: Option<AgentKind>) -> Option<String> {
    if panel_state.can_send_to(kind) {
        return None;
    }
    let reason = panel_state.send_blocked_error()?;
    Some(match reason {
        ComposerError::AgentBusy => WORKING_DRAFT_NOTICE.to_owned(),
        _ => reason.to_string(),
    })
}

impl ComposerWidgetState {
    /// The initial paste was requested before the delayed Enter was canceled.
    pub(crate) fn set_canceled_enter(&mut self, reason: &ComposerError, panel_state: Option<PanelAgentState>) {
        let message = match reason {
            ComposerError::AgentBusy => "Final Enter canceled. Check Terminal before retrying.".to_owned(),
            _ => reason.to_string(),
        };
        if let Some(state) = panel_state {
            self.set_send_refusal(message, state);
        } else {
            self.set_submit_error(message);
        }
    }
}

pub(super) const fn send_button_tooltip(
    active: bool,
    enabled: bool,
    process_life: horizon_core::AgentProcessLife,
    refuses_while_working: bool,
) -> &'static str {
    if active {
        "Send"
    } else if !enabled {
        match process_life {
            horizon_core::AgentProcessLife::NotStarted => "Starting the agent",
            horizon_core::AgentProcessLife::Ended => "This agent ended",
            horizon_core::AgentProcessLife::Alive => "Send",
        }
    } else if refuses_while_working {
        WORKING_DRAFT_NOTICE
    } else {
        "Type a message or attach a file to send"
    }
}

/// Dim prompt suggestion that the empty field draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PromptSuggestion<'a> {
    pub text: &'a str,
    /// Whether the text comes from the current screen. Only then can a key accept it.
    pub is_current: bool,
}

pub(super) fn active_prompt_suggestion<'a>(
    props: &'a ComposerProps<'a>,
    panel_state: PanelAgentState,
) -> Option<PromptSuggestion<'a>> {
    if props.process_life != horizon_core::AgentProcessLife::Alive
        || panel_state != PanelAgentState::WaitingForInput
        || props.model_change_pending
        || props.placeholder.is_some()
    {
        return None;
    }
    props.prompt_suggestion.filter(|suggestion| !suggestion.text.is_empty())
}

pub(super) fn resolve_placeholder<'a>(
    props: &'a ComposerProps<'a>,
    panel_state: PanelAgentState,
    default_placeholder: &'a str,
) -> &'a str {
    if props.process_life != horizon_core::AgentProcessLife::Alive {
        return default_placeholder;
    }
    props
        .placeholder
        .or_else(|| active_prompt_suggestion(props, panel_state).map(|suggestion| suggestion.text))
        .unwrap_or(default_placeholder)
}

pub(super) fn update_ime_state(ctx: &egui::Context, ime_composing: &mut bool) {
    ctx.input(|input| {
        for event in &input.events {
            if let Event::Ime(ime) = event {
                match ime {
                    ImeEvent::Preedit { text, .. } => *ime_composing = !text.is_empty(),
                    _ => *ime_composing = false,
                }
            }
        }
    });
}
