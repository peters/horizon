//! Screen `H1` — First-run Device Sync role chooser (`Use this computer as a home` vs `Connect to a home`).

use egui::{
    Align, Align2, Context, CornerRadius, CursorIcon, FontId, Id, Label, Layout, Pos2, Rect, RichText, Sense, Stroke,
    StrokeKind, Ui, Vec2,
};

use super::SyncPopoverView;
use super::widgets::{
    GUIDED_INNER_WIDTH, GuidedPillTone, paint_chevron_right, paint_dashed_line, paint_desktop_icon, paint_home_icon,
    paint_laptop_icon, paint_link_icon, paint_shield_icon, render_guided_header, render_status_banner,
    show_guided_popover_frame,
};
use crate::app::HorizonApp;
use crate::theme;

const HERO_HEIGHT: f32 = 108.0;
const ROLE_CARD_HEIGHT: f32 = 64.0;
const H1_INTRO: &str = "One computer is the home. It runs your terminals and agents. Your other devices show its board and send their actions to it.";

#[derive(Clone, Copy)]
enum RoleCardIcon {
    Home,
    Link,
}

pub(super) fn show_choose_role_popover(app: &mut HorizonApp, ctx: &Context) {
    let active_err = app.sync.active_error();
    let (pill_text, pill_tone) = if active_err.is_some() {
        ("Error", GuidedPillTone::Danger)
    } else {
        ("Not set up", GuidedPillTone::Neutral)
    };
    let (mut close_popover, mut choose_home, mut choose_away, mut open_advanced) = (false, false, false, false);

    show_guided_popover_frame(ctx, "sync_popover_choose_role", |ui| {
        close_popover = render_guided_header(ui, pill_text, pill_tone);
        if let Some(err) = active_err.as_deref() {
            render_status_banner(ui, theme::PALETTE_RED(), "Device Sync error", err);
        }
        render_hero_illustration(ui);
        ui.add(Label::new(RichText::new(H1_INTRO).size(12.5).color(theme::FG_SOFT())).wrap());
        ui.spacing_mut().item_spacing.y = 8.0;
        choose_home = render_role_choice_card(
            ui,
            "sync_choose_home_card",
            RoleCardIcon::Home,
            "Use this computer as a home",
            "Access your local workspaces from your phone or another computer.",
        );
        choose_away = render_role_choice_card(
            ui,
            "sync_choose_away_card",
            RoleCardIcon::Link,
            "Connect to a home",
            "Show the board of a home that you have.",
        );
        ui.add_space(2.0);
        render_choose_role_footer(ui, &mut open_advanced);
    });

    if close_popover {
        super::close_guided_popover(app);
    } else if choose_home {
        app.open_or_start_local_home(ctx);
    } else if choose_away {
        app.open_connect_home_view(SyncPopoverView::ChooseRole);
    } else if open_advanced {
        app.sync.draft.popover_view = SyncPopoverView::Advanced;
    }
}

fn render_hero_illustration(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(GUIDED_INNER_WIDTH, HERO_HEIGHT), Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, CornerRadius::same(12), theme::BG_ELEVATED());

    let band = Rect::from_min_max(Pos2::new(rect.min.x, rect.max.y - 34.0), rect.max);
    p.rect_filled(
        band,
        CornerRadius::same(12),
        theme::alpha(theme::CANVAS_SKY_HORIZON(), 140),
    );
    let horizon_y = rect.max.y - 20.0;
    let h_line = [
        Pos2::new(rect.min.x + 14.0, horizon_y),
        Pos2::new(rect.max.x - 14.0, horizon_y),
    ];
    p.line_segment(h_line, Stroke::new(1.0, theme::CANVAS_HORIZON_LINE()));
    p.rect_stroke(
        rect,
        CornerRadius::same(12),
        Stroke::new(1.0, theme::BORDER_SUBTLE()),
        StrokeKind::Inside,
    );

    let (cx, cy) = (rect.center().x, rect.min.y + 42.0);
    let (left_c, home_c, right_c) = (Pos2::new(cx - 104.0, cy), Pos2::new(cx, cy), Pos2::new(cx + 104.0, cy));
    let dash_st = Stroke::new(1.2, theme::BORDER_STRONG());
    paint_dashed_line(
        &p,
        Pos2::new(left_c.x + 24.0, cy),
        Pos2::new(home_c.x - 28.0, cy),
        dash_st,
    );
    paint_dashed_line(
        &p,
        Pos2::new(home_c.x + 28.0, cy),
        Pos2::new(right_c.x - 24.0, cy),
        dash_st,
    );

    for (pos, is_laptop, caption) in [(left_c, true, "Laptop"), (right_c, false, "Desktop")] {
        let box_r = Rect::from_center_size(pos, Vec2::splat(36.0));
        p.rect_filled(box_r, CornerRadius::same(9), theme::PANEL_BG_ALT());
        p.rect_stroke(
            box_r,
            CornerRadius::same(9),
            Stroke::new(1.0, theme::BORDER_STRONG()),
            StrokeKind::Inside,
        );
        if is_laptop {
            paint_laptop_icon(&p, pos, 1.0, theme::FG_SOFT());
        } else {
            paint_desktop_icon(&p, pos, 1.0, theme::FG_SOFT());
        }
        let lbl_pos = Pos2::new(pos.x, box_r.max.y + 13.0);
        p.text(
            lbl_pos,
            Align2::CENTER_CENTER,
            caption,
            FontId::proportional(11.0),
            theme::FG_SOFT(),
        );
    }

    p.rect_filled(
        Rect::from_center_size(home_c, Vec2::splat(50.0)),
        CornerRadius::same(14),
        theme::alpha(theme::ACCENT(), 26),
    );
    let home_r = Rect::from_center_size(home_c, Vec2::splat(42.0));
    p.rect_filled(
        home_r,
        CornerRadius::same(11),
        theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.30),
    );
    p.rect_stroke(
        home_r,
        CornerRadius::same(11),
        Stroke::new(1.5, theme::ACCENT()),
        StrokeKind::Inside,
    );
    paint_home_icon(&p, home_c, 1.05, theme::FG());
    p.text(
        Pos2::new(home_c.x, home_r.max.y + 11.0),
        Align2::CENTER_CENTER,
        "Home",
        FontId::proportional(11.5),
        theme::FG(),
    );
}

fn render_role_choice_card(
    ui: &mut Ui,
    id_salt: &'static str,
    icon: RoleCardIcon,
    title: &'static str,
    subtitle: &'static str,
) -> bool {
    let text_width = (GUIDED_INNER_WIDTH - 60.0 - 28.0).max(1.0);
    let title_galley = ui
        .painter()
        .layout(title.to_owned(), FontId::proportional(13.5), theme::FG(), text_width);
    let subtitle_galley = ui.painter().layout(
        subtitle.to_owned(),
        FontId::proportional(12.0),
        theme::FG_SOFT(),
        text_width,
    );
    let text_gap = 3.0;
    let title_h = title_galley.size().y;
    let text_block_h = title_h + text_gap + subtitle_galley.size().y;
    let card_height = (text_block_h + 24.0).max(ROLE_CARD_HEIGHT);

    let (_, rect) = ui.allocate_space(Vec2::new(GUIDED_INNER_WIDTH, card_height));
    let resp = ui
        .interact(rect, Id::unique(id_salt), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title));

    let fill = if resp.is_pointer_button_down_on() {
        theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.20)
    } else if resp.hovered() {
        theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.12)
    } else {
        theme::PANEL_BG_ALT()
    };
    let stroke = if resp.has_focus() {
        Stroke::new(2.0, theme::FG())
    } else if resp.hovered() {
        Stroke::new(1.0, theme::FG_DIM())
    } else {
        Stroke::new(1.0, theme::BORDER_SUBTLE())
    };
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(10), fill);
    p.rect_stroke(rect, CornerRadius::same(10), stroke, StrokeKind::Inside);

    let badge = Rect::from_center_size(Pos2::new(rect.min.x + 30.0, rect.center().y), Vec2::splat(36.0));
    p.rect_filled(
        badge,
        CornerRadius::same(9),
        theme::blend(theme::PANEL_BG(), theme::ACCENT(), 0.18),
    );
    p.rect_stroke(
        badge,
        CornerRadius::same(9),
        Stroke::new(1.0, theme::alpha(theme::ACCENT(), 80)),
        StrokeKind::Inside,
    );
    match icon {
        RoleCardIcon::Home => paint_home_icon(p, badge.center(), 0.95, theme::ACCENT()),
        RoleCardIcon::Link => paint_link_icon(p, badge.center(), theme::ACCENT()),
    }

    let text_x = badge.max.x + 12.0;
    let text_top = rect.center().y - text_block_h * 0.5;
    p.galley(Pos2::new(text_x, text_top), title_galley, theme::FG());
    p.galley(
        Pos2::new(text_x, text_top + title_h + text_gap),
        subtitle_galley,
        theme::FG_SOFT(),
    );
    let chev_col = if resp.hovered() { theme::FG() } else { theme::FG_DIM() };
    paint_chevron_right(p, Pos2::new(rect.max.x - 16.0, rect.center().y), chev_col);
    resp.clicked()
}

fn render_choose_role_footer(ui: &mut Ui, open_advanced: &mut bool) {
    ui.horizontal(|ui| {
        let (shield_r, _) = ui.allocate_exact_size(Vec2::new(14.0, 16.0), Sense::hover());
        paint_shield_icon(ui.painter(), shield_r.center(), theme::FG_DIM());
        ui.label(
            RichText::new("Nothing connects until you choose.")
                .size(11.5)
                .color(theme::FG_DIM()),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let font = FontId::proportional(11.5);
            let galley = ui
                .painter()
                .layout_no_wrap("Advanced setup".to_owned(), font.clone(), theme::FG_SOFT());
            let (btn_r, resp) = ui.allocate_exact_size(galley.size() + Vec2::new(6.0, 4.0), Sense::click());
            let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Advanced setup"));
            let col = if resp.hovered() {
                theme::ACCENT()
            } else {
                theme::FG_SOFT()
            };
            ui.painter()
                .text(btn_r.center(), Align2::CENTER_CENTER, "Advanced setup", font, col);
            *open_advanced = resp.clicked();
        });
    });
}
