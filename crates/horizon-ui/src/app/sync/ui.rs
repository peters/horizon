//! Toolbar Sync pill, device status & pairing popover, `On <device>` panel chips, and input notices.

use std::time::Instant;

use egui::{
    Align, Align2, Color32, Context, CornerRadius, CursorIcon, FontId, Frame, Id, Key, Label, Layout, Margin, Order,
    Pos2, Rect, RichText, Sense, Stroke, StrokeKind, TextEdit, Ui, Vec2,
};
use horizon_core::sync::SyncDeviceRole;
use horizon_core::{Config, PanelId, SyncConfig};
use zeroize::Zeroizing;

use super::{CtrlOp, NOTICE_TTL, RemoteRestartAnchor, SUMMARY_POLL, SyncController};
use crate::app::root_chrome::{ROOT_TOOLBAR_BUTTON_GAP, ROOT_TOOLBAR_BUTTON_HEIGHT, RootToolbarLayout};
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

pub(in crate::app) const ROOT_TOOLBAR_SYNC_WIDTH: f32 = 104.0;
const CLUSTER_GAP: f32 = 12.0;
const BRAND_COMPACT_WIDTH: f32 = 72.0;
const SEARCH_MIN_WIDTH: f32 = 180.0;
const SEARCH_MAX_WIDTH: f32 = 420.0;
const POPOVER_WIDTH: f32 = 352.0;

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
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct SyncStatusInput<'a> {
    pub busy: bool,
    pub configured: bool,
    pub online: bool,
    pub live_nodes: usize,
    pub has_rows: bool,
    pub error: Option<&'a str>,
}

pub(super) fn toolbar_sync_presentation(input: SyncStatusInput<'_>) -> (SyncVisualState, String) {
    if input.busy {
        (SyncVisualState::Connecting, "Sync…".into())
    } else if input.configured && input.error.is_some() {
        (SyncVisualState::Error, "Sync · Error".into())
    } else if input.online {
        let label = if input.live_nodes > 0 {
            format!("Sync · {}", input.live_nodes)
        } else {
            "Sync · Live".into()
        };
        (SyncVisualState::Online, label)
    } else if input.has_rows {
        (SyncVisualState::Offline, "Sync · Off".into())
    } else {
        (SyncVisualState::Offline, "Sync".into())
    }
}

pub(super) fn popover_sync_status(input: SyncStatusInput<'_>) -> (SyncVisualState, &'static str) {
    if input.busy {
        (SyncVisualState::Connecting, "Connecting…")
    } else if input.configured && input.error.is_some() {
        (SyncVisualState::Error, "Error")
    } else if input.online {
        (SyncVisualState::Online, "Connected")
    } else {
        (SyncVisualState::Offline, "Offline")
    }
}

fn sync_state_color(state: SyncVisualState) -> Color32 {
    match state {
        SyncVisualState::Connecting => theme::PALETTE_YELLOW(),
        SyncVisualState::Error => theme::PALETTE_RED(),
        SyncVisualState::Online => theme::PALETTE_GREEN(),
        SyncVisualState::Offline => theme::FG_DIM(),
    }
}

pub(in crate::app) fn reserve_toolbar_sync_slot(viewport: Rect, layout: &mut RootToolbarLayout) -> Rect {
    let sync_left = layout.actions_rect.min.x - ROOT_TOOLBAR_BUTTON_GAP - ROOT_TOOLBAR_SYNC_WIDTH;
    let size = Vec2::new(ROOT_TOOLBAR_SYNC_WIDTH, ROOT_TOOLBAR_BUTTON_HEIGHT);
    let sync_rect = Rect::from_min_size(Pos2::new(sync_left, layout.actions_rect.min.y), size);
    let (mut left_b, right_b) = (layout.brand_rect.max.x + CLUSTER_GAP, sync_rect.min.x - CLUSTER_GAP);
    if right_b - left_b < SEARCH_MIN_WIDTH && layout.show_tagline {
        layout.show_tagline = false;
        layout.brand_rect.max.x = layout.brand_rect.min.x + BRAND_COMPACT_WIDTH;
        left_b = layout.brand_rect.max.x + CLUSTER_GAP;
    }
    let avail = (right_b - left_b).max(0.0);
    let width = avail.min(SEARCH_MAX_WIDTH);
    let center = Pos2::new(left_b + avail * 0.5, viewport.min.y + TOOLBAR_HEIGHT * 0.5);
    layout.search_rect = Rect::from_center_size(center, Vec2::new(width, TOOLBAR_HEIGHT - 14.0));
    sync_rect
}

impl HorizonApp {
    pub(in crate::app) fn sync_toolbar_visible(&self) -> bool {
        self.template_config.sync.effective_enabled() || self.sync.has_active_runtime() || self.sync.flags[3]
    }

    pub(in crate::app) fn render_toolbar_sync_item(&mut self, ui: &mut Ui, rect: Rect) {
        let (local_nid, _, _) = self.template_config.sync.effective_identity();
        let rows = Config::sync_node_rows(self.sync.cached_summary.as_ref(), &local_nid);
        let live_n = rows.iter().filter(|r| r.1).count();
        let configured = !self.template_config.sync.effective_hub_url().is_empty() || self.sync.has_active_runtime();
        let active_err = self.sync.active_error();
        let (state, label) = toolbar_sync_presentation(SyncStatusInput {
            busy: self.sync.flags[0],
            configured,
            online: self.sync.is_online(),
            live_nodes: live_n,
            has_rows: !rows.is_empty(),
            error: active_err.as_deref(),
        });
        let dot_color = sync_state_color(state);

        let resp = ui.interact(rect, Id::unique("toolbar_sync_btn"), Sense::click());
        let mut response = resp.on_hover_cursor(CursorIcon::PointingHand);
        if configured && let Some(err) = active_err.as_deref() {
            response = response.on_hover_text(format!("Device Sync error: {err}"));
        }
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Device Sync"));
        let active = self.sync.flags[3];
        let fill = if active {
            theme::alpha(theme::ACCENT(), 40)
        } else if response.hovered() || response.has_focus() {
            theme::blend(theme::PANEL_BG_ALT(), theme::FG(), 0.08)
        } else {
            theme::PANEL_BG_ALT()
        };
        let b_base = if active {
            theme::ACCENT()
        } else if state == SyncVisualState::Error {
            theme::PALETTE_RED()
        } else {
            theme::BORDER_SUBTLE()
        };
        let stroke = Stroke::new(1.0, theme::alpha(b_base, 210));
        let p = ui.painter();
        p.rect_filled(rect, CornerRadius::same(10), fill);
        p.rect_stroke(rect, CornerRadius::same(10), stroke, StrokeKind::Inside);
        p.circle_filled(Pos2::new(rect.min.x + 12.0, rect.center().y), 3.5, dot_color);
        let fg = [theme::FG_SOFT(), theme::ACCENT()][usize::from(active)];
        let txt_pos = Pos2::new(rect.min.x + 21.0, rect.center().y);
        p.text(txt_pos, Align2::LEFT_CENTER, label, FontId::proportional(11.5), fg);
        if response.clicked() {
            self.sync.flags[3] = !active;
            if !active && !self.sync.flags[4] {
                self.sync.draft = SyncDraft::from_config(&self.template_config);
            }
        }
    }

    pub(in crate::app) fn render_sync_popover(&mut self, ctx: &Context) {
        if !self.sync.flags[3] {
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.sync.flags[3] = false;
            return;
        }
        let vp = util::viewport_local_rect(ctx);
        let anchor_x = (vp.max.x - POPOVER_WIDTH - 14.0).max(vp.min.x + 12.0);
        let anchor = Pos2::new(anchor_x, vp.min.y + TOOLBAR_HEIGHT + 6.0);
        let (local_nid, _, _) = self.template_config.sync.effective_identity();
        let rows = Config::sync_node_rows(self.sync.cached_summary.as_ref(), &local_nid);
        let dismissed_rows = self.sync.dismissed_mirror_rows();
        let configured = !self.template_config.sync.effective_hub_url().is_empty() || self.sync.has_active_runtime();
        let active_err = self.sync.active_error();
        let (mut do_connect, mut do_unpair) = (false, false);
        let mut reopen_one: Option<(String, String)> = None;
        let mut reopen_all = false;

        egui::Area::new(Id::unique("sync_popover_area"))
            .order(Order::Tooltip)
            .fixed_pos(anchor)
            .show(ctx, |ui| {
                let b_str = Stroke::new(1.0, theme::BORDER_STRONG());
                let card = Frame::new()
                    .fill(theme::PANEL_BG())
                    .corner_radius(CornerRadius::same(12));
                card.stroke(b_str).inner_margin(Margin::same(14)).show(ui, |ui| {
                    ui.set_width(POPOVER_WIDTH - 28.0);
                    ui.spacing_mut().item_spacing.y = 8.0;
                    self.render_popover_header(ui, configured, active_err.as_deref());
                    if let Some(err) = active_err.as_deref() {
                        render_error_banner(ui, err);
                    }
                    render_node_list(ui, &rows);
                    if !dismissed_rows.is_empty() {
                        ui.separator();
                        render_dismissed_mirrors_section(ui, &dismissed_rows, &mut reopen_one, &mut reopen_all);
                    }
                    ui.separator();
                    self.render_pairing_form(ui, &mut do_connect, &mut do_unpair);
                });
            });

        if reopen_all {
            self.reopen_all_dismissed_mirrors(ctx);
        } else if let Some((nid, pid)) = reopen_one {
            self.reopen_dismissed_mirror(&nid, &pid, ctx);
        }
        if do_connect {
            self.apply_sync_draft_and_connect(ctx);
        } else if do_unpair {
            self.sync.dispatch_unpair(&mut self.board, ctx);
        }
    }

    fn render_popover_header(&mut self, ui: &mut Ui, configured: bool, active_err: Option<&str>) {
        let (state, st_txt) = popover_sync_status(SyncStatusInput {
            busy: self.sync.flags[0],
            configured,
            online: self.sync.is_online(),
            live_nodes: 0,
            has_rows: false,
            error: active_err,
        });
        let st_col = sync_state_color(state);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Device Sync").size(13.5).strong().color(theme::FG()));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button("Close").clicked() {
                    self.sync.flags[3] = false;
                }
                paint_inline_pill(ui, st_txt, st_col);
            });
        });
    }

    fn render_pairing_form(&mut self, ui: &mut Ui, do_connect: &mut bool, do_unpair: &mut bool) {
        let sec = RichText::new("Hub & Pairing").size(11.0).strong();
        ui.label(sec.color(theme::FG_DIM()));
        ui.label(RichText::new("Hub URL").size(11.0).color(theme::FG_SOFT()));
        let u_ed = TextEdit::singleline(&mut self.sync.draft.hub_url).hint_text("ws://127.0.0.1:8787/sync");
        ui.add(u_ed.desired_width(f32::INFINITY));
        ui.label(RichText::new("Device name").size(11.0).color(theme::FG_SOFT()));
        let n_ed = TextEdit::singleline(&mut self.sync.draft.display_name).hint_text("Workstation");
        ui.add(n_ed.desired_width(f32::INFINITY));
        let (default_node, default_device, _) = self.template_config.sync.effective_identity();
        render_identity_fields(ui, &mut self.sync.draft, &default_node, &default_device);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Role:").size(11.0).color(theme::FG_SOFT()));
            let roles = [
                (SyncDeviceRole::Full, "Full access"),
                (SyncDeviceRole::ViewAndApprove, "View & approve"),
            ];
            for (role, lbl) in roles {
                if ui.selectable_label(self.sync.draft.role == role, lbl).clicked() {
                    self.sync.draft.role = role;
                }
            }
        });
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.sync.draft.publish_local, "Publish local");
            ui.checkbox(&mut self.sync.draft.subscribe_remote, "Mirror remote");
        });
        let c_lbl = RichText::new("Single-use pairing code").size(11.0);
        ui.label(c_lbl.color(theme::FG_SOFT()));
        let saved = self.sync.flags[1];
        let hint = [
            "Paste single-use pairing code",
            "Paired token saved (new code re-pairs)",
        ][usize::from(saved)];
        let c_ed = TextEdit::singleline(&mut *self.sync.draft.pairing_code).hint_text(hint);
        ui.add(c_ed.desired_width(f32::INFINITY));
        ui.horizontal(|ui| {
            let has_c = !self.sync.draft.pairing_code.trim().is_empty();
            let lbl = ["Save & Reconnect", "Pair & Connect"][usize::from(has_c)];
            let b_txt = RichText::new(lbl).color(theme::BG()).strong();
            let primary = egui::Button::new(b_txt)
                .fill(theme::ACCENT())
                .corner_radius(CornerRadius::same(8));
            if ui.add_enabled(!self.sync.flags[0], primary).clicked() {
                *do_connect = true;
            }
            if (saved || self.sync.is_online()) && ui.button("Unpair").clicked() {
                *do_unpair = true;
            }
        });
    }

    pub(super) fn apply_sync_draft_and_connect(&mut self, ctx: &Context) {
        let mut cfg = self.template_config.clone();
        cfg.sync.enabled = true;
        cfg.sync.set_device_role(self.sync.draft.role);
        cfg.sync.hub_url = self.sync.draft.hub_url.trim().into();
        cfg.sync.node_id = self.sync.draft.node_id.trim().into();
        cfg.sync.device_id = self.sync.draft.device_id.trim().into();
        cfg.sync.display_name = self.sync.draft.display_name.trim().into();
        cfg.sync.publish_local = self.sync.draft.publish_local;
        cfg.sync.subscribe_remote = self.sync.draft.subscribe_remote;
        if let Err(err) = cfg.sync.validate() {
            self.sync.status_error = Some(err.to_string());
            return;
        }
        let code = self.sync.draft.pairing_code.trim().to_string();
        let pairing = (!code.is_empty()).then(|| Zeroizing::new(code));
        self.sync.draft.pairing_code = Zeroizing::new(String::new());
        self.sync.status_error = None;
        self.template_config = cfg.clone();
        self.settings_io.save_config(self.config_path.clone(), cfg.clone());
        if cfg.sync.effective_hub_url().is_empty() && !self.sync.has_active_runtime() {
            self.sync.cfg_gen.1 = Some(cfg.sync.fingerprint());
            self.sync.draft = SyncDraft::from_config(&cfg);
            return;
        }
        self.sync.dispatch_configure(&cfg, pairing, ctx);
    }

    pub(in crate::app) fn paint_sync_origin_chip(&self, ui: &Ui, id: PanelId, bar: Rect, close: Rect, meter: bool) {
        let Some((_, chip_text, online)) = self.sync.origins.get(&id) else {
            return;
        };
        let controls_left = [close.min.x, close.min.x - 26.0][usize::from(cfg!(target_os = "linux"))];
        let hist_w = [96.0, 56.0][usize::from(cfg!(target_os = "linux") && bar.width() < 380.0)];
        let right = [controls_left - 8.0, controls_left - hist_w - 16.0][usize::from(meter)];
        let tint = [theme::FG_DIM(), theme::PALETTE_GREEN()][usize::from(*online)];
        let fg = [theme::FG_SOFT(), theme::FG()][usize::from(*online)];
        let font = FontId::proportional(10.0);
        let p = ui.painter_at(bar);
        let galley = p.layout_no_wrap(chip_text.clone(), font.clone(), fg);
        let left = (right - (galley.size().x + 22.0)).max(bar.min.x + 64.0);
        if right <= left + 20.0 {
            return;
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
            chip_text,
            font,
            fg,
        );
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
        let allow_publish = cfg.sync.publish_local && cfg.sync.device_role() == SyncDeviceRole::Full;
        let has_grant = self
            .sync
            .pub_sub
            .1
            .as_ref()
            .and_then(horizon_core::sync::SyncSubscriber::has_node_publish_grant);
        let redeemed = (!self.sync.flags[2]).then(|| self.sync.pub_sub.1.as_ref()?.redeemed_bearer_token());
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
        let mut changed = false;
        if let Some(sum) = sum_opt {
            self.sync.cursors.2 = Some(now);
            changed = self.sync.reconcile(cfg, &sum, &mut self.board, &self.output_wake);
            self.sync.cached_summary = Some(sum);
            self.restore_remote_restart_anchor(ctx);
        }
        self.sync_visible_and_paged_mirrors();
        changed
    }

    pub(super) fn capture_remote_restart_anchor(&mut self) {
        let Some(active_ws) = self.board.active_workspace else {
            return;
        };
        let Some(((node_id, ws_id), _)) = self.sync.ws_map.iter().find(|(_, id)| **id == active_ws) else {
            return;
        };
        let Some(ws) = self.board.workspace(active_ws) else {
            return;
        };
        self.sync.remote_restart_anchor = Some(RemoteRestartAnchor {
            node_id: node_id.clone(),
            workspace_id: ws_id.clone(),
            workspace_name: ws.name.clone(),
            camera: self.canvas_view,
            pending_restore: false,
        });
    }

    pub(super) fn restore_remote_restart_anchor(&mut self, ctx: &Context) {
        let Some(anchor) = self.sync.remote_restart_anchor.clone() else {
            return;
        };
        let node_has_ws = self
            .sync
            .ws_map
            .iter()
            .any(|((nid, _), id)| nid == &anchor.node_id && self.board.workspace(*id).is_some());
        if !node_has_ws {
            if let Some(a) = &mut self.sync.remote_restart_anchor {
                a.pending_restore = true;
            }
            return;
        }
        let active_is_on_node = self.board.active_workspace.is_some_and(|ws_id| {
            self.board.workspace(ws_id).is_some()
                && self
                    .sync
                    .ws_map
                    .iter()
                    .any(|((nid, _), id)| *id == ws_id && nid == &anchor.node_id)
        });
        if !anchor.pending_restore && active_is_on_node {
            if let Some(active_ws) = self.board.active_workspace
                && !self.remote_workspace_intersects_viewport(ctx, active_ws)
            {
                let _ = self.align_initial_view_to_workspace(ctx, active_ws);
            }
            self.capture_remote_restart_anchor();
            return;
        }
        let target_ws = self
            .sync
            .ws_map
            .get(&(anchor.node_id.clone(), anchor.workspace_id.clone()))
            .copied()
            .filter(|id| self.board.workspace(*id).is_some())
            .or_else(|| {
                self.sync
                    .ws_map
                    .iter()
                    .filter(|((nid, _), _)| nid == &anchor.node_id)
                    .find_map(|(_, &id)| {
                        self.board
                            .workspace(id)
                            .is_some_and(|ws| ws.name == anchor.workspace_name)
                            .then_some(id)
                    })
            })
            .or_else(|| {
                self.sync.ws_map.iter().find_map(|((nid, _), &id)| {
                    (nid == &anchor.node_id && self.board.workspace(id).is_some()).then_some(id)
                })
            });
        if let Some(ws_id) = target_ws {
            self.board.active_workspace = Some(ws_id);
            if self
                .board
                .focused
                .is_none_or(|pid| self.board.panel_workspace_id(pid) != Some(ws_id))
            {
                self.board.focused = self.board.workspace(ws_id).and_then(|ws| ws.panels.first().copied());
            }
            self.canvas_view = anchor.camera;
            if !self.remote_workspace_intersects_viewport(ctx, ws_id) {
                let _ = self.align_initial_view_to_workspace(ctx, ws_id);
            }
            self.capture_remote_restart_anchor();
        }
    }

    pub(super) fn remote_workspace_intersects_viewport(
        &self,
        ctx: &Context,
        workspace_id: horizon_core::WorkspaceId,
    ) -> bool {
        let canvas_rect = self.canvas_rect(ctx);
        if !canvas_rect.is_positive() || !canvas_rect.width().is_finite() || !canvas_rect.height().is_finite() {
            return true;
        }
        let Some((pos, size)) = self.workspace_focus_frame(workspace_id) else {
            return false;
        };
        let screen_min = self.canvas_to_screen(canvas_rect, pos);
        let screen_size = self.canvas_size_to_screen(size);
        Rect::from_min_size(screen_min, screen_size).intersects(canvas_rect)
    }

    pub(super) fn reopen_dismissed_mirror(&mut self, node_id: &str, panel_id: &str, ctx: &Context) {
        let key = (node_id.to_string(), panel_id.to_string());
        self.sync.dismissed.remove(&key);
        if let Some(sub) = &self.sync.pub_sub.1 {
            let _ = sub.reopen_panel(node_id, panel_id);
        }
        if let Some(sum) = self.sync.cached_summary.clone() {
            let cfg = self.template_config.clone();
            let _ = self.sync.reconcile(&cfg, &sum, &mut self.board, &self.output_wake);
        }
        if let Some(&(pid, _, _)) = self.sync.panels.get(&key)
            && self.board.panel(pid).is_some()
        {
            self.board.focus(pid);
            self.reveal_panel_visible(ctx, pid);
        }
        ctx.request_repaint();
    }

    pub(super) fn reopen_all_dismissed_mirrors(&mut self, ctx: &Context) {
        self.sync.dismissed.clear();
        if let Some(sub) = &self.sync.pub_sub.1 {
            let _ = sub.reopen_all_panels();
        }
        if let Some(sum) = self.sync.cached_summary.clone() {
            let cfg = self.template_config.clone();
            let _ = self.sync.reconcile(&cfg, &sum, &mut self.board, &self.output_wake);
        }
        ctx.request_repaint();
    }

    pub(super) fn sync_visible_and_paged_mirrors(&mut self) {
        let Some(sub) = &self.sync.pub_sub.1 else { return };
        let (mut vis_in, mut pages, mut next_br) = (Vec::with_capacity(self.sync.panels.len()), Vec::new(), Vec::new());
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
            if is_terminal {
                vis_in.push(((nid.clone(), pid.clone()), drawn, *fresh));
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
                        let rect = root_rect.or(det_rect);
                        let focused = self.board.focused == Some(*id) || full;
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                        let (w, h) = rect.map_or((1_280, 720), |r| {
                            let rw = ((r.width().round() as u32).saturating_add(8) / 16) * 16;
                            let rh = ((r.height().round() as u32).saturating_add(8) / 16) * 16;
                            (rw.clamp(160, 1_920), rh.clamp(120, 1_200))
                        });
                        next_br.push(horizon_core::sync::SyncBrowserWatchTarget {
                            node_id: nid.clone(),
                            panel_id: pid.clone(),
                            max_width: w,
                            max_height: h,
                            max_fps: if focused { 10 } else { 4 },
                            quality: if focused { 75 } else { 55 },
                            preferred_format: horizon_core::sync::SyncBrowserFrameFormat::Jpeg as i32,
                        });
                    }
                }
            }
        }
        next_br.sort_by(|a, b| (&a.node_id, &a.panel_id).cmp(&(&b.node_id, &b.panel_id)));
        let next_vis = Config::compute_visible_sync_panels(&vis_in);
        if next_vis != self.sync.visible {
            self.sync.visible.clone_from(&next_vis);
            sub.set_visible_panels(next_vis);
        }
        if next_br != self.sync.browser_watches {
            self.sync.browser_watches.clone_from(&next_br);
            sub.set_browser_watches(next_br);
        }
        for (nid, pid, ep, base) in pages {
            let _ = sub.request_scrollback_page(&nid, &pid, ep, base, 200);
        }
    }
}

fn render_identity_fields(ui: &mut Ui, draft: &mut SyncDraft, default_node: &str, default_device: &str) {
    let (node_env, dev_env) = SyncConfig::identity_env_overrides();
    ui.label(RichText::new("Node ID").size(11.0).color(theme::FG_SOFT()));
    let nid_ed = TextEdit::singleline(&mut draft.node_id).hint_text(default_node);
    ui.add(nid_ed.desired_width(f32::INFINITY));
    if node_env {
        ui.label(
            RichText::new("Overridden by HORIZON_SYNC_NODE_ID")
                .size(10.0)
                .color(theme::PALETTE_YELLOW()),
        );
    }
    ui.label(RichText::new("Device ID").size(11.0).color(theme::FG_SOFT()));
    let did_ed = TextEdit::singleline(&mut draft.device_id).hint_text(default_device);
    ui.add(did_ed.desired_width(f32::INFINITY));
    if dev_env {
        ui.label(
            RichText::new("Overridden by HORIZON_SYNC_DEVICE_ID")
                .size(10.0)
                .color(theme::PALETTE_YELLOW()),
        );
    }
}

fn render_error_banner(ui: &mut Ui, err: &str) {
    let stroke = Stroke::new(1.0, theme::alpha(theme::PALETTE_RED(), 120));
    Frame::new()
        .fill(theme::alpha(theme::PALETTE_RED(), 22))
        .corner_radius(CornerRadius::same(8))
        .stroke(stroke)
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.add(Label::new(RichText::new(err).size(11.0).color(theme::PALETTE_RED())).wrap());
        });
}

fn render_node_list(ui: &mut Ui, rows: &[(String, bool, usize, bool)]) {
    let hdr = RichText::new("Synced Devices").size(11.0).strong();
    ui.label(hdr.color(theme::FG_DIM()));
    if rows.is_empty() {
        ui.label(
            RichText::new("No synced devices reported yet.")
                .size(11.5)
                .color(theme::FG_DIM()),
        );
        return;
    }
    for (display_name, online, panel_count, is_local) in rows {
        let tint = [theme::FG_DIM(), theme::PALETTE_GREEN()][usize::from(*online)];
        let st = ["Offline", "Online"][usize::from(*online)];
        let pw = match *panel_count {
            1 => "1 panel".into(),
            c => format!("{c} panels"),
        };
        let stroke = Stroke::new(1.0, theme::BORDER_SUBTLE());
        let card = Frame::new()
            .fill(theme::BG_ELEVATED())
            .corner_radius(CornerRadius::same(8));
        card.stroke(stroke)
            .inner_margin(Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (dot_r, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                    ui.painter().circle_filled(dot_r.center(), 3.5, tint);
                    let local_t = is_local.then(|| format!("{display_name} (this device)"));
                    let title = local_t.unwrap_or_else(|| display_name.clone());
                    let fg = [theme::FG_SOFT(), theme::FG()][usize::from(*online)];
                    ui.label(RichText::new(title).size(12.0).strong().color(fg));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(format!("{st} · {pw}")).size(11.0).color(tint));
                    });
                });
            });
    }
}

fn render_dismissed_mirrors_section(
    ui: &mut Ui,
    rows: &[DismissedMirrorRow],
    reopen_one: &mut Option<(String, String)>,
    reopen_all: &mut bool,
) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("Dismissed Mirrors ({})", rows.len()))
                .size(11.0)
                .strong()
                .color(theme::FG_DIM()),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.small_button("Reopen all").clicked() {
                *reopen_all = true;
            }
        });
    });
    for row in rows {
        let stroke = Stroke::new(1.0, theme::BORDER_SUBTLE());
        let card = Frame::new()
            .fill(theme::BG_ELEVATED())
            .corner_radius(CornerRadius::same(8));
        card.stroke(stroke)
            .inner_margin(Margin::symmetric(10, 5))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let sub = if row.workspace_name.is_empty() {
                        row.node_name.clone()
                    } else {
                        format!("{} · {}", row.workspace_name, row.node_name)
                    };
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&row.panel_name).size(12.0).strong().color(theme::FG()));
                        ui.label(RichText::new(sub).size(10.5).color(theme::FG_DIM()));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("Reopen").clicked() {
                            *reopen_one = Some((row.node_id.clone(), row.panel_id.clone()));
                        }
                    });
                });
            });
    }
}

fn paint_inline_pill(ui: &mut Ui, text: &str, color: Color32) {
    let font = FontId::proportional(10.5);
    let text_w = ui.painter().layout_no_wrap(text.into(), font.clone(), color).size().x;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(text_w + 18.0, 20.0), Sense::hover());
    let (p, stroke) = (ui.painter(), Stroke::new(1.0, theme::alpha(color, 110)));
    p.rect_filled(rect, CornerRadius::same(6), theme::alpha(color, 28));
    p.rect_stroke(rect, CornerRadius::same(6), stroke, StrokeKind::Inside);
    p.text(rect.center(), Align2::CENTER_CENTER, text, font, color);
}
