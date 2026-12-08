//! Local asset resolution and off-UI-thread image decoding for conversation embeds.
//!
//! Enforces the conversation file trust boundary:
//! - Never fetches from the network (`http://`, `https://`, `file://`, `data:`,
//!   and UNC/network paths are rejected before touching the filesystem).
//! - Rejects control and bidi/invisible formatting characters.
//! - Resolves paths component by component from the canonical allowed root
//!   (`panel_cwd`, `attached_files`, `agent_output_dirs`, or `agent_sent_files`
//!   from explicit sent-file markers in an AGENT block of this panel's
//!   conversation) without following symlinks out of the allowed source or
//!   touching any path outside it.
//! - Opens the final regular file through the same confined walk and verifies
//!   handle metadata before reading, refusing directories, FIFOs, sockets, and
//!   devices without blocking.
//! - Enforces a file byte-size cap before reading and image dimension/pixel caps
//!   during header probe and decode.

mod resolve;
mod worker;

#[cfg(test)]
mod tests;

use std::fs::File;
use std::path::PathBuf;

use horizon_conversation::AssetRef;
use thiserror::Error;

use crate::picture::{MAX_PICTURE_FILE_BYTES, PreviewPicture};

pub use resolve::{MAX_SYMLINK_HOPS, open_resolved_asset, resolve_asset, resolve_asset_for_open};
pub use worker::{ConversationImageClient, ConversationImageWorker};

/// Maximum file size in bytes accepted for a conversation image asset (20 MiB).
pub const MAX_CONVERSATION_ASSET_BYTES: u64 = MAX_PICTURE_FILE_BYTES;

/// Maximum number of queued jobs held by [`ConversationImageWorker`].
pub const MAX_PENDING_IMAGE_REQUESTS: usize = 32;

/// Allowed filesystem roots for resolving [`AssetRef`] paths in one panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationAssetRoots {
    /// Working directory of the panel; also resolves relative asset paths.
    pub panel_cwd: Option<PathBuf>,
    /// Specific files explicitly attached by the person in this panel.
    pub attached_files: Vec<PathBuf>,
    /// Additional known output directories for the agent (for example its image cache).
    pub agent_output_dirs: Vec<PathBuf>,
    /// Files the agent explicitly sent via sent-file markers in an AGENT block
    /// of this panel's own conversation (populated via
    /// [`horizon_conversation::collect_agent_sent_files`]).
    ///
    /// Never populated from person blocks, tool output, or quoted blocks.
    pub agent_sent_files: Vec<AssetRef>,
    /// Maximum file size in bytes permitted before reading.
    pub max_bytes: u64,
}

impl Default for ConversationAssetRoots {
    fn default() -> Self {
        Self {
            panel_cwd: None,
            attached_files: Vec::new(),
            agent_output_dirs: Vec::new(),
            agent_sent_files: Vec::new(),
            max_bytes: MAX_CONVERSATION_ASSET_BYTES,
        }
    }
}

impl ConversationAssetRoots {
    /// Create roots scoped to `panel_cwd` with the default file size cap.
    #[must_use]
    pub fn for_panel(panel_cwd: Option<PathBuf>) -> Self {
        Self {
            panel_cwd,
            ..Self::default()
        }
    }
}

/// Build the allowed conversation asset sources for one [`crate::Panel`] from its
/// real launch working directory, files attached by the person in that panel, and
/// files explicitly sent by the agent in non-code, non-quote agent blocks of `doc`.
///
/// Agent panels keep their original `launch_cwd` even if the agent changes directory,
/// so `panel_cwd` stays anchored to the directory the panel was launched in.
///
/// Transient or synced-mirror panels represent remote home panels whose
/// `agent_sent_files` name home-filesystem paths; this function always returns
/// empty roots for them so an away device never opens remote paths locally.
#[must_use]
pub fn panel_conversation_asset_roots(
    panel: &crate::Panel,
    doc: &horizon_conversation::ConversationDocument,
) -> ConversationAssetRoots {
    if panel.transient || panel.terminal().is_some_and(crate::Terminal::is_synced_mirror) {
        return ConversationAssetRoots::default();
    }
    ConversationAssetRoots {
        panel_cwd: panel.launch_cwd.clone(),
        attached_files: panel.attached_files().to_vec(),
        agent_output_dirs: Vec::new(),
        agent_sent_files: doc.agent_sent_files.clone(),
        max_bytes: MAX_CONVERSATION_ASSET_BYTES,
    }
}

/// Typed refusal returned by [`resolve_asset`] and [`open_resolved_asset`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum AssetResolveError {
    #[error("asset reference has invalid syntax")]
    InvalidSyntax,
    #[error("network paths and URLs are not permitted")]
    NetworkOrUrlRefused,
    #[error("file does not exist")]
    Missing,
    #[error("file is outside the panel's allowed roots")]
    OutsideAllowedRoots,
    #[error("target is not a regular file")]
    NotRegularFile,
    #[error("file size {bytes} bytes exceeds limit of {max_bytes} bytes")]
    TooLarge { bytes: u64, max_bytes: u64 },
    #[error("file metadata could not be read")]
    Unreadable,
}

/// A validated, canonicalized regular file inside the panel's allowed roots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedAsset {
    pub canonical_path: PathBuf,
    pub byte_len: u64,
}

/// An opened regular file verified through the confined path walk.
#[derive(Debug)]
pub struct OpenedAsset {
    pub resolved: ResolvedAsset,
    pub file: File,
}

/// User-facing failure classification for a conversation image embed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageLoadFailure {
    Missing,
    Refused,
    TooLarge,
    DecodeError,
}

impl ImageLoadFailure {
    /// Whether the UI should offer an **Open** control for this failure state.
    #[must_use]
    pub const fn allows_open(self) -> bool {
        matches!(self, Self::TooLarge | Self::DecodeError)
    }

    /// Short status label displayed in the embed failure state.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Missing => "Missing file",
            Self::Refused => "File refused",
            Self::TooLarge => "Image too large",
            Self::DecodeError => "Could not decode image",
        }
    }
}

/// Map a resolution refusal into the user-facing [`ImageLoadFailure`] classification.
#[must_use]
pub const fn map_resolve_error(err: AssetResolveError) -> ImageLoadFailure {
    match err {
        AssetResolveError::Missing => ImageLoadFailure::Missing,
        AssetResolveError::TooLarge { .. } => ImageLoadFailure::TooLarge,
        AssetResolveError::InvalidSyntax
        | AssetResolveError::NetworkOrUrlRefused
        | AssetResolveError::OutsideAllowedRoots
        | AssetResolveError::NotRegularFile
        | AssetResolveError::Unreadable => ImageLoadFailure::Refused,
    }
}

/// Stage of loading requested from [`ConversationImageWorker`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageLoadPhase {
    /// Read only the image header to learn its intrinsic `[width, height]`.
    ProbeHeader,
    /// Decode pixels and downscale so neither side exceeds `max_side`.
    Decode { max_side: u32 },
}

/// Successful result payload returned by [`ConversationImageWorker`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImageWorkerPayload {
    Header { file_size: [u32; 2], byte_len: u64 },
    Decoded { preview: PreviewPicture, byte_len: u64 },
}

/// One completed job sent back from [`ConversationImageWorker`] to the UI thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageWorkerOutcome {
    pub generation: u64,
    pub asset: AssetRef,
    pub result: Result<ImageWorkerPayload, ImageLoadFailure>,
}
