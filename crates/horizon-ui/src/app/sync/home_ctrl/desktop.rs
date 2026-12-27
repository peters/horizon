//! A foreground home can add a read-only Device to its catalog without changing the saved board.

use horizon_core::sync::{SyncNodeCatalog, validate_sync_id};
use horizon_core::{Board, DEFAULT_PANEL_SIZE, DesktopSource, WorkspaceId};

use crate::app::HorizonApp;
use crate::home_cli::desktop::foreground_terminal;

const PANEL_ID: &str = "desktop-stream-screen";

pub(super) struct DesktopShare {
    source: DesktopSource,
    workspace: Option<(WorkspaceId, String)>,
    dimensions: Option<(u32, u32)>,
}

impl DesktopShare {
    fn new(source: DesktopSource) -> Self {
        Self {
            source,
            workspace: None,
            dimensions: None,
        }
    }

    // The local board is ready only after startup. Bind once and never follow a change of focus.
    fn append(&mut self, board: &Board, catalog: &mut SyncNodeCatalog) -> Result<(), &'static str> {
        if board.panel_id_by_local_id(PANEL_ID).is_some()
            || catalog.panels.iter().any(|panel| panel.summary.panel_id == PANEL_ID)
        {
            return Err("a board panel already has the desktop ID");
        }
        let id = self.workspace.as_ref().map(|(id, _)| *id).or(board.active_workspace);
        let ws = id
            .and_then(|id| board.workspace(id))
            .filter(|ws| !ws.transient && ws.remote_workspace.is_none() && ws.place.is_local())
            .ok_or("the selected local workspace is unavailable")?;
        if self.workspace.as_ref().is_some_and(|(_, local)| local != &ws.local_id)
            || validate_sync_id(&ws.local_id, "workspace_id").is_err()
            || !catalog.workspaces.iter().any(|entry| entry.workspace_id == ws.local_id)
        {
            return Err("the selected workspace is unavailable in the home catalog");
        }
        self.workspace.get_or_insert_with(|| (ws.id, ws.local_id.clone()));

        let mut panel = self.source.registration(PANEL_ID, &ws.local_id, "Shared desktop");
        if !panel.summary.device_meta.as_ref().is_some_and(|meta| meta.connected) {
            return Err("the capture worker stopped");
        }
        // A missing layout would rearrange the other panels on an away desktop.
        let [x, y] = board
            .workspace_bounds(ws.id)
            .map_or(ws.position, |(min, max)| [min[0], max[1] + 20.0]);
        (panel.summary.position_x, panel.summary.position_y) = (x, y);
        [panel.summary.width, panel.summary.height] = DEFAULT_PANEL_SIZE;
        panel.summary.sort_order = u32::try_from(catalog.panels.len()).unwrap_or(u32::MAX);
        catalog.panels.push(panel);
        Ok(())
    }
}

impl HorizonApp {
    pub(crate) fn share_desktop(&mut self, output: String) -> Result<(), String> {
        let source =
            DesktopSource::wayland(output).map_err(|error| format!("cannot start desktop sharing: {error}"))?;
        self.sync.home.desktop = Some(DesktopShare::new(source));
        self.sync.invalidate_catalog();
        eprintln!("Paired devices can view the entire selected output. Ctrl+C stops the home and desktop sharing.");
        Ok(())
    }

    // Only the embedded home service calls this path. A separate publisher gets the ordinary board.
    pub(in crate::app::sync) fn next_home_catalog(&mut self) -> Option<SyncNodeCatalog> {
        let Some(share) = self.sync.home.desktop.as_mut() else {
            return self.next_sync_catalog();
        };
        if !foreground_terminal() || share.source.error().is_some() {
            self.sync.home.desktop = None;
            self.sync.invalidate_catalog();
            eprintln!("Desktop sharing stopped. Check the foreground terminal and the named Wayland output.");
        } else {
            let dimensions = share.source.handle().bridge().frame_slot().latest_dims();
            if dimensions != share.dimensions {
                share.dimensions = dimensions;
                self.sync.invalidate_catalog();
            }
        }
        let mut catalog = self.next_sync_catalog()?;
        if let Some(share) = self.sync.home.desktop.as_mut()
            && let Err(reason) = share.append(&self.board, &mut catalog)
        {
            self.sync.home.desktop = None;
            eprintln!("Desktop sharing stopped because {reason}.");
        }
        Some(catalog)
    }
}

#[cfg(test)]
mod tests {
    use horizon_core::sync::SyncWorkspaceSummary;
    use horizon_core::{Panel, PanelContent, PanelId, PanelKind, SyncPlaceholderState};

    use super::*;

    fn fixture() -> (Board, WorkspaceId, DesktopShare, SyncNodeCatalog) {
        let mut board = Board::new();
        let id = board.create_workspace("Work");
        let workspace_id = board.workspace(id).expect("workspace").local_id.clone();
        let mut catalog = SyncNodeCatalog::default();
        catalog.workspaces.push(SyncWorkspaceSummary {
            workspace_id,
            ..SyncWorkspaceSummary::default()
        });
        // The worker stays idle with no watcher. No test connects to a real output.
        let source = DesktopSource::wayland("TEST-1".into()).expect("paused source");
        (board, id, DesktopShare::new(source), catalog)
    }

    #[test]
    fn sync_desktop_share_pins_one_read_only_registration_without_saving_it() {
        let (mut board, id, mut share, base) = fixture();
        let mut catalog = base.clone();
        share.append(&board, &mut catalog).expect("shared desktop");
        assert_eq!(catalog.panels.len(), 1);
        let panel = &catalog.panels[0];
        assert_eq!(panel.summary.panel_id, PANEL_ID);
        assert_eq!(panel.summary.name, "Shared desktop");
        assert_eq!(panel.summary.workspace_id, base.workspaces[0].workspace_id);
        let meta = panel.summary.device_meta.as_ref().expect("device metadata");
        assert!(meta.view_only && meta.desktop_name.is_empty());
        assert!(panel.device.as_ref().expect("device").is_view_only());
        assert!(board.panels.is_empty());
        assert!(board.workspace(id).expect("workspace").panels.is_empty());

        board.active_workspace = Some(board.create_workspace("Other"));
        let mut refresh = base.clone();
        share.append(&board, &mut refresh).expect("same workspace");
        assert_eq!(refresh.panels[0].summary.workspace_id, panel.summary.workspace_id);
        board.remove_workspace(id);
        let mut removed = base;
        assert!(share.append(&board, &mut removed).is_err());
        assert!(removed.panels.is_empty());
    }

    #[test]
    fn sync_desktop_share_refuses_an_existing_panel_id() {
        let (mut board, id, mut share, mut catalog) = fixture();
        let content = PanelContent::SyncPlaceholder(SyncPlaceholderState::new("other"));
        let mut hidden = Panel::from_content(PanelId(1), id, PanelKind::Shell, content);
        hidden.local_id = PANEL_ID.into();
        hidden.visible = false;
        board.panels.push(hidden);
        assert!(share.append(&board, &mut catalog).is_err());
        assert!(catalog.panels.is_empty());
        assert_eq!(board.panels.len(), 1);
    }
}
