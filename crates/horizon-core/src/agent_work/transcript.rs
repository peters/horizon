use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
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
}
