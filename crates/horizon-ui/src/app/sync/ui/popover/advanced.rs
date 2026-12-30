//! Separate-hub **Advanced setup** Device Sync popover form, node list, and dismissed mirrors.

use egui::{
    Align, Context, CornerRadius, Frame, Id, Layout, Margin, Order, Pos2, RichText, Sense, Stroke, StrokeKind,
    TextEdit, Ui, Vec2,
};
use horizon_core::sync::SyncDeviceRole;
use horizon_core::{Config, SyncConfig};
use zeroize::Zeroizing;

use super::{GUIDED_POPOVER_WIDTH, POPOVER_WIDTH, SyncPopoverView};
use crate::app::sync::ui::banners::{
    SyncBannerAction, render_simulated_link_banner, render_status_pill, render_sync_banner,
};
use crate::app::sync::ui::state::SyncControlState;
use crate::app::sync::ui::{DismissedMirrorRow, SyncDraft, latency, scroll_popover_body};
use crate::app::{HorizonApp, TOOLBAR_HEIGHT, util};
use crate::theme;

pub(super) fn show_advanced_sync_popover(app: &mut HorizonApp, ctx: &Context) {
    let guided = app.template_config.sync.effective_guided_setup();
    let width = if guided { GUIDED_POPOVER_WIDTH } else { POPOVER_WIDTH };
    let vp = util::viewport_local_rect(ctx);
    let anchor = Pos2::new(super::popover_anchor_x(ctx, width), vp.min.y + TOOLBAR_HEIGHT + 6.0);
    let (local_nid, _, _) = app.template_config.sync.effective_identity();
    let rows = Config::sync_node_rows(app.sync.cached_summary.as_ref(), &local_nid);
    let dismissed_rows = app.sync.dismissed_mirror_rows();
    let (control_state, banner) = app.sync_control_state();
    let simulated_link = app.away_simulated_link();
    if simulated_link.is_some() {
        ctx.request_repaint_after(crate::app::sync::ui::toolbar::SIMULATED_LINK_REDRAW);
    }
    let mut actions = AdvancedPopoverActions::default();

    egui::Area::new(Id::unique("sync_popover_area"))
        .order(Order::Tooltip)
        .fixed_pos(anchor)
        .show(ctx, |ui| {
            let (radius, border_stroke) = if guided {
                (
                    CornerRadius::same(14),
                    Stroke::new(1.0, theme::alpha(theme::ACCENT(), 60)),
                )
            } else {
                (CornerRadius::same(12), Stroke::new(1.0, theme::BORDER_STRONG()))
            };
            let card = Frame::new().fill(theme::PANEL_BG()).corner_radius(radius);
            let resp = card
                .stroke(border_stroke)
                .inner_margin(Margin::same(14))
                .show(ui, |ui| {
                    ui.set_width(width - 28.0);
                    ui.spacing_mut().item_spacing.y = 8.0;
                    app.render_advanced_popover_header(ui, &control_state);
                    let latency_data = app
                        .sync
                        .pub_sub
                        .1
                        .as_ref()
                        .filter(|_| !app.sync.is_home_mode_active(&app.template_config))
                        .map(|sub| (sub.hub_latency(), sub.input_latency()));
                    let has_health = app.has_advanced_home_health();
                    let mut details = |ui: &mut Ui| {
                        if let Some(status) = simulated_link
                            && render_simulated_link_banner(ui, status)
                        {
                            actions.stop_sim = true;
                        }
                        if let Some(ref b) = banner
                            && render_sync_banner(ui, b) == SyncBannerAction::Retry
                        {
                            actions.retry = true;
                        }
                        app.render_advanced_home_health(ui);
                        if let Some((history, input_latency)) = &latency_data {
                            latency::show(ui, history, input_latency);
                        }
                        actions.chosen_board = super::board_rows::node_board_rows(app, ui);
                        render_node_list(ui, &rows);
                        if !dismissed_rows.is_empty() {
                            ui.separator();
                            render_dismissed_mirrors_section(
                                ui,
                                &dismissed_rows,
                                &mut actions.reopen_one,
                                &mut actions.reopen_all,
                            );
                        }
                        ui.separator();
                        app.render_pairing_form(ui, &mut actions.connect, &mut actions.unpair);
                    };
                    if latency_data.is_some() || has_health {
                        scroll_popover_body(ui, details);
                    } else {
                        details(ui);
                    }
                });
            if guided {
                ui.painter().rect_stroke(
                    resp.response.rect.expand(1.5),
                    CornerRadius::same(15),
                    Stroke::new(1.5, theme::alpha(theme::ACCENT(), 18)),
                    StrokeKind::Outside,
                );
            }
        });

    apply_advanced_popover_actions(app, ctx, actions);
}

#[derive(Default)]
struct AdvancedPopoverActions {
    connect: bool,
    unpair: bool,
    retry: bool,
    stop_sim: bool,
    reopen_one: Option<(String, String)>,
    reopen_all: bool,
    chosen_board: Option<crate::app::sync::board_mode::BoardViewMode>,
}

fn apply_advanced_popover_actions(app: &mut HorizonApp, ctx: &Context, actions: AdvancedPopoverActions) {
    if actions.stop_sim {
        let _ = app.stop_simulated_link();
        ctx.request_repaint();
    }
    if actions.retry {
        app.retry_sync_connection(ctx);
    }
    if let Some(mode) = actions.chosen_board {
        app.switch_board_view_mode(ctx, mode);
    }
    if actions.reopen_all {
        app.reopen_all_dismissed_mirrors(ctx);
    } else if let Some((nid, pid)) = actions.reopen_one {
        app.reopen_dismissed_mirror(&nid, &pid, ctx);
    }
    if actions.connect {
        app.apply_sync_draft_and_connect(ctx);
    } else if actions.unpair {
        app.sync.dispatch_unpair(&mut app.board, ctx);
    }
}

impl HorizonApp {
    fn render_advanced_popover_header(&mut self, ui: &mut Ui, state: &SyncControlState) {
        let pill_label = state.popover_pill_label();
        let visual = state.visual_state();
        ui.horizontal(|ui| {
            if self.template_config.sync.effective_guided_setup()
                && !self.template_config.sync.is_advanced_hub_configured()
                && !self.sync.is_home_mode_active(&self.template_config)
                && ui.small_button("← Back").clicked()
            {
                self.sync.draft.popover_view = SyncPopoverView::ChooseRole;
            }
            ui.label(RichText::new("Device Sync").size(13.5).strong().color(theme::FG()));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button("Close").clicked() {
                    self.sync.flags[3] = false;
                    self.sync.draft.popover_view = SyncPopoverView::Auto;
                }
                render_status_pill(ui, &pill_label, visual);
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
        let home_active = self.sync.is_home_mode_active(&self.template_config);
        ui.horizontal(|ui| {
            let has_c = !self.sync.draft.pairing_code.trim().is_empty();
            let lbl = ["Save & Reconnect", "Pair & Connect"][usize::from(has_c)];
            let b_txt = RichText::new(lbl).color(theme::BG()).strong();
            let primary = egui::Button::new(b_txt)
                .fill(theme::ACCENT())
                .corner_radius(CornerRadius::same(8));
            if ui.add_enabled(!self.sync.flags[0] && !home_active, primary).clicked() {
                *do_connect = true;
            }
            if !home_active && (saved || self.sync.is_online()) && ui.button("Unpair").clicked() {
                *do_unpair = true;
            }
        });
    }

    pub(in crate::app::sync) fn apply_sync_draft_and_connect(&mut self, ctx: &Context) {
        if self.sync.is_home_mode_active(&self.template_config) {
            return;
        }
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
            let view = self.sync.draft.popover_view;
            self.sync.cfg_gen.1 = Some(cfg.sync_runtime_fingerprint());
            self.sync.draft = SyncDraft::from_config(&cfg);
            self.sync.draft.popover_view = view;
            return;
        }
        self.sync.dispatch_configure(&cfg, pairing, ctx);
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

pub(super) fn render_dismissed_mirrors_section(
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
    render_dismissed_mirror_rows(ui, rows, reopen_one);
}

pub(super) fn render_dismissed_mirror_rows(
    ui: &mut Ui,
    rows: &[DismissedMirrorRow],
    reopen_one: &mut Option<(String, String)>,
) {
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
