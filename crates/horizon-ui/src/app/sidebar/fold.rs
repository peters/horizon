//! Collapsible fold state for workspace panel rows and the chevron control
//! that expands or folds them.
//!
//! When the accordion setting is disabled, workspaces with panels start
//! expanded unless folded via their chevron. When the accordion setting is
//! enabled, switching the active workspace expands that workspace and folds all
//! others, while clicking a chevron still collapses or expands a workspace
//! manually until the active workspace changes again.

use std::collections::BTreeSet;

use egui::{Id, Pos2, Rect, Sense, Stroke, StrokeKind, WidgetInfo, pos2};

use crate::theme;

pub(super) const SIDE: f32 = 18.0;
pub(super) const INSET: f32 = 6.0;
const STROKE: f32 = 1.5;
const HALF: f32 = 2.5;
pub(in crate::app) const SHOW: &str = "Show panels";
pub(in crate::app) const HIDE: &str = "Hide panels";

/// Per-run fold state for workspace panel rows in flat and accordion modes.
#[derive(Default)]
pub(in crate::app) struct Folds {
    /// Workspaces manually collapsed via their chevron while `accordion` is `false`.
    folded: BTreeSet<String>,
    /// Last active workspace observed while `accordion` is `true`.
    accordion_active: TrackedActive,
    /// Manual chevron override within the current `accordion_active` epoch.
    accordion_override: AccordionOverride,
    /// Whether the pinned `MACHINES` footer section is folded to its header row.
    machines_folded: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum TrackedActive {
    #[default]
    Unsynced,
    Synced(Option<String>),
}

impl TrackedActive {
    fn matches(&self, active_local_id: Option<&str>) -> bool {
        matches!(self, Self::Synced(current) if current.as_deref() == active_local_id)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum AccordionOverride {
    /// Expand the active workspace and fold all others.
    #[default]
    FollowActive,
    /// User manually collapsed the open workspace via its chevron; all workspaces
    /// stay folded until a chevron is clicked or the active workspace changes.
    Collapsed,
    /// User manually expanded a workspace via its chevron; that workspace stays
    /// open exclusively until folded or the active workspace changes.
    Open(String),
}

impl Folds {
    pub(in crate::app) fn is_open(&self, local_id: &str, active_local_id: Option<&str>, accordion: bool) -> bool {
        if !accordion {
            return !self.folded.contains(local_id);
        }
        if !self.accordion_active.matches(active_local_id) {
            return active_local_id == Some(local_id);
        }
        match &self.accordion_override {
            AccordionOverride::FollowActive => active_local_id == Some(local_id),
            AccordionOverride::Collapsed => false,
            AccordionOverride::Open(open_id) => open_id == local_id,
        }
    }

    /// Synchronizes accordion state with the current active workspace, automatically
    /// expanding the new active workspace whenever `active_local_id` changes.
    pub(in crate::app) fn sync(&mut self, active_local_id: Option<&str>, accordion: bool) -> bool {
        if !accordion {
            let changed = !matches!(self.accordion_active, TrackedActive::Unsynced);
            self.accordion_active = TrackedActive::Unsynced;
            self.accordion_override = AccordionOverride::FollowActive;
            return changed;
        }
        if !self.accordion_active.matches(active_local_id) {
            self.accordion_active = TrackedActive::Synced(active_local_id.map(str::to_owned));
            self.accordion_override = AccordionOverride::FollowActive;
            return true;
        }
        false
    }

    /// Expands the active workspace in accordion mode (for example when clicking a
    /// workspace row in the sidebar), leaving flat-mode manual folds untouched.
    pub(in crate::app) fn expand_active(&mut self, active_local_id: Option<&str>, accordion: bool) {
        if !accordion {
            return;
        }
        self.accordion_active = TrackedActive::Synced(active_local_id.map(str::to_owned));
        self.accordion_override = AccordionOverride::FollowActive;
    }

    pub(in crate::app) fn toggle(&mut self, local_id: &str, active_local_id: Option<&str>, accordion: bool) {
        self.sync(active_local_id, accordion);
        if !accordion {
            if !self.folded.remove(local_id) {
                self.folded.insert(local_id.to_owned());
            }
            return;
        }
        if self.is_open(local_id, active_local_id, true) {
            self.accordion_override = AccordionOverride::Collapsed;
        } else if active_local_id == Some(local_id) {
            self.accordion_override = AccordionOverride::FollowActive;
        } else {
            self.accordion_override = AccordionOverride::Open(local_id.to_owned());
        }
    }

    /// Drops fold entries for workspaces that no longer exist on the board.
    pub(in crate::app) fn retain_existing(&mut self, mut exists: impl FnMut(&str) -> bool) {
        self.folded.retain(|local_id| exists(local_id));
        if let TrackedActive::Synced(Some(active)) = &self.accordion_active
            && !exists(active)
        {
            self.accordion_active = TrackedActive::Unsynced;
            self.accordion_override = AccordionOverride::FollowActive;
        }
        if let AccordionOverride::Open(open_id) = &self.accordion_override
            && !exists(open_id)
        {
            self.accordion_override = AccordionOverride::FollowActive;
        }
    }

    pub(in crate::app) const fn is_machines_open(&self) -> bool {
        !self.machines_folded
    }

    pub(in crate::app) const fn toggle_machines(&mut self) {
        self.machines_folded = !self.machines_folded;
    }
}

/// Whether a folded workspace row should still paint its `>` chevron: either
/// while hovered/focused, or when it is the active workspace (so a manually
/// collapsed active workspace always shows how to re-open its panel rows).
pub(super) const fn reveal_folded(is_active: bool, highlighted: bool) -> bool {
    is_active || highlighted
}

/// Visual state of a workspace row's fold chevron.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mark {
    Hidden,
    Folded,
    Open,
}

impl Mark {
    pub(super) const fn of(open: bool, reveal_when_folded: bool, foldable: bool) -> Self {
        if !foldable {
            Self::Hidden
        } else if open {
            Self::Open
        } else if reveal_when_folded {
            Self::Folded
        } else {
            Self::Hidden
        }
    }

    pub(super) const fn shows(self) -> bool {
        !matches!(self, Self::Hidden)
    }

    const fn words(self) -> &'static str {
        match self {
            Self::Open => HIDE,
            Self::Hidden | Self::Folded => SHOW,
        }
    }
}

/// Stable widget id for a workspace row's fold control so keyboard focus can
/// be inspected before painting the row and targeted by tests.
pub(super) fn id(key: &str) -> Id {
    Id::unique(("sidebar_workspace_fold", key))
}

/// Fold chevron hitbox at the right edge of a workspace row.
pub(super) fn rect(row: Rect) -> Rect {
    Rect::from_min_size(
        pos2(row.max.x - INSET - SIDE, row.center().y - SIDE / 2.0),
        egui::Vec2::splat(SIDE),
    )
}

/// Registers the fold control for keyboard/screen-reader reachability, paints
/// its chevron while visible or keyboard-focused, and returns whether it was
/// activated this frame.
pub(super) fn render(ui: &egui::Ui, rect: Rect, key: &str, mark: Mark) -> bool {
    let response = ui.interact(rect, id(key), Sense::click());
    let focused = response.has_focus();
    let effective_mark = if focused && mark == Mark::Hidden {
        Mark::Folded
    } else {
        mark
    };
    let color = if response.hovered() || focused {
        theme::FG()
    } else {
        theme::FG_DIM()
    };
    if focused {
        ui.painter()
            .rect_stroke(rect, 5, Stroke::new(1.0_f32, theme::ACCENT()), StrokeKind::Inside);
    }
    paint(ui, rect.center(), effective_mark, color);
    let words = effective_mark.words();
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, words));
    if effective_mark.shows() && response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let response = if effective_mark.shows() {
        response.on_hover_text(words)
    } else {
        response
    };
    // When a chevron appears or is clicked in a single frame, a fast press and
    // release can arrive before egui's multi-frame click state settles. Check
    // pointer containment so an occluded chevron never fires.
    response.clicked() || (effective_mark.shows() && ui.rect_contains_pointer(rect) && press_and_release_here(ui, rect))
}

fn press_and_release_here(ui: &egui::Ui, rect: Rect) -> bool {
    ui.input(|input| {
        let mut pressed = false;
        let mut released = false;
        for event in &input.events {
            if let egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: down,
                ..
            } = event
                && rect.contains(*pos)
            {
                if *down {
                    pressed = true;
                } else {
                    released = true;
                }
            }
        }
        pressed && released
    })
}

pub(super) fn paint(ui: &egui::Ui, center: Pos2, mark: Mark, color: egui::Color32) {
    let stroke = Stroke::new(STROKE, color);
    let painter = ui.painter();
    match mark {
        Mark::Hidden => {}
        Mark::Folded => {
            painter.line_segment(
                [pos2(center.x - HALF, center.y - HALF), pos2(center.x + HALF, center.y)],
                stroke,
            );
            painter.line_segment(
                [pos2(center.x + HALF, center.y), pos2(center.x - HALF, center.y + HALF)],
                stroke,
            );
        }
        Mark::Open => {
            painter.line_segment(
                [pos2(center.x - HALF, center.y - HALF), pos2(center.x, center.y + HALF)],
                stroke,
            );
            painter.line_segment(
                [pos2(center.x, center.y + HALF), pos2(center.x + HALF, center.y - HALF)],
                stroke,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Folds, HIDE, Mark, SHOW, reveal_folded};

    #[test]
    fn non_accordion_workspaces_start_expanded_and_remember_manual_folds() {
        let mut folds = Folds::default();
        assert!(folds.is_open("a", Some("a"), false));
        assert!(folds.is_open("b", Some("a"), false));

        folds.toggle("a", Some("a"), false);
        assert!(!folds.is_open("a", Some("a"), false));
        assert!(folds.is_open("b", Some("a"), false));

        folds.toggle("a", Some("a"), false);
        assert!(folds.is_open("a", Some("a"), false));
    }

    #[test]
    fn accordion_follows_active_workspace_and_allows_manual_chevron_override() {
        let mut folds = Folds::default();
        assert!(folds.is_open("a", Some("a"), true));
        assert!(!folds.is_open("b", Some("a"), true));

        // Manually collapse the active workspace; it stays collapsed while active
        // remains "a".
        folds.toggle("a", Some("a"), true);
        assert!(!folds.is_open("a", Some("a"), true));
        assert!(!folds.sync(Some("a"), true));
        assert!(!folds.is_open("a", Some("a"), true));

        // Manually re-open the active workspace via its chevron.
        folds.toggle("a", Some("a"), true);
        assert!(folds.is_open("a", Some("a"), true));

        // Manually expand inactive workspace "b" via its chevron; "a" folds while
        // active workspace remains "a".
        folds.toggle("b", Some("a"), true);
        assert!(!folds.is_open("a", Some("a"), true));
        assert!(folds.is_open("b", Some("a"), true));

        // Clicking workspace row "a" expands active workspace "a" again.
        folds.expand_active(Some("a"), true);
        assert!(folds.is_open("a", Some("a"), true));
        assert!(!folds.is_open("b", Some("a"), true));

        // Collapse "a" manually, then switch active workspace to "b": "b" expands
        // automatically, and switching back to "a" expands "a" automatically.
        folds.toggle("a", Some("a"), true);
        assert!(!folds.is_open("a", Some("a"), true));
        assert!(folds.sync(Some("b"), true));
        assert!(folds.is_open("b", Some("b"), true));
        assert!(!folds.is_open("a", Some("b"), true));
        assert!(folds.sync(Some("a"), true));
        assert!(folds.is_open("a", Some("a"), true));
        assert!(!folds.is_open("b", Some("a"), true));
    }

    #[test]
    fn retain_existing_cleans_up_removed_workspaces_in_both_modes() {
        let mut folds = Folds::default();
        folds.toggle("a", Some("a"), false);
        folds.toggle("b", Some("a"), false);
        folds.retain_existing(|id| id == "b");
        assert!(folds.is_open("a", Some("b"), false));
        assert!(!folds.is_open("b", Some("b"), false));

        folds.toggle("c", Some("b"), true);
        assert!(folds.is_open("c", Some("b"), true));
        folds.retain_existing(|id| id == "b");
        assert!(folds.is_open("b", Some("b"), true));
    }

    #[test]
    fn fold_mark_visibility_follows_open_active_hover_and_foldable_state() {
        assert_eq!(Mark::of(false, reveal_folded(false, false), true), Mark::Hidden);
        assert_eq!(Mark::of(false, reveal_folded(false, true), true), Mark::Folded);
        assert_eq!(Mark::of(false, reveal_folded(true, false), true), Mark::Folded);
        assert_eq!(Mark::of(true, reveal_folded(false, false), true), Mark::Open);
        assert_eq!(Mark::of(true, reveal_folded(true, true), true), Mark::Open);
        assert_eq!(Mark::of(false, reveal_folded(true, true), false), Mark::Hidden);
        assert!(Mark::Folded.shows() && Mark::Open.shows());
        assert!(!Mark::Hidden.shows());
        assert_eq!(Mark::Folded.words(), SHOW);
        assert_eq!(Mark::Open.words(), HIDE);
    }
}
