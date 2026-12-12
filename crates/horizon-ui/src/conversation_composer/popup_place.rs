//! Where a top-layer popup goes: one pure rule for each popup that opens
//! from a control of the Conversation surface.

use egui::{Pos2, Rect, Vec2, pos2};

/// Smallest distance between a popup and the edge of the window.
pub(crate) const POPUP_WINDOW_MARGIN: f32 = 8.0;
/// Distance between a popup and the control that opened it.
pub(crate) const POPUP_ANCHOR_GAP: f32 = 4.0;

/// Position and height of a popup.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PopupPlace {
    /// Top-left corner in window coordinates.
    pub(crate) pos: Pos2,
    /// Height of the popup. When it is smaller than the wanted height, the
    /// content of the popup scrolls.
    pub(crate) height: f32,
}

/// Put a popup of `size` at the control `anchor` inside `window`.
///
/// The popup opens below the control when its full height fits there, else
/// above the control when its full height fits there. When it fits on neither
/// side, it goes to the side with more height and gets that height. The
/// popup stays inside the window with [`POPUP_WINDOW_MARGIN`] on each side.
#[must_use]
pub(crate) fn place_popup(anchor: Rect, size: Vec2, window: Rect) -> PopupPlace {
    let top_limit = window.top() + POPUP_WINDOW_MARGIN;
    let bottom_limit = window.bottom() - POPUP_WINDOW_MARGIN;
    let below_top = (anchor.bottom() + POPUP_ANCHOR_GAP).max(top_limit);
    let above_bottom = (anchor.top() - POPUP_ANCHOR_GAP).min(bottom_limit);
    let below = (bottom_limit - below_top).max(0.0);
    let above = (above_bottom - top_limit).max(0.0);
    let wanted = if size.y.is_finite() { size.y.max(0.0) } else { 0.0 };

    let (top, height) = if wanted <= below {
        (below_top, wanted)
    } else if wanted <= above {
        (above_bottom - wanted, wanted)
    } else if below >= above {
        (below_top, below)
    } else {
        (top_limit, above)
    };
    let min_x = window.left() + POPUP_WINDOW_MARGIN;
    let max_x = (window.right() - POPUP_WINDOW_MARGIN - size.x).max(min_x);
    PopupPlace {
        pos: pos2(anchor.left().clamp(min_x, max_x), top),
        height,
    }
}
