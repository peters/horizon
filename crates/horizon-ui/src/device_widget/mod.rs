//! Native VNC rendering, read-only unless a person turns Interact on; agent
//! device actions stay in the CLI/MCP crate.
mod attended;
mod capture;
mod controls;
mod details;
mod host;
mod keys;
mod mirror;
mod observation;
mod picture;
mod recording;
mod session;

use std::sync::{Arc, Weak};
use std::time::Duration;

use appctl_vnc::{Frame, InputState, ViewOptions};
use egui::{ColorImage, Context, TextureHandle, TextureOptions, Ui};
use horizon_core::{
    DeviceInput, DevicePanelState, DeviceSessionBridge, browser::manifest::device::DeviceServerDetails,
};

use crate::panel_zoom::{self, PanelZoom};
use picture::present_image;
pub(crate) use recording::clear_recordings;
use session::{Session, Status};

const IMAGE_SCROLL_ID: &str = "device_image";

/// How often a connected viewer that is not drawn (off canvas, hidden, behind
/// a fullscreen panel) still uploads the latest received frame. Uploads keep
/// `frame_sequence` and the retained texture current for a person who comes
/// back and for agents reading evidence, without moving anyone's camera and
/// without repainting at the stream rate.
pub(super) const BACKGROUND_UPLOAD_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(crate) struct DeviceUiState {
    recording: recording::Recording,
    pub(crate) screenshots: crate::screenshot::Screenshots,
    pub(crate) owner: Option<String>,
    pub(crate) host: host::HostState,
    image: ImageDisplay,
    /// A real image was presented during this viewer's lifetime. Reconnecting
    /// resets transport evidence, but must not grant another canvas takeover.
    presented_once: bool,
    initialized: bool,
    rendered: bool,
    previous_rendered: bool,
    connection_generation: u64,
    /// RAII guard for the panel's off-UI-thread bridge, declared before
    /// `session` so drop detaches the live source before joining the worker.
    bridge: Option<BridgeGuard>,
    session: Option<Session>,
    attended: Option<horizon_core::DirectDesktop>,
    pub(crate) local_video: Option<horizon_core::LocalDirectVideo>,
    local_viewer: Option<horizon_core::LocalDirectDesktop>,
    local_view_failed: bool,
    /// The person asked for the picture in this window before the desktop was ready.
    pub(crate) open_when_ready: bool,
    /// Last `sync_demanded_fps` value applied to `session` (`0` = no watcher).
    applied_sync_demanded_fps: u32,
    /// Last full desktop from the worker. View controls crop/scale this locally.
    source: Option<ColorImage>,
    texture: Option<TextureHandle>,
    presented_options: Option<ViewOptions>,
    /// Scroll offset a pointer-anchored zoom asks for on the next frame.
    pending_scroll: Option<egui::Vec2>,
    /// Anchor captured when the current gesture was claimed. egui keeps
    /// smoothing a gesture after the pointer has moved on, so recomputing the
    /// anchor from a pointer that has left the image would make it jump.
    zoom_anchor: Option<ZoomAnchor>,
    /// Anchors and pending offsets belong to this viewport and rendering layer.
    zoom_layer: Option<(egui::ViewportId, egui::Id)>,
    image_body: Option<egui::Rect>,
    status: Status,
    server: DeviceServerDetails,
    native_labels: details::NativeLabels,
    watched_by: details::WatchedByLabel,
    desktop: Option<[usize; 2]>,
    /// What is shown is one flat colour: nothing is open on the desktop yet.
    empty_desktop: bool,
    controls: controls::Controls,
    /// A person's choice for this session only; never persisted, never set by agents.
    interact: bool,
    input: InputState,
    /// The image had keyboard focus last frame, so a loss must release keys.
    captured: bool,
    /// Where the pointer last was, in global coordinates, carried across
    /// frames so each wheel event is routed by the position it happened at.
    pointer_global: Option<egui::Pos2>,
    /// Sequence number of the last uploaded mirrored frame from `DeviceFrameSlot`.
    mirror_frame_seq: u64,
    /// Cached synced mirror handle so `finish_frame` can release held inputs
    /// when a mirrored panel is hidden, culled, or covered.
    mirror_handle: Option<horizon_core::SyncDeviceMirrorHandle>,
    /// Pointer button mask currently held on a synced mirror panel.
    mirror_buttons: u8,
    /// Last local pointer position sent to a synced mirror panel, for move dedup.
    mirror_last_local: Option<egui::Pos2>,
    /// Last normalized pointer position sent to a synced mirror panel.
    mirror_last_norm: Option<[f32; 2]>,
    /// Accumulated wheel points awaiting whole scroll notches on a synced mirror.
    mirror_scroll_rem: [f32; 2],
}

/// RAII guard that detaches a live VNC source from [`DeviceSessionBridge`] on drop.
struct BridgeGuard(Weak<DeviceSessionBridge>);

impl Drop for BridgeGuard {
    fn drop(&mut self) {
        if let Some(bridge) = self.0.upgrade() {
            bridge.detach_live_source();
        }
    }
}

/// The pixel a gesture holds in place, in the panel's layer coordinates.
#[derive(Clone, Copy)]
struct ZoomAnchor {
    captured_at: f64,
    native_pinch: bool,
    /// The wheel gesture it was captured in; a new one re-anchors.
    generation: u64,
    pointer: egui::Pos2,
    /// Pixel of the displayed image under the pointer when the gesture started.
    content: egui::Vec2,
}

/// What `show_image` painted this frame, in the panel's layer coordinates.
#[derive(Clone, Copy)]
struct ImageView {
    scale: f32,
    image_rect: egui::Rect,
    body: egui::Rect,
}

#[derive(Default)]
struct ImageDisplay {
    sequence: u64,
    received_sequence: u64,
    displayed: bool,
    previous_displayed: bool,
    /// This connection has uploaded a frame. A retained texture is not evidence.
    received: bool,
    last_uploaded: Option<std::time::Instant>,
    last_displayed: Option<std::time::Instant>,
}

impl DeviceUiState {
    fn set_native_metadata(&mut self, metadata: horizon_core::browser::manifest::device::NativeSessionMetadata) {
        self.native_labels = details::NativeLabels::new(&metadata);
        self.server.native_session = Some(metadata);
    }

    pub(crate) fn screenshot_image(&mut self) -> Result<ColorImage, String> {
        self.current_desktop()
            .map(|frame| picture::color_image(Arc::unwrap_or_clone(frame)))
    }

    /// The full desktop of a connected session, for a screenshot or a recording.
    fn current_desktop(&mut self) -> Result<Arc<Frame>, String> {
        if let Some(observation) = self.session.as_ref().map(Session::observation) {
            if let Some(status) = observation.status {
                self.status = status;
            }
            self.image.received_sequence = observation.received_frame_sequence;
        }
        if !matches!(self.status, Status::Connected) {
            return Err("Device viewer is not connected".into());
        }
        self.session
            .as_ref()
            .and_then(Session::latest_frame)
            .ok_or_else(|| "Device viewer has not received a desktop frame".into())
    }

    /// Connected, and this session already has a desktop. Status becomes
    /// Connected before that frame, and copy or record cannot succeed until it arrives.
    fn has_current_desktop_frame(&self) -> bool {
        matches!(self.status, Status::Connected) && self.session.as_ref().is_some_and(Session::has_latest_full)
    }

    #[cfg(test)]
    pub(crate) fn zoom_factor(&self) -> f32 {
        self.controls.zoom.unwrap_or_default().factor()
    }

    pub(crate) fn presented_once(&self) -> bool {
        self.presented_once
    }

    pub(crate) fn was_rendered(&self) -> bool {
        self.rendered
    }

    pub(crate) fn keyboard_captured(&self) -> bool {
        self.captured
    }

    pub(crate) fn sync_framebuffer_size(&self) -> Option<(u32, u32)> {
        let [width, height] = self.desktop.or(self.server.desktop_size)?;
        Some((u32::try_from(width).ok()?, u32::try_from(height).ok()?))
    }

    pub(crate) fn sync_connected(&self) -> bool {
        self.attended.as_ref().map_or_else(
            || matches!(self.status, Status::Connected),
            horizon_core::DirectDesktop::connected,
        )
    }

    pub(crate) fn set_home_mirror_picture(&mut self, picture: Option<&horizon_core::sync::HomeDevicePicture>) {
        self.watched_by.update(picture);
    }

    pub(crate) fn sync_desktop_name(&self) -> Option<&str> {
        self.server.name.as_deref()
    }

    /// The last completed, non-discarded pass of this viewer's own viewport
    /// painted it after reveal `request` (or a later one) reached the canvas.
    pub(crate) fn displayed_since_reveal(&self, request: u64) -> bool {
        self.image.previous_displayed
            && !self.host.last_pass_discarded()
            && self
                .host
                .applied_at(request)
                .zip(self.image.last_displayed)
                .is_some_and(|(applied, displayed)| displayed >= applied)
    }

    pub(crate) fn begin_frame(&mut self) {
        self.host.begin_frame();
        self.commit_pass();
        self.image.displayed = false;
        self.rendered = false;
    }

    pub(crate) fn finish_frame(&mut self, ctx: &Context) {
        self.sync_demanded_source_rate();
        // A viewer that was not drawn this frame (hidden, collapsed, closed
        // workspace, another panel fullscreen) cannot see a release, so let go
        // of everything now rather than leave a key or button held remotely.
        if !self.rendered {
            if self.local_viewer.is_some() {
                self.close_here();
            }
            if let Some(mirror) = self.mirror_handle.take() {
                self.release_mirror_input(&mirror);
            }
            self.release_input();
            self.upload_in_background(ctx);
        }
        if let Some(session) = &self.session {
            session.set_visible(self.rendered);
        }
        // Observations between passes (request pump, held reveals) describe
        // this completed pass rather than the one before it.
        self.commit_pass();
    }

    fn effective_view_options(&self, demanded_fps: u32) -> ViewOptions {
        ViewOptions {
            max_fps: session::effective_source_fps(self.controls.options.max_fps, demanded_fps),
            ..self.controls.options
        }
    }

    /// Absorb any pending session status change without converting or uploading
    /// an image, and detach the sync bridge when the session ends.
    ///
    /// Costs one lock and `Option::take` when no status change is waiting, so
    /// it is safe to call from `logic_pass` and the headless tick loop.
    pub(crate) fn sync_session_status(&mut self) -> bool {
        if self.attended.is_some() {
            return self.sync_attended_status();
        }
        let Some(session) = self.session.as_ref() else {
            return false;
        };
        let observation = session.observation();
        self.image.received_sequence = observation.received_frame_sequence;
        let Some(status) = observation.status else {
            if matches!(self.status, Status::Disconnected { .. } | Status::Stopped) {
                self.detach_bridge();
            }
            return false;
        };
        let disconnected = matches!(status, Status::Disconnected { .. } | Status::Stopped);
        let details = session.take_server_details();
        if let Some(metadata) = details.native_session {
            self.set_native_metadata(metadata);
        }
        if let Some(name) = details.name {
            self.server.name = Some(name);
        }
        if let Some(size) = details.desktop_size {
            self.desktop = Some(size);
            self.server.desktop_size = Some(size);
        }
        let changed = self.status != status;
        self.status = status;
        if disconnected {
            self.detach_bridge();
        }
        changed
    }

    /// Apply any change in the sync watcher's demanded frame rate to the live VNC session.
    ///
    /// Costs one atomic load when unchanged, so it is safe to call from `show`,
    /// `finish_frame`, `logic_pass`, and the headless tick loop.
    pub(crate) fn sync_demanded_source_rate(&mut self) {
        let Some(session) = &self.session else {
            self.applied_sync_demanded_fps = 0;
            return;
        };
        let demanded = self
            .bridge
            .as_ref()
            .and_then(|guard| guard.0.upgrade())
            .map_or(0, |bridge| bridge.sync_demanded_fps());
        if demanded == self.applied_sync_demanded_fps {
            return;
        }
        self.applied_sync_demanded_fps = demanded;
        session.set_own_options(self.controls.options, demanded);
    }

    /// An undrawn viewer stays live: its evidence and texture follow the
    /// stream at a bounded cadence, independent of how often the host paints.
    fn upload_in_background(&mut self, ctx: &Context) {
        let Some(session) = &self.session else {
            return;
        };
        if !session.pending_in_background(ctx.viewport_id()) {
            return;
        }
        let since_upload = self.image.last_uploaded.map(|uploaded| uploaded.elapsed());
        match since_upload {
            // A frame that arrived just after the last upload must not wait
            // for an unrelated repaint, or a stream that then goes static
            // would leave it unconsumed.
            Some(elapsed) if elapsed < BACKGROUND_UPLOAD_INTERVAL => {
                ctx.request_repaint_after(BACKGROUND_UPLOAD_INTERVAL.saturating_sub(elapsed));
            }
            _ => self.absorb_updates(ctx),
        }
    }

    fn absorb_updates(&mut self, ctx: &Context) {
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let updates = session.take_updates(ctx.viewport_id());
        let disconnected = matches!(updates.status, Some(Status::Disconnected { .. } | Status::Stopped));
        let full = disconnected.then(|| session.latest_full()).flatten();
        self.image.received_sequence = updates.received_frame_sequence;
        if let Some(desktop) = updates.desktop {
            self.desktop = Some(desktop);
            self.server.desktop_size = Some(desktop);
        }
        if let Some(metadata) = updates.native_session {
            self.set_native_metadata(metadata);
        }
        if let Some(name) = updates.server_name {
            self.server.name = Some(name);
        }
        if let Some(status) = updates.status {
            self.status = status;
        }
        if let Some(image) = updates.image {
            self.apply_worker_image(ctx, image, updates.produced_with);
        }
        if disconnected {
            self.detach_bridge();
        }
        if let Some(full) = full {
            self.desktop = Some(full.resolution());
            self.source = Some(full);
            self.presented_options = None;
        }
    }

    /// A pass its viewport discarded was never presented, so it cannot be
    /// display evidence for inspection or a held reveal.
    fn commit_pass(&mut self) {
        self.image.previous_displayed = self.image.displayed && !self.host.last_pass_discarded();
        self.presented_once |= self.image.previous_displayed;
        self.previous_rendered = self.rendered;
    }

    #[cfg(test)]
    pub(crate) fn show(&mut self, ui: &mut Ui, device: &DevicePanelState, interactive: bool) {
        self.show_with_pointer_interactive(ui, device, interactive, interactive);
    }

    pub(crate) fn show_with_pointer_interactive(
        &mut self,
        ui: &mut Ui,
        device: &DevicePanelState,
        interactive: bool,
        pointer_interactive: bool,
    ) {
        self.rendered = true;
        if device.is_shared_desktop() {
            self.show_attended(ui, device, interactive, pointer_interactive);
            return;
        }
        if let Some(mirror) = device.sync_mirror() {
            self.show_sync_mirror(ui, device, mirror, interactive, pointer_interactive);
            return;
        }
        let zoom_layer = (ui.ctx().viewport_id(), ui.layer_id().id);
        if self.zoom_layer.is_some_and(|layer| layer != zoom_layer) {
            self.pending_scroll = None;
            self.zoom_anchor = None;
        }
        self.zoom_layer = Some(zoom_layer);
        if device.input == DeviceInput::ViewOnly && self.interact {
            self.interact = false;
            self.release_input();
        }
        if !self.initialized {
            self.initialized = true;
            if device.connect_on_start {
                self.reconnect(ui.ctx(), device);
            }
        }
        self.absorb_updates(ui.ctx());
        let mut screenshots = std::mem::take(&mut self.screenshots);
        let zoom_changed = ui
            .horizontal_wrapped(|ui| {
                screenshots.copy_button(ui, interactive && self.has_current_desktop_frame(), || {
                    self.screenshot_image()
                });
                self.recording_controls(ui, interactive);
                self.controls.zoom_dropdown(ui, interactive)
            })
            .inner;
        self.screenshots = screenshots;
        if zoom_changed {
            // A chosen scale starts fresh, including stored pan and momentum.
            self.pending_scroll = None;
            self.zoom_anchor = None;
            egui::scroll_area::State::default()
                .store(ui.ctx(), ui.make_persistent_id(egui::IdSalt::new(IMAGE_SCROLL_ID)));
        }
        if self.desktop.is_none()
            && let Some(source) = &self.source
        {
            self.desktop = Some(source.resolution());
        }
        if details::header(
            ui,
            device,
            &self.server,
            &self.native_labels,
            &self.status,
            interactive,
            self.interact,
        ) {
            self.reconnect(ui.ctx(), device);
        }
        ui.add_enabled_ui(interactive, |ui| {
            details::show(
                ui,
                device,
                &self.server,
                matches!(self.status, Status::Connected),
                self.watched_by.text(),
            );
        });
        let previous = self.controls.options;
        let changed = ui
            .add_enabled_ui(interactive, |ui| {
                self.controls
                    .show(ui, self.desktop, self.texture.as_ref().map(TextureHandle::resolution))
            })
            .inner;
        if changed && self.apply_view_options(previous) {
            ui.ctx().request_repaint();
        }
        self.sync_demanded_source_rate();
        ui.add_enabled_ui(interactive, |ui| self.interact_toggle(ui, device.input));
        self.refresh_presentation(ui.ctx());
        ui.separator();
        if self.texture.is_none() {
            ui.label("The device desktop appears here after connection.");
        }
        let interact = self.interact && interactive;
        let view = self.show_image(ui, interact, pointer_interactive);
        if pointer_interactive {
            self.handle_zoom_gesture(ui, view);
        }
    }

    /// Paint the presented desktop at the selected scale. Returns what was
    /// painted, which a pointer-anchored zoom needs.
    fn show_image(&mut self, ui: &mut Ui, interact: bool, pointer_interactive: bool) -> Option<ImageView> {
        let body = ui.available_rect_before_wrap();
        if self.image_body.is_some_and(|previous| previous != body) {
            self.pending_scroll = None;
            self.zoom_anchor = None;
        }
        self.image_body = Some(body);
        let texture = self.texture.as_ref()?;
        let size = texture.resolution_vec2();
        let available = body.size().max(egui::Vec2::ZERO);
        // Fit letterboxes the whole image; a zoom paints the presented pixels
        // at that scale and scrolls for whatever no longer fits.
        let scale = self
            .controls
            .zoom
            .map_or_else(|| (available.x / size.x).min(available.y / size.y), PanelZoom::factor);
        let (image_visible, response, visible_rect) = if self.controls.zoom.is_some() {
            let mut area = egui::ScrollArea::both()
                .id_salt(IMAGE_SCROLL_ID)
                .auto_shrink([false, false])
                .scroll_source(egui::scroll_area::ScrollSource {
                    scroll_bar: pointer_interactive,
                    drag: egui::scroll_area::DragScroll::Never,
                    mouse_wheel: pointer_interactive && !interact,
                });
            if let Some(offset) = self.pending_scroll.take() {
                area = area.scroll_offset(offset);
            }
            let output = area.show(ui, |ui| {
                centered_image(ui, texture, size * scale, interact && pointer_interactive)
            });
            let (visible, response) = output.inner;
            let clipped = response.rect.intersect(output.inner_rect).intersect(ui.clip_rect());
            (visible, response, clipped)
        } else {
            self.pending_scroll = None;
            let (visible, response) = visible_image(ui, texture, size * scale, interact && pointer_interactive);
            let clipped = response.rect.intersect(ui.clip_rect());
            (visible, response, clipped)
        };
        if self.empty_desktop && image_visible && matches!(self.status, Status::Connected) {
            paint_empty_hint(ui, visible_rect);
        }
        self.image.displayed = image_visible && self.image.received && matches!(self.status, Status::Connected);
        if self.image.displayed {
            self.image.last_displayed = Some(std::time::Instant::now());
        }
        // Only a visible image takes input: a clipped or off-canvas one
        // releases everything, as a hidden viewer does.
        if interact && image_visible && matches!(self.status, Status::Connected) {
            self.forward_input(ui, &response, visible_rect, pointer_interactive);
        } else {
            self.release_input();
        }
        Some(ImageView {
            scale,
            image_rect: response.rect,
            body,
        })
    }

    /// Pinch, or wheel with the zoom modifier, anywhere over this panel. The
    /// scale still changes before any desktop has arrived; only the
    /// pointer-anchored scroll needs a painted image.
    fn handle_zoom_gesture(&mut self, ui: &Ui, view: Option<ImageView>) {
        let Some(delta) = panel_zoom::gesture_delta(ui, panel_zoom::owns_gesture(ui)) else {
            return;
        };
        // Samples against a scale limit still belong to this gesture, so its
        // anchor must stay fresh until the user reverses or stops.
        self.refresh_zoom_anchor(ui, view);
        // Start from the scale actually on screen, which for `Fit` can sit
        // outside the supported range.
        let displayed = view.map_or_else(|| self.controls.zoom.unwrap_or_default().factor(), |view| view.scale);
        let Some(next) = panel_zoom::gesture_target(displayed, delta) else {
            return;
        };
        if let (Some(anchor), Some(view)) = (self.zoom_anchor, view) {
            self.pending_scroll =
                Some((anchor.content * next.factor() - (anchor.pointer - view.body.min)).max(egui::Vec2::ZERO));
        }
        self.controls.zoom = Some(next);
        ui.ctx().request_repaint();
    }

    /// Hold one displayed pixel in place for the whole gesture. The anchor is
    /// captured where the gesture started and reused while it lasts, so the
    /// smoothed tail of a gesture whose pointer has left the image cannot
    /// drag the view somewhere else.
    fn refresh_zoom_anchor(&mut self, ui: &Ui, view: Option<ImageView>) {
        let Some(view) = view else {
            return;
        };
        let now = ui.input(|input| input.time);
        let native_pinch = panel_zoom::is_native_pinch(ui.ctx());
        let generation = panel_zoom::gesture_generation(ui.ctx());
        let anchor = self
            .zoom_anchor
            .filter(|anchor| {
                anchor.native_pinch == native_pinch
                    && anchor.generation == generation
                    && now - anchor.captured_at <= panel_zoom::GESTURE_IDLE_SECONDS
            })
            .or_else(|| {
                let pointer = panel_zoom::local_pointer(ui)?;
                // A degenerate layout has no image pixel to anchor on; the new
                // scale still applies.
                (view.scale.is_finite() && view.scale > 0.0 && view.body.contains(pointer)).then(|| ZoomAnchor {
                    captured_at: now,
                    native_pinch,
                    generation,
                    pointer,
                    content: (pointer - view.image_rect.min) / view.scale,
                })
            });
        self.zoom_anchor = anchor.map(|anchor| ZoomAnchor {
            captured_at: now,
            ..anchor
        });
    }

    #[cfg(test)]
    fn set_source(&mut self, ctx: &Context, image: ColorImage) {
        self.desktop = Some(image.resolution());
        self.source = Some(image);
        self.presented_options = None;
        if self.refresh_presentation(ctx) {
            self.record_received_frame();
        }
    }

    fn apply_worker_image(&mut self, ctx: &Context, image: ColorImage, produced_with: Option<ViewOptions>) {
        let current = self
            .controls
            .options
            .for_desktop(self.desktop.unwrap_or(image.resolution()));
        if produced_with.is_none_or(|produced| produced.same_presentation(current)) {
            let uploaded = self.upload_displayed(ctx, image);
            self.presented_options = produced_with.or(Some(current));
            if uploaded {
                self.record_received_frame();
            }
            return;
        }
        // Newer pixels can arrive under older crop/limits. Re-present the retained
        // desktop so a later static period cannot keep the stale image.
        let Some(full) = self.session.as_ref().and_then(Session::latest_full) else {
            return;
        };
        self.desktop = Some(full.resolution());
        self.source = Some(full);
        self.presented_options = None;
        if self.refresh_presentation(ctx) {
            self.record_received_frame();
        }
    }

    fn apply_view_options(&mut self, previous: ViewOptions) -> bool {
        let demanded = self
            .bridge
            .as_ref()
            .and_then(|guard| guard.0.upgrade())
            .map_or(0, |bridge| bridge.sync_demanded_fps());
        self.applied_sync_demanded_fps = demanded;
        if let Some(session) = &self.session {
            session.set_own_options(self.controls.options, demanded);
        }
        if previous.same_presentation(self.controls.options) {
            return false;
        }
        self.zoom_anchor = None;
        self.pending_scroll = None;
        if let Some(full) = self.session.as_ref().and_then(Session::latest_full) {
            self.source = Some(full);
        }
        self.presented_options = None;
        true
    }

    fn record_received_frame(&mut self) {
        self.image.received = true;
        self.image.sequence = self.image.sequence.saturating_add(1);
        self.image.last_uploaded = Some(std::time::Instant::now());
    }

    fn refresh_presentation(&mut self, ctx: &Context) -> bool {
        let Some(source) = self.source.as_ref() else {
            return false;
        };
        let options = self.controls.options.for_desktop(source.resolution());
        if self
            .presented_options
            .is_some_and(|presented| presented.same_presentation(options))
        {
            return false;
        }
        match present_image(source, options) {
            Ok(displayed) => {
                self.presented_options = Some(options);
                self.upload_displayed(ctx, displayed)
            }
            Err(error) => {
                self.presented_options = Some(options);
                self.controls.set_error(error.to_string());
                false
            }
        }
    }

    fn upload_displayed(&mut self, ctx: &Context, image: ColorImage) -> bool {
        if self
            .texture
            .as_ref()
            .is_none_or(|texture| texture.resolution() != image.resolution())
        {
            self.zoom_anchor = None;
            self.pending_scroll = None;
        }
        self.empty_desktop = self.local_viewer.is_none() && picture::looks_empty(&image);
        let limit = ctx.input(|input| input.max_texture_side);
        if image.resolution().iter().any(|side| *side == 0 || *side > limit) {
            self.disconnect();
            self.texture = None;
            self.status = Status::disconnected("Desktop exceeds the renderer's texture limit");
            false
        } else if let Some(texture) = &mut self.texture {
            texture.set(image, TextureOptions::LINEAR);
            true
        } else {
            self.texture = Some(ctx.load_texture("device-view", image, TextureOptions::LINEAR));
            true
        }
    }

    /// A connected viewer holding one undelivered frame, without a VNC server.
    #[cfg(test)]
    pub(crate) fn connected_fixture(owner: &str) -> Self {
        let image = ColorImage::filled([4, 4], egui::Color32::GREEN);
        Self {
            owner: Some(owner.into()),
            initialized: true,
            status: Status::Connected,
            session: Some(Session::pending_frame(image.clone(), image, ViewOptions::default())),
            ..Default::default()
        }
    }

    /// A viewer in `Connecting` state attached to `device` with a fixture
    /// session whose pending status is `Connected`.
    #[cfg(test)]
    pub(crate) fn connecting_attached_fixture(device: &DevicePanelState) -> Self {
        let image = ColorImage::filled([4, 4], egui::Color32::GREEN);
        let mut state = Self {
            initialized: true,
            status: Status::Connecting,
            ..Default::default()
        };
        state.attach_session(
            device,
            Session::pending_frame(image.clone(), image, ViewOptions::default()),
        );
        state
    }

    #[cfg(test)]
    pub(crate) fn push_session_disconnected_for_test(&self, message: &str) {
        if let Some(session) = &self.session {
            session.push_status_for_test(Status::disconnected(message));
        }
    }

    #[cfg(test)]
    pub(crate) fn push_session_stopped_for_test(&self) {
        if let Some(session) = &self.session {
            session.push_status_for_test(Status::Stopped);
        }
    }

    #[cfg(test)]
    fn update_texture(&mut self, ctx: &Context, image: ColorImage) {
        self.set_source(ctx, image);
    }

    fn attach_session(&mut self, device: &DevicePanelState, session: Session) {
        self.detach_bridge();
        let (reader, live_check) = session.bridge_hooks();
        let dispatcher = (device.input != DeviceInput::ViewOnly).then(|| session.input_dispatcher());
        let bridge = device.bridge();
        let demanded = bridge.sync_demanded_fps();
        session.set_own_options(self.controls.options, demanded);
        bridge.attach_live_arc_source(reader, live_check);
        bridge.set_input_dispatcher(dispatcher);
        bridge.set_sync_rate_listener(Some(session.rate_listener()));
        let latest_demanded = bridge.sync_demanded_fps();
        if latest_demanded != demanded {
            session.set_own_options(self.controls.options, latest_demanded);
        }
        self.bridge = Some(BridgeGuard(Arc::downgrade(bridge)));
        self.applied_sync_demanded_fps = latest_demanded;
        self.session = Some(session);
    }

    fn detach_bridge(&mut self) {
        self.bridge = None;
        self.applied_sync_demanded_fps = 0;
    }

    pub(crate) fn disconnect(&mut self) {
        if let Some(desktop) = self.attended.take() {
            self.close_here();
            desktop.close();
        }
        self.recording.stop();
        if let Some(full) = self.session.as_ref().and_then(Session::latest_full) {
            self.source = Some(full);
        }
        self.detach_bridge();
        self.session = None;
        self.status = Status::Stopped;
    }

    pub(crate) fn reconnect(&mut self, ctx: &egui::Context, device: &DevicePanelState) {
        if let Some(target) = &device.desktop_target {
            if !self.initialized {
                self.begin_attended(ctx, device, target.clone());
            }
            return;
        }
        self.disconnect();
        self.initialized = true;
        self.connection_generation = self.connection_generation.saturating_add(1);
        self.image = ImageDisplay::default();
        self.empty_desktop = false;
        self.server = DeviceServerDetails::default();
        self.native_labels = details::NativeLabels::default();
        self.input = InputState::default();
        self.captured = false;
        let demanded_fps = device.bridge().sync_demanded_fps();
        match Session::start(
            device,
            ctx.clone(),
            ctx.viewport_id(),
            self.effective_view_options(demanded_fps),
        ) {
            Ok(session) => {
                self.attach_session(device, session);
                self.applied_sync_demanded_fps = demanded_fps;
                self.sync_demanded_source_rate();
                self.status = Status::Connecting;
            }
            Err(error) => self.status = Status::disconnected(error.to_string()),
        }
    }
}

const EMPTY_DESKTOP_HINT: &str = "Nothing is open on this desktop yet. Programs you start on it appear here.";

/// A blank picture reads as a broken connection, so the picture says what it is. Painted over
/// the part of it that is on screen and clipped to it, so nothing around the image moves or is
/// covered, and a large desktop scrolled at a zoomed scale still shows it.
fn paint_empty_hint(ui: &Ui, image: egui::Rect) {
    let visible = image.intersect(ui.clip_rect());
    if !visible.is_positive() {
        return;
    }
    let painter = ui.painter().with_clip_rect(visible);
    let color = egui::Color32::from_gray(210);
    let galley = painter.layout(
        EMPTY_DESKTOP_HINT.to_owned(),
        egui::FontId::proportional(14.0),
        color,
        (visible.width() - 32.0).max(40.0),
    );
    let backing = egui::Rect::from_center_size(visible.center(), galley.size() + egui::vec2(24.0, 14.0));
    painter.rect_filled(backing, 8.0, egui::Color32::from_black_alpha(170));
    painter.galley(backing.center() - galley.size() * 0.5, galley, color);
}

/// Center a scaled image that no longer fills its viewport. A zoom anchor is
/// only reachable while the image overflows — below that there is no scroll
/// range to hold a pixel in place — so the leftover space is split instead of
/// pinning the image to the scroll origin.
fn centered_image(ui: &mut Ui, texture: &TextureHandle, size: egui::Vec2, interact: bool) -> (bool, egui::Response) {
    let slack = ((ui.available_size() - size) * 0.5).max(egui::Vec2::ZERO);
    if slack.y > 0.0 {
        ui.add_space(slack.y);
    }
    if slack.x <= 0.0 {
        return visible_image(ui, texture, size, interact);
    }
    ui.horizontal(|ui| {
        ui.add_space(slack.x);
        visible_image(ui, texture, size, interact)
    })
    .inner
}

fn visible_image(ui: &mut Ui, texture: &TextureHandle, size: egui::Vec2, interact: bool) -> (bool, egui::Response) {
    let sense = if interact {
        egui::Sense::click_and_drag()
    } else {
        egui::Sense::hover()
    };
    let response = ui.add(egui::Image::new(texture).fit_to_exact_size(size).sense(sense));
    let visible = ui.is_rect_visible(response.rect) && response.rect.intersect(ui.clip_rect()).is_positive();
    (visible, response)
}

#[cfg(test)]
mod tests;
