use egui::{Pos2, Rect, Vec2};

use super::TOOLBAR_HEIGHT;

pub(super) const ROOT_TOOLBAR_BUTTON_HEIGHT: f32 = 30.0;
pub(super) const ROOT_TOOLBAR_BUTTON_GAP: f32 = 8.0;

const ROOT_TOOLBAR_HORIZONTAL_PAD: f32 = 14.0;
const ROOT_TOOLBAR_VERTICAL_PAD: f32 = 8.0;
pub(super) const ROOT_TOOLBAR_CLUSTER_GAP: f32 = 12.0;
const ROOT_TOOLBAR_SEARCH_MIN_WIDTH: f32 = 180.0;
const ROOT_TOOLBAR_SEARCH_MAX_WIDTH: f32 = 420.0;
/// The frame-rate reading in the brand cluster: divider, dot, number and unit.
pub(super) const ROOT_TOOLBAR_FPS_WIDTH: f32 = 64.0;
pub(super) const ROOT_TOOLBAR_MENU_WIDTH: f32 = 82.0;
/// The whole-window Cast icon button; casting is Linux-only.
pub(super) const ROOT_TOOLBAR_CAST_WIDTH: f32 = 34.0;
const ROOT_TOOLBAR_NAME_WIDTH: f32 = 72.0;
const ROOT_TOOLBAR_TAGLINE_WIDTH: f32 = 152.0;

/// The actions the toolbar's Menu carries out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ToolbarAction {
    QuickNav,
    RemoteHosts,
    Sessions,
    /// The window of the sessions that the agent programs already keep.
    RecentSessions,
    Settings,
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ToolbarItem {
    /// Casts the whole Horizon window. Only a Linux build puts it in the toolbar.
    Cast,
    Menu,
}

impl ToolbarItem {
    fn estimated_width(self) -> f32 {
        match self {
            Self::Cast => ROOT_TOOLBAR_CAST_WIDTH,
            Self::Menu => ROOT_TOOLBAR_MENU_WIDTH,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct RootToolbarLayout {
    pub(super) brand_rect: Rect,
    pub(super) search_rect: Rect,
    pub(super) actions_rect: Rect,
    pub(super) visible_items: Vec<ToolbarItem>,
    pub(super) show_tagline: bool,
    /// The frame-rate reading stands after the tagline, in the brand cluster.
    pub(super) show_fps: bool,
}

impl RootToolbarLayout {
    /// Hides the next optional part of the brand cluster: the tagline first, then the
    /// frame-rate reading. Returns `false` when only the name is left.
    pub(super) fn hide_next_brand_part(&mut self) -> bool {
        if self.show_tagline {
            self.show_tagline = false;
        } else if self.show_fps {
            self.show_fps = false;
        } else {
            return false;
        }
        self.brand_rect.max.x = self.brand_rect.min.x + brand_width(self.show_tagline, self.show_fps);
        true
    }
}

fn brand_width(show_tagline: bool, show_fps: bool) -> f32 {
    let tagline = if show_tagline {
        ROOT_TOOLBAR_BUTTON_GAP + ROOT_TOOLBAR_TAGLINE_WIDTH
    } else {
        0.0
    };
    let fps = if show_fps {
        ROOT_TOOLBAR_CLUSTER_GAP + ROOT_TOOLBAR_FPS_WIDTH
    } else {
        0.0
    };
    ROOT_TOOLBAR_NAME_WIDTH + tagline + fps
}

struct RootToolbarCandidate {
    layout: RootToolbarLayout,
    search_available: f32,
}

pub(super) fn root_toolbar_layout(viewport: Rect) -> RootToolbarLayout {
    let content_rect = Rect::from_min_max(
        Pos2::new(
            viewport.min.x + ROOT_TOOLBAR_HORIZONTAL_PAD,
            viewport.min.y + ROOT_TOOLBAR_VERTICAL_PAD,
        ),
        Pos2::new(
            viewport.max.x - ROOT_TOOLBAR_HORIZONTAL_PAD,
            viewport.min.y + TOOLBAR_HEIGHT - ROOT_TOOLBAR_VERTICAL_PAD,
        ),
    );

    // (tagline, frame-rate reading), from roomiest to tightest.
    let states = [(true, true), (false, true), (false, false)];
    let mut fallback = layout_candidate(viewport, content_rect, false, false);

    for (show_tagline, show_fps) in states {
        let candidate = layout_candidate(viewport, content_rect, show_tagline, show_fps);
        if candidate.search_available >= ROOT_TOOLBAR_SEARCH_MIN_WIDTH {
            return candidate.layout;
        }
        fallback = candidate;
    }

    fallback.layout
}

fn layout_candidate(viewport: Rect, content_rect: Rect, show_tagline: bool, show_fps: bool) -> RootToolbarCandidate {
    let brand_rect = Rect::from_min_size(
        content_rect.min,
        Vec2::new(brand_width(show_tagline, show_fps), content_rect.height()),
    );

    let mut visible_items = Vec::with_capacity(2);
    if cfg!(target_os = "linux") {
        visible_items.push(ToolbarItem::Cast);
    }
    visible_items.push(ToolbarItem::Menu);

    let actions_width = visible_items_width(&visible_items);
    let actions_left = content_rect.max.x - actions_width;
    let actions_rect = Rect::from_min_size(
        Pos2::new(actions_left, content_rect.min.y),
        Vec2::new(actions_width, content_rect.height()),
    );

    let search_left_bound = brand_rect.max.x + ROOT_TOOLBAR_CLUSTER_GAP;
    let search_right_bound = actions_rect.min.x - ROOT_TOOLBAR_CLUSTER_GAP;
    let search_available = (search_right_bound - search_left_bound).max(0.0);
    let search_width = search_available.min(ROOT_TOOLBAR_SEARCH_MAX_WIDTH);
    let search_left = search_left_bound + ((search_available - search_width) * 0.5);
    let search_rect = Rect::from_center_size(
        Pos2::new(search_left + search_width * 0.5, viewport.min.y + TOOLBAR_HEIGHT * 0.5),
        Vec2::new(search_width, TOOLBAR_HEIGHT - 14.0),
    );

    RootToolbarCandidate {
        layout: RootToolbarLayout {
            brand_rect,
            search_rect,
            actions_rect,
            visible_items,
            show_tagline,
            show_fps,
        },
        search_available,
    }
}

fn visible_items_width(items: &[ToolbarItem]) -> f32 {
    let gaps = items
        .len()
        .saturating_sub(1)
        .try_into()
        .map_or(0.0, |count: u16| f32::from(count) * ROOT_TOOLBAR_BUTTON_GAP);
    items.iter().map(|item| item.estimated_width()).sum::<f32>() + gaps
}

#[cfg(test)]
mod tests {
    use egui::{Pos2, Rect};

    use super::{ToolbarItem, root_toolbar_layout};
    use crate::app::TOOLBAR_HEIGHT;

    #[test]
    fn toolbar_keeps_short_tagline_when_search_still_fits() {
        let viewport = Rect::from_min_max(Pos2::ZERO, Pos2::new(1280.0, 768.0));
        let layout = root_toolbar_layout(viewport);

        assert!(layout.show_tagline);
        assert!(layout.show_fps);
        assert!(layout.brand_rect.max.x <= layout.search_rect.min.x);
        assert!(layout.search_rect.width() >= 180.0);
    }

    #[test]
    fn toolbar_hides_tagline_before_the_fps_reading() {
        // The window cannot go below 800 pixels, so this layout is a guard for the order
        // of the fallbacks rather than a state that a window reaches.
        let viewport = Rect::from_min_max(Pos2::ZERO, Pos2::new(560.0, 768.0));
        let layout = root_toolbar_layout(viewport);

        assert!(!layout.show_tagline);
        assert!(layout.show_fps);
        assert!(layout.search_rect.width() >= 180.0);
    }

    #[test]
    fn brand_parts_hide_in_order_and_shrink_the_brand_rect() {
        let viewport = Rect::from_min_max(Pos2::ZERO, Pos2::new(1280.0, 768.0));
        let mut layout = root_toolbar_layout(viewport);
        let full = layout.brand_rect.width();

        assert!(layout.hide_next_brand_part());
        assert!(!layout.show_tagline && layout.show_fps);
        let without_tagline = layout.brand_rect.width();
        assert!(without_tagline < full);

        assert!(layout.hide_next_brand_part());
        assert!(!layout.show_fps);
        assert!(layout.brand_rect.width() < without_tagline);
        assert!(!layout.hide_next_brand_part());
    }

    #[test]
    fn toolbar_keeps_the_menu_at_every_width() {
        for width in [760.0, 800.0, 900.0, 1024.0, 1280.0] {
            let layout = root_toolbar_layout(Rect::from_min_max(Pos2::ZERO, Pos2::new(width, 768.0)));
            assert!(layout.search_rect.width() >= 180.0, "{width}");
            assert_eq!(layout.visible_items.last(), Some(&ToolbarItem::Menu), "{width}");
            assert!(layout.brand_rect.max.x <= layout.search_rect.min.x);
            assert!(layout.search_rect.max.x <= layout.actions_rect.min.x);
            assert!((layout.search_rect.center().y - TOOLBAR_HEIGHT * 0.5).abs() <= f32::EPSILON);
        }
    }

    #[test]
    fn toolbar_puts_the_cast_button_directly_before_the_menu() {
        for width in [800.0, 1024.0, 1440.0] {
            let layout = root_toolbar_layout(Rect::from_min_max(Pos2::ZERO, Pos2::new(width, 768.0)));
            let menu = layout
                .visible_items
                .iter()
                .position(|item| *item == ToolbarItem::Menu)
                .expect("the menu");
            let before = menu.checked_sub(1).map(|index| layout.visible_items[index]);
            if cfg!(target_os = "linux") {
                assert_eq!(before, Some(ToolbarItem::Cast), "{width}");
                assert!(layout.search_rect.width() >= 180.0, "{width}");
            } else {
                assert_ne!(before, Some(ToolbarItem::Cast), "{width}");
            }
        }
    }
}
