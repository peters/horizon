//! Per-panel Conversation find state, key routing, worker coordination, and
//! match navigation.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::Receiver;

use egui::{Key, Modifiers, Rect, Ui, pos2};
use horizon_conversation::{BlockId, ConversationDocument};
use horizon_core::{ConversationFindWorker, FindCounts, FindOutcome, FindQuery, Panel, PanelId, RepaintHook};

use super::layout::{panel_head_band_content_x, panel_head_band_rect, panel_head_band_top};
use crate::conversation_composer::ComposerWidgetState;
use crate::conversation_view::find::{
    FindGalleyCache, FindMatchTarget, FindPaint, FindScope, MatchVisibility, Occurrence, ScrollbarFindMarks,
};
#[cfg(test)]
use crate::conversation_view::find_bar::OlderHistoryNotice;
use crate::conversation_view::find_bar::{
    FindBarIds, FindBarInput, find_bar_height, is_find_bar_narrow, show_find_bar,
};
use crate::conversation_view::find_tool_badge::ToolBadgeCache;
use crate::conversation_view::{BlockAlign, ConversationView, ConversationViewOutput, ScrollToBlock};

mod navigation;
mod tool_open;

use navigation::{
    compute_counter_text, drain_worker_outcomes, move_current_to_nearest_loaded,
    reconcile_current_after_document_update, reconcile_current_for_scope, step_match, sync_worker_submission,
};
#[cfg(test)]
pub(super) use navigation::{
    compute_counter_text as compute_counter_text_for_test, drain_worker_outcomes as drain_worker_outcomes_for_test,
    step_match as step_match_for_test, sync_worker_submission as sync_worker_submission_for_test,
};
use tool_open::FindToolOpenState;

/// Non-reusable identity of the document last submitted to the find worker.
///
/// Keying on `(revision, history_generation, remote_stream_epoch)` avoids ABA
/// address reuse after a previous `Arc<ConversationDocument>` is dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SubmittedDocKey {
    pub(super) revision: u64,
    pub(super) history_generation: u64,
    pub(super) remote_stream_epoch: u64,
}

impl SubmittedDocKey {
    #[must_use]
    pub(super) const fn new(doc: &ConversationDocument, history_generation: u64, remote_stream_epoch: u64) -> Self {
        Self {
            revision: doc.revision,
            history_generation,
            remote_stream_epoch,
        }
    }
}

/// Give the list time to locate the block, measure it and reveal the occurrence.
struct Reveal {
    remaining: u8,
    after_resize: bool,
}

impl Reveal {
    const NAVIGATION: Self = Self {
        remaining: 3,
        after_resize: false,
    };

    const RESIZE: Self = Self {
        after_resize: true,
        ..Self::NAVIGATION
    };
}

/// Per-panel transient state for the Conversation find bar.
///
/// Not saved, not synced, and dropped with the panel.
pub(crate) struct ConversationFindState {
    open: bool,
    query: String,
    match_case: bool,
    scope: FindScope,
    request_nr: u64,
    submitted_doc: Option<SubmittedDocKey>,
    submitted_lane_rows: bool,
    submitted_query: Option<FindQuery>,
    reply_rx: Option<Receiver<FindOutcome>>,
    counts: Option<Arc<FindCounts>>,
    current: Option<FindMatchTarget>,
    painted: HashMap<BlockId, u16>,
    reveal: Option<Reveal>,
    visible_match: Option<(FindMatchTarget, egui::Vec2)>,
    galley_cache: FindGalleyCache,
    tool_badges: ToolBadgeCache,
    tool_open: FindToolOpenState,
    last_atlas_epoch: u64,
    last_text_factor_bits: u32,
    focus_field_next_frame: bool,
    select_all_on_focus: bool,
    last_first_visible_block: Option<BlockId>,
    #[cfg(test)]
    last_bar_rect: Option<Rect>,
    #[cfg(test)]
    last_well_rect: Option<Rect>,
    #[cfg(test)]
    last_close_rect: Option<Rect>,
    #[cfg(test)]
    last_list_rect: Option<Rect>,
    #[cfg(test)]
    last_older_history_notice: OlderHistoryNotice,
    #[cfg(test)]
    last_chips_drawn_count: usize,
    #[cfg(test)]
    last_painted_highlight_count: usize,
    #[cfg(test)]
    last_painted_tool_badges: Vec<(BlockId, u16, bool)>,
    #[cfg(test)]
    worker_submits: u64,
}

impl Default for ConversationFindState {
    fn default() -> Self {
        Self {
            open: false,
            query: String::new(),
            match_case: false,
            scope: FindScope::All,
            request_nr: 0,
            submitted_doc: None,
            submitted_lane_rows: false,
            submitted_query: None,
            reply_rx: None,
            counts: None,
            current: None,
            painted: HashMap::new(),
            reveal: None,
            visible_match: None,
            galley_cache: FindGalleyCache::default(),
            tool_badges: ToolBadgeCache::default(),
            tool_open: FindToolOpenState::default(),
            last_atlas_epoch: 0,
            last_text_factor_bits: 0,
            focus_field_next_frame: false,
            select_all_on_focus: false,
            last_first_visible_block: None,
            #[cfg(test)]
            last_bar_rect: None,
            #[cfg(test)]
            last_well_rect: None,
            #[cfg(test)]
            last_close_rect: None,
            #[cfg(test)]
            last_list_rect: None,
            #[cfg(test)]
            last_older_history_notice: OlderHistoryNotice::None,
            #[cfg(test)]
            last_chips_drawn_count: 0,
            #[cfg(test)]
            last_painted_highlight_count: 0,
            #[cfg(test)]
            last_painted_tool_badges: Vec::new(),
            #[cfg(test)]
            worker_submits: 0,
        }
    }
}

impl ConversationFindState {
    /// Whether the person asked for a match that the list has not shown yet.
    #[must_use]
    pub const fn goes_to_match(&self) -> bool {
        matches!(&self.reveal, Some(reveal) if !reveal.after_resize)
    }

    /// Whether the find bar is currently open for this panel.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.open
    }

    /// Whether paging must hold older pages at the live bottom (B5).
    #[must_use]
    pub fn hold_older_pages(&self) -> bool {
        self.open && !self.query.is_empty()
    }

    /// Open the find bar (or re-focus the field if already open) and select the
    /// query text on the next frame.
    pub fn open_and_focus(&mut self) {
        self.open = true;
        self.focus_field_next_frame = true;
        self.select_all_on_focus = true;
    }

    /// Toggle the find bar from the panel head Find tool button.
    pub fn toggle_from_tool(&mut self, panel_id: PanelId, find_worker: &ConversationFindWorker) {
        if self.open {
            self.close(panel_id, find_worker);
        } else {
            self.open_and_focus();
        }
    }

    /// Close the find bar, cancel any queued worker request, and clear
    /// transient highlight state.
    pub fn close(&mut self, panel_id: PanelId, find_worker: &ConversationFindWorker) {
        self.open = false;
        self.visible_match = None;
        self.reveal = None;
        self.focus_field_next_frame = false;
        self.select_all_on_focus = false;
        self.painted.clear();
        self.galley_cache.clear();
        self.tool_badges.clear();
        self.tool_open.clear();
        self.counts = None;
        self.current = None;
        self.submitted_query = None;
        self.submitted_doc = None;
        self.reply_rx = None;
        find_worker.cancel_panel(panel_id);
    }

    /// Whether the find field itself currently holds keyboard focus.
    #[cfg(test)]
    #[must_use]
    pub fn field_has_focus(&self, ctx: &egui::Context, panel_id: PanelId) -> bool {
        self.open && ctx.memory(|mem| mem.has_focus(FindBarIds::for_panel(panel_id.0).field))
    }

    #[cfg(test)]
    pub(crate) fn set_query_for_test(&mut self, query: &str) {
        self.query = query.to_owned();
        self.galley_cache.clear();
        self.tool_badges.clear();
        self.tool_open.clear();
        self.painted.clear();
        self.current = None;
        self.counts = None;
        self.reveal = None;
    }

    #[cfg(test)]
    pub(crate) fn set_scope_for_test(&mut self, scope: FindScope) {
        self.scope = scope;
        self.galley_cache.clear();
        self.tool_open.clear_dismissal();
        self.painted.clear();
        reconcile_current_for_scope(self);
    }

    #[cfg(test)]
    pub(crate) const fn find_open_tool_run(&self) -> Option<BlockId> {
        self.tool_open.find_open()
    }

    #[cfg(test)]
    pub(crate) fn painted_tool_badges(&self) -> &[(BlockId, u16, bool)] {
        &self.last_painted_tool_badges
    }

    #[cfg(test)]
    pub(crate) fn query(&self) -> &str {
        &self.query
    }

    #[cfg(test)]
    pub(crate) const fn scope(&self) -> FindScope {
        self.scope
    }

    #[cfg(test)]
    pub(crate) const fn current(&self) -> Option<FindMatchTarget> {
        self.current
    }

    #[cfg(test)]
    pub(crate) fn counts(&self) -> Option<&FindCounts> {
        self.counts.as_deref()
    }

    #[cfg(test)]
    pub(crate) fn painted_count(&self, block_id: BlockId) -> Option<u16> {
        self.painted.get(&block_id).copied()
    }

    #[cfg(test)]
    pub(crate) const fn bar_rect(&self) -> Option<Rect> {
        self.last_bar_rect
    }

    #[cfg(test)]
    pub(crate) const fn well_rect(&self) -> Option<Rect> {
        self.last_well_rect
    }

    #[cfg(test)]
    pub(crate) const fn close_rect(&self) -> Option<Rect> {
        self.last_close_rect
    }

    #[cfg(test)]
    pub(crate) const fn list_rect(&self) -> Option<Rect> {
        self.last_list_rect
    }

    #[cfg(test)]
    pub(crate) const fn older_history_drawn(&self) -> bool {
        !matches!(self.last_older_history_notice, OlderHistoryNotice::None)
    }

    #[cfg(test)]
    pub(crate) const fn older_history_notice(&self) -> OlderHistoryNotice {
        self.last_older_history_notice
    }

    #[cfg(test)]
    pub(crate) const fn chips_drawn_count(&self) -> usize {
        self.last_chips_drawn_count
    }

    #[cfg(test)]
    pub(crate) const fn last_painted_highlight_count(&self) -> usize {
        self.last_painted_highlight_count
    }

    #[cfg(test)]
    pub(crate) const fn worker_submits(&self) -> u64 {
        self.worker_submits
    }
}

/// Outcome of the pre-view find bar phase in one frame.
pub(super) struct FindPreShowOutcome {
    /// Rect below the find bar (or unchanged `list_rect` when closed).
    pub(super) list_rect: Rect,
    /// Whether `Escape` was consumed by closing the find bar this frame.
    pub(super) escape_consumed: bool,
    /// Whether any widget of the find bar has keyboard focus this frame.
    pub(super) bar_has_focus: bool,
    /// Whether the find field specifically has keyboard focus this frame.
    pub(super) field_has_focus: bool,
    /// Whether the user pressed primary mouse inside the find bar this frame.
    pub(super) clicked_bar: bool,
    /// The terminal also reads a separate snapshot of the keys that closed the bar.
    closed_this_frame: bool,
}

impl FindPreShowOutcome {
    pub(super) const fn claims_keyboard(&self) -> bool {
        self.closed_this_frame || self.bar_has_focus
    }
}

/// Inputs for the pre-view find bar phase.
pub(super) struct FindPreShowInput<'a> {
    pub(super) panel: &'a Panel,
    pub(super) render_doc: &'a Arc<ConversationDocument>,
    pub(super) doc_key: SubmittedDocKey,
    pub(super) body_rect: Rect,
    pub(super) list_rect: Rect,
    pub(super) why_strip_bottom_y: Option<f32>,
    pub(super) panel_active: bool,
    pub(super) interactive: bool,
    /// Only local panels use the history ranges of the local terminal.
    remote_history_unsearched: Option<bool>,
    pub(super) lane_rows: bool,
    pub(super) text_factor: f32,
    pub(super) find_worker: &'a ConversationFindWorker,
    pub(super) repaint_hook: &'a RepaintHook,
}

impl<'a> FindPreShowInput<'a> {
    #[expect(
        clippy::too_many_arguments,
        reason = "collects per-frame conversation find inputs from show_conversation_body"
    )]
    pub(super) fn new(
        panel: &'a Panel,
        render_doc: &'a Arc<ConversationDocument>,
        history_generation: u64,
        remote_stream_epoch: u64,
        body_rect: Rect,
        list_rect: Rect,
        why_strip_bottom_y: Option<f32>,
        panel_active: bool,
        interactive: bool,
        remote_history_unsearched: Option<bool>,
        conv_options: crate::conversation_view::ConversationViewOptions,
        find_worker: &'a ConversationFindWorker,
        repaint_hook: &'a RepaintHook,
    ) -> Self {
        Self {
            panel,
            render_doc,
            doc_key: SubmittedDocKey::new(render_doc, history_generation, remote_stream_epoch),
            body_rect,
            list_rect,
            why_strip_bottom_y,
            panel_active,
            interactive,
            remote_history_unsearched,
            lane_rows: conv_options.lane_rows,
            text_factor: conv_options.zoom,
            find_worker,
            repaint_hook,
        }
    }
}

impl super::super::HorizonApp {
    /// Drop per-panel find states for removed panels or when Conversation view is off.
    pub(super) fn reconcile_conversation_finds(&mut self) {
        if self.panel_render_caches.conversation_finds.is_empty() {
            return;
        }
        if !self.template_config.features.conversation_view {
            for &panel_id in self.panel_render_caches.conversation_finds.keys() {
                self.conversation_find_worker.cancel_panel(panel_id);
            }
            self.panel_render_caches.conversation_finds.clear();
            return;
        }
        let board = &self.board;
        let find_worker = &self.conversation_find_worker;
        self.panel_render_caches.conversation_finds.retain(|panel_id, _| {
            if board.panel(*panel_id).is_some() {
                true
            } else {
                find_worker.cancel_panel(*panel_id);
                false
            }
        });
    }
}

/// Returns `true` for the fixed `Ctrl+F` (`Cmd+F` on macOS) chord with no
/// `Shift` or `Alt`.
#[must_use]
pub(super) const fn is_find_open_shortcut(key: Key, modifiers: Modifiers) -> bool {
    matches!(key, Key::F)
        && !modifiers.shift
        && !modifiers.alt
        && (modifiers.command || (modifiers.ctrl && !modifiers.mac_cmd))
}

/// Reserve the full search bar before the tray chooses tiles, a line or a count.
/// The usual space order can then keep the draft in view whenever it fits.
pub(super) fn editor_height(body: Rect, summary_line: Option<f32>, line_height: f32) -> f32 {
    let room = body.bottom() - panel_head_band_top(body);
    let above_draft = room - find_bar_height(body.width());
    // If even the bar cannot fit, keep the draft in place on the refusal frame.
    if above_draft < summary_line.unwrap_or_default() {
        return body.height();
    }
    let summary_height = summary_line.map_or(0.0, |_| {
        crate::conversation_view::why_strip::strip_height_for_body(1.0, room)
    });
    (above_draft - summary_height - line_height).max(0.0)
}

fn discard_find_edits(ui: &Ui) {
    // When the field closes mid-frame, a trailing key must not reach a live
    // approval, answer a question or submit the newly restored draft.
    ui.input_mut(|input| {
        input.events.retain(|event| {
            !matches!(
                event,
                egui::Event::Text(_)
                    | egui::Event::Paste(_)
                    | egui::Event::PasteImage(_)
                    | egui::Event::Cut
                    | egui::Event::Key { pressed: true, .. }
                    | egui::Event::Ime(_)
            )
        });
    });
}

/// Consume shortcuts before deciding how much space the editor can use.
/// Returns true when Escape closed the bar.
pub(super) fn handle_find_shortcuts(
    ui: &mut Ui,
    state: &mut ConversationFindState,
    conversation_view: &mut ConversationView,
    composer: &mut ComposerWidgetState,
    panel_id: PanelId,
    find_worker: &ConversationFindWorker,
) -> bool {
    let ids = FindBarIds::for_panel(panel_id.0);
    let composer_popup_open = composer.slash_popup_open() || composer.model_picker_open();
    let why_strip_open = conversation_view.why_strip().is_open();

    let ctrl_f_pressed = consume_find_open_chord(ui.ctx());
    if ctrl_f_pressed && !composer_popup_open {
        if why_strip_open {
            conversation_view.why_strip_mut().close();
        }
        state.open_and_focus();
    }

    if state.open && !why_strip_open {
        if !composer_popup_open && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            close_find_bar(ui, state, composer, panel_id, find_worker, true);
            return true;
        }
        if ui.memory(|mem| mem.has_focus(ids.field)) {
            let shift_enter = ui.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::Enter));
            let plain_enter = !shift_enter && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
            let up_pressed = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp));
            let down_pressed = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown));
            if shift_enter || up_pressed {
                step_match(state, false);
            } else if plain_enter || down_pressed {
                step_match(state, true);
            }
        }
    }
    false
}

fn apply_find_bar_output(
    state: &mut ConversationFindState,
    bar_out: crate::conversation_view::find_bar::FindBarOutput,
) {
    if bar_out.query_changed || bar_out.case_toggled {
        state.galley_cache.clear();
        state.tool_badges.clear();
        state.tool_open.clear();
        state.painted.clear();
        state.current = None;
        state.counts = None;
        state.reveal = None;
    }
    if let Some(new_scope) = bar_out.scope_changed {
        state.scope = new_scope;
        state.galley_cache.clear();
        state.tool_open.clear_dismissal();
        state.painted.clear();
        reconcile_current_for_scope(state);
    }
    if bar_out.prev_clicked {
        step_match(state, false);
    }
    if bar_out.next_clicked {
        step_match(state, true);
    }
}

/// Build the panel's [`crate::conversation_view::NavKeyContext`] after running
/// the pre-view find bar phase so `other_widget_focused` excludes the find field.
#[expect(
    clippy::too_many_arguments,
    reason = "constructs NavKeyContext after find bar runs without expanding conversation_body.rs"
)]
pub(super) fn build_nav_key_context(
    ui: &Ui,
    panel_id: PanelId,
    panel_active: bool,
    composer_kbd_id: egui::Id,
    terminal_kbd_id: egui::Id,
    picker_open: bool,
    card_open: bool,
    find_pre: &FindPreShowOutcome,
) -> crate::conversation_view::NavKeyContext {
    let focused_widget = ui.memory(egui::Memory::focused);
    let find_field_id = FindBarIds::for_panel(panel_id.0).field;
    crate::conversation_view::NavKeyContext {
        panel_active,
        composer_focused: focused_widget == Some(composer_kbd_id),
        find_field_focused: find_pre.field_has_focus,
        model_picker_open: picker_open,
        card_open,
        other_widget_focused: focused_widget
            .is_some_and(|id| id != composer_kbd_id && id != terminal_kbd_id && id != find_field_id),
    }
}

/// Update `native_image_paste_target` for the composer while clearing it when a
/// widget of the find bar holds focus (Trap 3).
pub(super) fn update_native_image_paste_target(
    ctx: &egui::Context,
    panel_id: PanelId,
    composer_kbd_id: egui::Id,
    composer_has_panel_focus: bool,
    bar_has_focus: bool,
) {
    let target_id = egui::Id::unique(("native_image_paste_target", ctx.viewport_id()));
    if composer_has_panel_focus {
        ctx.data_mut(|data| data.insert_temp(target_id, (panel_id, composer_kbd_id)));
    } else if bar_has_focus {
        ctx.data_mut(|data| data.remove::<(PanelId, egui::Id)>(target_id));
    }
}

fn sync_find_cache_epochs(ctx: &egui::Context, state: &mut ConversationFindState, text_factor: f32) {
    let atlas_epoch = crate::typeface::font_atlas_epoch(ctx);
    let factor_bits = text_factor.to_bits();
    if state.last_atlas_epoch != atlas_epoch || state.last_text_factor_bits != factor_bits {
        state.galley_cache.clear();
        state.tool_badges.clear_galleys();
        state.last_atlas_epoch = atlas_epoch;
        state.last_text_factor_bits = factor_bits;
    }
}

fn close_find_bar(
    ui: &Ui,
    state: &mut ConversationFindState,
    composer: &mut ComposerWidgetState,
    panel_id: PanelId,
    find_worker: &ConversationFindWorker,
    panel_active: bool,
) {
    let ids = FindBarIds::for_panel(panel_id.0);
    let focused = ids.any_has_focus(ui.ctx());
    // After a click in the transcript the bar can be unfocused while
    // the draft still has no widget to take focus back.
    let restore = focused
        || ids.any_had_focus_last_frame(ui.ctx())
        || state.focus_field_next_frame
        || composer.last_drop_rect().is_none();
    state.close(panel_id, find_worker);
    if focused {
        ui.memory_mut(|memory| {
            if let Some(id) = memory.focused() {
                memory.surrender_focus(id);
            }
        });
    }
    if panel_active && restore {
        discard_find_edits(ui);
        composer.request_focus();
    }
}

/// Drain and submit worker requests, then render the bar above the transcript.
pub(super) fn run_find_pre_show(
    ui: &mut Ui,
    state: &mut ConversationFindState,
    composer: &mut ComposerWidgetState,
    input: &FindPreShowInput<'_>,
    escape_consumed: bool,
) -> FindPreShowOutcome {
    let panel_id = input.panel.id;
    let ids = FindBarIds::for_panel(panel_id.0);

    let view_width = input.list_rect.width();
    let bar_top = input
        .why_strip_bottom_y
        .unwrap_or_else(|| panel_head_band_top(input.body_rect));
    let bar_h = find_bar_height(view_width);
    let was_open = state.open;
    if was_open && bar_top + bar_h > input.list_rect.bottom() {
        close_find_bar(ui, state, composer, panel_id, input.find_worker, input.panel_active);
    }
    let closed = |list_rect, clicked_bar| FindPreShowOutcome {
        list_rect,
        escape_consumed,
        bar_has_focus: false,
        field_has_focus: false,
        clicked_bar,
        closed_this_frame: was_open || escape_consumed,
    };
    if !state.open {
        return closed(input.list_rect, false);
    }

    sync_find_cache_epochs(ui.ctx(), state, input.text_factor);

    // Drain any completed worker counts before rendering the bar counter.
    drain_worker_outcomes(state);

    let narrow = is_find_bar_narrow(view_width);
    let bar_rect = panel_head_band_rect(input.body_rect, bar_top, bar_h, input.list_rect.max.y);
    let (content_left_x, content_right_x) = panel_head_band_content_x(input.body_rect);
    let transcript_top = bar_rect.max.y.max(input.list_rect.min.y);
    let transcript_rect = Rect::from_min_max(pos2(input.list_rect.min.x, transcript_top), input.list_rect.max);

    let focus_field = std::mem::take(&mut state.focus_field_next_frame);
    let select_all = std::mem::take(&mut state.select_all_on_focus);
    let counter = compute_counter_text(state);
    let older_unsearched = input
        .remote_history_unsearched
        .unwrap_or_else(|| local_history_unsearched(input.panel));
    let clicked_bar = input.interactive && super::conversation_body::primary_press_inside_rect(ui, bar_rect);

    let bar_input = FindBarInput {
        ids,
        interactive: input.interactive,
        narrow,
        content_left_x,
        content_right_x,
        focus_field,
        select_all,
        counter,
        counts: state.counts.as_deref(),
        older_history_unsearched: older_unsearched,
    };
    let bar_out = show_find_bar(
        ui,
        bar_rect,
        &mut state.query,
        &mut state.match_case,
        state.scope,
        &bar_input,
    );
    #[cfg(test)]
    {
        state.last_bar_rect = Some(bar_out.bar_rect);
        state.last_well_rect = Some(bar_out.well_rect);
        state.last_close_rect = Some(bar_out.close_rect);
        state.last_list_rect = Some(transcript_rect);
        state.last_older_history_notice = bar_out.older_history_notice;
        state.last_chips_drawn_count = bar_out.chips_drawn_count;
    }

    if bar_out.close_clicked {
        close_find_bar(ui, state, composer, panel_id, input.find_worker, input.panel_active);
        return closed(transcript_rect, clicked_bar);
    }

    apply_find_bar_output(state, bar_out);

    // Submit a new count request when document identity, query, case, or lane_rows changed.
    sync_worker_submission(
        state,
        panel_id,
        input.render_doc,
        input.doc_key,
        input.lane_rows,
        input.find_worker,
        input.repaint_hook,
    );
    state.tool_open.sync(
        state.open,
        state.query.is_empty(),
        state.scope,
        state.counts.as_deref(),
        state.current,
    );

    let field_has_focus = ui.memory(|mem| mem.has_focus(ids.field));
    let bar_has_focus = ids.any_has_focus(ui.ctx());
    FindPreShowOutcome {
        list_rect: transcript_rect,
        escape_consumed,
        bar_has_focus,
        field_has_focus,
        clicked_bar,
        closed_this_frame: false,
    }
}

/// Build the per-frame [`FindPaint`] and [`ScrollbarFindMarks`] inputs for
/// [`ConversationView::show_with_embeds_and_find`].
pub(super) fn prepare_find_render<'a>(
    state: &'a mut ConversationFindState,
    validated_query: Option<&'a FindQuery>,
    list_rect: Rect,
) -> (Option<FindPaint<'a>>, Option<ScrollbarFindMarks<'a>>) {
    if !state.open {
        return (None, None);
    }
    let Some(query) = validated_query else {
        return (None, None);
    };
    let marks = state.counts.as_deref().map(|counts| ScrollbarFindMarks {
        counts,
        scope: state.scope,
        current_block: state.current.map(|target| target.block_id),
    });
    let paint = FindPaint::new(
        query,
        state.scope,
        state.request_nr,
        state.current,
        state.reveal.is_some(),
        &mut state.galley_cache,
        &mut state.painted,
        &mut state.tool_badges,
        state.tool_open.find_open(),
        list_rect,
        14.0,
    );
    (Some(paint), marks)
}

/// Validated current query for this frame, or `None` when closed or empty.
#[must_use]
pub(super) fn active_find_query(state: &ConversationFindState) -> Option<FindQuery> {
    if !state.open {
        return None;
    }
    FindQuery::new(&state.query, state.match_case).ok()
}

/// Summary copied out of [`FindPaint`] before dropping its borrow of
/// [`ConversationFindState`].
#[derive(Clone, Debug)]
pub(super) struct FindPaintSummary {
    panel_size: egui::Vec2,
    current_block_painted: bool,
    current_match_visibility: MatchVisibility,
    current_match_offset_in_block: Option<f32>,
    resolved_last_index: Option<u16>,
    #[cfg(test)]
    painted_highlight_count: usize,
    #[cfg(test)]
    painted_tool_badges: Vec<(BlockId, u16, bool)>,
}

impl FindPaintSummary {
    #[must_use]
    pub(super) fn from_paint(paint: &FindPaint<'_>, panel_size: [f32; 2]) -> Self {
        Self {
            panel_size: panel_size.into(),
            current_block_painted: paint.current_block_painted,
            current_match_visibility: paint.current_match_visibility,
            current_match_offset_in_block: paint.current_match_offset_in_block,
            resolved_last_index: paint.resolved_last_index,
            #[cfg(test)]
            painted_highlight_count: paint.painted_highlight_count,
            #[cfg(test)]
            painted_tool_badges: paint.painted_tool_badges.clone(),
        }
    }
}

/// Apply post-show reveal steps and record the frame's `first_visible_block`.
pub(super) fn finish_find_post_show(
    ui: &Ui,
    state: &mut ConversationFindState,
    conversation_view: &mut ConversationView,
    conv_output: &ConversationViewOutput,
    paint_summary: Option<FindPaintSummary>,
) {
    state.last_first_visible_block = conv_output.first_visible_block;
    let previous = state.visible_match.take();
    let Some(paint) = paint_summary else {
        return;
    };
    let current_block_painted = paint.current_block_painted;
    let visibility = paint.current_match_visibility;
    let current_match_offset_in_block = paint.current_match_offset_in_block;
    let resolved_last_index = paint.resolved_last_index;
    #[cfg(test)]
    {
        state.last_painted_highlight_count = paint.painted_highlight_count;
        state.last_painted_tool_badges = paint.painted_tool_badges;
    }

    if let Some(last_idx) = resolved_last_index
        && let Some(target) = state.current.as_mut()
        && target.occurrence == Occurrence::Last
    {
        target.occurrence = Occurrence::Index(last_idx);
    }

    if state.tool_open.handle_actions(&conv_output.actions, state.current) {
        state.reveal = None;
        ui.ctx().request_repaint();
        return;
    }

    let Some(target) = state.current else {
        state.reveal = None;
        return;
    };
    if visibility != MatchVisibility::Clipped {
        state.visible_match = Some((target, paint.panel_size));
    } else if previous.is_some_and(|(old, size)| old == target && size != paint.panel_size) {
        state.reveal.get_or_insert(Reveal::RESIZE);
    }

    let Some(mut reveal) = state.reveal.take() else {
        return;
    };
    // Check on every step. The reader can start a jump between locating
    // the block and measuring it. Only explicit Find navigation overrides it.
    if reveal.after_resize
        && (visibility != MatchVisibility::Clipped
            || conv_output.user_scrolled_this_frame
            || conversation_view.is_scroll_animating())
    {
        return;
    }

    if !current_block_painted {
        match conversation_view.scroll_to_block(target.block_id, BlockAlign::Center) {
            ScrollToBlock::Scheduled => {}
            ScrollToBlock::NotLoaded if reveal.after_resize => return,
            ScrollToBlock::NotLoaded => {
                // Block left the loaded window after the count; force a fresh count
                // and pick the nearest loaded match if any.
                state.submitted_doc = None;
                move_current_to_nearest_loaded(state, target.block_id);
            }
        }
    } else if visibility == MatchVisibility::WithMargin {
        return;
    } else if let Some(offset_in_block) = current_match_offset_in_block {
        let _ = conversation_view.scroll_to_block_offset(target.block_id, offset_in_block);
    } else if reveal.after_resize {
        return;
    } else {
        // Painted count for this block is smaller than the target occurrence.
        reconcile_current_after_document_update(state);
    }

    if state.tool_open.sync(
        state.open,
        state.query.is_empty(),
        state.scope,
        state.counts.as_deref(),
        state.current,
    ) {
        ui.ctx().request_repaint();
    }

    if reveal.remaining > 1 {
        reveal.remaining -= 1;
        state.reveal = Some(reveal);
        ui.ctx().request_repaint();
    }
}

/// Whether a local panel's loaded document is missing older history (B3).
#[must_use]
fn local_history_unsearched(panel: &Panel) -> bool {
    let source = panel.conversation();
    if source.has_more_history_above() {
        return true;
    }
    source
        .loaded_page_ranges()
        .windows(2)
        .any(|pair| pair[0].end_line < pair[1].start_line)
}

fn consume_find_open_chord(ctx: &egui::Context) -> bool {
    let pressed = ctx.input(|input| {
        input.events.iter().any(|event| {
            matches!(
                event,
                egui::Event::Key {
                    key,
                    modifiers,
                    pressed: true,
                    ..
                } if is_find_open_shortcut(*key, *modifiers)
            )
        })
    });
    if !pressed {
        return false;
    }
    ctx.input_mut(|input| {
        input.events.retain(|event| {
            !matches!(
                event,
                egui::Event::Key { key, modifiers, .. } if is_find_open_shortcut(*key, *modifiers)
            )
        });
    });
    true
}
