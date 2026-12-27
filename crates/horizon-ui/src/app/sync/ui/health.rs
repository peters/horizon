//! `HOME HEALTH` section card for Device Sync popovers and toolbar hover summaries (`SYNC-209`).

use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Label, Layout, Margin, Painter, Pos2, Rect, RichText, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, Vec2, pos2,
};
use horizon_core::sync::{
    HomeHealth, HomeHealthEvaluation, HomeHealthLevel, HomeResourcePressure, evaluate_home_health, format_bytes_human,
    format_load_avg, format_uptime_short,
};

pub(in crate::app::sync) use super::health_source::{format_byte_pair, toolbar_health_tooltip};
use super::popover::elevated_card_frame;
use crate::theme::{self, ResolvedTheme};

const ROW_HEIGHT: f32 = 24.0;
const BAR_HEIGHT: f32 = 4.0;
const PRIMARY_FONT: f32 = 11.5;
const SECONDARY_FONT: f32 = 11.0;

#[must_use]
fn level_base_color(level: HomeHealthLevel) -> Color32 {
    match level {
        HomeHealthLevel::Healthy => theme::PALETTE_GREEN(),
        HomeHealthLevel::Busy => theme::PALETTE_YELLOW(),
        HomeHealthLevel::Overloaded => theme::PALETTE_RED(),
    }
}

#[must_use]
fn pill_text_color(base: Color32) -> Color32 {
    if matches!(theme::current_theme(), ResolvedTheme::Light) {
        theme::blend(base, theme::FG(), 0.18)
    } else {
        base
    }
}

#[must_use]
fn pressure_style(pressure: HomeResourcePressure) -> (Color32, &'static str) {
    match pressure {
        HomeResourcePressure::Normal => (theme::ACCENT(), "normal"),
        HomeResourcePressure::Elevated => (theme::PALETTE_YELLOW(), "elevated"),
        HomeResourcePressure::Critical => (theme::PALETTE_RED(), "critical"),
    }
}

/// Render the `HOME HEALTH` section header and elevated 3-row resource card.
pub(in crate::app::sync) fn show_section(ui: &mut Ui, health: &HomeHealth) {
    show_named_section(ui, "HOME HEALTH", health);
}

/// Render a named `HOME HEALTH` section header and elevated 3-row resource card.
pub(in crate::app::sync) fn show_named_section(ui: &mut Ui, heading: &str, health: &HomeHealth) {
    let eval = evaluate_home_health(health);
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        render_section_header(ui, heading, health, &eval);
        elevated_card_frame(Margin::symmetric(12, 10)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 7.0;
            render_cpu_row(ui, health, &eval);
            render_memory_row(ui, health, &eval);
            render_disk_row(ui, health, &eval);
        });
    });
}

fn render_section_header(ui: &mut Ui, heading: &str, health: &HomeHealth, eval: &HomeHealthEvaluation) {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 20.0), Sense::hover());
    let p = ui.painter();
    let mut right_x = rect.right() - paint_health_pill(p, pos2(rect.right(), rect.center().y), eval.badge, eval.level);
    if health.uptime_secs != 0 {
        let up = format!("Up {}", format_uptime_short(health.uptime_secs));
        let galley = p.layout_no_wrap(up, FontId::proportional(SECONDARY_FONT), theme::FG_SOFT());
        right_x -= 8.0 + galley.size().x;
        p.galley(
            pos2(right_x, rect.center().y - galley.size().y * 0.5),
            galley,
            theme::FG_SOFT(),
        );
    }
    let label_rect = Rect::from_min_max(rect.min, pos2((right_x - 8.0).max(rect.min.x), rect.max.y));
    let layout = Layout::left_to_right(Align::Center);
    ui.scope_builder(UiBuilder::new().max_rect(label_rect).layout(layout), |ui| {
        ui.add(Label::new(RichText::new(heading).size(10.5).strong().color(theme::FG_DIM())).truncate());
    });
    response.widget_info(|| {
        let up_note = if health.uptime_secs != 0 {
            format!(", up {}", format_uptime_short(health.uptime_secs))
        } else {
            String::new()
        };
        egui::WidgetInfo::labeled(
            egui::Role::Label,
            true,
            format!("{heading}: {}{up_note}", eval.headline),
        )
    });
    if response.hovered() {
        response.on_hover_text(eval.headline);
    }
}

fn paint_health_pill(p: &Painter, right_center: Pos2, badge: &str, level: HomeHealthLevel) -> f32 {
    let (base, text_col) = (level_base_color(level), pill_text_color(level_base_color(level)));
    let galley = p.layout_no_wrap(badge.to_owned(), FontId::proportional(SECONDARY_FONT), text_col);
    let width = galley.size().x + 24.0;
    let rect = Rect::from_min_size(
        pos2(right_center.x - width, right_center.y - 10.0),
        Vec2::new(width, 20.0),
    );
    p.rect_filled(rect, CornerRadius::same(10), theme::alpha(base, 32));
    let stroke = Stroke::new(1.0, theme::alpha(base, 92));
    p.rect_stroke(rect, CornerRadius::same(10), stroke, StrokeKind::Inside);
    p.circle_filled(pos2(rect.min.x + 9.0, rect.center().y), 3.0, text_col);
    let text_pos = pos2(rect.min.x + 15.5, rect.center().y - galley.size().y * 0.5);
    p.galley(text_pos, galley, text_col);
    width
}

#[allow(clippy::cast_precision_loss)]
const fn pct_fraction(pct: u32) -> f32 {
    (pct as f32 / 100.0).clamp(0.0, 1.0)
}

fn render_cpu_row(ui: &mut Ui, health: &HomeHealth, eval: &HomeHealthEvaluation) {
    let (primary, load) = (
        format!("{}%", eval.cpu_percent),
        format_load_avg(health.load_avg_1m_x100),
    );
    let secondary = match health.cpu_cores {
        0 => format!(" · Load {load}"),
        1 => format!(" · Load {load} · 1 core"),
        cores => format!(" · Load {load} · {cores} cores"),
    };
    let resp = paint_resource_row(
        ui,
        "CPU",
        &primary,
        &secondary,
        pct_fraction(eval.cpu_percent),
        eval.cpu,
    );
    if resp.hovered() {
        let cores = match health.cpu_cores {
            0 => String::new(),
            1 => String::from(" across 1 logical core"),
            c => format!(" across {c} logical cores"),
        };
        let word = pressure_style(eval.cpu).1;
        resp.on_hover_text(format!("CPU: {primary} · 1-minute load {load}{cores} ({word})"));
    }
}

fn render_memory_row(ui: &mut Ui, health: &HomeHealth, eval: &HomeHealthEvaluation) {
    let used = health.memory_used_bytes.min(health.memory_total_bytes);
    let (primary, secondary, frac) = match eval.memory_percent {
        Some(pct) => (
            format_byte_pair(used, health.memory_total_bytes),
            format!(" · {pct}%"),
            pct_fraction(pct),
        ),
        None => (String::from("—"), String::new(), 0.0),
    };
    let resp = paint_resource_row(ui, "Memory", &primary, &secondary, frac, eval.memory);
    if resp.hovered() && health.memory_total_bytes != 0 {
        let avail = format_bytes_human(health.memory_total_bytes.saturating_sub(used));
        let (u_str, t_str) = (format_bytes_human(used), format_bytes_human(health.memory_total_bytes));
        let (pct, word) = (eval.memory_percent.unwrap_or(0), pressure_style(eval.memory).1);
        resp.on_hover_text(format!(
            "Memory: {u_str} used of {t_str} ({pct}%, {avail} available, {word})"
        ));
    }
}

fn render_disk_row(ui: &mut Ui, health: &HomeHealth, eval: &HomeHealthEvaluation) {
    let avail = health.disk_avail_bytes.min(health.disk_total_bytes);
    let (primary, secondary, frac) = match eval.disk_used_percent {
        Some(pct) => (
            format!("{} free", format_bytes_human(avail)),
            format!(" · {pct}% of {}", format_bytes_human(health.disk_total_bytes)),
            pct_fraction(pct),
        ),
        None => (String::from("—"), String::new(), 0.0),
    };
    let resp = paint_resource_row(ui, "Disk", &primary, &secondary, frac, eval.disk);
    if resp.hovered() && health.disk_total_bytes != 0 {
        let (a_str, t_str) = (format_bytes_human(avail), format_bytes_human(health.disk_total_bytes));
        let (pct, word) = (eval.disk_used_percent.unwrap_or(0), pressure_style(eval.disk).1);
        resp.on_hover_text(format!(
            "Disk space on home: {a_str} free of {t_str} ({pct}% used, {word})"
        ));
    }
}

fn paint_resource_row(
    ui: &mut Ui,
    label: &str,
    primary: &str,
    secondary: &str,
    fraction: f32,
    pressure: HomeResourcePressure,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_HEIGHT), Sense::hover());
    let (p, text_y) = (ui.painter_at(rect), rect.min.y + 7.5);
    let (p_font, s_font) = (FontId::proportional(PRIMARY_FONT), FontId::proportional(SECONDARY_FONT));
    let label_r = p.text(
        pos2(rect.left(), text_y),
        Align2::LEFT_CENTER,
        label,
        p_font,
        theme::FG_SOFT(),
    );
    let clip = Rect::from_min_max(
        pos2((label_r.right() + 8.0).min(rect.right()), rect.min.y),
        pos2(rect.right(), rect.max.y - 6.0),
    );
    let rp = ui.painter_at(clip);
    let right_x = if secondary.is_empty() {
        rect.right()
    } else {
        rp.text(
            pos2(rect.right(), text_y),
            Align2::RIGHT_CENTER,
            secondary,
            s_font,
            theme::FG_SOFT(),
        )
        .left()
    };
    rp.text(
        pos2(right_x, text_y),
        Align2::RIGHT_CENTER,
        primary,
        FontId::monospace(PRIMARY_FONT),
        theme::FG(),
    );
    let track = Rect::from_min_max(pos2(rect.left(), rect.max.y - BAR_HEIGHT), rect.max);
    p.rect_filled(
        track,
        CornerRadius::same(2),
        theme::blend(theme::PANEL_BG_ALT(), theme::BORDER_SUBTLE(), 0.45),
    );
    let clamped = fraction.clamp(0.0, 1.0);
    if clamped > 0.0 && track.width() > 0.0 {
        let fill_w = (track.width() * clamped).clamp(4.0_f32.min(track.width()), track.width());
        p.rect_filled(
            Rect::from_min_size(track.min, Vec2::new(fill_w, BAR_HEIGHT)),
            CornerRadius::same(2),
            pressure_style(pressure).0,
        );
    }
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, format!("{label}: {primary}{secondary}")));
    response
}

#[cfg(test)]
mod tests {
    use egui::Shape;
    use horizon_core::sync::GIB_BYTES;

    use super::super::popover::GUIDED_CONTENT_WIDTH;
    use super::*;
    use crate::app::test_support::raw_input;
    use crate::test_egui::{DiscardTextures, with_theme};

    fn sample_health() -> HomeHealth {
        HomeHealth {
            cpu_percent: 24,
            cpu_cores: 16,
            load_avg_1m_x100: 185,
            memory_used_bytes: 18 * GIB_BYTES + 410 * 1_024 * 1_024,
            memory_total_bytes: 64 * GIB_BYTES,
            disk_avail_bytes: 721 * GIB_BYTES,
            disk_total_bytes: 3 * 1_024 * GIB_BYTES,
            uptime_secs: 14 * 86_400 + 6 * 3_600,
            sampled_at_ms: 1_700_000_000_000,
        }
    }

    fn visit_shape(shape: &Shape, f: &mut impl FnMut(&Shape)) {
        f(shape);
        if let Shape::Vec(children) = shape {
            for child in children {
                visit_shape(child, f);
            }
        }
    }

    #[test]
    fn byte_pair_and_toolbar_tooltip_format_cleanly() {
        assert_eq!(format_byte_pair(18 * GIB_BYTES, 64 * GIB_BYTES), "18 / 64 GiB");
        assert_eq!(
            format_byte_pair(512 * 1_024 * 1_024, 64 * GIB_BYTES),
            "512 MiB / 64 GiB"
        );

        let tip = toolbar_health_tooltip(&sample_health());
        assert_eq!(
            tip,
            "Home health: Healthy · CPU 24% · Memory 18.4 / 64 GiB · Disk 721 GiB free"
        );
    }

    #[test]
    fn home_health_card_renders_all_rows_without_clipping_in_dark_and_light_themes() {
        let mut overloaded = sample_health();
        overloaded.cpu_percent = 97;
        overloaded.cpu_cores = 0;

        for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
            let _theme = with_theme(resolved);
            // Verify pill text meets >= 4.5:1 WCAG AA contrast on tinted pill fill over PANEL_BG.
            for level in [
                HomeHealthLevel::Healthy,
                HomeHealthLevel::Busy,
                HomeHealthLevel::Overloaded,
            ] {
                let base = level_base_color(level);
                let fg = pill_text_color(base);
                let bg = theme::composite_over(theme::PANEL_BG(), theme::alpha(base, 32));
                let ratio = theme::contrast_ratio(fg, bg);
                assert!(
                    ratio >= 4.5,
                    "pill contrast {ratio:.2} < 4.5 for {level:?} in {resolved:?}"
                );
            }

            for (health, expected_badge, expect_cores) in
                [(sample_health(), "Healthy", true), (overloaded, "Overloaded", false)]
            {
                let ctx = egui::Context::default();
                let mut card_rect = Rect::NOTHING;
                let out = ctx
                    .run_ui(raw_input([500.0, 400.0], None), |ui| {
                        egui::CentralPanel::default().show(ui, |ui| {
                            card_rect = ui
                                .scope(|ui| {
                                    ui.set_width(GUIDED_CONTENT_WIDTH);
                                    show_section(ui, &health);
                                })
                                .response
                                .rect;
                        });
                    })
                    .discard_textures();

                assert!(
                    (card_rect.width() - GUIDED_CONTENT_WIDTH).abs() <= 1.0,
                    "card width {} exceeded GUIDED_CONTENT_WIDTH",
                    card_rect.width()
                );

                let mut texts = Vec::new();
                for clipped in &out.shapes {
                    visit_shape(&clipped.shape, &mut |s| {
                        if let Shape::Text(t) = s {
                            assert!(
                                t.pos.x + t.galley.size().x <= card_rect.right() + 1.5,
                                "text {:?} overflowed card right {} at {}",
                                t.galley.text(),
                                card_rect.right(),
                                t.pos.x + t.galley.size().x
                            );
                            texts.push(t.galley.text().to_owned());
                        }
                    });
                }
                for expected in [
                    "HOME HEALTH",
                    expected_badge,
                    "Up 14d 6h",
                    "CPU",
                    "Memory",
                    "18.4 / 64 GiB",
                    " · 29%",
                    "Disk",
                    "721 GiB free",
                    " · 77% of 3 TiB",
                ] {
                    assert!(texts.iter().any(|t| t == expected), "missing {expected:?} in {texts:?}");
                }
                let has_cores = texts.iter().any(|t| t.contains("cores"));
                assert_eq!(has_cores, expect_cores, "texts={texts:?}");
            }
        }
    }
}
