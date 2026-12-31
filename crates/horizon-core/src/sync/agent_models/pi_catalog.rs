//! Read Pi's configured models and supported thinking levels via Pi's JSONL RPC mode,
//! plus optional per-model thinking defaults from `<pi agent dir>/settings.json`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read as _;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use horizon_sync_protocol::{
    AgentModelOption, MAX_AGENT_MODELS, MAX_LABEL_CHARS, is_valid_agent_effort, is_valid_agent_model_id, sanitize_label,
};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::command::{MAX_COMMAND_OUTPUT_BYTES, run_agent_command_with_input};

const PI_RPC_COMMAND: &str = "pi --mode rpc --no-session --no-mcp --no-extensions --no-tools --no-skills --no-prompt-templates --no-themes --no-context-files";
const PI_RPC_STDIN: &[u8] =
    b"{\"id\":\"models\",\"type\":\"get_available_models\"}\n{\"id\":\"state\",\"type\":\"get_state\"}\n";
const MAX_SETTINGS_BYTES: u64 = 1024 * 1024;
const PI_THINKING_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];
const DEFAULT_THINKING_LEVEL: &str = "medium";

#[derive(Deserialize)]
struct RpcLine {
    #[serde(default)]
    command: String,
    #[serde(default)]
    success: bool,
    #[serde(default)]
    data: Value,
}

#[derive(Deserialize)]
struct AvailableModelsData {
    #[serde(default)]
    models: Vec<Value>,
}

#[derive(Deserialize)]
struct PiModel {
    provider: String,
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    reasoning: bool,
    #[serde(rename = "thinkingLevelMap", default)]
    thinking_level_map: Option<Map<String, Value>>,
    #[serde(default)]
    rank: Option<i64>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub(super) struct PiThinkingDefaults {
    #[serde(rename = "defaultThinkingLevel", default)]
    pub default_thinking_level: String,
    #[serde(rename = "modelThinkingLevels", default)]
    pub model_thinking_levels: HashMap<String, String>,
}

pub(super) fn read(stop: &AtomicBool) -> Option<Vec<AgentModelOption>> {
    let stdout = run_agent_command_with_input(PI_RPC_COMMAND, Some(PI_RPC_STDIN), stop)?;
    let defaults = read_settings_defaults();
    let models = parse(&stdout, &defaults);
    (!models.is_empty()).then_some(models)
}

fn pi_agent_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("PI_CODING_AGENT_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    let home = std::env::var_os("HOME").filter(|v| !v.is_empty())?;
    Some(PathBuf::from(home).join(".pi/agent"))
}

fn read_settings_defaults() -> PiThinkingDefaults {
    let Some(path) = pi_agent_dir().map(|dir| dir.join("settings.json")) else {
        return PiThinkingDefaults::default();
    };
    let mut bytes = Vec::new();
    let Ok(mut file) = fs::File::open(path) else {
        return PiThinkingDefaults::default();
    };
    if (&mut file)
        .take(MAX_SETTINGS_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_err()
        || !u64::try_from(bytes.len()).is_ok_and(|n| n <= MAX_SETTINGS_BYTES)
    {
        return PiThinkingDefaults::default();
    }
    serde_json::from_slice::<PiThinkingDefaults>(&bytes).unwrap_or_default()
}

/// Parse JSONL responses from `pi --mode rpc` (`get_available_models` and `get_state`).
pub(super) fn parse(stdout: &[u8], defaults: &PiThinkingDefaults) -> Vec<AgentModelOption> {
    if stdout.len() > MAX_COMMAND_OUTPUT_BYTES {
        return Vec::new();
    }
    let (Some(values), state_thinking) = parse_rpc_responses(stdout) else {
        return Vec::new();
    };

    let mut parsed_models: Vec<PiModel> = values
        .into_iter()
        .filter_map(|v| serde_json::from_value::<PiModel>(v).ok())
        .collect();

    // Match Pi's `--list-models` ordering: provider, rank (default 0), then model id.
    parsed_models.sort_by(|a, b| {
        a.provider
            .cmp(&b.provider)
            .then_with(|| a.rank.unwrap_or(0).cmp(&b.rank.unwrap_or(0)))
            .then_with(|| a.id.cmp(&b.id))
    });

    let fallback_thinking = state_thinking
        .or_else(|| {
            let level = defaults.default_thinking_level.to_ascii_lowercase();
            is_valid_agent_effort(&level).then_some(level)
        })
        .unwrap_or_else(|| DEFAULT_THINKING_LEVEL.to_owned());

    let mut seen_ids = HashSet::new();
    let mut kept = Vec::new();
    for model in &parsed_models {
        if let Some(item) = build_model_option(model, defaults, &fallback_thinking, &mut seen_ids) {
            kept.push(item);
            if kept.len() >= MAX_AGENT_MODELS {
                break;
            }
        }
    }

    disambiguate_duplicate_labels(kept)
}

fn parse_rpc_responses(stdout: &[u8]) -> (Option<Vec<Value>>, Option<String>) {
    let mut raw_models: Option<Vec<Value>> = None;
    let mut state_thinking: Option<String> = None;

    for raw_line in stdout.split(|&b| b == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        let Some(start) = line.iter().position(|&b| b == b'{') else {
            continue;
        };
        let Ok(record) = serde_json::from_slice::<RpcLine>(&line[start..]) else {
            continue;
        };
        if !record.success {
            continue;
        }
        if record.command == "get_available_models" {
            if let Ok(parsed) = serde_json::from_value::<AvailableModelsData>(record.data) {
                raw_models = Some(parsed.models);
            }
        } else if record.command == "get_state" {
            state_thinking = record
                .data
                .get("thinkingLevel")
                .and_then(Value::as_str)
                .map(str::to_ascii_lowercase)
                .filter(|level| is_valid_agent_effort(level));
        }
    }

    (raw_models, state_thinking)
}

fn build_model_option(
    model: &PiModel,
    defaults: &PiThinkingDefaults,
    fallback_thinking: &str,
    seen_ids: &mut HashSet<String>,
) -> Option<(String, AgentModelOption)> {
    let provider = model.provider.trim();
    let bare_id = model.id.trim();
    if provider.is_empty() || bare_id.is_empty() {
        return None;
    }
    let full_id = format!("{provider}/{bare_id}");
    if !is_valid_agent_model_id(&full_id) || !seen_ids.insert(full_id.clone()) {
        return None;
    }
    let clean_name = sanitize_label(&model.name, MAX_LABEL_CHARS);
    let base_label = if clean_name.trim().is_empty() {
        sanitize_label(bare_id, MAX_LABEL_CHARS)
    } else {
        clean_name
    };
    let clean_provider = sanitize_label(provider, MAX_LABEL_CHARS);
    let description = if base_label.eq_ignore_ascii_case(bare_id) {
        clean_provider.clone()
    } else {
        sanitize_label(&format!("{provider} · {bare_id}"), MAX_LABEL_CHARS)
    };
    let efforts = supported_thinking_levels(model.reasoning, model.thinking_level_map.as_ref());
    let preferred = defaults
        .model_thinking_levels
        .get(&full_id)
        .map(|lvl| lvl.to_ascii_lowercase())
        .filter(|lvl| is_valid_agent_effort(lvl))
        .unwrap_or_else(|| fallback_thinking.to_owned());
    let default_effort = clamp_thinking_level(&efforts, &preferred);

    Some((
        clean_provider,
        AgentModelOption {
            id: full_id,
            label: base_label,
            description,
            efforts,
            default_effort,
            ..AgentModelOption::default()
        },
    ))
}

/// Disambiguate labels when two providers offer models with the exact same display name.
fn disambiguate_duplicate_labels(kept: Vec<(String, AgentModelOption)>) -> Vec<AgentModelOption> {
    let mut label_counts: HashMap<String, usize> = HashMap::with_capacity(kept.len());
    for (_, opt) in &kept {
        *label_counts.entry(opt.label.to_lowercase()).or_insert(0) += 1;
    }
    kept.into_iter()
        .map(|(provider, mut opt)| {
            if label_counts.get(&opt.label.to_lowercase()).copied().unwrap_or(0) > 1 && !provider.is_empty() {
                opt.label = sanitize_label(&format!("{} ({provider})", opt.label), MAX_LABEL_CHARS);
            }
            opt
        })
        .collect()
}

/// Mirror Pi's `getSupportedThinkingLevels(model)`:
/// - `!reasoning` -> `["off"]`
/// - `reasoning` -> `off..=high` unless mapped to `null`, plus `xhigh`/`max` only when mapped to a string.
fn supported_thinking_levels(reasoning: bool, map: Option<&Map<String, Value>>) -> Vec<String> {
    if !reasoning {
        return vec!["off".to_owned()];
    }
    let levels: Vec<String> = PI_THINKING_LEVELS
        .iter()
        .copied()
        .filter(|&level| match map.and_then(|m| m.get(level)) {
            Some(Value::String(_)) => true,
            Some(_) => false,
            None => !matches!(level, "xhigh" | "max"),
        })
        .filter(|level| is_valid_agent_effort(level))
        .map(str::to_owned)
        .collect();
    if levels.is_empty() {
        vec!["off".to_owned()]
    } else {
        levels
    }
}

/// Mirror Pi's `clampThinkingLevel(model, level)`: exact match first, else nearest higher
/// supported level, else nearest lower supported level, else first supported level.
fn clamp_thinking_level(available: &[String], requested: &str) -> String {
    if available.iter().any(|lvl| lvl == requested) {
        return requested.to_owned();
    }
    let Some(req_idx) = PI_THINKING_LEVELS.iter().position(|&lvl| lvl == requested) else {
        return available.first().cloned().unwrap_or_default();
    };
    for candidate in &PI_THINKING_LEVELS[req_idx..] {
        if available.iter().any(|lvl| lvl == candidate) {
            return (*candidate).to_owned();
        }
    }
    for candidate in PI_THINKING_LEVELS[..req_idx].iter().rev() {
        if available.iter().any(|lvl| lvl == candidate) {
            return (*candidate).to_owned();
        }
    }
    available.first().cloned().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn pi_rpc_catalog_sorts_models_maps_thinking_levels_clamps_defaults_and_disambiguates_labels() {
        let models_resp = json!({
            "id": "models",
            "type": "response",
            "command": "get_available_models",
            "success": true,
            "data": {
                "models": [
                    {
                        "provider": "beta-pool",
                        "id": "qwen-coder",
                        "name": "Qwen Coder",
                        "reasoning": true,
                        "thinkingLevelMap": {"xhigh": "xhigh", "minimal": null}
                    },
                    {
                        "provider": "alpha-pool",
                        "id": "shared-fast",
                        "name": "Shared Fast",
                        "reasoning": false,
                        "rank": 2
                    },
                    {
                        "provider": "alpha-pool",
                        "id": "flash-reasoner",
                        "name": "Flash Reasoner",
                        "reasoning": true,
                        "rank": 1,
                        "thinkingLevelMap": {
                            "minimal": "low",
                            "low": "low",
                            "medium": "high",
                            "high": "high",
                            "xhigh": "high",
                            "max": "max"
                        }
                    },
                    {
                        "provider": "beta-pool",
                        "id": "shared-fast",
                        "name": "Shared Fast",
                        "reasoning": true
                    },
                    {
                        "provider": "--bad",
                        "id": "ignored",
                        "reasoning": false
                    }
                ]
            }
        });
        let state_resp = json!({
            "id": "state",
            "type": "response",
            "command": "get_state",
            "success": true,
            "data": {"thinkingLevel": "max"}
        });
        let stdout = format!("shell banner\n{models_resp}\n{state_resp}\n");
        let mut defaults = PiThinkingDefaults::default();
        defaults
            .model_thinking_levels
            .insert("alpha-pool/flash-reasoner".into(), "xhigh".into());

        let models = parse(stdout.as_bytes(), &defaults);
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "alpha-pool/flash-reasoner",
                "alpha-pool/shared-fast",
                "beta-pool/qwen-coder",
                "beta-pool/shared-fast"
            ]
        );

        assert_eq!(models[0].label, "Flash Reasoner");
        assert_eq!(models[0].description, "alpha-pool · flash-reasoner");
        assert_eq!(
            models[0].efforts,
            ["off", "minimal", "low", "medium", "high", "xhigh", "max"]
        );
        assert_eq!(models[0].default_effort, "xhigh");

        // Non-reasoning model offers only "off" and clamps "max" -> "off"; duplicate label disambiguated by provider.
        assert_eq!(models[1].label, "Shared Fast (alpha-pool)");
        assert_eq!(models[1].efforts, ["off"]);
        assert_eq!(models[1].default_effort, "off");

        // `minimal: null` hides minimal; `xhigh` mapped includes xhigh; `max` unmapped excludes max and clamps `max` -> `xhigh`.
        assert_eq!(models[2].label, "Qwen Coder");
        assert_eq!(models[2].efforts, ["off", "low", "medium", "high", "xhigh"]);
        assert_eq!(models[2].default_effort, "xhigh");

        assert_eq!(models[3].label, "Shared Fast (beta-pool)");
        assert_eq!(models[3].efforts, ["off", "minimal", "low", "medium", "high"]);
        assert_eq!(models[3].default_effort, "high");
    }

    #[test]
    fn pi_rpc_catalog_rejects_malformed_or_failed_output_and_sanitizes_labels() {
        assert!(parse(b"not json\n", &PiThinkingDefaults::default()).is_empty());
        let failed = json!({
            "command": "get_available_models",
            "success": false,
            "error": "boom"
        });
        assert!(parse(failed.to_string().as_bytes(), &PiThinkingDefaults::default()).is_empty());

        let long_name = format!("⚡\x07\n{}", "é".repeat(MAX_LABEL_CHARS + 40));
        let ok = json!({
            "command": "get_available_models",
            "success": true,
            "data": {"models": [{"provider": "demo", "id": "m1", "name": long_name, "reasoning": true}]}
        });
        let parsed = parse(format!("{ok}\n").as_bytes(), &PiThinkingDefaults::default());
        assert_eq!(parsed.len(), 1);
        assert!(parsed[0].label.chars().count() <= MAX_LABEL_CHARS);
        assert!(!parsed[0].label.chars().any(char::is_control));
        assert_eq!(parsed[0].default_effort, "medium");
    }
}
