//! Guided screen `A3`: **Connected away device** (`SYNC-48`, `SYNC-49`).

mod dismissed;
mod paired_devices;

use egui::{
    Align, Align2, Color32, Context, CornerRadius, CursorIcon, FontId, Frame, Id, Label, Layout, Margin, Pos2, Rect,
    RichText, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};
use horizon_core::sync::{HubLatencyEvent, SavedHome, SyncConnectionFailure, SyncMode, SyncRole};

use super::board_rows::{BOARD_LIST_LABEL, BoardRow, add_home_row, board_row, local_board_row, section_label};
use super::widgets::{paint_box, paint_chevron_right, paint_home_icon};
use super::{
    DeviceGlyphKind, GUIDED_CONTENT_WIDTH, SyncPopoverView, close_guided_popover, format_paired_date,
    format_relative_last_used, friendly_away_error, paint_status_dot_pill, show_guided_popover_frame,
};
use crate::app::HorizonApp;
use crate::app::sync::SyncController;
use crate::app::sync::away_ctrl::now_unix_ms;
use crate::app::sync::board_mode::BoardViewMode;
use crate::app::sync::ui::{SyncVisualState, health, latency, scroll_popover_body};
use crate::terminal_widget::PredictiveEchoFrame;
use crate::theme;

impl SyncController {
    pub(in crate::app) fn away_predictive_echo_frame(&self, now: std::time::Instant) -> Option<PredictiveEchoFrame> {
        let sub = self.pub_sub.1.as_ref()?;
        let input = sub.input_latency();
        let hub_rtt = match sub.hub_latency().current(now) {
            Some(HubLatencyEvent::Reply(rtt)) => Some(rtt),
            _ => None,
        };
        if !horizon_core::sync::should_show_predictions(&input, hub_rtt) {
            return None;
        }
        Some(PredictiveEchoFrame {
            now,
            max_age: horizon_core::sync::prediction_expiry(&input),
        })
    }
}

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
        let awaiting_this = app.sync.board_mode.awaiting_home.as_deref() == Some(home.id.as_str());
        let remote_offline = app.sync.cached_summary.as_ref().is_some_and(|sum| {
            sum.nodes.iter().any(|n| n.node_id != local_nid)
                && !sum.nodes.iter().any(|n| n.node_id != local_nid && n.online)
        });
        let connecting = app.sync.flags[0]
            || (awaiting_this
                && app.sync.active_failure().is_none()
                && app.sync.active_error().is_none()
                && !remote_offline);
        Some(Self {
            home,
            online: app.sync.is_online(),
            busy: connecting,
            ws_count,
            panel_count,
        })
    }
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
    active: Option<&'a ActiveHomeSnapshot<'a>>,
    failure: Option<&'a SyncConnectionFailure>,
    now_ms: u64,
    device_label: &'a str,
    local_board: bool,
}

enum AwayAction {
    AddHome,
    RetryConnect,
    UseLocalHome,
    CancelLocalHome,
    ConfirmLocalHome,
    Board(BoardChoice),
    TogglePredictiveEcho,
    StopSimulatedLink,
    ReopenAll,
    ReopenOne(String, String),
    PairedDevice(paired_devices::Choice),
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
    let is_auth_failure = matches!(
        failure,
        Some(SyncConnectionFailure::RefusedPairingCode | SyncConnectionFailure::RemovedDevice)
    );

    let dismissed_rows = app.sync.dismissed_mirror_rows();
    let is_local_board = app.sync.is_local_board_mode();
    let confirming_local_home = is_away_mode && active_snap.is_some() && app.sync.away.confirm_start_local_home;
    let local_board_desc = confirming_local_home.then(|| local_board_summary(app));
    let mut action: Option<AwayAction> = None;
    let now_ms = now_unix_ms();
    let home_restart = app.away_home_restart();
    let simulated_link = app.away_simulated_link();
    if simulated_link.is_some() {
        ctx.request_repaint_after(crate::app::sync::ui::toolbar::SIMULATED_LINK_REDRAW);
    }

    let popover_rect = show_guided_popover_frame(ctx, |ui| {
        render_away_header(ui, pill_text, pill_state);
        scroll_popover_body(ui, |ui| {
            if let Some(status) = simulated_link
                && crate::app::sync::ui::banners::render_simulated_link_banner(ui, status)
            {
                action = Some(AwayAction::StopSimulatedLink);
            }
            if let Some(message) = away_error_message(raw_err.as_deref(), active_snap.as_ref(), failure.as_ref())
                && render_away_error_banner(ui, &message, !is_auth_failure)
            {
                action = Some(AwayAction::RetryConnect);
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
                local_board: is_local_board,
            };
            if let Some(choice) = render_board_list(app, ui, &list) {
                action = Some(AwayAction::Board(choice));
            }
            if add_home_row(ui) {
                action = Some(AwayAction::AddHome);
            }
            if paint_use_local_home_card(ui, confirming_local_home) {
                action = Some(AwayAction::UseLocalHome);
            }
            if let (Some(act), Some(board_desc)) = (active_snap.as_ref(), local_board_desc.as_deref()) {
                render_start_local_home_confirmation(ui, &act.home.name, board_desc, &mut action);
            }
            if let Some(act) = &active_snap {
                show_health_and_latency(app, ui, act);
                if render_predict_typing_toggle(ui, app.template_config.sync.predictive_echo) {
                    action = Some(AwayAction::TogglePredictiveEcho);
                }
                dismissed::render_dismissed_mirrors_row(ui, &dismissed_rows, &mut action);
                if let Some(choice) = paired_devices::show(app, ui, &act.home.name) {
                    action = Some(AwayAction::PairedDevice(choice));
                }
                paint_thin_divider(ui);
                if render_this_device_row(ui, &device_label, act, now_ms) {
                    action = Some(AwayAction::Unpair(act.home.id.clone()));
                }
            }
        });
    });

    let clicked_outside = detect_outside_click(ctx, popover_rect);
    if let Some(action) = action {
        apply_away_action(app, ctx, &local_nid, is_away_mode && active_snap.is_some(), action);
    } else if clicked_outside {
        close_guided_popover(app);
    }
}

fn show_health_and_latency(app: &HorizonApp, ui: &mut Ui, act: &ActiveHomeSnapshot) {
    let Some(sub) = &app.sync.pub_sub.1 else {
        return;
    };
    if let Some(home_health) = app.away_active_home_health().filter(|_| act.online && !act.busy) {
        paint_thin_divider(ui);
        health::show_section(ui, &home_health);
    }
    paint_thin_divider(ui);
    latency::show_compact(ui, &sub.hub_latency(), &sub.input_latency(), &act.home.name);
}

fn detect_outside_click(ctx: &Context, popover_rect: Rect) -> bool {
    let frame_id = Id::unique("a3_popover_open_frames");
    let frame_nr = ctx.cumulative_frame_nr();
    let was_open = ctx.data_mut(|d| {
        let (prev, cur) = d
            .get_temp::<(Option<u64>, Option<u64>)>(frame_id)
            .unwrap_or((None, None));
        let prev = if cur == Some(frame_nr) { prev } else { cur };
        d.insert_temp(frame_id, (prev, Some(frame_nr)));
        prev == Some(frame_nr.saturating_sub(1))
    });
    let clicked = was_open
        && ctx.input(|input| {
            input.pointer.any_click()
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|pos| !popover_rect.contains(pos))
        });
    if clicked {
        ctx.data_mut(|d| d.remove::<(Option<u64>, Option<u64>)>(frame_id));
    }
    clicked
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
        AwayAction::Board(BoardChoice::Home(id)) => app.select_saved_sync_home(&id, ctx),
        AwayAction::Board(BoardChoice::Local) => app.switch_board_view_mode(ctx, BoardViewMode::Local),
        AwayAction::Board(BoardChoice::ActiveHome) => {
            if let Some((remote_id, _, _)) = app.sync.remote_board_targets(local_nid).into_iter().next() {
                app.switch_board_view_mode(ctx, BoardViewMode::RemoteNode(remote_id));
            } else if let Some(active_id) = app.template_config.sync.active_home().map(|h| h.id.clone()) {
                app.capture_current_board_mode_view();
                app.remember_shown_board_view(ctx);
                app.enter_awaiting_home(ctx, active_id);
            }
        }
        AwayAction::TogglePredictiveEcho => {
            let mut next = app.template_config.clone();
            next.sync.predictive_echo = !next.sync.predictive_echo;
            app.sync.cfg_gen.1 = Some(next.sync_runtime_fingerprint());
            app.template_config = next.clone();
            app.settings_io.save_config(app.config_path.clone(), next);
        }
        AwayAction::StopSimulatedLink => {
            let _ = app.stop_simulated_link();
            ctx.request_repaint();
        }
        AwayAction::ReopenAll => app.reopen_all_dismissed_mirrors(ctx),
        AwayAction::ReopenOne(nid, pid) => app.reopen_dismissed_mirror(&nid, &pid, ctx),
        AwayAction::PairedDevice(choice) => paired_devices::apply(app, choice),
        AwayAction::Unpair(id) => app.unpair_saved_sync_home(&id, ctx),
    }
}

/// One row for each saved home, then the Local row.
fn render_board_list(app: &HorizonApp, ui: &mut Ui, list: &BoardList<'_>) -> Option<BoardChoice> {
    let online = list.active.is_some_and(|active| active.online && !active.busy);
    let reading = active_home_reading(app, online);
    let mut choice = None;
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

fn render_away_header(ui: &mut Ui, pill_text: &str, pill_state: SyncVisualState) {
    ui.allocate_ui_with_layout(
        Vec2::new(GUIDED_CONTENT_WIDTH, 22.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            section_label(ui, BOARD_LIST_LABEL);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                paint_status_dot_pill(ui, pill_text, pill_state);
            });
        },
    );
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
                    "Home · {} workspace{ws_s} · {} panel{pn_s}",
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

/// The error of the connection to the active home, when it is down and no attempt runs.
fn away_error_message(
    raw_err: Option<&str>,
    active: Option<&ActiveHomeSnapshot<'_>>,
    failure: Option<&SyncConnectionFailure>,
) -> Option<String> {
    let (err, act) = raw_err.zip(active).filter(|(_, act)| !act.online && !act.busy)?;
    Some(if matches!(failure, Some(SyncConnectionFailure::Unreachable)) {
        format!("Cannot reach {}.", act.home.name)
    } else {
        friendly_away_error(err, &act.home.name, false)
    })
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

fn paint_use_local_home_card(ui: &mut Ui, highlighted: bool) -> bool {
    const TITLE: &str = "Use this computer as a home";
    const HINT: &str = "Access your local workspaces from your phone or another computer.";

    let text_width = (GUIDED_CONTENT_WIDTH - 58.0 - 26.0).max(1.0);
    let title_galley = ui
        .painter()
        .layout(TITLE.to_owned(), FontId::proportional(14.0), theme::FG(), text_width);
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

    let fill = if highlighted {
        theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.14)
    } else if resp.hovered() {
        theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.08)
    } else {
        theme::PANEL_BG_ALT()
    };
    let stroke = if resp.has_focus() {
        Stroke::new(2.0, theme::FG())
    } else if highlighted {
        Stroke::new(1.5, theme::ACCENT())
    } else if resp.hovered() {
        Stroke::new(1.0, theme::FG_DIM())
    } else {
        Stroke::new(1.0, theme::BORDER_SUBTLE())
    };
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(10), fill);
    p.rect_stroke(rect, CornerRadius::same(10), stroke, StrokeKind::Inside);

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
            ui.add(Label::new(RichText::new(body).size(12.5).color(theme::FG_SOFT())).wrap());
            let row_size = Vec2::new(ui.available_width(), ui.spacing().interact_size.y);
            ui.allocate_ui_with_layout(row_size, Layout::right_to_left(Align::Center), |ui| {
                let start_btn =
                    egui::Button::new(RichText::new("Start local home").size(12.5).strong().color(theme::BG()))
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

/// This device, its pairing and its role in one row, with **Unpair** at the right.
fn render_this_device_row(ui: &mut Ui, device_name: &str, act: &ActiveHomeSnapshot<'_>, now_ms: u64) -> bool {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(GUIDED_CONTENT_WIDTH, 38.0), Sense::hover());
    // **Unpair** shares the first line with the name. The second line has the full width.
    let first_line = Rect::from_min_max(rect.min, Pos2::new(rect.max.x, rect.center().y + 2.0));
    let mut actions = ui.new_child(
        UiBuilder::new()
            .max_rect(first_line)
            .layout(Layout::right_to_left(Align::Center)),
    );
    let label = format!("Unpair {}", act.home.name);
    let btn = egui::Button::new(RichText::new(label).size(12.5).color(theme::PALETTE_RED())).frame(false);
    let unpair = actions.add(btn).on_hover_cursor(CursorIcon::PointingHand);

    let role_txt = match act.home.role {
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
        act.home.name,
        format_paired_date(act.home.paired_at_ms, now_ms)
    );
    ui.painter_at(rect).text(
        Pos2::new(rect.min.x, rect.center().y + 9.0),
        Align2::LEFT_CENTER,
        paired_line,
        FontId::proportional(11.5),
        theme::FG_DIM(),
    );
    unpair.clicked()
}

fn render_predict_typing_toggle(ui: &mut Ui, enabled: bool) -> bool {
    let tooltip = "Show typed characters at once in mirrored terminals when latency is 40 ms or higher. Predictions are underlined until the home confirms them. Password prompts stay hidden.";
    ui.add_space(4.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(GUIDED_CONTENT_WIDTH, 24.0), Sense::click());
    let painter = ui.painter_at(rect);
    painter.text(
        Pos2::new(rect.left(), rect.center().y),
        Align2::LEFT_CENTER,
        "Predict typing",
        FontId::proportional(12.5),
        theme::FG(),
    );
    let switch_size = Vec2::new(32.0, 18.0);
    let switch_rect = Rect::from_min_size(
        Pos2::new(rect.right() - switch_size.x, rect.center().y - switch_size.y * 0.5),
        switch_size,
    );
    let (track_fill, track_stroke, knob_fill) = if enabled {
        (theme::ACCENT(), theme::ACCENT(), theme::BG())
    } else {
        (theme::PANEL_BG_ALT(), theme::BORDER_STRONG(), theme::FG_SOFT())
    };
    painter.rect(
        switch_rect,
        CornerRadius::same(9),
        track_fill,
        Stroke::new(1.0, track_stroke),
        StrokeKind::Inside,
    );
    let knob_x = if enabled {
        switch_rect.max.x - 9.0
    } else {
        switch_rect.min.x + 9.0
    };
    painter.circle_filled(Pos2::new(knob_x, switch_rect.center().y), 6.0, knob_fill);
    if response.has_focus() {
        painter.rect_stroke(
            switch_rect.expand(2.0),
            CornerRadius::same(11),
            Stroke::new(1.5, theme::ACCENT()),
            StrokeKind::Outside,
        );
    }
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, enabled, "Predict typing"));
    response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tooltip)
        .clicked()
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_support::raw_input;

    #[test]
    fn start_local_home_confirmation_height_follows_its_content() {
        let ctx = Context::default();
        let card_height = |window_height, board: &str| {
            let mut height = 0.0;
            ctx.run_ui(raw_input([800.0, window_height], None), |ui| {
                height = ui
                    .scope(|ui| render_start_local_home_confirmation(ui, "Studio", board, &mut None))
                    .response
                    .rect
                    .height();
            })
            .drop_without_applying_deltas();
            height
        };

        let board = "Local board (empty)";
        let compact = card_height(600.0, board);
        let tall = card_height(1_200.0, board);
        assert!((tall - compact).abs() < 1.0, "card grew from {compact} to {tall} pt");
        let long_board = format!("Local board (1 workspace: {})", "Design work ".repeat(12));
        assert!(card_height(1_200.0, &long_board) > compact);
    }
}
