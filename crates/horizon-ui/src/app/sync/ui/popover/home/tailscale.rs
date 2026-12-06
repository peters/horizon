//! Guided Tailscale status and recovery card for the Home popover when no tailnet listener is reachable.

use egui::{Color32, CornerRadius, CursorIcon, Frame, Label, Margin, RichText, Sense, Stroke, Ui, Vec2};
use horizon_core::sync::{HomeTailscaleStatus, TailscaleRecoveryAction, sanitize_tailscale_auth_url};

use super::HomePopoverActions;
use crate::app::sync::home_ctrl::HomeUiState;
use crate::theme;

const TAILSCALE_DOWNLOAD_URL: &str = "https://tailscale.com/download";

pub(super) fn render_tailscale_guidance_card(ui: &mut Ui, home: &HomeUiState, actions: &mut HomePopoverActions) {
    let status = home.tailscale_status().unwrap_or(&HomeTailscaleStatus::LoopbackOnly);
    let (title, body) = guidance_copy(status);
    let amber = theme::PALETTE_YELLOW();

    Frame::new()
        .fill(theme::alpha(amber, 16))
        .corner_radius(CornerRadius::same(10))
        .stroke(Stroke::new(1.0, theme::alpha(amber, 95)))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 8.0;

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 7.0;
                let (dot_r, _) = ui.allocate_exact_size(Vec2::new(8.0, 14.0), Sense::hover());
                ui.painter().circle_filled(dot_r.center(), 3.5, amber);
                ui.add(Label::new(RichText::new(title).size(13.5).strong().color(theme::FG())).wrap());
            });

            ui.add(Label::new(RichText::new(body).size(12.0).color(theme::FG_SOFT())).wrap());

            render_tailscale_actions(ui, status, home, actions);

            if home.tailscale_probing || home.tailscale_recovering {
                ui.label(RichText::new("Checking Tailscale…").size(11.5).color(theme::FG_DIM()));
            }

            if let Some((command, reason)) = &home.tailscale_manual_hint {
                render_manual_hint(ui, command, reason, actions);
            }

            if home.prev_away_config.is_some() {
                let back_btn = egui::Button::new(
                    RichText::new("Back to previous home")
                        .size(12.0)
                        .color(theme::FG_SOFT()),
                )
                .frame(false);
                if ui.add(back_btn).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    actions.rollback_to_prev_home = true;
                }
            }
        });
}

const fn guidance_copy(status: &HomeTailscaleStatus) -> (&'static str, &'static str) {
    match status {
        HomeTailscaleStatus::Missing => (
            "Install Tailscale to share this home",
            "Install Tailscale on this computer and your phone so they can connect directly. You can also ask an agent in Horizon to install Tailscale for you.",
        ),
        HomeTailscaleStatus::Stopped => (
            "Tailscale is stopped",
            "Start Tailscale on this computer. Horizon checks in the background and shows the pairing code as soon as Tailscale is ready.",
        ),
        HomeTailscaleStatus::SignedOut { .. } => (
            "Sign in to Tailscale",
            "Sign in to Tailscale on this computer. The pairing invitation appears automatically after sign-in, with no Horizon restart.",
        ),
        HomeTailscaleStatus::LoopbackOnly | HomeTailscaleStatus::Ready => (
            "Home is reachable on this computer only",
            "Horizon could not bind a tailnet address yet. Make sure Tailscale is connected on this computer and retry.",
        ),
    }
}

fn render_tailscale_actions(
    ui: &mut Ui,
    status: &HomeTailscaleStatus,
    home: &HomeUiState,
    actions: &mut HomePopoverActions,
) {
    let recovering = home.tailscale_recovering;
    let starting = home.is_starting();

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
        match status {
            HomeTailscaleStatus::Missing => {
                if add_primary_button(ui, "Open tailscale.com/download", true) {
                    actions.open_url = Some(TAILSCALE_DOWNLOAD_URL.to_owned());
                }
                if add_secondary_button(ui, "Check again", !starting) {
                    actions.retry_tailscale = true;
                }
            }
            HomeTailscaleStatus::Stopped => {
                if add_primary_button(ui, "Start Tailscale", !recovering) {
                    actions.recover_tailscale = Some(TailscaleRecoveryAction::Start);
                }
                if add_secondary_button(ui, "Check again", !starting) {
                    actions.retry_tailscale = true;
                }
            }
            HomeTailscaleStatus::SignedOut { auth_url } => {
                let clean_url = auth_url.as_deref().and_then(sanitize_tailscale_auth_url);
                let enabled = clean_url.is_some() || !recovering;
                if add_primary_button(ui, "Sign in to Tailscale", enabled) {
                    if let Some(url) = clean_url {
                        actions.open_url = Some(url);
                        actions.probe_tailscale = true;
                    } else {
                        actions.recover_tailscale = Some(TailscaleRecoveryAction::SignIn);
                    }
                }
                if add_secondary_button(ui, "Check again", !starting) {
                    actions.retry_tailscale = true;
                }
            }
            HomeTailscaleStatus::LoopbackOnly | HomeTailscaleStatus::Ready => {
                if add_primary_button(ui, "Retry tailnet listener", !starting) {
                    actions.retry_tailscale = true;
                }
            }
        }
    });
}

fn render_manual_hint(ui: &mut Ui, command: &str, reason: &str, actions: &mut HomePopoverActions) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 5.0;
        if !reason.trim().is_empty() {
            ui.add(Label::new(RichText::new(reason).size(11.5).color(theme::FG_SOFT())).wrap());
        }
        Frame::new()
            .fill(theme::PANEL_BG())
            .corner_radius(CornerRadius::same(7))
            .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
            .inner_margin(Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.add(Label::new(RichText::new(command).monospace().size(11.5).color(theme::FG())).wrap());
                if add_secondary_button(ui, "Copy command", true) {
                    actions.copy_command = Some(command.to_owned());
                }
            });
    });
}

fn add_primary_button(ui: &mut Ui, label: &str, enabled: bool) -> bool {
    let accent = theme::ACCENT();
    let fill = theme::blend(theme::PANEL_BG_ALT(), accent, 0.24);
    let border = theme::blend(theme::BORDER_STRONG(), accent, 0.60);
    let fg = if enabled { theme::FG() } else { theme::FG_DIM() };
    add_styled_button(ui, label, enabled, fill, border, fg, true)
}

fn add_secondary_button(ui: &mut Ui, label: &str, enabled: bool) -> bool {
    let fg = if enabled { theme::FG_SOFT() } else { theme::FG_DIM() };
    add_styled_button(
        ui,
        label,
        enabled,
        theme::PANEL_BG_ALT(),
        theme::BORDER_SUBTLE(),
        fg,
        false,
    )
}

fn add_styled_button(
    ui: &mut Ui,
    label: &str,
    enabled: bool,
    fill: Color32,
    border: Color32,
    fg: Color32,
    strong: bool,
) -> bool {
    let mut text = RichText::new(label).size(12.0).color(fg);
    if strong {
        text = text.strong();
    }
    let btn = egui::Button::new(text)
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(8))
        .min_size(Vec2::new(0.0, 28.0));
    ui.add_enabled(enabled, btn)
        .on_hover_cursor(CursorIcon::PointingHand)
        .clicked()
}
