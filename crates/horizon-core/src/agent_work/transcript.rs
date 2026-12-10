use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::ops::ControlFlow;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::PanelKind;

const TAIL_BYTES: u64 = 256 * 1024;
/// Maximum bytes scanned backwards from the end of a Codex rollout file when
/// looking for the newest `turn_context` record.
pub const MAX_CODEX_REVIEWER_SCAN_BYTES: u64 = 32 * 1024 * 1024;
/// Maximum length of a single JSONL line inspected during the backwards Codex
/// `turn_context` scan.
pub const MAX_CODEX_REVIEWER_LINE_BYTES: usize = 64 * 1024;
/// Maximum bytes read from the start of a Codex rollout file when inspecting
/// its `session_meta` record for interactive TUI provenance.
pub const MAX_CODEX_SESSION_META_BYTES: u64 = 1024 * 1024;
const CODEX_INTERACTIVE_SESSION_SOURCE: &str = "cli";
const SESSION_META_BUF_BYTES: usize = 64 * 1024;
const REVERSE_CHUNK_BYTES: usize = 64 * 1024;
const OVERSIZED_PREFIX_BYTES: usize = 512;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnState {
    #[default]
    Unknown,
    Working,
    Finished,
    Interrupted,
    Blocked,
    Failed,
}

/// Bounded tail evidence without transcript text. A changed length or tail
/// invalidates a saved handoff; malformed/truncated input never proves work.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct TranscriptSnapshot {
    pub bytes: u64,
    pub tail_sha256: [u8; 32],
    pub state: TurnState,
}

impl TranscriptSnapshot {
    /// Read at most 256 KiB from a provider transcript.
    ///
    /// # Errors
    /// Returns an I/O error if the transcript is missing or changes during the read.
    pub fn read(path: &Path, kind: PanelKind) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let before = file.metadata()?;
        let start = before.len().saturating_sub(TAIL_BYTES);
        file.seek(SeekFrom::Start(start))?;
        let mut tail = Vec::new();
        (&mut file).take(TAIL_BYTES + 1).read_to_end(&mut tail)?;
        let after = file.metadata()?;
        if before.len() != after.len() || before.modified()? != after.modified()? || tail.len() as u64 > TAIL_BYTES {
            return Err(io::Error::other("transcript changed while being read"));
        }
        let complete_lines = if start == 0 {
            tail.as_slice()
        } else {
            tail.iter()
                .position(|byte| *byte == b'\n')
                .map_or(&[][..], |index| &tail[index + 1..])
        };
        Ok(Self {
            bytes: before.len(),
            tail_sha256: Sha256::digest(&tail).into(),
            state: classify(kind, complete_lines),
        })
    }
}

fn classify(kind: PanelKind, bytes: &[u8]) -> TurnState {
    if bytes.is_empty() || bytes.last() != Some(&b'\n') {
        return TurnState::Unknown;
    }
    let mut state = TurnState::Unknown;
    for line in bytes.split(|byte| *byte == b'\n').filter(|line| !line.is_empty()) {
        let Ok(value) = serde_json::from_slice::<Value>(line) else {
            return TurnState::Unknown;
        };
        let next = match kind {
            PanelKind::Claude => claude_state(&value),
            PanelKind::Codex => codex_state(&value),
            _ => return TurnState::Unknown,
        };
        if let Some(next) = next {
            state = next;
        }
    }
    state
}

fn claude_state(value: &Value) -> Option<TurnState> {
    if value.get("isSidechain").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    if value.get("isApiErrorMessage").and_then(Value::as_bool) == Some(true) {
        return Some(TurnState::Failed);
    }
    let message = value.get("message")?;
    match value.get("type").and_then(Value::as_str)? {
        "assistant" => Some(match message.get("stop_reason").and_then(Value::as_str) {
            Some("end_turn") => TurnState::Finished,
            Some("stop_sequence" | "refusal") => TurnState::Failed,
            Some("tool_use") => {
                if message.get("content").and_then(Value::as_array).is_some_and(|content| {
                    content
                        .iter()
                        .any(|block| block.get("name").and_then(Value::as_str) == Some("AskUserQuestion"))
                }) {
                    TurnState::Blocked
                } else {
                    TurnState::Working
                }
            }
            None if message
                .get("content")
                .and_then(Value::as_array)
                .is_some_and(|content| !content.is_empty()) =>
            {
                TurnState::Working
            }
            _ => TurnState::Unknown,
        }),
        "user" => {
            if value.get("isMeta").and_then(Value::as_bool) == Some(true) {
                return None;
            }
            let content = message.get("content")?;
            let text = content
                .as_str()
                .or_else(|| content.as_array()?.first()?.get("text")?.as_str());
            Some(match text {
                Some(text) if text.starts_with("[Request interrupted by user") => TurnState::Interrupted,
                Some(text) if text.starts_with("<task-notification>") => TurnState::Working,
                Some(text) if text.starts_with('<') || text.starts_with('/') => TurnState::Unknown,
                Some(text) if !text.trim().is_empty() => TurnState::Working,
                None if content.as_array().is_some_and(|blocks| {
                    blocks
                        .iter()
                        .any(|block| block.get("type").and_then(Value::as_str) == Some("tool_result"))
                }) =>
                {
                    TurnState::Working
                }
                _ => TurnState::Unknown,
            })
        }
        _ => None,
    }
}

fn codex_state(value: &Value) -> Option<TurnState> {
    if value.get("type").and_then(Value::as_str) != Some("event_msg") {
        return None;
    }
    let payload = value.get("payload")?;
    match payload.get("type").and_then(Value::as_str)? {
        "task_started" => Some(TurnState::Working),
        "task_complete" => Some(TurnState::Finished),
        "turn_aborted" => Some(TurnState::Interrupted),
        "error" => Some(TurnState::Failed),
        _ => None,
    }
}

/// Whether the newest `turn_context` record in a Codex rollout file delegates
/// approvals to an automatic reviewer instead of the person.
///
/// Any read failure, missing record, or `"user"` value returns `false` so the
/// caller conservatively blocks on the permission request.
#[must_use]
pub fn codex_permission_reviewed_by_agent(path: &Path) -> bool {
    codex_turn_approvals_reviewer(path).is_some_and(|reviewer| !reviewer.is_empty() && reviewer != "user")
}

/// Whether the first `session_meta` record of a Codex JSONL rollout file proves
/// an interactive TUI session matching `session_id`.
///
/// Reads at most [`MAX_CODEX_SESSION_META_BYTES`] from the start of an absolute
/// regular file owned by the current user, opened with `O_NOFOLLOW | O_NONBLOCK`
/// and checked with `fstat`. Any failure or non-interactive source returns
/// `false` so callers refuse the session change conservatively.
#[must_use]
pub fn codex_session_is_interactive(transcript_path: &Path, session_id: &str) -> bool {
    #[cfg(unix)]
    let expected_uid = crate::horizon_home::current_effective_uid();
    #[cfg(not(unix))]
    let expected_uid = 0;
    codex_session_is_interactive_with_limits(transcript_path, session_id, MAX_CODEX_SESSION_META_BYTES, expected_uid)
}

fn codex_session_is_interactive_with_limits(path: &Path, session_id: &str, max_bytes: u64, expected_uid: u32) -> bool {
    if session_id.is_empty() || !path.is_absolute() || max_bytes == 0 {
        return false;
    }
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.file_type().is_file() || !check_expected_owner(&meta, expected_uid) {
        return false;
    }
    let Some(file) = open_regular_transcript(path) else {
        return false;
    };
    let Ok(opened_meta) = file.metadata() else {
        return false;
    };
    if !opened_meta.is_file() || !check_expected_owner(&opened_meta, expected_uid) {
        return false;
    }

    let mut reader = BufReader::with_capacity(SESSION_META_BUF_BYTES, file.take(max_bytes));
    let mut line = Vec::new();
    loop {
        line.clear();
        let Ok(read) = reader.read_until(b'\n', &mut line) else {
            return false;
        };
        if read == 0 || line.last() != Some(&b'\n') {
            return false;
        }
        let trimmed = line.strip_suffix(b"\n").unwrap_or(&line);
        let trimmed = trimmed.strip_suffix(b"\r").unwrap_or(trimmed);
        if !trimmed.windows(b"session_meta".len()).any(|w| w == b"session_meta") {
            continue;
        }
        let Ok(val) = serde_json::from_slice::<Value>(trimmed) else {
            continue;
        };
        if val.get("type").and_then(Value::as_str) != Some("session_meta") {
            continue;
        }
        return val.pointer("/payload/id").and_then(Value::as_str) == Some(session_id)
            && val.pointer("/payload/source").and_then(Value::as_str) == Some(CODEX_INTERACTIVE_SESSION_SOURCE);
    }
}

fn check_expected_owner(meta: &fs::Metadata, expected_uid: u32) -> bool {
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

/// Reads the `payload.approvals_reviewer` string of the newest `turn_context`
/// record in a Codex JSONL rollout file, scanning backwards from the end of the
/// file within [`MAX_CODEX_REVIEWER_SCAN_BYTES`] and
/// [`MAX_CODEX_REVIEWER_LINE_BYTES`].
#[must_use]
pub fn codex_turn_approvals_reviewer(path: &Path) -> Option<String> {
    codex_turn_approvals_reviewer_with_budget(path, MAX_CODEX_REVIEWER_SCAN_BYTES, MAX_CODEX_REVIEWER_LINE_BYTES)
}

fn codex_turn_approvals_reviewer_with_budget(
    path: &Path,
    max_scan_bytes: u64,
    max_line_bytes: usize,
) -> Option<String> {
    if !path.is_absolute() || max_scan_bytes == 0 || max_line_bytes == 0 {
        return None;
    }
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    let mut file = open_regular_transcript(path)?;
    let opened_meta = file.metadata().ok()?;
    if !opened_meta.is_file() {
        return None;
    }
    let file_len = opened_meta.len();
    if file_len == 0 {
        return None;
    }

    let min_offset = file_len.saturating_sub(max_scan_bytes);
    let mut pos = file_len;
    let mut buf = vec![0u8; REVERSE_CHUNK_BYTES];
    let mut line_buf = ReverseLineBuffer::new(max_line_bytes);

    while pos > min_offset {
        let to_read = usize::try_from((pos - min_offset).min(REVERSE_CHUNK_BYTES as u64)).ok()?;
        pos -= to_read as u64;
        file.seek(SeekFrom::Start(pos)).ok()?;
        file.read_exact(&mut buf[..to_read]).ok()?;

        let mut end = to_read;
        while let Some(nl) = buf[..end].iter().rposition(|&b| b == b'\n') {
            line_buf.prepend(&buf[nl + 1..end]);
            if let ControlFlow::Break(reviewer) = line_buf.finish_line() {
                return reviewer;
            }
            end = nl;
        }

        line_buf.prepend(&buf[..end]);
    }

    if pos == 0
        && let ControlFlow::Break(reviewer) = line_buf.finish_line()
    {
        return reviewer;
    }
    None
}

struct ReverseLineBuffer {
    rev_line: Vec<u8>,
    oversized_prefix: Vec<u8>,
    oversized: bool,
    max_line_bytes: usize,
}

impl ReverseLineBuffer {
    fn new(max_line_bytes: usize) -> Self {
        Self {
            rev_line: Vec::new(),
            oversized_prefix: Vec::new(),
            oversized: false,
            max_line_bytes,
        }
    }

    fn prepend(&mut self, segment: &[u8]) {
        if self.oversized {
            prepend_prefix(&mut self.oversized_prefix, segment);
            return;
        }
        if self.rev_line.len().saturating_add(segment.len()) <= self.max_line_bytes {
            self.rev_line.extend(segment.iter().rev().copied());
            return;
        }
        self.oversized_prefix.clear();
        if segment.len() >= OVERSIZED_PREFIX_BYTES {
            self.oversized_prefix
                .extend_from_slice(&segment[..OVERSIZED_PREFIX_BYTES]);
        } else {
            self.oversized_prefix.extend_from_slice(segment);
            let remaining = OVERSIZED_PREFIX_BYTES - segment.len();
            let from_rev = self.rev_line.len().min(remaining);
            let start = self.rev_line.len() - from_rev;
            self.oversized_prefix
                .extend(self.rev_line[start..].iter().rev().copied());
        }
        self.rev_line.clear();
        self.oversized = true;
    }

    fn finish_line(&mut self) -> ControlFlow<Option<String>> {
        let outcome = if self.oversized {
            if prefix_indicates_turn_context(&self.oversized_prefix) {
                ControlFlow::Break(None)
            } else {
                ControlFlow::Continue(())
            }
        } else if self.rev_line.is_empty() {
            ControlFlow::Continue(())
        } else {
            self.rev_line.reverse();
            inspect_codex_turn_context_line(&self.rev_line)
        };
        self.rev_line.clear();
        self.oversized_prefix.clear();
        self.oversized = false;
        outcome
    }
}

fn prepend_prefix(prefix: &mut Vec<u8>, segment: &[u8]) {
    if segment.len() >= OVERSIZED_PREFIX_BYTES {
        prefix.clear();
        prefix.extend_from_slice(&segment[..OVERSIZED_PREFIX_BYTES]);
    } else if !segment.is_empty() {
        let keep = (OVERSIZED_PREFIX_BYTES - segment.len()).min(prefix.len());
        prefix.truncate(keep);
        prefix.splice(0..0, segment.iter().copied());
    }
}

fn prefix_indicates_turn_context(prefix: &[u8]) -> bool {
    const KEY: &[u8] = b"\"type\"";
    const VALUE: &[u8] = b"\"turn_context\"";

    let mut rest = prefix;
    while let Some(pos) = rest.windows(KEY.len()).position(|w| w == KEY) {
        rest = &rest[pos + KEY.len()..];
        let after_key = skip_ascii_spaces(rest);
        let Some(after_colon) = after_key.strip_prefix(b":") else {
            continue;
        };
        let after_ws = skip_ascii_spaces(after_colon);
        if after_ws.starts_with(VALUE) {
            return true;
        }
    }
    false
}

fn skip_ascii_spaces(mut bytes: &[u8]) -> &[u8] {
    while let Some((&first, tail)) = bytes.split_first() {
        if first == b' ' || first == b'\t' {
            bytes = tail;
        } else {
            break;
        }
    }
    bytes
}

fn open_regular_transcript(path: &Path) -> Option<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    options.open(path).ok()
}

fn inspect_codex_turn_context_line(raw: &[u8]) -> ControlFlow<Option<String>> {
    let trimmed = raw.strip_suffix(b"\r").unwrap_or(raw);
    if !trimmed.windows(b"turn_context".len()).any(|w| w == b"turn_context") {
        return ControlFlow::Continue(());
    }
    let Ok(val) = serde_json::from_slice::<Value>(trimmed) else {
        return ControlFlow::Continue(());
    };
    if val.get("type").and_then(Value::as_str) != Some("turn_context") {
        return ControlFlow::Continue(());
    }
    let reviewer = val
        .pointer("/payload/approvals_reviewer")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    ControlFlow::Break(reviewer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completed_interrupted_blocked_and_unanswered_turns_are_distinct() {
        for (line, expected) in [
            (
                r#"{"type":"assistant","message":{"stop_reason":"end_turn"}}"#,
                TurnState::Finished,
            ),
            (
                r#"{"type":"user","message":{"content":"[Request interrupted by user]"}}"#,
                TurnState::Interrupted,
            ),
            (
                r#"{"type":"assistant","message":{"stop_reason":"stop_sequence"}}"#,
                TurnState::Failed,
            ),
            (
                r#"{"type":"user","message":{"content":"please work"}}"#,
                TurnState::Working,
            ),
            (
                r#"{"type":"assistant","message":{"stop_reason":"tool_use","content":[{"name":"AskUserQuestion"}]}}"#,
                TurnState::Blocked,
            ),
        ] {
            assert_eq!(classify(PanelKind::Claude, format!("{line}\n").as_bytes()), expected);
        }
    }

    #[test]
    fn unanswered_background_notifications_preserve_work_evidence() {
        let tail =
            b"{\"type\":\"user\",\"message\":{\"content\":\"<task-notification>completed</task-notification>\"}}\n";
        assert_eq!(classify(PanelKind::Claude, tail), TurnState::Working);
    }

    #[test]
    fn unfinished_lines_and_corruption_never_prove_work() {
        for tail in [b"{\"type\":\"user\"}".as_slice(), b"not-json\n", b"", b"{}\n"] {
            assert_eq!(classify(PanelKind::Claude, tail), TurnState::Unknown);
        }
    }

    #[test]
    fn task_completion_and_abort_override_started_event() {
        let start = "{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_started\"}}\n";
        for (event, expected) in [
            ("task_complete", TurnState::Finished),
            ("turn_aborted", TurnState::Interrupted),
        ] {
            let tail = format!("{start}{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"{event}\"}}}}\n");
            assert_eq!(classify(PanelKind::Codex, tail.as_bytes()), expected);
        }
    }

    #[test]
    fn snapshot_tracks_tail_advancement_without_retaining_content() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("transcript.jsonl");
        std::fs::write(
            &path,
            "{\"type\":\"user\",\"message\":{\"content\":\"private prompt\"}}\n",
        )
        .expect("write");
        let snapshot = TranscriptSnapshot::read(&path, PanelKind::Claude).expect("snapshot");
        assert_eq!(snapshot.state, TurnState::Working);
        assert!(
            !serde_json::to_string(&snapshot)
                .expect("json")
                .contains("private prompt")
        );
        std::fs::write(&path, "{}\n").expect("replace");
        assert_ne!(
            snapshot,
            TranscriptSnapshot::read(&path, PanelKind::Claude).expect("snapshot")
        );
    }

    #[test]
    fn codex_reviewer_reads_newest_turn_context_and_respects_order() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("rollout.jsonl");

        std::fs::write(
            &path,
            concat!(
                "{\"type\":\"turn_context\",\"payload\":{\"approvals_reviewer\":\"user\"}}\n",
                "{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_started\"}}\n",
                "{\"type\":\"turn_context\",\"payload\":{\"approvals_reviewer\":\"auto_review\"}}\n",
                "{\"type\":\"event_msg\",\"payload\":{\"type\":\"thread_settings_applied\",\"approvals_reviewer\":\"user\"}}\n",
            ),
        )
        .expect("write");
        assert_eq!(codex_turn_approvals_reviewer(&path).as_deref(), Some("auto_review"));
        assert!(codex_permission_reviewed_by_agent(&path));

        std::fs::write(
            &path,
            concat!(
                "{\"type\":\"turn_context\",\"payload\":{\"approvals_reviewer\":\"auto_review\"}}\n",
                "{\"type\":\"turn_context\",\"payload\":{\"approvals_reviewer\":\"user\"}}\n",
            ),
        )
        .expect("write");
        assert_eq!(codex_turn_approvals_reviewer(&path).as_deref(), Some("user"));
        assert!(!codex_permission_reviewed_by_agent(&path));

        std::fs::write(
            &path,
            "{\"type\":\"turn_context\",\"payload\":{\"approvals_reviewer\":\"guardian_subagent\"}}\n",
        )
        .expect("write");
        assert_eq!(
            codex_turn_approvals_reviewer(&path).as_deref(),
            Some("guardian_subagent")
        );
        assert!(codex_permission_reviewed_by_agent(&path));
    }

    #[test]
    fn codex_reviewer_ignores_quoted_turn_context_inside_other_records() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("rollout.jsonl");
        let quoted = serde_json::json!({
            "type": "item_completed",
            "payload": {
                "output": "{\"type\":\"turn_context\",\"payload\":{\"approvals_reviewer\":\"auto_review\"}}"
            }
        });
        std::fs::write(&path, format!("{quoted}\n")).expect("write");
        assert_eq!(codex_turn_approvals_reviewer(&path), None);
        assert!(!codex_permission_reviewed_by_agent(&path));
    }

    #[test]
    fn codex_reviewer_falls_back_conservatively_on_missing_malformed_bounded_or_oversized_input() {
        let dir = tempfile::tempdir().expect("tempdir");

        // Missing file and directory path.
        assert!(!codex_permission_reviewed_by_agent(&dir.path().join("missing.jsonl")));
        assert!(!codex_permission_reviewed_by_agent(dir.path()));

        // Symlink to a valid file is refused.
        let target = dir.path().join("real.jsonl");
        std::fs::write(
            &target,
            "{\"type\":\"turn_context\",\"payload\":{\"approvals_reviewer\":\"auto_review\"}}\n",
        )
        .expect("write");
        #[cfg(unix)]
        {
            let link = dir.path().join("link.jsonl");
            std::os::unix::fs::symlink(&target, &link).expect("symlink");
            assert!(!codex_permission_reviewed_by_agent(&link));
        }

        // File without turn_context or with malformed JSON.
        let path = dir.path().join("rollout.jsonl");
        std::fs::write(&path, "{\"type\":\"event_msg\",\"payload\":{}}\nnot-json\n").expect("write");
        assert!(!codex_permission_reviewed_by_agent(&path));

        // Record beyond the scan byte bound.
        let padding = format!(
            "{{\"type\":\"event_msg\",\"payload\":{{\"pad\":\"{}\"}}}}\n",
            "x".repeat(200)
        );
        let mut content =
            String::from("{\"type\":\"turn_context\",\"payload\":{\"approvals_reviewer\":\"auto_review\"}}\n");
        for _ in 0..4 {
            content.push_str(&padding);
        }
        std::fs::write(&path, &content).expect("write");
        assert_eq!(codex_turn_approvals_reviewer_with_budget(&path, 512, 4096), None);
        assert_eq!(
            codex_turn_approvals_reviewer_with_budget(&path, 4096, 4096).as_deref(),
            Some("auto_review")
        );

        // Very long turn_context line exceeding line budget.
        let long_line = format!(
            "{{\"type\":\"turn_context\",\"payload\":{{\"approvals_reviewer\":\"auto_review\",\"pad\":\"{}\"}}}}\n",
            "y".repeat(1024)
        );
        std::fs::write(&path, &long_line).expect("write");
        assert_eq!(codex_turn_approvals_reviewer_with_budget(&path, 8192, 256), None);
        assert_eq!(
            codex_turn_approvals_reviewer_with_budget(&path, 8192, 2048).as_deref(),
            Some("auto_review")
        );

        // Newest turn_context without approvals_reviewer stops the scan rather
        // than falling back to an older auto_review record.
        std::fs::write(
            &path,
            concat!(
                "{\"type\":\"turn_context\",\"payload\":{\"approvals_reviewer\":\"auto_review\"}}\n",
                "{\"type\":\"turn_context\",\"payload\":{\"model\":\"gpt-5\"}}\n",
            ),
        )
        .expect("write");
        assert_eq!(codex_turn_approvals_reviewer(&path), None);
        assert!(!codex_permission_reviewed_by_agent(&path));
    }

    #[test]
    fn codex_reviewer_oversized_newest_turn_context_stops_before_older_auto_review() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("rollout.jsonl");

        // Small chunk-independent budget: oversized newest turn_context with
        // spaces after the colon and "user" hides an older normal "auto_review".
        let small_content = format!(
            concat!(
                "{{\"type\":\"turn_context\",\"payload\":{{\"approvals_reviewer\":\"auto_review\"}}}}\n",
                "{{\"timestamp\":\"2026-01-01T00:00:00Z\",\"ordinal\":2,\"type\": \"turn_context\",\"payload\":{{\"approvals_reviewer\":\"user\",\"pad\":\"{}\"}}}}\n",
            ),
            "z".repeat(1024),
        );
        std::fs::write(&path, &small_content).expect("write");
        assert_eq!(codex_turn_approvals_reviewer_with_budget(&path, 8192, 256), None);

        // Real multi-chunk case (> 64 KiB, spanning 3 chunks): oversized newest
        // turn_context with "user" must stop the scan and block rather than
        // returning the older "auto_review".
        let multi_chunk_content = format!(
            concat!(
                "{{\"type\":\"turn_context\",\"payload\":{{\"approvals_reviewer\":\"auto_review\"}}}}\n",
                "{{\"timestamp\":\"2026-01-01T00:00:00Z\",\"ordinal\":3,\"type\":\"turn_context\",\"payload\":{{\"approvals_reviewer\":\"user\",\"pad\":\"{}\"}}}}\n",
            ),
            "u".repeat(3 * REVERSE_CHUNK_BYTES + 137),
        );
        std::fs::write(&path, &multi_chunk_content).expect("write");
        assert_eq!(codex_turn_approvals_reviewer(&path), None);
        assert!(!codex_permission_reviewed_by_agent(&path));
    }

    #[test]
    fn codex_reviewer_skips_oversized_non_turn_context_lines_to_find_older_auto_review() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("rollout.jsonl");

        // Small chunk-independent budget: oversized item_completed quoting
        // turn_context later in the line is skipped.
        let small_content = format!(
            concat!(
                "{{\"type\":\"turn_context\",\"payload\":{{\"approvals_reviewer\":\"auto_review\"}}}}\n",
                "{{\"timestamp\":\"2026-01-01T00:00:00Z\",\"ordinal\":2,\"type\":\"item_completed\",\"payload\":{{\"output\":\"{} turn_context \\\"type\\\":\\\"turn_context\\\"\"}}}}\n",
            ),
            "a".repeat(1024),
        );
        std::fs::write(&path, &small_content).expect("write");
        assert_eq!(
            codex_turn_approvals_reviewer_with_budget(&path, 8192, 256).as_deref(),
            Some("auto_review")
        );

        // Real multi-chunk case (> 64 KiB, spanning 3 chunks): oversized
        // item_completed containing turn_context later in the line is skipped.
        let multi_chunk_content = format!(
            concat!(
                "{{\"type\":\"turn_context\",\"payload\":{{\"approvals_reviewer\":\"auto_review\"}}}}\n",
                "{{\"timestamp\":\"2026-01-01T00:00:00Z\",\"ordinal\":3,\"type\":\"item_completed\",\"payload\":{{\"output\":\"{} turn_context\"}}}}\n",
            ),
            "b".repeat(3 * REVERSE_CHUNK_BYTES + 137),
        );
        std::fs::write(&path, &multi_chunk_content).expect("write");
        assert_eq!(codex_turn_approvals_reviewer(&path).as_deref(), Some("auto_review"));
        assert!(codex_permission_reviewed_by_agent(&path));
    }

    #[test]
    fn codex_session_is_interactive_matches_only_cli_session_meta_for_same_id() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sid = "01a25e70-783b-7fd2-93cb-cfad188eec56";

        // Genuine interactive TUI rollout (with realistic ~116 KiB base_instructions).
        let cli_path = dir.path().join("rollout-cli.jsonl");
        let cli_line = format!(
            "{{\"timestamp\":\"2026-12-10T05:33:19.246Z\",\"type\":\"session_meta\",\"payload\":{{\"id\":\"{sid}\",\"source\":\"cli\",\"originator\":\"codex-tui\",\"base_instructions\":\"{}\"}}}}\n",
            "p".repeat(116 * 1024),
        );
        std::fs::write(&cli_path, &cli_line).expect("write cli");
        assert!(codex_session_is_interactive(&cli_path, sid));

        // CRLF line ending and preamble event before session_meta still match.
        let crlf_path = dir.path().join("rollout-crlf.jsonl");
        let crlf = format!(
            "{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"note\"}}}}\r\n{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{sid}\",\"source\":\"cli\"}}}}\r\n"
        );
        std::fs::write(&crlf_path, crlf).expect("write crlf");
        assert!(codex_session_is_interactive(&crlf_path, sid));

        // Large file (> 1 MiB) still succeeds when session_meta is at the start.
        let large_ok = dir.path().join("rollout-large-ok.jsonl");
        let mut large_body =
            format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{sid}\",\"source\":\"cli\"}}}}\n");
        large_body.push_str(&"x".repeat(1_200_000));
        large_body.push('\n');
        std::fs::write(&large_ok, large_body).expect("write large ok");
        assert!(codex_session_is_interactive(&large_ok, sid));

        // Non-interactive codex exec rollout is refused.
        let exec_path = dir.path().join("rollout-exec.jsonl");
        std::fs::write(
            &exec_path,
            format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{sid}\",\"source\":\"exec\",\"originator\":\"codex_exec\"}}}}\n"),
        )
        .expect("write exec");
        assert!(!codex_session_is_interactive(&exec_path, sid));

        // First session_meta decides: an exec record followed by a forged cli record is refused.
        let forged_second = dir.path().join("rollout-forged-second.jsonl");
        std::fs::write(
            &forged_second,
            format!(
                "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{sid}\",\"source\":\"exec\"}}}}\n{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{sid}\",\"source\":\"cli\"}}}}\n"
            ),
        )
        .expect("write forged second");
        assert!(!codex_session_is_interactive(&forged_second, sid));

        // Non-string source (subagent object) is refused.
        let subagent_path = dir.path().join("rollout-subagent.jsonl");
        std::fs::write(
            &subagent_path,
            format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{sid}\",\"source\":{{\"subagent\":{{\"thread_spawn\":{{}}}}}}}}}}\n"),
        )
        .expect("write subagent");
        assert!(!codex_session_is_interactive(&subagent_path, sid));

        // Quoted session_meta inside another record type does not match.
        let quoted_path = dir.path().join("rollout-quoted.jsonl");
        let quoted = serde_json::json!({
            "type": "item_completed",
            "payload": {
                "output": format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{sid}\",\"source\":\"cli\"}}}}")
            }
        });
        std::fs::write(&quoted_path, format!("{quoted}\n")).expect("write quoted");
        assert!(!codex_session_is_interactive(&quoted_path, sid));

        // Wrong session_id and empty session_id are refused.
        assert!(!codex_session_is_interactive(&cli_path, "different-session-id"));
        assert!(!codex_session_is_interactive(&cli_path, ""));
    }

    #[test]
    fn codex_session_is_interactive_refuses_missing_bad_oversized_truncated_symlink_and_wrong_owner_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sid = "01a25e70-783b-7fd2-93cb-cfad188eec56";
        let valid_line = format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{sid}\",\"source\":\"cli\"}}}}\n");

        // Missing file, directory (cwd stand-in of codex_input), and relative path.
        assert!(!codex_session_is_interactive(&dir.path().join("missing.jsonl"), sid));
        assert!(!codex_session_is_interactive(dir.path(), sid));
        assert!(!codex_session_is_interactive(Path::new("relative-rollout.jsonl"), sid));

        // Empty and truncated files (mid-JSON or missing trailing newline).
        let empty = dir.path().join("empty.jsonl");
        std::fs::write(&empty, "").expect("empty");
        assert!(!codex_session_is_interactive(&empty, sid));

        let truncated_json = dir.path().join("truncated-json.jsonl");
        std::fs::write(&truncated_json, "{\"type\":\"session_meta\",\"payload\":{\"id\":\"").expect("truncated json");
        assert!(!codex_session_is_interactive(&truncated_json, sid));

        let no_newline = dir.path().join("no-newline.jsonl");
        std::fs::write(&no_newline, valid_line.trim_end()).expect("no newline");
        assert!(!codex_session_is_interactive(&no_newline, sid));

        // No session_meta within 1 MiB (both padding before session_meta and single oversized line).
        let beyond_budget = dir.path().join("beyond-1mib.jsonl");
        let padding_line = format!(
            "{{\"type\":\"event_msg\",\"payload\":{{\"pad\":\"{}\"}}}}\n",
            "a".repeat(64 * 1024)
        );
        let mut beyond = String::new();
        for _ in 0..17 {
            beyond.push_str(&padding_line);
        }
        beyond.push_str(&valid_line);
        std::fs::write(&beyond_budget, beyond).expect("beyond 1 MiB");
        assert!(!codex_session_is_interactive(&beyond_budget, sid));

        let oversized_line = dir.path().join("oversized-line.jsonl");
        let huge = format!(
            "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{sid}\",\"source\":\"cli\",\"pad\":\"{}\"}}}}\n",
            "b".repeat(1024 * 1024 + 128),
        );
        std::fs::write(&oversized_line, huge).expect("oversized line");
        assert!(!codex_session_is_interactive(&oversized_line, sid));

        // Symlink, wrong-owner, and unreadable files.
        let real_target = dir.path().join("real.jsonl");
        std::fs::write(&real_target, &valid_line).expect("real");
        assert!(codex_session_is_interactive(&real_target, sid));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;

            let link = dir.path().join("link.jsonl");
            std::os::unix::fs::symlink(&real_target, &link).expect("symlink");
            assert!(!codex_session_is_interactive(&link, sid));

            let current_uid = crate::horizon_home::current_effective_uid();
            assert!(!codex_session_is_interactive_with_limits(
                &real_target,
                sid,
                MAX_CODEX_SESSION_META_BYTES,
                current_uid.wrapping_add(1),
            ));

            if current_uid != 0 {
                let unreadable = dir.path().join("unreadable.jsonl");
                std::fs::write(&unreadable, &valid_line).expect("unreadable");
                std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o000)).expect("chmod 000");
                let answer = codex_session_is_interactive(&unreadable, sid);
                std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o600)).expect("chmod 600");
                assert!(!answer);
            }
        }
    }
}
