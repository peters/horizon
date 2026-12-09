//! Pure model and effort matching rules for the shared-design model picker and
//! composer model chip.

use std::time::{Duration, Instant};

use horizon_core::agent_work::AgentModelInUse;
use horizon_core::sync::{SyncAgentModelCatalog, SyncAgentModelOption};

/// Duration to keep showing a freshly delivered model change while waiting for
/// the agent screen or transcript to catch up.
pub const MODEL_CHANGE_SETTLE_WINDOW: Duration = Duration::from_secs(10);
/// Duration to show a model change failure state on the chip.
pub const MODEL_CHANGE_FAILURE_WINDOW: Duration = Duration::from_secs(4);

/// Effective model ID and effort level matched against a catalog.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelSelection {
    pub model_id: Option<String>,
    pub effort: Option<String>,
}

/// Display state of the composer model chip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelChipState {
    pub model: String,
    pub effort: Option<String>,
    pub is_pending: bool,
    pub is_failed: bool,
}

/// Lifecycle of a local desktop model change initiated from the picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelChangeState {
    Pending {
        model_id: String,
        effort: String,
    },
    Done {
        model_id: String,
        effort: String,
        finished_at: Instant,
    },
    Kept {
        model_id: String,
        effort: String,
    },
    Failed {
        detail: String,
        failed_at: Instant,
    },
}

impl ModelChangeState {
    #[must_use]
    pub const fn is_pending(&self) -> bool {
        matches!(self, Self::Pending { .. })
    }

    #[must_use]
    pub fn is_failed_at(&self, now: Instant) -> bool {
        matches!(
            self,
            Self::Failed { failed_at, .. } if now.saturating_duration_since(*failed_at) < MODEL_CHANGE_FAILURE_WINDOW
        )
    }

    #[must_use]
    pub fn failure_detail_at(&self, now: Instant) -> Option<&str> {
        match self {
            Self::Failed { detail, failed_at }
                if now.saturating_duration_since(*failed_at) < MODEL_CHANGE_FAILURE_WINDOW =>
            {
                Some(detail.as_str())
            }
            _ => None,
        }
    }
}

/// One effort choice shown on the Effort page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffortChoice {
    pub id: String,
    pub label: String,
    pub badge: String,
    pub badge_warning: bool,
}

/// Action taken when a person activates a model row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelRowAction {
    /// Current model is unknown and this option offers more than one effort:
    /// open the Effort sub-page for this model.
    ChooseEffort(String),
    /// Send the model change immediately (or close if unchanged).
    Send {
        model_id: String,
        effort: String,
        unchanged: bool,
    },
}

/// Main models (`more == false`) in catalog order.
#[must_use]
pub fn main_models(catalog: &SyncAgentModelCatalog) -> Vec<&SyncAgentModelOption> {
    catalog.models.iter().filter(|opt| !opt.more).collect()
}

/// Further models (`more == true`) in catalog order.
#[must_use]
pub fn more_models(catalog: &SyncAgentModelCatalog) -> Vec<&SyncAgentModelOption> {
    catalog.models.iter().filter(|opt| opt.more).collect()
}

/// Display name of a catalog option (`label` if non-empty, else `id`).
#[must_use]
pub fn option_name(option: &SyncAgentModelOption) -> &str {
    if option.label.is_empty() {
        &option.id
    } else {
        &option.label
    }
}

/// Human-readable fallback name for an effort level ID.
#[must_use]
pub fn plain_effort_name(level: &str) -> String {
    if level.eq_ignore_ascii_case("xhigh") {
        return "Extra".to_owned();
    }
    let mut chars = level.chars();
    match chars.next() {
        Some(first) => {
            let mut out = first.to_uppercase().to_string();
            out.push_str(&chars.as_str().to_ascii_lowercase());
            out
        }
        None => String::new(),
    }
}

/// Effort choices for `option` in catalog order, with catalog labels and badges.
#[must_use]
pub fn effort_choices(option: &SyncAgentModelOption) -> Vec<EffortChoice> {
    option
        .efforts
        .iter()
        .map(|level| {
            if let Some(named) = option.effort_options.iter().find(|opt| opt.id == *level) {
                EffortChoice {
                    id: level.clone(),
                    label: if named.label.is_empty() {
                        plain_effort_name(level)
                    } else {
                        named.label.clone()
                    },
                    badge: named.badge.clone(),
                    badge_warning: named.badge_warning,
                }
            } else {
                EffortChoice {
                    id: level.clone(),
                    label: plain_effort_name(level),
                    badge: String::new(),
                    badge_warning: false,
                }
            }
        })
        .collect()
}

/// Display label for `level` on `option`, falling back to [`plain_effort_name`].
#[must_use]
pub fn effort_name(level: &str, option: Option<&SyncAgentModelOption>) -> String {
    option
        .and_then(|opt| {
            effort_choices(opt)
                .into_iter()
                .find(|choice| choice.id.eq_ignore_ascii_case(level))
                .map(|choice| choice.label)
        })
        .unwrap_or_else(|| plain_effort_name(level))
}

/// Pick the effort to send when switching to `option` from `current_effort`.
#[must_use]
pub fn effort_for_model_change(option: &SyncAgentModelOption, current_effort: Option<&str>) -> String {
    if let Some(current) = current_effort
        && let Some(matched) = option.efforts.iter().find(|e| e.eq_ignore_ascii_case(current))
    {
        return matched.clone();
    }
    if !option.default_effort.is_empty() {
        return option.default_effort.clone();
    }
    String::new()
}

/// Decide what activating `option` does given `current` selection.
#[must_use]
pub fn row_action(option: &SyncAgentModelOption, current: &ModelSelection) -> ModelRowAction {
    if current.model_id.is_none() {
        if option.efforts.len() > 1 {
            return ModelRowAction::ChooseEffort(option.id.clone());
        }
        return ModelRowAction::Send {
            model_id: option.id.clone(),
            effort: option.efforts.first().cloned().unwrap_or_default(),
            unchanged: false,
        };
    }
    let effort = effort_for_model_change(option, current.effort.as_deref());
    let unchanged = current.model_id.as_deref() == Some(option.id.as_str());
    ModelRowAction::Send {
        model_id: option.id.clone(),
        effort,
        unchanged,
    }
}

/// Match a screen or combined model label against `catalog` by longest
/// case-insensitive prefix on option `label` or `id`, then match an effort
/// level as a whole word in the remaining text.
#[must_use]
pub fn match_current_label(label: Option<&str>, catalog: &SyncAgentModelCatalog) -> ModelSelection {
    let Some(raw) = label.map(str::trim).filter(|s| !s.is_empty()) else {
        return ModelSelection::default();
    };
    let lower = raw.to_ascii_lowercase();
    let mut best: Option<(&SyncAgentModelOption, usize)> = None;
    for option in &catalog.models {
        for candidate in [option.label.as_str(), option.id.as_str()] {
            let trimmed = candidate.trim();
            if trimmed.is_empty() {
                continue;
            }
            let cand_lower = trimmed.to_ascii_lowercase();
            if prefix_word_match(&lower, &cand_lower) && best.is_none_or(|(_, len)| cand_lower.len() > len) {
                best = Some((option, cand_lower.len()));
            }
        }
    }
    let Some((option, matched_len)) = best else {
        return ModelSelection::default();
    };
    let remainder = &lower[matched_len..];
    let effort = option
        .efforts
        .iter()
        .find(|level| {
            let level_lower = level.to_ascii_lowercase();
            contains_whole_word(remainder, &level_lower)
                || option
                    .effort_options
                    .iter()
                    .find(|e| e.id == **level && !e.label.is_empty())
                    .is_some_and(|e| contains_whole_word(remainder, &e.label.to_ascii_lowercase()))
        })
        .cloned();
    ModelSelection {
        model_id: Some(option.id.clone()),
        effort,
    }
}

fn prefix_word_match(haystack: &str, needle: &str) -> bool {
    let Some(rest) = haystack.strip_prefix(needle) else {
        return false;
    };
    rest.is_empty() || rest.chars().next().is_some_and(|c| !c.is_alphanumeric())
}

fn contains_whole_word(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(offset) = haystack[start..].find(needle) {
        let abs = start + offset;
        let end = abs + needle.len();
        let left_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
        let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

/// Combine the live screen label with the transcript's last-request model.
#[must_use]
pub fn current_label(
    screen: Option<&str>,
    in_use: Option<&AgentModelInUse>,
    catalog: Option<&SyncAgentModelCatalog>,
) -> Option<String> {
    let Some(in_use) = in_use.filter(|m| !m.model.is_empty()) else {
        return screen.map(str::to_owned);
    };
    let option = catalog.and_then(|cat| cat.models.iter().find(|opt| opt.id == in_use.model));
    let model_name = option.map_or(in_use.model.as_str(), option_name);
    let last_request = if in_use.effort.is_empty() {
        model_name.to_owned()
    } else {
        format!("{model_name} · {}", in_use.effort)
    };
    let (Some(screen_str), Some(cat)) = (screen, catalog) else {
        return Some(screen.map_or(last_request, str::to_owned));
    };
    let shown = match_current_label(Some(screen_str), cat);
    let Some(shown_id) = shown.model_id else {
        return Some(last_request);
    };
    if shown.effort.is_none() && shown_id == in_use.model && !in_use.effort.is_empty() {
        return Some(format!("{screen_str} · {}", in_use.effort));
    }
    Some(screen_str.to_owned())
}

/// Effective model and effort for the chip and picker: screen/transcript match
/// first, overridden by a pending or settling change, or a kept fallback when
/// neither screen nor transcript names a model yet.
#[must_use]
pub fn effective_selection(
    screen_label: Option<&str>,
    change: Option<&ModelChangeState>,
    catalog: &SyncAgentModelCatalog,
    now: Instant,
) -> ModelSelection {
    let shown = match_current_label(screen_label, catalog);
    match change {
        Some(ModelChangeState::Pending { model_id, effort }) => ModelSelection {
            model_id: Some(model_id.clone()),
            effort: if effort.is_empty() {
                shown.effort
            } else {
                Some(effort.clone())
            },
        },
        Some(ModelChangeState::Done {
            model_id,
            effort,
            finished_at,
        }) if now.saturating_duration_since(*finished_at) < MODEL_CHANGE_SETTLE_WINDOW
            && (shown.model_id.as_deref() != Some(model_id.as_str())
                || (!effort.is_empty()
                    && !shown.effort.as_deref().is_some_and(|e| e.eq_ignore_ascii_case(effort)))) =>
        {
            ModelSelection {
                model_id: Some(model_id.clone()),
                effort: (!effort.is_empty()).then(|| effort.clone()),
            }
        }
        Some(ModelChangeState::Kept { model_id, effort }) if shown.model_id.is_none() => ModelSelection {
            model_id: Some(model_id.clone()),
            effort: (!effort.is_empty()).then(|| effort.clone()),
        },
        _ => shown,
    }
}

/// Compute the model chip state for the composer. Returns `None` when no
/// catalog model matches (caller falls back to screen label or `"Model"`).
#[must_use]
pub fn chip_state(
    screen_label: Option<&str>,
    change: Option<&ModelChangeState>,
    catalog: Option<&SyncAgentModelCatalog>,
    now: Instant,
) -> Option<ModelChipState> {
    let cat = catalog?;
    let current = effective_selection(screen_label, change, cat, now);
    let id = current.model_id.as_deref()?;
    let option = cat.models.iter().find(|opt| opt.id == id)?;
    let effort = current.effort.as_deref().and_then(|level| {
        option
            .efforts
            .iter()
            .any(|e| e.eq_ignore_ascii_case(level))
            .then(|| effort_name(level, Some(option)))
    });
    Some(ModelChipState {
        model: option_name(option).to_owned(),
        effort,
        is_pending: change.is_some_and(ModelChangeState::is_pending),
        is_failed: change.is_some_and(|c| c.is_failed_at(now)),
    })
}

#[cfg(test)]
mod tests {
    use horizon_core::sync::{SyncAgentEffortOption, SyncPanelKind};

    use super::*;

    fn sample_catalog() -> SyncAgentModelCatalog {
        SyncAgentModelCatalog {
            node_id: String::new(),
            kind: SyncPanelKind::Claude as i32,
            fetched_at_ms: 0,
            models: vec![
                SyncAgentModelOption {
                    id: "claude-opus-5-5".into(),
                    label: "Opus 5.5".into(),
                    description: "Deepest reasoning for complex tasks".into(),
                    efforts: vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
                    default_effort: "medium".into(),
                    more: false,
                    badge: String::new(),
                    badge_warning: false,
                    notice: String::new(),
                    effort_options: vec![
                        SyncAgentEffortOption {
                            id: "low".into(),
                            label: "Low".into(),
                            badge: String::new(),
                            badge_warning: false,
                        },
                        SyncAgentEffortOption {
                            id: "xhigh".into(),
                            label: "Extra".into(),
                            badge: "High usage".into(),
                            badge_warning: true,
                        },
                    ],
                    effort_description: "Higher effort uses more tokens.".into(),
                },
                SyncAgentModelOption {
                    id: "claude-sonnet-5-5".into(),
                    label: "Sonnet 5.5".into(),
                    description: "Fast everyday coding".into(),
                    efforts: vec!["low".into(), "medium".into(), "high".into()],
                    default_effort: "medium".into(),
                    more: false,
                    badge: "Recommended".into(),
                    badge_warning: false,
                    notice: String::new(),
                    effort_options: Vec::new(),
                    effort_description: String::new(),
                },
                SyncAgentModelOption {
                    id: "claude-haiku-4-5".into(),
                    label: "Haiku 4.5".into(),
                    description: "Lightweight".into(),
                    efforts: Vec::new(),
                    default_effort: String::new(),
                    more: true,
                    badge: "Legacy".into(),
                    badge_warning: true,
                    notice: "Older generation model".into(),
                    effort_options: Vec::new(),
                    effort_description: String::new(),
                },
            ],
        }
    }

    #[test]
    fn splits_main_and_more_models_and_maps_effort_names() {
        let cat = sample_catalog();
        assert_eq!(main_models(&cat).len(), 2);
        assert_eq!(more_models(&cat).len(), 1);
        let choices = effort_choices(&cat.models[0]);
        assert_eq!(choices.len(), 4);
        assert_eq!(choices[1].label, "Medium");
        assert_eq!(choices[3].label, "Extra");
        assert!(choices[3].badge_warning);
        assert_eq!(choices[3].badge, "High usage");
    }

    #[test]
    fn matches_current_label_and_combines_transcript_model_in_use() {
        let cat = sample_catalog();
        let in_use = AgentModelInUse {
            model: "claude-opus-5-5".into(),
            effort: "high".into(),
        };
        let label = current_label(None, Some(&in_use), Some(&cat));
        assert_eq!(label.as_deref(), Some("Opus 5.5 · high"));
        let chip = chip_state(label.as_deref(), None, Some(&cat), Instant::now()).expect("chip");
        assert_eq!(chip.model, "Opus 5.5");
        assert_eq!(chip.effort.as_deref(), Some("High"));
        assert!(!chip.is_pending);
    }

    #[test]
    fn unknown_current_model_opens_effort_for_multi_effort_and_sends_for_zero_effort() {
        let cat = sample_catalog();
        let unknown = ModelSelection::default();
        assert_eq!(
            row_action(&cat.models[0], &unknown),
            ModelRowAction::ChooseEffort("claude-opus-5-5".into())
        );
        assert_eq!(
            row_action(&cat.models[2], &unknown),
            ModelRowAction::Send {
                model_id: "claude-haiku-4-5".into(),
                effort: String::new(),
                unchanged: false,
            }
        );
    }

    #[test]
    fn known_current_model_keeps_compatible_effort_and_marks_unchanged() {
        let cat = sample_catalog();
        let current = ModelSelection {
            model_id: Some("claude-opus-5-5".into()),
            effort: Some("high".into()),
        };
        assert_eq!(
            row_action(&cat.models[0], &current),
            ModelRowAction::Send {
                model_id: "claude-opus-5-5".into(),
                effort: "high".into(),
                unchanged: true,
            }
        );
        assert_eq!(
            row_action(&cat.models[1], &current),
            ModelRowAction::Send {
                model_id: "claude-sonnet-5-5".into(),
                effort: "high".into(),
                unchanged: false,
            }
        );
    }
}
