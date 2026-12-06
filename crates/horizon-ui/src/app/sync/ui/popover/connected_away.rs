//! Guided screen `A3`: **Connected away device** (`SYNC-48`, `SYNC-49`).

use egui::{
    Align, Align2, Color32, Context, CornerRadius, CursorIcon, FontId, Frame, Id, Label, Layout, Margin, Pos2, Rect,
    RichText, Sense, Stroke, StrokeKind, Ui, Vec2,
};
use horizon_core::sync::{SavedHome, SyncConnectionFailure, SyncMode, SyncRole};

use super::widgets::{paint_box, paint_chevron_right, paint_home_icon};
use super::{
    DeviceGlyphKind, GUIDED_CONTENT_WIDTH, SyncPopoverView, format_paired_date, format_relative_last_used,
    friendly_away_error, paint_device_badge, paint_radio_indicator, render_guided_header, show_guided_popover_frame,
};
use crate::app::HorizonApp;
use crate::app::sync::away_ctrl::now_unix_ms;
use crate::app::sync::board_mode::BoardViewMode;
use crate::app::sync::ui::{SyncVisualState, latency, scroll_popover_body};
use crate::theme;

struct ActiveHomeSnapshot<'a> {
    home: &'a SavedHome,
    online: bool,
    busy: bool,
    ws_count: usize,
    panel_count: usize,
}

impl<'a> ActiveHomeSnapshot<'a> {
    fn from_app(app: &HorizonApp, homes: &'a [SavedHome], active_id: Option<&str>, local_nid: &str) -> Option<Self> {
        let home = active_id.and_then(|id| homes.iter().find(|h| h.id == id))?;
        let (ws_count, panel_count) = app.sync.cached_summary.as_ref().map_or((0, 0), |sum| {
            (
                sum.workspaces.iter().filter(|w| w.node_id != local_nid).count(),
                sum.panels.iter().filter(|p| p.node_id != local_nid).count(),
            )
        });
        Some(Self {
            home,
            online: app.sync.is_online(),
            busy: app.sync.flags[0],
            ws_count,
            panel_count,
        })
    }
}

enum AwayAction {
    AddHome,
    RetryConnect,
    UseLocalHome,
    CancelLocalHome,
    ConfirmLocalHome,
    SelectHome(String),
    ToggleBoardLocal(bool),
    ReopenAll,
    ReopenOne(String, String),
    Unpair(String),
}

pub(super) fn show_connected_away_popover(app: &mut HorizonApp, ctx: &Context) {
    let is_away_mode = app.template_config.sync.mode == SyncMode::Away;
    let homes = app.template_config.sync.homes.clone();
    let active_id = is_away_mode
        .then(|| {
            app.template_config
                .sync
                .active_home()
                .map(|h| h.id.clone())
                .or_else(|| homes.first().map(|h| h.id.clone()))
        })
        .flatten();
    app.sync
        .away
        .poll_saved_home_probes(ctx, &homes, active_id.as_deref(), false);

    let (local_nid, _, device_label) = app.template_config.sync.effective_identity();
    let (raw_err, failure) = (app.sync.active_error(), app.sync.active_failure());
    let active_snap = ActiveHomeSnapshot::from_app(app, &homes, active_id.as_deref(), &local_nid);
    let (pill_text, pill_state) = active_snap
        .as_ref()
        .map_or(("Not connected", SyncVisualState::Offline), |act| {
            connected_away_pill(act.busy, act.online, failure.as_ref(), raw_err.is_some())
        });

    let dismissed_rows = app.sync.dismissed_mirror_rows();
    let confirming_local_home = is_away_mode && active_snap.is_some() && app.sync.away.confirm_start_local_home;
    let local_board = confirming_local_home.then(|| local_board_summary(app));
    let mut action: Option<AwayAction> = None;
    let now_ms = now_unix_ms();

    show_guided_popover_frame(ctx, |ui| {
        render_guided_header(app, ui, pill_text, pill_state);
        scroll_popover_body(ui, |ui| {
            if let (Some(err), Some(act)) = (raw_err.as_deref(), active_snap.as_ref())
                && !act.online
                && !act.busy
            {
                let auth_err = matches!(
                    failure,
                    Some(SyncConnectionFailure::RefusedPairingCode | SyncConnectionFailure::RemovedDevice)
                );
                let message = if matches!(failure, Some(SyncConnectionFailure::Unreachable)) {
                    format!("Cannot reach {}.", act.home.name)
                } else {
                    friendly_away_error(err, &act.home.name, false)
                };
                if render_away_error_banner(ui, &message, !auth_err) {
                    action = Some(AwayAction::RetryConnect);
                }
            }
            if render_homes_header(ui, homes.len()) {
                action = Some(AwayAction::AddHome);
            }
            for home in &homes {
                let is_active = active_id.as_deref() == Some(home.id.as_str());
                let (dot_col, sub_line) =
                    home_card_status(app, home, is_active, active_snap.as_ref(), failure.as_ref(), now_ms);
                if paint_saved_home_card(ui, home, is_active, dot_col, &sub_line) && !is_active {
                    action = Some(AwayAction::SelectHome(home.id.clone()));
                }
            }
            if paint_use_local_home_card(ui, confirming_local_home) {
                action = Some(AwayAction::UseLocalHome);
            }
            if let (Some(act), Some(board_desc)) = (active_snap.as_ref(), local_board.as_deref()) {
                render_start_local_home_confirmation(ui, &act.home.name, board_desc, &mut action);
            }
            if let Some(act) = &active_snap {
                if let Some(sub) = &app.sync.pub_sub.1 {
                    latency::show(ui, &sub.hub_latency());
                }
                paint_thin_divider(ui);
                if let Some(to_local) = render_board_section(app, ui, &act.home.name) {
                    action = Some(AwayAction::ToggleBoardLocal(to_local));
                }
                render_a3_dismissed_mirrors(ui, &dismissed_rows, &mut action);
                paint_thin_divider(ui);
                render_this_device_section(ui, &device_label, act, now_ms);
                if render_unpair_footer(ui, act) {
                    action = Some(AwayAction::Unpair(act.home.id.clone()));
                }
            }
        });
    });

    if let Some(action) = action {
        apply_away_action(app, ctx, &local_nid, is_away_mode && active_snap.is_some(), action);
    }
}

fn apply_away_action(app: &mut HorizonApp, ctx: &Context, local_nid: &str, confirm_needed: bool, action: AwayAction) {
    match action {
        AwayAction::AddHome => app.open_connect_home_view(SyncPopoverView::ConnectedAway),
        AwayAction::RetryConnect => app.retry_sync_connection(ctx),
        AwayAction::CancelLocalHome => app.sync.away.confirm_start_local_home = false,
        AwayAction::UseLocalHome if confirm_needed => app.sync.away.confirm_start_local_home = true,
        AwayAction::ConfirmLocalHome | AwayAction::UseLocalHome => {
            app.sync.away.confirm_start_local_home = false;
            app.open_or_start_local_home(ctx);
        }
        AwayAction::SelectHome(id) => app.select_saved_sync_home(&id, ctx),
        AwayAction::ToggleBoardLocal(true) => app.switch_board_view_mode(ctx, BoardViewMode::Local),
        AwayAction::ToggleBoardLocal(false) => {
            if let Some((remote_id, _, _)) = app.sync.remote_board_targets(local_nid).into_iter().next() {
                app.switch_board_view_mode(ctx, BoardViewMode::RemoteNode(remote_id));
            }
        }
        AwayAction::ReopenAll => app.reopen_all_dismissed_mirrors(ctx),
        AwayAction::ReopenOne(nid, pid) => app.reopen_dismissed_mirror(&nid, &pid, ctx),
        AwayAction::Unpair(id) => app.unpair_saved_sync_home(&id, ctx),
    }
}

fn local_board_summary(app: &HorizonApp) -> String {
    let local_ws: Vec<&str> = app
        .board
        .workspaces
        .iter()
        .filter(|ws| !app.sync.is_mirror_workspace(ws.id))
        .map(|ws| ws.name.as_str())
        .collect();
    match local_ws.as_slice() {
        [] => String::from("Local board (empty)"),
        [only] => format!("Local board (1 workspace: {only})"),
        many => format!("Local board ({} workspaces)", many.len()),
    }
}

fn connected_away_pill(
    busy: bool,
    online: bool,
    failure: Option<&SyncConnectionFailure>,
    has_error: bool,
) -> (&'static str, SyncVisualState) {
    match (busy, online, failure, has_error) {
        (true, _, _, _) => ("Connecting…", SyncVisualState::Connecting),
        (false, true, _, _) => ("Connected", SyncVisualState::Online),
        (_, _, Some(SyncConnectionFailure::RefusedPairingCode | SyncConnectionFailure::RemovedDevice), _) => {
            ("Error", SyncVisualState::Error)
        }
        (_, _, _, true) => ("Not reachable", SyncVisualState::Error),
        _ => ("Offline", SyncVisualState::Offline),
    }
}

fn home_card_status(
    app: &HorizonApp,
    home: &SavedHome,
    is_active: bool,
    active_snap: Option<&ActiveHomeSnapshot<'_>>,
    failure: Option<&SyncConnectionFailure>,
    now_ms: u64,
) -> (Color32, String) {
    if is_active && let Some(act) = active_snap {
        if act.busy {
            return (theme::PALETTE_YELLOW(), String::from("Connecting…"));
        }
        if act.online {
            let ws_s = if act.ws_count == 1 { "" } else { "s" };
            let pn_s = if act.panel_count == 1 { "" } else { "s" };
            return (
                theme::PALETTE_GREEN(),
                format!(
                    "Connected · {} workspace{ws_s} · {} panel{pn_s}",
                    act.ws_count, act.panel_count
                ),
            );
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

fn render_away_error_banner(ui: &mut Ui, message: &str, show_retry: bool) -> bool {
    let mut retry = false;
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
                        retry = ui.small_button("Retry").clicked();
                    });
                }
            });
        });
    retry
}

fn render_homes_header(ui: &mut Ui, count: usize) -> bool {
    let mut add_home = false;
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
            add_home = ui.add(btn).on_hover_cursor(CursorIcon::PointingHand).clicked();
        });
    });
    add_home
}

fn paint_card_plate(p: &egui::Painter, rect: Rect, active: bool, hovered: bool, focused: bool, active_stroke_w: f32) {
    let fill = if active {
        theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.14)
    } else if hovered {
        theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.08)
    } else {
        theme::PANEL_BG_ALT()
    };
    let stroke = if focused {
        Stroke::new(2.0, theme::FG())
    } else if active {
        Stroke::new(active_stroke_w, theme::ACCENT())
    } else if hovered {
        Stroke::new(1.0, theme::FG_DIM())
    } else {
        Stroke::new(1.0, theme::BORDER_SUBTLE())
    };
    p.rect_filled(rect, CornerRadius::same(10), fill);
    p.rect_stroke(rect, CornerRadius::same(10), stroke, StrokeKind::Inside);
}

fn paint_saved_home_card(ui: &mut Ui, home: &SavedHome, selected: bool, dot_col: Color32, subtitle: &str) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(GUIDED_CONTENT_WIDTH, 56.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let spoken = format!("Switch to home {}", home.name);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, spoken.clone()));

    let p = ui.painter();
    let (badge_center, text_x) = (Pos2::new(rect.min.x + 29.0, rect.center().y), rect.min.x + 58.0);
    paint_card_plate(p, rect, selected, resp.hovered(), resp.has_focus(), 2.0);
    paint_device_badge(
        p,
        Rect::from_center_size(badge_center, Vec2::splat(34.0)),
        selected,
        DeviceGlyphKind::from_name(&home.name),
    );
    let tp = ui.painter_at(Rect::from_min_max(
        Pos2::new(text_x, rect.min.y),
        Pos2::new(rect.max.x - 34.0, rect.max.y),
    ));
    let (name_pos, dot_pos, sub_pos) = (
        Pos2::new(text_x, rect.center().y - 8.5),
        Pos2::new(text_x + 3.5, rect.center().y + 9.0),
        Pos2::new(text_x + 11.0, rect.center().y + 9.0),
    );
    tp.text(
        name_pos,
        Align2::LEFT_CENTER,
        &home.name,
        FontId::proportional(13.5),
        theme::FG(),
    );
    tp.circle_filled(dot_pos, 3.0, dot_col);
    tp.text(
        sub_pos,
        Align2::LEFT_CENTER,
        subtitle,
        FontId::proportional(11.5),
        theme::FG_SOFT(),
    );
    paint_radio_indicator(p, Pos2::new(rect.max.x - 20.0, rect.center().y), selected);
    resp.clicked()
}

fn paint_use_local_home_card(ui: &mut Ui, highlighted: bool) -> bool {
    const TITLE: &str = "Use this computer as a home";
    const HINT: &str = "Access your local workspaces from your phone or another computer.";

    let text_width = (GUIDED_CONTENT_WIDTH - 58.0 - 26.0).max(1.0);
    let title_galley = ui
        .painter()
        .layout(TITLE.to_owned(), FontId::proportional(13.5), theme::FG(), text_width);
    let hint_galley = ui.painter().layout(
        HINT.to_owned(),
        FontId::proportional(11.5),
        theme::FG_SOFT(),
        text_width,
    );
    let title_h = title_galley.size().y;
    let text_block_h = title_h + 3.0 + hint_galley.size().y;
    let (_, rect) = ui.allocate_space(Vec2::new(GUIDED_CONTENT_WIDTH, (text_block_h + 20.0).max(58.0)));
    let resp = ui
        .interact(rect, Id::unique("a3_use_local_home_card"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, TITLE));

    let p = ui.painter();
    paint_card_plate(p, rect, highlighted, resp.hovered(), resp.has_focus(), 1.5);

    let badge = Rect::from_center_size(Pos2::new(rect.min.x + 29.0, rect.center().y), Vec2::splat(34.0));
    paint_box(
        p,
        badge,
        8,
        theme::blend(theme::PANEL_BG(), theme::ACCENT(), 0.18),
        theme::alpha(theme::ACCENT(), 80),
    );
    paint_home_icon(p, badge.center(), 0.9, theme::ACCENT());

    let (text_x, text_top) = (badge.max.x + 12.0, rect.center().y - text_block_h * 0.5);
    p.galley(Pos2::new(text_x, text_top), title_galley, theme::FG());
    p.galley(
        Pos2::new(text_x, text_top + title_h + 3.0),
        hint_galley,
        theme::FG_SOFT(),
    );
    let chev_col = if resp.hovered() || highlighted {
        theme::FG()
    } else {
        theme::FG_DIM()
    };
    paint_chevron_right(p, Pos2::new(rect.max.x - 16.0, rect.center().y), chev_col);
    resp.clicked()
}

fn render_start_local_home_confirmation(
    ui: &mut Ui,
    remote_home_name: &str,
    local_board: &str,
    action: &mut Option<AwayAction>,
) {
    let body = format!(
        "This disconnects from {remote_home_name} and shares only {local_board}. Your saved homes stay here so you can reconnect anytime."
    );
    Frame::new()
        .fill(theme::blend(theme::BG_ELEVATED(), theme::ACCENT(), 0.08))
        .corner_radius(CornerRadius::same(10))
        .stroke(Stroke::new(1.0, theme::alpha(theme::ACCENT(), 90)))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(GUIDED_CONTENT_WIDTH - 24.0);
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.label(
                RichText::new("Start local home?")
                    .size(13.0)
                    .strong()
                    .color(theme::FG()),
            );
            ui.add(Label::new(RichText::new(body).size(12.0).color(theme::FG_SOFT())).wrap());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let start_btn =
                    egui::Button::new(RichText::new("Start local home").size(12.0).strong().color(theme::BG()))
                        .fill(theme::ACCENT())
                        .corner_radius(CornerRadius::same(8));
                if ui.add(start_btn).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    *action = Some(AwayAction::ConfirmLocalHome);
                }
                if ui
                    .add(subtle_button("Cancel", 12.0))
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .clicked()
                {
                    *action = Some(AwayAction::CancelLocalHome);
                }
            });
        });
}

fn subtle_button(label: impl Into<String>, size: f32) -> egui::Button<'static> {
    egui::Button::new(RichText::new(label.into()).size(size).color(theme::FG()))
        .fill(theme::PANEL_BG_ALT())
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
        .corner_radius(CornerRadius::same(8))
}

fn render_board_section(app: &HorizonApp, ui: &mut Ui, active_name: &str) -> Option<bool> {
    ui.label(RichText::new("BOARD").size(10.5).strong().color(theme::FG_DIM()));
    let is_local = app.sync.is_local_board_mode();
    let (desc, btn_label) = if is_local {
        (
            "This window shows the Local board.".to_owned(),
            format!("Show {active_name} board"),
        )
    } else {
        (
            format!("This window shows the board of {active_name}."),
            "Show Local board".to_owned(),
        )
    };
    let mut toggled = None;
    ui.allocate_ui_with_layout(
        Vec2::new(GUIDED_CONTENT_WIDTH, 34.0),
        Layout::right_to_left(Align::Center),
        |ui| {
            if ui
                .add(subtle_button(btn_label, 11.5))
                .on_hover_cursor(CursorIcon::PointingHand)
                .clicked()
            {
                toggled = Some(!is_local);
            }
            ui.add_space(8.0);
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(Label::new(RichText::new(desc).size(12.5).color(theme::FG_SOFT())).wrap());
            });
        },
    );
    toggled
}

fn render_a3_dismissed_mirrors(
    ui: &mut Ui,
    rows: &[crate::app::sync::ui::DismissedMirrorRow],
    action: &mut Option<AwayAction>,
) {
    if rows.is_empty() {
        return;
    }
    paint_thin_divider(ui);
    let (mut reopen_one, mut reopen_all) = (None, false);
    egui::ScrollArea::vertical()
        .id_salt("a3_dismissed_mirrors")
        .max_height(140.0)
        .show(ui, |ui| {
            super::advanced::render_dismissed_mirrors_section(ui, rows, &mut reopen_one, &mut reopen_all);
        });
    if reopen_all {
        *action = Some(AwayAction::ReopenAll);
    } else if let Some((nid, pid)) = reopen_one {
        *action = Some(AwayAction::ReopenOne(nid, pid));
    }
}

fn render_this_device_section(ui: &mut Ui, device_name: &str, act: &ActiveHomeSnapshot<'_>, now_ms: u64) {
    ui.label(RichText::new("THIS DEVICE").size(10.5).strong().color(theme::FG_DIM()));
    let (rect, _) = ui.allocate_exact_size(Vec2::new(GUIDED_CONTENT_WIDTH, 38.0), Sense::hover());
    let p = ui.painter();
    let badge = Rect::from_center_size(Pos2::new(rect.min.x + 17.0, rect.center().y), Vec2::splat(34.0));
    paint_device_badge(p, badge, false, DeviceGlyphKind::Laptop);

    let role_txt = match act.home.role {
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
    paint_box(p, pill_rect, 11, theme::PANEL_BG_ALT(), theme::BORDER_SUBTLE());
    p.text(
        pill_rect.center(),
        Align2::CENTER_CENTER,
        role_txt,
        pill_font,
        theme::FG_SOFT(),
    );

    let text_x = badge.max.x + 10.0;
    let tp = ui.painter_at(Rect::from_min_max(
        Pos2::new(text_x, rect.min.y),
        Pos2::new((pill_rect.min.x - 8.0).max(text_x), rect.max.y),
    ));
    let paired = format!(
        "Paired with {} {}",
        act.home.name,
        format_paired_date(act.home.paired_at_ms, now_ms)
    );
    let (top_pos, bot_pos) = (
        Pos2::new(text_x, rect.center().y - 7.5),
        Pos2::new(text_x, rect.center().y + 8.5),
    );
    tp.text(
        top_pos,
        Align2::LEFT_CENTER,
        device_name,
        FontId::proportional(13.0),
        theme::FG(),
    );
    tp.text(
        bot_pos,
        Align2::LEFT_CENTER,
        paired,
        FontId::proportional(11.5),
        theme::FG_DIM(),
    );
}

fn render_unpair_footer(ui: &mut Ui, act: &ActiveHomeSnapshot<'_>) -> bool {
    let mut unpair = false;
    ui.allocate_ui_with_layout(
        Vec2::new(GUIDED_CONTENT_WIDTH, 24.0),
        Layout::right_to_left(Align::Center),
        |ui| {
            let label = format!("Unpair {}", act.home.name);
            let btn = egui::Button::new(RichText::new(label).size(12.0).color(theme::PALETTE_RED())).frame(false);
            unpair = ui.add(btn).on_hover_cursor(CursorIcon::PointingHand).clicked();
        },
    );
    unpair
}

fn paint_thin_divider(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(GUIDED_CONTENT_WIDTH, 4.0), Sense::hover());
    let (left, right) = (
        Pos2::new(rect.min.x, rect.center().y),
        Pos2::new(rect.max.x, rect.center().y),
    );
    ui.painter().line_segment(
        [left, right],
        Stroke::new(0.5, theme::alpha(theme::BORDER_SUBTLE(), 180)),
    );
}
