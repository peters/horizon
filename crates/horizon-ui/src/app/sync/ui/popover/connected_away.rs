//! Guided screen `A3`: **Connected away device** (`SYNC-48`, `SYNC-49`).

use egui::{
    Align, Align2, Color32, Context, CornerRadius, CursorIcon, FontId, Frame, Id, Label, Layout, Margin, Pos2, Rect,
    RichText, Sense, Stroke, Ui, UiBuilder, Vec2,
};
use horizon_core::sync::{HubLatencyEvent, SavedHome, SyncConnectionFailure, SyncRole};

use super::board_rows::{BOARD_LIST_LABEL, BoardRow, add_home_row, board_row, local_board_row, section_label};
use super::{
    DeviceGlyphKind, GUIDED_CONTENT_WIDTH, SyncPopoverView, format_paired_date, format_relative_last_used,
    friendly_away_error, render_guided_header, show_guided_popover_frame,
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

/// The board that the person chose in the list **Show in this window**.
enum BoardChoice {
    /// A saved home that is not the active home.
    Home(String),
    /// The board of the active home, from the Local board.
    ActiveHome,
    Local,
}

struct BoardList<'a> {
    homes: &'a [SavedHome],
    active_id: Option<&'a str>,
    active: Option<&'a ActiveHomeSnapshot>,
    failure: Option<&'a SyncConnectionFailure>,
    now_ms: u64,
    device_label: &'a str,
    local_board: bool,
}

/// One row for each saved home, then the Local row.
fn render_board_list(app: &HorizonApp, ui: &mut Ui, list: &BoardList<'_>) -> Option<BoardChoice> {
    let online = list.active.is_some_and(|active| active.online);
    let reading = active_home_reading(app, online);
    let mut choice = None;
    section_label(ui, BOARD_LIST_LABEL);
    for home in list.homes {
        let is_active = list.active_id == Some(home.id.as_str());
        let (dot_col, sub_line) = home_card_status(app, home, is_active, list.active, list.failure, list.now_ms);
        let selected = is_active && !list.local_board;
        let row = BoardRow {
            glyph: DeviceGlyphKind::from_name(&home.name),
            title: &home.name,
            dot: Some(dot_col),
            subtitle: &sub_line,
            reading: reading
                .as_ref()
                .filter(|_| is_active)
                .map(|(text, color)| (text.as_str(), *color)),
            selected,
            spoken: format!("Show the board of {}", home.name),
        };
        if board_row(ui, &row) && !selected {
            choice = Some(if is_active {
                BoardChoice::ActiveHome
            } else {
                BoardChoice::Home(home.id.clone())
            });
        }
    }
    if local_board_row(ui, list.device_label, list.local_board) && !list.local_board {
        choice = Some(BoardChoice::Local);
    }
    choice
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
    let mut board_choice: Option<BoardChoice> = None;
    let local_board = app.sync.is_local_board_mode();
    let mut unpair_id: Option<String> = None;
    let mut reopen_one: Option<(String, String)> = None;
    let mut reopen_all = false;
    let mut retry_connect = false;
    let now_ms = now_unix_ms();
    let home_restart = app.away_home_restart();

    show_guided_popover_frame(ctx, |ui| {
        render_guided_header(app, ui, pill_text, pill_state);
        scroll_popover_body(ui, |ui| {
            if let Some(message) = away_error_message(raw_err.as_deref(), active_snap.as_ref(), failure.as_ref()) {
                render_away_error_banner(ui, &message, !is_auth_failure, &mut retry_connect);
            }
            if let Some(restart) = &home_restart {
                render_restart_banner(ui, &restart.banner_text(now_ms));
            }
            let list = BoardList {
                homes: &homes,
                active_id: active_id.as_deref(),
                active: active_snap.as_ref(),
                failure: failure.as_ref(),
                now_ms,
                device_label: &device_label,
                local_board,
            };
            board_choice = render_board_list(app, ui, &list);
            add_home = add_home_row(ui);
            if let Some(act) = &active_snap {
                if let Some(sub) = &app.sync.pub_sub.1 {
                    paint_thin_divider(ui);
                    latency::show(ui, &sub.hub_latency());
                }
                render_dismissed_mirrors_row(ui, &dismissed_rows, &mut reopen_one, &mut reopen_all);
                paint_thin_divider(ui);
                render_this_device_row(ui, &device_label, act, now_ms, &mut unpair_id);
            }
        });
    });

    if add_home {
        app.open_connect_home_view(SyncPopoverView::ConnectedAway);
    } else if retry_connect {
        app.retry_sync_connection(ctx);
    } else if let Some(choice) = board_choice {
        match choice {
            BoardChoice::Home(id) => app.select_saved_sync_home(&id, ctx),
            BoardChoice::Local => app.switch_board_view_mode(ctx, BoardViewMode::Local),
            BoardChoice::ActiveHome => {
                if let Some((remote_id, _, _)) = app.sync.remote_board_targets(&local_nid).into_iter().next() {
                    app.switch_board_view_mode(ctx, BoardViewMode::RemoteNode(remote_id));
                }
            }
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
            return (theme::PALETTE_GREEN(), format!("Home · {ws_w} · {pn_w}"));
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

/// The error of the connection to the active home, when it is down and no attempt runs.
fn away_error_message(
    raw_err: Option<&str>,
    active: Option<&ActiveHomeSnapshot>,
    failure: Option<&SyncConnectionFailure>,
) -> Option<String> {
    let (err, act) = raw_err.zip(active).filter(|(_, act)| !act.online && !act.busy)?;
    Some(if matches!(failure, Some(SyncConnectionFailure::Unreachable)) {
        format!("Cannot reach {}.", act.name)
    } else {
        friendly_away_error(err, &act.name, false)
    })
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

/// The pending planned restart of the home, in the status-frame recipe of a warning.
fn render_restart_banner(ui: &mut Ui, message: &str) {
    Frame::new()
        .fill(theme::alpha(theme::PALETTE_YELLOW(), 24))
        .corner_radius(CornerRadius::same(8))
        .stroke(Stroke::new(1.0, theme::alpha(theme::PALETTE_YELLOW(), 90)))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(GUIDED_CONTENT_WIDTH - 20.0);
            ui.add(Label::new(RichText::new(message).size(11.5).color(theme::PALETTE_YELLOW())).wrap());
        });
}

/// The newest hub latency, for the row of the home that this device is connected to.
fn active_home_reading(app: &HorizonApp, online: bool) -> Option<(String, Color32)> {
    let event = app
        .sync
        .pub_sub
        .1
        .as_ref()
        .filter(|_| online)?
        .hub_latency()
        .current(std::time::Instant::now())
        .filter(|event| matches!(event, HubLatencyEvent::Reply(_)))?;
    let (text, _) = latency::latency_label(Some(event), "");
    Some((text, theme::FG_SOFT()))
}

/// One row for the dismissed mirrors. A click on its label opens the list.
fn render_dismissed_mirrors_row(
    ui: &mut Ui,
    rows: &[crate::app::sync::ui::DismissedMirrorRow],
    reopen_one: &mut Option<(String, String)>,
    reopen_all: &mut bool,
) {
    if rows.is_empty() {
        return;
    }
    paint_thin_divider(ui);
    let open_id = Id::unique("a3_dismissed_mirrors_open");
    let mut open = ui.data(|data| data.get_temp::<bool>(open_id)).unwrap_or(false);
    ui.allocate_ui_with_layout(
        Vec2::new(GUIDED_CONTENT_WIDTH, 26.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            let (mark, _) = ui.allocate_exact_size(Vec2::new(10.0, 10.0), Sense::hover());
            paint_fold_mark(ui, mark, open);
            let label = format!("Dismissed mirrors ({})", rows.len());
            let toggle = egui::Button::new(RichText::new(label).size(12.0).color(theme::FG_SOFT())).frame(false);
            if ui.add(toggle).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                open = !open;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let btn = egui::Button::new(RichText::new("Reopen all").size(11.5).color(theme::FG()))
                    .fill(theme::PANEL_BG_ALT())
                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
                    .corner_radius(CornerRadius::same(8));
                if ui.add(btn).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    *reopen_all = true;
                }
            });
        },
    );
    ui.data_mut(|data| data.insert_temp(open_id, open));
    if open {
        egui::ScrollArea::vertical()
            .id_salt("a3_dismissed_mirrors")
            .max_height(140.0)
            .show(ui, |ui| {
                super::advanced::render_dismissed_mirror_rows(ui, rows, reopen_one);
            });
    }
}

/// A chevron that points right on a closed list and down on an open list.
fn paint_fold_mark(ui: &Ui, rect: Rect, open: bool) {
    let c = rect.center();
    let stroke = Stroke::new(1.4, theme::FG_DIM());
    let (a, tip, b) = if open {
        (Vec2::new(-3.5, -1.5), Vec2::new(0.0, 2.0), Vec2::new(3.5, -1.5))
    } else {
        (Vec2::new(-1.5, -3.5), Vec2::new(2.0, 0.0), Vec2::new(-1.5, 3.5))
    };
    ui.painter().line_segment([c + a, c + tip], stroke);
    ui.painter().line_segment([c + tip, c + b], stroke);
}

/// This device, its pairing and its role in one row, with **Unpair** at the right.
fn render_this_device_row(
    ui: &mut Ui,
    device_name: &str,
    act: &ActiveHomeSnapshot,
    now_ms: u64,
    unpair_id: &mut Option<String>,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(GUIDED_CONTENT_WIDTH, 38.0), Sense::hover());
    // **Unpair** shares the first line with the name. The second line has the full width.
    let first_line = Rect::from_min_max(rect.min, Pos2::new(rect.max.x, rect.center().y + 2.0));
    let mut actions = ui.new_child(
        UiBuilder::new()
            .max_rect(first_line)
            .layout(Layout::right_to_left(Align::Center)),
    );
    let label = format!("Unpair {}", act.name);
    let btn = egui::Button::new(RichText::new(label).size(12.0).color(theme::PALETTE_RED())).frame(false);
    let unpair = actions.add(btn).on_hover_cursor(CursorIcon::PointingHand);
    if unpair.clicked() {
        *unpair_id = Some(act.id.clone());
    }

    let role_txt = match act.role {
        SyncRole::Full => "Full access",
        SyncRole::ViewAndApprove => "View & approve",
    };
    let name_clip = Rect::from_min_max(
        rect.min,
        Pos2::new((unpair.rect.min.x - 8.0).max(rect.min.x), first_line.max.y),
    );
    let tp = ui.painter_at(name_clip);
    let name = tp.text(
        Pos2::new(rect.min.x, rect.center().y - 8.0),
        Align2::LEFT_CENTER,
        device_name,
        FontId::proportional(13.0),
        theme::FG(),
    );
    tp.text(
        Pos2::new(name.right(), rect.center().y - 8.0),
        Align2::LEFT_CENTER,
        " · this device",
        FontId::proportional(13.0),
        theme::FG_DIM(),
    );
    let paired_line = format!(
        "Paired with {} {} · {role_txt}",
        act.name,
        format_paired_date(act.paired_at_ms, now_ms)
    );
    ui.painter_at(rect).text(
        Pos2::new(rect.min.x, rect.center().y + 9.0),
        Align2::LEFT_CENTER,
        paired_line,
        FontId::proportional(11.5),
        theme::FG_DIM(),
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
