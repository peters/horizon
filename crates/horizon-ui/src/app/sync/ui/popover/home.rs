//! Screens `H2` & `H3` — Home workstation identity card, role switch, and 8-cell pairing code.

mod devices;
pub(in crate::app::sync) mod qr;
mod tailscale;

use std::time::{Duration, Instant};

use egui::{
    Align, Align2, Context, CornerRadius, CursorIcon, FontId, Id, Label, Layout, Margin, Pos2, Rect, RichText, Sense,
    Stroke, Ui, Vec2,
};
use horizon_core::sync::{SHORT_PAIRING_CODE_CHARS, SyncDeviceRole, TailscaleRecoveryAction};

use self::devices::{paint_secondary_icon_button, render_devices_section, render_stop_home_footer};
use self::qr::paint_pairing_qr;
use self::tailscale::render_tailscale_guidance_card;
use super::SyncPopoverView;
use super::widgets::{
    GUIDED_INNER_WIDTH, GuidedPillTone, elevated_card_frame, paint_box, paint_server_node_icon, paint_tag_pill,
    render_guided_header, render_status_banner, show_guided_popover_frame,
};
use crate::app::HorizonApp;
use crate::app::sync::home_ctrl::{ActiveHomeCode, HomeUiState, display_home_address};
use crate::app::sync::ui::{health, scroll_popover_body_with_bottom_reserve};
use crate::home_cli::format::HomeStatusView;
use crate::theme;

#[derive(Default)]
struct HomePopoverActions {
    close_popover: bool,
    switch_role: Option<SyncDeviceRole>,
    new_code: bool,
    copy_link: Option<String>,
    copy_command: Option<String>,
    open_url: Option<String>,
    probe_tailscale: bool,
    recover_tailscale: Option<TailscaleRecoveryAction>,
    retry_tailscale: bool,
    rollback_to_prev_home: bool,
    open_add_device: bool,
    hide_add_device: bool,
    revoke_device: Option<String>,
    ask_stop_home: bool,
    cancel_stop_home: bool,
    confirm_stop_home: bool,
}

pub(super) fn show_home_popover(app: &mut HorizonApp, ctx: &Context) {
    let now = Instant::now();
    let online_count = app.sync.home.online_device_count();
    let active_err = app.sync.active_error();
    let tailnet_unavailable = app.sync.home.snapshot.as_ref().is_some_and(|s| !s.tailnet_reachable);
    let invitation_ready = app.sync.home.invitation_ready();
    let (pill_text, pill_tone) = if app.sync.home.is_starting() && app.sync.home.snapshot.is_none() {
        ("Connecting…".to_owned(), GuidedPillTone::Warning)
    } else if !app.sync.is_online() && active_err.is_some() {
        ("Error".to_owned(), GuidedPillTone::Danger)
    } else if tailnet_unavailable {
        ("Tailscale needed".to_owned(), GuidedPillTone::Warning)
    } else if online_count > 0 {
        (format!("Home · {online_count} online"), GuidedPillTone::Success)
    } else {
        ("Home".to_owned(), GuidedPillTone::Success)
    };
    let fallback_name = app.template_config.sync.effective_identity().2;
    let mut actions = HomePopoverActions::default();
    let mut chosen_board = None;

    show_guided_popover_frame(ctx, "sync_popover_home", |ui| {
        ui.spacing_mut().item_spacing.y = 10.0;
        actions.close_popover = render_guided_header(ui, &pill_text, pill_tone);
        let footer_reserve = if app.sync.home.confirm_stop() { 96.0 } else { 32.0 };
        scroll_popover_body_with_bottom_reserve(ui, footer_reserve, |ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            if let Some(err) = active_err.as_deref() {
                render_status_banner(ui, theme::PALETTE_RED(), "Home service error", err);
            }
            render_home_identity_card(ui, app.sync.home.snapshot.as_ref(), &fallback_name);
            chosen_board = super::board_rows::node_board_rows(app, ui);

            let has_devices = app.sync.home.snapshot.as_ref().is_some_and(|s| !s.devices.is_empty());
            let show_add =
                invitation_ready && (app.sync.home.show_add_device() || (!has_devices && app.sync.home.is_starting()));
            if tailnet_unavailable {
                app.sync.home.pairing_qr.clear();
                render_tailscale_guidance_card(ui, &app.sync.home, &mut actions);
            } else if show_add {
                render_add_device_section(ui, ctx, &mut app.sync.home, has_devices, now, &mut actions);
            } else {
                app.sync.home.prune_expired_qr(now);
            }
            if let Some(home_health) = app.sync.home.snapshot.as_ref().and_then(|s| s.health.as_ref()) {
                health::show_section(ui, home_health);
            }
            render_devices_section(ui, &app.sync.home, show_add || !invitation_ready, &mut actions);
        });
        render_stop_home_footer(ui, app.sync.home.confirm_stop(), online_count, &mut actions);
    });

    apply_home_popover_actions(app, ctx, actions, now);
    if let Some(mode) = chosen_board {
        app.switch_board_view_mode(ctx, mode);
    }
}

fn apply_home_popover_actions(app: &mut HorizonApp, ctx: &Context, actions: HomePopoverActions, now: Instant) {
    if let Some(url) = app.sync.home.take_pending_open_url() {
        ctx.open_url(egui::OpenUrl::new_tab(url));
    }
    if actions.close_popover {
        app.sync.flags[3] = false;
        app.sync.draft.popover_view = SyncPopoverView::Auto;
        app.sync.home.set_confirm_stop(false);
        return;
    }
    if actions.rollback_to_prev_home {
        app.cancel_or_rollback_home_setup(ctx);
        return;
    }
    if let Some(url) = actions.open_url {
        ctx.open_url(egui::OpenUrl::new_tab(url));
    }
    if actions.probe_tailscale {
        app.sync.dispatch_probe_tailscale(ctx);
    }
    if let Some(action) = actions.recover_tailscale {
        app.sync.dispatch_recover_tailscale(action, ctx);
    }
    if actions.retry_tailscale {
        app.retry_home_tailscale(ctx);
    }
    if let Some(command) = actions.copy_command {
        ctx.copy_text(command);
    }
    if let Some(link) = actions.copy_link {
        ctx.copy_text(link);
        app.sync.home.copied_until = Some(now + Duration::from_secs(2));
        ctx.request_repaint_after(Duration::from_secs(2));
    }
    if let Some(role) = actions.switch_role {
        app.sync.dispatch_create_home_code(role, ctx);
    } else if actions.new_code {
        app.sync.dispatch_create_home_code(app.sync.home.effective_role(), ctx);
    } else if actions.open_add_device && app.sync.home.invitation_ready() {
        app.sync.home.set_show_add_device(true);
        let expired = app
            .sync
            .home
            .active_code
            .as_ref()
            .is_none_or(|c| c.remaining(now).is_zero());
        if expired && !app.sync.home.is_creating_code() {
            app.sync.dispatch_create_home_code(app.sync.home.effective_role(), ctx);
        }
    } else if actions.hide_add_device {
        app.sync.home.set_show_add_device(false);
    }
    if let Some(dev_id) = actions.revoke_device {
        app.sync.dispatch_revoke_home_device(dev_id, ctx);
    }
    if actions.ask_stop_home {
        app.sync.home.set_confirm_stop(true);
    } else if actions.cancel_stop_home {
        app.sync.home.set_confirm_stop(false);
    } else if actions.confirm_stop_home {
        app.stop_guided_home_mode(ctx);
    }
}

fn render_home_identity_card(ui: &mut Ui, snap: Option<&HomeStatusView>, fallback_name: &str) {
    let name = snap.map_or(fallback_name, |s| s.home_name.as_str());
    let address = snap.map_or_else(|| "Starting local hub…".to_owned(), display_home_address);
    elevated_card_frame(Margin::symmetric(12, 8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            let (badge, _) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::hover());
            let fill = theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.28);
            paint_box(ui.painter(), badge, 9, fill, theme::alpha(theme::ACCENT(), 90));
            paint_server_node_icon(ui.painter(), badge.center(), theme::FG());
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.add(Label::new(RichText::new(name).size(14.0).strong().color(theme::FG())).truncate());
                ui.add(Label::new(RichText::new(address).monospace().size(11.5).color(theme::FG_SOFT())).truncate());
            });
            if snap.is_some_and(|s| s.tailscale_online) {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    paint_tag_pill(ui, "Tailscale", theme::PALETTE_CYAN());
                });
            }
        });
    });
}

fn render_add_device_section(
    ui: &mut Ui,
    ctx: &Context,
    home: &mut HomeUiState,
    can_hide: bool,
    now: Instant,
    actions: &mut HomePopoverActions,
) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        ui.horizontal(|ui| {
            ui.label(RichText::new("ADD A DEVICE").size(10.5).strong().color(theme::FG_DIM()));
            if can_hide {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let btn = egui::Button::new(RichText::new("Hide").size(11.0).color(theme::FG_DIM())).frame(false);
                    if ui.add(btn).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                        actions.hide_add_device = true;
                    }
                });
            }
        });

        let cur_role = home.effective_role();
        render_role_segmented_switch(ui, cur_role, home.is_creating_code(), actions);
        let role_hint = match cur_role {
            SyncDeviceRole::ViewAndApprove => "View & approve can read the board and answer an agent prompt.",
            SyncDeviceRole::Full | SyncDeviceRole::Unspecified => {
                "Full access can type, and can open, close and move panels."
            }
        };
        ui.add(Label::new(RichText::new(role_hint).size(12.5).color(theme::FG_SOFT())).wrap());
        render_pairing_code_card(ui, ctx, home, now, actions);
    });
}

fn render_role_segmented_switch(ui: &mut Ui, current: SyncDeviceRole, busy: bool, actions: &mut HomePopoverActions) {
    let (bar, _) = ui.allocate_exact_size(Vec2::new(GUIDED_INNER_WIDTH, 32.0), Sense::hover());
    paint_box(ui.painter(), bar, 9, theme::BG_ELEVATED(), theme::BORDER_SUBTLE());

    let inner = bar.shrink(2.0);
    let mid_x = inner.min.x + inner.width() * 0.5;
    let left = Rect::from_min_max(inner.min, Pos2::new(mid_x, inner.max.y));
    let right = Rect::from_min_max(Pos2::new(mid_x, inner.min.y), inner.max);
    for (role, label, rect, id) in [
        (SyncDeviceRole::Full, "Full access", left, "sync_home_role_full"),
        (
            SyncDeviceRole::ViewAndApprove,
            "View & approve",
            right,
            "sync_home_role_view",
        ),
    ] {
        let selected = current == role;
        let resp = ui
            .interact(rect, Id::unique(id), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, label));
        if selected {
            let fill = theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.24);
            let border = theme::blend(theme::BORDER_SUBTLE(), theme::ACCENT(), 0.55);
            paint_box(ui.painter(), rect, 7, fill, border);
        } else if resp.hovered() {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(7), theme::alpha(theme::PANEL_BG_ALT(), 160));
        }
        let fg = if selected { theme::FG() } else { theme::FG_SOFT() };
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(12.5),
            fg,
        );
        if resp.clicked() && !selected && !busy {
            actions.switch_role = Some(role);
        }
    }
}

fn render_pairing_code_card(
    ui: &mut Ui,
    ctx: &Context,
    home: &mut HomeUiState,
    now: Instant,
    actions: &mut HomePopoverActions,
) {
    if !home.invitation_ready() {
        home.pairing_qr.clear();
        return;
    }
    home.prune_expired_qr(now);
    let creating = home.is_creating_code();
    let remaining = (!creating)
        .then_some(home.active_code.as_ref())
        .flatten()
        .map_or(Duration::ZERO, |c| c.remaining(now));
    let has_live_code = !creating && home.active_code.is_some() && !remaining.is_zero();
    if has_live_code {
        ctx.request_repaint_after(Duration::from_secs(1));
    } else {
        home.pairing_qr.clear();
    }

    let chars = (!creating)
        .then_some(home.active_code.as_ref())
        .flatten()
        .map_or(['·'; SHORT_PAIRING_CODE_CHARS], ActiveHomeCode::eight_chars);
    let (exp_txt, exp_col, frac) = match (!creating).then_some(home.active_code.as_ref()).flatten() {
        Some(c) if !remaining.is_zero() => {
            let s = remaining.as_secs();
            (
                format!("Single use · expires in {}:{:02}", s / 60, s % 60),
                theme::FG_SOFT(),
                c.fraction_remaining(now),
            )
        }
        Some(_) => ("Single use · code expired".to_owned(), theme::PALETTE_YELLOW(), 0.0),
        None => ("Generating pairing code…".to_owned(), theme::FG_DIM(), 0.0),
    };
    let copied = home.copied_until.is_some_and(|until| until > now);

    elevated_card_frame(Margin::symmetric(12, 10)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 7.0;

        if has_live_code
            && let Some(code) = home.active_code.as_ref()
            && !code.pairing_link.is_empty()
            && let Some(matrix) = code.qr_matrix.as_ref()
        {
            paint_pairing_qr(ui, ctx, &mut home.pairing_qr, code.pairing_link.as_str(), matrix);
        }

        paint_eight_code_cells(ui, &chars, has_live_code);

        ui.vertical_centered(|ui| ui.label(RichText::new(exp_txt).size(12.5).color(exp_col)));

        let (bar_r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 3.5), Sense::hover());
        ui.painter()
            .rect_filled(bar_r, CornerRadius::same(2), theme::PANEL_BG_ALT());
        if frac > 0.0 {
            let fill_r = Rect::from_min_size(bar_r.min, Vec2::new((bar_r.width() * frac).max(3.0), bar_r.height()));
            ui.painter().rect_filled(fill_r, CornerRadius::same(2), theme::ACCENT());
        }

        let btn_w = ((ui.available_width() - 8.0) * 0.5).max(80.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let copy_lbl = if copied { "Copied" } else { "Copy link" };
            if paint_secondary_icon_button(ui, "sync_home_copy_link", btn_w, copy_lbl, true, has_live_code, copied)
                && let Some(c) = (!creating).then_some(home.active_code.as_ref()).flatten()
                && !c.pairing_link.is_empty()
            {
                actions.copy_link = Some(c.pairing_link.as_str().to_owned());
            }
            if paint_secondary_icon_button(ui, "sync_home_new_code", btn_w, "New code", false, !creating, false) {
                actions.new_code = true;
            }
        });

        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new("Type this code on the other device, or send the pairing link.")
                    .size(11.5)
                    .color(theme::FG_DIM()),
            );
        });
    });
}

fn paint_eight_code_cells(ui: &mut Ui, chars: &[char; SHORT_PAIRING_CODE_CHARS], live: bool) {
    let (row_r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 38.0), Sense::hover());
    let (cell_w, gap, dash_slot) = (34.0_f32, 5.0_f32, 18.0_f32);
    let start_x = row_r.center().x - (cell_w * 8.0 + gap * 6.0 + dash_slot) * 0.5;
    let (p, fg) = (ui.painter(), if live { theme::FG() } else { theme::FG_DIM() });

    for (idx, ch) in (0_u8..).zip(chars.iter()) {
        let shift = if idx >= 4 { dash_slot } else { 0.0 };
        let steps = if idx >= 4 { idx - 1 } else { idx };
        let x = start_x + f32::from(idx) * cell_w + f32::from(steps) * gap + shift;
        let cell = Rect::from_min_size(Pos2::new(x, row_r.min.y), Vec2::new(cell_w, 38.0));
        paint_box(p, cell, 8, theme::PANEL_BG(), theme::BORDER_STRONG());
        let mut buf = [0u8; 4];
        p.text(
            cell.center(),
            Align2::CENTER_CENTER,
            ch.encode_utf8(&mut buf),
            FontId::monospace(18.0),
            fg,
        );
    }
    let dash_cx = start_x + cell_w * 4.0 + gap * 3.0 + dash_slot * 0.5;
    p.line_segment(
        [
            Pos2::new(dash_cx - 4.5, row_r.center().y),
            Pos2::new(dash_cx + 4.5, row_r.center().y),
        ],
        Stroke::new(1.5, theme::FG_DIM()),
    );
}
