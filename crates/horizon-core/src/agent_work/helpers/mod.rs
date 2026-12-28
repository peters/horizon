//! Subagents ("helpers") started by an agent session: names, live state, and token totals.
//!
//! Claude Code keeps helper transcripts and metadata under `<project>/<session>/subagents/`
//! (including nested folders such as `workflows/<run>/`). Codex records helper edges and
//! thread rows in its read-only SQLite state database (`thread_spawn_edges` and `threads`).
//! Other agent kinds (such as Antigravity) report `None` ("not known"), never zero.

mod claude;
mod codex;
mod codex_base;
mod scan;

#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::path::Path;
use std::time::Instant;

use horizon_sync_protocol::is_valid_agent_model_id;

use crate::PanelKind;
use crate::util::truncate_chars;

use super::tokens::TokenTotals;

use self::claude::ClaudeHelpersCache;
use self::codex::CodexHelpersCache;

/// Maximum characters kept in a sanitized helper name or kind.
pub const MAX_HELPER_NAME_CHARS: usize = 80;

/// Maximum rows returned in [`SessionHelpers::rows`].
pub const MAX_HELPER_ROWS: usize = 64;

/// Maximum ended helper rows included in [`SessionHelpers::rows`].
pub const MAX_ENDED_HELPER_ROWS: usize = 20;

/// Running state of one helper of an agent session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HelperState {
    Running,
    Ended,
    Unknown,
}

/// One subagent started by an agent session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionHelper {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub model: Option<String>,
    pub state: HelperState,
    pub started_at_ms: Option<u64>,
    pub last_activity_ms: u64,
    pub tokens: Option<TokenTotals>,
}

/// Bounded summary of all helpers observed for one agent session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionHelpers {
    /// All running and unknown helpers, followed by up to 20 newest ended helpers, capped at 64 rows.
    pub rows: Vec<SessionHelper>,
    /// Total count of ended helpers, including those omitted from `rows`.
    pub ended_count: u32,
    /// Saturating sum of tokens across all ended helpers, including those omitted from `rows`.
    pub ended_tokens: TokenTotals,
    /// `false` while any helper transcript still has unread bytes past the per-pass scan budget
    /// or when folder or database limits truncated discovery.
    pub complete: bool,
}

impl SessionHelpers {
    /// Whether no helpers have been observed for this session.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.ended_count == 0
    }

    /// Count of helpers currently marked [`HelperState::Running`].
    #[must_use]
    pub fn running_count(&self) -> usize {
        self.rows.iter().filter(|row| row.state == HelperState::Running).count()
    }

    /// Count of helpers currently marked [`HelperState::Unknown`].
    #[must_use]
    pub fn unknown_count(&self) -> usize {
        self.rows.iter().filter(|row| row.state == HelperState::Unknown).count()
    }

    /// Saturating sum of tokens across all running, unknown, and ended helpers
    /// without double-counting ended helpers that also appear in `rows`.
    #[must_use]
    pub fn total_tokens(&self) -> TokenTotals {
        let mut total = self.ended_tokens;
        for row in &self.rows {
            if row.state != HelperState::Ended
                && let Some(tokens) = row.tokens
            {
                total.add_assign(tokens);
            }
        }
        total
    }
}

/// Worker-side incremental cache for session helper discovery and transcript scanning.
/// Keeps file offsets, token sums, and database stamps strictly in memory.
#[derive(Default)]
pub(super) struct HelpersCache {
    claude: ClaudeHelpersCache,
    codex: CodexHelpersCache,
}

/// Inputs for resolving helpers of one open panel session on the worker thread.
#[derive(Clone, Copy)]
pub(super) struct HelperLookup<'a> {
    pub(super) kind: PanelKind,
    pub(super) user_home: Option<&'a Path>,
    pub(super) session_id: Option<&'a str>,
    pub(super) transcript_path: Option<&'a Path>,
    pub(super) parent_lives: bool,
    pub(super) now_ms: u64,
    pub(super) now: Instant,
}

impl HelpersCache {
    /// Resolves helper facts for one open panel session off the UI thread.
    ///
    /// Returns `None` when helper state is not known (unsupported agent kinds such as
    /// Antigravity, unresolved session path, or a Codex store without `thread_spawn_edges`).
    pub(super) fn resolve(&mut self, lookup: HelperLookup<'_>) -> Option<SessionHelpers> {
        match lookup.kind {
            PanelKind::Claude => {
                let transcript = lookup.transcript_path?;
                Some(
                    self.claude
                        .resolve(transcript, lookup.parent_lives, lookup.now_ms, lookup.now),
                )
            }
            PanelKind::Codex => {
                let home = lookup.user_home?;
                let sid = lookup.session_id?;
                self.codex.resolve(home, sid, lookup.parent_lives, lookup.now_ms)
            }
            _ => None,
        }
    }

    /// Drops cached helper state for panels and sessions that are no longer open.
    pub(super) fn retain_active(
        &mut self,
        active_claude_transcripts: &HashSet<&Path>,
        active_codex_ids: &HashSet<&str>,
    ) {
        self.claude.retain(active_claude_transcripts);
        self.codex.retain(active_codex_ids);
    }
}

/// Sanitizes an untrusted helper label to one line with control and Unicode
/// direction characters removed, whitespace collapsed, and length capped at
/// [`MAX_HELPER_NAME_CHARS`].
#[must_use]
pub(super) fn sanitize_helper_name(raw: &str) -> String {
    let mut collapsed = String::with_capacity(raw.len().min(MAX_HELPER_NAME_CHARS * 2));
    let mut pending_space = false;
    for ch in raw.chars() {
        if is_direction_or_bom_char(ch) {
            continue;
        }
        if matches!(ch, '\n' | '\r' | '\t' | '\u{2028}' | '\u{2029}') || ch.is_whitespace() {
            if !collapsed.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if pending_space {
            collapsed.push(' ');
            pending_space = false;
        }
        collapsed.push(ch);
    }
    truncate_chars(&collapsed, MAX_HELPER_NAME_CHARS).into_owned()
}

/// Validates a model identifier from untrusted helper metadata or transcripts.
pub(super) fn sanitize_helper_model(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    is_valid_agent_model_id(trimmed).then(|| trimmed.to_owned())
}

/// Picks the first non-empty sanitized label from `candidates`, falling back to `fallback_id`.
pub(super) fn pick_helper_name(candidates: &[Option<&str>], fallback_id: &str) -> String {
    for candidate in candidates.iter().flatten() {
        let cleaned = sanitize_helper_name(candidate);
        if !cleaned.is_empty() {
            return cleaned;
        }
    }
    sanitize_helper_name(fallback_id)
}

const fn is_direction_or_bom_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}'
    )
}

/// Sorts and caps a full list of helpers according to the session helpers contract:
/// all `Running`, then all `Unknown`, then up to 20 newest `Ended`, capped at 64 rows,
/// while counting all ended helpers in `ended_count` and `ended_tokens`.
pub(super) fn build_session_helpers(helpers: Vec<SessionHelper>, complete: bool) -> SessionHelpers {
    let mut running = Vec::new();
    let mut unknown = Vec::new();
    let mut ended = Vec::new();
    for helper in helpers {
        match helper.state {
            HelperState::Running => running.push(helper),
            HelperState::Unknown => unknown.push(helper),
            HelperState::Ended => ended.push(helper),
        }
    }

    let ended_count = u32::try_from(ended.len()).unwrap_or(u32::MAX);
    let mut ended_tokens = TokenTotals::ZERO;
    for helper in &ended {
        if let Some(tokens) = helper.tokens {
            ended_tokens.add_assign(tokens);
        }
    }

    let newest_first = |a: &SessionHelper, b: &SessionHelper| {
        b.last_activity_ms
            .cmp(&a.last_activity_ms)
            .then_with(|| a.id.cmp(&b.id))
    };
    running.sort_unstable_by(newest_first);
    unknown.sort_unstable_by(newest_first);
    ended.sort_unstable_by(newest_first);
    ended.truncate(MAX_ENDED_HELPER_ROWS);

    let mut rows = Vec::with_capacity((running.len() + unknown.len() + ended.len()).min(MAX_HELPER_ROWS));
    rows.extend(running);
    rows.extend(unknown);
    rows.extend(ended);
    rows.truncate(MAX_HELPER_ROWS);

    SessionHelpers {
        rows,
        ended_count,
        ended_tokens,
        complete,
    }
}
