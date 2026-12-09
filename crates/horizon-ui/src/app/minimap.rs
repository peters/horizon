use std::collections::HashMap;
use std::sync::Arc;

use egui::epaint::{ClippedPrimitive, ClippedShape, Primitive, Shape, TessellationOptions, Tessellator};
use egui::layers::ShapeIdx;
use egui::{Context, CornerRadius, Id, Painter, Pos2, Rect, Stroke, StrokeKind, Vec2};
use horizon_core::{PanelId, WindowConfig, WorkspaceId};

use crate::theme;

use super::{HorizonApp, MINIMAP_MARGIN, MINIMAP_PAD, WS_BG_PAD, WS_TITLE_HEIGHT};

mod interaction;
mod labels;

use interaction::{minimap_panels_in_paint_order, render_scoped_minimap, scope_includes_workspace};
use labels::paint_minimap_workspace_labels;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum MinimapScope {
    Attached,
    Workspace(WorkspaceId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MinimapHitTarget {
    Panel {
        panel_id: PanelId,
        workspace_id: WorkspaceId,
    },
    Workspace(WorkspaceId),
}

impl MinimapHitTarget {
    fn workspace_id(self) -> WorkspaceId {
        match self {
            Self::Panel { workspace_id, .. } | Self::Workspace(workspace_id) => workspace_id,
        }
    }
}

struct MinimapModel {
    content_min: [f32; 2],
    scale_x: f32,
    scale_y: f32,
    /// Where the content starts inside the map, so a board narrower or lower
    /// than the map is centered instead of stretched.
    content_offset: Vec2,
    outer_size: Vec2,
    view_min: Pos2,
    view_max: Pos2,
}

pub(in crate::app) fn minimap_area_id(workspace_local_id: Option<&str>) -> Id {
    match workspace_local_id {
        Some(id) => Id::unique(("detached_workspace_minimap", id)),
        None => Id::unique("minimap_overlay"),
    }
}

impl HorizonApp {
    pub(super) fn render_minimap(
        &mut self,
        ctx: &Context,
        workspace_bounds: &HashMap<WorkspaceId, ([f32; 2], [f32; 2])>,
    ) {
        render_scoped_minimap(
            self,
            ctx,
            workspace_bounds,
            self.canvas_rect(ctx),
            MinimapScope::Attached,
            minimap_area_id(None),
        );
    }

    pub(super) fn render_workspace_minimap(
        &mut self,
        ctx: &Context,
        workspace_bounds: &HashMap<WorkspaceId, ([f32; 2], [f32; 2])>,
        workspace_id: WorkspaceId,
        canvas_rect: Rect,
        overlay_id: Id,
    ) {
        render_scoped_minimap(
            self,
            ctx,
            workspace_bounds,
            canvas_rect,
            MinimapScope::Workspace(workspace_id),
            overlay_id,
        );
    }
}

/// Whether a canvas shows a map of `outer` points with its frame: the map takes
/// at most a third of the width and half of the height of the canvas. On a smaller
/// canvas the map covers the workspace line and the panels that it is a map of,
/// so it leaves, and it comes back when the canvas grows.
///
/// Two maps of width beside the map are the room of a jump for a panel of the
/// default size: on a narrower canvas such a panel has no place beside the map,
/// and the map would cover a part of a panel that the person uses. The rule is
/// one comparison of a frame, so the map does not come and go while the canvas
/// moves under it.
pub(in crate::app) fn minimap_fits(canvas: Rect, outer: Vec2) -> bool {
    canvas.width() >= 3.0 * outer.x && canvas.height() >= 2.0 * outer.y
}

/// The configured map size with its lower bound.
fn minimap_configured_size(configured: Vec2) -> Vec2 {
    configured.max(Vec2::splat(120.0))
}

/// The size with frame that decides whether the map shows: the configured size,
/// so the map does not come and go when the shape of the board changes.
pub(in crate::app) fn minimap_fit_size(configured: Vec2) -> Vec2 {
    minimap_configured_size(configured) + Vec2::splat(MINIMAP_PAD * 2.0)
}

/// The shortest side of the map, so a long row of workspaces stays visible.
const MINIMAP_MIN_SIDE: f32 = 48.0;
/// The map's share of each canvas dimension up to the default window size.
const MINIMAP_ROOM_CANVAS_SHARE: Vec2 = Vec2::new(0.2, 0.18);

/// The room for the map content: the configured size, grown with the canvas
/// on a large screen. The map then takes the shape of the board inside this
/// room with one scale for both axes, so workspaces keep their proportions.
/// The room stays inside the [`minimap_fits`] limits with its frame.
pub(in crate::app) fn minimap_room(canvas: Rect, configured: Vec2) -> Vec2 {
    let configured = minimap_configured_size(configured);
    let window = WindowConfig::default();
    // Give the map twice its usual share of space beyond the default window.
    // This enlarges the workspaces themselves even when they form a long row.
    let extra = (canvas.size() - Vec2::new(window.width, window.height)).max(Vec2::ZERO);
    let grown = (canvas.size() + extra) * MINIMAP_ROOM_CANVAS_SHARE;
    let limit = Vec2::new(canvas.width() / 3.0, canvas.height() / 2.0) - Vec2::splat(MINIMAP_PAD * 2.0);
    configured.max(grown).min(limit.max(configured))
}

fn minimap_model(
    app: &HorizonApp,
    canvas_rect: Rect,
    workspace_bounds: &HashMap<WorkspaceId, ([f32; 2], [f32; 2])>,
    scope: MinimapScope,
) -> Option<MinimapModel> {
    let (content_min, content_max) = workspace_content_bounds(app, workspace_bounds, scope)?;
    let view_min = app.screen_to_canvas(canvas_rect, canvas_rect.min);
    let view_max = app.screen_to_canvas(canvas_rect, canvas_rect.max);

    let content_w = content_max[0] - content_min[0];
    let content_h = content_max[1] - content_min[1];
    if content_w < 1.0 || content_h < 1.0 {
        return None;
    }

    let overlays = &app.template_config.overlays;
    let room = minimap_room(canvas_rect, Vec2::new(overlays.minimap_width, overlays.minimap_height));
    let scale = (room.x / content_w).min(room.y / content_h);
    let content_size = Vec2::new(content_w * scale, content_h * scale);
    let map_size = content_size.max(Vec2::splat(MINIMAP_MIN_SIDE));

    Some(MinimapModel {
        content_min,
        scale_x: scale,
        scale_y: scale,
        content_offset: (map_size - content_size) * 0.5,
        outer_size: map_size + Vec2::splat(MINIMAP_PAD * 2.0),
        view_min,
        view_max,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MinimapWorkspaceKey {
    id: WorkspaceId,
    color_idx: usize,
    name: String,
    rect_bits: [u32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MinimapPanelKey {
    id: PanelId,
    workspace_id: WorkspaceId,
    pos_bits: [u32; 2],
    size_bits: [u32; 2],
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MinimapSceneKey {
    rect_bits: [u32; 4],
    pixels_per_point_bits: u32,
    theme: theme::ResolvedTheme,
    feathering: bool,
    feathering_size_bits: u32,
    scope: MinimapScope,
    active_workspace: Option<WorkspaceId>,
    focused_panel: Option<PanelId>,
    hovered_workspace: Option<WorkspaceId>,
    content_min_bits: [u32; 2],
    scale_bits: [u32; 2],
    outer_size_bits: [u32; 2],
    workspaces: Vec<MinimapWorkspaceKey>,
    panels: Vec<MinimapPanelKey>,
}

#[derive(Clone)]
struct CachedMinimapLabel {
    clip_rect: Rect,
    pos: Pos2,
    job: Arc<egui::text::LayoutJob>,
    underline: Stroke,
    fallback_color: egui::Color32,
    override_text_color: Option<egui::Color32>,
    opacity_factor: f32,
    angle: f32,
}

#[derive(Clone, Default)]
struct CachedMinimapScene {
    key: Option<MinimapSceneKey>,
    meshes: Arc<Vec<(Rect, Shape)>>,
    labels: Arc<Vec<CachedMinimapLabel>>,
    #[cfg(test)]
    builds: u32,
}

fn rect_to_bits(rect: Rect) -> [u32; 4] {
    [
        rect.min.x.to_bits(),
        rect.min.y.to_bits(),
        rect.max.x.to_bits(),
        rect.max.y.to_bits(),
    ]
}

impl MinimapSceneKey {
    #[allow(clippy::too_many_arguments)]
    fn matches(
        &self,
        app: &HorizonApp,
        rect: Rect,
        pixels_per_point: f32,
        resolved_theme: theme::ResolvedTheme,
        tess_options: TessellationOptions,
        model: &MinimapModel,
        workspace_bounds: &HashMap<WorkspaceId, ([f32; 2], [f32; 2])>,
        scope: MinimapScope,
        hovered_workspace: Option<WorkspaceId>,
    ) -> bool {
        if self.rect_bits != rect_to_bits(rect)
            || self.pixels_per_point_bits != pixels_per_point.to_bits()
            || self.theme != resolved_theme
            || self.feathering != tess_options.feathering
            || self.feathering_size_bits != tess_options.feathering_size_in_pixels.to_bits()
            || self.scope != scope
            || self.active_workspace != app.board.active_workspace
            || self.focused_panel != app.board.focused
            || self.hovered_workspace != hovered_workspace
            || self.content_min_bits != [model.content_min[0].to_bits(), model.content_min[1].to_bits()]
            || self.scale_bits != [model.scale_x.to_bits(), model.scale_y.to_bits()]
            || self.outer_size_bits != [model.outer_size.x.to_bits(), model.outer_size.y.to_bits()]
        {
            return false;
        }

        let empty = HorizonApp::empty_workspace_size();
        let origin = rect.min;
        let mut ws_iter = app
            .board
            .workspaces
            .iter()
            .filter(|ws| scope_includes_workspace(app, scope, ws.id));
        for expected in &self.workspaces {
            let Some(ws) = ws_iter.next() else {
                return false;
            };
            let ws_rect = workspace_minimap_screen_rect(origin, model, ws.id, ws.position, workspace_bounds, empty);
            if ws.id != expected.id
                || ws.color_idx != expected.color_idx
                || ws.name != expected.name
                || rect_to_bits(ws_rect) != expected.rect_bits
            {
                return false;
            }
        }
        if ws_iter.next().is_some() {
            return false;
        }

        let mut panel_iter = minimap_panels_in_paint_order(app, scope);
        for expected in &self.panels {
            let Some(panel) = panel_iter.next() else {
                return false;
            };
            if panel.id != expected.id
                || panel.workspace_id != expected.workspace_id
                || [panel.layout.position[0].to_bits(), panel.layout.position[1].to_bits()] != expected.pos_bits
                || [panel.layout.size[0].to_bits(), panel.layout.size[1].to_bits()] != expected.size_bits
            {
                return false;
            }
        }
        panel_iter.next().is_none()
    }

    #[allow(clippy::too_many_arguments)]
    fn capture(
        app: &HorizonApp,
        rect: Rect,
        pixels_per_point: f32,
        resolved_theme: theme::ResolvedTheme,
        tess_options: TessellationOptions,
        model: &MinimapModel,
        workspace_bounds: &HashMap<WorkspaceId, ([f32; 2], [f32; 2])>,
        scope: MinimapScope,
        hovered_workspace: Option<WorkspaceId>,
    ) -> Self {
        let empty = HorizonApp::empty_workspace_size();
        let origin = rect.min;
        let workspaces = app
            .board
            .workspaces
            .iter()
            .filter(|ws| scope_includes_workspace(app, scope, ws.id))
            .map(|ws| MinimapWorkspaceKey {
                id: ws.id,
                color_idx: ws.color_idx,
                name: ws.name.clone(),
                rect_bits: rect_to_bits(workspace_minimap_screen_rect(
                    origin,
                    model,
                    ws.id,
                    ws.position,
                    workspace_bounds,
                    empty,
                )),
            })
            .collect();
        let panels = minimap_panels_in_paint_order(app, scope)
            .map(|panel| MinimapPanelKey {
                id: panel.id,
                workspace_id: panel.workspace_id,
                pos_bits: [panel.layout.position[0].to_bits(), panel.layout.position[1].to_bits()],
                size_bits: [panel.layout.size[0].to_bits(), panel.layout.size[1].to_bits()],
            })
            .collect();

        Self {
            rect_bits: rect_to_bits(rect),
            pixels_per_point_bits: pixels_per_point.to_bits(),
            theme: resolved_theme,
            feathering: tess_options.feathering,
            feathering_size_bits: tess_options.feathering_size_in_pixels.to_bits(),
            scope,
            active_workspace: app.board.active_workspace,
            focused_panel: app.board.focused,
            hovered_workspace,
            content_min_bits: [model.content_min[0].to_bits(), model.content_min[1].to_bits()],
            scale_bits: [model.scale_x.to_bits(), model.scale_y.to_bits()],
            outer_size_bits: [model.outer_size.x.to_bits(), model.outer_size.y.to_bits()],
            workspaces,
            panels,
        }
    }
}

fn minimap_cache_id(scope: MinimapScope) -> Id {
    Id::unique(("minimap_scene_cache", scope))
}

#[cfg(test)]
fn minimap_cached_scene(ctx: &Context, scope: MinimapScope) -> Option<CachedMinimapScene> {
    ctx.data(|data| data.get_temp::<CachedMinimapScene>(minimap_cache_id(scope)))
}

fn bake_minimap_static_shapes(
    entries: &[ClippedShape],
    pixels_per_point: f32,
    tess_options: TessellationOptions,
) -> (Vec<(Rect, Shape)>, Vec<CachedMinimapLabel>, Vec<ClippedShape>) {
    let mut tessellator = Tessellator::new(pixels_per_point, tess_options, [1, 1], Vec::new());
    let mut primitives = Vec::new();
    let mut meshes: Vec<(Rect, Shape)> = Vec::with_capacity(entries.len());
    let mut labels = Vec::new();
    let mut current_pass_text = Vec::new();

    for entry in entries {
        if let Shape::Text(ref text_shape) = entry.shape {
            labels.push(CachedMinimapLabel {
                clip_rect: entry.clip_rect,
                pos: text_shape.pos,
                job: Arc::clone(&text_shape.galley.job),
                underline: text_shape.underline,
                fallback_color: text_shape.fallback_color,
                override_text_color: text_shape.override_text_color,
                opacity_factor: text_shape.opacity_factor,
                angle: text_shape.angle,
            });
            current_pass_text.push(entry.clone());
        } else if entry.transform_after_tessellation == egui::emath::TSTransform::IDENTITY {
            primitives.clear();
            tessellator.tessellate_clipped_shape(entry.clone(), &mut primitives);
            for ClippedPrimitive { clip_rect, primitive } in primitives.drain(..) {
                match primitive {
                    Primitive::Mesh(mesh) => {
                        if let Some((prev_clip, Shape::Mesh(prev_mesh))) = meshes.last_mut()
                            && *prev_clip == clip_rect
                            && prev_mesh.texture_id == mesh.texture_id
                            && u32::try_from(prev_mesh.vertices.len().saturating_add(mesh.vertices.len())).is_ok()
                        {
                            Arc::make_mut(prev_mesh).append(mesh);
                        } else {
                            meshes.push((clip_rect, Shape::Mesh(Arc::new(mesh))));
                        }
                    }
                    Primitive::Callback(callback) => meshes.push((clip_rect, Shape::Callback(callback))),
                    Primitive::Clear(rect) => meshes.push((clip_rect, Shape::Clear(rect))),
                }
            }
        } else {
            meshes.push((entry.clip_rect, entry.shape.clone()));
        }
    }

    (meshes, labels, current_pass_text)
}

fn paint_cached_minimap_labels(painter: &Painter, labels: &[CachedMinimapLabel]) {
    let layer_id = painter.layer_id();
    let mut text_shapes = Vec::with_capacity(labels.len());
    for label in labels {
        let galley = painter.layout_job((*label.job).clone());
        text_shapes.push((
            label.clip_rect,
            Shape::Text(egui::epaint::TextShape {
                pos: label.pos,
                galley,
                underline: label.underline,
                fallback_color: label.fallback_color,
                override_text_color: label.override_text_color,
                opacity_factor: label.opacity_factor,
                angle: label.angle,
            }),
        ));
    }
    painter.ctx().graphics_mut(|graphics| {
        let list = graphics.entry(layer_id);
        for (clip_rect, shape) in text_shapes {
            list.add(clip_rect, shape);
        }
    });
}

fn paint_minimap_contents(
    app: &HorizonApp,
    painter: &Painter,
    rect: Rect,
    model: &MinimapModel,
    workspace_bounds: &HashMap<WorkspaceId, ([f32; 2], [f32; 2])>,
    scope: MinimapScope,
    hovered: Option<MinimapHitTarget>,
) {
    let ctx = painter.ctx();
    let pixels_per_point = ctx.pixels_per_point();
    let resolved_theme = theme::current_theme();
    let tess_options = ctx.tessellation_options(|options| *options);
    let hovered_workspace = hovered.map(MinimapHitTarget::workspace_id);
    let cache_id = minimap_cache_id(scope);

    let cached_scene = ctx.data(|data| {
        data.get_temp::<CachedMinimapScene>(cache_id).and_then(|cached| {
            cached
                .key
                .as_ref()
                .is_some_and(|key| {
                    key.matches(
                        app,
                        rect,
                        pixels_per_point,
                        resolved_theme,
                        tess_options,
                        model,
                        workspace_bounds,
                        scope,
                        hovered_workspace,
                    )
                })
                .then(|| (Arc::clone(&cached.meshes), Arc::clone(&cached.labels)))
        })
    });

    let origin = rect.min;
    if let Some((meshes, labels)) = cached_scene {
        ctx.graphics_mut(|graphics| {
            let list = graphics.entry(painter.layer_id());
            for (clip_rect, shape) in meshes.iter() {
                list.add(*clip_rect, shape.clone());
            }
        });
        paint_cached_minimap_labels(painter, &labels);
        paint_minimap_viewport(painter, origin, model);
        return;
    }

    let layer_id = painter.layer_id();
    let start_idx = ctx.graphics(|graphics| graphics.get(layer_id).map_or(0, |list| list.next_idx().0));

    painter.rect_filled(rect, CornerRadius::same(8), theme::alpha(theme::BG_ELEVATED(), 220));
    painter.rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0_f32, theme::alpha(theme::BORDER_SUBTLE(), 180)),
        StrokeKind::Outside,
    );

    paint_minimap_workspaces(app, painter, origin, model, workspace_bounds, scope, hovered_workspace);
    paint_minimap_panels(app, painter, origin, model, scope);
    paint_minimap_workspace_labels(app, painter, origin, model, workspace_bounds, scope);

    let (baked_meshes, baked_labels) = ctx.graphics_mut(|graphics| {
        let list = graphics.entry(layer_id);
        let entries: Vec<ClippedShape> = list.all_entries().skip(start_idx).cloned().collect();
        let (meshes, labels, current_pass_text) = bake_minimap_static_shapes(&entries, pixels_per_point, tess_options);
        let mut combined: Vec<(Rect, Shape)> = Vec::with_capacity(meshes.len() + current_pass_text.len());
        combined.extend(meshes.iter().cloned());
        combined.extend(
            current_pass_text
                .into_iter()
                .map(|entry| (entry.clip_rect, entry.shape)),
        );
        for index in 0..entries.len() {
            if let Some((clip_rect, shape)) = combined.get(index) {
                list.set(ShapeIdx(start_idx + index), *clip_rect, shape.clone());
            } else {
                list.reset_shape(ShapeIdx(start_idx + index));
            }
        }
        for (clip_rect, shape) in combined.into_iter().skip(entries.len()) {
            list.add(clip_rect, shape);
        }
        (Arc::new(meshes), Arc::new(labels))
    });

    let key = MinimapSceneKey::capture(
        app,
        rect,
        pixels_per_point,
        resolved_theme,
        tess_options,
        model,
        workspace_bounds,
        scope,
        hovered_workspace,
    );
    ctx.data_mut(|data| {
        let mut entry = data.get_temp::<CachedMinimapScene>(cache_id).unwrap_or_default();
        entry.key = Some(key);
        entry.meshes = baked_meshes;
        entry.labels = baked_labels;
        #[cfg(test)]
        {
            entry.builds = entry.builds.saturating_add(1);
        }
        data.insert_temp(cache_id, entry);
    });

    paint_minimap_viewport(painter, origin, model);
}

fn paint_minimap_workspaces(
    app: &HorizonApp,
    painter: &Painter,
    origin: Pos2,
    model: &MinimapModel,
    workspace_bounds: &HashMap<WorkspaceId, ([f32; 2], [f32; 2])>,
    scope: MinimapScope,
    hovered_workspace: Option<WorkspaceId>,
) {
    for workspace in &app.board.workspaces {
        if !scope_includes_workspace(app, scope, workspace.id) {
            continue;
        }
        let workspace_color = theme::workspace_accent(workspace.color_idx);
        let is_active =
            app.board.active_workspace == Some(workspace.id) || scope == MinimapScope::Workspace(workspace.id);
        let is_hovered = hovered_workspace == Some(workspace.id);
        let workspace_rect = workspace_minimap_screen_rect(
            origin,
            model,
            workspace.id,
            workspace.position,
            workspace_bounds,
            HorizonApp::empty_workspace_size(),
        );

        let (fill_alpha, stroke_alpha) = workspace_style_alpha(is_active, is_hovered);
        painter.rect_filled(
            workspace_rect,
            CornerRadius::same(2),
            theme::alpha(workspace_color, fill_alpha),
        );
        painter.rect_stroke(
            workspace_rect,
            CornerRadius::same(2),
            Stroke::new(0.8_f32, theme::alpha(workspace_color, stroke_alpha)),
            StrokeKind::Outside,
        );

        if is_active && scope == MinimapScope::Attached {
            painter.rect_stroke(
                workspace_rect.expand(3.0),
                CornerRadius::same(4),
                Stroke::new(2.0_f32, theme::alpha(theme::ACCENT(), 160)),
                StrokeKind::Outside,
            );
        }
    }
}

fn workspace_style_alpha(is_active: bool, is_hovered: bool) -> (u8, u8) {
    match (is_active, is_hovered) {
        (true, true) => (78, 240),
        (true, false) => (60, 210),
        (false, true) => (34, 180),
        (false, false) => (22, 80),
    }
}

fn paint_minimap_panels(app: &HorizonApp, painter: &Painter, origin: Pos2, model: &MinimapModel, scope: MinimapScope) {
    for panel in minimap_panels_in_paint_order(app, scope) {
        let panel_rect = panel_minimap_screen_rect(origin, model, panel.layout.position, panel.layout.size);
        let workspace_color = app
            .board
            .workspace(panel.workspace_id)
            .map_or(theme::ACCENT(), |workspace| {
                theme::workspace_accent(workspace.color_idx)
            });
        let is_focused = app.board.focused == Some(panel.id);

        painter.rect_filled(
            panel_rect,
            CornerRadius::same(1),
            theme::alpha(workspace_color, if is_focused { 120 } else { 70 }),
        );
        if is_focused {
            painter.rect_stroke(
                panel_rect,
                CornerRadius::same(1),
                Stroke::new(1.0_f32, theme::alpha(theme::FG(), 220)),
                StrokeKind::Outside,
            );
        }
    }
}

fn workspace_content_bounds(
    app: &HorizonApp,
    workspace_bounds: &HashMap<WorkspaceId, ([f32; 2], [f32; 2])>,
    scope: MinimapScope,
) -> Option<([f32; 2], [f32; 2])> {
    let mut content_min = [f32::MAX, f32::MAX];
    let mut content_max = [f32::MIN, f32::MIN];
    let mut has_content = false;

    for workspace in &app.board.workspaces {
        if !scope_includes_workspace(app, scope, workspace.id) {
            continue;
        }
        let empty = HorizonApp::empty_workspace_size();
        let (workspace_min, workspace_max) =
            workspace_minimap_bounds(workspace.id, workspace_bounds).unwrap_or_else(|| {
                let pos = workspace.position;
                (pos, [pos[0] + empty.x, pos[1] + empty.y])
            });
        content_min[0] = content_min[0].min(workspace_min[0]);
        content_min[1] = content_min[1].min(workspace_min[1]);
        content_max[0] = content_max[0].max(workspace_max[0]);
        content_max[1] = content_max[1].max(workspace_max[1]);
        has_content = true;
    }

    has_content.then_some((content_min, content_max))
}

fn workspace_minimap_bounds(
    workspace_id: WorkspaceId,
    workspace_bounds: &HashMap<WorkspaceId, ([f32; 2], [f32; 2])>,
) -> Option<([f32; 2], [f32; 2])> {
    workspace_bounds
        .get(&workspace_id)
        .copied()
        .map(|(workspace_min, workspace_max)| {
            (
                [
                    workspace_min[0] - WS_BG_PAD,
                    workspace_min[1] - WS_BG_PAD - WS_TITLE_HEIGHT,
                ],
                [workspace_max[0] + WS_BG_PAD, workspace_max[1] + WS_BG_PAD],
            )
        })
}

fn minimap_point(model: &MinimapModel, canvas_x: f32, canvas_y: f32) -> Pos2 {
    Pos2::new(
        MINIMAP_PAD + model.content_offset.x + (canvas_x - model.content_min[0]) * model.scale_x,
        MINIMAP_PAD + model.content_offset.y + (canvas_y - model.content_min[1]) * model.scale_y,
    )
}

fn workspace_minimap_screen_rect(
    origin: Pos2,
    model: &MinimapModel,
    workspace_id: WorkspaceId,
    workspace_position: [f32; 2],
    workspace_bounds: &HashMap<WorkspaceId, ([f32; 2], [f32; 2])>,
    empty: Vec2,
) -> Rect {
    let (workspace_min, workspace_max) =
        workspace_minimap_bounds(workspace_id, workspace_bounds).unwrap_or_else(|| {
            (
                workspace_position,
                [workspace_position[0] + empty.x, workspace_position[1] + empty.y],
            )
        });
    Rect::from_min_max(
        origin + minimap_point(model, workspace_min[0], workspace_min[1]).to_vec2(),
        origin + minimap_point(model, workspace_max[0], workspace_max[1]).to_vec2(),
    )
}

fn panel_minimap_screen_rect(origin: Pos2, model: &MinimapModel, position: [f32; 2], size: [f32; 2]) -> Rect {
    Rect::from_min_max(
        origin + minimap_point(model, position[0], position[1]).to_vec2(),
        origin + minimap_point(model, position[0] + size[0], position[1] + size[1]).to_vec2(),
    )
}

fn paint_minimap_viewport(painter: &Painter, origin: Pos2, model: &MinimapModel) {
    let map_rect = Rect::from_min_max(
        origin + Vec2::splat(MINIMAP_PAD),
        origin + (model.outer_size - Vec2::splat(MINIMAP_PAD)),
    );
    let viewport_rect = Rect::from_min_max(
        origin + minimap_point(model, model.view_min.x, model.view_min.y).to_vec2(),
        origin + minimap_point(model, model.view_max.x, model.view_max.y).to_vec2(),
    )
    .intersect(map_rect);
    if !viewport_rect.is_positive() {
        return;
    }
    painter.rect_filled(viewport_rect, CornerRadius::same(1), theme::alpha(theme::FG(), 14));
    painter.rect_stroke(
        viewport_rect,
        CornerRadius::same(1),
        Stroke::new(1.0_f32, theme::alpha(theme::FG(), 90)),
        StrokeKind::Inside,
    );
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use egui::{Pos2, Rect, Vec2};
    use horizon_core::WorkspaceId;

    use super::{
        MINIMAP_PAD, MinimapModel, minimap_fits, minimap_room, panel_minimap_screen_rect,
        workspace_minimap_screen_rect, workspace_style_alpha,
    };
    use crate::app::WS_EMPTY_SIZE;

    fn test_model() -> MinimapModel {
        MinimapModel {
            content_min: [100.0, 200.0],
            scale_x: 0.5,
            scale_y: 0.25,
            content_offset: Vec2::ZERO,
            outer_size: Vec2::ZERO,
            view_min: Pos2::ZERO,
            view_max: Pos2::ZERO,
        }
    }

    #[test]
    fn active_workspace_brightens_while_hovered() {
        let active = workspace_style_alpha(true, false);
        let active_hovered = workspace_style_alpha(true, true);

        assert!(active_hovered.0 > active.0);
        assert!(active_hovered.1 > active.1);
    }

    #[test]
    fn panel_minimap_screen_rect_applies_model_scale_and_pad() {
        let rect = panel_minimap_screen_rect(Pos2::new(10.0, 20.0), &test_model(), [140.0, 240.0], [20.0, 40.0]);

        assert_eq!(rect, Rect::from_min_max(Pos2::new(36.0, 36.0), Pos2::new(46.0, 46.0)));
    }

    #[test]
    fn minimap_room_grows_with_a_large_canvas_and_stays_inside_the_fit_limits() {
        let configured = Vec2::new(320.0, 180.0);
        let small = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0));
        assert_eq!(minimap_room(small, configured), configured);

        let wide = Rect::from_min_size(Pos2::ZERO, Vec2::new(5120.0, 1440.0));
        let room = minimap_room(wide, configured);
        assert!(
            room.x > configured.x && room.y > configured.y,
            "a large screen gets a larger map"
        );
        assert!(minimap_fits(wide, room + Vec2::splat(MINIMAP_PAD * 2.0)));
    }

    #[test]
    fn a_long_row_on_a_5k_screen_has_readable_panel_geometry_and_workspace_names() {
        use crate::app::test_support::{TestWindow, editor_workspace_state};

        let mut ends = [
            editor_workspace_state("Alder", [0.0, 0.0]),
            editor_workspace_state("Rowan", [27_200.0, 0.0]),
        ];
        for end in &mut ends {
            end.panels[0].size = Some([1200.0, 620.0]);
        }
        let mut window = TestWindow::new([1280.0, 800.0], ends.into());
        window.size = [1024.0, 640.0];
        let _ = window.frame(Vec::new());
        window.size = [5120.0, 1440.0];
        let _ = window.frame(Vec::new());

        let canvas = window.app.canvas_rect(&window.ctx);
        let bounds = window.app.board.workspace_bounds_map();
        let scope = super::MinimapScope::Attached;
        let model = super::minimap_model(&window.app, canvas, &bounds, scope).expect("visible minimap");
        let panel = panel_minimap_screen_rect(Pos2::ZERO, &model, [20.0, 60.0], [1200.0, 620.0]);
        assert!(panel.height() >= 32.0, "the panel was only {panel:?}");
        assert!(minimap_fits(canvas, model.outer_size));
        let map = window.app.minimap_overlay_rect(&window.ctx).expect("map hit area");
        assert!((map.size() - model.outer_size).length() < 1.0, "hit area {map:?}");

        let scene = super::minimap_cached_scene(&window.ctx, scope).expect("painted minimap");
        assert!(
            scene
                .meshes
                .iter()
                .any(|(_, shape)| matches!(shape, egui::Shape::Mesh(mesh)
                if mesh.vertices.iter().any(|vertex| vertex.color.a() >= 220))),
            "the restored map must keep its full contrast"
        );
        for name in ["Alder", "Rowan"] {
            let label = scene
                .labels
                .iter()
                .find(|label| label.job.text == name)
                .expect("workspace name");
            let size = label.job.sections[0].format.font_id.size;
            assert!(size >= 11.0, "{name} was painted at {size} points");
        }
    }

    #[test]
    fn minimap_point_keeps_one_scale_and_centers_a_narrow_board() {
        let model = MinimapModel {
            content_min: [0.0, 0.0],
            scale_x: 0.1,
            scale_y: 0.1,
            content_offset: Vec2::new(30.0, 0.0),
            outer_size: Vec2::ZERO,
            view_min: Pos2::ZERO,
            view_max: Pos2::ZERO,
        };
        let square = panel_minimap_screen_rect(Pos2::ZERO, &model, [0.0, 0.0], [400.0, 400.0]);
        assert_eq!(square.width(), square.height(), "a square panel stays square");
        assert_eq!(square.min, Pos2::new(MINIMAP_PAD + 30.0, MINIMAP_PAD));
    }

    #[test]
    fn workspace_minimap_screen_rect_falls_back_to_the_empty_size_it_is_given() {
        let rect = workspace_minimap_screen_rect(
            Pos2::new(10.0, 20.0),
            &test_model(),
            WorkspaceId(7),
            [100.0, 200.0],
            &HashMap::new(),
            Vec2::new(WS_EMPTY_SIZE[0], WS_EMPTY_SIZE[1]),
        );

        assert_eq!(
            rect,
            Rect::from_min_max(
                Pos2::new(16.0, 26.0),
                Pos2::new(16.0 + WS_EMPTY_SIZE[0] * 0.5, 26.0 + WS_EMPTY_SIZE[1] * 0.25)
            )
        );
    }

    fn draws_the_minimap(output: &egui::FullOutput) -> bool {
        let update = output
            .platform_output
            .accesskit_update
            .as_ref()
            .expect("the window tells its controls");
        update
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Workspace minimap"))
    }

    #[test]
    fn cached_geometry_keeps_a_clipped_clear_between_meshes() {
        use egui::epaint::{ClippedShape, Shape, TessellationOptions};

        let clip = Rect::from_min_size(Pos2::ZERO, Vec2::splat(20.0));
        let clear = clip.translate(Vec2::splat(4.0));
        let fill = ClippedShape::new(clip, Shape::rect_filled(clip, 0, egui::Color32::WHITE));
        let entries = [fill.clone(), ClippedShape::new(clip, Shape::Clear(clear)), fill];
        let (shapes, _, _) = super::bake_minimap_static_shapes(&entries, 1.0, TessellationOptions::default());

        assert!(matches!(
            shapes.as_slice(),
            [(_, Shape::Mesh(_)), (clip_rect, Shape::Clear(rect)), (_, Shape::Mesh(_))]
                if *clip_rect == clip && *rect == clear
        ));
    }

    fn window_with_default_panel(size: [f32; 2]) -> (crate::app::test_support::TestWindow, horizon_core::PanelId) {
        let mut window = crate::app::test_support::TestWindow::new(size, Vec::new());
        let workspace = window.app.board.create_workspace("Lane");
        let panel = window
            .app
            .board
            .create_panel(
                horizon_core::PanelOptions {
                    name: Some("Atlas checkout redesign lane".to_owned()),
                    kind: horizon_core::PanelKind::Device,
                    command: Some("127.0.0.1:5900".to_owned()),
                    ..horizon_core::PanelOptions::default()
                },
                workspace,
            )
            .expect("the panel of the test");
        window.app.board.focused = None;
        (window, panel)
    }

    fn panel_rect(window: &crate::app::test_support::TestWindow, panel: horizon_core::PanelId) -> Rect {
        let layout = &window.app.board.panel(panel).expect("the panel").layout;
        let canvas = window.app.canvas_rect(&window.ctx);
        let min = window.app.canvas_to_screen(canvas, Pos2::from(layout.position));
        Rect::from_min_size(min, window.app.canvas_size_to_screen(Vec2::from(layout.size)))
    }

    #[test]
    fn the_minimap_leaves_a_small_canvas_and_comes_back_on_a_large_one() {
        let mut window = crate::app::test_support::TestWindow::new(
            [800.0, 600.0],
            vec![crate::app::test_support::editor_workspace_state("beta", [520.0, 80.0])],
        );
        for (size, shows) in [
            ([800.0, 600.0], false),
            ([1280.0, 800.0], true),
            ([800.0, 600.0], false),
            ([1024.0, 640.0], false),
            ([1206.0, 640.0], true),
            ([1080.0, 1920.0], false),
            ([1440.0, 2560.0], true),
            ([3840.0, 2160.0], true),
        ] {
            window.size = size;
            let _ = window.frame(Vec::new());
            let output = window.frame(Vec::new());
            assert_eq!(
                draws_the_minimap(&output),
                shows,
                "the minimap of a window of {size:?} on the canvas {:?}",
                window.app.canvas_rect(&window.ctx)
            );
            assert_eq!(
                window.app.minimap_overlay_rect(&window.ctx).is_some(),
                shows,
                "the room that the canvas keeps free for the minimap at {size:?}"
            );
        }
    }

    #[test]
    fn the_minimap_leaves_a_canvas_with_no_room_for_a_panel_beside_it() {
        for size in [[1024.0, 640.0], [1100.0, 700.0]] {
            let (mut window, panel) = window_with_default_panel(size);
            let canvas = window.app.canvas_rect(&window.ctx);
            let layout = window.app.board.panel(panel).expect("the panel").layout;
            window.app.canvas_view.set_zoom(1.0);
            window.app.canvas_view.set_pan_offset([
                canvas.width() - 24.0 - layout.position[0] - layout.size[0],
                canvas.height() - 24.0 - layout.position[1] - layout.size[1],
            ]);
            let _ = window.frame(Vec::new());
            let output = window.frame(Vec::new());
            let (canvas, shown) = (window.app.canvas_rect(&window.ctx), panel_rect(&window, panel));
            assert!(
                canvas.contains_rect(shown),
                "the panel {shown:?} stands whole in the canvas {canvas:?} at {size:?}"
            );
            let map = window.app.minimap_overlay_rect(&window.ctx);
            assert!(
                !draws_the_minimap(&output) && map.is_none(),
                "the minimap {map:?} covers the panel {shown:?} on the canvas {canvas:?} at {size:?}"
            );
        }
        for size in [[1206.0, 640.0], [1280.0, 800.0]] {
            let (mut window, panel) = window_with_default_panel(size);
            let ctx = window.ctx.clone();
            window.app.reveal_selected_panel(&ctx, panel);
            let _ = window.frame(Vec::new());
            let output = window.frame(Vec::new());
            let (canvas, shown) = (window.app.canvas_rect(&window.ctx), panel_rect(&window, panel));
            let map = window
                .app
                .minimap_overlay_rect(&window.ctx)
                .unwrap_or_else(|| panic!("the canvas {canvas:?} of {size:?} shows the minimap"));
            assert!(
                draws_the_minimap(&output) && canvas.contains_rect(shown) && !map.intersects(shown),
                "a jump shows the panel {shown:?} whole and clear of the minimap {map:?} at {size:?}"
            );
        }
    }

    #[test]
    fn minimap_reuses_baked_static_scene_across_steady_and_panning_frames() {
        let (mut window, _panel) = window_with_default_panel([1400.0, 900.0]);
        let ws2 = window.app.board.create_workspace("Second lane");
        window.app.board.workspaces[1].position = [1200.0, 200.0];
        let _ = window.frame(Vec::new());
        let _ = window.frame(Vec::new());
        let initial = super::minimap_cached_scene(&window.ctx, super::MinimapScope::Attached).expect("cached minimap");
        assert!(initial.builds >= 1);
        assert!(
            initial
                .meshes
                .iter()
                .all(|(_, shape)| !matches!(shape, egui::epaint::Shape::Text(_))),
            "cached meshes must not retain Galley glyph UVs across font-atlas resets"
        );
        assert_ne!(initial.labels.len(), 0, "workspace label LayoutJobs are cached");

        // Steady frames and pure viewport panning must reuse the baked static scene while still painting labels.
        let _ = window.frame(Vec::new());
        window.app.canvas_view.set_pan_offset([-180.0, -90.0]);
        let panned_output = window.frame(Vec::new());
        let after_pan =
            super::minimap_cached_scene(&window.ctx, super::MinimapScope::Attached).expect("cached minimap");
        assert_eq!(
            after_pan.builds, initial.builds,
            "steady and panning frames must not rebuild static minimap geometry"
        );
        assert!(
            panned_output.shapes.iter().any(|clipped| match &clipped.shape {
                egui::epaint::Shape::Text(text) => text.galley.job.text == "Second lane",
                _ => false,
            }),
            "cached minimap passes must lay out fresh label galleys each frame"
        );

        // Renaming a workspace invalidates the cache key and rebuilds once.
        assert!(window.app.board.rename_workspace(ws2, "Renamed lane"));
        let renamed_output = window.frame(Vec::new());
        let after_rename =
            super::minimap_cached_scene(&window.ctx, super::MinimapScope::Attached).expect("cached minimap");
        assert_eq!(after_rename.builds, initial.builds + 1);
        assert!(renamed_output.shapes.iter().any(|clipped| match &clipped.shape {
            egui::epaint::Shape::Text(text) => text.galley.job.text == "Renamed lane",
            _ => false,
        }));
    }
}
