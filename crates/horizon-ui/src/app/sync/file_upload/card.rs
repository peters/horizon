//! The card, the title bar chip and the drop hint of a file drop on a mirrored panel. All of them are paint only:
//! the upload state lives in the parent module. They repaint at a frame rate only while a drop is in progress or a
//! card enters, and only for a panel that the window shows.

use std::f32::consts::TAU;
use std::time::{Duration, Instant};

use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Align, Align2, Area, Color32, Context, CornerRadius, FontId, Frame, Id, Layout, Margin, Order, Painter, Pos2, Rect,
    RichText, Role, Sense, Shape, Stroke, StrokeKind, Ui, Vec2, WidgetInfo,
};
use horizon_core::PanelId;

use super::{FileRow, MAX_FILES_PER_DROP, RowState, Tone};
use crate::app::HorizonApp;
use crate::app::panel_chrome::{
    HeadToolStyle, MirrorItemSlot, PanelHead, TOOL_PASSIVE_PAD_X, head_tool_word_color, paint_head_tool_truncated,
    paint_upload_glyph,
};
use crate::theme;

const CARD_WIDTH: f32 = 380.0;
const CARD_MIN_WIDTH: f32 = 220.0;
const CARD_MARGIN: f32 = 16.0;
/// The space under the card in a tall panel, so that the card does not cover the prompt of an agent.
const CARD_LIFT: f32 = 84.0;
const TALL_PANEL: f32 = 360.0;
const ROW_HEIGHT: f32 = 30.0;
const ENTER_SECONDS: f32 = 0.25;
const SHAKE_SECONDS: f32 = 0.3;
const FRAME: Duration = Duration::from_millis(32);
const SENDING: &str = "Sending to the home";
const HINT_TITLE: &str = "Drop to send to the home";
const HINT_ANY: &str = "Any file, up to 8 files, 2 GB each";
const HINT_LEGACY: &str = "Images and PDF, up to 8 files, 20 MB each";
const _: () = assert!(MAX_FILES_PER_DROP == 8);
pub(super) const TYPE_ORIGINAL_PATH: &str = "Type the original path";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CardOutcome {
    None,
    Close,
    TypeOriginalPath,
}

/// What one card shows in this frame.
struct CardView<'a> {
    panel_id: PanelId,
    tone: Tone,
    title: &'a str,
    count: &'a str,
    text: &'a str,
    rows: Vec<(&'a FileRow, RowState)>,
    show_type_original_button: bool,
    since: Instant,
}

impl HorizonApp {
    /// Draw the card of the drop in progress and the card of the last drop that ended, each in its panel. The
    /// window that calls this function holds the screen rectangles of its own panels only.
    pub(in crate::app) fn render_mirror_upload_cards(&mut self, ctx: &Context) {
        let mut type_original_from_active = false;
        let mut type_original_from_ended = false;
        let mut close_ended = false;
        {
            let uploads = &mut self.sync.file_uploads;
            if let Some(job) = uploads.jobs.front()
                && let Some(panel) = self.panel_screen_rects.get(&job.panel_id)
            {
                let (states, _) = job.progress();
                let sent = states.iter().filter(|state| **state == RowState::Sent).count();
                let view = CardView {
                    panel_id: job.panel_id,
                    tone: Tone::Sending,
                    title: SENDING,
                    count: &format!("{sent} of {}", job.rows.len()),
                    text: "",
                    rows: job.rows.iter().zip(states).collect(),
                    show_type_original_button: job.original_paste.is_some(),
                    since: job.since,
                };
                if show_card(ctx, *panel, &view) == Some(CardOutcome::TypeOriginalPath) {
                    type_original_from_active = true;
                }
                // The sheen of the bar and the dot of the chip move while the files go to the home.
                ctx.request_repaint_after(FRAME);
            }
            if let Some(ended) = &mut uploads.ended
                && let Some(panel) = self.panel_screen_rects.get(&ended.panel_id)
            {
                let view = CardView {
                    panel_id: ended.panel_id,
                    tone: ended.tone,
                    title: &ended.title,
                    count: &ended.count,
                    text: &ended.text,
                    rows: ended.rows.iter().map(|(row, state)| (row, *state)).collect(),
                    show_type_original_button: ended.tone != Tone::Done && ended.original_paste.is_some(),
                    since: ended.since,
                };
                let outcome = show_card(ctx, *panel, &view);
                // A panel that is too narrow for the card leaves the cause to the sync notice.
                ended.drawn |= outcome.is_some();
                match outcome {
                    Some(CardOutcome::Close) => close_ended = true,
                    Some(CardOutcome::TypeOriginalPath) => type_original_from_ended = true,
                    Some(CardOutcome::None) | None => {}
                }
                if ended.since.elapsed().as_secs_f32() < ENTER_SECONDS + SHAKE_SECONDS {
                    ctx.request_repaint_after(FRAME);
                }
            }
            if close_ended {
                uploads.ended = None;
            }
        }
        if type_original_from_active {
            self.cancel_upload_and_type_original_path(true);
            ctx.request_repaint();
        }
        if type_original_from_ended {
            self.cancel_upload_and_type_original_path(false);
            ctx.request_repaint();
        }
    }

    /// Returns the short upload progress text and active percentage (if sending)
    /// for a mirrored panel head.
    pub(in crate::app) fn mirror_upload_head_status(&self, id: PanelId) -> Option<(String, Option<u64>)> {
        let uploads = &self.sync.file_uploads;
        if let Some(job) = uploads.jobs.front().filter(|job| job.panel_id == id) {
            let (_, percent) = job.progress();
            let (count, current) = (job.rows.len(), job.saved.len() + 1);
            Some((
                format!("Sending {} of {count} · {percent} %", current.min(count)),
                Some(percent),
            ))
        } else {
            uploads
                .ended
                .as_ref()
                .filter(|ended| ended.panel_id == id && ended.tone == Tone::Done)
                .map(|ended| (ended.title.clone(), None))
        }
    }

    /// Paints the upload progress line along the bottom of the head and the
    /// plain upload glyph + text inside `slot`.
    pub(in crate::app) fn paint_mirror_upload_chip(
        &self,
        ui: &Ui,
        id: PanelId,
        head: PanelHead,
        slot: Option<MirrorItemSlot>,
    ) {
        let Some((text, percent)) = self.mirror_upload_head_status(id) else {
            return;
        };
        let painter = ui.painter_at(head.head_rect.expand2(Vec2::new(0.0, 2.0)));
        if let Some(percent) = percent {
            let line = Rect::from_min_size(
                head.head_rect.left_bottom(),
                Vec2::new(head.head_rect.width() * fraction(percent), 2.0),
            );
            painter.rect_filled(line, 0.0, theme::ACCENT());
        }
        let Some(slot) = slot else {
            return;
        };
        let resp = ui.interact(
            slot.rect,
            ui.make_persistent_id(("sync_upload_chip", id.0)),
            Sense::hover(),
        );
        resp.widget_info(|| WidgetInfo::labeled(Role::Status, true, text.as_str()));
        if resp.hovered() {
            resp.on_hover_text(text.as_str());
        }
        let done = percent.is_none();
        let semantic = if done { theme::PALETTE_GREEN() } else { theme::ACCENT() };
        let glyph_color = if done {
            semantic
        } else {
            // One gentle pulse in each second while sending.
            let phase = second_phase(ui);
            let strength = 0.775 - 0.225 * (phase * TAU).cos();
            semantic.gamma_multiply(strength)
        };
        let word_color = head_tool_word_color(semantic);
        paint_head_tool_truncated(
            &ui.painter_at(head.row1),
            slot.rect,
            HeadToolStyle {
                scale: head.boost,
                pad_x: TOOL_PASSIVE_PAD_X,
                show_word: slot.show_word,
                bg_fill: None,
                focused: false,
                glyph_color,
                word_color,
            },
            Some(text.as_str()),
            |p, rect, color| paint_upload_glyph(p, rect, done, color),
        );
    }

    /// The panel takes dropped files for its home, so the drop highlight shows the hint.
    pub(in crate::app) fn panel_takes_files_for_the_home(&self, panel_id: PanelId) -> bool {
        self.sync.is_mirror_panel(panel_id) && !self.sync.is_mirror_input_blocked(panel_id)
    }
}

/// Subtitle shown in the drop hint overlay for a mirrored panel.
pub(super) const fn drop_hint_subtitle(allow_any: bool) -> &'static str {
    if allow_any { HINT_ANY } else { HINT_LEGACY }
}

/// Paint the hint of a file drag over a mirrored panel in `area`, the body of the panel.
pub(in crate::app) fn paint_drop_hint(painter: &Painter, area: Rect, allow_any: bool) {
    let frame = area.shrink(8.0);
    let accent = theme::ACCENT();
    painter.rect_filled(frame, 10, theme::alpha(accent, 26));
    painter.extend(Shape::dashed_line(
        &rounded_outline(frame, 10.0),
        Stroke::new(2.0, accent),
        8.0,
        6.0,
    ));
    let center = frame.center();
    painter.text(
        center - Vec2::new(0.0, 12.0),
        Align2::CENTER_CENTER,
        HINT_TITLE,
        FontId::proportional(17.0),
        theme::FG(),
    );
    painter.text(
        center + Vec2::new(0.0, 13.0),
        Align2::CENTER_CENTER,
        drop_hint_subtitle(allow_any),
        FontId::proportional(13.0),
        theme::FG_SOFT(),
    );
}

/// The closed outline of a rectangle with round corners, for a dashed line.
fn rounded_outline(rect: Rect, radius: f32) -> Vec<Pos2> {
    const STEPS: u8 = 6;
    let radius = radius.min(rect.width() * 0.5).min(rect.height() * 0.5);
    let inner = rect.shrink(radius);
    let corners = [
        (inner.right_top(), -0.25),
        (inner.right_bottom(), 0.0),
        (inner.left_bottom(), 0.25),
        (inner.left_top(), 0.5),
    ];
    let mut points = Vec::with_capacity(corners.len() * usize::from(STEPS + 1) + 1);
    for (center, turn) in corners {
        for step in 0..=STEPS {
            let angle = (turn + 0.25 * f32::from(step) / f32::from(STEPS)) * TAU;
            points.push(center + radius * Vec2::angled(angle));
        }
    }
    points.extend(points.first().copied());
    points
}

/// Draw one card in the lower right corner of `panel`. Returns `None` when the panel is too narrow for the card,
/// and `Some(CardOutcome)` otherwise.
fn show_card(ctx: &Context, panel: Rect, view: &CardView<'_>) -> Option<CardOutcome> {
    let width = (panel.width() - 2.0 * CARD_MARGIN).min(CARD_WIDTH);
    if width < CARD_MIN_WIDTH {
        return None;
    }
    let age = view.since.elapsed().as_secs_f32();
    let enter = 1.0 - (1.0 - (age / ENTER_SECONDS).min(1.0)).powi(2);
    let shake_part = (age - ENTER_SECONDS) / SHAKE_SECONDS;
    let shake = if view.tone == Tone::Failed && (0.0..1.0).contains(&shake_part) {
        -4.0 * (shake_part * TAU).sin()
    } else {
        0.0
    };
    let lift = if panel.height() > TALL_PANEL {
        CARD_LIFT
    } else {
        CARD_MARGIN
    };
    let corner = panel.right_bottom() - Vec2::new(CARD_MARGIN - shake, lift - (1.0 - enter) * 16.0);
    let border = match view.tone {
        Tone::Sending => theme::BORDER_STRONG(),
        Tone::Done => theme::blend(theme::BORDER_STRONG(), theme::PALETTE_GREEN(), 0.4),
        Tone::Failed => theme::blend(theme::BORDER_STRONG(), theme::PALETTE_RED(), 0.5),
    };
    let closes = view.tone != Tone::Sending;
    // Each card is a new area, so that egui measures it before it shows it.
    let outcome = Area::new(Id::unique(("sync_upload_card", view.panel_id.0, view.since)))
        .order(Order::Foreground)
        .pivot(Align2::RIGHT_BOTTOM)
        .fixed_pos(corner)
        .constrain_to(panel)
        .show(ctx, |ui| {
            // Multiply, so that the frame in which egui measures a new area stays invisible.
            ui.multiply_opacity(enter);
            let mut button_state: Option<(bool, Rect)> = None;
            let card = Frame::new()
                .fill(theme::BG())
                .stroke(Stroke::new(1.0, border))
                .corner_radius(CornerRadius::same(10))
                .shadow(ui.visuals().popup_shadow)
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.set_width(width - 24.0);
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 10.0);
                    button_state = card_content(ui, view);
                })
                .response;
            let interact_rect = if closes && let Some((_, btn_rect)) = button_state {
                // Keep the button hit area uncovered so clicks on the button are not stolen by card close.
                Rect::from_min_max(
                    card.rect.min,
                    Pos2::new(card.rect.max.x, (btn_rect.top() - 2.0).max(card.rect.min.y)),
                )
            } else {
                card.rect
            };
            let sense = if closes { Sense::click() } else { Sense::hover() };
            let response = ui.interact(interact_rect, ui.make_persistent_id("card"), sense);
            response.widget_info(|| {
                let label = [view.title, view.count, view.text]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(". ");
                WidgetInfo::labeled(Role::Status, true, label)
            });
            if button_state.is_some_and(|(clicked, _)| clicked) {
                CardOutcome::TypeOriginalPath
            } else if closes && response.on_hover_text("Click to close this note").clicked() {
                CardOutcome::Close
            } else {
                CardOutcome::None
            }
        })
        .inner;
    Some(outcome)
}

fn card_content(ui: &mut Ui, view: &CardView<'_>) -> Option<(bool, Rect)> {
    ui.horizontal(|ui| {
        ui.label(RichText::new(view.title).size(13.0).strong().color(theme::FG()));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(view.count).size(12.0).color(theme::FG_SOFT()));
        });
    });
    match view.tone {
        Tone::Sending => {}
        Tone::Failed => {
            ui.label(RichText::new(view.text).size(12.0).color(theme::PALETTE_RED()));
        }
        Tone::Done => {
            ui.horizontal(|ui| {
                let (mark, _) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
                paint_mark(ui.painter(), mark.center(), 11.0, true);
                ui.label(RichText::new(view.text).size(12.0).color(theme::FG_SOFT()));
            });
        }
    }
    for (index, (row, state)) in view.rows.iter().enumerate() {
        file_row(ui, view.panel_id, index, row, *state);
    }
    if view.show_type_original_button {
        let button = egui::Button::new(RichText::new(TYPE_ORIGINAL_PATH).size(12.0).color(theme::FG()))
            .fill(theme::PANEL_BG_ALT())
            .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
            .corner_radius(CornerRadius::same(6));
        let response = ui.add(button);
        Some((response.clicked(), response.rect))
    } else {
        None
    }
}

fn file_row(ui: &mut Ui, panel_id: PanelId, index: usize, row: &FileRow, state: RowState) {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_HEIGHT), Sense::hover());
    let (status, status_color) = match state {
        RowState::Waiting => ("Waiting".to_owned(), theme::FG_DIM()),
        RowState::Sending(percent) => (format!("{percent} %"), theme::blend(theme::FG(), theme::ACCENT(), 0.35)),
        RowState::Sent => (super::megabytes(row.bytes), theme::PALETTE_GREEN()),
        RowState::Refused(cause) => (cause.to_owned(), theme::PALETTE_RED()),
        RowState::NotSent => ("Not sent".to_owned(), theme::FG_DIM()),
    };
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, format!("{}: {status}", row.name)));
    let refused = matches!(state, RowState::Refused(_));
    let painter = ui.painter();

    let tag = Rect::from_min_size(rect.min, Vec2::splat(ROW_HEIGHT));
    let tag_color = if refused {
        theme::PALETTE_RED()
    } else if row.tag == "PDF" {
        theme::PALETTE_YELLOW()
    } else {
        theme::PALETTE_CYAN()
    };
    painter.rect_filled(tag, 6, theme::PANEL_BG_ALT());
    painter.rect_stroke(tag, 6, Stroke::new(1.0, theme::BORDER_SUBTLE()), StrokeKind::Inside);
    painter.text(
        tag.center(),
        Align2::CENTER_CENTER,
        &row.tag,
        FontId::monospace(9.0),
        tag_color,
    );

    let mark_slot = 18.0;
    let text = Rect::from_min_max(
        Pos2::new(tag.right() + 10.0, rect.top()),
        Pos2::new(rect.right() - mark_slot - 10.0, rect.bottom()),
    );
    let font = FontId::proportional(12.0);
    let status_galley = painter.layout_no_wrap(status, font.clone(), status_color);
    let name_color = match state {
        RowState::Refused(_) => theme::PALETTE_RED(),
        RowState::NotSent => theme::FG_DIM(),
        _ => theme::FG(),
    };
    let mut name = LayoutJob::simple_singleline(row.name.clone(), font, name_color);
    name.wrap = TextWrapping::truncate_at_width((text.width() - status_galley.size().x - 10.0).max(0.0));
    painter.galley(text.left_top(), painter.layout_job(name), name_color);
    painter.galley(
        Pos2::new(text.right() - status_galley.size().x, text.top()),
        status_galley,
        status_color,
    );

    let track = Rect::from_min_max(
        Pos2::new(text.left(), rect.bottom() - 6.0),
        Pos2::new(text.right(), rect.bottom() - 2.0),
    );
    painter.rect_filled(track, 2, theme::PANEL_BG_ALT());
    let part = match state {
        RowState::Sent => 1.0,
        RowState::Sending(percent) => fraction(percent),
        _ => 0.0,
    };
    let part = ui
        .ctx()
        .animate_value_with_time(Id::unique(("sync_upload_bar", panel_id.0, index)), part, 0.12);
    if part > 0.0 {
        let fill = Rect::from_min_size(track.min, Vec2::new(track.width() * part, track.height()));
        let color = if state == RowState::Sent {
            theme::PALETTE_GREEN()
        } else {
            theme::ACCENT()
        };
        painter.rect_filled(fill, 2, color);
        if matches!(state, RowState::Sending(_)) {
            // A light band crosses the bar one time in each second.
            let phase = second_phase(ui);
            let band_left = fill.left() - 40.0 + phase * (fill.width() + 40.0);
            let band = Rect::from_min_size(Pos2::new(band_left, fill.top()), Vec2::new(40.0, fill.height()));
            painter
                .with_clip_rect(fill)
                .rect_filled(band, 2, Color32::from_white_alpha(90));
        }
    }

    let mark = Pos2::new(rect.right() - mark_slot * 0.5, rect.center().y);
    match state {
        RowState::Sent => paint_mark(painter, mark, 8.0, true),
        RowState::Refused(_) => paint_mark(painter, mark, 8.0, false),
        _ => {}
    }
}

/// The part of the current second that has passed, for a motion with a period of one second.
fn second_phase(ui: &Ui) -> f32 {
    Duration::from_secs_f64(ui.input(|input| input.time).rem_euclid(1.0)).as_secs_f32()
}

/// A percentage as a part of one.
fn fraction(percent: u64) -> f32 {
    f32::from(u8::try_from(percent.min(100)).unwrap_or(100)) / 100.0
}

/// A round mark with a check for a file on the home, or with a cross for a refused file.
fn paint_mark(painter: &Painter, center: Pos2, radius: f32, sent: bool) {
    let tint = if sent {
        theme::PALETTE_GREEN()
    } else {
        theme::PALETTE_RED()
    };
    painter.circle_filled(center, radius, theme::blend(theme::BG(), tint, 0.25));
    let stroke = Stroke::new(radius / 4.0, tint);
    let unit = radius / 8.0;
    let at = |x: f32, y: f32| center + Vec2::new(x, y) * unit;
    if sent {
        painter.line(vec![at(-4.0, 0.4), at(-1.4, 3.0), at(4.0, -2.4)], stroke);
    } else {
        painter.line_segment([at(-3.0, -3.0), at(3.0, 3.0)], stroke);
        painter.line_segment([at(3.0, -3.0), at(-3.0, 3.0)], stroke);
    }
}
