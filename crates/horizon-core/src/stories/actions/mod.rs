//! Pure rules for `stories-v1` actions: settings checks, folder allowlist,
//! initial note formatting, result memory, and per-device start rate limiting.

pub mod folder;
pub mod memory;
pub mod note;
pub mod settings;

use horizon_sync_protocol::{
    PanelKind as ProtoPanelKind, StoryActionStatus, StoryAgentNote as ProtoStoryAgentNote,
    StorySettings as ProtoStorySettings,
};
use serde::{Deserialize, Serialize};

use crate::{Config, PanelKind};

pub use self::folder::{FolderGrantTracker, resolve_allowed_folder};
pub use self::memory::{
    ACTION_RESULT_TTL_MS, ActionDispatch, ActionResultMemory, MAX_ACTION_RESULTS, START_RATE_HOUR_MAX,
    START_RATE_HOUR_MS, START_RATE_MINUTE_MAX, START_RATE_MINUTE_MS, StartRateLimiter,
};
pub use self::note::{
    MAX_NOTE_CHARS, MAX_NOTE_META_LINES, NoteBeforeYou, NoteInput, NotePieceTarget, build_story_note,
};
pub use self::settings::{
    FAST_SPEED_KINDS, ResolvedAgentSettings, StoryAgentPreset, validate_and_resolve_settings, validate_settings_update,
};

/// Maximum time after a panel starts to deliver its initial story note (3 minutes).
pub const NOTE_TIMEOUT_MS: i64 = 180_000;

/// Story `waits` text written when a note cannot be delivered within [`NOTE_TIMEOUT_MS`].
pub const NOTE_NOT_SENT_WAITS: &str = "Open the agent and send the note";

/// Stored per-story agent and permission preferences, persisted as JSON in `stories.settings`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredStorySettings {
    #[serde(default)]
    pub agent: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub effort: String,
    #[serde(default)]
    pub speed: String,
    #[serde(default)]
    pub may_merge: bool,
    #[serde(default)]
    pub runpod_usd: u32,
    #[serde(default)]
    pub may_install_phone: bool,
    #[serde(default)]
    pub may_restart_home: bool,
}

impl StoredStorySettings {
    /// Converts a protocol [`ProtoStorySettings`] into its persisted representation.
    #[must_use]
    pub fn from_proto(proto: &ProtoStorySettings) -> Self {
        let agent = match ProtoPanelKind::try_from(proto.agent).ok() {
            Some(ProtoPanelKind::Unspecified) | None => String::new(),
            Some(kind) => super::story_agent_kind(Config::from_sync_panel_kind(kind as i32))
                .unwrap_or_default()
                .to_owned(),
        };
        Self {
            agent,
            model: proto.model.clone(),
            effort: proto.effort.clone(),
            speed: proto.speed.to_ascii_lowercase(),
            may_merge: proto.may_merge,
            runpod_usd: proto.runpod_usd,
            may_install_phone: proto.may_install_phone,
            may_restart_home: proto.may_restart_home,
        }
    }

    /// Converts stored settings into a wire [`ProtoStorySettings`].
    #[must_use]
    pub fn to_proto(&self) -> ProtoStorySettings {
        ProtoStorySettings {
            agent: parse_stored_agent_proto(&self.agent) as i32,
            model: self.model.clone(),
            effort: self.effort.clone(),
            speed: self.speed.clone(),
            may_merge: self.may_merge,
            runpod_usd: self.runpod_usd,
            may_install_phone: self.may_install_phone,
            may_restart_home: self.may_restart_home,
        }
    }

    /// Parses the stored `agent` kind into a core [`PanelKind`], if known.
    #[must_use]
    pub fn agent_panel_kind(&self) -> Option<PanelKind> {
        parse_stored_agent_kind(&self.agent)
    }
}

/// Converts a stored `agent` label (`"claude"`, `"codex"`, ...) to [`PanelKind`].
#[must_use]
pub fn parse_stored_agent_kind(agent: &str) -> Option<PanelKind> {
    match agent {
        "claude" => Some(PanelKind::Claude),
        "codex" => Some(PanelKind::Codex),
        "opencode" => Some(PanelKind::OpenCode),
        "agy" => Some(PanelKind::Agy),
        "kilo_code" => Some(PanelKind::KiloCode),
        "pi" => Some(PanelKind::Pi),
        "grok" => Some(PanelKind::Grok),
        _ => None,
    }
}

fn parse_stored_agent_proto(agent: &str) -> ProtoPanelKind {
    parse_stored_agent_kind(agent).map_or(ProtoPanelKind::Unspecified, Config::to_sync_panel_kind)
}

/// Persisted delivery state of a story action's initial note for one panel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum StoryNoteState {
    #[default]
    None,
    Waiting,
    Sent,
    NotSent,
}

impl StoryNoteState {
    /// Stable SQLite representation for `story_notes.state`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Waiting => "waiting",
            Self::Sent => "sent",
            Self::NotSent => "not_sent",
        }
    }

    /// Parses a stored SQLite `story_notes.state` value.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "waiting" => Some(Self::Waiting),
            "sent" => Some(Self::Sent),
            "not_sent" => Some(Self::NotSent),
            _ => None,
        }
    }

    /// Maps to the wire [`ProtoStoryAgentNote`] enum.
    #[must_use]
    pub const fn to_proto(self) -> ProtoStoryAgentNote {
        match self {
            Self::None => ProtoStoryAgentNote::None,
            Self::Waiting => ProtoStoryAgentNote::Waiting,
            Self::Sent => ProtoStoryAgentNote::Sent,
            Self::NotSent => ProtoStoryAgentNote::NotSent,
        }
    }
}

/// One row of `story_notes` tracking the initial note queued for a panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoryNoteRecord {
    pub panel: String,
    pub story_id: String,
    pub agent: String,
    pub state: StoryNoteState,
    pub note_text: String,
    pub queued_ms: i64,
    pub updated_ms: i64,
}

/// Cached idempotency answer for one `StoryActionRequest.action_id`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoryActionCachedResult {
    pub action_id: [u8; 16],
    pub status: StoryActionStatus,
    pub story_id: String,
    pub panel_id: String,
    pub created_ms: i64,
}

/// Stable SQLite representation of a [`StoryActionStatus`].
#[must_use]
pub const fn action_status_as_str(status: StoryActionStatus) -> &'static str {
    match status {
        StoryActionStatus::Unspecified => "unspecified",
        StoryActionStatus::Ok => "ok",
        StoryActionStatus::Loading => "loading",
        StoryActionStatus::NotFound => "not_found",
        StoryActionStatus::AgentMissing => "agent_missing",
        StoryActionStatus::BadFolder => "bad_folder",
        StoryActionStatus::RoleDenied => "role_denied",
        StoryActionStatus::Unavailable => "unavailable",
        StoryActionStatus::Invalid => "invalid",
    }
}

/// Parses a stored SQLite [`StoryActionStatus`] label.
#[must_use]
pub fn parse_action_status(raw: &str) -> Option<StoryActionStatus> {
    match raw {
        "ok" => Some(StoryActionStatus::Ok),
        "loading" => Some(StoryActionStatus::Loading),
        "not_found" => Some(StoryActionStatus::NotFound),
        "agent_missing" => Some(StoryActionStatus::AgentMissing),
        "bad_folder" => Some(StoryActionStatus::BadFolder),
        "role_denied" => Some(StoryActionStatus::RoleDenied),
        "unavailable" => Some(StoryActionStatus::Unavailable),
        "invalid" => Some(StoryActionStatus::Invalid),
        _ => None,
    }
}
