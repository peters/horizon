//! Row model and pure painter for downloadable agent-sent file embeds on an away desktop.
//!
//! Draws every state of a non-picture sent-file row while keeping the exact frame,
//! fonts, theme colours, button style, and vertical height of the base unknown-embed
//! row across all states and zoom factors.

use egui::emath::GuiRounding as _;
use egui::{
    Align, Color32, CornerRadius, CursorIcon, FontId, Frame, Layout, Margin, Rect, Role, Sense, Stroke, Ui, Vec2,
    WidgetInfo, pos2,
};
use horizon_conversation::{BlockId, Embed, embed_file_name};

use crate::mono_text::paint_mono_galley;
use crate::theme;

use super::embed::{MAX_EMBED_DISPLAY_TEXT_CHARS, sanitize_embed_display_text};
use super::style::{self, ConversationMetrics};
use super::why_strip::single_line_elide_job;
use super::{ConversationAction, exact_clicked, exact_hovered};

const KIB: u64 = 1024;
const MIB: u64 = 1024 * 1024;

/// Hover text shown on the **Download** button when the away client queue is full.
pub const BUSY_DOWNLOAD_HOVER_TEXT: &str = "Too many downloads are waiting";

/// User-facing failure reason for a sent-file download that can be retried.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SentFileFailure {
    NoLongerThere,
    HomeRefused,
    ConnectionLost,
    CouldNotSave,
}

impl SentFileFailure {
    /// Exact user-facing label for this failure. Never includes a path, host, or home error string.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::NoLongerThere => "The file is no longer there",
            Self::HomeRefused => "The home refused the file",
            Self::ConnectionLost => "Connection lost",
            Self::CouldNotSave => "Could not save",
        }
    }
}

/// Pure display state for one downloadable non-picture sent-file row.
///
/// Carries no handles and no local filesystem paths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SentFileRowState {
    /// Ready to download on click.
    ///
    /// `busy` is `true` when the engine queue was full on the last manual click.
    /// `known_size` carries the real byte size reported by `TOO_LARGE` after a quiet automatic-save refusal.
    Ready { busy: bool, known_size: Option<u64> },
    /// Queued in the away client engine, waiting for `Started`.
    Waiting,
    /// Streaming bytes to disk.
    Saving { received: u64, total: u64 },
    /// Saved to `Downloads/Horizon`.
    Saved,
    /// The person clicked **Open** after the saved file was removed from disk.
    SavedMissing,
    /// Transfer or save failed with a retryable reason.
    Failed(SentFileFailure),
    /// Above `MAX_CONVERSATION_FILE_BYTES`; cannot be downloaded.
    TooLarge { total_size: u64 },
}

/// Format a byte count using the conversation embed size unit rule (`B`, `kB`, `MB`).
#[must_use]
pub(crate) fn format_byte_size(bytes: u64) -> String {
    if bytes >= MIB {
        #[allow(clippy::cast_precision_loss)]
        let mb = (bytes as f64) / (MIB as f64);
        format!("{mb:.1} MB")
    } else if bytes >= KIB {
        let kb = (bytes + KIB / 2) / KIB;
        format!("{kb} kB")
    } else {
        format!("{bytes} B")
    }
}

/// Format transfer progress (`received` of `total`) using the same unit rule as [`format_byte_size`].
#[must_use]
pub(crate) fn format_transfer_progress(received: u64, total: u64) -> String {
    let capped = received.min(total);
    if total >= MIB {
        format!("{} of {} MB", format_mib_tenths(capped), format_mib_tenths(total))
    } else if total >= KIB {
        let rec_kb = (capped + KIB / 2) / KIB;
        let tot_kb = (total + KIB / 2) / KIB;
        format!("{rec_kb} of {tot_kb} kB")
    } else {
        format!("{capped} of {total} B")
    }
}

fn format_mib_tenths(bytes: u64) -> String {
    let tenths = (u128::from(bytes) * 10 + u128::from(MIB) / 2) / u128::from(MIB);
    let whole = tenths / 10;
    let frac = tenths % 10;
    format!("{whole}.{frac}")
}

fn sent_file_row_parts(embed: &Embed, state: &SentFileRowState) -> (String, Option<String>) {
    let file_name = sanitized_file_name(embed);
    let suffix = match state {
        SentFileRowState::Ready { known_size, .. } => {
            if let Some(bytes) = known_size
                && *bytes > 0
            {
                Some(format!(" · {}", format_byte_size(*bytes)))
            } else {
                let fallback = sanitize_embed_display_text(&embed.fallback, MAX_EMBED_DISPLAY_TEXT_CHARS);
                if fallback.is_empty() || fallback == file_name {
                    None
                } else {
                    Some(format!(" · {fallback}"))
                }
            }
        }
        SentFileRowState::Waiting => Some(" · Waiting".to_owned()),
        SentFileRowState::Saving { received, total } => {
            Some(format!(" · {}", format_transfer_progress(*received, *total)))
        }
        SentFileRowState::Saved => Some(" · Saved".to_owned()),
        SentFileRowState::SavedMissing => Some(" · The saved file is not there".to_owned()),
        SentFileRowState::Failed(failure) => Some(format!(" · {}", failure.label())),
        SentFileRowState::TooLarge { total_size } => {
            if *total_size > 0 {
                Some(format!(" · Too large to download ({})", format_byte_size(*total_size)))
            } else {
                Some(" · Too large to download".to_owned())
            }
        }
    };
    (file_name, suffix)
}

/// Build the left-side display text for a sent-file row in `state`.
#[cfg(test)]
#[must_use]
pub fn sent_file_row_label(embed: &Embed, state: &SentFileRowState) -> String {
    let (file_name, suffix) = sent_file_row_parts(embed, state);
    match suffix {
        Some(suffix) => format!("{file_name}{suffix}"),
        None => file_name,
    }
}

fn sanitized_file_name(embed: &Embed) -> String {
    sanitize_embed_display_text(embed_file_name(embed.asset.as_str()), MAX_EMBED_DISPLAY_TEXT_CHARS)
}

/// Pure read-only measurement of a sent-file row's rendered height for `state`.
#[must_use]
pub fn measure_sent_file_row_height(
    ui: &mut Ui,
    embed: &Embed,
    state: &SentFileRowState,
    max_width: f32,
    metrics: &ConversationMetrics,
) -> f32 {
    let mut child = Ui::new(
        ui.ctx().clone(),
        egui::Id::unique(("conv_embed_measure_sent_file", embed.asset.as_str())),
        egui::UiBuilder::new()
            .layer_id(ui.layer_id())
            .style(std::sync::Arc::clone(ui.style()))
            .max_rect(Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(max_width, 1000.0)))
            .layout(Layout::top_down(Align::Min))
            .sizing_pass()
            .invisible(),
    );
    child.set_clip_rect(Rect::NOTHING);
    let _ = paint_sent_file_row(&mut child, BlockId(0), embed, state, max_width, metrics);
    child.min_rect().height()
}

/// Paint a downloadable sent-file row in `state`, returning any user action triggered this frame.
pub fn paint_sent_file_row(
    ui: &mut Ui,
    block_id: BlockId,
    embed: &Embed,
    state: &SentFileRowState,
    max_width: f32,
    metrics: &ConversationMetrics,
) -> Option<ConversationAction> {
    let mut action = None;
    let inner_width = (max_width - 2.0).max(40.0);
    let pad_x = style::scale_i8(12.0, metrics.zoom);
    let pad_y = style::scale_i8(7.0, metrics.zoom);
    let content_w = (inner_width - f32::from(pad_x) * 2.0).max(40.0);
    let (file_name, suffix) = sent_file_row_parts(embed, state);
    let mono_font = FontId::monospace(12.0 * metrics.zoom);
    let btn_font = FontId::proportional(12.5 * metrics.zoom);
    let row_height = ui
        .fonts_mut(|fonts| fonts.row_height(&mono_font))
        .max(ui.fonts_mut(|fonts| fonts.row_height(&btn_font)))
        .round_to_pixels(ui.pixels_per_point());
    let buttons_width = measure_row_buttons_width(ui, state, &btn_font, metrics.zoom);
    let label_gap = if buttons_width > 0.0 {
        (12.0 * metrics.zoom).max(ui.spacing().item_spacing.x)
    } else {
        0.0
    };
    let label_max_width = (content_w - buttons_width - label_gap).max(0.0);

    let frame = Frame::new()
        .fill(theme::PANEL_BG_ALT())
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
        .corner_radius(metrics.chip_corner_radius())
        .inner_margin(Margin::symmetric(pad_x, pad_y));

    let frame_resp = frame.show(ui, |ui| {
        ui.set_width(content_w);
        ui.horizontal(|ui| {
            ui.set_min_height(row_height);
            let (label_resp, elided_hover) = paint_accessible_mono_label(
                ui,
                &file_name,
                suffix.as_deref(),
                label_max_width,
                &mono_font,
                theme::FG_SOFT(),
            );
            if matches!(state, SentFileRowState::SavedMissing) && exact_clicked(&label_resp, label_resp.rect) {
                action = Some(ConversationAction::EmbedDownloadCancelRequested {
                    block_id,
                    asset: embed.asset.clone(),
                });
            }
            if let Some(full_text) = elided_hover {
                let _ = label_resp.on_hover_text(full_text);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(btn_action) =
                    paint_sent_file_row_buttons(ui, block_id, embed, state, &file_name, btn_font, metrics.zoom)
                {
                    action = Some(btn_action);
                }
            });
        });
    });

    if matches!(state, SentFileRowState::SavedMissing) && action.is_none() {
        let click_resp = ui.interact(
            frame_resp.response.rect,
            ui.scope_id()
                .with(("sent_file_missing_dismiss", block_id, embed.asset.as_str())),
            Sense::click(),
        );
        if exact_clicked(&click_resp, frame_resp.response.rect) {
            action = Some(ConversationAction::EmbedDownloadCancelRequested {
                block_id,
                asset: embed.asset.clone(),
            });
        }
    }

    if let SentFileRowState::Saving { received, total } = *state {
        paint_progress_line(ui, frame_resp.response.rect, received, total, metrics.zoom);
    }

    action
}

fn paint_sent_file_row_buttons(
    ui: &mut Ui,
    block_id: BlockId,
    embed: &Embed,
    state: &SentFileRowState,
    file_name: &str,
    btn_font: FontId,
    zoom: f32,
) -> Option<ConversationAction> {
    match state {
        SentFileRowState::Ready { busy, .. } => {
            let a11y = format!("Download {file_name}");
            let hover = busy.then_some(BUSY_DOWNLOAD_HOVER_TEXT);
            row_action_button(ui, "Download", &a11y, btn_font, hover).then(|| {
                ConversationAction::EmbedDownloadRequested {
                    block_id,
                    asset: embed.asset.clone(),
                }
            })
        }
        SentFileRowState::Waiting | SentFileRowState::Saving { .. } => {
            let a11y = format!("Cancel {file_name}");
            row_action_button(ui, "Cancel", &a11y, btn_font, None).then(|| {
                ConversationAction::EmbedDownloadCancelRequested {
                    block_id,
                    asset: embed.asset.clone(),
                }
            })
        }
        SentFileRowState::Saved => {
            let mut action = None;
            let folder_a11y = format!("Show in folder {file_name}");
            if row_action_button(ui, "Show in folder", &folder_a11y, btn_font.clone(), None) {
                action = Some(ConversationAction::EmbedShowInFolderRequested {
                    block_id,
                    asset: embed.asset.clone(),
                });
            }
            ui.add_space(12.0 * zoom);
            let open_a11y = format!("Open {file_name}");
            if row_action_button(ui, "Open", &open_a11y, btn_font, None) {
                action = Some(ConversationAction::EmbedSavedOpenRequested {
                    block_id,
                    asset: embed.asset.clone(),
                });
            }
            action
        }
        SentFileRowState::Failed(_) => {
            let a11y = format!("Try again {file_name}");
            row_action_button(ui, "Try again", &a11y, btn_font, None).then(|| {
                ConversationAction::EmbedDownloadRequested {
                    block_id,
                    asset: embed.asset.clone(),
                }
            })
        }
        SentFileRowState::SavedMissing | SentFileRowState::TooLarge { .. } => None,
    }
}

fn measure_row_buttons_width(ui: &Ui, state: &SentFileRowState, btn_font: &FontId, zoom: f32) -> f32 {
    let accent = theme::ACCENT();
    let width_of = |label: &str| {
        ui.painter()
            .layout_no_wrap(label.to_owned(), btn_font.clone(), accent)
            .size()
            .x
    };
    match state {
        SentFileRowState::Ready { .. } => width_of("Download"),
        SentFileRowState::Waiting | SentFileRowState::Saving { .. } => width_of("Cancel"),
        SentFileRowState::Saved => {
            width_of("Open") + 12.0 * zoom + ui.spacing().item_spacing.x * 2.0 + width_of("Show in folder")
        }
        SentFileRowState::Failed(_) => width_of("Try again"),
        SentFileRowState::SavedMissing | SentFileRowState::TooLarge { .. } => 0.0,
    }
}

fn paint_accessible_mono_label(
    ui: &mut Ui,
    file_name: &str,
    suffix: Option<&str>,
    max_width: f32,
    font: &FontId,
    color: Color32,
) -> (egui::Response, Option<String>) {
    let full_label = match suffix {
        Some(suffix) => format!("{file_name}{suffix}"),
        None => file_name.to_owned(),
    };
    let full_galley = ui.painter().layout_no_wrap(full_label.clone(), font.clone(), color);
    if full_galley.size().x <= max_width {
        let a11y = full_label;
        let (rect, response) = ui.allocate_exact_size(full_galley.size(), Sense::hover());
        response.widget_info(move || WidgetInfo::labeled(Role::Label, true, a11y.clone()));
        let _ = paint_mono_galley(ui, rect.min, full_galley, color);
        return (response, None);
    }

    if let Some(suffix_text) = suffix {
        let suffix_galley = ui.painter().layout_no_wrap(suffix_text.to_owned(), font.clone(), color);
        let ellipsis_w = ui
            .painter()
            .layout_no_wrap("…".to_owned(), font.clone(), color)
            .size()
            .x;
        let name_budget = max_width - suffix_galley.size().x;
        if name_budget >= ellipsis_w {
            let name_galley = ui
                .painter()
                .layout_job(single_line_elide_job(file_name, name_budget, font, color));
            let total_w = (name_galley.size().x + suffix_galley.size().x).min(max_width);
            let total_h = name_galley.size().y.max(suffix_galley.size().y);
            let (rect, response) = ui.allocate_exact_size(Vec2::new(total_w, total_h), Sense::hover());
            let a11y = full_label.clone();
            response.widget_info(move || WidgetInfo::labeled(Role::Label, true, a11y.clone()));
            let name_w = name_galley.size().x;
            let _ = paint_mono_galley(ui, rect.min, name_galley, color);
            let _ = paint_mono_galley(ui, pos2(rect.min.x + name_w, rect.min.y), suffix_galley, color);
            return (response, Some(full_label));
        }
    }

    let galley = ui
        .painter()
        .layout_job(single_line_elide_job(&full_label, max_width.max(0.0), font, color));
    let size = Vec2::new(galley.size().x.min(max_width), galley.size().y);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let a11y = full_label.clone();
    response.widget_info(move || WidgetInfo::labeled(Role::Label, true, a11y.clone()));
    let _ = paint_mono_galley(ui, rect.min, galley, color);
    (response, Some(full_label))
}

fn row_action_button(ui: &mut Ui, text: &str, a11y_label: &str, font: FontId, hover_text: Option<&str>) -> bool {
    let accent = theme::ACCENT();
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, accent);
    let (rect, response) = ui.allocate_exact_size(galley.size(), Sense::click());
    let a11y = a11y_label.to_owned();
    response.widget_info(move || WidgetInfo::labeled(Role::Button, true, a11y.clone()));
    if exact_hovered(&response, rect) {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    ui.painter().galley(rect.min, galley, accent);
    let clicked = exact_clicked(&response, rect);
    if let Some(tip) = hover_text {
        let _ = response.on_hover_text(tip);
    }
    clicked
}

fn paint_progress_line(ui: &Ui, frame_rect: Rect, received: u64, total: u64, zoom: f32) {
    let bar_h = (2.0 * zoom).clamp(1.5, 4.0);
    let min_x = frame_rect.min.x + 1.0;
    let max_x = (frame_rect.max.x - 1.0).max(min_x);
    let max_y = frame_rect.max.y - 1.0;
    let min_y = (max_y - bar_h).max(frame_rect.min.y + 1.0);
    let track = Rect::from_min_max(pos2(min_x, min_y), pos2(max_x, max_y));
    ui.painter()
        .rect_filled(track, CornerRadius::ZERO, theme::BORDER_SUBTLE());
    if total > 0 {
        let per_mille = u16::try_from((u128::from(received.min(total)) * 1000) / u128::from(total)).unwrap_or(1000);
        let fraction = f32::from(per_mille) / 1000.0;
        if fraction > 0.0 {
            let fill = Rect::from_min_max(track.min, pos2(track.min.x + track.width() * fraction, track.max.y));
            ui.painter().rect_filled(fill, CornerRadius::ZERO, theme::ACCENT());
        }
    }
}
