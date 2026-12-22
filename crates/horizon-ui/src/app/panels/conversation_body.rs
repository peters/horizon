//! Conversation-view body integration for an agent panel.
//!
//! Feeds the panel's [`horizon_core::ConversationSource`] on the shared worker,
//! renders [`crate::conversation_view::ConversationView`] above the mounted
//! [`crate::conversation_composer`] widget, lazily attaches a per-panel
//! [`PanelConversationImageCache`] backed by the application's shared
//! [`ConversationImageWorker`] only when the document contains embeds, keeps
//! the underlying PTY resized, routes link clicks, code copies, and embed opens
//! through the application's existing paths, and returns pure-data
//! [`ComposerAction`]s for execution outside paint.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use alacritty_terminal::term::TermMode;
use egui::{Align, Layout, Rect, Ui, UiBuilder, pos2};
use horizon_conversation::{
    Block, BlockBody, ComposerAction, ComposerAttachment, ConversationDocument, QuestionCardForm,
};
use horizon_core::agent_work::AgentModelInUse;
use horizon_core::conversation_assets::ConversationImageWorker;
use horizon_core::sync::{RemoteConversationSnapshot, RemoteConversationStatus, SyncAgentModelCatalog, SyncSubscriber};
use horizon_core::{
    AgentProcessLife, ConversationFallback, ConversationFindWorker, ConversationWorker, ModelChangeState,
    ModelSwitchComposerGate, Panel, PanelAgentState, PanelId, RepaintHook, Terminal, active_permission,
    active_question, active_status_text, derive_agent_state_with_status,
};

use super::super::panel_chrome::view_toggle::remote_fallback;
use super::super::sync::SyncController;
use super::super::sync::file_download::{
    AutoSaveCandidate, ConversationFileDownloads, PendingSentFileAction, mirrored_sent_files_supported,
};
use super::super::{HorizonApp, conversation_composer::native_paste_pending};
use super::conversation_find::{self, ConversationFindState, FindPaintSummary, FindPreShowInput};
use super::conversation_why::{PreparedConversationDoc, WhyFrameInput, WhyGoalFrame, show_why_strip_row};
use crate::conversation_composer::{self, ComposerLayoutInput, ComposerWidgetState, FieldText};
use crate::conversation_view::style::{ViewColumns, ViewPlacement};
use crate::conversation_view::{
    ConversationView, ConversationViewOptions, NavPageInputs, dispatch_conversation_nav_actions,
    take_conversation_nav_actions,
};
use crate::terminal_widget::stop_guard_now;
use crate::terminal_widget::{ConversationPtyPolicy, ConversationTerminalSync, TerminalKeyboardContext, TerminalView};

mod composer;
mod images;
mod input;
mod kept_draft;
mod pending;

use composer::{
    COMPOSER_BOTTOM_MARGIN, COMPOSER_TOP_GAP, ComposerShowInput, clamp_reserved_composer_height,
    composer_inner_horizontal_bounds, show_conversation_composer,
};
pub(crate) use images::{
    ConversationEmbedOpener, PanelComposerAttachmentImageCache, PanelConversationImageCache,
    default_conversation_embed_opener,
};
use images::{resolve_composer_attachment_thumbs, show_conversation_list_with_images};
pub(super) use input::primary_press_inside as primary_press_inside_rect;
use input::{filter_terminal_nav_key_events, handle_conversation_actions, primary_press_inside};
pub(super) use kept_draft::{DockedComposerFrame, FallbackComposer, FallbackComposerInput, show_fallback_composer};

/// The document and the home state that can veto a write must come from one snapshot.
pub(in crate::app) struct ConversationInput {
    pub(in crate::app) document: Option<Arc<ConversationDocument>>,
    pub(in crate::app) inactive: Option<PanelAgentState>,
}

pub(in crate::app) fn current_conversation_input(
    panel: &Panel,
    sync: &SyncController,
    panel_id: PanelId,
) -> ConversationInput {
    if let Some((node_id, remote_panel_id)) = sync.remote_panel_key(panel_id)
        && let Some(sub) = sync.subscriber()
        && sub.hub_supports_conversation()
    {
        let snapshot = sub.remote_conversation(&node_id, &remote_panel_id);
        let fallback = remote_fallback(snapshot.as_ref());
        return ConversationInput {
            document: snapshot.and_then(|snap| match snap.status {
                RemoteConversationStatus::Document(doc) => Some(doc),
                RemoteConversationStatus::Fallback(_) | RemoteConversationStatus::Loading => None,
            }),
            inactive: inactive_mirror_state(fallback),
        };
    }
    ConversationInput {
        document: panel.conversation().current(),
        inactive: None,
    }
}

pub(in crate::app) fn current_conversation_doc(
    panel: &Panel,
    sync: &SyncController,
    panel_id: PanelId,
) -> Option<Arc<ConversationDocument>> {
    current_conversation_input(panel, sync, panel_id).document
}

pub(in crate::app) fn queued_questions_are_current(
    board: &horizon_core::Board,
    sync: &SyncController,
    panel_id: PanelId,
    composer: &ComposerWidgetState,
    doc: Option<&ConversationDocument>,
) -> bool {
    let Some(doc) = doc else {
        return false;
    };
    let Some(Block {
        id,
        body: BlockBody::Question(question),
    }) = doc.blocks.last()
    else {
        return false;
    };
    if let Some((node, remote)) = sync.remote_panel_key(panel_id) {
        return !sync.is_remote_model_read_only(&node)
            && sync
                .subscriber()
                .and_then(|sub| sub.queued_question_generation(&node, &remote, doc))
                .is_some_and(|generation| composer.can_open_questions(*id, generation, question));
    }
    !sync.is_mirror_panel(panel_id)
        && composer.can_open_questions(*id, 0, question)
        && board.panel(panel_id).is_some_and(|panel| {
            panel
                .terminal()
                .is_some_and(|terminal| panel.conversation().is_settled(terminal))
        })
}

/// Resolve `(process_life, alternate_screen)` for a conversation panel.
///
/// When `conversation-v1` streams a remote document from the home, the home
/// publisher only emits `Document` for a live, non-alt-screen agent (an exited
/// or alternate-screen agent emits `ConversationFallback` instead).
fn panel_process_life_and_alt_screen(
    panel: &Panel,
    remote_conversation_with_doc: bool,
    prefer_terminal: bool,
) -> (AgentProcessLife, bool) {
    if remote_conversation_with_doc {
        return (AgentProcessLife::Alive, false);
    }
    if prefer_terminal && let Some(terminal) = panel.terminal() {
        return (
            AgentProcessLife::from_terminal(terminal),
            terminal.mode().contains(TermMode::ALT_SCREEN),
        );
    }
    (
        panel.conversation().process_life(),
        panel.conversation().is_alternate_screen(),
    )
}

/// A mirror's terminal grid can lag the conversation stream during an exit or restart.
fn inactive_mirror_state(remote: Option<ConversationFallback>) -> Option<PanelAgentState> {
    match remote {
        Some(ConversationFallback::AgentExited) => Some(PanelAgentState::Exited),
        Some(ConversationFallback::NotBuiltYet | ConversationFallback::Unavailable) => Some(PanelAgentState::Starting),
        _ => None,
    }
}

/// Derive the live effective [`PanelAgentState`] for `panel_id` at `now`,
/// using the synced remote document for away panels and the local source for
/// local panels.
pub(in crate::app) fn live_panel_agent_state_from_board(
    board: &horizon_core::Board,
    sync: &SyncController,
    panel_id: PanelId,
    now: Instant,
) -> Option<PanelAgentState> {
    let panel = board.panel(panel_id)?;
    let remote_conversation_active = sync.remote_panel_key(panel_id).is_some()
        && sync.subscriber().is_some_and(SyncSubscriber::hub_supports_conversation);
    let input = current_conversation_input(panel, sync, panel_id);
    if let Some(state) = input.inactive {
        return Some(state);
    }
    let current_doc = input.document;
    let (process_life, alternate_screen) =
        panel_process_life_and_alt_screen(panel, remote_conversation_active && current_doc.is_some(), true);
    let raw_state = derive_agent_state_with_status(
        current_doc.as_deref(),
        process_life,
        alternate_screen,
        panel.agent_status(),
    );
    Some(panel.stop_guard().effective_agent_state(
        raw_state,
        panel.agent_status(),
        active_status_text(current_doc.as_deref()),
        now,
    ))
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
        self.reconcile_conversation_finds();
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
}

/// Result of attempting to render an agent panel's conversation body.
#[derive(Clone, Debug)]
pub(super) enum ConversationBodyOutcome {
    /// No active conversation document is available; render the terminal body
    /// and let [`show_fallback_composer`] decide what the composer does.
    Fallback(Option<ConversationFallback>),
    /// The conversation view and composer rendered.
    Rendered {
        clicked: bool,
        composer_actions: Vec<ComposerAction>,
        sent_file_actions: Vec<PendingSentFileAction>,
        auto_save_candidates: Vec<AutoSaveCandidate>,
        preview_attachment: Option<ComposerAttachment>,
        agent_state: PanelAgentState,
    },
}

/// A composed document replaces the prepared tail. Otherwise Find still searches the
/// prepared tail, even if a newer revision arrived after the panel head was drawn.
pub(super) fn remote_find_skips_history(
    prepared: &PreparedConversationDoc,
    latest: Option<&RemoteConversationSnapshot>,
) -> bool {
    if let PreparedConversationDoc::RemoteSnapshot(Some(tail)) = prepared
        && latest.is_none_or(|snap| snap.history_document.is_none())
    {
        return tail.tail_omits_older;
    }
    latest.is_some_and(|snap| snap.has_more_above || snap.history_hole_line().is_some())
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
    find_state: &mut ConversationFindState,
    composer: &mut ComposerWidgetState,
    sending: Option<&horizon_conversation::ComposerDraft>,
    file_drop_hovered: bool,
    local_node_id: Option<&str>,
    model_catalog: Option<&SyncAgentModelCatalog>,
    model_in_use: Option<&AgentModelInUse>,
    model_change: Option<&ModelChangeState>,
    model_read_only: bool,
    reply_in_bar: bool,
    worker: &ConversationWorker,
    find_worker: &ConversationFindWorker,
    image_caches: &mut HashMap<PanelId, PanelConversationImageCache>,
    composer_image_caches: &mut HashMap<PanelId, PanelComposerAttachmentImageCache>,
    image_worker: &ConversationImageWorker,
    embed_opener: &ConversationEmbedOpener,
    repaint_hook: &RepaintHook,
    frame_index: u64,
    why_goal: WhyGoalFrame,
    started_with: Option<&str>,
    remote_sync: Option<(&SyncSubscriber, &str, &str)>,
    sent_file_downloads: &mut ConversationFileDownloads,
    auto_save_files_enabled: bool,
    terminal_scrollbar_bottom_clearance: f32,
    terminal_resize_locked: bool,
    conversation_pty_policy: ConversationPtyPolicy,
    keyboard: TerminalKeyboardContext<'_>,
) -> ConversationBodyOutcome {
    const SUMMARY_LINE: f32 = 18.0;
    let is_remote = remote_sync.is_some();
    let display = remote_sync
        .and_then(|(sub, node, remote)| ConversationView::remote_display(Some(conversation_view), sub, node, remote));
    let remote_conversation_active = display.as_ref().is_some_and(|page| page.live);
    let offline_page = display.as_ref().is_some_and(|page| !page.live);
    let remote_snap = display.and_then(|page| page.snapshot);
    let prepared = if offline_page
        || (!remote_conversation_active && matches!(why_goal.prepared_doc, PreparedConversationDoc::RemoteSnapshot(_)))
    {
        PreparedConversationDoc::Unchecked
    } else {
        why_goal.prepared_doc
    };
    let remote_history_unsearched = remote_sync.map(|_| remote_find_skips_history(&prepared, remote_snap.as_ref()));
    let selected_docs = match prepared {
        PreparedConversationDoc::RemoteSnapshot(snap) => snap.map(|prepared| {
            let (render_doc, history_generation) = remote_snap.as_ref().map_or_else(
                || (Arc::clone(&prepared.doc), 0),
                |rs| {
                    (
                        rs.history_document.clone().unwrap_or_else(|| Arc::clone(&prepared.doc)),
                        rs.history_generation,
                    )
                },
            );
            (
                prepared.doc,
                render_doc,
                prepared.stream_epoch,
                prepared.full_generation,
                prepared.unobserved_since,
                history_generation,
            )
        }),
        PreparedConversationDoc::LocalUpdated => {
            super::conversation_paging::select_local_conversation_doc(panel, conversation_view)
                .map(|docs| (docs.tail_doc, docs.render_doc, 0, 0, None, docs.history_generation))
        }
        PreparedConversationDoc::Unchecked => {
            if let Some(rs) = remote_snap.as_ref() {
                match &rs.status {
                    RemoteConversationStatus::Document(doc) => Some((
                        Arc::clone(doc),
                        rs.history_document.clone().unwrap_or_else(|| Arc::clone(doc)),
                        rs.stream_epoch,
                        rs.full_generation,
                        rs.unobserved_since,
                        rs.history_generation,
                    )),
                    RemoteConversationStatus::Fallback(_) | RemoteConversationStatus::Loading => None,
                }
            } else if remote_conversation_active {
                None
            } else {
                panel
                    .conversation_mut()
                    .set_repaint_hook(Some(Arc::clone(repaint_hook)));
                panel.update_conversation(worker, true, true);
                super::conversation_paging::select_local_conversation_doc(panel, conversation_view)
                    .map(|docs| (docs.tail_doc, docs.render_doc, 0, 0, None, docs.history_generation))
            }
        }
    };
    if !remote_conversation_active && let Some(delay) = panel.conversation().next_rebuild_delay(Instant::now()) {
        ui.ctx().request_repaint_after(delay);
    }

    composer.take_back_refused(ui.ctx(), native_paste_pending(ui.ctx(), panel.id), remote_sync);
    let Some((
        doc,
        render_doc,
        remote_stream_epoch,
        remote_full_generation,
        remote_unobserved_since,
        history_generation,
    )) = selected_docs
    else {
        // The open form can switch an away panel to the terminal fallback.
        composer.set_question_block(None, 0);
        // Carry the state used for this frame instead of reading the subscriber again for the draft.
        let remote = remote_conversation_active
            .then(|| remote_fallback(remote_snap.as_ref()).unwrap_or(ConversationFallback::NotBuiltYet));
        return ConversationBodyOutcome::Fallback(remote);
    };
    composer.leave_fallback();
    let now = stop_guard_now(ui.ctx());
    let auto_save_candidates = if let Some((sub, node_id, remote_panel_id)) = remote_sync
        && remote_conversation_active
    {
        let supported = mirrored_sent_files_supported(remote_sync, remote_stream_epoch);
        let outcome = sent_file_downloads.observe_painted_document(
            panel.id,
            auto_save_files_enabled,
            supported,
            remote_stream_epoch,
            remote_full_generation,
            remote_unobserved_since,
            &doc,
            now,
        );
        if outcome.mark_observed {
            sub.mark_conversation_observed(node_id, remote_panel_id, remote_stream_epoch, doc.revision);
        }
        outcome.candidates
    } else {
        Vec::new()
    };

    let body_rect = ui.available_rect_before_wrap();
    let clicked = pointer_interactive && primary_press_inside(ui, body_rect);

    let (process_life, alternate_screen) =
        panel_process_life_and_alt_screen(panel, remote_conversation_active, offline_page);
    let raw_agent_state =
        derive_agent_state_with_status(Some(&doc), process_life, alternate_screen, panel.agent_status());
    let model_change_pending = model_change.is_some_and(ModelChangeState::is_pending);
    let switch_gate = ModelSwitchComposerGate::derive(raw_agent_state, model_change_pending);
    let status_text = active_status_text(Some(&doc));
    let agent_state =
        panel
            .stop_guard()
            .effective_agent_state(switch_gate.view_state, panel.agent_status(), status_text, now);
    let raw_effective_state =
        panel
            .stop_guard()
            .effective_agent_state(raw_agent_state, panel.agent_status(), status_text, now);
    // The agent works behind the card of waiting questions: the composer shows Stop.
    let stop_behind_card =
        status_text.is_some() && agent_state == PanelAgentState::QuestionOpen(QuestionCardForm::Queued);
    let (notice, next_change) =
        composer
            .deliveries
            .notice(panel.terminal().map(Terminal::instance_id), remote_sync, sending, now);
    if let Some(due) = panel.stop_guard().next_wake(now).into_iter().chain(next_change).min() {
        ui.ctx().request_repaint_after(due.saturating_duration_since(now));
    }
    let question = (!switch_gate.block_composer_writes)
        .then(|| active_question(Some(&doc)).cloned())
        .flatten();
    let queued = question
        .as_ref()
        .is_some_and(|q| QuestionCardForm::from_question(q) == QuestionCardForm::Queued);
    let generation = if let Some((sub, node, remote)) = remote_sync.filter(|_| queued) {
        sub.queued_question_generation(node, remote, &doc)
    } else {
        Some(0)
    };
    let model_read_only = offline_page || model_read_only || generation.is_none();
    composer.set_question_block(
        question.as_ref().and_then(|_| doc.blocks.last().map(|block| block.id)),
        generation.unwrap_or(0),
    );
    composer.refresh_opening_questions(ui.ctx(), now);
    let permission_prompt = (!switch_gate.block_composer_writes)
        .then(|| active_permission(Some(&doc)).cloned())
        .flatten();

    let composer_active = is_focused && interactive && !reply_in_bar;
    let composer_enabled = agent_state.is_live() && !reply_in_bar;

    if !composer_active {
        if composer.has_focus(ui.ctx()) || composer.wants_terminal_keys() {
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
    let remote_history_supported = remote_sync.is_some_and(|(sub, _, _)| sub.hub_supports_conversation_history());
    let history_paging_supported = super::conversation_paging::history_paging_supported_for_panel(
        is_remote,
        remote_history_supported,
        remote_snap.as_ref(),
    ) && (is_remote || !panel.conversation().reply_continues_from_above());
    let mut conv_options = ConversationViewOptions {
        zoom: panel.conversation_text_size().factor(),
        hide_trailing_question: question.is_some(),
        pointer_interactive,
        history: super::conversation_paging::history_extent_input(panel, remote_snap.as_ref(), is_remote),
        history_paging_supported,
        history_start: super::conversation_paging::history_start_for_panel(panel, is_remote),
        lane_rows: why_goal.why_strip_enabled,
        ..ConversationViewOptions::default()
    };
    let id_salt = format!("panel_{}", panel.id.0);
    let composer_kbd_id = conversation_composer::composer_text_edit_id(&id_salt);
    let conv_columns =
        ViewColumns::for_view(body_rect.width(), conv_options.zoom).placed(ViewPlacement::of(ui.ctx(), body_rect));
    conv_options.columns = Some(conv_columns);
    let field_text = FieldText::for_body_size(conv_columns.layout.body_size, ui.ctx().pixels_per_point());
    let (composer_inner_x_min, composer_inner_x_max) = composer_inner_horizontal_bounds(body_rect, &conv_columns);
    let question_open = matches!(agent_state, PanelAgentState::QuestionOpen(_)) && question.is_some();
    let card_open = permission_prompt.is_some() || question_open;
    // A waiting preview leaves the ordinary field in charge. An open form owns its keys.
    let message_field = match agent_state {
        PanelAgentState::WaitingForInput | PanelAgentState::Working => !card_open,
        PanelAgentState::QuestionOpen(QuestionCardForm::Queued) => queued && permission_prompt.is_none(),
        _ => false,
    };
    let window_focused = ui.input(|input| input.viewport().focused.unwrap_or(true));
    let panel_active = is_focused && interactive && window_focused;
    let find_escape = panel_active
        && conversation_find::handle_find_shortcuts(ui, find_state, conversation_view, composer, panel.id, find_worker);
    let editor_height = if find_state.is_open() && !card_open && question.is_none() && !reply_in_bar {
        let summary_line = why_goal.resolved_summary.is_some().then_some(SUMMARY_LINE);
        conversation_find::editor_height(body_rect, summary_line, field_text.line_height)
    } else {
        body_rect.height()
    };
    if clicked_composer_body
        && !card_open
        && !find_state.is_open()
        && !conversation_view.why_strip().is_open()
        && !composer.wants_focus()
        && !composer.has_focus(ui.ctx())
    {
        composer.request_focus();
    }
    let mut planned_layout = composer.plan_frame_layout(
        ui,
        ComposerLayoutInput {
            id_salt: &id_salt,
            active: composer_active,
            enabled: composer_enabled,
            panel_height: editor_height,
            composer_width: composer_inner_x_max - composer_inner_x_min,
            file_drop_hovered,
            field_text,
            outer_margin: COMPOSER_TOP_GAP + COMPOSER_BOTTOM_MARGIN,
            card_open,
        },
    );
    if reply_in_bar {
        // A document can arrive after the fallback bar was drawn. Keep one
        // editor this frame and lay out the Full access composer next frame.
        if !keyboard.input_blocked {
            ui.ctx().request_repaint();
        }
        composer.reserve_only_question(&mut planned_layout, COMPOSER_TOP_GAP + COMPOSER_BOTTOM_MARGIN);
    }
    let reserved_h = if reply_in_bar && !card_open {
        0.0
    } else {
        clamp_reserved_composer_height(
            planned_layout.predicted_composer_height + COMPOSER_TOP_GAP + COMPOSER_BOTTOM_MARGIN,
            body_rect.height(),
        )
    };
    let search_alone = reserved_h > editor_height;
    let reserved_h = if search_alone { 0.0 } else { reserved_h };
    let sheet_was_open = conversation_view.why_strip().is_open();
    let mut split_y = (body_rect.max.y - reserved_h).max(body_rect.min.y);
    if message_field
        && question.is_none()
        && !reply_in_bar
        && !composer.recovery_stash().is_some()
        && !sheet_was_open
        && !find_state.is_open()
        && why_goal.resolved_summary.is_some()
    {
        // Leave room for accents and descenders in the 13-point quote.
        let room = split_y - super::layout::panel_head_band_top(body_rect);
        if room < SUMMARY_LINE {
            let needed = (SUMMARY_LINE - room).min(COMPOSER_BOTTOM_MARGIN);
            let minimum = planned_layout.minimum_editor_height(ui, composer.submit_error());
            // A new notice can exceed the current estimate. Let the editor settle first.
            if minimum <= planned_layout.predicted_composer_height {
                let height = clamp_reserved_composer_height((reserved_h - needed).max(minimum), body_rect.height());
                split_y = body_rect.max.y - height;
            }
        }
    }

    let conv_rect = Rect::from_min_max(body_rect.min, pos2(body_rect.max.x, split_y));
    let composer_outer_rect = Rect::from_min_max(pos2(body_rect.min.x, split_y), body_rect.max);
    // A very short viewport can fall entirely inside the gap between messages.
    let mut why_rect = conv_rect;
    if search_alone && !sheet_was_open && editor_height < field_text.line_height {
        why_rect.max.y = (super::layout::panel_head_band_top(body_rect) + SUMMARY_LINE).min(conv_rect.bottom());
    }
    let why_frame = show_why_strip_row(
        ui,
        panel,
        conversation_view,
        WhyFrameInput {
            doc: &doc,
            remote_sync,
            remote_stream_epoch,
            agent_state,
            resolved_summary: why_goal.resolved_summary,
            started_with,
            body_rect,
            conv_rect: why_rect,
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
    let clicked_composer = (clicked_composer_body && !find_state.is_open())
        || (composer_active
            && pointer_interactive
            && !picker_open
            && !action_button_press_without_focus
            && primary_press_inside(ui, composer_outer_rect));
    let clicked_composer = clicked_composer && !why_frame.press_in_ui() && !search_alone;
    if clicked_composer && !composer.wants_focus() && !composer.has_focus(ui.ctx()) {
        composer.request_focus();
    }

    conv_options.pointer_interactive = pointer_interactive && !why_frame.pointer_in_sheet();
    let terminal_kbd_id = ui.make_persistent_id(("terminal", panel.id.0));
    let queued = pending::live_previews(
        &doc,
        process_life == AgentProcessLife::Alive && !alternate_screen,
        is_remote,
        remote_snap.as_ref(),
        remote_stream_epoch,
    );
    let sending = notice.as_ref().filter(|_| composer_enabled && !card_open);
    let find_in = FindPreShowInput::new(
        panel,
        &render_doc,
        history_generation,
        remote_stream_epoch,
        body_rect,
        Rect::from_min_max(why_frame.list_rect.min, conv_rect.max),
        why_frame.strip_bottom_y(),
        panel_active,
        pointer_interactive,
        remote_history_unsearched,
        conv_options,
        find_worker,
        repaint_hook,
    );
    // A close click can leave the search bar visible for this frame.
    let find_was_open = find_state.is_open();
    let mut find_pre = conversation_find::run_find_pre_show(ui, find_state, composer, &find_in, find_escape);
    if why_frame.strip_bottom_y().is_none() && !find_was_open && !find_state.is_open() {
        conv_options.status_top_padding = horizon_core::PANEL_BODY_PADDING;
    }
    if search_alone {
        composer.yield_to_prompt(ui.ctx());
        if panel_active && !find_state.is_open() {
            composer.request_focus();
        }
    }
    let list_rect = pending::show(
        ui,
        ui.scope_id()
            .with(("pending_messages", panel.id.0, remote_stream_epoch)),
        find_pre.list_rect,
        &conv_columns,
        queued,
        conv_options.pointer_interactive,
    );
    find_pre.list_rect = list_rect;
    if find_state.is_open() && render_doc.status.is_some() {
        let metrics = crate::conversation_view::style::ConversationMetrics::for_columns(
            &conv_columns,
            crate::theme::current_theme(),
        );
        conv_options.show_status_line = list_rect.height() >= metrics.status_height + metrics.body_line_height;
    }
    let nav_ctx = conversation_find::build_nav_key_context(
        ui,
        panel.id,
        panel_active,
        composer_kbd_id,
        terminal_kbd_id,
        picker_open,
        card_open,
        &find_pre,
    );
    let nav_actions = take_conversation_nav_actions(ui.ctx(), nav_ctx);
    if !nav_actions.is_empty() {
        dispatch_conversation_nav_actions(
            nav_actions,
            conversation_view,
            panel,
            worker,
            is_remote,
            NavPageInputs {
                conv_rect: find_pre.list_rect,
                doc: &render_doc,
                options: conv_options,
            },
        );
    }
    if !is_remote {
        super::conversation_reading::restore_reading_position(panel, conversation_view, &render_doc);
    }
    conversation_view.mark_rendered_in(frame_index);
    let active_query = conversation_find::active_find_query(find_state);
    let (mut find_paint, find_marks) =
        conversation_find::prepare_find_render(find_state, active_query.as_ref(), find_pre.list_rect);
    let conv_output = ui
        .scope_builder(
            UiBuilder::new()
                .max_rect(find_pre.list_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                show_conversation_list_with_images(
                    ui,
                    panel,
                    conversation_view,
                    &render_doc,
                    conv_options,
                    history_generation,
                    local_node_id,
                    image_caches,
                    image_worker,
                    repaint_hook,
                    frame_index,
                    remote_sync,
                    if offline_page { 0 } else { remote_stream_epoch },
                    sent_file_downloads,
                    find_paint.as_mut(),
                    find_marks,
                )
            },
        )
        .inner;
    let find_summary = find_paint
        .as_ref()
        .map(|paint| FindPaintSummary::from_paint(paint, panel.layout.size));
    conversation_find::finish_find_post_show(ui, find_state, conversation_view, &conv_output, find_summary);

    if remote_conversation_active && let Some((sub, _, _)) = remote_sync {
        conversation_view.note_painted_history(sub, remote_snap.as_ref(), &render_doc);
    }
    if !offline_page {
        super::conversation_paging::drive_conversation_paging_post_show(
            ui,
            panel,
            worker,
            conversation_view,
            &render_doc,
            &conv_output,
            remote_sync,
            find_state.hold_older_pages(),
        );
    }
    if !is_remote {
        super::conversation_reading::record_reading_position(panel, &render_doc, &conv_output);
    }
    let sent_file_actions = if pointer_interactive {
        let mut actions = conv_output.actions;
        if offline_page {
            actions.retain(|action| matches!(action, crate::conversation_view::ConversationAction::CopyCode { .. }));
        }
        handle_conversation_actions(
            ui,
            panel,
            actions,
            is_remote,
            remote_stream_epoch,
            &render_doc,
            local_node_id,
            image_caches,
            image_worker,
            embed_opener,
        )
    } else {
        Vec::new()
    };

    let attachment_thumbs = resolve_composer_attachment_thumbs(
        ui,
        panel.id,
        &composer.draft.attachments,
        composer_image_caches,
        image_worker,
        repaint_hook,
        frame_index,
    );
    let editor_active = composer_active && !keyboard.input_blocked && !search_alone;
    let draft_keys = editor_active && (!composer.wants_terminal_keys() || nav_ctx.composer_focused);
    let field_available = editor_active
        && message_field
        && !sheet_was_open
        && !conversation_view.why_strip().is_open()
        && !find_pre.claims_keyboard()
        && !conv_output.outline_has_focus
        && !switch_gate.block_composer_writes
        && !composer.question_holds_keyboard(ui.ctx())
        && !planned_layout.card_owns_body;
    let sends = (field_available && draft_keys).then(|| agent_state.can_send_to(panel.kind.conversation_agent_kind()));
    let card = conversation_composer::enter_order::OpenCard::new(question.as_ref(), permission_prompt.as_ref());
    let held_enter = input::claim_field_keys(ui, composer, nav_ctx, sends, card);
    // A receipt may arrive while typing the next draft. Never resize the transcript to show it.
    let sending_hint = sending.and_then(|draft| {
        let room = conv_output.scroll_viewport_height - conv_output.total_height;
        if !find_state.is_open() && pending::sending_fits(list_rect, room, &conv_columns) {
            pending::show_sending(ui, list_rect, &conv_columns, draft);
            None
        } else if composer.draft.is_empty() {
            Some(pending::sending_hint(draft))
        } else {
            Some(pending::sending_status(draft))
        }
    });
    let composer_wanted_focus = composer.wants_focus();
    let mut composer_output = if search_alone {
        conversation_composer::ComposerOutput::default()
    } else {
        show_conversation_composer(
            ui,
            panel,
            composer,
            &ComposerShowInput {
                id_salt: &id_salt,
                composer_kbd_id,
                agent_state,
                stop_behind_card,
                composer_active,
                composer_enabled,
                sending_hint: sending_hint.as_deref(),
                remote_prompt_suggestion: remote_conversation_active
                    .then(|| remote_snap.as_ref().and_then(|s| s.prompt_suggestion.as_deref()))
                    .flatten(),
                remote_fallback: None,
                model_catalog,
                model_in_use,
                model_change,
                model_read_only,
                question: question.as_ref(),
                permission_prompt: permission_prompt.as_ref(),
                file_drop_hovered,
                now,
                clip_rect: conversation_view.why_strip().uncovered_body(body_rect),
                composer_outer_rect,
                composer_inner_x_min,
                composer_inner_x_max,
                reserved_h,
                field_text,
                planned_layout,
                clicked_composer,
                preserve_composer_focus,
                attachment_thumbs: &attachment_thumbs,
            },
        )
    };

    if offline_page {
        composer_output.actions.retain(input::local_draft_action);
    }

    if held_enter && composer.submit_error().is_none() {
        composer.explain_held_enter(agent_state, panel.kind.conversation_agent_kind());
        ui.ctx().request_repaint();
    }

    let why_claims_keyboard = why_frame.show_sheet_and_apply_jump(ui, conversation_view);
    // Return focus after key dispatch so the key that closes the sheet cannot submit the draft.
    let restore_composer_focus = sheet_was_open
        && !search_alone
        && !conversation_view.why_strip().is_open()
        && panel_active
        && composer_enabled
        && !find_pre.bar_has_focus
        && !composer_output.model_picker_active;
    if restore_composer_focus {
        ui.memory_mut(|memory| memory.request_focus(composer_kbd_id));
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
        || restore_composer_focus
        || (composer_active && agent_state.is_live() && composer_wanted_focus);
    let composer_has_panel_focus = is_focused && !search_alone && (composer_output.has_focus || composer_claims_focus);
    let find_has_focus = is_focused && (search_alone || find_pre.bar_has_focus);
    let panel_input_has_focus = composer_has_panel_focus || find_has_focus;
    let terminal_active = is_focused
        && !offline_page
        && !composer.question_holds_keyboard(ui.ctx())
        && !composer_claims_focus
        && !search_alone
        && !find_pre.claims_keyboard()
        && !why_claims_keyboard
        && !conv_output.outline_has_focus
        && permission_prompt.is_none()
        && !switch_gate.block_composer_writes;
    // The terminal reads a separate snapshot, even after a widget consumed the event.
    let terminal_interactive = interactive
        && terminal_active
        && !(draft_keys
            && keyboard
                .keyboard_events
                .iter()
                .any(|key| input::is_field_event(&key.event)));
    let filtered_keyboard_events = filter_terminal_nav_key_events(keyboard.keyboard_events, find_pre.escape_consumed);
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
            why_goal.pty_body_size,
            ConversationTerminalSync {
                is_active_panel: terminal_active,
                panel_input_has_focus,
                interactive: terminal_interactive,
                preserve_copy_for_selection: preserve_copy,
            },
            terminal_keyboard,
        );

    conversation_find::update_native_image_paste_target(
        ui.ctx(),
        panel.id,
        composer_kbd_id,
        composer_has_panel_focus,
        find_has_focus,
    );
    #[cfg(target_os = "linux")]
    if is_focused && !composer.wants_terminal_keys() {
        input::native_field_target(
            ui.ctx(),
            panel.id,
            field_available && !composer_output.model_picker_active && !why_claims_keyboard,
        );
    }

    ConversationBodyOutcome::Rendered {
        clicked: clicked || why_frame.press_in_ui() || find_pre.clicked_bar,
        composer_actions: composer_output.actions,
        sent_file_actions,
        auto_save_candidates,
        preview_attachment: composer_output.preview_attachment,
        agent_state: raw_effective_state,
    }
}

#[cfg(test)]
mod tests;
