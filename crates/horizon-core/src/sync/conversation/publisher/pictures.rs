//! `conversation-pictures-v1` picture request handling for [`super::ConversationPublisher`].

use std::time::Instant;

use horizon_conversation::{ConversationDocument, EmbedKind};
use horizon_sync_protocol::{
    ConversationPictureCancel, ConversationPictureOutcome, ConversationPictureRequest, EnvelopePayload,
    conversation_picture_error_chunk, find_block_embed_by_index,
};

use super::ConversationPublisher;
use crate::conversation_assets::{ConversationAssetRoots, MAX_CONVERSATION_ASSET_BYTES};
use crate::panel::conversation::RepaintHook;
use crate::sync::SyncPanelRegistration;

/// Build [`ConversationAssetRoots`] for a home panel matching desktop `panel_conversation_asset_roots`.
pub(super) fn panel_roots_for_registration(
    reg: &SyncPanelRegistration,
    doc: &ConversationDocument,
) -> ConversationAssetRoots {
    ConversationAssetRoots {
        panel_cwd: reg.file_working_dir.clone(),
        attached_files: Vec::new(),
        agent_output_dirs: Vec::new(),
        agent_sent_files: doc.agent_sent_files.clone(),
        max_bytes: MAX_CONVERSATION_ASSET_BYTES,
    }
}

impl ConversationPublisher {
    /// Handle an inbound `ConversationPictureRequest` for a subscribed panel.
    pub(crate) fn handle_picture_request(
        &mut self,
        node_id: &str,
        req: &ConversationPictureRequest,
        panels: &[&SyncPanelRegistration],
        wake: Option<RepaintHook>,
    ) -> Option<EnvelopePayload> {
        if req.node_id != node_id || req.subscriber_id == 0 {
            return None;
        }
        let err = |outcome| {
            Some(EnvelopePayload::ConversationPictureChunk(
                conversation_picture_error_chunk(
                    req.node_id.clone(),
                    req.panel_id.clone(),
                    req.request_id,
                    req.subscriber_id,
                    outcome,
                ),
            ))
        };

        let Some(state) = self.panels.get(&req.panel_id) else {
            return err(ConversationPictureOutcome::NotAllowed);
        };
        if !state.subscribers.contains_key(&req.subscriber_id) {
            return err(ConversationPictureOutcome::NotAllowed);
        }
        if state.stream_epoch != req.stream_epoch {
            return err(ConversationPictureOutcome::NotFound);
        }
        let doc = state
            .current_doc
            .as_ref()
            .filter(|d| d.revision == req.revision)
            .or_else(|| state.find_history(req.revision));
        let Some(doc) = doc else {
            return err(ConversationPictureOutcome::NotFound);
        };
        let Some(block) = doc.blocks.iter().find(|b| b.id.line() == req.block_id) else {
            return err(ConversationPictureOutcome::NotFound);
        };
        let Some(embed) = find_block_embed_by_index(block, req.embed_index) else {
            return err(ConversationPictureOutcome::NotFound);
        };
        if embed.kind != EmbedKind::Image {
            return err(ConversationPictureOutcome::NotAPicture);
        }
        let Some(reg) = panels.iter().find(|p| p.summary.panel_id == req.panel_id) else {
            return err(ConversationPictureOutcome::NotFound);
        };
        let roots = panel_roots_for_registration(reg, doc);
        let asset = embed.asset.clone();

        self.pictures
            .submit_request(
                req.node_id.clone(),
                req.panel_id.clone(),
                req.request_id,
                req.subscriber_id,
                asset,
                roots,
                req.max_side,
                wake,
            )
            .map(EnvelopePayload::ConversationPictureChunk)
    }

    /// Handle an inbound `ConversationPictureCancel`.
    pub(crate) fn handle_picture_cancel(&mut self, node_id: &str, cancel: &ConversationPictureCancel) {
        if cancel.node_id == node_id {
            self.pictures.handle_cancel(cancel);
        }
    }

    /// Poll completed picture encode jobs.
    pub(super) fn poll_picture_results(&mut self, now: Instant) -> Vec<EnvelopePayload> {
        self.pictures.poll(now)
    }
}
