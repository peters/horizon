//! Model catalogs of the coding agents on a home, read on a worker thread: Claude Code's from the model list that
//! it keeps for its own picker, and the others from each agent's own command.
//!
//! A home publishes a catalog only for the agent kinds whose model change it supports, so an away device never
//! offers a choice that the home cannot carry out. A failed or missing command publishes no catalog for that kind.

mod claude_catalog;

use std::collections::HashMap;
use std::io::Read as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    AgentModelCatalog, AgentModelOption, MAX_AGENT_MODEL_EFFORTS, MAX_AGENT_MODELS, MAX_LABEL_CHARS,
    PanelKind as SyncPanelKind, is_valid_agent_effort, is_valid_agent_model_id, sanitize_label,
};
use serde::Deserialize;

/// Agent kinds whose model and effort a home can change for an away device.
pub const MODEL_SWITCH_KINDS: [SyncPanelKind; 3] = [SyncPanelKind::Claude, SyncPanelKind::Codex, SyncPanelKind::Agy];

const REFRESH_EVERY: Duration = Duration::from_hours(6);
const CLAUDE_CATALOG_CHECK_EVERY: Duration = Duration::from_mins(1);
const RETRY_AFTER_FAILURE: Duration = Duration::from_mins(10);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(20);
const COMMAND_POLL: Duration = Duration::from_millis(20);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(500);
const MAX_COMMAND_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
const EFFORT_ORDER: [&str; 6] = ["low", "medium", "high", "xhigh", "max", "ultra"];
const CLAUDE_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
const CLAUDE_MODELS: [(&str, &str); 4] = [
    ("opus", "Opus"),
    ("fable", "Fable"),
    ("sonnet", "Sonnet"),
    ("haiku", "Haiku"),
];

/// The newest catalogs and a generation that changes with each new read.
#[derive(Clone, Debug, Default)]
pub(crate) struct AgentModelSnapshot {
    pub generation: u64,
    pub catalogs: Arc<[AgentModelCatalog]>,
}

/// Cloneable, lock-isolated read handle to an [`AgentModelCache`].
///
/// The backing mutex only guards an in-memory [`AgentModelSnapshot`] swap
/// (never file I/O, subprocesses, or network calls), so UI-thread callers can
/// read the live published catalog without acquiring `Mutex<SyncHomeService>`
/// and without misreading a contended home-service lock as an absent catalog.
#[derive(Clone)]
pub struct AgentModelReader {
    shared: Arc<Mutex<AgentModelSnapshot>>,
    stopped: Arc<AtomicBool>,
}

impl AgentModelReader {
    /// Latest cached catalog for `kind`, or `None` when none has been read yet
    /// or the owning cache or service has stopped.
    #[must_use]
    pub fn catalog(&self, kind: SyncPanelKind) -> Option<AgentModelCatalog> {
        if self.stopped.load(Ordering::Acquire) {
            return None;
        }
        let catalogs = Arc::clone(&self.shared.lock().unwrap_or_else(PoisonError::into_inner).catalogs);
        catalogs.iter().find(|catalog| catalog.kind == kind as i32).cloned()
    }
}

/// Reads the catalogs at start and then every few hours, until it is dropped.
pub struct AgentModelCache {
    shared: Arc<Mutex<AgentModelSnapshot>>,
    stop: Arc<AtomicBool>,
}

impl AgentModelCache {
    #[must_use]
    pub fn start() -> Self {
        let shared = Arc::new(Mutex::new(AgentModelSnapshot::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (worker_shared, worker_stop) = (Arc::clone(&shared), Arc::clone(&stop));
        let spawned = std::thread::Builder::new()
            .name("horizon-agent-models".into())
            .spawn(move || refresh_loop(&worker_shared, &worker_stop));
        if let Err(error) = spawned {
            tracing::warn!("agent model catalog worker did not start: {error}");
        }
        Self { shared, stop }
    }

    /// Create an in-memory cache seeded with static catalogs without spawning
    /// a background refresh thread (for deterministic tests).
    #[must_use]
    pub fn from_static_catalogs(catalogs: Vec<AgentModelCatalog>) -> Self {
        Self {
            shared: Arc::new(Mutex::new(AgentModelSnapshot {
                generation: u64::from(!catalogs.is_empty()),
                catalogs: catalogs.into(),
            })),
            stop: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(crate) fn from_publisher_config(
        read_agent_models: bool,
        static_agent_models: Option<&[AgentModelCatalog]>,
    ) -> Option<Self> {
        if let Some(catalogs) = static_agent_models {
            Some(Self::from_static_catalogs(catalogs.to_vec()))
        } else {
            read_agent_models.then(Self::start)
        }
    }

    /// Clone a lock-isolated read handle backed by this cache's snapshot.
    #[must_use]
    pub fn reader(&self) -> AgentModelReader {
        AgentModelReader {
            shared: Arc::clone(&self.shared),
            stopped: Arc::clone(&self.stop),
        }
    }

    pub(crate) fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }

    pub(crate) fn snapshot(&self) -> AgentModelSnapshot {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Latest cached catalog for `kind`, if one has been read.
    #[must_use]
    pub fn catalog(&self, kind: SyncPanelKind) -> Option<AgentModelCatalog> {
        if self.stop.load(Ordering::Acquire) {
            return None;
        }
        let catalogs = Arc::clone(&self.shared.lock().unwrap_or_else(PoisonError::into_inner).catalogs);
        catalogs.iter().find(|catalog| catalog.kind == kind as i32).cloned()
    }
}

impl super::SyncPublisher {
    /// The newest model catalog of one agent kind on this home, if the home reads catalogs and has one.
    #[must_use]
    pub fn agent_model_catalog(&self, kind: SyncPanelKind) -> Option<AgentModelCatalog> {
        if self.0.is_stopped() {
            return None;
        }
        self.0.agent_models.as_ref()?.catalog(kind)
    }

    /// Lock-isolated read handle to this publisher's agent model cache, if enabled.
    #[must_use]
    pub fn agent_model_reader(&self) -> Option<AgentModelReader> {
        if self.0.is_stopped() {
            return None;
        }
        self.0.agent_models.as_ref().map(AgentModelCache::reader)
    }

    pub(crate) fn stop_agent_models(&self) {
        if let Some(models) = &self.0.agent_models {
            models.stop();
        }
    }
}

impl Drop for AgentModelCache {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

/// Read every catalog, then read Claude Code's again whenever it writes a new model list, so a new model or a new
/// tag reaches the away devices within a minute and not only at the next full refresh.
fn refresh_loop(shared: &Mutex<AgentModelSnapshot>, stop: &AtomicBool) {
    while !stop.load(Ordering::Acquire) {
        let mut claude_stamp = claude_catalog::stamp();
        let catalogs = read_all_catalogs();
        let complete = catalogs.len() == MODEL_SWITCH_KINDS.len();
        store(shared, catalogs);
        let until = Instant::now() + if complete { REFRESH_EVERY } else { RETRY_AFTER_FAILURE };
        let mut next_check = Instant::now() + CLAUDE_CATALOG_CHECK_EVERY;
        while Instant::now() < until && !stop.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_secs(1));
            if Instant::now() < next_check {
                continue;
            }
            next_check = Instant::now() + CLAUDE_CATALOG_CHECK_EVERY;
            let stamp = claude_catalog::stamp();
            if stamp != claude_stamp {
                claude_stamp = stamp;
                let current = shared.lock().unwrap_or_else(PoisonError::into_inner).catalogs.clone();
                store(shared, replace_kind(&current, read_catalog(SyncPanelKind::Claude)));
            }
        }
    }
}

fn store(shared: &Mutex<AgentModelSnapshot>, catalogs: Vec<AgentModelCatalog>) {
    let mut snapshot = shared.lock().unwrap_or_else(PoisonError::into_inner);
    if *snapshot.catalogs != *catalogs {
        snapshot.generation = snapshot.generation.wrapping_add(1);
        snapshot.catalogs = catalogs.into();
    }
}

/// `current` with the catalog of `fresh`'s kind replaced, in the order of [`MODEL_SWITCH_KINDS`].
fn replace_kind(current: &[AgentModelCatalog], fresh: Option<AgentModelCatalog>) -> Vec<AgentModelCatalog> {
    let kind = fresh.as_ref().map_or(SyncPanelKind::Claude as i32, |c| c.kind);
    let mut catalogs: Vec<AgentModelCatalog> = current.iter().filter(|c| c.kind != kind).cloned().collect();
    catalogs.extend(fresh);
    catalogs.sort_by_key(|c| MODEL_SWITCH_KINDS.iter().position(|k| *k as i32 == c.kind));
    catalogs
}

fn read_all_catalogs() -> Vec<AgentModelCatalog> {
    MODEL_SWITCH_KINDS
        .iter()
        .filter_map(|&kind| read_catalog(kind))
        .collect()
}

fn read_catalog(kind: SyncPanelKind) -> Option<AgentModelCatalog> {
    Some(AgentModelCatalog {
        node_id: String::new(),
        kind: kind as i32,
        models: read_models(kind)?,
        fetched_at_ms: u64::try_from(crate::current_unix_millis()).unwrap_or(0),
    })
}

/// The folder of Claude Code's settings and caches: `CLAUDE_CONFIG_DIR`, else `~/.claude`.
pub(super) fn claude_config_dir() -> Option<PathBuf> {
    match std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()) {
        Some(dir) => Some(PathBuf::from(dir)),
        None => std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(|home| PathBuf::from(home).join(".claude")),
    }
}

fn read_models(kind: SyncPanelKind) -> Option<Vec<AgentModelOption>> {
    let models = match kind {
        SyncPanelKind::Claude => match claude_catalog::read() {
            Some(models) => models,
            None => run_agent_command("claude --version").map(|_| claude_models())?,
        },
        SyncPanelKind::Codex => parse_codex_models(&run_agent_command("codex debug models")?),
        SyncPanelKind::Agy => parse_agy_models(&run_agent_command("agy models")?),
        _ => return None,
    };
    (!models.is_empty()).then_some(models)
}

/// Run an agent command through the person's interactive shell, the same way that an agent panel starts, so that
/// the command finds the agent on the `PATH` of the panels. The shell gets its own pseudo-terminal: an interactive
/// shell takes the controlling terminal that it starts on, and the terminal of `horizon home run` must stay with
/// Horizon. The command writes to a private temporary file, so terminal output never mixes into the catalog.
fn run_agent_command(command: &str) -> Option<Vec<u8>> {
    let output = tempfile::NamedTempFile::new().ok()?;
    let script = format!("exec {command} > {}", shell_quote(output.path().to_str()?));
    let mut shell = crate::Terminal::spawn(crate::terminal::TerminalSpawnOptions {
        program: crate::panel::default_shell(),
        args: vec!["-ic".into(), script],
        cwd: None,
        rows: 24,
        cols: 80,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 0,
        window_id: 0,
        replay_bytes: Vec::new(),
        env: HashMap::new(),
        kitty_keyboard: false,
    })
    .ok()?;
    let deadline = Instant::now() + COMMAND_TIMEOUT;
    while !shell.child_exited() && Instant::now() < deadline {
        shell.process_events();
        std::thread::sleep(COMMAND_POLL);
    }
    let success = shell.child_exit_status().is_some_and(|status| status.success());
    if !shell.shutdown_with_timeout(SHUTDOWN_TIMEOUT) || !success {
        return None;
    }
    let mut bytes = Vec::new();
    output
        .as_file()
        .take(MAX_COMMAND_OUTPUT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= MAX_COMMAND_OUTPUT_BYTES).then_some(bytes)
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn claude_models() -> Vec<AgentModelOption> {
    CLAUDE_MODELS
        .iter()
        .map(|(id, label)| AgentModelOption {
            id: (*id).to_string(),
            label: (*label).to_string(),
            efforts: CLAUDE_EFFORTS.iter().map(|e| (*e).to_string()).collect(),
            ..AgentModelOption::default()
        })
        .collect()
}

#[derive(Deserialize)]
struct CodexCatalog {
    models: Vec<CodexModel>,
}

#[derive(Deserialize)]
struct CodexModel {
    slug: String,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    visibility: String,
    #[serde(default)]
    default_reasoning_level: String,
    #[serde(default)]
    supported_reasoning_levels: Vec<CodexLevel>,
    #[serde(default)]
    priority: i64,
}

#[derive(Deserialize)]
struct CodexLevel {
    effort: String,
}

/// Parse the JSON of `codex debug models`: the listed models in Codex's own order, each with its reasoning levels.
fn parse_codex_models(stdout: &[u8]) -> Vec<AgentModelOption> {
    if stdout.len() > MAX_COMMAND_OUTPUT_BYTES {
        return Vec::new();
    }
    let Some(start) = stdout.iter().position(|&b| b == b'{') else {
        return Vec::new();
    };
    let Some(Ok(catalog)) = serde_json::Deserializer::from_slice(&stdout[start..])
        .into_iter::<CodexCatalog>()
        .next()
    else {
        return Vec::new();
    };
    let mut listed: Vec<CodexModel> = catalog
        .models
        .into_iter()
        .filter(|m| m.visibility == "list" && is_valid_agent_model_id(&m.slug))
        .collect();
    listed.sort_by_key(|m| m.priority);
    listed
        .into_iter()
        .take(MAX_AGENT_MODELS)
        .map(|m| {
            let efforts = valid_efforts(m.supported_reasoning_levels.into_iter().map(|l| l.effort));
            let default_effort = if efforts.contains(&m.default_reasoning_level) {
                m.default_reasoning_level
            } else {
                String::new()
            };
            AgentModelOption {
                label: sanitize_label(&m.display_name, MAX_LABEL_CHARS),
                id: m.slug,
                description: sanitize_label(&m.description, MAX_LABEL_CHARS),
                efforts,
                default_effort,
                ..AgentModelOption::default()
            }
        })
        .collect()
}

/// Parse the lines `<id>\t<name>` of `agy models`. Agy names one id for each model and level, such as
/// `gemini-4-neon-high` and `Gemini 4 Neon (High)`, so the levels of one model come together as one option.
fn parse_agy_models(stdout: &[u8]) -> Vec<AgentModelOption> {
    if stdout.len() > MAX_COMMAND_OUTPUT_BYTES {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(stdout);
    let mut models: Vec<AgentModelOption> = Vec::new();
    for line in text.lines() {
        let Some((id, name)) = line.trim().split_once('\t') else {
            continue;
        };
        let (id, name) = (id.trim(), name.trim());
        let (base, label, effort) = split_agy_level(id, name);
        if !is_valid_agent_model_id(base) {
            continue;
        }
        if let Some(existing) = models.iter_mut().find(|m| m.id == base) {
            if let Some(effort) = effort
                && !existing.efforts.iter().any(|e| e == effort)
            {
                existing.efforts.push(effort.to_string());
            }
            continue;
        }
        if models.len() == MAX_AGENT_MODELS {
            continue;
        }
        models.push(AgentModelOption {
            id: base.to_string(),
            label: sanitize_label(label, MAX_LABEL_CHARS),
            efforts: effort.map(str::to_string).into_iter().collect(),
            ..AgentModelOption::default()
        });
    }
    for model in &mut models {
        model.efforts = valid_efforts(std::mem::take(&mut model.efforts).into_iter());
    }
    models
}

fn split_agy_level<'a>(id: &'a str, name: &'a str) -> (&'a str, &'a str, Option<&'a str>) {
    for effort in EFFORT_ORDER {
        if let Some(base) = id.strip_suffix(effort).and_then(|rest| rest.strip_suffix('-'))
            && let Some((label, level)) = name.rsplit_once(" (")
            && level.trim_end_matches(')').eq_ignore_ascii_case(effort)
        {
            return (base, label, Some(effort));
        }
    }
    (id, name, None)
}

fn valid_efforts(levels: impl Iterator<Item = String>) -> Vec<String> {
    let mut efforts: Vec<String> = Vec::new();
    for level in levels {
        if is_valid_agent_effort(&level) && !efforts.contains(&level) && efforts.len() < MAX_AGENT_MODEL_EFFORTS {
            efforts.push(level);
        }
    }
    efforts.sort_by_key(|e| EFFORT_ORDER.iter().position(|o| o == e).unwrap_or(EFFORT_ORDER.len()));
    efforts
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODEX_SAMPLE: &str = r#"note on stdout before the JSON
{"models":[
 {"slug":"gpt-6.2-astra","display_name":"GPT-6.2-Astra","description":"Most capable","visibility":"list","priority":2,
  "default_reasoning_level":"low","supported_reasoning_levels":[{"effort":"low"},{"effort":"ultra"},{"effort":"high"}]},
 {"slug":"gpt-6.2-sol","display_name":"GPT-6.2-Sol","description":"Fast","visibility":"list","priority":1,
  "default_reasoning_level":"none","supported_reasoning_levels":[{"effort":"medium"},{"effort":"Bad Level"}]},
 {"slug":"gpt-reserve","display_name":"GPT-Reserve","visibility":"hide","priority":3,"supported_reasoning_levels":[]},
 {"slug":"-flag","display_name":"Bad","visibility":"list","priority":4,"supported_reasoning_levels":[]}
]}
trailing text"#;

    const AGY_SAMPLE: &str = "Fetching available models...\n\
gemini-4-neon-high\tGemini 4 Neon (High)\n\
gemini-4-neon-low\tGemini 4 Neon (Low)\n\
gemini-4-neon-xhigh\tGemini 4 Neon (XHigh)\n\
gemini-pro-orchestrator-neon\tOrchestrator (Neon)\n\
claude-opus-5-5-medium\tClaude Opus 5.5 (Medium)\n\
bad id\tBroken\n";

    #[test]
    fn codex_catalog_keeps_listed_models_in_priority_order_with_ordered_levels() {
        let models = parse_codex_models(CODEX_SAMPLE.as_bytes());
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["gpt-6.2-sol", "gpt-6.2-astra"]);
        assert_eq!(models[0].label, "GPT-6.2-Sol");
        assert_eq!(models[0].efforts, ["medium"]);
        assert_eq!(models[0].default_effort, "");
        assert_eq!(models[1].efforts, ["low", "high", "ultra"]);
        assert_eq!(models[1].default_effort, "low");
        assert_eq!(models[1].description, "Most capable");
    }

    #[test]
    fn codex_catalog_without_json_gives_no_models() {
        assert_eq!(parse_codex_models(b"codex: command not found"), Vec::new());
        assert_eq!(parse_codex_models(b"{\"models\": 3}"), Vec::new());
    }

    #[test]
    fn agy_catalog_groups_the_levels_of_one_model() {
        let models = parse_agy_models(AGY_SAMPLE.as_bytes());
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            ["gemini-4-neon", "gemini-pro-orchestrator-neon", "claude-opus-5-5"]
        );
        assert_eq!(models[0].label, "Gemini 4 Neon");
        assert_eq!(models[0].efforts, ["low", "high", "xhigh"]);
        assert_eq!(models[1].label, "Orchestrator (Neon)");
        assert_eq!(models[1].efforts, Vec::<String>::new());
        assert_eq!(models[2].label, "Claude Opus 5.5");
        assert_eq!(models[2].efforts, ["medium"]);
    }

    #[test]
    fn claude_catalog_names_the_aliases_with_every_effort() {
        let models = claude_models();
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["opus", "fable", "sonnet", "haiku"]);
        assert!(models.iter().all(|m| m.efforts == CLAUDE_EFFORTS));
        assert!(models.iter().all(|m| is_valid_agent_model_id(&m.id)));
    }

    #[test]
    fn codex_and_agy_catalogs_sanitize_and_bound_untrusted_unicode_labels() {
        let long_name = format!("⚡\u{fe0f}İ\x07\n{}", "é".repeat(MAX_LABEL_CHARS + 50));
        let codex_json = serde_json::json!({
            "models": [{
                "slug": "gpt-6.2-sol",
                "display_name": long_name,
                "description": long_name,
                "visibility": "list",
                "priority": 1,
                "supported_reasoning_levels": [{"effort": "high"}]
            }]
        });
        let codex = parse_codex_models(codex_json.to_string().as_bytes());
        assert_eq!(codex.len(), 1);
        assert!(codex[0].label.chars().count() <= MAX_LABEL_CHARS);
        assert!(!codex[0].label.chars().any(char::is_control));
        assert!(codex[0].description.chars().count() <= MAX_LABEL_CHARS);

        let agy_line = format!("gemini-4-neon-high\t{}\x07 (High)\n", "⚡İ".repeat(MAX_LABEL_CHARS));
        let agy = parse_agy_models(agy_line.as_bytes());
        assert_eq!(agy.len(), 1);
        assert!(agy[0].label.chars().count() <= MAX_LABEL_CHARS);
        assert!(!agy[0].label.chars().any(char::is_control));
        assert_eq!(agy[0].efforts, ["high"]);
    }

    #[test]
    fn agent_model_reader_sees_updates_isolates_kinds_and_clears_on_stop() {
        let claude_v1 = AgentModelCatalog {
            node_id: String::new(),
            kind: SyncPanelKind::Claude as i32,
            models: vec![AgentModelOption {
                id: "opus".into(),
                label: "Opus".into(),
                efforts: vec!["medium".into()],
                default_effort: "medium".into(),
                ..AgentModelOption::default()
            }],
            fetched_at_ms: 1,
        };
        let cache = AgentModelCache::from_static_catalogs(vec![claude_v1.clone()]);
        let reader = cache.reader();

        assert_eq!(reader.catalog(SyncPanelKind::Claude), Some(claude_v1));
        assert_eq!(reader.catalog(SyncPanelKind::Codex), None);

        let claude_v2 = AgentModelCatalog {
            node_id: String::new(),
            kind: SyncPanelKind::Claude as i32,
            models: vec![AgentModelOption {
                id: "sonnet".into(),
                label: "Sonnet".into(),
                efforts: vec!["high".into()],
                default_effort: "high".into(),
                ..AgentModelOption::default()
            }],
            fetched_at_ms: 2,
        };
        let codex = AgentModelCatalog {
            node_id: String::new(),
            kind: SyncPanelKind::Codex as i32,
            models: vec![AgentModelOption {
                id: "gpt-test".into(),
                label: "GPT Test".into(),
                efforts: vec!["low".into()],
                default_effort: "low".into(),
                ..AgentModelOption::default()
            }],
            fetched_at_ms: 2,
        };
        store(&cache.shared, vec![claude_v2.clone(), codex.clone()]);

        assert_eq!(reader.catalog(SyncPanelKind::Claude), Some(claude_v2));
        assert_eq!(reader.catalog(SyncPanelKind::Codex), Some(codex));
        assert_eq!(reader.catalog(SyncPanelKind::Agy), None);

        cache.stop();
        assert_eq!(reader.catalog(SyncPanelKind::Claude), None);
        assert_eq!(reader.catalog(SyncPanelKind::Codex), None);
    }
}
