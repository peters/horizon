//! The model list that Claude Code keeps for its own model picker, in
//! `<config dir>/cache/model-catalog/<account>-cc.json`. Claude Code writes the file and refreshes it while it runs;
//! the home only reads it, so a catalog never needs a terminal or an agent command.

use std::collections::HashSet;
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use horizon_sync_protocol::{
    AgentEffortOption, AgentModelOption, MAX_AGENT_BADGE_CHARS, MAX_AGENT_MODEL_EFFORTS, MAX_AGENT_MODELS,
    MAX_AGENT_NOTICE_CHARS, MAX_LABEL_CHARS, is_valid_agent_effort, is_valid_agent_model_id, sanitize_label,
};
use serde::Deserialize;

const CATALOG_FOLDER: &str = "cache/model-catalog";
const CATALOG_SUFFIX: &str = "-cc.json";
const MAX_CATALOG_FILE_BYTES: u64 = 1024 * 1024;
const MAIN_SECTION: &str = "main";
const EFFORT_THINKING: &str = "effort";
const WARNING_VARIANT: &str = "warning";

/// The path, change time and size of the newest catalog file, to see whether Claude Code wrote a new one.
pub(super) type CatalogStamp = (PathBuf, SystemTime, u64);

pub(super) fn stamp() -> Option<CatalogStamp> {
    newest_catalog_file(&super::claude_config_dir()?.join(CATALOG_FOLDER))
}

/// The models of the newest catalog file, or `None` when there is no file or no valid model in it.
pub(super) fn read() -> Option<Vec<AgentModelOption>> {
    let (path, _, len) = stamp()?;
    if len > MAX_CATALOG_FILE_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(MAX_CATALOG_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if !u64::try_from(bytes.len()).is_ok_and(|n| n <= MAX_CATALOG_FILE_BYTES) {
        return None;
    }
    let models = parse(&bytes);
    (!models.is_empty()).then_some(models)
}

fn newest_catalog_file(folder: &Path) -> Option<CatalogStamp> {
    fs::read_dir(folder)
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.ends_with(CATALOG_SUFFIX))
        })
        .filter_map(|entry| {
            let meta = entry.metadata().ok().filter(fs::Metadata::is_file)?;
            Some((entry.path(), meta.modified().ok()?, meta.len()))
        })
        .max_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)))
}

#[derive(Deserialize)]
struct CacheFile {
    catalog: Catalog,
}

#[derive(Deserialize)]
struct Catalog {
    config: Config,
}

#[derive(Deserialize)]
struct Config {
    #[serde(default)]
    models: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct Model {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    section: String,
    badge: Option<Badge>,
    tooltip: Option<Tooltip>,
    thinking: Option<Thinking>,
    runtime: Option<Runtime>,
}

#[derive(Deserialize)]
struct Badge {
    #[serde(default)]
    message: String,
    #[serde(default)]
    variant: String,
}

#[derive(Deserialize)]
struct Tooltip {
    #[serde(default)]
    content: String,
}

#[derive(Deserialize)]
struct Thinking {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    effort_options: Vec<EffortOption>,
}

#[derive(Deserialize)]
struct EffortOption {
    id: String,
    #[serde(default)]
    name: String,
    badge: Option<Badge>,
}

#[derive(Deserialize)]
struct Runtime {
    #[serde(default)]
    default_effort: String,
}

/// Map the catalog JSON to models in the order of the file: a model that does not parse, or whose ID the agent
/// could read as an option, is left out, so one odd entry does not hide the others.
pub(super) fn parse(bytes: &[u8]) -> Vec<AgentModelOption> {
    let Ok(file) = serde_json::from_slice::<CacheFile>(bytes) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    file.catalog
        .config
        .models
        .into_iter()
        .filter_map(|value| serde_json::from_value::<Model>(value).ok())
        .filter(|m| is_valid_agent_model_id(&m.id) && seen.insert(m.id.clone()))
        .take(MAX_AGENT_MODELS)
        .map(to_option)
        .collect()
}

fn to_option(model: Model) -> AgentModelOption {
    let (badge, badge_warning) = badge_parts(model.badge);
    let thinking = model.thinking.filter(|t| t.kind == EFFORT_THINKING);
    let effort_description = thinking
        .as_ref()
        .map(|t| sanitize_label(&t.description, MAX_AGENT_NOTICE_CHARS))
        .unwrap_or_default();
    let mut levels = HashSet::new();
    let effort_options: Vec<AgentEffortOption> = thinking
        .map(|t| t.effort_options)
        .unwrap_or_default()
        .into_iter()
        .filter(|o| is_valid_agent_effort(&o.id) && levels.insert(o.id.clone()))
        .take(MAX_AGENT_MODEL_EFFORTS)
        .map(|o| {
            let (badge, badge_warning) = badge_parts(o.badge);
            let label = sanitize_label(&o.name, MAX_LABEL_CHARS);
            AgentEffortOption {
                label: if label.is_empty() { o.id.clone() } else { label },
                id: o.id,
                badge,
                badge_warning,
            }
        })
        .collect();
    let efforts: Vec<String> = effort_options.iter().map(|o| o.id.clone()).collect();
    let default_effort = model
        .runtime
        .map(|r| r.default_effort)
        .filter(|level| efforts.contains(level))
        .unwrap_or_default();
    let label = sanitize_label(&model.name, MAX_LABEL_CHARS);
    AgentModelOption {
        label: if label.is_empty() { model.id.clone() } else { label },
        id: model.id,
        description: sanitize_label(&model.description, MAX_LABEL_CHARS),
        efforts,
        default_effort,
        more: model.section != MAIN_SECTION,
        badge,
        badge_warning,
        notice: model
            .tooltip
            .map(|t| sanitize_label(&t.content, MAX_AGENT_NOTICE_CHARS))
            .unwrap_or_default(),
        effort_options,
        effort_description,
    }
}

fn badge_parts(badge: Option<Badge>) -> (String, bool) {
    badge.map_or_else(Default::default, |b| {
        let message = sanitize_label(&b.message, MAX_AGENT_BADGE_CHARS);
        let warning = !message.is_empty() && b.variant == WARNING_VARIANT;
        (message, warning)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{"version":2,"fetchedAt":1,"staleAt":2,"catalog":{"surface":"cc","config":{"id":"cc","models":[
 {"id":"claude-opus-9-1","name":"Opus 9.1","short_name":"Opus","description":"For complex work","section":"main",
  "thinking":{"type":"effort","description":"Higher effort takes longer.","effort_options":[
   {"id":"low","name":"Low"},{"id":"medium","name":"Medium","badge":{"message":"Recommended","variant":"neutral"}},
   {"id":"Bad Level","name":"Bad"},{"id":"max","name":"Max","badge":{"message":"3x usage","variant":"warning"}}]},
  "runtime":{"default_effort":"medium","effort_levels":["low","medium","max"]}},
 {"id":"claude-haiku-8-1-20990101","name":"Haiku 8.1","section":"overflow","thinking":{"type":"none"}},
 {"id":"claude-sonnet-8-6","name":"Sonnet 8.6","section":"overflow",
  "badge":{"message":"Available until March 3","variant":"neutral"},
  "tooltip":{"content":"Sonnet 8.6 goes away on March 3."},
  "thinking":{"type":"effort","effort_options":[{"id":"high","name":"High"}]},"runtime":{"default_effort":"xhigh"}},
 {"id":"--flag","name":"Bad"},
 {"name":"No id"},
 {"id":"claude-opus-9-1","name":"Duplicate"}
]}}}"#;

    #[test]
    fn claude_cache_catalog_keeps_names_sections_badges_and_named_levels() {
        let models = parse(SAMPLE.as_bytes());
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            ["claude-opus-9-1", "claude-haiku-8-1-20990101", "claude-sonnet-8-6"]
        );

        let opus = &models[0];
        assert_eq!(
            (opus.label.as_str(), opus.description.as_str()),
            ("Opus 9.1", "For complex work")
        );
        assert!(!opus.more);
        assert_eq!(opus.efforts, ["low", "medium", "max"]);
        assert_eq!(opus.default_effort, "medium");
        assert_eq!(opus.effort_description, "Higher effort takes longer.");
        let levels: Vec<(&str, &str, bool)> = opus
            .effort_options
            .iter()
            .map(|o| (o.label.as_str(), o.badge.as_str(), o.badge_warning))
            .collect();
        assert_eq!(
            levels,
            [
                ("Low", "", false),
                ("Medium", "Recommended", false),
                ("Max", "3x usage", true)
            ]
        );

        let haiku = &models[1];
        assert!(haiku.more);
        assert!(haiku.efforts.is_empty() && haiku.effort_options.is_empty());

        let sonnet = &models[2];
        assert_eq!(sonnet.badge, "Available until March 3");
        assert!(!sonnet.badge_warning);
        assert_eq!(sonnet.notice, "Sonnet 8.6 goes away on March 3.");
        assert_eq!(sonnet.default_effort, "", "a default level outside the list is dropped");
    }

    #[test]
    fn claude_cache_catalog_that_does_not_parse_gives_no_models() {
        assert!(parse(b"not json").is_empty());
        assert!(parse(br#"{"catalog":{"config":{"models":3}}}"#).is_empty());
        assert!(parse(br#"{"catalog":{"config":{}}}"#).is_empty());
    }

    #[test]
    fn newest_claude_cache_catalog_file_wins_and_other_files_are_ignored() {
        let dir = tempfile::tempdir().expect("temp dir");
        let old = dir.path().join("account-a-cc.json");
        let new = dir.path().join("account-b-cc.json");
        fs::write(&old, "{}").expect("old file");
        fs::write(&new, "{}").expect("new file");
        fs::write(dir.path().join("account-b-cc.badges.json"), "{}").expect("badges file");
        let earlier = SystemTime::now() - std::time::Duration::from_secs(60);
        fs::File::options()
            .write(true)
            .open(&old)
            .and_then(|f| f.set_modified(earlier))
            .expect("set time");
        assert_eq!(newest_catalog_file(dir.path()).map(|s| s.0), Some(new));
        assert_eq!(newest_catalog_file(&dir.path().join("missing")), None);
    }

    #[test]
    fn claude_cache_catalog_sanitizes_and_bounds_untrusted_unicode_labels() {
        let long_name = format!("⚡\u{fe0f}İ\x07\n{}", "é".repeat(MAX_LABEL_CHARS + 50));
        let long_badge = format!("\x1b[31m{}", "🔥".repeat(MAX_AGENT_BADGE_CHARS + 20));
        let long_notice = format!("مرحبا\u{0000}{}", "あ".repeat(MAX_AGENT_NOTICE_CHARS + 40));
        let raw = serde_json::json!({
            "catalog": {
                "config": {
                    "models": [{
                        "id": "claude-opus-9-1",
                        "name": long_name,
                        "description": long_name,
                        "section": "main",
                        "badge": {"message": long_badge, "variant": "warning"},
                        "tooltip": {"content": long_notice},
                        "thinking": {
                            "type": "effort",
                            "description": long_notice,
                            "effort_options": [
                                {"id": "fast", "name": long_name, "badge": {"message": "\x07", "variant": "warning"}},
                                {"id": "low", "name": "\x07\x1b", "badge": {"message": "ok", "variant": "neutral"}}
                            ]
                        }
                    }]
                }
            }
        });
        let models = parse(raw.to_string().as_bytes());
        assert_eq!(models.len(), 1);
        let model = &models[0];
        assert!(model.label.chars().count() <= MAX_LABEL_CHARS);
        assert!(!model.label.chars().any(char::is_control));
        assert!(model.description.chars().count() <= MAX_LABEL_CHARS);
        assert!(model.badge.chars().count() <= MAX_AGENT_BADGE_CHARS);
        assert!(model.notice.chars().count() <= MAX_AGENT_NOTICE_CHARS);
        assert!(model.effort_description.chars().count() <= MAX_AGENT_NOTICE_CHARS);
        assert!(model.effort_options[0].label.chars().count() <= MAX_LABEL_CHARS);
        assert!(model.effort_options[0].badge.is_empty());
        assert!(!model.effort_options[0].badge_warning);
        assert_eq!(model.effort_options[1].label, "low");
    }
}
