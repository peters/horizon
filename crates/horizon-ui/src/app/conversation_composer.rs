//! Panel-level execution of conversation composer actions, delayed Enter writes,
//! off-UI-thread attachment validation, and the in-app composer file picker.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Instant;

use alacritty_terminal::term::TermMode;
use egui::{Color32, ColorImage, Context};
use horizon_conversation::{
    AgentInputField, AssetRef, ComposerAction, ComposerAttachment, ComposerError, ComposerLimits, DocumentLimits,
    ForwardedKey, ImageAttachmentData, SUPPORTED_IMAGE_EXTENSIONS,
};
use horizon_core::browser::file_chooser::{DirectoryEntry, DirectoryListing, FilePickerState, read_directory};
use horizon_core::{
    ComposerWriteOutcome, PanelAgentState, PanelId, PanelView, STOP_CLEAR_OBSERVE_STEP, STOP_POST_COOLDOWN,
    StepAdvanceOutcome, StopGuardEvent, StopPromptRecovery, StopRecoveryStep, active_permission,
    derive_agent_state_with_status, plan_composer_action_with_context, strip_bracketed_paste, transition_stop_guard,
    user_home_dir,
};

use crate::conversation_composer::{ComposerWidgetState, DroppedFileOffer};
use crate::dir_picker::{PickerEmptyState, PickerModalAction, PickerModalConfig, PickerModalState};
use crate::terminal_widget::stop_guard_now;
use crate::theme;

use super::HorizonApp;

/// Result of off-UI-thread attachment sizing for one dropped or picked file.
pub(in crate::app) struct StagedAttachmentResult {
    panel_id: PanelId,
    path: PathBuf,
    outcome: Result<usize, String>,
}

/// Non-blocking file-size validator for composer attachments so the UI thread
/// never performs `std::fs::metadata`.
pub(in crate::app) struct ComposerAttachmentStager {
    tx: Sender<StagedAttachmentResult>,
    rx: Receiver<StagedAttachmentResult>,
}

impl Default for ComposerAttachmentStager {
    fn default() -> Self {
        Self::new()
    }
}

impl ComposerAttachmentStager {
    pub(in crate::app) fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self { tx, rx }
    }

    pub(in crate::app) fn enqueue(&self, ctx: &Context, panel_id: PanelId, path: PathBuf) {
        let tx = self.tx.clone();
        let repaint_ctx = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("horizon-composer-attach".to_owned())
            .spawn(move || {
                let outcome = match std::fs::metadata(&path) {
                    Ok(meta) if meta.is_file() => usize::try_from(meta.len()).map_err(|_| {
                        format!(
                            "attachment size exceeds limit of {} bytes",
                            ComposerLimits::MAX_ATTACHMENT_BYTES
                        )
                    }),
                    Ok(_) => Err("only regular files can be attached".to_owned()),
                    Err(err) => Err(format!("cannot read attachment: {err}")),
                };
                let _ = tx.send(StagedAttachmentResult {
                    panel_id,
                    path,
                    outcome,
                });
                repaint_ctx.request_repaint();
            });
        if let Err(err) = spawned {
            tracing::warn!(%err, "failed to spawn composer attachment worker");
            let _ = self.tx.send(StagedAttachmentResult {
                panel_id,
                path: PathBuf::new(),
                outcome: Err(format!("cannot validate attachment: {err}")),
            });
            ctx.request_repaint();
        }
    }

    pub(in crate::app) fn take_finished(&self) -> Vec<StagedAttachmentResult> {
        self.rx.try_iter().collect()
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

pub(in crate::app) fn stage_ready_attachment(
    state: &mut ComposerWidgetState,
    path: &Path,
    byte_size: usize,
) -> Result<(), ComposerError> {
    let path_str = path.to_string_lossy();
    if path_str.len() > DocumentLimits::MAX_ASSET_REF_BYTES {
        let err = ComposerError::InvalidAttachmentRef {
            len: path_str.len(),
            max: DocumentLimits::MAX_ASSET_REF_BYTES,
        };
        state.set_submit_error(err.to_string());
        return Err(err);
    }
    let name = path
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or("attachment")
        .to_owned();
    let is_image = path.extension().and_then(std::ffi::OsStr::to_str).is_some_and(|ext| {
        SUPPORTED_IMAGE_EXTENSIONS
            .iter()
            .any(|allowed| ext.eq_ignore_ascii_case(allowed))
    });
    let attachment = ComposerAttachment {
        asset: AssetRef::new(path_str.into_owned()),
        name,
        byte_size,
        is_image,
        upload_percent: None,
    };
    if let Err(err) = state.draft.push_attachment(attachment) {
        state.set_submit_error(err.to_string());
        return Err(err);
    }
    state.clear_submit_error();
    Ok(())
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
                self.panel_render_caches
                    .conversation_composers
                    .entry(panel_id)
                    .or_default()
                    .request_focus();
            }
            PanelView::Terminal => {
                if let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id) {
                    composer.release_focus(ctx);
                }
            }
        }
    }

    pub(in crate::app) fn panel_accepts_conversation_composer_drops(&self, panel_id: PanelId) -> bool {
        self.template_config.features.conversation_view
            && self.board.panel(panel_id).is_some_and(|panel| {
                panel.effective_view(true) == PanelView::Conversation && panel.conversation().current().is_some()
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
                        let _ = composer.draft.remove_attachment(index);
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

    fn execute_pty_composer_action(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        action: &ComposerAction,
        agent_state: PanelAgentState,
        now: Instant,
    ) {
        let Some((kind, bracketed_paste, current_doc, input_field)) = self.board.panel(panel_id).and_then(|panel| {
            let kind = panel.kind.conversation_agent_kind()?;
            let bp = panel
                .terminal()
                .is_some_and(|t| t.mode().contains(TermMode::BRACKETED_PASTE));
            Some((
                kind,
                bp,
                panel.conversation().current(),
                panel.conversation().input_field().clone(),
            ))
        }) else {
            return;
        };

        let submitted_draft = if matches!(action, ComposerAction::Submit { .. }) {
            self.panel_render_caches
                .conversation_composers
                .get_mut(&panel_id)
                .and_then(ComposerWidgetState::take_last_submitted_draft)
        } else {
            None
        };

        let active_prompt = active_permission(current_doc.as_deref());
        let clearing_stopped = self
            .stop_prompt_recoveries
            .get(&panel_id)
            .is_some_and(StopPromptRecovery::is_clearing);
        match plan_composer_action_with_context(
            action,
            kind,
            agent_state,
            active_prompt,
            bracketed_paste,
            &input_field,
            clearing_stopped,
        ) {
            ComposerWriteOutcome::Write(plan) => {
                let is_stop_or_esc = matches!(
                    action,
                    ComposerAction::Interrupt | ComposerAction::ForwardKey(ForwardedKey::Esc)
                ) || (kind == horizon_conversation::AgentKind::Grok
                    && matches!(action, ComposerAction::ForwardKey(ForwardedKey::CtrlC)));
                let is_interrupt = matches!(action, ComposerAction::Interrupt)
                    || (agent_state == PanelAgentState::Working
                        && matches!(
                            action,
                            ComposerAction::ForwardKey(ForwardedKey::Esc | ForwardedKey::CtrlC)
                        ));
                if is_stop_or_esc
                    && !self.try_begin_working_stop(ctx, panel_id, agent_state, current_doc.as_deref(), now)
                {
                    return;
                }
                if let Some(panel) = self.board.panel_mut(panel_id) {
                    if let ComposerAction::Submit { attachments, .. } = action {
                        for asset in attachments {
                            panel.record_attached_file(PathBuf::from(asset.as_str()));
                        }
                    }
                    panel.write_input(&plan.initial);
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
                    let recovery = self.stop_prompt_recoveries.entry(panel_id).or_default();
                    recovery.note_interrupt_in_state(agent_state, now);
                    if recovery.is_active() {
                        ctx.request_repaint_after(STOP_CLEAR_OBSERVE_STEP);
                    }
                }
                if let Some(follow_up) = plan.follow_up {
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
            ComposerWriteOutcome::Refused(err) => {
                self.handle_refused_composer_action(panel_id, action, submitted_draft, &err);
            }
            ComposerWriteOutcome::NoWrite => {}
        }
    }

    fn handle_refused_composer_action(
        &mut self,
        panel_id: PanelId,
        action: &ComposerAction,
        submitted_draft: Option<horizon_conversation::ComposerDraft>,
        err: &ComposerError,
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
            composer.set_submit_error(err.to_string());
        }
    }

    fn try_begin_working_stop(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        agent_state: PanelAgentState,
        current_doc: Option<&horizon_conversation::ConversationDocument>,
        now: Instant,
    ) -> bool {
        let active_status_text = current_doc
            .and_then(|doc| doc.status.as_ref())
            .filter(|status| status.is_active_work())
            .map(|status| status.text.as_str());
        let allowed = self.board.panel_mut(panel_id).is_some_and(|panel| {
            panel
                .stop_guard_mut()
                .try_begin_stop(agent_state, active_status_text, now)
        });
        if allowed && agent_state == PanelAgentState::Working {
            ctx.request_repaint_after(STOP_POST_COOLDOWN);
        }
        allowed
    }

    fn handle_composer_attach_action(&mut self, ctx: &Context, panel_id: PanelId, data: ImageAttachmentData) {
        match data {
            ImageAttachmentData::Rgba { width, height, pixels } => {
                if let Some(image) = rgba_to_color_image(width, height, &pixels) {
                    self.clipboard_images.persist(ctx, panel_id, image);
                }
            }
            ImageAttachmentData::DroppedPath { path } => {
                self.composer_attachments.enqueue(ctx, panel_id, PathBuf::from(path));
            }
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
        self.poll_delayed_composer_writes_at(ctx, Instant::now());
    }

    pub(in crate::app) fn poll_delayed_composer_writes_at(&mut self, ctx: &Context, now: Instant) {
        self.poll_stop_recoveries_at(ctx, now);
        if self.delayed_composer_writes.is_empty() {
            return;
        }
        let outcomes = self.delayed_composer_writes.advance_due(now, |panel_id| {
            let panel = self.board.panel(panel_id)?;
            let current_doc = panel.conversation().current();
            let process_alive = panel
                .terminal()
                .map_or_else(|| panel.conversation().is_process_alive(), |t| !t.child_exited());
            let alternate_screen = panel.terminal().map_or_else(
                || panel.conversation().is_alternate_screen(),
                |t| t.mode().contains(TermMode::ALT_SCREEN),
            );
            let raw_state = derive_agent_state_with_status(
                current_doc.as_deref(),
                process_alive,
                alternate_screen,
                panel.agent_status(),
            );
            let active_status_text = current_doc
                .as_deref()
                .and_then(|doc| doc.status.as_ref())
                .filter(|status| status.is_active_work())
                .map(|status| status.text.as_str());
            let effective = transition_stop_guard(
                panel.stop_guard(),
                StopGuardEvent::Observe {
                    raw_state,
                    panel_status: panel.agent_status(),
                    active_status_text,
                    now,
                },
            )
            .effective_state
            .unwrap_or(raw_state);
            Some(effective)
        });
        for (panel_id, outcome) in outcomes {
            match outcome {
                StepAdvanceOutcome::Write { bytes, .. } => {
                    if let Some(panel) = self.board.panel_mut(panel_id) {
                        panel.write_input(&bytes);
                        ctx.request_repaint();
                    }
                }
                StepAdvanceOutcome::Aborted { reason, restore_draft } => {
                    if let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id) {
                        if let Some(draft) = restore_draft {
                            composer.restore_draft_if_empty(draft);
                        }
                        composer.set_submit_error(reason.to_string());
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
                .panel(panel_id)
                .map_or(AgentInputField::Unavailable, |p| p.conversation().input_field().clone());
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
                continue;
            };
            match result.outcome {
                Ok(byte_size) => {
                    let _ = stage_ready_attachment(composer, &result.path, byte_size);
                }
                Err(message) => {
                    composer.set_submit_error(message);
                }
            }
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
        let composer = self
            .panel_render_caches
            .conversation_composers
            .entry(panel_id)
            .or_default();
        if let Ok(actions) = composer.offer_dropped_files(&offers) {
            for action in actions {
                if let ComposerAction::AttachImage(data) = action {
                    self.handle_composer_attach_action(ctx, panel_id, data);
                }
            }
            if focus {
                self.board.focus(panel_id);
                self.panel_render_caches
                    .conversation_composers
                    .entry(panel_id)
                    .or_default()
                    .request_focus();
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
        let composer = self
            .panel_render_caches
            .conversation_composers
            .entry(panel_id)
            .or_default();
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
        self.composer_attachments.enqueue(ctx, panel_id, path);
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
            let composer = self
                .panel_render_caches
                .conversation_composers
                .entry(panel_id)
                .or_default();
            if let Some(byte_size) = size {
                let _ = stage_ready_attachment(composer, &path, byte_size);
            } else {
                self.composer_attachments.enqueue(ctx, panel_id, path);
            }
            ctx.request_repaint();
        }
        if keep_open {
            self.composer_file_picker = Some(picker);
        }
    }
}
