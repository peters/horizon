//! The saved canvas view of a board, and the selection of the view that a
//! window opens on when the board comes back.
//!
//! A raw pan offset points at canvas coordinates, and the workspaces can be at
//! other coordinates on the next start: a tidy moved them, the home moved them,
//! or the workspace that the person looked at is gone. The saved view thus
//! keeps the frames of the workspaces too, and the restore is relative to the
//! workspace that was nearest the centre of the view.

use serde::{Deserialize, Serialize};

use crate::view::{CanvasViewState, clamp_canvas_zoom};

/// The largest number of workspace frames kept with one saved view.
pub const MAX_SAVED_WORKSPACE_FRAMES: usize = 256;
/// The largest number of homes whose board view is kept.
pub const MAX_SAVED_HOME_VIEWS: usize = 8;
/// Screen margin kept around a workspace that a fallback fits in the view.
const FIT_MARGIN: f32 = 64.0;

/// The frame of one workspace in canvas coordinates, with the names that find
/// the same workspace again on a later start.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct WorkspaceFrame {
    /// Stable id: the local id of a local workspace, the home id of a mirrored one.
    pub id: String,
    /// A home gives its workspaces new ids when it restarts, so the name finds
    /// a workspace whose id is gone.
    pub name: String,
    pub min: [f32; 2],
    pub max: [f32; 2],
}

/// The view of one board as the person left it.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct SavedBoardView {
    pub view: CanvasViewState,
    /// The canvas point at the centre of the canvas area.
    pub center: [f32; 2],
    /// Id of the workspace nearest `center`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focused_panel: Option<String>,
    /// Last known frames of the workspaces of the board.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub workspaces: Vec<WorkspaceFrame>,
}

impl SavedBoardView {
    /// Records `view` of a canvas area of `viewport_size` screen points.
    #[must_use]
    pub fn capture(
        view: CanvasViewState,
        viewport_size: [f32; 2],
        mut workspaces: Vec<WorkspaceFrame>,
        focused_panel: Option<String>,
    ) -> Self {
        let view = view.clamped();
        let center = view.screen_to_canvas([0.0, 0.0], [viewport_size[0] * 0.5, viewport_size[1] * 0.5]);
        workspaces.retain(|frame| frame_is_finite(frame.min, frame.max));
        if workspaces.len() > MAX_SAVED_WORKSPACE_FRAMES {
            workspaces.sort_by(|left, right| {
                distance_to_frame(center, left.min, left.max)
                    .total_cmp(&distance_to_frame(center, right.min, right.max))
            });
            workspaces.truncate(MAX_SAVED_WORKSPACE_FRAMES);
        }
        let anchor = nearest_frame(center, workspaces.iter().map(|frame| (frame.min, frame.max)))
            .map(|index| workspaces[index].id.clone());
        Self {
            view,
            center,
            anchor,
            focused_panel,
            workspaces,
        }
    }

    fn frame(&self, id: &str) -> Option<&WorkspaceFrame> {
        self.workspaces.iter().find(|frame| frame.id == id)
    }
}

/// The view of a home board, by the node id of the home.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct SavedHomeBoardView {
    pub node_id: String,
    pub view: SavedBoardView,
}

/// The saved views of the boards that the root window shows: the local board
/// and the board of each home, newest first.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct BoardViewsState {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local: Option<SavedBoardView>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub homes: Vec<SavedHomeBoardView>,
}

impl BoardViewsState {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.local.is_none() && self.homes.is_empty()
    }

    #[must_use]
    pub fn home(&self, node_id: &str) -> Option<&SavedBoardView> {
        self.homes
            .iter()
            .find(|home| home.node_id == node_id)
            .map(|home| &home.view)
    }

    /// Keeps `view` as the view of the local board. A view without workspaces
    /// does not replace one with workspaces: an empty board gives no place to
    /// come back to.
    pub fn record_local(&mut self, view: SavedBoardView) {
        if replaces(self.local.as_ref(), &view) {
            self.local = Some(view);
        }
    }

    /// Keeps `view` as the view of the board of home `node_id`, under the same
    /// rule as [`Self::record_local`], and moves that home to the front.
    pub fn record_home(&mut self, node_id: &str, view: SavedBoardView) {
        if !replaces(self.home(node_id), &view) {
            return;
        }
        self.homes.retain(|home| home.node_id != node_id);
        self.homes.insert(
            0,
            SavedHomeBoardView {
                node_id: node_id.to_string(),
                view,
            },
        );
        self.homes.truncate(MAX_SAVED_HOME_VIEWS);
    }
}

fn replaces(current: Option<&SavedBoardView>, next: &SavedBoardView) -> bool {
    !next.workspaces.is_empty() || current.is_none_or(|current| current.workspaces.is_empty())
}

/// What the window does with its view when a board comes back.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ViewRestore {
    /// The board has no workspace: the view stays as it is.
    Keep,
    /// Show this view.
    View(CanvasViewState),
}

/// The selected view, and the workspace that it shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewRestorePlan {
    pub restore: ViewRestore,
    /// Index in the live frames of the workspace that the view is relative to.
    pub workspace: Option<usize>,
}

impl ViewRestorePlan {
    const KEEP: Self = Self {
        restore: ViewRestore::Keep,
        workspace: None,
    };
}

/// Selects the view for a board whose workspaces are now at `live`.
///
/// The order is: the saved view relative to its anchor workspace; relative to
/// the workspace that is still there and whose last known frame was nearest the
/// saved centre; a fit of the live workspace nearest the saved centre; a fit of
/// the `active` workspace; a fit of all workspaces. A view that would show no
/// workspace becomes a fit of the workspace that it was relative to.
#[must_use]
pub fn plan_view_restore(
    saved: &SavedBoardView,
    live: &[WorkspaceFrame],
    viewport_size: [f32; 2],
    active: Option<usize>,
) -> ViewRestorePlan {
    if live.is_empty() || !size_is_usable(viewport_size) {
        return ViewRestorePlan::KEEP;
    }
    let zoom = clamp_canvas_zoom(saved.view.zoom);
    let center_is_known = saved.center.iter().all(|value| value.is_finite());

    if center_is_known && let Some((saved_frame, index)) = surviving_reference(saved, live) {
        let frame = &live[index];
        let center = [
            frame.min[0] + saved.center[0] - saved_frame.min[0],
            frame.min[1] + saved.center[1] - saved_frame.min[1],
        ];
        let view = view_centered_on(center, zoom, viewport_size);
        let restore = if center.iter().all(|value| value.is_finite()) && shows_a_workspace(view, viewport_size, live) {
            view
        } else {
            fit_view(frame.min, frame.max, viewport_size)
        };
        return ViewRestorePlan {
            restore: ViewRestore::View(restore),
            workspace: Some(index),
        };
    }

    let nearest = center_is_known
        .then(|| nearest_frame(saved.center, live.iter().map(|frame| (frame.min, frame.max))))
        .flatten()
        .or(active.filter(|index| {
            live.get(*index)
                .is_some_and(|frame| frame_is_finite(frame.min, frame.max))
        }));
    if let Some(index) = nearest {
        return ViewRestorePlan {
            restore: ViewRestore::View(fit_view(live[index].min, live[index].max, viewport_size)),
            workspace: Some(index),
        };
    }
    match union_of(live) {
        Some((min, max)) => ViewRestorePlan {
            restore: ViewRestore::View(fit_view(min, max, viewport_size)),
            workspace: None,
        },
        None => ViewRestorePlan::KEEP,
    }
}

/// A restore that waits for its board, and that the person cancels with a pan
/// or a zoom before the board is there.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingViewRestore {
    saved: SavedBoardView,
    shown: CanvasViewState,
}

impl PendingViewRestore {
    /// `shown` is the view of the window at the time the restore starts to wait.
    #[must_use]
    pub fn new(saved: SavedBoardView, shown: CanvasViewState) -> Self {
        Self { saved, shown }
    }

    /// The plan for the board that is now known, or `None` when `current`
    /// shows that the person moved the view while the restore waited.
    #[must_use]
    pub fn resolve(
        &self,
        current: CanvasViewState,
        live: &[WorkspaceFrame],
        viewport_size: [f32; 2],
        active: Option<usize>,
    ) -> Option<ViewRestorePlan> {
        (current == self.shown).then(|| plan_view_restore(&self.saved, live, viewport_size, active))
    }
}

/// The saved frame that the restore is relative to, with the index of the
/// same workspace in `live`.
fn surviving_reference<'a>(saved: &'a SavedBoardView, live: &[WorkspaceFrame]) -> Option<(&'a WorkspaceFrame, usize)> {
    let anchor = saved
        .anchor
        .as_deref()
        .and_then(|id| saved.frame(id))
        .and_then(|frame| Some((frame, live_match(frame, saved, live)?)));
    anchor.or_else(|| {
        saved
            .workspaces
            .iter()
            .filter_map(|frame| Some((frame, live_match(frame, saved, live)?)))
            .min_by(|(left, _), (right, _)| {
                distance_to_frame(saved.center, left.min, left.max).total_cmp(&distance_to_frame(
                    saved.center,
                    right.min,
                    right.max,
                ))
            })
    })
}

/// The live workspace that `frame` was saved from: the one with its id, or
/// the only one with its name when that id is gone and no saved workspace
/// owns the id of the named one.
fn live_match(frame: &WorkspaceFrame, saved: &SavedBoardView, live: &[WorkspaceFrame]) -> Option<usize> {
    let finite = |index: &usize| frame_is_finite(live[*index].min, live[*index].max);
    if let Some(index) = live.iter().position(|candidate| candidate.id == frame.id) {
        return Some(index).filter(finite);
    }
    if frame.name.is_empty() || saved.workspaces.iter().filter(|other| other.name == frame.name).count() != 1 {
        return None;
    }
    let mut named = live
        .iter()
        .enumerate()
        .filter(|(_, candidate)| candidate.name == frame.name && saved.frame(&candidate.id).is_none());
    let (index, _) = named.next()?;
    named.next().is_none().then_some(index).filter(finite)
}

fn view_centered_on(center: [f32; 2], zoom: f32, viewport_size: [f32; 2]) -> CanvasViewState {
    CanvasViewState::new(
        [
            viewport_size[0] * 0.5 - center[0] * zoom,
            viewport_size[1] * 0.5 - center[1] * zoom,
        ],
        zoom,
    )
}

fn fit_view(min: [f32; 2], max: [f32; 2], viewport_size: [f32; 2]) -> CanvasViewState {
    let width = max[0] - min[0];
    let height = max[1] - min[1];
    let available_w = viewport_size[0] - 2.0 * FIT_MARGIN;
    let available_h = viewport_size[1] - 2.0 * FIT_MARGIN;
    // A fallback never zooms in past the default: a small workspace stays readable in context.
    // An empty, zero, or non-finite frame or an unusable viewport keeps the default zoom.
    let zoom = if frame_is_finite(min, max)
        && width > f32::EPSILON
        && height > f32::EPSILON
        && available_w > f32::EPSILON
        && available_h > f32::EPSILON
    {
        clamp_canvas_zoom((available_w / width).min(available_h / height)).min(crate::DEFAULT_CANVAS_ZOOM)
    } else {
        crate::DEFAULT_CANVAS_ZOOM
    };
    view_centered_on(
        [f32::midpoint(min[0], max[0]), f32::midpoint(min[1], max[1])],
        zoom,
        viewport_size,
    )
}

fn shows_a_workspace(view: CanvasViewState, viewport_size: [f32; 2], live: &[WorkspaceFrame]) -> bool {
    let visible_min = view.screen_to_canvas([0.0, 0.0], [0.0, 0.0]);
    let visible_max = view.screen_to_canvas([0.0, 0.0], viewport_size);
    live.iter().any(|frame| {
        frame_is_finite(frame.min, frame.max)
            && frame.min[0] < visible_max[0]
            && frame.max[0] > visible_min[0]
            && frame.min[1] < visible_max[1]
            && frame.max[1] > visible_min[1]
    })
}

fn union_of(live: &[WorkspaceFrame]) -> Option<([f32; 2], [f32; 2])> {
    live.iter()
        .filter(|frame| frame_is_finite(frame.min, frame.max))
        .map(|frame| (frame.min, frame.max))
        .reduce(|(min, max), (next_min, next_max)| {
            (
                [min[0].min(next_min[0]), min[1].min(next_min[1])],
                [max[0].max(next_max[0]), max[1].max(next_max[1])],
            )
        })
}

fn nearest_frame(point: [f32; 2], frames: impl Iterator<Item = ([f32; 2], [f32; 2])>) -> Option<usize> {
    frames
        .enumerate()
        .filter(|(_, (min, max))| frame_is_finite(*min, *max))
        .min_by(|(_, left), (_, right)| {
            distance_to_frame(point, left.0, left.1).total_cmp(&distance_to_frame(point, right.0, right.1))
        })
        .map(|(index, _)| index)
}

/// Squared distance from `point` to the frame; zero inside it.
fn distance_to_frame(point: [f32; 2], min: [f32; 2], max: [f32; 2]) -> f32 {
    let dx = (min[0] - point[0]).max(point[0] - max[0]).max(0.0);
    let dy = (min[1] - point[1]).max(point[1] - max[1]).max(0.0);
    dx * dx + dy * dy
}

fn frame_is_finite(min: [f32; 2], max: [f32; 2]) -> bool {
    min.iter().chain(max.iter()).all(|value| value.is_finite())
}

fn size_is_usable(size: [f32; 2]) -> bool {
    size.iter().all(|value| value.is_finite() && *value > 0.0)
}

#[cfg(test)]
mod tests;
