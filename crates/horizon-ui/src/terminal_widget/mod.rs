mod clipboard_paste;
mod find_highlight;
mod grid_viewport;
mod ime;
mod input;
mod input_marks;
mod keyboard_target;
mod layout;
mod link_hover;
pub(crate) mod open_gate;
mod open_target;
mod pty_size;
mod render;
mod resize_budget;
mod scroll_state;
mod scrollbar;
mod text_style;
mod zoom_boost;

use std::time::{Duration, Instant};

use alacritty_terminal::index::{Column, Line, Point};
use egui::{Context, FontId, Vec2};
use horizon_core::{Panel, TerminalGridSize};

use self::find_highlight::paint_find_highlights;
pub(crate) use self::find_highlight::{FindStep, FindTarget, TerminalFindHighlights, TerminalFindState};
#[cfg(test)]
pub(crate) use self::grid_viewport::forbidden_grid_mapping_lines;
use self::grid_viewport::{
    CellMetrics, FIXED_GRID_SCALE_FLOOR, GridFit, GridOffsets, GridViewport, GridViewportInput, grid_viewport,
};
use self::ime::{clear_terminal_ime_state, publish_terminal_ime_output};
pub(crate) use self::input::SSH_RECONNECT_SHORTCUT;
pub(crate) use self::input::TerminalSelectionDragState;
#[cfg(test)]
pub(crate) use self::input::set_test_stop_guard_now;
pub(crate) use self::input::stop_guard_now;
use self::input::{
    PointerSupport, handle_terminal_keyboard_input, handle_terminal_pointer_input, terminal_may_claim_tab,
};
pub(crate) use self::keyboard_target::terminal_can_take_keys;
pub(crate) use self::layout::terminal_viewport_size;
use self::layout::{mirror_body_size, terminal_interaction, terminal_layout_with_horizontal_bar};
pub(crate) use self::open_target::{
    PairingClick, has_local_picture_click, is_file_url, open_terminal_target, shows_this_computer,
    take_home_file_click, take_local_picture_click, take_pairing_click,
};
#[cfg(test)]
pub(crate) use self::open_target::{put_home_file_click_for_test, put_local_picture_click_for_test};
#[cfg(test)]
pub(crate) use self::pty_size::pty_resize_audit;
pub(crate) use self::pty_size::{
    ConversationPtyPolicy, PanelPtyGridAction, PanelPtyResizeOrigin, apply_panel_pty_resize,
    apply_start_request_pty_size, resolve_panel_pty_grid,
};
pub(crate) use self::render::TerminalGridCache;
use self::render::{render_cursor, render_grid, render_predictions};
use self::resize_budget::resize_within_frame_budget;
#[cfg(test)]
pub(crate) use self::resize_budget::spend_frame_resize_budget;
pub(crate) use self::scroll_state::{
    GridDraw, TerminalScrollState, scroll_terminal_to_rows_from_bottom, scroll_terminal_to_search_match,
};
use self::scroll_state::{reset_scrollback_for_input, vertical_to_combined};
use self::scrollbar::{render_horizontal_scrollbar, render_scrollbar};
pub(crate) use self::text_style::register_terminal_faces;
#[cfg(test)]
pub(crate) use self::text_style::{
    TERMINAL_BOLD_FACE, TERMINAL_BOLD_ITALIC_FACE, TERMINAL_ITALIC_FACE, bold_family, bold_italic_family, italic_family,
};
use super::primary_selection::PrimarySelection;

pub(super) const FONT_SIZE: f32 = 13.0;
pub(super) const LINE_HEIGHT_FACTOR: f32 = 1.3;
// JetBrains Mono uses a 600-unit advance on a 1000-unit em.
const TERMINAL_CELL_WIDTH: f32 = 600.0 * (FONT_SIZE / 1000.0);

/// Per-frame parameters for local echo prediction on a mirrored terminal panel.
#[derive(Clone, Copy, Debug)]
pub struct PredictiveEchoFrame {
    pub now: Instant,
    pub max_age: Duration,
}

/// Focus and keyboard-routing state for syncing a panel's terminal behind its
/// conversation view.
#[derive(Clone, Copy, Debug)]
#[allow(clippy::struct_excessive_bools)]
pub struct ConversationTerminalSync {
    pub is_active_panel: bool,
    pub panel_input_has_focus: bool,
    pub interactive: bool,
    pub preserve_copy_for_selection: bool,
}

pub struct TerminalView<'a> {
    panel: &'a mut Panel,
    grid_cache: Option<&'a mut TerminalGridCache>,
    scroll_state: Option<&'a mut TerminalScrollState>,
    /// Canvas points at the bottom of the available area that the scrollbar
    /// leaves to the panel's corner resize grip.
    scrollbar_bottom_clearance: f32,
    /// When `true`, an active remote Fit-to-This-Device lease owns the PTY grid size.
    resize_locked: bool,
    /// Active predictive echo parameters for a mirrored terminal panel.
    predictive_echo: Option<PredictiveEchoFrame>,
    /// Blocks pointer input (clicks, drags, selection, wheel, hover links) while
    /// keeping keyboard, IME, and focus handling active.
    pointer_blocked: bool,
    /// Configured conversation PTY sizing policy for this panel.
    conversation_pty_policy: ConversationPtyPolicy,
    /// Active canvas zoom for adaptive terminal text scaling; `None` keeps base 13 pt.
    canvas_zoom: Option<f32>,
    /// Another input of this panel holds the keyboard. The agent keeps its
    /// focus report, and the terminal takes no keys.
    panel_input_has_focus: bool,
    /// Active find-mode matches for this panel, if any.
    find_highlights: Option<TerminalFindHighlights<'a>>,
}

/// Candidate local file paths captured from a terminal `Event::Paste` on a
/// remote panel, together with any trailing keyboard events from the same frame
/// that must wait until the off-UI-thread check finishes.
#[derive(Default)]
pub struct PastedPathOut {
    pub pasted: Option<PendingTerminalPathPaste>,
    pub deferred_events: Vec<super::input::TerminalInputEvent>,
}

/// One parsed `Event::Paste` payload waiting for off-UI-thread regular-file
/// validation.
pub struct PendingTerminalPathPaste {
    pub text: String,
    pub candidates: Vec<horizon_core::PastedPathCandidate>,
}

pub struct TerminalKeyboardContext<'a> {
    pub keyboard_events: &'a [super::input::TerminalInputEvent],
    pub primary_selection: &'a PrimarySelection,
    /// Clipboard images become a private file whose path the terminal pastes.
    pub clipboard_images: &'a super::clipboard_image::ClipboardImages,
    pub local_ssh_reconnect_enabled: bool,
    pub reconnect_requested: &'a mut bool,
    /// Blocks terminal input writes while still allowing scrollback and local selection.
    pub input_blocked: bool,
    /// Set to `true` when blocked keyboard or paste input was attempted this frame.
    pub input_blocked_triggered: &'a mut bool,
    /// Active predictive echo clock when this panel is an eligible mirrored terminal.
    pub predictive_echo_now: Option<Instant>,
    /// When `Some`, pasted text that parses as local file path candidates is
    /// routed here for off-UI-thread validation instead of writing directly to
    /// the PTY.
    pub pasted_path_out: Option<&'a mut PastedPathOut>,
}

impl<'a> TerminalView<'a> {
    pub fn new(
        panel: &'a mut Panel,
        grid_cache: Option<&'a mut TerminalGridCache>,
        scrollbar_bottom_clearance: f32,
    ) -> Self {
        Self {
            panel,
            grid_cache,
            scroll_state: None,
            scrollbar_bottom_clearance,
            resize_locked: false,
            predictive_echo: None,
            pointer_blocked: false,
            conversation_pty_policy: ConversationPtyPolicy::default(),
            canvas_zoom: None,
            panel_input_has_focus: false,
            find_highlights: None,
        }
    }

    pub(crate) fn with_scroll_state(mut self, scroll_state: Option<&'a mut TerminalScrollState>) -> Self {
        self.scroll_state = scroll_state;
        self
    }

    pub const fn with_conversation_pty_policy(mut self, policy: ConversationPtyPolicy) -> Self {
        self.conversation_pty_policy = policy;
        self
    }

    pub const fn with_resize_locked(mut self, locked: bool) -> Self {
        self.resize_locked = locked;
        self
    }

    pub const fn with_predictive_echo(mut self, predictive_echo: Option<PredictiveEchoFrame>) -> Self {
        self.predictive_echo = predictive_echo;
        self
    }

    pub const fn with_pointer_blocked(mut self, blocked: bool) -> Self {
        self.pointer_blocked = blocked;
        self
    }

    pub const fn with_canvas_zoom(mut self, zoom: Option<f32>) -> Self {
        self.canvas_zoom = zoom;
        self
    }

    /// Report the panel as focused to the agent while another input of the
    /// same panel holds the keyboard, such as a composer docked under the
    /// terminal. The terminal takes no keys in that state.
    pub const fn with_panel_input_focus(mut self, panel_input_has_focus: bool) -> Self {
        self.panel_input_has_focus = panel_input_has_focus;
        self
    }

    pub(crate) const fn with_find_highlights(mut self, find_highlights: Option<TerminalFindHighlights<'a>>) -> Self {
        self.find_highlights = find_highlights;
        self
    }

    /// Renders the terminal panel. Returns `true` if clicked (for focus tracking).
    #[profiling::function]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        is_active_panel: bool,
        interactive: bool,
        selection_drag: &mut TerminalSelectionDragState,
        mut keyboard: TerminalKeyboardContext<'_>,
    ) -> bool {
        clipboard_paste::keep_frames(ui.ctx());
        let available = ui.available_size();
        // 1. Resolve geometry; clamp stored offsets (no follow yet).
        let (mut viewport, layout) = self.resolve_viewport_and_layout(ui.ctx(), available);

        let pointer_interactive = interactive && !self.pointer_blocked;
        let interaction = terminal_interaction(ui, layout, self.panel.id.0, pointer_interactive);
        if interactive && terminal_may_claim_tab(ui, &interaction, is_active_panel) {
            interaction.body.request_focus();
        }
        // 2. Pointer input maps with pre-follow offsets and may scroll manually.
        let hovered_link = if pointer_interactive {
            handle_terminal_pointer_input(
                ui,
                self.panel,
                &interaction,
                PointerSupport {
                    viewport: &mut viewport,
                    scroll_state: self.scroll_state.as_deref_mut(),
                    primary_selection: keyboard.primary_selection,
                    selection_drag,
                    input_blocked: keyboard.input_blocked,
                    input_blocked_triggered: keyboard.input_blocked_triggered,
                },
            )
        } else {
            None
        };
        if !is_active_panel && interaction.body.has_focus() && !interaction.body.clicked() {
            interaction.body.surrender_focus();
        }
        let window_focused = ui.input(|input| input.viewport().focused.unwrap_or(true));
        let other_widget_has_focus = keyboard_target::focus_is_outside_panel(ui, self.panel.id, interaction.body.id);
        let has_terminal_focus =
            window_focused && (interaction.body.has_focus() || (is_active_panel && !other_widget_has_focus));
        let has_terminal_focus = has_terminal_focus && !self.panel_input_has_focus;
        self.panel
            .set_focused(has_terminal_focus || (window_focused && self.panel_input_has_focus));

        if interactive && has_terminal_focus {
            let target_id = egui::Id::unique(("native_image_paste_target", ui.ctx().viewport_id()));
            ui.ctx()
                .data_mut(|data| data.insert_temp(target_id, (self.panel.id, interaction.body.id)));
            if !interaction.body.has_focus() {
                interaction.body.request_focus();
            }
            let focus_lock_ready = ui.memory(|mem| mem.had_focus_last_frame(interaction.body.id));
            ui.memory_mut(|mem| {
                mem.set_focus_lock_filter(
                    interaction.body.id,
                    egui::EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                );
            });
            if !focus_lock_ready {
                ui.ctx().request_repaint();
            }
        } else {
            clear_terminal_ime_state(ui, interaction.body.id);
        }

        let had_recent_output = self.panel.had_recent_output();
        let drag_active = interaction.body.dragged()
            || interaction.scrollbar.dragged()
            || interaction
                .horizontal_scrollbar
                .as_ref()
                .is_some_and(egui::Response::dragged);
        let predictive_echo = self
            .predictive_echo
            .filter(|_| interactive && has_terminal_focus && !keyboard.input_blocked);
        if let Some(terminal) = self.panel.terminal() {
            if let Some(frame) = predictive_echo {
                if interaction.body.clicked_by(egui::PointerButton::Primary) {
                    terminal.reset_mirror_predictor();
                }
                terminal.reconcile_mirror_predictions(frame.now, frame.max_age);
            } else {
                terminal.reset_mirror_predictor();
            }
        }
        keyboard.predictive_echo_now = predictive_echo.map(|frame| frame.now);

        // 3. Keyboard input (may arm follow when a key or paste writes to the PTY).
        let mut wrote_pty_input = false;
        if interactive && has_terminal_focus {
            let kbd_outcome = handle_terminal_keyboard_input(
                ui,
                interaction.body.id,
                self.panel,
                &mut keyboard,
                Some(&mut viewport),
                self.scroll_state.as_deref_mut(),
            );
            *keyboard.reconnect_requested |= kbd_outcome.reconnect_requested;
            wrote_pty_input = kbd_outcome.wrote_pty_input;
        }

        // 4. Apply horizontal and vertical follow once before publishing IME and painting.
        self.apply_post_input_follow(ui.ctx(), &mut viewport, wrote_pty_input);

        // 5. Publish IME rect using the post-follow viewport.
        if interactive && has_terminal_focus {
            publish_terminal_ime_output(ui, self.panel, &interaction, &viewport);
        }

        // 6. Paint grid, cursor, and scrollbars.
        if ui.is_rect_visible(interaction.layout.outer)
            && let Some(terminal) = self.panel.terminal_mut()
        {
            let history_size = terminal.history_size();
            let visible_find_highlights = self.find_highlights.map(|find| {
                terminal.visible_search_highlights(
                    find.result,
                    find.current_match,
                    usize::from(viewport.first.row0),
                    usize::from(viewport.visible.rows),
                )
            });
            let scrollbar_highlighted = interaction.scrollbar.hovered() || interaction.scrollbar.dragged();
            let h_scrollbar_highlighted = interaction
                .horizontal_scrollbar
                .as_ref()
                .is_some_and(|sb| sb.hovered() || sb.dragged());
            let mut grid_cache = self.grid_cache.take();
            let mut rendered_display_offset = 0;
            terminal.with_renderable_content(|content| {
                let mirror_revision = terminal.mirror_revision();
                let mut cursor = content.cursor;
                let display_offset = content.display_offset;
                rendered_display_offset = display_offset;
                // Pointer reporting does not change grid pixels. Output and selection
                // refresh the grid; cursor and scrollbar feedback are painted separately.
                let allow_grid_cache = !had_recent_output && content.selection.is_none() && !drag_active;
                render_grid(
                    ui,
                    interaction.layout.body,
                    content,
                    &viewport,
                    mirror_revision,
                    grid_cache.as_deref_mut(),
                    allow_grid_cache,
                );
                if let Some(highlights) = &visible_find_highlights {
                    paint_find_highlights(ui, interaction.layout.body, highlights, &viewport);
                }
                if let Some(span) = hovered_link.as_ref() {
                    link_hover::paint_hover_underline(ui, interaction.layout.body, &viewport, span);
                }
                if predictive_echo.is_some() {
                    terminal.with_mirror_visible_predictions(|predictions| {
                        if let Some((pred_row, pred_col)) =
                            render_predictions(ui, interaction.layout.body, predictions, display_offset, &viewport)
                            && let Ok(line) = i32::try_from(pred_row)
                        {
                            cursor.point = Point::new(Line(line), Column(pred_col));
                        }
                    });
                }
                render_cursor(
                    ui,
                    interaction.layout.body,
                    cursor,
                    display_offset,
                    &viewport,
                    has_terminal_focus,
                );
                let combined_vertical =
                    vertical_to_combined(display_offset, viewport.first.row0, history_size, viewport.max_row0);
                render_scrollbar(
                    ui,
                    interaction.layout.scrollbar,
                    combined_vertical,
                    usize::from(viewport.visible.rows),
                    viewport.vertical_scroll_limit(history_size),
                    scrollbar_highlighted,
                );
                if let Some(h_rect) = interaction.layout.horizontal_scrollbar {
                    render_horizontal_scrollbar(
                        ui,
                        h_rect,
                        viewport.first.col0,
                        viewport.visible.cols,
                        viewport.max_col0,
                        h_scrollbar_highlighted,
                    );
                }
            });
            if let Some(scroll_state) = self.scroll_state.as_deref_mut() {
                let marks = scroll_state.input_marks_mut();
                input_marks::render_active_mark_highlight(
                    ui,
                    interaction.layout.body,
                    terminal,
                    rendered_display_offset,
                    &viewport,
                    marks,
                );
                input_marks::render_scrollbar_marks(ui, interaction.layout.scrollbar, terminal, marks);
            }
            self.grid_cache = grid_cache;
            if let Some(frame) = predictive_echo
                && let Some(delay) = terminal.mirror_prediction_repaint_after(frame.now, frame.max_age)
            {
                ui.ctx().request_repaint_after(delay);
            }
        }

        // 7. Save the resolved viewport for wheel routing and exhaustion checks.
        if let Some(scroll_state) = self.scroll_state.as_deref_mut() {
            scroll_state.set_last_viewport(viewport);
        }

        interaction.body.clicked()
    }

    /// Keep the underlying PTY sized to `available` and forward keyboard/paste/Ctrl+C
    /// input to the terminal while the panel displays its conversation view.
    ///
    /// When `sync.preserve_copy_for_selection` is `true`, `egui::Event::Copy` is
    /// left for the conversation view's text selection instead of sending `\x03`.
    #[profiling::function]
    pub fn sync_for_conversation_view(
        &mut self,
        ui: &mut egui::Ui,
        available: Vec2,
        sync: ConversationTerminalSync,
        mut keyboard: TerminalKeyboardContext<'_>,
    ) {
        clipboard_paste::keep_frames(ui.ctx());
        let _ = self.sync_pty_grid(ui.ctx(), available, false);

        let kbd_id = ui.make_persistent_id(("terminal", self.panel.id.0));
        let kbd_rect = egui::Rect::from_min_size(ui.min_rect().min, egui::Vec2::ZERO);
        let kbd_response = ui.interact(kbd_rect, kbd_id, egui::Sense::focusable_noninteractive());
        if !sync.is_active_panel && kbd_response.has_focus() {
            kbd_response.surrender_focus();
        }
        let window_focused = ui.input(|input| input.viewport().focused.unwrap_or(true));
        let other_widget_has_focus = keyboard_target::focus_is_outside_panel(ui, self.panel.id, kbd_id);
        let has_terminal_focus =
            window_focused && (kbd_response.has_focus() || (sync.is_active_panel && !other_widget_has_focus));
        // Report focus to the PTY once per frame from the combined panel focus state:
        // while the conversation composer of this focused panel holds focus, the person
        // is typing to this agent, so the agent stays focused without toggling focus-out
        // and focus-in on every frame.
        let panel_has_focus = window_focused && (has_terminal_focus || sync.panel_input_has_focus);
        self.panel.set_focused(panel_has_focus);

        if sync.interactive && has_terminal_focus {
            let target_id = egui::Id::unique(("native_image_paste_target", ui.ctx().viewport_id()));
            ui.ctx()
                .data_mut(|data| data.insert_temp(target_id, (self.panel.id, kbd_id)));
            if !kbd_response.has_focus() {
                kbd_response.request_focus();
            }
            let focus_lock_ready = ui.memory(|mem| mem.had_focus_last_frame(kbd_id));
            ui.memory_mut(|mem| {
                mem.set_focus_lock_filter(
                    kbd_id,
                    egui::EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                );
            });
            if !focus_lock_ready {
                ui.ctx().request_repaint();
            }
            if sync.preserve_copy_for_selection
                && keyboard
                    .keyboard_events
                    .iter()
                    .any(|ev| matches!(ev.event, egui::Event::Copy))
            {
                let filtered: Vec<_> = keyboard
                    .keyboard_events
                    .iter()
                    .filter(|ev| !matches!(ev.event, egui::Event::Copy))
                    .cloned()
                    .collect();
                let mut filtered_kbd = TerminalKeyboardContext {
                    keyboard_events: &filtered,
                    primary_selection: keyboard.primary_selection,
                    clipboard_images: keyboard.clipboard_images,
                    local_ssh_reconnect_enabled: keyboard.local_ssh_reconnect_enabled,
                    reconnect_requested: keyboard.reconnect_requested,
                    input_blocked: keyboard.input_blocked,
                    input_blocked_triggered: keyboard.input_blocked_triggered,
                    predictive_echo_now: None,
                    pasted_path_out: keyboard.pasted_path_out,
                };
                let kbd_outcome = handle_terminal_keyboard_input(ui, kbd_id, self.panel, &mut filtered_kbd, None, None);
                *filtered_kbd.reconnect_requested |= kbd_outcome.reconnect_requested;
            } else {
                let kbd_outcome = handle_terminal_keyboard_input(ui, kbd_id, self.panel, &mut keyboard, None, None);
                *keyboard.reconnect_requested |= kbd_outcome.reconnect_requested;
            }
        }
    }

    fn sync_pty_grid(
        &mut self,
        ctx: &Context,
        available: Vec2,
        allow_zoom_boost: bool,
    ) -> (CellMetrics, TerminalGridSize, GridFit) {
        let effective_zoom = allow_zoom_boost.then_some(self.canvas_zoom).flatten();
        let target_font_size = effective_zoom.map_or(FONT_SIZE, zoom_boost::boosted_font_size);
        let base = grid_metrics_for_font_size(ctx, target_font_size);
        let pty_viewport = terminal_viewport_size(available, base.char_width, base.line_height);
        let action = resolve_panel_pty_grid(
            self.panel,
            TerminalGridSize::new(pty_viewport.rows, pty_viewport.cols),
            self.conversation_pty_policy,
            self.resize_locked,
        );
        let (grid, fit) = match action {
            PanelPtyGridAction::Mirrored(size) | PanelPtyGridAction::RemoteFitLease(size) => {
                let unboosted = if (target_font_size - FONT_SIZE).abs() <= f32::EPSILON {
                    base
                } else {
                    grid_metrics(ctx)
                };
                return (unboosted, size, GridFit::FitBoth);
            }
            PanelPtyGridAction::Local(target) => {
                let target_fit = if target.cols > pty_viewport.cols || target.rows > pty_viewport.rows {
                    GridFit::FitWidthThenScroll {
                        floor: FIXED_GRID_SCALE_FLOOR,
                    }
                } else {
                    GridFit::Exact
                };
                let settle = if let Some(zoom) = effective_zoom {
                    zoom_boost::zoom_resize_settle(ctx, horizon_core::zoom_boost(zoom))
                } else {
                    zoom_boost::ZoomSettle::Idle
                };
                let immediate = settle == zoom_boost::ZoomSettle::JustSettled;
                let current = self.panel.terminal().map(|t| (t.rows(), t.cols()));
                let grid_changes = current.is_some_and(|grid| grid != (target.rows, target.cols));
                if settle == zoom_boost::ZoomSettle::Settling
                    && let Some((rows, cols)) = current
                {
                    if let (true, Some(state)) = (grid_changes, self.scroll_state.as_deref_mut()) {
                        state.note_grid_size_waits();
                    }
                    (TerminalGridSize::new(rows, cols), GridFit::FitBoth)
                } else if !grid_changes {
                    let _ = apply_panel_pty_resize(
                        self.panel,
                        action,
                        pty_viewport.cell_width,
                        pty_viewport.cell_height,
                        immediate,
                        PanelPtyResizeOrigin::Viewport,
                    );
                    (target, target_fit)
                } else if !resize_within_frame_budget(ctx, || {
                    let _ = apply_panel_pty_resize(
                        self.panel,
                        action,
                        pty_viewport.cell_width,
                        pty_viewport.cell_height,
                        immediate,
                        PanelPtyResizeOrigin::Viewport,
                    );
                    self.panel
                        .terminal()
                        .is_none_or(|terminal| !terminal.lower_grid_waits())
                }) && let Some((rows, cols)) = current
                {
                    if let Some(state) = self.scroll_state.as_deref_mut() {
                        state.note_grid_size_waits();
                    }
                    (TerminalGridSize::new(rows, cols), GridFit::FitBoth)
                } else {
                    (target, target_fit)
                }
            }
        };
        (base, grid, fit)
    }

    fn apply_post_input_follow(&mut self, ctx: &Context, viewport: &mut GridViewport, wrote_pty_input: bool) {
        let Some(scroll_state) = self.scroll_state.as_deref_mut() else {
            return;
        };
        let external_arm = scroll_state.take_external_arm();
        let armed_now = wrote_pty_input || external_arm;
        let active_h = viewport.max_col0 > 0 || scroll_state.had_overflow();
        let active_v = viewport.max_row0 > 0 || scroll_state.had_v_overflow();
        if !active_h && !active_v {
            return;
        }
        let generation = self
            .panel
            .terminal()
            .map_or(0, horizon_core::Terminal::content_generation);
        let needs_h = scroll_state.needs_cursor_sample(viewport.max_col0, armed_now, generation);
        let needs_v =
            scroll_state.needs_vertical_cursor_sample(viewport.visible.rows, viewport.max_row0, armed_now, generation);
        let (mut display_offset, cursor_row, cursor_col) = if needs_h || needs_v {
            self.panel.terminal().map_or((0, 0, 0), |terminal| {
                terminal.with_renderable_content(|content| {
                    (
                        content.display_offset,
                        u16::try_from(content.cursor.point.line.0.max(0)).unwrap_or(0),
                        u16::try_from(content.cursor.point.column.0).unwrap_or(u16::MAX),
                    )
                })
            })
        } else {
            (0, 0, 0)
        };
        if armed_now
            && viewport.max_row0 > 0
            && display_offset > 0
            && let Some(terminal) = self.panel.terminal_mut()
        {
            reset_scrollback_for_input(terminal);
            display_offset = 0;
        }
        if active_h {
            let request_repaint = scroll_state.apply_horizontal_follow(
                viewport.visible.cols,
                viewport.max_col0,
                cursor_col,
                armed_now,
                generation,
            );
            *viewport = viewport.with_col0(scroll_state.col0());
            if request_repaint {
                ctx.request_repaint();
            }
        }
        if active_v {
            scroll_state.apply_vertical_follow(
                viewport.visible.rows,
                viewport.max_row0,
                cursor_row,
                display_offset,
                armed_now,
                generation,
            );
            *viewport = viewport.with_row0(scroll_state.row0());
        }
    }

    fn compute_grid_viewport(
        &mut self,
        ctx: &Context,
        body: Vec2,
        base: CellMetrics,
        grid: TerminalGridSize,
        fit: GridFit,
        offsets: GridOffsets,
    ) -> GridViewport {
        let input = GridViewportInput {
            body,
            base,
            grid,
            fit,
            offsets,
        };
        if let Some(scroll_state) = self.scroll_state.as_deref_mut() {
            grid_viewport(&input, |font_size| {
                scroll_state.measure_cell_cached(ctx, font_size, |size| measure_cell(ctx, size))
            })
        } else {
            grid_viewport(&input, |font_size| measure_cell(ctx, font_size))
        }
    }

    fn resolve_viewport_and_layout(
        &mut self,
        ctx: &Context,
        available: Vec2,
    ) -> (GridViewport, layout::TerminalLayout) {
        if let Some(state) = self.scroll_state.as_deref_mut() {
            state.note_grid_draw();
        }
        let (base, grid, fit) = self.sync_pty_grid(ctx, available, true);
        let offsets = self
            .scroll_state
            .as_deref()
            .map_or_else(GridOffsets::default, TerminalScrollState::offsets);
        let initial_viewport = self.compute_grid_viewport(ctx, mirror_body_size(available), base, grid, fit, offsets);
        let show_horizontal_bar = initial_viewport.max_col0 > 0;
        let layout = terminal_layout_with_horizontal_bar(
            available,
            initial_viewport.cell,
            self.scrollbar_bottom_clearance,
            show_horizontal_bar,
        );
        if show_horizontal_bar {
            let viewport = self.compute_grid_viewport(ctx, layout.body.size(), base, grid, fit, offsets);
            (viewport, layout)
        } else {
            (initial_viewport, layout)
        }
    }
}

fn measure_cell(ctx: &Context, font_size: f32) -> Vec2 {
    let font_id = FontId::monospace(font_size);
    let advance = ctx.fonts_mut(|fonts| fonts.glyph_width(&font_id, 'M'));
    Vec2::new(advance, font_size * LINE_HEIGHT_FACTOR)
}

fn grid_metrics(ctx: &Context) -> CellMetrics {
    let cell = measure_cell(ctx, FONT_SIZE);
    CellMetrics {
        font_size: FONT_SIZE,
        char_width: cell.x,
        line_height: cell.y,
    }
}

fn grid_metrics_for_font_size(ctx: &Context, font_size: f32) -> CellMetrics {
    if (font_size - FONT_SIZE).abs() <= f32::EPSILON {
        return grid_metrics(ctx);
    }
    let cell = measure_cell(ctx, font_size);
    CellMetrics {
        font_size,
        char_width: cell.x,
        line_height: cell.y,
    }
}

/// The base cell size used as a fallback when a panel has not stored a
/// rendered [`GridViewport`] yet.
pub(crate) fn wheel_cell_size(ctx: &Context) -> Vec2 {
    let base = grid_metrics(ctx);
    Vec2::new(base.char_width, base.line_height)
}

/// Shared cell-size lookup for wheel-to-step conversion: prefers the panel's
/// stored rendered viewport cell (matching the terminal widget for scaled and
/// mirrored panels), falling back to `base_cell_size`.
pub(crate) fn wheel_cell_size_for_state(base_cell_size: Vec2, scroll_state: Option<&TerminalScrollState>) -> Vec2 {
    scroll_state
        .and_then(TerminalScrollState::last_viewport_cell)
        .unwrap_or(base_cell_size)
}

pub(crate) fn viewport_for_available_space(ctx: &Context, available: Vec2) -> layout::TerminalViewportSize {
    let base = grid_metrics(ctx);
    terminal_viewport_size(available, base.char_width, base.line_height)
}

pub(crate) fn viewport_for_available_space_with_zoom(
    ctx: &Context,
    available: Vec2,
    zoom: Option<f32>,
) -> layout::TerminalViewportSize {
    let font_size = zoom.map_or(FONT_SIZE, zoom_boost::boosted_font_size);
    let base = grid_metrics_for_font_size(ctx, font_size);
    terminal_viewport_size(available, base.char_width, base.line_height)
}

/// A headless home can size a PTY before egui has initialized a font atlas.
pub(crate) fn initial_viewport_for_available_space(available: Vec2) -> layout::TerminalViewportSize {
    terminal_viewport_size(available, TERMINAL_CELL_WIDTH, FONT_SIZE * LINE_HEIGHT_FACTOR)
}

/// The scrollbar's hit rectangle, in the terminal's own coordinate space, for a
/// terminal that leaves `scrollbar_bottom_clearance` free at its bottom.
#[cfg(test)]
pub(crate) fn scrollbar_hit_rect(available: Vec2, scrollbar_bottom_clearance: f32) -> egui::Rect {
    let cell = Vec2::new(TERMINAL_CELL_WIDTH, FONT_SIZE * LINE_HEIGHT_FACTOR);
    let layout = terminal_layout_with_horizontal_bar(available, cell, scrollbar_bottom_clearance, false);
    layout.scrollbar.expand2(Vec2::splat(layout::SCROLLBAR_HIT_PADDING))
}

/// The horizontal scrollbar's hit rectangle, in the terminal's own coordinate
/// space, when horizontal overflow is active.
#[cfg(test)]
pub(crate) fn horizontal_scrollbar_hit_rect(available: Vec2, scrollbar_bottom_clearance: f32) -> Option<egui::Rect> {
    let cell = Vec2::new(TERMINAL_CELL_WIDTH * 0.5, FONT_SIZE * 0.5 * LINE_HEIGHT_FACTOR);
    let layout = terminal_layout_with_horizontal_bar(available, cell, scrollbar_bottom_clearance, true);
    layout
        .horizontal_scrollbar
        .map(|rect| rect.expand2(Vec2::splat(layout::SCROLLBAR_HIT_PADDING)))
}

// The regression fixtures use a Unix shell and PTY.
#[cfg(all(test, unix))]
mod cache_tests;
#[cfg(all(test, unix))]
mod scaled_view_tests;
#[cfg(all(test, unix))]
mod short_panel_tests;
