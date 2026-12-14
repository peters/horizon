//! `conversation-files-v1` request, acknowledgement, and cancel handlers for
//! [`super::ConversationPublisher`].

use std::borrow::Cow;
use std::time::Instant;

use horizon_sync_protocol::{
    ConversationFileCancel, ConversationFileChunkAck, ConversationFileOutcome, ConversationFileRequest,
    EnvelopePayload, conversation_file_error_chunk, find_block_embed_by_index,
};

use super::ConversationPublisher;
use crate::conversation_assets::{PanelConversationAssetSource, PanelUploadScope};
use crate::panel::conversation::RepaintHook;
use crate::sync::conversation::files::ConversationFileSubmit;
use crate::sync::{PanelFilePolicy, SyncPanelRegistration};

pub(super) fn effective_asset_source<'a>(
    upload_policy: Option<&PanelFilePolicy>,
    node_id: &str,
    reg: &'a SyncPanelRegistration,
) -> Cow<'a, PanelConversationAssetSource> {
    if !reg.conversation_assets.allow_local_resolution {
        return Cow::Borrowed(&reg.conversation_assets);
    }
    let Some(policy) = upload_policy else {
        return Cow::Borrowed(&reg.conversation_assets);
    };
    if reg
        .conversation_assets
        .panel_upload
        .as_ref()
        .is_some_and(|scope| scope.matches_policy(policy, node_id, &reg.summary.panel_id))
    {
        return Cow::Borrowed(&reg.conversation_assets);
    }
    let upload = PanelUploadScope::from_policy(policy, node_id, &reg.summary.panel_id);
    if reg.conversation_assets.panel_upload == upload {
        return Cow::Borrowed(&reg.conversation_assets);
    }
    Cow::Owned(reg.conversation_assets.clone().with_panel_upload(upload))
}

impl ConversationPublisher {
    /// Handle an inbound `ConversationFileRequest` for a subscribed panel.
    pub(crate) fn handle_file_request(
        &mut self,
        node_id: &str,
        req: &ConversationFileRequest,
        panels: &[&SyncPanelRegistration],
        wake: Option<RepaintHook>,
        now: Instant,
    ) -> Option<EnvelopePayload> {
        if req.node_id != node_id || req.subscriber_id == 0 {
            return None;
        }
        let err = |outcome| {
            Some(EnvelopePayload::ConversationFileChunk(conversation_file_error_chunk(
                req.node_id.clone(),
                req.panel_id.clone(),
                req.request_id,
                req.subscriber_id,
                outcome,
            )))
        };

        let Some(state) = self.panels.get_mut(&req.panel_id) else {
            return err(ConversationFileOutcome::NotAllowed);
        };
        if !state.subscribers.contains_key(&req.subscriber_id) {
            return err(ConversationFileOutcome::NotAllowed);
        }
        if state.stream_epoch != req.stream_epoch {
            return err(ConversationFileOutcome::NotFound);
        }
        let Some(resolved) = state.document_for_embed(req.subscriber_id, req.revision, req.block_id, req.embed_index)
        else {
            return err(ConversationFileOutcome::NotFound);
        };
        let Some(doc) = resolved.for_file() else {
            return err(ConversationFileOutcome::NotFound);
        };
        let Some(block) = doc.blocks.iter().find(|b| b.id.line() == req.block_id) else {
            return err(ConversationFileOutcome::NotFound);
        };
        let Some(embed) = find_block_embed_by_index(block, req.embed_index) else {
            return err(ConversationFileOutcome::NotFound);
        };
        if !doc.agent_sent_files.iter().any(|sent| sent == &embed.asset) {
            return err(ConversationFileOutcome::NotASentFile);
        }
        let Some(reg) = panels.iter().find(|p| p.summary.panel_id == req.panel_id) else {
            return err(ConversationFileOutcome::NotFound);
        };

        let source = effective_asset_source(self.upload_policy.as_ref(), node_id, reg);
        let roots = source.roots_for_document(&doc);
        let submit = ConversationFileSubmit {
            node_id: req.node_id.clone(),
            panel_id: req.panel_id.clone(),
            request_id: req.request_id,
            subscriber_id: req.subscriber_id,
            stream_epoch: req.stream_epoch,
            asset: embed.asset.clone(),
            roots,
            max_bytes: req.max_bytes,
        };
        self.files
            .submit_request(submit, wake, now)
            .map(EnvelopePayload::ConversationFileChunk)
    }

    /// Handle an inbound `ConversationFileChunkAck`.
    pub(crate) fn handle_file_chunk_ack(
        &mut self,
        node_id: &str,
        ack: &ConversationFileChunkAck,
        now: Instant,
    ) -> Option<EnvelopePayload> {
        if ack.node_id != node_id || ack.subscriber_id == 0 {
            return None;
        }
        self.files
            .handle_ack(ack, now)
            .map(EnvelopePayload::ConversationFileChunk)
    }

    /// Handle an inbound `ConversationFileCancel`.
    pub(crate) fn handle_file_cancel(&mut self, node_id: &str, cancel: &ConversationFileCancel) {
        if cancel.node_id == node_id && cancel.subscriber_id != 0 {
            self.files.handle_cancel(cancel);
        }
    }

    #[cfg(test)]
    pub(crate) fn set_file_policy_for_test(
        &mut self,
        policy: crate::sync::conversation::files::ConversationFilePolicy,
    ) {
        self.files.set_policy(policy);
    }

    #[cfg(test)]
    pub(crate) fn active_file_transfer_count(&self) -> usize {
        self.files.active_count()
    }

    #[cfg(test)]
    pub(crate) fn pending_file_open_count(&self) -> usize {
        self.files.pending_open_count()
    }

    #[cfg(test)]
    pub(crate) fn poll_file_transfers_for_test(&mut self, now: Instant) -> Vec<EnvelopePayload> {
        self.files.poll(now)
    }
}

#[cfg(test)]
#[path = "files_tests.rs"]
pub(super) mod tests;
