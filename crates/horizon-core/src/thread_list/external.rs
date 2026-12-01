use std::collections::HashSet;
use std::path::PathBuf;

use crate::agent_work::BlockedCause;
use crate::attention::Attention;
use crate::panel::PanelKind;
use crate::runtime_state::AgentSessionKey;

use super::{
    ThreadFact, ThreadGroupKind, ThreadMarks, ThreadRow, ThreadTarget, ThreadWorkspaceFolder, agent_short_label,
    clean_optional_fact, clean_title, compact_state_duration, workspace_initials,
};

pub const MAX_EXTERNAL_CLAUDE_SESSIONS: usize = 64;
pub const MAX_EXTERNAL_STATUS_CHARS: usize = 64;
pub const MAX_EXTERNAL_CWD_BYTES: usize = 4096;

/// Sanitized live Claude Code session running outside Horizon, read from
/// `<home>/.claude/sessions/<pid>.json` on a background worker thread.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ExternalClaudeSession {
    pub session_id: String,
    pub pid: u32,
    pub cwd: Option<PathBuf>,
    pub name: Option<String>,
    pub status: Option<String>,
    pub branch: Option<String>,
    pub started_at_millis: Option<i64>,
    pub updated_at_millis: Option<i64>,
    pub status_updated_at_millis: Option<i64>,
}

impl ExternalClaudeSession {
    #[must_use]
    pub fn attention_and_cause(&self) -> (Attention, Option<BlockedCause>) {
        external_claude_status_attention(self.status.as_deref())
    }

    #[must_use]
    pub fn since_millis(&self) -> i64 {
        self.status_updated_at_millis
            .or(self.updated_at_millis)
            .or(self.started_at_millis)
            .unwrap_or(0)
    }

    #[must_use]
    pub fn last_activity_millis(&self) -> i64 {
        self.updated_at_millis
            .unwrap_or(0)
            .max(self.status_updated_at_millis.unwrap_or(0))
            .max(self.started_at_millis.unwrap_or(0))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalThread {
    pub session_id: String,
    pub pid: u32,
    pub cwd: Option<PathBuf>,
    pub status: Option<String>,
    pub attention: Attention,
    pub since_millis: i64,
    pub state_duration: String,
    pub last_activity_millis: i64,
}

/// Maps a sanitized `<home>/.claude/sessions/<pid>.json` `status` token to an
/// [`Attention`] state and optional [`BlockedCause`].
#[must_use]
pub fn external_claude_status_attention(status: Option<&str>) -> (Attention, Option<BlockedCause>) {
    let Some(token) = status.map(str::trim).filter(|s| !s.is_empty()) else {
        return (Attention::Idle, None);
    };
    match token.to_ascii_lowercase().as_str() {
        "permission" | "permission_request" => (Attention::NeedsYou, Some(BlockedCause::Permission)),
        "question" | "elicitation" => (Attention::NeedsYou, Some(BlockedCause::Question)),
        "waiting" | "needs_you" | "needs-you" | "input_required" | "input-required" | "blocked" | "prompt" => {
            (Attention::NeedsYou, None)
        }
        "done" | "ready" | "ready_for_review" | "ready-for-review" | "completed" | "complete" => {
            (Attention::Done, None)
        }
        "working" | "running" | "busy" | "active" | "thinking" | "responding" | "streaming" | "tool" | "tool_use"
        | "shell" | "executing" | "compacting" => (Attention::Working, None),
        _ => (Attention::Idle, None),
    }
}

pub(super) fn collect_external_rows(
    external_sessions: &[ExternalClaudeSession],
    workspace_folders: &[ThreadWorkspaceFolder],
    open_sessions: &mut HashSet<AgentSessionKey>,
    marks: &ThreadMarks,
    now_millis: i64,
) -> Vec<ThreadRow> {
    let Some(kind_label) = agent_short_label(PanelKind::Claude) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for ext in external_sessions {
        if ext.session_id.is_empty() {
            continue;
        }
        let key = AgentSessionKey::new(PanelKind::Claude, &ext.session_id);
        if !open_sessions.insert(key) {
            continue;
        }
        let matched = ext.cwd.as_deref().and_then(|cwd| {
            workspace_folders
                .iter()
                .find(|c| c.matches_folder(cwd))
                .map(|c| c.workspace.clone())
        });
        let folder_name = ext
            .cwd
            .as_deref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty());
        let tile_initials = matched
            .as_ref()
            .map(|ws| ws.initials.clone())
            .or_else(|| folder_name.map(workspace_initials).filter(|s| !s.is_empty()))
            .unwrap_or_else(|| kind_label.to_owned());
        let raw_title = ext
            .name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or(folder_name)
            .unwrap_or(PanelKind::Claude.display_name());
        let (attention, cause) = ext.attention_and_cause();
        let base_group = ThreadGroupKind::from_attention(attention);
        let mark = marks.mark_for_session(PanelKind::Claude, &ext.session_id);
        let fact = resolve_external_fact(cause, ext.branch.as_deref(), base_group);
        let since_millis = ext.since_millis();
        let last_activity_millis = ext.last_activity_millis().max(since_millis);
        rows.push(ThreadRow {
            title: clean_title(raw_title, PanelKind::Claude),
            kind: PanelKind::Claude,
            kind_label,
            fact,
            workspace: matched,
            tile_initials,
            base_group,
            mark,
            target: ThreadTarget::ExternalSession(ExternalThread {
                session_id: ext.session_id.clone(),
                pid: ext.pid,
                cwd: ext.cwd.clone(),
                status: ext.status.clone(),
                attention,
                since_millis,
                state_duration: compact_state_duration(now_millis, since_millis),
                last_activity_millis,
            }),
        });
    }
    rows
}

fn resolve_external_fact(
    cause: Option<BlockedCause>,
    branch: Option<&str>,
    group: ThreadGroupKind,
) -> Option<ThreadFact> {
    match group {
        ThreadGroupKind::NeedsYou => {
            let prefix = cause.map_or("Waiting", BlockedCause::word);
            Some(ThreadFact::ExternalNeedsYou(format!("{prefix} \u{00B7} outside")))
        }
        ThreadGroupKind::ReadyForReview | ThreadGroupKind::Working | ThreadGroupKind::Idle => {
            let text = match clean_optional_fact(branch) {
                Some(b) => format!("Outside \u{00B7} {b}"),
                None => "Outside".to_owned(),
            };
            Some(ThreadFact::External(text))
        }
        ThreadGroupKind::Pinned | ThreadGroupKind::NotOpen | ThreadGroupKind::Resolved => None,
    }
}
