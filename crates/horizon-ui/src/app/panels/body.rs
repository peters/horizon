use std::collections::HashMap;
use std::sync::Arc;

use egui::{Align, Layout, UiBuilder};
use horizon_conversation::ComposerAction;
use horizon_core::agent_work::AgentModelInUse;
use horizon_core::conversation_assets::ConversationImageWorker;
use horizon_core::sync::{SyncAgentModelCatalog, SyncPanelMessageQueue};
use horizon_core::{
    AppShortcuts, Config, ConversationFindWorker, ConversationWorker, ModelChangeState, Panel, PanelAgentState,
    PanelId, PanelKind, PanelView, RepaintHook, ReportedTurn, ShortcutBinding, Terminal,
};

use crate::conversation_composer::ComposerWidgetState;
use crate::conversation_view::ConversationView;
use crate::input::TerminalInputEvent;
use crate::primary_selection::PrimarySelection;
use crate::terminal_widget::{
    ConversationPtyPolicy, PastedPathOut, PredictiveEchoFrame, TerminalFindHighlights, TerminalGridCache,
    TerminalKeyboardContext, TerminalScrollState, TerminalSelectionDragState, TerminalView,
};
use crate::theme;

use super::super::HorizonApp;
use super::super::shortcut_inventory::{global_shortcut_bindings, ssh_reconnect_shortcut_conflicts};
use super::super::sync::PicturePreviewRequest;
use super::super::sync::file_download::{AutoSaveCandidate, ConversationFileDownloads, PendingSentFileAction};
use super::SyncPromptBarOutcome;
use super::conversation_body::{
    ConversationBodyOutcome, ConversationEmbedOpener, DockedComposerFrame, FallbackComposer, FallbackComposerInput,
    PanelComposerAttachmentImageCache, PanelConversationImageCache, show_conversation_body, show_fallback_composer,
    turn_above_field,
};
use super::conversation_find::ConversationFindState;
use super::conversation_why::WhyGoalFrame;
use super::layout::panel_content_layout;
use super::session_rebind::session_picker_panel;

pub(super) struct PanelBodyContext<'a> {
    /// Suppresses body pointer input (for example while the pointer is over an
    /// open Details drawer) without affecting keyboard, IME, or focus handling.
    pub(super) pointer_blocked: bool,
    pub(super) keyboard_events: &'a [TerminalInputEvent],
    pub(super) browser_events: &'a [egui::Event],
    pub(super) local_ssh_reconnect_enabled: bool,
    pub(super) primary_selection: &'a PrimarySelection,
    pub(super) clipboard_images: &'a crate::clipboard_image::ClipboardImages,
    pub(super) reconnect_requested: &'a mut bool,
    pub(super) terminal_selection_drag: &'a mut TerminalSelectionDragState,
    pub(super) terminal_grid_cache: Option<&'a mut TerminalGridCache>,
    pub(super) terminal_scroll_state: Option<&'a mut TerminalScrollState>,
    pub(super) terminal_find_highlights: Option<TerminalFindHighlights<'a>>,
    pub(super) browser_ui_state: Option<&'a mut crate::browser_widget::BrowserUiState>,
    pub(super) device_ui_state: Option<&'a mut crate::device_widget::DeviceUiState>,
    pub(super) browser_shortcuts: Option<&'a AppShortcuts>,
    pub(super) browser_shortcut_bindings: &'a [ShortcutBinding],
    pub(super) browser_frame_has_pointer_button: bool,
    pub(super) browser_fullscreen_active: bool,
    pub(super) browser_routes: &'a horizon_core::browser::route::BrowserRoutes,
    /// Canvas points at the bottom of the body that the terminal scrollbar
    /// leaves to a corner resize grip; zero when the panel has no grip.
    pub(super) terminal_scrollbar_bottom_clearance: f32,
    pub(super) terminal_resize_locked: bool,
    pub(super) input_blocked: bool,
    pub(super) input_blocked_triggered: &'a mut bool,
    pub(super) predictive_echo: Option<PredictiveEchoFrame>,
    pub(super) pasted_path_out: Option<&'a mut PastedPathOut>,
    pub(super) conversation_pty_policy: ConversationPtyPolicy,
    pub(super) canvas_zoom_for_text_boost: Option<f32>,
    pub(super) conversation: Option<ConversationBodyContext<'a>>,
}

pub(super) struct PendingComposerFrameActions {
    pub(super) actions: Vec<ComposerAction>,
    pub(super) sent_file_actions: Vec<PendingSentFileAction>,
    pub(super) auto_save_candidates: Vec<AutoSaveCandidate>,
    pub(super) picture_preview: Option<Box<PicturePreviewRequest>>,
    pub(super) agent_state: PanelAgentState,
}

impl PendingComposerFrameActions {
    fn store_if_needed(self, pending: &mut Option<Self>) {
        if !self.actions.is_empty()
            || !self.sent_file_actions.is_empty()
            || !self.auto_save_candidates.is_empty()
            || self.picture_preview.is_some()
        {
            *pending = Some(self);
        }
    }
}

pub(super) struct ConversationBodyContext<'a> {
    pub(super) prompt_bar: SyncPromptBarOutcome,
    pub(super) view: &'a mut ConversationView,
    pub(super) find_state: &'a mut ConversationFindState,
    pub(super) composer: &'a mut ComposerWidgetState,
    pub(super) file_drop_hovered: bool,
    pub(super) local_node_id: Option<String>,
    pub(super) model_catalog: Option<SyncAgentModelCatalog>,
    pub(super) model_in_use: Option<AgentModelInUse>,
    pub(super) model_change: Option<ModelChangeState>,
    pub(super) model_read_only: bool,
    pub(super) offline_notice: Option<&'static str>,
    pub(super) local_question_reader: Option<&'a ConversationWorker>,
    pub(super) delayed_writes: &'a horizon_core::DelayedTerminalWrites,
    pub(super) worker: &'a ConversationWorker,
    pub(super) find_worker: &'a ConversationFindWorker,
    pub(super) image_caches: &'a mut HashMap<PanelId, PanelConversationImageCache>,
    pub(super) composer_image_caches: &'a mut HashMap<PanelId, PanelComposerAttachmentImageCache>,
    pub(super) image_worker: &'a ConversationImageWorker,
    pub(super) embed_opener: &'a ConversationEmbedOpener,
    pub(super) repaint_hook: &'a RepaintHook,
    pub(super) pending_actions: &'a mut Option<PendingComposerFrameActions>,
    pub(super) frame_index: u64,
    pub(super) why_goal: WhyGoalFrame,
    pub(super) started_with: Option<&'a str>,
    pub(super) waiting_messages: Option<Arc<SyncPanelMessageQueue>>,
    /// What the agent in the terminal above the message field does (`CONV-357`).
    pub(super) turn_above_field: Option<ReportedTurn>,
    pub(super) remote_sync: Option<(&'a horizon_core::sync::SyncSubscriber, &'a str, &'a str)>,
    pub(super) sent_file_downloads: &'a mut ConversationFileDownloads,
    pub(super) auto_save_files_enabled: bool,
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

pub(super) fn show_panel_body_contents(
    ui: &mut egui::Ui,
    panel: &mut Panel,
    is_focused: bool,
    interactive: bool,
    mut body_context: PanelBodyContext<'_>,
) -> bool {
    if let Some(placeholder) = panel.sync_placeholder() {
        show_sync_placeholder_body(ui, &panel.title, placeholder);
        return false;
    }
    let pointer_interactive = interactive && !body_context.pointer_blocked;
    match panel.kind {
        PanelKind::Device if panel.device().is_some() => {
            if let (Some(state), Some(device)) = (body_context.device_ui_state, panel.device()) {
                state.show_with_pointer_interactive(ui, device, interactive, pointer_interactive);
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
            .with_pointer_blocked(body_context.pointer_blocked)
            .show(ui, body_context.browser_events, is_focused, interactive)
        }
        _ => {
            if let Some(conv) = body_context.conversation.take()
                && panel.effective_view(true) == PanelView::Conversation
            {
                return show_conversation_or_fallback_body(ui, panel, is_focused, interactive, conv, body_context);
            }
            show_terminal_body(ui, panel, is_focused, interactive, false, body_context)
        }
    }
}

impl ConversationBodyContext<'_> {
    fn refresh_submit_state(&mut self, ctx: &egui::Context, panel_id: PanelId) {
        #[cfg(target_os = "linux")]
        let pasting = crate::input::ObservedKeyboardInputs::pending_native_paste(ctx, panel_id);
        #[cfg(not(target_os = "linux"))]
        let pasting = {
            let _ = ctx;
            false
        };
        self.composer.update_submit_hold(self.offline_notice, pasting);
        self.composer.submit_pending = self.delayed_writes.has_pending_for_panel(panel_id);
        self.composer.waiting.update(self.waiting_messages.take());
    }

    fn accepts_local_question_click(&self, active: bool) -> bool {
        active && !self.model_read_only && !self.model_change.as_ref().is_some_and(ModelChangeState::is_pending)
    }

    fn prepare_reply_bar(&mut self, ui: &egui::Ui, panel_id: PanelId, body: &mut PanelBodyContext<'_>) -> bool {
        if self.remote_sync.is_none() {
            return false;
        }
        if self.prompt_bar.reply_in_bar {
            return true;
        }

        let reply_id = super::brief_chrome::prompt_reply_id(panel_id);
        if ui.memory(|mem| mem.has_focus(reply_id)) {
            // A document can arrive while a person types in the terminal fallback.
            // No other field or terminal should receive the key meant for Reply.
            ui.memory_mut(|mem| mem.surrender_focus(reply_id));
            self.composer.release_focus(ui.ctx());
            body.keyboard_events = &[];
        }
        false
    }
}

fn show_conversation_or_fallback_body(
    ui: &mut egui::Ui,
    panel: &mut Panel,
    is_focused: bool,
    interactive: bool,
    mut conv: ConversationBodyContext<'_>,
    mut body_context: PanelBodyContext<'_>,
) -> bool {
    let pointer_interactive = interactive && !body_context.pointer_blocked;
    conv.refresh_submit_state(ui.ctx(), panel.id);
    let reply_in_bar = conv.prepare_reply_bar(ui, panel.id, &mut body_context);
    let accepts_click = conv.accepts_local_question_click(is_focused && pointer_interactive);
    let sending = conv.delayed_writes.sending_draft(panel.id);
    let outcome = show_conversation_body(
        ui,
        panel,
        is_focused,
        interactive,
        pointer_interactive,
        conv.view,
        conv.find_state,
        &mut *conv.composer,
        sending,
        conv.file_drop_hovered,
        conv.local_node_id.as_deref(),
        conv.model_catalog.as_ref(),
        conv.model_in_use.as_ref(),
        conv.model_change.as_ref(),
        conv.model_read_only,
        reply_in_bar,
        conv.worker,
        conv.find_worker,
        conv.image_caches,
        &mut *conv.composer_image_caches,
        conv.image_worker,
        conv.embed_opener,
        conv.repaint_hook,
        conv.frame_index,
        conv.why_goal,
        conv.started_with,
        conv.remote_sync,
        conv.sent_file_downloads,
        conv.auto_save_files_enabled,
        body_context.terminal_scrollbar_bottom_clearance,
        body_context.terminal_resize_locked,
        body_context.conversation_pty_policy,
        terminal_keyboard_context(&mut body_context),
    );
    let remote_fallback = match outcome {
        ConversationBodyOutcome::Fallback(reason) => reason,
        rendered @ ConversationBodyOutcome::Rendered { .. } => {
            if let Some(scroll_state) = body_context.terminal_scroll_state.as_deref_mut() {
                scroll_state.note_non_terminal_view();
            }
            let reader = conv
                .local_question_reader
                .filter(|_| accepts_click && !conv.composer.submit_pending);
            return finish_rendered_conversation_outcome(
                ui.ctx(),
                panel,
                conv.composer,
                conv.frame_index,
                reader,
                conv.pending_actions,
                rendered,
            );
        }
    };
    show_fallback_body(
        ui,
        panel,
        conv.composer,
        reply_in_bar,
        FallbackComposerInput {
            is_focused,
            interactive,
            pointer_interactive,
            remote_fallback,
            turn_above_field: conv.turn_above_field,
            local: conv.remote_sync.is_none(),
            working_queue_supported: conv
                .remote_sync
                .is_none_or(|(sub, _, _)| sub.home_queues_working_messages()),
            file_drop_hovered: conv.file_drop_hovered,
            model_catalog: conv.model_catalog.as_ref(),
            model_in_use: conv.model_in_use.as_ref(),
            model_change: conv.model_change.as_ref(),
            model_read_only: conv.model_read_only,
            composer_image_caches: conv.composer_image_caches,
            image_worker: conv.image_worker,
            repaint_hook: conv.repaint_hook,
            frame_index: conv.frame_index,
        },
        conv.pending_actions,
        body_context,
    )
}

fn finish_rendered_conversation_outcome(
    ctx: &egui::Context,
    panel: &mut Panel,
    composer: &mut ComposerWidgetState,
    frame_index: u64,
    local_question_reader: Option<&horizon_core::ConversationWorker>,
    pending_actions: &mut Option<PendingComposerFrameActions>,
    outcome: ConversationBodyOutcome,
) -> bool {
    let ConversationBodyOutcome::Rendered {
        clicked,
        mut composer_actions,
        sent_file_actions,
        auto_save_candidates,
        picture_preview,
        agent_state,
    } = outcome
    else {
        return false;
    };
    let queued_card = agent_state == PanelAgentState::QuestionOpen(horizon_conversation::QuestionCardForm::Queued);
    let reader = local_question_reader.filter(|_| queued_card);
    composer.check_local_question_click(
        ctx,
        panel,
        frame_index,
        crate::terminal_widget::stop_guard_now(ctx),
        reader,
        &mut composer_actions,
    );
    PendingComposerFrameActions {
        actions: composer_actions,
        sent_file_actions,
        auto_save_candidates,
        picture_preview,
        agent_state,
    }
    .store_if_needed(pending_actions);
    clicked
}

/// Show the terminal body of a fallback frame, with the composer docked under
/// it while the composer keeps a draft or the keyboard.
fn show_fallback_body(
    ui: &mut egui::Ui,
    panel: &mut Panel,
    composer: &mut ComposerWidgetState,
    reply_in_bar: bool,
    mut input: FallbackComposerInput<'_>,
    pending_actions: &mut Option<PendingComposerFrameActions>,
    mut body_context: PanelBodyContext<'_>,
) -> bool {
    let (is_focused, interactive) = (input.is_focused, input.interactive);
    if reply_in_bar && body_context.input_blocked {
        // The restricted prompt remains the sole editor during fallback. Keep
        // a draft in its own composer until that prompt closes.
        composer.yield_to_prompt(ui.ctx());
        composer.set_docked_in_fallback(false);
        return show_terminal_body(ui, panel, is_focused, interactive, false, body_context);
    }
    let was_docked = input.remote_fallback.is_some() && composer.stays_docked_in_fallback(true, false);
    let fallback = show_fallback_composer(ui, panel, composer, &mut input);
    if input.remote_fallback.is_some() && was_docked != matches!(fallback, FallbackComposer::Docked(_)) {
        // Lay out Reply again after the dock opened, or after the empty dock lost focus.
        ui.ctx().request_repaint();
    }
    let (terminal_rect, composer_holds_keys, clicked) = match fallback {
        FallbackComposer::Plain | FallbackComposer::Released => {
            if matches!(fallback, FallbackComposer::Released) {
                // A key from the frame that released the composer must never reach the terminal.
                body_context.keyboard_events = &[];
            }
            let available = ui.available_rect_before_wrap();
            let terminal_rect = input.show_ended_notice(ui, available, available.left() + 8.0);
            if terminal_rect == available {
                return show_terminal_body(ui, panel, is_focused, interactive, false, body_context);
            }
            (terminal_rect, false, false)
        }
        FallbackComposer::Docked(DockedComposerFrame {
            terminal_rect,
            composer_holds_keys,
            clicked,
            composer_actions,
            preview_attachment,
            agent_state,
        }) => {
            PendingComposerFrameActions {
                actions: composer_actions,
                sent_file_actions: Vec::new(),
                auto_save_candidates: Vec::new(),
                picture_preview: preview_attachment.map(|item| Box::new(PicturePreviewRequest::Attachment(item))),
                agent_state,
            }
            .store_if_needed(pending_actions);
            (terminal_rect, composer_holds_keys, clicked)
        }
    };
    if composer_holds_keys {
        body_context.keyboard_events = &[];
    }
    let terminal_clicked = ui
        .scope_builder(
            UiBuilder::new()
                .max_rect(terminal_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(terminal_rect));
                show_terminal_body(ui, panel, is_focused, interactive, composer_holds_keys, body_context)
            },
        )
        .inner;
    clicked || terminal_clicked
}

fn show_terminal_body(
    ui: &mut egui::Ui,
    panel: &mut Panel,
    is_focused: bool,
    interactive: bool,
    panel_input_has_focus: bool,
    body_context: PanelBodyContext<'_>,
) -> bool {
    TerminalView::new(
        panel,
        body_context.terminal_grid_cache,
        body_context.terminal_scrollbar_bottom_clearance,
    )
    .with_scroll_state(body_context.terminal_scroll_state)
    .with_resize_locked(body_context.terminal_resize_locked)
    .with_conversation_pty_policy(body_context.conversation_pty_policy)
    .with_predictive_echo(body_context.predictive_echo)
    .with_pointer_blocked(body_context.pointer_blocked)
    .with_canvas_zoom(body_context.canvas_zoom_for_text_boost)
    .with_panel_input_focus(panel_input_has_focus)
    .with_find_highlights(body_context.terminal_find_highlights)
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
            predictive_echo_now: None,
            pasted_path_out: body_context.pasted_path_out,
        },
    )
}

fn terminal_keyboard_context<'a>(body_context: &'a mut PanelBodyContext<'_>) -> TerminalKeyboardContext<'a> {
    TerminalKeyboardContext {
        keyboard_events: body_context.keyboard_events,
        primary_selection: body_context.primary_selection,
        clipboard_images: body_context.clipboard_images,
        local_ssh_reconnect_enabled: body_context.local_ssh_reconnect_enabled,
        reconnect_requested: body_context.reconnect_requested,
        input_blocked: body_context.input_blocked,
        input_blocked_triggered: body_context.input_blocked_triggered,
        predictive_echo_now: None,
        pasted_path_out: body_context.pasted_path_out.as_deref_mut(),
    }
}

impl HorizonApp {
    pub(in crate::app) const fn conversation_pty_policy(&self) -> ConversationPtyPolicy {
        ConversationPtyPolicy {
            conversation_view_enabled: self.template_config.features.conversation_view,
            pty_width_mode: self.template_config.features.conversation_pty_width,
        }
    }

    pub(super) fn mirror_predictive_echo_frame(
        &self,
        panel_id: PanelId,
        input_blocked: bool,
    ) -> Option<PredictiveEchoFrame> {
        if input_blocked || !self.template_config.sync.predictive_echo {
            return None;
        }
        if !self
            .board
            .panel(panel_id)
            .and_then(Panel::terminal)
            .is_some_and(Terminal::is_synced_mirror)
        {
            return None;
        }
        self.sync.away_predictive_echo_frame(std::time::Instant::now())
    }

    pub(super) fn local_ssh_reconnect_shortcut_enabled(&self) -> bool {
        !ssh_reconnect_shortcut_conflicts(&self.shortcuts, self.template_config.features.conversation_view)
    }

    pub(in crate::app) fn ensure_conversation_repaint_hook(&mut self, ctx: &egui::Context) -> RepaintHook {
        Arc::clone(self.conversation_repaint_hook.get_or_insert_with(|| {
            let repaint_ctx = ctx.clone();
            Arc::new(move || repaint_ctx.request_repaint())
        }))
    }

    #[profiling::function]
    pub(in crate::app) fn render_fullscreen_panel(&mut self, ui: &mut egui::Ui, view_changed: bool) {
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
        let all_shortcut_bindings =
            global_shortcut_bindings(&self.shortcuts, self.template_config.features.conversation_view);

        let insets = self.panel_body_insets_for_id(panel_id);

        egui::CentralPanel::default()
            .frame(egui::Frame::default().fill(theme::PANEL_BG()))
            .show(ui, |ui| {
                let rect = ui.available_rect_before_wrap();
                let rect_changed =
                    self.panel_screen_rects.len() != 1 || self.panel_screen_rects.get(&panel_id).copied() != Some(rect);
                self.panel_screen_rects.clear();
                self.panel_screen_rects.insert(panel_id, rect);
                if rect_changed && self.sync.has_subscriber() {
                    ui.ctx().request_repaint();
                }
                let interactive = !self.host_dialog_open() && session_picker_panel(ui.ctx()).is_none();
                let layout = panel_content_layout(rect, insets);
                let why_goal = self.prepare_panel_goal_and_why(
                    ui,
                    panel_id,
                    layout.goal_bar,
                    layout.body,
                    insets.goal_height,
                    layout.body.size(),
                    1.0,
                    None,
                );
                let mut prompt_bar = SyncPromptBarOutcome::default();
                if let Some(prompt_rect) = layout.prompt_bar {
                    prompt_bar = self.render_panel_prompt_bar(ui, panel_id, prompt_rect, interactive, 0.0, 1.0, true);
                    if prompt_bar.consumed_keyboard {
                        self.terminal_keyboard_events.clear();
                    }
                }
                let body_rect = why_goal.body_rect;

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
                        let predictive_echo = self.mirror_predictive_echo_frame(panel_id, input_blocked);
                        let mut input_blocked_triggered = false;
                        let route_pasted_paths = self.panel_routes_pasted_local_paths(panel_id);
                        let mut pasted_path_out = PastedPathOut::default();
                        let buffered_keyboard_events = self.take_panel_keyboard_events(panel_id, true, interactive);
                        let conversation_enabled = self.template_config.features.conversation_view;
                        if conversation_enabled {
                            self.sync.ensure_local_agent_models();
                        }
                        let conversation_pty_policy = self.conversation_pty_policy();
                        let conversation_repaint =
                            conversation_enabled.then(|| self.ensure_conversation_repaint_hook(ui.ctx()));
                        let file_drop_hovered = self.file_drop_highlight
                            == Some(super::super::file_drop::FileDropHighlight::Panel(panel_id));
                        let mut pending_composer_actions = None;
                        if let Some(panel) = self.board.panel_mut(panel_id) {
                            let browser_state = if panel.kind == PanelKind::Browser {
                                Some(self.panel_render_caches.browser_ui_state.entry(panel_id).or_default())
                            } else {
                                None
                            };
                            let device_state =
                                (panel.kind == PanelKind::Device && panel.device().is_some()).then(|| {
                                    let state = self.panel_render_caches.device_ui_state.entry(panel_id).or_default();
                                    state.set_home_mirror_picture(self.device_mirror_status.for_panel(&panel.local_id));
                                    state
                                });
                            let terminal_scroll_state = if panel.terminal().is_some() {
                                Some(
                                    self.panel_render_caches
                                        .terminal_scroll_state
                                        .entry(panel_id)
                                        .or_default(),
                                )
                            } else {
                                None
                            };
                            let conversation_frame_index = self.panel_render_caches.conversation_frame_index;
                            let conversation_image_caches = &mut self.panel_render_caches.conversation_image_caches;
                            let composer_attachment_image_caches =
                                &mut self.panel_render_caches.composer_attachment_image_caches;
                            let conversation_image_worker = &self.conversation_image_worker;
                            let conversation_embed_opener = &self.conversation_embed_opener;
                            let remote_sync_key = self.sync.remote_panel_key(panel_id);
                            let auto_save_files_enabled = self.template_config.features.conversation_auto_save_files;
                            let conversation = conversation_repaint.as_ref().and_then(|repaint_hook| {
                                (panel.effective_view(true) == PanelView::Conversation).then(|| {
                                    let is_local = remote_sync_key.is_none();
                                    let local_node_id = is_local.then(|| self.template_config.sync.effective_node_id());
                                    let sync_kind = Config::to_sync_panel_kind(panel.kind);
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
                                    let waiting_messages = self.sync.waiting_messages(panel);
                                    let turn_above_field = turn_above_field(panel, &self.sync);
                                    let model_read_only = remote_sync_key
                                        .as_ref()
                                        .is_some_and(|(node_id, _)| self.sync.is_remote_model_read_only(node_id));
                                    let offline_notice =
                                        self.sync.offline_draft_notice(panel_id, remote_sync_key.as_ref());
                                    let (remote_sync_sub, remote_brief, sent_file_downloads) =
                                        self.sync.conversation_body_downloads_parts(panel_id);
                                    let started_with =
                                        Self::panel_brief_from_remote(remote_brief, &self.attention, &panel.local_id)
                                            .map(|brief| brief.goal.as_str())
                                            .filter(|goal| !goal.is_empty());
                                    ConversationBodyContext {
                                        prompt_bar,
                                        view: self
                                            .panel_render_caches
                                            .conversation_views
                                            .entry(panel_id)
                                            .or_insert_with(|| ConversationView::new(panel_id.0)),
                                        find_state: self
                                            .panel_render_caches
                                            .conversation_finds
                                            .entry(panel_id)
                                            .or_default(),
                                        composer: self
                                            .panel_render_caches
                                            .conversation_composers
                                            .entry(panel_id)
                                            .or_default(),
                                        file_drop_hovered,
                                        local_node_id,
                                        model_catalog,
                                        model_in_use,
                                        model_change,
                                        model_read_only,
                                        offline_notice,
                                        local_question_reader: is_local.then_some(&self.conversation_worker),
                                        delayed_writes: &self.delayed_composer_writes,
                                        worker: &self.conversation_worker,
                                        find_worker: &self.conversation_find_worker,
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
                            show_panel_body_contents(
                                ui,
                                panel,
                                true,
                                interactive,
                                PanelBodyContext {
                                    pointer_blocked: false,
                                    keyboard_events: buffered_keyboard_events
                                        .as_deref()
                                        .unwrap_or(&self.terminal_keyboard_events),
                                    browser_events: &browser_events,
                                    local_ssh_reconnect_enabled,
                                    primary_selection: &self.primary_selection,
                                    clipboard_images: &self.clipboard_images,
                                    reconnect_requested: &mut reconnect_requested,
                                    terminal_selection_drag: &mut self.terminal_selection_drag,
                                    terminal_grid_cache: None,
                                    terminal_scroll_state,
                                    terminal_find_highlights: self
                                        .search_overlay
                                        .as_ref()
                                        .and_then(|overlay| overlay.find_highlights_for(panel_id)),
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
                                    predictive_echo,
                                    pasted_path_out: route_pasted_paths.then_some(&mut pasted_path_out),
                                    conversation_pty_policy,
                                    canvas_zoom_for_text_boost: None,
                                    conversation,
                                },
                            );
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
            });
    }
}
