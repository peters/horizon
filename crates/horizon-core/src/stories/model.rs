//! Data types, size bounds, and error definitions for persisted home stories.

use horizon_sync_protocol::{Attention as ProtoAttention, PullRequestState as ProtoPullRequestState};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::PanelKind;
use crate::agent_work::sync_why::{AgentLaneMark, AgentLaneState, AgentWhy};
use crate::agent_work::{HelperState, PullRequestSource, TokenTotals};

use super::actions::{StoredStorySettings, StoryNoteRecord};
use super::work::SessionWorkFacts;

/// Maximum UTF-8 characters retained for a story title.
pub const MAX_STORY_TITLE_CHARS: usize = 120;
/// Maximum UTF-8 characters retained for `words` and `newest_words` each.
pub const MAX_STORY_WORDS_CHARS: usize = 2_000;
/// Maximum number of plan steps stored on a story.
pub const MAX_STORY_STEPS: usize = 10;
/// Maximum UTF-8 characters retained for one plan step's text or note.
pub const MAX_STORY_STEP_CHARS: usize = 120;
/// Maximum UTF-8 characters retained for `next` and `waits` each.
pub const MAX_STORY_DETAIL_CHARS: usize = 400;
/// Maximum UTF-8 characters retained for a lane slug.
pub const MAX_STORY_SLUG_CHARS: usize = 48;
/// Maximum UTF-8 characters retained for a workspace/panel folder path.
pub const MAX_STORY_FOLDER_CHARS: usize = 1_024;
/// Maximum UTF-8 characters retained for an agent kind name.
pub const MAX_STORY_AGENT_CHARS: usize = 64;
/// Maximum UTF-8 characters retained for a session identifier.
pub const MAX_STORY_SESSION_ID_CHARS: usize = 512;
/// Maximum UTF-8 characters retained for a panel local identifier.
pub const MAX_STORY_PANEL_CHARS: usize = 128;
/// Maximum number of stories retained in `stories.sqlite` before eviction.
pub const MAX_STORIES: usize = 2_000;
/// Maximum number of pull requests retained per story.
pub const MAX_STORY_PULL_REQUESTS: usize = 64;
/// Maximum number of finished pieces retained per story.
pub const MAX_STORY_PIECES: usize = 64;
/// Maximum number of `show` entries retained per story.
pub const MAX_STORY_SHOWS: usize = 64;
/// Maximum UTF-8 characters retained for a pull request or finished piece title.
pub const MAX_STORY_PIECE_TITLE_CHARS: usize = 200;
/// Maximum UTF-8 characters retained for a pull request head branch.
pub const MAX_STORY_BRANCH_CHARS: usize = 96;
/// Maximum UTF-8 characters retained for a `show` sentence.
pub const MAX_STORY_SHOW_SENTENCE_CHARS: usize = 240;
/// Maximum UTF-8 characters retained for a `show` value.
pub const MAX_STORY_SHOW_VALUE_CHARS: usize = 1_024;
/// Length of a random hexadecimal story or piece identifier.
pub const STORY_ID_HEX_LEN: usize = 32;

/// High-level lane state stored on a story.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoryState {
    #[default]
    None,
    NeedsYou,
    Working,
    Waits,
    Parked,
    Done,
}

impl StoryState {
    /// Stable SQLite representation of this state.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::NeedsYou => "needs_you",
            Self::Working => "working",
            Self::Waits => "waits",
            Self::Parked => "parked",
            Self::Done => "done",
        }
    }

    /// Parses a stored SQLite state string.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "none" => Some(Self::None),
            "needs_you" => Some(Self::NeedsYou),
            "working" => Some(Self::Working),
            "waits" => Some(Self::Waits),
            "parked" => Some(Self::Parked),
            "done" => Some(Self::Done),
            _ => None,
        }
    }

    /// Converts a wire lane state into a [`StoryState`].
    #[must_use]
    pub const fn from_lane_state(state: AgentLaneState) -> Self {
        match state {
            AgentLaneState::Unspecified => Self::None,
            AgentLaneState::NeedsYou => Self::NeedsYou,
            AgentLaneState::Working => Self::Working,
            AgentLaneState::Waits => Self::Waits,
            AgentLaneState::Parked => Self::Parked,
            AgentLaneState::Done => Self::Done,
        }
    }
}

/// Progress mark on one plan step of a story.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoryStepMark {
    #[default]
    None,
    Done,
    Working,
    Waits,
}

impl StoryStepMark {
    /// Converts a wire step mark into a [`StoryStepMark`].
    #[must_use]
    pub const fn from_lane_mark(mark: AgentLaneMark) -> Self {
        match mark {
            AgentLaneMark::None => Self::None,
            AgentLaneMark::Done => Self::Done,
            AgentLaneMark::Working => Self::Working,
            AgentLaneMark::Waits => Self::Waits,
        }
    }
}

/// One step in a story's plan, persisted as JSON in `stories.plan`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StoryStep {
    pub text: String,
    #[serde(default)]
    pub mark: StoryStepMark,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// GitHub state of a pull request joined to a story.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum StoryPullRequestState {
    #[default]
    Unknown,
    Open,
    Draft,
    Merged,
    Closed,
}

impl StoryPullRequestState {
    /// Stable SQLite representation of this pull request state.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Open => "open",
            Self::Draft => "draft",
            Self::Merged => "merged",
            Self::Closed => "closed",
        }
    }

    /// Parses a stored SQLite pull request state string.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "unknown" => Some(Self::Unknown),
            "open" => Some(Self::Open),
            "draft" => Some(Self::Draft),
            "merged" => Some(Self::Merged),
            "closed" => Some(Self::Closed),
            _ => None,
        }
    }

    /// Converts a protocol [`ProtoPullRequestState`] into a [`StoryPullRequestState`].
    #[must_use]
    pub const fn from_proto(state: ProtoPullRequestState) -> Self {
        match state {
            ProtoPullRequestState::Unspecified => Self::Unknown,
            ProtoPullRequestState::Open => Self::Open,
            ProtoPullRequestState::Draft => Self::Draft,
            ProtoPullRequestState::Merged => Self::Merged,
            ProtoPullRequestState::Closed => Self::Closed,
        }
    }

    /// Whether this state represents a finished pull request.
    #[must_use]
    pub const fn is_finished(self) -> bool {
        matches!(self, Self::Merged | Self::Closed)
    }
}

/// Stable SQLite representation of a [`PullRequestSource`].
#[must_use]
pub const fn pull_request_source_as_str(source: PullRequestSource) -> &'static str {
    match source {
        PullRequestSource::Linked => "linked",
        PullRequestSource::Opened => "opened",
    }
}

/// Parses a stored SQLite [`PullRequestSource`] string.
#[must_use]
pub fn parse_pull_request_source(raw: &str) -> Option<PullRequestSource> {
    match raw {
        "linked" => Some(PullRequestSource::Linked),
        "opened" => Some(PullRequestSource::Opened),
        _ => None,
    }
}

/// Whether a pull request description is known to contain a media kind
/// (still picture or moving picture).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MediaPresence {
    #[default]
    Unknown,
    No,
    Yes,
}

impl MediaPresence {
    /// Stable SQLite representation of this media presence state.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::No => "no",
            Self::Yes => "yes",
        }
    }

    /// Parses a stored SQLite media presence string.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "unknown" => Some(Self::Unknown),
            "no" => Some(Self::No),
            "yes" => Some(Self::Yes),
            _ => None,
        }
    }

    /// Builds a known presence value from a boolean fact.
    #[must_use]
    pub const fn from_known_bool(present: bool) -> Self {
        if present { Self::Yes } else { Self::No }
    }

    /// Replaces the kept value when `incoming` knows more (`Yes` or `No`),
    /// preserving the kept value when `incoming` is `Unknown`.
    #[must_use]
    pub const fn merge(self, incoming: Self) -> Self {
        match incoming {
            Self::Unknown => self,
            Self::No | Self::Yes => incoming,
        }
    }
}

/// One pull request joined to a [`Story`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoryPullRequest {
    pub story_id: String,
    pub repository: String,
    pub number: u64,
    pub source: PullRequestSource,
    pub step_key: Option<String>,
    pub first_ms: Option<i64>,
    pub title: String,
    pub branch: String,
    pub state: StoryPullRequestState,
    pub created_ms: Option<i64>,
    pub updated_ms: Option<i64>,
    pub finished_ms: Option<i64>,
    pub has_film: MediaPresence,
    pub has_picture: MediaPresence,
}

/// Kind of finished deliverable recorded in `story_pieces`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StoryPieceKind {
    Step,
    PullRequest,
    Show,
}

impl StoryPieceKind {
    /// Stable SQLite representation of this piece kind.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Step => "step",
            Self::PullRequest => "pull_request",
            Self::Show => "show",
        }
    }

    /// Parses a stored SQLite piece kind string.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "step" => Some(Self::Step),
            "pull_request" => Some(Self::PullRequest),
            "show" => Some(Self::Show),
            _ => None,
        }
    }
}

/// Kind of presentation declared by a `show` line stored in `story_shows`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StoryShowKind {
    Film,
    Number,
    Try,
    Question,
    Pictures,
}

impl StoryShowKind {
    /// Stable SQLite representation of this show kind.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Film => "film",
            Self::Number => "number",
            Self::Try => "try",
            Self::Question => "question",
            Self::Pictures => "pictures",
        }
    }

    /// Parses a stored SQLite show kind string.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "film" => Some(Self::Film),
            "number" => Some(Self::Number),
            "try" => Some(Self::Try),
            "question" => Some(Self::Question),
            "pictures" => Some(Self::Pictures),
            _ => None,
        }
    }
}

/// Structured before/after measurement encoded in `story_shows.value` for
/// [`StoryShowKind::Number`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredShowNumber {
    pub before: String,
    pub after: String,
    #[serde(default)]
    pub unit: String,
}

/// One persisted `show` line belonging to a [`Story`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoryShow {
    pub story_id: String,
    pub show_key: String,
    pub title: String,
    pub kind: StoryShowKind,
    pub value: String,
    pub sentence: String,
    pub step_key: Option<String>,
    pub repository: Option<String>,
    pub number: Option<u64>,
    pub session_id: String,
    pub folder: String,
    pub shown_ms: i64,
}

/// One finished deliverable belonging to a [`Story`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoryPiece {
    pub id: String,
    pub story_id: String,
    pub kind: StoryPieceKind,
    pub step_key: Option<String>,
    pub repository: Option<String>,
    pub number: Option<u64>,
    pub show_key: Option<String>,
    pub title: String,
    pub finished_ms: i64,
    pub tokens: Option<TokenTotals>,
    pub position: i64,
}

/// Token total across the sessions of a [`Story`], plus completeness.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct StoryTokens {
    pub totals: TokenTotals,
    pub complete: bool,
}

/// One agent session linked to a [`Story`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct StorySession {
    pub story_id: String,
    pub agent: String,
    pub session_id: String,
    pub panel: String,
    pub first_ms: i64,
    pub last_ms: i64,
    pub ended_ms: Option<i64>,
    pub tokens: Option<StoryTokens>,
    pub lane_slug: Option<String>,
}

impl StorySession {
    /// Whether this session row has not ended yet.
    #[must_use]
    pub const fn is_live(&self) -> bool {
        self.ended_ms.is_none()
    }
}

/// A persisted story on a home workstation, with its linked sessions, pull
/// requests, finished pieces, and token totals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Story {
    pub id: String,
    pub title: String,
    pub words: String,
    pub newest_words: String,
    pub words_cut: bool,
    pub newest_words_cut: bool,
    pub slug: Option<String>,
    pub folder: String,
    pub state: StoryState,
    pub next: Option<String>,
    pub waits: Option<String>,
    pub plan: Vec<StoryStep>,
    pub created_ms: i64,
    pub updated_ms: i64,
    pub finished_ms: Option<i64>,
    pub sessions: Vec<StorySession>,
    pub pull_requests: Vec<StoryPullRequest>,
    pub pieces: Vec<StoryPiece>,
    pub shows: Vec<StoryShow>,
    pub tokens: Option<StoryTokens>,
    pub settings: Option<StoredStorySettings>,
    pub notes: Vec<StoryNoteRecord>,
}

/// Current observed facts of one agent panel on the home board.
#[derive(Clone, Debug, PartialEq)]
pub struct PanelStoryFacts {
    pub panel: String,
    pub agent: String,
    pub session_id: String,
    pub folder: String,
    pub why: Option<AgentWhy>,
    pub now_ms: i64,
}

/// Live runtime facts of one helper (subagent) of an open agent panel.
///
/// Kept in memory only on the stories worker; never written to `stories.sqlite`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveHelperFacts {
    pub name: String,
    pub model: String,
    pub state: HelperState,
    pub last_activity_ms: u64,
    pub tokens: Option<TokenTotals>,
}

/// Live runtime facts of one open agent panel on the home board.
///
/// Kept in memory only on the stories worker; never written to `stories.sqlite`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LivePanelFacts {
    pub panel: String,
    pub name: String,
    pub kind: PanelKind,
    pub session_id: String,
    pub attention: ProtoAttention,
    pub context_tokens: u64,
    pub model: String,
    pub effort: String,
    pub helpers: Vec<LiveHelperFacts>,
    pub helpers_complete: bool,
    pub updated_ms: u64,
}

/// Events sent from the UI or publisher thread to the stories writer thread.
#[derive(Clone, Debug, PartialEq)]
pub enum StoryEvent {
    PanelObserved(Box<PanelStoryFacts>),
    SessionWork(Box<SessionWorkFacts>),
    LivePanels(Vec<LivePanelFacts>),
    PullRequestsUpdated,
    SessionEnded {
        panel: String,
        agent: String,
        session_id: String,
        ended_ms: i64,
    },
    PanelClosed {
        panel: String,
        ended_ms: i64,
    },
}

impl StoryEvent {
    /// The panel local identifier that this event applies to, if any.
    #[must_use]
    pub fn panel(&self) -> Option<&str> {
        match self {
            Self::PanelObserved(facts) => Some(&facts.panel),
            Self::SessionWork(facts) => Some(&facts.panel),
            Self::SessionEnded { panel, .. } | Self::PanelClosed { panel, .. } => Some(panel),
            Self::LivePanels(_) | Self::PullRequestsUpdated => None,
        }
    }
}

/// Typed errors returned by [`super::StoryStore`].
///
/// Error messages never include story text, titles, branches, or repository names.
#[derive(Debug, thiserror::Error)]
pub enum StoryStoreError {
    #[error("stories store uses schema version {found}, newer than supported version {supported}")]
    NewerSchemaVersion { found: i32, supported: i32 },
    #[error("stories store path is unsafe: {0}")]
    UnsafePath(&'static str),
    #[error("stories store is damaged: {0}")]
    Damaged(&'static str),
    #[error("stories store I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("stories store SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

impl StoryStoreError {
    /// Whether this error indicates on-disk database corruption or invalid schema.
    #[must_use]
    pub fn is_damage(&self) -> bool {
        match self {
            Self::Damaged(_) => true,
            Self::Sqlite(err) => matches!(
                err.sqlite_error_code(),
                Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase)
            ),
            Self::NewerSchemaVersion { .. } | Self::UnsafePath(_) | Self::Io(_) => false,
        }
    }
}

/// Generates a random 32-character lowercase hexadecimal story or piece identifier.
#[must_use]
pub fn new_story_id() -> String {
    Uuid::new_v4().simple().to_string()
}

/// Cuts `raw` at `max_chars` Unicode scalar values, returning `(bounded, was_cut)`.
#[must_use]
pub fn cut_chars(raw: &str, max_chars: usize) -> (String, bool) {
    let mut chars = raw.chars();
    let bounded: String = chars.by_ref().take(max_chars).collect();
    let was_cut = chars.next().is_some();
    (bounded, was_cut)
}

/// Returns the first non-empty trimmed line of `text`, or `""` if none exists.
#[must_use]
pub fn first_line(text: &str) -> &str {
    text.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("")
}

/// Stable agent kind label recorded in `story_sessions.agent`.
#[must_use]
pub const fn story_agent_kind(kind: PanelKind) -> Option<&'static str> {
    match kind {
        PanelKind::Claude => Some("claude"),
        PanelKind::Codex => Some("codex"),
        PanelKind::OpenCode => Some("opencode"),
        PanelKind::Agy => Some("agy"),
        PanelKind::KiloCode => Some("kilo_code"),
        PanelKind::Pi => Some("pi"),
        PanelKind::Grok => Some("grok"),
        PanelKind::Shell | PanelKind::Ssh | PanelKind::Command | PanelKind::Browser | PanelKind::Device => None,
    }
}
