//! Cached factual workspace status rows for the sidebar.
//!
//! Each workspace row displays only facts Horizon knows directly (whether an
//! agent is working and the panel count) rather than scraped terminal screen
//! text.
use std::collections::HashMap;
use std::time::{Duration, Instant};

use horizon_core::{AgentStatus, WorkspaceId};

use super::super::HorizonApp;
use super::WorkspaceSidebarEntry;

const REFRESH: Duration = Duration::from_secs(1);

/// Cached factual workspace status shown on one sidebar row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct WorkspaceRow {
    pub(super) working: bool,
    pub(super) panel_count: usize,
    pub(super) machine: Option<String>,
}

impl WorkspaceRow {
    /// Factual secondary text under the workspace name.
    ///
    /// Returns an empty string for an empty local workspace so the name centers
    /// cleanly on one line.
    pub(super) fn facts(&self) -> String {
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
}

/// The rows of the last read, by workspace.
#[derive(Default)]
pub(in crate::app) struct ListCache {
    refreshed: Option<Instant>,
    /// The id, persistent local id, panel count, and machine of each workspace
    /// so workspace, panel-count, or Place changes refresh immediately.
    workspaces: Vec<(WorkspaceId, String, usize, Option<String>)>,
    rows: HashMap<WorkspaceId, WorkspaceRow>,
}

impl HorizonApp {
    /// Refreshes cached workspace status rows when a second has passed or
    /// when the workspace list, panel counts, or machine placement changed.
    pub(in crate::app) fn refresh_sidebar_rows(&mut self, now: Instant) {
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
        if unchanged && cache.refreshed.is_some_and(|at| now.duration_since(at) < REFRESH) {
            return;
        }
        self.sidebar_list = ListCache {
            refreshed: Some(now),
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

    pub(super) fn read_sidebar_rows(&self) -> HashMap<WorkspaceId, WorkspaceRow> {
        self.board
            .workspaces
            .iter()
            .map(|workspace| {
                let working = workspace
                    .panels
                    .iter()
                    .filter_map(|id| self.board.panel(*id))
                    .any(|panel| panel.agent_status() == AgentStatus::Working);
                (
                    workspace.id,
                    WorkspaceRow {
                        working,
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
    use super::WorkspaceRow;

    #[test]
    fn factual_second_line_reports_panel_counts_without_screen_text() {
        assert_eq!(WorkspaceRow::default().facts(), "");
        assert_eq!(
            WorkspaceRow {
                working: false,
                panel_count: 1,
                machine: None,
            }
            .facts(),
            "1 panel"
        );
        assert_eq!(
            WorkspaceRow {
                working: true,
                panel_count: 3,
                machine: None,
            }
            .facts(),
            "3 panels"
        );
        assert_eq!(
            WorkspaceRow {
                working: false,
                panel_count: 0,
                machine: Some("gpu-box".to_owned()),
            }
            .facts(),
            "gpu-box"
        );
        assert_eq!(
            WorkspaceRow {
                working: false,
                panel_count: 2,
                machine: Some("gpu-box".to_owned()),
            }
            .facts(),
            "gpu-box \u{00B7} 2 panels"
        );
    }
}
