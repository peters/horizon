mod render;

use std::time::{Duration, Instant};

use egui::{Align, Context, Id, Layout, Order, Pos2, Rect, UiBuilder, Vec2};
use horizon_core::{Board, PanelId, SearchOptions, SearchResults, search_board};

use crate::terminal_widget::{FindStep, FindTarget, TerminalFindHighlights, TerminalFindState};

use render::{
    MatchRowData, paint_dropdown_frame, paint_empty_results, paint_toolbar_find_count, paint_toolbar_search_input,
    render_match_row, render_section_header, render_status_line, render_toggle_button, toolbar_search_text_edit,
};

const DROPDOWN_WIDTH: f32 = 600.0;
const TOOLBAR_INPUT_HEIGHT: f32 = 36.0;
const ROW_HEIGHT: f32 = 32.0;
const SECTION_HEADER_HEIGHT: f32 = 24.0;
const MAX_VISIBLE_ROWS: usize = 12;

const LABEL_FONT: egui::FontId = egui::FontId::new(12.0, egui::FontFamily::Proportional);
const DETAIL_FONT: egui::FontId = egui::FontId::new(10.5, egui::FontFamily::Monospace);
const BADGE_FONT: egui::FontId = egui::FontId::new(9.5, egui::FontFamily::Monospace);

/// Flattened result row for display.
struct DisplayRow {
    panel_id: PanelId,
    panel_title: String,
    line_text: String,
    match_count_label: Option<String>,
    /// Zero-based line index of the match within the extracted text snapshot.
    line_index: usize,
    /// Total grid lines at snapshot time (before trailing-empty-line trimming).
    total_lines: usize,
    /// Zero-based index of this match within its panel's match list.
    match_index: usize,
}

#[allow(clippy::struct_excessive_bools)]
pub(crate) struct SearchOverlay {
    query: String,
    last_query: String,
    case_sensitive: bool,
    regex_mode: bool,
    selected: usize,
    cached_results: SearchResults,
    display_rows: Vec<DisplayRow>,
    request_focus: bool,
    /// Whether the toolbar input had keyboard focus at its last render.
    /// The always-present toolbar bar means the overlay OBJECT existing
    /// proves nothing — push-to-talk gating must ask for this instead.
    input_focused: bool,
    /// Whether the input had keyboard focus in its last render, also when it
    /// released the focus in that frame. Such a frame's field keys are not
    /// for a panel.
    owned_keyboard: bool,
    options_dirty: bool,
    /// When the query last changed; search fires after the debounce window.
    query_changed_at: Option<Instant>,
    /// Set when terminal output arrives after the last search snapshot.
    pending_terminal_refresh: bool,
    /// When search results were last recomputed.
    last_refresh_at: Option<Instant>,
    /// Active single-panel find mode after picking a result.
    find: Option<TerminalFindState>,
}

pub(crate) enum SearchAction {
    None,
    /// A result was picked: focus its panel, keep its scroll position for
    /// `Esc`, and scroll to the match.
    EnterFind(FindTarget),
    /// Find mode moved to another match of the same panel: scroll to it.
    StepFind(FindTarget),
    /// `Esc` ended find mode: restore the scroll position and give the
    /// keyboard to the panel.
    ExitFind {
        panel_id: PanelId,
        restore_scroll: Option<usize>,
    },
}

/// A key that find mode takes from the search field.
#[derive(Clone, Copy)]
enum FindKey {
    Step(FindStep),
    Exit,
}

/// Take the find-mode keys out of the input of this frame, so that no widget
/// that draws later in the frame reads them. The keys that the canvas already
/// collected for the panels are dropped by the caller of the toolbar field.
fn take_find_key(input: &mut egui::InputState) -> Option<FindKey> {
    use egui::{Key, Modifiers};

    if input.consume_key(Modifiers::NONE, Key::Escape) {
        return Some(FindKey::Exit);
    }
    // `Shift+Enter` first: a pattern without Shift also matches a key with Shift.
    let previous = input.consume_key(Modifiers::SHIFT, Key::Enter) | input.consume_key(Modifiers::NONE, Key::ArrowUp);
    let next = input.consume_key(Modifiers::NONE, Key::Enter) | input.consume_key(Modifiers::NONE, Key::ArrowDown);
    if previous {
        Some(FindKey::Step(FindStep::Previous))
    } else if next {
        Some(FindKey::Step(FindStep::Next))
    } else {
        None
    }
}

impl SearchOverlay {
    pub(crate) fn new() -> Self {
        Self {
            query: String::new(),
            last_query: String::new(),
            case_sensitive: false,
            regex_mode: false,
            selected: 0,
            cached_results: SearchResults::default(),
            display_rows: Vec::new(),
            request_focus: true,
            input_focused: true,
            owned_keyboard: false,
            options_dirty: false,
            query_changed_at: None,
            pending_terminal_refresh: false,
            last_refresh_at: None,
            find: None,
        }
    }

    /// Request focus on the search input next frame.
    pub(crate) fn focus(&mut self) {
        self.request_focus = true;
    }

    /// Request a fresh search on the next frame (for example after switching boards).
    pub(crate) fn mark_dirty(&mut self) {
        self.options_dirty = true;
    }

    /// Clear the query and results.
    pub(crate) fn clear(&mut self) {
        self.query.clear();
        self.last_query.clear();
        self.cached_results = SearchResults::default();
        self.display_rows.clear();
        self.selected = 0;
        self.query_changed_at = None;
        self.pending_terminal_refresh = false;
        self.last_refresh_at = None;
        self.find = None;
    }

    pub(crate) fn set_find_saved_scroll_if_unset(&mut self, panel_id: PanelId, rows_from_bottom: usize) {
        if let Some(find) = &mut self.find
            && find.panel_id() == panel_id
        {
            find.set_saved_scroll_if_unset(rows_from_bottom);
        }
    }

    #[must_use]
    pub(crate) fn find_highlights_for(&self, panel_id: PanelId) -> Option<TerminalFindHighlights<'_>> {
        self.find?.highlights_in(&self.cached_results, panel_id)
    }

    /// Create a search overlay without auto-focusing the input. Used for
    /// the always-present toolbar search bar.
    pub(crate) fn new_inactive() -> Self {
        Self {
            request_focus: false,
            input_focused: false,
            ..Self::new()
        }
    }

    /// Whether the search input had keyboard focus at its last render (or
    /// has focus requested). This — not the overlay's existence — is the
    /// "typing into search" signal: the toolbar keeps an inactive overlay
    /// allocated on every frame.
    #[must_use]
    pub(crate) fn input_focused(&self) -> bool {
        self.input_focused
    }

    /// Whether the search input had keyboard focus in its last render, at the
    /// start of the frame or at its own draw. `Enter` and `Esc` make egui
    /// release the focus in the same frame, so the active panel would read
    /// that key after the toolbar.
    #[must_use]
    pub(crate) fn owned_keyboard(&self) -> bool {
        self.owned_keyboard
    }

    /// Render the search input inline in the toolbar, filtering matches to visible panels.
    pub(crate) fn show_toolbar_input_filtered(
        &mut self,
        ui: &mut egui::Ui,
        board: &Board,
        panel_visible: impl Fn(PanelId) -> bool,
    ) -> SearchAction {
        self.end_find_without_panel(|panel_id| board.panel(panel_id).is_some() && panel_visible(panel_id));
        let terminal_output_changed = self.should_refresh_for_terminal_output(board);
        self.maybe_refresh_results_filtered(ui.ctx(), board, terminal_output_changed, Instant::now(), &panel_visible);

        let input_width = ui.available_width();
        let input_rect = ui.allocate_space(Vec2::new(input_width, TOOLBAR_INPUT_HEIGHT)).1;
        let text_edit_id = ui.make_persistent_id("toolbar_search_input");
        let input_has_focus =
            self.request_focus || ui.input(|input| input.focused) && ui.memory(|memory| memory.has_focus(text_edit_id));
        self.input_focused = input_has_focus;
        let input_hovered = ui.rect_contains_pointer(input_rect);

        paint_toolbar_search_input(ui, input_rect, input_has_focus, input_hovered, !self.query.is_empty());

        let count_label = self.find.and_then(|find| find.count_label(&self.cached_results));
        let response = ui.put(
            input_rect,
            toolbar_search_text_edit(&mut self.query, text_edit_id, count_label.as_deref()),
        );
        if let Some(label) = &count_label {
            paint_toolbar_find_count(ui, input_rect, label);
        }

        if self.request_focus {
            response.request_focus();
            self.request_focus = false;
        }

        if response.changed() {
            self.note_query_changed(Instant::now());
            ui.ctx().request_repaint_after(Self::DEBOUNCE);
        }

        // The field owns the keys of a frame in which it has the focus or had
        // it when the frame started (`Enter` and `Esc` release it mid-frame).
        self.owned_keyboard = response.has_focus() || ui.memory(|memory| memory.had_focus_last_frame(text_edit_id));
        if self.owned_keyboard
            && let Some(action) = self.handle_keyboard(ui.ctx())
        {
            if matches!(action, SearchAction::EnterFind(_) | SearchAction::StepFind(_)) {
                response.request_focus();
                self.request_focus = false;
                self.input_focused = true;
            } else if matches!(action, SearchAction::ExitFind { .. }) {
                response.surrender_focus();
                self.request_focus = false;
                self.input_focused = false;
            }
            return action;
        }

        // Keep the dropdown interactive while the pointer is over it so
        // result-row and toggle clicks are not dropped when the text field
        // loses focus on mouse down.
        let dropdown_rect = self.dropdown_rect(input_rect);
        if self.should_show_dropdown(ui.ctx(), response.has_focus(), dropdown_rect) {
            let action = self.show_results_dropdown(ui.ctx(), dropdown_rect);
            if matches!(action, SearchAction::EnterFind(_)) {
                response.request_focus();
                self.request_focus = false;
                self.input_focused = true;
            }
            action
        } else {
            SearchAction::None
        }
    }

    fn show_results_dropdown(&mut self, ctx: &Context, dropdown_rect: Rect) -> SearchAction {
        self.clamp_selection();

        let mut action = SearchAction::None;

        egui::Area::new(Id::unique("search_dropdown"))
            .fixed_pos(dropdown_rect.min)
            .constrain(true)
            .order(Order::Tooltip)
            .show(ctx, |ui| {
                paint_dropdown_frame(ui, dropdown_rect);

                let inner = dropdown_rect.shrink2(Vec2::new(12.0, 10.0));
                ui.scope_builder(
                    UiBuilder::new().max_rect(inner).layout(Layout::top_down(Align::Min)),
                    |ui| {
                        ui.horizontal(|ui| {
                            if render_toggle_button(ui, "Aa", self.case_sensitive, "case") {
                                self.case_sensitive = !self.case_sensitive;
                                self.options_dirty = true;
                            }
                            ui.add_space(2.0);
                            if render_toggle_button(ui, ".*", self.regex_mode, "regex") {
                                self.regex_mode = !self.regex_mode;
                                self.options_dirty = true;
                            }
                            ui.add_space(8.0);
                            render_status_line(ui, self.cached_results.total_matches, self.cached_results.panels.len());
                        });
                        ui.add_space(4.0);

                        if let Some(idx) = self.render_results(ui, inner.width())
                            && let Some(enter_action) = self.enter_find_from_row(idx)
                        {
                            action = enter_action;
                        }
                    },
                );
            });

        action
    }

    fn dropdown_rect(&self, anchor_rect: Rect) -> Rect {
        let dropdown_x = (anchor_rect.max.x - DROPDOWN_WIDTH).max(anchor_rect.min.x);
        let dropdown_top = anchor_rect.max.y + 6.0;
        let max_results_height = self.dropdown_content_height();
        let dropdown_height = max_results_height + 56.0;

        Rect::from_min_size(
            Pos2::new(dropdown_x, dropdown_top),
            Vec2::new(DROPDOWN_WIDTH, dropdown_height),
        )
    }

    fn should_show_dropdown(&self, ctx: &Context, input_has_focus: bool, dropdown_rect: Rect) -> bool {
        self.find.is_none()
            && !self.query.is_empty()
            && (input_has_focus
                || ctx.pointer_hover_pos().is_some_and(|pos| dropdown_rect.contains(pos))
                || ctx
                    .pointer_interact_pos()
                    .is_some_and(|pos| dropdown_rect.contains(pos)))
    }

    const DEBOUNCE: Duration = Duration::from_millis(150);
    const LIVE_REFRESH_INTERVAL: Duration = Duration::from_millis(250);

    fn should_refresh_for_terminal_output(&self, board: &Board) -> bool {
        !self.query.is_empty() && board.panels.iter().any(horizon_core::Panel::had_recent_output)
    }

    /// End find mode when its panel closed or left the visible board. A
    /// closed panel prints no output, so the live refresh does not see this.
    fn end_find_without_panel(&mut self, panel_open: impl Fn(PanelId) -> bool) {
        if self.find.is_some_and(|find| !panel_open(find.panel_id())) {
            self.find = None;
            // The cached results still hold the rows of that panel.
            self.pending_terminal_refresh = true;
        }
    }

    fn note_query_changed(&mut self, now: Instant) {
        self.selected = 0;
        self.find = None;
        self.query_changed_at = Some(now);
    }

    #[cfg(test)]
    fn maybe_refresh_results_at(&mut self, ctx: &Context, board: &Board, terminal_output_changed: bool, now: Instant) {
        self.maybe_refresh_results_filtered(ctx, board, terminal_output_changed, now, &|_| true);
    }

    fn maybe_refresh_results_filtered(
        &mut self,
        ctx: &Context,
        board: &Board,
        terminal_output_changed: bool,
        now: Instant,
        panel_visible: &dyn Fn(PanelId) -> bool,
    ) {
        if terminal_output_changed {
            self.pending_terminal_refresh = true;
        }

        let query_changed = self.query != self.last_query;
        let options_changed = self.options_dirty;
        let live_refresh_requested = self.pending_terminal_refresh && !self.query.is_empty();
        let query_or_options_changed = query_changed || options_changed;

        if !query_changed && !options_changed && !live_refresh_requested {
            self.query_changed_at = None;
            return;
        }

        if options_changed {
            // Option toggles fire immediately (no debounce needed).
            self.options_dirty = false;
            self.query_changed_at = None;
        } else if query_changed {
            // Query text changed -- debounce to avoid searching on every
            // keystroke when many terminals are open.
            let changed_at = *self.query_changed_at.get_or_insert(now);
            let remaining = Self::DEBOUNCE.saturating_sub(now.duration_since(changed_at));
            if !remaining.is_zero() {
                ctx.request_repaint_after(remaining);
                return;
            }
            self.query_changed_at = None;
        } else if let Some(last_refresh_at) = self.last_refresh_at {
            let remaining = Self::LIVE_REFRESH_INTERVAL.saturating_sub(now.duration_since(last_refresh_at));
            if !remaining.is_zero() {
                ctx.request_repaint_after(remaining);
                return;
            }
        }

        self.last_query.clone_from(&self.query);
        let options = SearchOptions {
            case_sensitive: self.case_sensitive,
            regex: self.regex_mode,
        };
        let mut results = search_board(board, &self.query, &options);
        results.panels.retain(|panel| panel_visible(panel.panel_id));
        results.total_matches = results.panels.iter().map(|panel| panel.matches.len()).sum();
        self.cached_results = results;
        self.rebuild_display_rows();
        self.pending_terminal_refresh = false;
        self.last_refresh_at = Some(now);
        if query_or_options_changed {
            self.selected = 0;
            self.find = None;
        } else {
            self.clamp_selection();
            if self
                .find
                .as_mut()
                .is_some_and(|find| !find.reconcile(&self.cached_results))
            {
                self.find = None;
            }
        }
    }

    fn rebuild_display_rows(&mut self) {
        self.display_rows.clear();
        for panel_result in &self.cached_results.panels {
            let count_label = if panel_result.matches.len() > 1 {
                Some(format!("{}", panel_result.matches.len()))
            } else {
                None
            };

            for (i, m) in panel_result.matches.iter().enumerate() {
                let line_text = panel_result.lines.get(m.line_index).cloned().unwrap_or_default();
                self.display_rows.push(DisplayRow {
                    panel_id: panel_result.panel_id,
                    panel_title: if i == 0 {
                        panel_result.panel_title.clone()
                    } else {
                        String::new()
                    },
                    line_text,
                    match_count_label: if i == 0 { count_label.clone() } else { None },
                    line_index: m.line_index,
                    total_lines: panel_result.total_lines,
                    match_index: i,
                });
            }
        }
    }

    fn clamp_selection(&mut self) {
        if self.display_rows.is_empty() {
            self.selected = 0;
        } else if self.selected >= self.display_rows.len() {
            self.selected = self.display_rows.len() - 1;
        }
    }

    fn dropdown_content_height(&self) -> f32 {
        use crate::app::util::usize_to_f32;
        let visible = self.display_rows.len().min(MAX_VISIBLE_ROWS);
        usize_to_f32(visible) * ROW_HEIGHT + 2.0 * SECTION_HEADER_HEIGHT + 8.0
    }

    fn enter_find_from_row(&mut self, row_index: usize) -> Option<SearchAction> {
        let row = self.display_rows.get(row_index)?;
        self.find = Some(TerminalFindState::new(row.panel_id, row.match_index));
        self.request_focus = true;
        Some(SearchAction::EnterFind(FindTarget {
            panel_id: row.panel_id,
            line_index: row.line_index,
            total_lines: row.total_lines,
        }))
    }

    fn handle_find_keyboard(&mut self, ctx: &Context) -> Option<SearchAction> {
        let key = ctx.input_mut(take_find_key)?;
        let find = self.find.as_mut()?;
        match key {
            FindKey::Step(direction) => find
                .step_in(&self.cached_results, direction)
                .map(SearchAction::StepFind),
            FindKey::Exit => {
                let action = SearchAction::ExitFind {
                    panel_id: find.panel_id(),
                    restore_scroll: find.saved_scroll(),
                };
                self.clear();
                Some(action)
            }
        }
    }

    fn handle_keyboard(&mut self, ctx: &Context) -> Option<SearchAction> {
        if self.find.is_some() {
            return self.handle_find_keyboard(ctx);
        }

        let (up, down, enter, escape) = ctx.input(|input| {
            (
                input.key_pressed(egui::Key::ArrowUp),
                input.key_pressed(egui::Key::ArrowDown),
                input.key_pressed(egui::Key::Enter),
                input.key_pressed(egui::Key::Escape),
            )
        });

        if escape {
            self.clear();
            return Some(SearchAction::None);
        }
        if up && self.selected > 0 {
            self.selected -= 1;
        }
        if down && !self.display_rows.is_empty() && self.selected < self.display_rows.len() - 1 {
            self.selected += 1;
        }
        if enter && !self.display_rows.is_empty() {
            return self.enter_find_from_row(self.selected);
        }

        None
    }

    fn render_results(&mut self, ui: &mut egui::Ui, width: f32) -> Option<usize> {
        let mut clicked_idx = None;
        let max_height = self.dropdown_content_height();

        egui::ScrollArea::vertical()
            .max_height(max_height)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_min_width(width);

                if self.display_rows.is_empty() {
                    paint_empty_results(ui, "No matches found");
                    return;
                }

                let mut current_panel: Option<PanelId> = None;
                for (i, row) in self.display_rows.iter().enumerate() {
                    if current_panel != Some(row.panel_id) && !row.panel_title.is_empty() {
                        current_panel = Some(row.panel_id);
                        render_section_header(ui, width, &row.panel_title);
                    }

                    let data = MatchRowData {
                        panel_title: if row.panel_title.is_empty() {
                            ""
                        } else {
                            &row.panel_title
                        },
                        line_text: &row.line_text,
                        match_count_label: row.match_count_label.as_deref(),
                    };

                    if render_match_row(ui, width, i, &data, self.selected == i) {
                        clicked_idx = Some(i);
                    }
                }
            });

        clicked_idx
    }
}

#[cfg(test)]
mod tests {
    use crate::test_egui::DiscardTextures;
    use std::time::{Duration, Instant};

    use egui::{Context, Pos2, Rect, Vec2};
    use horizon_core::{Board, PanelId, PanelSearchResult, SearchMatch, SearchResults};

    use super::{DisplayRow, SearchOverlay};
    use crate::terminal_widget::FindTarget;

    #[test]
    fn note_query_changed_resets_debounce_anchor() {
        let mut overlay = SearchOverlay::new();
        let first_change = Instant::now();
        let second_change = first_change + Duration::from_millis(100);

        overlay.note_query_changed(first_change);
        assert_eq!(overlay.query_changed_at, Some(first_change));

        overlay.note_query_changed(second_change);
        assert_eq!(overlay.query_changed_at, Some(second_change));
    }

    #[test]
    fn toolbar_overlay_reports_input_focus_only_when_focused() {
        // The toolbar keeps an inactive overlay allocated on every frame;
        // if its mere existence counted as "typing into search", every
        // push-to-talk press would be gated permanently (it was).
        let inactive = SearchOverlay::new_inactive();
        assert!(!inactive.input_focused());

        // A palette-activated overlay requests focus and must gate
        // immediately, before the first render delivers real focus.
        let activated = SearchOverlay::new();
        assert!(activated.input_focused());
    }

    #[test]
    fn clear_resets_pending_debounce() {
        let mut overlay = SearchOverlay::new();
        overlay.note_query_changed(Instant::now());

        overlay.clear();

        assert!(overlay.query_changed_at.is_none());
        assert!(overlay.query.is_empty());
        assert!(overlay.last_query.is_empty());
    }

    #[test]
    fn dropdown_stays_open_while_pointer_is_over_results() {
        let overlay = SearchOverlay {
            query: "workspace-beta-only".to_string(),
            ..SearchOverlay::new()
        };
        let ctx = Context::default();
        let dropdown_rect = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(120.0, 80.0));

        let pointer = dropdown_rect.center();
        let mut input = egui::RawInput {
            events: vec![egui::Event::PointerMoved(pointer)],
            ..egui::RawInput::default()
        };
        input.viewport_id = egui::ViewportId::ROOT;
        ctx.begin_pass(input);
        let show_dropdown = overlay.should_show_dropdown(&ctx, false, dropdown_rect);
        let _ = ctx.end_pass().discard_textures();

        assert!(show_dropdown);
    }

    #[test]
    fn dropdown_hides_after_outside_click_when_input_loses_focus() {
        let overlay = SearchOverlay {
            query: "workspace-beta-only".to_string(),
            ..SearchOverlay::new()
        };
        let ctx = Context::default();
        let dropdown_rect = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(120.0, 80.0));

        let outside = Pos2::new(dropdown_rect.max.x + 20.0, dropdown_rect.max.y + 20.0);
        let mut input = egui::RawInput {
            events: vec![egui::Event::PointerMoved(outside)],
            ..egui::RawInput::default()
        };
        input.viewport_id = egui::ViewportId::ROOT;
        ctx.begin_pass(input);
        let show_dropdown = overlay.should_show_dropdown(&ctx, false, dropdown_rect);
        let _ = ctx.end_pass().discard_textures();

        assert!(!show_dropdown);
    }

    #[test]
    fn terminal_output_refreshes_cached_results_after_live_refresh_interval() {
        let mut overlay = SearchOverlay::new_inactive();
        let now = Instant::now();
        overlay.query = "error".to_string();
        overlay.last_query = overlay.query.clone();
        overlay.selected = 1;
        overlay.last_refresh_at = Some(now);
        overlay.cached_results = SearchResults {
            panels: vec![PanelSearchResult {
                panel_id: PanelId(7),
                panel_title: "build".to_string(),
                lines: vec!["error: first failure".to_string()],
                matches: vec![SearchMatch {
                    line_index: 0,
                    byte_offset: 0,
                    byte_len: 5,
                }],
                total_lines: 1,
            }],
            total_matches: 1,
        };
        overlay.display_rows = vec![DisplayRow {
            panel_id: PanelId(7),
            panel_title: "build".to_string(),
            line_text: "error: first failure".to_string(),
            match_count_label: None,
            line_index: 0,
            total_lines: 1,
            match_index: 0,
        }];

        overlay.maybe_refresh_results_at(
            &Context::default(),
            &Board::new(),
            true,
            now + Duration::from_millis(50),
        );

        assert_eq!(overlay.cached_results.total_matches, 1);
        assert_eq!(overlay.cached_results.panels.len(), 1);
        assert_eq!(overlay.display_rows.len(), 1);
        assert_eq!(overlay.selected, 1);
        assert!(overlay.pending_terminal_refresh);

        overlay.maybe_refresh_results_at(
            &Context::default(),
            &Board::new(),
            false,
            now + SearchOverlay::LIVE_REFRESH_INTERVAL,
        );

        assert_eq!(overlay.cached_results.total_matches, 0);
        assert!(overlay.cached_results.panels.is_empty());
        assert!(overlay.display_rows.is_empty());
        assert_eq!(overlay.selected, 0);
        assert!(!overlay.pending_terminal_refresh);
    }

    #[test]
    fn debounce_fires_after_window_expires() {
        let mut overlay = SearchOverlay::new_inactive();
        let ctx = Context::default();
        let board = Board::new();
        let edit_time = Instant::now();

        overlay.query = "error".to_string();
        overlay.note_query_changed(edit_time);

        // Before debounce expires: should not search.
        overlay.maybe_refresh_results_at(&ctx, &board, false, edit_time + Duration::from_millis(50));
        assert!(overlay.last_query.is_empty());

        // After debounce expires: should search.
        overlay.maybe_refresh_results_at(&ctx, &board, false, edit_time + SearchOverlay::DEBOUNCE);
        assert_eq!(overlay.last_query, overlay.query);
    }

    #[test]
    fn options_refresh_results_immediately_without_debounce() {
        let mut overlay = SearchOverlay::new_inactive();
        let now = Instant::now();
        let ctx = Context::default();
        let board = Board::new();

        overlay.query = "error".to_string();
        overlay.last_query = overlay.query.clone();
        overlay.case_sensitive = true;
        overlay.options_dirty = true;
        overlay.query_changed_at = Some(now);

        overlay.maybe_refresh_results_at(&ctx, &board, false, now);

        assert!(!overlay.options_dirty);
        assert!(overlay.query_changed_at.is_none());
        assert_eq!(overlay.last_query, overlay.query);
    }

    fn press_key(
        overlay: &mut SearchOverlay,
        key: egui::Key,
        modifiers: egui::Modifiers,
    ) -> Option<super::SearchAction> {
        press_key_and_count_left(overlay, key, modifiers).0
    }

    /// Press one key in the search field. Returns the action and the number
    /// of input events that stay for the widgets that draw later in the frame.
    fn press_key_and_count_left(
        overlay: &mut SearchOverlay,
        key: egui::Key,
        modifiers: egui::Modifiers,
    ) -> (Option<super::SearchAction>, usize) {
        let ctx = Context::default();
        let mut input = egui::RawInput {
            events: vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            ..egui::RawInput::default()
        };
        input.viewport_id = egui::ViewportId::ROOT;
        ctx.begin_pass(input);
        let action = overlay.handle_keyboard(&ctx);
        let events_left = ctx.input(|input| input.events.len());
        let _ = ctx.end_pass().discard_textures();
        (action, events_left)
    }

    /// Draw the toolbar field for one frame in which the given keys are pressed.
    fn toolbar_frame(ctx: &Context, overlay: &mut SearchOverlay, keys: &[egui::Key]) -> super::SearchAction {
        let board = Board::new();
        let mut action = super::SearchAction::None;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(720.0, 160.0))),
            events: keys
                .iter()
                .map(|&key| egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                })
                .collect(),
            ..egui::RawInput::default()
        };
        let _ = ctx
            .run_ui(input, |ui| {
                action = overlay.show_toolbar_input_filtered(ui, &board, |_| true);
            })
            .discard_textures();
        action
    }

    #[test]
    fn field_owns_the_keyboard_in_the_frame_in_which_a_key_releases_it() {
        use egui::Key;

        let ctx = Context::default();
        let mut overlay = SearchOverlay::new_inactive();
        let _ = toolbar_frame(&ctx, &mut overlay, &[Key::Enter]);
        assert!(!overlay.owned_keyboard(), "a field without focus owns no key");

        // `Enter` with a query that has no result: the field releases the
        // focus, and the key must still count as a key of the field.
        overlay.focus();
        let _ = toolbar_frame(&ctx, &mut overlay, &[]);
        overlay.query = "zz_none".to_string();
        let action = toolbar_frame(&ctx, &mut overlay, &[Key::Enter]);
        assert!(matches!(action, super::SearchAction::None));
        assert!(overlay.owned_keyboard());
        assert_eq!(overlay.query, "zz_none");

        // The panel has the keyboard now: the next key is its key.
        let _ = toolbar_frame(&ctx, &mut overlay, &[Key::Enter]);
        assert!(!overlay.owned_keyboard());

        // `Esc` in the field clears the query and releases the focus.
        overlay.focus();
        let _ = toolbar_frame(&ctx, &mut overlay, &[]);
        let action = toolbar_frame(&ctx, &mut overlay, &[Key::Escape]);
        assert!(matches!(action, super::SearchAction::None));
        assert!(overlay.owned_keyboard());
        assert!(overlay.query.is_empty());
    }

    fn overlay_with_matches(panel_id: PanelId, lines: &[usize], total_lines: usize) -> SearchOverlay {
        let mut overlay = SearchOverlay::new_inactive();
        overlay.query = "needle".to_string();
        overlay.last_query = overlay.query.clone();
        overlay.cached_results = SearchResults {
            panels: vec![PanelSearchResult {
                panel_id,
                panel_title: "shell".to_string(),
                lines: Vec::new(),
                matches: lines
                    .iter()
                    .map(|&line_index| SearchMatch {
                        line_index,
                        byte_offset: 0,
                        byte_len: 6,
                    })
                    .collect(),
                total_lines,
            }],
            total_matches: lines.len(),
        };
        overlay.rebuild_display_rows();
        overlay
    }

    #[test]
    fn no_match_prevents_find_mode_and_query_edit_exits_find_mode() {
        let mut empty = SearchOverlay::new_inactive();
        empty.query = "missing".to_string();
        assert!(press_key(&mut empty, egui::Key::Enter, egui::Modifiers::NONE).is_none());
        assert!(empty.find.is_none());

        let mut overlay = overlay_with_matches(PanelId(3), &[2, 5], 10);
        assert!(matches!(
            press_key(&mut overlay, egui::Key::Enter, egui::Modifiers::NONE),
            Some(super::SearchAction::EnterFind(FindTarget {
                panel_id: PanelId(3),
                line_index: 2,
                total_lines: 10,
            }))
        ));
        assert!(overlay.find.is_some());

        let ctx = Context::default();
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 100.0));
        assert!(!overlay.should_show_dropdown(&ctx, true, rect));

        overlay.query = "missing".to_string();
        overlay.note_query_changed(Instant::now());
        assert!(overlay.find.is_none());
        assert!(overlay.should_show_dropdown(&ctx, true, rect));
    }

    #[test]
    fn find_mode_keyboard_steps_next_prev_with_wrap_and_scrollback_target() {
        let mut overlay = overlay_with_matches(PanelId(4), &[0, 12, 35], 40);

        assert!(matches!(
            press_key(&mut overlay, egui::Key::Enter, egui::Modifiers::NONE),
            Some(super::SearchAction::EnterFind(FindTarget {
                panel_id: PanelId(4),
                line_index: 0,
                total_lines: 40,
            }))
        ));
        assert!(matches!(
            press_key(&mut overlay, egui::Key::ArrowDown, egui::Modifiers::NONE),
            Some(super::SearchAction::StepFind(FindTarget {
                panel_id: PanelId(4),
                line_index: 12,
                total_lines: 40,
            }))
        ));
        assert!(matches!(
            press_key(&mut overlay, egui::Key::Enter, egui::Modifiers::NONE),
            Some(super::SearchAction::StepFind(FindTarget {
                panel_id: PanelId(4),
                line_index: 35,
                total_lines: 40,
            }))
        ));
        // Wrap forward to the scrollback match at line 0.
        assert!(matches!(
            press_key(&mut overlay, egui::Key::Enter, egui::Modifiers::NONE),
            Some(super::SearchAction::StepFind(FindTarget {
                panel_id: PanelId(4),
                line_index: 0,
                total_lines: 40,
            }))
        ));
        // Wrap backward with Shift+Enter to the last match.
        assert!(matches!(
            press_key(&mut overlay, egui::Key::Enter, egui::Modifiers::SHIFT),
            Some(super::SearchAction::StepFind(FindTarget {
                panel_id: PanelId(4),
                line_index: 35,
                total_lines: 40,
            }))
        ));
        assert!(matches!(
            press_key(&mut overlay, egui::Key::ArrowUp, egui::Modifiers::NONE),
            Some(super::SearchAction::StepFind(FindTarget {
                panel_id: PanelId(4),
                line_index: 12,
                total_lines: 40,
            }))
        ));
    }

    #[test]
    fn find_mode_live_refresh_clamps_index_and_ends_when_empty() {
        let mut overlay = overlay_with_matches(PanelId(7), &[1, 4, 9], 12);
        let _ = overlay.enter_find_from_row(2);
        assert_eq!(overlay.find.map(|f| f.current_match()), Some(2));

        // Shrink matches to 2: reconcile clamps current_match to 1 and keeps find mode on.
        overlay.cached_results.panels[0].matches.pop();
        overlay.cached_results.total_matches = 2;
        assert!(
            overlay
                .find
                .as_mut()
                .is_some_and(|f| f.reconcile(&overlay.cached_results))
        );
        assert_eq!(overlay.find.map(|f| f.current_match()), Some(1));
        assert_eq!(
            overlay.find.and_then(|f| f.count_label(&overlay.cached_results)),
            Some("2 of 2".to_string())
        );

        // Live refresh against an empty board drops all matches and ends find mode.
        let now = Instant::now();
        overlay.last_refresh_at = Some(now);
        overlay.maybe_refresh_results_at(
            &Context::default(),
            &Board::new(),
            true,
            now + SearchOverlay::LIVE_REFRESH_INTERVAL,
        );
        assert!(overlay.find.is_none());
    }

    #[test]
    fn find_mode_escape_clears_query_and_returns_saved_scroll() {
        let mut overlay = overlay_with_matches(PanelId(9), &[3, 8], 12);
        let _ = overlay.enter_find_from_row(0);
        overlay.set_find_saved_scroll_if_unset(PanelId(9), 14);
        // A second call must keep the first pre-jump scroll position.
        overlay.set_find_saved_scroll_if_unset(PanelId(9), 99);

        assert!(matches!(
            press_key(&mut overlay, egui::Key::Escape, egui::Modifiers::NONE),
            Some(super::SearchAction::ExitFind {
                panel_id: PanelId(9),
                restore_scroll: Some(14),
            })
        ));
        assert!(overlay.query.is_empty());
        assert!(overlay.find.is_none());
    }

    #[test]
    fn find_mode_ends_without_terminal_output_when_its_panel_is_gone() {
        // The panel is open: find mode stays and the results stay.
        let mut overlay = overlay_with_matches(PanelId(7), &[1, 4, 9], 12);
        let _ = overlay.enter_find_from_row(1);
        overlay.end_find_without_panel(|panel_id| panel_id == PanelId(7));
        assert!(overlay.find.is_some());
        assert!(!overlay.pending_terminal_refresh);

        // The board of the frame has no panel and no panel printed output.
        let ctx = Context::default();
        let action = toolbar_frame(&ctx, &mut overlay, &[]);
        assert!(matches!(action, super::SearchAction::None));
        assert!(overlay.find.is_none(), "find mode must end with its panel");
        assert!(overlay.find_highlights_for(PanelId(7)).is_none());
        assert_eq!(overlay.query, "needle", "the query stays");
        assert!(
            overlay.cached_results.panels.is_empty() && overlay.display_rows.is_empty(),
            "the rows of the closed panel must leave the results"
        );

        // A step key now starts nothing for the closed panel.
        let action = press_key(&mut overlay, egui::Key::ArrowDown, egui::Modifiers::NONE);
        assert!(!matches!(
            action,
            Some(super::SearchAction::StepFind(_) | super::SearchAction::ExitFind { .. })
        ));

        // A panel that is open but not shown on the board also ends find mode.
        let mut hidden = overlay_with_matches(PanelId(3), &[2], 4);
        let _ = hidden.enter_find_from_row(0);
        hidden.end_find_without_panel(|_| false);
        assert!(hidden.find.is_none());
        assert!(hidden.pending_terminal_refresh);
    }

    #[test]
    fn find_mode_takes_its_keys_out_of_the_frame_input() {
        use egui::{Key, Modifiers};

        let mut overlay = overlay_with_matches(PanelId(5), &[1, 2], 4);
        let _ = overlay.enter_find_from_row(0);

        for (key, modifiers) in [
            (Key::Enter, Modifiers::NONE),
            (Key::Enter, Modifiers::SHIFT),
            (Key::ArrowDown, Modifiers::NONE),
            (Key::ArrowUp, Modifiers::NONE),
        ] {
            let (action, events_left) = press_key_and_count_left(&mut overlay, key, modifiers);
            assert!(matches!(action, Some(super::SearchAction::StepFind(_))));
            assert_eq!(events_left, 0, "{key:?} must not stay for the panel");
        }

        // A key that find mode does not use stays in the input.
        let (action, events_left) = press_key_and_count_left(&mut overlay, Key::Tab, Modifiers::NONE);
        assert!(action.is_none());
        assert_eq!(events_left, 1);
        assert!(overlay.find.is_some());

        let (action, events_left) = press_key_and_count_left(&mut overlay, Key::Escape, Modifiers::NONE);
        assert!(matches!(action, Some(super::SearchAction::ExitFind { .. })));
        assert_eq!(events_left, 0);
    }
}
