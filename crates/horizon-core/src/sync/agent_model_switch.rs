//! The keystrokes that change the model and the effort of a running coding agent, the screen line that confirms
//! each change, and the settings file that the change must not alter.
//!
//! Each agent has a model command that takes the model as a value: Claude Code `/model <id>` and
//! `/effort <level>`, Codex `/model <id> --reasoning=<level>`, Agy `/model <id>-<level>`, and Pi `/model <provider/id>`
//! and `/thinking <level>`. Claude Code and Agy also save the choice as the default for new sessions, so the home puts
//! their settings back after the agent confirms. Pi's `/model <provider/id>` and `/thinking <level>` commands apply to
//! the running session without rewriting its saved defaults.
//!
//! In a conversation that has a prompt cache, Claude Code asks `Switch model?` before it changes the model. The
//! home accepts that question only when its first choice names the requested model, and it treats
//! `Kept model as` as a refusal.

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use horizon_sync_protocol::{
    AgentModelCatalog, MAX_LABEL_CHARS, MAX_SYNC_SCROLLBACK_LINES, PanelKind as SyncPanelKind,
};
use serde_json::{Map, Value};

const CLEAR_LINE: u8 = 0x15;
const ESCAPE: u8 = 0x1b;
const ENTER: u8 = b'\r';
const POPUP_SETTLE: Duration = Duration::from_millis(400);
const ESCAPE_SETTLE: Duration = Duration::from_millis(150);
/// Claude Code 2.1 clears its input field when two Escape keys arrive within about 800 ms, and each command ends
/// with one. The second command must therefore start later than that, or Enter submits an empty field.
const DOUBLE_ESCAPE_GUARD: Duration = Duration::from_millis(1_000);
const CODEX_ENTER_DELAY: Duration = Duration::from_millis(1_000);
const CONFIRM_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_CONFIRMATION_LINE_CHARS: usize = 4_096;
const MAX_CONFIRMATION_VALUE_CHARS: usize = MAX_LABEL_CHARS;
const MAX_CONFIRMATION_VALUE_LOWER_CHARS: usize = MAX_CONFIRMATION_VALUE_CHARS * 3;
const MAX_CONFIRMATION_SCREEN_LINES: usize = MAX_SYNC_SCROLLBACK_LINES;
const CLAUDE_SETTINGS_KEYS: &[&str] = &["model", "modelSettings", "effortLevel"];
const AGY_SETTINGS_KEYS: &[&str] = &["model"];
const SET_MODEL: &str = "Set model to";
const KEPT_MODEL: &str = "Kept model as";
const SET_EFFORT: &str = "Set effort level to";
/// The answers of Claude Code to its two commands. One of them ends a run of the others in a [`ScreenTally`].
const CLAUDE_ANSWERS: &[&str] = &[SET_MODEL, KEPT_MODEL, SET_EFFORT];
const PI_SET_MODEL: &str = "Model:";
const PI_SET_THINKING: &str = "Thinking level:";
const PI_ANSWERS: &[&str] = &[
    PI_SET_MODEL,
    "Default model:",
    PI_SET_THINKING,
    "Default thinking level:",
];
const PI_NO_API_KEY: Rejection = Rejection {
    marker: "No API key for",
    detail: "Pi has no API key configured for this provider",
};
const PI_UNKNOWN_THINKING: Rejection = Rejection {
    marker: "Unknown thinking level",
    detail: "Pi does not offer this thinking level for the selected model",
};
/// Claude Code 2.1 asks this in a conversation that has a prompt cache; its first choice is selected.
const CLAUDE_SWITCH_QUESTION: AgentQuestion = AgentQuestion {
    title: "Switch model?",
    accept: "Yes, switch to",
    keys: &[ENTER],
};
const CLAUDE_KEPT_MODEL: Rejection = Rejection {
    marker: KEPT_MODEL,
    detail: "Claude Code kept the current model",
};

/// One step of a model change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SwitchStep {
    Send(Vec<u8>),
    Pause(Duration),
    Confirm(Confirmation),
}

/// A screen line that the agent prints after a change: it holds `marker` and, ignoring case, `value`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Confirmation {
    pub marker: &'static str,
    pub value: String,
    /// The levels that the change did not ask for. A line that names one of them after the value is the answer to
    /// another change.
    pub other_levels: Vec<String>,
    pub timeout: Duration,
    /// A question that the agent can ask before it makes the change, and the keys that accept it.
    pub question: Option<AgentQuestion>,
    /// A line that the agent prints when it does not make the change.
    pub rejection: Option<Rejection>,
}

/// A question on the agent screen: its `title` line, and the `accept` choice that must also hold the value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgentQuestion {
    pub title: &'static str,
    pub accept: &'static str,
    pub keys: &'static [u8],
}

/// A line that says that the agent kept its old value, and the detail that the away device shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rejection {
    pub marker: &'static str,
    pub detail: &'static str,
}

/// The run of confirmation or rejection lines of one change that ends the answers on a screen.
///
/// Only the lines after the last different answer count. A total over the whole screen would stay the same when an
/// older confirmation scrolls out at the top while the new one arrives, which happens on the short screen that a
/// phone gives a panel. The same change twice in a row still ends a longer run, so a run that already fills the
/// screen cannot confirm it again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScreenTally {
    pub confirmed: usize,
    pub rejected: usize,
}

/// Borrow at most `max_chars` leading Unicode scalar values of `text` without
/// allocating or splitting a multibyte UTF-8 sequence.
#[must_use]
pub(crate) fn prefix_chars(text: &str, max_chars: usize) -> &str {
    match text.char_indices().nth(max_chars) {
        Some((end, _)) => text.get(..end).unwrap_or(text),
        None => text,
    }
}

impl Confirmation {
    /// The number of lines at the end of the answers on `screen` that confirm this change. The change is confirmed
    /// when the number grows after the command, so an older confirmation on the screen does not count.
    #[must_use]
    pub fn count(&self, screen: &str) -> usize {
        self.tally(screen).confirmed
    }

    /// The run of confirmation or rejection lines that ends the answers on `screen`. Compare it with a tally from
    /// just before the command: an older line does not count.
    #[must_use]
    pub fn tally(&self, screen: &str) -> ScreenTally {
        let value = prefix_chars(&self.value, MAX_CONFIRMATION_VALUE_CHARS).to_lowercase();
        let mut tally = ScreenTally::default();
        for raw_line in screen.lines().take(MAX_CONFIRMATION_SCREEN_LINES) {
            let line = prefix_chars(raw_line, MAX_CONFIRMATION_LINE_CHARS);
            if line.contains(self.marker) && self.names_change(line, &value) {
                tally = ScreenTally {
                    confirmed: tally.confirmed + 1,
                    rejected: 0,
                };
            } else if self.rejection.is_some_and(|r| line.contains(r.marker)) {
                tally = ScreenTally {
                    confirmed: 0,
                    rejected: tally.rejected + 1,
                };
            } else if self.is_pi_marker() {
                let trimmed = line.trim_start();
                if PI_ANSWERS.iter().any(|answer| trimmed.starts_with(answer)) {
                    tally = ScreenTally::default();
                }
            } else if line.contains(self.marker) || CLAUDE_ANSWERS.iter().any(|answer| line.contains(answer)) {
                tally = ScreenTally::default();
            }
        }
        tally
    }

    fn names_change(&self, line: &str, value: &str) -> bool {
        if self.is_pi_marker() {
            return line
                .trim_start()
                .strip_prefix(self.marker)
                .map(str::trim)
                .is_some_and(|v| v.eq_ignore_ascii_case(value));
        }
        text_after_value(line, value).is_some_and(|rest| {
            let level = rest.split_whitespace().next().unwrap_or_default();
            let level = level.trim_matches(|c: char| !c.is_alphanumeric());
            !self.other_levels.iter().any(|other| other.eq_ignore_ascii_case(level))
        })
    }

    fn is_pi_marker(&self) -> bool {
        matches!(self.marker, PI_SET_MODEL | PI_SET_THINKING)
    }

    /// The keys that accept the question on `screen`, when the agent asks it and its accept choice names the value.
    #[must_use]
    pub fn question_keys(&self, screen: &str) -> Option<&'static [u8]> {
        let question = self.question?;
        let value = prefix_chars(&self.value, MAX_CONFIRMATION_VALUE_CHARS).to_lowercase();
        let mut asked = false;
        let mut matches_value = false;
        for raw_line in screen.lines().take(MAX_CONFIRMATION_SCREEN_LINES) {
            let line = prefix_chars(raw_line, MAX_CONFIRMATION_LINE_CHARS);
            if !asked && line.trim() == question.title {
                asked = true;
            }
            if !matches_value && line.contains(question.accept) && names_value(line, &value) {
                matches_value = true;
            }
            if asked && matches_value {
                return Some(question.keys);
            }
        }
        None
    }
}

/// Whether `line` names `value` (lower case) as a whole name: `Opus 5` is not named by `Set model to Opus 5.5`,
/// and `gpt-6` is not named by `gpt-6-mini`.
fn names_value(line: &str, value: &str) -> bool {
    text_after_value(line, value).is_some()
}

/// The lowercase text of `line` after the first place that holds `value` as a whole name.
fn text_after_value(line: &str, value: &str) -> Option<String> {
    let value = prefix_chars(value, MAX_CONFIRMATION_VALUE_LOWER_CHARS);
    if value.is_empty() {
        return None;
    }
    let line = prefix_chars(line, MAX_CONFIRMATION_LINE_CHARS).to_lowercase();
    line.match_indices(value).find_map(|(start, matched)| {
        let after = line.get(start + matched.len()..)?;
        let mut rest = after.chars();
        let whole = match rest.next() {
            None => true,
            Some('.') => !rest.next().is_some_and(char::is_alphanumeric),
            Some(next) => !(next.is_alphanumeric() || matches!(next, '-' | '_')),
        };
        whole.then(|| after.to_owned())
    })
}

/// The steps of one model change and the settings file to put back after it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelSwitchPlan {
    pub steps: Vec<SwitchStep>,
    pub settings: Option<AgentSettingsFile>,
}

/// Why a home refuses a model change before it sends a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchRefusal {
    UnsupportedAgent,
    UnknownModel,
    UnknownEffort,
}

impl SwitchRefusal {
    #[must_use]
    pub const fn detail(self) -> &'static str {
        match self {
            Self::UnsupportedAgent => "the home cannot change the model of this agent",
            Self::UnknownModel => "the agent does not offer this model",
            Self::UnknownEffort => "the model does not offer this effort level",
        }
    }
}

/// Plan the change of `kind` to `model_id` and `effort`. Both values must come from `catalog`; an empty `effort`
/// keeps the current level.
///
/// # Errors
/// Returns a [`SwitchRefusal`] when the agent kind has no supported command or the catalog does not offer the
/// model or the level.
pub fn plan_model_switch(
    kind: SyncPanelKind,
    catalog: Option<&AgentModelCatalog>,
    model_id: &str,
    effort: &str,
) -> Result<ModelSwitchPlan, SwitchRefusal> {
    if !super::agent_models::MODEL_SWITCH_KINDS.contains(&kind) {
        return Err(SwitchRefusal::UnsupportedAgent);
    }
    let model = catalog
        .filter(|c| c.kind == kind as i32)
        .and_then(|c| c.models.iter().find(|m| m.id == model_id))
        .ok_or(SwitchRefusal::UnknownModel)?;
    if !effort.is_empty() && !model.efforts.iter().any(|e| e == effort) {
        return Err(SwitchRefusal::UnknownEffort);
    }
    let plan = match kind {
        SyncPanelKind::Claude => {
            let mut steps = command_steps(&format!("/model {model_id}"));
            steps.push(SwitchStep::Confirm(Confirmation {
                question: Some(CLAUDE_SWITCH_QUESTION),
                rejection: Some(CLAUDE_KEPT_MODEL),
                ..confirmation(SET_MODEL, &model.label)
            }));
            if !effort.is_empty() {
                steps.push(SwitchStep::Pause(DOUBLE_ESCAPE_GUARD));
                steps.extend(command_steps(&format!("/effort {effort}")));
                steps.push(confirm(SET_EFFORT, effort));
            }
            ModelSwitchPlan {
                steps,
                settings: claude_settings_path().map(|path| AgentSettingsFile::new(path, CLAUDE_SETTINGS_KEYS)),
            }
        }
        SyncPanelKind::Codex => {
            let command = if effort.is_empty() {
                format!("/model {model_id}")
            } else {
                format!("/model {model_id} --reasoning={effort}")
            };
            let mut steps = vec![
                SwitchStep::Send(vec![CLEAR_LINE]),
                SwitchStep::Send(command.into_bytes()),
            ];
            steps.extend([SwitchStep::Pause(CODEX_ENTER_DELAY), SwitchStep::Send(vec![ENTER])]);
            steps.push(SwitchStep::Confirm(Confirmation {
                other_levels: other_levels(&model.efforts, effort),
                ..confirmation("Model changed to", model_id)
            }));
            ModelSwitchPlan { steps, settings: None }
        }
        SyncPanelKind::Agy => {
            let level = if effort.is_empty() {
                model.default_effort.as_str()
            } else {
                effort
            };
            let level = if level.is_empty() {
                model.efforts.first().map_or("", String::as_str)
            } else {
                level
            };
            let target = if level.is_empty() {
                model_id.to_string()
            } else {
                format!("{model_id}-{level}")
            };
            let mut steps = command_steps(&format!("/model {target}"));
            steps.push(SwitchStep::Confirm(Confirmation {
                other_levels: other_levels(&model.efforts, level),
                ..confirmation("Model set to", &model.label)
            }));
            ModelSwitchPlan {
                steps,
                settings: home_dir().map(|home| {
                    AgentSettingsFile::new(home.join(".gemini/antigravity-cli/settings.json"), AGY_SETTINGS_KEYS)
                }),
            }
        }
        SyncPanelKind::Pi => {
            let bare_id = model_id.split_once('/').map_or(model_id, |(_, id)| id);
            let mut steps = command_steps(&format!("/model {model_id}"));
            steps.push(SwitchStep::Confirm(Confirmation {
                rejection: Some(PI_NO_API_KEY),
                ..confirmation(PI_SET_MODEL, bare_id)
            }));
            if !effort.is_empty() {
                steps.extend(command_steps(&format!("/thinking {effort}")));
                steps.push(SwitchStep::Confirm(Confirmation {
                    rejection: Some(PI_UNKNOWN_THINKING),
                    ..confirmation(PI_SET_THINKING, effort)
                }));
            }
            ModelSwitchPlan { steps, settings: None }
        }
        _ => return Err(SwitchRefusal::UnsupportedAgent),
    };
    Ok(plan)
}

/// Plan a Claude Code effort-only change on the already-active `model_id` without
/// re-sending `/model <model_id>` (which could trigger `Kept model as` or a
/// needless prompt-cache confirmation dialog).
///
/// # Errors
/// Returns [`SwitchRefusal::UnknownModel`] when `model_id` is not in the Claude
/// catalog or [`SwitchRefusal::UnknownEffort`] when `effort` is empty or not
/// offered by `model_id`.
pub fn plan_claude_effort_switch(
    catalog: Option<&AgentModelCatalog>,
    model_id: &str,
    effort: &str,
) -> Result<ModelSwitchPlan, SwitchRefusal> {
    let model = catalog
        .filter(|c| c.kind == SyncPanelKind::Claude as i32)
        .and_then(|c| c.models.iter().find(|m| m.id == model_id))
        .ok_or(SwitchRefusal::UnknownModel)?;
    if effort.is_empty() || !model.efforts.iter().any(|e| e == effort) {
        return Err(SwitchRefusal::UnknownEffort);
    }
    let mut steps = command_steps(&format!("/effort {effort}"));
    steps.push(confirm(SET_EFFORT, effort));
    Ok(ModelSwitchPlan {
        steps,
        settings: claude_settings_path().map(|path| AgentSettingsFile::new(path, CLAUDE_SETTINGS_KEYS)),
    })
}

/// Plan a Pi thinking-only change on the already-active `model_id` without
/// re-sending `/model <model_id>` (Pi updates its last status line in place, so
/// repeating `/model` for an unchanged model would not grow `Model: <id>`).
///
/// # Errors
/// Returns [`SwitchRefusal::UnknownModel`] when `model_id` is not in the Pi
/// catalog or [`SwitchRefusal::UnknownEffort`] when `effort` is empty or not
/// offered by `model_id`.
pub fn plan_pi_effort_switch(
    catalog: Option<&AgentModelCatalog>,
    model_id: &str,
    effort: &str,
) -> Result<ModelSwitchPlan, SwitchRefusal> {
    let model = catalog
        .filter(|c| c.kind == SyncPanelKind::Pi as i32)
        .and_then(|c| c.models.iter().find(|m| m.id == model_id))
        .ok_or(SwitchRefusal::UnknownModel)?;
    if effort.is_empty() || !model.efforts.iter().any(|e| e == effort) {
        return Err(SwitchRefusal::UnknownEffort);
    }
    let mut steps = command_steps(&format!("/thinking {effort}"));
    steps.push(SwitchStep::Confirm(Confirmation {
        rejection: Some(PI_UNKNOWN_THINKING),
        ..confirmation(PI_SET_THINKING, effort)
    }));
    Ok(ModelSwitchPlan { steps, settings: None })
}

/// Clear the input line, type `command`, close the completion list that the agent opens for it, then press Enter.
fn command_steps(command: &str) -> Vec<SwitchStep> {
    vec![
        SwitchStep::Send(vec![CLEAR_LINE]),
        SwitchStep::Send(command.as_bytes().to_vec()),
        SwitchStep::Pause(POPUP_SETTLE),
        SwitchStep::Send(vec![ESCAPE]),
        SwitchStep::Pause(ESCAPE_SETTLE),
        SwitchStep::Send(vec![ENTER]),
    ]
}

/// The levels of a model that a change to `requested` does not name. Without a level, any level confirms the change.
fn other_levels(efforts: &[String], requested: &str) -> Vec<String> {
    if requested.is_empty() {
        return Vec::new();
    }
    efforts.iter().filter(|level| *level != requested).cloned().collect()
}

fn confirm(marker: &'static str, value: &str) -> SwitchStep {
    SwitchStep::Confirm(confirmation(marker, value))
}

fn confirmation(marker: &'static str, value: &str) -> Confirmation {
    Confirmation {
        marker,
        value: prefix_chars(value, MAX_CONFIRMATION_VALUE_CHARS).to_owned(),
        other_levels: Vec::new(),
        timeout: CONFIRM_TIMEOUT,
        question: None,
        rejection: None,
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").filter(|h| !h.is_empty()).map(PathBuf::from)
}

fn claude_settings_path() -> Option<PathBuf> {
    super::agent_models::claude_config_dir().map(|dir| dir.join("settings.json"))
}

/// A JSON settings file of an agent and the top-level keys that its model command writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentSettingsFile {
    path: PathBuf,
    keys: &'static [&'static str],
}

/// The content of an [`AgentSettingsFile`] before a model change.
#[derive(Clone, Debug)]
pub struct SavedSettings {
    file: AgentSettingsFile,
    bytes: Option<Vec<u8>>,
    value: Map<String, Value>,
}

impl AgentSettingsFile {
    #[must_use]
    pub const fn new(path: PathBuf, keys: &'static [&'static str]) -> Self {
        Self { path, keys }
    }

    /// The file that the agent writes. Panels of one agent kind share it.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Read the file before the change. A missing file saves as empty. Run this off the UI thread.
    ///
    /// # Errors
    /// Returns an error when the file exists but cannot be read or is not a JSON object, so that the home does
    /// not change a default that it cannot put back.
    pub fn capture(&self) -> io::Result<SavedSettings> {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        let value = match &bytes {
            Some(bytes) => parse_object(bytes)?,
            None => Map::new(),
        };
        Ok(SavedSettings {
            file: self.clone(),
            bytes,
            value,
        })
    }
}

impl SavedSettings {
    /// Put the model keys back. When no other key changed, the file gets its exact earlier bytes. Run this off the
    /// UI thread.
    ///
    /// # Errors
    /// Returns an I/O error when the file cannot be read, parsed or replaced.
    pub fn restore(&self) -> io::Result<()> {
        let path = &self.file.path;
        let current = match fs::read(path) {
            Ok(bytes) => parse_object(&bytes)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Map::new(),
            Err(error) => return Err(error),
        };
        let others_unchanged = |a: &Map<String, Value>, b: &Map<String, Value>| {
            a.iter()
                .filter(|(k, _)| !self.file.keys.contains(&k.as_str()))
                .all(|(k, v)| b.get(k) == Some(v))
        };
        if others_unchanged(&current, &self.value) && others_unchanged(&self.value, &current) {
            return match &self.bytes {
                Some(bytes) => write_replacing(path, bytes),
                None if path.exists() => fs::remove_file(path),
                None => Ok(()),
            };
        }
        let mut merged = current;
        for key in self.file.keys {
            match self.value.get(*key) {
                Some(value) => merged.insert((*key).to_string(), value.clone()),
                None => merged.remove(*key),
            };
        }
        let mut bytes = serde_json::to_vec_pretty(&Value::Object(merged)).map_err(io::Error::other)?;
        bytes.push(b'\n');
        write_replacing(path, &bytes)
    }
}

fn parse_object(bytes: &[u8]) -> io::Result<Map<String, Value>> {
    match serde_json::from_slice(bytes).map_err(io::Error::other)? {
        Value::Object(map) => Ok(map),
        _ => Err(io::Error::other("settings file is not a JSON object")),
    }
}

fn write_replacing(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("settings file has no folder"))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = dir.join(format!(".{name}.horizon-{}", std::process::id()));
    let result = (|| {
        let mut file = fs::File::create(&tmp)?;
        if let Ok(meta) = fs::metadata(path) {
            file.set_permissions(meta.permissions())?;
        }
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests;
