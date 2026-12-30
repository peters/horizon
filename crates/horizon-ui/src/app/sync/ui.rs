//! Shared Device Sync UI models, toolbar/popover entry points, panel chips, and mirror polling.

pub(super) mod banners;
pub(super) mod chip;
pub(super) mod health;
mod health_source;
mod latency;
pub(super) mod popover;
pub(super) mod state;
pub(super) mod toolbar;

use std::time::Instant;

use egui::{
    Align2, Color32, Context, CornerRadius, CursorIcon, Frame, Id, Margin, Order, Rect, RichText, Sense, Stroke, Ui,
    Vec2,
};
use horizon_core::sync::{SyncDeviceRole, SyncMode};
use horizon_core::{Config, PanelId, SyncConfig};
use zeroize::Zeroizing;

pub(super) use self::popover::{PairingQrCache, SyncPopoverView};
pub(in crate::app) use self::toolbar::{
    SIMULATED_LINK_REDRAW, ToolbarSyncSlots, format_simulated_link_remaining, reserve_toolbar_sync_slots_with_sim,
};
use super::{CtrlOp, NOTICE_TTL, SUMMARY_POLL, SyncController};
use crate::app::panel_chrome::{
    HeadToolStyle, MirrorItemSlot, TOOL_PAD_X, TOOL_PASSIVE_PAD_X, head_tool_word_color, paint_device_glyph,
    paint_fit_glyph, paint_head_tool, paint_head_tool_truncated,
};
use crate::app::{HorizonApp, util};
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
    pub(in crate::app) fn has_subscriber(&self) -> bool {
        self.pub_sub.1.is_some()
    }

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
    pub(super) watch_pixels_per_point: f32,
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
            watch_pixels_per_point: 1.0,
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
            watch_pixels_per_point: 1.0,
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

pub(in crate::app) fn origin_display_text(chip_text: &str) -> &str {
    chip_text.strip_prefix("On ").unwrap_or(chip_text)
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
    scroll_popover_body_with_bottom_reserve(ui, 0.0, contents);
}

fn scroll_popover_body_with_bottom_reserve(ui: &mut Ui, bottom_reserve: f32, contents: impl FnOnce(&mut Ui)) {
    let mut body = ui.available_rect_before_wrap();
    body.max.y = (util::viewport_local_rect(ui.ctx()).bottom() - 24.0 - bottom_reserve).max(body.top() + 64.0);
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
        row1: Rect,
        boost: f32,
        origin_slot: Option<MirrorItemSlot>,
        fit_slot: Option<MirrorItemSlot>,
    ) {
        let Some((_, chip_text, online)) = self.sync.origins.get(&id).cloned() else {
            return;
        };
        if let Some(slot) = origin_slot {
            let display = origin_display_text(&chip_text);
            let resp = ui.interact(
                slot.rect,
                ui.make_persistent_id(("sync_origin_label", id.0)),
                Sense::hover(),
            );
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, chip_text.as_str()));
            if resp.hovered() {
                resp.on_hover_text(chip_text.as_str());
            }
            let glyph_color = if online { theme::FG_SOFT() } else { theme::FG_DIM() };
            paint_head_tool_truncated(
                &ui.painter_at(row1),
                slot.rect,
                HeadToolStyle {
                    scale: boost,
                    pad_x: TOOL_PASSIVE_PAD_X,
                    show_word: slot.show_word,
                    bg_fill: None,
                    focused: false,
                    glyph_color,
                    word_color: theme::FG_SOFT(),
                },
                Some(display),
                paint_device_glyph,
            );
        }
        if let Some(slot) = fit_slot {
            self.paint_sync_fit_chip(ui, id, row1, boost, slot, online);
        }
    }

    fn paint_sync_fit_chip(
        &mut self,
        ui: &mut Ui,
        id: PanelId,
        bar: Rect,
        boost: f32,
        slot: MirrorItemSlot,
        online: bool,
    ) {
        let is_terminal = self.board.panel(id).is_some_and(|panel| panel.terminal().is_some());
        if !online || !is_terminal || self.template_config.sync.effective_device_role() != SyncDeviceRole::Full {
            return;
        }
        let fitted = self.sync.is_away_panel_fitted(id);
        let fit_label = if fitted { "Fitted" } else { "Fit" };
        let fit_resp = ui
            .interact(slot.rect, ui.make_persistent_id(("sync_fit_btn", id.0)), Sense::click())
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
        let hovered = fit_resp.hovered();
        let glyph_color = if fitted {
            theme::ACCENT()
        } else if hovered {
            theme::FG()
        } else {
            theme::FG_SOFT()
        };
        let word_color = if fitted {
            head_tool_word_color(theme::ACCENT())
        } else if hovered {
            theme::FG()
        } else {
            theme::FG_SOFT()
        };
        let bg_fill = hovered.then(|| theme::blend(theme::PANEL_BG_ALT(), theme::FG(), 0.08));
        paint_head_tool(
            &ui.painter_at(bar),
            slot.rect,
            HeadToolStyle {
                scale: boost,
                pad_x: TOOL_PAD_X,
                show_word: slot.show_word,
                bg_fill,
                focused: fit_resp.has_focus(),
                glyph_color,
                word_color,
            },
            Some(fit_label),
            paint_fit_glyph,
        );
        if fit_resp.clicked() {
            self.toggle_sync_panel_fit(ui.ctx(), id);
        }
    }

    pub(in crate::app) fn render_sync_notice(&mut self, ctx: &Context) {
        let (message, success) = if let Some((notice, _)) = &self.sync.notice {
            (notice.clone(), false)
        } else if let Some(name) = self.paired_home_name() {
            (format!("Connected to {name}"), true)
        } else {
            return;
        };
        let root = ctx.viewport_id() == egui::ViewportId::ROOT;
        if root && self.sync.flags[3] && (success || self.sync.draft.popover_view == SyncPopoverView::ConnectHome) {
            return;
        }
        let bounds = if root {
            self.canvas_rect(ctx)
        } else {
            util::viewport_local_rect(ctx)
        };
        let mut dismiss = false;
        let color = if success {
            theme::PALETTE_GREEN()
        } else {
            theme::PALETTE_YELLOW()
        };
        egui::Area::new(Id::unique("sync_input_notice"))
            .order(Order::Foreground)
            .anchor(Align2::CENTER_TOP, Vec2::new(0.0, 10.0))
            .constrain_to(bounds)
            .show(ctx, |ui| {
                let fill = if success {
                    theme::blend(theme::BG_ELEVATED(), color, 0.10)
                } else {
                    theme::BG_ELEVATED()
                };
                Frame::new()
                    .fill(fill)
                    .corner_radius(CornerRadius::same(10))
                    .stroke(Stroke::new(1.0, theme::alpha(color, 148)))
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let label = if success {
                                let color = theme::blend(color, theme::FG(), 0.18);
                                ui.label(RichText::new("✓").size(15.0).strong().color(color));
                                RichText::new(message).size(13.0).strong().color(color)
                            } else {
                                let (dot_r, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                                ui.painter().circle_filled(dot_r.center(), 3.5, color);
                                RichText::new(message).size(12.0).color(theme::FG())
                            };
                            ui.scope(|ui| {
                                // Leave room for the icon, padding and Dismiss even on a narrow board.
                                ui.set_max_width((bounds.width() - 150.0).clamp(64.0, 480.0));
                                ui.add(egui::Label::new(label).wrap());
                            });
                            dismiss = ui.small_button("Dismiss").clicked();
                        });
                    });
            });
        if dismiss {
            if success {
                self.sync.away.confirmation = None;
            } else {
                self.sync.notice = None;
            }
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
                self.sync.cfg_gen.1 = Some(next.sync_runtime_fingerprint());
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
        let popover_open = self.sync.flags[3];
        let (l_err, recs, sum_opt) = {
            let Some(sub) = &self.sync.pub_sub.1 else { return false };
            sub.sync_health_wakes(popover_open, || {
                let wake_ctx = ctx.clone();
                std::sync::Arc::new(move || wake_ctx.request_repaint())
            });
            let s_opt = if due { sub.board_summary() } else { None };
            (sub.last_input_error(), sub.input_records(), s_opt)
        };
        let (p_err, seen) = (&mut self.sync.inputs.0, &mut self.sync.inputs.1);
        if let Some(t) = Config::collect_input_failure_notice(l_err.as_deref(), p_err, &recs, seen) {
            self.sync.notice = Some((t, now + NOTICE_TTL));
        }
        let mut changed = self.reconcile_away_fit_outcomes(&recs);
        changed |= self.drive_mirror_engine_switches(&recs, now);
        changed |= self.reconcile_away_model_switches(&recs, now);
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
        self.sync.draft.watch_pixels_per_point = sanitize_watch_scale(ctx.pixels_per_point());
        self.sync_visible_and_paged_mirrors();
        changed
    }

    pub(in crate::app) fn sync_visible_and_paged_mirrors(&mut self) {
        let Some(sub) = &self.sync.pub_sub.1 else { return };
        let watch_scale = sanitize_watch_scale(self.sync.draft.watch_pixels_per_point);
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
            let root_rect = root_panel_watch_rect(&self.panel_screen_rects, self.fullscreen_panel, *id);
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
            let direct = panel
                .and_then(horizon_core::Panel::device)
                .and_then(horizon_core::DevicePanelState::sync_mirror)
                .filter(|mirror| mirror.direct_view() != horizon_core::DirectView::Relayed);
            if let Some(mirror) = direct
                && !drawn
            {
                mirror.close_direct_view();
            }
            let open_here = direct.is_none_or(|mirror| {
                matches!(
                    mirror.direct_view(),
                    horizon_core::DirectView::Open | horizon_core::DirectView::TakeOver
                )
            });
            if drawn {
                *fresh = false;
                if let Some(panel) = self.board.panel(*id) {
                    if let Some((t, floor)) = panel
                        .terminal()
                        .and_then(|t| sub.panel_mirror_floor(nid, pid).map(|floor| (t, floor)))
                    {
                        let sb = (t.scrollback(), t.history_size());
                        if let Some(e) = Config::should_request_scrollback_page(sb, floor, *paged) {
                            *paged = Some(e);
                            pages.push((nid.clone(), pid.clone(), e.0, e.1));
                        }
                    } else if is_browser_mirror {
                        let focused = self.board.focused == Some(*id) || full;
                        let (w, h) = quantized_watch_size(root_rect.or(det_rect), watch_scale, 1_920, 1_200);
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
                    } else if is_device_mirror && open_here {
                        let focused = self.board.focused == Some(*id) || full;
                        let (w, h) = quantized_watch_size(root_rect.or(det_rect), watch_scale, 3_840, 2_160);
                        next_dev.push(horizon_core::sync::SyncDeviceWatchTarget {
                            node_id: nid.clone(),
                            panel_id: pid.clone(),
                            max_width: w,
                            max_height: h,
                            max_fps: device_watch_fps(pid, focused, self.template_config.sync.device_mirror.max_fps),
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

fn root_panel_watch_rect(
    rects: &std::collections::HashMap<PanelId, Rect>,
    fullscreen_panel: Option<PanelId>,
    id: PanelId,
) -> Option<Rect> {
    fullscreen_panel
        .is_none_or(|fs| fs == id)
        .then(|| rects.get(&id).copied())
        .flatten()
}

fn device_watch_fps(panel: &str, focused: bool, max_fps: u32) -> u32 {
    use horizon_core::sync::home_settings::{MAX_DEVICE_H264_FPS, MIN_DEVICE_FPS};
    if horizon_core::sync::is_direct_desktop_id(panel) {
        max_fps.clamp(MIN_DEVICE_FPS, if focused { MAX_DEVICE_H264_FPS } else { 4 })
    } else if focused {
        10
    } else {
        4
    }
}

fn sanitize_watch_scale(pixels_per_point: f32) -> f32 {
    if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
        pixels_per_point.clamp(1.0, 4.0)
    } else {
        1.0
    }
}

fn quantized_watch_size(rect: Option<Rect>, pixels_per_point: f32, max_w: u32, max_h: u32) -> (u32, u32) {
    let scale = sanitize_watch_scale(pixels_per_point);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    rect.map_or((1_280, 720), |r| {
        let width = if r.width().is_finite() {
            (r.width() * scale).round().max(0.0) as u32
        } else {
            0
        };
        let height = if r.height().is_finite() {
            (r.height() * scale).round().max(0.0) as u32
        } else {
            0
        };
        let rw = (width.saturating_add(8) / 16) * 16;
        let rh = (height.saturating_add(8) / 16) * 16;
        (rw.clamp(160, max_w), rh.clamp(120, max_h))
    })
}

#[cfg(test)]
mod tests {
    use horizon_core::sync::{
        SyncDevicePanelMeta, SyncDeviceRole, SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig,
    };
    use horizon_core::{DevicePanelState, Panel, PanelContent, PanelId, PanelKind};

    use super::*;
    use crate::app::test_support::test_app;
    use crate::test_egui::DiscardTextures;

    #[test]
    fn sync_direct_desktop_watch_uses_the_configured_limit_without_raising_relay_rates() {
        let direct = "desktop-direct-11111111-1111-4111-8111-111111111111";
        assert_eq!(device_watch_fps(direct, true, 30), 30);
        assert_eq!(device_watch_fps(direct, true, 90), 60);
        assert_eq!(device_watch_fps(direct, false, 60), 4);
        assert_eq!(device_watch_fps(direct, false, 2), 2);
        for id in [
            "vnc",
            "desktop-stream-screen",
            "desktop-stream-11111111-1111-4111-8111-111111111111",
        ] {
            assert_eq!(device_watch_fps(id, true, 60), 10);
            assert_eq!(device_watch_fps(id, false, 60), 4);
        }
    }

    #[test]
    fn quantized_watch_size_scales_by_pixels_per_point_and_clamps_to_bounds() {
        let rect = Some(Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(800.0, 496.0)));
        assert_eq!(quantized_watch_size(rect, 1.0, 3_840, 2_160), (800, 496));
        assert_eq!(quantized_watch_size(rect, 2.0, 3_840, 2_160), (1_600, 992));
        assert_eq!(quantized_watch_size(rect, 1.5, 3_840, 2_160), (1_200, 752));

        // Large HiDPI fullscreen clamps to protocol caps cleanly.
        let large = Some(Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(2_560.0, 1_440.0)));
        assert_eq!(quantized_watch_size(large, 2.0, 3_840, 2_160), (3_840, 2_160));
        assert_eq!(quantized_watch_size(large, 2.0, 1_920, 1_200), (1_920, 1_200));

        // Invalid or non-positive scale falls back safely to 1.0.
        assert_eq!(quantized_watch_size(rect, 0.0, 3_840, 2_160), (800, 496));
        assert_eq!(quantized_watch_size(rect, f32::NAN, 3_840, 2_160), (800, 496));
        assert_eq!(quantized_watch_size(None, 2.0, 3_840, 2_160), (1_280, 720));
    }

    #[test]
    fn fullscreen_render_updates_panel_screen_rects_and_hidpi_device_watch_resolution() {
        let (tmp, mut app) = test_app();
        let sub_cfg = SyncSubscriberConfig::new(
            "ws://127.0.0.1:9/sync",
            SyncSubscriberAuth::bearer("tok_0123456789abcdef0123456789abcdef"),
            tmp.path().join("hidpi-watch.db"),
            "away-hidpi",
            "Away",
            SyncDeviceRole::Full,
        );
        app.sync.pub_sub.1 = Some(SyncSubscriber::start(sub_cfg).expect("sub"));

        let ws_id = app.board.create_workspace_at("Lab", [0.0, 0.0]);
        let (dev_fs, _mirror_fs) = DevicePanelState::synced_mirror(
            Some(&SyncDevicePanelMeta {
                framebuffer_width: 2_560,
                framebuffer_height: 1_440,
                connected: true,
                desktop_name: "Desktop".into(),
                desktop_control: false,
                view_only: false,
            }),
            SyncDeviceRole::Full,
        );
        let (dev_bg, _mirror_bg) = DevicePanelState::synced_mirror(None, SyncDeviceRole::Full);
        let fs_id = PanelId(9_001);
        let bg_id = PanelId(9_002);
        app.board.panels.push(Panel::from_content(
            fs_id,
            ws_id,
            PanelKind::Device,
            PanelContent::Device(dev_fs),
        ));
        app.board.panels.push(Panel::from_content(
            bg_id,
            ws_id,
            PanelKind::Device,
            PanelContent::Device(dev_bg),
        ));
        app.board.workspace_mut(ws_id).expect("ws").add_panel(fs_id);
        app.board.workspace_mut(ws_id).expect("ws").add_panel(bg_id);
        app.sync
            .panels
            .insert(("home".into(), "dev-fs".into()), (fs_id, false, None));
        app.sync
            .panels
            .insert(("home".into(), "dev-bg".into()), (bg_id, false, None));

        // Seed stale small canvas rects before entering fullscreen.
        app.panel_screen_rects
            .insert(fs_id, Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(400.0, 300.0)));
        app.panel_screen_rects
            .insert(bg_id, Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(400.0, 300.0)));
        app.fullscreen_panel = Some(fs_id);

        let ctx = Context::default();
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(1_280.0, 720.0))),
            ..Default::default()
        };
        raw.viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(2.0);
        let _ = ctx
            .run_ui(raw, |ui| {
                app.render_fullscreen_panel(ui, true);
            })
            .discard_textures();

        // Fullscreen rendering must replace stale canvas rects with only the fullscreen panel's rect.
        assert_eq!(app.panel_screen_rects.len(), 1);
        let fs_rect = app.panel_screen_rects.get(&fs_id).copied().expect("fullscreen rect");
        assert!((fs_rect.width() - 1_280.0).abs() < 1.0);
        assert!((fs_rect.height() - 720.0).abs() < 1.0);

        // With 2x HiDPI scale, the watch target must request native 2560x1440 (not 1280x720 or stale 400x300).
        app.sync.draft.watch_pixels_per_point = sanitize_watch_scale(ctx.pixels_per_point());
        app.sync_visible_and_paged_mirrors();
        assert_eq!(app.sync.device_watches.len(), 1);
        assert_eq!(app.sync.device_watches[0].panel_id, "dev-fs");
        assert_eq!(
            (
                app.sync.device_watches[0].max_width,
                app.sync.device_watches[0].max_height
            ),
            (2_560, 1_440)
        );
    }

    #[test]
    fn sync_direct_desktop_visible_panel_opens_only_after_a_request() {
        const DIRECT: &str = "desktop-direct-11111111-1111-4111-8111-111111111111";
        let (tmp, mut app) = test_app();
        let sub = SyncSubscriber::start(SyncSubscriberConfig::new(
            "ws://127.0.0.1:9/sync",
            SyncSubscriberAuth::bearer("tok_0123456789abcdef0123456789abcdef"),
            tmp.path().join("direct-watch.db"),
            "away-direct",
            "Away",
            SyncDeviceRole::Full,
        ))
        .expect("sub");
        let (device, mirror) = DevicePanelState::synced_mirror(None, SyncDeviceRole::Full);
        sub.register_device_mirror("home", DIRECT, &mirror);
        app.sync.pub_sub.1 = Some(sub);
        let ws_id = app.board.create_workspace_at("Lab", [0.0, 0.0]);
        let id = PanelId(9_003);
        app.board.panels.push(Panel::from_content(
            id,
            ws_id,
            PanelKind::Device,
            PanelContent::Device(device),
        ));
        app.board.workspace_mut(ws_id).expect("ws").add_panel(id);
        app.sync
            .panels
            .insert(("home".into(), DIRECT.into()), (id, false, None));
        let rect = Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(400.0, 300.0));
        app.panel_screen_rects.insert(id, rect);
        app.board.focus(id);

        app.sync_visible_and_paged_mirrors();
        assert!(app.sync.device_watches.is_empty());
        mirror.open_direct_view();
        app.sync_visible_and_paged_mirrors();
        assert_eq!(app.sync.device_watches.len(), 1);

        app.panel_screen_rects.clear();
        app.sync_visible_and_paged_mirrors();
        assert!(app.sync.device_watches.is_empty());
        app.panel_screen_rects.insert(id, rect);
        app.sync_visible_and_paged_mirrors();
        assert!(app.sync.device_watches.is_empty());
    }
}
