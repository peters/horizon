//! Wire bounds, validation, sanitization, and error reply builder for `story-actions-v1`.

use crate::agent_model::{is_valid_agent_effort, is_valid_agent_model_id};
use crate::folder_list::validate_folder_abs_path;
use crate::sanitize::{ensure, validate_opt_id};
use crate::{
    MAX_AGENT_EFFORT_BYTES, MAX_ID_BYTES, MAX_PATH_BYTES, MAX_STORY_STEP_CHARS, MAX_STORY_WORDS_CHARS,
    ProtocolValidationError, StoryActionKind, StoryActionReply, StoryActionRequest, StoryActionStatus, StorySettings,
    sanitize_story_words, validate_sync_id,
};

/// Exact byte length of `StoryActionRequest.action_id` and `StoryActionReply.action_id`.
pub const STORY_ACTION_ID_BYTES: usize = 16;

/// Maximum `StorySettings.runpod_usd` allowed on a story action request.
pub const MAX_STORY_RUNPOD_USD: u32 = 1_000;

/// Maximum raw byte length accepted on the wire for `words` before sanitization.
pub const MAX_STORY_ACTION_RAW_WORDS_BYTES: usize = 16_384;

/// Maximum raw byte length accepted on the wire for `hand_over.step` before sanitization.
pub const MAX_STORY_ACTION_RAW_STEP_BYTES: usize = 512;

type VResult<T = ()> = Result<T, ProtocolValidationError>;
use ProtocolValidationError as VErr;

/// Build a non-`Ok` [`StoryActionReply`] with empty `story_id` and `panel_id`.
///
/// Echoes `action_id` when it has exact length [`STORY_ACTION_ID_BYTES`], and leaves it empty
/// otherwise so `INVALID` replies for bad action IDs still satisfy reply bounds.
#[must_use]
pub fn story_action_error_reply(
    node_id: impl Into<String>,
    request_id: u64,
    action_id: &[u8],
    status: StoryActionStatus,
) -> StoryActionReply {
    let echoed = if action_id.len() == STORY_ACTION_ID_BYTES {
        action_id.to_vec()
    } else {
        Vec::new()
    };
    StoryActionReply {
        node_id: node_id.into(),
        request_id,
        action_id: echoed,
        status: status as i32,
        story_id: String::new(),
        panel_id: String::new(),
    }
}

/// Whether `speed` is a well-formed speed token (case-insensitive ASCII word, no leading `-`).
#[must_use]
pub fn is_valid_story_speed_token(speed: &str) -> bool {
    (1..=MAX_AGENT_EFFORT_BYTES).contains(&speed.len())
        && !speed.starts_with('-')
        && speed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// Checks semantic bounds of a [`StoryActionRequest`] before hub relay or home execution.
///
/// Returns `Ok(())` when the request satisfies all `story-actions-v1` bounds (`action_id` = 16 bytes,
/// sanitized `words` = `1..=2_000` characters, `runpod_usd <= 1_000`, valid IDs, paths, and tokens),
/// or `Err(reason)` so the hub or home refuses it with [`StoryActionStatus::Invalid`].
///
/// # Errors
/// Returns a static field label describing which action rule failed.
pub fn validate_story_action_request(req: &StoryActionRequest) -> Result<(), &'static str> {
    if req.action_id.len() != STORY_ACTION_ID_BYTES {
        return Err("story_action_request.action_id");
    }
    let Some(action) = &req.action else {
        return Err("story_action_request.action");
    };
    match action {
        StoryActionKind::Start(start) => {
            check_action_words(&start.words)?;
            if !start.workspace_id.is_empty() && validate_sync_id(&start.workspace_id, "workspace_id").is_err() {
                return Err("story_action_start.workspace_id");
            }
            if !start.cwd.is_empty() && validate_folder_abs_path(&start.cwd, "cwd").is_err() {
                return Err("story_action_start.cwd");
            }
            if let Some(settings) = &start.settings {
                check_action_settings(settings)?;
            }
        }
        StoryActionKind::Settings(settings) => {
            if validate_sync_id(&settings.story_id, "story_id").is_err() {
                return Err("story_action_settings.story_id");
            }
            let Some(inner) = &settings.settings else {
                return Err("story_action_settings.settings");
            };
            check_action_settings(inner)?;
        }
        StoryActionKind::MakeFromPanel(make) => {
            if validate_sync_id(&make.panel_id, "panel_id").is_err() {
                return Err("story_action_make_from_panel.panel_id");
            }
        }
        StoryActionKind::HandOver(hand_over) => {
            if validate_sync_id(&hand_over.story_id, "story_id").is_err() {
                return Err("story_action_hand_over.story_id");
            }
            if !hand_over.piece_id.is_empty() && validate_sync_id(&hand_over.piece_id, "piece_id").is_err() {
                return Err("story_action_hand_over.piece_id");
            }
            if !hand_over.piece_id.is_empty() && !hand_over.step.trim().is_empty() {
                return Err("story_action_hand_over.target");
            }
            check_action_words(&hand_over.words)?;
            if let Some(settings) = &hand_over.settings {
                check_action_settings(settings)?;
            }
        }
    }
    Ok(())
}

fn check_action_words(raw: &str) -> Result<(), &'static str> {
    let (clean, was_cut) = sanitize_story_words(raw, MAX_STORY_WORDS_CHARS);
    if clean.is_empty() || was_cut {
        return Err("story_action.words");
    }
    Ok(())
}

fn check_action_settings(settings: &StorySettings) -> Result<(), &'static str> {
    if settings.runpod_usd > MAX_STORY_RUNPOD_USD {
        return Err("story_settings.runpod_usd");
    }
    if !settings.model.is_empty() && !is_valid_agent_model_id(&settings.model) {
        return Err("story_settings.model");
    }
    if !settings.effort.is_empty() && !is_valid_agent_effort(&settings.effort) {
        return Err("story_settings.effort");
    }
    if !settings.speed.is_empty() && !is_valid_story_speed_token(&settings.speed) {
        return Err("story_settings.speed");
    }
    Ok(())
}

pub(crate) fn sanitize_story_action_request(mut req: StoryActionRequest) -> VResult<StoryActionRequest> {
    validate_sync_id(&req.node_id, "story_action_request.node_id")?;
    ensure(
        req.request_id > 0,
        VErr::InvalidPayload("story_action_request.request_id"),
    )?;
    ensure(
        req.action_id.len() <= MAX_ID_BYTES,
        VErr::FieldTooLong("story_action_request.action_id", MAX_ID_BYTES),
    )?;
    match &mut req.action {
        Some(StoryActionKind::Start(start)) => {
            ensure(
                start.words.len() <= MAX_STORY_ACTION_RAW_WORDS_BYTES,
                VErr::FieldTooLong("story_action_start.words", MAX_STORY_ACTION_RAW_WORDS_BYTES),
            )?;
            ensure(
                start.workspace_id.len() <= MAX_ID_BYTES,
                VErr::FieldTooLong("story_action_start.workspace_id", MAX_ID_BYTES),
            )?;
            ensure(
                start.cwd.len() <= MAX_PATH_BYTES,
                VErr::FieldTooLong("story_action_start.cwd", MAX_PATH_BYTES),
            )?;
            // Preserve whether cleaned words exceeded MAX_STORY_WORDS_CHARS so the hub replies INVALID.
            let (clean, _) = sanitize_story_words(&start.words, MAX_STORY_WORDS_CHARS + 1);
            start.words = clean;
            if let Some(settings) = &mut start.settings {
                bound_action_settings(settings)?;
            }
        }
        Some(StoryActionKind::Settings(settings)) => {
            ensure(
                settings.story_id.len() <= MAX_ID_BYTES,
                VErr::FieldTooLong("story_action_settings.story_id", MAX_ID_BYTES),
            )?;
            if let Some(inner) = &mut settings.settings {
                bound_action_settings(inner)?;
            }
        }
        Some(StoryActionKind::MakeFromPanel(make)) => {
            ensure(
                make.panel_id.len() <= MAX_ID_BYTES,
                VErr::FieldTooLong("story_action_make_from_panel.panel_id", MAX_ID_BYTES),
            )?;
        }
        Some(StoryActionKind::HandOver(hand_over)) => {
            ensure(
                hand_over.story_id.len() <= MAX_ID_BYTES,
                VErr::FieldTooLong("story_action_hand_over.story_id", MAX_ID_BYTES),
            )?;
            ensure(
                hand_over.piece_id.len() <= MAX_ID_BYTES,
                VErr::FieldTooLong("story_action_hand_over.piece_id", MAX_ID_BYTES),
            )?;
            ensure(
                hand_over.step.len() <= MAX_STORY_ACTION_RAW_STEP_BYTES,
                VErr::FieldTooLong("story_action_hand_over.step", MAX_STORY_ACTION_RAW_STEP_BYTES),
            )?;
            ensure(
                hand_over.words.len() <= MAX_STORY_ACTION_RAW_WORDS_BYTES,
                VErr::FieldTooLong("story_action_hand_over.words", MAX_STORY_ACTION_RAW_WORDS_BYTES),
            )?;
            hand_over.step = super::sanitize_plain_label(&hand_over.step, MAX_STORY_STEP_CHARS);
            let (clean, _) = sanitize_story_words(&hand_over.words, MAX_STORY_WORDS_CHARS + 1);
            hand_over.words = clean;
            if let Some(settings) = &mut hand_over.settings {
                bound_action_settings(settings)?;
            }
        }
        None => {}
    }
    Ok(req)
}

fn bound_action_settings(settings: &mut StorySettings) -> VResult {
    settings.agent = settings.agent() as i32;
    ensure(
        settings.model.len() <= MAX_ID_BYTES,
        VErr::FieldTooLong("story_settings.model", MAX_ID_BYTES),
    )?;
    ensure(
        settings.effort.len() <= MAX_ID_BYTES,
        VErr::FieldTooLong("story_settings.effort", MAX_ID_BYTES),
    )?;
    ensure(
        settings.speed.len() <= MAX_ID_BYTES,
        VErr::FieldTooLong("story_settings.speed", MAX_ID_BYTES),
    )?;
    Ok(())
}

pub(crate) fn sanitize_story_action_reply(reply: StoryActionReply) -> VResult<StoryActionReply> {
    validate_sync_id(&reply.node_id, "story_action_reply.node_id")?;
    ensure(
        reply.request_id > 0,
        VErr::InvalidPayload("story_action_reply.request_id"),
    )?;
    let status = reply.status();
    ensure(
        status != StoryActionStatus::Unspecified,
        VErr::InvalidPayload("story_action_reply.status"),
    )?;
    let action_id_ok = if status == StoryActionStatus::Invalid {
        reply.action_id.is_empty() || reply.action_id.len() == STORY_ACTION_ID_BYTES
    } else {
        reply.action_id.len() == STORY_ACTION_ID_BYTES
    };
    ensure(action_id_ok, VErr::InvalidPayload("story_action_reply.action_id"))?;
    validate_opt_id(&reply.story_id, "story_action_reply.story_id")?;
    validate_opt_id(&reply.panel_id, "story_action_reply.panel_id")?;
    ensure(
        status == StoryActionStatus::Ok || reply.panel_id.is_empty(),
        VErr::InvalidPayload("story_action_reply.panel_id"),
    )?;
    Ok(reply)
}
