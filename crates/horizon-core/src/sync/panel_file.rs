pub(crate) mod document;

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{ErrorKind, Read as _};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use self::document::PanelDocumentPaths;
use super::panel_file_refuse::{refused_below_home, refused_text};
use super::panel_file_worker::{PanelFileOpenJob, PendingPanelFileOpens, ReadyPanelFileOpen};
use super::panel_upload::{
    PanelUploads, UploadKeeper, UploadLimits, UploadRoots, UploadScope, node_folder, open_directory, panel_folder,
    upload_root,
};
use crate::terminal::{SyncTerminalHandle, SyncWakeFn};
use horizon_sync_protocol::{
    CLIENT_INFO_UNKNOWN, MAX_PANEL_FILE_BYTES, MAX_PANEL_FILE_CHUNK_BYTES, PANEL_FILE_MEDIA_TEXT, PanelFileChunk,
    PanelFileChunkAck, PanelFileDiscard, PanelFileDiscardReply, PanelFileFetchTypes, PanelFileOutcome,
    PanelFileRequest, PanelFileUploadReply, panel_file_terminal_chunk, validate_panel_file_path,
};
use rustix::fs::{Mode, OFlags, openat};
use rustix::process::getuid;

const MAX_NODE_ACTIVE_FILE_TRANSFERS: usize = 16;
const DEFAULT_NODE_FILE_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// Path and size policy enforced by the home node before serving a panel file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelFilePolicy {
    pub home_dir: Option<PathBuf>,
    pub temp_dir: Option<PathBuf>,
    /// The folder that holds the uploaded files of each panel: a folder of Horizon in the cache folder of the user.
    pub upload_dir: Option<PathBuf>,
    pub max_bytes: u64,
    pub chunk_bytes: usize,
    pub expected_uid: u32,
}

impl Default for PanelFilePolicy {
    fn default() -> Self {
        Self::from_env()
    }
}

impl PanelFilePolicy {
    #[must_use]
    pub fn from_env() -> Self {
        let home_dir = crate::user_home_dir();
        let cache = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from);
        Self {
            upload_dir: home_dir.as_deref().map(|home| upload_root(home, cache)),
            home_dir,
            temp_dir: Some(std::env::temp_dir()),
            max_bytes: MAX_PANEL_FILE_BYTES,
            chunk_bytes: MAX_PANEL_FILE_CHUNK_BYTES,
            expected_uid: getuid().as_raw(),
        }
    }

    #[must_use]
    pub fn new(home_dir: Option<PathBuf>, temp_dir: Option<PathBuf>) -> Self {
        Self {
            upload_dir: home_dir.as_deref().map(|home| upload_root(home, None)),
            home_dir,
            temp_dir,
            max_bytes: MAX_PANEL_FILE_BYTES,
            chunk_bytes: MAX_PANEL_FILE_CHUNK_BYTES,
            expected_uid: getuid().as_raw(),
        }
    }

    #[must_use]
    pub fn with_limits(mut self, max_bytes: u64, chunk_bytes: usize) -> Self {
        self.max_bytes = max_bytes.clamp(1, MAX_PANEL_FILE_BYTES);
        self.chunk_bytes = chunk_bytes.clamp(1, MAX_PANEL_FILE_CHUNK_BYTES);
        self
    }

    #[must_use]
    pub fn with_expected_uid(mut self, uid: u32) -> Self {
        self.expected_uid = uid;
        self
    }
}

/// Sanitized self-declared client metadata carried for diagnostic logs only.
///
/// Never takes part in path validation, root selection, or refusal decisions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PanelFileClientMeta {
    pub(crate) software: String,
    pub(crate) version: String,
}

impl PanelFileClientMeta {
    #[must_use]
    pub(crate) fn unknown() -> Self {
        Self {
            software: CLIENT_INFO_UNKNOWN.to_string(),
            version: CLIENT_INFO_UNKNOWN.to_string(),
        }
    }

    #[must_use]
    pub(crate) fn from_pair(pair: Option<(String, String)>) -> Self {
        pair.map_or_else(Self::unknown, |(software, version)| Self { software, version })
    }
}

/// Diagnostic label for which request path the client sent: `PanelFilePreview` (`cwd = Some`,
/// `"working_folder"`) or `PanelFileRequest` (`cwd = None`, `"home_wide"`). Both paths share
/// `resolve_panel_file_location`.
pub(super) const fn path_scope_label(scoped: bool) -> &'static str {
    if scoped { "working_folder" } else { "home_wide" }
}

/// Open, validated file handle streaming chunks on demand for one active transfer.
pub(crate) struct OpenPanelFile {
    file: File,
    node_id: String,
    panel_id: String,
    request_id: u64,
    scoped: bool,
    client: PanelFileClientMeta,
    media_type: &'static str,
    total_size: u64,
    bytes_sent: u64,
    next_seq: u32,
    chunk_bytes: usize,
    last_activity: Instant,
}

impl OpenPanelFile {
    pub(crate) fn read_next_chunk(&mut self, ack_seq: u32) -> Option<PanelFileChunk> {
        if ack_seq.saturating_add(1) != self.next_seq {
            return None;
        }
        let remaining = self.total_size.saturating_sub(self.bytes_sent);
        if remaining == 0 {
            return None;
        }
        let target = usize::try_from(remaining)
            .unwrap_or(self.chunk_bytes)
            .min(self.chunk_bytes);
        let Ok(data) = read_exact_bounded(&mut self.file, target) else {
            tracing::info!(
                node_id = %self.node_id,
                panel_id = %self.panel_id,
                request_id = self.request_id,
                path_scope = path_scope_label(self.scoped),
                client_software = %self.client.software,
                client_version = %self.client.version,
                reason = "read_failed",
                "refused panel file fetch"
            );
            return Some(uniform_refusal(&self.node_id, &self.panel_id, self.request_id));
        };
        self.bytes_sent = self.bytes_sent.saturating_add(data.len() as u64);
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        self.last_activity = Instant::now();
        let last = self.bytes_sent >= self.total_size;
        Some(PanelFileChunk {
            node_id: self.node_id.clone(),
            panel_id: self.panel_id.clone(),
            request_id: self.request_id,
            seq,
            data,
            last,
            total_size: self.total_size,
            media_type: self.media_type.to_string(),
            outcome: PanelFileOutcome::Ok as i32,
            detail: String::new(),
            file_name: String::new(),
        })
    }
}

/// Inputs gathered on the publisher thread for one panel file fetch or preview open.
pub(crate) struct PanelFileOpenContext {
    pub(crate) allow_enabled: bool,
    pub(crate) scoped: bool,
    pub(crate) terminal: Option<SyncTerminalHandle>,
    pub(crate) cwd: Option<PathBuf>,
    /// The current conversation document of the panel, for a path that only the document has in full.
    pub(crate) document: Option<PanelDocumentPaths>,
    pub(crate) client: PanelFileClientMeta,
}

/// Home-node manager for bounded, back-pressured panel file transfers.
pub(crate) struct PanelFileNodeService {
    policy: PanelFilePolicy,
    fetch_types: PanelFileFetchTypes,
    active: HashMap<u64, OpenPanelFile>,
    pending_opens: PendingPanelFileOpens,
    uploads: PanelUploads,
    keeper: UploadKeeper,
    idle_timeout: Duration,
}

impl Default for PanelFileNodeService {
    fn default() -> Self {
        Self::new(PanelFilePolicy::from_env())
    }
}

impl PanelFileNodeService {
    pub(crate) fn new(policy: PanelFilePolicy) -> Self {
        Self {
            policy,
            fetch_types: PanelFileFetchTypes::default(),
            active: HashMap::new(),
            pending_opens: PendingPanelFileOpens::default(),
            uploads: PanelUploads::default(),
            keeper: UploadKeeper::default(),
            idle_timeout: DEFAULT_NODE_FILE_IDLE_TIMEOUT,
        }
    }

    pub(crate) const fn policy(&self) -> &PanelFilePolicy {
        &self.policy
    }

    pub(crate) fn clear(&mut self) {
        self.fetch_types = PanelFileFetchTypes::default();
        self.active.clear();
        self.pending_opens.clear();
        self.uploads.clear();
    }

    pub(crate) fn on_welcome(&mut self, capabilities: &[String]) {
        self.clear();
        self.fetch_types =
            PanelFileFetchTypes::from_capabilities(|wanted| capabilities.iter().any(|cap| cap == wanted));
    }

    pub(crate) fn has_pending_opens(&self) -> bool {
        !self.pending_opens.is_empty()
    }

    pub(crate) fn next_open_deadline(&self) -> Option<Instant> {
        self.pending_opens.next_deadline()
    }

    /// Submit a panel-file fetch or preview request to a bounded worker thread so scrollback
    /// scanning and filesystem checks do not block the publisher session loop.
    ///
    /// Returns `Some(chunk)` immediately when the setting is off, the request cannot be accepted,
    /// or no worker is needed.
    pub(crate) fn submit_open(
        &mut self,
        req: PanelFileRequest,
        ctx: PanelFileOpenContext,
        wake: SyncWakeFn,
    ) -> Option<PanelFileChunk> {
        let PanelFileOpenContext {
            allow_enabled,
            scoped,
            terminal,
            cwd,
            document,
            client,
        } = ctx;
        self.sweep_expired(Instant::now());
        if !allow_enabled {
            return Some(log_and_disabled(&req, scoped, &client));
        }
        if self.active.len() + self.pending_opens.len() >= MAX_NODE_ACTIVE_FILE_TRANSFERS {
            return Some(log_and_refuse(&req, scoped, &client, "too_many_transfers"));
        }
        if self.active.contains_key(&req.request_id) || self.pending_opens.contains_request_id(req.request_id) {
            return Some(log_and_refuse(&req, scoped, &client, "duplicate_request_id"));
        }
        let Some(terminal) = terminal else {
            return Some(log_and_refuse(&req, scoped, &client, "path_not_in_panel_output"));
        };
        if scoped && cwd.is_none() {
            return Some(log_and_refuse(&req, scoped, &client, "path_not_in_panel_output"));
        }
        let scoped_cwd = scoped.then_some(cwd).flatten();
        self.pending_opens.submit(PanelFileOpenJob {
            policy: self.policy.clone(),
            req,
            fetch_types: self.fetch_types,
            terminal,
            cwd: scoped_cwd,
            document,
            client,
            wake,
        })
    }

    /// Drain completed or timed-out off-thread panel-file open results and register any
    /// multi-chunk handles for subsequent `PanelFileChunkAck` streaming.
    pub(crate) fn take_ready_opens(&mut self, now: Instant) -> Vec<PanelFileChunk> {
        let ready = self.pending_opens.take_ready(now);
        let mut chunks = Vec::with_capacity(ready.len());
        for ReadyPanelFileOpen {
            request_id,
            chunk,
            open,
        } in ready
        {
            if let Some(open) = open {
                self.active.insert(request_id, open);
            }
            chunks.push(chunk);
        }
        chunks
    }

    pub(crate) fn sweep_expired(&mut self, now: Instant) {
        let timeout = self.idle_timeout;
        self.uploads.sweep(now, timeout);
        self.active
            .retain(|_, transfer| now.saturating_duration_since(transfer.last_activity) < timeout);
    }

    #[cfg(test)]
    pub(crate) fn handle_request(
        &mut self,
        req: &PanelFileRequest,
        allow_enabled: bool,
        panel_has_path: bool,
    ) -> PanelFileChunk {
        self.request(req, allow_enabled, panel_has_path, None)
    }

    pub(super) fn upload(&mut self, chunk: &PanelFileChunk, allowed: bool, local_panel: bool) -> PanelFileUploadReply {
        self.uploads
            .handle(self.policy.upload_dir.as_deref(), allowed, local_panel, chunk)
    }

    pub(super) fn discard(
        &mut self,
        req: &PanelFileDiscard,
        allowed: bool,
        local_panel: bool,
    ) -> PanelFileDiscardReply {
        self.uploads.discard(
            self.policy.upload_dir.as_deref(),
            self.policy.home_dir.as_deref(),
            allowed,
            local_panel,
            req,
        )
    }

    /// Keep the upload folders in step with the panels of the home: `live_panels` gives the ID of each panel in
    /// the catalog of the node `node_id`. The work is small and runs on the publisher thread at most one time in
    /// the examination interval.
    pub(super) fn keep_uploads<'a>(&mut self, node_id: &str, live_panels: impl Iterator<Item = &'a str>, now: Instant) {
        let limits = UploadLimits::default();
        let (Some(root), Ok(node)) = (self.policy.upload_dir.as_deref(), node_folder(node_id)) else {
            return;
        };
        if !self.keeper.is_due(now, &limits) {
            return;
        }
        let live: HashSet<String> = live_panels
            .filter_map(|panel| panel_folder(node_id, panel).ok())
            .collect();
        self.keeper
            .keep(root, &node, self.policy.home_dir.as_deref(), &live, now, &limits);
    }

    #[cfg(test)]
    pub(crate) fn handle_request_with_types(
        &mut self,
        req: &PanelFileRequest,
        allow_enabled: bool,
        fetch_types: PanelFileFetchTypes,
        panel_has_path: bool,
    ) -> PanelFileChunk {
        self.request_with_client_and_types(
            req,
            allow_enabled,
            fetch_types,
            panel_has_path,
            None,
            &PanelFileClientMeta::unknown(),
        )
    }

    #[cfg(test)]
    pub(super) fn request(
        &mut self,
        req: &PanelFileRequest,
        allow_enabled: bool,
        panel_has_path: bool,
        cwd: Option<&Path>,
    ) -> PanelFileChunk {
        self.request_with_client(req, allow_enabled, panel_has_path, cwd, &PanelFileClientMeta::unknown())
    }

    #[cfg(test)]
    pub(super) fn request_with_client(
        &mut self,
        req: &PanelFileRequest,
        allow_enabled: bool,
        panel_has_path: bool,
        cwd: Option<&Path>,
        client: &PanelFileClientMeta,
    ) -> PanelFileChunk {
        self.request_with_client_and_types(
            req,
            allow_enabled,
            PanelFileFetchTypes::default(),
            panel_has_path,
            cwd,
            client,
        )
    }

    #[cfg(test)]
    fn request_with_client_and_types(
        &mut self,
        req: &PanelFileRequest,
        allow_enabled: bool,
        fetch_types: PanelFileFetchTypes,
        panel_has_path: bool,
        cwd: Option<&Path>,
        client: &PanelFileClientMeta,
    ) -> PanelFileChunk {
        let scoped = cwd.is_some();
        self.sweep_expired(Instant::now());
        if !allow_enabled {
            return log_and_disabled(req, scoped, client);
        }
        if self.active.len() >= MAX_NODE_ACTIVE_FILE_TRANSFERS {
            return log_and_refuse(req, scoped, client, "too_many_transfers");
        }
        if self.active.contains_key(&req.request_id) {
            return log_and_refuse(req, scoped, client, "duplicate_request_id");
        }
        match open_validated_panel_file_with_types(&self.policy, req, fetch_types, panel_has_path, cwd, client) {
            Ok((first_chunk, maybe_open)) => {
                if let Some(open) = maybe_open {
                    self.active.insert(req.request_id, open);
                }
                first_chunk
            }
            Err(reason) => log_and_refuse(req, scoped, client, reason),
        }
    }

    pub(crate) fn handle_ack(&mut self, ack: &PanelFileChunkAck) -> Option<PanelFileChunk> {
        let chunk = {
            let transfer = self.active.get_mut(&ack.request_id)?;
            if transfer.node_id != ack.node_id || transfer.panel_id != ack.panel_id {
                return None;
            }
            transfer.read_next_chunk(ack.seq)?
        };
        if chunk.last {
            self.active.remove(&ack.request_id);
        }
        Some(chunk)
    }
}

#[cfg(test)]
pub(super) fn open_validated_panel_file(
    policy: &PanelFilePolicy,
    req: &PanelFileRequest,
    panel_has_path: bool,
    cwd: Option<&Path>,
    client: &PanelFileClientMeta,
) -> Result<(PanelFileChunk, Option<OpenPanelFile>), &'static str> {
    open_validated_panel_file_with_types(policy, req, PanelFileFetchTypes::default(), panel_has_path, cwd, client)
}

pub(super) fn open_validated_panel_file_with_types(
    policy: &PanelFilePolicy,
    req: &PanelFileRequest,
    fetch_types: PanelFileFetchTypes,
    panel_has_path: bool,
    cwd: Option<&Path>,
    client: &PanelFileClientMeta,
) -> Result<(PanelFileChunk, Option<OpenPanelFile>), &'static str> {
    if !panel_has_path {
        return Err("path_not_in_panel_output");
    }
    if validate_panel_file_path(&req.path).is_err() {
        return Err("invalid_path");
    }
    let uploads = UploadRoots::new(policy.upload_dir.as_deref(), policy.home_dir.as_deref());
    let (root_dir, rel_path) =
        resolve_panel_file_location(policy, &uploads, cwd, &req.node_id, &req.panel_id, &req.path)?;
    let pre_meta = std::fs::symlink_metadata(root_dir.join(&rel_path)).map_err(|_| "stat_failed")?;
    if !pre_meta.file_type().is_file() {
        return Err("not_regular_file");
    }

    let mut file = open_regular_file_confined(&root_dir, &rel_path)?;
    let meta = file.metadata().map_err(|_| "stat_failed")?;
    if !meta.file_type().is_file() {
        return Err("not_regular_file");
    }
    if meta.uid() != policy.expected_uid {
        return Err("not_owned_by_user");
    }
    let total_size = meta.len();
    if total_size == 0 {
        return Err("empty_file");
    }
    if total_size > policy.max_bytes {
        return Err("file_too_large");
    }

    let first_target = usize::try_from(total_size)
        .unwrap_or(policy.chunk_bytes)
        .min(policy.chunk_bytes);
    let first_data = read_exact_bounded(&mut file, first_target).map_err(|_| "read_failed")?;
    let Some(media_type) = fetch_types.detect(&first_data) else {
        return Err("unsupported_media_type");
    };
    // A file that a device sent to this panel is in a hidden cache folder, but it is not a file of a program.
    let is_own_upload = matches!(
        uploads.scope(&root_dir.join(&rel_path), &req.node_id, &req.panel_id),
        UploadScope::Own(..)
    );
    if media_type == PANEL_FILE_MEDIA_TEXT && !is_own_upload {
        let below_home = policy
            .home_dir
            .as_deref()
            .and_then(|home| std::fs::canonicalize(home).ok())
            .is_some_and(|home| home == root_dir);
        if let Some(reason) = refused_text(&rel_path, below_home, &first_data) {
            return Err(reason);
        }
    }
    let last = (first_data.len() as u64) >= total_size;
    if last && file.metadata().map_or(true, |m| m.len() != total_size) {
        return Err("size_changed");
    }

    let first_chunk = PanelFileChunk {
        node_id: req.node_id.clone(),
        panel_id: req.panel_id.clone(),
        request_id: req.request_id,
        seq: 0,
        data: first_data,
        last,
        total_size,
        media_type: media_type.to_string(),
        outcome: PanelFileOutcome::Ok as i32,
        detail: String::new(),
        file_name: String::new(),
    };
    let remainder = (!last).then(|| OpenPanelFile {
        file,
        node_id: req.node_id.clone(),
        panel_id: req.panel_id.clone(),
        request_id: req.request_id,
        scoped: cwd.is_some(),
        client: client.clone(),
        media_type,
        total_size,
        bytes_sent: first_chunk.data.len() as u64,
        next_seq: 1,
        chunk_bytes: policy.chunk_bytes,
        last_activity: Instant::now(),
    });
    Ok((first_chunk, remainder))
}

/// Resolve and classify a panel file path against the allowed roots for both
/// `PanelFileRequest` (`cwd = None`) and `PanelFilePreview` (`cwd = Some(working_dir)`).
///
/// The private upload tree stays outside the working-folder and home-folder grants,
/// including when panels share a folder.
pub(super) fn resolve_panel_file_location(
    policy: &PanelFilePolicy,
    uploads: &UploadRoots,
    cwd: Option<&Path>,
    node_id: &str,
    panel_id: &str,
    raw_path: &str,
) -> Result<(PathBuf, PathBuf), &'static str> {
    let candidate = panel_file_candidate(policy, cwd, raw_path)?;
    let canon = std::fs::canonicalize(&candidate).map_err(|_| "canonicalize_failed")?;
    classify_panel_file_location(policy, uploads, cwd, node_id, panel_id, &canon)
}

/// The answer of the place rule for one path that a panel names.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PanelFilePlace {
    /// An existing path: the served root, and the path below it without symlinks.
    Served { root: PathBuf, rel: PathBuf },
    /// No file has this path, and the home would serve the place where it would be.
    Missing,
    /// The home does not serve this place, or the path is not usable.
    Refused,
}

/// Apply the rule of [`resolve_panel_file_location`] for a source other than a panel file request.
pub(crate) fn panel_file_place(
    policy: &PanelFilePolicy,
    cwd: Option<&Path>,
    node_id: &str,
    panel_id: &str,
    raw_path: &str,
) -> PanelFilePlace {
    let uploads = UploadRoots::new(policy.upload_dir.as_deref(), policy.home_dir.as_deref());
    match resolve_panel_file_location(policy, &uploads, cwd, node_id, panel_id, raw_path) {
        Ok((root, rel)) => PanelFilePlace::Served { root, rel },
        Err(_) if is_missing_in_served_place(policy, &uploads, cwd, node_id, panel_id, raw_path) => {
            PanelFilePlace::Missing
        }
        Err(_) => PanelFilePlace::Refused,
    }
}

/// Whether `raw_path` names a file that does not exist, in a place that
/// [`resolve_panel_file_location`] serves.
///
/// A path that exists, a symlink without a target and a path in a refused place all give `false`,
/// so the answer tells nothing about a place that the home does not serve.
fn is_missing_in_served_place(
    policy: &PanelFilePolicy,
    uploads: &UploadRoots,
    cwd: Option<&Path>,
    node_id: &str,
    panel_id: &str,
    raw_path: &str,
) -> bool {
    let Ok(candidate) = panel_file_candidate(policy, cwd, raw_path) else {
        return false;
    };
    let mut existing = candidate.as_path();
    loop {
        match std::fs::symlink_metadata(existing) {
            Ok(_) => break,
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(_) => return false,
        }
        let Some(parent) = existing.parent() else {
            return false;
        };
        existing = parent;
    }
    let Ok(rest) = candidate.strip_prefix(existing) else {
        return false;
    };
    if !has_normal_components(rest) {
        return false;
    }
    std::fs::canonicalize(existing).is_ok_and(|canon| {
        canon.is_dir()
            && classify_panel_file_location(policy, uploads, cwd, node_id, panel_id, &canon.join(rest)).is_ok()
    })
}

fn panel_file_candidate(policy: &PanelFilePolicy, cwd: Option<&Path>, raw_path: &str) -> Result<PathBuf, &'static str> {
    let requested = Path::new(raw_path);
    if requested.components().any(|c| c == Component::ParentDir) {
        return Err("invalid_path");
    }
    if raw_path == "~" {
        return Err("invalid_path");
    }
    if let Some(rest) = raw_path.strip_prefix("~/") {
        let home = policy.home_dir.as_deref().ok_or("no_home_dir")?;
        if rest.is_empty() {
            return Err("invalid_path");
        }
        Ok(home.join(rest))
    } else if requested.is_absolute() {
        Ok(requested.to_path_buf())
    } else if let Some(cwd) = cwd {
        let canon_cwd = std::fs::canonicalize(cwd).map_err(|_| "no_working_folder")?;
        Ok(canon_cwd.join(requested))
    } else {
        Err("relative_path")
    }
}

/// The place rule for one path without symlinks: the served root and the path below it.
fn classify_panel_file_location(
    policy: &PanelFilePolicy,
    uploads: &UploadRoots,
    cwd: Option<&Path>,
    node_id: &str,
    panel_id: &str,
    canon: &Path,
) -> Result<(PathBuf, PathBuf), &'static str> {
    match uploads.scope(canon, node_id, panel_id) {
        UploadScope::Own(root, rel) => return Ok((root, rel)),
        UploadScope::Other => return Err("private_upload_folder"),
        UploadScope::Outside => {}
    }

    if let Some(home_dir) = &policy.home_dir
        && let Ok(canon_home) = std::fs::canonicalize(home_dir)
        && let Ok(rel) = canon.strip_prefix(&canon_home)
        && has_normal_components(rel)
    {
        if let Some(group) = refused_below_home(rel) {
            return Err(group);
        }
        return Ok((canon_home, rel.to_path_buf()));
    }

    if let Some(cwd) = cwd
        && let Ok(canon_cwd) = std::fs::canonicalize(cwd)
        && let Ok(rel) = canon.strip_prefix(&canon_cwd)
        && has_normal_components(rel)
    {
        return Ok((canon_cwd, rel.to_path_buf()));
    }

    if let Some(temp_dir) = &policy.temp_dir
        && let Ok(canon_temp) = std::fs::canonicalize(temp_dir)
        && let Ok(rel) = canon.strip_prefix(&canon_temp)
        && has_normal_components(rel)
    {
        return Ok((canon_temp, rel.to_path_buf()));
    }

    Err("outside_allowed_roots")
}

fn has_normal_components(rel: &Path) -> bool {
    let mut saw_any = false;
    for comp in rel.components() {
        if !matches!(comp, Component::Normal(_)) {
            return false;
        }
        saw_any = true;
    }
    saw_any
}

fn open_regular_file_confined(root_dir: &Path, rel_path: &Path) -> Result<File, &'static str> {
    let comps: Vec<&std::ffi::OsStr> = rel_path
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s),
            _ => None,
        })
        .collect();
    let Some((leaf, parents)) = comps.split_last() else {
        return Err("invalid_path");
    };
    let mut dir_fd = open_directory(root_dir).map_err(|_| "open_root_failed")?;

    for &parent in parents {
        dir_fd = openat(
            &dir_fd,
            parent,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| "open_dir_failed")?;
    }

    let file_fd = openat(
        &dir_fd,
        *leaf,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| "open_file_failed")?;
    Ok(File::from(file_fd))
}

fn read_exact_bounded(file: &mut File, target: usize) -> std::io::Result<Vec<u8>> {
    let mut buf = vec![0u8; target];
    let mut filled = 0usize;
    while filled < target {
        match file.read(&mut buf[filled..]) {
            Ok(0) => {
                return Err(std::io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "file truncated while reading",
                ));
            }
            Ok(n) => filled += n,
            Err(err) if err.kind() == ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
    Ok(buf)
}

fn uniform_refusal(node_id: &str, panel_id: &str, request_id: u64) -> PanelFileChunk {
    panel_file_terminal_chunk(node_id, panel_id, request_id, PanelFileOutcome::Refused, "")
}

fn disabled_response(node_id: &str, panel_id: &str, request_id: u64) -> PanelFileChunk {
    panel_file_terminal_chunk(node_id, panel_id, request_id, PanelFileOutcome::Disabled, "")
}

pub(super) fn log_and_refuse(
    req: &PanelFileRequest,
    scoped: bool,
    client: &PanelFileClientMeta,
    reason: &'static str,
) -> PanelFileChunk {
    tracing::info!(
        node_id = %req.node_id,
        panel_id = %req.panel_id,
        request_id = req.request_id,
        path_scope = path_scope_label(scoped),
        client_software = %client.software,
        client_version = %client.version,
        reason = reason,
        "refused panel file fetch"
    );
    uniform_refusal(&req.node_id, &req.panel_id, req.request_id)
}

fn log_and_disabled(req: &PanelFileRequest, scoped: bool, client: &PanelFileClientMeta) -> PanelFileChunk {
    tracing::info!(
        node_id = %req.node_id,
        panel_id = %req.panel_id,
        request_id = req.request_id,
        path_scope = path_scope_label(scoped),
        client_software = %client.software,
        client_version = %client.version,
        reason = "disabled",
        "refused panel file fetch"
    );
    disabled_response(&req.node_id, &req.panel_id, req.request_id)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use horizon_sync_protocol::{
        PANEL_FILE_MEDIA_GIF, PANEL_FILE_MEDIA_JPEG, PANEL_FILE_MEDIA_MP4, PANEL_FILE_MEDIA_PDF, PANEL_FILE_MEDIA_PNG,
        PANEL_FILE_MEDIA_QUICKTIME, PANEL_FILE_MEDIA_WEBP,
    };
    use tempfile::TempDir;

    use super::*;
    use crate::Config;
    use crate::terminal::Terminal;

    const PNG_BYTES: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDRtest-png";
    const JPEG_BYTES: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F'];
    const GIF_BYTES: &[u8] = b"GIF89a\x01\x00\x01\x00test-gif";
    const WEBP_BYTES: &[u8] = b"RIFF\x18\x00\x00\x00WEBPVP8 test-webp";
    const PDF_BYTES: &[u8] = b"%PDF-1.7\n1 0 obj\n<<>>\nendobj\n";
    const MP4_BYTES: &[u8] = b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00isomiso2";
    const MOV_BYTES: &[u8] = b"\x00\x00\x00\x14ftypqt  \x00\x00\x02\x00qt  ";

    fn mk_req(req_id: u64, path: impl Into<String>) -> PanelFileRequest {
        PanelFileRequest {
            node_id: "home-1".into(),
            panel_id: "panel-1".into(),
            request_id: req_id,
            path: path.into(),
        }
    }

    fn setup_roots() -> (TempDir, PathBuf, PathBuf, PathBuf) {
        let base = TempDir::new().expect("tempdir");
        let home = base.path().join("home");
        let temp = base.path().join("tmp");
        let outside = base.path().join("outside");
        fs::create_dir_all(&home).expect("home");
        fs::create_dir_all(&temp).expect("temp");
        fs::create_dir_all(&outside).expect("outside");
        (base, home, temp, outside)
    }

    fn drain_file(svc: &mut PanelFileNodeService, first: PanelFileChunk) -> (PanelFileOutcome, String, Vec<u8>) {
        let outcome = PanelFileOutcome::try_from(first.outcome).expect("outcome");
        let media = first.media_type.clone();
        let mut all = first.data.clone();
        let mut cur = first;
        while !cur.last {
            let ack = PanelFileChunkAck {
                node_id: cur.node_id.clone(),
                panel_id: cur.panel_id.clone(),
                request_id: cur.request_id,
                seq: cur.seq,
            };
            cur = svc.handle_ack(&ack).expect("next chunk");
            all.extend_from_slice(&cur.data);
        }
        (outcome, media, all)
    }

    #[test]
    fn serves_allowed_image_and_pdf_formats_in_home_and_temp_folders() {
        let (_base, home, temp, _outside) = setup_roots();
        let policy = PanelFilePolicy::new(Some(home.clone()), Some(temp.clone()));
        let mut svc = PanelFileNodeService::new(policy);

        let samples: [(&str, &[u8], &str); 5] = [
            ("chart.png", PNG_BYTES, PANEL_FILE_MEDIA_PNG),
            ("photo.jpg", JPEG_BYTES, PANEL_FILE_MEDIA_JPEG),
            ("anim.gif", GIF_BYTES, PANEL_FILE_MEDIA_GIF),
            ("shot.webp", WEBP_BYTES, PANEL_FILE_MEDIA_WEBP),
            ("report.pdf", PDF_BYTES, PANEL_FILE_MEDIA_PDF),
        ];

        for (idx, (name, content, expected_mime)) in samples.into_iter().enumerate() {
            let path = home.join(name);
            fs::write(&path, content).expect("write");
            let first = svc.handle_request(&mk_req((idx + 1) as u64, path.to_string_lossy()), true, true);
            let (outcome, mime, bytes) = drain_file(&mut svc, first);
            assert_eq!(outcome, PanelFileOutcome::Ok);
            assert_eq!(mime, expected_mime);
            assert_eq!(bytes, content);
        }

        // MP4 and QuickTime videos succeed only when panel-file-fetch-video-v1 is negotiated;
        // without the capability (older hub), the home refuses cleanly instead of sending video chunks.
        for (idx, (name, content, expected_mime)) in [
            ("clip.mp4", MP4_BYTES, PANEL_FILE_MEDIA_MP4),
            ("demo.mov", MOV_BYTES, PANEL_FILE_MEDIA_QUICKTIME),
        ]
        .into_iter()
        .enumerate()
        {
            let path = home.join(name);
            fs::write(&path, content).expect("write video");
            let refused = svc.handle_request_with_types(
                &mk_req(10 + idx as u64, path.to_string_lossy()),
                true,
                PanelFileFetchTypes::default(),
                true,
            );
            assert_eq!(refused.outcome, PanelFileOutcome::Refused as i32);
            assert!(refused.media_type.is_empty());
            assert!(refused.last);

            let first = svc.handle_request_with_types(
                &mk_req(15 + idx as u64, path.to_string_lossy()),
                true,
                PanelFileFetchTypes::ALL,
                true,
            );
            let (outcome, mime, bytes) = drain_file(&mut svc, first);
            assert_eq!(outcome, PanelFileOutcome::Ok);
            assert_eq!(mime, expected_mime);
            assert_eq!(bytes, content);
        }

        // Tilde path inside home expands to home_dir.
        let tilde_first = svc.handle_request(&mk_req(20, "~/chart.png"), true, true);
        let (outcome, mime, bytes) = drain_file(&mut svc, tilde_first);
        assert_eq!(outcome, PanelFileOutcome::Ok);
        assert_eq!(mime, PANEL_FILE_MEDIA_PNG);
        assert_eq!(bytes, PNG_BYTES);

        // Temporary folder rule stands by itself, even when temp_dir lives under a dot directory.
        let dot_temp = home.join(".cache/my-tmp");
        fs::create_dir_all(&dot_temp).expect("dot_temp");
        let tmp_img = dot_temp.join("agent-shot.png");
        fs::write(&tmp_img, PNG_BYTES).expect("write tmp_img");
        let mut tmp_svc = PanelFileNodeService::new(PanelFilePolicy::new(Some(home), Some(dot_temp)));
        let first = tmp_svc.handle_request(&mk_req(21, tmp_img.to_string_lossy()), true, true);
        let (outcome, mime, bytes) = drain_file(&mut tmp_svc, first);
        assert_eq!(outcome, PanelFileOutcome::Ok);
        assert_eq!(mime, PANEL_FILE_MEDIA_PNG);
        assert_eq!(bytes, PNG_BYTES);
    }

    #[test]
    fn serves_text_only_when_negotiated_and_keeps_sign_in_files_closed() {
        let (_base, home, temp, _outside) = setup_roots();
        let mut svc = PanelFileNodeService::new(
            PanelFilePolicy::new(Some(home.clone()), Some(temp.clone())).with_limits(MAX_PANEL_FILE_BYTES, 64),
        );
        fs::create_dir_all(home.join(".claude")).expect("hidden folder");
        // The first part ends inside a character.
        let long = format!("{}ø and the rest of the file\n", "a".repeat(63));
        for (idx, (path, content)) in [
            (home.join("notes.md"), "# Notes\n"),
            (home.join("table.csv"), "a,b\n1,2\n"),
            (home.join("page.html"), "<html></html>"),
            (home.join("long.log"), long.as_str()),
            (home.join(".claude/plan.md"), "- step\n"),
            (temp.join("out.txt"), "done\n"),
        ]
        .into_iter()
        .enumerate()
        {
            fs::write(&path, content).expect("write text");
            let req = mk_req(1 + idx as u64, path.to_string_lossy());
            let refused = svc.handle_request(&req, true, true);
            assert_eq!(
                refused,
                uniform_refusal("home-1", "panel-1", req.request_id),
                "{path:?}"
            );

            let first = svc.handle_request_with_types(&req, true, PanelFileFetchTypes::ALL, true);
            let (outcome, mime, bytes) = drain_file(&mut svc, first);
            assert_eq!(outcome, PanelFileOutcome::Ok, "{path:?}");
            assert_eq!(mime, PANEL_FILE_MEDIA_TEXT);
            assert_eq!(bytes, content.as_bytes());
        }

        // A text file that a device sent to this panel is served from the hidden upload folder.
        let sent = svc
            .policy()
            .upload_dir
            .clone()
            .expect("upload folder")
            .join(node_folder("home-1").expect("node folder"))
            .join(panel_folder("home-1", "panel-1").expect("panel folder"))
            .join("0b0f4c1e-6d6a-4c53-9a58-3c7f0a1b2c3d.txt");
        fs::create_dir_all(sent.parent().expect("parent")).expect("create upload folder");
        fs::write(&sent, "sent\n").expect("write upload");
        let first = svc.handle_request_with_types(
            &mk_req(80, sent.to_string_lossy()),
            true,
            PanelFileFetchTypes::ALL,
            true,
        );
        assert_eq!(first.outcome, PanelFileOutcome::Ok as i32);

        fs::write(home.join(".claude/.credentials.json"), "{}").expect("sign-in file");
        std::os::unix::fs::symlink(home.join(".claude/.credentials.json"), home.join("link.md")).expect("link");
        fs::write(home.join(".env"), "TOKEN=synthetic\n").expect("env file");
        fs::write(home.join("binary.md"), b"a\0b").expect("binary file");
        fs::write(home.join("latin1.txt"), b"bl\xe5 dag").expect("other encoding");
        for name in [
            ".claude/.credentials.json",
            "link.md",
            ".env",
            "binary.md",
            "latin1.txt",
        ] {
            let req = mk_req(90, home.join(name).to_string_lossy());
            let refused = svc.handle_request_with_types(&req, true, PanelFileFetchTypes::ALL, true);
            assert_eq!(refused, uniform_refusal("home-1", "panel-1", 90), "{name}");
        }
    }

    #[test]
    fn refuses_all_disallowed_paths_with_identical_outcome_and_empty_detail() {
        let (_base, home, temp, outside) = setup_roots();
        let mut svc = PanelFileNodeService::new(PanelFilePolicy::new(Some(home.clone()), Some(temp)));

        let outside_png = outside.join("secret.png");
        fs::write(&outside_png, PNG_BYTES).expect("outside_png");

        let ssh_dir = home.join(".ssh");
        fs::create_dir_all(&ssh_dir).expect("ssh");
        let ssh_png = ssh_dir.join("key.png");
        fs::write(&ssh_png, PNG_BYTES).expect("ssh_png");

        let config_dir = home.join(".config/gcloud");
        fs::create_dir_all(&config_dir).expect("config");
        let config_png = config_dir.join("shot.png");
        fs::write(&config_png, PNG_BYTES).expect("config_png");

        fs::create_dir_all(home.join("work")).expect("work");
        let horizon_png = home.join(".horizon/shot.png");
        fs::create_dir_all(home.join(".horizon")).expect("horizon");
        fs::write(&horizon_png, PNG_BYTES).expect("horizon_png");

        let escape_link = home.join("escape.png");
        symlink(&outside_png, &escape_link).expect("escape_link");

        let dot_link = home.join("to-ssh.png");
        symlink(&ssh_png, &dot_link).expect("dot_link");

        let wrong_magic = home.join("fake.png");
        fs::write(&wrong_magic, b"PRIVATE KEY CONTENT NOT A PNG").expect("wrong_magic");

        let valid_png = home.join("valid.png");
        fs::write(&valid_png, PNG_BYTES).expect("valid_png");

        let missing_png = home.join("does-not-exist.png");

        let expected = uniform_refusal("home-1", "panel-1", 1);
        let cases: Vec<(PanelFileRequest, bool, bool)> = vec![
            // Outside home and temp
            (mk_req(1, outside_png.to_string_lossy()), true, true),
            // Refuse list: keys (~/.ssh)
            (mk_req(1, ssh_png.to_string_lossy()), true, true),
            // Refuse list: a cloud account folder below ~/.config
            (mk_req(1, config_png.to_string_lossy()), true, true),
            // Refuse list: the state of Horizon
            (mk_req(1, horizon_png.to_string_lossy()), true, true),
            // Symlink leaving home folder
            (mk_req(1, escape_link.to_string_lossy()), true, true),
            // Symlink into a folder of the refuse list
            (mk_req(1, dot_link.to_string_lossy()), true, true),
            // Wrong magic bytes with .png extension
            (mk_req(1, wrong_magic.to_string_lossy()), true, true),
            // Valid file whose path is NOT in panel output
            (mk_req(1, valid_png.to_string_lossy()), true, false),
            // Non-existent file (must be indistinguishable from existing disallowed files)
            (mk_req(1, missing_png.to_string_lossy()), true, true),
            // Relative path
            (mk_req(1, "valid.png"), true, true),
            // Directory instead of regular file
            (mk_req(1, home.join("work").to_string_lossy()), true, true),
        ];

        for (req, allow_enabled, in_output) in cases {
            let chunk = svc.handle_request(&req, allow_enabled, in_output);
            assert_eq!(chunk, expected, "refusal must be uniform for path {}", req.path);
            assert_eq!(chunk.detail, "");
        }
    }

    #[test]
    fn serves_dot_folders_and_the_uploads_of_the_named_panel_only() {
        let (_base, home, temp, _outside) = setup_roots();
        let mut svc = PanelFileNodeService::new(PanelFilePolicy::new(Some(home.clone()), Some(temp)));
        let put = |path: PathBuf| {
            fs::create_dir_all(path.parent().expect("parent")).expect("folder");
            fs::write(&path, PNG_BYTES).expect("file");
            path
        };
        let uploads = upload_root(&home, None);
        let node = uploads.join(node_folder("home-1").expect("node"));
        let folder = |panel| panel_folder("home-1", panel).expect("folder");
        let name = format!("{}.png", uuid::Uuid::new_v4());
        let own = put(node.join(folder("panel-1")).join(&name));
        let served = [
            put(home.join(".config/app/shot.png")),
            // An agent keeps the pictures that it prints in its own folder.
            put(home.join(".claude/image-cache/shot.png")),
            put(home.join("work/.hidden.png")),
            put(home.join("project/.github/logo.png")),
            own.clone(),
            // A folder of earlier versions still holds files that the panel shows.
            put(home.join(".horizon-panel-files").join(folder("panel-1")).join(&name)),
        ];
        for path in &served {
            let chunk = svc.handle_request(&mk_req(1, path.to_string_lossy()), true, true);
            assert_eq!(chunk.outcome, PanelFileOutcome::Ok as i32, "{}", path.display());
            assert_eq!(chunk.data, PNG_BYTES);
        }

        let refused = [
            // The upload of another panel, in the two upload folders.
            put(node.join(folder("panel-2")).join(&name)),
            // The upload of a panel with the same ID on a different node.
            put(uploads
                .join(node_folder("home-2").expect("node"))
                .join(folder("panel-1"))
                .join(&name)),
            put(home.join(".horizon-panel-files").join(folder("panel-2")).join(&name)),
            // An unfinished file and a file that the home did not name.
            put(own.with_file_name(format!(".{}.part", uuid::Uuid::new_v4()))),
            put(own.with_file_name("notes.png")),
            // The other cache files of Horizon.
            put(uploads.with_file_name("shot.png")),
        ];
        // A sign-in file of an agent is not a picture or a PDF file, so the type check refuses it.
        let credentials = home.join(".claude/.credentials.json");
        fs::write(&credentials, br#"{"token":"synthetic"}"#).expect("json");
        let expected = uniform_refusal("home-1", "panel-1", 1);
        for path in refused.iter().chain([&credentials]) {
            let chunk = svc.handle_request(&mk_req(1, path.to_string_lossy()), true, true);
            assert_eq!(chunk, expected, "{}", path.display());
        }
    }

    #[test]
    fn returns_distinct_disabled_outcome_when_setting_is_off() {
        let (_base, home, temp, outside) = setup_roots();
        let mut svc = PanelFileNodeService::new(PanelFilePolicy::new(Some(home.clone()), Some(temp)));

        let valid_png = home.join("valid.png");
        fs::write(&valid_png, PNG_BYTES).expect("valid_png");
        let missing_png = home.join("missing.png");
        let outside_png = outside.join("secret.png");

        let expected = disabled_response("home-1", "panel-1", 42);
        for (path, in_output) in [
            (valid_png.to_string_lossy().into_owned(), true),
            (missing_png.to_string_lossy().into_owned(), true),
            (outside_png.to_string_lossy().into_owned(), false),
        ] {
            let chunk = svc.handle_request(&mk_req(42, path), false, in_output);
            assert_eq!(chunk, expected);
            assert_eq!(chunk.outcome, PanelFileOutcome::Disabled as i32);
            assert_eq!(chunk.detail, "");
            assert!(chunk.last);
        }
    }

    #[test]
    fn refuses_files_not_owned_by_horizon_user_in_both_roots() {
        let (_base, home, temp, _outside) = setup_roots();
        let home_png = home.join("other-home.png");
        let temp_png = temp.join("other-temp.png");
        fs::write(&home_png, PNG_BYTES).expect("home_png");
        fs::write(&temp_png, PNG_BYTES).expect("temp_png");

        let foreign_uid = getuid().as_raw().wrapping_add(1);
        let policy = PanelFilePolicy::new(Some(home), Some(temp)).with_expected_uid(foreign_uid);
        let mut svc = PanelFileNodeService::new(policy);

        for path in [home_png, temp_png] {
            let chunk = svc.handle_request(&mk_req(7, path.to_string_lossy()), true, true);
            assert_eq!(chunk, uniform_refusal("home-1", "panel-1", 7));
            assert_eq!(chunk.detail, "");
        }
    }

    #[test]
    fn refuses_fifo_without_opening_it() {
        let (_base, home, temp, _outside) = setup_roots();
        let fifo_path = home.join("named-pipe.png");
        let status = match std::process::Command::new("mkfifo").arg(&fifo_path).status() {
            Ok(status) => status,
            Err(err) if err.kind() == ErrorKind::NotFound => return,
            Err(err) => panic!("failed to run mkfifo: {err}"),
        };
        assert!(status.success(), "mkfifo failed with status {status}");

        let mut svc = PanelFileNodeService::new(PanelFilePolicy::new(Some(home), Some(temp)));
        let chunk = svc.handle_request(&mk_req(11, fifo_path.to_string_lossy()), true, true);
        assert_eq!(chunk, uniform_refusal("home-1", "panel-1", 11));
        assert_eq!(chunk.detail, "");
    }

    #[test]
    fn refuses_file_over_20_mib_limit() {
        let (_base, home, temp, _outside) = setup_roots();
        let big = home.join("huge.png");
        let f = File::create(&big).expect("create");
        // Sparse file slightly over 20 MiB: instant to create and exercises exact limit.
        f.set_len(MAX_PANEL_FILE_BYTES + 1).expect("set_len");
        drop(f);
        let mut f = fs::OpenOptions::new().write(true).open(&big).expect("open");
        std::io::Write::write_all(&mut f, PNG_BYTES).expect("header");
        drop(f);

        let mut svc = PanelFileNodeService::new(PanelFilePolicy::new(Some(home), Some(temp)));
        let chunk = svc.handle_request(&mk_req(1, big.to_string_lossy()), true, true);
        assert_eq!(chunk, uniform_refusal("home-1", "panel-1", 1));
    }

    #[test]
    fn file_swapped_after_check_still_serves_original_open_handle() {
        let (_base, home, temp, _outside) = setup_roots();
        let target = home.join("multi.png");
        let mut original = PNG_BYTES.to_vec();
        original.resize(MAX_PANEL_FILE_CHUNK_BYTES + 12_345, b'A');
        fs::write(&target, &original).expect("write original");

        let mut svc = PanelFileNodeService::new(PanelFilePolicy::new(Some(home), Some(temp)));
        let first = svc.handle_request(&mk_req(9, target.to_string_lossy()), true, true);
        assert_eq!(first.outcome, PanelFileOutcome::Ok as i32);
        assert!(!first.last);
        assert_eq!(first.data.len(), MAX_PANEL_FILE_CHUNK_BYTES);

        // Swap the path on disk with completely different bytes after check + chunk 0.
        fs::remove_file(&target).expect("remove");
        let mut swapped = PNG_BYTES.to_vec();
        swapped.resize(original.len(), b'Z');
        fs::write(&target, &swapped).expect("write swapped");

        let (outcome, _mime, received) = drain_file(&mut svc, first);
        assert_eq!(outcome, PanelFileOutcome::Ok);
        assert_eq!(received, original);
        assert_ne!(received, swapped);
    }

    #[test]
    fn confined_open_rejects_post_canonicalize_symlink_swap_on_leaf_and_parent() {
        let (_base, home, _temp, outside) = setup_roots();
        let secret = outside.join("secret.png");
        fs::write(&secret, PNG_BYTES).expect("secret");

        // Symlink leaf inside home: open_regular_file_confined must fail with O_NOFOLLOW.
        let leaf_link = home.join("raced-leaf.png");
        symlink(&secret, &leaf_link).expect("leaf_link");
        let canon_home = fs::canonicalize(&home).expect("canon_home");
        assert!(open_regular_file_confined(&canon_home, Path::new("raced-leaf.png")).is_err());

        // Symlink intermediate directory inside home: open_regular_file_confined must fail with O_NOFOLLOW.
        let dir_link = home.join("raced-dir");
        symlink(&outside, &dir_link).expect("dir_link");
        assert!(open_regular_file_confined(&canon_home, Path::new("raced-dir/secret.png")).is_err());
    }

    #[test]
    fn terminal_output_matcher_finds_screen_scrollback_and_soft_wrapped_paths() {
        let (term, _mirror) = Terminal::spawn_synced_mirror(4, 30, 64);
        let long_path = "/home/user/reports/2026/quarter-four/diagram-final.png";
        let screen_path = "/home/user/screen.pdf";
        let handle = term.sync_handle();
        // Write long_path so it wraps across rows and scrolls into scrollback.
        handle.feed_test_bytes(
            format!("[image] {long_path}\r\nline1\r\nline2\r\nline3\r\nline4\r\n{screen_path}").as_bytes(),
        );
        assert!(handle.contains_output_text(long_path));
        assert!(handle.contains_output_text(screen_path));
        assert!(!handle.contains_output_text("/home/user/never-shown.png"));
    }

    #[test]
    fn terminal_output_matcher_keeps_the_boundary_across_the_long_line_cut() {
        // 80-column rows join into one wrapped logical line. The first cut happens after 820
        // rows (65,600 bytes) and keeps `needle.len() + 8` bytes, so the needle starts exactly at
        // the cut and the char before it (`p` of `/backup`) is removed by the cut.
        let needle = "/home/u/Pictures/id-card.png";
        let cut = 820 * 80 - (needle.len() + 8);
        let mut text = "x".repeat(cut - "/backup".len());
        text.push_str("/backup");
        text.push_str(needle);
        text.push(' ');
        text.push_str(&"y".repeat(200));
        text.push_str("\r\n");
        let (term, _mirror) = Terminal::spawn_synced_mirror(4, 80, 2_000);
        let handle = term.sync_handle();
        handle.feed_test_bytes(text.as_bytes());
        assert!(!handle.contains_output_text(needle));

        let (term, _mirror) = Terminal::spawn_synced_mirror(4, 80, 2_000);
        let handle = term.sync_handle();
        handle.feed_test_bytes(text.replace("/backup", "backup ").as_bytes());
        assert!(handle.contains_output_text(needle));
    }

    #[test]
    fn terminal_output_matcher_accepts_only_whole_path_tokens() {
        let (term, _mirror) = Terminal::spawn_synced_mirror(12, 80, 64);
        let handle = term.sync_handle();
        handle.feed_test_bytes(
            concat!(
                "cp -r /backup/home/u/Pictures/id-card.png /tmp/x\r\n",
                "Wrote /home/u/out/report.pdf.bak\r\n",
                "convert --out=/home/u/a.png done\r\n",
                "Saved \"/home/u/b.png\" and (/home/u/c.png).\r\n",
                "Created /home/u/d.png.\r\n",
                "/home/u/e.png:12: match\r\n",
            )
            .as_bytes(),
        );
        assert!(!handle.contains_output_text("/home/u/Pictures/id-card.png"));
        assert!(!handle.contains_output_text("/home/u/out/report.pdf"));
        for shown in [
            "/home/u/a.png",
            "/home/u/b.png",
            "/home/u/c.png",
            "/home/u/d.png",
            "/home/u/e.png",
        ] {
            assert!(handle.contains_output_text(shown), "{shown}");
        }
    }

    #[test]
    fn sync_config_panel_file_fetch_defaults_off_and_persists_in_settings_store() {
        let def = Config::default();
        assert!(!def.sync.allow_panel_file_fetch);

        // Existing settings store JSON without the field must deserialize as false.
        let legacy: crate::SyncConfig =
            serde_json::from_str(r#"{"enabled":true,"mode":"home"}"#).expect("legacy sync json");
        assert!(!legacy.allow_panel_file_fetch);

        let dir = TempDir::new().expect("tempdir");
        let cfg_path = dir.path().join("config.yaml");
        let mut cfg = Config::default();
        cfg.sync.allow_panel_file_fetch = true;
        Config::save(&cfg_path, &cfg).expect("save");
        let loaded = Config::load(Some(&cfg_path)).expect("load");
        assert!(loaded.sync.allow_panel_file_fetch);
    }

    #[test]
    fn sync_preview_serves_sibling_worktree_and_temp_files_for_working_folder_panel() {
        let (_base, home, temp, _outside) = setup_roots();
        let cwd = home.join("github/tide-pool");
        let sibling = home.join("github/tide-pool-wt/briefs/s/1.png");
        let temp_file = temp.join("agent-capture.png");
        fs::create_dir_all(&cwd).expect("cwd");
        fs::create_dir_all(sibling.parent().expect("sibling dir")).expect("sibling dir");
        fs::write(&sibling, PNG_BYTES).expect("write sibling");
        fs::write(&temp_file, PNG_BYTES).expect("write temp");

        let policy = PanelFilePolicy::new(Some(home), Some(temp));
        let client = PanelFileClientMeta::unknown();
        let sibling_abs = sibling.to_string_lossy().into_owned();
        let temp_abs = temp_file.to_string_lossy().into_owned();
        let tilde_sibling = "~/github/tide-pool-wt/briefs/s/1.png".to_owned();

        for path in [&sibling_abs, &tilde_sibling, &temp_abs] {
            for request_cwd in [Some(cwd.as_path()), None] {
                let (chunk, remainder) =
                    open_validated_panel_file(&policy, &mk_req(1, path), true, request_cwd, &client).expect("allowed");
                assert!(remainder.is_none());
                assert_eq!(chunk.outcome, PanelFileOutcome::Ok as i32, "path={path}");
                assert_eq!(chunk.data, PNG_BYTES, "path={path}");
            }
        }
    }

    struct RootMatrixFixture {
        _base: TempDir,
        home: PathBuf,
        cwd: PathBuf,
        external_cwd: PathBuf,
        policy: PanelFilePolicy,
        working_file: PathBuf,
        sibling_file: PathBuf,
        temp_file: PathBuf,
        ssh_file: PathBuf,
        horizon_file: PathBuf,
        outside_file: PathBuf,
        external_cwd_file: PathBuf,
        own_upload: PathBuf,
        other_upload: PathBuf,
        link_working: PathBuf,
        link_sibling: PathBuf,
        link_temp: PathBuf,
        link_own_upload: PathBuf,
        link_outside: PathBuf,
        link_ssh: PathBuf,
        link_horizon: PathBuf,
        link_other_upload: PathBuf,
    }

    impl RootMatrixFixture {
        fn new() -> Self {
            let (base, home, temp, outside) = setup_roots();
            let home = fs::canonicalize(&home).expect("canon home");
            let temp = fs::canonicalize(&temp).expect("canon temp");
            let outside = fs::canonicalize(&outside).expect("canon outside");
            let cwd = home.join("github/tide-pool");
            let external_cwd = base.path().canonicalize().expect("base").join("external-work");
            fs::create_dir_all(&cwd).expect("cwd");
            fs::create_dir_all(&external_cwd).expect("external_cwd");

            let write_png = |path: PathBuf| {
                fs::create_dir_all(path.parent().expect("parent")).expect("parent");
                fs::write(&path, PNG_BYTES).expect("write png");
                path
            };
            let working_file = write_png(cwd.join("shot.png"));
            let sibling_file = write_png(home.join("github/tide-pool-wt/briefs/s/1.png"));
            let temp_file = write_png(temp.join("agent-capture.png"));
            let ssh_file = write_png(home.join(".ssh/key.png"));
            let horizon_file = write_png(home.join(".horizon/shot.png"));
            let outside_file = write_png(outside.join("secret.png"));
            let external_cwd_file = write_png(external_cwd.join("board.png"));

            let uploads_root = upload_root(&home, None);
            let node_dir = uploads_root.join(node_folder("home-1").expect("node"));
            let upload_name = format!("{}.png", uuid::Uuid::new_v4());
            let own_upload = write_png(
                node_dir
                    .join(panel_folder("home-1", "panel-1").expect("own"))
                    .join(&upload_name),
            );
            let other_upload = write_png(
                node_dir
                    .join(panel_folder("home-1", "panel-2").expect("other"))
                    .join(&upload_name),
            );

            let mk_link = |name: &str, target: &Path| {
                let link = cwd.join(name);
                symlink(target, &link).expect("symlink");
                link
            };
            let link_working = mk_link("link-working.png", &working_file);
            let link_sibling = mk_link("link-sibling.png", &sibling_file);
            let link_temp = mk_link("link-temp.png", &temp_file);
            let link_own_upload = mk_link("link-own-upload.png", &own_upload);
            let link_outside = mk_link("link-outside.png", &outside_file);
            let link_ssh = mk_link("link-ssh.png", &ssh_file);
            let link_horizon = mk_link("link-horizon.png", &horizon_file);
            let link_other_upload = mk_link("link-other-upload.png", &other_upload);

            let policy = PanelFilePolicy::new(Some(home.clone()), Some(temp));
            Self {
                _base: base,
                home,
                cwd,
                external_cwd,
                policy,
                working_file,
                sibling_file,
                temp_file,
                ssh_file,
                horizon_file,
                outside_file,
                external_cwd_file,
                own_upload,
                other_upload,
                link_working,
                link_sibling,
                link_temp,
                link_own_upload,
                link_outside,
                link_ssh,
                link_horizon,
                link_other_upload,
            }
        }

        fn tilde(&self, path: &Path) -> String {
            format!("~/{}", path.strip_prefix(&self.home).expect("in home").display())
        }

        fn shared_cases(&self) -> Vec<(&'static str, String, Result<(), &'static str>)> {
            let abs = |p: &Path| p.to_string_lossy().into_owned();
            vec![
                ("abs working", abs(&self.working_file), Ok(())),
                ("abs sibling", abs(&self.sibling_file), Ok(())),
                ("abs temp", abs(&self.temp_file), Ok(())),
                ("abs .ssh", abs(&self.ssh_file), Err("keys")),
                ("abs .horizon", abs(&self.horizon_file), Err("horizon_state")),
                ("abs own upload", abs(&self.own_upload), Ok(())),
                (
                    "abs other upload",
                    abs(&self.other_upload),
                    Err("private_upload_folder"),
                ),
                ("abs outside", abs(&self.outside_file), Err("outside_allowed_roots")),
                ("tilde working", self.tilde(&self.working_file), Ok(())),
                ("tilde sibling", self.tilde(&self.sibling_file), Ok(())),
                ("tilde .ssh", "~/.ssh/key.png".into(), Err("keys")),
                ("tilde .horizon", "~/.horizon/shot.png".into(), Err("horizon_state")),
                ("tilde own upload", self.tilde(&self.own_upload), Ok(())),
                (
                    "tilde other upload",
                    self.tilde(&self.other_upload),
                    Err("private_upload_folder"),
                ),
                (
                    "abs dotdot",
                    format!("{}/../tide-pool-wt/briefs/s/1.png", self.cwd.display()),
                    Err("invalid_path"),
                ),
                (
                    "tilde dotdot",
                    "~/github/tide-pool/../tide-pool-wt/briefs/s/1.png".into(),
                    Err("invalid_path"),
                ),
                (
                    "rel dotdot",
                    "../tide-pool-wt/briefs/s/1.png".into(),
                    Err("invalid_path"),
                ),
                ("link inside -> working", abs(&self.link_working), Ok(())),
                ("link inside -> sibling", abs(&self.link_sibling), Ok(())),
                ("link inside -> temp", abs(&self.link_temp), Ok(())),
                ("link inside -> own upload", abs(&self.link_own_upload), Ok(())),
                ("tilde link -> sibling", self.tilde(&self.link_sibling), Ok(())),
                (
                    "link escape -> outside",
                    abs(&self.link_outside),
                    Err("outside_allowed_roots"),
                ),
                ("link escape -> .ssh", abs(&self.link_ssh), Err("keys")),
                ("link escape -> .horizon", abs(&self.link_horizon), Err("horizon_state")),
                (
                    "link escape -> other upload",
                    abs(&self.link_other_upload),
                    Err("private_upload_folder"),
                ),
                (
                    "tilde link -> outside",
                    self.tilde(&self.link_outside),
                    Err("outside_allowed_roots"),
                ),
            ]
        }
    }

    #[test]
    fn sync_preview_and_fetch_share_root_matrix() {
        let fx = RootMatrixFixture::new();
        let mut svc = PanelFileNodeService::new(fx.policy.clone());
        let expected_wire_refusal = uniform_refusal("home-1", "panel-1", 1);
        let client = PanelFileClientMeta::unknown();
        let desktop_client = PanelFileClientMeta {
            software: "horizon-desktop".into(),
            version: "0.2.7+a1b2c3d".into(),
        };

        for (label, path, expected) in fx.shared_cases() {
            let req = mk_req(1, &path);
            let with_cwd =
                open_validated_panel_file(&fx.policy, &req, true, Some(&fx.cwd), &client).map(|(c, _)| c.data);
            let without_cwd = open_validated_panel_file(&fx.policy, &req, true, None, &client).map(|(c, _)| c.data);
            assert_eq!(with_cwd, without_cwd, "cwd Some/None diverged for {label} ({path})");
            assert_eq!(
                open_validated_panel_file(&fx.policy, &req, true, Some(&fx.cwd), &desktop_client).map(|(c, _)| c.data),
                with_cwd,
                "client metadata altered preview outcome for {label} ({path})"
            );
            assert_eq!(
                open_validated_panel_file(&fx.policy, &req, true, None, &desktop_client).map(|(c, _)| c.data),
                without_cwd,
                "client metadata altered fetch outcome for {label} ({path})"
            );
            match expected {
                Ok(()) => assert_eq!(with_cwd.as_deref(), Ok(PNG_BYTES), "expected Ok for {label}"),
                Err(reason) => {
                    assert_eq!(with_cwd, Err(reason), "expected reason {reason} for {label}");
                    assert_eq!(svc.request(&req, true, true, Some(&fx.cwd)), expected_wire_refusal);
                    assert_eq!(svc.request(&req, true, true, None), expected_wire_refusal);
                }
            }
        }

        let relative_cases: [(&str, &str, Result<(), &str>); 9] = [
            ("rel working", "shot.png", Ok(())),
            ("rel link -> working", "link-working.png", Ok(())),
            ("rel link -> sibling", "link-sibling.png", Ok(())),
            ("rel link -> temp", "link-temp.png", Ok(())),
            ("rel link -> own upload", "link-own-upload.png", Ok(())),
            ("rel link -> outside", "link-outside.png", Err("outside_allowed_roots")),
            ("rel link -> .ssh", "link-ssh.png", Err("keys")),
            ("rel link -> .horizon", "link-horizon.png", Err("horizon_state")),
            (
                "rel link -> other upload",
                "link-other-upload.png",
                Err("private_upload_folder"),
            ),
        ];
        for (label, path, expected_with_cwd) in relative_cases {
            let req = mk_req(1, path);
            let with_cwd =
                open_validated_panel_file(&fx.policy, &req, true, Some(&fx.cwd), &client).map(|(c, _)| c.data);
            let without_cwd = open_validated_panel_file(&fx.policy, &req, true, None, &client).map(|(c, _)| c.data);
            assert_eq!(
                without_cwd,
                Err("relative_path"),
                "cwd=None must refuse relative {label}"
            );
            match expected_with_cwd {
                Ok(()) => assert_eq!(with_cwd.as_deref(), Ok(PNG_BYTES), "expected Ok for {label}"),
                Err(reason) => {
                    assert_eq!(with_cwd, Err(reason), "expected reason {reason} for {label}");
                    assert_eq!(svc.request(&req, true, true, Some(&fx.cwd)), expected_wire_refusal);
                }
            }
        }

        let ext_abs_req = mk_req(1, fx.external_cwd_file.to_string_lossy());
        assert_eq!(
            open_validated_panel_file(&fx.policy, &ext_abs_req, true, Some(&fx.external_cwd), &client)
                .map(|(c, _)| c.data),
            Ok(PNG_BYTES.to_vec())
        );
        assert_eq!(
            open_validated_panel_file(&fx.policy, &ext_abs_req, true, None, &client).map(|(c, _)| c.data),
            Err("outside_allowed_roots")
        );
        let ext_rel_req = mk_req(1, "board.png");
        assert_eq!(
            open_validated_panel_file(&fx.policy, &ext_rel_req, true, Some(&fx.external_cwd), &client)
                .map(|(c, _)| c.data),
            Ok(PNG_BYTES.to_vec())
        );
        assert_eq!(
            open_validated_panel_file(&fx.policy, &ext_rel_req, true, None, &client).map(|(c, _)| c.data),
            Err("relative_path")
        );
    }

    fn capture_tracing_events(f: impl FnOnce()) -> Vec<std::collections::BTreeMap<String, String>> {
        use std::collections::BTreeMap;
        use std::sync::{Arc, Mutex};
        use tracing::field::{Field, Visit};
        use tracing::span::{Attributes, Id, Record};
        use tracing::{Event, Metadata, Subscriber};

        struct Recorder(BTreeMap<String, String>);
        impl Visit for Recorder {
            fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
                self.0.insert(field.name().to_string(), format!("{value:?}"));
            }
            fn record_str(&mut self, field: &Field, value: &str) {
                self.0.insert(field.name().to_string(), value.to_string());
            }
        }

        struct Capture(Arc<Mutex<Vec<BTreeMap<String, String>>>>);
        impl Subscriber for Capture {
            fn enabled(&self, _: &Metadata<'_>) -> bool {
                true
            }
            fn new_span(&self, _: &Attributes<'_>) -> Id {
                Id::from_u64(1)
            }
            fn record(&self, _: &Id, _: &Record<'_>) {}
            fn record_follows_from(&self, _: &Id, _: &Id) {}
            fn event(&self, event: &Event<'_>) {
                let mut rec = Recorder(BTreeMap::new());
                event.record(&mut rec);
                self.0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(rec.0);
            }
            fn enter(&self, _: &Id) {}
            fn exit(&self, _: &Id) {}
        }

        let events = Arc::new(Mutex::new(Vec::new()));
        tracing::subscriber::with_default(Capture(Arc::clone(&events)), f);
        let guard = events.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.clone()
    }

    #[test]
    fn sync_refusal_logs_distinguish_preview_and_fetch_path_scope_and_client_metadata() {
        let (_base, home, temp, outside) = setup_roots();
        let cwd = home.join("project");
        fs::create_dir_all(&cwd).expect("cwd");
        let outside_file = outside.join("private-secret.png");
        fs::write(&outside_file, PNG_BYTES).expect("outside");
        let multi = home.join("multi.png");
        let mut big = PNG_BYTES.to_vec();
        big.resize(MAX_PANEL_FILE_CHUNK_BYTES + 128, b'X');
        fs::write(&multi, &big).expect("multi");

        let policy = PanelFilePolicy::new(Some(home), Some(temp));
        let mut svc = PanelFileNodeService::new(policy.clone());
        let desktop = PanelFileClientMeta {
            software: "horizon-desktop".into(),
            version: "0.2.7+a1b2c3d".into(),
        };
        let unknown = PanelFileClientMeta::unknown();
        let refused_req = mk_req(10, outside_file.to_string_lossy());

        let recorded = capture_tracing_events(|| {
            let preview = svc.request_with_client(&refused_req, true, true, Some(&cwd), &desktop);
            assert_eq!(preview.outcome, PanelFileOutcome::Refused as i32);
            let fetch = svc.request_with_client(&refused_req, true, true, None, &unknown);
            assert_eq!(fetch.outcome, PanelFileOutcome::Refused as i32);
        });

        assert_eq!(recorded.len(), 2);
        assert_eq!(
            recorded[0].get("path_scope").map(String::as_str),
            Some("working_folder")
        );
        assert_eq!(
            recorded[0].get("client_software").map(String::as_str),
            Some("horizon-desktop")
        );
        assert_eq!(
            recorded[0].get("client_version").map(String::as_str),
            Some("0.2.7+a1b2c3d")
        );
        assert_eq!(
            recorded[0].get("reason").map(String::as_str),
            Some("outside_allowed_roots")
        );
        assert_eq!(recorded[1].get("path_scope").map(String::as_str), Some("home_wide"));
        assert_eq!(
            recorded[1].get("client_software").map(String::as_str),
            Some(CLIENT_INFO_UNKNOWN)
        );
        assert_eq!(
            recorded[1].get("client_version").map(String::as_str),
            Some(CLIENT_INFO_UNKNOWN)
        );
        assert_eq!(
            recorded[1].get("reason").map(String::as_str),
            Some("outside_allowed_roots")
        );
        for ev in &recorded {
            for val in ev.values() {
                assert!(!val.contains("private-secret.png"), "file path leaked: {val}");
            }
        }

        let multi_req = mk_req(11, multi.to_string_lossy());
        let (_, preview_open) =
            open_validated_panel_file(&policy, &multi_req, true, Some(&cwd), &desktop).expect("preview open");
        let preview_open = preview_open.expect("multi-chunk preview");
        assert_eq!(path_scope_label(preview_open.scoped), "working_folder");
        assert_eq!(preview_open.client, desktop);

        let (_, fetch_open) = open_validated_panel_file(&policy, &multi_req, true, None, &desktop).expect("fetch open");
        let fetch_open = fetch_open.expect("multi-chunk fetch");
        assert_eq!(path_scope_label(fetch_open.scoped), "home_wide");
        assert_eq!(fetch_open.client, desktop);
    }
}
