//! Toolbar Sync pill, device status & pairing popover, `On <device>` panel chips, and input notices.

use egui::{
    Align, Align2, Color32, Context, CornerRadius, CursorIcon, FontId, Frame, Id, Key, Layout, Margin, Order, Pos2,
    Rect, RichText, Sense, Stroke, StrokeKind, TextEdit, Ui, Vec2,
};
use horizon_core::{
    Panel, PanelId, SyncConfig, SyncNodeStatusRow, SyncRole, compute_visible_sync_panels, node_status_rows,
    should_request_scrollback_page,
};
use zeroize::Zeroizing;

use crate::app::root_chrome::{ROOT_TOOLBAR_BUTTON_GAP, ROOT_TOOLBAR_BUTTON_HEIGHT, RootToolbarLayout};
use crate::app::{HorizonApp, TOOLBAR_HEIGHT, util};
use crate::theme;

pub(in crate::app) const ROOT_TOOLBAR_SYNC_WIDTH: f32 = 96.0;
const CLUSTER_GAP: f32 = 12.0;
const BRAND_COMPACT_WIDTH: f32 = 72.0;
const SEARCH_MIN_WIDTH: f32 = 180.0;
const SEARCH_MAX_WIDTH: f32 = 420.0;
const POPOVER_WIDTH: f32 = 352.0;

#[derive(Clone, Default)]
pub(super) struct SyncDraft {
    pub hub_url: String,
    pub display_name: String,
    pub role: SyncRole,
    pub publish_local: bool,
    pub subscribe_remote: bool,
    pub pairing_code: Zeroizing<String>,
}

impl SyncDraft {
    pub(super) fn from_config(cfg: &SyncConfig) -> Self {
        let (_, _, default_name) = cfg.effective_identity();
        let clean = cfg.display_name.trim();
        let display_name = if clean.is_empty() {
            default_name
        } else {
            clean.to_string()
        };
        Self {
            hub_url: cfg.effective_hub_url(),
            display_name,
            role: cfg.role,
            publish_local: cfg.publish_local,
            subscribe_remote: cfg.subscribe_remote,
            pairing_code: Zeroizing::new(String::new()),
        }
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
    let center = Pos2::new(
        left_b + (avail - width) * 0.5 + width * 0.5,
        viewport.min.y + TOOLBAR_HEIGHT * 0.5,
    );
    layout.search_rect = Rect::from_center_size(center, Vec2::new(width, TOOLBAR_HEIGHT - 14.0));
    sync_rect
}

impl HorizonApp {
    pub(in crate::app) fn sync_toolbar_visible(&self) -> bool {
        self.template_config.sync.effective_enabled() || self.sync.has_active_runtime() || self.sync.flags[3]
    }

    pub(in crate::app) fn render_toolbar_sync_item(&mut self, ui: &mut Ui, rect: Rect) {
        let (local_nid, _, _) = self.template_config.sync.effective_identity();
        let rows = node_status_rows(self.sync.cached_summary.as_ref(), &local_nid);
        let live_n = rows.iter().filter(|r| r.online).count();
        let live_txt = if live_n > 0 {
            format!("Sync · {live_n}")
        } else {
            "Sync · Live".into()
        };
        let off_txt = if rows.is_empty() { "Sync" } else { "Sync · Off" };
        let (dot_color, label) = if self.sync.flags[0] {
            (theme::PALETTE_YELLOW(), "Sync…".to_string())
        } else if self.sync.is_online() {
            (theme::PALETTE_GREEN(), live_txt)
        } else {
            (theme::FG_DIM(), off_txt.to_string())
        };

        let resp = ui.interact(rect, Id::unique("toolbar_sync_btn"), Sense::click());
        let response = resp.on_hover_cursor(CursorIcon::PointingHand);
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
        } else {
            theme::BORDER_SUBTLE()
        };
        let b_col = theme::alpha(b_base, 210);
        let p = ui.painter();
        p.rect_filled(rect, CornerRadius::same(10), fill);
        p.rect_stroke(
            rect,
            CornerRadius::same(10),
            Stroke::new(1.0, b_col),
            StrokeKind::Inside,
        );
        p.circle_filled(Pos2::new(rect.min.x + 12.0, rect.center().y), 3.5, dot_color);
        let fg = if active { theme::ACCENT() } else { theme::FG_SOFT() };
        p.text(
            Pos2::new(rect.min.x + 21.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(11.5),
            fg,
        );
        if response.clicked() {
            self.sync.flags[3] = !active;
            if !active {
                self.sync.status_error = None;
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
        let anchor = Pos2::new(
            (vp.max.x - POPOVER_WIDTH - 14.0).max(vp.min.x + 12.0),
            vp.min.y + TOOLBAR_HEIGHT + 6.0,
        );
        let (local_nid, _, _) = self.template_config.sync.effective_identity();
        let rows = node_status_rows(self.sync.cached_summary.as_ref(), &local_nid);
        let (mut do_connect, mut do_unpair) = (false, false);

        egui::Area::new(Id::unique("sync_popover_area"))
            .order(Order::Tooltip)
            .fixed_pos(anchor)
            .show(ctx, |ui| {
                let card = Frame::new()
                    .fill(theme::PANEL_BG())
                    .corner_radius(CornerRadius::same(12))
                    .stroke(Stroke::new(1.0, theme::BORDER_STRONG()))
                    .inner_margin(Margin::same(14));
                card.show(ui, |ui| {
                    ui.set_width(POPOVER_WIDTH - 28.0);
                    ui.spacing_mut().item_spacing.y = 8.0;
                    self.render_popover_header(ui);
                    if let Some(err) = &self.sync.status_error {
                        ui.label(RichText::new(err).size(11.0).color(theme::PALETTE_RED()));
                    }
                    render_node_list(ui, &rows);
                    ui.separator();
                    self.render_pairing_form(ui, &mut do_connect, &mut do_unpair);
                });
            });

        if do_connect {
            self.apply_sync_draft_and_connect(ctx);
        } else if do_unpair {
            self.sync.dispatch_unpair(&mut self.board, ctx);
        }
    }

    fn render_popover_header(&mut self, ui: &mut Ui) {
        let (st_txt, st_col) = if self.sync.flags[0] {
            ("Connecting…", theme::PALETTE_YELLOW())
        } else if self.sync.is_online() {
            ("Connected", theme::PALETTE_GREEN())
        } else {
            ("Offline", theme::FG_DIM())
        };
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
        let hdr = RichText::new("Hub & Pairing").size(11.0).strong();
        ui.label(hdr.color(theme::FG_DIM()));
        ui.label(RichText::new("Hub URL").size(11.0).color(theme::FG_SOFT()));
        let url_edit = TextEdit::singleline(&mut self.sync.draft.hub_url).hint_text("ws://127.0.0.1:8787/sync");
        ui.add(url_edit.desired_width(f32::INFINITY));
        ui.label(RichText::new("Device name").size(11.0).color(theme::FG_SOFT()));
        let nm_edit = TextEdit::singleline(&mut self.sync.draft.display_name).hint_text("Workstation");
        ui.add(nm_edit.desired_width(f32::INFINITY));
        ui.horizontal(|ui| {
            ui.label(RichText::new("Role:").size(11.0).color(theme::FG_SOFT()));
            for role in [SyncRole::Full, SyncRole::ViewAndApprove] {
                let active = self.sync.draft.role == role;
                if ui.selectable_label(active, role.label()).clicked() {
                    self.sync.draft.role = role;
                }
            }
        });
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.sync.draft.publish_local, "Publish local");
            ui.checkbox(&mut self.sync.draft.subscribe_remote, "Mirror remote");
        });
        let code_lbl = RichText::new("Single-use pairing code").size(11.0);
        ui.label(code_lbl.color(theme::FG_SOFT()));
        let saved = self.sync.flags[1];
        let hint = if saved {
            "Paired token saved (new code re-pairs)"
        } else {
            "Paste single-use pairing code"
        };
        let code_edit = TextEdit::singleline(&mut *self.sync.draft.pairing_code).hint_text(hint);
        ui.add(code_edit.desired_width(f32::INFINITY));
        ui.horizontal(|ui| {
            let has_c = !self.sync.draft.pairing_code.trim().is_empty();
            let lbl = if has_c { "Pair & Connect" } else { "Save & Reconnect" };
            let btn_txt = RichText::new(lbl).color(theme::BG()).strong();
            let primary = egui::Button::new(btn_txt)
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

    fn apply_sync_draft_and_connect(&mut self, ctx: &Context) {
        let mut next: SyncConfig = self.template_config.sync.clone();
        (next.enabled, next.role) = (true, self.sync.draft.role);
        next.hub_url = self.sync.draft.hub_url.trim().into();
        next.display_name = self.sync.draft.display_name.trim().into();
        (next.publish_local, next.subscribe_remote) = (self.sync.draft.publish_local, self.sync.draft.subscribe_remote);
        if let Err(err) = next.validate() {
            self.sync.status_error = Some(err.to_string());
            return;
        }
        let code = self.sync.draft.pairing_code.trim().to_string();
        let pairing = (!code.is_empty()).then(|| Zeroizing::new(code));
        self.sync.draft.pairing_code = Zeroizing::new(String::new());
        self.sync.status_error = None;
        self.template_config.sync = next.clone();
        self.settings_io
            .save_config(self.config_path.clone(), self.template_config.clone());
        self.sync.dispatch_configure(&next, pairing, ctx);
    }

    pub(in crate::app) fn paint_sync_origin_chip(&self, ui: &Ui, id: PanelId, bar: Rect, close: Rect, meter: bool) {
        let Some((_, chip_text, online)) = self.sync.origins.get(&id) else {
            return;
        };
        let controls_left = if cfg!(target_os = "linux") {
            close.min.x - 26.0
        } else {
            close.min.x
        };
        let hist_w = if cfg!(target_os = "linux") && bar.width() < 380.0 {
            56.0
        } else {
            96.0
        };
        let right = if meter {
            controls_left - hist_w - 16.0
        } else {
            controls_left - 8.0
        };
        let tint = if *online {
            theme::PALETTE_GREEN()
        } else {
            theme::FG_DIM()
        };
        let fg = if *online { theme::FG() } else { theme::FG_SOFT() };
        let font = FontId::proportional(10.0);
        let p = ui.painter_at(bar);
        let galley = p.layout_no_wrap(chip_text.clone(), font.clone(), fg);
        let left = (right - (galley.size().x + 22.0)).max(bar.min.x + 64.0);
        if right <= left + 20.0 {
            return;
        }
        let chip = Rect::from_min_size(Pos2::new(left, bar.center().y - 9.0), Vec2::new(right - left, 18.0));
        p.rect_filled(
            chip,
            CornerRadius::same(5),
            theme::blend(theme::PANEL_BG_ALT(), tint, 0.14),
        );
        p.rect_stroke(
            chip,
            CornerRadius::same(5),
            Stroke::new(1.0, theme::alpha(tint, 155)),
            StrokeKind::Inside,
        );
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
                let b_col = Stroke::new(1.0, theme::alpha(theme::PALETTE_YELLOW(), 190));
                let banner = Frame::new()
                    .fill(theme::BG_ELEVATED())
                    .corner_radius(CornerRadius::same(10))
                    .stroke(b_col)
                    .inner_margin(Margin::symmetric(12, 8));
                banner.show(ui, |ui| {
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

    pub(super) fn sync_visible_and_paged_mirrors(&mut self) {
        let Some(sub) = &self.sync.pub_sub.1 else { return };
        let (mut vis_in, mut pages) = (Vec::with_capacity(self.sync.panels.len()), Vec::new());
        let d_map = &self.detached_workspaces;
        for ((nid, pid), (id, fresh, paged)) in &mut self.sync.panels {
            let det = d_map.values().any(|d| d.panel_screen_rects.contains_key(id));
            let root = self.fullscreen_panel == Some(*id) || self.panel_screen_rects.contains_key(id);
            let drawn = self.board.panel(*id).is_some_and(|p| p.visible) && (root || det);
            vis_in.push(((nid.clone(), pid.clone()), drawn, *fresh));
            if drawn {
                *fresh = false;
                let term_opt = self.board.panel(*id).and_then(Panel::terminal);
                if let Some((t, m)) = term_opt.zip(sub.panel_mirror(nid, pid)) {
                    let sb = (t.scrollback(), t.history_size());
                    if let Some(e) = should_request_scrollback_page(sb, (m.epoch(), m.base_line_no()), *paged) {
                        *paged = Some(e);
                        pages.push((nid.clone(), pid.clone(), e.0, e.1));
                    }
                }
            }
        }
        let next_vis = compute_visible_sync_panels(&vis_in);
        if next_vis != self.sync.visible {
            self.sync.visible.clone_from(&next_vis);
            sub.set_visible_panels(next_vis);
        }
        for (nid, pid, ep, base) in pages {
            let _ = sub.request_scrollback_page(&nid, &pid, ep, base, 200);
        }
    }
}

fn render_node_list(ui: &mut Ui, rows: &[SyncNodeStatusRow]) {
    ui.label(
        RichText::new("Synced Devices")
            .size(11.0)
            .strong()
            .color(theme::FG_DIM()),
    );
    if rows.is_empty() {
        ui.label(
            RichText::new("No synced devices reported yet.")
                .size(11.5)
                .color(theme::FG_DIM()),
        );
        return;
    }
    for row in rows {
        let tint = if row.online {
            theme::PALETTE_GREEN()
        } else {
            theme::FG_DIM()
        };
        let st = if row.online { "Online" } else { "Offline" };
        let pw = if row.panel_count == 1 {
            "1 panel".into()
        } else {
            format!("{} panels", row.panel_count)
        };
        let card = Frame::new()
            .fill(theme::BG_ELEVATED())
            .corner_radius(CornerRadius::same(8))
            .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
            .inner_margin(Margin::symmetric(10, 6));
        card.show(ui, |ui| {
            ui.horizontal(|ui| {
                let (dot_r, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                ui.painter().circle_filled(dot_r.center(), 3.5, tint);
                let title = if row.is_local {
                    format!("{} (this device)", row.display_name)
                } else {
                    row.display_name.clone()
                };
                let fg = if row.online { theme::FG() } else { theme::FG_SOFT() };
                ui.label(RichText::new(title).size(12.0).strong().color(fg));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(format!("{st} · {pw}")).size(11.0).color(tint));
                });
            });
        });
    }
}

fn paint_inline_pill(ui: &mut Ui, text: &str, color: Color32) {
    let font = FontId::proportional(10.5);
    let p = ui.painter();
    let text_w = p.layout_no_wrap(text.to_string(), font.clone(), color).size().x;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(text_w + 18.0, 20.0), Sense::hover());
    let stroke = Stroke::new(1.0, theme::alpha(color, 110));
    ui.painter()
        .rect_filled(rect, CornerRadius::same(6), theme::alpha(color, 28));
    ui.painter()
        .rect_stroke(rect, CornerRadius::same(6), stroke, StrokeKind::Inside);
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, text, font, color);
}
