//! Pure height layout rule and multiline text-field rendering for the
//! conversation composer.
//!
//! ## Height rule (single source of truth)
//! [`composer_field_layout`] maps `(focused, draft_lines, panel_height, line_height)` to
//! `(height, max_height, is_scrolling)` with no animation loop and no idle
//! repaints:
//! - **Rest height:** `1` line (`REST_FIELD_LINES * line_height`) when
//!   unfocused and `draft_lines == 0`.
//! - **Focused / draft minimum:** `3` lines (`FOCUSED_MIN_FIELD_LINES * line_height`)
//!   when `focused` is `true` or `draft_lines > 0`. Focus loss with a non-empty
//!   draft keeps the grown height so typed text stays readable and never jumps
//!   when focus moves elsewhere.
//! - **Draft growth:** grows line by line with `draft_lines`
//!   (`draft_lines * line_height`).
//! - **Panel-clamped maximum:** `min(MAX_FIELD_LINES * line_height, panel_height * MAX_PANEL_HEIGHT_SHARE)`,
//!   floored at `1` line so a very short panel never collapses the
//!   field below one line.
//!
//! ## Redraw surface (UI perf checklist)
//! No animation timer runs. A height change occurs only when keyboard focus
//! changes, the draft's visual line count changes, or the panel height, wrap
//! width, or text size changes. Pointer-only frames reuse the cached wrapped
//! line count with zero heap allocations and request zero repaints (while
//! focused in a focused window, only the existing caret-blink timer schedules
//! wakeups).

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::Duration;

use egui::{Align, Color32, FontId, Id, ScrollArea, TextEdit, Ui, text::CCursor, text_edit::TextEditOutput};
use horizon_conversation::ComposerLimits;

use super::card_space::{CardSpace, planned_card_space};
use super::input::{ByteLimitedBuffer, COMPOSER_EVENT_FILTER};
use super::paint::{CTRL_SIZE, FieldText, SECTION_GAP, TILE_GAP, TILE_SIZE, composer_frame_total_margin_sum};
use super::short_panel::fit_field_to_plan;
use super::space_order::TrayMode;
use super::{ComposerWidgetState, clear_error_if_valid};
use crate::theme;

/// Single persistent egui ID derivation for a panel's composer text field,
/// shared by pre-frame layout planning and the composer widget itself.
///
/// Uses `Id::unique` directly (independent of the calling `Ui`'s child scope) so
/// `plan_frame_layout` outside the composer's `scope_builder` and `show` inside
/// it always address the exact same `egui::Id`.
#[must_use]
pub fn composer_text_edit_id(id_salt: &str) -> Id {
    Id::unique((id_salt, "conversation_composer_input"))
}

/// Inputs to [`composer_focus_for_layout`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ComposerFocusInput {
    pub has_focus: bool,
    pub wants_initial_focus: bool,
    pub active: bool,
    pub enabled: bool,
}

/// Single pure rule deciding whether the composer text field counts as
/// focused for layout sizing on the current frame.
///
/// A pending `wants_initial_focus` request counts as focus only when the
/// composer will actually consume it this frame (`active && enabled`, where
/// `active` is `panel_focused && interactive`).
#[must_use]
pub const fn composer_focus_for_layout(input: ComposerFocusInput) -> bool {
    input.enabled && (input.has_focus || (input.active && input.wants_initial_focus))
}

/// Minimum visible lines when the composer is unfocused and empty.
pub const REST_FIELD_LINES: usize = 1;
/// Minimum visible lines while the composer holds focus or a non-empty draft.
pub const FOCUSED_MIN_FIELD_LINES: usize = 3;
/// Hard ceiling on visible lines before the field scrolls internally (`CONV-22`).
pub const MAX_FIELD_LINES: usize = 8;

/// Maximum share of the panel body height that the text field may occupy.
pub const MAX_PANEL_HEIGHT_SHARE: f32 = 0.30;
/// Vertical chrome and outer margins around the text field inside a panel body
/// (inner frame margin 18 + border stroke 2 + section gap 8 + action row 28 +
/// outer top/bottom margins 16 = 72 pt).
const COMPOSER_CHROME_ALLOWANCE: f32 = 72.0;

fn safe_line_height(line_height: f32) -> f32 {
    if line_height.is_finite() && line_height > 0.0 {
        line_height
    } else {
        FieldText::DEFAULT.line_height
    }
}

fn lines_height(lines: usize, line_height: f32) -> f32 {
    let lines_u8 = u8::try_from(lines).unwrap_or(u8::MAX);
    f32::from(lines_u8) * line_height
}

/// Maximum text-field height permitted for `panel_height` in logical points.
#[must_use]
fn max_field_height_for_panel(panel_height: f32, line_height: f32) -> f32 {
    let line_height = safe_line_height(line_height);
    let rest_height = lines_height(REST_FIELD_LINES, line_height);
    let max_height = lines_height(MAX_FIELD_LINES, line_height);
    let safe_panel_height = if panel_height.is_finite() && panel_height > 0.0 {
        panel_height
    } else if panel_height.is_infinite() && panel_height.is_sign_positive() {
        f32::MAX
    } else {
        0.0
    };
    (safe_panel_height * MAX_PANEL_HEIGHT_SHARE).clamp(rest_height, max_height)
}

/// Minimum composer reservation needed to display a panel-clamped field plus
/// action row on a short panel without clipping the action row.
#[must_use]
pub(super) fn short_panel_composer_height(panel_height: f32, line_height: f32) -> f32 {
    let field_max = max_field_height_for_panel(panel_height, line_height);
    (field_max + COMPOSER_CHROME_ALLOWANCE).min(panel_height.max(0.0))
}

/// Computed row layout and vertical contribution of the staged attachment tile
/// tray inside the composer container frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AttachmentTrayLayout {
    /// Number of tile columns that fit in the composer's inner width (`>= 1`).
    pub columns: usize,
    /// Number of tile rows (`0` when no attachments are staged).
    pub rows: usize,
    /// Total vertical height added to the composer container frame, including
    /// the trailing [`SECTION_GAP`] separating the tray from the next section
    /// (`0.0` when empty). In a short panel this is the height that the space
    /// order gives to the tray.
    pub vertical_span: f32,
    /// How the tray is shown: all tiles, one line, or tiles that scroll below
    /// the line.
    pub mode: TrayMode,
}

/// Pure layout rule for the staged attachment tile tray, shared by pre-frame
/// reservation and attachment-tile rendering.
#[must_use]
pub fn attachment_tray_layout(attachment_count: usize, wrap_width: f32) -> AttachmentTrayLayout {
    if attachment_count == 0 {
        return AttachmentTrayLayout {
            columns: 1,
            rows: 0,
            vertical_span: 0.0,
            mode: TrayMode::Empty,
        };
    }
    let safe_width = if wrap_width.is_finite() {
        wrap_width.max(0.0)
    } else {
        0.0
    };
    let mut columns = 1usize;
    while columns < attachment_count {
        let next_cols = u16::try_from(columns + 1).unwrap_or(u16::MAX);
        let needed = f32::from(next_cols) * TILE_SIZE + f32::from(next_cols - 1) * TILE_GAP;
        if needed <= safe_width {
            columns += 1;
        } else {
            break;
        }
    }
    let rows = attachment_count.div_ceil(columns);
    let rows_u16 = u16::try_from(rows).unwrap_or(u16::MAX);
    let tiles_height = f32::from(rows_u16) * TILE_SIZE + f32::from(rows_u16.saturating_sub(1)) * TILE_GAP;
    AttachmentTrayLayout {
        columns,
        rows,
        vertical_span: tiles_height + SECTION_GAP,
        mode: TrayMode::Open,
    }
}

/// Inputs required to compute the composer layout once per frame before the
/// parent panel splits vertical space between the transcript and composer.
#[derive(Clone, Copy, Debug)]
pub struct ComposerLayoutInput<'a> {
    /// Stable per-panel salt matching [`super::ComposerProps::id_salt`].
    pub id_salt: &'a str,
    /// Whether the composer is active (`panel_focused && interactive`), matching
    /// [`super::ComposerProps::active`].
    pub active: bool,
    /// Whether the agent is live (`AgentProcessLife::Alive`).
    pub enabled: bool,
    /// Height of the enclosing panel body in logical points.
    pub panel_height: f32,
    /// Available outer width of the composer column in logical points (before
    /// the composer container frame's margins and border stroke).
    pub composer_width: f32,
    /// Whether an external file drag is hovering over the composer, matching
    /// [`super::ComposerProps::file_drop_hovered`].
    pub file_drop_hovered: bool,
    /// Font size and line height of the composer text field for this frame.
    pub field_text: FieldText,
    /// Height around the composer that the panel body keeps free: the gap
    /// above it and the margin below it.
    pub outer_margin: f32,
    /// Whether a permission card or a question card is open in this frame.
    /// The plan gives space to a card only then, so a card that closed does
    /// not keep the body for one more frame.
    pub card_open: bool,
}

/// Single-source-of-truth composer layout computed once per frame and shared
/// between parent panel reservation and composer widget rendering.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ComposerFrameLayout {
    /// Effective focus flag used for field sizing (after any press-release or
    /// model-picker lock).
    pub height_focused: bool,
    /// Font size and line height of the composer text field for this frame.
    pub field_text: FieldText,
    /// Computed text-field height, panel-clamped ceiling, and scrolling flag.
    pub field: ComposerFieldLayout,
    /// Computed attachment-tile grid and vertical height contribution.
    pub attachment_tray: AttachmentTrayLayout,
    /// Exact wrap width inside the composer container frame.
    pub wrap_width: f32,
    /// Enclosing panel body height used for clamping.
    pub panel_height: f32,
    /// Active flag (`panel_focused && interactive`) captured for this frame.
    pub active: bool,
    /// Live-agent flag captured for this frame.
    pub enabled: bool,
    /// Vertical chrome height inside the composer container frame excluding
    /// field, attachment tray, active card, recovery banner, and inline error.
    pub frame_chrome_height: f32,
    /// Predicted rendered height of the composer widget (`composer_rect.height()`)
    /// for this frame, before outer panel top/bottom margins.
    pub predicted_composer_height: f32,
    /// Heights of the body and the choices of an open card.
    pub card: CardSpace,
    /// The open card has the panel body alone: the composer is not shown.
    pub card_owns_body: bool,
    /// Reply is a separate, prompt-bound editor. The card stays in the body.
    pub(super) reply_in_bar: bool,
}

/// Whether this frame contains a primary pointer press inside `rect`.
pub(super) fn primary_press_in_rect(ui: &Ui, rect: Option<egui::Rect>) -> bool {
    let Some(rect) = rect else {
        return false;
    };
    let from_global = ui.ctx().layer_transform_from_global(ui.layer_id());
    ui.input(|input| {
        input.events.iter().any(|event| {
            matches!(
                event,
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    ..
                } if rect.contains(from_global.map_or(*pos, |transform| transform * *pos))
            )
        })
    })
}

/// Half-period of the composer caret blink (~1.9 toggles/s while focused).
const CARET_BLINK_HALF_CYCLE_SECS: f64 = 0.53;
/// Lead margin above egui's predicted frame subtraction (~16.7 ms) so a
/// scheduled caret blink never collapses into an immediate-repaint burst.
const CARET_BLINK_LEAD_SECS: f64 = 0.035;

/// Computed layout geometry of the conversation composer text field.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ComposerFieldLayout {
    /// Visible height of the text field in logical points.
    pub height: f32,
    /// Maximum height permitted for this panel height in logical points.
    pub max_height: f32,
    /// Whether `draft_lines` exceeds `max_height` and requires internal scrolling.
    pub is_scrolling: bool,
}

/// Pure height rule for the conversation composer text field.
///
/// Maps `(focused, draft_lines, panel_height, line_height)` to a [`ComposerFieldLayout`]:
/// - When unfocused and empty (`!focused && draft_lines == 0`): `1` line.
/// - When focused or holding a draft (`focused || draft_lines > 0`): at least
///   `3` lines, growing by `line_height` for each line in `draft_lines`.
/// - Clamped to `min(8 * line_height, panel_height * MAX_PANEL_HEIGHT_SHARE)`,
///   floored at `1` line so a very short panel never collapses the field below
///   one line.
#[must_use]
pub fn composer_field_layout(
    focused: bool,
    draft_lines: usize,
    panel_height: f32,
    line_height: f32,
) -> ComposerFieldLayout {
    let line_height = safe_line_height(line_height);
    let max_height = max_field_height_for_panel(panel_height, line_height);
    let min_lines = if focused || draft_lines > 0 {
        FOCUSED_MIN_FIELD_LINES
    } else {
        REST_FIELD_LINES
    };
    let min_height = lines_height(min_lines, line_height);
    // Any line count above MAX_FIELD_LINES exceeds 8 lines, so saturating at
    // MAX_FIELD_LINES + 1 preserves exact scrolling semantics for every `usize`
    // including `usize::MAX` without lossy float casts.
    let content_lines = draft_lines.clamp(REST_FIELD_LINES, MAX_FIELD_LINES + 1);
    let content_height = lines_height(content_lines, line_height);
    let height = content_height.max(min_height).min(max_height);
    let is_scrolling = content_height > max_height;
    ComposerFieldLayout {
        height,
        max_height,
        is_scrolling,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CachedDraftLines {
    text_hash: u64,
    text_len: usize,
    wrap_width_bits: u32,
    font_size_bits: u32,
    atlas_epoch: u64,
    lines: usize,
}

/// Non-animating per-composer height cache, action-row press lock, and bounded
/// one-shot settle guards.
///
/// Holds only the last rendered heights, focus and caret, a cached visual line count so
/// pointer-only frames avoid heap allocations and text shaping, a
/// press-to-release focus lock so clicking **Stop**, **Send**, or another
/// action-row button never moves the control under the pointer mid-click, and
/// one-shot settle counters so a dynamic mismatch can trigger at most one
/// follow-up repaint and never loop.
#[derive(Clone, Copy, Debug)]
pub(super) struct ComposerHeightState {
    initialized: bool,
    has_rendered: bool,
    last_rendered_height: f32,
    last_caret: Option<CCursor>,
    last_height_focused: bool,
    last_attachment_tray_height: f32,
    /// Field height that the draft asked for in the newest plan, before the
    /// space order.
    planned_field_want: f32,
    last_frame_chrome_height: f32,
    press_locked_focus: Option<bool>,
    picker_locked_focus: Option<bool>,
    cached_lines: Option<CachedDraftLines>,
    text_color: Color32,
    consecutive_reservation_repaints: u8,
    consecutive_field_settle_repaints: u8,
    last_field_settle_target: Option<f32>,
    #[cfg(test)]
    line_measure_count: usize,
    #[cfg(test)]
    reservation_settle_repaint_count: usize,
    #[cfg(test)]
    field_settle_repaint_count: usize,
}

impl Default for ComposerHeightState {
    fn default() -> Self {
        Self::new()
    }
}

/// Per-frame focus inputs passed to [`ComposerHeightState`] focus-resolution helpers.
#[derive(Clone, Copy, Debug)]
pub(super) struct FrameFocusFlags {
    pub(super) has_focus: bool,
    pub(super) primary_pressed_in_action_row: bool,
    pub(super) picker_open: bool,
    pub(super) enabled: bool,
}

impl ComposerHeightState {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            initialized: false,
            has_rendered: false,
            last_rendered_height: 0.0,
            last_caret: None,
            last_height_focused: false,
            last_attachment_tray_height: 0.0,
            planned_field_want: 0.0,
            last_frame_chrome_height: 0.0,
            press_locked_focus: None,
            picker_locked_focus: None,
            cached_lines: None,
            text_color: Color32::TRANSPARENT,
            consecutive_reservation_repaints: 0,
            consecutive_field_settle_repaints: 0,
            last_field_settle_target: None,
            #[cfg(test)]
            line_measure_count: 0,
            #[cfg(test)]
            reservation_settle_repaint_count: 0,
            #[cfg(test)]
            field_settle_repaint_count: 0,
        }
    }

    /// Latch the pre-open focus-height state when opening the model picker
    /// popup so opening or navigating the picker never jumps the field height.
    pub fn latch_picker_focus(&mut self, height_focused: bool) {
        self.initialized = true;
        self.picker_locked_focus = Some(height_focused);
    }

    /// Clear any model-picker focus-height lock when the picker closes.
    pub fn clear_picker_lock(&mut self) {
        self.picker_locked_focus = None;
    }

    /// Resolve the focus flag used for field sizing this frame, latching the
    /// pre-press state across an action-row pointer press through release and
    /// preserving the pre-open focus-height state while the model picker popup
    /// is open.
    pub fn resolve_focus_for_frame(&mut self, flags: FrameFocusFlags) -> bool {
        if !self.initialized {
            self.initialized = true;
            self.last_height_focused = flags.has_focus;
        }
        if !flags.enabled {
            self.press_locked_focus = None;
            self.picker_locked_focus = None;
            return false;
        }
        if flags.picker_open {
            let locked = *self.picker_locked_focus.get_or_insert(self.last_height_focused);
            if flags.primary_pressed_in_action_row {
                self.press_locked_focus = Some(locked);
            }
            return locked;
        }
        self.picker_locked_focus = None;
        if flags.primary_pressed_in_action_row {
            self.press_locked_focus = Some(self.last_height_focused);
        }
        self.press_locked_focus.unwrap_or(flags.has_focus)
    }

    /// Inspect the effective focus flag without mutating state.
    #[must_use]
    pub const fn effective_focus_now(&self, flags: FrameFocusFlags) -> bool {
        if !flags.enabled {
            return false;
        }
        if flags.picker_open {
            if let Some(locked) = self.picker_locked_focus {
                return locked;
            }
            return if self.initialized {
                self.last_height_focused
            } else {
                flags.has_focus
            };
        }
        if flags.primary_pressed_in_action_row && self.initialized {
            self.last_height_focused
        } else if let Some(locked) = self.press_locked_focus {
            locked
        } else {
            flags.has_focus
        }
    }

    /// Release the action-row press lock once the primary button is no longer held.
    pub fn release_press_lock_if_pointer_up(&mut self, primary_down: bool) {
        if !primary_down {
            self.press_locked_focus = None;
        }
    }

    /// A smaller field should keep the typing line in view. Leave a selection
    /// or a draft scrolled away from that line where the person put it.
    fn keep_caret_in_view(&mut self, ui: &Ui, edit: &TextEditOutput, height: f32) {
        let caret = edit
            .cursor_range
            .filter(|range| range.is_empty() && edit.response.has_focus() && !edit.response.dragged())
            .map(|range| range.primary);
        let previous = std::mem::replace(&mut self.last_caret, caret);
        let Some(caret) = caret else { return };
        // On the first paste TextEdit can still show the empty field for one frame.
        // Compare with its painted position when the text appears.
        if edit.galley.text().is_empty() {
            self.last_caret = Some(CCursor::new(0));
            return;
        }
        // Shift+Enter moves the caret before TextEdit handles the frame.
        let edited = edit.response.changed() || previous.is_some_and(|last| last != caret);
        if !edited && (previous.is_none() || height >= self.last_rendered_height) {
            return;
        }
        let row = edit.galley.pos_from_cursor(caret).translate(edit.galley_pos.to_vec2());
        let view = ui.clip_rect();
        let tolerance = 1.0 / ui.pixels_per_point();
        let fits = |height| row.top() >= view.top() - tolerance && row.bottom() <= view.top() + height + tolerance;
        if !edited && !fits(self.last_rendered_height) {
            return;
        }
        // Replace the editor's padded scroll target. The usual spacing on both
        // sides can push even a fully visible row out of a one-line field.
        if fits(view.height()) {
            ui.scroll_to_rect(view, None);
        } else {
            ui.scroll_to_rect(row, Some(Align::Center));
        }
    }

    /// Record the rendered layout heights and effective focus from this frame.
    pub fn record_rendered(&mut self, layout: &ComposerFrameLayout) {
        self.initialized = true;
        self.has_rendered = true;
        self.last_rendered_height = layout.field.height;
        self.last_height_focused = layout.height_focused;
        self.last_attachment_tray_height = layout.attachment_tray.vertical_span;
        self.last_frame_chrome_height = layout.frame_chrome_height;
    }

    /// Bounded one-shot guard for the parent panel's reservation settle check.
    ///
    /// Fires at most one repaint for a real one-frame dynamic-height change
    /// (active card, recovery banner, or inline refusal opening/closing/resizing)
    /// and never allows consecutive mismatched frames to form a repaint loop.
    pub fn should_request_reservation_settle_repaint(&mut self, reserved_h: f32, actual_reserved: f32) -> bool {
        if (actual_reserved - reserved_h).abs() <= 1.0 {
            self.consecutive_reservation_repaints = 0;
            return false;
        }
        if self.consecutive_reservation_repaints >= 1 {
            return false;
        }
        self.consecutive_reservation_repaints = 1;
        #[cfg(test)]
        {
            self.reservation_settle_repaint_count = self.reservation_settle_repaint_count.saturating_add(1);
        }
        true
    }

    /// Bounded one-shot guard for post-frame field-height settlement after
    /// in-frame draft edits inside `conversation_composer::show`.
    pub fn should_request_field_settle_repaint(
        &mut self,
        rendered_height: f32,
        post_height: f32,
        input_mutated: bool,
    ) -> bool {
        if (post_height - rendered_height).abs() <= 0.5 {
            self.consecutive_field_settle_repaints = 0;
            self.last_field_settle_target = None;
            return false;
        }
        if self.consecutive_field_settle_repaints >= 1 {
            let converged_before_new_edit = input_mutated
                && self
                    .last_field_settle_target
                    .is_some_and(|prev| (rendered_height - prev).abs() <= 0.5);
            if !converged_before_new_edit {
                return false;
            }
        }
        self.consecutive_field_settle_repaints = self.consecutive_field_settle_repaints.saturating_add(1).min(2);
        self.last_field_settle_target = Some(post_height);
        #[cfg(test)]
        {
            self.field_settle_repaint_count = self.field_settle_repaint_count.saturating_add(1);
        }
        true
    }

    /// Measure the visual wrapped line count of `text`, reusing the cached count
    /// whenever text, wrap width, font size, and font atlas epoch are unchanged.
    pub fn measure_draft_lines(&mut self, ui: &Ui, text: &str, field_text: FieldText, wrap_width: f32) -> usize {
        if text.is_empty() {
            self.cached_lines = None;
            return 0;
        }
        let text_hash = hash_str(text);
        let text_len = text.len();
        let wrap_width_bits = wrap_width.to_bits();
        let font_size_bits = field_text.size.to_bits();
        let atlas_epoch = crate::typeface::font_atlas_epoch(ui.ctx());
        if let Some(cached) = self.cached_lines
            && cached.text_hash == text_hash
            && cached.text_len == text_len
            && cached.wrap_width_bits == wrap_width_bits
            && cached.font_size_bits == font_size_bits
            && cached.atlas_epoch == atlas_epoch
        {
            return cached.lines;
        }

        let font_id = FontId::proportional(field_text.size);
        let job = draft_layout_job(text, &font_id, field_text.line_height, self.text_color, wrap_width);
        let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
        let lines = galley.rows.len().max(1);
        self.cached_lines = Some(CachedDraftLines {
            text_hash,
            text_len,
            wrap_width_bits,
            font_size_bits,
            atlas_epoch,
            lines,
        });
        #[cfg(test)]
        {
            self.line_measure_count = self.line_measure_count.saturating_add(1);
        }
        lines
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) const fn line_measure_count(&self) -> usize {
        self.line_measure_count
    }

    /// Height of the parts that the space order sized in the newest painted
    /// frame without the card: the field, the tray and the frame chrome.
    /// `None` before the first painted frame.
    pub(super) fn painted_plan_parts(&self) -> Option<f32> {
        self.has_rendered
            .then_some(self.last_rendered_height + self.last_attachment_tray_height + self.last_frame_chrome_height)
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) const fn last_rendered_height(&self) -> f32 {
        self.last_rendered_height
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) const fn reservation_settle_repaint_count(&self) -> usize {
        self.reservation_settle_repaint_count
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) const fn field_settle_repaint_count(&self) -> usize {
        self.field_settle_repaint_count
    }
}

impl ComposerWidgetState {
    fn resolve_layout_focus(&mut self, focus: ComposerFocusInput, press_in_row: bool, latch: bool) -> bool {
        let raw_focused = composer_focus_for_layout(focus);
        let flags = FrameFocusFlags {
            has_focus: raw_focused,
            primary_pressed_in_action_row: press_in_row,
            picker_open: self.model_picker.is_open(),
            enabled: focus.enabled,
        };
        if latch {
            self.height.resolve_focus_for_frame(flags)
        } else {
            self.height.effective_focus_now(flags)
        }
    }

    fn evaluate_field_layout(
        &mut self,
        ui: &Ui,
        height_focused: bool,
        wrap_width: f32,
        panel_height: f32,
        field_text: FieldText,
    ) -> (ComposerFieldLayout, usize) {
        let draft_lines = self
            .height
            .measure_draft_lines(ui, &self.draft.text, field_text, wrap_width);
        let field = composer_field_layout(height_focused, draft_lines, panel_height, field_text.line_height);
        (field, draft_lines)
    }

    /// Compute the complete composer layout once for the current frame.
    ///
    /// Callers that reserve vertical space before rendering the composer (such
    /// as `conversation_body.rs`) pass the returned [`ComposerFrameLayout`] into
    /// [`super::ComposerProps::frame_layout`] so reservation and rendering read
    /// the exact same focus, wrapped draft line count, attachment tray height,
    /// panel height, and frame chrome.
    pub fn plan_frame_layout(&mut self, ui: &Ui, input: ComposerLayoutInput<'_>) -> ComposerFrameLayout {
        let text_edit_id = composer_text_edit_id(input.id_salt);
        let has_focus = ui.memory(|mem| mem.has_focus(text_edit_id));
        let pressed_in_action_row = primary_press_in_rect(ui, self.last_action_row_rect)
            || (input.card_open && primary_press_in_rect(ui, self.last_drop_rect));
        let frame_margin = composer_frame_total_margin_sum(input.enabled, input.file_drop_hovered);
        let wrap_width = (input.composer_width - frame_margin.x).max(40.0);
        let frame_chrome_height = frame_margin.y + SECTION_GAP + CTRL_SIZE;
        let height_focused = self.resolve_layout_focus(
            ComposerFocusInput {
                has_focus,
                wants_initial_focus: self.wants_focus(),
                active: input.active,
                enabled: input.enabled,
            },
            pressed_in_action_row,
            true,
        );
        self.height.text_color = FieldText::color(input.enabled);
        let (field_want, draft_lines) =
            self.evaluate_field_layout(ui, height_focused, wrap_width, input.panel_height, input.field_text);
        self.height.planned_field_want = field_want.height;
        let other_parts = self.fixed_parts_outside_the_plan();
        let (plan, tray_grid) = self.plan_short_panel_space(
            &input,
            wrap_width,
            input.outer_margin + frame_chrome_height + other_parts,
            field_want.height,
        );
        let card = planned_card_space(self.card_measure.as_ref(), &plan);
        let field = fit_field_to_plan(field_want, draft_lines, plan.draft, input.field_text.line_height);
        let attachment_tray = AttachmentTrayLayout {
            vertical_span: plan.tray,
            mode: plan.tray_mode,
            ..tray_grid
        };
        let predicted_composer_height = if plan.card_owns_body {
            self.card_measure.as_ref().map_or(0.0, |card| card.fixed_alone) + plan.card_body + plan.choices
        } else {
            frame_chrome_height
                + attachment_tray.vertical_span
                + field.height
                + other_parts
                + plan.card_body
                + plan.choices
        };
        ComposerFrameLayout {
            height_focused,
            field_text: input.field_text,
            field,
            attachment_tray,
            wrap_width,
            panel_height: input.panel_height,
            active: input.active,
            enabled: input.enabled,
            frame_chrome_height,
            predicted_composer_height,
            card,
            card_owns_body: plan.card_owns_body,
            reply_in_bar: false,
        }
    }

    /// The prompt bar owns the only editor on this mirror. Fit the
    /// question without the draft, its attachments or a height warning.
    pub(crate) fn reserve_only_question(&self, layout: &mut ComposerFrameLayout, margin: f32) {
        layout.reply_in_bar = true;
        layout.card_owns_body = false;
        layout.predicted_composer_height = 0.0;
        if let Some(card) = &self.card_measure {
            let fixed = (card.height - card.shown() - card.note).max(0.0);
            let plan = super::space_order::plan_card_alone(
                layout.panel_height,
                fixed + margin,
                card.body_flex(),
                card.choices_flex(),
            );
            layout.card = planned_card_space(Some(card), &plan);
            layout.predicted_composer_height = fixed + plan.card_body + plan.choices;
        }
    }

    /// Bounded one-shot check for whether the parent panel should schedule a
    /// settle repaint when a dynamic card, banner, or inline error changed the
    /// rendered composer height relative to `reserved_h`.
    pub fn should_request_reservation_settle_repaint(&mut self, reserved_h: f32, actual_reserved: f32) -> bool {
        self.height
            .should_request_reservation_settle_repaint(reserved_h, actual_reserved)
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) const fn last_rendered_field_height(&self) -> f32 {
        self.height.last_rendered_height()
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) const fn reservation_settle_repaint_count(&self) -> usize {
        self.height.reservation_settle_repaint_count()
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) const fn field_settle_repaint_count(&self) -> usize {
        self.height.field_settle_repaint_count()
    }
}

/// Output of rendering the multiline composer text field.
pub(super) struct MultilineFieldResult {
    pub(super) field_height: f32,
    pub(super) is_scrolling: bool,
    pub(super) scroll_offset_y: f32,
    pub(super) changed: bool,
    #[cfg(test)]
    pub(super) field_rect: egui::Rect,
}

/// Render the multiline prompt field sized strictly by `frame_layout`.
pub(super) fn show_multiline_field(
    ui: &mut Ui,
    state: &mut ComposerWidgetState,
    text_edit_id: Id,
    placeholder: &str,
    enabled: bool,
    interactive: bool,
    frame_layout: &ComposerFrameLayout,
) -> MultilineFieldResult {
    let available_width = frame_layout.wrap_width;
    let field_text = frame_layout.field_text;
    let font_id = FontId::proportional(field_text.size);
    let layout = frame_layout.field;

    let previous_len = state.draft.text.len();
    let mut truncated = false;
    let mut changed = false;

    let scroll_output = ScrollArea::vertical()
        .id_salt((text_edit_id, "scroll"))
        // The next drag frame must see the offset for the height just painted.
        .animated(false)
        .min_scrolled_height(layout.height)
        .max_height(layout.height)
        .show(ui, |ui| {
            let has_kbd_focus = interactive && ui.memory(|mem| mem.has_focus(text_edit_id));
            let viewport_focused = ui.input(|i| i.focused);
            let now = ui.input(|i| i.time);
            ui.visuals_mut().text_cursor.blink = false;
            if has_kbd_focus && viewport_focused {
                let last_interaction = *state.last_caret_activity.get_or_insert(now);
                let (caret_visible, wake_in) = caret_blink_schedule(now, last_interaction);
                if !caret_visible {
                    ui.visuals_mut().text_cursor.stroke.width = 0.0;
                }
                ui.ctx().request_repaint_after(wake_in);
            } else {
                state.last_caret_activity = None;
            }

            let text_color = FieldText::color(enabled);
            let layouter_font = font_id.clone();
            let mut layouter = |ui: &Ui, text: &dyn egui::TextBuffer, wrap_width: f32| {
                let job = draft_layout_job(
                    text.as_str(),
                    &layouter_font,
                    field_text.line_height,
                    text_color,
                    wrap_width,
                );
                ui.fonts_mut(|fonts| fonts.layout_job(job))
            };

            let mut buffer = ByteLimitedBuffer::new(&mut state.draft.text, ComposerLimits::MAX_DRAFT_BYTES);
            let edit = TextEdit::multiline(&mut buffer)
                .id(text_edit_id)
                .frame(egui::Frame::NONE)
                .font(font_id.clone())
                .text_color(text_color)
                .hint_text(
                    egui::RichText::new(placeholder)
                        .size(field_text.size)
                        .line_height(Some(field_text.line_height))
                        .color(theme::FG_DIM()),
                )
                .desired_width(available_width)
                .desired_rows(1)
                .min_size(egui::vec2(available_width, layout.height))
                .layouter(&mut layouter)
                .event_filter(COMPOSER_EVENT_FILTER)
                .return_key(None)
                .interactive(interactive);

            let output = edit.show(ui);
            state.height.keep_caret_in_view(ui, &output, layout.height);
            let response = output.response;
            truncated = buffer.was_truncated();
            changed = response.changed();
            if changed || response.gained_focus() {
                state.last_caret_activity = Some(now);
            }
        });

    state.height.record_rendered(frame_layout);
    if changed && state.draft.text.len() != previous_len {
        state.history.reset_navigation();
    }
    if truncated {
        state.set_submit_error(format!(
            "draft length exceeds limit of {} bytes; extra text was not inserted",
            ComposerLimits::MAX_DRAFT_BYTES
        ));
    } else if changed {
        clear_error_if_valid(state);
    }

    MultilineFieldResult {
        field_height: layout.height,
        is_scrolling: layout.is_scrolling,
        scroll_offset_y: scroll_output.state.clamped_offset().y,
        changed,
        #[cfg(test)]
        field_rect: scroll_output.inner_rect,
    }
}

/// Release any action-row press lock once the primary button is up and request
/// at most one bounded settle repaint if an in-frame edit or focus change
/// inside `show()` altered the post-frame field height relative to what was
/// painted this frame.
pub(super) fn settle_composer_height_after_frame(
    ui: &Ui,
    state: &mut ComposerWidgetState,
    text_edit_id: Id,
    frame_layout: &ComposerFrameLayout,
    input_mutated: bool,
) {
    let primary_down = ui.input(|i| i.pointer.primary_down());
    state.height.release_press_lock_if_pointer_up(primary_down);
    let post_has_focus = ui.memory(|mem| mem.has_focus(text_edit_id));
    let post_focused = state.resolve_layout_focus(
        ComposerFocusInput {
            has_focus: post_has_focus,
            wants_initial_focus: state.wants_focus(),
            active: frame_layout.active,
            enabled: frame_layout.enabled,
        },
        false,
        false,
    );
    let (post_layout, _) = state.evaluate_field_layout(
        ui,
        post_focused,
        frame_layout.wrap_width,
        frame_layout.panel_height,
        frame_layout.field_text,
    );
    // Compare the heights that the draft asks for. The space order can show
    // the field smaller than that, and such a field is already settled.
    if state.height.should_request_field_settle_repaint(
        state.height.planned_field_want,
        post_layout.height,
        input_mutated,
    ) {
        ui.ctx().request_repaint();
    }
}

fn draft_layout_job(
    text: &str,
    font_id: &FontId,
    line_height: f32,
    color: Color32,
    wrap_width: f32,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::single_section(
        text.to_owned(),
        egui::text::TextFormat {
            font_id: font_id.clone(),
            color,
            line_height: Some(line_height),
            ..egui::text::TextFormat::default()
        },
    );
    job.wrap.max_width = wrap_width;
    job
}

fn hash_str(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

fn caret_blink_schedule(now: f64, last_interaction: f64) -> (bool, Duration) {
    let elapsed = (now - last_interaction).max(0.0);
    let full_cycle = 2.0 * CARET_BLINK_HALF_CYCLE_SECS;
    let phase = (elapsed + CARET_BLINK_LEAD_SECS) % full_cycle;
    let visible = phase < CARET_BLINK_HALF_CYCLE_SECS;
    let remaining = if visible {
        CARET_BLINK_HALF_CYCLE_SECS - phase
    } else {
        full_cycle - phase
    };
    (visible, Duration::from_secs_f64(remaining + CARET_BLINK_LEAD_SECS))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: f32, expected: f32, context: &str) {
        assert!(
            (actual - expected).abs() < 1e-4,
            "{context}: expected {expected}, got {actual}"
        );
    }

    const BODY_SIZES: [f32; 2] = [15.0, 18.0];

    #[test]
    fn field_text_for_body_size_maps_valid_and_degenerate_inputs() {
        for (body, ppp, expected_size, expected_line) in [
            (15.0, 1.0, 15.0, 23.0),
            (16.0, 1.0, 16.0, 24.0),
            (17.0, 1.0, 17.0, 26.0),
            (18.0, 1.0, 18.0, 27.0),
            (15.0, 1.25, 15.0, 22.4),
            (17.0, 1.25, 17.0, 25.6),
            (15.0, 2.0, 15.0, 22.5),
            (16.0, 2.0, 16.0, 24.0),
            (17.0, 2.0, 17.0, 25.5),
            (18.0, 2.0, 18.0, 27.0),
            (8.0, 1.0, 8.0, 12.0),
            (7.9, 1.0, 14.0, 21.0),
            (0.0, 1.0, 14.0, 21.0),
            (-10.0, 1.0, 14.0, 21.0),
            (f32::NAN, 1.0, 14.0, 21.0),
            (f32::INFINITY, 1.0, 14.0, 21.0),
            (15.0, 0.0, 15.0, 23.0),
            (15.0, -2.0, 15.0, 23.0),
            (15.0, f32::NAN, 15.0, 23.0),
            (15.0, f32::INFINITY, 15.0, 23.0),
        ] {
            let ft = FieldText::for_body_size(body, ppp);
            assert_close(ft.size, expected_size, &format!("size for body={body} ppp={ppp}"));
            assert_close(
                ft.line_height,
                expected_line,
                &format!("line_height for body={body} ppp={ppp}"),
            );
        }
    }

    #[test]
    fn panel_height_share_clamps_eight_line_draft_at_600_pt_and_fits_at_720_pt_for_18_pt_body() {
        let ft = FieldText::for_body_size(18.0, 1.0);
        assert_close(ft.line_height, 27.0, "18 pt line height at 1.0 ppp");

        // 600 pt body: 30% share = 180 pt (< 8 * 27 = 216 pt), so an 8-line draft clamps to 180 pt and scrolls.
        let clamped = composer_field_layout(true, 8, 600.0, ft.line_height);
        assert_close(clamped.height, 180.0, "600 pt panel 8-line height");
        assert_close(clamped.max_height, 180.0, "600 pt panel max height");
        assert!(
            clamped.is_scrolling,
            "8-line draft at 18 pt must scroll in a 600 pt panel"
        );

        // 720 pt body: 30% share = 216 pt (= 8 * 27), so an 8-line draft fits without scrolling.
        let exact = composer_field_layout(true, 8, 720.0, ft.line_height);
        assert_close(exact.height, 216.0, "720 pt panel 8-line height");
        assert_close(exact.max_height, 216.0, "720 pt panel max height");
        assert!(
            !exact.is_scrolling,
            "8-line draft at 18 pt must not scroll in a 720 pt panel"
        );
    }

    #[test]
    fn pure_height_rule_covers_rest_focus_draft_and_panel_share_exhaustively() {
        // Tall panel (800 pt): share = 240 pt -> capped at 8 lines for both 15 pt (184 pt) and 18 pt (216 pt).
        let tall = 800.0;
        for body in BODY_SIZES {
            let ft = FieldText::for_body_size(body, 1.0);
            let max_h = 8.0 * ft.line_height;

            let rest = composer_field_layout(false, 0, tall, ft.line_height);
            assert_close(rest.height, ft.line_height, &format!("body={body} rest"));
            assert_close(rest.max_height, max_h, &format!("body={body} tall max"));
            assert!(!rest.is_scrolling);

            let focused_empty = composer_field_layout(true, 0, tall, ft.line_height);
            assert_close(
                focused_empty.height,
                3.0 * ft.line_height,
                &format!("body={body} focused empty"),
            );
            assert!(!focused_empty.is_scrolling);

            // Focused or with a draft: at least 3 lines, growing line by line up to 8 lines, then scrolling.
            for focused in [false, true] {
                for lines in 1..=12 {
                    let layout = composer_field_layout(focused, lines, tall, ft.line_height);
                    let expected_lines = lines.clamp(FOCUSED_MIN_FIELD_LINES, MAX_FIELD_LINES);
                    let expected_h = f32::from(u8::try_from(expected_lines).expect("<= 8")) * ft.line_height;
                    assert_close(
                        layout.height,
                        expected_h,
                        &format!("body={body} focused={focused} tall lines={lines}"),
                    );
                    assert_eq!(
                        layout.is_scrolling,
                        lines > MAX_FIELD_LINES,
                        "body={body} focused={focused} tall scrolling mismatch for lines={lines}"
                    );
                }
            }
        }
    }

    #[test]
    fn pure_height_rule_clamps_by_panel_height_share_and_handles_short_and_degenerate_panels() {
        for body in BODY_SIZES {
            let ft = FieldText::for_body_size(body, 1.0);
            let rest_h = ft.line_height;
            let max_h = 8.0 * ft.line_height;

            // Medium panel sized so 30% share equals exactly 5 lines.
            let five_lines_h = 5.0 * ft.line_height;
            let medium_panel = five_lines_h / MAX_PANEL_HEIGHT_SHARE;
            for focused in [false, true] {
                for lines in 0..=10 {
                    let layout = composer_field_layout(focused, lines, medium_panel, ft.line_height);
                    assert_close(layout.max_height, five_lines_h, &format!("body={body} medium max"));
                    assert!(layout.height <= five_lines_h + 1e-4);
                    assert!(layout.height >= rest_h - 1e-4);
                    assert_eq!(
                        layout.is_scrolling,
                        lines > 5,
                        "body={body} focused={focused} medium scroll lines={lines}"
                    );
                }
            }

            // Very short panel (140 pt): share = 42 pt (< 2 lines for both 15 pt and 18 pt).
            let short_cap = 140.0 * MAX_PANEL_HEIGHT_SHARE;
            let unfocused_empty = composer_field_layout(false, 0, 140.0, ft.line_height);
            assert_close(unfocused_empty.height, rest_h, &format!("body={body} short rest"));
            assert_close(unfocused_empty.max_height, short_cap, &format!("body={body} short max"));
            assert!(!unfocused_empty.is_scrolling);

            for lines in [0, 1] {
                let short = composer_field_layout(true, lines, 140.0, ft.line_height);
                assert_close(
                    short.height,
                    short_cap,
                    &format!("body={body} short focused lines={lines}"),
                );
                assert_close(short.max_height, short_cap, &format!("body={body} short max"));
                assert!(!short.is_scrolling, "body={body}: {lines} line(s) fit in 42 pt");
            }
            for lines in [2, 3] {
                let short = composer_field_layout(true, lines, 140.0, ft.line_height);
                assert_close(short.height, short_cap, &format!("body={body} short lines={lines}"));
                assert!(short.is_scrolling, "body={body}: {lines} lines exceed 42 pt");
            }

            // Ultra-short and degenerate panel heights always floor safely at 1 line.
            for degenerate in [0.0, -50.0, 20.0, 69.0, f32::NAN, f32::NEG_INFINITY] {
                for focused in [false, true] {
                    let empty = composer_field_layout(focused, 0, degenerate, ft.line_height);
                    assert_close(empty.height, rest_h, &format!("body={body} degenerate empty"));
                    assert_close(empty.max_height, rest_h, &format!("body={body} degenerate max"));
                    assert!(!empty.is_scrolling);

                    let two = composer_field_layout(focused, 2, degenerate, ft.line_height);
                    assert_close(two.height, rest_h, &format!("body={body} degenerate 2 lines"));
                    assert!(two.is_scrolling);
                }
            }

            // Unconstrained (+INF) panel height uses the 8-line cap, and usize::MAX never overflows.
            let inf_huge = composer_field_layout(true, usize::MAX, f32::INFINITY, ft.line_height);
            assert_close(inf_huge.height, max_h, &format!("body={body} +inf usize::MAX height"));
            assert_close(inf_huge.max_height, max_h, &format!("body={body} +inf max_height"));
            assert!(inf_huge.is_scrolling);
        }
    }

    #[test]
    fn pure_height_rule_is_monotonic_in_focus_lines_and_panel_height() {
        let panel_heights = [0.0, 40.0, 80.0, 120.0, 158.0, 180.0, 240.0, 360.0, 480.0, 600.0, 1200.0];
        let line_counts = [0, 1, 2, 3, 4, 5, 7, 8, 9, 20, usize::MAX];

        for body in BODY_SIZES {
            let ft = FieldText::for_body_size(body, 1.0);
            for &h in &panel_heights {
                for &lines in &line_counts {
                    let unf = composer_field_layout(false, lines, h, ft.line_height);
                    let foc = composer_field_layout(true, lines, h, ft.line_height);
                    assert!(foc.height >= unf.height - 1e-4);
                    assert!(foc.height <= foc.max_height + 1e-4);
                    assert!(unf.height >= ft.line_height - 1e-4);
                }
                for focused in [false, true] {
                    for pair in line_counts.windows(2) {
                        let a = composer_field_layout(focused, pair[0], h, ft.line_height);
                        let b = composer_field_layout(focused, pair[1], h, ft.line_height);
                        assert!(b.height >= a.height - 1e-4);
                    }
                }
            }

            for focused in [false, true] {
                for &lines in &line_counts {
                    for pair in panel_heights.windows(2) {
                        let a = composer_field_layout(focused, lines, pair[0], ft.line_height);
                        let b = composer_field_layout(focused, lines, pair[1], ft.line_height);
                        assert!(b.height >= a.height - 1e-4);
                        assert!(b.max_height >= a.max_height - 1e-4);
                    }
                }
            }
        }
    }

    #[test]
    fn composer_focus_for_layout_covers_all_sixteen_input_combinations() {
        for has_focus in [false, true] {
            for wants_initial_focus in [false, true] {
                for active in [false, true] {
                    for enabled in [false, true] {
                        let expected = enabled && (has_focus || (active && wants_initial_focus));
                        let actual = composer_focus_for_layout(ComposerFocusInput {
                            has_focus,
                            wants_initial_focus,
                            active,
                            enabled,
                        });
                        assert_eq!(
                            actual, expected,
                            "mismatch for has_focus={has_focus} wants={wants_initial_focus} active={active} enabled={enabled}"
                        );
                    }
                }
            }
        }
        let check = |has_focus, wants_initial_focus, active, enabled| {
            composer_focus_for_layout(ComposerFocusInput {
                has_focus,
                wants_initial_focus,
                active,
                enabled,
            })
        };
        // Unfocused or non-interactive panel with a pending focus request never counts as focused.
        assert!(!check(false, true, false, true));
        // Exited agent never counts as focused even if active and pending.
        assert!(!check(false, true, true, false));
        assert!(!check(true, false, true, false));
        // Active live panel consumes a pending focus request on the same frame.
        assert!(check(false, true, true, true));
    }

    #[test]
    fn attachment_tray_layout_matches_tile_grid_geometry() {
        let empty = attachment_tray_layout(0, 600.0);
        assert_eq!(empty.rows, 0);
        assert_close(empty.vertical_span, 0.0, "empty tray");

        let one = attachment_tray_layout(1, 600.0);
        assert_eq!(one.columns, 1);
        assert_eq!(one.rows, 1);
        assert_close(one.vertical_span, TILE_SIZE + SECTION_GAP, "one attachment");

        // Width 130 fits 2 tiles (56 + 8 + 56 = 120 <= 130), not 3 (184 > 130).
        let five_narrow = attachment_tray_layout(5, 130.0);
        assert_eq!(five_narrow.columns, 2);
        assert_eq!(five_narrow.rows, 3);
        assert_close(
            five_narrow.vertical_span,
            3.0 * TILE_SIZE + 2.0 * TILE_GAP + SECTION_GAP,
            "five attachments at 130 pt",
        );

        // Degenerate/NaN widths still safely use 1 column per row.
        let nan_width = attachment_tray_layout(2, f32::NAN);
        assert_eq!(nan_width.columns, 1);
        assert_eq!(nan_width.rows, 2);
        assert_close(
            nan_width.vertical_span,
            2.0 * TILE_SIZE + TILE_GAP + SECTION_GAP,
            "two attachments at NaN width",
        );
    }

    #[test]
    fn bounded_settle_repaints_allow_at_most_one_extra_repaint_never_a_loop() {
        let mut state = ComposerHeightState::new();
        let mut fired = 0usize;
        for _ in 0..60 {
            if state.should_request_reservation_settle_repaint(135.0, 93.0) {
                fired += 1;
            }
        }
        assert_eq!(fired, 1, "stubborn reservation mismatch must fire at most once");

        // A matching frame clears the one-shot latch so a later real card transition can settle once.
        assert!(!state.should_request_reservation_settle_repaint(93.0, 93.0));
        assert!(state.should_request_reservation_settle_repaint(93.0, 240.0));
        assert!(!state.should_request_reservation_settle_repaint(93.0, 240.0));

        let lh = FieldText::for_body_size(18.0, 1.0).line_height;
        let mut field_fired = 0usize;
        for _ in 0..60 {
            if state.should_request_field_settle_repaint(3.0 * lh, lh, false) {
                field_fired += 1;
            }
        }
        assert_eq!(field_fired, 1, "stubborn field mismatch must fire at most once");

        // A matching frame resets the field latch; two consecutive converging input edits both settle.
        assert!(!state.should_request_field_settle_repaint(lh, lh, false));
        assert!(state.should_request_field_settle_repaint(3.0 * lh, 4.0 * lh, true));
        assert!(state.should_request_field_settle_repaint(4.0 * lh, 5.0 * lh, true));
        assert!(!state.should_request_field_settle_repaint(4.0 * lh, 5.0 * lh, true));
    }

    #[test]
    fn picker_focus_lock_preserves_pre_open_height_state_and_clears_on_close_or_disable() {
        let flags = |has_focus, picker_open, enabled| FrameFocusFlags {
            has_focus,
            primary_pressed_in_action_row: false,
            picker_open,
            enabled,
        };
        let mut state = ComposerHeightState::new();
        // Focused before opening -> stays true while picker is open even if raw focus drops.
        assert!(state.resolve_focus_for_frame(flags(true, false, true)));
        state.latch_picker_focus(true);
        assert!(state.resolve_focus_for_frame(flags(false, true, true)));
        assert!(state.effective_focus_now(flags(false, true, true)));
        // Closing releases the lock and returns to live raw focus.
        assert!(!state.resolve_focus_for_frame(flags(false, false, true)));
        assert!(state.resolve_focus_for_frame(flags(true, false, true)));

        // Unfocused before opening -> stays false while picker is open even if raw focus changes.
        let mut unfocused = ComposerHeightState::new();
        assert!(!unfocused.resolve_focus_for_frame(flags(false, false, true)));
        unfocused.latch_picker_focus(false);
        assert!(!unfocused.resolve_focus_for_frame(flags(true, true, true)));
        assert!(!unfocused.effective_focus_now(flags(true, true, true)));

        // Disabling (exited agent) always clears locks and yields false.
        let mut disabled = ComposerHeightState::new();
        assert!(disabled.resolve_focus_for_frame(flags(true, false, true)));
        disabled.latch_picker_focus(true);
        assert!(!disabled.resolve_focus_for_frame(flags(true, true, false)));
        assert!(!disabled.effective_focus_now(flags(true, true, false)));
    }
}
