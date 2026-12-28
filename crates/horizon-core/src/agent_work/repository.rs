use std::fmt::Write;
use std::fs;
use std::io::{Read, Result, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use git2::{Repository, RepositoryState, StatusOptions};
use horizon_conversation::SentPictures;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::compaction::{CompactionPace, CompactionTracker};
use super::context_use::{
    AgentContextUse, apply_codex_compaction, apply_context_record, line_may_hold_context,
    oversized_line_is_codex_compaction,
};
use super::model_in_use::{AgentModelInUse, line_may_name_model, model_record};
use crate::util::truncate_chars;

use super::brief::{AgentBrief, JsonlBriefState, apply_jsonl_brief_value, line_may_contain_brief, scan_head_goal};
use super::instructions::{InstructionUse, instruction_record, line_may_hold_instructions};
use super::prompt_detail::{
    OVERSIZED_LINE_PREFIX_BYTES, OversizedLineAction, PromptDetail, inspect_oversized_jsonl_prefix,
};
use super::sent_pictures::{SentPictureLog, line_may_hold_sent_message};
use super::session_pull_requests::{PrCreateTracker, SessionPullRequests, apply_jsonl_pull_requests};
use super::session_shows::{SessionShows, apply_jsonl_shows, line_may_contain_show};
use super::session_tokens::SessionTokenTracker;
use super::tokens::TokenTotals;

const MAX_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_BRANCH_CHARS: usize = 96;
pub const MAX_PULL_REQUEST_NUMBER: u64 = 999_999_999;

/// Unresolved branch and pull-request metadata from one structured source
/// (`TurnLedger` or an agent session store), keeping the branch on which a pull
/// request was recorded so branch switches do not show stale pull requests.
/// A transcript also gives the model and the context use of the agent's last request, how often it compacts
/// and how much of its instructions it read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RawSessionGitFacts {
    pub branch: Option<String>,
    pub pull_request: Option<(u64, Option<String>)>,
    pub pull_requests: SessionPullRequests,
    pub shows: SessionShows,
    pub model_in_use: Option<AgentModelInUse>,
    pub context_use: Option<AgentContextUse>,
    pub compaction_pace: Option<CompactionPace>,
    pub instructions: Option<InstructionUse>,
    pub tokens: Option<TokenTotals>,
    pub tokens_complete: bool,
}

impl RawSessionGitFacts {
    /// Fills any unset fields from `fallback` and merges pull requests and shows.
    pub(super) fn fill_missing_from(&mut self, fallback: Self, copy_tokens: bool) {
        if self.branch.is_none() {
            self.branch = fallback.branch;
        }
        if self.pull_request.is_none() {
            self.pull_request = fallback.pull_request;
        }
        self.pull_requests.merge_from(&fallback.pull_requests);
        self.shows.merge_from(&fallback.shows);
        if self.model_in_use.is_none() {
            self.model_in_use = fallback.model_in_use;
        }
        if self.context_use.is_none() {
            self.context_use = fallback.context_use;
        }
        if self.compaction_pace.is_none() {
            self.compaction_pace = fallback.compaction_pace;
        }
        if self.instructions.is_none() {
            self.instructions = fallback.instructions;
        }
        if copy_tokens {
            self.tokens = fallback.tokens;
            self.tokens_complete = fallback.tokens_complete;
        }
    }
}

/// Sanitized Git branch and pull-request label (`PR #<n>`) for an agent panel,
/// all linked or opened pull requests observed in the session,
/// and the model, the context use, the compaction pace, the instructions that the agent read,
/// and the cumulative session tokens, when its transcript gives them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PanelGitFacts {
    pub branch: Option<String>,
    pub pull_request: Option<String>,
    pub pull_requests: SessionPullRequests,
    pub shows: SessionShows,
    pub model_in_use: Option<AgentModelInUse>,
    pub context_use: Option<AgentContextUse>,
    pub compaction_pace: Option<CompactionPace>,
    pub instructions: Option<InstructionUse>,
    pub tokens: Option<TokenTotals>,
    pub tokens_complete: bool,
}

impl PanelGitFacts {
    /// Whether this record carries at least one populated fact.
    #[must_use]
    pub(super) fn has_any(&self) -> bool {
        self.branch.is_some()
            || self.pull_request.is_some()
            || !self.pull_requests.is_empty()
            || !self.shows.is_empty()
            || self.model_in_use.is_some()
            || self.context_use.is_some()
            || self.compaction_pace.is_some()
            || self.instructions.is_some()
            || self.tokens.is_some()
            || self.tokens_complete
    }
}

/// Cleans a Git branch name into a single-line display token without control
/// characters or whitespace, rejecting empty names and detached `HEAD`.
#[must_use]
pub fn clean_branch_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let stripped = trimmed.strip_prefix("refs/heads/").unwrap_or(trimmed).trim();
    if stripped.is_empty() || stripped == "HEAD" || stripped.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    Some(truncate_chars(stripped, MAX_BRANCH_CHARS).into_owned())
}

/// Formats a positive pull-request number as `PR #<number>`.
#[must_use]
pub fn format_pull_request(number: u64) -> Option<String> {
    (1..=MAX_PULL_REQUEST_NUMBER)
        .contains(&number)
        .then(|| format!("PR #{number}"))
}

/// Parses a pull-request number from a structured JSON field (integer, `"#142"`,
/// `"PR #142"`, or a pull/merge-request URL).
#[must_use]
pub fn parse_pull_request_number(value: &Value) -> Option<u64> {
    match value {
        Value::Number(num) => num.as_u64().filter(|v| (1..=MAX_PULL_REQUEST_NUMBER).contains(v)),
        Value::String(text) => parse_pull_request_str(text),
        Value::Null | Value::Bool(_) | Value::Array(_) | Value::Object(_) => None,
    }
}

/// Parses a pull-request number from a structured string or pull-request URL.
#[must_use]
pub fn parse_pull_request_str(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        let base = trimmed.split(['?', '#']).next()?.trim_end_matches('/');
        let base = base
            .strip_suffix(".patch")
            .or_else(|| base.strip_suffix(".diff"))
            .unwrap_or(base);
        let (prefix, digits) = base.rsplit_once('/')?;
        if !digits.is_empty()
            && digits.bytes().all(|b| b.is_ascii_digit())
            && (prefix.ends_with("/pull") || prefix.ends_with("/pulls") || prefix.ends_with("/merge_requests"))
        {
            return digits
                .parse::<u64>()
                .ok()
                .filter(|v| (1..=MAX_PULL_REQUEST_NUMBER).contains(v));
        }
        return None;
    }
    let without_pr = if trimmed.len() >= 2 && trimmed[..2].eq_ignore_ascii_case("pr") {
        trimmed[2..].trim_start()
    } else {
        trimmed
    };
    let digits = without_pr.strip_prefix(['#', '!']).unwrap_or(without_pr).trim();
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits
        .parse::<u64>()
        .ok()
        .filter(|v| (1..=MAX_PULL_REQUEST_NUMBER).contains(v))
}

/// Reads the checked-out Git branch of `cwd` (supporting standard checkouts,
/// nested subdirectories, unborn branches, and linked Git worktrees).
///
/// Must run on a worker thread because it inspects filesystem Git metadata.
#[must_use]
pub fn read_folder_branch(cwd: &Path) -> Option<String> {
    if !cwd.is_absolute() {
        return None;
    }
    let repository = Repository::discover(cwd).ok()?;
    if let Ok(head_ref) = repository.find_reference("HEAD")
        && let Ok(Some(target)) = head_ref.symbolic_target()
    {
        return target.strip_prefix("refs/heads/").and_then(clean_branch_name);
    }
    if let Ok(head) = repository.head()
        && head.is_branch()
        && let Ok(name) = head.shorthand()
    {
        return clean_branch_name(name);
    }
    None
}

/// Combines folder Git HEAD, work-ledger metadata, and structured session-store
/// metadata. Live folder Git HEAD wins for the branch, and a recorded pull
/// request is suppressed when its recorded branch disagrees with the active branch.
#[must_use]
pub fn resolve_panel_git_facts(
    folder_branch: Option<&str>,
    ledger: &RawSessionGitFacts,
    session: &RawSessionGitFacts,
) -> PanelGitFacts {
    let branch = folder_branch
        .and_then(clean_branch_name)
        .or_else(|| ledger.branch.as_deref().and_then(clean_branch_name))
        .or_else(|| session.branch.as_deref().and_then(clean_branch_name));
    let accept_pr = |(num, pr_branch): &(u64, Option<String>)| -> Option<u64> {
        if !(1..=MAX_PULL_REQUEST_NUMBER).contains(num) {
            return None;
        }
        let recorded = pr_branch.as_deref().and_then(clean_branch_name);
        if let (Some(active), Some(recorded)) = (branch.as_deref(), recorded.as_deref())
            && active != recorded
        {
            return None;
        }
        Some(*num)
    };
    let pull_request = ledger
        .pull_request
        .as_ref()
        .and_then(accept_pr)
        .or_else(|| session.pull_request.as_ref().and_then(accept_pr))
        .and_then(format_pull_request);
    let mut pull_requests = session.pull_requests.clone();
    pull_requests.merge_from(&ledger.pull_requests);
    let mut shows = session.shows.clone();
    shows.merge_from(&ledger.shows);
    PanelGitFacts {
        branch,
        pull_request,
        pull_requests,
        shows,
        model_in_use: session.model_in_use.clone(),
        context_use: session.context_use,
        compaction_pace: session.compaction_pace,
        instructions: session.instructions.clone(),
        tokens: session.tokens,
        tokens_complete: session.tokens_complete,
    }
}

pub const MAX_JSONL_LINE_BYTES: usize = 64 * 1024;
pub const MAX_JSONL_SCAN_BYTES: u64 = 16 * 1024 * 1024;

#[cfg(unix)]
type FileIdentity = (u64, u64);
#[cfg(not(unix))]
type FileIdentity = ();

#[cfg(unix)]
fn file_identity(meta: &fs::Metadata) -> FileIdentity {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

#[cfg(not(unix))]
fn file_identity(_meta: &fs::Metadata) -> FileIdentity {}

/// Per-file incremental scan state for a `.jsonl` session transcript, preserving
/// accumulated branch and pull-request metadata across file growths while reading
/// only newly appended bytes on each poll.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct JsonlGitScanState {
    file_id: Option<FileIdentity>,
    caught_up_stamp: Option<(u64, Option<SystemTime>)>,
    pub(super) offset: u64,
    pub(super) last_scanned_bytes: u64,
    pub(super) skipping_oversized_line: bool,
    facts: RawSessionGitFacts,
    pr_create_tracker: PrCreateTracker,
    compactions: CompactionTracker,
    tokens: SessionTokenTracker,
    brief: JsonlBriefState,
    sent_pictures: SentPictureLog,
}

impl JsonlGitScanState {
    /// Initializes incremental scan state starting at `offset` in `path`.
    /// When `offset > 0`, calls recorded before `offset` are unknown, so
    /// pending prompt detail stays suppressed until a later tool-call line
    /// starts a fresh state.
    #[cfg(test)]
    #[must_use]
    pub(super) fn resumed_at_offset(path: &Path, offset: u64) -> Option<Self> {
        let meta = fs::symlink_metadata(path).ok()?;
        if !meta.file_type().is_file() {
            return None;
        }
        let mut state = Self {
            file_id: Some(file_identity(&meta)),
            offset,
            ..Self::default()
        };
        if offset > 0 {
            state.brief.head_scanned = true;
            state.brief.mark_pending_prompts_unknown();
        }
        Some(state)
    }
}

/// Combined incremental scan result for one `.jsonl` transcript file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ScannedSessionFacts {
    pub(super) facts: RawSessionGitFacts,
    pub(super) brief: AgentBrief,
    pub(super) prompt_detail: Option<PromptDetail>,
    pub(super) sent_pictures: Option<Arc<SentPictures>>,
}

/// Incrementally scans structured Git branch and pull-request metadata from a
/// regular `.jsonl` session transcript file, resuming from `state.offset` and
/// capping each poll with `Read::take(MAX_JSONL_SCAN_BYTES)`.
#[cfg(test)]
#[must_use]
pub(super) fn scan_jsonl_git_facts(path: &Path, state: &mut JsonlGitScanState) -> Option<RawSessionGitFacts> {
    scan_jsonl_session_facts(path, state).map(|scanned| scanned.facts)
}

/// Incrementally scans both Git facts and the in-memory [`AgentBrief`] from a
/// regular `.jsonl` session transcript file in a single pass.
#[cfg(test)]
#[must_use]
pub(super) fn scan_jsonl_facts_and_brief(
    path: &Path,
    state: &mut JsonlGitScanState,
) -> Option<(RawSessionGitFacts, AgentBrief)> {
    scan_jsonl_session_facts(path, state).map(|scanned| (scanned.facts, scanned.brief))
}

/// Incrementally scans Git facts, the in-memory [`AgentBrief`], and the active
/// [`PromptDetail`] from a regular `.jsonl` session transcript file in one pass.
#[cfg(test)]
#[must_use]
pub(super) fn scan_jsonl_session_facts(path: &Path, state: &mut JsonlGitScanState) -> Option<ScannedSessionFacts> {
    scan_jsonl_session_facts_for(path, state, None)
}

/// Incrementally scans Git facts, the in-memory [`AgentBrief`], and the active
/// [`PromptDetail`] for an optional ledger-blocked `preferred_prompt_id`.
#[must_use]
pub(super) fn scan_jsonl_session_facts_for(
    path: &Path,
    state: &mut JsonlGitScanState,
    preferred_prompt_id: Option<&str>,
) -> Option<ScannedSessionFacts> {
    scan_jsonl_with_budget(
        path,
        state,
        MAX_JSONL_SCAN_BYTES,
        MAX_JSONL_LINE_BYTES,
        preferred_prompt_id,
    )
}

#[cfg(test)]
fn scan_jsonl_git_facts_with_budget(
    path: &Path,
    state: &mut JsonlGitScanState,
    scan_budget: u64,
    line_budget: usize,
) -> Option<RawSessionGitFacts> {
    scan_jsonl_with_budget(path, state, scan_budget, line_budget, None).map(|scanned| scanned.facts)
}

#[cfg(test)]
pub(super) fn scan_jsonl_session_facts_with_budget(
    path: &Path,
    state: &mut JsonlGitScanState,
    scan_budget: u64,
    line_budget: usize,
) -> Option<ScannedSessionFacts> {
    scan_jsonl_with_budget(path, state, scan_budget, line_budget, None)
}

fn scan_jsonl_with_budget(
    path: &Path,
    state: &mut JsonlGitScanState,
    scan_budget: u64,
    line_budget: usize,
    preferred_prompt_id: Option<&str>,
) -> Option<ScannedSessionFacts> {
    state.last_scanned_bytes = 0;
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    let pre_id = file_identity(&meta);
    let pre_stamp = (meta.len(), meta.modified().ok());
    if state.file_id == Some(pre_id) && state.caught_up_stamp == Some(pre_stamp) {
        return Some(ScannedSessionFacts {
            facts: state.facts.clone(),
            brief: state.brief.to_brief(),
            prompt_detail: state.brief.prompt_detail_for(preferred_prompt_id),
            sent_pictures: state.sent_pictures.pictures(),
        });
    }
    let mut file = fs::File::open(path).ok()?;
    let opened_meta = file.metadata().ok()?;
    if !opened_meta.is_file() {
        return None;
    }
    let opened_id = file_identity(&opened_meta);
    let opened_len = opened_meta.len();
    let opened_stamp = (opened_len, opened_meta.modified().ok());
    if state.file_id != Some(opened_id) || opened_len < state.offset {
        *state = JsonlGitScanState {
            file_id: Some(opened_id),
            ..JsonlGitScanState::default()
        };
    }
    let scanned_head = !state.brief.head_scanned;
    if scanned_head {
        scan_head_goal(&mut file, &mut state.brief);
    }
    if (scanned_head || state.offset > 0) && file.seek(SeekFrom::Start(state.offset)).is_err() {
        return Some(ScannedSessionFacts {
            facts: state.facts.clone(),
            brief: state.brief.to_brief(),
            prompt_detail: None,
            sent_pictures: state.sent_pictures.pictures(),
        });
    }
    let file_session_id = path.file_stem().and_then(std::ffi::OsStr::to_str);
    let reached_eof = scan_jsonl_from_offset(&mut file, state, file_session_id, scan_budget, line_budget);
    state.caught_up_stamp = reached_eof.then_some(opened_stamp);
    state.facts.tokens_complete = reached_eof;
    state.facts.tokens = if reached_eof {
        state.tokens.tokens()
    } else {
        Some(state.tokens.tokens().unwrap_or(TokenTotals::ZERO))
    };
    Some(ScannedSessionFacts {
        facts: state.facts.clone(),
        brief: state.brief.to_brief(),
        prompt_detail: reached_eof
            .then(|| state.brief.prompt_detail_for(preferred_prompt_id))
            .flatten(),
        sent_pictures: state.sent_pictures.pictures(),
    })
}

fn scan_jsonl_from_offset(
    file: &mut fs::File,
    state: &mut JsonlGitScanState,
    file_session_id: Option<&str>,
    scan_budget: u64,
    line_budget: usize,
) -> bool {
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
                                    inspect_jsonl_bytes(state, body, file_session_id);
                                } else {
                                    inspect_oversized_jsonl_line(state, &[], body);
                                }
                            } else if line_buf.len() + body.len() <= line_cap {
                                line_buf.extend_from_slice(body);
                                inspect_jsonl_bytes(state, &line_buf, file_session_id);
                            } else {
                                inspect_oversized_jsonl_line(state, &line_buf, body);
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
                            inspect_oversized_jsonl_line(state, &line_buf, piece);
                            line_buf.clear();
                            oversized = true;
                        }
                    }
                }
            }
            Err(_) => break false,
        }
    };
    if oversized {
        state.offset = cursor;
        state.skipping_oversized_line = true;
    } else if reached_eof && !line_buf.is_empty() {
        inspect_jsonl_bytes(state, &line_buf, file_session_id);
    }
    state.last_scanned_bytes = cursor.saturating_sub(start_offset);
    reached_eof
}

fn inspect_oversized_jsonl_line(state: &mut JsonlGitScanState, head: &[u8], tail: &[u8]) {
    let mut prefix = [0u8; OVERSIZED_LINE_PREFIX_BYTES];
    let first_len = head.len().min(OVERSIZED_LINE_PREFIX_BYTES);
    prefix[..first_len].copy_from_slice(&head[..first_len]);
    let rest_len = (OVERSIZED_LINE_PREFIX_BYTES - first_len).min(tail.len());
    prefix[first_len..first_len + rest_len].copy_from_slice(&tail[..rest_len]);
    let prefix = &prefix[..first_len + rest_len];
    if oversized_line_is_codex_compaction(prefix) {
        apply_codex_compaction(&mut state.facts.context_use, &mut state.compactions);
        state.facts.compaction_pace = state.compactions.pace();
    }
    state.tokens.apply_oversized_prefix(prefix);
    if line_may_hold_instructions(prefix) {
        // The scan cannot read this newer record, so the result of an older one is not valid.
        state.facts.instructions = None;
    }
    if state.pr_create_tracker.has_open()
        && let OversizedLineAction::CompleteToolCalls(ids) = inspect_oversized_jsonl_prefix(prefix)
    {
        state.pr_create_tracker.discard_ids(&ids);
    }
    state.brief.apply_oversized_jsonl_prefix(prefix);
    state.sent_pictures.apply_oversized(prefix);
}

fn inspect_jsonl_bytes(state: &mut JsonlGitScanState, raw: &[u8], file_session_id: Option<&str>) {
    let trimmed = raw.strip_suffix(b"\r").unwrap_or(raw);
    let want_git = line_may_contain_git_facts(trimmed, state.pr_create_tracker.has_open());
    let want_model = line_may_name_model(trimmed);
    let want_context = line_may_hold_context(trimmed);
    let want_tokens = state.tokens.wants_line(trimmed);
    let want_brief = line_may_contain_brief(trimmed);
    let want_instructions = line_may_hold_instructions(trimmed);
    let want_sent = line_may_hold_sent_message(trimmed);
    let want_shows = line_may_contain_show(trimmed);
    if !want_git
        && !want_model
        && !want_context
        && !want_tokens
        && !want_brief
        && !want_instructions
        && !want_sent
        && !want_shows
    {
        return;
    }
    let line = String::from_utf8_lossy(trimmed);
    if line.trim().is_empty() {
        return;
    }
    let Ok(val) = serde_json::from_str::<Value>(&line) else {
        return;
    };
    let is_sidechain_or_record = val.get("isSidechain").and_then(Value::as_bool) == Some(true)
        || val.get("recordType").is_some_and(Value::is_string);
    if !is_sidechain_or_record {
        if want_git {
            apply_jsonl_git_value(&mut state.facts, &mut state.pr_create_tracker, &val);
        }
        if want_model && let Some(in_use) = model_record(&val) {
            state.facts.model_in_use = Some(in_use);
        }
        if want_context {
            apply_context_record(&mut state.facts.context_use, &mut state.compactions, &val);
            state.facts.compaction_pace = state.compactions.pace();
        }
        if want_tokens {
            state.tokens.apply_record(&val, file_session_id);
        }
        if want_instructions && let Some(record) = instruction_record(&val) {
            state.facts.instructions = record.measure();
        }
        if want_sent {
            state.sent_pictures.apply(&val);
        }
        if want_shows {
            apply_jsonl_shows(&mut state.facts.shows, &val);
        }
    }
    if want_brief {
        apply_jsonl_brief_value(&mut state.brief, &val);
    }
}

pub(super) fn line_may_contain_git_facts(bytes: &[u8], has_open_pr_create: bool) -> bool {
    let has_git_needle = [b"ranch".as_slice(), b"RefName", b"pr", b"pull_request"]
        .iter()
        .any(|needle| bytes.windows(needle.len()).any(|w| w == *needle));
    if has_git_needle {
        return true;
    }
    has_open_pr_create
        && [b"tool_result".as_slice(), b"toolResult", b"call_output", b"\"tool\""]
            .iter()
            .any(|needle| bytes.windows(needle.len()).any(|w| w == *needle))
}

fn apply_jsonl_git_value(facts: &mut RawSessionGitFacts, tracker: &mut PrCreateTracker, val: &Value) {
    let branch_keys = ["gitBranch", "git_branch", "headBranch", "headRefName"];
    let line_branch = json_str(val, &branch_keys)
        .or_else(|| json_nested_str(val, "git", &["branch", "gitBranch", "git_branch"]))
        .or_else(|| val.pointer("/payload/git/branch").and_then(Value::as_str))
        .or_else(|| {
            ["payload", "session", "metadata", "context"]
                .iter()
                .find_map(|scope| json_nested_str(val, scope, &branch_keys))
        })
        .and_then(clean_branch_name);
    if let Some(branch) = &line_branch {
        facts.branch = Some(branch.clone());
    }
    let active_branch = line_branch.as_deref().or(facts.branch.as_deref());
    apply_jsonl_pull_requests(&mut facts.pull_requests, tracker, val, active_branch);
    if let Some(pr) = extract_structured_pr(val) {
        facts.pull_request = Some((pr, line_branch.or_else(|| facts.branch.clone())));
    }
}

fn json_str<'a>(obj: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| obj.get(*k).and_then(Value::as_str))
}

fn json_nested_str<'a>(val: &'a Value, key: &str, keys: &[&str]) -> Option<&'a str> {
    val.get(key).and_then(|obj| json_str(obj, keys))
}

fn extract_structured_pr(val: &Value) -> Option<u64> {
    let base_keys = ["prNumber", "pr_number", "prUrl", "pr_url", "pull_request"];
    let link_keys = [
        "prNumber",
        "pr_number",
        "pull_request",
        "number",
        "prUrl",
        "pr_url",
        "url",
    ];
    let pr_keys: &[&str] = if val.get("type").and_then(Value::as_str) == Some("pr-link") {
        &link_keys
    } else {
        &base_keys
    };
    let find_in = |obj: &Value| {
        pr_keys
            .iter()
            .find_map(|k| obj.get(*k).and_then(parse_pull_request_number))
    };
    find_in(val)
        .or_else(|| val.pointer("/payload/git").and_then(find_in))
        .or_else(|| {
            ["payload", "session", "metadata", "git"]
                .iter()
                .find_map(|s| val.get(*s).and_then(find_in))
        })
}

/// A conservative fingerprint of HEAD, index and non-ignored dirty contents.
/// Unknown, oversized, changing or unresolved repositories require confirmation.
pub(super) fn fingerprint(cwd: &Path) -> Option<String> {
    let deadline = Instant::now() + Duration::from_secs(1);
    let repository = Repository::discover(cwd).ok()?;
    if repository.state() != RepositoryState::Clean {
        return None;
    }
    let root = repository.workdir()?;
    let head = repository.head().ok()?.peel_to_commit().ok()?.id();
    let mut hash = Sha256::new();
    hash.update(root.canonicalize().ok()?.as_os_str().as_encoded_bytes());
    hash.update(head.as_bytes());
    let mut remaining = MAX_BYTES;
    hash_file(&repository.path().join("index"), &mut hash, &mut remaining).ok()?;
    let mut options = StatusOptions::new();
    options
        .include_ignored(false)
        .include_untracked(true)
        .recurse_untracked_dirs(true)
        .update_index(false);
    let statuses = repository.statuses(Some(&mut options)).ok()?;
    if statuses.len() > 512 {
        return None;
    }
    for entry in &statuses {
        if Instant::now() >= deadline || entry.status().is_conflicted() {
            return None;
        }
        let relative = entry.path().ok()?;
        hash.update(relative.as_bytes());
        hash.update(entry.status().bits().to_le_bytes());
        let path = root.join(relative);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_symlink() => {
                hash.update(fs::read_link(path).ok()?.as_os_str().as_encoded_bytes());
            }
            Ok(metadata) if metadata.is_file() => {
                hash.update([u8::from(metadata.permissions().readonly())]);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    hash.update(metadata.permissions().mode().to_le_bytes());
                }
                hash_file(&path, &mut hash, &mut remaining).ok()?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => hash.update(b"deleted"),
            _ => return None,
        }
    }
    if Instant::now() >= deadline || repository.head().ok()?.peel_to_commit().ok()?.id() != head {
        return None;
    }
    let mut result = String::with_capacity(64);
    for byte in hash.finalize() {
        write!(&mut result, "{byte:02x}").ok()?;
    }
    Some(result)
}

fn hash_file(path: &Path, hash: &mut Sha256, remaining: &mut u64) -> Result<()> {
    let mut file = fs::File::open(path)?;
    let before = file.metadata()?;
    if before.len() > *remaining {
        return Err(std::io::Error::other("repository evidence exceeds limit"));
    }
    hash.update(before.len().to_le_bytes());
    let mut reader = (&mut file).take(*remaining + 1);
    let mut buffer = [0; 8192];
    let mut bytes_read = 0;
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        bytes_read += count as u64;
        if bytes_read > *remaining {
            return Err(std::io::Error::other("repository changed during snapshot"));
        }
        hash.update(&buffer[..count]);
    }
    let after = file.metadata()?;
    if bytes_read != before.len() || before.len() != after.len() || before.modified()? != after.modified()? {
        return Err(std::io::Error::other("repository changed during snapshot"));
    }
    *remaining -= bytes_read;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_does_not_rewrite_the_index_of_a_touched_worktree() {
        let dir = tempfile::tempdir().expect("fixture");
        let repository = Repository::init(dir.path()).expect("init");
        let file = dir.path().join("tracked");
        fs::write(&file, b"content\n").expect("write");
        let mut index = repository.index().expect("index");
        index.add_path(Path::new("tracked")).expect("add");
        index.write().expect("write index");
        let tree = repository
            .find_tree(index.write_tree().expect("tree"))
            .expect("find tree");
        let signature = git2::Signature::now("Test", "test@example.com").expect("signature");
        repository
            .commit(Some("HEAD"), &signature, &signature, "initial", &tree, &[])
            .expect("commit");
        let handle = fs::OpenOptions::new().write(true).open(&file).expect("open");
        handle
            .set_modified(std::time::SystemTime::now() + Duration::from_secs(5))
            .expect("touch");
        drop(handle);
        let index_path = dir.path().join(".git/index");
        let before = fs::read(&index_path).expect("index bytes");
        let first = fingerprint(dir.path()).expect("first fingerprint");
        assert_eq!(fs::read(&index_path).expect("index bytes"), before);
        assert_eq!(fingerprint(dir.path()).expect("second fingerprint"), first);
    }

    #[test]
    fn streaming_preserves_the_fingerprint_format_and_shared_byte_budget() {
        let dir = tempfile::tempdir().expect("fixture");
        let path = dir.path().join("file");
        let contents = b"fingerprint fixture\n".repeat(1024);
        fs::write(&path, &contents).expect("write");
        let size = contents.len() as u64;
        let mut expected = Sha256::new();
        expected.update(size.to_le_bytes());
        expected.update(&contents);
        let mut actual = Sha256::new();
        let mut remaining = size;
        hash_file(&path, &mut actual, &mut remaining).expect("streaming fingerprint");
        assert_eq!(actual.finalize(), expected.finalize());
        assert_eq!(remaining, 0);
        assert!(hash_file(&path, &mut Sha256::new(), &mut remaining).is_err());
        let empty = dir.path().join("empty");
        fs::write(&empty, []).expect("empty file");
        hash_file(&empty, &mut Sha256::new(), &mut remaining).expect("empty file fits zero budget");
    }

    #[test]
    fn fingerprint_detects_dirty_content_changes_without_a_dirty_flag_transition() {
        let dir = tempfile::tempdir().expect("fixture");
        let repo = Repository::init(dir.path()).expect("repo");
        fs::write(dir.path().join("file"), "initial").expect("file");
        let mut index = repo.index().expect("index");
        index.add_path(Path::new("file")).expect("add");
        index.write().expect("write");
        let tree_id = index.write_tree().expect("tree");
        let tree = repo.find_tree(tree_id).expect("tree");
        let signature = git2::Signature::now("Test", "test@example.invalid").expect("signature");
        repo.commit(Some("HEAD"), &signature, &signature, "initial", &tree, &[])
            .expect("commit");
        fs::write(dir.path().join(".gitignore"), "target/\n").expect("ignore");
        fs::create_dir(dir.path().join("target")).expect("ignored directory");
        fs::write(dir.path().join("target/cache"), "ignored").expect("ignored file");
        let clean = fingerprint(dir.path()).expect("fingerprint with ignored directory");
        fs::write(dir.path().join("target/cache"), "updated ignored cache").expect("ignored update");
        assert_eq!(Some(clean.clone()), fingerprint(dir.path()));
        fs::write(dir.path().join("file"), "first edit").expect("edit");
        let first = fingerprint(dir.path()).expect("dirty fingerprint");
        fs::write(dir.path().join("file"), "second edit").expect("edit");
        let second = fingerprint(dir.path()).expect("dirty fingerprint");
        assert_ne!(clean, first);
        assert_ne!(first, second);
        fs::write(dir.path().join("untracked"), "new").expect("new");
        assert_ne!(Some(second), fingerprint(dir.path()));
    }

    #[test]
    fn read_folder_branch_handles_unborn_subdirs_worktrees_and_detached_head() {
        let dir = tempfile::tempdir().expect("fixture");
        assert_eq!(read_folder_branch(dir.path()), None);

        let mut init_opts = git2::RepositoryInitOptions::new();
        init_opts.initial_head("feat/threads-row").expect("initial head");
        let repo = Repository::init_opts(dir.path(), &init_opts).expect("init repo");
        assert_eq!(read_folder_branch(dir.path()).as_deref(), Some("feat/threads-row"));

        let nested = dir.path().join("crates/sub");
        fs::create_dir_all(&nested).expect("nested");
        assert_eq!(read_folder_branch(&nested).as_deref(), Some("feat/threads-row"));

        fs::write(dir.path().join("README.md"), "hello\n").expect("write");
        let mut index = repo.index().expect("index");
        index.add_path(Path::new("README.md")).expect("add");
        index.write().expect("write");
        let tree = repo.find_tree(index.write_tree().expect("tree")).expect("tree");
        let sig = git2::Signature::now("Test", "test@example.invalid").expect("sig");
        let commit_oid = repo
            .commit(Some("HEAD"), &sig, &sig, "init", &tree, &[])
            .expect("commit");
        let commit = repo.find_commit(commit_oid).expect("commit");
        assert_eq!(read_folder_branch(&nested).as_deref(), Some("feat/threads-row"));

        let wt_parent = tempfile::tempdir().expect("wt parent");
        let wt_path = wt_parent.path().join("wt-review");
        repo.worktree("wt-review", &wt_path, None).expect("worktree");
        assert_eq!(read_folder_branch(&wt_path).as_deref(), Some("wt-review"));

        repo.branch("fix/next", &commit, false).expect("branch");
        repo.set_head("refs/heads/fix/next").expect("set head");
        assert_eq!(read_folder_branch(dir.path()).as_deref(), Some("fix/next"));

        repo.set_head_detached(commit_oid).expect("detach");
        assert_eq!(read_folder_branch(dir.path()), None);
    }

    #[test]
    fn resolve_panel_git_facts_sanitizes_inputs_and_drops_stale_branch_prs() {
        assert_eq!(clean_branch_name("refs/heads/feat/pr-row"), Some("feat/pr-row".into()));
        assert_eq!(clean_branch_name("HEAD"), None);
        assert_eq!(clean_branch_name("bad\nbranch"), None);
        assert_eq!(clean_branch_name("bad branch"), None);

        for (raw, expected) in [
            (serde_json::json!(142), Some(142)),
            (serde_json::json!("PR #142"), Some(142)),
            (
                serde_json::json!("https://github.com/peters/horizon/pull/2131?w=1"),
                Some(2131),
            ),
            (
                serde_json::json!("https://gitlab.example/org/repo/-/merge_requests/88"),
                Some(88),
            ),
            (serde_json::json!("https://github.com/peters/horizon/issues/142"), None),
            (serde_json::json!(0), None),
        ] {
            assert_eq!(parse_pull_request_number(&raw), expected, "{raw}");
        }

        let ledger = RawSessionGitFacts {
            branch: Some("feat/old".into()),
            pull_request: Some((142, Some("feat/old".into()))),
            ..RawSessionGitFacts::default()
        };
        let session = RawSessionGitFacts {
            branch: Some("feat/new".into()),
            pull_request: Some((199, Some("feat/new".into()))),
            ..RawSessionGitFacts::default()
        };
        for (active, expected_pr) in [
            ("feat/old", Some("PR #142")),
            ("feat/new", Some("PR #199")),
            ("main", None),
        ] {
            let resolved = resolve_panel_git_facts(Some(active), &ledger, &session);
            assert_eq!(
                (resolved.branch.as_deref(), resolved.pull_request.as_deref()),
                (Some(active), expected_pr)
            );
        }
    }

    #[test]
    fn scan_jsonl_git_facts_follows_the_model_of_the_last_main_request_as_the_transcript_grows() {
        let dir = tempfile::tempdir().expect("fixture");
        let tx = dir.path().join("session.jsonl");
        let request = |model: &str, effort: &str, source: &str| {
            format!(
                "{{\"type\":\"api-request\",\"querySource\":\"{source}\",\"params\":{{\"model\":\"{model}\",\"output_config\":{{\"effort\":\"{effort}\"}}}}}}\n"
            )
        };
        let in_use = |model: &str, effort: &str| {
            Some(AgentModelInUse {
                model: model.into(),
                effort: effort.into(),
            })
        };
        let mut content = String::from("{\"type\":\"user\",\"gitBranch\":\"feat/x\"}\n");
        content.push_str(&request("claude-opus-5-5", "high", "repl_main_thread"));
        content.push_str(&request("claude-haiku-4-5", "low", "agent_title"));
        content.push_str("{\"type\":\"api-request\",\"isSidechain\":true,\"querySource\":\"repl_main_thread\",\"params\":{\"model\":\"claude-sonnet-5-5\"}}\n");
        fs::write(&tx, &content).expect("initial write");

        let mut state = JsonlGitScanState::default();
        let facts = scan_jsonl_git_facts(&tx, &mut state).expect("facts");
        assert_eq!(facts.model_in_use, in_use("claude-opus-5-5", "high"));
        assert_eq!(facts.branch.as_deref(), Some("feat/x"));

        let mut file = fs::OpenOptions::new().append(true).open(&tx).expect("append");
        std::io::Write::write_all(
            &mut file,
            request("claude-fable-5-2", "medium", "repl_main_thread").as_bytes(),
        )
        .expect("append write");
        let facts = scan_jsonl_git_facts(&tx, &mut state).expect("facts");
        assert_eq!(facts.model_in_use, in_use("claude-fable-5-2", "medium"));
        assert_eq!(facts.branch.as_deref(), Some("feat/x"));
    }

    #[test]
    fn scan_jsonl_git_facts_follows_the_context_of_the_last_main_request_as_the_transcript_grows() {
        let dir = tempfile::tempdir().expect("fixture");
        let tx = dir.path().join("session.jsonl");
        let request = |read: u64, extra: &str| {
            format!(
                "{{{extra}\"message\":{{\"content\":[],\"usage\":{{\"input_tokens\":3,\"cache_creation_input_tokens\":1000,\"cache_read_input_tokens\":{read}}}}},\"type\":\"assistant\",\"promptCacheRequested\":\"5m\",\"timestamp\":\"2026-12-10T12:00:00.000Z\"}}\n"
            )
        };
        let context = |tokens: u64| {
            Some(AgentContextUse {
                context_tokens: tokens,
                cache_expires_at_ms: Some(1_796_904_300_000),
            })
        };
        let mut written = request(200_000, "");
        written.push_str(&request(900_000, "\"isSidechain\":true,"));
        written.push_str(
            "{\"type\":\"assistant\",\"message\":{\"model\":\"<synthetic>\",\"usage\":{\"input_tokens\":0}}}\n",
        );
        fs::write(&tx, &written).expect("initial write");

        let mut state = JsonlGitScanState::default();
        let facts = scan_jsonl_git_facts(&tx, &mut state).expect("facts");
        assert_eq!(facts.context_use, context(201_003));

        let mut file = fs::OpenOptions::new().append(true).open(&tx).expect("append");
        let oversized = request(700_000, &format!("\"pad\":\"{}\",", "x".repeat(MAX_JSONL_LINE_BYTES)));
        std::io::Write::write_all(&mut file, oversized.as_bytes()).expect("append oversized");
        let facts = scan_jsonl_git_facts(&tx, &mut state).expect("facts");
        assert_eq!(facts.context_use, context(201_003), "an oversized record is not read");

        std::io::Write::write_all(&mut file, request(64_000, "").as_bytes()).expect("append write");
        let facts = scan_jsonl_git_facts(&tx, &mut state).expect("facts");
        assert_eq!(facts.context_use, context(65_003));
        let panel = resolve_panel_git_facts(None, &RawSessionGitFacts::default(), &facts);
        assert_eq!(panel.context_use, context(65_003));

        let compaction =
            "{\"type\":\"system\",\"subtype\":\"compact_boundary\",\"compactMetadata\":{\"postTokens\":46965}}\n";
        std::io::Write::write_all(&mut file, compaction.as_bytes()).expect("append compaction");
        let facts = scan_jsonl_git_facts(&tx, &mut state).expect("facts");
        assert_eq!(
            facts.context_use,
            Some(AgentContextUse {
                context_tokens: 46_965,
                cache_expires_at_ms: None
            })
        );
    }

    #[test]
    fn scan_jsonl_git_facts_preserves_pr_across_large_appends_cold_starts_and_resets() {
        let dir = tempfile::tempdir().expect("fixture");
        let tx = dir.path().join("session.jsonl");
        let mut content = String::new();
        for idx in 1..200 {
            let _ = writeln!(content, "{{\"type\":\"user\",\"seq\":{idx},\"gitBranch\":\"feat/x\"}}");
        }
        let _ = writeln!(content, "{{\"type\":\"pr-link\",\"prNumber\":142}}");
        fs::write(&tx, &content).expect("initial write");
        let initial_len = u64::try_from(content.len()).expect("len");

        let mut state = JsonlGitScanState::default();
        let mut expected_prs = SessionPullRequests::default();
        expected_prs.record(
            None,
            142,
            Some("feat/x"),
            None,
            super::super::session_pull_requests::PullRequestSource::Linked,
        );
        let expected = RawSessionGitFacts {
            branch: Some("feat/x".into()),
            pull_request: Some((142, Some("feat/x".into()))),
            pull_requests: expected_prs,
            tokens_complete: true,
            ..RawSessionGitFacts::default()
        };
        assert_eq!(scan_jsonl_git_facts(&tx, &mut state), Some(expected.clone()));
        assert_eq!((state.offset, state.last_scanned_bytes), (initial_len, initial_len));
        assert_eq!(scan_jsonl_git_facts(&tx, &mut state), Some(expected.clone()));
        assert_eq!(state.last_scanned_bytes, 0);

        let mut tail = String::new();
        let payload = "a".repeat(1024);
        for seq in 0..96 {
            let _ = writeln!(tail, "{{\"type\":\"tool_result\",\"seq\":{seq},\"out\":\"{payload}\"}}");
        }
        let _ = writeln!(tail, "{{\"huge\":\"{}\"}}", "b".repeat(MAX_JSONL_LINE_BYTES + 4096));
        let _ = writeln!(tail, "{{\"type\":\"assistant\",\"gitBranch\":\"feat/x\"}}");
        let appended_len = u64::try_from(tail.len()).expect("tail len");
        assert!(appended_len > 160 * 1024);
        std::io::Write::write_all(
            &mut fs::OpenOptions::new().append(true).open(&tx).expect("open"),
            tail.as_bytes(),
        )
        .expect("append");

        assert_eq!(scan_jsonl_git_facts(&tx, &mut state), Some(expected.clone()));
        assert_eq!(
            (state.last_scanned_bytes, state.offset),
            (appended_len, initial_len + appended_len)
        );
        assert_eq!(
            scan_jsonl_git_facts(&tx, &mut JsonlGitScanState::default()),
            Some(expected)
        );

        fs::write(&tx, "{\"type\":\"user\",\"gitBranch\":\"feat/x\"}\n").expect("truncate");
        assert_eq!(scan_jsonl_git_facts(&tx, &mut state).expect("reset").pull_request, None);
    }

    #[test]
    fn scan_jsonl_git_facts_advances_across_single_line_exceeding_scan_budget() {
        let dir = tempfile::tempdir().expect("fixture");
        let tx = dir.path().join("huge-line.jsonl");
        let content = format!(
            "{{\"type\":\"tool_result\",\"blob\":\"{}\"}}\n{{\"type\":\"pr-link\",\"prNumber\":142,\"gitBranch\":\"feat/big-line\"}}\n",
            "z".repeat(1300)
        );
        fs::write(&tx, &content).expect("write");
        let mut state = JsonlGitScanState::default();

        for expected_off in [512_u64, 1024] {
            let poll = scan_jsonl_git_facts_with_budget(&tx, &mut state, 512, 128).expect("poll");
            assert!(state.skipping_oversized_line && state.offset == expected_off && poll.pull_request.is_none());
        }
        let p3 = scan_jsonl_git_facts_with_budget(&tx, &mut state, 512, 128).expect("poll 3");
        assert!(!state.skipping_oversized_line && state.offset == u64::try_from(content.len()).expect("len"));
        assert_eq!(p3.pull_request, Some((142, Some("feat/big-line".into()))));
    }
}
