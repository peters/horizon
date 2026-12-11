//! Conversation-view body integration for an agent panel.
//!
//! Feeds the panel's [`horizon_core::ConversationSource`] on the shared worker,
//! renders [`crate::conversation_view::ConversationView`] above the mounted
//! [`crate::conversation_composer`] widget, lazily attaches a per-panel
//! [`ConversationImageCache`] backed by the application's shared
//! [`ConversationImageWorker`] only when the document contains embeds, keeps
//! the underlying PTY resized, routes link clicks, code copies, and embed opens
//! through the application's existing paths, and returns pure-data
//! [`ComposerAction`]s for execution outside paint.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use egui::{Align, Layout, PointerButton, Rect, Ui, UiBuilder, pos2};
use horizon_conversation::{AssetRef, ComposerAction, ConversationDocument, ModelInfo};
use horizon_core::agent_work::AgentModelInUse;
use horizon_core::conversation_assets::{
    ConversationAssetRoots, ConversationImageWorker, panel_conversation_asset_roots,
    panel_conversation_asset_roots_for_node,
};
use horizon_core::sync::{
    AwayPictureContent, ConversationPictureClientHandle, RemoteConversationStatus, SyncAgentModelCatalog,
    SyncSubscriber,
};
use horizon_core::{
    ConversationWorker, ModelChangeState, Panel, PanelAgentState, PanelId, PanelView, RepaintHook, active_permission,
    active_question, active_status_text, chip_state, current_label, derive_agent_state_with_status,
    effective_selection,
};

use super::super::HorizonApp;
use super::conversation_why::{WhyFrameInput, show_why_strip_row};
use super::remote_conversation_images::{
    RemoteConversationImageBackend, RemoteDocEmbedMap, reconcile_remote_doc_update,
};
use crate::conversation_composer::{self, ComposerLayoutInput, ComposerProps, ComposerWidgetState};
use crate::conversation_view::image_cache::ConversationImageCache;
use crate::conversation_view::style::text_layout;
use crate::conversation_view::{
    ConversationAction, ConversationView, ConversationViewOptions, NavKeyContext, NavPageInputs, classify_nav_key,
    dispatch_conversation_nav_actions, take_conversation_nav_actions,
};
use crate::input::{KittyFunctionalKey, TerminalInputEvent};
use crate::terminal_widget::stop_guard_now;
use crate::terminal_widget::{
    ConversationPtyPolicy, ConversationTerminalSync, TerminalKeyboardContext, TerminalView, open_terminal_target,
};

/// Minimum upper bound for the composer reservation clamp on short panels.
const MIN_COMPOSER_RESERVATION_CEILING: f32 = 96.0;
/// Outer horizontal padding around the centered composer column.
const COMPOSER_SIDE_MARGIN: f32 = 12.0;
/// Outer bottom padding beneath the composer frame.
const COMPOSER_BOTTOM_MARGIN: f32 = 12.0;
/// Outer top gap between the conversation/status area and the composer frame.
const COMPOSER_TOP_GAP: f32 = 4.0;

fn composer_inner_horizontal_bounds(body_rect: Rect, text_factor: f32) -> (f32, f32) {
    let composer_col_width = text_layout(body_rect.width(), text_factor).column_width.max(120.0);
    let side_pad = ((body_rect.width() - composer_col_width) * 0.5).max(COMPOSER_SIDE_MARGIN);
    let x_min = body_rect.min.x + side_pad;
    let x_max = (body_rect.max.x - side_pad).max(x_min + 40.0);
    (x_min, x_max)
}

fn clamp_reserved_composer_height(raw_outer_height: f32, body_height: f32) -> f32 {
    let short_panel_composer_h = conversation_composer::short_panel_composer_height(body_height);
    let max_composer_h = (body_height * 0.72)
        .max(short_panel_composer_h)
        .max(MIN_COMPOSER_RESERVATION_CEILING);
    raw_outer_height.clamp(72.0, max_composer_h).min(body_height)
}

/// Shared callback that opens a resolver-approved local file path with the OS viewer.
pub(crate) type ConversationEmbedOpener = Arc<dyn Fn(&Path) + Send + Sync>;

/// Default embed opener using the application's non-blocking system opener.
pub(crate) fn default_conversation_embed_opener() -> ConversationEmbedOpener {
    Arc::new(|path: &Path| {
        let target = path.to_string_lossy();
        if let Err(error) = horizon_core::open_url(&target) {
            tracing::warn!(%error, path = %target, "failed to open conversation embed");
        }
    })
}

struct RemotePanelBinding {
    client: ConversationPictureClientHandle,
    node_id: String,
    panel_id: String,
    stream_epoch: u64,
    last_session_epoch: u64,
    doc_map: Arc<Mutex<RemoteDocEmbedMap>>,
    content_states: Arc<Mutex<HashMap<AssetRef, AwayPictureContent>>>,
}

impl RemotePanelBinding {
    fn matches(&self, sub: &SyncSubscriber, node_id: &str, panel_id: &str, stream_epoch: u64) -> bool {
        self.client.same_subscriber(sub)
            && self.node_id == node_id
            && self.panel_id == panel_id
            && self.stream_epoch == stream_epoch
    }
}

/// Per-panel image texture cache and root-sync metadata.
///
/// Created lazily only for panels whose active [`ConversationDocument`] contains
/// at least one embed. Dropping this state cancels all in-flight worker jobs and
/// releases every uploaded GPU texture.
pub(crate) struct PanelConversationImageCache {
    cache: ConversationImageCache,
    remote: Option<RemotePanelBinding>,
    #[cfg(test)]
    worker_repaint_requests: Arc<AtomicU64>,
    last_doc_revision: u64,
    last_history_generation: u64,
    last_attached_version: u64,
    last_launch_cwd: Option<PathBuf>,
    last_local_node_id: Option<String>,
    last_rendered_frame: u64,
}

fn local_panel_asset_roots(
    panel: &Panel,
    doc: &ConversationDocument,
    local_node_id: Option<&str>,
) -> ConversationAssetRoots {
    match local_node_id {
        Some(node_id) => panel_conversation_asset_roots_for_node(panel, doc, node_id),
        None => panel_conversation_asset_roots(panel, doc),
    }
}

impl PanelConversationImageCache {
    fn new(
        panel: &Panel,
        doc: &ConversationDocument,
        history_generation: u64,
        local_node_id: Option<&str>,
        worker: &ConversationImageWorker,
        repaint_hook: &RepaintHook,
        frame_index: u64,
    ) -> Self {
        let roots = local_panel_asset_roots(panel, doc, local_node_id);
        #[cfg(test)]
        let (worker_repaint_requests, hook) = {
            let worker_repaint_requests = Arc::new(AtomicU64::new(0));
            let counter = Arc::clone(&worker_repaint_requests);
            let inner_hook = Arc::clone(repaint_hook);
            let counted_hook: RepaintHook = Arc::new(move || {
                counter.fetch_add(1, Ordering::Relaxed);
                inner_hook();
            });
            (worker_repaint_requests, counted_hook)
        };
        #[cfg(not(test))]
        let hook = Arc::clone(repaint_hook);
        let client = worker.client(Some(hook));
        Self {
            cache: ConversationImageCache::with_shared_worker(roots, client),
            remote: None,
            #[cfg(test)]
            worker_repaint_requests,
            last_doc_revision: doc.revision,
            last_history_generation: history_generation,
            last_attached_version: panel.attached_files_version(),
            last_launch_cwd: panel.launch_cwd.clone(),
            last_local_node_id: local_node_id.map(str::to_owned),
            last_rendered_frame: frame_index,
        }
    }

    fn new_remote(
        sub: &SyncSubscriber,
        node_id: &str,
        remote_panel_id: &str,
        stream_epoch: u64,
        doc: &ConversationDocument,
        repaint_hook: &RepaintHook,
        frame_index: u64,
    ) -> Self {
        let client = sub.conversation_picture_client();
        let last_session_epoch = client.session_epoch();
        let initial_map = RemoteDocEmbedMap::from_document(stream_epoch, doc);
        let content_states = Arc::new(Mutex::new(initial_map.initial_content_states()));
        let doc_map = Arc::new(Mutex::new(initial_map));
        let backend = RemoteConversationImageBackend::new(
            client.clone(),
            node_id.to_owned(),
            remote_panel_id.to_owned(),
            stream_epoch,
            Arc::clone(&doc_map),
            Arc::clone(&content_states),
            Arc::clone(repaint_hook),
        );
        Self {
            cache: ConversationImageCache::with_backend(ConversationAssetRoots::default(), Box::new(backend)),
            remote: Some(RemotePanelBinding {
                client,
                node_id: node_id.to_owned(),
                panel_id: remote_panel_id.to_owned(),
                stream_epoch,
                last_session_epoch,
                doc_map,
                content_states,
            }),
            #[cfg(test)]
            worker_repaint_requests: Arc::new(AtomicU64::new(0)),
            last_doc_revision: doc.revision,
            last_history_generation: 0,
            last_attached_version: 0,
            last_launch_cwd: None,
            last_local_node_id: None,
            last_rendered_frame: frame_index,
        }
    }

    fn matches_remote(&self, sub: &SyncSubscriber, node_id: &str, remote_panel_id: &str, stream_epoch: u64) -> bool {
        self.remote
            .as_ref()
            .is_some_and(|b| b.matches(sub, node_id, remote_panel_id, stream_epoch))
    }

    fn sync_remote_doc_if_changed(&mut self, stream_epoch: u64, doc: &ConversationDocument) {
        let Some(binding) = &mut self.remote else {
            return;
        };
        let session_epoch = binding.client.session_epoch();
        if session_epoch != binding.last_session_epoch {
            binding.last_session_epoch = session_epoch;
            if binding.client.is_supported() {
                self.cache.poll_worker();
                self.cache.wake_transient_retries();
            }
        }
        if self.last_doc_revision == doc.revision {
            return;
        }
        self.last_doc_revision = doc.revision;
        reconcile_remote_doc_update(
            &mut self.cache,
            &binding.doc_map,
            &binding.content_states,
            stream_epoch,
            doc,
        );
    }

    const fn is_remote(&self) -> bool {
        self.remote.is_some()
    }

    fn sync_roots_if_changed(
        &mut self,
        panel: &Panel,
        doc: &ConversationDocument,
        history_generation: u64,
        local_node_id: Option<&str>,
    ) {
        let attached_version = panel.attached_files_version();
        if self.last_doc_revision == doc.revision
            && self.last_history_generation == history_generation
            && self.last_attached_version == attached_version
            && self.last_launch_cwd == panel.launch_cwd
            && self.last_local_node_id.as_deref() == local_node_id
        {
            return;
        }
        self.last_doc_revision = doc.revision;
        self.last_history_generation = history_generation;
        self.last_attached_version = attached_version;
        self.last_launch_cwd.clone_from(&panel.launch_cwd);
        self.last_local_node_id = local_node_id.map(str::to_owned);
        let roots = local_panel_asset_roots(panel, doc, local_node_id);
        self.cache.set_roots(roots);
    }

    pub(crate) const fn is_rendered_in(&self, frame_index: u64) -> bool {
        self.last_rendered_frame == frame_index
    }

    pub(crate) fn mark_offscreen(&mut self) {
        self.cache.mark_offscreen();
    }

    #[cfg(test)]
    pub(crate) const fn cache(&self) -> &ConversationImageCache {
        &self.cache
    }

    #[cfg(test)]
    pub(crate) fn total_repaint_requests(&self) -> u64 {
        self.cache
            .stats()
            .repaint_requests
            .saturating_add(self.worker_repaint_requests.load(Ordering::Relaxed))
    }
}

impl HorizonApp {
    /// Reconcile per-panel conversation view layout caches after all viewports
    /// have rendered.
    ///
    /// - When `features.conversation_view` is off, drops every view cache.
    /// - When a panel no longer exists, removes its view state.
    /// - When a panel is off-screen, in a non-active workspace, or switched to
    ///   Terminal view, releases its cached galleys while preserving scroll
    ///   offset and measured heights.
    pub(in crate::app) fn reconcile_conversation_views(&mut self) {
        if self.panel_render_caches.conversation_views.is_empty() {
            return;
        }
        if !self.template_config.features.conversation_view {
            self.panel_render_caches.conversation_views.clear();
            return;
        }
        let frame_index = self.panel_render_caches.conversation_frame_index;
        let board = &self.board;
        self.panel_render_caches.conversation_views.retain(|panel_id, view| {
            if view.is_rendered_in(frame_index) {
                return true;
            }
            if board.panel(*panel_id).is_none() {
                return false;
            }
            view.release_layout_cache();
            true
        });
    }

    /// Reconcile per-panel conversation image caches after all viewports have rendered.
    ///
    /// - When `features.conversation_view` is off, drops every cache immediately.
    /// - When a panel no longer exists or switched to Terminal view, drops its cache.
    /// - When a panel is still in Conversation view but was not rendered this frame
    ///   (for example moved off-screen or hidden), releases its GPU textures and
    ///   cancels in-flight worker jobs while retaining probed dimensions.
    pub(in crate::app) fn reconcile_conversation_image_caches(&mut self) {
        if self.panel_render_caches.conversation_image_caches.is_empty() {
            return;
        }
        if !self.template_config.features.conversation_view {
            self.panel_render_caches.conversation_image_caches.clear();
            return;
        }
        let frame_index = self.panel_render_caches.conversation_frame_index;
        let board = &self.board;
        self.panel_render_caches
            .conversation_image_caches
            .retain(|panel_id, state| {
                if state.is_rendered_in(frame_index) {
                    return true;
                }
                let still_conversation = board
                    .panel(*panel_id)
                    .is_some_and(|panel| panel.effective_view(true) == PanelView::Conversation);
                if !still_conversation {
                    return false;
                }
                state.mark_offscreen();
                true
            });
    }
}

/// Result of attempting to render an agent panel's conversation body.
#[derive(Clone, Debug)]
pub(super) enum ConversationBodyOutcome {
    /// No active conversation document is available; render the terminal body.
    Fallback,
    /// The conversation view and composer rendered.
    Rendered {
        clicked: bool,
        composer_actions: Vec<ComposerAction>,
        agent_state: PanelAgentState,
    },
}

#[expect(
    clippy::too_many_arguments,
    reason = "panel body integration receives explicit terminal, worker, composer, image cache, and keyboard context without borrowing HorizonApp"
)]
#[profiling::function]
pub(super) fn show_conversation_body(
    ui: &mut Ui,
    panel: &mut Panel,
    is_focused: bool,
    interactive: bool,
    pointer_interactive: bool,
    conversation_view: &mut ConversationView,
    composer: &mut ComposerWidgetState,
    file_drop_hovered: bool,
    local_node_id: Option<&str>,
    model_catalog: Option<&SyncAgentModelCatalog>,
    model_in_use: Option<&AgentModelInUse>,
    model_change: Option<&ModelChangeState>,
    worker: &ConversationWorker,
    image_caches: &mut HashMap<PanelId, PanelConversationImageCache>,
    image_worker: &ConversationImageWorker,
    embed_opener: &ConversationEmbedOpener,
    repaint_hook: &RepaintHook,
    frame_index: u64,
    why_strip_enabled: bool,
    remote_sync: Option<(&SyncSubscriber, &str, &str)>,
    terminal_scrollbar_bottom_clearance: f32,
    terminal_resize_locked: bool,
    conversation_pty_policy: ConversationPtyPolicy,
    keyboard: TerminalKeyboardContext<'_>,
) -> ConversationBodyOutcome {
    let is_remote = remote_sync.is_some();
    let selected_docs = if let Some((sub, node_id, remote_panel_id)) = remote_sync
        && sub.hub_supports_conversation()
    {
        sub.remote_conversation(node_id, remote_panel_id)
            .and_then(|snap| match snap.status {
                RemoteConversationStatus::Document(doc) => Some((Arc::clone(&doc), doc, snap.stream_epoch, 0)),
                RemoteConversationStatus::Fallback(_) | RemoteConversationStatus::Loading => None,
            })
    } else {
        panel
            .conversation_mut()
            .set_repaint_hook(Some(Arc::clone(repaint_hook)));
        panel.update_conversation(worker, true, true);
        if let Some(delay) = panel.conversation().next_rebuild_delay(Instant::now()) {
            ui.ctx().request_repaint_after(delay);
        }
        super::conversation_paging::select_local_conversation_doc(panel, conversation_view)
            .map(|docs| (docs.tail_doc, docs.render_doc, 0, docs.history_generation))
    };

    let Some((doc, render_doc, remote_stream_epoch, history_generation)) = selected_docs else {
        if composer.has_focus(ui.ctx()) {
            composer.release_focus(ui.ctx());
        }
        return ConversationBodyOutcome::Fallback;
    };

    let body_rect = ui.available_rect_before_wrap();
    let clicked = pointer_interactive && primary_press_inside(ui, body_rect);

    let raw_agent_state = derive_agent_state_with_status(
        Some(&doc),
        panel.conversation().is_process_alive(),
        panel.conversation().is_alternate_screen(),
        panel.agent_status(),
    );
    let now = stop_guard_now(ui.ctx());
    let agent_state = panel.stop_guard().effective_agent_state(
        raw_agent_state,
        panel.agent_status(),
        active_status_text(Some(&doc)),
        now,
    );
    if let Some(due) = panel.stop_guard().next_wake(now) {
        ui.ctx().request_repaint_after(due.saturating_duration_since(now));
    }
    let question = active_question(Some(&doc)).cloned();
    let permission_prompt = active_permission(Some(&doc)).cloned();

    let composer_active = is_focused && interactive;
    let composer_enabled = agent_state.is_live();

    if !composer_active {
        if composer.has_focus(ui.ctx()) {
            composer.release_focus(ui.ctx());
        }
        if composer.model_picker_open() {
            composer.close_model_picker();
        }
    }
    if (!composer_enabled || model_catalog.is_none()) && composer.model_picker_open() {
        composer.close_model_picker();
    }

    let picker_open = composer.model_picker_open();
    let action_button_press_without_focus = !composer.has_focus(ui.ctx())
        && (composer
            .last_stop_button_rect()
            .is_some_and(|rect| primary_press_inside(ui, rect))
            || composer
                .last_send_button_rect()
                .is_some_and(|rect| primary_press_inside(ui, rect))
            || composer
                .last_model_chip_rect()
                .is_some_and(|rect| primary_press_inside(ui, rect)));
    let clicked_composer_body = composer_active
        && pointer_interactive
        && !picker_open
        && !action_button_press_without_focus
        && composer.last_drop_rect().is_some_and(|rect| {
            let band = Rect::from_min_max(
                pos2(body_rect.min.x, (rect.min.y - COMPOSER_TOP_GAP).max(body_rect.min.y)),
                pos2(
                    body_rect.max.x,
                    (rect.max.y + COMPOSER_BOTTOM_MARGIN).min(body_rect.max.y),
                ),
            );
            primary_press_inside(ui, band)
        });
    if clicked_composer_body {
        composer.request_focus();
    }

    let mut conv_options = ConversationViewOptions {
        hide_trailing_question: question.is_some(),
        pointer_interactive,
        history: super::conversation_paging::history_extent_input(panel, is_remote),
        ..ConversationViewOptions::default()
    };
    let id_salt = format!("panel_{}", panel.id.0);
    let composer_kbd_id = conversation_composer::composer_text_edit_id(&id_salt);
    let (composer_inner_x_min, composer_inner_x_max) = composer_inner_horizontal_bounds(body_rect, conv_options.zoom);
    let planned_layout = composer.plan_frame_layout(
        ui,
        ComposerLayoutInput {
            id_salt: &id_salt,
            active: composer_active,
            enabled: composer_enabled,
            panel_height: body_rect.height(),
            composer_width: composer_inner_x_max - composer_inner_x_min,
            file_drop_hovered,
        },
    );
    let reserved_h = clamp_reserved_composer_height(
        planned_layout.predicted_composer_height + COMPOSER_TOP_GAP + COMPOSER_BOTTOM_MARGIN,
        body_rect.height(),
    );
    let split_y = (body_rect.max.y - reserved_h).max(body_rect.min.y);

    let conv_rect = Rect::from_min_max(body_rect.min, pos2(body_rect.max.x, split_y));
    let composer_outer_rect = Rect::from_min_max(pos2(body_rect.min.x, split_y), body_rect.max);
    let why_frame = show_why_strip_row(
        ui,
        panel,
        conversation_view,
        &WhyFrameInput {
            doc: &doc,
            remote_sync,
            remote_stream_epoch,
            agent_state,
            why_strip_enabled,
            body_rect,
            conv_rect,
            is_focused,
            interactive,
            pointer_interactive,
            composer_has_focus: composer.has_focus(ui.ctx()),
        },
    );
    let preserve_composer_focus = why_frame.preserves_composer_focus(composer_active, composer_enabled);
    if preserve_composer_focus {
        composer.request_focus();
    }
    let clicked_composer = clicked_composer_body
        || (composer_active
            && pointer_interactive
            && !picker_open
            && !action_button_press_without_focus
            && primary_press_inside(ui, composer_outer_rect));
    let clicked_composer = clicked_composer && !why_frame.press_in_ui();
    if clicked_composer && !composer.wants_focus() && !composer.has_focus(ui.ctx()) {
        composer.request_focus();
    }

    conv_options.pointer_interactive = pointer_interactive && !why_frame.pointer_in_sheet();
    let terminal_kbd_id = ui.make_persistent_id(("terminal", panel.id.0));
    let focused_widget = ui.memory(egui::Memory::focused);
    let window_focused = ui.input(|input| input.viewport().focused.unwrap_or(true));
    let question_open = matches!(agent_state, PanelAgentState::QuestionOpen(_)) && question.is_some();
    let nav_ctx = NavKeyContext {
        panel_active: is_focused && interactive && window_focused,
        composer_focused: focused_widget == Some(composer_kbd_id),
        model_picker_open: picker_open,
        card_open: permission_prompt.is_some() || question_open,
        other_widget_focused: focused_widget.is_some_and(|id| id != composer_kbd_id && id != terminal_kbd_id),
    };
    let nav_actions = take_conversation_nav_actions(ui.ctx(), nav_ctx);
    if !nav_actions.is_empty() {
        dispatch_conversation_nav_actions(
            nav_actions,
            conversation_view,
            panel,
            worker,
            is_remote,
            NavPageInputs {
                conv_rect: why_frame.list_rect,
                doc: &render_doc,
                options: conv_options,
            },
        );
    }
    conversation_view.mark_rendered_in(frame_index);
    let conv_output = ui
        .scope_builder(
            UiBuilder::new()
                .max_rect(why_frame.list_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                if conversation_view.document_has_embeds_for_generation(&render_doc, history_generation) {
                    if let Some((sub, node_id, remote_panel_id)) = remote_sync {
                        if sub.hub_supports_conversation_pictures() && remote_stream_epoch > 0 {
                            if image_caches
                                .get(&panel.id)
                                .is_some_and(|c| !c.matches_remote(sub, node_id, remote_panel_id, remote_stream_epoch))
                            {
                                image_caches.remove(&panel.id);
                            }
                            let img_state = image_caches.entry(panel.id).or_insert_with(|| {
                                PanelConversationImageCache::new_remote(
                                    sub,
                                    node_id,
                                    remote_panel_id,
                                    remote_stream_epoch,
                                    &render_doc,
                                    repaint_hook,
                                    frame_index,
                                )
                            });
                            img_state.sync_remote_doc_if_changed(remote_stream_epoch, &render_doc);
                            img_state.last_rendered_frame = frame_index;
                            conversation_view.show_with_embed_painter(
                                ui,
                                &render_doc,
                                conv_options,
                                &mut img_state.cache,
                            )
                        } else {
                            // Older peer without `conversation-pictures-v1`: keep the tile.
                            image_caches.remove(&panel.id);
                            conversation_view.show(ui, &render_doc, conv_options)
                        }
                    } else {
                        if image_caches
                            .get(&panel.id)
                            .is_some_and(PanelConversationImageCache::is_remote)
                        {
                            image_caches.remove(&panel.id);
                        }
                        let img_state = image_caches.entry(panel.id).or_insert_with(|| {
                            PanelConversationImageCache::new(
                                panel,
                                &render_doc,
                                history_generation,
                                local_node_id,
                                image_worker,
                                repaint_hook,
                                frame_index,
                            )
                        });
                        img_state.sync_roots_if_changed(panel, &render_doc, history_generation, local_node_id);
                        img_state.last_rendered_frame = frame_index;
                        conversation_view.show_with_embed_painter(ui, &render_doc, conv_options, &mut img_state.cache)
                    }
                } else {
                    image_caches.remove(&panel.id);
                    conversation_view.show(ui, &render_doc, conv_options)
                }
            },
        )
        .inner;

    super::conversation_paging::drive_conversation_paging_post_show(
        ui,
        panel,
        worker,
        conversation_view,
        &render_doc,
        &conv_output,
        is_remote,
    );
    let why_claims_keyboard = why_frame.show_sheet_and_apply_jump(ui, conversation_view);

    if pointer_interactive {
        for action in conv_output.actions {
            match action {
                ConversationAction::LinkClicked(url) => open_terminal_target(ui.ctx(), panel, &url),
                ConversationAction::CopyCode { text, .. } => ui.ctx().copy_text(text),
                ConversationAction::EmbedOpenRequested { asset, .. } => {
                    if remote_sync.is_none() {
                        let roots = image_caches.get(&panel.id).map_or_else(
                            || local_panel_asset_roots(panel, &render_doc, local_node_id),
                            |s| s.cache.roots().clone(),
                        );
                        let _ = image_worker.open_asset(asset, roots, Arc::clone(embed_opener));
                    }
                }
                ConversationAction::ToolRunToggled { .. } | ConversationAction::QuestionOptionChosen { .. } => {}
            }
        }
    }

    let composer_wanted_focus = composer.wants_focus();
    let screen_model_label = panel.conversation().model_info().map(ModelInfo::display_label);
    let combined_model_label = current_label(screen_model_label.as_deref(), model_in_use, model_catalog);
    let model_chip = chip_state(combined_model_label.as_deref(), model_change, model_catalog, now);
    let model_selection =
        model_catalog.map(|cat| effective_selection(combined_model_label.as_deref(), model_change, cat, now));
    let model_change_pending = model_change.is_some_and(ModelChangeState::is_pending);
    let composer_props = ComposerProps {
        id_salt: &id_salt,
        agent_kind: panel.kind.conversation_agent_kind(),
        agent_state: agent_state.composer_agent_state(),
        slash_popup_allowed: agent_state.allows_slash_popup(),
        live_agent: composer_enabled,
        alternate_screen: agent_state == PanelAgentState::AlternateScreen,
        active: composer_active,
        placeholder: None,
        model_label: combined_model_label.as_deref(),
        model_chip: model_chip.as_ref(),
        model_catalog,
        model_selection: model_selection.as_ref(),
        model_change_pending,
        question: question.as_ref(),
        permission_prompt: permission_prompt.as_ref(),
        pasted_image: None,
        file_drop_hovered,
        send_click_blocked: panel.stop_guard().is_send_button_disabled(now),
        enter_submit_blocked: panel.stop_guard().is_enter_submit_blocked(now),
        panel_height: Some(body_rect.height()),
        frame_layout: Some(planned_layout),
    };

    let composer_inner_rect = Rect::from_min_max(
        pos2(composer_inner_x_min, composer_outer_rect.min.y + COMPOSER_TOP_GAP),
        pos2(
            composer_inner_x_max,
            (composer_outer_rect.max.y - COMPOSER_BOTTOM_MARGIN).max(composer_outer_rect.min.y + COMPOSER_TOP_GAP),
        ),
    );

    let composer_output = ui
        .scope_builder(
            UiBuilder::new()
                .max_rect(composer_inner_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(body_rect));
                conversation_composer::show(ui, composer, &composer_props)
            },
        )
        .inner;

    if composer_output.user_edited_text {
        panel.stop_guard_mut().note_user_text_edit();
    }

    if (clicked_composer || preserve_composer_focus)
        && composer_enabled
        && !composer_output.has_focus
        && !composer_output.model_picker_active
    {
        ui.memory_mut(|mem| mem.request_focus(composer_kbd_id));
    }

    if let Some(actual_rect) = composer_output.drop_rect {
        let actual_reserved = clamp_reserved_composer_height(
            actual_rect.height() + COMPOSER_TOP_GAP + COMPOSER_BOTTOM_MARGIN,
            body_rect.height(),
        );
        if composer.should_request_reservation_settle_repaint(reserved_h, actual_reserved) {
            ui.ctx().request_repaint();
        }
    }

    let preserve_copy = ui
        .ctx()
        .plugin::<egui::text_selection::LabelSelectionState>()
        .lock()
        .has_selection();

    let composer_claims_focus = composer_output.has_focus
        || composer_output.model_picker_active
        || composer_output.focus_released
        || clicked_composer
        || preserve_composer_focus
        || (is_focused && interactive && agent_state.is_live() && composer_wanted_focus);
    let composer_has_panel_focus = is_focused && (composer_output.has_focus || composer_claims_focus);
    let terminal_active = is_focused && !composer_claims_focus && !why_claims_keyboard && permission_prompt.is_none();
    let terminal_interactive = interactive && terminal_active;
    let filtered_keyboard_events = filter_terminal_nav_key_events(keyboard.keyboard_events);
    let terminal_keyboard = match filtered_keyboard_events.as_deref() {
        Some(filtered) => TerminalKeyboardContext {
            keyboard_events: filtered,
            primary_selection: keyboard.primary_selection,
            clipboard_images: keyboard.clipboard_images,
            local_ssh_reconnect_enabled: keyboard.local_ssh_reconnect_enabled,
            reconnect_requested: keyboard.reconnect_requested,
            input_blocked: keyboard.input_blocked,
            input_blocked_triggered: keyboard.input_blocked_triggered,
            predictive_echo_now: keyboard.predictive_echo_now,
            pasted_path_out: keyboard.pasted_path_out,
        },
        None => keyboard,
    };
    TerminalView::new(panel, None, terminal_scrollbar_bottom_clearance)
        .with_resize_locked(terminal_resize_locked)
        .with_conversation_pty_policy(conversation_pty_policy)
        .sync_for_conversation_view(
            ui,
            body_rect.size(),
            ConversationTerminalSync {
                is_active_panel: terminal_active,
                composer_has_panel_focus,
                interactive: terminal_interactive,
                preserve_copy_for_selection: preserve_copy,
            },
            terminal_keyboard,
        );

    if composer_has_panel_focus {
        let target_id = egui::Id::unique(("native_image_paste_target", ui.ctx().viewport_id()));
        ui.ctx()
            .data_mut(|data| data.insert_temp(target_id, (panel.id, composer_kbd_id)));
    }

    ConversationBodyOutcome::Rendered {
        clicked: clicked || why_frame.press_in_ui(),
        composer_actions: composer_output.actions,
        agent_state,
    }
}

fn is_conversation_nav_terminal_event(event: &TerminalInputEvent) -> bool {
    match &event.event {
        egui::Event::Key { key, modifiers, .. } => classify_nav_key(*key, *modifiers).is_some(),
        _ => event
            .standalone_functional_key()
            .is_some_and(|(functional_key, _, _, modifiers, _)| {
                let mapped = match functional_key {
                    KittyFunctionalKey::KpPageUp => egui::Key::PageUp,
                    KittyFunctionalKey::KpPageDown => egui::Key::PageDown,
                    KittyFunctionalKey::KpHome => egui::Key::Home,
                    KittyFunctionalKey::KpEnd => egui::Key::End,
                    _ => return false,
                };
                classify_nav_key(mapped, modifiers).is_some()
            }),
    }
}

fn filter_terminal_nav_key_events(events: &[TerminalInputEvent]) -> Option<Vec<TerminalInputEvent>> {
    if !events.iter().any(is_conversation_nav_terminal_event) {
        return None;
    }
    Some(
        events
            .iter()
            .filter(|event| !is_conversation_nav_terminal_event(event))
            .cloned()
            .collect(),
    )
}

fn primary_press_inside(ui: &Ui, rect: Rect) -> bool {
    let from_global = ui.ctx().layer_transform_from_global(ui.layer_id());
    ui.input(|input| {
        input.events.iter().any(|event| {
            matches!(
                event,
                egui::Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    ..
                } if rect.contains(from_global.map_or(*pos, |transform| transform * *pos))
            )
        })
    })
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use horizon_core::{Panel, PanelContent, PanelId, PanelKind, RuntimeState, StartupDecision, Terminal};
    use tempfile::TempDir;

    use crate::app::HorizonApp;
    use crate::app::test_support::{
        fixture_config, raw_input, run_app_frame_with_input, test_app_with_config_and_startup,
    };

    fn add_static_agent_panel(app: &mut HorizonApp, replay: &[u8], cwd: std::path::PathBuf, pos: [f32; 2]) -> PanelId {
        let ws = app
            .board
            .active_workspace
            .unwrap_or_else(|| app.board.create_workspace("tide-pool"));
        let terminal = Terminal::new_static(40, 120, 2000, false, replay, false);
        let next_id = app.board.panels.iter().map(|p| p.id.0).max().unwrap_or(0) + 1;
        let panel_id = PanelId(next_id);
        let mut panel = Panel::from_content(panel_id, ws, PanelKind::Claude, PanelContent::Terminal(terminal));
        panel.launch_cwd = Some(cwd);
        panel.layout.position = pos;
        panel.layout.size = [620.0, 480.0];
        app.board.panels.push(panel);
        app.board.workspace_mut(ws).expect("workspace").add_panel(panel_id);
        app.board.focus(panel_id);
        panel_id
    }

    fn wait_for_doc(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let _ = run_app_frame_with_input(ctx, app, raw_input([1440.0, 960.0], None));
            if app
                .board
                .panel(panel_id)
                .is_some_and(|panel| panel.conversation().current().is_some())
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out waiting for conversation document");
    }

    #[test]
    fn desktop_conversation_image_cache_tracks_local_node_id_upload_scope() {
        let work_dir = TempDir::new().expect("work_dir");
        let mut config = fixture_config();
        config.features.conversation_view = true;
        config.sync.node_id = "tide-home-1".into();
        let (_temp, ctx, mut app) = test_app_with_config_and_startup(
            &config,
            StartupDecision::Ephemeral {
                runtime_state: Box::new(RuntimeState::default()),
            },
        );

        let transcript_a = "\u{276f} Inspect chart\r\n\r\n\u{23fa} Here it is:\r\n  ![chart](chart-a.png)\r\n";
        let transcript_b = "\u{276f} Inspect chart\r\n\r\n\u{23fa} Here it is:\r\n  ![chart](chart-b.png)\r\n";
        let panel_a = add_static_agent_panel(
            &mut app,
            transcript_a.as_bytes(),
            work_dir.path().to_path_buf(),
            [40.0, 40.0],
        );
        let panel_b = add_static_agent_panel(
            &mut app,
            transcript_b.as_bytes(),
            work_dir.path().to_path_buf(),
            [700.0, 40.0],
        );
        wait_for_doc(&ctx, &mut app, panel_a);
        wait_for_doc(&ctx, &mut app, panel_b);
        let _ = run_app_frame_with_input(&ctx, &mut app, raw_input([1440.0, 960.0], None));

        let local_id_a = app.board.panel(panel_a).expect("panel a").local_id.clone();
        let local_id_b = app.board.panel(panel_b).expect("panel b").local_id.clone();
        assert_ne!(local_id_a, local_id_b);

        let scope_a = app
            .panel_render_caches
            .conversation_image_caches
            .get(&panel_a)
            .expect("cache a")
            .cache()
            .roots()
            .panel_upload
            .clone()
            .expect("panel a upload scope");
        let scope_b = app
            .panel_render_caches
            .conversation_image_caches
            .get(&panel_b)
            .expect("cache b")
            .cache()
            .roots()
            .panel_upload
            .clone()
            .expect("panel b upload scope");
        assert_eq!(scope_a.node_id(), "tide-home-1");
        assert_eq!(scope_a.panel_id(), local_id_a);
        assert_eq!(scope_b.node_id(), "tide-home-1");
        assert_eq!(scope_b.panel_id(), local_id_b);

        app.template_config.sync.node_id = "tide-home-2".into();
        let _ = run_app_frame_with_input(&ctx, &mut app, raw_input([1440.0, 960.0], None));
        let updated_scope_a = app
            .panel_render_caches
            .conversation_image_caches
            .get(&panel_a)
            .expect("cache a after node rename")
            .cache()
            .roots()
            .panel_upload
            .clone()
            .expect("updated upload scope");
        assert_eq!(updated_scope_a.node_id(), "tide-home-2");
        assert_eq!(updated_scope_a.panel_id(), local_id_a);
    }
}
