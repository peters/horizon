//! The first publication of the ID of a screen decision.
//!
//! The row of the buttons takes rows from the terminal, and a new size gives the open menu a new ID. The row thus takes
//! its place first, and the ID goes out when the size stays. Only the publication waits: each new proof is a new ID.
use std::time::{Duration, Instant};

use horizon_core::{Panel, TitlePermission};

use super::HorizonApp;
use crate::terminal_widget::{GridDraw, TerminalScrollState};

/// The longest time that an open request waits for its ID.
pub(super) const FIRST_ID_LIMIT: Duration = Duration::from_secs(1);

pub(super) struct FirstId {
    id: String,
    held: bool,
    pub(super) since: Instant,
    grid: (u16, u16),
}

impl FirstId {
    /// `draw` is the last frame of the terminal, or `None` when no window drew it.
    fn waits(&self, draw: Option<GridDraw>, grid: (u16, u16), now: Instant) -> bool {
        // The size is a part of the proof, so this ID ends without a publication.
        if grid != self.grid {
            return true;
        }
        draw == Some(GridDraw::SizeWaits) && now < self.since + FIRST_ID_LIMIT
    }
}

impl HorizonApp {
    /// The proved menu of a local panel that the buttons, the catalog and an answer at the home can use now.
    pub(in crate::app) fn published_title_permission(&self, panel: &Panel) -> Option<&TitlePermission> {
        let first = self.panel_render_caches.brief_galleys.first_ids.get(&panel.id);
        self.attention
            .board()
            .title_permission(&panel.local_id)
            .filter(|open| !first.is_some_and(|first| first.held && first.id == open.id()))
            .filter(|_| self.prompt_input_clear(panel.id))
    }

    /// Holds or publishes the ID of each proved menu.
    pub(in crate::app) fn step_first_ids(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let source = self.attention.board();
        let caches = &mut self.panel_render_caches;
        for panel in self.board.panels.iter().filter(|panel| panel.kind.is_agent()) {
            let draw = caches
                .terminal_scroll_state
                .get_mut(&panel.id)
                .and_then(TerminalScrollState::take_grid_draw);
            let chrome = &mut caches.brief_galleys;
            let (Some(open), Some(terminal)) = (source.title_permission(&panel.local_id), panel.terminal()) else {
                chrome.first_ids.remove(&panel.id);
                continue;
            };
            let grid = (terminal.rows(), terminal.cols());
            if let Some(first) = chrome
                .first_ids
                .get_mut(&panel.id)
                .filter(|first| first.id == open.id())
            {
                if !first.held {
                    continue;
                }
                first.held = first.waits(draw, grid, now);
                if first.held {
                    ctx.request_repaint_after((first.since + FIRST_ID_LIMIT).saturating_duration_since(now));
                } else {
                    // The next pass publishes the catalog.
                    ctx.request_repaint();
                }
                continue;
            }
            let has_row = chrome.screen_rows.contains_key(&panel.id);
            let held = draw.is_some_and(|draw| !has_row || draw == GridDraw::SizeWaits);
            if held {
                chrome.screen_rows.insert(panel.id, None);
                ctx.request_repaint();
            }
            let first = FirstId {
                id: open.id().to_owned(),
                held,
                since: now,
                grid,
            };
            chrome.first_ids.insert(panel.id, first);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_title_permission_first_id_of_another_size_never_goes_out() {
        let since = Instant::now();
        let first = FirstId {
            id: "screen:sample".to_owned(),
            held: true,
            since,
            grid: (36, 113),
        };
        for draw in [None, Some(GridDraw::SizeStays), Some(GridDraw::SizeWaits)] {
            assert!(first.waits(draw, (33, 113), since + FIRST_ID_LIMIT * 2));
        }
        assert!(!first.waits(Some(GridDraw::SizeWaits), (36, 113), since + FIRST_ID_LIMIT));
    }
}
