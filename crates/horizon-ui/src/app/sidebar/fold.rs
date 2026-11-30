//! Collapsible fold state for workspace panel rows and the chevron control
//! that expands or folds them.
//!
//! Workspaces start folded so a board with many workspaces stays calm at one
//! row per workspace. Fold state lives per workspace `local_id` for the current
//! run. When the accordion setting is enabled, expanding one workspace folds
//! every other workspace.

use std::collections::BTreeSet;

use egui::{Pos2, Rect, Sense, Stroke, WidgetInfo, pos2};

use crate::theme;

pub(super) const SIDE: f32 = 18.0;
pub(super) const INSET: f32 = 6.0;
const STROKE: f32 = 1.5;
const HALF: f32 = 2.5;
pub(in crate::app) const SHOW: &str = "Show panels";
pub(in crate::app) const HIDE: &str = "Hide panels";

/// Per-run expanded workspace `local_id`s.
#[derive(Default)]
pub(in crate::app) struct Folds {
    open: BTreeSet<String>,
}

impl Folds {
    pub(in crate::app) fn is_open(&self, local_id: &str) -> bool {
        self.open.contains(local_id)
    }

    pub(in crate::app) fn toggle(&mut self, local_id: &str, accordion: bool) {
        if self.open.remove(local_id) {
            return;
        }
        if accordion {
            self.open.clear();
        }
        self.open.insert(local_id.to_owned());
    }

    /// Drops fold entries for workspaces that no longer exist on the board.
    pub(in crate::app) fn retain_existing(&mut self, mut exists: impl FnMut(&str) -> bool) {
        self.open.retain(|local_id| exists(local_id));
    }
}

/// Visual state of a workspace row's fold chevron.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mark {
    Hidden,
    Folded,
    Open,
}

impl Mark {
    pub(super) const fn of(open: bool, hovered: bool, foldable: bool) -> Self {
        if !foldable {
            Self::Hidden
        } else if open {
            Self::Open
        } else if hovered {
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

/// Fold chevron hitbox at the right edge of a workspace row.
pub(super) fn rect(row: Rect) -> Rect {
    Rect::from_min_size(
        pos2(row.max.x - INSET - SIDE, row.center().y - SIDE / 2.0),
        egui::Vec2::splat(SIDE),
    )
}

/// Draws the fold chevron and returns whether it was activated this frame.
pub(super) fn render(ui: &egui::Ui, rect: Rect, key: &str, mark: Mark) -> bool {
    let response = ui.interact(
        rect,
        ui.make_persistent_id(("sidebar_workspace_fold", key)),
        Sense::click(),
    );
    let color = if response.hovered() {
        theme::FG()
    } else {
        theme::FG_DIM()
    };
    paint(ui, rect.center(), mark, color);
    let words = mark.words();
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, words));
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let response = response.on_hover_text(words);
    // When a folded chevron appears on the same frame the pointer arrives, a
    // fast click can press and release inside one frame before egui knows the
    // widget. Check pointer containment so an occluded chevron never fires.
    response.clicked() || (mark == Mark::Folded && ui.rect_contains_pointer(rect) && press_and_release_here(ui, rect))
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

fn paint(ui: &egui::Ui, center: Pos2, mark: Mark, color: egui::Color32) {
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
    use super::{Folds, HIDE, Mark, SHOW};

    #[test]
    fn workspaces_start_folded_and_toggle_cleanly() {
        let mut folds = Folds::default();
        assert!(!folds.is_open("a"));

        folds.toggle("a", false);
        assert!(folds.is_open("a"));

        folds.toggle("a", false);
        assert!(!folds.is_open("a"));
    }

    #[test]
    fn accordion_keeps_one_workspace_expanded_at_a_time() {
        let mut folds = Folds::default();
        folds.toggle("a", true);
        folds.toggle("b", true);
        assert!(!folds.is_open("a"));
        assert!(folds.is_open("b"));

        folds.toggle("a", false);
        assert!(folds.is_open("a") && folds.is_open("b"));

        folds.retain_existing(|id| id == "b");
        assert!(!folds.is_open("a") && folds.is_open("b"));
    }

    #[test]
    fn fold_mark_visibility_follows_open_hover_and_foldable_state() {
        assert_eq!(Mark::of(false, false, true), Mark::Hidden);
        assert_eq!(Mark::of(false, true, true), Mark::Folded);
        assert_eq!(Mark::of(true, false, true), Mark::Open);
        assert_eq!(Mark::of(true, true, true), Mark::Open);
        assert_eq!(Mark::of(false, true, false), Mark::Hidden);
        assert!(Mark::Folded.shows() && Mark::Open.shows());
        assert!(!Mark::Hidden.shows());
        assert_eq!(Mark::Folded.words(), SHOW);
        assert_eq!(Mark::Open.words(), HIDE);
    }
}
