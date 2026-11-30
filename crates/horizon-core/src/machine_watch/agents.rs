//! Agent program matching and transient pane signal extraction.
//!
//! Raw screen rows, pane titles, and `ps` command lines are evaluated here and
//! discarded before entering the watched session snapshot.

use crate::PanelKind;
use crate::agent_work::{TitleState, title_state};
use crate::agents::{agent_definition, all_agent_kinds, is_agent_working_line};
use crate::config::PresetConfig;
use crate::machines_file::validate_session_name;

use super::MAX_NAME_CHARS;
use super::report::{PaneReport, Report};
use super::state::{AgentKind, WatchedAgentState};

/// Leading words of a process command line inspected when a pane's foreground
/// command is an interpreter (e.g. `node`, `python3`, `env`).
const COMMAND_WORDS: usize = 3;

/// Table mapping executable basenames to built-in agent kinds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentPrograms {
    programs: Vec<(String, AgentKind)>,
}

impl AgentPrograms {
    /// Default commands of every built-in agent kind (`Codex`, `Claude`,
    /// `OpenCode`, `Agy`, `KiloCode`, `Pi`, `Grok`).
    #[must_use]
    pub fn builtin() -> Self {
        let programs = all_agent_kinds()
            .iter()
            .filter_map(|kind| agent_definition(*kind).map(|def| (def.default_command.to_owned(), *kind)))
            .collect();
        Self { programs }
    }

    /// Extend the lookup table with custom executable names configured on agent presets.
    #[must_use]
    pub fn with_presets(mut self, presets: &[PresetConfig]) -> Self {
        for preset in presets {
            if agent_definition(preset.kind).is_none() {
                continue;
            }
            let Some(command) = preset.command.as_deref() else {
                continue;
            };
            let first_word = command.split_whitespace().next().unwrap_or_default();
            let program = file_name(first_word);
            if !program.is_empty() && self.kind_of(program).is_none() {
                self.programs.push((program.to_owned(), preset.kind));
            }
        }
        self
    }

    /// Resolve a foreground or interpreter program basename to an [`AgentKind`].
    #[must_use]
    pub fn kind_of(&self, program: &str) -> Option<AgentKind> {
        self.programs
            .iter()
            .find(|(held, _)| held.eq_ignore_ascii_case(program))
            .map(|(_, kind)| *kind)
    }

    fn kind_of_pane(&self, pane: &PaneReport) -> Option<AgentKind> {
        if let Some(kind) = self.kind_of(file_name(&pane.command)) {
            return Some(kind);
        }
        pane.command_lines.iter().find_map(|line| {
            line.split_whitespace()
                .take(COMMAND_WORDS)
                .find_map(|word| self.kind_of(file_name(word)))
        })
    }
}

/// Sanitized per-pane classification extracted from a [`Report`].
///
/// Contains no raw screen lines, no raw pane title, and no full `ps` arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentObservation {
    /// `tmux` pane id (e.g. `%0`).
    pub pane: String,
    /// Validated `tmux` session name.
    pub session: String,
    /// Matched agent kind, or `PanelKind::Shell` for a non-agent pane with `@horizon_state`.
    pub kind: AgentKind,
    /// Sanitized display label cut to [`MAX_NAME_CHARS`].
    pub label: String,
    /// Title-derived state for kinds with a title rule (`Codex`).
    pub title: TitleState,
    /// Whether any of the bounded bottom screen rows carries a working spinner line.
    pub working: bool,
    /// Explicit `@horizon_state` claim from `tmux`, if recognized.
    pub claim: Option<WatchedAgentState>,
    /// Sanitized basename of the pane's current directory, if non-empty.
    pub folder: Option<String>,
    /// Sanitized foreground command name, if non-empty.
    pub command: Option<String>,
}

/// Extract agent observations from `report`, dropping panes whose session name
/// fails [`validate_session_name`].
#[must_use]
pub fn observations(report: &Report, programs: &AgentPrograms) -> Vec<AgentObservation> {
    report
        .panes
        .iter()
        .filter_map(|pane| {
            let session = validate_session_name(&pane.session).ok()?;
            let folder = folder_basename(&pane.cwd);
            let command = clean_display_token(&pane.command);
            let (kind, label) = match (programs.kind_of_pane(pane), pane.claim) {
                (Some(kind), _) => (kind, agent_label(folder.as_deref(), kind)),
                (None, Some(_)) => (PanelKind::Shell, session.clone()),
                (None, None) => return None,
            };
            Some(AgentObservation {
                pane: pane.pane.clone(),
                session,
                kind,
                label,
                title: title_state(kind, &pane.title),
                working: pane.rows.iter().any(|row| is_agent_working_line(row)),
                claim: pane.claim,
                folder,
                command,
            })
        })
        .collect()
}

/// Sanitize a single-line untrusted display value: drop control characters,
/// fold whitespace runs to one space, and cut to [`MAX_NAME_CHARS`] characters.
#[must_use]
pub(super) fn clean_display_token(raw: &str) -> Option<String> {
    let mut out = String::new();
    let mut pending_space = false;
    let mut chars = 0usize;
    for ch in raw.chars() {
        if ch.is_control() || ch.is_whitespace() {
            pending_space |= !out.is_empty();
            continue;
        }
        if pending_space {
            if chars >= MAX_NAME_CHARS {
                break;
            }
            out.push(' ');
            chars += 1;
            pending_space = false;
        }
        if chars >= MAX_NAME_CHARS {
            break;
        }
        out.push(ch);
        chars += 1;
    }
    (!out.is_empty()).then_some(out)
}

/// Extract and sanitize the final path component of a remote pane directory.
#[must_use]
pub(super) fn folder_basename(cwd: &str) -> Option<String> {
    let trimmed = cwd.trim_end_matches('/');
    let last = trimmed.rsplit('/').next().unwrap_or_default();
    clean_display_token(last)
}

fn agent_label(folder: Option<&str>, kind: AgentKind) -> String {
    if let Some(folder) = folder {
        return folder.to_owned();
    }
    let fallback = agent_definition(kind).map_or("Agent", |def| def.display_name);
    clean_display_token(fallback).unwrap_or_else(|| "Agent".to_owned())
}

fn file_name(word: &str) -> &str {
    word.rsplit(['/', '\\']).next().unwrap_or(word)
}
