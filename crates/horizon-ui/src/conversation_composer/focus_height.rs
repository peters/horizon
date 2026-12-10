//! Pure height layout rule and multiline text-field rendering for the
//! conversation composer.
//!
//! ## Height rule (single source of truth)
//! [`composer_field_layout`] maps `(focused, draft_lines, panel_height)` to
//! `(height, max_height, is_scrolling)` with no animation loop and no idle
//! repaints:
//! - **Rest height:** [`REST_FIELD_HEIGHT`] (`1` line = `21.0` pt) when
//!   unfocused and `draft_lines == 0`.
//! - **Focused / draft minimum:** [`FOCUSED_MIN_FIELD_HEIGHT`] (`3` lines =
//!   `63.0` pt) when `focused` is `true` or `draft_lines > 0`. Focus loss with
//!   a non-empty draft keeps the grown height so typed text stays readable and
//!   never jumps when focus moves elsewhere.
//! - **Draft growth:** grows line by line with `draft_lines`
//!   (`draft_lines * FIELD_LINE_HEIGHT`).
//! - **Panel-clamped maximum:** `min(MAX_FIELD_HEIGHT, panel_height * MAX_PANEL_HEIGHT_SHARE)`,
//!   floored at [`REST_FIELD_HEIGHT`] so a very short panel never collapses the
//!   field below one line.
//!
//! ## Redraw surface (UI perf checklist)
//! No animation timer runs. A height change occurs only when keyboard focus
//! changes, the draft's visual line count changes, or the panel height/wrap
//! width changes. Pointer-only frames reuse the cached wrapped line count with
//! zero heap allocations and request zero repaints (while focused in a focused
//! window, only the existing caret-blink timer schedules wakeups).

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::Duration;

use egui::{Color32, FontId, Id, ScrollArea, TextEdit, Ui};
use horizon_conversation::ComposerLimits;

use super::input::{ByteLimitedBuffer, COMPOSER_EVENT_FILTER};
use super::paint::{FIELD_FONT_SIZE, FIELD_LINE_HEIGHT as PAINT_FIELD_LINE_HEIGHT};
use super::{ComposerWidgetState, clear_error_if_valid};
use crate::theme;

/// Single-line height of the composer text field in logical points (14 pt font, 1.5 line height).
pub const FIELD_LINE_HEIGHT: f32 = PAINT_FIELD_LINE_HEIGHT;
/// Minimum visible lines when the composer is unfocused and empty.
pub const REST_FIELD_LINES: usize = 1;
/// Minimum visible lines while the composer holds focus or a non-empty draft.
pub const FOCUSED_MIN_FIELD_LINES: usize = 3;
/// Hard ceiling on visible lines before the field scrolls internally (`CONV-22`).
pub const MAX_FIELD_LINES: usize = 8;

/// Resting field height in logical points (`1` line).
pub const REST_FIELD_HEIGHT: f32 = FIELD_LINE_HEIGHT;
/// Focused / non-empty-draft minimum field height in logical points (`3` lines).
pub const FOCUSED_MIN_FIELD_HEIGHT: f32 = 3.0 * FIELD_LINE_HEIGHT;
/// Absolute maximum field height in logical points (`8` lines).
pub const MAX_FIELD_HEIGHT: f32 = 8.0 * FIELD_LINE_HEIGHT;
/// Maximum share of the panel body height that the text field may occupy.
pub const MAX_PANEL_HEIGHT_SHARE: f32 = 0.30;
/// Vertical chrome and outer margins around the text field inside a panel body
/// (inner frame padding 18 + section gap 8 + action row 28 + outer margins 16,
/// plus stroke allowance).
const COMPOSER_CHROME_ALLOWANCE: f32 = 72.0;

/// Minimum composer reservation needed to display a panel-clamped field plus
/// action row on a short panel without clipping the action row.
#[must_use]
pub(super) fn short_panel_composer_height(panel_height: f32) -> f32 {
    let field_max = composer_field_layout(true, 0, panel_height).max_height;
    (field_max + COMPOSER_CHROME_ALLOWANCE).min(panel_height.max(0.0))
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
/// Maps `(focused, draft_lines, panel_height)` to a [`ComposerFieldLayout`]:
/// - When unfocused and empty (`!focused && draft_lines == 0`): [`REST_FIELD_HEIGHT`] (`1` line).
/// - When focused or holding a draft (`focused || draft_lines > 0`): at least
///   [`FOCUSED_MIN_FIELD_HEIGHT`] (`3` lines), growing by [`FIELD_LINE_HEIGHT`]
///   for each line in `draft_lines`.
/// - Clamped to `min(MAX_FIELD_HEIGHT, panel_height * MAX_PANEL_HEIGHT_SHARE)`,
///   floored at [`REST_FIELD_HEIGHT`] so a very short panel never collapses the
///   field below one line.
#[must_use]
pub fn composer_field_layout(focused: bool, draft_lines: usize, panel_height: f32) -> ComposerFieldLayout {
    let safe_panel_height = if panel_height.is_finite() && panel_height > 0.0 {
        panel_height
    } else if panel_height.is_infinite() && panel_height.is_sign_positive() {
        f32::MAX
    } else {
        0.0
    };
    let max_height = (safe_panel_height * MAX_PANEL_HEIGHT_SHARE).clamp(REST_FIELD_HEIGHT, MAX_FIELD_HEIGHT);
    let min_height = if focused || draft_lines > 0 {
        FOCUSED_MIN_FIELD_HEIGHT
    } else {
        REST_FIELD_HEIGHT
    };
    // Any line count above MAX_FIELD_LINES exceeds MAX_FIELD_HEIGHT, so
    // saturating at MAX_FIELD_LINES + 1 preserves exact scrolling semantics for
    // every `usize` including `usize::MAX` without lossy float casts.
    let content_lines = draft_lines.clamp(REST_FIELD_LINES, MAX_FIELD_LINES + 1);
    let content_lines_u8 = u8::try_from(content_lines).unwrap_or(u8::MAX);
    let content_height = f32::from(content_lines_u8) * FIELD_LINE_HEIGHT;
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
    atlas_epoch: u64,
    lines: usize,
}

/// Non-animating per-composer height cache and action-row press lock.
///
/// Holds only the last rendered height/focus, a cached visual line count so
/// pointer-only frames avoid heap allocations and text shaping, and a
/// press-to-release focus lock so clicking **Stop**, **Send**, or another
/// action-row button never moves the control under the pointer mid-click.
#[derive(Clone, Copy, Debug)]
pub(super) struct ComposerHeightState {
    initialized: bool,
    last_rendered_height: f32,
    last_height_focused: bool,
    press_locked_focus: Option<bool>,
    cached_lines: Option<CachedDraftLines>,
    #[cfg(test)]
    line_measure_count: usize,
}

impl Default for ComposerHeightState {
    fn default() -> Self {
        Self::new()
    }
}

impl ComposerHeightState {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            initialized: false,
            last_rendered_height: REST_FIELD_HEIGHT,
            last_height_focused: false,
            press_locked_focus: None,
            cached_lines: None,
            #[cfg(test)]
            line_measure_count: 0,
        }
    }

    /// Resolve the focus flag used for field sizing this frame, latching the
    /// pre-press state across an action-row pointer press through release.
    pub fn resolve_focus_for_frame(&mut self, has_focus: bool, primary_pressed_in_action_row: bool) -> bool {
        if !self.initialized {
            self.initialized = true;
            self.last_height_focused = has_focus;
        }
        if primary_pressed_in_action_row {
            self.press_locked_focus = Some(self.last_height_focused);
        }
        self.press_locked_focus.unwrap_or(has_focus)
    }

    /// Inspect the effective focus flag without mutating state.
    #[must_use]
    pub const fn effective_focus_now(&self, has_focus: bool, primary_pressed_in_action_row: bool) -> bool {
        if primary_pressed_in_action_row && self.initialized {
            self.last_height_focused
        } else if let Some(locked) = self.press_locked_focus {
            locked
        } else {
            has_focus
        }
    }

    /// Release the action-row press lock once the primary button is no longer held.
    pub fn release_press_lock_if_pointer_up(&mut self, primary_down: bool) {
        if !primary_down {
            self.press_locked_focus = None;
        }
    }

    /// Record the rendered height and effective focus from this frame.
    pub fn record_rendered(&mut self, height: f32, height_focused: bool) {
        self.initialized = true;
        self.last_rendered_height = height;
        self.last_height_focused = height_focused;
    }

    /// Measure the visual wrapped line count of `text`, reusing the cached count
    /// whenever text, wrap width, and font atlas epoch are unchanged.
    pub fn measure_draft_lines(&mut self, ui: &Ui, text: &str, font_id: &FontId, wrap_width: f32) -> usize {
        if text.is_empty() {
            self.cached_lines = None;
            return 0;
        }
        let text_hash = hash_str(text);
        let text_len = text.len();
        let wrap_width_bits = wrap_width.to_bits();
        let atlas_epoch = crate::typeface::font_atlas_epoch(ui.ctx());
        if let Some(cached) = self.cached_lines
            && cached.text_hash == text_hash
            && cached.text_len == text_len
            && cached.wrap_width_bits == wrap_width_bits
            && cached.atlas_epoch == atlas_epoch
        {
            return cached.lines;
        }

        let job = draft_layout_job(text, font_id, Color32::TRANSPARENT, wrap_width);
        let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
        let lines = galley.rows.len().max(1);
        self.cached_lines = Some(CachedDraftLines {
            text_hash,
            text_len,
            wrap_width_bits,
            atlas_epoch,
            lines,
        });
        #[cfg(test)]
        {
            self.line_measure_count = self.line_measure_count.saturating_add(1);
        }
        lines
    }

    /// Predict the draft line count without mutating state or shaping text.
    #[must_use]
    pub fn predicted_draft_lines(&self, text: &str) -> usize {
        if text.is_empty() {
            return 0;
        }
        let text_hash = hash_str(text);
        if let Some(cached) = self.cached_lines
            && cached.text_hash == text_hash
            && cached.text_len == text.len()
        {
            return cached.lines;
        }
        text.split('\n').count().max(1)
    }

    /// Predict the height delta for the upcoming frame without mutating state,
    /// so the parent panel split can keep the transcript anchored on the same
    /// frame without lag.
    #[must_use]
    pub fn predict_height_delta(
        &self,
        focused: bool,
        primary_pressed_in_action_row: bool,
        text: &str,
        panel_height: f32,
    ) -> f32 {
        if !self.initialized {
            return 0.0;
        }
        let height_focused = self.effective_focus_now(focused, primary_pressed_in_action_row);
        let draft_lines = self.predicted_draft_lines(text);
        let next = composer_field_layout(height_focused, draft_lines, panel_height);
        next.height - self.last_rendered_height
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) const fn line_measure_count(&self) -> usize {
        self.line_measure_count
    }
}

/// Output of rendering the multiline composer text field.
pub(super) struct MultilineFieldResult {
    pub(super) field_height: f32,
    pub(super) is_scrolling: bool,
    pub(super) scroll_offset_y: f32,
    pub(super) changed: bool,
    pub(super) wrap_width: f32,
}

/// Render the multiline prompt field sized by [`composer_field_layout`].
pub(super) fn show_multiline_field(
    ui: &mut Ui,
    state: &mut ComposerWidgetState,
    text_edit_id: Id,
    placeholder: &str,
    enabled: bool,
    height_focused: bool,
    panel_height: f32,
) -> MultilineFieldResult {
    let available_width = ui.available_width().max(40.0);
    let font_id = FontId::proportional(FIELD_FONT_SIZE);
    let draft_lines = state
        .height
        .measure_draft_lines(ui, &state.draft.text, &font_id, available_width);
    let layout = composer_field_layout(height_focused, draft_lines, panel_height);
    state.height.record_rendered(layout.height, height_focused);

    let previous_len = state.draft.text.len();
    let mut truncated = false;
    let mut changed = false;

    let scroll_output = ScrollArea::vertical()
        .id_salt((text_edit_id, "scroll"))
        .min_scrolled_height(layout.height)
        .max_height(layout.max_height)
        .show(ui, |ui| {
            let has_kbd_focus = enabled && ui.memory(|mem| mem.has_focus(text_edit_id));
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

            let text_color = if enabled { theme::FG() } else { theme::FG_DIM() };
            let layouter_font = font_id.clone();
            let mut layouter = |ui: &Ui, text: &dyn egui::TextBuffer, wrap_width: f32| {
                let job = draft_layout_job(text.as_str(), &layouter_font, text_color, wrap_width);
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
                        .size(FIELD_FONT_SIZE)
                        .line_height(Some(FIELD_LINE_HEIGHT))
                        .color(theme::FG_DIM()),
                )
                .desired_width(available_width)
                .desired_rows(1)
                .min_size(egui::vec2(available_width, layout.height))
                .layouter(&mut layouter)
                .event_filter(COMPOSER_EVENT_FILTER)
                .return_key(None)
                .interactive(enabled);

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

    MultilineFieldResult {
        field_height: layout.height,
        is_scrolling: layout.is_scrolling,
        scroll_offset_y: scroll_output.state.clamped_offset().y,
        changed,
        wrap_width: available_width,
    }
}

/// Release any action-row press lock once the primary button is up and request
/// a single settle repaint only if the post-frame height differs from what was
/// painted this frame.
pub(super) fn settle_composer_height_after_frame(
    ui: &Ui,
    state: &mut ComposerWidgetState,
    text_edit_id: Id,
    enabled: bool,
    rendered_height: f32,
    wrap_width: f32,
    panel_height: f32,
) {
    let primary_down = ui.input(|i| i.pointer.primary_down());
    state.height.release_press_lock_if_pointer_up(primary_down);
    let post_has_focus = enabled && ui.memory(|mem| mem.has_focus(text_edit_id));
    let post_height_focused = state.height.effective_focus_now(post_has_focus, false);
    let post_draft_lines = state.height.measure_draft_lines(
        ui,
        &state.draft.text,
        &FontId::proportional(FIELD_FONT_SIZE),
        wrap_width,
    );
    let post_layout = composer_field_layout(post_height_focused, post_draft_lines, panel_height);
    if (post_layout.height - rendered_height).abs() > 0.5 {
        ui.ctx().request_repaint();
    }
}

fn draft_layout_job(text: &str, font_id: &FontId, color: Color32, wrap_width: f32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::single_section(
        text.to_owned(),
        egui::text::TextFormat {
            font_id: font_id.clone(),
            color,
            line_height: Some(FIELD_LINE_HEIGHT),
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

    #[test]
    fn pure_height_rule_covers_rest_focus_draft_and_panel_share_exhaustively() {
        // Tall panel (600 pt): share = 180 pt -> capped at MAX_FIELD_HEIGHT (168 pt = 8 lines).
        let tall = 600.0;
        let rest = composer_field_layout(false, 0, tall);
        assert_close(rest.height, REST_FIELD_HEIGHT, "rest empty");
        assert_close(rest.max_height, MAX_FIELD_HEIGHT, "tall max");
        assert!(!rest.is_scrolling);

        let focused_empty = composer_field_layout(true, 0, tall);
        assert_close(focused_empty.height, FOCUSED_MIN_FIELD_HEIGHT, "focused empty");
        assert!(!focused_empty.is_scrolling);

        // Focus loss with a draft keeps at least the focused minimum height (3 lines)
        // and grows line-by-line up to 8 lines before scrolling.
        for focused in [false, true] {
            for lines in 1..=12 {
                let layout = composer_field_layout(focused, lines, tall);
                let expected_lines = lines.clamp(FOCUSED_MIN_FIELD_LINES, MAX_FIELD_LINES);
                let expected_h = f32::from(u8::try_from(expected_lines).expect("<= 8")) * FIELD_LINE_HEIGHT;
                assert_close(
                    layout.height,
                    expected_h,
                    &format!("tall focused={focused} lines={lines}"),
                );
                assert_eq!(
                    layout.is_scrolling,
                    lines > MAX_FIELD_LINES,
                    "tall scrolling mismatch for focused={focused} lines={lines}"
                );
            }
        }
    }

    #[test]
    fn pure_height_rule_clamps_by_panel_height_share_and_handles_short_and_degenerate_panels() {
        // Medium panel (350 pt): share = 105 pt = exactly 5 lines.
        for focused in [false, true] {
            for lines in 0..=10 {
                let layout = composer_field_layout(focused, lines, 350.0);
                assert_close(layout.max_height, 105.0, "350 pt max");
                assert!(layout.height <= 105.0 + 1e-4);
                assert!(layout.height >= REST_FIELD_HEIGHT - 1e-4);
                assert_eq!(layout.is_scrolling, lines > 5, "350 pt scroll lines={lines}");
            }
        }

        // Very short panel (140 pt): share = 42 pt = 2 lines (< FOCUSED_MIN_FIELD_HEIGHT = 63 pt).
        let short_rest = composer_field_layout(false, 0, 140.0);
        assert_close(short_rest.height, REST_FIELD_HEIGHT, "short rest");
        assert_close(short_rest.max_height, 42.0, "short max");
        assert!(!short_rest.is_scrolling);

        let short_focused = composer_field_layout(true, 0, 140.0);
        assert_close(short_focused.height, 42.0, "short focused clamps below 3 lines");
        assert!(!short_focused.is_scrolling, "empty focused field must not scroll");

        let short_two_lines = composer_field_layout(true, 2, 140.0);
        assert_close(short_two_lines.height, 42.0, "short 2 lines fits in 42 pt");
        assert!(!short_two_lines.is_scrolling);

        let short_three_lines = composer_field_layout(true, 3, 140.0);
        assert_close(short_three_lines.height, 42.0, "short 3 lines clamped to 42 pt");
        assert!(short_three_lines.is_scrolling, "3 lines (63 pt) exceeds 42 pt");

        // Ultra-short and degenerate panel heights always floor safely at REST_FIELD_HEIGHT.
        for degenerate in [0.0, -50.0, 20.0, 69.0, f32::NAN, f32::NEG_INFINITY] {
            for focused in [false, true] {
                let empty = composer_field_layout(focused, 0, degenerate);
                assert_close(empty.height, REST_FIELD_HEIGHT, "degenerate empty");
                assert_close(empty.max_height, REST_FIELD_HEIGHT, "degenerate max");
                assert!(!empty.is_scrolling);

                let two = composer_field_layout(focused, 2, degenerate);
                assert_close(two.height, REST_FIELD_HEIGHT, "degenerate 2 lines");
                assert!(two.is_scrolling);
            }
        }

        // Unconstrained (+INF) panel height uses the 8-line cap, and usize::MAX never overflows.
        let inf_huge = composer_field_layout(true, usize::MAX, f32::INFINITY);
        assert_close(inf_huge.height, MAX_FIELD_HEIGHT, "+inf usize::MAX height");
        assert_close(inf_huge.max_height, MAX_FIELD_HEIGHT, "+inf max_height");
        assert!(inf_huge.is_scrolling);
    }

    #[test]
    fn pure_height_rule_is_monotonic_in_focus_lines_and_panel_height() {
        let panel_heights = [0.0, 40.0, 80.0, 120.0, 158.0, 180.0, 240.0, 360.0, 480.0, 600.0, 1200.0];
        let line_counts = [0, 1, 2, 3, 4, 5, 7, 8, 9, 20, usize::MAX];

        for &h in &panel_heights {
            for &lines in &line_counts {
                let unfocused = composer_field_layout(false, lines, h);
                let focused = composer_field_layout(true, lines, h);
                assert!(focused.height >= unfocused.height - 1e-4);
                assert!(unfocused.height <= unfocused.max_height + 1e-4);
                assert!(focused.height <= focused.max_height + 1e-4);
                assert!(unfocused.height >= REST_FIELD_HEIGHT - 1e-4);
            }
            for focused in [false, true] {
                for pair in line_counts.windows(2) {
                    let a = composer_field_layout(focused, pair[0], h);
                    let b = composer_field_layout(focused, pair[1], h);
                    assert!(b.height >= a.height - 1e-4);
                }
            }
        }

        for focused in [false, true] {
            for &lines in &line_counts {
                for pair in panel_heights.windows(2) {
                    let a = composer_field_layout(focused, lines, pair[0]);
                    let b = composer_field_layout(focused, lines, pair[1]);
                    assert!(b.height >= a.height - 1e-4);
                    assert!(b.max_height >= a.max_height - 1e-4);
                }
            }
        }
    }
}
