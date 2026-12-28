//! Data types, size bounds, and error definitions for persisted home stories.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::PanelKind;
use crate::agent_work::sync_why::{AgentLaneMark, AgentLaneState, AgentWhy};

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
/// Length of a random hexadecimal story identifier.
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
}

impl StorySession {
    /// Whether this session row has not ended yet.
    #[must_use]
    pub const fn is_live(&self) -> bool {
        self.ended_ms.is_none()
    }
}

/// A persisted story on a home workstation, with its linked sessions.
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

/// Events sent from the UI thread to the stories writer thread.
#[derive(Clone, Debug, PartialEq)]
pub enum StoryEvent {
    PanelObserved(Box<PanelStoryFacts>),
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
    /// The panel local identifier that this event applies to.
    #[must_use]
    pub fn panel(&self) -> &str {
        match self {
            Self::PanelObserved(facts) => &facts.panel,
            Self::SessionEnded { panel, .. } | Self::PanelClosed { panel, .. } => panel,
        }
    }
}

/// Typed errors returned by [`super::StoryStore`].
///
/// Error messages never include story text.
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

/// Generates a random 32-character lowercase hexadecimal story identifier.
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
