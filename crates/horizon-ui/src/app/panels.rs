use egui::{Align, Color32, Context, Id, Layout, Order, Pos2, Rect, Sense, UiBuilder, Vec2};
use horizon_core::{
    AgentSessionBinding, AgentStatus, AppShortcuts, Panel, PanelId, PanelKind, ShortcutBinding, SshConnectionStatus,
    WorkspaceId,
};

use super::super::input::TerminalInputEvent;
use super::super::primary_selection::PrimarySelection;
use super::super::terminal_widget::{
    TerminalGridCache, TerminalKeyboardContext, TerminalSelectionDragState, TerminalView,
};
use super::super::theme;
pub(super) use super::panel_chrome::{
    PanelChrome, paint_panel_chrome, panel_kind_icon, panel_title_content_rect, show_inline_rename_editor,
};
use super::shortcut_inventory::{global_shortcut_bindings, ssh_reconnect_shortcut_conflicts};
use super::view::canvas_scene_transform;
use super::{HorizonApp, PANEL_PADDING, PANEL_TITLEBAR_HEIGHT, RenameEditAction};

mod brief_chrome;
pub(super) use brief_chrome::PanelBriefGalleyCache;
#[cfg(test)]
pub(in crate::app) use brief_chrome::PromptDispatchTarget;
mod resize;

mod interaction;
mod mirror_geometry;
pub(super) use interaction::ArrangedPanelDrag;
mod session_deletion;
pub(super) use session_deletion::SavedSessionDeletionState;
mod session_rebind;
#[cfg(test)]
use session_rebind::SessionRebindRenderOutcome;
use session_rebind::open_session_picker;
#[cfg(test)]
use session_rebind::render_session_rebind_options;
pub(super) use session_rebind::{session_picker_panel, session_picker_panels};

#[derive(Clone, Copy)]
pub(in crate::app) struct PanelScreenGeometry {
    pub(in crate::app) screen_rect: Rect,
    pub(in crate::app) terminal_body_screen_rect: Option<Rect>,
    /// Body where a panel can own zoom input. Fixed browsers forward modifier
    /// wheels to the page; their native pinches stay with the canvas.
    pub(in crate::app) zoom_body: Option<Rect>,
}

/// The salt of the egui layer a panel is painted in.
pub(in crate::app) fn panel_layer_salt(panel_id: PanelId) -> Id {
    Id::unique(("panel", panel_id.0))
}

struct PanelSnapshot {
    screen_rect: Rect,
    terminal_body_screen_rect: Option<Rect>,
    canvas_position: Pos2,
    canvas_size: Vec2,
    current_workspace_id: WorkspaceId,
    kind: PanelKind,
    agent_status: AgentStatus,
    history_size: usize,
    scrollback_limit: usize,
    workspace_accent: Option<Color32>,
    is_focused: bool,
    is_renaming: bool,
    ssh_status: Option<SshConnectionStatus>,
    ssh_status_attempt: Option<u32>,
    insets: PanelBodyInsets,
    is_local_waiting: bool,
}

#[derive(Default)]
struct PanelDragOutcome {
    started: bool,
    delta: Vec2,
    stopped: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum PanelFocusRequest {
    #[default]
    None,
    Focus,
}

#[derive(Default)]
struct PanelUiOutcome {
    focus: PanelFocusRequest,
    drag: PanelDragOutcome,
    resize_delta: Vec2,
    commit_terminal_resize: bool,
    workspace_assignment: Option<WorkspaceId>,
    duplicate_browser: bool,
    session_rebind_and_restart: Option<AgentSessionBinding>,
    command: Option<PanelCommand>,
    rename_action: RenameEditAction,
}

impl PanelUiOutcome {
    fn request_focus(&mut self) {
        if self.focus == PanelFocusRequest::None {
            self.focus = PanelFocusRequest::Focus;
        }
    }
}

#[derive(Clone, Copy)]
enum PanelCommand {
    Close,
    CloseOnHome,
    ToggleSyncFit,
    CreateWorkspace,
    StartRename,
}

/// Vertical chrome insets that shrink a panel's inner body below the titlebar
/// and above the bottom edge.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(in crate::app) struct PanelBodyInsets {
    pub(in crate::app) goal_height: f32,
    pub(in crate::app) prompt_bar_height: f32,
}

impl PanelBodyInsets {
    #[cfg(test)]
    pub(in crate::app) const ZERO: Self = Self {
        goal_height: 0.0,
        prompt_bar_height: 0.0,
    };

    pub(in crate::app) const fn new(goal_height: f32, prompt_bar_height: f32) -> Self {
        Self {
            goal_height,
            prompt_bar_height,
        }
    }
}

struct PanelContentLayout {
    goal_bar: Option<Rect>,
    body: Rect,
    prompt_bar: Option<Rect>,
}

fn panel_content_layout(content_rect: Rect, insets: PanelBodyInsets) -> PanelContentLayout {
    let goal_bar = (insets.goal_height > 0.0).then(|| {
        Rect::from_min_max(
            content_rect.min,
            Pos2::new(
                content_rect.max.x,
                (content_rect.min.y + insets.goal_height).min(content_rect.max.y),
            ),
        )
    });
    let prompt_bar = (insets.prompt_bar_height > 0.0).then(|| {
        let top = (content_rect.max.y - insets.prompt_bar_height).max(content_rect.min.y + insets.goal_height);
        Rect::from_min_max(Pos2::new(content_rect.min.x, top), content_rect.max)
    });
    let body_top = content_rect.min.y + insets.goal_height + PANEL_PADDING;
    let body_bottom = (content_rect.max.y - insets.prompt_bar_height - PANEL_PADDING).max(body_top);
    let body = Rect::from_min_max(
        Pos2::new(content_rect.min.x + PANEL_PADDING, body_top),
        Pos2::new(content_rect.max.x - PANEL_PADDING, body_bottom),
    );
    PanelContentLayout {
        goal_bar,
        body,
        prompt_bar,
    }
}

pub(in crate::app) fn panel_body_size_for_panel_size(panel_size: Vec2, insets: PanelBodyInsets) -> Vec2 {
    PanelFrame::with_insets(Rect::from_min_size(Pos2::ZERO, panel_size), insets)
        .body
        .size()
}

struct PanelFrame {
    panel: Rect,
    titlebar: Rect,
    goal_bar: Option<Rect>,
    body: Rect,
    prompt_bar: Option<Rect>,
    close: Rect,
}

impl PanelFrame {
    pub(super) fn with_insets(panel_rect: Rect, insets: PanelBodyInsets) -> Self {
        let titlebar = Rect::from_min_max(
            panel_rect.min,
            Pos2::new(panel_rect.max.x, panel_rect.min.y + PANEL_TITLEBAR_HEIGHT),
        );
        let content_rect = Rect::from_min_max(Pos2::new(panel_rect.min.x, titlebar.max.y), panel_rect.max);
        let layout = panel_content_layout(content_rect, insets);
        let close = Rect::from_center_size(
            Pos2::new(panel_rect.max.x - 18.0, panel_rect.min.y + PANEL_TITLEBAR_HEIGHT * 0.5),
            Vec2::splat(16.0),
        );

        Self {
            panel: panel_rect,
            titlebar,
            goal_bar: layout.goal_bar,
            body: layout.body,
            prompt_bar: layout.prompt_bar,
            close,
        }
    }
}

pub(super) struct PanelRenderScope {
    /// Detached viewports dispatch only the fit/minimap toolbar shortcuts.
    pub(super) detached: bool,
    pub(super) host_dialog_open: bool,
    /// The viewport's event slice carries a pointer-button press this frame.
    pub(super) frame_has_pointer_button: bool,
}

struct PanelBodyContext<'a> {
    keyboard_events: &'a [TerminalInputEvent],
    browser_events: &'a [egui::Event],
    local_ssh_reconnect_enabled: bool,
    primary_selection: &'a PrimarySelection,
    clipboard_images: &'a crate::clipboard_image::ClipboardImages,
    reconnect_requested: &'a mut bool,
    terminal_selection_drag: &'a mut TerminalSelectionDragState,
    terminal_grid_cache: Option<&'a mut TerminalGridCache>,
    browser_ui_state: Option<&'a mut crate::browser_widget::BrowserUiState>,
    device_ui_state: Option<&'a mut crate::device_widget::DeviceUiState>,
    browser_shortcuts: Option<&'a AppShortcuts>,
    browser_shortcut_bindings: &'a [ShortcutBinding],
    browser_frame_has_pointer_button: bool,
    browser_fullscreen_active: bool,
    browser_routes: &'a horizon_core::browser::route::BrowserRoutes,
    /// Canvas points at the bottom of the body that the terminal scrollbar
    /// leaves to a corner resize grip; zero when the panel has no grip.
    terminal_scrollbar_bottom_clearance: f32,
    terminal_resize_locked: bool,
    input_blocked: bool,
    input_blocked_triggered: &'a mut bool,
}

fn show_sync_placeholder_body(ui: &mut egui::Ui, panel_name: &str, placeholder: &horizon_core::SyncPlaceholderState) {
    let rect = ui.max_rect();
    ui.painter()
        .rect_filled(rect, egui::CornerRadius::same(4), theme::PANEL_BG());
    ui.centered_and_justified(|ui| {
        ui.vertical_centered(|ui| {
            ui.add_space((rect.height() * 0.28).max(8.0));
            ui.label(egui::RichText::new(panel_name).size(14.0).strong().color(theme::FG()));
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(placeholder.kind_label.as_str())
                    .size(11.5)
                    .color(theme::FG_SOFT()),
            );
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(placeholder.message.as_str())
                    .size(11.5)
                    .color(theme::FG_DIM()),
            );
        });
    });
}

fn show_panel_body_contents(
    ui: &mut egui::Ui,
    panel: &mut Panel,
    is_focused: bool,
    interactive: bool,
    body_context: PanelBodyContext<'_>,
) -> bool {
    if let Some(placeholder) = panel.sync_placeholder() {
        show_sync_placeholder_body(ui, &panel.title, placeholder);
        return false;
    }
    match panel.kind {
        PanelKind::Device if panel.device().is_some() => {
            if let (Some(state), Some(device)) = (body_context.device_ui_state, panel.device()) {
                state.show(ui, device, interactive);
            }
            false
        }
        PanelKind::Browser => {
            let (Some(state), Some(shortcuts)) = (body_context.browser_ui_state, body_context.browser_shortcuts) else {
                ui.centered_and_justified(|ui| ui.label("Browser state unavailable"));
                return false;
            };
            crate::browser_widget::BrowserView::new(
                panel,
                state,
                shortcuts,
                body_context.browser_fullscreen_active,
                body_context.browser_shortcut_bindings,
                body_context.browser_frame_has_pointer_button,
                body_context.browser_routes,
            )
            .show(ui, body_context.browser_events, is_focused, interactive)
        }
        _ => TerminalView::new(
            panel,
            body_context.terminal_grid_cache,
            body_context.terminal_scrollbar_bottom_clearance,
        )
        .with_resize_locked(body_context.terminal_resize_locked)
        .show(
            ui,
            is_focused,
            interactive,
            body_context.terminal_selection_drag,
            TerminalKeyboardContext {
                keyboard_events: body_context.keyboard_events,
                primary_selection: body_context.primary_selection,
                clipboard_images: body_context.clipboard_images,
                local_ssh_reconnect_enabled: body_context.local_ssh_reconnect_enabled,
                reconnect_requested: body_context.reconnect_requested,
                input_blocked: body_context.input_blocked,
                input_blocked_triggered: body_context.input_blocked_triggered,
            },
        ),
    }
}

fn clip_screen_rect_to_canvas(raw_rect: Rect, canvas_rect: Rect) -> Option<Rect> {
    let clipped = raw_rect.intersect(canvas_rect);
    (clipped.is_positive()
        && clipped.min.x.is_finite()
        && clipped.min.y.is_finite()
        && clipped.max.x.is_finite()
        && clipped.max.y.is_finite())
    .then_some(clipped)
}

trait CanvasClippedArea {
    fn clip_to_canvas(self, canvas_layer_clip: Rect) -> Self;
}

impl CanvasClippedArea for egui::Area {
    fn clip_to_canvas(self, canvas_layer_clip: Rect) -> Self {
        // Keep the explicit clip for hit-testing without forcing the panel's
        // freely positioned canvas coordinates inside that rectangle.
        self.constrain_to(canvas_layer_clip).constrain(false)
    }
}

impl HorizonApp {
    pub(in crate::app) fn panel_body_insets(&self, panel: &Panel) -> PanelBodyInsets {
        PanelBodyInsets::new(self.panel_goal_height(panel), self.panel_prompt_bar_height(panel.id))
    }

    pub(in crate::app) fn panel_body_insets_for_id(&self, panel_id: PanelId) -> PanelBodyInsets {
        let goal_height = self
            .board
            .panel(panel_id)
            .map_or(0.0, |panel| self.panel_goal_height(panel));
        PanelBodyInsets::new(goal_height, self.panel_prompt_bar_height(panel_id))
    }

    fn local_ssh_reconnect_shortcut_enabled(&self) -> bool {
        !ssh_reconnect_shortcut_conflicts(&self.shortcuts)
    }

    pub(in crate::app) fn visible_panel_geometry_for_canvas_view(
        &self,
        canvas_rect: Rect,
        visible_workspace: Option<WorkspaceId>,
    ) -> Vec<(PanelId, PanelScreenGeometry)> {
        self.board
            .panels
            .iter()
            .filter(|panel| panel.visible)
            .filter(|panel| match visible_workspace {
                Some(workspace_id) => panel.workspace_id == workspace_id,
                None => {
                    !self.workspace_is_detached(panel.workspace_id)
                        && self.is_workspace_visible_in_board_mode(panel.workspace_id)
                }
            })
            .filter_map(|panel| {
                self.panel_screen_geometry(panel, canvas_rect)
                    .map(|geometry| (panel.id, geometry))
            })
            .collect()
    }

    pub(super) fn panel_screen_geometry(&self, panel: &Panel, canvas_rect: Rect) -> Option<PanelScreenGeometry> {
        let canvas_position = self.arranged_panel_position(
            panel.id,
            panel.workspace_id,
            Pos2::new(panel.layout.position[0], panel.layout.position[1]),
        );
        let canvas_size = Vec2::new(panel.layout.size[0], panel.layout.size[1]);
        let screen_rect = clip_screen_rect_to_canvas(
            Rect::from_min_size(
                self.canvas_to_screen(canvas_rect, canvas_position),
                self.canvas_size_to_screen(canvas_size),
            ),
            canvas_rect,
        )?;
        let body_screen_rect = || {
            let panel_rect = Rect::from_min_size(canvas_position, canvas_size);
            let body_rect = PanelFrame::with_insets(panel_rect, self.panel_body_insets(panel)).body;
            clip_screen_rect_to_canvas(
                Rect::from_min_size(
                    self.canvas_to_screen(canvas_rect, body_rect.min),
                    self.canvas_size_to_screen(body_rect.size()),
                ),
                canvas_rect,
            )
        };
        let terminal_body_screen_rect = panel.terminal().is_some().then(body_screen_rect).flatten();
        // Content, not kind: a device panel that failed to spawn shows a
        // terminal transcript and zooms nothing.
        let zoom_body = (panel.browser().is_some() || panel.device().is_some())
            .then(body_screen_rect)
            .flatten();

        Some(PanelScreenGeometry {
            screen_rect,
            terminal_body_screen_rect,
            zoom_body,
        })
    }

    #[profiling::function]
    pub(super) fn render_fullscreen_panel(&mut self, ui: &mut egui::Ui, view_changed: bool) {
        let Some(panel_id) = self.fullscreen_panel else {
            return;
        };
        if !self.board.panel(panel_id).is_some_and(|panel| panel.visible)
            || !self.is_panel_visible_in_board_mode(panel_id)
        {
            self.fullscreen_panel = None;
            return;
        }
        let raw_events = ui.ctx().input(|input| input.events.clone());
        self.terminal_keyboard_events = self.terminal_events_for_viewport(ui.ctx(), &raw_events);
        let local_ssh_reconnect_enabled = self.local_ssh_reconnect_shortcut_enabled();
        let browser_shortcuts = self
            .board
            .panel(panel_id)
            .is_some_and(|panel| panel.kind == PanelKind::Browser)
            .then(|| self.shortcuts.clone());
        let browser_events = browser_shortcuts.as_ref().map_or_else(Vec::new, |_| {
            self.terminal_keyboard_events
                .iter()
                .map(|input| input.event.clone())
                .collect()
        });
        let frame_has_pointer_button = browser_events
            .iter()
            .any(|event| matches!(event, egui::Event::PointerButton { .. }));
        let all_shortcut_bindings = global_shortcut_bindings(&self.shortcuts);

        let insets = self.panel_body_insets_for_id(panel_id);

        egui::CentralPanel::default()
            .frame(egui::Frame::default().fill(theme::PANEL_BG()))
            .show(ui, |ui| {
                let rect = ui.available_rect_before_wrap();
                let interactive = !self.host_dialog_open() && session_picker_panel(ui.ctx()).is_none();
                let layout = panel_content_layout(rect, insets);
                if let Some(goal_rect) = layout.goal_bar {
                    self.render_panel_goal_line(ui, panel_id, goal_rect);
                }
                if let Some(prompt_rect) = layout.prompt_bar {
                    let prompt_bar = self.render_panel_prompt_bar(ui, panel_id, prompt_rect, interactive, 0.0, true);
                    if prompt_bar.consumed_keyboard {
                        self.terminal_keyboard_events.clear();
                    }
                }
                let body_rect = layout.body;

                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(body_rect)
                        .layout(Layout::top_down(Align::Min)),
                    |ui| {
                        // Board overlays remain in egui's hit map until this pass
                        // ends, but global dialogs still render above fullscreen.
                        if ui.input(|input| (input.zoom_delta() - 1.0).abs() > f32::EPSILON) {
                            let zoom_owner =
                                self.fullscreen_zoom_gesture_blocker(ui.ctx(), view_changed)
                                    .or_else(|| {
                                        crate::panel_zoom::local_pointer(ui)
                                            .filter(|pointer| ui.max_rect().contains(*pointer))
                                            .map(|_| self.panel_zoom_owner(panel_id, ui.layer_id().id))
                                    });
                            crate::panel_zoom::gesture_owner(ui.ctx(), zoom_owner);
                        }
                        let mut reconnect_requested = false;
                        let terminal_resize_locked = self.sync.has_active_home_fit_lease(panel_id);
                        let input_blocked = self.sync.is_mirror_input_blocked(panel_id);
                        let mut input_blocked_triggered = false;
                        if let Some(panel) = self.board.panel_mut(panel_id) {
                            let browser_state = if panel.kind == PanelKind::Browser {
                                Some(self.panel_render_caches.browser_ui_state.entry(panel_id).or_default())
                            } else {
                                None
                            };
                            let device_state = (panel.kind == PanelKind::Device && panel.device().is_some())
                                .then(|| self.panel_render_caches.device_ui_state.entry(panel_id).or_default());
                            show_panel_body_contents(
                                ui,
                                panel,
                                true,
                                interactive,
                                PanelBodyContext {
                                    keyboard_events: &self.terminal_keyboard_events,
                                    browser_events: &browser_events,
                                    local_ssh_reconnect_enabled,
                                    primary_selection: &self.primary_selection,
                                    clipboard_images: &self.clipboard_images,
                                    reconnect_requested: &mut reconnect_requested,
                                    terminal_selection_drag: &mut self.terminal_selection_drag,
                                    terminal_grid_cache: None,
                                    browser_ui_state: browser_state,
                                    device_ui_state: device_state,
                                    browser_shortcuts: browser_shortcuts.as_ref(),
                                    browser_shortcut_bindings: &all_shortcut_bindings,
                                    browser_frame_has_pointer_button: frame_has_pointer_button,
                                    browser_fullscreen_active: true,
                                    browser_routes: &self.template_config.browser_routes,
                                    terminal_scrollbar_bottom_clearance: 0.0,
                                    terminal_resize_locked,
                                    input_blocked,
                                    input_blocked_triggered: &mut input_blocked_triggered,
                                },
                            );
                        }
                        if input_blocked_triggered {
                            self.sync.show_view_and_approve_notice();
                        }
                        if reconnect_requested {
                            self.queue_panel_restart(panel_id);
                        }
                    },
                );
            });
    }

    #[profiling::function]
    pub(super) fn render_panels(&mut self, ctx: &Context) {
        self.capture_root_device_presentation(self.canvas_rect(ctx));
        self.panel_screen_rects.clear();
        self.terminal_body_screen_rects.clear();
        self.panel_screen_order.clear();
        let workspace_collision_ids = self.workspace_collision_scope(None);

        // Reuse workspace color vec across frames (avoids per-frame String
        // clones — names are looked up lazily in the context menu).
        self.workspace_colors.clear();
        self.workspace_colors.extend(
            self.board
                .workspaces
                .iter()
                .map(|workspace| (workspace.id, theme::workspace_accent(workspace.color_idx))),
        );

        // Reuse panel ordering vec across frames. Collect into a local first,
        // then swap into the field, because the filter borrows self immutably
        // while extend borrows panel_render_order mutably.
        let mut order = std::mem::take(&mut self.panel_render_order);
        order.clear();
        order.extend(
            self.board
                .panels
                .iter()
                .filter(|panel| {
                    panel.visible
                        && !self.workspace_is_detached(panel.workspace_id)
                        && self.is_workspace_visible_in_board_mode(panel.workspace_id)
                })
                .enumerate()
                .map(|(index, panel)| (panel.id, index)),
        );
        self.panel_render_order = order;
        let focused = self.board.focused;
        self.panel_render_order
            .sort_by_key(|(panel_id, _)| Some(*panel_id) == focused);

        let canvas_rect = self.canvas_rect(ctx);
        let has_browser = self.panel_render_order.iter().any(|(panel_id, _)| {
            self.board
                .panel(*panel_id)
                .is_some_and(|panel| panel.kind == PanelKind::Browser)
        });
        let browser_events = if has_browser {
            self.terminal_keyboard_events
                .iter()
                .map(|input| input.event.clone())
                .collect()
        } else {
            Vec::new()
        };
        let frame_has_pointer_button = browser_events
            .iter()
            .any(|event| matches!(event, egui::Event::PointerButton { .. }));
        let mut panels_to_close = Vec::new();
        let host_dialog_open = self.host_dialog_open();

        for i in 0..self.panel_render_order.len() {
            let (panel_id, _fallback_index) = self.panel_render_order[i];
            if self.render_panel(
                ctx,
                canvas_rect,
                panel_id,
                &workspace_collision_ids,
                &browser_events,
                PanelRenderScope {
                    detached: false,
                    host_dialog_open,
                    frame_has_pointer_button,
                },
            ) {
                self.panel_render_caches.brief_galleys.remove_panel(panel_id);
                panels_to_close.push(panel_id);
            }
        }

        self.panels_to_close = panels_to_close;
    }

    #[profiling::function]
    pub(super) fn render_panel(
        &mut self,
        ctx: &Context,
        canvas_rect: Rect,
        panel_id: PanelId,
        workspace_collision_ids: &[WorkspaceId],
        browser_events: &[egui::Event],
        scope: PanelRenderScope,
    ) -> bool {
        let released_arranged_preview = self.clear_inactive_arranged_panel_drag(ctx, panel_id);
        let Some(snapshot) = self.panel_snapshot(panel_id, canvas_rect) else {
            return false;
        };
        let outcome = self.show_panel_area(ctx, canvas_rect, panel_id, &snapshot, browser_events, scope);
        self.apply_panel_outcome(
            ctx,
            panel_id,
            &snapshot,
            &outcome,
            workspace_collision_ids,
            released_arranged_preview,
        )
    }

    #[profiling::function]
    fn panel_snapshot(&self, panel_id: PanelId, canvas_rect: Rect) -> Option<PanelSnapshot> {
        self.board
            .panel(panel_id)
            .filter(|panel| panel.visible)
            .and_then(|panel| {
                let geometry = self.panel_screen_geometry(panel, canvas_rect)?;
                let terminal = panel.terminal();
                let canvas_position = self.arranged_panel_position(
                    panel.id,
                    panel.workspace_id,
                    Pos2::new(panel.layout.position[0], panel.layout.position[1]),
                );
                let canvas_size = Vec2::new(panel.layout.size[0], panel.layout.size[1]);

                let workspace_accent = self
                    .workspace_colors
                    .iter()
                    .find(|(workspace_id, _)| *workspace_id == panel.workspace_id)
                    .map(|(_, color)| *color);

                let (history_size, scrollback_limit) =
                    terminal.map_or((0, 0), horizon_core::Terminal::history_meter_counts);
                let agent_status = match self.sync.mirror_attention_and_since(panel.id) {
                    Some((horizon_core::Attention::Working | horizon_core::Attention::Background, _)) => {
                        AgentStatus::Working
                    }
                    Some(_) => AgentStatus::Idle,
                    None => panel.agent_status(),
                };

                let insets = self.panel_body_insets(panel);
                let is_local_waiting = !self.sync.is_mirror_panel(panel.id)
                    && self.panel_attention_of(panel) == horizon_core::Attention::NeedsYou;

                Some(PanelSnapshot {
                    screen_rect: geometry.screen_rect,
                    terminal_body_screen_rect: geometry.terminal_body_screen_rect,
                    canvas_position,
                    canvas_size,
                    current_workspace_id: panel.workspace_id,
                    kind: panel.kind,
                    agent_status,
                    history_size,
                    scrollback_limit,
                    workspace_accent,
                    is_focused: self.board.focused == Some(panel_id),
                    is_renaming: self.renaming_panel == Some(panel_id),
                    ssh_status: panel.ssh_status(),
                    ssh_status_attempt: panel.ssh_status_attempt(),
                    insets,
                    is_local_waiting,
                })
            })
    }

    #[profiling::function]
    fn show_panel_area(
        &mut self,
        ctx: &Context,
        canvas_rect: Rect,
        panel_id: PanelId,
        snapshot: &PanelSnapshot,
        browser_events: &[egui::Event],
        scope: PanelRenderScope,
    ) -> PanelUiOutcome {
        let mut outcome = PanelUiOutcome::default();
        let interactive =
            !self.canvas_pan_input_claimed && !scope.host_dialog_open && session_picker_panel(ctx).is_none();
        let local_ssh_reconnect_enabled = self.local_ssh_reconnect_shortcut_enabled();
        let browser_shortcuts = (snapshot.kind == PanelKind::Browser).then(|| self.shortcuts.clone());
        // Browser input suppresses app shortcuts that this viewport actually
        // handles: the root window routes the full global set, detached
        // windows only the two toolbar shortcuts.
        let all_shortcut_bindings = global_shortcut_bindings(&self.shortcuts);
        let detached_shortcut_bindings = [self.shortcuts.fit_active_workspace, self.shortcuts.toggle_minimap];
        let browser_shortcut_bindings = if scope.detached {
            &detached_shortcut_bindings[..]
        } else {
            &all_shortcut_bindings[..]
        };
        // Area registers its parent response before the closure applies the
        // canvas transform and clip. Give that response the same local-layer
        // clip so an off-canvas panel cannot block fixed overlay controls.
        let canvas_layer_clip = canvas_scene_transform(canvas_rect, self.canvas_view).inverse() * canvas_rect;

        // The area must stay interactable: since egui 0.36, non-interactable
        // layers are skipped by hit-testing, which makes every widget inside
        // (titlebar drag, close, resize handles) click-through. It is not
        // interactable while the Settings pane owns the pointer, so the pane
        // receives wheel scrolls, clicks, and scrollbar drags; a drag that
        // started on the canvas and passes over the pane stays interactable
        // until release.
        let pane_owns_pointer = !scope.detached
            && self
                .settings
                .as_ref()
                .and_then(|editor| editor.panel_rect)
                .is_some_and(|pane| {
                    ctx.input(|input| {
                        let pointer_in_pane = input
                            .pointer
                            .interact_pos()
                            .or_else(|| input.pointer.hover_pos())
                            .is_some_and(|position| pane.contains(position));
                        let drag_from_canvas = (input.pointer.any_down() || input.pointer.any_released())
                            && input.pointer.press_origin().is_none_or(|origin| !pane.contains(origin));
                        pointer_in_pane && !drag_from_canvas
                    })
                });
        egui::Area::new(panel_layer_salt(panel_id))
            .fixed_pos(snapshot.canvas_position)
            .clip_to_canvas(canvas_layer_clip)
            .order(if snapshot.is_focused {
                Order::Foreground
            } else {
                Order::Middle
            })
            .interactable(!pane_owns_pointer)
            .show(ctx, |ui| {
                self.apply_canvas_layer_transform(ui, canvas_rect);
                let (panel_rect, _) = ui.allocate_exact_size(snapshot.canvas_size, Sense::hover());
                let rects = PanelFrame::with_insets(panel_rect, snapshot.insets);
                let drag_response = ui.interact(
                    rects.titlebar,
                    ui.make_persistent_id(("panel_drag", panel_id.0)),
                    if !interactive || snapshot.is_renaming {
                        Sense::hover()
                    } else {
                        Sense::click_and_drag()
                    },
                );
                let close_response = ui.interact(
                    rects.close.expand2(Vec2::splat(4.0)),
                    ui.make_persistent_id(("panel_close", panel_id.0)),
                    if interactive { Sense::click() } else { Sense::hover() },
                );
                if interactive && !snapshot.is_renaming {
                    self.show_panel_context_menu(
                        &drag_response,
                        panel_id,
                        snapshot.current_workspace_id,
                        snapshot.kind,
                        &mut outcome,
                    );
                }
                let drag_response = if !snapshot.is_renaming
                    && drag_response.hovered()
                    && let Some(tooltip) = self
                        .board
                        .panel(panel_id)
                        .and_then(|panel| self.panel_brief(panel))
                        .and_then(super::sidebar::format_brief_tooltip)
                {
                    drag_response.on_hover_text(tooltip)
                } else {
                    drag_response
                };

                // Update the grip layer before raw body events use topmost-layer routing.
                let resize_response =
                    resize::show_resize_control(ui, rects.panel, self.canvas_view.zoom, panel_id, interactive);

                // Compute display_title and the session badge from the board on
                // demand, avoiding a per-panel String clone in PanelSnapshot.
                // The Cow is borrowed when the underlying panel title is
                // sufficient, and only allocates when a formatted composite
                // title is needed.
                let panel = self.board.panel(panel_id);
                let display_title = if snapshot.is_renaming {
                    None
                } else {
                    panel.map(|p| p.display_title())
                };
                let session_id = panel.and_then(|p| p.session_id());

                let chrome = PanelChrome {
                    panel_id,
                    kind: snapshot.kind,
                    agent_status: snapshot.agent_status,
                    panel_rect: rects.panel,
                    titlebar_rect: rects.titlebar,
                    close_rect: rects.close,
                    title: display_title.as_deref(),
                    history_size: snapshot.history_size,
                    scrollback_limit: snapshot.scrollback_limit,
                    focused: snapshot.is_focused,
                    close_hovered: close_response.hovered(),
                    workspace_accent: snapshot.workspace_accent,
                    ssh_status: snapshot.ssh_status,
                    ssh_status_attempt: snapshot.ssh_status_attempt,
                    session_id,
                };
                paint_panel_chrome(ui, chrome);
                let rename_rect = snapshot.is_renaming.then(|| panel_title_content_rect(&chrome));

                // Release the shared board borrow before mutable sync/rename/body calls below.
                drop(display_title);

                self.paint_sync_panel_overlays(
                    ui,
                    panel_id,
                    rects.panel,
                    rects.titlebar,
                    rects.close,
                    snapshot.scrollback_limit > 0,
                );
                if snapshot.is_local_waiting {
                    brief_chrome::paint_waiting_panel_outline(ui, rects.panel);
                }

                if let Some(rect) = rename_rect {
                    outcome.rename_action = show_inline_rename_editor(
                        ui,
                        rect,
                        &mut self.panel_rename_buffer,
                        egui::FontId::proportional(13.0),
                    );
                }

                if let Some(goal_rect) = rects.goal_bar {
                    self.render_panel_goal_line(ui, panel_id, goal_rect);
                }
                if let Some(prompt_rect) = rects.prompt_bar {
                    let right_clearance = resize::grip_canvas_span(rects.panel, self.canvas_view.zoom) + 4.0;
                    let prompt_bar =
                        self.render_panel_prompt_bar(ui, panel_id, prompt_rect, interactive, right_clearance, false);
                    if prompt_bar.interacted {
                        outcome.request_focus();
                    }
                    if prompt_bar.consumed_keyboard {
                        self.terminal_keyboard_events.clear();
                    }
                }

                // The corner grip owns the panel's bottom-right square, so the
                // terminal scrollbar stops above it and stays reachable.
                let terminal_scrollbar_bottom_clearance = match rects.prompt_bar {
                    Some(prompt_rect) => (resize::grip_canvas_span(rects.panel, self.canvas_view.zoom)
                        - prompt_rect.height()
                        - PANEL_PADDING
                        + 1.0)
                        .max(0.0),
                    None => resize::scrollbar_bottom_clearance(rects.panel, self.canvas_view.zoom),
                };
                let terminal_resize_locked = self.sync.has_active_home_fit_lease(panel_id);
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(rects.body)
                        .layout(Layout::top_down(Align::Min)),
                    |ui| {
                        let mut reconnect_requested = false;
                        let input_blocked = self.sync.is_mirror_input_blocked(panel_id);
                        let mut input_blocked_triggered = false;
                        let board = &mut self.board;
                        let terminal_grid_cache = &mut self.panel_render_caches.terminal_grid_cache;
                        let browser_ui_state = &mut self.panel_render_caches.browser_ui_state;
                        let device_ui_state = &mut self.panel_render_caches.device_ui_state;
                        let terminal_selection_drag = &mut self.terminal_selection_drag;
                        if let Some(panel) = board.panel_mut(panel_id) {
                            let grid_cache = if panel.terminal().is_some() {
                                Some(terminal_grid_cache.entry(panel_id).or_default())
                            } else {
                                None
                            };
                            let browser_state = if panel.kind == PanelKind::Browser {
                                Some(browser_ui_state.entry(panel_id).or_default())
                            } else {
                                None
                            };
                            let device_state = (panel.kind == PanelKind::Device && panel.device().is_some())
                                .then(|| device_ui_state.entry(panel_id).or_default());
                            if show_panel_body_contents(
                                ui,
                                panel,
                                snapshot.is_focused,
                                interactive,
                                PanelBodyContext {
                                    keyboard_events: &self.terminal_keyboard_events,
                                    browser_events,
                                    local_ssh_reconnect_enabled,
                                    primary_selection: &self.primary_selection,
                                    clipboard_images: &self.clipboard_images,
                                    reconnect_requested: &mut reconnect_requested,
                                    terminal_selection_drag,
                                    terminal_grid_cache: grid_cache,
                                    browser_ui_state: browser_state,
                                    device_ui_state: device_state,
                                    browser_shortcuts: browser_shortcuts.as_ref(),
                                    browser_shortcut_bindings,
                                    browser_frame_has_pointer_button: scope.frame_has_pointer_button,
                                    browser_fullscreen_active: false,
                                    browser_routes: &self.template_config.browser_routes,
                                    terminal_scrollbar_bottom_clearance,
                                    terminal_resize_locked,
                                    input_blocked,
                                    input_blocked_triggered: &mut input_blocked_triggered,
                                },
                            ) {
                                outcome.request_focus();
                            }
                        }
                        if input_blocked_triggered {
                            self.sync.show_view_and_approve_notice();
                        }
                        if reconnect_requested {
                            self.queue_panel_restart(panel_id);
                        }
                    },
                );
                if interactive {
                    Self::update_panel_interactions(
                        snapshot.is_renaming,
                        &drag_response,
                        &close_response,
                        &resize_response,
                        &mut outcome,
                    );
                }
                if interactive && (resize_response.hovered() || resize_response.dragged()) {
                    ctx.set_cursor_icon(egui::CursorIcon::ResizeNwSe);
                }
                outcome.session_rebind_and_restart = self.render_saved_session_picker(ctx, panel_id);
            });

        outcome
    }
}

#[cfg(test)]
mod tests;
