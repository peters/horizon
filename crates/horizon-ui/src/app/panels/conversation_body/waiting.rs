//! The messages that did not go to the agent yet: dashed bubbles above the message field (CONV-356).

use std::sync::Arc;
use std::time::Instant;

use egui::emath::GuiRounding;
use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Align2, Button, Color32, FontId, Galley, Id, Painter, Pos2, Rect, Response, RichText, ScrollArea, Shape, Stroke,
    TextFormat, Ui, UiBuilder, Vec2, pos2, vec2,
};
use horizon_core::sync::{SyncPanelMessageQueue, SyncQueuedPanelMessage};

use super::{ViewColumns, composer_inner_horizontal_bounds};
use crate::conversation_composer::waiting::{WaitingAction, WaitingMessages, is_complete};
use crate::conversation_view::style::ConversationMetrics;
use crate::theme;

const MAX_TEXT_ROWS: usize = 8;
const BUTTON_HEIGHT: f32 = 28.0;
const BUTTON_SIZE: f32 = 13.0;
const FOOTER_HEIGHT: f32 = 42.0;
const FOOTER_SIZE: f32 = 13.0;
const ICON_SIZE: f32 = 14.0;
const GAP: f32 = 8.0;
/// The list of messages keeps at least this part of the area.
const MAX_AREA_PART: f32 = 0.55;

pub(super) struct WaitingInput<'a> {
    pub(super) agent: &'a str,
    /// The messages wait on this computer, with their files.
    pub(super) local: bool,
    /// `false` while this device cannot change the queue of the home.
    pub(super) can_change: bool,
    /// The agent waits for an answer. No message goes out before it, so there is no button to send them.
    pub(super) asks: bool,
    pub(super) interactive: bool,
    pub(super) now: Instant,
}

/// One message, or the line below the messages that a Stop kept.
enum Row<'a> {
    Message(&'a SyncQueuedPanelMessage, Arc<Galley>, Vec2),
    KeptLine(usize),
}

/// Draw the messages at the bottom of `area` and return the rest of it.
pub(super) fn show(
    ui: &mut Ui,
    id: Id,
    area: Rect,
    columns: &ViewColumns,
    waiting: &mut WaitingMessages,
    input: &WaitingInput<'_>,
) -> Rect {
    let Some(queue) = waiting.shown() else {
        return show_notice_alone(ui, area, columns, waiting, input.now);
    };
    let zoom = columns.layout.zoom;
    let (footer, gap) = ((FOOTER_HEIGHT * zoom).round_ui(), (GAP * zoom).round_ui());
    let (left, right) = composer_inner_horizontal_bounds(area, columns);
    if area.height() < footer || right - left < 60.0 {
        return area;
    }
    let rows = layout_rows(ui.painter(), &queue, right - left, columns);
    let height = |row: &Row<'_>| match row {
        Row::Message(_, _, size) => size.y + gap,
        Row::KeptLine(_) => footer,
    };
    let content: f32 = rows.iter().map(height).sum();
    let room = (area.height() * MAX_AREA_PART - footer).max(0.0);
    let list_height = content.min(room).round_ui();
    let footer_rect = Rect::from_min_max(pos2(left, area.bottom() - footer), pos2(right, area.bottom()));
    let list = Rect::from_min_max(
        pos2(left, footer_rect.top() - list_height),
        pos2(right, footer_rect.top()),
    );

    let pending = |id: u64| waiting.requests.iter().any(|request| request.action.message_id() == id);
    let sends = waiting
        .requests
        .iter()
        .any(|request| matches!(request.action, WaitingAction::SendNow(_)));
    let enabled = input.interactive && input.can_change && !sends;
    let group_line = |count, kept, notice| GroupLine {
        count,
        kept,
        asks: input.asks,
        between_steps: queue.between_steps,
        agent: input.agent,
        notice,
    };
    let mut clicked = None;
    if list_height > 0.0 {
        let mut child = ui.new_child(UiBuilder::new().id_salt(id).max_rect(list));
        child.set_clip_rect(list.expand(1.0).intersect(ui.clip_rect()));
        ScrollArea::vertical()
            .id_salt((id, "waiting_messages"))
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(&mut child, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                for row in rows {
                    let size = vec2(ui.available_width(), height(&row));
                    let (_, rect) = ui.allocate_space(size);
                    match row {
                        Row::Message(message, galley, size) => {
                            let bubble = Rect::from_min_size(pos2(rect.right() - size.x - 1.0, rect.top()), size);
                            let enabled = enabled && !pending(message.message_id);
                            let edit = enabled && (input.local || is_complete(message));
                            let action = show_bubble(ui, bubble, message, galley, columns, (enabled, edit));
                            clicked = clicked.or(action.filter(|_| input.interactive));
                        }
                        Row::KeptLine(count) => {
                            group_line(count, true, None).paint(ui.painter(), rect, rect.right(), zoom);
                        }
                    }
                }
            });
    }

    let newest = queue.messages.last();
    let kept = newest.is_some_and(|message| message.kept);
    let count = queue.messages.iter().filter(|message| message.kept == kept).count();
    let text_right = if input.asks {
        footer_rect.right()
    } else {
        let response = send_button(ui, id, footer_rect, queue.messages.len(), enabled, zoom);
        if let Some(message) = newest.filter(|_| response.clicked()) {
            clicked = Some(WaitingAction::SendNow(message.message_id));
        }
        response.rect.left() - 12.0 * zoom
    };
    let notice = waiting.notice(input.now);
    if let Some((_, left)) = notice {
        ui.ctx().request_repaint_after(left);
    }
    let notice = notice.map(|(text, _)| text);
    group_line(count, kept, notice).paint(ui.painter(), footer_rect, text_right, zoom);
    if clicked.is_some() {
        waiting.clicked = clicked;
        ui.ctx().request_repaint();
    }
    Rect::from_min_max(area.min, pos2(area.right(), list.top()))
}

/// The home sent the messages before the action arrived, so its reason has no message to stand below.
fn show_notice_alone(ui: &Ui, area: Rect, columns: &ViewColumns, waiting: &mut WaitingMessages, now: Instant) -> Rect {
    let zoom = columns.layout.zoom;
    let height = (FOOTER_HEIGHT * zoom).round_ui();
    let (left, right) = composer_inner_horizontal_bounds(area, columns);
    if area.height() < height || right - left < 60.0 {
        return area;
    }
    let Some((text, time_left)) = waiting.notice(now) else {
        return area;
    };
    ui.ctx().request_repaint_after(time_left);
    let color = theme::PALETTE_YELLOW();
    let font = FontId::proportional(FOOTER_SIZE * zoom);
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = TextWrapping::truncate_at_width(right - left);
    let galley = ui.painter().layout_job(job);
    let rect = Align2::RIGHT_CENTER.anchor_size(pos2(right, area.bottom() - height * 0.5), galley.size());
    ui.painter().galley(rect.min, galley, color);
    area.with_max_y(area.bottom() - height)
}

/// The button at the right end of `rect` that sends all of the `count` messages.
fn send_button(ui: &mut Ui, id: Id, rect: Rect, count: usize, enabled: bool, zoom: f32) -> Response {
    let label = if count == 1 { "Send now" } else { "Send all now" };
    let text = RichText::new(label)
        .size(FOOTER_SIZE * zoom)
        .strong()
        .color(theme::BG());
    let button = Button::new(text)
        .fill(theme::ACCENT())
        .stroke(Stroke::NONE)
        .corner_radius(8.0 * zoom)
        .min_size(vec2(0.0, BUTTON_HEIGHT * zoom));
    let mut line = ui.new_child(
        UiBuilder::new()
            .id_salt((id, "send_now"))
            .max_rect(rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    line.add_enabled(enabled, button)
}

fn layout_rows<'a>(
    painter: &Painter,
    queue: &'a SyncPanelMessageQueue,
    width: f32,
    columns: &ViewColumns,
) -> Vec<Row<'a>> {
    let metrics = ConversationMetrics::for_columns(columns, theme::current_theme());
    let margin = metrics.person_bubble_margin(width).sum();
    let wrap = (metrics.person_bubble_width(width) - margin.x).max(40.0);
    let font = FontId::proportional(columns.layout.body_size);
    let button_height = BUTTON_HEIGHT * columns.layout.zoom;
    let least = 2.0 * 52.0 * columns.layout.zoom;
    let kept = queue.messages.iter().take_while(|message| message.kept).count();
    let mut rows = Vec::with_capacity(queue.messages.len() + 1);
    for (index, message) in queue.messages.iter().enumerate() {
        if index == kept && kept > 0 {
            rows.push(Row::KeptLine(kept));
        }
        let mut job = LayoutJob::default();
        let format = |color| TextFormat::simple(font.clone(), color);
        job.append(&message.text, 0.0, format(theme::FG_SOFT()));
        if message.text_cut {
            job.append("…", 0.0, format(theme::FG_SOFT()));
        }
        if message.file_count > 0 {
            let files = match message.file_count {
                1 => "1 file".to_owned(),
                count => format!("{count} files"),
            };
            let line = if message.text.is_empty() {
                files
            } else {
                format!("\n{files}")
            };
            job.append(&line, 0.0, format(theme::FG_DIM()));
        }
        job.wrap = TextWrapping {
            max_width: wrap,
            max_rows: MAX_TEXT_ROWS,
            ..TextWrapping::default()
        };
        let galley = painter.layout_job(job);
        let size = vec2(
            galley.size().x.max(least) + margin.x,
            margin.y * 0.5 + galley.size().y + button_height,
        );
        rows.push(Row::Message(message, galley, size.round_ui()));
    }
    rows
}

fn show_bubble(
    ui: &mut Ui,
    bubble: Rect,
    message: &SyncQueuedPanelMessage,
    galley: Arc<Galley>,
    columns: &ViewColumns,
    (enabled, edit_enabled): (bool, bool),
) -> Option<WaitingAction> {
    if !ui.is_rect_visible(bubble) {
        return None;
    }
    let zoom = columns.layout.zoom;
    let metrics = ConversationMetrics::for_columns(columns, theme::current_theme());
    let margin = metrics.person_bubble_margin(bubble.width());
    let radius = f32::from(metrics.bubble_corner_radius().nw);
    paint_dashed_bubble(ui.painter(), bubble, radius, theme::FG_DIM());
    let text_min = bubble.min + vec2(margin.leftf(), margin.topf());
    ui.painter().galley(text_min, galley, theme::FG_SOFT());

    let mut action = None;
    let row = Rect::from_min_max(
        pos2(bubble.left(), bubble.bottom() - BUTTON_HEIGHT * zoom),
        pos2(bubble.right() - margin.rightf() * 0.5, bubble.bottom()),
    );
    let mut buttons = ui.new_child(
        UiBuilder::new()
            .id_salt(("waiting_message", message.message_id))
            .max_rect(row)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    let button = |label: &str, color| {
        Button::new(RichText::new(label).size(BUTTON_SIZE * zoom).strong().color(color)).frame_when_inactive(false)
    };
    if buttons
        .add_enabled(enabled, button("Delete", theme::FG_SOFT()))
        .clicked()
    {
        action = Some(WaitingAction::Delete(message.message_id));
    }
    let edit = buttons
        .add_enabled(edit_enabled, button("Edit", theme::ACCENT()))
        .on_disabled_hover_text("This device does not have the whole message.");
    if edit.clicked() {
        action = Some(WaitingAction::Edit(message.message_id));
    }
    action
}

/// The line below the messages that wait for the same thing.
struct GroupLine<'a> {
    count: usize,
    kept: bool,
    asks: bool,
    between_steps: bool,
    agent: &'a str,
    /// Why the last action did nothing.
    notice: Option<&'a str>,
}

impl GroupLine<'_> {
    /// "2 not sent yet", and below it when the messages go out. The text ends at `right`.
    fn paint(&self, painter: &Painter, rect: Rect, right: f32, zoom: f32) {
        let yet = if self.kept { "" } else { " yet" };
        let title = match self.count {
            1 => format!("Not sent{yet}"),
            count => format!("{count} not sent{yet}"),
        };
        let (detail, color) = match self.notice {
            Some(notice) => (notice.to_owned(), theme::PALETTE_YELLOW()),
            None if self.kept => ("You stopped the agent".to_owned(), theme::FG_SOFT()),
            None if self.asks => ("When you have answered".to_owned(), theme::FG_SOFT()),
            None if self.between_steps => (format!("At {}'s next step", self.agent), theme::FG_SOFT()),
            None => (format!("When {} is done", self.agent), theme::FG_SOFT()),
        };
        let icon = ICON_SIZE * zoom;
        let room = (right - rect.left() - icon * 1.5).max(1.0);
        let line = |text: String, color| {
            let mut job = LayoutJob::simple_singleline(text, FontId::proportional(FOOTER_SIZE * zoom), color);
            job.wrap = TextWrapping::truncate_at_width(room);
            painter.layout_job(job)
        };
        let (title, detail) = (line(title, theme::FG()), line(detail, color));
        let left = right - title.size().x.max(detail.size().x);
        let middle = rect.center().y;
        let title_rect = Align2::LEFT_BOTTOM.anchor_size(pos2(left, middle), title.size());
        paint_icon(painter, pos2(left - icon, title_rect.center().y), icon * 0.5, self.kept);
        painter.galley(title_rect.min, title, theme::FG());
        painter.galley(pos2(left, middle), detail, color);
    }
}

/// A clock for messages that go out by themselves, and a pause sign for messages that a Stop kept.
fn paint_icon(painter: &Painter, center: Pos2, radius: f32, paused: bool) {
    let stroke = Stroke::new(1.3, theme::FG_SOFT());
    let at = |x: f32, y: f32| center + radius * vec2(x, y);
    painter.circle_stroke(center, radius - 0.5, stroke);
    if paused {
        painter.line_segment([at(-0.28, -0.4), at(-0.28, 0.4)], stroke);
        painter.line_segment([at(0.28, -0.4), at(0.28, 0.4)], stroke);
    } else {
        painter.line(vec![at(0.0, -0.6), at(0.0, 0.0), at(0.42, 0.25)], stroke);
    }
}

fn paint_dashed_bubble(painter: &Painter, rect: Rect, radius: f32, color: Color32) {
    let rect = rect.shrink(0.5);
    let radius = radius.min(rect.width() * 0.5).min(rect.height() * 0.5);
    let corners = [
        (pos2(rect.right() - radius, rect.top() + radius), -90.0_f32),
        (pos2(rect.right() - radius, rect.bottom() - radius), 0.0),
        (pos2(rect.left() + radius, rect.bottom() - radius), 90.0),
        (pos2(rect.left() + radius, rect.top() + radius), 180.0),
    ];
    let mut path: Vec<Pos2> = Vec::with_capacity(4 * 7 + 1);
    for (center, start) in corners {
        for step in 0..=6_u8 {
            let angle = (start + f32::from(step) * 15.0).to_radians();
            path.push(center + radius * vec2(angle.cos(), angle.sin()));
        }
    }
    path.extend(path.first().copied());
    painter.extend(Shape::dashed_line(&path, Stroke::new(1.0, color), 4.0, 3.0));
}
