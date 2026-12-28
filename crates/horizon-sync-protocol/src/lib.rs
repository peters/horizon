#![forbid(unsafe_code)]

//! Binary protobuf v2 wire contract, SGR sanitization, and convergence reducers
//! for Horizon Sync hubs, publishing nodes, and subscribing viewers.
//!
//! ```
//! use horizon_sync_protocol::{EnvelopePayload, Ping, SyncEnvelope, decode_and_sanitize_envelope, encode_envelope};
//!
//! let env = SyncEnvelope {
//!     payload: Some(EnvelopePayload::Ping(Ping { seq: 7, sent_at_ms: 42, node_health: None })),
//! };
//! let bytes = encode_envelope(&env)?;
//! assert_eq!(decode_and_sanitize_envelope(&bytes)?, env);
//! # Ok::<(), horizon_sync_protocol::WireCodecError>(())
//! ```

mod agent_context;
mod agent_model;
mod agent_why;
#[path = "board_action.rs"]
mod board_action_rules;
mod brief;
mod browser;
mod client_info;
mod conversation;
mod device;
mod direct_desktop;
mod folder_list;
mod github_references;
mod home_health;
mod home_settings;
mod input_modes;
mod network_share;
pub mod osc8;
mod outbox;
mod paired_devices;
mod pairing_code;
mod panel_file;
mod panel_upload;
mod prompt_detail;
mod pull_requests;
mod push_target;
mod repo_clone;
mod sanitize;
mod state;
mod stories;
mod story_films;

use std::fmt;

use prost::Message;
use thiserror::Error;
use zeroize::Zeroize;

#[allow(clippy::doc_markdown, clippy::must_use_candidate)]
pub mod pb {
    include!(concat!(env!("OUT_DIR"), "/horizon.sync.v2.rs"));
}

pub use self::agent_context::*;
pub use self::agent_model::*;
pub use self::agent_why::*;
pub use self::board_action_rules::*;
pub use self::brief::*;
pub use self::browser::*;
pub use self::client_info::*;
pub use self::conversation::*;
pub use self::device::*;
pub use self::direct_desktop::*;
pub use self::folder_list::*;
pub use self::github_references::*;
pub use self::home_health::*;
pub use self::home_settings::*;
pub use self::input_modes::*;
pub use self::network_share::*;
pub use self::outbox::*;
pub use self::paired_devices::*;
pub use self::pairing_code::*;
pub use self::panel_file::*;
pub use self::panel_upload::*;
pub use self::pb::{
    board_action::Action as BoardActionKind, browser_action::Action as BrowserActionKind,
    client_input::Payload as ClientInputPayload, device_action::Action as DeviceActionKind,
    github_reference_reply::Found as GithubReferenceFound, github_reference_request::Target as GithubReferenceTarget,
    home_settings_request::Action as HomeSettingsAction, story_action_request::Action as StoryActionKind,
    sync_envelope::Payload as EnvelopePayload, *,
};
pub use self::prompt_detail::*;
pub use self::pull_requests::*;
pub use self::push_target::*;
pub use self::repo_clone::*;
pub use self::sanitize::*;
pub use self::state::*;
pub use self::stories::*;
pub use self::story_films::*;

pub const PROTOCOL_VERSION: u32 = 2;
pub const PROTOCOL_VERSION_V2: u32 = PROTOCOL_VERSION;
pub const CAPABILITY_BOARD_ACTIONS_V1: &str = "board-actions-v1";
pub const CAPABILITY_BROWSER_ENGINE_V1: &str = "browser-engine-v1";
pub const CAPABILITY_BROWSER_FRAMES_V1: &str = "browser-frames-v1";
pub const CAPABILITY_BROWSER_VIDEO_V1: &str = "browser-video-v1";
pub const CAPABILITY_BROWSER_HOST_REF_V1: &str = "browser-host-ref-v1";
/// A home workstation sends structured conversation documents and deltas for subscribed agent panels.
pub const CAPABILITY_CONVERSATION_V1: &str = "conversation-v1";
/// Conversation messages carry and preserve non-zero `stream_epoch` values across relay hops.
pub const CAPABILITY_CONVERSATION_EPOCH_V1: &str = "conversation-epoch-v1";
/// A home workstation serves bounded, downscaled conversation picture embeds by document identity.
pub const CAPABILITY_CONVERSATION_PICTURES_V1: &str = "conversation-pictures-v1";
/// A home workstation serves agent-sent files by document identity with stop-and-wait chunking.
pub const CAPABILITY_CONVERSATION_FILES_V1: &str = "conversation-files-v1";
/// A home workstation serves bounded older conversation history pages on demand for subscribed panels.
pub const CAPABILITY_CONVERSATION_HISTORY_V1: &str = "conversation-history-v1";
/// A `ConversationSubscribe` with a cursor always gets an answer: a delta from that revision, a full
/// or a fallback. A home sends it in `Hello`, and a hub sends it in `Welcome`.
pub const CAPABILITY_CONVERSATION_RESUME_V1: &str = "conversation-resume-v1";
pub const CAPABILITY_DEVICE_FRAMES_V1: &str = "device-frames-v1";
pub const CAPABILITY_DEVICE_VIDEO_V1: &str = "device-video-v1";
/// The hub lets an authenticated away device revoke its own pairing with `DeviceSelfRevoke`.
pub const CAPABILITY_DEVICE_SELF_REVOKE_V1: &str = "device-self-revoke-v1";
pub const CAPABILITY_FOLDER_LIST_V1: &str = "folder-list-v1";
/// A subscriber can query an acknowledged sequence in the same store with an `InputStatus` without outcome or detail.
pub const CAPABILITY_INPUT_STATUS_RECONCILE_V1: &str = "input-status-reconcile-v1";
/// The store has pruned this sequence. Only a negotiated reconciliation reply uses this detail.
pub const PRUNED_INPUT_STATUS_DETAIL: &str = "outcome unknown (hub history pruned)";
pub const CAPABILITY_NODE_PUBLISH_GRANT_V1: &str = "node_publish_grant_v1";
/// An away device with Full access can share its local private network over TCP streams.
pub const CAPABILITY_NETWORK_SHARE_V1: &str = "network-share-v1";
pub const CAPABILITY_PANEL_FILE_DISCARD_V1: &str = "panel-file-discard-v1";
/// A home node with this capability restarts a panel for a `RestartPanelAction`.
pub const CAPABILITY_PANEL_RESTART_V1: &str = "panel-restart-v1";
/// A home node with this capability marks the notice that Codex shows only the count of its waiting
/// questions, and opens the question form for an `OpenWaitingQuestions` input after it reads the terminal.
pub const CAPABILITY_CONVERSATION_WAITING_QUESTIONS_V1: &str = "conversation-waiting-questions-v1";
/// A home node with this capability types the text of a `ClientInput` with `submit` and writes its Enter after it read
/// the text in the input field. A hub with it keeps the field, and answers for a home without it.
pub const CAPABILITY_INPUT_SUBMIT_V1: &str = "input-submit-v1";
pub const CAPABILITY_PANEL_FILE_TRANSFER_V1: &str = "panel-file-transfer-v1";
pub const CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1: &str = "panel-file-upload-window-v1";
/// A home node accepts any regular file of up to [`MAX_PANEL_UPLOAD_BYTES`] on a panel file upload.
pub const CAPABILITY_PANEL_FILE_UPLOAD_ANY_V1: &str = "panel-file-upload-any-v1";
pub const CAPABILITY_PANEL_FILE_FETCH_V1: &str = "panel-file-fetch-v1";
/// A home node and away device support MP4 and `QuickTime` video previews on panel file fetches.
pub const CAPABILITY_PANEL_FILE_FETCH_VIDEO_V1: &str = "panel-file-fetch-video-v1";
/// A home node searches GitHub repositories via its own `gh` and clones them on request of a Full access away device.
pub const CAPABILITY_REPO_CLONE_V1: &str = "repo-clone-v1";
/// A home node lists the pull requests of the person signed in to its own `gh` for a Full access away device.
pub const CAPABILITY_PULL_REQUESTS_V1: &str = "pull-requests-v1";
/// A home node sends a small copy of the first picture in the description of a pull request that it listed.
pub const CAPABILITY_PULL_REQUEST_PICTURES_V1: &str = "pull-request-pictures-v1";
/// A home node tells what one pull request, issue, commit or workflow run on GitHub is, for a Full access away device.
pub const CAPABILITY_GITHUB_REFERENCES_V1: &str = "github-references-v1";
/// A home node sends its stories list to a Full access away device, and a peer that names it accepts up to [`MAX_WELCOME_CAPABILITIES`] names in `Welcome`.
pub const CAPABILITY_STORIES_V1: &str = "stories-v1";
/// A home node serves bounded MP4 and animated GIF films of finished story pieces in 256 KiB chunks by random key.
pub const CAPABILITY_STORY_FILMS_V1: &str = "story-films-v1";
/// A home node executes `StoryActionRequest` actions (`start`, `settings`, `make_from_panel`, `hand_over`) for a Full access away device.
pub const CAPABILITY_STORY_ACTIONS_V1: &str = "story-actions-v1";
pub const PING_INTERVAL_MS: u64 = 10_000;
pub const SILENCE_TIMEOUT_MS: u64 = 25_000;
pub const HELLO_TIMEOUT_MS: u64 = 5_000;
pub const DEFAULT_INPUT_TTL_MS: u32 = 30_000;
pub const MAX_INPUT_TTL_MS: u32 = 120_000;
pub const BROWSER_ACTION_MAX_TTL_MS: u32 = 5_000;
pub const DEFAULT_DEVICE_ACTION_TTL_MS: u32 = 5_000;
pub const MAX_DEVICE_ACTION_TTL_MS: u32 = 5_000;
pub const MIN_SYNC_TOKEN_BYTES: usize = 16;
pub const MAX_SYNC_TOKEN_BYTES: usize = 512;
pub const MAX_FRAME_BYTES: usize = 1_048_576;
pub const MAX_HELLO_BYTES: usize = 4_096;
/// The length of `Hello.client_instance`. The hub takes another length as "not set".
pub const CLIENT_INSTANCE_BYTES: usize = 16;
/// Maximum number of capabilities allowed in a `Hello` handshake (kept at 32 for older peers).
pub const MAX_CAPABILITIES: usize = 32;
/// Maximum number of capabilities accepted in a `Welcome` handshake for peers that declare [`CAPABILITY_STORIES_V1`].
pub const MAX_WELCOME_CAPABILITIES: usize = 64;
pub const MAX_ID_BYTES: usize = 128;
pub const MAX_LABEL_CHARS: usize = 128;
/// The longest reason of a [`PendingRestart`], the same bound as the restart notice of a home.
pub const MAX_RESTART_REASON_CHARS: usize = 200;
pub const MAX_PATH_BYTES: usize = 1_024;
pub const MAX_SYNC_NODES: usize = 32;
pub const MAX_SYNC_MACHINES: usize = 32;
pub const MAX_SYNC_MACHINE_SESSIONS: usize = 32;
/// Maximum allowed forward clock skew for home-side `MachineSummary` timestamps before clamping to `0`.
pub const MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS: u64 = 300_000;
pub const MAX_MACHINE_NAME_BYTES: usize = 64;
pub const MAX_MACHINE_SESSION_BYTES: usize = 64;
pub const MAX_MACHINE_PRESET_BYTES: usize = 32;
pub const MAX_BOARD_ACTION_COMMAND_BYTES: usize = 512;
pub const MAX_SYNC_WORKSPACES: usize = 64;
pub const MAX_SYNC_PANELS_PER_WORKSPACE: usize = 64;
pub const MAX_SYNC_TOTAL_PANELS: usize = 256;
pub const MAX_SUBSCRIBED_PANELS: usize = 64;
pub const MAX_SYNC_CURSORS: usize = 256;
pub const MAX_SYNC_SCROLLBACK_LINES: usize = 24_000;
pub const MAX_SYNC_LINE_BYTES: usize = 4_096;
pub const MAX_SYNC_PANEL_ANSI_BYTES: usize = 262_144;
pub const MAX_BATCH_LINES: usize = 512;
pub const MAX_BATCH_ANSI_BYTES: usize = 262_144;
pub const MAX_SCROLLBACK_PAGE_LIMIT: u32 = 512;
pub const MAX_TERMINAL_ROWS: u32 = 500;
pub const MAX_TERMINAL_COLS: u32 = 1_000;
pub const MAX_RAW_INPUT_BYTES: usize = 16_384;
pub const MAX_PROMPT_REPLY_BYTES: usize = 4_096;
pub const MAX_PENDING_INPUTS_PER_DEVICE: usize = 64;
pub const MAX_COORDINATE_MAGNITUDE: f32 = 1_000_000.0;
pub const MAX_BROWSER_FRAME_BYTES: usize = 524_288;
pub const MAX_BROWSER_WATCH_TARGETS: usize = 16;
pub const MAX_BROWSER_HUB_FRAME_BYTES: usize = 33_554_432;
pub const MIN_BROWSER_VIEWPORT_WIDTH: u32 = 160;
pub const MAX_BROWSER_VIEWPORT_WIDTH: u32 = 1_920;
pub const MIN_BROWSER_VIEWPORT_HEIGHT: u32 = 120;
pub const MAX_BROWSER_VIEWPORT_HEIGHT: u32 = 1_200;
pub const MIN_BROWSER_FPS: u32 = 1;
/// The highest frame rate of a mirrored browser panel. A hub or a home from
/// before this value clamps a request to its own lower bound.
pub const MAX_BROWSER_FPS: u32 = 20;
pub const MIN_BROWSER_QUALITY: u32 = 30;
pub const MAX_BROWSER_QUALITY: u32 = 85;
pub const DEFAULT_BROWSER_QUALITY: u32 = 65;
pub const MAX_BROWSER_URL_LEN: usize = 4_096;
pub const MAX_BROWSER_KEY_LEN: usize = 64;
pub const MAX_BROWSER_INSERT_TEXT_BYTES: usize = 4_096;
pub const MAX_BROWSER_SSH_TARGET_LEN: usize = 255;
pub const MAX_BROWSER_PROFILE_LEN: usize = 40;
pub const MAX_BROWSER_AVAILABLE_ENGINES: usize = 4;
pub const MAX_DEVICE_FRAME_BYTES: usize = 524_288;
pub const MAX_DEVICE_WATCH_TARGETS: usize = 16;
pub const MAX_DEVICE_HUB_FRAME_BYTES: usize = 33_554_432;
pub const MAX_DEVICE_PIXELS: u64 = 8_294_400;
pub const MIN_DEVICE_FRAMEBUFFER_WIDTH: u32 = 160;
pub const MAX_DEVICE_FRAMEBUFFER_WIDTH: u32 = 3_840;
pub const MIN_DEVICE_FRAMEBUFFER_HEIGHT: u32 = 120;
pub const MAX_DEVICE_FRAMEBUFFER_HEIGHT: u32 = 2_160;
pub const MIN_DEVICE_FPS: u32 = 1;
pub const MAX_DEVICE_FPS: u32 = 15;
/// Maximum requested or demanded frame rate for H.264 device streams; JPEG stays capped at [`MAX_DEVICE_FPS`].
pub const MAX_DEVICE_H264_FPS: u32 = 60;
pub const MIN_DEVICE_QUALITY: u32 = 30;
pub const MAX_DEVICE_QUALITY: u32 = 90;
pub const DEFAULT_DEVICE_QUALITY: u32 = 70;
pub const MAX_DEVICE_SCROLL_DELTA: i32 = 32;
pub const MAX_DEVICE_TEXT_BYTES: usize = 4_096;
pub const MAX_AGENT_MODEL_CATALOGS: usize = 64;
pub const MAX_AGENT_MODELS: usize = 48;
pub const MAX_AGENT_MODEL_EFFORTS: usize = 8;
pub const MAX_AGENT_MODEL_ID_BYTES: usize = 96;
pub const MAX_AGENT_EFFORT_BYTES: usize = 24;
pub const MAX_AGENT_BADGE_CHARS: usize = 48;
pub const MAX_AGENT_NOTICE_CHARS: usize = 240;

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum WireCodecError {
    #[error("wire frame of {0} bytes exceeds maximum {1} bytes")]
    FrameTooLarge(usize, usize),
    #[error("wire envelope contains no payload")]
    EmptyEnvelope,
    #[error("initial handshake frame must carry a Hello payload")]
    UnexpectedHandshakePayload,
    #[error("protobuf decode failed: {0}")]
    Decode(#[from] prost::DecodeError),
    #[error(transparent)]
    Validation(#[from] ProtocolValidationError),
}

#[derive(Clone, PartialEq, Eq)]
pub struct RedactedToken(String);

impl RedactedToken {
    /// # Errors
    /// Returns [`ProtocolValidationError::InvalidToken`] if outside length or ASCII bounds.
    pub fn parse(raw: &str) -> Result<Self, ProtocolValidationError> {
        validate_token_format(raw).map(|()| Self(raw.to_string()))
    }

    #[must_use]
    pub fn matches(&self, candidate: &str) -> bool {
        token_matches(&self.0, candidate)
    }
}

impl fmt::Debug for RedactedToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RedactedToken([REDACTED])")
    }
}

impl Drop for RedactedToken {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

#[must_use]
pub fn token_matches(expected: &str, candidate: &str) -> bool {
    if validate_token_format(expected).is_err() || validate_token_format(candidate).is_err() {
        return false;
    }
    let (a, b) = (expected.as_bytes(), candidate.as_bytes());
    (0..a.len().max(b.len())).fold(u8::from(a.len() != b.len()), |acc, i| {
        acc | (a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0))
    }) == 0
}

impl PromptAction {
    #[must_use]
    pub fn approve(prompt_id: impl Into<String>) -> Self {
        Self {
            prompt_id: prompt_id.into(),
            decision: PromptDecision::Approve as i32,
            reply_text: String::new(),
        }
    }

    #[must_use]
    pub fn reject(prompt_id: impl Into<String>) -> Self {
        Self {
            prompt_id: prompt_id.into(),
            decision: PromptDecision::Reject as i32,
            reply_text: String::new(),
        }
    }

    #[must_use]
    pub fn reply_text(prompt_id: impl Into<String>, reply_text: impl Into<String>) -> Self {
        Self {
            prompt_id: prompt_id.into(),
            decision: PromptDecision::ReplyText as i32,
            reply_text: reply_text.into(),
        }
    }
}

use WireCodecError as WErr;

/// # Errors
/// Returns [`WireCodecError::EmptyEnvelope`] or [`WireCodecError::FrameTooLarge`].
pub fn encode_envelope(envelope: &SyncEnvelope) -> Result<Vec<u8>, WireCodecError> {
    envelope.payload.as_ref().ok_or(WErr::EmptyEnvelope)?;
    let len = envelope.encoded_len();
    check_frame_size(len, MAX_FRAME_BYTES)?;
    let mut buf = Vec::with_capacity(len);
    envelope
        .encode(&mut buf)
        .map_err(|_| WErr::FrameTooLarge(len, MAX_FRAME_BYTES))?;
    Ok(buf)
}

/// # Errors
/// Returns [`WireCodecError`] when oversized, malformed, or missing a payload variant.
pub fn decode_envelope(bytes: &[u8]) -> Result<SyncEnvelope, WireCodecError> {
    check_frame_size(bytes.len(), MAX_FRAME_BYTES)?;
    let env = SyncEnvelope::decode(bytes)?;
    env.payload.is_some().then_some(env).ok_or(WErr::EmptyEnvelope)
}

/// # Errors
/// Returns [`WireCodecError`] if frame bounds, protobuf syntax, or semantic invariants fail.
pub fn decode_and_sanitize_envelope(bytes: &[u8]) -> Result<SyncEnvelope, WireCodecError> {
    Ok(validate_and_sanitize_envelope(decode_envelope(bytes)?)?)
}

/// # Errors
/// Returns [`WireCodecError`] if oversized, malformed, not a [`Hello`], or invalid.
pub fn decode_hello_frame(bytes: &[u8]) -> Result<Hello, WireCodecError> {
    check_frame_size(bytes.len(), MAX_HELLO_BYTES)?;
    match SyncEnvelope::decode(bytes)?.payload {
        Some(EnvelopePayload::Hello(hello)) => Ok(validate_and_sanitize_hello(hello)?),
        Some(_) => Err(WErr::UnexpectedHandshakePayload),
        None => Err(WErr::EmptyEnvelope),
    }
}

fn check_frame_size(len: usize, max: usize) -> Result<(), WireCodecError> {
    (len <= max).then_some(()).ok_or(WErr::FrameTooLarge(len, max))
}
