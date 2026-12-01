use egui::{Context, Id, Margin, Order, RichText, Stroke, Vec2};
use horizon_core::sync::SyncRuntime;
use horizon_core::{Attention, PanelOptions, WorkspaceId};

use super::{HorizonApp, TOOLBAR_HEIGHT};
use crate::theme;

impl HorizonApp {
    pub(super) fn poll_sync(&mut self, ctx: &Context) -> bool {
        let is_client = self.sync_is_client_mode();
        let outcome = {
            let Self {
                sync_runtime,
                board,
                attention,
                ..
            } = self;
            let Some(runtime) = sync_runtime.as_mut() else {
                return false;
            };
            runtime.tick_with_attention(board, |panel| {
                if !panel.kind.is_agent() || panel.child_exited() {
                    Attention::Idle
                } else {
                    attention.state(&panel.local_id)
                }
            })
        };

        if let Some(delay) = outcome.next_repaint_after {
            ctx.request_repaint_after(delay);
        }
        if outcome.attention_changed {
            self.attention.bump_version();
        }
        for pid in &outcome.changed_panels {
            self.panel_render_caches.terminal_grid_cache.remove(pid);
        }

        if is_client {
            let last_fit_id = Id::unique("horizon_sync_last_fitted_ws");
            let prev_fitted = ctx.data(|d| d.get_temp::<WorkspaceId>(last_fit_id));
            let target_ws = outcome.fit_workspace.or_else(|| {
                let active = self.board.active_workspace?;
                (prev_fitted != Some(active)).then_some(active)
            });
            if let Some(ws_id) = target_ws
                && self.fit_workspace_visible(ctx, ws_id)
            {
                self.initial_pan_done = true;
                ctx.data_mut(|d| d.insert_temp(last_fit_id, ws_id));
            }
        }

        !outcome.changed_panels.is_empty() || outcome.layout_changed || outcome.attention_changed
    }

    pub(in crate::app) fn poll_sync_undrawn(&mut self, ctx: &Context) {
        let outcome = {
            let Self {
                sync_runtime,
                board,
                attention,
                ..
            } = self;
            let Some(runtime) = sync_runtime.as_mut() else {
                return;
            };
            runtime.tick_with_attention(board, |panel| {
                if !panel.kind.is_agent() || panel.child_exited() {
                    Attention::Idle
                } else {
                    attention.state(&panel.local_id)
                }
            })
        };
        if let Some(delay) = outcome.next_repaint_after {
            ctx.request_repaint_after(delay);
        }
        if outcome.attention_changed {
            self.attention.bump_version();
        }
        for pid in &outcome.changed_panels {
            self.panel_render_caches.terminal_grid_cache.remove(pid);
        }
    }

    #[must_use]
    pub(in crate::app) fn sync_is_client_mode(&self) -> bool {
        self.sync_runtime.as_ref().is_some_and(SyncRuntime::is_client_mode)
    }

    #[must_use]
    pub(in crate::app) fn synced_panel_attention(&self, panel_local_id: &str) -> Option<Attention> {
        self.sync_runtime
            .as_ref()
            .and_then(|runtime| runtime.synced_panel_attention(panel_local_id))
    }

    #[must_use]
    pub(in crate::app) fn try_forward_panel_to_sync_host(
        &self,
        workspace_id: WorkspaceId,
        options: &PanelOptions,
    ) -> bool {
        let Some(sync_runtime) = self.sync_runtime.as_ref().filter(|r| r.is_client_mode()) else {
            return false;
        };
        let ws_local_id = self.board.workspace(workspace_id).map_or("", |w| w.local_id.as_str());
        let _ =
            sync_runtime.request_remote_panel(ws_local_id, options.kind, options.command.clone(), options.name.clone());
        true
    }

    pub(super) fn render_sync_status_pill(&self, ctx: &Context) {
        let Some(sync_runtime) = &self.sync_runtime else {
            return;
        };
        let online = sync_runtime.is_online();
        let label = sync_runtime.status_label();
        let border_color = if online {
            theme::PALETTE_GREEN()
        } else {
            theme::PALETTE_YELLOW()
        };

        egui::Area::new(Id::unique("horizon_sync_status_pill"))
            .anchor(egui::Align2::RIGHT_TOP, Vec2::new(-16.0, TOOLBAR_HEIGHT + 12.0))
            .interactable(false)
            .order(Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::default()
                    .fill(theme::alpha(theme::PANEL_BG(), 236))
                    .inner_margin(Margin::symmetric(10, 6))
                    .stroke(Stroke::new(1.0_f32, theme::alpha(border_color, 210)))
                    .corner_radius(10)
                    .show(ui, |ui| {
                        ui.label(RichText::new(label).color(theme::FG()).size(11.5).strong());
                    });
            });
    }
}
