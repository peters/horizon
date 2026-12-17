//! Panel-level execution of conversation composer actions, delayed Enter writes,
//! off-UI-thread attachment validation, and the in-app composer file picker.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::Instant;

use alacritty_terminal::term::TermMode;
use egui::{Color32, ColorImage, Context};
use horizon_conversation::{
    AgentInputField, AgentKind, ComposerAction, ComposerError, ComposerLimits, ConversationDocument,
    ImageAttachmentData, ModelInfo, QuestionCardForm,
};
use horizon_core::browser::file_chooser::{DirectoryEntry, DirectoryListing, FilePickerState, read_directory};
use horizon_core::{
    ComposerWriteOutcome, Config, InterruptDecision, InterruptPath, ModelPickerRequest, ModelSwitchDecision,
    ModelSwitchInput, OutgoingPanelAction, PanelAgentState, PanelId, PanelView, STOP_CLEAR_OBSERVE_STEP,
    STOP_POST_COOLDOWN, StepAdvanceOutcome, StopPromptRecovery, StopRecoveryStep, active_permission, active_question,
    active_status_text, classify_interrupt_like_action, current_label, decide_model_switch, match_current_label,
    plan_composer_action_with_gate, strip_bracketed_paste, user_home_dir,
};

use crate::clipboard_image::PasteDestination;
use crate::conversation_composer::{ComposerWidgetState, DroppedFileOffer};
use crate::dir_picker::{PickerEmptyState, PickerModalAction, PickerModalConfig, PickerModalState};
use crate::terminal_widget::stop_guard_now;
use crate::theme;

use super::HorizonApp;
pub(in crate::app) use super::conversation_attachment_stager::ComposerAttachmentStager;
#[cfg(test)]
pub(in crate::app) use super::conversation_attachment_stager::stage_ready_attachment;
use super::panels::conversation_body::{
    current_conversation_doc, current_conversation_input, live_panel_agent_state_from_board,
    queued_questions_are_current,
};
use super::sync::{PanelKey, SyncController};

const QUEUED: PanelAgentState = PanelAgentState::QuestionOpen(QuestionCardForm::Queued);

const OFFLINE_DRAFT_NOTICE: &str = "Draft not queued. Send it when connected.";

impl SyncController {
    pub(in crate::app) fn offline_draft_notice(
        &self,
        panel_id: PanelId,
        key: Option<&PanelKey>,
    ) -> Option<&'static str> {
        let offline = match key {
            Some((node, _)) => !self.home_node_reachable(node),
            None => self.is_mirror_panel(panel_id),
        };
        offline.then_some(OFFLINE_DRAFT_NOTICE)
    }

    fn composer_submit_offline(&self, panel_id: PanelId) -> bool {
        self.offline_draft_notice(panel_id, self.remote_panel_key(panel_id).as_ref())
            .is_some()
    }
}

/// Lightweight in-app file picker modal opened by the composer's `+` button.
pub(in crate::app) struct ComposerFilePicker {
    panel_id: PanelId,
    modal: PickerModalState,
    files: FilePickerState,
    listing: Option<DirectoryListing>,
    loading: Option<Receiver<Result<DirectoryListing, String>>>,
    error: Option<String>,
}

impl ComposerFilePicker {
    fn open(panel_id: PanelId, start_dir: PathBuf, ctx: &Context) -> Self {
        let query = directory_query(&start_dir);
        let mut picker = Self {
            panel_id,
            modal: PickerModalState::new(query),
            files: FilePickerState::new(start_dir, true, "*/*"),
            listing: None,
            loading: None,
            error: None,
        };
        picker.load(ctx);
        picker
    }

    fn load(&mut self, ctx: &Context) {
        self.listing = None;
        self.error = None;
        let repaint_ctx = ctx.clone();
        self.loading = Some(read_directory(self.files.directory.clone(), move || {
            repaint_ctx.request_repaint();
        }));
    }

    fn update(&mut self, ctx: &Context) -> String {
        let (directory, filter) = self.files.query_location(self.modal.query());
        if directory != self.files.directory {
            self.files.directory = directory;
            self.load(ctx);
        }
        if let Some(result) = self.loading.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.loading = None;
            match result {
                Ok(listing) => self.listing = Some(listing),
                Err(err) => self.error = Some(err),
            }
        }
        filter
    }
}

fn directory_query(dir: &Path) -> String {
    let mut text = dir.to_string_lossy().into_owned();
    if !text.ends_with(std::path::MAIN_SEPARATOR) {
        text.push(std::path::MAIN_SEPARATOR);
    }
    text
}

fn rgba_to_color_image(width: u32, height: u32, pixels: &[u8]) -> Option<Arc<ColorImage>> {
    let w = usize::try_from(width).ok()?;
    let h = usize::try_from(height).ok()?;
    let expected = w.checked_mul(h)?.checked_mul(4)?;
    if w == 0 || h == 0 || pixels.len() != expected {
        return None;
    }
    let color_pixels: Vec<Color32> = pixels
        .as_chunks::<4>()
        .0
        .iter()
        .map(|rgba| Color32::from_rgba_unmultiplied(rgba[0], rgba[1], rgba[2], rgba[3]))
        .collect();
    Some(Arc::new(ColorImage::new([w, h], color_pixels)))
}

/// Arguments for a single guarded composer or model-switch PTY write.
pub(in crate::app) struct ComposerPtyWrite<'a> {
    pub(in crate::app) panel_id: PanelId,
    pub(in crate::app) action: &'a ComposerAction,
    pub(in crate::app) agent_state: PanelAgentState,
    pub(in crate::app) bytes: &'a [u8],
    pub(in crate::app) current_doc: Option<&'a ConversationDocument>,
    pub(in crate::app) now: Instant,
}

impl super::PanelRenderCaches {
    fn attachment_editor(&mut self, panel_id: PanelId) -> &mut ComposerWidgetState {
        self.conversation_composers.entry(panel_id).or_default()
    }
}

impl HorizonApp {
    pub(in crate::app) fn focus_panel_and_sync_composer(&mut self, panel_id: PanelId) {
        let was_focused = self.board.focused == Some(panel_id);
        self.board.focus(panel_id);
        if !was_focused
            && self.template_config.features.conversation_view
            && self
                .board
                .panel(panel_id)
                .is_some_and(|panel| panel.effective_view(true) == PanelView::Conversation)
        {
            self.panel_render_caches
                .conversation_composers
                .entry(panel_id)
                .or_default()
                .request_focus();
        }
    }

    pub(in crate::app) fn sync_composer_focus_for_view(&mut self, ctx: &Context, panel_id: PanelId, view: PanelView) {
        match view {
            PanelView::Conversation => {
                let composer = self
                    .panel_render_caches
                    .conversation_composers
                    .entry(panel_id)
                    .or_default();
                // A change to Conversation always shows a kept composer again.
                let _ = composer.reopen_in_fallback();
                composer.request_focus();
            }
            PanelView::Terminal => {
                if let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id) {
                    composer.release_focus(ctx);
                }
            }
        }
    }

    /// Show the composer again after a click into the terminal hid it during
    /// a fallback. The person asks for this with a click on the Conversation
    /// tab while Conversation is already the chosen view.
    pub(in crate::app) fn reopen_composer_in_fallback(&mut self, ctx: &Context, panel_id: PanelId) {
        if let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id)
            && composer.reopen_in_fallback()
        {
            ctx.request_repaint();
        }
    }

    /// A mirrored panel has no local conversation source, so the document of the home decides for it.
    pub(in crate::app) fn panel_accepts_conversation_composer_drops(&self, panel_id: PanelId) -> bool {
        self.template_config.features.conversation_view
            && self.board.panel(panel_id).is_some_and(|panel| {
                panel.effective_view(true) == PanelView::Conversation
                    && current_conversation_doc(panel, &self.sync, panel_id).is_some()
            })
    }

    pub(in crate::app) fn execute_composer_actions(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        actions: Vec<ComposerAction>,
        agent_state: PanelAgentState,
    ) {
        if actions.is_empty() {
            return;
        }
        let now = stop_guard_now(ctx);
        for action in actions {
            match action {
                ComposerAction::RemoveAttachment { index } => {
                    if let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id) {
                        if composer.draft.remove_attachment(index).is_some() {
                            self.composer_attachments.note_removed(panel_id, index);
                        }
                        if composer.draft.is_empty() || composer.draft.validate_submit().is_ok() {
                            composer.clear_submit_error();
                        }
                    }
                }
                ComposerAction::AttachImage(data) => {
                    self.handle_composer_attach_action(ctx, panel_id, data);
                }
                ComposerAction::SwitchToTerminal => {
                    if let Some(panel) = self.board.panel_mut(panel_id) {
                        panel.set_view(PanelView::Terminal);
                    }
                    self.sync_composer_focus_for_view(ctx, panel_id, PanelView::Terminal);
                    ctx.request_repaint();
                }
                ComposerAction::InsertNewline | ComposerAction::HistoryPrev | ComposerAction::HistoryNext => {}
                other => {
                    self.execute_pty_composer_action(ctx, panel_id, &other, agent_state, now);
                }
            }
        }
    }

    /// Single guarded PTY write path for every conversation composer action
    /// and model-switch step.
    ///
    /// Classifies every outgoing action through [`classify_interrupt_like_action`]
    /// and applies the panel's Stop guard before writing bytes to the PTY.
    /// Returns `true` when bytes were written, or `false` when swallowed or
    /// when the target panel no longer exists.
    pub(in crate::app) fn write_composer_pty_bytes(
        &mut self,
        ctx: Option<&Context>,
        write: &ComposerPtyWrite<'_>,
    ) -> bool {
        let interrupt_path = classify_interrupt_like_action(OutgoingPanelAction::Composer {
            action: write.action,
            effective_state: write.agent_state,
        });
        if let Some(path) = interrupt_path
            && self.apply_stop_guard(ctx, write.panel_id, path, write.current_doc, write.now)
                == InterruptDecision::Swallow
        {
            return false;
        }
        if matches!(write.action, ComposerAction::OpenQueuedQuestions)
            && let Some((node, remote)) = self.sync.remote_panel_key(write.panel_id)
        {
            let generation = self
                .panel_render_caches
                .conversation_composers
                .get(&write.panel_id)
                .and_then(ComposerWidgetState::question_generation);
            return match (self.sync.subscriber(), write.current_doc, generation) {
                (Some(sub), Some(doc), Some(group)) => sub.open_queued_questions(&node, &remote, doc, group),
                _ => false,
            };
        }
        // The files of a Send on a mirrored panel are paths on the home. They name no file of this device, so
        // they must not join the files that this device can read for the panel.
        let files_are_local = !self.sync.is_mirror_panel(write.panel_id);
        let Some(panel) = self.board.panel_mut(write.panel_id) else {
            return false;
        };
        if files_are_local && let ComposerAction::Submit { attachments, .. } = write.action {
            for asset in attachments {
                panel.record_attached_file(PathBuf::from(asset.as_str()));
            }
        }
        panel.write_input(write.bytes);
        true
    }

    /// Derive the live effective [`PanelAgentState`] for `panel_id` at `now`,
    /// combining document state, process liveness, alternate screen, cached
    /// working status, and the panel's Stop guard.
    pub(in crate::app) fn live_panel_agent_state(&self, panel_id: PanelId, now: Instant) -> Option<PanelAgentState> {
        live_panel_agent_state_from_board(&self.board, &self.sync, panel_id, now)
    }

    fn can_write_to_queue(&self, panel_id: PanelId, now: Instant, doc: Option<&ConversationDocument>) -> bool {
        let Some(composer) = self.panel_render_caches.conversation_composers.get(&panel_id) else {
            return false;
        };
        !self.delayed_composer_writes.has_pending_for_panel(panel_id)
            && self.live_panel_agent_state(panel_id, now) == Some(QUEUED)
            && queued_questions_are_current(&self.board, &self.sync, panel_id, composer, doc)
    }

    fn execute_pty_composer_action(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        action: &ComposerAction,
        agent_state: PanelAgentState,
        now: Instant,
    ) {
        let Some((kind, bracketed_paste, input, input_field)) = self.board.panel(panel_id).and_then(|panel| {
            let kind = panel.kind.conversation_agent_kind()?;
            let bp = panel
                .terminal()
                .is_some_and(|t| t.mode().contains(TermMode::BRACKETED_PASTE));
            Some((
                kind,
                bp,
                current_conversation_input(panel, &self.sync, panel_id),
                panel.conversation().input_field().clone(),
            ))
        }) else {
            return;
        };

        // The home can publish a fallback after paint but before the terminal grid refreshes.
        let agent_state = input.inactive.unwrap_or(agent_state);
        let current_doc = input.document;
        let clearing_stopped = self
            .stop_prompt_recoveries
            .get(&panel_id)
            .is_some_and(StopPromptRecovery::is_clearing);

        if let ComposerAction::SelectModel { model_id, effort } = action {
            self.execute_select_model_action(
                ctx,
                panel_id,
                kind,
                agent_state,
                model_id,
                effort,
                current_doc.as_deref(),
                &input_field,
                clearing_stopped,
                now,
            );
            return;
        }

        let submit = matches!(action, ComposerAction::Submit { .. });
        let submitted_draft = if submit {
            self.panel_render_caches
                .conversation_composers
                .get_mut(&panel_id)
                .and_then(ComposerWidgetState::take_last_submitted_draft)
        } else {
            None
        };
        // The link can drop after the field handles Enter but before we start the paste.
        if submit && self.sync.composer_submit_offline(panel_id) {
            self.handle_refused_composer_action(panel_id, action, agent_state, submitted_draft, OFFLINE_DRAFT_NOTICE);
            return;
        }
        // A second paste or opening a form could change what the pending Enter submits.
        let pending = submit && self.delayed_composer_writes.has_pending_for_panel(panel_id);
        let uses_queue = matches!(action, ComposerAction::OpenQueuedQuestions) || (agent_state == QUEUED && submit);
        if pending || (uses_queue && !self.can_write_to_queue(panel_id, now, current_doc.as_deref())) {
            if submit {
                let err = if pending {
                    ComposerError::SubmitInProgress
                } else {
                    ComposerError::SubmitStateChanged
                };
                self.handle_refused_composer_action(panel_id, action, agent_state, submitted_draft, err);
            }
            return;
        }

        // A tile on a mirrored panel is a file of this device: the Send writes the path that the home saved.
        let home_action = match self.mirror_submit_with_home_paths(panel_id, action) {
            None => None,
            Some(Ok(home_action)) => Some(home_action),
            Some(Err(err)) => {
                self.handle_refused_composer_action(panel_id, action, agent_state, submitted_draft, err);
                return;
            }
        };
        let action = home_action.as_ref().unwrap_or(action);

        let active_prompt = active_permission(current_doc.as_deref());
        let model_change_pending = self.has_pending_model_switch(panel_id);
        match plan_composer_action_with_gate(
            action,
            kind,
            agent_state,
            model_change_pending,
            active_prompt,
            bracketed_paste,
            &input_field,
            clearing_stopped,
        ) {
            ComposerWriteOutcome::Write(plan) => {
                self.dispatch_written_composer_plan(
                    ctx,
                    panel_id,
                    action,
                    agent_state,
                    current_doc.as_deref(),
                    submitted_draft,
                    plan,
                    now,
                );
            }
            ComposerWriteOutcome::Refused(err) => {
                self.handle_refused_composer_action(panel_id, action, agent_state, submitted_draft, err);
            }
            ComposerWriteOutcome::NoWrite => {}
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "plan dispatch needs context, panel, action, state, doc, optional draft, write plan, and clock"
    )]
    fn dispatch_written_composer_plan(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        action: &ComposerAction,
        agent_state: PanelAgentState,
        current_doc: Option<&ConversationDocument>,
        submitted_draft: Option<horizon_conversation::ComposerDraft>,
        plan: horizon_conversation::TerminalWritePlan,
        now: Instant,
    ) {
        let interrupt_path = classify_interrupt_like_action(OutgoingPanelAction::Composer {
            action,
            effective_state: agent_state,
        });
        // The waiting card keeps the ordinary paste-and-Enter sequence.
        // An interrupt between these two writes cancels its pending Enter.
        let is_interrupt = matches!(action, ComposerAction::Interrupt)
            || interrupt_path == Some(InterruptPath::ComposerWhileWorking)
            || (interrupt_path.is_some() && agent_state == QUEUED);
        let sent = self.write_composer_pty_bytes(
            Some(ctx),
            &ComposerPtyWrite {
                panel_id,
                action,
                agent_state,
                bytes: &plan.initial,
                current_doc,
                now,
            },
        );
        if matches!(action, ComposerAction::OpenQueuedQuestions)
            && let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id)
        {
            composer.note_question_open_result(sent, now);
            ctx.request_repaint();
        }
        if !sent {
            return;
        }
        if matches!(action, ComposerAction::Submit { .. }) && agent_state == PanelAgentState::WaitingForInput {
            let sent_text = String::from_utf8_lossy(&strip_bracketed_paste(&plan.initial)).into_owned();
            self.stop_prompt_recoveries
                .entry(panel_id)
                .or_default()
                .note_composer_submit(sent_text, submitted_draft.clone());
        }
        if is_interrupt {
            self.delayed_composer_writes.cancel_panel(panel_id);
            self.cancel_model_switch_for_panel(panel_id, now);
            let recovery = self.stop_prompt_recoveries.entry(panel_id).or_default();
            recovery.note_interrupt_in_state(agent_state, now);
            if recovery.is_active() {
                ctx.request_repaint_after(STOP_CLEAR_OBSERVE_STEP);
            }
        }
        if let Some(follow_up) = plan.follow_up {
            if agent_state == QUEUED
                && let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id)
            {
                composer.note_queued_submit();
            }
            let delay = follow_up.delay;
            self.delayed_composer_writes.schedule_submit_with_draft(
                panel_id,
                agent_state,
                now,
                follow_up,
                submitted_draft,
            );
            ctx.request_repaint_after(delay);
        }
        ctx.request_repaint();
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "model-switch execution needs panel context, state, request, doc, input field, recovery flag, and clock"
    )]
    fn execute_select_model_action(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        kind: AgentKind,
        agent_state: PanelAgentState,
        model_id: &str,
        effort: &str,
        current_doc: Option<&ConversationDocument>,
        input_field: &AgentInputField,
        clearing_stopped: bool,
        now: Instant,
    ) {
        if let Some((node_id, remote_panel_id)) = self.sync.remote_panel_key(panel_id) {
            self.execute_remote_select_model_action(
                ctx,
                panel_id,
                &node_id,
                &remote_panel_id,
                kind,
                agent_state,
                model_id,
                effort,
                current_doc,
                now,
            );
            return;
        }
        let Some((panel_kind, local_id, screen_label)) = self.board.panel(panel_id).map(|panel| {
            (
                panel.kind,
                panel.local_id.clone(),
                panel.conversation().model_info().map(ModelInfo::display_label),
            )
        }) else {
            return;
        };
        let sync_kind = Config::to_sync_panel_kind(panel_kind);
        let catalog = self.sync.agent_model_catalog(sync_kind);
        let model_in_use = self
            .attention
            .git_facts(&local_id)
            .and_then(|facts| facts.model_in_use.clone());
        let combined_label = current_label(screen_label.as_deref(), model_in_use.as_ref(), catalog.as_ref());
        let current_selection = catalog
            .as_ref()
            .zip(combined_label.as_deref())
            .map(|(cat, label)| match_current_label(Some(label), cat))
            .unwrap_or_default();
        let card_open = active_permission(current_doc).is_some() || active_question(current_doc).is_some();
        let draft_present = self
            .panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .is_some_and(|composer| !composer.draft.is_empty());

        let decision = decide_model_switch(&ModelSwitchInput {
            kind,
            state: agent_state,
            card_open,
            draft_present,
            request: ModelPickerRequest {
                catalog: catalog.as_ref(),
                model_id,
                effort,
                current_model_id: current_selection.model_id.as_deref(),
                current_effort: current_selection.effort.as_deref(),
                switch_in_flight: self.has_pending_model_switch(panel_id),
                input_field,
                clearing_stopped_prompt: clearing_stopped,
            },
        });
        match decision {
            ModelSwitchDecision::Unchanged { .. } => {
                if let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id) {
                    composer.clear_submit_error();
                }
                ctx.request_repaint();
            }
            ModelSwitchDecision::Refuse { reason, .. } => {
                let bound = reason.is_state_bound().then_some(agent_state);
                self.record_model_switch_refusal(ctx, panel_id, reason.message(), bound, now);
            }
            ModelSwitchDecision::Switch { plan, .. } => {
                let select_action = ComposerAction::SelectModel {
                    model_id: model_id.to_owned(),
                    effort: effort.to_owned(),
                };
                if let Some(path) = classify_interrupt_like_action(OutgoingPanelAction::Composer {
                    action: &select_action,
                    effective_state: agent_state,
                }) && self.apply_stop_guard(Some(ctx), panel_id, path, current_doc, now)
                    == InterruptDecision::Swallow
                {
                    return;
                }
                self.start_planned_local_model_switch(ctx, panel_id, model_id, effort, plan, now);
            }
        }
    }

    fn handle_refused_composer_action(
        &mut self,
        panel_id: PanelId,
        action: &ComposerAction,
        agent_state: PanelAgentState,
        submitted_draft: Option<horizon_conversation::ComposerDraft>,
        err: impl std::fmt::Display,
    ) {
        if let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id) {
            if let Some(draft) = submitted_draft {
                composer.restore_draft_if_empty(draft);
            } else if let ComposerAction::Submit { text, .. } = action
                && composer.draft.is_empty()
                && !text.is_empty()
            {
                let _ = composer.draft.set_text(text.clone());
            }
            composer.set_send_refusal(err.to_string(), agent_state);
        }
    }

    /// Decide one interrupt-like composer key with the panel's Stop guard.
    /// A missing panel swallows the key.
    fn apply_stop_guard(
        &mut self,
        ctx: Option<&Context>,
        panel_id: PanelId,
        path: InterruptPath,
        current_doc: Option<&ConversationDocument>,
        now: Instant,
    ) -> InterruptDecision {
        let Some(panel) = self.board.panel_mut(panel_id) else {
            return InterruptDecision::Swallow;
        };
        let decision = panel
            .stop_guard_mut()
            .apply_interrupt(path, active_status_text(current_doc), now);
        if decision == InterruptDecision::WriteAsStop
            && let Some(ctx) = ctx
        {
            ctx.request_repaint_after(STOP_POST_COOLDOWN);
        }
        decision
    }

    fn handle_composer_attach_action(&mut self, ctx: &Context, panel_id: PanelId, data: ImageAttachmentData) {
        match data {
            ImageAttachmentData::Rgba { width, height, pixels } => {
                if let Some(image) = rgba_to_color_image(width, height, &pixels)
                    && let Some(field) = self.panel_render_caches.conversation_composers.get_mut(&panel_id)
                {
                    let seq = self.composer_attachments.reserve_image(ctx, field);
                    self.clipboard_images
                        .persist(ctx, panel_id, image, PasteDestination::Draft(seq));
                }
            }
            ImageAttachmentData::DroppedPath { path } => self.check_draft_file(ctx, panel_id, PathBuf::from(path)),
            ImageAttachmentData::PickFile => {
                let start_dir = self
                    .board
                    .panel(panel_id)
                    .and_then(|panel| self.board.workspace(panel.workspace_id))
                    .and_then(|ws| ws.cwd.clone())
                    .or_else(user_home_dir)
                    .unwrap_or_else(|| PathBuf::from(std::path::MAIN_SEPARATOR_STR));
                self.composer_file_picker = Some(ComposerFilePicker::open(panel_id, start_dir, ctx));
                ctx.request_repaint();
            }
            ImageAttachmentData::Encoded { .. } => {}
        }
    }

    pub(in crate::app) fn poll_delayed_composer_writes(&mut self, ctx: &Context) {
        self.poll_delayed_composer_writes_at(ctx, stop_guard_now(ctx));
    }

    pub(in crate::app) fn poll_delayed_composer_writes_at(&mut self, ctx: &Context, now: Instant) {
        self.poll_stop_recoveries_at(ctx, now);
        if self.delayed_composer_writes.is_empty() {
            return;
        }
        let board = &self.board;
        let sync = &self.sync;
        let composers = &self.panel_render_caches.conversation_composers;
        let outcomes = self.delayed_composer_writes.advance_due_guarded(
            now,
            |panel_id| live_panel_agent_state_from_board(board, sync, panel_id, now),
            |panel_id, state| {
                state != QUEUED
                    || composers.get(&panel_id).is_some_and(|composer| {
                        let doc = board
                            .panel(panel_id)
                            .and_then(|panel| current_conversation_doc(panel, sync, panel_id));
                        composer.same_group_as_submit()
                            && queued_questions_are_current(board, sync, panel_id, composer, doc.as_deref())
                    })
            },
        );
        for (panel_id, outcome) in outcomes {
            match outcome {
                StepAdvanceOutcome::Write { bytes, .. } => {
                    if self.has_pending_model_switch(panel_id) {
                        let live_state = live_panel_agent_state_from_board(&self.board, &self.sync, panel_id, now);
                        if let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id) {
                            composer.set_canceled_enter(&ComposerError::ModelSwitchInFlight, live_state);
                        }
                        ctx.request_repaint();
                    } else if let Some(panel) = self.board.panel_mut(panel_id) {
                        panel.write_input(&bytes);
                        ctx.request_repaint();
                    }
                }
                StepAdvanceOutcome::Aborted { reason, restore_draft } => {
                    let live_state = live_panel_agent_state_from_board(&self.board, &self.sync, panel_id, now);
                    if let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id) {
                        if let Some(draft) = restore_draft {
                            #[cfg(target_os = "linux")]
                            let pasting = crate::input::ObservedKeyboardInputs::pending_native_paste(ctx, panel_id);
                            #[cfg(not(target_os = "linux"))]
                            let pasting = false;
                            composer.keep_after_canceled_enter(ctx, pasting, draft);
                        }
                        composer.set_canceled_enter(&reason, live_state);
                    }
                    ctx.request_repaint();
                }
            }
        }
        if let Some(delay) = self.delayed_composer_writes.next_due_delay(now) {
            ctx.request_repaint_after(delay);
        }
    }

    pub(in crate::app) fn poll_stop_recoveries_at(&mut self, ctx: &Context, now: Instant) {
        if self.stop_prompt_recoveries.is_empty() {
            return;
        }
        self.stop_prompt_recoveries
            .retain(|panel_id, _| self.board.panel(*panel_id).is_some());
        let active_ids: Vec<PanelId> = self
            .stop_prompt_recoveries
            .iter()
            .filter_map(|(&panel_id, rec)| rec.is_active().then_some(panel_id))
            .collect();
        for panel_id in active_ids {
            let input_field = self
                .board
                .panel_mut(panel_id)
                .map_or(AgentInputField::Unavailable, |p| {
                    // Drain any worker outcome that arrived before this frame's
                    // body render so clearing never retries on a stale snapshot.
                    let _ = p.conversation_mut().poll();
                    p.conversation().input_field().clone()
                });
            let Some(recovery) = self.stop_prompt_recoveries.get_mut(&panel_id) else {
                continue;
            };
            let step = recovery.observe(now, &input_field);
            let next_wake = recovery.next_wake();
            match step {
                StopRecoveryStep::RestoreAndClear {
                    restored_text,
                    restored_draft,
                    clear_bytes,
                } => {
                    let composer = self
                        .panel_render_caches
                        .conversation_composers
                        .entry(panel_id)
                        .or_default();
                    composer.recover_stopped_prompt(restored_text, restored_draft);
                    if let Some(panel) = self.board.panel_mut(panel_id) {
                        panel.stop_guard_mut().note_prompt_restored(now);
                        panel.write_input(&clear_bytes);
                    }
                    ctx.request_repaint();
                }
                StopRecoveryStep::ClearMore { clear_bytes } => {
                    if let Some(panel) = self.board.panel_mut(panel_id) {
                        panel.write_input(&clear_bytes);
                    }
                    ctx.request_repaint();
                }
                StopRecoveryStep::Completed | StopRecoveryStep::StoppedForeignText | StopRecoveryStep::Expired => {
                    ctx.request_repaint();
                }
                StopRecoveryStep::Noop => {}
            }
            if let Some(due) = next_wake {
                ctx.request_repaint_after(due.saturating_duration_since(now));
            }
        }
    }

    pub(in crate::app) fn poll_composer_attachments(&mut self) {
        for result in self.composer_attachments.take_finished() {
            let Some(composer) = self
                .panel_render_caches
                .conversation_composers
                .get_mut(&result.panel_id)
            else {
                self.composer_attachments.clear_panel(result.panel_id);
                continue;
            };
            self.composer_attachments.apply_result(result, composer);
        }
    }

    fn check_draft_file(&mut self, ctx: &Context, panel_id: PanelId, path: PathBuf) {
        let field = self.panel_render_caches.attachment_editor(panel_id);
        if field.has_unsent_drafts() || self.delayed_composer_writes.has_pending_for_panel(panel_id) {
            // Keep a delayed size check with its draft, just like a pasted picture.
            let seq = self.composer_attachments.reserve_image(ctx, field);
            self.composer_attachments
                .picture_written(ctx, field, panel_id, seq, Some(path));
        } else {
            self.composer_attachments.enqueue(ctx, panel_id, path);
        }
    }

    pub(in crate::app) fn deliver_files_to_conversation_composer(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        dropped: &[egui::DroppedFileHandle],
        focus: bool,
    ) -> bool {
        if !self.panel_accepts_conversation_composer_drops(panel_id) {
            return false;
        }
        let offers: Vec<DroppedFileOffer> = dropped
            .iter()
            .map(|file| DroppedFileOffer::from_path(file.path()))
            .collect();
        let composer = self.panel_render_caches.attachment_editor(panel_id);
        if let Ok(actions) = composer.offer_dropped_files(&offers) {
            for action in actions {
                if let ComposerAction::AttachImage(data) = action {
                    self.handle_composer_attach_action(ctx, panel_id, data);
                }
            }
            if focus {
                self.board.focus(panel_id);
                self.panel_render_caches.attachment_editor(panel_id).request_focus();
            }
        }
        ctx.request_repaint();
        true
    }

    pub(in crate::app) fn deliver_clipboard_image_to_conversation_composer(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        path: PathBuf,
    ) -> bool {
        if !self.panel_accepts_conversation_composer_drops(panel_id) {
            return false;
        }
        let composer = self.panel_render_caches.attachment_editor(panel_id);
        if composer.draft.attachments.len() >= ComposerLimits::MAX_ATTACHMENTS {
            composer.set_submit_error(
                ComposerError::TooManyAttachments {
                    count: composer.draft.attachments.len() + 1,
                    max: ComposerLimits::MAX_ATTACHMENTS,
                }
                .to_string(),
            );
            ctx.request_repaint();
            return true;
        }
        self.check_draft_file(ctx, panel_id, path);
        ctx.request_repaint();
        true
    }

    pub(in crate::app) fn composer_file_picker_open(&self) -> bool {
        self.composer_file_picker.is_some()
    }

    pub(in crate::app) fn render_composer_file_picker(&mut self, ctx: &Context) {
        let Some(mut picker) = self.composer_file_picker.take() else {
            return;
        };
        if self.board.panel(picker.panel_id).is_none() {
            return;
        }
        let filter = picker.update(ctx);
        let results: Vec<&DirectoryEntry> = picker
            .listing
            .as_ref()
            .map(|listing| picker.files.visible_entries(listing, &filter))
            .unwrap_or_default();
        picker.modal.clamp_selected(results.len());
        let empty = if picker.loading.is_some() {
            "Loading files…"
        } else {
            "No matching files."
        };
        let mut keep_open = true;
        let mut chosen_file: Option<(PathBuf, Option<usize>)> = None;

        let action = picker.modal.show(
            ctx,
            &PickerModalConfig {
                id_source: "conversation_composer_file_picker",
                heading: "Attach file",
                hint_text: "Search files or enter a path…",
                status_text: Some(picker.error.as_deref().unwrap_or("Select a file to attach")),
                empty_state: PickerEmptyState {
                    message: empty,
                    color: theme::FG_DIM(),
                },
                footer_action_label: None,
            },
            &results,
            |ui, _row_width, _index, entry, selected| {
                let name = entry
                    .path
                    .file_name()
                    .and_then(std::ffi::OsStr::to_str)
                    .unwrap_or("file");
                let label = if entry.directory {
                    format!("{name}/")
                } else {
                    name.to_owned()
                };
                ui.selectable_label(selected, label).clicked()
            },
        );

        match action {
            PickerModalAction::Cancelled => keep_open = false,
            PickerModalAction::Submit | PickerModalAction::CompleteSelection => {
                let index = picker.modal.selected_index();
                if let Some(entry) = results.get(index) {
                    if entry.directory {
                        picker.modal.set_query(directory_query(&entry.path));
                    } else {
                        let size = usize::try_from(entry.size).ok();
                        chosen_file = Some((entry.path.clone(), size));
                        keep_open = false;
                    }
                }
            }
            PickerModalAction::ClickedRow(index) => {
                if let Some(entry) = results.get(index) {
                    if entry.directory {
                        picker.modal.set_query(directory_query(&entry.path));
                    } else {
                        let size = usize::try_from(entry.size).ok();
                        chosen_file = Some((entry.path.clone(), size));
                        keep_open = false;
                    }
                }
            }
            PickerModalAction::FooterAction | PickerModalAction::None => {}
        }

        if let Some((path, size)) = chosen_file {
            let panel_id = picker.panel_id;
            let composer = self.panel_render_caches.attachment_editor(panel_id);
            if let Some(byte_size) = size {
                let _ = self
                    .composer_attachments
                    .stage_direct(panel_id, composer, &path, byte_size);
            } else {
                self.check_draft_file(ctx, panel_id, path);
            }
            ctx.request_repaint();
        }
        if keep_open {
            self.composer_file_picker = Some(picker);
        }
    }
}
