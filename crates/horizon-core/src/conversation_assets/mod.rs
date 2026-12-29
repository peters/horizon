//! Local asset resolution and off-UI-thread image decoding for conversation embeds.
//!
//! Enforces the conversation file trust boundary:
//! - Never fetches from the network (`http://`, `https://`, `file://`, `data:`,
//!   and UNC/network paths are rejected before touching the filesystem).
//! - Rejects control and bidi/invisible formatting characters.
//! - Resolves paths component by component from the canonical allowed root
//!   (`panel_cwd`, `attached_files`, `agent_output_dirs`, `panel_upload` for
//!   this panel's own private Device Sync upload folder, or `agent_sent_files`
//!   from explicit sent-file markers in an AGENT block of this panel's
//!   conversation, or `places` for a picture in a place that the panel file
//!   preview of this panel serves) without following symlinks out of the allowed source or
//!   touching any path outside it.
//! - Serves the private copy of a picture that the agent sent when the original has no file (`kept`).
//! - Opens the final regular file through the same confined walk and verifies
//!   handle metadata before reading, refusing directories, FIFOs, sockets, and
//!   devices without blocking.
//! - Enforces a file byte-size cap before reading and image dimension/pixel caps
//!   during header probe and decode.

mod dir_identity;
mod kept;
mod places;
mod resolve;
mod upload;
mod worker;

#[cfg(test)]
mod tests;

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use horizon_conversation::{AssetRef, SentPictures};
use thiserror::Error;

use crate::picture::{MAX_PICTURE_FILE_BYTES, PreviewPicture};
use crate::sync::PanelFilePolicy;

pub use kept::SentPictureKeeper;
pub use places::PanelPlaceScope;
pub use resolve::{MAX_SYMLINK_HOPS, open_resolved_asset, resolve_asset, resolve_asset_for_open};
pub use upload::PanelUploadScope;
pub use worker::{ConversationImageClient, ConversationImageWorker, ImageWorkerSubmitRefusal};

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
    /// Panel-scoped Device Sync upload policy granting read access only to
    /// complete uploads in this panel's own private upload folder.
    pub panel_upload: Option<PanelUploadScope>,
    /// Files the agent explicitly sent via sent-file markers in an AGENT block
    /// of this panel's own conversation (populated via
    /// [`horizon_conversation::collect_agent_sent_files`]).
    ///
    /// Never populated from person blocks, tool output, or quoted blocks.
    pub agent_sent_files: Vec<AssetRef>,
    /// Places that the panel file preview of this panel serves, for pictures only.
    pub places: Option<PanelPlaceScope>,
    /// Maximum file size in bytes permitted before reading.
    pub max_bytes: u64,
}

impl Default for ConversationAssetRoots {
    fn default() -> Self {
        Self {
            panel_cwd: None,
            attached_files: Vec::new(),
            agent_output_dirs: Vec::new(),
            panel_upload: None,
            agent_sent_files: Vec::new(),
            places: None,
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

/// Panel-owned inputs to [`ConversationAssetRoots`] shared by the desktop
/// conversation view and the home picture server.
///
/// Always carries the panel's real `launch_cwd` (never a process-directory `.`
/// fallback), known non-credential output subdirectories for the panel's agent
/// kind, and files explicitly attached by the person in that panel.
/// Transient or synced-mirror panels produce [`Self::disallowed`], which always
/// builds empty roots (including no `agent_output_dirs` or `agent_sent_files`)
/// so a remote mirror never opens local paths.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PanelConversationAssetSource {
    /// Whether this panel may resolve local files (`false` for transient or synced-mirror panels).
    pub allow_local_resolution: bool,
    /// Launch working directory of the panel, if any. Never falls back to `.`.
    pub launch_cwd: Option<PathBuf>,
    /// Files explicitly attached by the person in this panel.
    pub attached_files: Vec<PathBuf>,
    /// Known non-credential output directories for this panel's agent kind.
    pub agent_output_dirs: Vec<PathBuf>,
    /// Panel-scoped Device Sync upload policy for this panel's own private upload folder.
    pub panel_upload: Option<PanelUploadScope>,
    /// Places that the panel file preview of this panel serves, for pictures only.
    pub places: Option<PanelPlaceScope>,
    /// The sent messages of the session log. They name the pictures of `[Image #n]` and give no access.
    pub sent_pictures: Option<Arc<SentPictures>>,
}

/// Known non-credential artifact, image-cache, and scratch subdirectories for
/// supported coding agents derived from explicit root directories.
///
/// Honors `claude_config_dir` (`CLAUDE_CONFIG_DIR`, else `$HOME/.claude`) and
/// `codex_home_dir` (`CODEX_HOME`, else `$HOME/.codex`). Relative paths are
/// ignored so resolution never falls back to Horizon's own process directory.
/// Root agent configuration folders themselves are intentionally excluded so
/// sign-in files never enter `agent_output_dirs`. Every returned directory
/// still passes through the confined `openat`/`O_NOFOLLOW` resolver and
/// private upload tree guard.
#[must_use]
pub fn agent_output_dirs_from_roots(
    kind: crate::PanelKind,
    home_dir: Option<&Path>,
    claude_config_dir: Option<&Path>,
    codex_home_dir: Option<&Path>,
) -> Vec<PathBuf> {
    let abs_home = home_dir.filter(|path| path.is_absolute());
    match kind {
        crate::PanelKind::Agy => {
            let Some(home) = abs_home else {
                return Vec::new();
            };
            vec![
                home.join(".gemini").join("antigravity-cli").join("brain"),
                home.join(".gemini").join("antigravity-cli").join("scratch"),
                home.join(".gemini").join("antigravity-cli").join("media_cas"),
                home.join(".gemini").join("tmp"),
            ]
        }
        crate::PanelKind::Claude => {
            let root = match claude_config_dir {
                Some(dir) if dir.is_absolute() => Some(dir.to_path_buf()),
                Some(_) => None,
                None => abs_home.map(|home| home.join(".claude")),
            };
            let Some(root) = root else {
                return Vec::new();
            };
            vec![
                root.join("image-cache"),
                root.join("paste-cache"),
                root.join("downloads"),
            ]
        }
        crate::PanelKind::Codex => {
            let root = match codex_home_dir {
                Some(dir) if dir.is_absolute() => Some(dir.to_path_buf()),
                Some(_) => None,
                None => abs_home.map(|home| home.join(".codex")),
            };
            let Some(root) = root else {
                return Vec::new();
            };
            vec![
                root.join("generated_images"),
                root.join("attachments"),
                root.join("cache"),
                root.join(".tmp"),
            ]
        }
        _ => Vec::new(),
    }
}

/// Known non-credential output subdirectories for `kind` resolved from the
/// current process environment (`HOME`, `CLAUDE_CONFIG_DIR`, `CODEX_HOME`).
#[must_use]
pub fn default_agent_output_dirs(kind: crate::PanelKind) -> Vec<PathBuf> {
    agent_output_dirs_from_roots(
        kind,
        crate::user_home_dir().as_deref(),
        crate::claude_config_dir().as_deref(),
        crate::codex_home_dir().as_deref(),
    )
}

impl PanelConversationAssetSource {
    /// Source for a panel that must never resolve local files (transient or synced mirror).
    #[must_use]
    pub const fn disallowed() -> Self {
        Self {
            allow_local_resolution: false,
            launch_cwd: None,
            attached_files: Vec::new(),
            agent_output_dirs: Vec::new(),
            panel_upload: None,
            places: None,
            sent_pictures: None,
        }
    }

    /// Source for a local panel with an optional launch directory and attached files.
    #[must_use]
    pub fn local(launch_cwd: Option<PathBuf>, attached_files: Vec<PathBuf>) -> Self {
        Self {
            allow_local_resolution: true,
            launch_cwd,
            attached_files,
            agent_output_dirs: Vec::new(),
            panel_upload: None,
            places: None,
            sent_pictures: None,
        }
    }

    /// Attach known agent output directories to a local panel source.
    ///
    /// Has no effect on a [`Self::disallowed`] source so transient and synced-mirror
    /// panels never gain access to local agent folders.
    #[must_use]
    pub fn with_agent_output_dirs(mut self, agent_output_dirs: Vec<PathBuf>) -> Self {
        if self.allow_local_resolution {
            self.agent_output_dirs = agent_output_dirs;
        }
        self
    }

    /// Attach a [`PanelUploadScope`] to a local panel source.
    ///
    /// Has no effect on a [`Self::disallowed`] source so transient and synced-mirror
    /// panels never gain access to local upload folders.
    #[must_use]
    pub fn with_panel_upload(mut self, panel_upload: Option<PanelUploadScope>) -> Self {
        if self.allow_local_resolution {
            self.panel_upload = panel_upload;
        }
        self
    }

    /// Attach a [`PanelPlaceScope`] to a local panel source.
    ///
    /// Has no effect on a [`Self::disallowed`] source, so a transient or synced-mirror panel
    /// never opens a local file for a path of another computer.
    #[must_use]
    pub fn with_places(mut self, places: Option<PanelPlaceScope>) -> Self {
        if self.allow_local_resolution {
            self.places = places;
        }
        self
    }

    /// Capture the panel-owned asset inputs for one [`crate::Panel`].
    #[must_use]
    pub fn from_panel(panel: &crate::Panel) -> Self {
        Self::from_panel_with_upload(panel, None)
    }

    /// Capture the panel-owned asset inputs for one [`crate::Panel`] along with
    /// its private Device Sync upload folder derived from `(node_id, panel.local_id)`, and the
    /// places of its file preview when the panel runs on this computer.
    #[must_use]
    pub fn from_panel_for_node(panel: &crate::Panel, node_id: &str) -> Self {
        if panel.transient || panel.terminal().is_some_and(crate::Terminal::is_synced_mirror) {
            return Self::disallowed();
        }
        let policy = PanelFilePolicy::from_env();
        let upload = PanelUploadScope::from_policy(&policy, node_id, &panel.local_id);
        let runs_here =
            panel.kind != crate::PanelKind::Ssh && panel.remote_workspace().is_none() && panel.machine().is_none();
        Self::from_panel_with_upload(panel, upload)
            .with_places(runs_here.then(|| PanelPlaceScope::new(policy, node_id, &panel.local_id)))
    }

    /// Capture the panel-owned asset inputs for one [`crate::Panel`] with an
    /// explicit [`PanelUploadScope`].
    ///
    /// Transient and synced-mirror panels always produce [`Self::disallowed`].
    #[must_use]
    pub fn from_panel_with_upload(panel: &crate::Panel, panel_upload: Option<PanelUploadScope>) -> Self {
        if panel.transient || panel.terminal().is_some_and(crate::Terminal::is_synced_mirror) {
            return Self::disallowed();
        }
        let source = Self::local(panel.launch_cwd.clone(), panel.attached_files().to_vec())
            .with_agent_output_dirs(default_agent_output_dirs(panel.kind))
            .with_panel_upload(panel_upload);
        Self {
            sent_pictures: panel.sent_pictures().cloned(),
            ..source
        }
    }

    /// Build [`ConversationAssetRoots`] for `doc` from this panel source.
    ///
    /// Both the desktop conversation view (via [`panel_conversation_asset_roots_for_node`])
    /// and the home picture server call this single function so their allowed
    /// roots are identical by construction.
    #[must_use]
    pub fn roots_for_document(&self, doc: &horizon_conversation::ConversationDocument) -> ConversationAssetRoots {
        if !self.allow_local_resolution {
            return ConversationAssetRoots::default();
        }
        ConversationAssetRoots {
            panel_cwd: self.launch_cwd.clone(),
            attached_files: self.attached_files.clone(),
            agent_output_dirs: self.agent_output_dirs.clone(),
            panel_upload: self.panel_upload.clone(),
            agent_sent_files: doc.agent_sent_files.clone(),
            places: self.places.clone(),
            max_bytes: MAX_CONVERSATION_ASSET_BYTES,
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
    PanelConversationAssetSource::from_panel(panel).roots_for_document(doc)
}

/// Build [`ConversationAssetRoots`] for one [`crate::Panel`], including its own
/// private Device Sync upload folder for `(node_id, panel.local_id)`.
#[must_use]
pub fn panel_conversation_asset_roots_for_node(
    panel: &crate::Panel,
    doc: &horizon_conversation::ConversationDocument,
    node_id: &str,
) -> ConversationAssetRoots {
    PanelConversationAssetSource::from_panel_for_node(panel, node_id).roots_for_document(doc)
}

/// Build [`ConversationAssetRoots`] for one [`crate::Panel`] with an explicit
/// [`PanelUploadScope`].
#[must_use]
pub fn panel_conversation_asset_roots_with_upload(
    panel: &crate::Panel,
    doc: &horizon_conversation::ConversationDocument,
    panel_upload: Option<PanelUploadScope>,
) -> ConversationAssetRoots {
    PanelConversationAssetSource::from_panel_with_upload(panel, panel_upload).roots_for_document(doc)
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
    /// The file is in a private folder that Horizon keeps for the requesting
    /// panel: an upload of that panel, or the copy of a picture that its agent
    /// sent. These folders are below a refused folder of Horizon, so the
    /// refuse list must not apply to the file.
    pub own_private_file: bool,
}

/// User-facing failure classification for a conversation image embed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageLoadFailure {
    Missing,
    Refused,
    TooLarge,
    DecodeError,
    /// Temporary transport or peer-busy failure; keep any reserved box while
    /// retrying, then show the failed state in that box once retries are exhausted.
    Transient,
    /// Backend refused to start the request (for example transport unavailable
    /// or per-subscriber cap exhausted with no other in-flight request).
    RequestRefused,
    /// The paired home device does not advertise `conversation-pictures-v1`.
    UnsupportedByHome,
    /// The mirrored conversation stream is not ready to serve pictures yet.
    StreamNotReady,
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
            Self::Transient => "Picture not loaded: home is busy",
            Self::RequestRefused => "Picture not loaded: request refused",
            Self::UnsupportedByHome => "Picture not loaded: home does not send pictures",
            Self::StreamNotReady => "Picture not loaded: stream not ready",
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
