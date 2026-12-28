//! Incremental rollout reader that finds the parent token base of a Codex helper.
//!
//! When Codex copies a parent conversation into a helper, `threads.tokens_used` starts with the
//! running total of the parent. The copied records appear in one burst within
//! [`CODEX_COPY_WINDOW_MS`] of the first `session_meta` line. The first `token_count` event of an own
//! request carries `base = total_token_usage.total_tokens - last_token_usage.total_tokens`
//! (saturating), which works both with and without copied records.
//!
//! Codex also writes a `token_count` event that only repeats the newest total, for example before the
//! first own request ends. Such an event still has the last request of the parent, so it is not own.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use serde_json::Value;

use super::super::context_use::record_time_ms;
use super::super::prompt_detail::OVERSIZED_LINE_PREFIX_BYTES;
use super::super::repository::{MAX_JSONL_LINE_BYTES, MAX_JSONL_SCAN_BYTES};
use super::super::session_tokens::{
    CODEX_COPY_WINDOW_MS, codex_usage_total_tokens, prefix_is_session_meta, prefix_time_ms,
};
use super::scan::{FileIdentity, FileStamp, contains_bytes, is_same_user, open_regular_owned};

#[cfg(test)]
#[derive(Default)]
pub(super) struct BaseScanCounters {
    pub(super) opens: AtomicUsize,
    pub(super) bytes_read: AtomicU64,
}

/// Outcome of resolving a Codex helper's inherited parent token base in one pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BaseLookupOutcome {
    /// Inherited parent base is known (cached or discovered on this pass).
    Known(u64),
    /// Reached EOF or the path is unavailable; base is not known yet without marking incomplete.
    UnknownAtEof,
    /// Stopped before EOF because the per-pass byte budget ran out.
    WaitingForBudget,
}

/// Per-helper in-memory base cache entry. Once `Known`, the rollout file is never opened again.
#[derive(Clone, Debug)]
pub(super) enum CodexBaseState {
    Known(u64),
    Scanning(CodexBaseScan),
}

impl Default for CodexBaseState {
    fn default() -> Self {
        Self::Scanning(CodexBaseScan::default())
    }
}

/// Incremental scan state while searching a helper rollout file for its first own `token_count`.
#[derive(Clone, Debug, Default)]
pub(super) struct CodexBaseScan {
    file_id: Option<FileIdentity>,
    /// Stamp at which the last pass reached EOF without finding a base, or `None` if it stopped at
    /// the budget or never reached EOF.
    eof_stamp: Option<FileStamp>,
    offset: u64,
    skipping_oversized_line: bool,
    copied_until_ms: Option<u64>,
    /// The newest running total in the file, also from copied records and repeats.
    newest_total: Option<u64>,
    /// The helper wrote an own answer or tool call, so a request of its own can have ended.
    has_own_output: bool,
}

impl CodexBaseScan {
    fn is_copy(&self, val: &Value) -> bool {
        record_time_ms(val)
            .zip(self.copied_until_ms)
            .is_some_and(|(at_ms, until_ms)| at_ms < until_ms)
    }

    fn apply_response_item(&mut self, val: &Value) {
        if !self.has_own_output && is_model_output(val) && !self.is_copy(val) {
            self.has_own_output = true;
        }
    }

    /// Returns the inherited base when this event is the end of the first own request.
    fn apply_event_msg(&mut self, val: &Value) -> Option<u64> {
        if val.pointer("/payload/type").and_then(Value::as_str) != Some("token_count") {
            return None;
        }
        let total = codex_usage_total_tokens(val, "/payload/info/total_token_usage").filter(|&total| total > 0)?;
        let previous = self.newest_total.replace(total);
        if self.is_copy(val) {
            return None;
        }
        let is_own = previous.map_or(self.has_own_output, |previous| previous != total);
        if !is_own {
            return None;
        }
        let last = codex_usage_total_tokens(val, "/payload/info/last_token_usage")?;
        Some(total.saturating_sub(last))
    }

    fn apply_session_start(&mut self, start_ms: Option<u64>) {
        self.copied_until_ms
            .get_or_insert_with(|| start_ms.map_or(0, |start| start.saturating_add(CODEX_COPY_WINDOW_MS)));
    }
}

impl CodexBaseState {
    /// Resolves or advances the scan for a helper's inherited token base within `remaining_budget`.
    pub(super) fn resolve(
        &mut self,
        codex_dir: &Path,
        raw_rollout_path: &str,
        expected_uid: u32,
        remaining_budget: &mut u64,
        #[cfg(test)] counters: Option<&BaseScanCounters>,
    ) -> BaseLookupOutcome {
        self.resolve_with_line_budget(
            codex_dir,
            raw_rollout_path,
            expected_uid,
            remaining_budget,
            MAX_JSONL_LINE_BYTES,
            #[cfg(test)]
            counters,
        )
    }

    fn resolve_with_line_budget(
        &mut self,
        codex_dir: &Path,
        raw_rollout_path: &str,
        expected_uid: u32,
        remaining_budget: &mut u64,
        line_budget: usize,
        #[cfg(test)] counters: Option<&BaseScanCounters>,
    ) -> BaseLookupOutcome {
        let scan = match self {
            Self::Known(base) => return BaseLookupOutcome::Known(*base),
            Self::Scanning(scan) => scan,
        };

        let Some(path) = valid_rollout_path(codex_dir, raw_rollout_path, expected_uid) else {
            return BaseLookupOutcome::UnknownAtEof;
        };
        let Ok(pre) = fs::symlink_metadata(&path) else {
            return BaseLookupOutcome::UnknownAtEof;
        };
        if !pre.file_type().is_file() || !is_same_user(&pre, expected_uid) {
            return BaseLookupOutcome::UnknownAtEof;
        }
        let pre_stamp = FileStamp::of(&pre);
        if scan.file_id == Some(pre_stamp.file_id) && scan.eof_stamp == Some(pre_stamp) {
            return BaseLookupOutcome::UnknownAtEof;
        }
        if *remaining_budget <= u64::try_from(line_budget).unwrap_or(u64::MAX) {
            return BaseLookupOutcome::WaitingForBudget;
        }

        #[cfg(test)]
        let opened = open_regular_owned(&path, expected_uid, counters.map(|c| &c.opens));
        #[cfg(not(test))]
        let opened = open_regular_owned(&path, expected_uid);
        let Some((mut file, opened_meta)) = opened else {
            return BaseLookupOutcome::UnknownAtEof;
        };

        let opened_stamp = FileStamp::of(&opened_meta);
        if scan.file_id != Some(opened_stamp.file_id) || opened_stamp.len < scan.offset {
            *scan = CodexBaseScan {
                file_id: Some(opened_stamp.file_id),
                ..CodexBaseScan::default()
            };
        }
        if scan.offset > 0 && file.seek(SeekFrom::Start(scan.offset)).is_err() {
            return BaseLookupOutcome::UnknownAtEof;
        }

        let budget = (*remaining_budget).min(MAX_JSONL_SCAN_BYTES);
        #[cfg(test)]
        let (bytes_read, outcome) =
            scan_base_lines(&mut file, scan, budget, line_budget, counters.map(|c| &c.bytes_read));
        #[cfg(not(test))]
        let (bytes_read, outcome) = scan_base_lines(&mut file, scan, budget, line_budget);

        *remaining_budget = remaining_budget.saturating_sub(bytes_read);
        match outcome {
            LineScanResult::FoundBase(base) => {
                *self = Self::Known(base);
                BaseLookupOutcome::Known(base)
            }
            LineScanResult::ReachedEof => {
                scan.eof_stamp = Some(opened_stamp);
                BaseLookupOutcome::UnknownAtEof
            }
            LineScanResult::BudgetExhausted => {
                scan.eof_stamp = None;
                BaseLookupOutcome::WaitingForBudget
            }
        }
    }
}

enum LineScanResult {
    FoundBase(u64),
    ReachedEof,
    BudgetExhausted,
}

fn scan_base_lines(
    file: &mut File,
    scan: &mut CodexBaseScan,
    scan_budget: u64,
    line_budget: usize,
    #[cfg(test)] bytes_read_counter: Option<&AtomicU64>,
) -> (u64, LineScanResult) {
    let line_cap = line_budget.min(usize::try_from(scan_budget.saturating_sub(1)).unwrap_or(line_budget));
    let start_offset = scan.offset;
    let mut bounded = file.take(scan_budget);
    let mut chunk = [0u8; 8192];
    let mut line_buf: Vec<u8> = Vec::new();
    let mut oversized = scan.skipping_oversized_line;
    let mut cursor = start_offset;
    let mut total_read = 0u64;

    let result = loop {
        match bounded.read(&mut chunk) {
            Ok(0) => {
                break if bounded.limit() > 0 {
                    LineScanResult::ReachedEof
                } else {
                    LineScanResult::BudgetExhausted
                };
            }
            Ok(n) => {
                let n_u64 = u64::try_from(n).unwrap_or(0);
                total_read = total_read.saturating_add(n_u64);
                #[cfg(test)]
                if let Some(counter) = bytes_read_counter {
                    counter.fetch_add(n_u64, Ordering::Relaxed);
                }
                for piece in chunk[..n].split_inclusive(|&b| b == b'\n') {
                    cursor = cursor.saturating_add(u64::try_from(piece.len()).unwrap_or(0));
                    if let Some(body) = piece.strip_suffix(b"\n") {
                        let found = if oversized {
                            None
                        } else if line_buf.is_empty() {
                            if body.len() <= line_cap {
                                inspect_base_line(scan, body)
                            } else {
                                inspect_oversized_base_line(scan, &[], body);
                                None
                            }
                        } else if line_buf.len() + body.len() <= line_cap {
                            line_buf.extend_from_slice(body);
                            inspect_base_line(scan, &line_buf)
                        } else {
                            inspect_oversized_base_line(scan, &line_buf, body);
                            None
                        };
                        line_buf.clear();
                        oversized = false;
                        scan.skipping_oversized_line = false;
                        scan.offset = cursor;
                        if let Some(base) = found {
                            return (total_read, LineScanResult::FoundBase(base));
                        }
                    } else if !oversized {
                        if line_buf.len() + piece.len() <= line_cap {
                            line_buf.extend_from_slice(piece);
                        } else {
                            inspect_oversized_base_line(scan, &line_buf, piece);
                            line_buf.clear();
                            oversized = true;
                        }
                    }
                }
            }
            Err(_) => break LineScanResult::ReachedEof,
        }
    };

    if oversized {
        scan.offset = cursor;
        scan.skipping_oversized_line = true;
    }

    (total_read, result)
}

fn inspect_oversized_base_line(scan: &mut CodexBaseScan, head: &[u8], tail: &[u8]) {
    if scan.copied_until_ms.is_some() {
        return;
    }
    let mut prefix = [0u8; OVERSIZED_LINE_PREFIX_BYTES];
    let first_len = head.len().min(OVERSIZED_LINE_PREFIX_BYTES);
    prefix[..first_len].copy_from_slice(&head[..first_len]);
    let rest_len = (OVERSIZED_LINE_PREFIX_BYTES - first_len).min(tail.len());
    prefix[first_len..first_len + rest_len].copy_from_slice(&tail[..rest_len]);
    let prefix = &prefix[..first_len + rest_len];
    if prefix_is_session_meta(prefix) {
        scan.apply_session_start(prefix_time_ms(prefix));
    }
}

fn inspect_base_line(scan: &mut CodexBaseScan, raw: &[u8]) -> Option<u64> {
    let trimmed = raw.strip_suffix(b"\r").unwrap_or(raw);
    if trimmed.is_empty() {
        return None;
    }
    let want_meta = scan.copied_until_ms.is_none() && contains_bytes(trimmed, b"\"session_meta\"");
    let want_tokens = contains_bytes(trimmed, b"\"token_count\"");
    let want_output = !scan.has_own_output && contains_bytes(trimmed, b"\"response_item\"");
    if !want_meta && !want_tokens && !want_output {
        return None;
    }
    let val: Value = serde_json::from_slice(trimmed).ok()?;
    match val.get("type").and_then(Value::as_str)? {
        "session_meta" => {
            scan.apply_session_start(record_time_ms(&val));
            None
        }
        "response_item" => {
            scan.apply_response_item(&val);
            None
        }
        "event_msg" => scan.apply_event_msg(&val),
        _ => None,
    }
}

/// An answer, a reasoning record or a tool call. The text of a person and the result of a tool are input.
fn is_model_output(val: &Value) -> bool {
    match val.pointer("/payload/type").and_then(Value::as_str) {
        Some("message") => val.pointer("/payload/role").and_then(Value::as_str) == Some("assistant"),
        Some(kind) => !kind.ends_with("_output"),
        None => false,
    }
}

/// Validates that `raw_path` is an absolute path under `<codex_dir>/sessions` or
/// `<codex_dir>/archived_sessions` with no `..` component and no symlinked directories along the
/// relative suffix. Never logs the database path.
pub(super) fn valid_rollout_path(codex_dir: &Path, raw_path: &str, expected_uid: u32) -> Option<PathBuf> {
    if raw_path.is_empty() {
        return None;
    }
    let path = Path::new(raw_path);
    if !path.is_absolute()
        || path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
    {
        return None;
    }
    let roots = [codex_dir.join("sessions"), codex_dir.join("archived_sessions")];
    let (root, rel) = roots
        .iter()
        .find_map(|root| path.strip_prefix(root).ok().map(|rel| (root, rel)))?;
    let components: Vec<&OsStr> = rel
        .components()
        .map(|component| match component {
            Component::Normal(part) => Some(part),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    if components.is_empty() {
        return None;
    }

    let root_meta = fs::symlink_metadata(root).ok()?;
    if !root_meta.file_type().is_dir() || !is_same_user(&root_meta, expected_uid) {
        return None;
    }
    let mut current = root.clone();
    for part in &components[..components.len() - 1] {
        current.push(part);
        let meta = fs::symlink_metadata(&current).ok()?;
        if !meta.file_type().is_dir() || !is_same_user(&meta, expected_uid) {
            return None;
        }
    }
    current.push(components[components.len() - 1]);
    Some(current)
}
