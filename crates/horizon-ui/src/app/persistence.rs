use std::time::{Duration, Instant};

use horizon_core::{DetachedWorkspaceState, RuntimeState};

use super::{HorizonApp, SLOW_OPERATION_WARN_THRESHOLD};

const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

impl HorizonApp {
    pub(super) fn save_recovered_startup_runtime_state(&self, runtime_state: &RuntimeState) -> Result<(), String> {
        let Some(active_session) = self.active_session.as_ref().filter(|session| session.persistent) else {
            return Ok(());
        };
        self.session_store
            .save_runtime_state(&active_session.session_id, runtime_state)
            .map_err(|error| error.to_string())
    }

    pub(super) fn mark_runtime_dirty(&mut self) {
        self.runtime_dirty_since.get_or_insert_with(Instant::now);
    }

    pub(super) fn remaining_runtime_save_debounce(&self, now: Instant) -> Option<Duration> {
        self.runtime_dirty_since
            .map(|since| SAVE_DEBOUNCE.saturating_sub(now.saturating_duration_since(since)))
    }

    pub(super) fn flush_runtime_if_dirty(&mut self) {
        if let Some(since) = self.runtime_dirty_since
            && since.elapsed() >= SAVE_DEBOUNCE
        {
            if self.auto_save_runtime_state() {
                self.runtime_dirty_since = None;
            } else {
                self.runtime_dirty_since = Some(Instant::now());
            }
        }
    }

    /// Persist device-request mutations immediately. The normal flush waits
    /// for another frame, and an unpresented host may not render one. A
    /// refused or failed write leaves the dirty flag set so the request pump
    /// can retry without another frame.
    pub(super) fn save_runtime_after_device_request(&mut self) {
        if self.runtime_dirty_since.is_none() {
            return;
        }
        if self.auto_save_runtime_state() {
            self.runtime_dirty_since = None;
        }
    }

    #[must_use]
    pub(super) fn runtime_is_dirty(&self) -> bool {
        self.runtime_dirty_since.is_some()
    }

    #[must_use]
    pub(super) fn auto_save_runtime_state(&self) -> bool {
        let Some(active_session) = self.active_session.as_ref().filter(|session| session.persistent) else {
            return true;
        };

        if self.pending_startup_runtime_state.is_some() || self.root_viewport_stabilization_blocks_interaction() {
            tracing::debug!("preserving the prior runtime snapshot while session view initialization is pending");
            return false;
        }

        let started = Instant::now();
        let detached_workspaces = self
            .detached_workspaces
            .iter()
            .filter(|(workspace_local_id, _)| !self.pending_detached_reattach.contains(*workspace_local_id))
            .map(|(workspace_local_id, state)| DetachedWorkspaceState {
                workspace_local_id: workspace_local_id.clone(),
                window: state.window.clone(),
            })
            .collect();

        let board_views = self.board_views_for_save();
        let mut runtime_state = RuntimeState::from_board_with_detached_workspaces(
            &self.board,
            self.window_config.clone(),
            self.local_canvas_view_for_save(&board_views),
            detached_workspaces,
        );
        runtime_state.board_views = board_views;
        // The session writer saves it durably on its own thread; a failure is logged there
        // and tried again with the newest board.
        let _ = self
            .session_store
            .queue_runtime_state(&active_session.session_id, runtime_state);
        let elapsed = started.elapsed();
        if elapsed >= SLOW_OPERATION_WARN_THRESHOLD {
            tracing::warn!(
                elapsed_ms = elapsed.as_millis(),
                panel_count = self.board.panels.len(),
                workspace_count = self.board.workspaces.len(),
                "slow runtime state snapshot"
            );
        }
        true
    }

    pub(super) fn sync_window_config(&mut self, ctx: &egui::Context) {
        if self.root_viewport_stabilizer.is_some() {
            return;
        }

        ctx.input(|input| {
            // A session stores the bounds to use when the window returns to normal.
            let viewport = input.viewport();
            if self.root_is_maximized(viewport) == Some(true)
                || viewport.fullscreen == Some(true)
                || viewport.minimized == Some(true)
            {
                return;
            }
            if let Some(rect) = viewport.inner_rect {
                let new_w = rect.width();
                let new_h = rect.height();
                if (new_w - self.window_config.width).abs() > 1.0 || (new_h - self.window_config.height).abs() > 1.0 {
                    self.window_config.width = new_w;
                    self.window_config.height = new_h;
                    self.mark_runtime_dirty();
                }
            }
            if let Some(pos) = viewport.outer_rect {
                let new_x = pos.min.x;
                let new_y = pos.min.y;
                let changed = self.window_config.x.is_none_or(|x| (x - new_x).abs() > 1.0)
                    || self.window_config.y.is_none_or(|y| (y - new_y).abs() > 1.0);
                if changed {
                    self.window_config.x = Some(new_x);
                    self.window_config.y = Some(new_y);
                    self.mark_runtime_dirty();
                }
            }
        });
    }
}
