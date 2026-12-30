//! Row-1 title bar contents (accent dot, title, session id, status, tools, close)
//! and the inline rename editor.

use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Layout, Margin, Painter, Pos2, Rect, Stroke, UiBuilder, pos2,
};

use crate::text::single_line_job;
use crate::theme;
use crate::typeface::{self, Weight};

use super::super::RenameEditAction;
use super::super::util::short_session_id;
use super::PanelChrome;
use super::badges::paint_history_text;
use super::context::{CONTEXT_FONT_SIZE, context_color};
use super::head::{ACCENT_DOT_RADIUS, HeadLayout, SESSION_ID_GAP};
use super::status::{paint_attention_status, paint_ssh_status};
use super::title_slots::TitleSlots;
use super::warning::warning_color;

pub(in crate::app) const TITLE_FONT_SIZE: f32 = 14.0;
const SESSION_ID_FONT_SIZE: f32 = 10.5;
const CLOSE_GLYPH_HALF: f32 = 4.5;
const CLOSE_GLYPH_STROKE: f32 = 1.5;
const CLOSE_HOVER_RADIUS: u8 = 6;

pub(super) fn panel_title_color(focused: bool) -> Color32 {
    if focused { theme::FG() } else { theme::FG_SOFT() }
}

pub(super) fn paint_titlebar_contents(
    ui: &egui::Ui,
    painter: &Painter,
    chrome: &PanelChrome<'_>,
    layout: &HeadLayout,
    history_text: Option<&str>,
    slots: TitleSlots,
    accent: Color32,
) {
    let boost = layout.head.boost;
    let row1_cy = layout.head.row1.center().y;

    if let (Some(dot_center), Some(color)) = (layout.accent_dot_center, chrome.workspace_accent) {
        painter.circle_filled(
            dot_center,
            ACCENT_DOT_RADIUS * boost,
            theme::alpha(color, if chrome.focused { 240 } else { 180 }),
        );
    }

    let mut painted_title_right = layout.title_start_x;
    if let Some(title) = chrome.title {
        let max_width = (layout.title_max_right - layout.title_start_x).max(0.0);
        let title_width = paint_truncated_title(
            painter,
            title,
            layout.title_start_x,
            row1_cy,
            max_width,
            chrome.focused,
            boost,
        );
        painted_title_right = (layout.title_start_x + title_width).min(layout.title_max_right);
    }

    let after_title_x = painted_title_right + SESSION_ID_GAP * boost;
    if slots.session_id
        && let Some(session_id) = chrome.session_id
    {
        painter.text(
            pos2(after_title_x, row1_cy),
            Align2::LEFT_CENTER,
            short_session_id(session_id),
            FontId::monospace(SESSION_ID_FONT_SIZE * boost),
            theme::FG_DIM(),
        );
    }
    let readout = |offset: f32, text: &str, color: Color32| {
        painter.text(
            pos2(after_title_x + offset, row1_cy),
            Align2::LEFT_CENTER,
            text,
            FontId::monospace(CONTEXT_FONT_SIZE * boost),
            color,
        );
    };
    if let (Some(offset), Some(chip)) = (slots.context, chrome.context) {
        readout(offset, chip.text, context_color(chip.cold));
    }
    if let (Some(offset), Some(warning)) = (slots.warning, chrome.warning) {
        readout(offset, warning, warning_color(theme::PANEL_BG_ALT()));
    }

    if let Some(rect) = layout.attention_rect {
        paint_attention_status(
            ui,
            painter,
            rect,
            chrome.attention,
            accent,
            layout.attention_show_word,
            boost,
        );
    }

    if let (Some(rect), Some(ssh_status)) = (layout.ssh_rect, chrome.ssh_status) {
        paint_ssh_status(
            painter,
            rect,
            ssh_status,
            chrome.ssh_status_attempt,
            layout.ssh_show_word,
            boost,
        );
    }

    if let (Some(rect), Some(text)) = (layout.history_rect, history_text) {
        paint_history_text(painter, rect, text, boost);
    }

    paint_close_control(painter, layout.head.close_rect, chrome.close_hovered, boost);
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped positive corner radius fits in u8"
)]
fn paint_close_control(painter: &Painter, close_rect: Rect, close_hovered: bool, boost: f32) {
    if close_hovered {
        let radius = (f32::from(CLOSE_HOVER_RADIUS) * boost).round().clamp(1.0, 255.0) as u8;
        painter.rect_filled(
            close_rect,
            CornerRadius::same(radius),
            theme::blend(theme::PANEL_BG_ALT(), theme::FG(), 0.08),
        );
    }
    let color = if close_hovered {
        theme::BTN_CLOSE()
    } else {
        theme::FG_DIM()
    };
    let c = close_rect.center();
    let half = CLOSE_GLYPH_HALF * boost;
    let stroke = Stroke::new(CLOSE_GLYPH_STROKE * boost, color);
    painter.line_segment([pos2(c.x - half, c.y - half), pos2(c.x + half, c.y + half)], stroke);
    painter.line_segment([pos2(c.x + half, c.y - half), pos2(c.x - half, c.y + half)], stroke);
}

#[profiling::function]
fn paint_truncated_title(
    painter: &Painter,
    title: &str,
    x: f32,
    center_y: f32,
    max_width: f32,
    focused: bool,
    boost: f32,
) -> f32 {
    let font = FontId::proportional(TITLE_FONT_SIZE * boost);
    let mut job = single_line_job(max_width);
    job.append(
        title,
        0.0,
        typeface::format(&font, panel_title_color(focused), Weight::Semibold),
    );
    let galley = painter.layout_job(job);
    let size = galley.size();
    painter.galley(Pos2::new(x, center_y - size.y * 0.5), galley, Color32::TRANSPARENT);
    size.x
}

pub(in crate::app) fn panel_title_content_rect(layout: &HeadLayout) -> Rect {
    let row1 = layout.head.row1;
    let left = layout.title_start_x;
    let right = layout.title_max_right.max(left + 1.0);
    let inset_y = 4.0 * layout.head.boost;
    Rect::from_min_max(pos2(left, row1.min.y + inset_y), pos2(right, row1.max.y - inset_y))
}

pub(in crate::app) fn show_inline_rename_editor(
    ui: &mut egui::Ui,
    rect: Rect,
    buffer: &mut String,
    font: FontId,
) -> RenameEditAction {
    let mut ui = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let edit = egui::TextEdit::singleline(buffer)
        .font(font)
        .text_color(theme::FG())
        .frame(egui::Frame::NONE)
        .desired_width(rect.width())
        .margin(Margin::ZERO);
    let response = ui.add(edit);
    if !response.has_focus() {
        response.request_focus();
    }

    let enter = ui.input(|input| input.key_pressed(egui::Key::Enter));
    let escape = ui.input(|input| input.key_pressed(egui::Key::Escape));
    let lost_focus = response.lost_focus();

    if escape {
        RenameEditAction::Cancel
    } else if enter || lost_focus {
        RenameEditAction::Commit
    } else {
        RenameEditAction::None
    }
}

#[cfg(test)]
mod tests {
    use egui::{Pos2, Rect, Vec2};
    use horizon_core::Attention;

    use super::super::head::{
        HeadLayout, HeadLayoutInput, PanelHead, SESSION_ID_GAP, SESSION_ID_MIN_TITLE_WIDTH, StaticLabelWidths,
    };
    use super::panel_title_content_rect;

    fn layout_for(width: f32, has_row2: bool, attention: Attention, session_id_width: Option<f32>) -> HeadLayout {
        let panel = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(width, 400.0));
        let head = PanelHead::for_rect(panel, has_row2);
        HeadLayout::compute(
            head,
            HeadLayoutInput {
                has_workspace_accent: true,
                attention,
                ssh_label_width: None,
                session_id_width,
                history_width: Some(50.0),
                text_size_full_width: None,
                show_find: false,
                show_cast: cfg!(target_os = "linux"),
                row2_tabs_right: panel.min.x + head.pad_x + 150.0,
                mirror: None,
                static_widths: StaticLabelWidths::approx_default(),
            },
        )
    }

    #[test]
    fn status_reserves_row1_title_space() {
        let idle = layout_for(600.0, true, Attention::Idle, None);
        let working = layout_for(600.0, true, Attention::Working, None);
        let needs = layout_for(600.0, true, Attention::NeedsYou, None);

        assert!(working.title_max_right < idle.title_max_right);
        assert!(needs.title_max_right < idle.title_max_right);
    }

    #[test]
    fn session_id_fits_on_wide_and_hides_when_title_would_drop_below_minimum() {
        let wide = layout_for(600.0, true, Attention::Idle, Some(54.0));
        assert!(wide.session_id_fits);
        assert!(wide.title_max_right - wide.title_start_x >= SESSION_ID_MIN_TITLE_WIDTH);
        assert!((wide.session_id_max_right - wide.title_max_right - (SESSION_ID_GAP + 54.0)).abs() <= f32::EPSILON);

        let too_narrow = layout_for(120.0, true, Attention::NeedsYou, Some(54.0));
        assert!(!too_narrow.session_id_fits);
    }

    #[test]
    fn rename_editor_matches_title_content_bounds() {
        let wide = layout_for(600.0, true, Attention::Idle, Some(54.0));
        let editor = panel_title_content_rect(&wide);
        assert!((editor.min.x - wide.title_start_x).abs() <= f32::EPSILON);
        assert!((editor.max.x - wide.title_max_right).abs() <= f32::EPSILON);
        assert!(wide.head.row1.contains_rect(editor));
    }
}
