//! Cached workspace status rows for the sidebar. A row reads its status line
//! from a terminal screen, so rows refresh at most once a second or immediately
//! when workspaces come or go.
use std::collections::HashMap;
use std::time::{Duration, Instant};

use horizon_core::{AgentStatus, Panel, PanelId, WorkspaceId, truncate_chars};

use super::super::HorizonApp;
use super::WorkspaceSidebarEntry;

const REFRESH: Duration = Duration::from_secs(1);
const FOOTER_HINTS: [&str; 3] = ["for shortcuts", "shift+tab to cycle", "ctrl+t to"];
const MAX_LINE_CHARS: usize = 120;
const MAX_WRAPPED_ROWS: usize = 3;

/// Cached workspace status shown on one sidebar row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct WorkspaceRow {
    pub(super) working: bool,
    pub(super) line: String,
}

/// The rows of the last read, by workspace.
#[derive(Default)]
pub(in crate::app) struct ListCache {
    refreshed: Option<Instant>,
    /// The id and persistent local id of each workspace: ids restart at 1 in a
    /// replaced session, so the id alone does not tell the workspaces apart.
    workspaces: Vec<(WorkspaceId, String)>,
    rows: HashMap<WorkspaceId, WorkspaceRow>,
}

impl HorizonApp {
    /// Reads the rows again when they are a second old or the workspaces changed.
    pub(in crate::app) fn refresh_sidebar_rows(&mut self, now: Instant) {
        let cache = &self.sidebar_list;
        let unchanged = cache.workspaces.iter().map(|(id, local)| (*id, local.as_str())).eq(self
            .board
            .workspaces
            .iter()
            .map(|workspace| (workspace.id, workspace.local_id.as_str())));
        if unchanged && cache.refreshed.is_some_and(|at| now.duration_since(at) < REFRESH) {
            return;
        }
        self.sidebar_list = ListCache {
            refreshed: Some(now),
            workspaces: self
                .board
                .workspaces
                .iter()
                .map(|workspace| (workspace.id, workspace.local_id.clone()))
                .collect(),
            rows: self.read_sidebar_rows(),
        };
    }

    /// The row of each workspace now.
    pub(super) fn read_sidebar_rows(&self) -> HashMap<WorkspaceId, WorkspaceRow> {
        self.board
            .workspaces
            .iter()
            .map(|workspace| {
                let panels = workspace.panels.iter().filter_map(|id| self.board.panel(*id));
                let working = panels.clone().any(|panel| panel.agent_status() == AgentStatus::Working);
                let line = primary_panel(panels, self.board.focused)
                    .and_then(panel_line)
                    .unwrap_or_default();
                (workspace.id, WorkspaceRow { working, line })
            })
            .collect()
    }

    /// The row of `workspace` from the last read.
    pub(super) fn sidebar_row(&self, workspace: WorkspaceId) -> WorkspaceRow {
        self.sidebar_list.rows.get(&workspace).cloned().unwrap_or_default()
    }
}

/// Whether a dragged workspace can dock onto `target`.
pub(super) fn accepts_drop(target: &WorkspaceSidebarEntry) -> bool {
    super::sidebar_workspace_drop_should_dock(target.detached)
}

fn primary_panel<'a>(panels: impl Iterator<Item = &'a Panel> + Clone, focused: Option<PanelId>) -> Option<&'a Panel> {
    let mut terminals = panels.filter(|panel| panel.terminal().is_some());
    terminals
        .clone()
        .find(|panel| panel.kind.is_agent())
        .or_else(|| terminals.clone().find(|panel| Some(panel.id) == focused))
        .or_else(|| terminals.next())
}

fn panel_line(panel: &Panel) -> Option<String> {
    let terminal = panel.terminal()?;
    let rows = terminal.screen_rows();
    wrapped_status_line(
        rows.iter().map(|(text, width)| (text.as_str(), *width)),
        Some(usize::from(terminal.cols())),
    )
}

fn is_frame(character: char) -> bool {
    character.is_whitespace()
        || matches!(
            character,
            '\u{2500}'..='\u{259F}'
                | '\u{25A0}'..='\u{25FF}'
                | '\u{2700}'..='\u{27BF}'
                | '\u{23F5}'..='\u{23FA}'
                | '|'
                | '•'
                | '·'
        )
}

fn is_prompt(character: char) -> bool {
    matches!(character, '>' | '$' | '#' | '%' | '*' | '›' | '»')
}

fn is_empty_prompt(line: &str) -> bool {
    let line = line.trim_end_matches(is_frame);
    let mut ending = line.chars().rev();
    match ending.next() {
        Some('$' | '#' | '>' | '❯') => true,
        Some('%') => !ending.next().is_some_and(|before| before.is_ascii_digit()),
        _ => false,
    }
}

fn wrapped_status_line<'a>(rows: impl IntoIterator<Item = (&'a str, usize)>, columns: Option<usize>) -> Option<String> {
    let rows: Vec<(&str, usize)> = rows.into_iter().collect();
    let full = |width: usize| columns.is_some_and(|columns| columns > 1 && width + 1 >= columns);
    (0..rows.len()).rev().find_map(|last| {
        let line = rows[last].0;
        if is_empty_prompt(line) {
            return None;
        }
        let mut first = last;
        while first > 0 && last - first < MAX_WRAPPED_ROWS && full(rows[first - 1].1) {
            first -= 1;
        }
        let joined = rows[first..=last]
            .iter()
            .enumerate()
            .map(|(row, (line, width))| {
                let space = row + first < last && columns.is_some_and(|columns| width + 1 == columns);
                if space { format!("{line} ") } else { (*line).to_owned() }
            })
            .collect::<String>();
        let text = joined
            .trim_start_matches(|character| is_frame(character) || is_prompt(character))
            .trim_end_matches(is_frame);
        let words = text.chars().filter(|character| character.is_alphanumeric()).count();
        let hint = FOOTER_HINTS.iter().any(|hint| text.contains(hint));
        (words >= 3 && !hint).then(|| truncate_chars(text, MAX_LINE_CHARS).into_owned())
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_replaced_session_with_the_same_workspace_ids_reads_the_rows_again() {
        let (_temp, mut app) = crate::app::test_support::test_app();
        let _workspace = app.board.create_workspace("a");
        let start = std::time::Instant::now();
        app.refresh_sidebar_rows(start);
        let soon = start + std::time::Duration::from_millis(100);
        app.refresh_sidebar_rows(soon);
        assert_eq!(
            app.sidebar_list.refreshed,
            Some(start),
            "same workspaces: the cache stays"
        );

        // The workspaces of a replaced session get the same ids from 1.
        for workspace in &mut app.board.workspaces {
            workspace.local_id = format!("{}-other-session", workspace.local_id);
        }
        app.refresh_sidebar_rows(soon);
        assert_eq!(app.sidebar_list.refreshed, Some(soon));
    }
}
