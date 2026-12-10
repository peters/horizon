mod clipboard_paste;
mod ime;
mod input;
mod layout;
mod open_target;
mod pty_size;
mod render;
mod resize_budget;
mod scrollbar;

use std::time::{Duration, Instant};

use alacritty_terminal::index::{Column, Line, Point};
use egui::{Context, FontId, Vec2};
use horizon_core::{Panel, TerminalGridSize};

use self::ime::{clear_terminal_ime_state, publish_terminal_ime_output};
pub(crate) use self::input::SSH_RECONNECT_SHORTCUT;
pub(crate) use self::input::TerminalSelectionDragState;
#[cfg(test)]
pub(crate) use self::input::set_test_stop_guard_now;
pub(crate) use self::input::stop_guard_now;
use self::input::{
    PointerSupport, handle_terminal_keyboard_input, handle_terminal_pointer_input, terminal_may_claim_tab,
};
pub(crate) use self::layout::terminal_viewport_size;
use self::layout::{
    GridMetrics, mirror_body_size, quantize_mirror_font_size, scaled_grid_metrics, terminal_interaction,
    terminal_layout,
};
#[cfg(test)]
pub(crate) use self::open_target::put_home_file_click_for_test;
pub(crate) use self::open_target::{is_file_url, open_terminal_target, take_home_file_click};
#[cfg(test)]
pub(crate) use self::pty_size::pty_resize_audit;
pub(crate) use self::pty_size::{
    ConversationPtyPolicy, PanelPtyGridAction, PanelPtyResizeOrigin, apply_panel_pty_resize,
    apply_start_request_pty_size, resolve_panel_pty_grid,
};
pub(crate) use self::render::TerminalGridCache;
use self::render::{render_cursor, render_grid, render_predictions};
use self::resize_budget::resize_within_frame_budget;
use self::scrollbar::render_scrollbar;
use super::primary_selection::PrimarySelection;

const FONT_SIZE: f32 = 13.0;
const LINE_HEIGHT_FACTOR: f32 = 1.3;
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
    pub composer_has_panel_focus: bool,
    pub interactive: bool,
    pub preserve_copy_for_selection: bool,
}

pub struct TerminalView<'a> {
    panel: &'a mut Panel,
    grid_cache: Option<&'a mut TerminalGridCache>,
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
            scrollbar_bottom_clearance,
            resize_locked: false,
            predictive_echo: None,
            pointer_blocked: false,
            conversation_pty_policy: ConversationPtyPolicy::default(),
        }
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
        let (metrics, visible_rows, visible_cols) = self.resolve_viewport(ui.ctx(), available);
        let layout = terminal_layout(
            available,
            metrics.char_width,
            metrics.line_height,
            self.scrollbar_bottom_clearance,
        );

        let pointer_interactive = interactive && !self.pointer_blocked;
        let interaction = terminal_interaction(ui, layout, self.panel.id.0, pointer_interactive);
        if interactive && terminal_may_claim_tab(ui, &interaction, is_active_panel) {
            interaction.body.request_focus();
        }
        if pointer_interactive {
            handle_terminal_pointer_input(
                ui,
                self.panel,
                &interaction,
                PointerSupport {
                    metrics: &metrics,
                    visible_rows,
                    visible_cols,
                    primary_selection: keyboard.primary_selection,
                    selection_drag,
                    input_blocked: keyboard.input_blocked,
                    input_blocked_triggered: keyboard.input_blocked_triggered,
                },
            );
        }
        if !is_active_panel && interaction.body.has_focus() && !interaction.body.clicked() {
            interaction.body.surrender_focus();
        }
        let window_focused = ui.input(|input| input.viewport().focused.unwrap_or(true));
        let other_widget_has_focus = ui
            .memory(egui::Memory::focused)
            .is_some_and(|focused| focused != interaction.body.id);
        let has_terminal_focus =
            window_focused && (interaction.body.has_focus() || (is_active_panel && !other_widget_has_focus));
        self.panel.set_focused(has_terminal_focus);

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
            publish_terminal_ime_output(ui, self.panel, &interaction, &metrics);
        } else {
            clear_terminal_ime_state(ui, interaction.body.id);
        }

        let had_recent_output = self.panel.had_recent_output();
        let drag_active = interaction.body.dragged() || interaction.scrollbar.dragged();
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

        if interactive && has_terminal_focus {
            let reconnect_requested =
                handle_terminal_keyboard_input(ui, interaction.body.id, self.panel, &mut keyboard);
            *keyboard.reconnect_requested |= reconnect_requested;
        }

        if ui.is_rect_visible(interaction.layout.outer)
            && let Some(terminal) = self.panel.terminal_mut()
        {
            let history_size = terminal.history_size();
            let scrollbar_highlighted = interaction.scrollbar.hovered() || interaction.scrollbar.dragged();
            let mut grid_cache = self.grid_cache.take();
            terminal.with_renderable_content(|content| {
                let mirror_revision = terminal.mirror_revision();
                let mut cursor = content.cursor;
                let display_offset = content.display_offset;
                // Pointer reporting does not change grid pixels. Output and selection
                // refresh the grid; cursor and scrollbar feedback are painted separately.
                let allow_grid_cache = !had_recent_output && content.selection.is_none() && !drag_active;
                render_grid(
                    ui,
                    interaction.layout.body,
                    content,
                    &metrics,
                    mirror_revision,
                    grid_cache.as_deref_mut(),
                    allow_grid_cache,
                );
                if predictive_echo.is_some() {
                    terminal.with_mirror_visible_predictions(|predictions| {
                        if let Some((pred_row, pred_col)) = render_predictions(
                            ui,
                            interaction.layout.body,
                            predictions,
                            display_offset,
                            usize::from(visible_rows),
                            usize::from(visible_cols),
                            &metrics,
                        ) && let Ok(line) = i32::try_from(pred_row)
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
                    &metrics,
                    has_terminal_focus,
                );
                render_scrollbar(
                    ui,
                    interaction.layout.scrollbar,
                    display_offset,
                    usize::from(visible_rows),
                    history_size,
                    scrollbar_highlighted,
                );
            });
            self.grid_cache = grid_cache;
            if let Some(frame) = predictive_echo
                && let Some(delay) = terminal.mirror_prediction_repaint_after(frame.now, frame.max_age)
            {
                ui.ctx().request_repaint_after(delay);
            }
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
        let _ = self.resolve_viewport(ui.ctx(), available);

        let kbd_id = ui.make_persistent_id(("terminal", self.panel.id.0));
        let kbd_rect = egui::Rect::from_min_size(ui.min_rect().min, egui::Vec2::ZERO);
        let kbd_response = ui.interact(kbd_rect, kbd_id, egui::Sense::focusable_noninteractive());
        if !sync.is_active_panel && kbd_response.has_focus() {
            kbd_response.surrender_focus();
        }
        let window_focused = ui.input(|input| input.viewport().focused.unwrap_or(true));
        let other_widget_has_focus = ui
            .memory(egui::Memory::focused)
            .is_some_and(|focused| focused != kbd_id);
        let has_terminal_focus =
            window_focused && (kbd_response.has_focus() || (sync.is_active_panel && !other_widget_has_focus));
        // Report focus to the PTY once per frame from the combined panel focus state:
        // while the conversation composer of this focused panel holds focus, the person
        // is typing to this agent, so the agent stays focused without toggling focus-out
        // and focus-in on every frame.
        let panel_has_focus = window_focused && (has_terminal_focus || sync.composer_has_panel_focus);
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
                let reconnect_requested = handle_terminal_keyboard_input(ui, kbd_id, self.panel, &mut filtered_kbd);
                *filtered_kbd.reconnect_requested |= reconnect_requested;
            } else {
                let reconnect_requested = handle_terminal_keyboard_input(ui, kbd_id, self.panel, &mut keyboard);
                *keyboard.reconnect_requested |= reconnect_requested;
            }
        }
    }

    fn resolve_viewport(&mut self, ctx: &Context, available: Vec2) -> (GridMetrics, u16, u16) {
        let metrics = grid_metrics(ctx);
        let viewport = terminal_viewport_size(available, metrics.char_width, metrics.line_height);
        let action = resolve_panel_pty_grid(
            self.panel,
            TerminalGridSize::new(viewport.rows, viewport.cols),
            self.conversation_pty_policy,
            self.resize_locked,
        );
        let target = match action {
            PanelPtyGridAction::Mirrored(size) | PanelPtyGridAction::RemoteFitLease(size) => {
                let scaled = mirror_grid_metrics_from_base(ctx, &metrics, available, size.rows, size.cols);
                return (scaled, size.rows, size.cols);
            }
            PanelPtyGridAction::Local(target) => target,
        };

        let current = self.panel.terminal().map(|t| (t.rows(), t.cols()));
        let grid_changes = current.is_some_and(|grid| grid != (target.rows, target.cols));
        if !grid_changes {
            let _ = apply_panel_pty_resize(
                self.panel,
                action,
                viewport.cell_width,
                viewport.cell_height,
                false,
                PanelPtyResizeOrigin::Viewport,
            );
        } else if !resize_within_frame_budget(ctx, || {
            let _ = apply_panel_pty_resize(
                self.panel,
                action,
                viewport.cell_width,
                viewport.cell_height,
                false,
                PanelPtyResizeOrigin::Viewport,
            );
        }) && let Some((rows, cols)) = current
        {
            return (
                mirror_grid_metrics_from_base(ctx, &metrics, available, rows, cols),
                rows,
                cols,
            );
        }
        (metrics, target.rows, target.cols)
    }
}

fn grid_metrics(ctx: &Context) -> GridMetrics {
    let font_id = FontId::monospace(FONT_SIZE);
    let char_width = ctx.fonts_mut(|fonts| fonts.glyph_width(&font_id, 'M'));
    let line_height = FONT_SIZE * LINE_HEIGHT_FACTOR;

    GridMetrics {
        char_width,
        line_height,
        font_id,
    }
}

fn mirror_grid_metrics_from_base(
    ctx: &Context,
    base: &GridMetrics,
    available: Vec2,
    rows: u16,
    cols: u16,
) -> GridMetrics {
    let body_size = mirror_body_size(available);
    let mut metrics = scaled_grid_metrics(base, body_size, rows, cols);
    if metrics.font_id.size < base.font_id.size {
        let max_char_width = body_size.x / f32::from(cols.max(2));
        let max_line_height = body_size.y / f32::from(rows.max(1));
        let mut font_id = metrics.font_id.clone();
        let mut measured_width = ctx.fonts_mut(|fonts| fonts.glyph_width(&font_id, 'M'));
        if measured_width > max_char_width && measured_width > f32::EPSILON {
            let adjusted = quantize_mirror_font_size(font_id.size * (max_char_width / measured_width));
            font_id = FontId::monospace(adjusted);
            measured_width = ctx.fonts_mut(|fonts| fonts.glyph_width(&font_id, 'M'));
        }
        metrics.char_width = measured_width.min(max_char_width).max(f32::EPSILON);
        metrics.line_height = (font_id.size * LINE_HEIGHT_FACTOR)
            .min(max_line_height)
            .max(f32::EPSILON);
        metrics.font_id = font_id;
    }
    metrics
}

/// The cell size the terminal widget converts wheel deltas into lines with.
pub(crate) fn wheel_cell_size(ctx: &Context) -> Vec2 {
    let metrics = grid_metrics(ctx);
    Vec2::new(metrics.char_width, metrics.line_height)
}

pub(crate) fn viewport_for_available_space(ctx: &Context, available: Vec2) -> layout::TerminalViewportSize {
    let metrics = grid_metrics(ctx);
    terminal_viewport_size(available, metrics.char_width, metrics.line_height)
}

/// A headless home can size a PTY before egui has initialized a font atlas.
pub(crate) fn initial_viewport_for_available_space(available: Vec2) -> layout::TerminalViewportSize {
    terminal_viewport_size(available, TERMINAL_CELL_WIDTH, FONT_SIZE * LINE_HEIGHT_FACTOR)
}

/// The scrollbar's hit rectangle, in the terminal's own coordinate space, for a
/// terminal that leaves `scrollbar_bottom_clearance` free at its bottom.
#[cfg(test)]
pub(crate) fn scrollbar_hit_rect(available: Vec2, scrollbar_bottom_clearance: f32) -> egui::Rect {
    let metrics = GridMetrics {
        char_width: FONT_SIZE * 0.6,
        line_height: FONT_SIZE * LINE_HEIGHT_FACTOR,
        font_id: FontId::monospace(FONT_SIZE),
    };
    let layout = terminal_layout(
        available,
        metrics.char_width,
        metrics.line_height,
        scrollbar_bottom_clearance,
    );
    layout.scrollbar.expand2(Vec2::splat(layout::SCROLLBAR_HIT_PADDING))
}

// The regression fixture uses a Unix shell and PTY.
#[cfg(all(test, unix))]
mod cache_tests;
