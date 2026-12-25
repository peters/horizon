//! `conversation-files-v1` request, acknowledgement, and cancel handlers for
//! [`super::ConversationPublisher`].

use std::borrow::Cow;
use std::sync::Arc;
use std::time::Instant;

use horizon_conversation::ConversationDocument;
use horizon_sync_protocol::{
    ConversationFileCancel, ConversationFileChunkAck, ConversationFileOutcome, ConversationFileRequest,
    EnvelopePayload, conversation_file_error_chunk, find_block_embed_by_index,
};

use super::ConversationPublisher;
use crate::conversation_assets::{
    ConversationAssetRoots, PanelConversationAssetSource, PanelPlaceScope, PanelUploadScope,
};
use crate::panel::conversation::RepaintHook;
use crate::sync::conversation::files::ConversationFileSubmit;
use crate::sync::{PanelFilePolicy, SyncPanelRegistration};

/// What the home gives an away device from the files of a panel: the policy and the file setting.
#[derive(Default)]
pub(super) struct HomeFileAccess {
    policy: Option<PanelFilePolicy>,
    allowed: bool,
}

impl HomeFileAccess {
    pub(super) fn set_policy(&mut self, policy: PanelFilePolicy) {
        self.policy = Some(policy);
    }

    pub(super) fn set_allowed(&mut self, allowed: bool) {
        self.allowed = allowed;
    }

    /// The asset source of `reg`, with the upload folder and the places of this home.
    ///
    /// The home decides the places here and never keeps those of the registration. A panel gets
    /// them only while the file setting is on and the panel has a working folder on this computer:
    /// a path of an SSH or remote panel belongs to another computer.
    pub(super) fn asset_source<'a>(
        &self,
        node_id: &str,
        reg: &'a SyncPanelRegistration,
    ) -> Cow<'a, PanelConversationAssetSource> {
        let assets = &reg.conversation_assets;
        if !assets.allow_local_resolution {
            return Cow::Borrowed(assets);
        }
        let panel_id = &reg.summary.panel_id;
        let policy = self.policy.as_ref();
        let place_policy = policy.filter(|_| self.allowed && reg.file_working_dir.is_some());
        let places_match = match (&assets.places, place_policy) {
            (Some(scope), Some(policy)) => scope.matches(policy, node_id, panel_id),
            (None, None) => true,
            _ => false,
        };
        let upload = match (&assets.panel_upload, policy) {
            (_, None) => assets.panel_upload.clone(),
            (Some(scope), Some(policy)) if scope.matches_policy(policy, node_id, panel_id) => Some(scope.clone()),
            (_, Some(policy)) => PanelUploadScope::from_policy(policy, node_id, panel_id),
        };
        if places_match && assets.panel_upload == upload {
            return Cow::Borrowed(assets);
        }
        let places = place_policy.map(|policy| PanelPlaceScope::new(policy.clone(), node_id, panel_id));
        Cow::Owned(assets.clone().with_panel_upload(upload).with_places(places))
    }
}

impl ConversationPublisher {
    /// Follow the file setting of the person: whether an away device can open files of a panel.
    pub(crate) fn set_files_allowed(&mut self, allowed: bool) {
        self.file_access.set_allowed(allowed);
    }

    /// The current document of a panel that an away device reads.
    pub(crate) fn current_document(&self, panel_id: &str) -> Option<Arc<ConversationDocument>> {
        let document = self.panels.get(panel_id)?.current_doc.as_ref()?;
        Some(Arc::clone(document.document()))
    }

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

        let source = self.file_access.asset_source(node_id, reg);
        // The places are for pictures. A sent file loads only from the sources of this route.
        let roots = ConversationAssetRoots {
            places: None,
            ..source.roots_for_document(&doc)
        };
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
