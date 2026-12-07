//! Local asset resolution and off-UI-thread image decoding for conversation embeds.
//!
//! Enforces the conversation file trust boundary:
//! - Never fetches from the network (`http://`, `https://`, `file://`, `data:`,
//!   and UNC/network paths are rejected before touching the filesystem).
//! - Rejects control and bidi/invisible formatting characters.
//! - Resolves paths only inside the panel's allowed roots (`panel_cwd`,
//!   `attached_files`, `agent_output_dirs`, or `agent_sent_files` from explicit
//!   sent-file markers in an AGENT block of this panel's conversation),
//!   canonicalizing both root/parent and target to prevent `..` traversal and
//!   symlink escapes.
//! - Refuses non-regular files (directories, FIFOs, sockets, devices) before
//!   opening them.
//! - Enforces a file byte-size cap before reading and image dimension/pixel caps
//!   during header probe and decode.

use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::thread::{self, JoinHandle};

use horizon_conversation::{AssetRef, DocumentLimits, is_forbidden_asset_char, is_network_or_url_ref};
use thiserror::Error;

use crate::picture::{
    MAX_PICTURE_FILE_BYTES, PictureError, PreviewPicture, decode_preview_from_file, probe_dimensions_from_file,
};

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

/// Typed refusal returned by [`resolve_asset`].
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

/// Resolve `asset` to a real regular file inside `roots`.
///
/// Never performs network I/O and never opens special files (such as FIFOs or devices).
///
/// # Errors
/// Returns [`AssetResolveError`] when syntax validation, root confinement, regular-file
/// checks, or the byte-size cap fails.
pub fn resolve_asset(asset: &AssetRef, roots: &ConversationAssetRoots) -> Result<ResolvedAsset, AssetResolveError> {
    let home = crate::user_home_dir();
    resolve_asset_with_home(asset, roots, home.as_deref())
}

fn resolve_asset_with_home(
    asset: &AssetRef,
    roots: &ConversationAssetRoots,
    home_dir: Option<&Path>,
) -> Result<ResolvedAsset, AssetResolveError> {
    let raw = asset.as_str();
    if raw.is_empty() || raw.len() > DocumentLimits::MAX_ASSET_REF_BYTES {
        return Err(AssetResolveError::InvalidSyntax);
    }
    if raw.chars().any(is_forbidden_asset_char) {
        return Err(AssetResolveError::InvalidSyntax);
    }
    if is_network_or_url_ref(raw) {
        return Err(AssetResolveError::NetworkOrUrlRefused);
    }

    let candidate = build_candidate_path(raw, roots, home_dir)?;
    let is_agent_sent = is_lexically_agent_sent_file(&candidate, roots, home_dir);

    // Refuse paths that lexically escape the allowed roots before touching the
    // filesystem so the error never reveals whether an outside-root file exists.
    if !is_agent_sent && !is_lexically_inside_allowed_roots(&candidate, roots) {
        return Err(AssetResolveError::OutsideAllowedRoots);
    }

    // Check symlink metadata first so a FIFO, socket, or device is rejected before canonicalize/open.
    let pre_meta = std::fs::symlink_metadata(&candidate).map_err(|err| map_io_error(&err))?;
    if !pre_meta.file_type().is_file() && !pre_meta.file_type().is_symlink() {
        return Err(AssetResolveError::NotRegularFile);
    }

    let canon = match std::fs::canonicalize(&candidate) {
        Ok(canon) => canon,
        Err(err) if pre_meta.file_type().is_symlink() && err.kind() == ErrorKind::NotFound => {
            if let Ok(target) = std::fs::read_link(&candidate) {
                let resolved_link = if target.is_absolute() {
                    target
                } else {
                    candidate.parent().map_or(target.clone(), |p| p.join(&target))
                };
                let inside_sent_parent = is_agent_sent
                    && candidate.parent().is_some_and(|parent| {
                        is_lexically_contained_in_dir(&lexical_normalize(&resolved_link), parent)
                    });
                if !inside_sent_parent && !is_lexically_inside_allowed_roots(&resolved_link, roots) {
                    return Err(AssetResolveError::OutsideAllowedRoots);
                }
            }
            return Err(AssetResolveError::Missing);
        }
        Err(err) => return Err(map_io_error(&err)),
    };
    let canon_meta = std::fs::symlink_metadata(&canon).map_err(|err| map_io_error(&err))?;
    if !canon_meta.file_type().is_file() {
        return Err(AssetResolveError::NotRegularFile);
    }

    let allowed_via_sent = is_agent_sent
        && candidate
            .parent()
            .is_some_and(|parent| is_contained_in_dir(&canon, parent));
    if !allowed_via_sent && !is_inside_allowed_roots(&canon, roots) {
        return Err(AssetResolveError::OutsideAllowedRoots);
    }

    let byte_len = canon_meta.len();
    if byte_len > roots.max_bytes {
        return Err(AssetResolveError::TooLarge {
            bytes: byte_len,
            max_bytes: roots.max_bytes,
        });
    }

    Ok(ResolvedAsset {
        canonical_path: canon,
        byte_len,
    })
}

fn build_candidate_path(
    raw: &str,
    roots: &ConversationAssetRoots,
    home_dir: Option<&Path>,
) -> Result<PathBuf, AssetResolveError> {
    if let Some(rest) = raw.strip_prefix("~/") {
        let Some(home) = home_dir else {
            return Err(AssetResolveError::OutsideAllowedRoots);
        };
        if rest.is_empty() {
            return Err(AssetResolveError::InvalidSyntax);
        }
        return Ok(home.join(rest));
    }
    if raw.starts_with('~') {
        return Err(AssetResolveError::OutsideAllowedRoots);
    }

    let path = Path::new(raw);
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }

    let Some(cwd) = &roots.panel_cwd else {
        return Err(AssetResolveError::OutsideAllowedRoots);
    };
    Ok(cwd.join(path))
}

fn has_parent_dir_component(path: &Path) -> bool {
    path.components().any(|c| matches!(c, Component::ParentDir))
}

fn is_lexically_agent_sent_file(candidate: &Path, roots: &ConversationAssetRoots, home_dir: Option<&Path>) -> bool {
    if roots.agent_sent_files.is_empty() || has_parent_dir_component(candidate) || candidate.parent().is_none() {
        return false;
    }
    let norm_candidate = lexical_normalize(candidate);
    for sent in &roots.agent_sent_files {
        let raw = sent.as_str();
        if raw.is_empty()
            || raw.len() > DocumentLimits::MAX_ASSET_REF_BYTES
            || raw.chars().any(is_forbidden_asset_char)
            || is_network_or_url_ref(raw)
        {
            continue;
        }
        let Ok(sent_candidate) = build_candidate_path(raw, roots, home_dir) else {
            continue;
        };
        if has_parent_dir_component(&sent_candidate) {
            continue;
        }
        if lexical_normalize(&sent_candidate) == norm_candidate {
            return true;
        }
    }
    false
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else if !matches!(
                    out.components().next_back(),
                    Some(Component::RootDir | Component::Prefix(_))
                ) {
                    out.push(comp);
                }
            }
            other => out.push(other),
        }
    }
    out
}

fn is_lexically_contained_in_dir(norm_target: &Path, dir: &Path) -> bool {
    let check = |base: &Path| {
        let Ok(rel) = norm_target.strip_prefix(base) else {
            return false;
        };
        let mut saw_normal = false;
        for comp in rel.components() {
            if !matches!(comp, Component::Normal(_)) {
                return false;
            }
            saw_normal = true;
        }
        saw_normal
    };

    if check(&lexical_normalize(dir)) {
        return true;
    }
    if let Ok(canon_dir) = std::fs::canonicalize(dir)
        && check(&canon_dir)
    {
        return true;
    }
    false
}

fn is_lexically_inside_allowed_roots(candidate: &Path, roots: &ConversationAssetRoots) -> bool {
    let norm = lexical_normalize(candidate);

    if let Some(cwd) = &roots.panel_cwd
        && is_lexically_contained_in_dir(&norm, cwd)
    {
        return true;
    }

    for attached in &roots.attached_files {
        if lexical_normalize(attached) == norm {
            return true;
        }
        if let Ok(canon_attached) = std::fs::canonicalize(attached)
            && canon_attached == norm
        {
            return true;
        }
    }

    for dir in &roots.agent_output_dirs {
        if is_lexically_contained_in_dir(&norm, dir) {
            return true;
        }
    }

    false
}

fn is_inside_allowed_roots(canon_target: &Path, roots: &ConversationAssetRoots) -> bool {
    if let Some(cwd) = &roots.panel_cwd
        && is_contained_in_dir(canon_target, cwd)
    {
        return true;
    }

    for attached in &roots.attached_files {
        if let Ok(canon_attached) = std::fs::canonicalize(attached)
            && canon_attached == canon_target
        {
            return true;
        }
    }

    for dir in &roots.agent_output_dirs {
        if is_contained_in_dir(canon_target, dir) {
            return true;
        }
    }

    false
}

fn is_contained_in_dir(canon_target: &Path, dir: &Path) -> bool {
    let Ok(canon_dir) = std::fs::canonicalize(dir) else {
        return false;
    };
    let Ok(rel) = canon_target.strip_prefix(&canon_dir) else {
        return false;
    };
    let mut saw_normal = false;
    for comp in rel.components() {
        if !matches!(comp, Component::Normal(_)) {
            return false;
        }
        saw_normal = true;
    }
    saw_normal
}

fn map_io_error(err: &std::io::Error) -> AssetResolveError {
    match err.kind() {
        ErrorKind::NotFound => AssetResolveError::Missing,
        ErrorKind::PermissionDenied => AssetResolveError::OutsideAllowedRoots,
        _ => AssetResolveError::Unreadable,
    }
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

struct WorkerJob {
    generation: u64,
    asset: AssetRef,
    roots: ConversationAssetRoots,
    phase: ImageLoadPhase,
    cancelled: Arc<AtomicBool>,
}

/// Single-threaded off-UI-thread worker for header probing and bounded image decoding.
///
/// Jobs are bounded by [`MAX_PENDING_IMAGE_REQUESTS`], support cooperative cancellation
/// when a block leaves view, and invoke the optional wake callback only after sending
/// a completed outcome.
pub struct ConversationImageWorker {
    tx: Option<SyncSender<WorkerJob>>,
    rx: Receiver<ImageWorkerOutcome>,
    handle: Option<JoinHandle<()>>,
}

impl ConversationImageWorker {
    /// Start the background image worker with an optional repaint wake callback.
    #[must_use]
    pub fn spawn(wake: Option<Arc<dyn Fn() + Send + Sync>>) -> Self {
        let (tx, job_rx) = mpsc::sync_channel::<WorkerJob>(MAX_PENDING_IMAGE_REQUESTS);
        let (out_tx, rx) = mpsc::channel::<ImageWorkerOutcome>();

        let handle = thread::Builder::new()
            .name("conversation-image-loader".to_owned())
            .spawn(move || {
                while let Ok(job) = job_rx.recv() {
                    if job.cancelled.load(Ordering::Acquire) {
                        continue;
                    }
                    let result = run_job(&job);
                    if job.cancelled.load(Ordering::Acquire) {
                        continue;
                    }
                    if out_tx
                        .send(ImageWorkerOutcome {
                            generation: job.generation,
                            asset: job.asset,
                            result,
                        })
                        .is_err()
                    {
                        break;
                    }
                    if let Some(wake_fn) = &wake {
                        wake_fn();
                    }
                }
            })
            .ok();

        Self {
            tx: Some(tx),
            rx,
            handle,
        }
    }

    /// Enqueue a header probe or decode job without blocking the caller.
    ///
    /// Returns `Some(cancel_flag)` when accepted, or `None` when the bounded queue is full
    /// or the worker has stopped.
    #[must_use]
    pub fn submit(
        &self,
        generation: u64,
        asset: AssetRef,
        roots: ConversationAssetRoots,
        phase: ImageLoadPhase,
    ) -> Option<Arc<AtomicBool>> {
        let tx = self.tx.as_ref()?;
        let cancelled = Arc::new(AtomicBool::new(false));
        let job = WorkerJob {
            generation,
            asset,
            roots,
            phase,
            cancelled: Arc::clone(&cancelled),
        };
        match tx.try_send(job) {
            Ok(()) => Some(cancelled),
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => None,
        }
    }

    /// Non-blocking poll for one completed outcome. Never blocks the UI thread.
    #[must_use]
    pub fn try_recv(&self) -> Option<ImageWorkerOutcome> {
        self.rx.try_recv().ok()
    }
}

impl Drop for ConversationImageWorker {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn run_job(job: &WorkerJob) -> Result<ImageWorkerPayload, ImageLoadFailure> {
    let resolved = resolve_asset(&job.asset, &job.roots).map_err(map_resolve_error)?;
    if job.cancelled.load(Ordering::Acquire) {
        return Err(ImageLoadFailure::DecodeError);
    }
    match job.phase {
        ImageLoadPhase::ProbeHeader => {
            let file_size =
                probe_dimensions_from_file(&resolved.canonical_path, job.roots.max_bytes).map_err(map_picture_error)?;
            Ok(ImageWorkerPayload::Header {
                file_size,
                byte_len: resolved.byte_len,
            })
        }
        ImageLoadPhase::Decode { max_side } => {
            let preview = decode_preview_from_file(&resolved.canonical_path, max_side, job.roots.max_bytes)
                .map_err(map_picture_error)?;
            Ok(ImageWorkerPayload::Decoded {
                preview,
                byte_len: resolved.byte_len,
            })
        }
    }
}

fn map_resolve_error(err: AssetResolveError) -> ImageLoadFailure {
    match err {
        AssetResolveError::Missing => ImageLoadFailure::Missing,
        AssetResolveError::TooLarge { .. } => ImageLoadFailure::TooLarge,
        AssetResolveError::InvalidSyntax
        | AssetResolveError::NetworkOrUrlRefused
        | AssetResolveError::OutsideAllowedRoots
        | AssetResolveError::NotRegularFile => ImageLoadFailure::Refused,
        AssetResolveError::Unreadable => ImageLoadFailure::DecodeError,
    }
}

fn map_picture_error(err: PictureError) -> ImageLoadFailure {
    match err {
        PictureError::TooLarge => ImageLoadFailure::TooLarge,
        PictureError::Unreadable => ImageLoadFailure::DecodeError,
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File};
    use std::io::Cursor;
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};

    use image::{ImageFormat, Rgba, RgbaImage};
    use tempfile::TempDir;

    use super::*;

    fn make_png(width: u32, height: u32) -> Vec<u8> {
        let img = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(width, height, Rgba([40, 120, 220, 255])));
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, ImageFormat::Png).expect("encode png");
        buf.into_inner()
    }

    #[test]
    fn resolves_files_inside_cwd_attached_files_and_agent_output_dirs() {
        let tmp = TempDir::new().expect("tempdir");
        let cwd = tmp.path().join("project");
        let uploads = tmp.path().join("uploads");
        let agent_out = tmp.path().join("agent-cache");
        fs::create_dir_all(cwd.join("out")).expect("cwd");
        fs::create_dir_all(&uploads).expect("uploads");
        fs::create_dir_all(&agent_out).expect("agent_out");

        let rel_file = cwd.join("out/tide.png");
        let attached_file = uploads.join("pasted.png");
        let agent_file = agent_out.join("chart.png");
        let png = make_png(16, 12);
        fs::write(&rel_file, &png).expect("write rel");
        fs::write(&attached_file, &png).expect("write attached");
        fs::write(&agent_file, &png).expect("write agent");

        let roots = ConversationAssetRoots {
            panel_cwd: Some(cwd),
            attached_files: vec![attached_file.clone()],
            agent_output_dirs: vec![agent_out],
            ..ConversationAssetRoots::default()
        };

        let resolved_rel = resolve_asset(&AssetRef::new("out/tide.png"), &roots).expect("relative in cwd");
        assert_eq!(resolved_rel.canonical_path, fs::canonicalize(&rel_file).expect("canon"));
        assert_eq!(resolved_rel.byte_len, png.len() as u64);

        let resolved_att =
            resolve_asset(&AssetRef::new(attached_file.to_string_lossy().into_owned()), &roots).expect("attached");
        assert_eq!(
            resolved_att.canonical_path,
            fs::canonicalize(&attached_file).expect("canon")
        );

        let resolved_agent =
            resolve_asset(&AssetRef::new(agent_file.to_string_lossy().into_owned()), &roots).expect("agent dir");
        assert_eq!(
            resolved_agent.canonical_path,
            fs::canonicalize(&agent_file).expect("canon")
        );
    }

    #[test]
    fn refuses_traversal_symlink_escape_urls_control_bidi_and_huge_files() {
        let tmp = TempDir::new().expect("tempdir");
        let cwd = tmp.path().join("project");
        let outside = tmp.path().join("outside");
        fs::create_dir_all(&cwd).expect("cwd");
        fs::create_dir_all(&outside).expect("outside");

        let secret = outside.join("secret.png");
        fs::write(&secret, make_png(8, 8)).expect("write secret");

        let roots = ConversationAssetRoots::for_panel(Some(cwd.clone()));

        // `..` traversal outside root
        assert_eq!(
            resolve_asset(&AssetRef::new("../outside/secret.png"), &roots),
            Err(AssetResolveError::OutsideAllowedRoots)
        );

        // Symlink inside root pointing outside root
        #[cfg(unix)]
        {
            let link = cwd.join("escape.png");
            std::os::unix::fs::symlink(&secret, &link).expect("symlink");
            assert_eq!(
                resolve_asset(&AssetRef::new("escape.png"), &roots),
                Err(AssetResolveError::OutsideAllowedRoots)
            );
        }

        // Network paths and URLs
        for url in [
            "http://example.com/a.png",
            "https://example.com/a.png",
            "file:///etc/passwd",
            "data:image/png;base64,AAAA",
            "//server/share/a.png",
            "\\\\server\\share\\a.png",
        ] {
            assert_eq!(
                resolve_asset(&AssetRef::new(url), &roots),
                Err(AssetResolveError::NetworkOrUrlRefused),
                "url {url}"
            );
        }

        // Control and bidi characters
        for bad in [
            "",
            "a\x00b.png",
            "a\nb.png",
            "a\u{202E}gnp.png",
            "a\u{200B}.png",
            "a\u{FEFF}.png",
        ] {
            assert_eq!(
                resolve_asset(&AssetRef::new(bad), &roots),
                Err(AssetResolveError::InvalidSyntax),
                "bad {bad:?}"
            );
        }

        // Directory (not regular file)
        let sub = cwd.join("subdir");
        fs::create_dir_all(&sub).expect("subdir");
        assert_eq!(
            resolve_asset(&AssetRef::new("subdir"), &roots),
            Err(AssetResolveError::NotRegularFile)
        );

        // Missing file
        assert_eq!(
            resolve_asset(&AssetRef::new("missing.png"), &roots),
            Err(AssetResolveError::Missing)
        );

        // Huge sparse file exceeding cap (refused before reading)
        let huge = cwd.join("huge.png");
        let f = File::create(&huge).expect("create huge");
        f.set_len(MAX_CONVERSATION_ASSET_BYTES + 1).expect("set_len");
        drop(f);
        assert_eq!(
            resolve_asset(&AssetRef::new("huge.png"), &roots),
            Err(AssetResolveError::TooLarge {
                bytes: MAX_CONVERSATION_ASSET_BYTES + 1,
                max_bytes: MAX_CONVERSATION_ASSET_BYTES,
            })
        );
    }

    #[test]
    fn refused_outside_root_returns_same_error_and_label_whether_file_exists_or_not() {
        let tmp = TempDir::new().expect("tempdir");
        let cwd = tmp.path().join("workspace");
        fs::create_dir_all(&cwd).expect("mkdir cwd");

        let existing_outside = tmp.path().join("existing-secret.png");
        fs::write(&existing_outside, make_png(8, 8)).expect("write existing outside");
        let nonexistent_outside = tmp.path().join("nonexistent-secret.png");

        let roots = ConversationAssetRoots::for_panel(Some(cwd.clone()));

        let cases = [
            AssetRef::new("../existing-secret.png"),
            AssetRef::new("../nonexistent-secret.png"),
            AssetRef::new(existing_outside.to_string_lossy().as_ref()),
            AssetRef::new(nonexistent_outside.to_string_lossy().as_ref()),
        ];
        for asset in &cases {
            let err = resolve_asset(asset, &roots).expect_err("outside-root path must be refused");
            assert_eq!(err, AssetResolveError::OutsideAllowedRoots);
            let failure = map_resolve_error(err);
            assert_eq!(failure, ImageLoadFailure::Refused);
            assert_eq!(failure.label(), "File refused");
            assert!(!failure.allows_open());
        }

        #[cfg(unix)]
        {
            let dangling_escape = cwd.join("dangling-escape.png");
            std::os::unix::fs::symlink(&nonexistent_outside, &dangling_escape).expect("symlink");
            let err = resolve_asset(&AssetRef::new("dangling-escape.png"), &roots)
                .expect_err("dangling symlink outside root must be refused");
            assert_eq!(err, AssetResolveError::OutsideAllowedRoots);
            let failure = map_resolve_error(err);
            assert_eq!(failure, ImageLoadFailure::Refused);
            assert_eq!(failure.label(), "File refused");
        }
    }

    #[cfg(unix)]
    #[test]
    fn refuses_fifo_without_blocking() {
        let tmp = TempDir::new().expect("tempdir");
        let fifo = tmp.path().join("pipe.png");
        let status = match std::process::Command::new("mkfifo").arg(&fifo).status() {
            Ok(s) => s,
            Err(err) if err.kind() == ErrorKind::NotFound => return,
            Err(err) => panic!("mkfifo failed: {err}"),
        };
        assert!(status.success());

        let roots = ConversationAssetRoots::for_panel(Some(tmp.path().to_path_buf()));
        let mut best = Duration::MAX;
        for _ in 0..5 {
            let start = Instant::now();
            let res = resolve_asset(&AssetRef::new("pipe.png"), &roots);
            let elapsed = start.elapsed();
            assert_eq!(res, Err(AssetResolveError::NotRegularFile));
            best = best.min(elapsed);
        }
        assert!(
            best < Duration::from_secs(1),
            "FIFO check must not block (best={best:?})"
        );
    }

    #[test]
    fn worker_probes_header_decodes_and_wakes_only_on_completion() {
        let tmp = TempDir::new().expect("tempdir");
        let img_path = tmp.path().join("chart.png");
        fs::write(&img_path, make_png(320, 160)).expect("write");
        let roots = ConversationAssetRoots::for_panel(Some(tmp.path().to_path_buf()));

        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_clone = Arc::clone(&wakes);
        let worker = ConversationImageWorker::spawn(Some(Arc::new(move || {
            wakes_clone.fetch_add(1, Ordering::SeqCst);
        })));

        let asset = AssetRef::new("chart.png");
        let _flag = worker
            .submit(1, asset.clone(), roots.clone(), ImageLoadPhase::ProbeHeader)
            .expect("submit probe");

        let deadline = Instant::now() + Duration::from_secs(5);
        let probe_outcome = loop {
            if let Some(out) = worker.try_recv() {
                break out;
            }
            assert!(Instant::now() < deadline, "timed out waiting for header probe");
            thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(probe_outcome.generation, 1);
        match probe_outcome.result {
            Ok(ImageWorkerPayload::Header { file_size, byte_len }) => {
                assert_eq!(file_size, [320, 160]);
                assert!(byte_len > 0);
            }
            other => panic!("expected Header payload, got {other:?}"),
        }
        assert_eq!(wakes.load(Ordering::SeqCst), 1);

        let _flag2 = worker
            .submit(1, asset, roots, ImageLoadPhase::Decode { max_side: 128 })
            .expect("submit decode");
        let decode_outcome = loop {
            if let Some(out) = worker.try_recv() {
                break out;
            }
            assert!(Instant::now() < deadline, "timed out waiting for decode");
            thread::sleep(Duration::from_millis(5));
        };
        match decode_outcome.result {
            Ok(ImageWorkerPayload::Decoded { preview, .. }) => {
                assert_eq!(preview.file_size, [320, 160]);
                assert_eq!(preview.size, [128, 64]);
                assert_eq!(preview.rgba.len(), 128 * 64 * 4);
            }
            other => panic!("expected Decoded payload, got {other:?}"),
        }
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
    }

    fn make_sent_files_raw_doc(
        person_pic: &Path,
        tool_pic: &Path,
        quoted_tool_pic: &Path,
    ) -> horizon_conversation::reader::RawDocument {
        use horizon_conversation::reader::layout::QUOTE_BAR;
        use horizon_conversation::reader::{RawBlock, RawBlockContent, RawDocument, RawParagraph};

        RawDocument {
            has_conversation_form: true,
            blocks: vec![
                RawBlock {
                    id: 1,
                    content: RawBlockContent::Person {
                        paragraphs: vec![RawParagraph::plain(format!(
                            "› [image] {} (12KB)",
                            person_pic.display()
                        ))],
                    },
                },
                RawBlock {
                    id: 2,
                    content: RawBlockContent::Tool {
                        name: "Bash".to_owned(),
                        argument: "cat output.log".to_owned(),
                        preview: "cat output.log".to_owned(),
                    },
                },
                RawBlock {
                    id: 3,
                    content: RawBlockContent::Result {
                        plain_lines: vec![format!("› [image] {} (12KB)", tool_pic.display())],
                        raw_lines: Vec::new(),
                    },
                },
                RawBlock {
                    id: 4,
                    content: RawBlockContent::Agent {
                        paragraphs: vec![
                            RawParagraph::plain("› [image] ~/work/out/wide-and-narrow.png (291KB)"),
                            RawParagraph::plain(format!("{QUOTE_BAR} › [image] {} (12KB)", quoted_tool_pic.display())),
                        ],
                        is_monospace: false,
                    },
                },
            ],
            status: None,
        }
    }

    #[test]
    fn agent_sent_files_allows_agent_marker_outside_cwd_and_refuses_person_tool_quote_and_symlink_escape() {
        use horizon_conversation::collect_agent_sent_files;

        let tmp = TempDir::new().expect("tempdir");
        let fake_home = tmp.path().join("home");
        let cwd = tmp.path().join("workspace");
        let sent_dir = fake_home.join("work").join("out");
        let secret_dir = fake_home.join("secrets");
        fs::create_dir_all(&cwd).expect("mkdir cwd");
        fs::create_dir_all(&sent_dir).expect("mkdir sent_dir");
        fs::create_dir_all(&secret_dir).expect("mkdir secret_dir");

        let sent_pic = sent_dir.join("wide-and-narrow.png");
        let person_pic = secret_dir.join("person-only.png");
        let tool_pic = secret_dir.join("tool-only.png");
        let quoted_tool_pic = secret_dir.join("quoted-tool.png");
        let secret_target = secret_dir.join("private.png");
        let png = make_png(64, 32);
        for p in [&sent_pic, &person_pic, &tool_pic, &quoted_tool_pic, &secret_target] {
            fs::write(p, &png).expect("write png");
        }

        let raw = make_sent_files_raw_doc(&person_pic, &tool_pic, &quoted_tool_pic);
        let mut roots = ConversationAssetRoots::for_panel(Some(cwd));
        roots.agent_sent_files = collect_agent_sent_files(&raw);

        // 1. Agent-sent file outside panel_cwd resolves via `~/` expanded to this user's home only.
        let resolved = resolve_asset_with_home(
            &AssetRef::new("~/work/out/wide-and-narrow.png"),
            &roots,
            Some(&fake_home),
        )
        .expect("agent-sent file outside cwd must resolve");
        assert_eq!(resolved.canonical_path, fs::canonicalize(&sent_pic).expect("canon"));

        // 2. Markers from PERSON block, tool output, and quoted tool output are NOT granted.
        for refused in [&person_pic, &tool_pic, &quoted_tool_pic] {
            let err = resolve_asset_with_home(
                &AssetRef::new(refused.to_string_lossy().as_ref()),
                &roots,
                Some(&fake_home),
            )
            .expect_err("non-agent-sent marker must be refused");
            assert_eq!(err, AssetResolveError::OutsideAllowedRoots);
        }

        // 3. `~otheruser/` never expands to another user's home.
        assert_eq!(
            resolve_asset_with_home(
                &AssetRef::new("~otheruser/work/out/wide-and-narrow.png"),
                &roots,
                Some(&fake_home),
            ),
            Err(AssetResolveError::OutsideAllowedRoots)
        );

        // 4. Symlink escape from the sent file's own canonical parent is refused.
        #[cfg(unix)]
        {
            let symlink_escape = sent_dir.join("escape-link.png");
            std::os::unix::fs::symlink(&secret_target, &symlink_escape).expect("symlink");
            let mut link_roots = roots.clone();
            link_roots
                .agent_sent_files
                .push(AssetRef::new("~/work/out/escape-link.png"));
            assert_eq!(
                resolve_asset_with_home(
                    &AssetRef::new("~/work/out/escape-link.png"),
                    &link_roots,
                    Some(&fake_home),
                ),
                Err(AssetResolveError::OutsideAllowedRoots)
            );
        }

        // 5. Traversal `..` in an agent-sent entry is refused.
        let mut dotdot_roots = roots;
        dotdot_roots
            .agent_sent_files
            .push(AssetRef::new("~/work/out/../../secrets/private.png"));
        assert_eq!(
            resolve_asset_with_home(
                &AssetRef::new("~/work/out/../../secrets/private.png"),
                &dotdot_roots,
                Some(&fake_home),
            ),
            Err(AssetResolveError::OutsideAllowedRoots)
        );
    }

    #[test]
    fn agent_sent_files_refuses_marker_inside_quoted_tool_output_from_terminal_reader() {
        use horizon_conversation::{AgentKind, collect_agent_sent_files, reader};

        let tmp = TempDir::new().expect("tempdir");
        let fake_home = tmp.path().join("home");
        let cwd = tmp.path().join("workspace");
        let secret_dir = fake_home.join("secrets");
        fs::create_dir_all(&cwd).expect("mkdir cwd");
        fs::create_dir_all(&secret_dir).expect("mkdir secret_dir");

        let quoted_tool_pic = secret_dir.join("quoted-tool.png");
        fs::write(&quoted_tool_pic, make_png(64, 32)).expect("write png");

        let quoted_terminal = reader::TerminalLines::from_raw_lines(
            0,
            [
                "❯ Show log",
                "● Tool output:",
                &format!("  > › [image] {} (12KB)", quoted_tool_pic.display()),
            ],
        );
        let quoted_raw = reader::read(AgentKind::Claude, &quoted_terminal);
        let mut quoted_roots = ConversationAssetRoots::for_panel(Some(cwd));
        quoted_roots.agent_sent_files = collect_agent_sent_files(&quoted_raw);
        assert_eq!(
            resolve_asset_with_home(
                &AssetRef::new(quoted_tool_pic.to_string_lossy().as_ref()),
                &quoted_roots,
                Some(&fake_home),
            ),
            Err(AssetResolveError::OutsideAllowedRoots)
        );
    }
}
