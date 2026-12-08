use egui::{Align, Color32, Context, Layout, Order, Pos2, Rect, Sense, UiBuilder, Vec2};
use horizon_core::{
    AgentSessionBinding, AgentStatus, ConversationFallback, PanelId, PanelKind, PanelView, SshConnectionStatus,
    WorkspaceId,
};

use super::super::theme;
pub(super) use super::panel_chrome::{
    PanelChrome, ViewToggleChrome, layout_view_toggle, paint_panel_chrome, paint_view_toggle, panel_kind_icon,
    panel_title_content_rect, segment_tooltip, show_inline_rename_editor, view_toggle_bounds,
};
use super::shortcut_inventory::global_shortcut_bindings;
use super::view::canvas_scene_transform;
use super::{HorizonApp, PANEL_PADDING, RenameEditAction};
use crate::conversation_view::ConversationView;

mod body;
use body::{ConversationBodyContext, PanelBodyContext, show_panel_body_contents};
mod brief_chrome;
pub(super) use brief_chrome::PanelBriefGalleyCache;
#[cfg(test)]
pub(in crate::app) use brief_chrome::PromptDispatchTarget;
mod conversation_body;
pub(crate) use conversation_body::{
    ConversationEmbedOpener, PanelConversationImageCache, default_conversation_embed_opener,
};
mod layout;
#[cfg(test)]
use layout::clip_screen_rect_to_canvas;
use layout::{CanvasClippedArea, PanelFrame};
pub(in crate::app) use layout::{
    PanelBodyInsets, PanelScreenGeometry, panel_body_size_for_panel_size, panel_layer_salt,
};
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
    view_toggle: Option<(PanelView, Option<ConversationFallback>)>,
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
    set_view: Option<PanelView>,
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

pub(super) struct PanelRenderScope {
    /// Detached viewports dispatch only the fit/minimap toolbar shortcuts.
    pub(super) detached: bool,
    pub(super) host_dialog_open: bool,
    /// The viewport's event slice carries a pointer-button press this frame.
    pub(super) frame_has_pointer_button: bool,
}

impl HorizonApp {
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
                let view_toggle = (self.template_config.features.conversation_view
                    && panel.kind.conversation_agent_kind().is_some())
                .then(|| (panel.effective_view(true), panel.conversation().fallback_reason()));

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
                    view_toggle,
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
        let all_shortcut_bindings =
            global_shortcut_bindings(&self.shortcuts, self.template_config.features.conversation_view);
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

                let mut chrome = PanelChrome {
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
                    view_toggle_width: 0.0,
                };
                let view_toggle_rects = snapshot.view_toggle.and_then(|_| {
                    let (min_left, right_edge) = view_toggle_bounds(&chrome);
                    layout_view_toggle(
                        ui.painter(),
                        &mut self.panel_render_caches.view_toggle_galleys,
                        rects.panel.width(),
                        rects.titlebar,
                        min_left,
                        right_edge,
                    )
                });
                if let Some(toggle_rects) = view_toggle_rects {
                    let (_, right_edge) = view_toggle_bounds(&chrome);
                    chrome.view_toggle_width = (right_edge - toggle_rects.outer.min.x).max(0.0);
                }
                paint_panel_chrome(ui, chrome);
                let rename_rect = snapshot.is_renaming.then(|| panel_title_content_rect(&chrome));

                // Release the shared board borrow before mutable sync/rename/body calls below.
                drop(display_title);

                if let (Some((active_view, fallback)), Some(toggle_rects)) = (snapshot.view_toggle, view_toggle_rects) {
                    let sense = if interactive { Sense::click() } else { Sense::hover() };
                    let conv_response = ui.interact(
                        toggle_rects.conversation,
                        ui.make_persistent_id(("panel_view_conv", panel_id.0)),
                        sense,
                    );
                    let term_response = ui.interact(
                        toggle_rects.terminal,
                        ui.make_persistent_id(("panel_view_term", panel_id.0)),
                        sense,
                    );
                    let conv_hovered = conv_response.hovered();
                    let term_hovered = term_response.hovered();
                    let conv_clicked = interactive && conv_response.clicked();
                    let term_clicked = interactive && term_response.clicked();
                    if conv_hovered {
                        let tip = segment_tooltip(
                            PanelView::Conversation,
                            fallback,
                            self.shortcuts.toggle_conversation_view,
                        );
                        conv_response.on_hover_text(tip);
                    }
                    if term_hovered {
                        let tip =
                            segment_tooltip(PanelView::Terminal, fallback, self.shortcuts.toggle_conversation_view);
                        term_response.on_hover_text(tip);
                    }
                    if conv_clicked {
                        outcome.set_view = Some(PanelView::Conversation);
                        outcome.request_focus();
                    } else if term_clicked {
                        outcome.set_view = Some(PanelView::Terminal);
                        outcome.request_focus();
                    }
                    paint_view_toggle(
                        &ui.painter_at(rects.titlebar),
                        toggle_rects,
                        ViewToggleChrome {
                            active_view,
                            fallback,
                            conv_hovered,
                            term_hovered,
                        },
                    );
                }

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
                        let predictive_echo = self.mirror_predictive_echo_frame(panel_id, input_blocked);
                        let mut input_blocked_triggered = false;
                        let conversation_enabled = self.template_config.features.conversation_view;
                        let conversation_repaint =
                            conversation_enabled.then(|| self.ensure_conversation_repaint_hook(ui.ctx()));
                        let file_drop_hovered =
                            self.file_drop_highlight == Some(super::file_drop::FileDropHighlight::Panel(panel_id));
                        let mut pending_composer_actions = None;
                        let board = &mut self.board;
                        let terminal_grid_cache = &mut self.panel_render_caches.terminal_grid_cache;
                        let conversation_views = &mut self.panel_render_caches.conversation_views;
                        let conversation_composers = &mut self.panel_render_caches.conversation_composers;
                        let conversation_image_caches = &mut self.panel_render_caches.conversation_image_caches;
                        let conversation_frame_index = self.panel_render_caches.conversation_frame_index;
                        let browser_ui_state = &mut self.panel_render_caches.browser_ui_state;
                        let device_ui_state = &mut self.panel_render_caches.device_ui_state;
                        let terminal_selection_drag = &mut self.terminal_selection_drag;
                        let conversation_worker = &self.conversation_worker;
                        let conversation_image_worker = &self.conversation_image_worker;
                        let conversation_embed_opener = &self.conversation_embed_opener;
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
                            let conversation = conversation_repaint.as_ref().and_then(|repaint_hook| {
                                (panel.effective_view(true) == PanelView::Conversation).then(|| {
                                    ConversationBodyContext {
                                        view: conversation_views
                                            .entry(panel_id)
                                            .or_insert_with(|| ConversationView::new(panel_id.0)),
                                        composer: conversation_composers.entry(panel_id).or_default(),
                                        file_drop_hovered,
                                        worker: conversation_worker,
                                        image_caches: conversation_image_caches,
                                        image_worker: conversation_image_worker,
                                        embed_opener: conversation_embed_opener,
                                        repaint_hook,
                                        pending_actions: &mut pending_composer_actions,
                                        frame_index: conversation_frame_index,
                                    }
                                })
                            });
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
                                    predictive_echo,
                                    conversation,
                                },
                            ) {
                                outcome.request_focus();
                            }
                        }
                        if let Some(pending) = pending_composer_actions {
                            self.execute_composer_actions(ui.ctx(), panel_id, pending.actions, pending.agent_state);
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
mod conversation_composer_tests;
#[cfg(test)]
mod conversation_image_tests;
#[cfg(test)]
mod conversation_tests;
#[cfg(test)]
mod conversation_view_prefs_tests;
#[cfg(test)]
mod tests;
