//! Shared Device Sync UI models, toolbar/popover entry points, panel chips, and mirror polling.

pub(super) mod banners;
mod chip;
mod latency;
pub(super) mod popover;
pub(super) mod state;
pub(super) mod toolbar;

use std::time::Instant;

use egui::{
    Align2, Color32, Context, CornerRadius, CursorIcon, FontId, Frame, Id, Margin, Order, Pos2, Rect, RichText, Sense,
    Stroke, StrokeKind, Ui, Vec2,
};
use horizon_core::sync::{SyncDeviceRole, SyncMode};
use horizon_core::{Config, PanelId, SyncConfig};
use zeroize::Zeroizing;

pub(super) use self::popover::{PairingQrCache, SyncPopoverView};
pub(in crate::app) use self::toolbar::{
    SIMULATED_LINK_REDRAW, ToolbarSyncSlots, format_simulated_link_remaining, reserve_toolbar_sync_slots_with_sim,
};
use super::{CtrlOp, NOTICE_TTL, SUMMARY_POLL, SyncController};
use crate::app::{HorizonApp, TOOLBAR_HEIGHT, util};
use crate::theme;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DismissedMirrorRow {
    pub node_id: String,
    pub panel_id: String,
    pub panel_name: String,
    pub workspace_name: String,
    pub node_name: String,
}

impl SyncController {
    pub(super) fn dismissed_mirror_rows(&self) -> Vec<DismissedMirrorRow> {
        let mut rows = Vec::new();
        for (node_id, panel_id) in &self.dismissed {
            if let Some(sum) = &self.cached_summary {
                let Some(panel) = sum
                    .panels
                    .iter()
                    .find(|p| p.node_id == *node_id && p.panel_id == *panel_id)
                else {
                    continue;
                };
                let panel_name = match panel.name.trim() {
                    "" => panel.panel_id.clone(),
                    name => name.to_string(),
                };
                let workspace_name = sum
                    .workspaces
                    .iter()
                    .find(|w| w.node_id == *node_id && w.workspace_id == panel.workspace_id)
                    .map(|w| w.name.trim())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&panel.workspace_id)
                    .to_string();
                let node_name = sum
                    .nodes
                    .iter()
                    .find(|n| n.node_id == *node_id)
                    .map(|n| n.display_name.trim())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(node_id.as_str())
                    .to_string();
                rows.push(DismissedMirrorRow {
                    node_id: node_id.clone(),
                    panel_id: panel_id.clone(),
                    panel_name,
                    workspace_name,
                    node_name,
                });
            } else {
                rows.push(DismissedMirrorRow {
                    node_id: node_id.clone(),
                    panel_id: panel_id.clone(),
                    panel_name: panel_id.clone(),
                    workspace_name: String::new(),
                    node_name: node_id.clone(),
                });
            }
        }
        rows.sort_by(|a, b| {
            a.node_name
                .cmp(&b.node_name)
                .then_with(|| a.workspace_name.cmp(&b.workspace_name))
                .then_with(|| a.panel_name.cmp(&b.panel_name))
                .then_with(|| a.panel_id.cmp(&b.panel_id))
        });
        rows
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SyncVisualState {
    Connecting,
    Error,
    Online,
    Offline,
}

#[derive(Clone)]
pub(super) struct SyncDraft {
    pub hub_url: String,
    pub node_id: String,
    pub device_id: String,
    pub display_name: String,
    pub role: SyncDeviceRole,
    pub publish_local: bool,
    pub subscribe_remote: bool,
    pub pairing_code: Zeroizing<String>,
    pub popover_view: SyncPopoverView,
}

impl Default for SyncDraft {
    fn default() -> Self {
        let (hub_url, node_id, device_id, display_name, pairing_code) = Default::default();
        let (role, publish_local, subscribe_remote) = (SyncDeviceRole::Full, true, true);
        Self {
            hub_url,
            node_id,
            device_id,
            display_name,
            role,
            publish_local,
            subscribe_remote,
            pairing_code,
            popover_view: SyncPopoverView::Auto,
        }
    }
}

impl SyncDraft {
    pub(super) fn from_config(cfg: &Config) -> Self {
        let sc = &cfg.sync;
        let (_, _, default_name) = sc.effective_identity();
        let display_name = match sc.display_name.trim() {
            "" => default_name,
            s => s.into(),
        };
        Self {
            hub_url: sc.effective_hub_url(),
            node_id: sc.node_id.trim().into(),
            device_id: sc.device_id.trim().into(),
            display_name,
            role: sc.device_role(),
            publish_local: sc.publish_local,
            subscribe_remote: sc.subscribe_remote,
            pairing_code: Zeroizing::new(String::new()),
            popover_view: SyncPopoverView::Auto,
        }
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug)]
pub(super) struct SyncStatusInput<'a> {
    pub busy: bool,
    pub configured: bool,
    pub online: bool,
    pub live_nodes: usize,
    pub has_rows: bool,
    pub error: Option<&'a str>,
}

pub(super) fn sync_state_color(state: SyncVisualState) -> Color32 {
    match state {
        SyncVisualState::Connecting => theme::PALETTE_YELLOW(),
        SyncVisualState::Error => theme::PALETTE_RED(),
        SyncVisualState::Online => theme::PALETTE_GREEN(),
        SyncVisualState::Offline => theme::FG_DIM(),
    }
}

fn scroll_popover_body(ui: &mut Ui, contents: impl FnOnce(&mut Ui)) {
    let mut body = ui.available_rect_before_wrap();
    body.max.y = (util::viewport_local_rect(ui.ctx()).bottom() - 24.0).max(body.top() + 64.0);
    ui.scope_builder(egui::UiBuilder::new().max_rect(body), |ui| {
        egui::ScrollArea::vertical()
            .id_salt("hub_connection_details")
            .auto_shrink([false, true])
            .show(ui, contents);
    });
}

impl HorizonApp {
    pub(in crate::app) fn render_sync_toolbar_control(&mut self, ui: &mut Ui, slots: &ToolbarSyncSlots) {
        toolbar::show_sync_toolbar_control(self, ui, slots);
    }

    pub(in crate::app) fn render_sync_popover(&mut self, ctx: &Context) {
        popover::show_sync_popover(self, ctx);
    }

    pub(in crate::app) fn paint_sync_origin_chip(
        &mut self,
        ui: &mut Ui,
        id: PanelId,
        bar: Rect,
        close: Rect,
        meter: bool,
    ) -> Option<Rect> {
        let (_, chip_text, online) = self.sync.origins.get(&id).cloned()?;
        let controls_left = [close.min.x, close.min.x - 26.0][usize::from(cfg!(target_os = "linux"))];
        let hist_w = [96.0, 56.0][usize::from(cfg!(target_os = "linux") && bar.width() < 380.0)];
        let right = [controls_left - 8.0, controls_left - hist_w - 16.0][usize::from(meter)];
        let tint = [theme::FG_DIM(), theme::PALETTE_GREEN()][usize::from(online)];
        let fg = [theme::FG_SOFT(), theme::FG()][usize::from(online)];
        let font = FontId::proportional(10.0);
        let p = ui.painter_at(bar);
        let galley = p.layout_no_wrap(chip_text.clone(), font.clone(), fg);
        let left = (right - (galley.size().x + 22.0)).max(bar.min.x + 64.0);
        if right <= left + 20.0 {
            return None;
        }
        let chip = Rect::from_min_size(Pos2::new(left, bar.center().y - 9.0), Vec2::new(right - left, 18.0));
        let fill = theme::blend(theme::PANEL_BG_ALT(), tint, 0.14);
        let stroke = Stroke::new(1.0, theme::alpha(tint, 155));
        p.rect_filled(chip, CornerRadius::same(5), fill);
        p.rect_stroke(chip, CornerRadius::same(5), stroke, StrokeKind::Inside);
        p.circle_filled(Pos2::new(chip.min.x + 8.0, chip.center().y), 2.8, tint);
        p.text(
            Pos2::new(chip.min.x + 15.0, chip.center().y),
            Align2::LEFT_CENTER,
            &chip_text,
            font.clone(),
            fg,
        );
        let fit_rect = self.paint_sync_fit_chip(ui, id, bar, chip, online, font);
        Some(fit_rect.unwrap_or(chip))
    }

    fn paint_sync_fit_chip(
        &mut self,
        ui: &mut Ui,
        id: PanelId,
        bar: Rect,
        chip: Rect,
        online: bool,
        font: FontId,
    ) -> Option<Rect> {
        let is_terminal = self.board.panel(id).is_some_and(|panel| panel.terminal().is_some());
        if !online || !is_terminal || self.template_config.sync.effective_device_role() != SyncDeviceRole::Full {
            return None;
        }
        let fitted = self.sync.is_away_panel_fitted(id);
        let fit_label = if fitted { "Fitted" } else { "Fit" };
        let fit_fg = if fitted { theme::ACCENT() } else { theme::FG_SOFT() };
        let fit_galley = ui
            .painter_at(bar)
            .layout_no_wrap(fit_label.to_string(), font.clone(), fit_fg);
        let fit_w = fit_galley.size().x + 14.0;
        let fit_right = chip.min.x - 6.0;
        let fit_left = fit_right - fit_w;
        if fit_left < bar.min.x + 90.0 {
            return None;
        }
        let fit_rect = Rect::from_min_size(Pos2::new(fit_left, bar.center().y - 9.0), Vec2::new(fit_w, 18.0));
        let fit_resp = ui
            .interact(fit_rect, ui.make_persistent_id(("sync_fit_btn", id.0)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(if fitted {
                "Release fit — restore the home terminal's original size"
            } else {
                "Fit to this device — temporarily resize the home terminal to match this panel"
            });
        fit_resp.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                true,
                if fitted { "Release fit" } else { "Fit to this device" },
            )
        });
        let fit_fill = if fitted {
            theme::alpha(theme::ACCENT(), 42)
        } else if fit_resp.hovered() {
            theme::blend(theme::PANEL_BG_ALT(), theme::FG(), 0.10)
        } else {
            theme::PANEL_BG_ALT()
        };
        let fit_stroke = Stroke::new(
            1.0,
            theme::alpha(
                if fitted {
                    theme::ACCENT()
                } else {
                    theme::BORDER_STRONG()
                },
                180,
            ),
        );
        let p = ui.painter_at(bar);
        p.rect_filled(fit_rect, CornerRadius::same(5), fit_fill);
        p.rect_stroke(fit_rect, CornerRadius::same(5), fit_stroke, StrokeKind::Inside);
        p.text(fit_rect.center(), Align2::CENTER_CENTER, fit_label, font, fit_fg);
        if fit_resp.clicked() {
            self.toggle_sync_panel_fit(ui.ctx(), id);
        }
        Some(fit_rect)
    }

    pub(in crate::app) fn render_sync_notice(&mut self, ctx: &Context) {
        let Some((message, _)) = self.sync.notice.clone() else {
            return;
        };
        let vp = util::viewport_local_rect(ctx);
        let mut dismiss = false;
        egui::Area::new(Id::unique("sync_input_notice"))
            .order(Order::Foreground)
            .anchor(Align2::CENTER_TOP, Vec2::new(0.0, TOOLBAR_HEIGHT + 10.0))
            .constrain_to(vp)
            .show(ctx, |ui| {
                let stroke = Stroke::new(1.0, theme::alpha(theme::PALETTE_YELLOW(), 190));
                let card = Frame::new()
                    .fill(theme::BG_ELEVATED())
                    .corner_radius(CornerRadius::same(10));
                card.stroke(stroke)
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let (dot_r, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                            ui.painter().circle_filled(dot_r.center(), 3.5, theme::PALETTE_YELLOW());
                            ui.label(RichText::new(message).size(12.0).color(theme::FG()));
                            dismiss = ui.small_button("Dismiss").clicked();
                        });
                    });
            });
        if dismiss {
            self.sync.notice = None;
        }
    }

    pub(super) fn poll_sync_sub(&mut self, cfg: &Config, ctx: &Context) -> bool {
        let is_away = cfg.sync.mode == SyncMode::Away || self.sync.away.pending_pair.is_some();
        let allow_publish =
            !is_away && cfg.sync.publish_local && cfg.sync.effective_device_role() == SyncDeviceRole::Full;
        let has_grant = self
            .sync
            .pub_sub
            .1
            .as_ref()
            .and_then(horizon_core::sync::SyncSubscriber::has_node_publish_grant);
        let redeemed = (!is_away && !self.sync.flags[2]).then(|| self.sync.pub_sub.1.as_ref()?.redeemed_bearer_token());
        if let Some(tok) = redeemed.flatten() {
            self.sync.flags[2] = true;
            let (node_env, dev_env) = SyncConfig::identity_env_overrides();
            if (!node_env && self.template_config.sync.node_id.trim().is_empty())
                || (!dev_env && self.template_config.sync.device_id.trim().is_empty())
            {
                let (nid, did, _) = cfg.sync.effective_identity();
                let mut next = self.template_config.clone();
                if !node_env && next.sync.node_id.trim().is_empty() {
                    next.sync.node_id = nid;
                }
                if !dev_env && next.sync.device_id.trim().is_empty() {
                    next.sync.device_id = did;
                }
                self.sync.cfg_gen.1 = Some(next.sync.fingerprint());
                self.template_config = next.clone();
                self.sync.draft = SyncDraft::from_config(&next);
                self.settings_io.save_config(self.config_path.clone(), next);
            }
            let start_now = allow_publish
                && self.sync.pub_sub.0.is_none()
                && !self.sync.fallback_pub_dispatched
                && has_grant == Some(true);
            if start_now {
                self.sync.fallback_pub_dispatched = true;
            }
            let start_pub = start_now.then(|| Box::new(self.template_config.clone()));
            let op = CtrlOp::SaveToken(self.sync.cfg_gen.2, self.sync.cfg_gen.0.clone(), tok, start_pub);
            let _ = self.sync.send_op(Some(ctx), op);
        }
        if allow_publish
            && self.sync.pub_sub.0.is_none()
            && !self.sync.fallback_pub_dispatched
            && has_grant == Some(true)
        {
            self.sync.fallback_pub_dispatched = true;
            let op =
                CtrlOp::StartFallbackPublisher(self.sync.cfg_gen.2, self.sync.cfg_gen.0.clone(), Box::new(cfg.clone()));
            let _ = self.sync.send_op(Some(ctx), op);
        }
        let now = Instant::now();
        let due = self
            .sync
            .cursors
            .2
            .is_none_or(|t| now.duration_since(t) >= SUMMARY_POLL);
        let (l_err, recs, sum_opt) = {
            let Some(sub) = &self.sync.pub_sub.1 else { return false };
            let s_opt = if due { sub.board_summary() } else { None };
            (sub.last_input_error(), sub.input_records(), s_opt)
        };
        let (p_err, seen) = (&mut self.sync.inputs.0, &mut self.sync.inputs.1);
        if let Some(t) = Config::collect_input_failure_notice(l_err.as_deref(), p_err, &recs, seen) {
            self.sync.notice = Some((t, now + NOTICE_TTL));
        }
        let mut changed = self.reconcile_away_fit_outcomes(&recs);
        changed |= self.drive_mirror_engine_switches(&recs, now);
        if let Some(sum) = sum_opt {
            self.sync.cursors.2 = Some(now);
            let att_before = self.sync.remote_attention_version();
            changed = self.sync.reconcile(cfg, &sum, &mut self.board, &self.output_wake);
            if changed {
                self.prune_stale_detached_sync_workspaces();
            }
            if self.sync.remote_attention_version() != att_before {
                self.attention.bump_version();
            }
            let (local_nid, _, _) = cfg.sync.effective_identity();
            if self.sync.is_online() && sum.nodes.iter().any(|n| n.node_id != local_nid && n.online) {
                self.sync.had_live_remote_session = true;
            }
            self.sync.cached_summary = Some(sum.clone());
            self.sync_active_home_name_from_summary(&local_nid, &sum);
            self.sync_board_mode_after_reconcile(ctx, &local_nid, &sum);
            self.sync.advance_remote_tidy(&recs);
        }
        self.sync_visible_and_paged_mirrors();
        changed
    }

    pub(super) fn sync_visible_and_paged_mirrors(&mut self) {
        let Some(sub) = &self.sync.pub_sub.1 else { return };
        let (mut vis_in, mut pages, mut next_br, mut next_dev, mut next_convo) = (
            Vec::with_capacity(self.sync.panels.len()),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
        let d_map = &self.detached_workspaces;
        for ((nid, pid), (id, fresh, paged)) in &mut self.sync.panels {
            let det_rect = d_map.values().find_map(|d| d.panel_screen_rects.get(id).copied());
            let root_rect = self.panel_screen_rects.get(id).copied();
            let full = self.fullscreen_panel == Some(*id);
            let drawn =
                self.board.panel(*id).is_some_and(|p| p.visible) && (full || root_rect.is_some() || det_rect.is_some());
            let panel = self.board.panel(*id);
            let is_terminal = panel.is_some_and(|p| p.terminal().is_some());
            let is_browser_mirror = panel
                .and_then(horizon_core::Panel::browser)
                .is_some_and(horizon_core::browser::BrowserPanelState::is_sync_mirror);
            let is_device_mirror = panel
                .and_then(horizon_core::Panel::device)
                .is_some_and(horizon_core::DevicePanelState::is_sync_mirror);
            if is_terminal {
                vis_in.push(((nid.clone(), pid.clone()), drawn, *fresh));
                if self.template_config.features.conversation_view
                    && drawn
                    && panel.is_some_and(|p| p.kind.conversation_agent_kind().is_some())
                {
                    next_convo.push(horizon_core::sync::SyncPanelRef {
                        node_id: nid.clone(),
                        panel_id: pid.clone(),
                    });
                }
            }
            if drawn {
                *fresh = false;
                if let Some(panel) = self.board.panel(*id) {
                    if let Some((t, m)) = panel.terminal().zip(sub.panel_mirror(nid, pid)) {
                        let sb = (t.scrollback(), t.history_size());
                        if let Some(e) =
                            Config::should_request_scrollback_page(sb, (m.epoch(), m.base_line_no()), *paged)
                        {
                            *paged = Some(e);
                            pages.push((nid.clone(), pid.clone(), e.0, e.1));
                        }
                    } else if is_browser_mirror {
                        let focused = self.board.focused == Some(*id) || full;
                        let (w, h) = quantized_watch_size(root_rect.or(det_rect), 1_920, 1_200);
                        let rates = self
                            .panel_render_caches
                            .browser_ui_state
                            .get(id)
                            .map(|state| state.mirror.picture_quality())
                            .unwrap_or_default()
                            .watch_rates(focused);
                        next_br.push(horizon_core::sync::SyncBrowserWatchTarget {
                            node_id: nid.clone(),
                            panel_id: pid.clone(),
                            max_width: w,
                            max_height: h,
                            max_fps: rates.max_fps,
                            quality: rates.quality,
                            preferred_format: horizon_core::sync::SyncBrowserFrameFormat::Jpeg as i32,
                            key_frame_epoch: 0,
                        });
                    } else if is_device_mirror {
                        let focused = self.board.focused == Some(*id) || full;
                        let (w, h) = quantized_watch_size(root_rect.or(det_rect), 3_840, 2_160);
                        next_dev.push(horizon_core::sync::SyncDeviceWatchTarget {
                            node_id: nid.clone(),
                            panel_id: pid.clone(),
                            max_width: w,
                            max_height: h,
                            max_fps: if focused { 10 } else { 4 },
                            quality: if focused { 75 } else { 55 },
                            preferred_format: horizon_core::sync::SyncDeviceFrameFormat::Jpeg as i32,
                            key_frame_epoch: 0,
                        });
                    }
                }
            }
        }
        apply_sync_subscriptions(
            &mut self.sync,
            &vis_in,
            next_br,
            next_dev,
            self.template_config.features.conversation_view.then_some(next_convo),
        );
        if let Some(sub) = &self.sync.pub_sub.1 {
            for (nid, pid, ep, base) in pages {
                let _ = sub.request_scrollback_page(&nid, &pid, ep, base, 200);
            }
        }
    }
}

fn apply_sync_subscriptions(
    sync: &mut super::SyncController,
    vis_in: &[((String, String), bool, bool)],
    mut next_br: Vec<horizon_core::sync::SyncBrowserWatchTarget>,
    mut next_dev: Vec<horizon_core::sync::SyncDeviceWatchTarget>,
    next_convo: Option<Vec<horizon_core::sync::SyncPanelRef>>,
) {
    let Some(sub) = &sync.pub_sub.1 else { return };
    next_br.sort_by(|a, b| (&a.node_id, &a.panel_id).cmp(&(&b.node_id, &b.panel_id)));
    next_dev.sort_by(|a, b| (&a.node_id, &a.panel_id).cmp(&(&b.node_id, &b.panel_id)));
    let next_vis = Config::compute_visible_sync_panels(vis_in);
    if next_vis != sync.visible {
        sync.visible.clone_from(&next_vis);
        sub.set_visible_panels(next_vis);
    }
    if next_br != sync.browser_watches {
        sync.browser_watches.clone_from(&next_br);
        sub.set_browser_watches(next_br);
    }
    if next_dev != sync.device_watches {
        sync.device_watches.clone_from(&next_dev);
        sub.set_device_watches(next_dev);
    }
    if let Some(mut convo) = next_convo {
        convo.sort_by(|a, b| (&a.node_id, &a.panel_id).cmp(&(&b.node_id, &b.panel_id)));
        if convo != sync.conversation_subs && sub.hub_supports_conversation() {
            sync.conversation_subs.clone_from(&convo);
            sub.set_conversation_subscriptions(convo);
        }
    } else if !sync.conversation_subs.is_empty() {
        sync.conversation_subs.clear();
        sub.set_conversation_subscriptions(Vec::new());
    }
}

fn quantized_watch_size(rect: Option<Rect>, max_w: u32, max_h: u32) -> (u32, u32) {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    rect.map_or((1_280, 720), |r| {
        let rw = ((r.width().round() as u32).saturating_add(8) / 16) * 16;
        let rh = ((r.height().round() as u32).saturating_add(8) / 16) * 16;
        (rw.clamp(160, max_w), rh.clamp(120, max_h))
    })
}
