//! Action dispatch and per-frame polling integration with [`HorizonApp`].

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use egui::Context;
use horizon_conversation::{BlockId, parse_sent_file_size_bytes};
use horizon_core::PanelId;
use horizon_core::agent_work::AgentBrief;
use horizon_core::sync::{
    ConversationFileFetchRequest, ConversationFileSaveError, ConversationFileSaveWake, MAX_CONVERSATION_FILE_BYTES,
    SyncSubscriber, start_conversation_file_save,
};

use crate::app::HorizonApp;
use crate::app::sync::SyncController;
use crate::conversation_view::ConversationAction;

use super::{
    AutoSaveCandidate, ConversationFileDownloads, DownloadPollOutcome, DownloadRowKey, PanelDownloadStatus, SaveHandle,
    mirrored_sent_files_supported,
};

/// Build a sent-file fetch request for both manual clicks (`MAX_CONVERSATION_FILE_BYTES`) and
/// automatic saves (`CONVERSATION_FILE_AUTO_SAVE_MAX_BYTES`).
#[must_use]
pub(super) fn build_sent_file_fetch_request(
    node_id: String,
    remote_panel_id: String,
    stream_epoch: u64,
    revision: u64,
    block_id: BlockId,
    embed_index: u32,
    max_bytes: u64,
) -> ConversationFileFetchRequest {
    ConversationFileFetchRequest {
        node_id,
        panel_id: remote_panel_id,
        stream_epoch,
        revision,
        block_id: block_id.line(),
        embed_index,
        max_bytes,
    }
}

fn start_subscriber_save(
    sub: &SyncSubscriber,
    req: ConversationFileFetchRequest,
    target_dir: PathBuf,
    asset_text: &str,
    save_wake: ConversationFileSaveWake,
) -> Result<Box<dyn SaveHandle>, ConversationFileSaveError> {
    let fetch_handle = sub.request_conversation_file(req)?;
    let save_handle = start_conversation_file_save(fetch_handle, target_dir, asset_text, Some(save_wake))?;
    Ok(Box::new(save_handle))
}

impl SyncController {
    /// Split borrows of subscriber, remote brief, and file downloads for Conversation body rendering.
    ///
    /// The brief is `Some` for a mirrored panel, also when its synced brief is empty.
    pub(in crate::app) fn conversation_body_downloads_parts(
        &mut self,
        panel_id: PanelId,
    ) -> (
        Option<&SyncSubscriber>,
        Option<Option<&AgentBrief>>,
        &mut ConversationFileDownloads,
    ) {
        let remote_brief = self
            .remote_state
            .get(&panel_id)
            .map(|r| (!r.brief.is_empty()).then_some(&r.brief));
        (self.pub_sub.1.as_ref(), remote_brief, &mut self.file_downloads)
    }

    pub(in crate::app::sync) fn advance_file_downloads_if_live<F>(
        &mut self,
        now: Instant,
        panel_exists: F,
    ) -> (bool, DownloadPollOutcome)
    where
        F: Fn(PanelId) -> bool,
    {
        let panels = &self.panels;
        let subscriber = self.pub_sub.1.as_ref();
        self.file_downloads.advance_if_live(now, |panel_id| {
            if !panel_exists(panel_id) {
                return PanelDownloadStatus::Inactive;
            }
            let Some((node_id, remote_panel_id)) = panels
                .iter()
                .find_map(|(key, &(pid, _, _))| (pid == panel_id).then_some((key.0.as_str(), key.1.as_str())))
            else {
                return PanelDownloadStatus::Inactive;
            };
            let Some(sub) = subscriber else {
                return PanelDownloadStatus::Inactive;
            };
            if let Some(snap) = sub.remote_conversation(node_id, remote_panel_id) {
                if snap.stream_epoch > 0 {
                    PanelDownloadStatus::ActiveEpoch(snap.stream_epoch)
                } else {
                    PanelDownloadStatus::EpochUnknown
                }
            } else {
                PanelDownloadStatus::Inactive
            }
        })
    }
}

/// Sent-file row click captured during conversation body rendering and executed after paint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct PendingSentFileAction {
    pub(in crate::app) action: ConversationAction,
    pub(in crate::app) stream_epoch: u64,
    pub(in crate::app) revision: u64,
    pub(in crate::app) embed_index: u32,
    pub(in crate::app) size_text: String,
}

impl HorizonApp {
    /// Execute sent-file row actions collected while painting `panel_id`.
    pub(in crate::app) fn handle_sent_file_download_actions(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        actions: Vec<PendingSentFileAction>,
    ) {
        for pending in actions {
            let wake = repaint_wake(ctx);
            match pending.action {
                ConversationAction::EmbedDownloadRequested { block_id, asset } => {
                    if parse_sent_file_size_bytes(&pending.size_text)
                        .is_some_and(|bytes| bytes > MAX_CONVERSATION_FILE_BYTES)
                    {
                        continue;
                    }
                    let Some((node_id, remote_panel_id)) = self.sync.remote_panel_key(panel_id) else {
                        continue;
                    };
                    if pending.stream_epoch == 0 {
                        continue;
                    }
                    let (sub, file_downloads) = self.sync.subscriber_and_file_downloads();
                    let Some(sub) = sub else {
                        continue;
                    };
                    if !mirrored_sent_files_supported(Some((sub, &node_id, &remote_panel_id)), pending.stream_epoch) {
                        continue;
                    }
                    let key = DownloadRowKey::new(panel_id, pending.stream_epoch, asset.as_str(), &pending.size_text);
                    let request = build_sent_file_fetch_request(
                        node_id,
                        remote_panel_id,
                        pending.stream_epoch,
                        pending.revision,
                        block_id,
                        pending.embed_index,
                        MAX_CONVERSATION_FILE_BYTES,
                    );
                    let started =
                        file_downloads.start_download(key, request, wake, |req, target_dir, asset_text, save_wake| {
                            start_subscriber_save(sub, req, target_dir, asset_text, save_wake)
                        });
                    if started {
                        ctx.request_repaint();
                    }
                }
                ConversationAction::EmbedDownloadCancelRequested { asset, .. } => {
                    let key = DownloadRowKey::new(panel_id, pending.stream_epoch, asset.as_str(), &pending.size_text);
                    if self.sync.file_downloads.cancel_or_dismiss(&key) {
                        ctx.request_repaint();
                    }
                }
                ConversationAction::EmbedSavedOpenRequested { asset, .. } => {
                    let key = DownloadRowKey::new(panel_id, pending.stream_epoch, asset.as_str(), &pending.size_text);
                    self.sync.file_downloads.open_saved_file(&key, wake);
                }
                ConversationAction::EmbedShowInFolderRequested { asset, .. } => {
                    let key = DownloadRowKey::new(panel_id, pending.stream_epoch, asset.as_str(), &pending.size_text);
                    self.sync.file_downloads.show_in_folder(&key, wake);
                }
                ConversationAction::LinkClicked(_)
                | ConversationAction::CopyCode { .. }
                | ConversationAction::ToolRunToggled { .. }
                | ConversationAction::QuestionOptionChosen { .. }
                | ConversationAction::EmbedOpenRequested { .. } => {}
            }
        }
    }

    /// Start automatic saves for live candidates collected while painting `panel_id`.
    pub(in crate::app) fn handle_sent_file_auto_save_candidates(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        candidates: &[AutoSaveCandidate],
    ) {
        if candidates.is_empty() || !self.template_config.features.conversation_auto_save_files {
            return;
        }
        let Some((node_id, remote_panel_id)) = self.sync.remote_panel_key(panel_id) else {
            return;
        };
        let auto_save_enabled = self.template_config.features.conversation_auto_save_files;
        let (sub, file_downloads) = self.sync.subscriber_and_file_downloads();
        let Some(sub) = sub else {
            return;
        };
        let stream_epoch = candidates[0].stream_epoch;
        let supported = mirrored_sent_files_supported(Some((sub, &node_id, &remote_panel_id)), stream_epoch);
        if !supported {
            return;
        }
        let wake = repaint_wake(ctx);
        let started = file_downloads.start_auto_save_candidates(
            panel_id,
            &node_id,
            &remote_panel_id,
            auto_save_enabled,
            supported,
            candidates,
            Instant::now(),
            &wake,
            |req, target_dir, asset_text, save_wake| start_subscriber_save(sub, req, target_dir, asset_text, save_wake),
        );
        if started {
            ctx.request_repaint();
        }
    }

    /// Reconcile closed panels, stream-epoch changes, and unsubscribes, then poll
    /// active sent-file download handles once per frame, only while at least one row is live.
    ///
    /// Returns `false` immediately before any allocation, lock, or snapshot when only passive rows exist.
    pub(in crate::app::sync) fn advance_sent_file_downloads(&mut self, ctx: &Context) -> bool {
        let board = &self.board;
        let (live, poll) = self
            .sync
            .advance_file_downloads_if_live(Instant::now(), |panel_id| board.panel(panel_id).is_some());
        if !live {
            return false;
        }
        if poll.request_repaint {
            ctx.request_repaint();
        }
        if let Some(after) = poll.repaint_after {
            ctx.request_repaint_after(after);
        }
        true
    }
}

fn repaint_wake(ctx: &Context) -> ConversationFileSaveWake {
    let repaint_ctx = ctx.clone();
    Arc::new(move || repaint_ctx.request_repaint())
}
