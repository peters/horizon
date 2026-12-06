//! Guided screen `A3`: **Connected away device** (`SYNC-48`, `SYNC-49`).

use egui::{
    Align, Align2, Color32, Context, CornerRadius, CursorIcon, FontId, Frame, Label, Layout, Margin, Pos2, Rect,
    RichText, Sense, Stroke, StrokeKind, Ui, Vec2,
};
use horizon_core::sync::{SavedHome, SyncConnectionFailure, SyncRole};

use super::{
    DeviceGlyphKind, GUIDED_CONTENT_WIDTH, SyncPopoverView, format_paired_date, format_relative_last_used,
    friendly_away_error, paint_device_badge, paint_radio_indicator, render_guided_header, show_guided_popover_frame,
};
use crate::app::HorizonApp;
use crate::app::sync::away_ctrl::now_unix_ms;
use crate::app::sync::board_mode::BoardViewMode;
use crate::app::sync::ui::{SyncVisualState, latency, scroll_popover_body};
use crate::theme;

struct ActiveHomeSnapshot {
    id: String,
    name: String,
    role: SyncRole,
    paired_at_ms: u64,
    online: bool,
    busy: bool,
    ws_count: usize,
    panel_count: usize,
}

pub(super) fn show_connected_away_popover(app: &mut HorizonApp, ctx: &Context) {
    let homes = app.template_config.sync.homes.clone();
    let active_id = app
        .template_config
        .sync
        .active_home()
        .map(|h| h.id.clone())
        .or_else(|| homes.first().map(|h| h.id.clone()));
    app.sync
        .away
        .poll_saved_home_probes(ctx, &homes, active_id.as_deref(), false);

    let (local_nid, _, device_label) = app.template_config.sync.effective_identity();
    let (ws_count, panel_count) = remote_board_counts(app, &local_nid);
    let online = app.sync.is_online();
    let busy = app.sync.flags[0];
    let raw_err = app.sync.active_error();
    let failure = app.sync.active_failure();
    let is_auth_failure = matches!(
        failure,
        Some(SyncConnectionFailure::RefusedPairingCode | SyncConnectionFailure::RemovedDevice)
    );
    let active_snap = active_id
        .as_deref()
        .and_then(|id| homes.iter().find(|h| h.id == id))
        .map(|h| ActiveHomeSnapshot {
            id: h.id.clone(),
            name: h.name.clone(),
            role: h.role,
            paired_at_ms: h.paired_at_ms,
            online,
            busy,
            ws_count,
            panel_count,
        });

    let (pill_text, pill_state) = connected_away_pill(busy, online, failure.as_ref(), raw_err.is_some());

    let dismissed_rows = app.sync.dismissed_mirror_rows();
    let mut add_home = false;
    let mut select_home_id: Option<String> = None;
    let mut toggle_board_local: Option<bool> = None;
    let mut unpair_id: Option<String> = None;
    let mut reopen_one: Option<(String, String)> = None;
    let mut reopen_all = false;
    let mut retry_connect = false;
    let now_ms = now_unix_ms();

    show_guided_popover_frame(ctx, |ui| {
        render_guided_header(app, ui, pill_text, pill_state);
        scroll_popover_body(ui, |ui| {
            if let (Some(err), Some(act)) = (raw_err.as_deref(), active_snap.as_ref())
                && !online
                && !busy
            {
                let message = if matches!(failure, Some(SyncConnectionFailure::Unreachable)) {
                    format!("Cannot reach {}.", act.name)
                } else {
                    friendly_away_error(err, &act.name, false)
                };
                render_away_error_banner(ui, &message, !is_auth_failure, &mut retry_connect);
            }
            render_homes_header(ui, homes.len(), &mut add_home);
            for home in &homes {
                let is_active = active_id.as_deref() == Some(home.id.as_str());
                let (dot_col, sub_line) =
                    home_card_status(app, home, is_active, active_snap.as_ref(), failure.as_ref(), now_ms);
                if paint_saved_home_card(ui, home, is_active, dot_col, &sub_line) && !is_active {
                    select_home_id = Some(home.id.clone());
                }
            }
            if let Some(act) = &active_snap {
                if let Some(sub) = &app.sync.pub_sub.1 {
                    latency::show(ui, &sub.hub_latency());
                }
                paint_thin_divider(ui);
                render_board_section(app, ui, &act.name, &mut toggle_board_local);
                render_a3_dismissed_mirrors(ui, &dismissed_rows, &mut reopen_one, &mut reopen_all);
                paint_thin_divider(ui);
                render_this_device_section(ui, &device_label, act, now_ms);
                render_unpair_footer(ui, act, &mut unpair_id);
            }
        });
    });

    if add_home {
        app.open_connect_home_view(SyncPopoverView::ConnectedAway);
    } else if retry_connect {
        app.retry_sync_connection(ctx);
    } else if let Some(id) = select_home_id {
        app.select_saved_sync_home(&id, ctx);
    } else if let Some(to_local) = toggle_board_local {
        if to_local {
            app.switch_board_view_mode(ctx, BoardViewMode::Local);
        } else if let Some((remote_id, _, _)) = app.sync.remote_board_targets(&local_nid).into_iter().next() {
            app.switch_board_view_mode(ctx, BoardViewMode::RemoteNode(remote_id));
        }
    } else if reopen_all {
        app.reopen_all_dismissed_mirrors(ctx);
    } else if let Some((nid, pid)) = reopen_one {
        app.reopen_dismissed_mirror(&nid, &pid, ctx);
    } else if let Some(id) = unpair_id {
        app.unpair_saved_sync_home(&id, ctx);
    }
}

fn connected_away_pill(
    busy: bool,
    online: bool,
    failure: Option<&SyncConnectionFailure>,
    has_error: bool,
) -> (&'static str, SyncVisualState) {
    if busy {
        ("Connecting…", SyncVisualState::Connecting)
    } else if online {
        ("Connected", SyncVisualState::Online)
    } else if matches!(
        failure,
        Some(SyncConnectionFailure::RefusedPairingCode | SyncConnectionFailure::RemovedDevice)
    ) {
        ("Error", SyncVisualState::Error)
    } else if has_error {
        ("Not reachable", SyncVisualState::Error)
    } else {
        ("Offline", SyncVisualState::Offline)
    }
}

fn remote_board_counts(app: &HorizonApp, local_nid: &str) -> (usize, usize) {
    let Some(sum) = &app.sync.cached_summary else {
        return (0, 0);
    };
    let ws_count = sum.workspaces.iter().filter(|w| w.node_id != local_nid).count();
    let panel_count = sum.panels.iter().filter(|p| p.node_id != local_nid).count();
    (ws_count, panel_count)
}

fn home_card_status(
    app: &HorizonApp,
    home: &SavedHome,
    is_active: bool,
    active_snap: Option<&ActiveHomeSnapshot>,
    failure: Option<&SyncConnectionFailure>,
    now_ms: u64,
) -> (Color32, String) {
    if is_active && let Some(act) = active_snap {
        if act.busy {
            return (theme::PALETTE_YELLOW(), String::from("Connecting…"));
        }
        if act.online {
            let ws_w = if act.ws_count == 1 {
                String::from("1 workspace")
            } else {
                format!("{} workspaces", act.ws_count)
            };
            let pn_w = if act.panel_count == 1 {
                String::from("1 panel")
            } else {
                format!("{} panels", act.panel_count)
            };
            return (theme::PALETTE_GREEN(), format!("Connected · {ws_w} · {pn_w}"));
        }
        return match failure {
            Some(SyncConnectionFailure::RemovedDevice) => (theme::PALETTE_RED(), String::from("Device removed")),
            Some(SyncConnectionFailure::RefusedPairingCode) => (theme::PALETTE_RED(), String::from("Pairing refused")),
            _ => (theme::FG_DIM(), String::from("Not reachable")),
        };
    }
    let rel = format_relative_last_used(home.last_used_ms, now_ms);
    match app.sync.away.saved_home_reachable(&home.id) {
        Some(true) => (theme::PALETTE_GREEN(), format!("Ready · last used {rel}")),
        Some(false) => (theme::FG_DIM(), format!("Not reachable · last used {rel}")),
        None => (theme::FG_DIM(), format!("Checking… · last used {rel}")),
    }
}

fn render_away_error_banner(ui: &mut Ui, message: &str, show_retry: bool, retry: &mut bool) {
    Frame::new()
        .fill(theme::alpha(theme::PALETTE_RED(), 24))
        .corner_radius(CornerRadius::same(8))
        .stroke(Stroke::new(1.0, theme::alpha(theme::PALETTE_RED(), 90)))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(GUIDED_CONTENT_WIDTH - 20.0);
            ui.horizontal(|ui| {
                ui.add(Label::new(RichText::new(message).size(11.5).color(theme::PALETTE_RED())).wrap());
                if show_retry {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("Retry").clicked() {
                            *retry = true;
                        }
                    });
                }
            });
        });
}

fn render_homes_header(ui: &mut Ui, count: usize, add_home: &mut bool) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("HOMES").size(10.5).strong().color(theme::FG_DIM()));
        ui.label(RichText::new(count.to_string()).size(11.0).color(theme::FG_DIM()));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let fill = theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.08);
            let stroke = Stroke::new(1.0, theme::blend(theme::BORDER_SUBTLE(), theme::ACCENT(), 0.45));
            let btn = egui::Button::new(
                RichText::new("+  Add a home")
                    .size(11.5)
                    .strong()
                    .color(theme::ACCENT()),
            )
            .fill(fill)
            .stroke(stroke)
            .corner_radius(CornerRadius::same(8));
            if ui.add(btn).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                *add_home = true;
            }
        });
    });
}

fn paint_saved_home_card(ui: &mut Ui, home: &SavedHome, selected: bool, dot_col: Color32, subtitle: &str) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(GUIDED_CONTENT_WIDTH, 56.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let spoken = format!("Switch to home {}", home.name);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, spoken.clone()));

    let fill = if selected {
        theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.14)
    } else if resp.hovered() {
        theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.08)
    } else {
        theme::PANEL_BG_ALT()
    };
    let stroke = if resp.has_focus() {
        Stroke::new(2.0, theme::FG())
    } else if selected {
        Stroke::new(2.0, theme::ACCENT())
    } else if resp.hovered() {
        Stroke::new(1.0, theme::FG_DIM())
    } else {
        Stroke::new(1.0, theme::BORDER_SUBTLE())
    };
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(10), fill);
    p.rect_stroke(rect, CornerRadius::same(10), stroke, StrokeKind::Inside);

    let badge = Rect::from_center_size(Pos2::new(rect.min.x + 29.0, rect.center().y), Vec2::splat(34.0));
    paint_device_badge(p, badge, selected, DeviceGlyphKind::from_name(&home.name));

    let text_x = badge.max.x + 12.0;
    let clip = Rect::from_min_max(Pos2::new(text_x, rect.min.y), Pos2::new(rect.max.x - 34.0, rect.max.y));
    let tp = ui.painter_at(clip);
    tp.text(
        Pos2::new(text_x, rect.center().y - 8.5),
        Align2::LEFT_CENTER,
        &home.name,
        FontId::proportional(13.5),
        theme::FG(),
    );
    tp.circle_filled(Pos2::new(text_x + 3.5, rect.center().y + 9.0), 3.0, dot_col);
    tp.text(
        Pos2::new(text_x + 11.0, rect.center().y + 9.0),
        Align2::LEFT_CENTER,
        subtitle,
        FontId::proportional(11.5),
        theme::FG_SOFT(),
    );
    paint_radio_indicator(p, Pos2::new(rect.max.x - 20.0, rect.center().y), selected);
    resp.clicked()
}

fn render_board_section(app: &HorizonApp, ui: &mut Ui, active_name: &str, toggle_board_local: &mut Option<bool>) {
    ui.label(RichText::new("BOARD").size(10.5).strong().color(theme::FG_DIM()));
    let is_local = app.sync.is_local_board_mode();
    let (desc, btn_label) = if is_local {
        (
            String::from("This window shows the Local board."),
            format!("Show {active_name} board"),
        )
    } else {
        (
            format!("This window shows the board of {active_name}."),
            String::from("Show Local board"),
        )
    };
    ui.allocate_ui_with_layout(
        Vec2::new(GUIDED_CONTENT_WIDTH, 34.0),
        Layout::right_to_left(Align::Center),
        |ui| {
            let btn = egui::Button::new(RichText::new(btn_label).size(11.5).color(theme::FG()))
                .fill(theme::PANEL_BG_ALT())
                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
                .corner_radius(CornerRadius::same(8));
            if ui.add(btn).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                *toggle_board_local = Some(!is_local);
            }
            ui.add_space(8.0);
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(Label::new(RichText::new(desc).size(12.5).color(theme::FG_SOFT())).wrap());
            });
        },
    );
}

fn render_a3_dismissed_mirrors(
    ui: &mut Ui,
    rows: &[crate::app::sync::ui::DismissedMirrorRow],
    reopen_one: &mut Option<(String, String)>,
    reopen_all: &mut bool,
) {
    if rows.is_empty() {
        return;
    }
    paint_thin_divider(ui);
    egui::ScrollArea::vertical()
        .id_salt("a3_dismissed_mirrors")
        .max_height(140.0)
        .show(ui, |ui| {
            super::advanced::render_dismissed_mirrors_section(ui, rows, reopen_one, reopen_all);
        });
}

fn render_this_device_section(ui: &mut Ui, device_name: &str, act: &ActiveHomeSnapshot, now_ms: u64) {
    ui.label(RichText::new("THIS DEVICE").size(10.5).strong().color(theme::FG_DIM()));
    let (rect, _) = ui.allocate_exact_size(Vec2::new(GUIDED_CONTENT_WIDTH, 38.0), Sense::hover());
    let p = ui.painter();
    let badge = Rect::from_center_size(Pos2::new(rect.min.x + 17.0, rect.center().y), Vec2::splat(34.0));
    paint_device_badge(p, badge, false, DeviceGlyphKind::Laptop);

    let role_txt = match act.role {
        SyncRole::Full => "Full access",
        SyncRole::ViewAndApprove => "View & approve",
    };
    let pill_font = FontId::proportional(11.0);
    let pill_w = p
        .layout_no_wrap(role_txt.into(), pill_font.clone(), theme::FG_SOFT())
        .size()
        .x
        + 18.0;
    let pill_rect = Rect::from_min_size(
        Pos2::new(rect.max.x - pill_w, rect.center().y - 11.0),
        Vec2::new(pill_w, 22.0),
    );
    p.rect_filled(pill_rect, CornerRadius::same(11), theme::PANEL_BG_ALT());
    p.rect_stroke(
        pill_rect,
        CornerRadius::same(11),
        Stroke::new(1.0, theme::BORDER_SUBTLE()),
        StrokeKind::Inside,
    );
    p.text(
        pill_rect.center(),
        Align2::CENTER_CENTER,
        role_txt,
        pill_font,
        theme::FG_SOFT(),
    );

    let text_x = badge.max.x + 10.0;
    let clip = Rect::from_min_max(
        Pos2::new(text_x, rect.min.y),
        Pos2::new((pill_rect.min.x - 8.0).max(text_x), rect.max.y),
    );
    let tp = ui.painter_at(clip);
    tp.text(
        Pos2::new(text_x, rect.center().y - 7.5),
        Align2::LEFT_CENTER,
        device_name,
        FontId::proportional(13.0),
        theme::FG(),
    );
    let paired_line = format!(
        "Paired with {} {}",
        act.name,
        format_paired_date(act.paired_at_ms, now_ms)
    );
    tp.text(
        Pos2::new(text_x, rect.center().y + 8.5),
        Align2::LEFT_CENTER,
        paired_line,
        FontId::proportional(11.5),
        theme::FG_DIM(),
    );
}

fn render_unpair_footer(ui: &mut Ui, act: &ActiveHomeSnapshot, unpair_id: &mut Option<String>) {
    ui.allocate_ui_with_layout(
        Vec2::new(GUIDED_CONTENT_WIDTH, 24.0),
        Layout::right_to_left(Align::Center),
        |ui| {
            let label = format!("Unpair {}", act.name);
            let btn = egui::Button::new(RichText::new(label).size(12.0).color(theme::PALETTE_RED())).frame(false);
            if ui.add(btn).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                *unpair_id = Some(act.id.clone());
            }
        },
    );
}

fn paint_thin_divider(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(GUIDED_CONTENT_WIDTH, 4.0), Sense::hover());
    ui.painter().line_segment(
        [
            Pos2::new(rect.min.x, rect.center().y),
            Pos2::new(rect.max.x, rect.center().y),
        ],
        Stroke::new(0.5, theme::alpha(theme::BORDER_SUBTLE(), 180)),
    );
}
