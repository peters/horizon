use crate::layout::{
    TILE_GAP, WORKSPACE_GAP, WS_COLLISION_GAP, WS_INNER_PAD, ceil_sqrt_usize, tiled_panel_position, usize_to_f32,
};
use crate::panel::{DEFAULT_PANEL_SIZE, PanelId};
use crate::workspace::{Workspace, WorkspaceId};

use super::{Board, WorkspaceLayout, vec2_eq};

mod alignment;
mod panel_collisions;
mod reordering;
mod slots;
mod tidy;
mod tidy_plan;

pub use alignment::WorkspaceAlignment;
pub(crate) use slots::Slot;
pub use tidy::WorkspaceTidy;
pub use tidy_plan::{WorkspaceTidyGeometry, WorkspaceTidyPlacement, plan_workspace_tidy_row};

/// Default canvas origin for the first workspace on an empty board.
pub(crate) const DEFAULT_WORKSPACE_POSITION: [f32; 2] = [0.0, 40.0];

impl Board {
    /// After the workspace `source` was moved, push every overlapping
    /// workspace along `drag_dir`, cascading until nothing overlaps.
    pub(super) fn resolve_workspace_collisions(&mut self, source: WorkspaceId, drag_dir: [f32; 2]) {
        let workspace_ids: Vec<_> = self.workspaces.iter().map(|workspace| workspace.id).collect();
        self.resolve_workspace_collisions_with_push(source, drag_dir, &workspace_ids, collision_push);
    }

    /// Resolve collisions for `source` against an explicit workspace scope.
    pub(super) fn resolve_workspace_collisions_in_scope(
        &mut self,
        source: WorkspaceId,
        drag_dir: [f32; 2],
        workspace_ids: &[WorkspaceId],
    ) {
        self.resolve_workspace_collisions_with_push(source, drag_dir, workspace_ids, collision_push);
    }

    pub(super) fn push_workspace_colliders_in_direction_in_scope(
        &mut self,
        fixed_workspace_ids: &[WorkspaceId],
        drag_dir: [f32; 2],
        workspace_ids: &[WorkspaceId],
    ) {
        let movable_workspace_ids: Vec<_> = workspace_ids
            .iter()
            .copied()
            .filter(|workspace_id| !fixed_workspace_ids.contains(workspace_id))
            .collect();
        let mut queue = fixed_workspace_ids.to_vec();

        while let Some(check_id) = queue.pop() {
            let Some(check_rect) = self.workspace_frame_rect(check_id) else {
                continue;
            };

            for other_id in &movable_workspace_ids {
                if *other_id == check_id {
                    continue;
                }

                let Some(other_rect) = self.workspace_frame_rect(*other_id) else {
                    continue;
                };
                let push = collision_push(check_rect, other_rect, drag_dir, WS_COLLISION_GAP);
                if push[0] != 0.0 || push[1] != 0.0 {
                    self.translate_workspace(*other_id, push);
                    queue.push(*other_id);
                }
            }
        }
    }

    fn resolve_workspace_resize_collisions_in_scope(
        &mut self,
        source: WorkspaceId,
        resize_delta: [f32; 2],
        workspace_ids: &[WorkspaceId],
    ) {
        self.resolve_workspace_collisions_with_push(source, resize_delta, workspace_ids, resize_collision_push);
    }

    fn resolve_workspace_collisions_with_push(
        &mut self,
        source: WorkspaceId,
        delta: [f32; 2],
        workspace_ids: &[WorkspaceId],
        push_fn: RectCollisionPush,
    ) {
        let mut queue = vec![source];
        let mut settled = vec![source];

        while let Some(check_id) = queue.pop() {
            let Some(check_rect) = self.workspace_frame_rect(check_id) else {
                continue;
            };

            let candidates: Vec<WorkspaceId> = workspace_ids
                .iter()
                .copied()
                .filter(|id| !settled.contains(id))
                .collect();

            for other_id in candidates {
                let Some(other_rect) = self.workspace_frame_rect(other_id) else {
                    continue;
                };
                let push = push_fn(check_rect, other_rect, delta, WS_COLLISION_GAP);
                if push[0] != 0.0 || push[1] != 0.0 {
                    self.translate_workspace(other_id, push);
                    settled.push(other_id);
                    queue.push(other_id);
                }
            }
        }
    }

    pub fn move_panel(&mut self, id: PanelId, position: [f32; 2]) -> bool {
        if self
            .panel(id)
            .is_some_and(|panel| vec2_eq(panel.layout.position, position))
        {
            return false;
        }
        if let Some(workspace_id) = self.panel_workspace_id(id) {
            self.set_workspace_layout(workspace_id, None);
        }
        if let Some(panel) = self.panel_mut(id) {
            panel.move_to(position);
            return true;
        }

        false
    }

    pub fn resize_panel(&mut self, id: PanelId, size: [f32; 2]) -> bool {
        let workspace_ids: Vec<_> = self.workspaces.iter().map(|workspace| workspace.id).collect();
        self.resize_panel_with_workspace_scope(id, size, &workspace_ids)
    }

    pub fn resize_panel_with_workspace_scope(
        &mut self,
        id: PanelId,
        size: [f32; 2],
        workspace_collision_ids: &[WorkspaceId],
    ) -> bool {
        if self.panel(id).is_some_and(|panel| vec2_eq(panel.layout.size, size)) {
            return false;
        }
        let ws_id = self.panel_workspace_id(id);
        let old_size = self.panel(id).map(|panel| panel.layout.size);
        if let Some(workspace_id) = ws_id
            && let Some(layout) = self.workspace_layout_value(workspace_id)
        {
            self.apply_workspace_layout_with_panel_size(workspace_id, layout, size);
            if let Some(old) = old_size {
                let delta = [size[0] - old[0], size[1] - old[1]];
                if resize_expands(delta) {
                    self.resolve_workspace_resize_collisions_in_scope(workspace_id, delta, workspace_collision_ids);
                }
            }
            return true;
        }

        if let Some(workspace_id) = ws_id {
            self.set_workspace_layout(workspace_id, None);
        }
        if let Some(panel) = self.panel_mut(id) {
            panel.resize_layout(size);
        } else {
            return false;
        }
        if let Some(ws_id) = ws_id {
            let delta = match old_size {
                Some(old) => [size[0] - old[0], size[1] - old[1]],
                None => size,
            };
            if resize_expands(delta) {
                self.resolve_panel_collisions(id, ws_id, delta);
                self.resolve_workspace_resize_collisions_in_scope(ws_id, delta, workspace_collision_ids);
            }
        }
        true
    }

    /// Arrange panels in a workspace according to a predefined layout.
    /// Panels are equally sized and positioned with gaps.
    ///
    /// Members of a cloud group are left where the cloud's own layout put
    /// them. The workspace preset and the cloud preset are independent.
    ///
    /// Selecting a preset re-arranges immediately, including from manual
    /// placement (default); panel sizes are fitted to the current content
    /// area so the arrangement fills the workspace frame instead of jumping
    /// elsewhere. Fitted sizes are clamped to the default panel size, so an
    /// arrangement can grow the frame; neighboring workspaces are pushed out
    /// of the way like on panel resize. The UI keeps presets selected while
    /// dragging by swapping occupied slots; direct manual moves return the
    /// workspace to freeform placement.
    pub fn arrange_workspace(&mut self, id: WorkspaceId, layout: WorkspaceLayout) {
        let previous_frame = self.workspace_frame_rect(id);
        self.apply_workspace_layout(id, layout);
        self.resolve_workspace_collisions_after_frame_growth(id, previous_frame);
    }

    /// Re-run the selected workspace preset, including clearance around clouds.
    pub fn reapply_workspace_layout_if_set(&mut self, id: WorkspaceId) {
        let Some(layout) = self.workspace_layout_value(id) else {
            return;
        };
        self.apply_workspace_layout(id, layout);
    }

    /// Re-run the preset and push neighboring workspaces if the frame grew.
    pub fn reapply_workspace_layout_resolving_collisions(&mut self, id: WorkspaceId) {
        let previous = self.workspace_frame_rect(id);
        self.reapply_workspace_layout_after(id, previous);
    }

    /// Reapply the preset and resolve growth from a frame captured before a compound update.
    pub fn reapply_workspace_layout_after(&mut self, id: WorkspaceId, previous: Option<[f32; 4]>) {
        self.reapply_workspace_layout_if_set(id);
        self.resolve_workspace_collisions_after_frame_growth(id, previous);
    }

    pub fn clear_workspace_layout(&mut self, id: WorkspaceId) -> bool {
        if self.workspace_layout_value(id).is_none() {
            return false;
        }

        self.set_workspace_layout(id, None);
        true
    }

    /// Apply a workspace layout preset (`Some`) or clear back to manual placement (`None`).
    /// Returns `false` only if the workspace does not exist.
    pub fn set_workspace_layout_preset(&mut self, id: WorkspaceId, layout: Option<WorkspaceLayout>) -> bool {
        if self.workspace(id).is_none() {
            return false;
        }
        match layout {
            Some(preset) => self.arrange_workspace(id, preset),
            None => {
                let _ = self.clear_workspace_layout(id);
            }
        }
        true
    }

    /// Execute a remote `MovePanel` action while preserving arranged workspace presets:
    /// moving into or inside an arranged workspace reorders slots instead of clearing the preset,
    /// and resizing follows the preset rules. In a manual (`Default`) workspace this keeps
    /// freeform move and resize semantics.
    pub fn apply_remote_move_panel(
        &mut self,
        panel_id: PanelId,
        target_workspace_id: Option<WorkspaceId>,
        position: Option<[f32; 2]>,
        size: Option<[f32; 2]>,
    ) -> bool {
        if self.panel(panel_id).is_none() {
            return false;
        }
        let mut reassigned = false;
        if let Some(target_ws) = target_workspace_id {
            if self.workspace(target_ws).is_none() {
                return false;
            }
            if self.panel_workspace_id(panel_id) != Some(target_ws) {
                self.assign_panel_to_workspace(panel_id, target_ws);
                reassigned = true;
            }
        }
        if let Some(new_size) = size {
            let _ = self.resize_panel(panel_id, new_size);
        }
        if let Some(pos) = position {
            let skip_zero_pos = reassigned && size.is_none() && pos[0] == 0.0 && pos[1] == 0.0;
            if !skip_zero_pos && pos[0].is_finite() && pos[1].is_finite() {
                let is_arranged = self
                    .panel_workspace_id(panel_id)
                    .and_then(|ws_id| self.workspace_layout_value(ws_id))
                    .is_some();
                if is_arranged {
                    let _ = self.move_arranged_slot(panel_id, pos);
                } else {
                    let _ = self.move_panel(panel_id, pos);
                }
            }
        }
        true
    }

    #[must_use]
    pub fn workspace_accepts_panel_layout(&self, id: WorkspaceId) -> bool {
        self.workspace(id).is_some()
    }

    pub(super) fn panel_follows_workspace_layout(&self, id: PanelId) -> bool {
        self.panel(id).is_some_and(|panel| panel.visible)
    }

    /// Compute the canvas position for the next workspace right after the
    /// rightmost visual workspace frame in `workspace_ids`, separated by
    /// [`WORKSPACE_GAP`], on the same row (`position[1]`) as that rightmost
    /// workspace. Using visual frames prevents a stale workspace origin
    /// (for example after panels moved) from placing a new workspace far to the
    /// right. Empty workspaces reserve at least one default panel's width so
    /// spawning their first panel does not collide with the next workspace.
    /// Returns [`DEFAULT_WORKSPACE_POSITION`] when `workspace_ids` has no
    /// workspace with a finite frame.
    #[must_use]
    pub fn next_workspace_position_in_scope(&self, workspace_ids: &[WorkspaceId]) -> [f32; 2] {
        let min_empty_width =
            WS_INNER_PAD + DEFAULT_PANEL_SIZE[0] + 2.0 * super::PANEL_CHROME_PAD + crate::layout::WS_FRAME_PAD;
        let mut rightmost: Option<[f32; 2]> = None;
        for &workspace_id in workspace_ids {
            let Some(workspace) = self.workspace(workspace_id) else {
                continue;
            };
            let Some(frame) = self.workspace_frame_rect(workspace_id) else {
                continue;
            };
            let visual_right = if self.workspace_bounds(workspace_id).is_some() {
                frame[2]
            } else {
                frame[2].max(frame[0] + min_empty_width)
            };
            let candidate_x = visual_right + WORKSPACE_GAP;
            let candidate_y = if workspace.position[1].is_finite() {
                workspace.position[1]
            } else {
                DEFAULT_WORKSPACE_POSITION[1]
            };
            if candidate_x.is_finite() && rightmost.is_none_or(|best| candidate_x > best[0]) {
                rightmost = Some([candidate_x, candidate_y]);
            }
        }
        rightmost.unwrap_or(DEFAULT_WORKSPACE_POSITION)
    }

    pub(super) fn next_workspace_position(&self) -> [f32; 2] {
        let workspace_ids: Vec<_> = self.workspaces.iter().map(|ws| ws.id).collect();
        self.next_workspace_position_in_scope(&workspace_ids)
    }

    pub(super) fn default_panel_position(&self, workspace: WorkspaceId) -> [f32; 2] {
        if let Some(ws) = self.workspace(workspace) {
            return self.first_free_tile_position(ws);
        }
        tiled_panel_position([0.0, 0.0], 0)
    }

    #[must_use]
    pub fn workspace_layout_value(&self, id: WorkspaceId) -> Option<WorkspaceLayout> {
        self.workspace(id)
            .filter(|_| self.workspace_accepts_panel_layout(id))
            .and_then(|workspace| workspace.layout)
    }

    pub(super) fn set_workspace_layout(&mut self, id: WorkspaceId, layout: Option<WorkspaceLayout>) {
        if let Some(workspace) = self.workspace_mut(id) {
            workspace.layout = layout;
        }
    }

    pub(super) fn reflow_workspace_layout(&mut self, id: WorkspaceId) {
        if let Some(layout) = self.workspace_layout_value(id) {
            self.apply_workspace_layout(id, layout);
        }
    }

    pub(crate) fn resolve_workspace_collisions_after_frame_growth(
        &mut self,
        id: WorkspaceId,
        previous_frame: Option<[f32; 4]>,
    ) {
        let workspace_ids: Vec<_> = self.workspaces.iter().map(|workspace| workspace.id).collect();
        self.resolve_workspace_frame_growth_in_scope(id, previous_frame, &workspace_ids);
    }

    /// Push workspaces in `workspace_ids` away from every edge of `id`'s frame
    /// that grew since `previous_frame` (from [`Self::workspace_frame_rect`]).
    pub fn resolve_workspace_frame_growth_in_scope(
        &mut self,
        id: WorkspaceId,
        previous_frame: Option<[f32; 4]>,
        workspace_ids: &[WorkspaceId],
    ) {
        let Some(before) = previous_frame else {
            return;
        };
        let Some(after) = self.workspace_frame_rect(id) else {
            return;
        };

        if after[0] < before[0] - f32::EPSILON {
            self.resolve_workspace_collisions_in_scope(id, [-1.0, 0.0], workspace_ids);
        }
        if after[1] < before[1] - f32::EPSILON {
            self.resolve_workspace_collisions_in_scope(id, [0.0, -1.0], workspace_ids);
        }
        if after[2] > before[2] + f32::EPSILON {
            self.resolve_workspace_collisions_in_scope(id, [1.0, 0.0], workspace_ids);
        }
        if after[3] > before[3] + f32::EPSILON {
            self.resolve_workspace_collisions_in_scope(id, [0.0, 1.0], workspace_ids);
        }
    }

    pub(super) fn apply_workspace_layout(&mut self, id: WorkspaceId, layout: WorkspaceLayout) {
        if !self.workspace_accepts_panel_layout(id) {
            self.set_workspace_layout(id, None);
            return;
        }
        let Some(workspace) = self.workspace(id) else { return };
        let panels: Vec<_> = workspace
            .panels
            .iter()
            .filter_map(|id| self.panel(*id))
            .filter(|panel| panel.visible)
            .map(|panel| panel.layout)
            .collect();
        let Some(size) = tidy_plan::preset_cell_size(workspace.position, workspace.layout, layout, &panels) else {
            self.set_workspace_layout(id, Some(layout));
            return;
        };
        self.apply_workspace_layout_with_panel_size(id, layout, size);
    }

    pub(crate) fn apply_workspace_layout_with_panel_size(
        &mut self,
        id: WorkspaceId,
        layout: WorkspaceLayout,
        panel_size: [f32; 2],
    ) {
        let Some(origin) = self.workspace(id).map(|workspace| workspace.position) else {
            return;
        };
        let slots = self.arranged_slots(id);
        self.set_workspace_layout(id, Some(layout));
        if slots.is_empty() {
            return;
        }
        let needed = self.place_slots(id, origin, layout, &slots, panel_size);
        // A cloud that cannot shrink to the slot sets the size every slot shares.
        if !vec2_eq(needed, panel_size) {
            self.place_slots(id, origin, layout, &slots, needed);
        }
    }

    fn first_free_tile_position(&self, workspace: &Workspace) -> [f32; 2] {
        let occupied: Vec<[f32; 2]> = workspace
            .panels
            .iter()
            .filter_map(|id| self.panel(*id))
            .filter(|panel| panel.visible)
            .map(|p| p.layout.position)
            .collect();

        let origin = workspace.position;
        let search_limit = occupied.len();
        for index in 0..=search_limit {
            let candidate = tiled_panel_position(origin, index);
            if !position_occupied(&occupied, candidate) {
                return candidate;
            }
        }

        tiled_panel_position(origin, search_limit)
    }

    /// Returns the visual frame rect `[min_x, min_y, max_x, max_y]` for a
    /// workspace, including its clouds, the title area and background padding.
    #[must_use]
    pub fn workspace_frame_rect(&self, id: WorkspaceId) -> Option<[f32; 4]> {
        let workspace = self.workspace(id)?;
        Some(super::geometry::frame_from_bounds(
            workspace.position,
            self.workspace_collision_bounds(id),
        ))
    }
}

pub(crate) fn arranged_panel_layout(
    origin: [f32; 2],
    layout: WorkspaceLayout,
    index: usize,
    count: usize,
    panel_size: [f32; 2],
) -> ([f32; 2], [f32; 2]) {
    match layout {
        WorkspaceLayout::Rows => {
            let x = origin[0] + WS_INNER_PAD;
            let y = origin[1] + WS_INNER_PAD + usize_to_f32(index) * (panel_size[1] + TILE_GAP);
            ([x, y], panel_size)
        }
        WorkspaceLayout::Columns => {
            let x = origin[0] + WS_INNER_PAD + usize_to_f32(index) * (panel_size[0] + TILE_GAP);
            let y = origin[1] + WS_INNER_PAD;
            ([x, y], panel_size)
        }
        WorkspaceLayout::Grid => {
            let cols = ceil_sqrt_usize(count);
            let col = index % cols;
            let row = index / cols;

            let x = origin[0] + WS_INNER_PAD + usize_to_f32(col) * (panel_size[0] + TILE_GAP);
            let y = origin[1] + WS_INNER_PAD + usize_to_f32(row) * (panel_size[1] + TILE_GAP);
            ([x, y], panel_size)
        }
    }
}

fn layout_panel_size_from_content(
    layout: WorkspaceLayout,
    count: usize,
    content_size: Option<[f32; 2]>,
) -> Option<[f32; 2]> {
    let content = content_size?;
    let count_f = usize_to_f32(count);

    Some(match layout {
        WorkspaceLayout::Rows => {
            let h = ((content[1] - (count_f - 1.0) * TILE_GAP) / count_f).max(DEFAULT_PANEL_SIZE[1]);
            [content[0].max(DEFAULT_PANEL_SIZE[0]), h]
        }
        WorkspaceLayout::Columns => {
            let w = ((content[0] - (count_f - 1.0) * TILE_GAP) / count_f).max(DEFAULT_PANEL_SIZE[0]);
            [w, content[1].max(DEFAULT_PANEL_SIZE[1])]
        }
        WorkspaceLayout::Grid => {
            let cols = ceil_sqrt_usize(count);
            let rows = count.div_ceil(cols);
            grid_panel_size_from_content(content, cols, rows)
        }
    })
}

/// Compute per-panel size for Grid layout so panels fill the workspace content area.
fn grid_panel_size_from_content(content: [f32; 2], cols: usize, rows: usize) -> [f32; 2] {
    let cols_f = usize_to_f32(cols);
    let rows_f = usize_to_f32(rows);

    let w = ((content[0] - (cols_f - 1.0) * TILE_GAP) / cols_f).max(DEFAULT_PANEL_SIZE[0]);
    let h = ((content[1] - (rows_f - 1.0) * TILE_GAP) / rows_f).max(DEFAULT_PANEL_SIZE[1]);
    [w, h]
}

fn position_occupied(positions: &[[f32; 2]], candidate: [f32; 2]) -> bool {
    positions
        .iter()
        .any(|pos| (pos[0] - candidate[0]).abs() < 1.0 && (pos[1] - candidate[1]).abs() < 1.0)
}

#[derive(Clone, Copy)]
enum ResizeCollisionAxis {
    Horizontal,
    Vertical,
}

type RectCollisionPush = fn([f32; 4], [f32; 4], [f32; 2], f32) -> [f32; 2];

fn resize_expands(delta: [f32; 2]) -> bool {
    delta[0] > f32::EPSILON || delta[1] > f32::EPSILON
}

/// Compute the translation needed to push rect `b` away from rect `a` along
/// `drag_dir` so they no longer overlap, maintaining `gap` pixels of space.
/// Both rects are `[min_x, min_y, max_x, max_y]`.
fn collision_push(a: [f32; 4], b: [f32; 4], drag_dir: [f32; 2], gap: f32) -> [f32; 2] {
    if !rects_overlap(a, b) {
        return [0.0, 0.0];
    }

    let len_sq = drag_dir[0] * drag_dir[0] + drag_dir[1] * drag_dir[1];
    if len_sq < 1e-6 {
        return [0.0, 0.0];
    }
    let len = len_sq.sqrt();
    let dx = drag_dir[0] / len;
    let dy = drag_dir[1] / len;

    // For each axis where the drag has a non-zero component, compute the
    // scalar `t` along the direction vector that would separate the rects
    // on that axis. The minimum such `t` is sufficient because clearing
    // even one axis eliminates the AABB overlap.
    let mut min_t = f32::MAX;

    if dx > 1e-4 {
        let t = (a[2] + gap - b[0]) / dx;
        if t > 0.0 {
            min_t = min_t.min(t);
        }
    } else if dx < -1e-4 {
        let t = (a[0] - gap - b[2]) / dx;
        if t > 0.0 {
            min_t = min_t.min(t);
        }
    }

    if dy > 1e-4 {
        let t = (a[3] + gap - b[1]) / dy;
        if t > 0.0 {
            min_t = min_t.min(t);
        }
    } else if dy < -1e-4 {
        let t = (a[1] - gap - b[3]) / dy;
        if t > 0.0 {
            min_t = min_t.min(t);
        }
    }

    if min_t < f32::MAX {
        [dx * min_t, dy * min_t]
    } else {
        [0.0, 0.0]
    }
}

fn resize_collision_push(a: [f32; 4], b: [f32; 4], resize_delta: [f32; 2], gap: f32) -> [f32; 2] {
    if !rects_overlap(a, b) {
        return [0.0, 0.0];
    }

    for axis in preferred_resize_axes(resize_delta).into_iter().flatten() {
        let push = resize_axis_push(a, b, axis, gap);
        if push[0] != 0.0 || push[1] != 0.0 {
            return push;
        }
    }

    [0.0, 0.0]
}

fn preferred_resize_axes(delta: [f32; 2]) -> [Option<ResizeCollisionAxis>; 2] {
    let horizontal = delta[0] > f32::EPSILON;
    let vertical = delta[1] > f32::EPSILON;

    match (horizontal, vertical) {
        (true, true) if delta[0] >= delta[1] => [
            Some(ResizeCollisionAxis::Horizontal),
            Some(ResizeCollisionAxis::Vertical),
        ],
        (true, true) => [
            Some(ResizeCollisionAxis::Vertical),
            Some(ResizeCollisionAxis::Horizontal),
        ],
        (true, false) => [Some(ResizeCollisionAxis::Horizontal), None],
        (false, true) => [Some(ResizeCollisionAxis::Vertical), None],
        (false, false) => [None, None],
    }
}

fn resize_axis_push(a: [f32; 4], b: [f32; 4], axis: ResizeCollisionAxis, gap: f32) -> [f32; 2] {
    match axis {
        ResizeCollisionAxis::Horizontal => {
            let push = a[2] + gap - b[0];
            if push > 0.0 { [push, 0.0] } else { [0.0, 0.0] }
        }
        ResizeCollisionAxis::Vertical => {
            let push = a[3] + gap - b[1];
            if push > 0.0 { [0.0, push] } else { [0.0, 0.0] }
        }
    }
}

pub(super) fn rects_overlap(a: [f32; 4], b: [f32; 4]) -> bool {
    !(a[2] <= b[0] || b[2] <= a[0] || a[3] <= b[1] || b[3] <= a[1])
}
