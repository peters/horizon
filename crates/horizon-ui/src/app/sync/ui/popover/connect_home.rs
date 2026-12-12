//! Guided screen `A1`: **Connect to a home** (`SYNC-47`, `SYNC-48`).

use egui::{
    Align2, Context, CornerRadius, CursorIcon, FontId, Frame, Id, Key, Label, Margin, Pos2, Rect, RichText, Sense,
    Stroke, StrokeKind, TextEdit, Ui, Vec2,
};
use horizon_core::sync::DiscoveredHome;

use super::{
    DeviceGlyphKind, GUIDED_CONTENT_WIDTH, SyncPopoverView, paint_device_badge, paint_radio_indicator,
    render_guided_header, show_guided_popover_frame,
};
use crate::app::HorizonApp;
use crate::app::sync::ui::SyncVisualState;
use crate::theme;

const PAIR_HINT_TEXT: &str = "The code sets what this device can do. A pairing link fills the code and the home.";

fn input_box_frame(margin_y: i8) -> Frame {
    Frame::new()
        .fill(theme::BG())
        .corner_radius(CornerRadius::same(10))
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
        .inner_margin(Margin::symmetric(12, margin_y))
}

pub(super) fn show_connect_home_popover(app: &mut HorizonApp, ctx: &Context) {
    if let Some(pending) = &app.sync.away.pending_pair {
        show_guided_popover_frame(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Connecting…").strong().size(15.0).color(theme::FG()));
            });
            ui.add(Label::new(RichText::new(&pending.endpoint.resolved_name).color(theme::FG_SOFT())).wrap());
        });
        return;
    }
    if !app.sync.away.draft.reviewing_link
        && let Some(link) = take_pasted_link(ctx)
    {
        app.sync.away.draft.pairing_input = link;
        app.sync.away.on_pairing_input_changed();
        if !app.sync.away.draft.reviewing_link {
            app.sync.away.draft.pairing_input = zeroize::Zeroizing::new(String::new());
        }
    }
    if app.sync.away.draft.reviewing_link {
        show_pairing_confirmation(app, ctx);
        return;
    }
    app.sync.away.poll_discovery(ctx, false);
    if app.sync.away.draft.device_name.trim().is_empty() {
        app.sync.away.draft.device_name = app.template_config.sync.effective_identity().2;
    }

    let is_pairing = app.sync.flags[0];
    let (pill_text, pill_state) = if is_pairing {
        ("Connecting…", SyncVisualState::Connecting)
    } else {
        ("Not connected", SyncVisualState::Offline)
    };
    let (mut go_back, mut do_pair, mut refresh_discovery) = (false, false, false);

    show_guided_popover_frame(ctx, |ui| {
        render_guided_header(app, ui, pill_text, pill_state);
        render_back_subheader(ui, &mut go_back);
        if let Some(err) = app.sync.away.draft.form_error.as_deref() {
            render_form_error(ui, err);
        }
        render_pairing_input_field(app, ui, &mut do_pair, is_pairing);
        render_discovered_homes_section(app, ui, &mut refresh_discovery, &mut do_pair, is_pairing);
        do_pair |= render_device_name_field(app, ui, is_pairing);
        render_pair_button_and_hint(app, ui, &mut do_pair, is_pairing);
    });

    if refresh_discovery {
        app.sync.away.poll_discovery(ctx, true);
    }
    if app.sync.away.draft.reviewing_link {
        ctx.request_repaint();
    } else if go_back {
        app.sync.away.draft.form_error = None;
        let to_connected = app.sync.away.draft.return_view == SyncPopoverView::ConnectedAway
            && !app.template_config.sync.homes.is_empty();
        app.sync.draft.popover_view = if to_connected {
            SyncPopoverView::ConnectedAway
        } else {
            SyncPopoverView::ChooseRole
        };
    } else if do_pair && !is_pairing && app.sync.away.can_submit_pair() {
        app.submit_away_pair(ctx);
    }
}

fn show_pairing_confirmation(app: &mut HorizonApp, ctx: &Context) {
    let (mut cancel, mut confirm) = (false, false);
    show_guided_popover_frame(ctx, |ui| {
        let draft = &app.sync.away.draft;
        let saved = app
            .template_config
            .sync
            .find_home_by_address(&draft.manual_address)
            .is_some();
        let title = if saved {
            "Pair with this home again?"
        } else {
            "Pair with this home?"
        };
        ui.horizontal(|ui| {
            let (badge, _) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::hover());
            paint_device_badge(ui.painter(), badge, true, DeviceGlyphKind::Server);
            ui.label(RichText::new(title).size(16.0).strong().color(theme::FG()));
        });
        input_box_frame(10).show(ui, |ui| {
            ui.set_width(GUIDED_CONTENT_WIDTH - 26.0);
            let name = RichText::new(&draft.manual_address)
                .monospace()
                .size(13.5)
                .color(theme::FG());
            ui.add(Label::new(name).wrap());
        });
        let info = if saved {
            "This sends your pairing code and device name to the home above and replaces your saved access."
        } else {
            "Only continue if you trust this address. The home will receive your pairing code and device name."
        };
        ui.add(Label::new(RichText::new(info).size(12.5).color(theme::FG_SOFT())).wrap());
        if let Some(err) = draft.form_error.as_deref() {
            render_form_error(ui, err);
        }
        let busy = app.sync.flags[0];
        render_device_name_field(app, ui, busy);
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            let height = 38.0;
            let secondary = egui::Button::new(RichText::new("Cancel").size(13.0).color(theme::FG()))
                .fill(theme::PANEL_BG_ALT())
                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
                .corner_radius(9)
                .min_size(Vec2::new(113.0, height));
            cancel = ui.add(secondary).on_hover_cursor(CursorIcon::PointingHand).clicked();
            let primary = egui::Button::new(RichText::new("Pair & Connect").size(13.0).strong().color(theme::BG()))
                .fill(theme::ACCENT())
                .stroke(Stroke::NONE)
                .corner_radius(9)
                .min_size(Vec2::new(ui.available_width(), height));
            confirm = ui
                .add_enabled(
                    !busy && app.sync.away.can_submit_pair() && !app.sync.away.draft.device_name.trim().is_empty(),
                    primary,
                )
                .on_hover_cursor(CursorIcon::PointingHand)
                .clicked();
        });
    });
    if cancel {
        super::close_guided_popover(app);
    } else if confirm {
        app.submit_away_pair(ctx);
    }
}

fn take_pasted_link(ctx: &Context) -> Option<zeroize::Zeroizing<String>> {
    if !ctx.memory(|m| m.has_focus(Id::unique("sync_a1_pairing_input"))) {
        return None;
    }
    // A link replaces the whole field. Keep it out of the editor's undo history.
    ctx.input_mut(|input| {
        let index = input.events.iter().position(|event| {
            matches!(event, egui::Event::Paste(text)
            if text.trim_ascii_start().get(..8).is_some_and(|p| p.eq_ignore_ascii_case("horizon:")))
        })?;
        let egui::Event::Paste(link) = input.events.remove(index) else {
            return None;
        };
        Some(zeroize::Zeroizing::new(link))
    })
}

fn render_back_subheader(ui: &mut Ui, go_back: &mut bool) {
    ui.horizontal(|ui| {
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
        let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Back"));
        let fill = if resp.hovered() || resp.has_focus() {
            theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.16)
        } else {
            theme::PANEL_BG_ALT()
        };
        let p = ui.painter();
        p.rect_filled(rect, CornerRadius::same(8), fill);
        p.rect_stroke(
            rect,
            CornerRadius::same(8),
            Stroke::new(1.0, theme::BORDER_SUBTLE()),
            StrokeKind::Inside,
        );
        let (c, st) = (rect.center(), Stroke::new(1.5, theme::FG_SOFT()));
        p.line_segment([Pos2::new(c.x + 1.8, c.y - 4.2), Pos2::new(c.x - 2.4, c.y)], st);
        p.line_segment([Pos2::new(c.x - 2.4, c.y), Pos2::new(c.x + 1.8, c.y + 4.2)], st);
        if resp.clicked() {
            *go_back = true;
        }
        ui.add_space(4.0);
        ui.label(
            RichText::new("Connect to a home")
                .size(14.0)
                .strong()
                .color(theme::FG()),
        );
    });
}

fn render_form_error(ui: &mut Ui, err: &str) {
    Frame::new()
        .fill(theme::alpha(theme::PALETTE_RED(), 24))
        .corner_radius(CornerRadius::same(8))
        .stroke(Stroke::new(1.0, theme::alpha(theme::PALETTE_RED(), 90)))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(GUIDED_CONTENT_WIDTH - 20.0);
            ui.add(Label::new(RichText::new(err).size(12.0).color(theme::PALETTE_RED())).wrap());
        });
}

fn render_pairing_input_field(app: &mut HorizonApp, ui: &mut Ui, do_pair: &mut bool, is_pairing: bool) {
    ui.label(
        RichText::new("Pairing code or pairing link")
            .size(12.0)
            .color(theme::FG_SOFT()),
    );
    let resp = input_box_frame(10)
        .show(ui, |ui| {
            let hint = RichText::new("K7QF-29MX")
                .font(FontId::monospace(15.0))
                .color(theme::FG_DIM());
            let ed = TextEdit::singleline(&mut *app.sync.away.draft.pairing_input)
                .id(Id::unique("sync_a1_pairing_input"))
                .font(FontId::monospace(15.0))
                .frame(Frame::NONE)
                .hint_text(hint)
                .desired_width(f32::INFINITY);
            ui.add_enabled(!is_pairing, ed)
        })
        .inner;
    if resp.changed() {
        app.sync.away.on_pairing_input_changed();
    }
    if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
        *do_pair = true;
    }
}

fn render_discovered_homes_section(
    app: &mut HorizonApp,
    ui: &mut Ui,
    refresh_discovery: &mut bool,
    do_pair: &mut bool,
    is_pairing: bool,
) {
    ui.label(RichText::new("Home").size(12.0).color(theme::FG_SOFT()));
    let discovered: Vec<DiscoveredHome> = app.sync.away.discovered_homes().to_vec();
    let selected_url = app.sync.away.selected_discovered_home().map(|h| h.ws_url.clone());
    let use_manual = app.sync.away.draft.use_manual_address;

    if discovered.is_empty() && !use_manual {
        Frame::new()
            .fill(theme::PANEL_BG_ALT())
            .corner_radius(CornerRadius::same(10))
            .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
            .inner_margin(Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.set_width(GUIDED_CONTENT_WIDTH - 24.0);
                ui.horizontal(|ui| {
                    let msg = if app.sync.away.is_discovering() {
                        "Scanning Tailscale for homes…"
                    } else {
                        "No homes found on Tailscale yet."
                    };
                    ui.label(RichText::new(msg).size(12.0).color(theme::FG_DIM()));
                    if !app.sync.away.is_discovering() {
                        let btn =
                            egui::Button::new(RichText::new("Refresh").size(11.5).color(theme::ACCENT())).frame(false);
                        if ui.add(btn).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                            *refresh_discovery = true;
                        }
                    }
                });
            });
    } else {
        for home in &discovered {
            let is_selected = !use_manual && selected_url.as_deref() == Some(home.ws_url.as_str());
            if paint_discovered_home_card(ui, home, is_selected) && !is_pairing {
                app.sync.away.draft.use_manual_address = false;
                app.sync.away.draft.selected_discovered_url = Some(home.ws_url.clone());
                app.sync.away.draft.form_error = None;
            }
        }
    }

    let toggle = egui::Button::new(
        RichText::new("Type an address instead")
            .size(12.0)
            .color(theme::ACCENT()),
    )
    .frame(false);
    if ui.add(toggle).on_hover_cursor(CursorIcon::PointingHand).clicked() && !is_pairing {
        app.sync.away.draft.use_manual_address = !app.sync.away.draft.use_manual_address;
    }

    if app.sync.away.draft.use_manual_address {
        let addr_resp = input_box_frame(9)
            .show(ui, |ui| {
                let ed = TextEdit::singleline(&mut app.sync.away.draft.manual_address)
                    .id(Id::unique("sync_a1_manual_addr_input"))
                    .font(FontId::proportional(13.5))
                    .frame(Frame::NONE)
                    .hint_text("cloud-node.ts.net, host:8787, or ws://...")
                    .desired_width(f32::INFINITY);
                ui.add_enabled(!is_pairing, ed)
            })
            .inner;
        if addr_resp.changed() {
            app.sync.away.draft.form_error = None;
        }
        if addr_resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            *do_pair = true;
        }
    }
}

fn paint_discovered_home_card(ui: &mut Ui, home: &DiscoveredHome, selected: bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(GUIDED_CONTENT_WIDTH, 56.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let spoken = format!("Select home {}", home.name);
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
    tp.circle_filled(
        Pos2::new(text_x + 3.5, rect.center().y + 9.0),
        3.0,
        theme::PALETTE_GREEN(),
    );
    tp.text(
        Pos2::new(text_x + 11.0, rect.center().y + 9.0),
        Align2::LEFT_CENTER,
        "Found on Tailscale · home is ready",
        FontId::proportional(11.5),
        theme::FG_SOFT(),
    );
    paint_radio_indicator(p, Pos2::new(rect.max.x - 20.0, rect.center().y), selected);
    resp.clicked()
}

fn render_device_name_field(app: &mut HorizonApp, ui: &mut Ui, is_pairing: bool) -> bool {
    ui.label(RichText::new("Name of this device").size(12.0).color(theme::FG_SOFT()));
    let resp = input_box_frame(9)
        .show(ui, |ui| {
            let ed = TextEdit::singleline(&mut app.sync.away.draft.device_name)
                .id(Id::unique("sync_a1_device_name_input"))
                .font(FontId::proportional(13.5))
                .frame(Frame::NONE)
                .desired_width(f32::INFINITY);
            ui.add_enabled(!is_pairing, ed)
        })
        .inner;
    resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
}

fn render_pair_button_and_hint(app: &HorizonApp, ui: &mut Ui, do_pair: &mut bool, is_pairing: bool) {
    let enabled = !is_pairing && app.sync.away.can_submit_pair();
    let label_text = if is_pairing { "Pairing…" } else { "Pair & Connect" };
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(GUIDED_CONTENT_WIDTH, 40.0), sense);
    if enabled {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label_text));
    let fill = if !enabled {
        theme::PANEL_BG_ALT()
    } else if resp.hovered() {
        theme::blend(theme::ACCENT(), theme::FG(), 0.12)
    } else {
        theme::ACCENT()
    };
    let fg = if enabled { theme::BG() } else { theme::FG_DIM() };
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(10), fill);
    if !enabled {
        p.rect_stroke(
            rect,
            CornerRadius::same(10),
            Stroke::new(1.0, theme::BORDER_SUBTLE()),
            StrokeKind::Inside,
        );
    }
    p.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label_text,
        FontId::proportional(13.5),
        fg,
    );
    if enabled && resp.clicked() {
        *do_pair = true;
    }
    ui.add(Label::new(RichText::new(PAIR_HINT_TEXT).size(11.5).color(theme::FG_DIM())).wrap());
}
