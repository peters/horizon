//! Pure state machine for starting a panel on an empty home board.
//!
//! Starting Agents or Browser from an empty home board runs two steps:
//! 1. Request a new workspace on the home (`CreateWorkspace`).
//! 2. When that workspace appears in the home's board summary within 15 seconds,
//!    request the chosen panel in it (`CreatePanel`).
//!
//! If the time limit passes without the workspace appearing, the queue clears
//! and returns the notice text for the sync notice banner.

use std::time::{Duration, Instant};

use horizon_core::sync::SyncBoardSummary;
use horizon_core::{PanelKind, PanelResume, PresetConfig};

/// Maximum time to wait for the home to create the requested workspace.
pub(in crate::app) const HOME_START_TIMEOUT: Duration = Duration::from_secs(15);

/// A pending "workspace created -> create panel in it" sequence for one home.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct PendingHomeStart {
    pub(in crate::app) node_id: String,
    pub(in crate::app) home_name: String,
    pub(in crate::app) workspace_name: String,
    pub(in crate::app) preset: PresetConfig,
    pub(in crate::app) deadline: Instant,
}

/// Outcome of advancing [`PendingHomeStartQueue`] against a timestamp and an
/// optional board summary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) enum HomeStartStep {
    /// No pending start, or still waiting within the time limit.
    Waiting,
    /// The requested workspace appeared on the home; create the panel in it.
    CreatePanel {
        node_id: String,
        remote_workspace_id: String,
        preset: Box<PresetConfig>,
    },
    /// The time limit passed without the workspace appearing.
    TimedOut { notice: String },
}

/// Single-entry queue for an empty-home welcome tile start.
#[derive(Default, Debug)]
pub(in crate::app) struct PendingHomeStartQueue {
    pending: Option<PendingHomeStart>,
}

impl PendingHomeStartQueue {
    /// Queues a pending panel creation for `workspace_name` on `node_id`.
    pub(in crate::app) fn enqueue(
        &mut self,
        node_id: String,
        home_name: String,
        workspace_name: String,
        preset: PresetConfig,
        now: Instant,
    ) {
        self.pending = Some(PendingHomeStart {
            node_id,
            home_name,
            workspace_name,
            preset,
            deadline: now + HOME_START_TIMEOUT,
        });
    }

    /// Clears any pending start (for example on sync session reset).
    pub(in crate::app) fn clear(&mut self) {
        self.pending = None;
    }

    /// Whether a home start is currently waiting for its workspace.
    pub(in crate::app) fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Advances the queue using `now` and an optional live board `summary`.
    ///
    /// Matching the workspace takes priority over expiry on the exact frame the
    /// workspace arrives.
    pub(in crate::app) fn advance(&mut self, now: Instant, summary: Option<&SyncBoardSummary>) -> HomeStartStep {
        let Some(entry) = &self.pending else {
            return HomeStartStep::Waiting;
        };
        let matched_ws_id = summary.and_then(|summary| {
            summary
                .workspaces
                .iter()
                .find(|workspace| {
                    workspace.node_id == entry.node_id && workspace.name.trim() == entry.workspace_name.trim()
                })
                .map(|workspace| workspace.workspace_id.clone())
        });
        let expired = now >= entry.deadline;
        if let Some(remote_workspace_id) = matched_ws_id
            && let Some(done) = self.pending.take()
        {
            return HomeStartStep::CreatePanel {
                node_id: done.node_id,
                remote_workspace_id,
                preset: Box::new(done.preset),
            };
        }
        if expired && let Some(expired) = self.pending.take() {
            return HomeStartStep::TimedOut {
                notice: format!("{} did not create the workspace.", expired.home_name),
            };
        }
        HomeStartStep::Waiting
    }
}

/// Default Browser preset used when Settings -> Presets has no Browser preset.
pub(in crate::app) fn default_browser_preset() -> PresetConfig {
    PresetConfig {
        name: "Browser".to_owned(),
        alias: None,
        kind: PanelKind::Browser,
        command: None,
        args: Vec::new(),
        resume: PanelResume::Fresh,
        ssh_connection: None,
    }
}

/// Selects the preset for the Agents tile on a home board: the first agent
/// preset in Settings -> Presets order whose agent the home reports as
/// installed (`home_has_agent`), else the first Shell preset, else a default
/// terminal. The away device's own presets name agents that the home may not
/// have, so a preset alone is not enough.
pub(in crate::app) fn home_agent_start_preset(
    presets: &[PresetConfig],
    home_has_agent: impl Fn(PanelKind) -> bool,
) -> PresetConfig {
    presets
        .iter()
        .find(|preset| preset.kind.is_agent() && home_has_agent(preset.kind))
        .or_else(|| presets.iter().find(|preset| preset.kind == PanelKind::Shell))
        .cloned()
        .unwrap_or_else(|| PresetConfig {
            name: String::new(),
            alias: None,
            kind: PanelKind::Shell,
            command: None,
            args: Vec::new(),
            resume: PanelResume::Fresh,
            ssh_connection: None,
        })
}

/// Selects the preset for the Browser tile on a home board:
/// first Browser preset in Settings -> Presets order, else the default Browser preset.
pub(in crate::app) fn home_browser_start_preset(presets: &[PresetConfig]) -> PresetConfig {
    presets
        .iter()
        .find(|preset| preset.kind == PanelKind::Browser)
        .cloned()
        .unwrap_or_else(default_browser_preset)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use horizon_core::sync::{SyncBoardSummary, SyncWorkspaceSummary};
    use horizon_core::{PanelKind, PanelResume, PresetConfig};

    use super::{
        HOME_START_TIMEOUT, HomeStartStep, PendingHomeStartQueue, default_browser_preset, home_agent_start_preset,
        home_browser_start_preset,
    };

    fn preset(name: &str, kind: PanelKind, command: Option<&str>) -> PresetConfig {
        PresetConfig {
            name: name.to_owned(),
            alias: None,
            kind,
            command: command.map(str::to_owned),
            args: Vec::new(),
            resume: PanelResume::Fresh,
            ssh_connection: None,
        }
    }

    fn summary_with_workspace(node_id: &str, workspace_id: &str, name: &str) -> SyncBoardSummary {
        SyncBoardSummary {
            store_id: "store-1".into(),
            board_rev: 1,
            nodes: Vec::new(),
            workspaces: vec![SyncWorkspaceSummary {
                node_id: node_id.into(),
                workspace_id: workspace_id.into(),
                name: name.into(),
                ..SyncWorkspaceSummary::default()
            }],
            panels: Vec::new(),
            machines: Vec::new(),
            agent_models: Vec::new(),
        }
    }

    #[test]
    fn workspace_within_limit_emits_one_create_panel_and_clears_queue() {
        let mut queue = PendingHomeStartQueue::default();
        let start = Instant::now();
        let chosen = preset("Codex", PanelKind::Codex, Some("codex"));
        queue.enqueue(
            "home-1".into(),
            "Studio".into(),
            "Workspace 1".into(),
            chosen.clone(),
            start,
        );
        assert!(queue.is_pending());

        // Summary for a different node or name keeps waiting.
        let other = summary_with_workspace("home-2", "ws-other", "Workspace 1");
        assert_eq!(
            queue.advance(start + Duration::from_secs(2), Some(&other)),
            HomeStartStep::Waiting
        );
        assert!(queue.is_pending());

        // Matching node and workspace name completes and clears the queue.
        let matched = summary_with_workspace("home-1", "ws-home-1", "Workspace 1");
        assert_eq!(
            queue.advance(start + Duration::from_secs(5), Some(&matched)),
            HomeStartStep::CreatePanel {
                node_id: "home-1".into(),
                remote_workspace_id: "ws-home-1".into(),
                preset: Box::new(chosen),
            }
        );
        assert!(!queue.is_pending());

        // Subsequent summaries do not emit a second CreatePanel.
        assert_eq!(
            queue.advance(start + Duration::from_secs(6), Some(&matched)),
            HomeStartStep::Waiting
        );
    }

    #[test]
    fn timeout_without_workspace_emits_notice_and_no_panel() {
        let mut queue = PendingHomeStartQueue::default();
        let start = Instant::now();
        queue.enqueue(
            "home-1".into(),
            "Studio".into(),
            "Workspace 1".into(),
            default_browser_preset(),
            start,
        );

        assert_eq!(
            queue.advance(start + Duration::from_secs(14), None),
            HomeStartStep::Waiting
        );
        assert_eq!(
            queue.advance(start + HOME_START_TIMEOUT, None),
            HomeStartStep::TimedOut {
                notice: "Studio did not create the workspace.".into(),
            }
        );
        assert!(!queue.is_pending());
        assert_eq!(
            queue.advance(start + HOME_START_TIMEOUT + Duration::from_secs(1), None),
            HomeStartStep::Waiting
        );
    }

    #[test]
    fn agent_preset_order_prefers_first_installed_agent_then_first_shell_then_default() {
        let shell = preset("Shell", PanelKind::Shell, None);
        let claude = preset("Claude Code", PanelKind::Claude, Some("claude"));
        let codex = preset("Codex", PanelKind::Codex, Some("codex"));
        let browser = preset("Browser", PanelKind::Browser, None);
        let all = |_: PanelKind| true;
        let only_claude = |kind: PanelKind| kind == PanelKind::Claude;
        let none = |_: PanelKind| false;

        // First installed agent in Settings -> Presets order wins even when Shell is before it.
        assert_eq!(
            home_agent_start_preset(&[shell.clone(), claude.clone(), codex.clone()], all),
            claude
        );
        // An agent preset that the home does not have is skipped.
        assert_eq!(
            home_agent_start_preset(&[codex.clone(), claude.clone()], only_claude),
            claude
        );
        // No agent on the home: first Shell preset wins.
        assert_eq!(home_agent_start_preset(&[codex, shell.clone()], none), shell);
        // Without an agent preset, first Shell preset wins.
        assert_eq!(home_agent_start_preset(&[browser.clone(), shell.clone()], all), shell);
        // Without agent or Shell preset, falls back to a default terminal.
        let fallback = home_agent_start_preset(&[browser], all);
        assert_eq!(fallback.kind, PanelKind::Shell);
        assert!(fallback.name.is_empty());
        assert!(fallback.command.is_none());
        assert_eq!(home_agent_start_preset(&[], all).kind, PanelKind::Shell);
    }

    #[test]
    fn browser_preset_prefers_configured_preset_else_default_browser() {
        let custom = preset("Work Browser", PanelKind::Browser, None);
        let shell = preset("Shell", PanelKind::Shell, None);

        assert_eq!(home_browser_start_preset(&[shell.clone(), custom.clone()]), custom);
        let fallback = home_browser_start_preset(&[shell]);
        assert_eq!(fallback, default_browser_preset());
    }
}
