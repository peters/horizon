use serde::de::Deserializer;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::TurnState;
use super::repository::{RawSessionGitFacts, clean_branch_name, parse_pull_request_number};
use super::session_pull_requests::{PullRequestSource, SessionPullRequests};

mod notification;

pub use notification::WaitNotification;

/// Normalized lifecycle input. Adapters must omit prompt/tool contents.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct HookEvent {
    pub session_id: String,
    #[serde(default, alias = "turn_id", deserialize_with = "optional")]
    pub prompt_id: Option<String>,
    pub hook_event_name: String,
    #[serde(default, deserialize_with = "optional")]
    pub reason: Option<String>,
    #[serde(default, deserialize_with = "optional")]
    pub source: Option<String>,
    #[serde(default, deserialize_with = "optional")]
    pub tool_name: Option<String>,
    #[serde(default, deserialize_with = "optional")]
    pub tool_use_id: Option<String>,
    /// Whether a `PostToolUseFailure` event was caused by a user interrupt
    /// (for example pressing `Esc` on an active tool or question).
    #[serde(default, deserialize_with = "optional")]
    pub is_interrupt: Option<bool>,
    /// Compact 64-bit fingerprint of `tool_input` (never raw arguments), used
    /// to match an id-less `PermissionRequest` when multiple calls of the same
    /// tool are open in parallel.
    #[serde(default, rename = "tool_input", deserialize_with = "optional_tool_input_fingerprint")]
    pub tool_input_fingerprint: Option<u64>,
    /// The wait that a `Notification` event reports. Any other type is absent.
    #[serde(default, deserialize_with = "optional")]
    pub notification_type: Option<WaitNotification>,
    /// Whether an automatic reviewer handles this `PermissionRequest` instead
    /// of the person. Set by the hook process after reading the transcript;
    /// never deserialized from untrusted hook stdin.
    #[serde(skip)]
    pub reviewed_by_agent: bool,
    /// Whether this `SessionStart` or `UserPromptSubmit` event has positive
    /// interactive-session provenance (for Codex, a matching `session_meta`
    /// record with `source == "cli"` in the rollout file; for Claude Code and
    /// Pi, launch-scoped hooks). Set by the hook process; never deserialized
    /// from untrusted hook stdin.
    #[serde(skip)]
    pub from_interactive_session: bool,
    /// Whether this lifecycle event came from a sub-agent (`agent_id` present
    /// and non-null). The identifier itself is not stored.
    #[serde(default, rename = "agent_id", deserialize_with = "present_non_null")]
    pub from_subagent: bool,
    /// The background work that the agent still runs when its turn ends. The
    /// count leaves out every teammate agent and tasks that are not running; an
    /// adapter that cannot count it sends nothing.
    #[serde(default, deserialize_with = "background_count")]
    pub background_tasks: Option<u32>,
    /// Structured Git branch reported alongside a lifecycle event.
    #[serde(default, alias = "branch", alias = "gitBranch", deserialize_with = "optional")]
    pub git_branch: Option<String>,
    /// Structured pull-request number or URL reported alongside a lifecycle event.
    #[serde(
        default,
        alias = "pr_number",
        alias = "prNumber",
        alias = "pr_url",
        alias = "prUrl",
        deserialize_with = "optional_pull_request"
    )]
    pub pull_request: Option<u64>,
}

/// An optional field of the input. A shape that this version does not read is
/// treated as absent rather than rejecting the whole lifecycle event.
fn optional<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(T::deserialize(value).ok())
}

fn present_non_null<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(!value.is_null())
}

fn optional_pull_request<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u64>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(parse_pull_request_number(&value))
}

fn optional_tool_input_fingerprint<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u64>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(tool_input_fingerprint(&value))
}

const MAX_FINGERPRINT_JSON_DEPTH: usize = 32;

fn tool_input_fingerprint(value: &serde_json::Value) -> Option<u64> {
    if value.is_null() {
        return None;
    }
    let mut hasher = Sha256::new();
    // Codex `PreToolUse` sends `{"command": cmd}` for `exec_command`, whereas
    // `PermissionRequest` adds `"description"` when a justification is present.
    // Fingerprinting the shared `"command"` string lets both events match.
    if let Some(command) = value
        .as_object()
        .and_then(|map| map.get("command"))
        .and_then(serde_json::Value::as_str)
    {
        hasher.update(b"cmd\0");
        hasher.update(command.as_bytes());
    } else {
        hasher.update(b"json\0");
        if !hash_canonical_json(&mut hasher, value, MAX_FINGERPRINT_JSON_DEPTH) {
            return None;
        }
    }
    let digest = hasher.finalize();
    let bytes: [u8; 8] = digest[..8].try_into().ok()?;
    Some(u64::from_le_bytes(bytes))
}

fn hash_canonical_json(hasher: &mut Sha256, value: &serde_json::Value, depth: usize) -> bool {
    if depth == 0 {
        return false;
    }
    match value {
        serde_json::Value::Null => hasher.update(b"n"),
        serde_json::Value::Bool(flag) => hasher.update(if *flag { b"t" } else { b"f" }),
        serde_json::Value::Number(num) => {
            hasher.update(b"d");
            update_len_prefixed(hasher, num.to_string().as_bytes());
        }
        serde_json::Value::String(text) => {
            hasher.update(b"s");
            update_len_prefixed(hasher, text.as_bytes());
        }
        serde_json::Value::Array(items) => {
            hasher.update(b"a");
            hasher.update((items.len() as u64).to_le_bytes());
            for item in items {
                if !hash_canonical_json(hasher, item, depth - 1) {
                    return false;
                }
            }
        }
        serde_json::Value::Object(map) => {
            hasher.update(b"o");
            hasher.update((map.len() as u64).to_le_bytes());
            let mut entries: Vec<(&String, &serde_json::Value)> = map.iter().collect();
            entries.sort_unstable_by(|a, b| a.0.cmp(b.0));
            for (key, item) in entries {
                update_len_prefixed(hasher, key.as_bytes());
                if !hash_canonical_json(hasher, item, depth - 1) {
                    return false;
                }
            }
        }
    }
    true
}

fn update_len_prefixed(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

/// The background work of a stopped turn: a count, or a list of tasks whose
/// running, non-teammate entries are counted. Claude Code reports a teammate
/// that waits for messages and a teammate that works with the same
/// `status: "running"`, so every teammate is left out: an idle teammate would
/// otherwise keep the panel in `Background` for the life of the session. A
/// teammate that still works after the turn of the lead ends shows no
/// background work until it answers and the lead starts a new turn.
fn background_count<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u32>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    let count = match value {
        serde_json::Value::Number(number) => number.as_u64().and_then(|n| u32::try_from(n).ok()),
        serde_json::Value::Array(tasks) => {
            let active = tasks.iter().filter(|entry| counts_as_background_task(entry)).count();
            Some(u32::try_from(active).unwrap_or(u32::MAX))
        }
        _ => None,
    };
    Ok(count)
}

fn counts_as_background_task(entry: &serde_json::Value) -> bool {
    let Some(map) = entry.as_object() else {
        return true;
    };
    let kind = map.get("type").and_then(serde_json::Value::as_str);
    let status = map.get("status").and_then(serde_json::Value::as_str);
    kind != Some("teammate") && matches!(status, None | Some("running"))
}

/// Why an open turn waits in [`TurnState::Blocked`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockedCause {
    /// Waiting for tool or command approval.
    Permission,
    /// Waiting for an answer from the person.
    Question,
}

impl BlockedCause {
    /// Short label for the blocked cause of a `Needs you` agent.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Permission => "Permission",
            Self::Question => "Question",
        }
    }
}

/// The lifecycle hook source of an open [`TurnState::Blocked`] wait.
///
/// Terminal-state reconciliation checks this enum explicitly with no wildcard
/// arm so only prompt kinds with a positive screen parser in the conversation
/// reader can ever be cleared by the fallback.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockedKind {
    /// A tool permission prompt (`PermissionRequest` hook).
    PermissionRequest,
    /// An interactive question tool (`PreToolUse` for `AskUserQuestion` or
    /// `request_user_input`).
    QuestionTool,
    /// An MCP elicitation form (`Elicitation` hook), which the conversation
    /// reader does not parse.
    Elicitation,
    /// A prompt that no other hook announced (`Notification` hook), such as a
    /// permission prompt without numbers. The person answers it in the terminal.
    TerminalPrompt,
}

/// How the last turn of a session ended before the agent program was started
/// again with that session. A new launch knows nothing about that turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct RestingTurn {
    pub state: TurnState,
    pub since_millis: i64,
}

/// A matching Stop closes only its own prompt. Missing identifiers never
/// establish an unfinished turn, even if the terminal shows a spinner.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct TurnLedger {
    pub session_id: String,
    pub prompt_id: Option<String>,
    pub state: TurnState,
    pub updated_at_millis: i64,
    /// Timestamp of the event that entered [`Self::state`] for the current
    /// prompt, preserved across follow-up events that keep the same state.
    #[serde(default)]
    pub state_changed_at_millis: i64,
    pub ended_at_millis: Option<i64>,
    pub deliberate_exit: bool,
    pub generation: u64,
    /// The background work that the agent reported when its turn ended, so a
    /// panel whose agent still works in the background stays marked. The count
    /// leaves out every teammate agent and tasks that are not running.
    #[serde(default)]
    pub background_tasks: u32,
    /// Why the turn is currently in [`TurnState::Blocked`], when reported by a
    /// permission or question lifecycle event.
    #[serde(default)]
    pub blocked_cause: Option<BlockedCause>,
    /// Lifecycle source of the current [`TurnState::Blocked`] wait, when known
    /// and unambiguous across all pending blockers.
    #[serde(default)]
    pub blocked_kind: Option<BlockedKind>,
    /// Sanitized Git branch last reported by a hook event in this session.
    #[serde(default)]
    pub branch: Option<String>,
    /// Positive pull-request number last reported by a hook event in this session.
    #[serde(default)]
    pub pull_request: Option<u64>,
    /// Sanitized Git branch active when [`Self::pull_request`] was recorded.
    #[serde(default)]
    pub pull_request_branch: Option<String>,
    pub(super) pending_questions: Vec<String>,
    #[serde(default)]
    pub(super) pending_causes: Vec<(String, BlockedCause)>,
    #[serde(default)]
    pub(super) pending_kinds: Vec<(String, BlockedKind)>,
    pub(super) turn_closed: bool,
    /// Whether the closed [`TurnState::Interrupted`] turn was interrupted while
    /// at least one question or permission blocker was open. Preserves the
    /// suspend-race veto in [`super::RestartEvidence::classify`].
    #[serde(default)]
    pub(super) interrupted_while_blocked: bool,
    /// Whether the agent announced a queued prompt carrying the active turn's
    /// `prompt_id` while this turn was open.
    #[serde(default)]
    pub(super) queued_prompt: bool,
    /// The `prompt_id` of the immediately preceding turn in this session, kept
    /// so late events of that retired prompt cannot adopt a queued turn.
    #[serde(default)]
    pub(super) previous_prompt_id: Option<String>,
    /// The tool calls that `PreToolUse` announced in this turn and that have no
    /// `PostToolUse` yet, as `(tool_use_id, tool_name)`. Claude Code sends
    /// `PermissionRequest` without a `tool_use_id`; it is matched to a call here
    /// only when exactly one open call has the same tool name.
    #[serde(default)]
    pub(super) open_tool_uses: Vec<(String, String)>,
    /// Compact `tool_input` fingerprints for entries in [`Self::open_tool_uses`],
    /// stored as `(tool_use_id, fingerprint)` so parallel calls of the same tool
    /// can be correlated with an id-less `PermissionRequest`.
    #[serde(default)]
    pub(super) open_tool_input_fingerprints: Vec<(String, u64)>,
    #[serde(default = "legacy_stop_review")]
    pub(super) stop_review: StopReview,
    /// Carried over a restart of the agent program that keeps the session, until
    /// the next prompt. Attention shows it while [`Self::state`] is
    /// [`TurnState::Unknown`]; it is never evidence for a turn to continue.
    #[serde(default)]
    pub(super) resting: Option<RestingTurn>,
    /// How many times an event asked the person, over all turns of this record.
    /// It tells two requests of one wait apart and never goes down.
    #[serde(default)]
    pub(crate) requests: u64,
    /// When the last of [`Self::requests`] came.
    #[serde(default)]
    pub(crate) requested_at_millis: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum StopReview {
    #[default]
    Clear,
    PossibleContinuation,
    Vetoed,
}

fn legacy_stop_review() -> StopReview {
    // Older records cannot distinguish a completed turn from an earlier veto
    // subsequently overwritten by Stop. A fresh prompt supplies that boundary.
    StopReview::Vetoed
}

/// The open tool calls that one ledger keeps. An older call drops out first; a
/// dropped call only makes a later request without an ID stay uncorrelated.
const MAX_OPEN_TOOL_USES: usize = 64;

impl TurnLedger {
    /// Whether an event of this launch has advanced the ledger. A launch whose
    /// hooks never run keeps a record that answers `false`, and its panel keeps
    /// the state of its terminal screen.
    #[must_use]
    pub fn heard_an_event(&self) -> bool {
        self.updated_at_millis != 0
    }

    /// The turn that attention shows while this launch reported none: the end
    /// of the last turn before the agent program was started again.
    #[must_use]
    pub fn resting(&self) -> Option<RestingTurn> {
        self.resting.filter(|_| self.shown_state() == TurnState::Unknown)
    }

    /// What a new launch of the same session keeps from this ledger. An open
    /// turn ends with its program, so it leaves nothing.
    pub(super) fn rest(&self) -> Option<RestingTurn> {
        let since_millis = if self.state_changed_at_millis > 0 {
            self.state_changed_at_millis
        } else {
            self.updated_at_millis
        };
        match self.shown_state() {
            TurnState::Working | TurnState::Blocked => None,
            TurnState::Unknown if self.resting.is_some() => self.resting,
            state => (since_millis > 0).then_some(RestingTurn { state, since_millis }),
        }
    }

    /// Structured branch and pull-request metadata recorded in this ledger.
    #[must_use]
    pub fn git_facts(&self) -> RawSessionGitFacts {
        let mut pull_requests = SessionPullRequests::default();
        if let Some(num) = self.pull_request {
            pull_requests.record(
                None,
                num,
                self.pull_request_branch.as_deref(),
                None,
                PullRequestSource::Linked,
            );
        }
        RawSessionGitFacts {
            branch: self.branch.clone(),
            pull_request: self.pull_request.map(|num| (num, self.pull_request_branch.clone())),
            pull_requests,
            model_in_use: None,
            context_use: None,
            compaction_pace: None,
            instructions: None,
            tokens: None,
            tokens_complete: false,
        }
    }

    /// Why this turn waits in [`TurnState::Blocked`], when reported by a hook
    /// or title event.
    #[must_use]
    pub const fn blocked_cause(&self) -> Option<BlockedCause> {
        match self.state {
            TurnState::Blocked => self.blocked_cause,
            TurnState::Unknown
            | TurnState::Working
            | TurnState::Finished
            | TurnState::Interrupted
            | TurnState::Failed => None,
        }
    }

    /// Lifecycle source of the current [`TurnState::Blocked`] wait, or `None`
    /// when not blocked, unknown, or when multiple blocker kinds are open at
    /// once.
    #[must_use]
    pub fn blocked_kind(&self) -> Option<BlockedKind> {
        if self.state != TurnState::Blocked {
            return None;
        }
        if self.pending_kinds.is_empty() {
            return self.blocked_kind;
        }
        let first = self.pending_kinds[0].1;
        self.pending_kinds
            .iter()
            .all(|(_, kind)| *kind == first)
            .then_some(first)
    }

    /// Whether this blocked turn has more than one pending blocker or another
    /// open tool call running alongside the blocked call.
    ///
    /// Terminal-state reconciliation must not clear `Blocked` while another
    /// call of the same turn is still blocked or running.
    #[must_use]
    pub fn has_parallel_calls_while_blocked(&self) -> bool {
        if self.state != TurnState::Blocked {
            return false;
        }
        if self.pending_questions.len() > 1 {
            return true;
        }
        self.open_tool_uses
            .iter()
            .any(|(id, _)| !self.pending_questions.iter().any(|pending| pending == id))
    }

    /// Number of currently announced tool calls that have no `PostToolUse` yet.
    #[must_use]
    pub fn open_tool_use_count(&self) -> usize {
        self.open_tool_uses.len()
    }

    /// Whether the open turn reported nothing after its prompt. An answered
    /// permission has the same two times, so this is no proof of a new turn.
    pub(crate) fn has_only_its_prompt(&self) -> bool {
        self.state == TurnState::Working
            && self.open_tool_uses.is_empty()
            && !self.queued_prompt
            && self.updated_at_millis > 0
            && self.updated_at_millis == self.state_changed_at_millis
    }

    /// Whether this turn is the next one after the turn of `prompt_id`.
    pub(crate) fn follows_prompt(&self, prompt_id: Option<&str>) -> bool {
        self.prompt_id.as_deref() != prompt_id && self.previous_prompt_id.as_deref() == prompt_id
    }

    /// The single blocked tool call ID when this turn waits in
    /// [`TurnState::Blocked`] on one identified tool call.
    #[must_use]
    pub(super) fn blocked_tool_use_id(&self) -> Option<&str> {
        if self.state != TurnState::Blocked || self.pending_questions.len() != 1 {
            return None;
        }
        self.pending_questions
            .first()
            .map(String::as_str)
            .filter(|id| !id.is_empty())
    }

    fn has_open_turn(&self) -> bool {
        matches!(self.state, TurnState::Working | TurnState::Blocked) && !self.turn_closed
    }

    fn is_queued_turn_adoption_event(name: &str) -> bool {
        matches!(
            name,
            "PreToolUse"
                | "PostToolUse"
                | "PostToolUseFailure"
                | "PermissionRequest"
                | "Elicitation"
                | "ElicitationResult"
                | "Stop"
                | "StopFailure"
        )
    }

    fn can_adopt_queued_prompt(&self, event: &HookEvent) -> bool {
        if !self.has_open_turn()
            || !self.queued_prompt
            || event.from_subagent
            || !Self::is_queued_turn_adoption_event(event.hook_event_name.as_str())
        {
            return false;
        }
        let Some(id) = event.prompt_id.as_deref().filter(|id| !id.is_empty()) else {
            return false;
        };
        self.prompt_id.is_some()
            && self.prompt_id.as_deref() != Some(id)
            && self.previous_prompt_id.as_deref() != Some(id)
    }

    /// Whether `event` belongs to this ledger's current session or legitimately
    /// starts a replacement session inside the same authenticated panel launch.
    #[must_use]
    pub(super) fn accepts_session(&self, event: &HookEvent) -> bool {
        if event.session_id.is_empty() {
            return false;
        }
        if self.session_id.is_empty() || self.session_id == event.session_id {
            return true;
        }
        match event.hook_event_name.as_str() {
            "SessionStart" => {
                matches!(event.source.as_deref(), Some("clear" | "compact" | "resume"))
                    || self.ended_at_millis.is_some()
                    || (!self.has_open_turn() && event.from_interactive_session)
            }
            "UserPromptSubmit" => self.deliberate_exit || (!self.has_open_turn() && event.from_interactive_session),
            "SessionEnd" => self.deliberate_exit,
            _ => false,
        }
    }

    /// Apply one event from the owning session. Unsupported events and stale
    /// prompt events cannot clear a permission/question blocker.
    pub fn apply(&mut self, event: &HookEvent, now_millis: i64) {
        if !self.accepts_session(event) {
            return;
        }
        if now_millis < self.updated_at_millis {
            self.state = TurnState::Unknown;
            self.state_changed_at_millis = 0;
            self.blocked_cause = None;
            self.blocked_kind = None;
            self.pending_causes.clear();
            self.pending_kinds.clear();
            self.queued_prompt = false;
            return;
        }
        let prev = (self.generation, self.shown_state(), self.background_tasks > 0);
        let requests = self.requests;
        let mut is_new_prompt = false;
        let session_changed = !self.session_id.is_empty() && self.session_id != event.session_id;
        if session_changed {
            self.reset_for_session(&event.session_id);
        } else {
            self.session_id.clone_from(&event.session_id);
        }
        match event.hook_event_name.as_str() {
            "SessionStart" if session_changed => {}
            "SessionStart" if event.source.as_deref() != Some("compact") => {
                let resting = self.rest().filter(|_| event.source.as_deref() != Some("clear"));
                let session_id = std::mem::take(&mut self.session_id);
                self.reset_for_session(&session_id);
                self.resting = resting;
            }
            "SessionStart" => return,
            "UserPromptSubmit" => {
                let incoming_id = event.prompt_id.as_deref().filter(|id| !id.is_empty());
                if self.has_open_turn() && self.prompt_id.is_some() && self.prompt_id.as_deref() == incoming_id {
                    self.queued_prompt = true;
                } else {
                    self.begin_prompt(event.prompt_id.as_deref());
                    is_new_prompt = true;
                }
            }
            "SessionEnd" => {
                self.ended_at_millis = Some(now_millis);
                self.deliberate_exit |= event.reason.as_deref() != Some("other");
            }
            _ => {
                let adopted_queued_prompt = self.can_adopt_queued_prompt(event);
                if adopted_queued_prompt {
                    self.begin_prompt(event.prompt_id.as_deref());
                    is_new_prompt = true;
                }
                if self.prompt_id.is_none() || self.prompt_id != event.prompt_id {
                    return;
                }
                if !self.apply_turn_event(event, adopted_queued_prompt) {
                    return;
                }
            }
        }
        if self.requests != requests {
            self.requested_at_millis = now_millis;
        }
        self.apply_git_metadata(event);
        self.record_timestamp(prev, is_new_prompt, now_millis);
    }

    fn apply_turn_event(&mut self, event: &HookEvent, adopted_queued_prompt: bool) -> bool {
        match event.hook_event_name.as_str() {
            "Stop" => {
                if self.stop_review != StopReview::Vetoed {
                    self.stop_review = StopReview::Clear;
                }
                self.background_tasks = event.background_tasks.unwrap_or(0);
                self.close_turn(TurnState::Finished);
            }
            "StopFailure" => {
                self.stop_review = StopReview::Vetoed;
                self.background_tasks = 0;
                self.close_turn(TurnState::Failed);
            }
            "Interrupt" => {
                self.stop_review = StopReview::Vetoed;
                if !self.turn_closed {
                    self.interrupted_while_blocked = !self.pending_questions.is_empty();
                    self.close_turn(TurnState::Interrupted);
                }
            }
            "PreToolUse" | "PostToolUse" | "PostToolUseFailure" | "PermissionRequest" | "Elicitation"
            | "ElicitationResult"
                if self.state == TurnState::Finished =>
            {
                if event.from_subagent {
                    return false;
                }
                // Another Stop hook may have continued the turn. Late events
                // cannot prove that, so keep completion as an automatic veto.
                if self.stop_review != StopReview::Vetoed {
                    self.stop_review = StopReview::PossibleContinuation;
                }
            }
            _ if self.turn_closed => return false,
            "PermissionRequest" if event.reviewed_by_agent => {}
            "PermissionRequest" => self.block_on_permission(event),
            "Notification" => return self.block_on_notification(event),
            "Elicitation" => self.block_on(
                event.tool_use_id.as_deref(),
                BlockedCause::Question,
                BlockedKind::Elicitation,
            ),
            "PreToolUse"
                if matches!(
                    event.tool_name.as_deref(),
                    Some("AskUserQuestion" | "request_user_input")
                ) =>
            {
                self.remember_tool_use(event);
                self.block_on(
                    event.tool_use_id.as_deref(),
                    BlockedCause::Question,
                    BlockedKind::QuestionTool,
                );
            }
            "PreToolUse" => {
                self.remember_tool_use(event);
                return adopted_queued_prompt;
            }
            "PostToolUse" | "ElicitationResult" => self.finish_tool_use(event),
            "PostToolUseFailure" => self.fail_tool_use(event),
            _ => return false,
        }
        true
    }

    fn begin_prompt(&mut self, prompt_id: Option<&str>) {
        let next_prompt_id = prompt_id.filter(|id| !id.is_empty()).map(str::to_owned);
        if self.prompt_id != next_prompt_id
            && let Some(old_prompt_id) = self.prompt_id.take()
        {
            self.previous_prompt_id = Some(old_prompt_id);
        }
        self.prompt_id = next_prompt_id;
        self.state = if self.prompt_id.is_some() {
            TurnState::Working
        } else {
            TurnState::Unknown
        };
        self.pending_questions.clear();
        self.pending_causes.clear();
        self.pending_kinds.clear();
        self.open_tool_uses.clear();
        self.open_tool_input_fingerprints.clear();
        self.blocked_cause = None;
        self.blocked_kind = None;
        self.ended_at_millis = None;
        self.deliberate_exit = false;
        self.turn_closed = false;
        self.interrupted_while_blocked = false;
        self.queued_prompt = false;
        self.stop_review = StopReview::Clear;
        self.background_tasks = 0;
        self.resting = None;
    }

    fn apply_git_metadata(&mut self, event: &HookEvent) {
        let event_branch = event.git_branch.as_deref().and_then(clean_branch_name);
        if let Some(branch) = &event_branch {
            self.branch = Some(branch.clone());
        }
        if let Some(pr) = event.pull_request.filter(|&n| n > 0) {
            self.pull_request = Some(pr);
            if let Some(branch) = event_branch.or_else(|| self.branch.clone()) {
                self.pull_request_branch = Some(branch);
            }
        }
    }

    fn record_timestamp(&mut self, prev: (u64, TurnState, bool), is_new_prompt: bool, now_millis: i64) {
        let bg_changed = self.state == TurnState::Finished && (self.background_tasks > 0) != prev.2;
        if self.shown_state() != prev.1
            || self.generation != prev.0
            || is_new_prompt
            || bg_changed
            || self.state_changed_at_millis == 0
        {
            self.state_changed_at_millis = now_millis;
        }
        self.updated_at_millis = now_millis;
    }

    fn remember_tool_use(&mut self, event: &HookEvent) {
        let (Some(id), Some(tool)) = (event.tool_use_id.as_ref().filter(|id| !id.is_empty()), &event.tool_name) else {
            return;
        };
        if self.open_tool_uses.iter().any(|(open, _)| open == id) {
            return;
        }
        if self.open_tool_uses.len() >= MAX_OPEN_TOOL_USES {
            let (evicted_id, _) = self.open_tool_uses.remove(0);
            self.open_tool_input_fingerprints
                .retain(|(open, _)| open != &evicted_id);
        }
        self.open_tool_uses.push((id.clone(), tool.clone()));
        if let Some(fingerprint) = event.tool_input_fingerprint {
            if self.open_tool_input_fingerprints.len() >= MAX_OPEN_TOOL_USES {
                self.open_tool_input_fingerprints.remove(0);
            }
            self.open_tool_input_fingerprints.push((id.clone(), fingerprint));
        }
    }

    fn finish_tool_use(&mut self, event: &HookEvent) {
        if let Some(id) = event.tool_use_id.as_deref().filter(|id| !id.is_empty()) {
            self.open_tool_uses.retain(|(open, _)| open != id);
            self.open_tool_input_fingerprints.retain(|(open, _)| open != id);
        }
        self.resolve_blocker(event.tool_use_id.as_deref());
    }

    fn fail_tool_use(&mut self, event: &HookEvent) {
        self.finish_tool_use(event);
        if event.is_interrupt == Some(true) {
            self.stop_review = StopReview::Vetoed;
            self.close_turn(if self.pending_questions.is_empty() {
                TurnState::Interrupted
            } else {
                TurnState::Blocked
            });
        }
    }

    fn block_on_permission(&mut self, event: &HookEvent) {
        let id = self.permission_target(event);
        self.block_on(id.as_deref(), BlockedCause::Permission, BlockedKind::PermissionRequest);
    }

    /// The tool call that a `PermissionRequest` asks about: its own
    /// `tool_use_id`, or else the only open call of the same tool, or when
    /// multiple calls of that tool are open, the only one with a matching
    /// `tool_input` fingerprint.
    fn permission_target(&self, event: &HookEvent) -> Option<String> {
        if let Some(id) = event.tool_use_id.clone().filter(|id| !id.is_empty()) {
            return Some(id);
        }
        let tool = event.tool_name.as_deref()?;
        let mut matches = self.open_tool_uses.iter().filter(|(_, open)| open == tool);
        match (matches.next(), matches.next()) {
            (Some((id, _)), None) => Some(id.clone()),
            (Some(_), Some(_)) => {
                let fingerprint = event.tool_input_fingerprint?;
                let mut fp_matches = self.open_tool_uses.iter().filter(|(id, open)| {
                    open == tool
                        && self
                            .open_tool_input_fingerprints
                            .iter()
                            .any(|(fp_id, fp)| fp_id == id && *fp == fingerprint)
                });
                match (fp_matches.next(), fp_matches.next()) {
                    (Some((id, _)), None) => Some(id.clone()),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn resolve_blocker(&mut self, tool_use_id: Option<&str>) {
        let Some(id) = tool_use_id.filter(|id| !id.is_empty()) else {
            return;
        };
        let was_blocked = !self.pending_questions.is_empty();
        self.pending_questions.retain(|pending| pending != id);
        self.pending_causes.retain(|(pending, _)| pending != id);
        self.pending_kinds.retain(|(pending, _)| pending != id);
        if was_blocked && self.pending_questions.is_empty() && self.state == TurnState::Blocked {
            self.state = TurnState::Working;
            self.blocked_cause = None;
            self.blocked_kind = None;
        } else if self.state == TurnState::Blocked {
            self.blocked_cause = self.pending_causes.first().map(|(_, cause)| *cause);
            self.blocked_kind = self.unambiguous_pending_kind();
        }
    }

    pub(super) fn needs_stop_review(&self) -> bool {
        self.state == TurnState::Finished
            && self.stop_review == StopReview::PossibleContinuation
            && !self.deliberate_exit
    }

    /// The turn state that attention shows. Claude Code starts the turn for a
    /// message from another session without `UserPromptSubmit` and keeps the
    /// prompt ID of the turn before it, so the first sign of that turn is a
    /// tool event of the main agent after `Stop`. That turn shows as
    /// `Working` until the next `Stop`. `state` stays `Finished`, because a
    /// late event does not prove a turn that a restart can resume.
    #[must_use]
    pub fn shown_state(&self) -> TurnState {
        if self.needs_stop_review() {
            TurnState::Working
        } else {
            self.state
        }
    }

    pub(super) fn adopt_reconciled_session(&mut self, session_id: &str, now_millis: i64) {
        self.reset_for_session(session_id);
        self.updated_at_millis = now_millis.max(self.updated_at_millis).max(1);
        self.state_changed_at_millis = self.updated_at_millis;
    }

    fn reset_for_session(&mut self, session_id: &str) {
        self.generation = self.generation.saturating_add(1);
        session_id.clone_into(&mut self.session_id);
        self.prompt_id = None;
        self.pending_questions.clear();
        self.pending_causes.clear();
        self.pending_kinds.clear();
        self.open_tool_uses.clear();
        self.open_tool_input_fingerprints.clear();
        self.blocked_cause = None;
        self.blocked_kind = None;
        self.branch = None;
        self.pull_request = None;
        self.pull_request_branch = None;
        self.state = TurnState::Unknown;
        self.state_changed_at_millis = 0;
        self.ended_at_millis = None;
        self.deliberate_exit = false;
        self.turn_closed = false;
        self.interrupted_while_blocked = false;
        self.queued_prompt = false;
        self.previous_prompt_id = None;
        self.stop_review = StopReview::Clear;
        self.background_tasks = 0;
        self.resting = None;
    }

    fn close_turn(&mut self, state: TurnState) {
        self.turn_closed = true;
        self.state = state;
        self.queued_prompt = false;
        if state != TurnState::Blocked {
            self.pending_questions.clear();
            self.pending_causes.clear();
            self.pending_kinds.clear();
            self.open_tool_uses.clear();
            self.open_tool_input_fingerprints.clear();
            self.blocked_cause = None;
            self.blocked_kind = None;
        }
    }

    fn unambiguous_pending_kind(&self) -> Option<BlockedKind> {
        let first = self.pending_kinds.first()?.1;
        self.pending_kinds
            .iter()
            .all(|(_, kind)| *kind == first)
            .then_some(first)
    }

    fn block_on(&mut self, id: Option<&str>, cause: BlockedCause, kind: BlockedKind) {
        // An uncorrelated request remains blocked for the rest of the turn.
        let id = id.unwrap_or("").to_string();
        if !self.pending_questions.contains(&id) {
            self.pending_questions.push(id.clone());
        }
        if let Some((_, existing)) = self.pending_causes.iter_mut().find(|(pending, _)| pending == &id) {
            // The permission step of a question tool is still a question.
            if *existing != BlockedCause::Question {
                *existing = cause;
                self.requests = self.requests.saturating_add(1);
            }
        } else {
            self.pending_causes.push((id.clone(), cause));
            self.requests = self.requests.saturating_add(1);
        }
        if let Some((_, existing)) = self.pending_kinds.iter_mut().find(|(pending, _)| pending == &id) {
            if matches!(*existing, BlockedKind::PermissionRequest | BlockedKind::TerminalPrompt) {
                *existing = kind;
            }
        } else {
            self.pending_kinds.push((id, kind));
        }
        self.state = TurnState::Blocked;
        self.blocked_cause = self.pending_causes.first().map(|(_, c)| *c).or(Some(cause));
        self.blocked_kind = self.unambiguous_pending_kind();
    }
}

#[cfg(test)]
mod recorded_sequences;

#[cfg(test)]
mod tests {
    use super::*;

    fn event(name: &str, prompt: Option<&str>) -> HookEvent {
        HookEvent {
            session_id: "session".into(),
            prompt_id: prompt.map(str::to_owned),
            hook_event_name: name.into(),
            ..HookEvent::default()
        }
    }

    #[test]
    fn a_stop_keeps_the_background_work_that_the_agent_reported() {
        let mut ledger = TurnLedger::default();
        assert!(!ledger.heard_an_event());
        ledger.apply(&event("UserPromptSubmit", Some("p")), 1);
        assert!(ledger.heard_an_event());
        let mut stop = event("Stop", Some("p"));
        stop.background_tasks = Some(2);
        ledger.apply(&stop, 2);
        assert_eq!(ledger.state, TurnState::Finished);
        assert_eq!(ledger.background_tasks, 2);
        ledger.apply(&event("UserPromptSubmit", Some("q")), 3);
        assert_eq!(ledger.background_tasks, 0);
        let parsed: HookEvent = serde_json::from_value(serde_json::json!({
            "session_id": "session",
            "prompt_id": "q",
            "hook_event_name": "Stop",
            "background_tasks": [{"id": "bg-1"}, {"id": "bg-2"}],
            "tool_name": {"unexpected": true}
        }))
        .expect("list of tasks");
        assert_eq!(parsed.background_tasks, Some(2));
        assert_eq!(parsed.tool_name, None);
    }

    #[test]
    fn background_count_excludes_idle_teammates_and_non_running_tasks() {
        let stop_with = |tasks: serde_json::Value| -> HookEvent {
            serde_json::from_value(serde_json::json!({
                "session_id": "session",
                "prompt_id": "p",
                "hook_event_name": "Stop",
                "background_tasks": tasks
            }))
            .expect("stop event")
        };

        let shell = stop_with(serde_json::json!([{
            "id": "bsm0pxqsj",
            "type": "shell",
            "status": "running",
            "description": "Sleep 40 seconds then echo done",
            "command": "sleep 40; echo done"
        }]));
        assert_eq!(shell.background_tasks, Some(1));

        let teammate = stop_with(serde_json::json!([{
            "id": "tjak17tad",
            "type": "teammate",
            "status": "running",
            "description": "Wait for orders"
        }]));
        assert_eq!(teammate.background_tasks, Some(0));

        let mut ledger = TurnLedger::default();
        ledger.apply(&event("UserPromptSubmit", Some("p")), 1);
        ledger.apply(&teammate, 2);
        assert_eq!(ledger.state, TurnState::Finished);
        assert_eq!(ledger.background_tasks, 0);

        let mixed = stop_with(serde_json::json!([
            {"id": "t1", "type": "teammate", "status": "running", "description": "Wait"},
            {"id": "s1", "type": "shell", "status": "running", "command": "sleep 10"},
            {"id": "s2", "type": "shell", "status": "completed", "command": "echo ok"},
            {"id": "a1", "type": "agent", "status": "running"}
        ]));
        assert_eq!(mixed.background_tasks, Some(2));

        let non_object_and_malformed = stop_with(serde_json::json!([
            "bare-task",
            {"id": "bad", "type": 123, "status": {"unexpected": true}}
        ]));
        assert_eq!(non_object_and_malformed.background_tasks, Some(2));
    }

    #[test]
    fn completed_and_missing_prompt_ids_cannot_prove_work() {
        let mut ledger = TurnLedger::default();
        ledger.apply(&event("UserPromptSubmit", None), 1);
        assert_eq!(ledger.state, TurnState::Unknown);
        ledger.apply(&event("UserPromptSubmit", Some("new")), 2);
        ledger.apply(&event("Stop", Some("old")), 3);
        assert_eq!(ledger.state, TurnState::Working);
        ledger.apply(&event("Stop", Some("new")), 4);
        assert_eq!(ledger.state, TurnState::Finished);
    }

    #[test]
    fn concurrent_permissions_need_matching_results() {
        let mut ledger = TurnLedger::default();
        ledger.apply(&event("UserPromptSubmit", Some("p")), 1);
        for id in ["a", "b"] {
            let mut request = event("PermissionRequest", Some("p"));
            request.tool_use_id = Some(id.into());
            ledger.apply(&request, 2);
        }
        let mut result = event("PostToolUse", Some("p"));
        for (id, expected) in [
            ("unrelated", TurnState::Blocked),
            ("a", TurnState::Blocked),
            ("b", TurnState::Working),
        ] {
            result.tool_use_id = Some(id.into());
            ledger.apply(&result, 3);
            assert_eq!(ledger.state, expected);
        }
    }

    #[test]
    fn a_permission_without_an_id_follows_the_announced_tool_call() {
        let mut ledger = TurnLedger::default();
        ledger.apply(&event("UserPromptSubmit", Some("p")), 1);
        let tool = |name: &str, tool: &str, id: Option<&str>| HookEvent {
            tool_name: Some(tool.into()),
            tool_use_id: id.map(Into::into),
            ..event(name, Some("p"))
        };
        ledger.apply(&tool("PreToolUse", "AskUserQuestion", Some("q1")), 2);
        ledger.apply(&tool("PermissionRequest", "AskUserQuestion", None), 3);
        assert_eq!(ledger.blocked_cause(), Some(BlockedCause::Question));
        ledger.apply(&tool("PostToolUse", "AskUserQuestion", Some("q1")), 4);
        assert_eq!(ledger.state, TurnState::Working);
        ledger.apply(&tool("PreToolUse", "Bash", Some("b1")), 5);
        assert_eq!(ledger.state, TurnState::Working);
        ledger.apply(&tool("PermissionRequest", "Bash", None), 6);
        assert_eq!(ledger.blocked_cause(), Some(BlockedCause::Permission));
        assert_eq!(ledger.state_changed_at_millis, 6);
        ledger.apply(&tool("PostToolUse", "Bash", Some("b1")), 7);
        assert_eq!(ledger.state, TurnState::Working);
        assert_eq!(ledger.state_changed_at_millis, 7);
        ledger.apply(&tool("PermissionRequest", "Read", None), 8);
        ledger.apply(&tool("PostToolUse", "Read", Some("r1")), 9);
        assert_eq!(
            ledger.state,
            TurnState::Blocked,
            "a request for another tool stays uncorrelated"
        );
    }

    #[test]
    fn a_permission_without_an_id_stays_uncorrelated_for_parallel_calls_of_one_tool() {
        let mut ledger = TurnLedger::default();
        ledger.apply(&event("UserPromptSubmit", Some("p")), 1);
        let tool = |name: &str, id: Option<&str>| HookEvent {
            tool_name: Some("Read".into()),
            tool_use_id: id.map(Into::into),
            ..event(name, Some("p"))
        };
        ledger.apply(&tool("PreToolUse", Some("r1")), 2);
        ledger.apply(&tool("PreToolUse", Some("r2")), 3);
        ledger.apply(&tool("PermissionRequest", None), 4);
        ledger.apply(&tool("PostToolUse", Some("r2")), 5);
        assert_eq!(ledger.state, TurnState::Blocked);
        assert_eq!(ledger.blocked_cause(), Some(BlockedCause::Permission));
        ledger.apply(&tool("PostToolUse", Some("r1")), 6);
        assert_eq!(
            ledger.state,
            TurnState::Blocked,
            "the uncorrelated request lasts for the turn"
        );
        ledger.apply(&event("UserPromptSubmit", Some("q")), 7);
        let next = |name: &str, id: Option<&str>| HookEvent {
            prompt_id: Some("q".into()),
            ..tool(name, id)
        };
        ledger.apply(&next("PreToolUse", Some("r3")), 8);
        ledger.apply(&next("PostToolUse", Some("r3")), 9);
        ledger.apply(&next("PreToolUse", Some("r4")), 10);
        ledger.apply(&next("PermissionRequest", None), 11);
        ledger.apply(&next("PostToolUse", Some("r4")), 12);
        assert_eq!(
            ledger.state,
            TurnState::Working,
            "a finished call is no longer a candidate"
        );
    }

    #[test]
    fn uncorrelated_questions_and_failures_remain_blocked() {
        let mut ledger = TurnLedger::default();
        ledger.apply(&event("UserPromptSubmit", Some("p")), 1);
        ledger.apply(&event("Elicitation", Some("p")), 2);
        ledger.apply(&event("ElicitationResult", Some("p")), 3);
        let mut empty_result = event("ElicitationResult", Some("p"));
        empty_result.tool_use_id = Some(String::new());
        ledger.apply(&empty_result, 3);
        assert_eq!(ledger.state, TurnState::Blocked);
        ledger.apply(&event("UserPromptSubmit", Some("q")), 4);
        ledger.apply(&event("StopFailure", Some("q")), 5);
        ledger.apply(&event("PostToolUse", Some("q")), 6);
        assert_eq!(ledger.state, TurnState::Failed);
    }

    #[test]
    fn late_tool_events_cannot_reopen_a_closed_turn() {
        for (end, expected) in [
            ("Stop", TurnState::Finished),
            ("Interrupt", TurnState::Interrupted),
            ("StopFailure", TurnState::Failed),
        ] {
            let mut ledger = TurnLedger::default();
            ledger.apply(&event("UserPromptSubmit", Some("p")), 1);
            let mut request = event("PermissionRequest", Some("p"));
            request.tool_use_id = Some("tool".into());
            ledger.apply(&request, 2);
            ledger.apply(&event(end, Some("p")), 3);
            ledger.apply(&request, 4);
            request.hook_event_name = "PostToolUse".into();
            ledger.apply(&request, 5);
            assert_eq!(ledger.state, expected);
        }
    }

    #[test]
    fn completion_or_failure_after_interrupt_remains_a_resume_veto() {
        for (end, expected) in [("Stop", TurnState::Finished), ("StopFailure", TurnState::Failed)] {
            let mut ledger = TurnLedger::default();
            ledger.apply(&event("UserPromptSubmit", Some("p")), 1);
            ledger.apply(&event("Interrupt", Some("p")), 2);
            ledger.apply(&event(end, Some("p")), 3);
            ledger.apply(&event("Interrupt", Some("p")), 4);
            assert_eq!(ledger.state, expected);
        }
    }

    #[test]
    fn interrupt_closes_the_turn_and_remembers_the_open_question() {
        let mut ledger = TurnLedger::default();
        ledger.apply(&event("UserPromptSubmit", Some("p")), 1);
        let mut request = event("PermissionRequest", Some("p"));
        request.tool_use_id = Some("question".into());
        ledger.apply(&request, 2);
        ledger.apply(&event("Interrupt", Some("p")), 3);
        assert_eq!(ledger.state, TurnState::Interrupted);
        assert!(ledger.interrupted_while_blocked);
        assert!(ledger.pending_questions.is_empty());
        let after_interrupt = ledger.clone();
        request.hook_event_name = "PostToolUse".into();
        ledger.apply(&request, 4);
        assert_eq!(ledger, after_interrupt);
    }

    #[test]
    fn deliberate_exit_and_reopening_invalidate_a_handoff() {
        let mut ledger = TurnLedger::default();
        ledger.apply(&event("SessionStart", None), 1);
        ledger.apply(&event("UserPromptSubmit", Some("p")), 2);
        let mut end = event("SessionEnd", Some("p"));
        end.reason = Some("prompt_input_exit".into());
        ledger.apply(&end, 3);
        assert!(ledger.deliberate_exit);
        assert_eq!(ledger.ended_at_millis, Some(3));
        ledger.apply(&event("SessionStart", None), 4);
        assert_eq!(ledger.generation, 2);
        assert_eq!(ledger.state, TurnState::Unknown);
        assert!(ledger.prompt_id.is_none());
    }

    #[test]
    fn post_stop_activity_is_only_ambiguity_and_requires_the_same_prompt() {
        let mut ledger = TurnLedger::default();
        ledger.apply(&event("UserPromptSubmit", Some("p")), 1);
        ledger.apply(&event("Stop", Some("p")), 2);
        for prompt in [None, Some("old")] {
            ledger.apply(&event("PreToolUse", prompt), 3);
            assert!(!ledger.needs_stop_review());
        }
        assert_eq!(ledger.shown_state(), TurnState::Finished);
        ledger.apply(&event("PreToolUse", Some("p")), 4);
        assert_eq!(ledger.state, TurnState::Finished);
        assert!(ledger.needs_stop_review());
        assert_eq!(ledger.shown_state(), TurnState::Working);
        assert_eq!(ledger.state_changed_at_millis, 4);
        ledger.apply(&event("Stop", Some("p")), 5);
        assert!(!ledger.needs_stop_review());
        assert_eq!(ledger.shown_state(), TurnState::Finished);
        assert_eq!(ledger.state_changed_at_millis, 5);
    }

    #[test]
    fn legacy_completed_records_require_a_fresh_turn_before_stop_review() {
        assert_eq!(TurnLedger::default().stop_review, StopReview::Clear);
        let mut ledger: TurnLedger = serde_json::from_value(serde_json::json!({
            "session_id": "session", "prompt_id": "p", "state": "finished",
            "updated_at_millis": 1, "turn_closed": true
        }))
        .expect("legacy record");
        ledger.apply(&event("PreToolUse", Some("p")), 2);
        assert_eq!(ledger.stop_review, StopReview::Vetoed);
        assert!(!ledger.needs_stop_review());
        ledger.apply(&event("UserPromptSubmit", Some("new")), 3);
        ledger.apply(&event("Stop", Some("new")), 4);
        ledger.apply(&event("PreToolUse", Some("new")), 5);
        assert!(ledger.needs_stop_review());
    }

    #[test]
    fn interruption_failure_and_deliberate_exit_veto_later_stop_activity() {
        for veto in ["Interrupt", "StopFailure", "SessionEnd"] {
            for reset in ["UserPromptSubmit", "SessionStart"] {
                let mut ledger = TurnLedger::default();
                for (index, name) in ["UserPromptSubmit", "Stop", "PreToolUse", veto, "Stop", "PostToolUse"]
                    .into_iter()
                    .enumerate()
                {
                    ledger.apply(&event(name, Some("p")), i64::try_from(index).expect("index"));
                }
                let mut end = event("SessionEnd", Some("p"));
                end.reason = Some("other".into());
                ledger.apply(&end, 7);
                assert_eq!(ledger.state, TurnState::Finished);
                assert!(!ledger.needs_stop_review());
                ledger.apply(&event(reset, Some("new")), 8);
                assert_eq!(ledger.stop_review, StopReview::Clear);
                assert!(!ledger.deliberate_exit);
            }
        }
    }

    #[test]
    fn clear_session_rollover_resets_ledger_and_rejects_active_turn_hijack() {
        let mut ledger = TurnLedger::default();
        ledger.apply(&event("SessionStart", None), 1);
        ledger.apply(&event("UserPromptSubmit", Some("p1")), 2);

        // An unrelated startup or stop from another session cannot hijack an active turn.
        let mut foreign = event("SessionStart", None);
        foreign.session_id = "foreign".into();
        foreign.source = Some("startup".into());
        assert!(!ledger.accepts_session(&foreign));
        ledger.apply(&foreign, 3);
        assert_eq!(ledger.session_id, "session");
        assert_eq!(ledger.state, TurnState::Working);

        // /clear closes the old session and opens a fresh session in the same launch.
        let mut clear_end = event("SessionEnd", Some("p1"));
        clear_end.reason = Some("clear".into());
        ledger.apply(&clear_end, 4);
        assert!(ledger.deliberate_exit);
        assert_eq!(ledger.ended_at_millis, Some(4));

        let mut clear_start = event("SessionStart", None);
        clear_start.session_id = "session-2".into();
        clear_start.source = Some("clear".into());
        assert!(ledger.accepts_session(&clear_start));
        ledger.apply(&clear_start, 5);
        assert_eq!(ledger.session_id, "session-2");
        assert_eq!(ledger.generation, 2);
        assert_eq!(ledger.state, TurnState::Unknown);
        assert!(ledger.prompt_id.is_none());
        assert!(!ledger.deliberate_exit);
        assert!(ledger.ended_at_millis.is_none());

        // Even if SessionStart is skipped after a deliberate exit, the next prompt adopts the new session.
        let mut clear_end_2 = event("SessionEnd", None);
        clear_end_2.session_id = "session-2".into();
        clear_end_2.reason = Some("clear".into());
        ledger.apply(&clear_end_2, 6);
        let mut next_prompt = event("UserPromptSubmit", Some("p3"));
        next_prompt.session_id = "session-3".into();
        assert!(ledger.accepts_session(&next_prompt));
        ledger.apply(&next_prompt, 7);
        assert_eq!(ledger.session_id, "session-3");
        assert_eq!(ledger.generation, 3);
        assert_eq!(ledger.state, TurnState::Working);
        assert_eq!(ledger.prompt_id.as_deref(), Some("p3"));
    }

    #[test]
    fn resume_and_compact_rollover_reset_unclosed_turns_and_live_reconcile_advances_ledger() {
        let mut ledger = TurnLedger::default();
        ledger.apply(&event("SessionStart", None), 1);
        ledger.apply(&event("UserPromptSubmit", Some("p1")), 2);
        assert_eq!(ledger.state, TurnState::Working);

        // Pressing Esc in Claude TUI emits no Stop hook; /resume still rolls over cleanly.
        let mut resume_start = event("SessionStart", None);
        resume_start.session_id = "session-resumed".into();
        resume_start.source = Some("resume".into());
        assert!(ledger.accepts_session(&resume_start));
        ledger.apply(&resume_start, 3);
        assert_eq!(ledger.session_id, "session-resumed");
        assert_eq!(ledger.state, TurnState::Unknown);
        assert!(ledger.prompt_id.is_none());
        assert_eq!(ledger.generation, 2);

        let mut compact_start = event("SessionStart", None);
        compact_start.session_id = "session-compacted".into();
        compact_start.source = Some("compact".into());
        ledger.apply(&compact_start, 4);
        assert_eq!(ledger.session_id, "session-compacted");
        assert_eq!(ledger.generation, 3);

        ledger.adopt_reconciled_session("session-from-pid", 10);
        assert_eq!(ledger.session_id, "session-from-pid");
        assert_eq!(ledger.updated_at_millis, 10);
        assert_eq!(ledger.generation, 4);
    }

    #[test]
    fn blocked_cause_distinguishes_permissions_questions_and_failed_turns() {
        let with_id = |name: &str, id: &str| {
            let mut ev = event(name, Some("p"));
            ev.tool_use_id = Some(id.into());
            ev
        };
        let mut ledger = TurnLedger::default();
        ledger.apply(&event("UserPromptSubmit", Some("p")), 1);
        assert_eq!(ledger.blocked_cause(), None);

        ledger.apply(&with_id("PermissionRequest", "perm-1"), 2);
        assert_eq!(
            (ledger.state, ledger.blocked_cause(), ledger.blocked_kind()),
            (
                TurnState::Blocked,
                Some(BlockedCause::Permission),
                Some(BlockedKind::PermissionRequest),
            )
        );
        assert_eq!(BlockedCause::Permission.word(), "Permission");

        ledger.apply(&with_id("Elicitation", "ask-1"), 3);
        assert_eq!(ledger.blocked_cause(), Some(BlockedCause::Permission));
        assert_eq!(ledger.blocked_kind(), None);

        ledger.apply(&with_id("PostToolUse", "perm-1"), 4);
        assert_eq!(
            (ledger.state, ledger.blocked_cause(), ledger.blocked_kind()),
            (
                TurnState::Blocked,
                Some(BlockedCause::Question),
                Some(BlockedKind::Elicitation),
            )
        );
        assert_eq!(BlockedCause::Question.word(), "Question");

        ledger.apply(&with_id("ElicitationResult", "ask-1"), 5);
        assert_eq!(
            (ledger.state, ledger.blocked_cause(), ledger.blocked_kind()),
            (TurnState::Working, None, None)
        );

        for (index, tool_name) in ["AskUserQuestion", "request_user_input"].into_iter().enumerate() {
            let at = 6 + i64::try_from(index).expect("index") * 2;
            let mut ask_tool = with_id("PreToolUse", &format!("id-{tool_name}"));
            ask_tool.tool_name = Some(tool_name.into());
            ledger.apply(&ask_tool, at);
            assert_eq!(ledger.blocked_cause(), Some(BlockedCause::Question), "{tool_name}");
            assert_eq!(ledger.blocked_kind(), Some(BlockedKind::QuestionTool), "{tool_name}");
            ledger.apply(&with_id("PostToolUse", &format!("id-{tool_name}")), at + 1);
            assert_eq!(ledger.blocked_cause(), None);
            assert_eq!(ledger.blocked_kind(), None);
        }

        ledger.apply(&event("StopFailure", Some("p")), 12);
        assert_eq!((ledger.state, ledger.blocked_cause()), (TurnState::Failed, None));
    }

    #[test]
    fn ledger_tracks_branch_and_pull_request_without_resetting_state_timestamp_and_clears_on_rollover() {
        let mut ledger = TurnLedger::default();
        let start: HookEvent = serde_json::from_str(
            r#"{"session_id":"session","prompt_id":"p1","hook_event_name":"UserPromptSubmit","gitBranch":"feat/pr-row"}"#,
        )
        .expect("start");
        ledger.apply(&start, 100);
        assert_eq!(
            (ledger.state_changed_at_millis, ledger.branch.as_deref()),
            (100, Some("feat/pr-row"))
        );

        let post: HookEvent = serde_json::from_str(
            r#"{"session_id":"session","prompt_id":"p1","hook_event_name":"PostToolUse","tool_use_id":"t1","prUrl":"https://github.com/peters/horizon/pull/142"}"#,
        )
        .expect("post");
        ledger.apply(&post, 250);
        assert_eq!(
            (
                ledger.state_changed_at_millis,
                ledger.pull_request,
                ledger.pull_request_branch.as_deref()
            ),
            (100, Some(142), Some("feat/pr-row"))
        );

        let mut clear = event("SessionStart", None);
        clear.session_id = "session-2".into();
        clear.source = Some("clear".into());
        ledger.apply(&clear, 300);
        assert_eq!(ledger.git_facts(), RawSessionGitFacts::default());
    }

    #[test]
    fn blocked_tool_use_id_returns_single_identified_blocker_only() {
        let mut ledger = TurnLedger::default();
        ledger.apply(&event("UserPromptSubmit", Some("p")), 1);
        assert_eq!(ledger.blocked_tool_use_id(), None);

        let mut req1 = event("PermissionRequest", Some("p"));
        req1.tool_use_id = Some("tu-1".into());
        ledger.apply(&req1, 2);
        assert_eq!(ledger.blocked_tool_use_id(), Some("tu-1"));

        let mut req2 = event("PermissionRequest", Some("p"));
        req2.tool_use_id = Some("tu-2".into());
        ledger.apply(&req2, 3);
        assert_eq!(ledger.blocked_tool_use_id(), None);

        let mut post1 = event("PostToolUse", Some("p"));
        post1.tool_use_id = Some("tu-1".into());
        ledger.apply(&post1, 4);
        assert_eq!(ledger.blocked_tool_use_id(), Some("tu-2"));

        let mut post2 = event("PostToolUse", Some("p"));
        post2.tool_use_id = Some("tu-2".into());
        ledger.apply(&post2, 5);
        assert_eq!(ledger.blocked_tool_use_id(), None);
    }

    #[test]
    fn post_tool_use_failure_interrupt_clears_cancelled_question_and_stopped_bash() {
        // Case 1: AskUserQuestion cancelled with Esc emits PostToolUseFailure with is_interrupt: true.
        let mut ledger = TurnLedger::default();
        ledger.apply(&event("UserPromptSubmit", Some("p1")), 10);
        let pre_ask: HookEvent = serde_json::from_value(serde_json::json!({
            "session_id": "session",
            "prompt_id": "p1",
            "hook_event_name": "PreToolUse",
            "tool_name": "AskUserQuestion",
            "tool_use_id": "ask-1"
        }))
        .expect("pre ask");
        ledger.apply(&pre_ask, 20);
        assert_eq!(
            (ledger.state, ledger.blocked_cause()),
            (TurnState::Blocked, Some(BlockedCause::Question))
        );

        let fail_ask: HookEvent = serde_json::from_value(serde_json::json!({
            "session_id": "session",
            "prompt_id": "p1",
            "hook_event_name": "PostToolUseFailure",
            "tool_name": "AskUserQuestion",
            "tool_use_id": "ask-1",
            "is_interrupt": true
        }))
        .expect("fail ask");
        ledger.apply(&fail_ask, 30);
        assert_eq!((ledger.state, ledger.blocked_cause()), (TurnState::Interrupted, None));
        assert_eq!(ledger.stop_review, StopReview::Vetoed);
        assert!(ledger.pending_questions.is_empty());

        // A new question after the cancelled one enters Blocked again.
        ledger.apply(&event("UserPromptSubmit", Some("p2")), 40);
        assert_eq!(ledger.state, TurnState::Working);
        let pre_ask_2: HookEvent = serde_json::from_value(serde_json::json!({
            "session_id": "session",
            "prompt_id": "p2",
            "hook_event_name": "PreToolUse",
            "tool_name": "AskUserQuestion",
            "tool_use_id": "ask-2"
        }))
        .expect("pre ask 2");
        ledger.apply(&pre_ask_2, 50);
        assert_eq!(
            (ledger.state, ledger.blocked_cause()),
            (TurnState::Blocked, Some(BlockedCause::Question))
        );

        // Case 2: Running Bash tool stopped with Esc emits PostToolUseFailure with is_interrupt: true.
        let mut bash_ledger = TurnLedger::default();
        bash_ledger.apply(&event("UserPromptSubmit", Some("p3")), 100);
        let pre_bash: HookEvent = serde_json::from_value(serde_json::json!({
            "session_id": "session",
            "prompt_id": "p3",
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_use_id": "bash-1"
        }))
        .expect("pre bash");
        bash_ledger.apply(&pre_bash, 110);
        assert_eq!(bash_ledger.state, TurnState::Working);

        let fail_bash: HookEvent = serde_json::from_value(serde_json::json!({
            "session_id": "session",
            "prompt_id": "p3",
            "hook_event_name": "PostToolUseFailure",
            "tool_name": "Bash",
            "tool_use_id": "bash-1",
            "is_interrupt": true
        }))
        .expect("fail bash");
        bash_ledger.apply(&fail_bash, 120);
        assert_eq!(bash_ledger.state, TurnState::Interrupted);
        assert_eq!(bash_ledger.stop_review, StopReview::Vetoed);
    }

    #[test]
    fn post_tool_use_failure_without_interrupt_keeps_turn_working_and_preserves_other_questions() {
        // Normal tool error (is_interrupt: false) keeps the turn Working so the agent can recover.
        let mut ledger = TurnLedger::default();
        ledger.apply(&event("UserPromptSubmit", Some("p1")), 10);
        let pre_bash: HookEvent = serde_json::from_value(serde_json::json!({
            "session_id": "session",
            "prompt_id": "p1",
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_use_id": "bash-1"
        }))
        .expect("pre bash");
        ledger.apply(&pre_bash, 20);
        let perm: HookEvent = serde_json::from_value(serde_json::json!({
            "session_id": "session",
            "prompt_id": "p1",
            "hook_event_name": "PermissionRequest",
            "tool_name": "Bash"
        }))
        .expect("perm");
        ledger.apply(&perm, 25);
        assert_eq!(ledger.state, TurnState::Blocked);

        let non_interrupt_fail: HookEvent = serde_json::from_value(serde_json::json!({
            "session_id": "session",
            "prompt_id": "p1",
            "hook_event_name": "PostToolUseFailure",
            "tool_name": "Bash",
            "tool_use_id": "bash-1",
            "is_interrupt": false
        }))
        .expect("non-interrupt fail");
        ledger.apply(&non_interrupt_fail, 30);
        assert_eq!(
            (ledger.state, ledger.blocked_cause()),
            (TurnState::Working, None),
            "normal tool failure resolves its blocker and leaves the turn open"
        );
        assert!(!ledger.turn_closed);

        // Interrupting one tool while another question is still open keeps Blocked.
        let mut parallel = TurnLedger::default();
        parallel.apply(&event("UserPromptSubmit", Some("p2")), 100);
        let pre_q: HookEvent = serde_json::from_value(serde_json::json!({
            "session_id": "session",
            "prompt_id": "p2",
            "hook_event_name": "PreToolUse",
            "tool_name": "AskUserQuestion",
            "tool_use_id": "q-open"
        }))
        .expect("pre q");
        parallel.apply(&pre_q, 110);
        let fail_other: HookEvent = serde_json::from_value(serde_json::json!({
            "session_id": "session",
            "prompt_id": "p2",
            "hook_event_name": "PostToolUseFailure",
            "tool_name": "Bash",
            "tool_use_id": "b-other",
            "is_interrupt": true
        }))
        .expect("fail other");
        parallel.apply(&fail_other, 120);
        assert_eq!(
            (parallel.state, parallel.blocked_cause()),
            (TurnState::Blocked, Some(BlockedCause::Question)),
            "another unresolved question must not be erased"
        );
    }

    #[test]
    fn agent_reviewed_permission_request_keeps_turn_working_and_ignores_stdin_field() {
        let parsed: HookEvent = serde_json::from_value(serde_json::json!({
            "session_id": "session",
            "prompt_id": "p",
            "hook_event_name": "PermissionRequest",
            "tool_name": "Bash",
            "reviewed_by_agent": true
        }))
        .expect("parsed");
        assert!(!parsed.reviewed_by_agent, "untrusted stdin cannot spoof auto-review");

        let mut ledger = TurnLedger::default();
        ledger.apply(&event("UserPromptSubmit", Some("p")), 1);
        let mut auto_req = parsed.clone();
        auto_req.reviewed_by_agent = true;
        ledger.apply(&auto_req, 2);
        assert_eq!(ledger.state, TurnState::Working);
        assert_eq!(ledger.blocked_cause(), None);
        assert!(ledger.pending_questions.is_empty());

        ledger.apply(&parsed, 3);
        assert_eq!(ledger.state, TurnState::Blocked);
        assert_eq!(ledger.blocked_cause(), Some(BlockedCause::Permission));
    }

    #[test]
    fn parallel_bash_calls_correlate_permission_request_by_command_input() {
        let mut ledger = TurnLedger::default();
        ledger.apply(&event("UserPromptSubmit", Some("p")), 1);

        for (index, (id, cmd)) in [
            ("exec-1", "git status"),
            ("exec-2", "cargo check"),
            ("exec-3", "rm -rf /tmp/build"),
            ("exec-4", "ls -la"),
        ]
        .into_iter()
        .enumerate()
        {
            let pre: HookEvent = serde_json::from_value(serde_json::json!({
                "session_id": "session",
                "prompt_id": "p",
                "hook_event_name": "PreToolUse",
                "tool_name": "Bash",
                "tool_use_id": id,
                "tool_input": {"command": cmd}
            }))
            .expect("pre");
            ledger.apply(&pre, i64::try_from(index + 2).expect("ts"));
        }

        // Codex PermissionRequest omits tool_use_id and may include an extra
        // `description` key (from justification) that PreToolUse did not carry.
        let req: HookEvent = serde_json::from_value(serde_json::json!({
            "session_id": "session",
            "prompt_id": "p",
            "hook_event_name": "PermissionRequest",
            "tool_name": "Bash",
            "tool_input": {
                "command": "rm -rf /tmp/build",
                "description": "Clean temporary build folder"
            }
        }))
        .expect("permission");
        ledger.apply(&req, 10);
        assert_eq!(ledger.state, TurnState::Blocked);
        assert_eq!(ledger.blocked_cause(), Some(BlockedCause::Permission));
        assert_eq!(ledger.blocked_tool_use_id(), Some("exec-3"));

        // Finishing another open call does not clear the block.
        let mut other_post = event("PostToolUse", Some("p"));
        other_post.tool_name = Some("Bash".into());
        other_post.tool_use_id = Some("exec-1".into());
        ledger.apply(&other_post, 11);
        assert_eq!(ledger.state, TurnState::Blocked);
        assert_eq!(ledger.blocked_tool_use_id(), Some("exec-3"));

        // Finishing the matched call clears the block.
        let mut matched_post = event("PostToolUse", Some("p"));
        matched_post.tool_name = Some("Bash".into());
        matched_post.tool_use_id = Some("exec-3".into());
        ledger.apply(&matched_post, 12);
        assert_eq!(ledger.state, TurnState::Working);
        assert_eq!(ledger.blocked_cause(), None);
        assert_eq!(ledger.blocked_tool_use_id(), None);
    }

    #[test]
    fn old_serialized_ledger_without_tool_input_fingerprints_still_deserializes() {
        let ledger: TurnLedger = serde_json::from_value(serde_json::json!({
            "session_id": "session",
            "prompt_id": "p",
            "state": "working",
            "updated_at_millis": 10,
            "open_tool_uses": [["exec-1", "Bash"]]
        }))
        .expect("old record deserializes");
        assert_eq!(ledger.open_tool_uses, vec![("exec-1".into(), "Bash".into())]);
        assert!(ledger.open_tool_input_fingerprints.is_empty());
    }
}
