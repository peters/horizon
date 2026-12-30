//! Preview of a picture that the person clicked in Conversation view.
//!
//! A picture of a local panel decodes from its file, with the folders that the panel can already read. A picture of
//! a mirrored panel is on the home. The preview first asks for the original file, as a click on a path does. When the
//! home does not send the original, the preview asks for the smaller copy that the picture card uses, and the window
//! says so. The home names that copy by its place in the document, so this request opens no new path.

use std::path::Path;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use egui::Context;
use horizon_conversation::{AssetRef, ComposerAttachment};
use horizon_core::PanelId;
use horizon_core::conversation_assets::ConversationAssetRoots;
use horizon_core::sync::{
    CONVERSATION_PICTURE_MAX_SIDE, ConversationPictureClientHandle, ConversationPictureDelivery,
    ConversationPictureFetchRequest, ConversationPictureRequestRefusal, ConversationPictureResult, FetchedPanelFile,
    PANEL_FILE_MEDIA_JPEG, PANEL_FILE_MEDIA_PNG, SyncConversationPictureFormat,
};

use super::super::file_upload::display_name;
use super::local::LocalPictureRequest;
use super::{Failure, Preview, PreviewOrigin, PreviewState};
use crate::app::HorizonApp;

/// A picture of an agent panel that the person clicked to see in the preview window.
#[derive(Clone, Debug)]
pub(in crate::app) enum PicturePreviewRequest {
    /// A picture in the draft of the composer.
    Attachment(ComposerAttachment),
    /// A picture in the conversation of a local panel, and the folders that the panel can read.
    Local {
        asset: AssetRef,
        roots: ConversationAssetRoots,
    },
    /// A picture in the conversation of a mirrored panel.
    Home(HomePicture),
}

/// The place of a picture in the conversation document of a home panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct HomePicture {
    pub(in crate::app) asset: AssetRef,
    pub(in crate::app) stream_epoch: u64,
    pub(in crate::app) revision: u64,
    pub(in crate::app) block_id: u64,
    pub(in crate::app) embed_index: u32,
}

/// The copy that the home makes for the picture card. It replaces an original that the home does not send.
pub(super) struct SmallerCopy {
    client: ConversationPictureClientHandle,
    request: ConversationPictureFetchRequest,
    path: String,
    /// Why the window shows the copy. It stays empty while the window shows the original or a copy of the same size.
    pub(super) note: Option<String>,
}

impl SmallerCopy {
    fn fetch(&self, cause: Failure) -> SmallerCopyFetch {
        SmallerCopyFetch {
            client: self.client.clone(),
            request: self.request.clone(),
            path: self.path.clone(),
            cause,
            pending: None,
        }
    }
}

/// The request for the smaller copy. A drop cancels it.
pub(super) struct SmallerCopyFetch {
    client: ConversationPictureClientHandle,
    request: ConversationPictureFetchRequest,
    path: String,
    /// Why the home did not send the original.
    cause: Failure,
    pending: Option<(u64, Receiver<ConversationPictureDelivery>)>,
}

/// The smaller copy that arrived, and the note for the window.
pub(super) struct ArrivedCopy {
    pub(super) file: FetchedPanelFile,
    pub(super) note: Option<String>,
}

impl SmallerCopyFetch {
    /// The copy, or the cause of the missing original when the home sends no copy. `None` while the request waits.
    pub(super) fn poll(&mut self) -> Option<Result<ArrivedCopy, Failure>> {
        let Some((_, reply)) = &self.pending else {
            let (tx, reply) = channel();
            return match self.client.try_request(self.request.clone(), 0, tx, None) {
                Ok(id) => {
                    self.pending = Some((id, reply));
                    None
                }
                // The picture cards use all requests now. The next frame asks again.
                Err(ConversationPictureRequestRefusal::CapacityFull) => None,
                Err(_) => Some(Err(self.take_cause())),
            };
        };
        let delivery = match reply.try_recv() {
            Ok(delivery) => Some(delivery),
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => None,
        };
        self.pending = None;
        Some(
            delivery
                .and_then(|delivery| self.arrived(delivery.result))
                .ok_or_else(|| self.take_cause()),
        )
    }

    fn arrived(&self, result: ConversationPictureResult) -> Option<ArrivedCopy> {
        let ConversationPictureResult::Ready {
            original_size,
            encoded_size,
            format,
            bytes,
            ..
        } = result
        else {
            return None;
        };
        let media_type = match format {
            SyncConversationPictureFormat::Png => PANEL_FILE_MEDIA_PNG,
            SyncConversationPictureFormat::Jpeg => PANEL_FILE_MEDIA_JPEG,
            SyncConversationPictureFormat::Unspecified => return None,
        };
        Some(ArrivedCopy {
            file: FetchedPanelFile {
                node_id: self.request.node_id.clone(),
                panel_id: self.request.panel_id.clone(),
                path: self.path.clone(),
                media_type: media_type.to_owned(),
                bytes,
            },
            note: (original_size != encoded_size).then(|| smaller_copy_note(original_size, &self.cause)),
        })
    }

    fn take_cause(&mut self) -> Failure {
        std::mem::replace(&mut self.cause, Failure::Refused)
    }
}

impl Drop for SmallerCopyFetch {
    fn drop(&mut self) {
        if let Some((id, _)) = self.pending.take() {
            self.client.cancel(id);
        }
    }
}

/// The state after the home did not send the original.
pub(super) fn without_original(smaller: Option<&SmallerCopy>, cause: Failure) -> PreviewState {
    match smaller {
        Some(smaller) => PreviewState::GettingSmaller(smaller.fetch(cause)),
        None => PreviewState::Failed(cause),
    }
}

pub(super) fn smaller_copy_note([width, height]: [u32; 2], cause: &Failure) -> String {
    let cause = match cause {
        Failure::Refused => "The home did not send the original file.",
        Failure::Other(text) => text,
    };
    format!("Smaller copy of a {width} × {height} picture. {cause}")
}

impl HorizonApp {
    /// Open the preview window for a picture that the person clicked in an agent panel.
    pub(in crate::app) fn open_picture_preview(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        request: PicturePreviewRequest,
    ) {
        match request {
            PicturePreviewRequest::Attachment(attachment) => {
                self.open_composer_attachment_preview(ctx, panel_id, attachment);
            }
            PicturePreviewRequest::Local { asset, roots } => {
                let path = asset.as_str().to_owned();
                self.open_local_picture_preview(
                    ctx,
                    LocalPictureRequest {
                        origin: PreviewOrigin::LocalPicture,
                        panel_id,
                        name: display_name(Path::new(&path)),
                        display_path: path,
                        asset,
                        roots,
                        viewport: ctx.viewport_id(),
                    },
                );
            }
            PicturePreviewRequest::Home(picture) => self.open_home_picture_preview(ctx, panel_id, &picture),
        }
    }

    fn open_home_picture_preview(&mut self, ctx: &Context, panel_id: PanelId, picture: &HomePicture) {
        if !self.sync.is_mirror_panel(panel_id) {
            return;
        }
        self.cancel_active_local_decode();
        let path = picture.asset.as_str().to_owned();
        let name = display_name(Path::new(&path));
        let smaller = self.smaller_copy(panel_id, picture);
        let state = match self.request_home_file(panel_id, &path, &name) {
            Ok(handle) => PreviewState::Getting(handle),
            Err(cause) => without_original(smaller.as_ref(), cause),
        };
        let mut preview = Preview::new(PreviewOrigin::HomeFile, panel_id, name, path, state, ctx.viewport_id());
        preview.smaller = smaller;
        self.sync.file_opens.preview = Some(preview);
        ctx.request_repaint();
    }

    /// The smaller copy of the picture. An offline home sends no copy, and a request to it would only wait.
    fn smaller_copy(&self, panel_id: PanelId, picture: &HomePicture) -> Option<SmallerCopy> {
        let (node_id, remote_panel_id) = self.sync.remote_panel_key(panel_id)?;
        if !self.sync.home_node_reachable(&node_id) {
            return None;
        }
        Some(SmallerCopy {
            client: self.sync.subscriber()?.conversation_picture_client(),
            request: ConversationPictureFetchRequest {
                node_id,
                panel_id: remote_panel_id,
                stream_epoch: picture.stream_epoch,
                revision: picture.revision,
                block_id: picture.block_id,
                embed_index: picture.embed_index,
                max_side: CONVERSATION_PICTURE_MAX_SIDE,
            },
            path: picture.asset.as_str().to_owned(),
            note: None,
        })
    }
}

#[cfg(test)]
mod tests;
