use egui::{Align, Color32, Context, Layout, Order, Pos2, Rect, Sense, UiBuilder, Vec2};
use horizon_core::{
    AgentSessionBinding, Attention, ConversationFallback, ConversationTextSize, PanelId, PanelKind, PanelView,
    SshConnectionStatus, WorkspaceId,
};

use super::super::theme;
use super::panel_chrome::view_toggle::{FirstDocument, remote_fallback};
#[cfg(target_os = "linux")]
use super::panel_chrome::{CastButtonSlot, cast_slot_to_screen};
pub(super) use super::panel_chrome::{
    PanelChrome, TITLE_FONT_SIZE, TextSizeToolInput, ViewToggleRects, layout_view_toggle, paint_panel_chrome,
    panel_chrome_accent, panel_kind_icon, panel_title_content_rect, show_find_tool, show_inline_rename_editor,
    show_text_size_tool, show_view_toggle,
};
use super::shortcut_inventory::global_shortcut_bindings;
use super::sync::prompt::SyncPromptBarOutcome;
use super::view::canvas_scene_transform;
use super::{HorizonApp, PANEL_PADDING, RenameEditAction};
use crate::conversation_view::ConversationView;

mod body;
use body::{ConversationBodyContext, PanelBodyContext, show_panel_body_contents};
mod brief_chrome;
pub(super) use brief_chrome::PanelBriefGalleyCache;
#[cfg(test)]
pub(in crate::app) use brief_chrome::PromptDispatchTarget;
pub(in crate::app) mod conversation_body;
mod conversation_find;
mod conversation_paging;
mod conversation_reading;
mod conversation_why;
mod remote_conversation_images;
use conversation_body::turn_above_field;
pub(crate) use conversation_body::{
    ConversationEmbedOpener, PanelComposerAttachmentImageCache, PanelConversationImageCache,
    default_conversation_embed_opener,
};
pub(crate) use conversation_find::ConversationFindState;
mod details_drawer;
pub(super) use details_drawer::DetailsDrawerState;
use details_drawer::{DetailsDrawerContext, DetailsDrawerOutcome};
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
    #[cfg(target_os = "linux")]
    unclipped_screen_rect: Rect,
    terminal_body_screen_rect: Option<Rect>,
    canvas_position: Pos2,
    canvas_size: Vec2,
    current_workspace_id: WorkspaceId,
    kind: PanelKind,
    attention: Attention,
    history_size: usize,
    scrollback_limit: usize,
    workspace_accent: Option<Color32>,
    is_focused: bool,
    is_renaming: bool,
    ssh_status: Option<SshConnectionStatus>,
    ssh_status_attempt: Option<u32>,
    insets: PanelBodyInsets,
    chrome_boost: f32,
    is_local_waiting: bool,
    view_toggle: Option<(PanelView, Option<ConversationFallback>)>,
    first_document: FirstDocument,
    conversation_text_size: ConversationTextSize,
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
    new_isolated_browser: bool,
    session_rebind_and_restart: Option<AgentSessionBinding>,
    command: Option<PanelCommand>,
    rename_action: RenameEditAction,
    set_view: Option<PanelView>,
    details: DetailsDrawerOutcome,
    #[cfg(target_os = "linux")]
    cast_slot: Option<CastButtonSlot>,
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
        #[cfg(target_os = "linux")]
        self.panel_cast_slots.clear();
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
                let attention = self.panel_attention_of(panel);
                let is_local_waiting = !self.sync.is_mirror_panel(panel.id) && attention == Attention::NeedsYou;
                let mut first_document = FirstDocument::Other;
                let view_toggle = self.panel_has_row2(panel).then(|| {
                    let key = self.sync.remote_panel_key(panel_id);
                    let fallback = if let Some((node_id, remote_panel_id)) = key.as_ref()
                        && let Some(sub) = self.sync.subscriber()
                        && let Some(display) = ConversationView::remote_display(
                            self.panel_render_caches.conversation_views.get(&panel_id),
                            sub,
                            node_id,
                            remote_panel_id,
                        ) {
                        // The composer and its cards refuse input on the same fact.
                        if !display.live || self.sync.offline_draft_notice(panel_id, key.as_ref()).is_some() {
                            first_document = FirstDocument::Offline;
                        }
                        let snap = display.snapshot;
                        let reason = remote_fallback(snap.as_ref());
                        if reason == Some(ConversationFallback::NotBuiltYet) {
                            first_document =
                                FirstDocument::remote(snap.as_ref(), self.sync.home_node_reachable(node_id));
                        }
                        reason
                    } else {
                        let reason = panel.conversation().fallback_reason();
                        if self.sync.offline_draft_notice(panel_id, key.as_ref()).is_some() {
                            first_document = FirstDocument::Offline;
                        } else if reason == Some(ConversationFallback::NotBuiltYet)
                            && !self.sync.is_mirror_panel(panel_id)
                        {
                            first_document = FirstDocument::local(terminal);
                        }
                        reason
                    };
                    (panel.effective_view(true), fallback)
                });
                let conversation_text_size = panel.conversation_text_size();

                Some(PanelSnapshot {
                    screen_rect: geometry.screen_rect,
                    #[cfg(target_os = "linux")]
                    unclipped_screen_rect: geometry.unclipped_screen_rect,
                    terminal_body_screen_rect: geometry.terminal_body_screen_rect,
                    canvas_position,
                    canvas_size,
                    current_workspace_id: panel.workspace_id,
                    kind: panel.kind,
                    attention,
                    history_size,
                    scrollback_limit,
                    workspace_accent,
                    is_focused: self.board.focused == Some(panel_id),
                    is_renaming: self.renaming_panel == Some(panel_id),
                    ssh_status: panel.ssh_status(),
                    ssh_status_attempt: panel.ssh_status_attempt(),
                    insets: geometry.insets,
                    chrome_boost: geometry.chrome_boost,
                    is_local_waiting,
                    view_toggle,
                    first_document,
                    conversation_text_size,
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
                let chrome_boost = snapshot.chrome_boost;
                let (panel_rect, _) = ui.allocate_exact_size(snapshot.canvas_size, Sense::hover());
                let rects = PanelFrame::with_insets_and_boost(
                    panel_rect,
                    snapshot.view_toggle.is_some(),
                    snapshot.insets,
                    chrome_boost,
                );
                let drag_response = ui.interact(
                    rects.titlebar,
                    ui.make_persistent_id(("panel_drag", panel_id.0)),
                    if !interactive || snapshot.is_renaming {
                        Sense::hover()
                    } else {
                        Sense::click_and_drag()
                    },
                );
                let close_response = ui
                    .interact(
                        rects.close,
                        ui.make_persistent_id(("panel_close", panel_id.0)),
                        if interactive { Sense::click() } else { Sense::hover() },
                    )
                    .on_hover_text("Close panel");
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
                let resize_response = resize::show_resize_control(
                    ui,
                    rects.panel,
                    self.canvas_view.zoom,
                    rects.head.height,
                    panel_id,
                    interactive,
                );

                // Poll once before choosing the tab, notice and tools. The body uses
                // the same document even if the worker finishes another one mid-paint.
                let remote_sync_key = self.sync.remote_panel_key(panel_id);
                let mut view_toggle = snapshot.view_toggle;
                let local_view = if let Some((PanelView::Conversation, fallback)) = &mut view_toggle
                    && remote_sync_key.is_none()
                    && let Some(local) = self.prepare_local_conversation(ctx, panel_id)
                {
                    *fallback = local.fallback;
                    Some(local)
                } else {
                    None
                };

                // Compute mirror head inputs before borrowing the board (zero work for local panels).
                let mirror_input = self.prepare_mirror_head_input(ui, panel_id, chrome_boost);

                // Compute display_title and the session badge from the board on demand.
                let panel = self.board.panel(panel_id);
                let display_title = if snapshot.is_renaming {
                    None
                } else {
                    panel.map(|p| p.display_title())
                };
                let session_id = panel.and_then(|p| p.session_id());
                let context = panel
                    .and_then(|p| {
                        let mirrored = || self.sync.remote_state(p.id).and_then(|remote| remote.context.as_ref());
                        self.attention.context_readout(&p.local_id).or_else(mirrored)
                    })
                    .map(|readout| {
                        let now_ms = super::panel_chrome::unix_now_ms();
                        if let Some(left) = readout.warm_time_left(now_ms) {
                            // One repaint when the prompt cache ends, so the readout turns cold without input.
                            ui.ctx().request_repaint_after(left);
                        }
                        readout.chip(now_ms)
                    });

                let warning = panel
                    .and_then(|p| self.attention.git_facts(&p.local_id))
                    .and_then(super::panel_chrome::agent_warning);
                let view_toggle_rects = view_toggle.and_then(|_| {
                    layout_view_toggle(
                        ui.painter(),
                        &mut self.panel_render_caches.view_toggle_galleys,
                        rects.head,
                    )
                });
                let show_text_size = matches!(view_toggle, Some((PanelView::Conversation, None)));
                let text_size_full_width = show_text_size.then(|| {
                    self.panel_render_caches.text_size_widths.tool_width(
                        ui.painter(),
                        snapshot.conversation_text_size,
                        chrome_boost,
                    )
                });
                let chrome = PanelChrome {
                    kind: snapshot.kind,
                    attention: snapshot.attention,
                    panel_rect: rects.panel,
                    head: rects.head,
                    title: display_title.as_deref(),
                    history_size: snapshot.history_size,
                    scrollback_limit: snapshot.scrollback_limit,
                    focused: snapshot.is_focused,
                    close_hovered: close_response.hovered(),
                    workspace_accent: snapshot.workspace_accent,
                    ssh_status: snapshot.ssh_status,
                    ssh_status_attempt: snapshot.ssh_status_attempt,
                    session_id,
                    context,
                    warning,
                    row2_tabs_right: view_toggle_rects.map_or(0.0, ViewToggleRects::right_edge),
                    text_size_full_width,
                    show_find: show_text_size,
                    mirror: mirror_input,
                };
                let head_layout = paint_panel_chrome(ui, &chrome, &mut self.panel_render_caches.head_label_widths);
                #[cfg(target_os = "linux")]
                {
                    outcome.cast_slot = cast_slot_to_screen(
                        &head_layout,
                        rects.panel,
                        snapshot.unclipped_screen_rect,
                        self.canvas_view.zoom,
                    );
                }
                let rename_rect = snapshot.is_renaming.then(|| panel_title_content_rect(&head_layout));

                // Release the shared board borrow before mutable sync/rename/body calls below.
                drop(display_title);

                let (prepared_drawer, pointer_in_drawer) = self.render_details_tool_and_prepare_drawer(
                    ui,
                    &DetailsDrawerContext {
                        panel_id,
                        snapshot,
                        panel_rect: rects.panel,
                        head: rects.head,
                        head_layout: &head_layout,
                        interactive,
                    },
                    &mut outcome,
                );

                if let Some(find_rect) = head_layout.find_rect {
                    let bar_open = self
                        .panel_render_caches
                        .conversation_finds
                        .get(&panel_id)
                        .is_some_and(ConversationFindState::is_open);
                    let find_tool = show_find_tool(ui, panel_id, find_rect, bar_open, chrome_boost, interactive);
                    if find_tool.clicked {
                        let state = self.panel_render_caches.conversation_finds.entry(panel_id).or_default();
                        state.toggle_from_tool(panel_id, &self.conversation_find_worker);
                        outcome.request_focus();
                    }
                    if find_tool.has_focus {
                        self.terminal_keyboard_events.retain(|entry| {
                            !matches!(
                                entry.event,
                                egui::Event::Key {
                                    key: egui::Key::Enter | egui::Key::Space,
                                    ..
                                }
                            )
                        });
                    }
                }
                if let Some(text_size_rect) = head_layout.text_size_rect {
                    let text_size_tool = show_text_size_tool(
                        ui,
                        TextSizeToolInput {
                            panel_id,
                            rect: text_size_rect,
                            panel_rect: rects.panel,
                            view_width: rects.body.width(),
                            show_word: head_layout.text_size_show_word,
                            current: snapshot.conversation_text_size,
                            boost: chrome_boost,
                            interactive,
                        },
                        &mut self.panel_render_caches.open_text_size_menu,
                    );
                    if let Some(selected) = text_size_tool.selected {
                        // The transcript and the draft read the panel size later in this pass.
                        self.set_panel_conversation_text_size(ctx, panel_id, selected);
                        outcome.request_focus();
                    }
                    if text_size_tool.has_focus {
                        self.terminal_keyboard_events.retain(|entry| {
                            !matches!(
                                entry.event,
                                egui::Event::Key {
                                    key: egui::Key::Enter | egui::Key::Space,
                                    ..
                                }
                            )
                        });
                    }
                    if text_size_tool.escape_consumed {
                        self.terminal_keyboard_events.retain(|entry| {
                            !matches!(
                                entry.event,
                                egui::Event::Key {
                                    key: egui::Key::Escape,
                                    ..
                                }
                            )
                        });
                    }
                }

                if snapshot.attention == Attention::NeedsYou
                    && let Some(chip_rect) = head_layout.attention_rect
                {
                    let chip_resp = ui
                        .interact(
                            chip_rect,
                            ui.make_persistent_id(("panel_needs_you", panel_id.0)),
                            if interactive { Sense::click() } else { Sense::hover() },
                        )
                        .on_hover_text("The agent waits for you");
                    if interactive && chip_resp.clicked() {
                        outcome.request_focus();
                    }
                }

                let input_blocked = self.sync.is_mirror_input_blocked(panel_id);
                if let (Some((active_view, fallback)), Some(toggle_rects)) = (view_toggle, view_toggle_rects)
                    && let Some(selected) = show_view_toggle(
                        ui,
                        panel_id,
                        rects.titlebar,
                        toggle_rects,
                        active_view,
                        fallback.filter(|reason| self.conversation_falls_back(panel_id, active_view, *reason)),
                        snapshot.first_document,
                        self.shortcuts.toggle_conversation_view,
                        panel_chrome_accent(snapshot.kind, snapshot.workspace_accent),
                        head_layout.row2_inline_max_x(),
                        self.unsent_count(panel_id),
                        input_blocked,
                        interactive,
                    )
                {
                    outcome.set_view = Some(selected);
                    outcome.request_focus();
                }

                self.paint_sync_panel_overlays(ui, panel_id, rects.panel, rects.head, head_layout.mirror);
                if snapshot.is_local_waiting {
                    brief_chrome::paint_waiting_panel_outline(ui, rects.panel);
                }

                if let Some(rect) = rename_rect {
                    outcome.rename_action = show_inline_rename_editor(
                        ui,
                        rect,
                        &mut self.panel_rename_buffer,
                        egui::FontId::proportional(TITLE_FONT_SIZE * chrome_boost),
                    );
                }

                let unboosted_pty_body_size = panel_body_size_for_panel_size(
                    snapshot.canvas_size,
                    snapshot.view_toggle.is_some(),
                    snapshot.insets,
                    1.0,
                );
                let why_goal = self.prepare_panel_goal_and_why(
                    ui,
                    panel_id,
                    rects.goal_bar,
                    rects.body,
                    snapshot.insets.goal_height * chrome_boost,
                    unboosted_pty_body_size,
                    chrome_boost,
                    local_view,
                );
                let mut prompt_bar = SyncPromptBarOutcome::default();
                if let Some(prompt_rect) = rects.prompt_bar {
                    let right_clearance =
                        resize::grip_canvas_span(rects.panel, self.canvas_view.zoom, rects.head.height) + 4.0;
                    prompt_bar = self.render_panel_prompt_bar(
                        ui,
                        panel_id,
                        prompt_rect,
                        interactive,
                        right_clearance,
                        chrome_boost,
                        false,
                    );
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
                    Some(prompt_rect) => {
                        (resize::grip_canvas_span(rects.panel, self.canvas_view.zoom, rects.head.height)
                            - prompt_rect.height()
                            - PANEL_PADDING
                            + 1.0)
                            .max(0.0)
                    }
                    None => resize::scrollbar_bottom_clearance(rects.panel, self.canvas_view.zoom, rects.head.height),
                };
                let terminal_resize_locked = self.sync.has_active_home_fit_lease(panel_id);
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(why_goal.body_rect)
                        .layout(Layout::top_down(Align::Min)),
                    |ui| {
                        let mut reconnect_requested = false;
                        let predictive_echo = self.mirror_predictive_echo_frame(panel_id, input_blocked);
                        let mut input_blocked_triggered = false;
                        let route_pasted_paths = self.panel_routes_pasted_local_paths(panel_id);
                        let mut pasted_path_out = crate::terminal_widget::PastedPathOut::default();
                        let buffered_keyboard_events =
                            self.take_panel_keyboard_events(panel_id, snapshot.is_focused, interactive);
                        let conversation_enabled = self.template_config.features.conversation_view;
                        let conversation_pty_policy = self.conversation_pty_policy();
                        let conversation_repaint =
                            conversation_enabled.then(|| self.ensure_conversation_repaint_hook(ui.ctx()));
                        let file_drop_hovered =
                            self.file_drop_highlight == Some(super::file_drop::FileDropHighlight::Panel(panel_id));
                        let mut pending_composer_actions = None;
                        let board = &mut self.board;
                        let terminal_grid_cache = &mut self.panel_render_caches.terminal_grid_cache;
                        let terminal_scroll_state = &mut self.panel_render_caches.terminal_scroll_state;
                        let conversation_views = &mut self.panel_render_caches.conversation_views;
                        let conversation_finds = &mut self.panel_render_caches.conversation_finds;
                        let conversation_composers = &mut self.panel_render_caches.conversation_composers;
                        let conversation_image_caches = &mut self.panel_render_caches.conversation_image_caches;
                        let composer_attachment_image_caches =
                            &mut self.panel_render_caches.composer_attachment_image_caches;
                        let conversation_frame_index = self.panel_render_caches.conversation_frame_index;
                        let browser_ui_state = &mut self.panel_render_caches.browser_ui_state;
                        let device_ui_state = &mut self.panel_render_caches.device_ui_state;
                        let terminal_selection_drag = &mut self.terminal_selection_drag;
                        let conversation_worker = &self.conversation_worker;
                        let conversation_find_worker = &self.conversation_find_worker;
                        let conversation_image_worker = &self.conversation_image_worker;
                        let conversation_embed_opener = &self.conversation_embed_opener;
                        let auto_save_files_enabled = self.template_config.features.conversation_auto_save_files;
                        if let Some(panel) = board.panel_mut(panel_id) {
                            let grid_cache = if panel.terminal().is_some() {
                                Some(terminal_grid_cache.entry(panel_id).or_default())
                            } else {
                                None
                            };
                            let scroll_state = if panel.terminal().is_some() {
                                Some(terminal_scroll_state.entry(panel_id).or_default())
                            } else {
                                None
                            };
                            let browser_state = if panel.kind == PanelKind::Browser {
                                Some(browser_ui_state.entry(panel_id).or_default())
                            } else {
                                None
                            };
                            let device_state =
                                (panel.kind == PanelKind::Device && panel.device().is_some()).then(|| {
                                    let state = device_ui_state.entry(panel_id).or_default();
                                    state.set_home_mirror_picture(self.device_mirror_status.for_panel(&panel.local_id));
                                    state
                                });
                            let conversation = conversation_repaint.as_ref().and_then(|repaint_hook| {
                                (panel.effective_view(true) == PanelView::Conversation).then(|| {
                                    let is_local = remote_sync_key.is_none();
                                    let local_node_id = is_local.then(|| self.template_config.sync.effective_node_id());
                                    let sync_kind = horizon_core::Config::to_sync_panel_kind(panel.kind);
                                    let model_catalog = if let Some((node_id, _)) = remote_sync_key.as_ref() {
                                        self.sync.remote_agent_model_catalog(node_id, sync_kind)
                                    } else {
                                        self.sync.agent_model_catalog(sync_kind)
                                    };
                                    let model_in_use = if is_local {
                                        self.attention
                                            .git_facts(&panel.local_id)
                                            .and_then(|facts| facts.model_in_use.clone())
                                    } else {
                                        self.sync.remote_model_in_use(panel_id)
                                    };
                                    let model_change = self.sync.local_model_changes.get(&panel_id).cloned();
                                    let model_read_only = remote_sync_key
                                        .as_ref()
                                        .is_some_and(|(node_id, _)| self.sync.is_remote_model_read_only(node_id));
                                    let offline_notice =
                                        self.sync.offline_draft_notice(panel_id, remote_sync_key.as_ref());
                                    let waiting_messages = self.sync.waiting_messages(panel);
                                    let turn_above_field = turn_above_field(panel, &self.sync);
                                    let (remote_sync_sub, remote_brief, sent_file_downloads) =
                                        self.sync.conversation_body_downloads_parts(panel_id);
                                    let started_with =
                                        Self::panel_brief_from_remote(remote_brief, &self.attention, &panel.local_id)
                                            .map(|brief| brief.goal.as_str())
                                            .filter(|goal| !goal.is_empty());
                                    ConversationBodyContext {
                                        prompt_bar,
                                        view: conversation_views
                                            .entry(panel_id)
                                            .or_insert_with(|| ConversationView::new(panel_id.0)),
                                        find_state: conversation_finds.entry(panel_id).or_default(),
                                        composer: conversation_composers.entry(panel_id).or_default(),
                                        file_drop_hovered,
                                        local_node_id,
                                        model_catalog,
                                        model_in_use,
                                        model_change,
                                        model_read_only,
                                        offline_notice,
                                        local_question_reader: is_local.then_some(conversation_worker),
                                        delayed_writes: &self.delayed_composer_writes,
                                        worker: conversation_worker,
                                        find_worker: conversation_find_worker,
                                        image_caches: conversation_image_caches,
                                        composer_image_caches: composer_attachment_image_caches,
                                        image_worker: conversation_image_worker,
                                        embed_opener: conversation_embed_opener,
                                        repaint_hook,
                                        pending_actions: &mut pending_composer_actions,
                                        frame_index: conversation_frame_index,
                                        why_goal,
                                        started_with,
                                        waiting_messages,
                                        turn_above_field,
                                        remote_sync: remote_sync_sub
                                            .zip(remote_sync_key.as_ref())
                                            .map(|(sub, key)| (sub, key.0.as_str(), key.1.as_str())),
                                        sent_file_downloads,
                                        auto_save_files_enabled,
                                    }
                                })
                            });
                            if show_panel_body_contents(
                                ui,
                                panel,
                                snapshot.is_focused,
                                interactive,
                                PanelBodyContext {
                                    pointer_blocked: pointer_in_drawer,
                                    keyboard_events: buffered_keyboard_events
                                        .as_deref()
                                        .unwrap_or(&self.terminal_keyboard_events),
                                    browser_events,
                                    local_ssh_reconnect_enabled,
                                    primary_selection: &self.primary_selection,
                                    clipboard_images: &self.clipboard_images,
                                    reconnect_requested: &mut reconnect_requested,
                                    terminal_selection_drag,
                                    terminal_grid_cache: grid_cache,
                                    terminal_scroll_state: scroll_state,
                                    terminal_find_highlights: self
                                        .search_overlay
                                        .as_ref()
                                        .and_then(|overlay| overlay.find_highlights_for(panel_id)),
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
                                    pasted_path_out: route_pasted_paths.then_some(&mut pasted_path_out),
                                    conversation_pty_policy,
                                    canvas_zoom_for_text_boost: self
                                        .template_config
                                        .features
                                        .zoom_text_boost
                                        .then_some(self.canvas_view.zoom),
                                    conversation,
                                },
                            ) {
                                outcome.request_focus();
                            }
                        }
                        if let Some(pending) = pending_composer_actions {
                            if !pending.actions.is_empty() {
                                self.execute_composer_actions(ui.ctx(), panel_id, pending.actions, pending.agent_state);
                            }
                            if !pending.sent_file_actions.is_empty() {
                                self.handle_sent_file_download_actions(ui.ctx(), panel_id, pending.sent_file_actions);
                            }
                            if !pending.auto_save_candidates.is_empty() {
                                self.handle_sent_file_auto_save_candidates(
                                    ui.ctx(),
                                    panel_id,
                                    &pending.auto_save_candidates,
                                );
                            }
                            if let Some(request) = pending.picture_preview {
                                self.open_picture_preview(ui.ctx(), panel_id, *request);
                            }
                        }
                        self.finish_terminal_pasted_path_out(ui.ctx(), panel_id, pasted_path_out);
                        if input_blocked_triggered {
                            self.sync.show_view_and_approve_notice();
                        }
                        if reconnect_requested {
                            self.queue_panel_restart(panel_id);
                        }
                    },
                );
                Self::paint_prepared_details_drawer(ui, panel_id, prepared_drawer, interactive, &mut outcome);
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
mod chrome_boost_tests;
#[cfg(test)]
mod conversation_composer_tests;
#[cfg(test)]
mod conversation_find_tests;
#[cfg(test)]
mod conversation_image_tests;
#[cfg(test)]
mod conversation_jump_tests;
#[cfg(test)]
mod conversation_paging_matrix_tests;
#[cfg(test)]
mod conversation_paging_tests;
#[cfg(test)]
mod conversation_pty_width_tests;
#[cfg(test)]
mod conversation_tests;
#[cfg(test)]
mod conversation_text_size_tests;
#[cfg(test)]
mod conversation_view_prefs_tests;
#[cfg(test)]
mod conversation_why_tests;
#[cfg(test)]
mod details_tests;
#[cfg(test)]
mod tests;
