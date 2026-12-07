//! Hub heartbeat history on the away device.

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Label, Layout, Painter, Pos2, Rect, RichText, Sense,
    Shape, Stroke, StrokeKind, Ui, UiBuilder, Vec2, pos2,
};
use horizon_core::sync::{
    HUB_LATENCY_WINDOW, HubLatencyEvent, HubLatencyHistory, InputLatencySnapshot, LatencyPercentiles,
};

use crate::theme;

pub(super) fn latency_label(event: Option<HubLatencyEvent>, waiting: &str) -> (String, Color32) {
    match event {
        Some(HubLatencyEvent::Reply(rtt)) => (format_rtt(rtt), theme::FG()),
        Some(HubLatencyEvent::Missed) => ("No reply".into(), theme::PALETTE_YELLOW()),
        Some(HubLatencyEvent::Disconnected) => ("Offline".into(), theme::PALETTE_RED()),
        _ => (waiting.into(), theme::FG_SOFT()),
    }
}

fn format_rtt(rtt: Duration) -> String {
    if rtt.as_millis() == 0 {
        "<1 ms".into()
    } else {
        format!("{:.0} ms", rtt.as_secs_f32() * 1_000.0)
    }
}

pub(super) fn paint_reading(p: &Painter, right: Pos2, label: &str, color: Color32, size: f32) {
    if let Some(number) = label.strip_suffix(" ms") {
        let unit = p.text(
            right,
            Align2::RIGHT_CENTER,
            "ms",
            FontId::proportional(size - 1.0),
            theme::FG_SOFT(),
        );
        p.text(
            pos2(unit.left() - 3.0, right.y),
            Align2::RIGHT_CENTER,
            number,
            FontId::monospace(size),
            color,
        );
    } else {
        p.text(right, Align2::RIGHT_CENTER, label, FontId::monospace(size), color);
    }
}

fn history_window(ui: &mut Ui, origin: Pos2) -> Duration {
    let id = ui.make_persistent_id("hub_latency_window");
    let mut extended = ui.data(|data| data.get_temp::<bool>(id).unwrap_or_default());
    let bounds = Rect::from_min_size(origin, Vec2::new(72.0, 20.0));
    let p = ui.painter_at(bounds);
    p.rect_filled(bounds, 5.0, theme::PANEL_BG());
    for (long, label, offset) in [(false, "2m", 0.0), (true, "15m", 36.0)] {
        let rect = Rect::from_min_size(origin + Vec2::new(offset, 0.0), Vec2::new(36.0, 20.0)).shrink(1.0);
        let resp = ui.interact(rect, id.with(long), Sense::click());
        if resp.clicked() {
            extended = long;
            ui.data_mut(|data| data.insert_temp(id, long));
        }
        let selected = long == extended;
        let minutes = if long { 15 } else { 2 };
        resp.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, true, selected, format!("Last {minutes} minutes"))
        });
        if selected || resp.hovered() {
            p.rect_filled(
                rect,
                4.0,
                theme::blend(theme::PANEL_BG(), theme::FG(), if selected { 0.12 } else { 0.06 }),
            );
        }
        if resp.has_focus() {
            p.rect_stroke(rect, 4.0, Stroke::new(1.0, theme::ACCENT()), StrokeKind::Inside);
        }
        p.text(
            rect.center(),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(11.0),
            if selected { theme::FG() } else { theme::FG_SOFT() },
        );
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(format!("Show the last {minutes} minutes"));
    }
    if extended {
        HUB_LATENCY_WINDOW
    } else {
        Duration::from_mins(2)
    }
}

fn missed_mark(p: &Painter, center: Pos2, color: Color32) {
    let stroke = Stroke::new(1.6, color);
    for dy in [-2.7, 2.7] {
        p.line_segment([center + Vec2::new(-2.7, -dy), center + Vec2::new(2.7, dy)], stroke);
    }
}

fn offline_band(p: &Painter, rect: Rect) {
    let p = p.with_clip_rect(rect);
    let color = theme::PALETTE_RED();
    p.rect_filled(rect, 0.0, theme::alpha(color, 25));
    let mut x = rect.left() - rect.height();
    while x < rect.right() {
        p.line_segment(
            [pos2(x, rect.bottom()), pos2(x + rect.height(), rect.top())],
            Stroke::new(1.0, theme::alpha(color, 95)),
        );
        x += 6.0;
    }
}

struct Plot {
    rect: Rect,
    now: Instant,
    span: Duration,
    ceiling_ms: f32,
}

impl Plot {
    fn new(rect: Rect, now: Instant, history: &HubLatencyHistory, span: Duration) -> Self {
        let peak = history
            .samples()
            .iter()
            .filter_map(|s| match s.event {
                HubLatencyEvent::Reply(rtt) if now.saturating_duration_since(s.at) <= span => {
                    Some(rtt.as_secs_f32() * 1_000.0)
                }
                _ => None,
            })
            .fold(10.0, f32::max);
        let unit = 10.0_f32.powf(peak.log10().floor());
        let ceiling_ms = [1.0, 2.0, 5.0, 10.0]
            .into_iter()
            .map(|n| n * unit)
            .find(|n| *n >= peak)
            .unwrap_or(peak);
        Self {
            rect,
            now,
            span,
            ceiling_ms,
        }
    }

    fn x(&self, at: Instant) -> f32 {
        let age = self.now.saturating_duration_since(at).as_secs_f32();
        self.rect.right() - self.rect.width() * (age / self.span.as_secs_f32()).clamp(0.0, 1.0)
    }

    fn reply_position(&self, at: Instant, rtt: Duration) -> Pos2 {
        let fraction = (rtt.as_secs_f32() * 1_000.0 / self.ceiling_ms).clamp(0.0, 1.0);
        pos2(self.x(at), self.rect.bottom() - self.rect.height() * fraction)
    }

    fn grid(&self, painter: &Painter) {
        let stroke = Stroke::new(0.75, theme::BORDER_SUBTLE());
        let font = FontId::monospace(9.5);
        for (y, label) in [
            (self.rect.top(), format!("{:.0} ms", self.ceiling_ms)),
            (self.rect.center().y, format!("{:.0}", self.ceiling_ms / 2.0)),
            (self.rect.bottom(), "0".into()),
        ] {
            painter.hline(self.rect.x_range(), y, stroke);
            painter.text(
                pos2(self.rect.left() - 6.0, y),
                Align2::RIGHT_CENTER,
                label,
                font.clone(),
                theme::FG_DIM(),
            );
        }
        let axis_y = self.rect.bottom() + 6.0;
        painter.text(
            pos2(self.rect.left(), axis_y),
            Align2::LEFT_TOP,
            format!("{} min ago", self.span.as_secs() / 60),
            font.clone(),
            theme::FG_DIM(),
        );
        painter.text(
            pos2(self.rect.right(), axis_y),
            Align2::RIGHT_TOP,
            "Now",
            font,
            theme::FG_DIM(),
        );
    }

    fn outage(&self, p: &Painter, from: Instant, until: Instant) {
        let left = self.x(from).min(self.rect.right() - 4.0);
        let right = self.x(until).max(left + 4.0).min(self.rect.right());
        offline_band(
            p,
            Rect::from_min_max(pos2(left, self.rect.top()), pos2(right, self.rect.bottom())),
        );
    }

    fn series(&self, p: &Painter, history: &HubLatencyHistory, compact: bool) -> (u32, u32, u32) {
        let (mut replies, mut missed, mut outages) = (0, 0, 0);
        let mut previous: Option<(Instant, Pos2)> = None;
        let fill_alpha = if compact { 36 } else { 24 };
        let line_width = if compact { 1.5 } else { 1.75 };
        let dot_radius = if compact { 2.0 } else { 2.25 };
        let floor = if compact {
            self.rect.bottom() + 2.0
        } else {
            self.rect.bottom()
        };
        let missed_y = if compact {
            self.rect.top() - 1.0
        } else {
            self.rect.top() - 7.0
        };
        for (index, sample) in history.samples().iter().enumerate() {
            if sample.event == HubLatencyEvent::Disconnected {
                let until = history.samples().get(index + 1).map_or(self.now, |next| next.at);
                if self.now.saturating_duration_since(until) <= self.span {
                    self.outage(p, sample.at, until);
                    outages += 1;
                }
            }
            if self.now.saturating_duration_since(sample.at) > self.span {
                continue;
            }
            match sample.event {
                HubLatencyEvent::Reply(rtt) => {
                    replies += 1;
                    let point = self.reply_position(sample.at, rtt);
                    if let Some((at, prev)) = previous
                        && sample.at.saturating_duration_since(at) <= history.ping_interval().saturating_mul(2)
                    {
                        p.add(Shape::convex_polygon(
                            vec![prev, point, pos2(point.x, floor), pos2(prev.x, floor)],
                            theme::alpha(theme::ACCENT(), fill_alpha),
                            Stroke::NONE,
                        ));
                        p.line_segment([prev, point], Stroke::new(line_width, theme::ACCENT()));
                    }
                    p.circle_filled(point, dot_radius, theme::ACCENT());
                    previous = Some((sample.at, point));
                }
                HubLatencyEvent::Missed => {
                    missed += 1;
                    previous = None;
                    missed_mark(p, pos2(self.x(sample.at), missed_y), theme::PALETTE_YELLOW());
                }
                HubLatencyEvent::Connected | HubLatencyEvent::Disconnected => previous = None,
            }
        }
        (replies, missed, outages)
    }
}

fn history_window_compact(ui: &mut Ui, origin: Pos2) -> Duration {
    let id = ui.make_persistent_id("hub_latency_window");
    let mut extended = ui.data(|data| data.get_temp::<bool>(id).unwrap_or_default());
    let bounds = Rect::from_min_size(origin, Vec2::new(64.0, 20.0));
    let p = ui.painter_at(bounds);
    p.rect_stroke(
        bounds,
        CornerRadius::same(7),
        Stroke::new(1.0, theme::BORDER_SUBTLE()),
        StrokeKind::Inside,
    );
    for (long, label, offset, seg_w) in [(false, "2m", 0.0, 30.0), (true, "15m", 30.0, 34.0)] {
        let rect = Rect::from_min_size(origin + Vec2::new(offset, 0.0), Vec2::new(seg_w, 20.0)).shrink(1.0);
        let resp = ui.interact(rect, id.with(long), Sense::click());
        if resp.clicked() {
            extended = long;
            ui.data_mut(|data| data.insert_temp(id, long));
        }
        let selected = long == extended;
        let minutes = if long { 15 } else { 2 };
        resp.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, true, selected, format!("Last {minutes} minutes"))
        });
        if selected {
            p.rect_filled(rect, CornerRadius::same(6), theme::BORDER_SUBTLE());
        } else if resp.hovered() {
            p.rect_filled(
                rect,
                CornerRadius::same(6),
                theme::blend(theme::PANEL_BG(), theme::FG(), 0.06),
            );
        }
        if resp.has_focus() {
            p.rect_stroke(
                rect,
                CornerRadius::same(6),
                Stroke::new(1.0, theme::ACCENT()),
                StrokeKind::Inside,
            );
        }
        p.text(
            rect.center(),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(10.5),
            if selected { theme::FG() } else { theme::FG_DIM() },
        );
        resp.on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(format!("Show the last {minutes} minutes"));
    }
    if extended {
        HUB_LATENCY_WINDOW
    } else {
        Duration::from_mins(2)
    }
}

fn attach_hover_tooltip(response: egui::Response, chart: Rect, now: Instant, plot: &Plot, history: &HubLatencyHistory) {
    if let Some(pointer) = response
        .hover_pos()
        .filter(|pos| chart.expand2(Vec2::new(3.0, 9.0)).contains(*pos))
        && let Some(sample) = history
            .samples()
            .iter()
            .rev()
            .filter(|s| now.saturating_duration_since(s.at) <= plot.span)
            .min_by(|a, b| {
                (plot.x(a.at) - pointer.x)
                    .abs()
                    .total_cmp(&(plot.x(b.at) - pointer.x).abs())
            })
        && (plot.x(sample.at) - pointer.x).abs() <= 8.0
    {
        let text = match sample.event {
            HubLatencyEvent::Connected => "Connected".into(),
            HubLatencyEvent::Reply(rtt) => format_rtt(rtt),
            HubLatencyEvent::Missed => "Ping missed".into(),
            HubLatencyEvent::Disconnected => "Disconnected".into(),
        };
        response.on_hover_text(format!(
            "{text} · {} s ago",
            now.saturating_duration_since(sample.at).as_secs()
        ));
    } else {
        response.on_hover_text(
            "Round-trip time on this hub connection. A cross marks an unanswered ping. A hatched band marks time offline.",
        );
    }
}

fn count_window_samples(history: &HubLatencyHistory, now: Instant, span: Duration) -> (u32, u32, u32) {
    let (mut replies, mut missed, mut outages) = (0, 0, 0);
    for (index, sample) in history.samples().iter().enumerate() {
        if sample.event == HubLatencyEvent::Disconnected {
            let until = history.samples().get(index + 1).map_or(now, |next| next.at);
            if now.saturating_duration_since(until) <= span {
                outages += 1;
            }
        }
        if now.saturating_duration_since(sample.at) > span {
            continue;
        }
        match sample.event {
            HubLatencyEvent::Reply(_) => replies += 1,
            HubLatencyEvent::Missed => missed += 1,
            HubLatencyEvent::Connected | HubLatencyEvent::Disconnected => {}
        }
    }
    (replies, missed, outages)
}

fn paint_compact_reading(p: &Painter, left: Pos2, label: &str, color: Color32) -> f32 {
    if let Some(number) = label.strip_suffix(" ms") {
        let num_rect = p.text(left, Align2::LEFT_CENTER, number, FontId::monospace(18.0), color);
        let unit_rect = p.text(
            pos2(num_rect.right() + 4.0, left.y + 2.0),
            Align2::LEFT_CENTER,
            "ms",
            FontId::proportional(11.0),
            theme::FG_DIM(),
        );
        unit_rect.right() - left.x
    } else {
        let size = if label.len() > 10 { 14.0 } else { 18.0 };
        let rect = p.text(left, Align2::LEFT_CENTER, label, FontId::monospace(size), color);
        rect.width()
    }
}

pub(in crate::app::sync) fn show_compact(
    ui: &mut Ui,
    history: &HubLatencyHistory,
    input: &InputLatencySnapshot,
    home_name: &str,
) {
    let now = Instant::now();
    let (header_rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 20.0), Sense::hover());
    let span = history_window_compact(ui, pos2(header_rect.right() - 64.0, header_rect.top()));
    let label_rect = Rect::from_min_max(
        header_rect.min,
        pos2((header_rect.right() - 72.0).max(header_rect.left()), header_rect.max.y),
    );
    let heading = format!("CONNECTION TO {}", home_name.to_uppercase());
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(label_rect)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.add(Label::new(RichText::new(heading).size(10.5).strong().color(theme::FG_DIM())).truncate());
        },
    );

    let (body_rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 44.0), Sense::hover());
    let p = ui.painter_at(body_rect);
    let waiting = if history.samples().is_empty() {
        "Waiting for hub"
    } else {
        "Measuring…"
    };
    let (value, color) = latency_label(history.current(now), waiting);
    let (replies, missed, outages) = count_window_samples(history, now, span);
    let total = replies + missed;
    let subtitle = if total == 0 {
        String::from("No completed pings")
    } else {
        format!("{missed} of {total} pings missed")
    };
    let reading_w = paint_compact_reading(&p, pos2(body_rect.left(), body_rect.center().y - 7.0), &value, color);
    let sub_color = if missed > 0 {
        theme::PALETTE_YELLOW()
    } else {
        theme::FG_DIM()
    };
    let sub_rect = p.text(
        pos2(body_rect.left(), body_rect.center().y + 11.0),
        Align2::LEFT_CENTER,
        &subtitle,
        FontId::proportional(11.0),
        sub_color,
    );
    let left_w = reading_w.max(sub_rect.width()).min(body_rect.width() * 0.55);
    let chart = Rect::from_min_max(
        pos2(
            (body_rect.left() + left_w + 14.0).min(body_rect.right() - 24.0),
            body_rect.top() + 6.0,
        ),
        pos2(body_rect.right(), body_rect.bottom() - 2.0),
    );
    let plot = Plot::new(chart, now, history, span);
    let _ = plot.series(&p, history, true);
    let summary = if outages == 0 {
        subtitle
    } else if outages == 1 {
        format!("{subtitle}, 1 outage")
    } else {
        format!("{subtitle}, {outages} outages")
    };
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Label,
            true,
            format!("Connection to {home_name}: {value}. {summary}."),
        )
    });
    attach_hover_tooltip(response, chart, now, &plot, history);
    show_input_latency_rows(ui, input);
}

fn probe_legend(p: &Painter, left: Pos2, replies: u32, missed: u32, outages: u32) -> String {
    let total = replies + missed;
    let label = match (total, missed) {
        (0, _) => "No completed pings".into(),
        (_, 0) => format!("0 of {total} pings missed"),
        _ => format!(
            "{missed} of {total} pings missed ({:.1}%)",
            100.0 * f64::from(missed) / f64::from(total)
        ),
    };
    let legend_color = if missed > 0 {
        theme::PALETTE_YELLOW()
    } else {
        theme::FG_DIM()
    };
    missed_mark(p, left + Vec2::new(3.0, 0.0), legend_color);
    let font = FontId::proportional(11.5);
    let text = p.text(
        left + Vec2::new(13.0, 0.0),
        Align2::LEFT_CENTER,
        &label,
        font.clone(),
        theme::FG_SOFT(),
    );
    if outages == 0 {
        return label;
    }
    let swatch = Rect::from_center_size(pos2(text.right() + 16.0, left.y), Vec2::splat(11.0));
    offline_band(p, swatch);
    let outage = if outages == 1 {
        "1 outage".into()
    } else {
        format!("{outages} outages")
    };
    p.text(
        pos2(swatch.right() + 5.0, left.y),
        Align2::LEFT_CENTER,
        &outage,
        font,
        theme::FG_SOFT(),
    );
    format!("{label}, {outage}")
}

pub(in crate::app::sync) fn show(ui: &mut Ui, history: &HubLatencyHistory, input: &InputLatencySnapshot) {
    let now = Instant::now();
    let (card, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 142.0), Sense::hover());
    let p = ui.painter_at(card);
    p.rect_filled(card, CornerRadius::same(9), theme::PANEL_BG_ALT());
    let inner = card.shrink(10.0);
    p.text(
        inner.left_top(),
        Align2::LEFT_TOP,
        "Hub latency",
        FontId::proportional(13.0),
        theme::FG(),
    );
    let span = history_window(ui, pos2(inner.left() + 82.0, inner.top() - 1.0));
    let waiting = if history.samples().is_empty() {
        "Waiting for hub"
    } else {
        "Measuring…"
    };
    let (value, color) = latency_label(history.current(now), waiting);
    paint_reading(&p, pos2(inner.right(), inner.top() + 8.0), &value, color, 14.0);
    let chart = Rect::from_min_max(
        pos2(inner.left() + 47.0, inner.top() + 37.0),
        pos2(inner.right() - 3.0, inner.bottom() - 36.0),
    );
    let plot = Plot::new(chart, now, history, span);
    plot.grid(&p);
    let (replies, missed, outages) = plot.series(&p, history, false);
    let summary = probe_legend(&p, pos2(inner.left(), inner.bottom() - 4.0), replies, missed, outages);
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, format!("Hub latency {value}. {summary}.")));
    attach_hover_tooltip(response, chart, now, &plot, history);
    show_input_latency_rows(ui, input);
}

fn format_ms_compact(d: Duration) -> String {
    if d.as_millis() == 0 {
        "<1".into()
    } else {
        format!("{:.0}", d.as_secs_f32() * 1_000.0)
    }
}

fn format_percentile_pair(stats: LatencyPercentiles) -> String {
    format!(
        "p50 {} · p95 {} ms",
        format_ms_compact(stats.p50),
        format_ms_compact(stats.p95)
    )
}

fn paint_metric_row(ui: &mut Ui, label: &str, reading: &str, tooltip: &str) {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 20.0), Sense::hover());
    let p = ui.painter_at(rect);
    p.text(
        pos2(rect.left(), rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(11.5),
        theme::FG_SOFT(),
    );
    p.text(
        pos2(rect.right(), rect.center().y),
        Align2::RIGHT_CENTER,
        reading,
        FontId::monospace(11.0),
        theme::FG(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, format!("{label} {reading}")));
    response.on_hover_text(tooltip);
}

fn show_input_latency_rows(ui: &mut Ui, input: &InputLatencySnapshot) {
    if !input.has_any() {
        return;
    }
    ui.add_space(4.0);
    if let Some(echo) = input.typing_echo {
        let reading = format_percentile_pair(echo);
        let mut tip = format!(
            "Typing echo (last 60 s): p50 {}, p95 {}, max {} ({} samples).",
            format_rtt(echo.p50),
            format_rtt(echo.p95),
            format_rtt(echo.max),
            echo.count,
        );
        if let Some(delivery) = input.typing_delivery {
            let _ = write!(
                tip,
                "\nHub delivery: p50 {}, p95 {}, max {} ({} samples).",
                format_rtt(delivery.p50),
                format_rtt(delivery.p95),
                format_rtt(delivery.max),
                delivery.count,
            );
        }
        paint_metric_row(ui, "Typing echo", &reading, &tip);
    }
    let browser_fps = input.browser_fps_max();
    if input.browser_response.is_some() || browser_fps.is_some() {
        let reading = match (input.browser_response, browser_fps) {
            (Some(resp), Some(fps)) => format!("{} · {fps:.1} fps", format_percentile_pair(resp)),
            (Some(resp), None) => format_percentile_pair(resp),
            (None, Some(fps)) => format!("{fps:.1} fps"),
            (None, None) => return,
        };
        let mut tip = String::new();
        if let Some(resp) = input.browser_response {
            let _ = write!(
                tip,
                "Browser response (last 60 s): p50 {}, p95 {}, max {} ({} samples).",
                format_rtt(resp.p50),
                format_rtt(resp.p95),
                format_rtt(resp.max),
                resp.count,
            );
        }
        if !input.browser_fps.is_empty() {
            if !tip.is_empty() {
                tip.push('\n');
            }
            tip.push_str("Watched browser frame rate:");
            for entry in &input.browser_fps {
                let _ = write!(tip, "\n  {}: {:.1} fps", entry.panel_id, entry.fps);
            }
        }
        paint_metric_row(ui, "Browser response", &reading, &tip);
    }
}

#[cfg(test)]
mod tests {
    use horizon_core::sync::BrowserPanelFps;

    use super::*;
    use crate::app::test_support::raw_input;

    fn rendered_texts(draw: impl FnMut(&mut Ui)) -> Vec<String> {
        let ctx = egui::Context::default();
        let mut draw = draw;
        let mut out = ctx.run_ui(raw_input([420.0, 320.0], None), |ui| {
            egui::CentralPanel::default().show(ui, |ui| draw(ui));
        });
        out.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &out.shapes {
            if let Shape::Text(text) = &clipped.shape {
                texts.push(text.galley.text().to_owned());
            }
        }
        texts
    }

    #[test]
    fn input_latency_rows_hide_when_empty_and_show_when_sampled() {
        let history = HubLatencyHistory::default();
        let empty = InputLatencySnapshot::default();
        let texts = rendered_texts(|ui| show_compact(ui, &history, &empty, "studio"));
        assert!(!texts.iter().any(|t| t == "Typing echo"));
        assert!(!texts.iter().any(|t| t == "Browser response"));

        let sampled = InputLatencySnapshot {
            typing_echo: Some(LatencyPercentiles {
                p50: Duration::from_millis(120),
                p95: Duration::from_millis(185),
                max: Duration::from_millis(240),
                count: 12,
            }),
            typing_delivery: None,
            browser_response: Some(LatencyPercentiles {
                p50: Duration::from_millis(150),
                p95: Duration::from_millis(230),
                max: Duration::from_millis(290),
                count: 5,
            }),
            browser_fps: vec![BrowserPanelFps {
                node_id: "home".into(),
                panel_id: "b-1".into(),
                fps: 8.5,
            }],
        };

        let compact_texts = rendered_texts(|ui| show_compact(ui, &history, &sampled, "studio"));
        assert!(compact_texts.iter().any(|t| t == "Typing echo"));
        assert!(compact_texts.iter().any(|t| t == "p50 120 · p95 185 ms"));
        assert!(compact_texts.iter().any(|t| t == "Browser response"));
        assert!(compact_texts.iter().any(|t| t == "p50 150 · p95 230 ms · 8.5 fps"));

        let adv_texts = rendered_texts(|ui| show(ui, &history, &sampled));
        assert!(adv_texts.iter().any(|t| t == "Typing echo"));
        assert!(adv_texts.iter().any(|t| t == "Browser response"));
    }
}
