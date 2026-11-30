//! Session and agent state model for one watched remote machine.
//!
//! Exposes every validated `tmux` session on the machine (not only agent panes)
//! while tracking per-pane agent state transitions (`Working` -> `Done` unread
//! handling, `@horizon_state`, `Codex` titles, and bounded screen working lines).

use std::collections::{BTreeMap, BTreeSet};

use crate::agent_work::TitleState;
use crate::machines_file::validate_session_name;
use crate::{Attention, PanelKind};

use super::agents::{AgentObservation, AgentPrograms, clean_display_token, folder_basename, observations};
use super::report::Report;

/// Built-in agent kind alias aligned with [`crate::agents`] (including `Codex`,
/// `Claude`, `Agy`, `OpenCode`, `KiloCode`, `Pi`, `Grok`, and `Shell` for
/// plain panes reporting `@horizon_state`).
pub type AgentKind = PanelKind;

/// Lifecycle attention state of a watched remote agent pane, ordered by
/// display and notification priority (`Idle < Working < Done < NeedsYou`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WatchedAgentState {
    /// Agent is at rest and any previous turn completion was already seen.
    #[default]
    Idle,
    /// Agent turn is currently running.
    Working,
    /// Agent turn finished while the user had not seen it.
    Done,
    /// Agent is waiting for user approval or input.
    NeedsYou,
}

impl WatchedAgentState {
    /// Parse an explicit `@horizon_state` pane option token.
    ///
    /// Accepts only exact lowercase `working`, `blocked`, `done`, or `idle`.
    #[must_use]
    pub fn from_claim(word: &str) -> Option<Self> {
        match word {
            "working" => Some(Self::Working),
            "blocked" => Some(Self::NeedsYou),
            "done" => Some(Self::Done),
            "idle" => Some(Self::Idle),
            _ => None,
        }
    }

    /// Short sidebar state badge text; `Idle` shows no text badge.
    #[must_use]
    pub const fn word(self) -> Option<&'static str> {
        match self {
            Self::Idle => None,
            Self::Working => Some("Working"),
            Self::Done => Some("Done"),
            Self::NeedsYou => Some("Needs you"),
        }
    }

    /// Map this watched state onto [`Attention`] for shared UI and notification logic.
    #[must_use]
    pub const fn attention(self) -> Attention {
        match self {
            Self::Idle => Attention::Idle,
            Self::Working => Attention::Working,
            Self::Done => Attention::Done,
            Self::NeedsYou => Attention::NeedsYou,
        }
    }
}

/// Summary of the highest-priority agent observed in a remote `tmux` session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchedAgent {
    /// Agent kind detected from process command, interpreter args, or `@horizon_state`.
    pub kind: AgentKind,
    /// Current lifecycle attention state of the agent.
    pub state: WatchedAgentState,
    /// Sanitized, length-bounded display label (folder basename or fallback name).
    pub label: String,
}

/// One validated `tmux` session observed on a watched remote machine.
///
/// Contains only sanitized bounded metadata and never stores raw screen lines,
/// raw pane titles, or full `ps` command lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchedSession {
    /// Validated `tmux` session name (`[a-z0-9_-]{1,64}`, no leading `-`).
    pub name: String,
    /// Highest-priority agent observed across panes in this session, if any.
    pub agent: Option<WatchedAgent>,
    /// Sanitized basename of the active pane's working folder, if known.
    pub folder: Option<String>,
    /// Sanitized foreground command name of the active pane, if known.
    pub command: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct SessionMeta {
    folder: Option<String>,
    command: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PaneState {
    kind: AgentKind,
    label: String,
    state: WatchedAgentState,
    working: bool,
    unread: bool,
    folder: Option<String>,
    command: Option<String>,
}

/// Incremental state tracker for all validated `tmux` sessions and agent panes
/// on a single watched remote machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineModel {
    machine: String,
    sessions: BTreeMap<String, SessionMeta>,
    panes: BTreeMap<(String, String), PaneState>,
}

impl MachineModel {
    /// Create an empty model for `machine`.
    #[must_use]
    pub fn new(machine: impl Into<String>) -> Self {
        Self {
            machine: machine.into(),
            sessions: BTreeMap::new(),
            panes: BTreeMap::new(),
        }
    }

    /// Name of the machine tracked by this model.
    #[must_use]
    pub fn machine(&self) -> &str {
        &self.machine
    }

    /// Current sorted list of validated watched `tmux` sessions.
    #[must_use]
    pub fn sessions(&self) -> Vec<WatchedSession> {
        self.sessions
            .iter()
            .map(|(name, meta)| {
                let best_agent_pane = self
                    .panes
                    .iter()
                    .filter(|((session, _), _)| session == name)
                    .max_by(|((_, left_pane), left), ((_, right_pane), right)| {
                        left.state.cmp(&right.state).then_with(|| right_pane.cmp(left_pane))
                    })
                    .map(|(_, state)| state);

                match best_agent_pane {
                    Some(pane) => WatchedSession {
                        name: name.clone(),
                        agent: Some(WatchedAgent {
                            kind: pane.kind,
                            state: pane.state,
                            label: pane.label.clone(),
                        }),
                        folder: pane.folder.clone().or_else(|| meta.folder.clone()),
                        command: pane.command.clone().or_else(|| meta.command.clone()),
                    },
                    None => WatchedSession {
                        name: name.clone(),
                        agent: None,
                        folder: meta.folder.clone(),
                        command: meta.command.clone(),
                    },
                }
            })
            .collect()
    }

    /// Number of tracked sessions.
    #[must_use]
    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    /// Whether the machine currently has no tracked sessions.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    /// Apply a parsed [`Report`] using `programs` to update every valid session
    /// and agent pane. Malformed session names are dropped.
    ///
    /// Returns `true` when the exported [`WatchedSession`] list changed.
    pub fn observe_report(&mut self, report: &Report, programs: &AgentPrograms) -> bool {
        let before = self.sessions();

        let mut next_sessions: BTreeMap<String, SessionMeta> = BTreeMap::new();
        for raw_session in &report.sessions {
            if let Ok(valid) = validate_session_name(raw_session) {
                next_sessions.entry(valid).or_default();
            }
        }
        for pane in &report.panes {
            let Ok(valid) = validate_session_name(&pane.session) else {
                continue;
            };
            let entry = next_sessions.entry(valid).or_default();
            if entry.folder.is_none() {
                entry.folder = folder_basename(&pane.cwd);
            }
            if entry.command.is_none() {
                entry.command = clean_display_token(&pane.command);
            }
        }
        self.sessions = next_sessions;

        let agent_observations = observations(report, programs);
        self.observe_agents(&agent_observations);

        self.sessions() != before
    }

    /// Apply already-extracted agent observations directly (also useful for unit tests).
    ///
    /// Returns `true` when the exported [`WatchedSession`] list changed.
    pub fn observe_agents(&mut self, agent_observations: &[AgentObservation]) -> bool {
        let before = self.sessions();
        let mut seen: BTreeSet<(String, String)> = BTreeSet::new();

        for observation in agent_observations {
            let Ok(valid_session) = validate_session_name(&observation.session) else {
                continue;
            };
            let meta = self.sessions.entry(valid_session.clone()).or_default();
            if meta.folder.is_none() {
                meta.folder.clone_from(&observation.folder);
            }
            if meta.command.is_none() {
                meta.command.clone_from(&observation.command);
            }

            let key = (valid_session, observation.pane.clone());
            seen.insert(key.clone());

            let held = self.panes.get(&key);
            let claim = observation.claim;
            let working = match claim {
                Some(WatchedAgentState::Working | WatchedAgentState::NeedsYou) => true,
                Some(WatchedAgentState::Idle | WatchedAgentState::Done) => false,
                None => !matches!(observation.title, TitleState::Plain) || observation.working,
            };
            let unread = held.is_some_and(|prev| prev.unread || (prev.working && !working));
            let state = match claim {
                Some(WatchedAgentState::Done) if !unread => WatchedAgentState::Idle,
                Some(claim_state) => claim_state,
                None => match observation.title {
                    TitleState::NeedsYou => WatchedAgentState::NeedsYou,
                    TitleState::Working => WatchedAgentState::Working,
                    TitleState::Plain if working => WatchedAgentState::Working,
                    TitleState::Plain if unread => WatchedAgentState::Done,
                    TitleState::Plain => WatchedAgentState::Idle,
                },
            };

            self.panes.insert(
                key,
                PaneState {
                    kind: observation.kind,
                    label: observation.label.clone(),
                    state,
                    working,
                    unread,
                    folder: observation.folder.clone(),
                    command: observation.command.clone(),
                },
            );
        }

        self.panes.retain(|key, _| seen.contains(key));
        self.sessions() != before
    }

    /// Mark all panes in `session` as seen, clearing any unread `Done` state to `Idle`.
    ///
    /// Does not clear `NeedsYou` because the agent still waits for an answer.
    pub fn mark_session_seen(&mut self, session: &str) -> bool {
        let mut changed = false;
        for ((pane_session, _), held) in &mut self.panes {
            if pane_session != session {
                continue;
            }
            if held.unread {
                held.unread = false;
                changed = true;
            }
            if held.state == WatchedAgentState::Done {
                held.state = WatchedAgentState::Idle;
                changed = true;
            }
        }
        changed
    }

    /// Drop every tracked session and pane (for example when a machine goes offline).
    pub fn clear(&mut self) -> bool {
        let changed = !self.sessions.is_empty() || !self.panes.is_empty();
        self.sessions.clear();
        self.panes.clear();
        changed
    }
}
