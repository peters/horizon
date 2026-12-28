use crate::layout::TILE_GAP;
use crate::panel::PanelId;
use crate::workspace::WorkspaceId;

use super::super::Board;
use super::resize_collision_push;

impl Board {
    /// Place a new panel to the right of its owner without moving the owner's
    /// neighbors. An explicit position would cancel an arranged layout.
    #[must_use]
    pub fn manual_sibling_position(&self, owner: PanelId, size: [f32; 2]) -> Option<[f32; 2]> {
        let anchor = self.panel(owner)?;
        let workspace = self.workspace(anchor.workspace_id)?;
        if workspace.layout.is_some() || !anchor.visible {
            return None;
        }
        let [_, y, right, _] = self.panel_rect(owner)?;
        let mut left = right + TILE_GAP;
        let mut row: Vec<_> = workspace
            .panels
            .iter()
            .copied()
            .filter(|&id| id != owner && self.panel_follows_workspace_layout(id))
            .filter_map(|id| self.panel_rect(id))
            .filter(|&[_, top, _, bottom]| top < y + size[1] + TILE_GAP && bottom + TILE_GAP > y)
            .collect();
        row.sort_unstable_by(|a, b| a[0].total_cmp(&b[0]));
        for [start, _, end, _] in row {
            if left + size[0] + TILE_GAP <= start {
                break;
            }
            left = left.max(end + TILE_GAP);
        }
        Some([left, y])
    }

    /// After a panel is resized, push every overlapping sibling panel within the
    /// same workspace along the dominant resize-growth axis, cascading until
    /// nothing overlaps.
    pub(super) fn resolve_panel_collisions(
        &mut self,
        source: PanelId,
        workspace_id: WorkspaceId,
        resize_delta: [f32; 2],
    ) {
        let Some(panels) = self.workspace(workspace_id).map(|workspace| workspace.panels.clone()) else {
            return;
        };
        let mut queue = vec![source];
        // Pushes only move bodies forward along the growth axis, so the
        // cascade settles; the budget only guards against float drift.
        let mut budget = (panels.len() + 1).pow(2);

        while let Some(check) = queue.pop() {
            let Some(check_rect) = self.panel_rect(check) else {
                continue;
            };

            for &other in &panels {
                if other == check || other == source {
                    continue;
                }
                let Some(other_rect) = self.panel_rect(other) else {
                    continue;
                };

                let push = resize_collision_push(check_rect, other_rect, resize_delta, TILE_GAP);
                if push[0] != 0.0 || push[1] != 0.0 {
                    if budget == 0 {
                        return;
                    }
                    budget -= 1;
                    if let Some(panel) = self.panel_mut(other) {
                        let position = panel.layout.position;
                        panel.move_to([position[0] + push[0], position[1] + push[1]]);
                    }
                    if !queue.contains(&other) {
                        queue.push(other);
                    }
                }
            }
        }
    }

    fn panel_rect(&self, id: PanelId) -> Option<[f32; 4]> {
        self.panel(id).map(|panel| {
            let [x, y] = panel.layout.position;
            let [width, height] = panel.layout.size;
            [x, y, x + width, y + height]
        })
    }
}
