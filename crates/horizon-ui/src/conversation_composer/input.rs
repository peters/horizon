//! Input, byte-limit buffer, and cursor helpers for the conversation composer.

use std::any::TypeId;
use std::ops::Range;

use egui::{
    Color32, ColorImage, Event, EventFilter, FontId, Id, ImeEvent, Key, Modifiers, ScrollArea, TextBuffer, TextEdit,
    Ui,
    text::{CCursor, CCursorRange, CharIndex},
};
use horizon_conversation::{
    AgentState, ComposerError, ComposerKey, ComposerLimits, ImageAttachmentData, PermissionPromptForm,
    PermissionPromptKind, QuestionCardForm, truncate_str_to_byte_limit,
};
use horizon_core::PanelAgentState;

use super::paint::{FIELD_FONT_SIZE, FIELD_LINE_HEIGHT, MAX_FIELD_HEIGHT, field_height_for_galley};
use super::{ComposerProps, ComposerWidgetState, clear_error_if_valid};
use crate::theme;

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
    },
    /// `Event::Copy` produced by `egui-winit` when `Ctrl+C` (Linux/Windows)
    /// matches `is_copy_command`, carrying the modifiers active when it fired.
    PlainCtrlCCopy {
        modifiers: Modifiers,
    },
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
                    ..
                } => {
                    out.push(ComposerFrameEvent::Key {
                        key: *key,
                        modifiers: *modifiers,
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
    let width = u32::try_from(image.size[0]).ok()?;
    let height = u32::try_from(image.size[1]).ok()?;
    if width == 0 || height == 0 {
        return None;
    }
    let pixels: Vec<u8> = image.pixels.iter().flat_map(Color32::to_srgba_unmultiplied).collect();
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

pub(super) fn cursor_line_flags(ctx: &egui::Context, id: Id, text: &str) -> (bool, bool, Option<usize>) {
    let char_count = text.chars().count();
    let Some(edit_state) = TextEdit::load_state(ctx, id) else {
        return (true, true, None);
    };
    let Some(range) = edit_state.cursor.char_range() else {
        return (true, true, None);
    };
    let idx: usize = range.primary.index.min(CharIndex(char_count)).into();
    let byte_offset = char_to_byte_index(text, idx);
    let before = &text[..byte_offset];
    let after = &text[byte_offset..];
    (!before.contains('\n'), !after.contains('\n'), Some(idx))
}

pub(super) fn insert_newline_at_cursor(
    ctx: &egui::Context,
    id: Id,
    state: &mut ComposerWidgetState,
    cursor_char_idx: Option<usize>,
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
    let next_len = state.draft.text.len().saturating_sub(removed_bytes).saturating_add(1);
    if next_len > ComposerLimits::MAX_DRAFT_BYTES {
        return Err(ComposerError::DraftTooLong {
            len: next_len,
            max: ComposerLimits::MAX_DRAFT_BYTES,
        });
    }
    state.draft.text.replace_range(start_byte..end_byte, "\n");
    state.history.reset_navigation();

    if let Some(mut edit_state) = TextEdit::load_state(ctx, id) {
        edit_state
            .cursor
            .set_char_range(Some(CCursorRange::one(CCursor::new(start_char + 1))));
        edit_state.store(ctx, id);
    }
    Ok(())
}

pub(super) fn set_cursor_to_end(ctx: &egui::Context, id: Id, text: &str) {
    if let Some(mut edit_state) = TextEdit::load_state(ctx, id) {
        let end = text.chars().count();
        edit_state
            .cursor
            .set_char_range(Some(CCursorRange::one(CCursor::new(end))));
        edit_state.store(ctx, id);
    }
}

fn char_to_byte_index(text: &str, char_idx: usize) -> usize {
    text.char_indices()
        .nth(char_idx)
        .map_or(text.len(), |(byte_idx, _)| byte_idx)
}

/// Half-period of the composer caret blink (~1.9 toggles/s while focused).
const CARET_BLINK_HALF_CYCLE_SECS: f64 = 0.53;
/// Lead margin above egui's predicted frame subtraction (~16.7 ms) so a
/// scheduled caret blink never collapses into an immediate-repaint burst.
const CARET_BLINK_LEAD_SECS: f64 = 0.035;

pub(super) fn collect_clipboard_image_pastes(
    ui: &Ui,
    state: &mut ComposerWidgetState,
    props: &super::ComposerProps<'_>,
    actions: &mut Vec<horizon_conversation::ComposerAction>,
) {
    let mut remaining_slots = ComposerLimits::MAX_ATTACHMENTS.saturating_sub(state.draft.attachments.len());

    for image in take_pasted_images(ui.ctx()) {
        if remaining_slots > 0 {
            remaining_slots -= 1;
            actions.push(horizon_conversation::ComposerAction::AttachImage(image));
        } else {
            state.submit_error = Some(
                ComposerError::TooManyAttachments {
                    count: state.draft.attachments.len() + 1,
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
            state.submit_error = Some(
                ComposerError::TooManyAttachments {
                    count: state.draft.attachments.len() + 1,
                    max: ComposerLimits::MAX_ATTACHMENTS,
                }
                .to_string(),
            );
        }
    }
}

pub(super) fn caret_blink_schedule(now: f64, last_interaction: f64) -> (bool, std::time::Duration) {
    let elapsed = (now - last_interaction).max(0.0);
    let full_cycle = 2.0 * CARET_BLINK_HALF_CYCLE_SECS;
    let phase = (elapsed + CARET_BLINK_LEAD_SECS) % full_cycle;
    let visible = phase < CARET_BLINK_HALF_CYCLE_SECS;
    let remaining = if visible {
        CARET_BLINK_HALF_CYCLE_SECS - phase
    } else {
        full_cycle - phase
    };
    (
        visible,
        std::time::Duration::from_secs_f64(remaining + CARET_BLINK_LEAD_SECS),
    )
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

pub(super) fn show_multiline_field(
    ui: &mut Ui,
    state: &mut ComposerWidgetState,
    text_edit_id: Id,
    placeholder: &str,
    enabled: bool,
    interactive: bool,
) -> (f32, bool, f32, bool) {
    let available_width = ui.available_width().max(40.0);
    let font_id = FontId::proportional(FIELD_FONT_SIZE);
    let line_height = ui.fonts_mut(|fonts| fonts.row_height(&font_id)).max(14.0);
    let cap_height = (line_height * 8.0).min(MAX_FIELD_HEIGHT);
    let galley = ui.painter().layout(
        if state.draft.text.is_empty() {
            " ".to_owned()
        } else {
            state.draft.text.clone()
        },
        font_id.clone(),
        theme::FG(),
        available_width,
    );
    let (field_height, is_scrolling) = field_height_for_galley(galley.size().y, FIELD_LINE_HEIGHT, cap_height);

    let previous_len = state.draft.text.len();
    let mut truncated = false;
    let mut changed = false;

    let scroll_output = ScrollArea::vertical()
        .id_salt((text_edit_id, "scroll"))
        .max_height(cap_height)
        .show(ui, |ui| {
            let has_focus = ui.memory(|mem| mem.has_focus(text_edit_id));
            let viewport_focused = ui.input(|i| i.focused);
            let now = ui.input(|i| i.time);
            ui.visuals_mut().text_cursor.blink = false;
            if interactive && has_focus && viewport_focused {
                let last_interaction = *state.last_caret_activity.get_or_insert(now);
                let (caret_visible, wake_in) = caret_blink_schedule(now, last_interaction);
                if !caret_visible {
                    ui.visuals_mut().text_cursor.stroke.width = 0.0;
                }
                ui.ctx().request_repaint_after(wake_in);
            } else {
                state.last_caret_activity = None;
            }

            let mut buffer = ByteLimitedBuffer::new(&mut state.draft.text, ComposerLimits::MAX_DRAFT_BYTES);
            let edit = TextEdit::multiline(&mut buffer)
                .id(text_edit_id)
                .frame(egui::Frame::NONE)
                .font(font_id)
                .text_color(if enabled { theme::FG() } else { theme::FG_DIM() })
                .hint_text(
                    egui::RichText::new(placeholder)
                        .size(FIELD_FONT_SIZE)
                        .color(theme::FG_DIM()),
                )
                .desired_width(available_width)
                .desired_rows(1)
                .min_size(egui::vec2(available_width, FIELD_LINE_HEIGHT))
                .event_filter(COMPOSER_EVENT_FILTER)
                .return_key(None)
                .interactive(interactive);

            let response = ui.add(edit);
            truncated = buffer.was_truncated();
            changed = response.changed();
            if changed || response.gained_focus() {
                state.last_caret_activity = Some(now);
            }
        });

    if changed && state.draft.text.len() != previous_len {
        state.history.reset_navigation();
    }
    if truncated {
        state.submit_error = Some(format!(
            "draft length exceeds limit of {} bytes; extra text was not inserted",
            ComposerLimits::MAX_DRAFT_BYTES
        ));
    } else if changed {
        clear_error_if_valid(state);
    }

    (
        field_height,
        is_scrolling,
        scroll_output.state.clamped_offset().y,
        changed,
    )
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
    if !props.live_agent {
        return PanelAgentState::Exited;
    }
    if props.alternate_screen {
        return PanelAgentState::AlternateScreen;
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

pub(super) fn resolve_placeholder<'a>(props: &'a ComposerProps<'a>, default_placeholder: &'a str) -> &'a str {
    if !props.live_agent {
        return default_placeholder;
    }
    props.placeholder.unwrap_or(default_placeholder)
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
