//! Bounded folder walking and incremental JSONL scanning for Claude Code helper files.

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::SystemTime;

use serde_json::Value;

use super::super::context_use::{record_time_ms, request_id};
use super::super::prompt_detail::OVERSIZED_LINE_PREFIX_BYTES;
use super::super::repository::{MAX_JSONL_LINE_BYTES, MAX_JSONL_SCAN_BYTES};
use super::super::tokens::TokenTotals;
use super::sanitize_helper_model;

/// Maximum folder nesting levels scanned under `subagents/` (level 1 is `subagents/`,
/// level 2 is `subagents/workflows/`, level 3 is `subagents/workflows/<run>/`).
pub(super) const MAX_SUBAGENT_DIR_DEPTH: usize = 3;

/// Maximum directory entries inspected during one folder listing.
pub(super) const MAX_SUBAGENT_FILES: usize = 2_000;

/// Maximum bytes read from one `agent-<id>.meta.json` file.
pub(super) const MAX_META_FILE_BYTES: u64 = 64 * 1024;

/// Maximum recent request identities retained per helper for multi-line usage deduplication.
const MAX_RECENT_REQUESTS: usize = 16;

#[cfg(unix)]
pub(super) type FileIdentity = (u64, u64);
#[cfg(not(unix))]
pub(super) type FileIdentity = ();

#[cfg(unix)]
pub(super) fn file_identity(meta: &fs::Metadata) -> FileIdentity {
    use std::os::unix::fs::MetadataExt as _;
    (meta.dev(), meta.ino())
}

#[cfg(not(unix))]
pub(super) fn file_identity(_meta: &fs::Metadata) -> FileIdentity {}

/// Lightweight stat stamp used to skip re-opening unchanged files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FileStamp {
    pub(super) file_id: FileIdentity,
    pub(super) len: u64,
    pub(super) modified: Option<SystemTime>,
}

impl FileStamp {
    pub(super) fn of(meta: &fs::Metadata) -> Self {
        Self {
            file_id: file_identity(meta),
            len: meta.len(),
            modified: meta.modified().ok(),
        }
    }
}

/// Converts a `SystemTime` into Unix milliseconds.
pub(super) fn system_time_to_ms(time: SystemTime) -> Option<u64> {
    let duration = time.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    u64::try_from(duration.as_millis()).ok()
}

/// Checks that `meta` belongs to `expected_uid` on Unix.
pub(super) fn is_same_user(meta: &fs::Metadata, expected_uid: u32) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        meta.uid() == expected_uid
    }
    #[cfg(not(unix))]
    {
        let _ = (meta, expected_uid);
        true
    }
}

pub(super) fn current_uid() -> u32 {
    #[cfg(unix)]
    {
        crate::horizon_home::current_effective_uid()
    }
    #[cfg(not(unix))]
    {
        0
    }
}

/// Opens a path without following symlinks and without blocking on FIFOs.
pub(super) fn open_regular_owned(
    path: &Path,
    expected_uid: u32,
    #[cfg(test)] open_count: Option<&AtomicUsize>,
) -> Option<(File, fs::Metadata)> {
    let pre = fs::symlink_metadata(path).ok()?;
    if !pre.file_type().is_file() || !is_same_user(&pre, expected_uid) {
        return None;
    }
    #[cfg(test)]
    if let Some(counter) = open_count {
        counter.fetch_add(1, Ordering::Relaxed);
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path).ok()?;
    let opened = file.metadata().ok()?;
    if !opened.file_type().is_file() || !is_same_user(&opened, expected_uid) {
        return None;
    }
    Some((file, opened))
}

/// One discovered `agent-<id>.jsonl` file inside a session's `subagents/` tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DiscoveredHelperFile {
    pub(super) id: String,
    pub(super) jsonl_path: PathBuf,
    pub(super) meta_path: PathBuf,
}

/// Result of walking a session's `subagents/` directory.
#[derive(Clone, Debug, Default)]
pub(super) struct FolderListing {
    pub(super) files: Vec<DiscoveredHelperFile>,
    pub(super) truncated: bool,
}

/// Walks `subagents_dir` up to [`MAX_SUBAGENT_DIR_DEPTH`] folder levels and
/// [`MAX_SUBAGENT_FILES`] directory entries, skipping symlinks and entries not
/// owned by `expected_uid`.
pub(super) fn list_subagent_files(subagents_dir: &Path, expected_uid: u32) -> FolderListing {
    list_subagent_files_with_limits(subagents_dir, expected_uid, MAX_SUBAGENT_DIR_DEPTH, MAX_SUBAGENT_FILES)
}

pub(super) fn list_subagent_files_with_limits(
    subagents_dir: &Path,
    expected_uid: u32,
    max_depth: usize,
    max_entries: usize,
) -> FolderListing {
    if max_depth == 0 || max_entries == 0 {
        return FolderListing::default();
    }
    // Reject symlinks on the session folder itself as well as on `subagents/`.
    if let Some(session_dir) = subagents_dir.parent() {
        let Ok(parent_meta) = fs::symlink_metadata(session_dir) else {
            return FolderListing::default();
        };
        if !parent_meta.file_type().is_dir() || !is_same_user(&parent_meta, expected_uid) {
            return FolderListing::default();
        }
    }
    let Ok(root_meta) = fs::symlink_metadata(subagents_dir) else {
        return FolderListing::default();
    };
    if !root_meta.file_type().is_dir() || !is_same_user(&root_meta, expected_uid) {
        return FolderListing::default();
    }

    let mut listing = FolderListing::default();
    let mut queue = VecDeque::new();
    queue.push_back((subagents_dir.to_path_buf(), 0usize));
    let mut seen_entries = 0usize;

    while let Some((dir, depth)) = queue.pop_front() {
        let Ok(read_dir) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in read_dir {
            if seen_entries >= max_entries {
                listing.truncated = true;
                return listing;
            }
            seen_entries += 1;
            let Ok(entry) = entry else {
                continue;
            };
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            let file_type = meta.file_type();
            if file_type.is_symlink() || !is_same_user(&meta, expected_uid) {
                continue;
            }
            if file_type.is_dir() {
                if depth + 1 < max_depth {
                    queue.push_back((path, depth + 1));
                }
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            let Some(file_name) = path.file_name().and_then(std::ffi::OsStr::to_str) else {
                continue;
            };
            if let Some(id) = parse_helper_jsonl_id(file_name) {
                let meta_path = dir.join(format!("agent-{id}.meta.json"));
                listing.files.push(DiscoveredHelperFile {
                    id: id.to_owned(),
                    jsonl_path: path,
                    meta_path,
                });
            }
        }
    }

    listing
}

fn parse_helper_jsonl_id(file_name: &str) -> Option<&str> {
    let rest = file_name.strip_prefix("agent-")?;
    let id = rest.strip_suffix(".jsonl")?;
    (!id.is_empty()).then_some(id)
}

/// Parsed fields from `agent-<id>.meta.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct HelperMeta {
    pub(super) name: Option<String>,
    pub(super) description: Option<String>,
    pub(super) agent_type: Option<String>,
    pub(super) model: Option<String>,
    pub(super) finished: bool,
}

/// Cached read state for `agent-<id>.meta.json` keyed by file stamp.
#[derive(Clone, Debug, Default)]
pub(super) struct CachedHelperMeta {
    stamp: Option<FileStamp>,
    meta: HelperMeta,
}

impl CachedHelperMeta {
    /// Refreshes metadata from `path` only when its stat stamp changed.
    pub(super) fn read(
        &mut self,
        path: &Path,
        expected_uid: u32,
        #[cfg(test)] open_count: Option<&AtomicUsize>,
    ) -> &HelperMeta {
        let Ok(stat) = fs::symlink_metadata(path) else {
            if self.stamp.is_some() {
                self.stamp = None;
                self.meta = HelperMeta::default();
            }
            return &self.meta;
        };
        if !stat.file_type().is_file() || !is_same_user(&stat, expected_uid) {
            self.stamp = None;
            self.meta = HelperMeta::default();
            return &self.meta;
        }
        let stamp = FileStamp::of(&stat);
        if self.stamp == Some(stamp) {
            return &self.meta;
        }
        #[cfg(test)]
        let opened = open_regular_owned(path, expected_uid, open_count);
        #[cfg(not(test))]
        let opened = open_regular_owned(path, expected_uid);

        let Some((file, opened_meta)) = opened else {
            self.stamp = None;
            self.meta = HelperMeta::default();
            return &self.meta;
        };
        let opened_stamp = FileStamp::of(&opened_meta);
        if opened_meta.len() > MAX_META_FILE_BYTES {
            self.stamp = Some(opened_stamp);
            self.meta = HelperMeta::default();
            return &self.meta;
        }
        let mut buf = Vec::new();
        if file.take(MAX_META_FILE_BYTES + 1).read_to_end(&mut buf).is_err() || buf.len() as u64 > MAX_META_FILE_BYTES {
            self.stamp = Some(opened_stamp);
            self.meta = HelperMeta::default();
            return &self.meta;
        }
        self.meta = parse_helper_meta(&buf).unwrap_or_default();
        self.stamp = Some(opened_stamp);
        &self.meta
    }
}

fn parse_helper_meta(bytes: &[u8]) -> Option<HelperMeta> {
    let val: Value = serde_json::from_slice(bytes).ok()?;
    let obj = val.as_object()?;
    let field = |key: &str| obj.get(key).and_then(Value::as_str).map(str::to_owned);
    Some(HelperMeta {
        name: field("name"),
        description: field("description"),
        agent_type: field("agentType"),
        model: obj.get("model").and_then(Value::as_str).and_then(sanitize_helper_model),
        finished: obj.get("finished").and_then(Value::as_bool) == Some(true),
    })
}

/// Whether the last observed turn-state record in a helper transcript left work open or answered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum TranscriptWorkState {
    #[default]
    Open,
    Answered,
}

/// Incremental scan state for one Claude Code `agent-<id>.jsonl` file.
#[derive(Clone, Debug, Default)]
pub(super) struct HelperFileScanState {
    file_id: Option<FileIdentity>,
    caught_up_stamp: Option<FileStamp>,
    /// Whether a scan reached the end of this file one time, so that its state and sums are facts.
    pub(super) read_to_end: bool,
    pub(super) offset: u64,
    skipping_oversized_line: bool,
    pub(super) work_state: TranscriptWorkState,
    pub(super) started_at_ms: Option<u64>,
    pub(super) last_activity_ms: u64,
    pub(super) model: Option<String>,
    saw_usage: bool,
    committed_tokens: TokenTotals,
    recent_requests: VecDeque<(String, TokenTotals)>,
}

impl HelperFileScanState {
    /// Returns the accumulated token totals, or `None` when no usage record was observed.
    #[must_use]
    pub(super) fn tokens(&self) -> Option<TokenTotals> {
        if !self.saw_usage {
            return None;
        }
        let mut total = self.committed_tokens;
        for (_, req_tokens) in &self.recent_requests {
            total.add_assign(*req_tokens);
        }
        Some(total)
    }

    fn record_usage(&mut self, req_id: Option<&str>, tokens: TokenTotals) {
        self.saw_usage = true;
        if let Some(id) = req_id.filter(|s| !s.is_empty()) {
            if let Some((_, existing)) = self.recent_requests.iter_mut().find(|(seen, _)| seen == id) {
                *existing = existing.max_fields(tokens);
                return;
            }
            if self.recent_requests.len() >= MAX_RECENT_REQUESTS
                && let Some((_, evicted)) = self.recent_requests.pop_front()
            {
                self.committed_tokens.add_assign(evicted);
            }
            self.recent_requests.push_back((id.to_owned(), tokens));
        } else {
            self.committed_tokens.add_assign(tokens);
        }
    }

    /// Scans newly appended bytes of `path` within `remaining_budget`, returning
    /// `Some(caught_up)` when the file is a readable regular file owned by
    /// `expected_uid`, or `None` when the file is gone or invalid.
    pub(super) fn scan(
        &mut self,
        path: &Path,
        expected_uid: u32,
        remaining_budget: &mut u64,
        #[cfg(test)] open_count: Option<&AtomicUsize>,
    ) -> Option<bool> {
        self.scan_with_line_budget(
            path,
            expected_uid,
            remaining_budget,
            MAX_JSONL_LINE_BYTES,
            #[cfg(test)]
            open_count,
        )
    }

    pub(super) fn scan_with_line_budget(
        &mut self,
        path: &Path,
        expected_uid: u32,
        remaining_budget: &mut u64,
        line_budget: usize,
        #[cfg(test)] open_count: Option<&AtomicUsize>,
    ) -> Option<bool> {
        let pre = fs::symlink_metadata(path).ok()?;
        if !pre.file_type().is_file() || !is_same_user(&pre, expected_uid) {
            return None;
        }
        let pre_stamp = FileStamp::of(&pre);
        if self.file_id == Some(pre_stamp.file_id) && self.caught_up_stamp == Some(pre_stamp) {
            return Some(true);
        }
        // Less than one full line of budget would cut a normal line, and the scan would skip it as too long.
        if *remaining_budget <= u64::try_from(line_budget).unwrap_or(u64::MAX) {
            if let Some(mtime_ms) = pre_stamp.modified.and_then(system_time_to_ms) {
                self.last_activity_ms = mtime_ms;
            }
            return Some(false);
        }

        #[cfg(test)]
        let (mut file, opened_meta) = open_regular_owned(path, expected_uid, open_count)?;
        #[cfg(not(test))]
        let (mut file, opened_meta) = open_regular_owned(path, expected_uid)?;

        let opened_stamp = FileStamp::of(&opened_meta);
        if self.file_id != Some(opened_stamp.file_id) || opened_stamp.len < self.offset {
            *self = Self {
                file_id: Some(opened_stamp.file_id),
                ..Self::default()
            };
        }
        if let Some(mtime_ms) = opened_stamp.modified.and_then(system_time_to_ms) {
            self.last_activity_ms = mtime_ms;
        }
        if self.offset > 0 && file.seek(SeekFrom::Start(self.offset)).is_err() {
            return Some(false);
        }

        let budget = (*remaining_budget).min(MAX_JSONL_SCAN_BYTES);
        let (scanned_bytes, reached_eof) = scan_helper_lines(&mut file, self, budget, line_budget);
        *remaining_budget = remaining_budget.saturating_sub(scanned_bytes);
        self.caught_up_stamp = reached_eof.then_some(opened_stamp);
        self.read_to_end |= reached_eof;
        Some(reached_eof)
    }
}

fn scan_helper_lines(
    file: &mut File,
    state: &mut HelperFileScanState,
    scan_budget: u64,
    line_budget: usize,
) -> (u64, bool) {
    let line_cap = line_budget.min(usize::try_from(scan_budget.saturating_sub(1)).unwrap_or(line_budget));
    let start_offset = state.offset;
    let mut bounded = file.take(scan_budget);
    let mut chunk = [0u8; 8192];
    let mut line_buf: Vec<u8> = Vec::new();
    let mut oversized = state.skipping_oversized_line;
    let mut cursor = start_offset;

    let reached_eof = loop {
        match bounded.read(&mut chunk) {
            Ok(0) => break bounded.limit() > 0,
            Ok(n) => {
                for piece in chunk[..n].split_inclusive(|&b| b == b'\n') {
                    cursor = cursor.saturating_add(u64::try_from(piece.len()).unwrap_or(0));
                    if let Some(body) = piece.strip_suffix(b"\n") {
                        if !oversized {
                            if line_buf.is_empty() {
                                if body.len() <= line_cap {
                                    inspect_helper_line(state, body);
                                } else {
                                    inspect_oversized_helper_line(state, &[], body);
                                }
                            } else if line_buf.len() + body.len() <= line_cap {
                                line_buf.extend_from_slice(body);
                                inspect_helper_line(state, &line_buf);
                            } else {
                                inspect_oversized_helper_line(state, &line_buf, body);
                            }
                        }
                        line_buf.clear();
                        oversized = false;
                        state.skipping_oversized_line = false;
                        state.offset = cursor;
                    } else if !oversized {
                        if line_buf.len() + piece.len() <= line_cap {
                            line_buf.extend_from_slice(piece);
                        } else {
                            inspect_oversized_helper_line(state, &line_buf, piece);
                            line_buf.clear();
                            oversized = true;
                        }
                    }
                }
            }
            Err(_) => break false,
        }
    };

    // Half-written trailing lines without '\n' leave `state.offset` at the last newline
    // so the next poll re-reads them once completed. An oversized unterminated line advances
    // past the already-skipped bytes and keeps `skipping_oversized_line = true`.
    if oversized {
        state.offset = cursor;
        state.skipping_oversized_line = true;
    }

    (cursor.saturating_sub(start_offset), reached_eof)
}

fn inspect_oversized_helper_line(state: &mut HelperFileScanState, head: &[u8], tail: &[u8]) {
    let mut prefix = [0u8; OVERSIZED_LINE_PREFIX_BYTES];
    let first_len = head.len().min(OVERSIZED_LINE_PREFIX_BYTES);
    prefix[..first_len].copy_from_slice(&head[..first_len]);
    let rest_len = (OVERSIZED_LINE_PREFIX_BYTES - first_len).min(tail.len());
    prefix[first_len..first_len + rest_len].copy_from_slice(&tail[..rest_len]);
    let prefix = &prefix[..first_len + rest_len];

    if contains_bytes(prefix, b"\"type\":\"result\"") || contains_bytes(prefix, b"\"type\": \"result\"") {
        state.work_state = TranscriptWorkState::Answered;
    } else if contains_bytes(prefix, b"\"type\":\"user\"")
        || contains_bytes(prefix, b"\"type\": \"user\"")
        || contains_bytes(prefix, b"\"type\":\"assistant\"")
        || contains_bytes(prefix, b"\"type\": \"assistant\"")
    {
        state.work_state = TranscriptWorkState::Open;
    }
}

fn inspect_helper_line(state: &mut HelperFileScanState, raw: &[u8]) {
    let trimmed = raw.strip_suffix(b"\r").unwrap_or(raw);
    if trimmed.is_empty() {
        return;
    }
    let want_time = state.started_at_ms.is_none() && contains_bytes(trimmed, b"\"timestamp\"");
    let want_record = contains_bytes(trimmed, b"\"assistant\"")
        || contains_bytes(trimmed, b"\"user\"")
        || contains_bytes(trimmed, b"\"result\"");
    if !want_time && !want_record {
        return;
    }
    let Ok(val) = serde_json::from_slice::<Value>(trimmed) else {
        return;
    };
    if state.started_at_ms.is_none()
        && let Some(ts) = record_time_ms(&val)
    {
        state.started_at_ms = Some(ts);
    }
    let Some(record_type) = val.get("type").and_then(Value::as_str) else {
        return;
    };
    match record_type {
        "user" => {
            state.work_state = TranscriptWorkState::Open;
        }
        "result" => {
            state.work_state = TranscriptWorkState::Answered;
        }
        "assistant" => {
            let stop_reason = val
                .pointer("/message/stop_reason")
                .or_else(|| val.get("stop_reason"))
                .and_then(Value::as_str);
            state.work_state = if matches!(stop_reason, Some("end_turn" | "stop_sequence")) {
                TranscriptWorkState::Answered
            } else {
                TranscriptWorkState::Open
            };
            if let Some(model) = val
                .pointer("/message/model")
                .and_then(Value::as_str)
                .and_then(sanitize_helper_model)
            {
                state.model = Some(model);
            }
            if let Some(tokens) = extract_usage_tokens(&val) {
                state.record_usage(request_id(&val), tokens);
            }
        }
        _ => {}
    }
}

fn extract_usage_tokens(val: &Value) -> Option<TokenTotals> {
    let usage = val.pointer("/message/usage")?.as_object()?;
    let count = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
    let totals = TokenTotals {
        input: count("input_tokens"),
        cache_write: count("cache_creation_input_tokens"),
        cache_read: count("cache_read_input_tokens"),
        output: count("output_tokens"),
    };
    (!totals.is_zero()).then_some(totals)
}

pub(super) fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}
