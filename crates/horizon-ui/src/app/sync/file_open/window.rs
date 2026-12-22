//! The preview window of a home file: a modal window over the board with a picture, PDF page or error card, the
//! progress of the fetch or the cause of a refusal, and the buttons to save, open and copy.
//!
//! Page completion wakes the preview once. Gestures reuse the uploaded texture.

mod size;
mod view;

use std::path::Path;
use std::time::Duration;

use egui::{
    Align, Align2, Area, Button, Color32, Context, CornerRadius, FontId, Frame, Id, Label, Layout, Margin, Modal,
    Order, Pos2, Rect, Response, RichText, Role, Sense, Stroke, StrokeKind, TextureOptions, Ui, UiBuilder, Vec2,
    WidgetInfo,
};

use self::size::BODY_PADDING;
pub(super) use self::view::PictureView;
use super::{Failure, FileKind, Preview, PreviewOrigin, PreviewState, ReadyFile};
use crate::theme::{self, ResolvedTheme};

/// The source of the id of the window.
pub(super) const WINDOW_ID: &str = "sync_home_file_preview";
const BUTTON_HEIGHT: f32 = 44.0;
/// The space above and below the content of the header and of the button row.
const EDGE: i8 = 12;
const NOTE_HEIGHT: f32 = 16.0;
/// The height of the window without its body: the header, the button row, the note, the two rules and the
/// border.
pub(super) const CHROME_HEIGHT: f32 = (2.0 * EDGE as f32 + BUTTON_HEIGHT) * 2.0 + NOTE_HEIGHT + EDGE as f32 + 4.0;
const TAG_SIDE: f32 = 34.0;
const LOADING_WIDTH: f32 = 360.0;
const LOADING_HEIGHT: f32 = 200.0;
const SHEEN_WIDTH: f32 = 160.0;
const SHEEN_SECONDS: f64 = 1.1;
const LOADING_FRAME: Duration = Duration::from_millis(32);
const FADE_SECONDS: f32 = 0.15;
const REFUSED_RULES: [&str; 3] = [
    "this panel showed the full path",
    "the file is a picture, PDF, or MP4/MOV video, 20 MB or smaller",
    "the file is in a folder that the home may send from",
];
const TEMPORARY_COPY: &str = "This copy is temporary. Horizon removes it when it closes.";
const NOTHING_SAVED: &str = "Nothing was saved on this computer.";

/// What the person selected in the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Close,
    Save,
    Open,
    ShowFolder,
    Page(u32),
    Copy,
}

pub(super) fn show(ctx: &Context, preview: &mut Preview) -> Option<Action> {
    let fade = if ctx.global_style().animation_time <= 0.0 {
        1.0
    } else {
        (preview.opened.elapsed().as_secs_f32() / FADE_SECONDS).min(1.0)
    };
    if fade < 1.0 {
        ctx.request_repaint();
    }
    let backdrop = match theme::current_theme() {
        ResolvedTheme::Dark => 158.0,
        ResolvedTheme::Light => 96.0,
    };
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the product is in 0..=158"
    )]
    let backdrop = Color32::from_black_alpha((backdrop * fade) as u8);
    let media = match &mut preview.state {
        PreviewState::Ready(ready) => {
            ready.poll_page();
            ready.picture_size.is_some() || ready.pages.loading() || ready.pages.count > 0
        }
        PreviewState::Failed(_) => false,
        _ => true,
    };
    let bounds = size::window_rect(ctx.content_rect(), media);
    let body_height = (bounds.height() - CHROME_HEIGHT).max(1.0);
    let frame = Frame::new()
        .fill(theme::BG_ELEVATED())
        .stroke(Stroke::new(1.0, theme::BORDER_STRONG()))
        .corner_radius(CornerRadius::same(12))
        .shadow(ctx.global_style().visuals.window_shadow);
    let mut action = None;
    // The workspace toolbars and the sidebar menus draw in the tooltip order, so the window goes above them.
    let id = Id::unique(WINDOW_ID);
    // Position the top left from the current host rectangle. A centre anchor uses the last frame's
    // size and requires a second layout of the entire board during every resize.
    let area = Area::new(id)
        .kind(egui::UiKind::Modal)
        .sense(Sense::hover())
        .order(Order::Debug)
        .fixed_pos(bounds.min)
        .default_size(bounds.size())
        .constrain(false);
    let modal = Modal::new(id)
        .area(area)
        .backdrop_color(backdrop)
        .frame(frame)
        .show(ctx, |ui| {
            ui.set_width((bounds.width() - 2.0).max(1.0));
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            header(ui, preview, &mut action);
            rule(ui);
            body(ui, preview, body_height);
            rule(ui);
            footer(ui, preview, &mut action);
        });
    if modal.should_close() {
        action = Some(Action::Close);
    }
    action
}

#[expect(clippy::cast_precision_loss, reason = "a picture side is at most 16384 pixels")]
fn picture_points([width, height]: [u32; 2]) -> Vec2 {
    Vec2::new(width as f32, height as f32)
}

fn rule(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, theme::BORDER_SUBTLE());
}

fn header(ui: &mut Ui, preview: &Preview, action: &mut Option<Action>) {
    let (tag, tag_color) = match &preview.state {
        PreviewState::Ready(ready) => kind_tag(ready.kind),
        PreviewState::Failed(_) => ("FILE", theme::PALETTE_RED()),
        PreviewState::DecodingLocal { .. } => kind_tag(FileKind::of_path(Path::new(&preview.home_path))),
        PreviewState::Getting(_) | PreviewState::Preparing(_) => ("FILE", theme::FG_DIM()),
    };
    let margin = Margin {
        left: 16,
        right: 12,
        top: EDGE,
        bottom: EDGE,
    };
    Frame::new().inner_margin(margin).show(ui, |ui| {
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(TAG_SIDE), Sense::hover());
            ui.painter().rect(
                rect,
                CornerRadius::same(7),
                theme::PANEL_BG_ALT(),
                Stroke::new(1.0, theme::BORDER_SUBTLE()),
                StrokeKind::Inside,
            );
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                tag,
                FontId::monospace(9.0),
                tag_color,
            );
            ui.add_space(12.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if close_button(ui).clicked() {
                    *action = Some(Action::Close);
                }
                ui.add_space(12.0);
                if let PreviewState::Ready(ready) = &preview.state
                    && ready.pages.count > 1
                {
                    page_controls(ui, ready, action);
                }
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.add_space(1.0);
                    let name = RichText::new(&preview.name).size(14.0).strong().color(theme::FG());
                    ui.add(Label::new(name).truncate());
                    ui.add_space(4.0);
                    let meta = RichText::new(meta_line(preview)).size(12.0).color(theme::FG_SOFT());
                    ui.add(Label::new(meta).truncate());
                });
            });
        });
    });
}

fn page_controls(ui: &mut Ui, ready: &ReadyFile, action: &mut Option<Action>) {
    let pages = &ready.pages;
    let active = !pages.loading();
    let next = pages.index + 1;
    let forward = active && next < pages.count;
    let back = active && pages.index > 0;
    let pressed = |ui: &Ui, key| ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, key));
    if ui.add_enabled(forward, button("Next", false)).clicked() || (forward && pressed(ui, egui::Key::PageDown)) {
        *action = Some(Action::Page(next));
    }
    ui.add_space(10.0);
    ui.label(RichText::new(&pages.label).size(12.0).color(theme::FG_SOFT()));
    ui.add_space(10.0);
    if ui.add_enabled(back, button("Previous", false)).clicked() || (back && pressed(ui, egui::Key::PageUp)) {
        *action = Some(Action::Page(pages.index.saturating_sub(1)));
    }
    ui.add_space(12.0);
}

fn close_button(ui: &mut Ui) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(BUTTON_HEIGHT), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Close"));
    let visuals = ui.style().interact(&response);
    if response.hovered() || response.has_focus() {
        ui.painter().rect(
            rect,
            CornerRadius::same(8),
            theme::PANEL_BG_ALT(),
            Stroke::new(1.0, theme::BORDER_STRONG()),
            StrokeKind::Inside,
        );
    }
    let stroke = Stroke::new(1.8, visuals.fg_stroke.color);
    let arm = Vec2::splat(5.0);
    let flipped = Vec2::new(arm.x, -arm.y);
    ui.painter()
        .line_segment([rect.center() - arm, rect.center() + arm], stroke);
    ui.painter()
        .line_segment([rect.center() - flipped, rect.center() + flipped], stroke);
    response.on_hover_text("Close")
}

fn kind_tag(kind: FileKind) -> (&'static str, Color32) {
    match kind {
        FileKind::Png => ("PNG", theme::PALETTE_CYAN()),
        FileKind::Jpeg => ("JPEG", theme::PALETTE_CYAN()),
        FileKind::Gif => ("GIF", theme::PALETTE_CYAN()),
        FileKind::WebP => ("WEBP", theme::PALETTE_CYAN()),
        FileKind::Bmp => ("BMP", theme::PALETTE_CYAN()),
        FileKind::Pdf => ("PDF", theme::PALETTE_YELLOW()),
        FileKind::Mp4 => ("MP4", theme::ACCENT()),
        FileKind::Mov => ("MOV", theme::ACCENT()),
    }
}

fn kind_name(kind: FileKind) -> &'static str {
    match kind {
        FileKind::Png => "PNG picture",
        FileKind::Jpeg => "JPEG picture",
        FileKind::Gif => "GIF picture",
        FileKind::WebP => "WebP picture",
        FileKind::Bmp => "BMP picture",
        FileKind::Pdf => "PDF document",
        FileKind::Mp4 => "MP4 video",
        FileKind::Mov => "QuickTime video",
    }
}

fn meta_line(preview: &Preview) -> String {
    let path = &preview.home_path;
    match &preview.state {
        PreviewState::Getting(_) | PreviewState::Preparing(_) => "Getting the file from the home…".to_owned(),
        PreviewState::DecodingLocal { .. } => "Loading picture…".to_owned(),
        PreviewState::Failed(_) => match preview.origin {
            PreviewOrigin::HomeFile => format!("On the home · {path}"),
            PreviewOrigin::ComposerAttachment | PreviewOrigin::TerminalPath => path.clone(),
        },
        PreviewState::Ready(ready) => {
            let size = megabytes(ready.byte_len);
            match ready.picture_size {
                Some([width, height]) if ready.kind.is_picture() => {
                    format!("{} · {width} × {height} · {size} · {path}", kind_name(ready.kind))
                }
                _ => format!("{} · {size} · {path}", kind_name(ready.kind)),
            }
        }
    }
}

#[expect(clippy::cast_precision_loss, reason = "a file is at most 20 MiB")]
fn megabytes(bytes: usize) -> String {
    let megabytes = bytes as f64 / 1_000_000.0;
    if megabytes < 1.0 {
        format!("{:.0} kB", (megabytes * 1000.0).max(1.0))
    } else {
        format!("{megabytes:.1} MB")
    }
}

fn body(ui: &mut Ui, preview: &mut Preview, height: f32) {
    let size = Vec2::new(ui.available_width(), height);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    ui.painter().rect_filled(rect, 0.0, theme::BG());
    match &mut preview.state {
        PreviewState::Getting(handle) => {
            let (received, total) = handle.progress();
            #[expect(clippy::cast_precision_loss, reason = "a file is at most 20 MiB")]
            let part = received as f32 / total.max(1) as f32;
            loading(ui, rect, part.clamp(0.0, 1.0));
        }
        PreviewState::Preparing(_) | PreviewState::DecodingLocal { .. } => loading(ui, rect, 1.0),
        PreviewState::Ready(ready) => {
            if let Some(image) = ready.picture.take() {
                ready.texture = Some(
                    ui.ctx()
                        .load_texture("home-file-preview", image, TextureOptions::LINEAR),
                );
            }
            if let (Some(texture), Some(file)) = (&ready.texture, ready.picture_size) {
                ready.view.show(ui, rect, &response, texture.id(), picture_points(file));
            } else if ready.pages.loading() {
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    "Loading page…",
                    FontId::proportional(14.0),
                    theme::FG_SOFT(),
                );
            } else {
                document_card(ui, rect, ready.kind);
            }
        }
        PreviewState::Failed(failure) => failed(ui, rect, preview.origin, failure),
    }
}

/// A block with a moving sheen, the progress bar and the percentage. It repaints while it shows.
fn loading(ui: &Ui, body: Rect, part: f32) {
    let width = LOADING_WIDTH.min(body.width() - 2.0 * BODY_PADDING);
    let block = Rect::from_center_size(body.center() - Vec2::new(0.0, 22.0), Vec2::new(width, LOADING_HEIGHT));
    let painter = ui.painter().with_clip_rect(block);
    painter.rect_filled(block, CornerRadius::same(8), theme::PANEL_BG());
    #[expect(clippy::cast_possible_truncation, reason = "the phase is in 0..1")]
    let phase = (ui.input(|input| input.time) / SHEEN_SECONDS).fract() as f32;
    let left = block.left() - SHEEN_WIDTH + phase * (width + SHEEN_WIDTH);
    // Bands that lie on each other make the sheen brighter toward its middle.
    for inset in [0.0, 0.12, 0.24, 0.36].map(|part| SHEEN_WIDTH * part) {
        let band = Rect::from_min_max(
            Pos2::new(left + inset, block.top()),
            Pos2::new(left + SHEEN_WIDTH - inset, block.bottom()),
        );
        painter.rect_filled(band, 0.0, theme::alpha(theme::FG_SOFT(), 5));
    }
    let track = Rect::from_min_size(Pos2::new(block.left(), block.bottom() + 12.0), Vec2::new(width, 4.0));
    ui.painter()
        .rect_filled(track, CornerRadius::same(2), theme::PANEL_BG_ALT());
    let done = Rect::from_min_size(track.min, Vec2::new(width * part, 4.0));
    ui.painter().rect_filled(done, CornerRadius::same(2), theme::ACCENT());
    ui.painter().text(
        Pos2::new(block.center().x, track.bottom() + 12.0),
        Align2::CENTER_TOP,
        format!("{:.0} % of the file", part * 100.0),
        FontId::proportional(12.0),
        theme::FG_SOFT(),
    );
    ui.ctx().request_repaint_after(LOADING_FRAME);
}

fn chip(ui: &Ui, body: Rect, text: String) {
    let galley = ui
        .painter()
        .layout_no_wrap(text, FontId::proportional(11.0), theme::FG_SOFT());
    let size = galley.size() + Vec2::new(18.0, 8.0);
    let rect = Rect::from_min_size(body.max - Vec2::splat(12.0) - size, size);
    ui.painter().rect(
        rect,
        CornerRadius::same(10),
        theme::alpha(theme::BG_ELEVATED(), 217),
        Stroke::new(1.0, theme::BORDER_SUBTLE()),
        StrokeKind::Inside,
    );
    ui.painter()
        .galley(rect.min + Vec2::new(9.0, 4.0), galley, theme::FG_SOFT());
}

/// A PDF page or picture that could not be decoded.
fn document_card(ui: &mut Ui, body: Rect, kind: FileKind) {
    let page = Rect::from_center_size(body.center() - Vec2::new(140.0, 0.0), Vec2::new(120.0, 160.0));
    ui.painter().rect(
        page,
        CornerRadius::same(4),
        theme::PANEL_BG(),
        Stroke::new(1.0, theme::BORDER_STRONG()),
        StrokeKind::Inside,
    );
    for (line, part) in [0.7, 1.0, 1.0, 0.6, 1.0, 0.8].into_iter().enumerate() {
        #[expect(clippy::cast_precision_loss, reason = "six lines")]
        let top = page.top() + 22.0 + 20.0 * line as f32;
        let bar = Rect::from_min_size(Pos2::new(page.left() + 16.0, top), Vec2::new(88.0 * part, 5.0));
        ui.painter()
            .rect_filled(bar, CornerRadius::same(2), theme::BORDER_STRONG());
    }
    let (title, text) = match kind {
        FileKind::Pdf => (
            "PDF document",
            "Horizon cannot show this page. Open the file to read it.",
        ),
        FileKind::Mp4 => (
            "MP4 video",
            "Horizon cannot play this video here. Open the file to watch it.",
        ),
        FileKind::Mov => (
            "QuickTime video",
            "Horizon cannot play this video here. Open the file to watch it.",
        ),
        _ => (
            "Picture without a preview",
            "Horizon cannot show this picture here. Open the file to see it.",
        ),
    };
    let column = Rect::from_min_size(
        Pos2::new(page.right() + 24.0, page.center().y - 34.0),
        Vec2::new(250.0, 80.0),
    );
    // A child that does not move the cursor of the window: the body already has its place.
    let mut ui = ui.new_child(UiBuilder::new().max_rect(column));
    ui.label(RichText::new(title).size(14.0).strong().color(theme::FG()));
    ui.add_space(8.0);
    ui.add(Label::new(RichText::new(text).size(12.0).color(theme::FG_SOFT())).wrap());
}

fn failed(ui: &mut Ui, body: Rect, origin: PreviewOrigin, failure: &Failure) {
    let column = Rect::from_center_size(body.center(), Vec2::new(440.0f32.min(body.width() - 40.0), 150.0));
    let mut ui = ui.new_child(UiBuilder::new().max_rect(column));
    ui.horizontal(|ui| {
        let (mark, _) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
        let red = theme::PALETTE_RED();
        ui.painter()
            .circle_filled(mark.center(), 10.0, theme::blend(theme::BG(), red, 0.22));
        let stroke = Stroke::new(2.0, red);
        let arm = Vec2::splat(3.5);
        let flipped = Vec2::new(arm.x, -arm.y);
        ui.painter()
            .line_segment([mark.center() - arm, mark.center() + arm], stroke);
        ui.painter()
            .line_segment([mark.center() - flipped, mark.center() + flipped], stroke);
        ui.add_space(10.0);
        let heading_text = match origin {
            PreviewOrigin::HomeFile => "The home did not send this file",
            PreviewOrigin::ComposerAttachment | PreviewOrigin::TerminalPath => "Horizon could not show this picture",
        };
        let heading = RichText::new(heading_text).size(15.0).strong().color(theme::FG());
        ui.label(heading);
    });
    ui.add_space(12.0);
    let soft = |text: &str| RichText::new(text).size(13.0).color(theme::FG_SOFT());
    match failure {
        Failure::Refused => {
            ui.label(soft("The home sends a file only when all of these are true:"));
            ui.add_space(6.0);
            for item in REFUSED_RULES {
                ui.horizontal(|ui| {
                    ui.add_space(6.0);
                    ui.label(soft("•"));
                    ui.add_space(8.0);
                    ui.label(soft(item));
                });
                ui.add_space(4.0);
            }
        }
        Failure::Other(message) => {
            ui.add(Label::new(soft(message)).wrap());
        }
    }
}

fn footer(ui: &mut Ui, preview: &Preview, action: &mut Option<Action>) {
    let ready = match &preview.state {
        PreviewState::Ready(ready) => Some(ready),
        _ => None,
    };
    Frame::new().inner_margin(Margin::symmetric(16, EDGE)).show(ui, |ui| {
        ui.horizontal(|ui| {
            let compact = ui.available_width() < 610.0;
            ui.spacing_mut().item_spacing.x = if compact { 4.0 } else { 10.0 };
            ui.set_min_height(BUTTON_HEIGHT);
            if let Some(ready) = ready {
                let idle = ready.pending.is_none();
                match preview.origin {
                    PreviewOrigin::HomeFile => {
                        let saved = ready.saved.is_some();
                        let save = if saved {
                            "Saved"
                        } else if compact {
                            "Save"
                        } else {
                            "Save to Downloads"
                        };
                        if ui.add_enabled(idle && !saved, button(save, true)).clicked() {
                            *action = Some(Action::Save);
                        }
                        let open = if compact {
                            "Open"
                        } else if ready.kind == FileKind::Pdf {
                            "Open in the PDF viewer"
                        } else if ready.kind.is_video() {
                            "Open in the video player"
                        } else {
                            "Open in the image viewer"
                        };
                        if ui.add_enabled(idle, button(open, false)).clicked() {
                            *action = Some(Action::Open);
                        }
                        if saved
                            && ui
                                .add_enabled(idle, button(if compact { "Folder" } else { "Show in folder" }, false))
                                .clicked()
                        {
                            *action = Some(Action::ShowFolder);
                        }
                    }
                    PreviewOrigin::ComposerAttachment | PreviewOrigin::TerminalPath => {
                        if ui
                            .add_enabled(
                                idle,
                                button(if compact { "Open" } else { "Open in the image viewer" }, false),
                            )
                            .clicked()
                        {
                            *action = Some(Action::Open);
                        }
                    }
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let copy = if preview.copied {
                    "Copied"
                } else {
                    match preview.origin {
                        PreviewOrigin::HomeFile if !compact => "Copy the home path",
                        PreviewOrigin::HomeFile | PreviewOrigin::ComposerAttachment | PreviewOrigin::TerminalPath => {
                            "Copy path"
                        }
                    }
                };
                if ui.add(button(copy, false)).clicked() {
                    *action = Some(Action::Copy);
                }
            });
        });
    });
    let (note, color) = note(preview, ready.map(|ready| &**ready));
    let margin = Margin {
        left: 16,
        right: 16,
        top: 0,
        bottom: EDGE,
    };
    Frame::new().inner_margin(margin).show(ui, |ui| {
        ui.set_min_height(NOTE_HEIGHT);
        ui.add(Label::new(RichText::new(note).size(12.0).color(color)).truncate());
    });
}

fn note(preview: &Preview, ready: Option<&ReadyFile>) -> (String, Color32) {
    match preview.origin {
        PreviewOrigin::ComposerAttachment | PreviewOrigin::TerminalPath => {
            match ready.and_then(|ready| ready.problem.as_ref()) {
                Some(problem) => (problem.clone(), theme::PALETTE_RED()),
                None => (String::new(), theme::FG_DIM()),
            }
        }
        PreviewOrigin::HomeFile => match (&preview.state, ready) {
            (_, Some(ready)) => match (&ready.problem, &ready.saved) {
                (Some(problem), _) => (problem.clone(), theme::PALETTE_RED()),
                (None, Some(saved)) => (format!("Saved as {}", short_path(saved)), theme::PALETTE_GREEN()),
                (None, None) => (TEMPORARY_COPY.to_owned(), theme::FG_DIM()),
            },
            (PreviewState::Failed(_), None) => (NOTHING_SAVED.to_owned(), theme::FG_DIM()),
            _ => (String::new(), theme::FG_DIM()),
        },
    }
}

/// The path with `~` for the home folder of the person.
fn short_path(path: &Path) -> String {
    horizon_core::user_home_dir()
        .and_then(|home| path.strip_prefix(home).ok())
        .map_or_else(|| path.display().to_string(), |rest| format!("~/{}", rest.display()))
}

fn button(text: &str, primary: bool) -> Button<'_> {
    let (fill, stroke, color) = if primary {
        (theme::ACCENT(), theme::ACCENT(), theme::BG())
    } else {
        (theme::PANEL_BG_ALT(), theme::BORDER_SUBTLE(), theme::FG())
    };
    Button::new(RichText::new(text).size(13.0).color(color))
        .fill(fill)
        .stroke(Stroke::new(1.0, stroke))
        .corner_radius(CornerRadius::same(8))
        .min_size(Vec2::new(0.0, BUTTON_HEIGHT))
}
