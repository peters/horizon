//! Host-delivered file drop offers and atomic attachment-limit validation for
//! the conversation composer (zero filesystem I/O).

use std::path::PathBuf;

use horizon_conversation::{ComposerAction, ComposerLimits, DocumentLimits, ImageAttachmentData};
use thiserror::Error;

/// Description of a dropped file offered to the composer by the host's
/// file-drop router (for example `app/file_drop.rs` after resolving the native
/// X11, Wayland, or macOS drop position).
///
/// The composer performs no file I/O; when the host already knows the file
/// size, passing `byte_size` lets [`super::ComposerWidgetState::offer_dropped_files`]
/// refuse oversized drops immediately.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DroppedFileOffer {
    /// Local path reported by the windowing system or host drop router.
    pub path: PathBuf,
    /// Optional known byte size checked against [`ComposerLimits::MAX_ATTACHMENT_BYTES`].
    pub byte_size: Option<usize>,
}

impl DroppedFileOffer {
    /// Construct an offer from a dropped file path with no pre-checked byte size.
    #[must_use]
    pub fn from_path(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            byte_size: None,
        }
    }

    /// Construct an offer from a dropped file path and its known byte size.
    #[must_use]
    pub fn with_size(path: impl Into<PathBuf>, byte_size: usize) -> Self {
        Self {
            path: path.into(),
            byte_size: Some(byte_size),
        }
    }
}

/// Typed refusal returned by [`super::ComposerWidgetState::offer_dropped_files`]
/// when a host-delivered file drop cannot be accepted.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ComposerDropRefusal {
    /// The panel has no live agent, so the composer is disabled.
    #[error("cannot attach files when the agent has ended")]
    Disabled,
    /// Accepting the offered files would exceed [`ComposerLimits::MAX_ATTACHMENTS`].
    #[error("attachment count {count} exceeds limit of {max}")]
    TooManyAttachments { count: usize, max: usize },
    /// An offered file's known byte size exceeds [`ComposerLimits::MAX_ATTACHMENT_BYTES`].
    #[error("attachment size {len} bytes exceeds limit of {max} bytes")]
    AttachmentTooLarge { path: PathBuf, len: usize, max: usize },
    /// An offered file path is empty.
    #[error("attachment path must not be empty")]
    EmptyPath,
    /// An offered file path exceeds [`DocumentLimits::MAX_ASSET_REF_BYTES`].
    #[error("attachment reference length {len} bytes exceeds limit of {max} bytes")]
    InvalidAttachmentRef { path: PathBuf, len: usize, max: usize },
}

pub(super) fn validate_dropped_files(
    accepts_input: bool,
    existing_count: usize,
    files: &[DroppedFileOffer],
) -> Result<Vec<ComposerAction>, ComposerDropRefusal> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    if !accepts_input {
        return Err(ComposerDropRefusal::Disabled);
    }
    let total = existing_count.saturating_add(files.len());
    if total > ComposerLimits::MAX_ATTACHMENTS {
        return Err(ComposerDropRefusal::TooManyAttachments {
            count: total,
            max: ComposerLimits::MAX_ATTACHMENTS,
        });
    }
    let mut actions = Vec::with_capacity(files.len());
    for file in files {
        if let Some(len) = file.byte_size
            && len > ComposerLimits::MAX_ATTACHMENT_BYTES
        {
            return Err(ComposerDropRefusal::AttachmentTooLarge {
                path: file.path.clone(),
                len,
                max: ComposerLimits::MAX_ATTACHMENT_BYTES,
            });
        }
        let path_str = file.path.to_string_lossy();
        if path_str.is_empty() {
            return Err(ComposerDropRefusal::EmptyPath);
        }
        if path_str.len() > DocumentLimits::MAX_ASSET_REF_BYTES {
            return Err(ComposerDropRefusal::InvalidAttachmentRef {
                path: file.path.clone(),
                len: path_str.len(),
                max: DocumentLimits::MAX_ASSET_REF_BYTES,
            });
        }
        actions.push(ComposerAction::AttachImage(ImageAttachmentData::DroppedPath {
            path: path_str.into_owned(),
        }));
    }
    Ok(actions)
}
