//! Local picture preview modal starts for staged composer attachments, clicked
//! picture paths in local terminal panels and pictures of local conversations.
//!
//! All file checks and decoding run off the UI thread through the shared
//! [`horizon_core::conversation_assets::ConversationImageWorker`].

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use egui::{ColorImage, Context, ViewportId};
use horizon_conversation::{AssetRef, ComposerAttachment};
use horizon_core::PanelId;
use horizon_core::conversation_assets::{
    ConversationAssetRoots, ImageLoadFailure, ImageLoadPhase, ImageWorkerPayload, MAX_CONVERSATION_ASSET_BYTES,
};

use super::super::file_upload::display_name;
use super::{Failure, FileKind, MAX_TEXTURE_SIDE, Preview, PreviewOrigin, PreviewState, ReadyFile};
use crate::app::HorizonApp;
use crate::terminal_widget::shows_this_computer;

pub(super) struct LocalPictureRequest {
    pub(super) origin: PreviewOrigin,
    pub(super) panel_id: PanelId,
    pub(super) name: String,
    pub(super) display_path: String,
    pub(super) asset: AssetRef,
    /// The files and folders that the decode can read.
    pub(super) roots: ConversationAssetRoots,
    pub(super) viewport: ViewportId,
}

/// The roots that permit only the file that the person selected.
fn only_file(path: PathBuf) -> ConversationAssetRoots {
    ConversationAssetRoots {
        attached_files: vec![path],
        max_bytes: MAX_CONVERSATION_ASSET_BYTES,
        ..ConversationAssetRoots::default()
    }
}

impl HorizonApp {
    /// Open the full-size picture preview modal for a staged composer attachment.
    ///
    /// Decodes the local file off the UI thread through the shared
    /// [`horizon_core::conversation_assets::ConversationImageWorker`] without
    /// spawning a new thread.
    pub(super) fn open_composer_attachment_preview(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        attachment: ComposerAttachment,
    ) {
        if !attachment.is_image {
            return;
        }
        let path = PathBuf::from(attachment.asset.as_str());
        let display_path = attachment.asset.as_str().to_owned();
        self.open_local_picture_preview(
            ctx,
            LocalPictureRequest {
                origin: PreviewOrigin::ComposerAttachment,
                panel_id,
                name: attachment.name,
                display_path,
                asset: attachment.asset,
                roots: only_file(path),
                viewport: ctx.viewport_id(),
            },
        );
    }

    /// Open the full-size picture preview modal for a clicked picture path in a
    /// local terminal panel.
    pub(super) fn start_local_picture_preview(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        target: &str,
        viewport: ViewportId,
    ) {
        if self.sync.is_mirror_panel(panel_id) {
            return;
        }
        if !self.board.panel(panel_id).is_some_and(shows_this_computer) {
            return;
        }
        let name = display_name(Path::new(target));
        let Some(path) = expand_local_path(target) else {
            self.cancel_active_local_decode();
            let refused = Failure::Other(local_decode_failure(&name, ImageLoadFailure::Refused));
            self.sync.file_opens.preview = Some(Preview::new(
                PreviewOrigin::LocalPicture,
                panel_id,
                name,
                target.to_owned(),
                PreviewState::Failed(refused),
                viewport,
            ));
            ctx.request_repaint();
            return;
        };
        let asset = AssetRef::new(path.to_string_lossy().into_owned());
        self.open_local_picture_preview(
            ctx,
            LocalPictureRequest {
                origin: PreviewOrigin::LocalPicture,
                panel_id,
                name,
                display_path: target.to_owned(),
                asset,
                roots: only_file(path),
                viewport,
            },
        );
    }

    pub(super) fn open_local_picture_preview(&mut self, ctx: &Context, request: LocalPictureRequest) {
        self.cancel_active_local_decode();
        let repaint_hook = self.ensure_conversation_repaint_hook(ctx);
        let client = self.conversation_image_worker.client(Some(repaint_hook));
        let max_side = u32::try_from(ctx.input(|input| input.max_texture_side).min(MAX_TEXTURE_SIDE))
            .unwrap_or(4096)
            .max(1);
        let cancel = client.submit(
            0,
            request.asset.clone(),
            request.roots.clone(),
            ImageLoadPhase::Decode { max_side },
        );
        let state = if cancel.is_some() {
            PreviewState::DecodingLocal {
                client,
                asset: request.asset,
                roots: request.roots,
                cancel,
            }
        } else {
            PreviewState::Failed(Failure::Other(format!(
                "Horizon could not queue {} for preview.",
                request.name
            )))
        };
        self.sync.file_opens.preview = Some(Preview::new(
            request.origin,
            request.panel_id,
            request.name,
            request.display_path,
            state,
            request.viewport,
        ));
        ctx.request_repaint();
    }

    pub(super) fn cancel_active_local_decode(&self) {
        if let Some(Preview {
            state: PreviewState::DecodingLocal {
                cancel: Some(cancel), ..
            },
            ..
        }) = &self.sync.file_opens.preview
        {
            cancel.store(true, Ordering::Release);
        }
    }
}

fn expand_local_path(target: &str) -> Option<PathBuf> {
    if let Some(rest) = target.strip_prefix("~/") {
        let home = horizon_core::user_home_dir()?;
        (!rest.is_empty()).then(|| home.join(rest))
    } else {
        Some(PathBuf::from(target))
    }
}

/// The state after the image worker ended the decode of a local picture. A header alone changes nothing.
pub(super) fn decoded_local(
    result: Result<ImageWorkerPayload, ImageLoadFailure>,
    asset: &AssetRef,
    roots: &ConversationAssetRoots,
    name: &str,
) -> Option<PreviewState> {
    match result {
        Ok(ImageWorkerPayload::Decoded { preview, byte_len }) => {
            let path = PathBuf::from(asset.as_str());
            let kind = FileKind::of_path(&path);
            let image = ColorImage::from_rgba_unmultiplied(preview.size.map(|side| side as usize), &preview.rgba);
            Some(PreviewState::Ready(Box::new(ReadyFile::from_local(
                path,
                kind,
                usize::try_from(byte_len).unwrap_or(usize::MAX),
                asset.clone(),
                roots.clone(),
                image,
                preview.file_size,
            ))))
        }
        Ok(ImageWorkerPayload::Header { .. }) => None,
        Err(error) => Some(PreviewState::Failed(Failure::Other(local_decode_failure(name, error)))),
    }
}

fn local_decode_failure(name: &str, error: ImageLoadFailure) -> String {
    match error {
        ImageLoadFailure::Missing => format!("Horizon could not find {name}."),
        ImageLoadFailure::TooLarge => format!("{name} is larger than the preview limit."),
        ImageLoadFailure::Refused => format!("Horizon cannot open {name} for preview."),
        ImageLoadFailure::DecodeError
        | ImageLoadFailure::Transient
        | ImageLoadFailure::RequestRefused
        | ImageLoadFailure::UnsupportedByHome
        | ImageLoadFailure::StreamNotReady => {
            format!("Horizon could not decode {name} as a picture.")
        }
    }
}
