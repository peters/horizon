//! Frame rendering: screencast JPEG → egui texture, letterboxed to the
//! panel body, plus placeholders for the non-ready states.

use std::{collections::VecDeque, sync::Arc};

use egui::{Color32, CornerRadius, Rect, Sense, StrokeKind, Ui, pos2, vec2};
use horizon_core::browser::{
    BrowserPanelState, BrowserStatus, DEFAULT_ZOOM_PERCENT, MAX_ZOOM_PERCENT, MIN_ZOOM_PERCENT, NestedScrollbar,
    PageScrollState, zoomed_viewport,
};

use crate::browser_widget::BrowserUiState;

const FRAME_BUDGET_SIZE: [u16; 2] = [3840, 2160];
const MAX_FRAME_PIXELS: u32 = FRAME_BUDGET_SIZE[0] as u32 * FRAME_BUDGET_SIZE[1] as u32;
/// Smallest viewport side `synchronize_viewport` accepts as a real layout.
const MIN_STABLE_VIEWPORT_SIDE: u32 = 33;
pub(crate) const MIRROR_OFFLINE_PLACEHOLDER: &str =
    "Connection to the home is lost. Waiting for the home to reconnect…";
#[allow(clippy::cast_precision_loss)]
const MAX_BROWSER_FRAME_SCALE: f32 = MAX_ZOOM_PERCENT as f32 / 100.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ZoomSource {
    Ui,
    Engine,
}

/// Shared page-zoom state for a Browser panel (`SetZoom` + `browser_zoom`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BrowserZoomState {
    requested_percent: u32,
    effective_percent: u32,
    source: ZoomSource,
    last_slot_percent: u32,
    last_sent_percent: u32,
    in_flight: VecDeque<u32>,
}

impl Default for BrowserZoomState {
    fn default() -> Self {
        Self {
            requested_percent: DEFAULT_ZOOM_PERCENT,
            effective_percent: DEFAULT_ZOOM_PERCENT,
            source: ZoomSource::Engine,
            last_slot_percent: DEFAULT_ZOOM_PERCENT,
            last_sent_percent: DEFAULT_ZOOM_PERCENT,
            in_flight: VecDeque::new(),
        }
    }
}

impl BrowserZoomState {
    pub(super) const fn requested_percent(&self) -> u32 {
        self.requested_percent
    }

    pub(super) const fn effective_percent(&self) -> u32 {
        self.effective_percent
    }

    pub(super) const fn is_ui_owned(&self) -> bool {
        matches!(self.source, ZoomSource::Ui)
    }

    pub(super) fn select_ui(&mut self, percent: u32) -> bool {
        let clamped = percent.clamp(MIN_ZOOM_PERCENT, MAX_ZOOM_PERCENT);
        let changed = self.requested_percent != clamped || !self.is_ui_owned();
        self.requested_percent = clamped;
        self.source = ZoomSource::Ui;
        changed
    }

    pub(super) fn sync_from_slot(&mut self, slot_percent: u32) -> bool {
        if let Some(pos) = self.in_flight.iter().rposition(|&sent| sent == slot_percent) {
            self.in_flight.drain(..=pos);
            self.last_slot_percent = slot_percent;
            return false;
        }
        if slot_percent == self.last_slot_percent {
            return false;
        }
        self.in_flight.clear();
        self.last_slot_percent = slot_percent;
        self.requested_percent = slot_percent;
        self.effective_percent = slot_percent;
        self.last_sent_percent = slot_percent;
        self.source = ZoomSource::Engine;
        true
    }

    pub(super) fn preserve_for_replacement_session(&self) -> Self {
        Self {
            requested_percent: self.requested_percent,
            effective_percent: self.effective_percent,
            source: self.source,
            last_slot_percent: DEFAULT_ZOOM_PERCENT,
            last_sent_percent: DEFAULT_ZOOM_PERCENT,
            in_flight: VecDeque::new(),
        }
    }

    pub(super) const fn set_effective_percent(&mut self, effective: u32) -> bool {
        if self.effective_percent == effective {
            return false;
        }
        self.effective_percent = effective;
        true
    }

    pub(super) const fn needs_send(&self) -> bool {
        self.effective_percent != self.last_sent_percent
    }

    pub(super) fn note_sent(&mut self, percent: u32) {
        self.last_sent_percent = percent;
        if self.in_flight.back().copied() != Some(percent) {
            if self.in_flight.len() >= 16 {
                self.in_flight.pop_front();
            }
            self.in_flight.push_back(percent);
        }
    }
}

pub struct BodyOutput {
    pub image_rect: Option<Rect>,
    /// Exact menu bounds painted from this frame's popup snapshot.
    pub native_select_menu: Option<Rect>,
    pub frame_size: Option<[f32; 2]>,
    pub viewport_size: Option<(u32, u32)>,
    /// This body's egui response owns the current pointer hit. Raw geometry
    /// alone is insufficient when browser panels overlap in different layers.
    pub pointer_target: bool,
    pub retry_clicked: bool,
    pub body_clicked: bool,
    /// Stable egui focus owner for page keyboard input.
    pub keyboard_focus_id: Option<egui::Id>,
}

/// Draw the body and return its separate layout and image geometry. The full
/// layout size drives the responsive viewport of the page, held to the range that
/// the backend accepts; the letterboxed image rect is only for painting and
/// pointer-coordinate mapping.
pub fn show_body(
    ui: &mut Ui,
    panel_id: horizon_core::PanelId,
    browser: &mut BrowserPanelState,
    state: &mut BrowserUiState,
    interactive: bool,
) -> BodyOutput {
    let available = ui.available_rect_before_wrap();
    if available.size().x.min(available.size().y) < 24.0 {
        return BodyOutput {
            image_rect: None,
            native_select_menu: None,
            frame_size: None,
            viewport_size: None,
            pointer_target: false,
            retry_clicked: false,
            body_clicked: false,
            keyboard_focus_id: None,
        };
    }
    let viewport_size = sync_viewport_size(ui, browser, state, available.size());
    let Some(data) = browser.frame_slot.latest() else {
        // No frame: the placeholder owns the body. It must be drawn before
        // allocating the body rect — allocating first would push the
        // placeholder's widgets past the clip rect (painter-drawn frames
        // are unaffected, which is why this only bites without frames).
        let retry = placeholder(ui, panel_id, browser, available, interactive);
        return BodyOutput {
            image_rect: None,
            native_select_menu: None,
            frame_size: None,
            viewport_size: Some(viewport_size),
            pointer_target: false,
            retry_clicked: retry,
            body_clicked: false,
            keyboard_focus_id: None,
        };
    };
    let (body_rect, _) = ui.allocate_exact_size(available.size(), Sense::hover());
    let body_response = ui.interact(
        body_rect,
        ui.make_persistent_id(("browser_body", panel_id.0)),
        if interactive {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        },
    );
    let body_clicked = body_response.clicked();
    if body_clicked {
        body_response.request_focus();
    }
    let keyboard_focus_id = Some(body_response.id);
    let pointer_target = body_response.contains_pointer()
        || body_response.is_pointer_button_down_on()
        || body_response.drag_started()
        || body_response.dragged()
        // A press-drag-release can land fully inside one rendered frame with
        // the final pointer outside the body; the stopped-drag flag keeps
        // ownership for the release frame so the in-rect press is replayed.
        || body_response.drag_stopped();
    let width = data.width as usize;
    let height = data.height as usize;
    let frame_size = [
        f32::from(u16::try_from(width).unwrap_or(0xFFFF)),
        f32::from(u16::try_from(height).unwrap_or(0xFFFF)),
    ];

    // Update the texture only when a new frame or a swapped FrameSlot arrived —
    // screencasts are change-driven, so idle pages do no work here.
    if state.needs_frame_upload(&browser.frame_slot, data.seq) {
        let image = egui::epaint::ColorImage::from_rgb([width, height], &data.rgb);
        let options = egui::TextureOptions::LINEAR;
        let resize_needed = state
            .texture
            .as_ref()
            .is_some_and(|t| t.resolution() != [width, height]);
        if state.texture.is_none() || resize_needed {
            let name = format!("browser-{}-{}", browser.panel_local_id, panel_id.0);
            state.texture = Some(ui.ctx().load_texture(name, image, options));
        } else if let Some(handle) = state.texture.as_mut() {
            handle.set(image, options);
        }
        state.note_frame_uploaded(&browser.frame_slot, data.seq);
    }
    let Some(texture) = &state.texture else {
        return BodyOutput {
            image_rect: None,
            native_select_menu: None,
            frame_size: Some(frame_size),
            viewport_size: Some(viewport_size),
            pointer_target,
            retry_clicked: false,
            body_clicked,
            keyboard_focus_id,
        };
    };

    // Letterbox (upscale allowed; linear filtering smooths it).
    let responsive = super::supports_panel_zoom(browser);
    let scale = frame_scale(body_rect.size(), vec2(frame_size[0], frame_size[1]), responsive);
    let rect = Rect::from_center_size(body_rect.center(), vec2(frame_size[0] * scale, frame_size[1] * scale));
    paint_browser_frame(ui, rect, texture);
    let page_scroll = browser.frame_slot.page_scroll_state();
    paint_page_scrollbar(ui, rect, page_scroll);
    paint_nested_scrollbars(ui, rect, page_scroll, &browser.frame_slot.nested_scrollbars());
    let native_select_menu = show_native_select(ui, browser, state, rect, frame_size);

    BodyOutput {
        image_rect: Some(rect),
        native_select_menu,
        frame_size: Some(frame_size),
        viewport_size: Some(viewport_size),
        pointer_target,
        retry_clicked: false,
        body_clicked,
        keyboard_focus_id,
    }
}

fn show_native_select(
    ui: &mut Ui,
    browser: &BrowserPanelState,
    state: &mut BrowserUiState,
    rect: Rect,
    frame_size: [f32; 2],
) -> Option<Rect> {
    let popup = browser.frame_slot.native_select_popup();
    if popup.is_none() {
        state.select_popup_dismissed = false;
    }
    super::select_popup::sync_ui_state(&mut state.select_popup, popup.as_deref());
    let (Some(popup), Some(open)) = (popup.as_deref(), state.select_popup.as_mut()) else {
        return None;
    };
    super::select_popup::show(ui, browser, rect, frame_size, popup, open).map(|layout| layout.menu)
}

pub(super) fn route_zoom(
    ui: &Ui,
    browser: &BrowserPanelState,
    state: &mut BrowserUiState,
    body: &BodyOutput,
    fullscreen: bool,
) {
    if resolve_zoom_owner(ui, browser, body.native_select_menu, fullscreen) && body.native_select_menu.is_some() {
        browser.send(horizon_core::browser::BrowserCommand::NativeSelectDismiss);
        state.select_popup_dismissed = true;
    }
    // Chrome and placeholders use the same body ownership as the canvas.
    apply_zoom_gesture(ui, browser, state, crate::panel_zoom::owns_gesture(ui));
}

// egui layout sizes are finite and non-negative.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn rounded_viewport(size: egui::Vec2) -> (u32, u32) {
    (size.x.round() as u32, size.y.round() as u32)
}

fn host_viewport(browser: &BrowserPanelState, available: egui::Vec2, max_texture_side: usize) -> (u32, u32) {
    let limit = u32::try_from(max_texture_side.max(1))
        .unwrap_or(u32::MAX)
        .max(MIN_STABLE_VIEWPORT_SIDE);
    let (mut width, mut height) = browser.requested_viewport(rounded_viewport(available));
    width = width.min(limit);
    height = height.min(limit);
    if u64::from(width) * u64::from(height) > u64::from(MAX_FRAME_PIXELS) {
        if width >= height {
            width = MAX_FRAME_PIXELS / height.max(1);
        } else {
            height = MAX_FRAME_PIXELS / width.max(1);
        }
    }
    browser.requested_viewport((width, height))
}

/// Compute the unzoomed host viewport for `SetViewport`, and clamp UI-selected
/// page zoom percentages into the panel's texture and pixel budget.
fn sync_viewport_size(
    ui: &Ui,
    browser: &BrowserPanelState,
    state: &mut BrowserUiState,
    available: egui::Vec2,
) -> (u32, u32) {
    let max_texture_side = ui.ctx().input(|input| input.max_texture_side);
    let viewport = host_viewport(browser, available, max_texture_side);
    if super::supports_panel_zoom(browser) {
        let effective = if state.zoom.is_ui_owned() {
            effective_zoom_percent_for_ui(viewport, state.zoom.requested_percent(), max_texture_side)
        } else {
            effective_zoom_percent_for_engine(viewport, state.zoom.requested_percent(), max_texture_side)
        };
        if state.zoom.set_effective_percent(effective) {
            // The toolbar already painted the previous scale before laying out the body.
            ui.ctx().request_repaint();
        }
    }
    viewport
}

/// An oversized body may need a smaller frame than even the maximum page zoom
/// permits. Keep the frame budget and letterbox the remaining space instead of
/// magnifying beyond 500%. Fixed viewports still fit normally.
fn frame_scale(available: egui::Vec2, frame_size: egui::Vec2, responsive: bool) -> f32 {
    let fitted = (available.x / frame_size.x).min(available.y / frame_size.y);
    if responsive {
        fitted.min(MAX_BROWSER_FRAME_SCALE)
    } else {
        fitted
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn effective_zoom_percent_for_ui(host: (u32, u32), requested_percent: u32, max_texture_side: usize) -> u32 {
    let max_side = u32::try_from(max_texture_side.max(1))
        .unwrap_or(u32::MAX)
        .clamp(MIN_STABLE_VIEWPORT_SIDE, 8000);
    let area = f64::from(host.0) * f64::from(host.1);
    let floor = (f64::from(host.0) / f64::from(max_side))
        .max(f64::from(host.1) / f64::from(max_side))
        .max((area / f64::from(MAX_FRAME_PIXELS)).sqrt())
        .max(f64::from(crate::panel_zoom::MIN_ZOOM));
    let mut min_percent = ((floor * 100.0).ceil() as u32).clamp(MIN_ZOOM_PERCENT, MAX_ZOOM_PERCENT);
    while min_percent < DEFAULT_ZOOM_PERCENT {
        let [w, h] = zoomed_viewport([host.0, host.1], min_percent);
        if w <= max_side && h <= max_side && u64::from(w) * u64::from(h) <= u64::from(MAX_FRAME_PIXELS) {
            break;
        }
        min_percent += 1;
    }
    let max_target = requested_percent.clamp(400, MAX_ZOOM_PERCENT);
    let ceiling = (f64::from(host.0.min(host.1)) / f64::from(MIN_STABLE_VIEWPORT_SIDE)).max(floor);
    let mut max_percent = ((ceiling * 100.0).floor() as u32).clamp(min_percent, max_target);
    if host.0 >= MIN_STABLE_VIEWPORT_SIDE && host.1 >= MIN_STABLE_VIEWPORT_SIDE {
        while max_percent > min_percent {
            let [w, h] = zoomed_viewport([host.0, host.1], max_percent);
            if w >= MIN_STABLE_VIEWPORT_SIDE && h >= MIN_STABLE_VIEWPORT_SIDE {
                break;
            }
            max_percent -= 1;
        }
    }
    requested_percent.clamp(min_percent, max_percent)
}

fn effective_zoom_percent_for_engine(host: (u32, u32), requested_percent: u32, max_texture_side: usize) -> u32 {
    let max_side = u32::try_from(max_texture_side.max(1))
        .unwrap_or(u32::MAX)
        .clamp(MIN_STABLE_VIEWPORT_SIDE, 8000);
    let mut percent = requested_percent.clamp(MIN_ZOOM_PERCENT, MAX_ZOOM_PERCENT);
    while percent < DEFAULT_ZOOM_PERCENT {
        let [w, h] = zoomed_viewport([host.0, host.1], percent);
        if w <= max_side && h <= max_side {
            break;
        }
        percent += 1;
    }
    percent
}

/// Finish routing with the menu actually painted, after variable-height chrome
/// and current frame fitting have established its geometry.
pub(super) fn resolve_zoom_owner(ui: &Ui, browser: &BrowserPanelState, menu: Option<Rect>, fullscreen: bool) -> bool {
    let contains_pointer =
        menu.is_some_and(|rect| crate::panel_zoom::local_pointer(ui).is_some_and(|point| rect.contains(point)));
    let canvas_fallback =
        !fullscreen && !super::supports_panel_zoom(browser) && crate::panel_zoom::is_native_pinch(ui.ctx());
    crate::panel_zoom::resolve_content_owner(ui, contains_pointer, canvas_fallback)
}

pub(super) fn apply_zoom_gesture(ui: &Ui, browser: &BrowserPanelState, state: &mut BrowserUiState, hovered: bool) {
    if !super::supports_panel_zoom(browser) {
        return;
    }
    let Some(delta) = crate::panel_zoom::gesture_delta(ui, hovered) else {
        return;
    };
    // Act on the scale actually on screen. A selection a resource limit had
    // to cap is kept only while the gesture pushes further past that cap, so
    // coming back toward the usable range responds immediately instead of
    // walking a hidden value.
    #[allow(clippy::cast_precision_loss)]
    let requested = state.zoom.requested_percent() as f32 / 100.0;
    #[allow(clippy::cast_precision_loss)]
    let effective = state.zoom.effective_percent() as f32 / 100.0;
    let pushes_past_cap = (requested > effective && delta > 1.0) || (requested < effective && delta < 1.0);
    let base = if pushes_past_cap { requested } else { effective };
    if (delta < 1.0 && base <= crate::panel_zoom::MIN_ZOOM) || (delta > 1.0 && base >= crate::panel_zoom::MAX_ZOOM) {
        return;
    }
    let max_target = state.zoom.requested_percent().clamp(400, MAX_ZOOM_PERCENT);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let target_percent = ((base * delta * 100.0).round() as u32).clamp(MIN_ZOOM_PERCENT, max_target);
    if target_percent == state.zoom.requested_percent() {
        return;
    }
    if state.zoom.select_ui(target_percent) {
        // This frame already laid the body out at the previous scale, and a static
        // page produces no frames of its own: ask for the one that sends `SetZoom`.
        ui.ctx().request_repaint();
    }
}

fn paint_browser_frame(ui: &Ui, rect: Rect, texture: &egui::TextureHandle) {
    ui.painter().add(egui::epaint::Shape::Rect(egui::epaint::RectShape {
        rect,
        corner_radius: CornerRadius::ZERO,
        fill: Color32::WHITE,
        stroke: egui::Stroke::default(),
        stroke_kind: StrokeKind::Inside,
        round_to_pixels: None,
        blur_width: 0.0,
        brush: Some(Arc::new(egui::epaint::Brush {
            fill_texture_id: texture.id(),
            uv: Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
        })),
        angle: 0.0,
    }));
}

fn paint_page_scrollbar(ui: &Ui, image_rect: Rect, state: Option<PageScrollState>) {
    let Some((track, thumb)) = state.and_then(|state| vertical_scrollbar_geometry(image_rect, state)) else {
        return;
    };
    paint_scrollbar(&ui.painter_at(image_rect), track, thumb);
}

fn paint_nested_scrollbars(ui: &Ui, image_rect: Rect, page: Option<PageScrollState>, bars: &[NestedScrollbar]) {
    let Some(page) = page.filter(|page| !bars.is_empty() && page.is_valid()) else {
        return;
    };
    let painter = ui.painter_at(image_rect);
    for bar in bars {
        if let Some((track, thumb, visible)) = nested_scrollbar_geometry(image_rect, page, *bar) {
            paint_scrollbar(&painter.with_clip_rect(visible), track, thumb);
        }
    }
}

fn paint_scrollbar(painter: &egui::Painter, track: Rect, thumb: Rect) {
    painter.rect_filled(
        track,
        CornerRadius::ZERO,
        crate::theme::alpha(crate::theme::PANEL_BG_ALT(), 230),
    );
    painter.rect_filled(thumb_fill(thumb), CornerRadius::same(4), crate::theme::ACCENT());
}

/// Inset the thumb inside its track without collapsing it in narrow gutters.
fn thumb_fill(thumb: Rect) -> Rect {
    thumb.shrink2(vec2((thumb.width() / 4.0).min(2.0), (thumb.height() / 4.0).min(2.0)))
}

/// Map a nested container's CSS-pixel track, thumb and visible span onto the
/// letterboxed frame.
fn nested_scrollbar_geometry(
    image_rect: Rect,
    page: PageScrollState,
    bar: NestedScrollbar,
) -> Option<(Rect, Rect, Rect)> {
    let (thumb_y, thumb_height) = bar.thumb()?;
    let scale = vec2(
        image_rect.width() / page.viewport_width,
        image_rect.height() / page.viewport_height,
    );
    let track = Rect::from_min_size(
        image_rect.min + vec2(bar.track_x * scale.x, bar.track_y * scale.y),
        vec2(bar.track_width * scale.x, bar.track_height * scale.y),
    );
    let thumb = Rect::from_min_size(
        pos2(track.left(), track.top() + thumb_y * scale.y),
        vec2(track.width(), thumb_height * scale.y),
    );
    let visible = Rect::from_x_y_ranges(
        track.x_range(),
        image_rect.top() + bar.visible_top * scale.y..=image_rect.top() + bar.visible_bottom * scale.y,
    );
    Some((track, thumb, visible))
}

fn vertical_scrollbar_geometry(image_rect: Rect, state: PageScrollState) -> Option<(Rect, Rect)> {
    let overlay = state.vertical_overlay()?;
    if state.viewport_width <= f32::EPSILON || state.viewport_height <= f32::EPSILON {
        return None;
    }
    let scale_x = image_rect.width() / state.viewport_width;
    let scale_y = image_rect.height() / state.viewport_height;
    let track_width = (overlay.track_width * scale_x).min(image_rect.width());
    let track = Rect::from_min_max(
        pos2(image_rect.right() - track_width, image_rect.top()),
        image_rect.right_bottom(),
    );
    let thumb_height = (overlay.thumb_height * scale_y).clamp(0.0, track.height());
    let thumb_top = track.top() + (overlay.thumb_y * scale_y);
    let thumb = Rect::from_min_max(
        pos2(track.left(), thumb_top),
        pos2(track.right(), (thumb_top + thumb_height).min(track.bottom())),
    );
    Some((track, thumb))
}

fn placeholder(
    ui: &mut Ui,
    _panel_id: horizon_core::PanelId,
    browser: &mut BrowserPanelState,
    available: Rect,
    interactive: bool,
) -> bool {
    let mirror_offline = browser.is_sync_mirror() && !browser.is_sync_mirror_online();
    let message = if mirror_offline {
        MIRROR_OFFLINE_PLACEHOLDER.to_string()
    } else {
        match &browser.status {
            BrowserStatus::Starting => "Starting browser…".to_string(),
            BrowserStatus::Ready => "Waiting for frames…".to_string(),
            BrowserStatus::Error { message } => format!("Browser error: {message}"),
            BrowserStatus::Stopped { code } => format!(
                "Browser stopped{}",
                code.map(|c| format!(" (exit {c})")).unwrap_or_default()
            ),
        }
    };
    let message_color = if mirror_offline {
        crate::theme::PALETTE_YELLOW()
    } else {
        crate::theme::FG_DIM()
    };
    let mut retry_clicked = false;
    ui.vertical_centered(|ui| {
        ui.add_space(((available.height() - 90.0).max(0.0)) / 2.0);
        ui.label(egui::RichText::new(message).color(message_color));
        if let Some(note) = browser.remote_status.as_deref() {
            ui.add_space(6.0);
            ui.label(egui::RichText::new(note).color(crate::theme::FG_SOFT()).size(12.5));
        }
        if !browser.status.is_alive() {
            ui.add_space(12.0);
            let can_retry = browser.can_retry();
            let retry_ready = can_retry && browser.retry_ready();
            let response = ui
                .add_enabled(interactive && retry_ready, egui::Button::new("Retry"))
                .on_hover_text(if !interactive {
                    "Browser controls are unavailable in this view"
                } else if !can_retry {
                    "This remote session ended with a previous run; create the panel again"
                } else if retry_ready {
                    "Restart the browser"
                } else {
                    "Waiting for the previous browser to finish shutting down"
                });
            if response.clicked() {
                retry_clicked = true;
            }
        }
    });
    retry_clicked
}

#[cfg(test)]
mod tests;
