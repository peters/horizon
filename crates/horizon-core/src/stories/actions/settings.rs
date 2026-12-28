//! Pure validation of story action agent, model, effort, speed, and permission switches.

use horizon_sync_protocol::{
    AgentModelCatalog, MAX_STORY_RUNPOD_USD, PanelKind as SyncPanelKind, StoryActionStatus,
    StorySettings as ProtoStorySettings, is_valid_agent_effort, is_valid_agent_model_id,
};

use crate::{Config, PanelKind, PresetConfig};

use super::StoredStorySettings;

/// Agent kinds that currently support `speed = FAST` (none in this change).
pub const FAST_SPEED_KINDS: &[PanelKind] = &[];

/// Lightweight, thread-safe snapshot of one configured agent preset on the home.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoryAgentPreset {
    pub kind: PanelKind,
    pub name: String,
    pub command: Option<String>,
    pub args: Vec<String>,
}

impl StoryAgentPreset {
    /// Extracts a snapshot from a [`PresetConfig`] if it represents an agent panel.
    #[must_use]
    pub fn from_preset(preset: &PresetConfig) -> Option<Self> {
        preset.kind.is_agent().then(|| Self {
            kind: preset.kind,
            name: preset.name.clone(),
            command: preset.command.clone(),
            args: preset.args.clone(),
        })
    }

    /// Whether `preset` still gives this snapshot.
    #[must_use]
    pub fn is_of(&self, preset: &PresetConfig) -> bool {
        self.kind == preset.kind
            && self.name == preset.name
            && self.command == preset.command
            && self.args == preset.args
    }
}

/// Validated agent preset, launch arguments, and normalized settings ready to launch a panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedAgentSettings {
    pub preset: StoryAgentPreset,
    pub stored: StoredStorySettings,
    pub launch_args: Vec<String>,
}

/// Validates `requested` (falling back to `fallback` when absent) for starting or handing
/// over an agent panel.
///
/// Rules:
/// - `runpod_usd` must be `0..=1_000`.
/// - `speed` must be empty or `NORMAL` (case-insensitive); `FAST` and unknown values give `INVALID`.
/// - `agent` must be an agent kind present in `presets`; absent kind gives `AGENT_MISSING`.
/// - `model` and `effort` must belong to the home's current catalog for that kind (empty means default).
/// - Launch arguments are built through [`crate::apply_agent_model_args`] without altering permission flags.
///
/// # Errors
/// Returns [`StoryActionStatus::AgentMissing`] or [`StoryActionStatus::Invalid`].
pub fn validate_and_resolve_settings(
    requested: Option<&ProtoStorySettings>,
    fallback: Option<&StoredStorySettings>,
    presets: &[StoryAgentPreset],
    catalog_for: impl Fn(SyncPanelKind) -> Option<AgentModelCatalog>,
) -> Result<ResolvedAgentSettings, StoryActionStatus> {
    let mut stored = match (requested, fallback) {
        (Some(req), Some(fb)) => merge_with_fallback(req, fb),
        (Some(req), None) => StoredStorySettings::from_proto(req),
        (None, Some(fb)) => fb.clone(),
        (None, None) => return Err(StoryActionStatus::AgentMissing),
    };

    check_common_bounds(&mut stored)?;

    let raw_agent = requested.map_or(SyncPanelKind::Unspecified as i32, |r| r.agent);
    if raw_agent != SyncPanelKind::Unspecified as i32 {
        let sync_kind = SyncPanelKind::try_from(raw_agent).map_err(|_| StoryActionStatus::Invalid)?;
        let kind = Config::from_sync_panel_kind(sync_kind as i32);
        if !kind.is_agent() {
            return Err(StoryActionStatus::Invalid);
        }
    }

    let kind = stored.agent_panel_kind().ok_or(StoryActionStatus::AgentMissing)?;
    let preset = find_preset_for_kind(presets, kind).ok_or(StoryActionStatus::AgentMissing)?;
    check_speed_for_kind(&stored.speed, kind)?;
    check_model_and_effort(kind, &stored.model, &stored.effort, catalog_for)?;

    let launch_args = crate::apply_agent_model_args(kind, &preset.args, &stored.model, &stored.effort);
    Ok(ResolvedAgentSettings {
        preset: preset.clone(),
        stored,
        launch_args,
    })
}

/// Validates a `settings` update action for an existing story.
///
/// Unlike `start`, an `Unspecified` agent is allowed when updating permission switches alone
/// (with empty `model` and `effort`). When an agent is specified, it must exist in `presets`
/// and any `model`/`effort` must exist in the current catalog.
///
/// # Errors
/// Returns [`StoryActionStatus::AgentMissing`] or [`StoryActionStatus::Invalid`].
pub fn validate_settings_update(
    requested: &ProtoStorySettings,
    presets: &[StoryAgentPreset],
    catalog_for: impl Fn(SyncPanelKind) -> Option<AgentModelCatalog>,
) -> Result<StoredStorySettings, StoryActionStatus> {
    let mut stored = StoredStorySettings::from_proto(requested);
    check_common_bounds(&mut stored)?;

    if requested.agent == SyncPanelKind::Unspecified as i32 {
        if !stored.model.is_empty() || !stored.effort.is_empty() {
            return Err(StoryActionStatus::Invalid);
        }
        return Ok(stored);
    }

    let sync_kind = SyncPanelKind::try_from(requested.agent).map_err(|_| StoryActionStatus::Invalid)?;
    let kind = Config::from_sync_panel_kind(sync_kind as i32);
    if !kind.is_agent() {
        return Err(StoryActionStatus::Invalid);
    }
    if find_preset_for_kind(presets, kind).is_none() {
        return Err(StoryActionStatus::AgentMissing);
    }
    check_speed_for_kind(&stored.speed, kind)?;
    check_model_and_effort(kind, &stored.model, &stored.effort, catalog_for)?;
    Ok(stored)
}

fn merge_with_fallback(req: &ProtoStorySettings, fallback: &StoredStorySettings) -> StoredStorySettings {
    let mut merged = StoredStorySettings::from_proto(req);
    if req.agent == SyncPanelKind::Unspecified as i32 {
        merged.agent.clone_from(&fallback.agent);
        if merged.model.is_empty() && merged.effort.is_empty() {
            merged.model.clone_from(&fallback.model);
            merged.effort.clone_from(&fallback.effort);
        }
    }
    merged
}

fn check_common_bounds(stored: &mut StoredStorySettings) -> Result<(), StoryActionStatus> {
    if stored.runpod_usd > MAX_STORY_RUNPOD_USD {
        return Err(StoryActionStatus::Invalid);
    }
    if stored.speed.is_empty() || stored.speed.eq_ignore_ascii_case("normal") {
        if !stored.speed.is_empty() {
            "normal".clone_into(&mut stored.speed);
        }
        Ok(())
    } else if stored.speed.eq_ignore_ascii_case("fast") {
        // Fast is validated per-kind in `check_speed_for_kind` (none supported today -> Invalid).
        "fast".clone_into(&mut stored.speed);
        Err(StoryActionStatus::Invalid)
    } else {
        Err(StoryActionStatus::Invalid)
    }
}

fn check_speed_for_kind(speed: &str, kind: PanelKind) -> Result<(), StoryActionStatus> {
    if speed.is_empty() || speed.eq_ignore_ascii_case("normal") {
        return Ok(());
    }
    if speed.eq_ignore_ascii_case("fast") && FAST_SPEED_KINDS.contains(&kind) {
        return Ok(());
    }
    Err(StoryActionStatus::Invalid)
}

fn find_preset_for_kind(presets: &[StoryAgentPreset], kind: PanelKind) -> Option<&StoryAgentPreset> {
    let default_name = kind.display_name();
    presets
        .iter()
        .find(|p| p.kind == kind && p.name.trim().eq_ignore_ascii_case(default_name))
        .or_else(|| presets.iter().find(|p| p.kind == kind))
}

fn check_model_and_effort(
    kind: PanelKind,
    model: &str,
    effort: &str,
    catalog_for: impl Fn(SyncPanelKind) -> Option<AgentModelCatalog>,
) -> Result<(), StoryActionStatus> {
    if model.is_empty() && effort.is_empty() {
        return Ok(());
    }
    if model.is_empty() {
        // Effort belongs to a chosen model.
        return Err(StoryActionStatus::Invalid);
    }
    if !is_valid_agent_model_id(model) {
        return Err(StoryActionStatus::Invalid);
    }
    if !effort.is_empty() && !is_valid_agent_effort(effort) {
        return Err(StoryActionStatus::Invalid);
    }
    let sync_kind = Config::to_sync_panel_kind(kind);
    let Some(catalog) = catalog_for(sync_kind) else {
        return Err(StoryActionStatus::Invalid);
    };
    let Some(option) = catalog.models.iter().find(|opt| opt.id == model) else {
        return Err(StoryActionStatus::Invalid);
    };
    if !effort.is_empty() && !option.efforts.iter().any(|level| level == effort) {
        return Err(StoryActionStatus::Invalid);
    }
    Ok(())
}
