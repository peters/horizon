use std::collections::HashSet;

use crate::sanitize::{check_owner, ensure};
use crate::{
    AgentEffortOption, AgentModelCatalog, AgentModelOption, AgentModelWait, AgentModelWaitState, MAX_AGENT_BADGE_CHARS,
    MAX_AGENT_EFFORT_BYTES, MAX_AGENT_MODEL_CATALOGS, MAX_AGENT_MODEL_EFFORTS, MAX_AGENT_MODEL_ID_BYTES,
    MAX_AGENT_MODELS, MAX_AGENT_NOTICE_CHARS, MAX_LABEL_CHARS, PanelKind, ProtocolValidationError, SetAgentModelAction,
    SetAgentModelWait, sanitize_label, validate_sync_id,
};

type VResult<T = ()> = Result<T, ProtocolValidationError>;
use ProtocolValidationError as VErr;

/// Whether `id` can be typed after an agent's model command: `1..=96` ASCII `[A-Za-z0-9._:/-]`,
/// no leading `-` and no `--`, so the agent never reads it as an option.
#[must_use]
pub fn is_valid_agent_model_id(id: &str) -> bool {
    (1..=MAX_AGENT_MODEL_ID_BYTES).contains(&id.len())
        && !id.starts_with('-')
        && !id.contains("--")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'/' | b'-'))
}

/// Whether `effort` is a level name: `1..=24` ASCII `[a-z0-9_-]` with no leading `-`.
#[must_use]
pub fn is_valid_agent_effort(effort: &str) -> bool {
    (1..=MAX_AGENT_EFFORT_BYTES).contains(&effort.len())
        && !effort.starts_with('-')
        && effort
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

/// Whether a panel kind is a coding agent that can carry a model catalog.
#[must_use]
pub const fn is_agent_panel_kind(kind: PanelKind) -> bool {
    matches!(
        kind,
        PanelKind::Codex
            | PanelKind::Claude
            | PanelKind::OpenCode
            | PanelKind::Agy
            | PanelKind::KiloCode
            | PanelKind::Pi
            | PanelKind::Grok
    )
}

pub(crate) fn sanitize_agent_model_catalogs(catalogs: &mut [AgentModelCatalog], owner: Option<&str>) -> VResult {
    ensure(
        catalogs.len() <= MAX_AGENT_MODEL_CATALOGS,
        VErr::CountExceeded("agent_models", catalogs.len(), MAX_AGENT_MODEL_CATALOGS),
    )?;
    let mut seen = HashSet::with_capacity(catalogs.len());
    for catalog in catalogs {
        check_owner(&mut catalog.node_id, owner, "agent_models.node_id")?;
        let kind = PanelKind::try_from(catalog.kind).map_err(|_| VErr::InvalidPayload("agent_models.kind"))?;
        ensure(is_agent_panel_kind(kind), VErr::InvalidPayload("agent_models.kind"))?;
        ensure(
            seen.insert((catalog.node_id.clone(), catalog.kind)),
            VErr::IdentityConflict("agent_models"),
        )?;
        sanitize_agent_models(&mut catalog.models)?;
    }
    Ok(())
}

fn sanitize_agent_models(models: &mut [AgentModelOption]) -> VResult {
    ensure(
        models.len() <= MAX_AGENT_MODELS,
        VErr::CountExceeded("agent_models.models", models.len(), MAX_AGENT_MODELS),
    )?;
    let mut seen = HashSet::with_capacity(models.len());
    for model in models {
        ensure(
            is_valid_agent_model_id(&model.id),
            VErr::InvalidId("agent_models.model.id"),
        )?;
        ensure(
            seen.insert(model.id.clone()),
            VErr::IdentityConflict("agent_models.models"),
        )?;
        let label = sanitize_label(&model.label, MAX_LABEL_CHARS);
        model.label = if label.trim().is_empty() {
            model.id.clone()
        } else {
            label
        };
        model.description = sanitize_label(&model.description, MAX_LABEL_CHARS);
        ensure(
            model.efforts.len() <= MAX_AGENT_MODEL_EFFORTS,
            VErr::CountExceeded("agent_models.efforts", model.efforts.len(), MAX_AGENT_MODEL_EFFORTS),
        )?;
        let mut levels = HashSet::with_capacity(model.efforts.len());
        for effort in &model.efforts {
            ensure(is_valid_agent_effort(effort), VErr::InvalidId("agent_models.effort"))?;
            ensure(
                levels.insert(effort.as_str()),
                VErr::IdentityConflict("agent_models.efforts"),
            )?;
        }
        if !levels.contains(model.default_effort.as_str()) {
            model.default_effort.clear();
        }
        sanitize_badge(&mut model.badge, &mut model.badge_warning);
        model.notice = sanitize_label(&model.notice, MAX_AGENT_NOTICE_CHARS);
        model.effort_description = sanitize_label(&model.effort_description, MAX_AGENT_NOTICE_CHARS);
        sanitize_effort_options(&mut model.effort_options, &model.efforts);
    }
    Ok(())
}

/// Keep one named option for each listed level, in the order of `efforts`, and drop the others.
fn sanitize_effort_options(options: &mut Vec<AgentEffortOption>, efforts: &[String]) {
    let mut kept = Vec::with_capacity(options.len().min(efforts.len()));
    for level in efforts {
        if let Some(mut option) = options.iter().find(|o| &o.id == level).cloned() {
            let label = sanitize_label(&option.label, MAX_LABEL_CHARS);
            option.label = if label.is_empty() { level.clone() } else { label };
            sanitize_badge(&mut option.badge, &mut option.badge_warning);
            kept.push(option);
        }
    }
    *options = kept;
}

fn sanitize_badge(badge: &mut String, warning: &mut bool) {
    *badge = sanitize_label(badge, MAX_AGENT_BADGE_CHARS);
    *warning &= !badge.is_empty();
}

/// The model change that a panel reports, or `None` when a device could not show it: an unknown state, or a model that
/// the home could not type.
#[must_use]
pub fn sanitize_agent_model_wait(wait: Option<AgentModelWait>) -> Option<AgentModelWait> {
    let mut wait = wait?;
    let state = AgentModelWaitState::try_from(wait.state).ok()?;
    if state == AgentModelWaitState::Unspecified || !is_valid_agent_model_id(&wait.model_id) {
        return None;
    }
    if !is_valid_agent_effort(&wait.effort) {
        wait.effort.clear();
    }
    wait.detail = if state == AgentModelWaitState::Failed {
        sanitize_label(&wait.detail, MAX_AGENT_NOTICE_CHARS)
    } else {
        String::new()
    };
    Some(wait)
}

pub(crate) fn validate_set_agent_model(a: SetAgentModelAction) -> VResult<SetAgentModelAction> {
    validate_sync_id(&a.panel_id, "board_action.set_agent_model.panel_id")?;
    let wait = SetAgentModelWait::try_from(a.wait)
        .map_err(|_| VErr::InvalidPayload("board_action.set_agent_model.wait"))?;
    if wait == SetAgentModelWait::KeepCurrent {
        ensure(
            a.model_id.is_empty() && a.effort.is_empty(),
            VErr::InvalidPayload("board_action.set_agent_model.wait"),
        )?;
        return Ok(a);
    }
    ensure(
        is_valid_agent_model_id(&a.model_id),
        VErr::InvalidId("board_action.set_agent_model.model_id"),
    )?;
    ensure(
        a.effort.is_empty() || is_valid_agent_effort(&a.effort),
        VErr::InvalidId("board_action.set_agent_model.effort"),
    )?;
    Ok(a)
}
