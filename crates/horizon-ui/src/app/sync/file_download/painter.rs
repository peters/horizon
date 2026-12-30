//! Mirrored-panel [`EmbedPainter`] adapter and document embed-index lookup for sent-file rows.

use egui::Ui;
use horizon_conversation::{AssetRef, BlockId, ConversationDocument, Embed, EmbedKind};
use horizon_core::PanelId;
use horizon_core::sync::{SyncSubscriber, find_block_embed_by_index, find_embed_index_in_block};

use crate::conversation_view::style::ConversationMetrics;
use crate::conversation_view::{ConversationAction, EmbedPainter, SentFileRowState};

use super::ConversationFileDownloads;

/// Single source of truth for whether a mirrored panel supports sent-file downloads
/// (`conversation-files-v1` negotiated with the home, `DeviceRole::Full`, and active stream epoch).
#[must_use]
pub(in crate::app) fn mirrored_sent_files_supported(
    remote_sync: Option<(&SyncSubscriber, &str, &str)>,
    stream_epoch: u64,
) -> bool {
    stream_epoch > 0 && remote_sync.is_some_and(|(sub, node_id, _)| sub.supports_conversation_files(node_id))
}

/// Whether `embed` is a non-picture agent-sent file row in `doc`.
#[must_use]
pub(in crate::app) fn is_non_picture_sent_file(doc: &ConversationDocument, embed: &Embed) -> bool {
    !matches!(embed.kind, EmbedKind::Image) && doc.agent_sent_files.iter().any(|sent| sent == &embed.asset)
}

/// Adapter around a mirrored panel's [`EmbedPainter`] that supplies [`SentFileRowState`]
/// only for non-picture embeds listed in `doc.agent_sent_files` when the home supports
/// `conversation-files-v1` and this device has Full access.
pub(in crate::app) struct MirroredSentFilePainter<'a, P: EmbedPainter> {
    inner: &'a mut P,
    downloads: &'a ConversationFileDownloads,
    panel_id: PanelId,
    stream_epoch: u64,
    doc: &'a ConversationDocument,
    supported: bool,
}

impl<'a, P: EmbedPainter> MirroredSentFilePainter<'a, P> {
    #[must_use]
    pub(in crate::app) fn new(
        inner: &'a mut P,
        downloads: &'a ConversationFileDownloads,
        panel_id: PanelId,
        stream_epoch: u64,
        doc: &'a ConversationDocument,
        supported: bool,
    ) -> Self {
        Self {
            inner,
            downloads,
            panel_id,
            stream_epoch,
            doc,
            supported,
        }
    }
}

impl<P: EmbedPainter> EmbedPainter for MirroredSentFilePainter<'_, P> {
    fn begin_frame(&mut self, ctx: &egui::Context) {
        self.inner.begin_frame(ctx);
    }

    fn set_document_revision(&mut self, revision: u64) {
        self.inner.set_document_revision(revision);
    }

    fn known_image_size(&self, asset: &AssetRef) -> Option<[u32; 2]> {
        self.inner.known_image_size(asset)
    }

    fn sent_file_row_state(&self, embed: &Embed) -> Option<SentFileRowState> {
        if !self.supported || self.stream_epoch == 0 || !is_non_picture_sent_file(self.doc, embed) {
            return None;
        }
        Some(self.downloads.row_state(self.panel_id, self.stream_epoch, embed))
    }

    fn measure_embed_height(
        &self,
        ui: &mut Ui,
        embed: &Embed,
        max_width: f32,
        metrics: &ConversationMetrics,
    ) -> Option<f32> {
        self.inner.measure_embed_height(ui, embed, max_width, metrics)
    }

    fn paint_embed(
        &mut self,
        ui: &mut Ui,
        block_id: BlockId,
        embed: &Embed,
        max_width: f32,
        metrics: &ConversationMetrics,
    ) -> Option<ConversationAction> {
        self.inner.paint_embed(ui, block_id, embed, max_width, metrics)
    }

    fn end_frame(&mut self) {
        self.inner.end_frame();
    }
}

/// Find the `embed_index` and [`Embed`] for a non-picture sent-file action inside `doc`.
///
/// Delegates to [`find_embed`], so the index always agrees with the home publisher.
#[must_use]
pub(in crate::app) fn find_sent_file_embed<'a>(
    doc: &'a ConversationDocument,
    block_id: BlockId,
    asset: &AssetRef,
) -> Option<(u32, &'a Embed)> {
    find_embed(doc, block_id, asset).filter(|(_, embed)| !matches!(embed.kind, EmbedKind::Image))
}

/// Find the `embed_index` and [`Embed`] of `asset` in one block of `doc`, for a file or a picture.
#[must_use]
pub(in crate::app) fn find_embed<'a>(
    doc: &'a ConversationDocument,
    block_id: BlockId,
    asset: &AssetRef,
) -> Option<(u32, &'a Embed)> {
    let block = doc.blocks.iter().find(|b| b.id == block_id)?;
    let embed_index = find_embed_index_in_block(block, asset)?;
    Some((embed_index, find_block_embed_by_index(block, embed_index)?))
}
