//! Cached factual workspace status rows for the sidebar.
//!
//! Each workspace row displays only facts Horizon knows directly (the heaviest
//! agent attention state, waiting counts, and panel count) rather than scraped
//! terminal screen text.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use horizon_core::{Attention, Waiting, WorkspaceId};

use super::super::HorizonApp;
use super::WorkspaceSidebarEntry;

const REFRESH: Duration = Duration::from_secs(1);

/// Cached factual workspace status shown on one sidebar row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::app) struct WorkspaceRow {
    pub(in crate::app) attention: Attention,
    pub(in crate::app) waiting: Waiting,
    pub(in crate::app) working: usize,
    pub(in crate::app) background: usize,
    pub(in crate::app) panel_count: usize,
    pub(in crate::app) machine: Option<String>,
}

impl WorkspaceRow {
    /// Total running agents (`Working` plus `Background`).
    pub(super) const fn active_working_count(&self) -> usize {
        self.working + self.background
    }

    /// Mark state for the running count: `Working` when any turn is open,
    /// otherwise `Background`.
    pub(super) const fn working_mark_state(&self) -> Attention {
        if self.working > 0 {
            Attention::Working
        } else {
            Attention::Background
        }
    }
    /// Factual secondary text under the workspace name.
    ///
    /// Returns an empty string for an empty local workspace so the name centers
    /// cleanly on one line.
    pub(in crate::app) fn facts(&self) -> String {
        let panels = match self.panel_count {
            0 => None,
            1 => Some("1 panel".to_owned()),
            count => Some(format!("{count} panels")),
        };
        match (self.machine.as_deref(), panels) {
            (Some(machine), Some(panels)) => format!("{machine} \u{00B7} {panels}"),
            (Some(machine), None) => machine.to_owned(),
            (None, Some(panels)) => panels,
            (None, None) => String::new(),
        }
    }

    /// Hover summary combining waiting agent counts with the panel count.
    pub(super) fn tooltip_facts(&self) -> String {
        let count = self.facts();
        match (self.waiting.line(), count.is_empty()) {
            (Some(waiting), false) => format!("{waiting} \u{00B7} {count}"),
            (Some(waiting), true) => waiting,
            (None, _) => count,
        }
    }
}

/// The rows of the last read, by workspace.
#[derive(Default)]
pub(in crate::app) struct ListCache {
    refreshed: Option<Instant>,
    attention_version: u64,
    /// The id, persistent local id, panel count, and machine of each workspace
    /// so workspace, panel-count, or Place changes refresh immediately.
    workspaces: Vec<(WorkspaceId, String, usize, Option<String>)>,
    rows: HashMap<WorkspaceId, WorkspaceRow>,
}

impl HorizonApp {
    /// Refreshes cached workspace status rows when a second has passed, when
    /// attention states changed, or when workspaces, panel counts, or machine
    /// placement changed.
    pub(in crate::app) fn refresh_sidebar_rows(&mut self, now: Instant) {
        let attention_version = self.attention.version();
        let cache = &self.sidebar_list;
        let unchanged = cache
            .workspaces
            .iter()
            .map(|(id, local, count, machine)| (*id, local.as_str(), *count, machine.as_deref()))
            .eq(self.board.workspaces.iter().map(|workspace| {
                (
                    workspace.id,
                    workspace.local_id.as_str(),
                    workspace.panels.len(),
                    workspace.place.machine(),
                )
            }));
        if unchanged
            && cache.attention_version == attention_version
            && cache.refreshed.is_some_and(|at| now.duration_since(at) < REFRESH)
        {
            return;
        }
        self.sidebar_list = ListCache {
            refreshed: Some(now),
            attention_version,
            workspaces: self
                .board
                .workspaces
                .iter()
                .map(|workspace| {
                    (
                        workspace.id,
                        workspace.local_id.clone(),
                        workspace.panels.len(),
                        workspace.place.machine().map(str::to_owned),
                    )
                })
                .collect(),
            rows: self.read_sidebar_rows(),
        };
    }

    pub(in crate::app) fn read_sidebar_rows(&self) -> HashMap<WorkspaceId, WorkspaceRow> {
        self.board
            .workspaces
            .iter()
            .map(|workspace| {
                let agent_states: Vec<Attention> = workspace
                    .panels
                    .iter()
                    .filter_map(|id| self.board.panel(*id))
                    .map(|panel| self.panel_attention_of(panel))
                    .collect();
                let mut working = 0_usize;
                let mut background = 0_usize;
                for &state in &agent_states {
                    match state {
                        Attention::Working => working += 1,
                        Attention::Background => background += 1,
                        Attention::Idle | Attention::Done | Attention::NeedsYou => {}
                    }
                }
                (
                    workspace.id,
                    WorkspaceRow {
                        attention: Attention::heaviest(agent_states.iter().copied()),
                        waiting: Waiting::from_states(agent_states),
                        working,
                        background,
                        panel_count: workspace.panels.len(),
                        machine: workspace.place.machine().map(str::to_owned),
                    },
                )
            })
            .collect()
    }

    pub(super) fn sidebar_row(&self, workspace: WorkspaceId) -> WorkspaceRow {
        self.sidebar_list.rows.get(&workspace).cloned().unwrap_or_default()
    }
}

/// Whether a dragged workspace can dock onto `target`.
pub(super) fn accepts_drop(target: &WorkspaceSidebarEntry) -> bool {
    super::sidebar_workspace_drop_should_dock(target.detached)
}

#[cfg(test)]
mod tests {
    use horizon_core::{Attention, Waiting};

    use super::WorkspaceRow;

    #[test]
    fn factual_second_line_reports_panel_counts_and_tooltip_includes_waiting() {
        assert_eq!(WorkspaceRow::default().facts(), "");
        assert_eq!(
            WorkspaceRow {
                panel_count: 1,
                ..WorkspaceRow::default()
            }
            .facts(),
            "1 panel"
        );
        assert_eq!(
            WorkspaceRow {
                panel_count: 0,
                machine: Some("gpu-box".to_owned()),
                ..WorkspaceRow::default()
            }
            .facts(),
            "gpu-box"
        );
        assert_eq!(
            WorkspaceRow {
                panel_count: 2,
                machine: Some("gpu-box".to_owned()),
                ..WorkspaceRow::default()
            }
            .facts(),
            "gpu-box \u{00B7} 2 panels"
        );
        let row = WorkspaceRow {
            attention: Attention::NeedsYou,
            waiting: Waiting { needs_you: 1, done: 2 },
            working: 0,
            background: 0,
            panel_count: 3,
            machine: None,
        };
        assert_eq!(row.facts(), "3 panels");
        assert_eq!(row.tooltip_facts(), "1 needs you \u{00B7} 2 done \u{00B7} 3 panels");
    }
}
