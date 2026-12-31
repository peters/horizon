//! Body of `PanelKind::Browser` panels: chrome strip, live screencast
//! frames, and egui→CDP input routing.
//!
//! Perf notes: the texture is only updated when the frame `seq` changes
//! (screencasts are change-driven, so idle pages cost nothing), and mouse
//! moves are deduplicated to actual movement.

const VIEWPORT_RETRY_INTERVAL_SECONDS: f64 = 0.25;
const MAX_VIEWPORT_CONVERGENCE_RETRIES: u8 = 8;
// Window-manager decoration convergence can leave an otherwise current
// screencast within four physical pixels of the requested content viewport.
// Letterboxing already scales that small skew; larger differences still block
// input and trigger the bounded retry path.
const VIEWPORT_FRAME_TOLERANCE: f32 = 4.0;
// Keep fallback focus recovery beyond the WebDriver HTTP timeout.
const SAFARI_HOST_FOCUS_RECOVERY_SECONDS: f64 = 12.0;

mod chrome;
mod file_chooser;
mod ime;
mod input;
pub(crate) mod mirror_menu;
mod mirror_page_size;
mod orientation;
mod render;
mod review;
pub(crate) mod route_picker;
mod select_popup;
mod teach;

use egui::{Event, Pos2, TextureHandle, Ui};
use horizon_core::browser::{BackendKind, BrowserButton, BrowserCommand, BrowserKey, BrowserModifiers};
use horizon_core::{AppShortcuts, Panel};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// Shared flag read by a browser driver's event waker. Clears on drop so a
/// closed or restarted panel's shutting-down driver thread stops requesting
/// repaints, while keeping `BrowserUiState` free of a direct `Drop` impl so
/// struct-update syntax continues to work.
#[derive(Default)]
struct BrowserDrawnFlag(Arc<AtomicBool>);

impl BrowserDrawnFlag {
    fn set(&self, drawn: bool) {
        self.0.store(drawn, Ordering::Relaxed);
    }

    fn share(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.0)
    }
}

impl Drop for BrowserDrawnFlag {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

/// Per-panel UI state that must survive across frames.
#[allow(clippy::struct_excessive_bools)] // independent per-concern panel flags
#[derive(Default)]
pub struct BrowserUiState {
    pub(crate) screenshots: crate::screenshot::Screenshots,
    /// Backend whose session owns every cache below. A backend switch creates
    /// a new browser at its default viewport, so stale geometry must never
    /// suppress the replacement session's first `SetViewport` command.
    active_backend: Option<BackendKind>,
    texture: Option<TextureHandle>,
    frame_slot_ptr: usize,
    seq: u64,
    /// Last viewport size sent to the active backend (responsive layout and
    /// input geometry follow the panel).
    last_viewport: (u32, u32),
    /// Earliest time a still-mismatched frame may trigger another viewport
    /// command. Protocol success is not visual convergence: browsers can
    /// acknowledge a resize while an older-sized frame remains active.
    viewport_retry_at: f64,
    /// Number of duplicate commands sent for the current target after its
    /// initial resize. This bounds recovery for backends whose window and
    /// content viewport dimensions cannot be made identical.
    viewport_retry_count: u8,
    /// Last mouse position forwarded to the page (movement dedup).
    last_mouse: Option<Pos2>,
    /// Modifier state at the end of the preceding frame. Pointer moves do
    /// not carry their own snapshot, so ordered event replay starts here.
    pointer_modifiers: BrowserModifiers,
    /// Presses captured by this panel (drags must deliver each release even
    /// when it lands outside the rect). Counts are reused on release.
    captured_clicks: [Option<BrowserPointerClick>; 3],
    /// Most recent completed click, used to identify double/triple clicks.
    last_click: Option<BrowserPointerClick>,
    /// Canonical URL bar buffer (follows the panel URL while unfocused).
    url_buffer: String,
    /// Enter submitted in the URL bar; its later key-up must not leak to the
    /// previously focused page element after the text edit drops focus.
    url_submit_enter_pending: bool,
    /// Every key-down delivered to the page, with its layout-resolved text
    /// when present. Tracking non-printable keys too lets focus loss synthesize
    /// every matching key-up instead of leaving Chrome's key state stuck.
    pressed_keys: std::collections::HashMap<BrowserKey, PressedBrowserKey>,
    /// App-owned shortcuts and browser-local reload stay consumed through
    /// their release even if a later frame has different modifier state.
    suppressed_shortcut_keys: std::collections::HashSet<BrowserKey>,
    /// Copy/Cut pseudo-events synthesize a complete CDP key pair; consume a
    /// later native release, but abandon suppression if a new press starts.
    clipboard_release_keys: std::collections::HashSet<BrowserKey>,
    /// A non-empty IME preedit remains active across frames until commit or
    /// dismissal. While active, printable key events must not guess Latin
    /// text ahead of the authoritative IME commit.
    ime_composing: bool,
    /// Escape exits panel fullscreen after the app has already cleared the
    /// fullscreen flag, so remember the preceding frame for input filtering.
    fullscreen_active_last_frame: bool,
    host_focus_requested_at: Option<f64>,
    /// Highlight and typeahead for an open host-owned native `<select>` menu.
    select_popup: Option<select_popup::SelectPopupUi>,
    /// True after a blur dismiss was queued so we do not spam Escape.
    select_popup_dismissed: bool,
    /// Shared page zoom (`SetZoom` + `browser_zoom`).
    zoom: render::BrowserZoomState,
    file_picker: Option<file_chooser::FilePicker>,
    /// View choices of a mirrored panel. They belong to the panel on this
    /// device, not to a browser session, so every reset below keeps them.
    pub(crate) mirror: mirror_menu::MirrorViewState,
    pub(crate) drop_geometry: Option<(egui::Rect, [f32; 2])>,
    /// Shared with the browser driver's event waker so off-screen browsers do
    /// not wake the egui repaint loop on every screencast frame or DOM event.
    drawn_last_frame: BrowserDrawnFlag,
}

impl BrowserUiState {
    pub(crate) fn set_drawn_last_frame(&self, drawn: bool) {
        self.drawn_last_frame.set(drawn);
    }

    pub(crate) fn make_event_waker(&self, ctx: egui::Context) -> horizon_core::browser::BrowserEventWaker {
        let drawn = self.drawn_last_frame.share();
        Arc::new(move || {
            if drawn.load(Ordering::Relaxed) {
                ctx.request_repaint();
            }
        })
    }

    #[cfg(test)]
    #[allow(clippy::cast_precision_loss)]
    pub(crate) const fn zoom_factor(&self) -> f32 {
        self.zoom.requested_percent() as f32 / 100.0
    }

    fn update_drop_geometry(
        &mut self,
        ui: &Ui,
        body: &render::BodyOutput,
        interactive: bool,
        fixed: bool,
        explicit: Option<(u32, u32)>,
    ) {
        self.drop_geometry = if interactive
            && matches!(
                pointer_viewport_state(
                    fixed,
                    body.frame_size,
                    explicit.or(body.viewport_size),
                    explicit.unwrap_or(self.last_viewport)
                ),
                input::PointerViewportState::Ready
            ) {
            let to_global = ui.ctx().layer_transform_to_global(ui.layer_id()).unwrap_or_default();
            body.image_rect.map(|rect| to_global * rect).zip(body.frame_size)
        } else {
            None
        };
    }

    pub(super) fn needs_frame_upload(&self, slot: &Arc<horizon_core::browser::FrameSlot>, seq: u64) -> bool {
        let slot_ptr = Arc::as_ptr(slot) as usize;
        self.frame_slot_ptr != slot_ptr || self.seq != seq
    }

    pub(super) fn note_frame_uploaded(&mut self, slot: &Arc<horizon_core::browser::FrameSlot>, seq: u64) {
        self.frame_slot_ptr = Arc::as_ptr(slot) as usize;
        self.seq = seq;
    }

    pub(crate) fn reset_rendering(&mut self) {
        // Page zoom is a panel preference rather than session state, so Retry
        // preserves it alongside retained screenshot exports.
        *self = Self {
            screenshots: std::mem::take(&mut self.screenshots),
            zoom: self.zoom.preserve_for_replacement_session(),
            mirror: std::mem::take(&mut self.mirror),
            ..Self::default()
        };
    }

    /// Drop theme-dependent render and input caches, keeping the panel's own
    /// zoom, retained screenshots, and any open file picker: a repaint after
    /// an appearance change is not a new panel.
    pub(crate) fn invalidate_theme(&mut self) {
        *self = Self {
            screenshots: std::mem::take(&mut self.screenshots),
            zoom: self.zoom.clone(),
            file_picker: self.file_picker.take(),
            mirror: std::mem::take(&mut self.mirror),
            ..Self::default()
        };
    }

    /// Deferred canvas clicks occupy their own frame and must not form a page multi-click.
    pub(crate) fn clear_click_history(&mut self) {
        self.last_click = None;
    }

    pub(crate) fn show_file_chooser(
        &mut self,
        ctx: &egui::Context,
        panel: horizon_core::PanelId,
        handle: &horizon_core::browser::file_chooser::FileChooserHandle,
    ) -> bool {
        file_chooser::show(ctx, egui::Id::unique(panel), handle, &mut self.file_picker)
    }

    /// Reset render and input caches when a different backend takes ownership
    /// of this panel. Returns whether a reset occurred.
    fn synchronize_backend(&mut self, backend: BackendKind) -> bool {
        if self.active_backend == Some(backend) {
            return false;
        }
        // Page zoom is a panel preference rather than backend state: only
        // panel recreation resets it.
        *self = Self {
            active_backend: Some(backend),
            screenshots: std::mem::take(&mut self.screenshots),
            zoom: self.zoom.preserve_for_replacement_session(),
            mirror: std::mem::take(&mut self.mirror),
            ..Self::default()
        };
        true
    }
}

#[derive(Clone, Copy)]
struct BrowserPointerClick {
    button: BrowserButton,
    position: Pos2,
    time: f64,
    count: u32,
}

struct PressedBrowserKey {
    physical_key: Option<BrowserKey>,
    text: Option<String>,
}

pub struct BrowserView<'a> {
    panel: &'a mut Panel,
    ui_state: &'a mut BrowserUiState,
    shortcuts: &'a AppShortcuts,
    fullscreen_active: bool,
    shortcut_bindings: &'a [horizon_core::ShortcutBinding],
    frame_has_pointer_button: bool,
    routes: &'a horizon_core::browser::route::BrowserRoutes,
    pointer_blocked: bool,
}

impl<'a> BrowserView<'a> {
    #[must_use]
    pub(crate) fn new(
        panel: &'a mut Panel,
        ui_state: &'a mut BrowserUiState,
        shortcuts: &'a AppShortcuts,
        fullscreen_active: bool,
        shortcut_bindings: &'a [horizon_core::ShortcutBinding],
        frame_has_pointer_button: bool,
        routes: &'a horizon_core::browser::route::BrowserRoutes,
    ) -> BrowserView<'a> {
        Self {
            panel,
            ui_state,
            shortcuts,
            fullscreen_active,
            shortcut_bindings,
            frame_has_pointer_button,
            routes,
            pointer_blocked: false,
        }
    }

    #[must_use]
    pub(crate) const fn with_pointer_blocked(mut self, blocked: bool) -> Self {
        self.pointer_blocked = blocked;
        self
    }

    pub fn show(&mut self, ui: &mut Ui, events: &[Event], is_focused: bool, interactive: bool) -> bool {
        if self.panel.browser().is_none() {
            ui.centered_and_justified(|ui| ui.label("Browser content missing"));
            return false;
        }
        let state = &mut *self.ui_state;
        let panel_id = self.panel.id;
        prepare_panel(ui, self.panel, state);

        let (url_focused, chrome_clicked) = {
            let Some(browser) = self.panel.browser_mut() else {
                return false;
            };
            chrome::show(ui, panel_id, browser, state, self.routes, interactive)
        };
        let body = {
            let Some(browser) = self.panel.browser_mut() else {
                return false;
            };
            // `chrome::show` can switch the backend in this same frame. Drop
            // the old session's viewport/texture/input caches before reading
            // a replacement frame or deciding whether to send its viewport.
            state.synchronize_backend(browser.backend());
            render::show_body(ui, panel_id, browser, state, interactive)
        };
        let chooser_open = self
            .panel
            .browser()
            .is_some_and(|browser| browser.frame_slot.file_chooser().request().is_some());
        let chooser_open = chooser_open || ui.memory(|memory| memory.top_modal_layer().is_some());
        let interactive = interactive && !chooser_open;
        let mirror_online = self
            .panel
            .browser()
            .is_none_or(horizon_core::browser::BrowserPanelState::is_sync_mirror_online);
        let page_interactive = interactive && mirror_online;
        let pointer_interactive = page_interactive && !self.pointer_blocked;
        if pointer_interactive && let Some(browser) = self.panel.browser() {
            render::route_zoom(ui, browser, state, &body, self.fullscreen_active);
        }
        let window_focused = !chooser_open && ui.input(|input| input.viewport().focused.unwrap_or(true));
        mirror_page_size::drive_panel(
            ui,
            self.panel,
            state,
            &body,
            window_focused && is_focused,
            page_interactive,
        );
        let (page_keyboard_active, keyboard_target) = if mirror_online {
            resolve_keyboard_target(ui, &body, window_focused, is_focused, url_focused)
        } else {
            (false, input::KeyboardTarget::None)
        };
        route_page_ime(ui, &body, page_keyboard_active);
        if let Some(browser) = self.panel.browser_mut() {
            if body.retry_clicked {
                browser.relaunch();
                // The new Chrome starts at its default viewport. Clear every
                // per-session input/render cache so this frame immediately
                // resends the panel's real viewport and cannot carry a held
                // button or key into the replacement session.
                state.reset_rendering();
            }
            // A fixed viewport (a remote device) never converges on the
            // panel's size: the frame is letterboxed and scaled instead, so
            // nothing is sent and any rendered frame is pointer-ready.
            let fixed_viewport = !browser.backend_capabilities().viewport;
            let explicit_viewport = explicit_viewport(browser);
            if !fixed_viewport {
                synchronize_viewport(ui, browser, state, &body, explicit_viewport);
            }
            synchronize_zoom(browser, state, &body);
            state.update_drop_geometry(ui, &body, pointer_interactive, fixed_viewport, explicit_viewport);
            input::handle(
                ui,
                browser,
                state,
                body.image_rect,
                body.frame_size,
                body.pointer_target && pointer_interactive,
                input::InputFlags {
                    events,
                    interactive: page_interactive,
                    pointer_interactive,
                    panel_focused: is_focused,
                    keyboard_target,
                    pointer_viewport: pointer_viewport_state(
                        fixed_viewport,
                        body.frame_size,
                        explicit_viewport.or(body.viewport_size),
                        explicit_viewport.unwrap_or(state.last_viewport),
                    ),
                    shortcuts: self.shortcuts,
                    shortcut_bindings: self.shortcut_bindings,
                    frame_has_pointer_button: self.frame_has_pointer_button,
                    exit_fullscreen_shortcut_owner: if self.fullscreen_active || state.fullscreen_active_last_frame {
                        input::ShortcutOwner::App
                    } else {
                        input::ShortcutOwner::Page
                    },
                },
            );
        }
        state.fullscreen_active_last_frame = self.fullscreen_active;
        // Request panel focus only on an actual click in this panel (same
        // convention as the terminal body); an unconditional request would
        // steal focus from other panels every frame.
        (interactive && !self.pointer_blocked) && (chrome_clicked || body.body_clicked)
    }
}

fn resolve_keyboard_target(
    ui: &Ui,
    body: &render::BodyOutput,
    window_focused: bool,
    is_focused: bool,
    url_focused: bool,
) -> (bool, input::KeyboardTarget) {
    let other_widget_has_focus = ui
        .memory(egui::Memory::focused)
        .is_some_and(|focused| body.keyboard_focus_id != Some(focused));
    let page_keyboard_active =
        page_keyboard_can_route(window_focused && is_focused, url_focused, other_widget_has_focus);
    let target = if is_focused && url_focused {
        input::KeyboardTarget::Url
    } else if page_keyboard_active {
        input::KeyboardTarget::Page
    } else {
        input::KeyboardTarget::None
    };
    (page_keyboard_active, target)
}

/// Hold egui focus for the page and publish its IME rectangle while the page
/// owns the keyboard; otherwise let egui have its keys and IME back.
fn route_page_ime(ui: &Ui, body: &render::BodyOutput, page_keyboard_active: bool) {
    let Some(body_id) = body.keyboard_focus_id else {
        return;
    };
    if page_keyboard_active {
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(body_id, page_focus_event_filter());
        });
        if let Some(body_rect) = body.image_rect {
            ime::publish_page_ime_output(ui, body_id, body_rect);
        }
    } else {
        ime::clear_page_ime_state(ui, body_id);
    }
}

fn prepare_panel(ui: &Ui, panel: &mut Panel, state: &mut BrowserUiState) {
    if let Some(browser) = panel.browser() {
        state.synchronize_backend(browser.backend());
        if backend_supports_page_zoom(browser) && state.zoom.sync_from_slot(browser.frame_slot.zoom_percent()) {
            ui.ctx().request_repaint();
        }
    }
    if let Some(browser) = panel.browser_mut()
        && let Some(text) = browser.take_clipboard_text()
    {
        ui.ctx().copy_text(text);
    }
    if let Some(browser) = panel.browser_mut() {
        state.set_drawn_last_frame(true);
        if browser.needs_event_waker() {
            browser.set_event_waker(state.make_event_waker(ui.ctx().clone()));
        }
        restore_host_focus(ui, state, browser.take_host_focus_request());
    }
}

fn restore_host_focus(ui: &Ui, state: &mut BrowserUiState, request: Option<bool>) {
    let now = ui.input(|input| input.time);
    if request == Some(true) {
        state.host_focus_requested_at = None;
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
        return;
    }
    if request == Some(false) {
        state.host_focus_requested_at = Some(now);
    }
    let Some(requested_at) = state.host_focus_requested_at else {
        return;
    };
    if now - requested_at >= SAFARI_HOST_FOCUS_RECOVERY_SECONDS {
        state.host_focus_requested_at = None;
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
    } else {
        ui.ctx().request_repaint_after(Duration::from_millis(10));
    }
}

fn backend_supports_page_zoom(browser: &horizon_core::browser::BrowserPanelState) -> bool {
    !browser.is_remote()
        && !browser.is_remote_host()
        && !browser.is_sync_mirror()
        && matches!(browser.backend(), BackendKind::ChromiumCdp | BackendKind::FirefoxBidi)
        && browser.backend_capabilities().viewport
}

pub(crate) fn supports_panel_zoom(browser: &horizon_core::browser::BrowserPanelState) -> bool {
    backend_supports_page_zoom(browser) && !browser.frame_slot.has_explicit_viewport()
}

fn explicit_viewport(browser: &horizon_core::browser::BrowserPanelState) -> Option<(u32, u32)> {
    browser
        .frame_slot
        .viewport_override()
        .map(|[width, height]| (width, height))
}

fn synchronize_zoom(
    browser: &horizon_core::browser::BrowserPanelState,
    state: &mut BrowserUiState,
    body: &render::BodyOutput,
) {
    if !supports_panel_zoom(browser) || !state.zoom.needs_send() {
        return;
    }
    if body
        .viewport_size
        .is_some_and(|(width, height)| width <= 32 || height <= 32)
    {
        return;
    }
    let percent = state.zoom.effective_percent();
    if browser.try_send(BrowserCommand::SetZoom { percent }) {
        state.zoom.note_sent(percent);
    }
}

fn synchronize_viewport(
    ui: &Ui,
    browser: &horizon_core::browser::BrowserPanelState,
    state: &mut BrowserUiState,
    body: &render::BodyOutput,
    explicit_viewport: Option<(u32, u32)>,
) {
    // Follow panel resizes/fullscreen with the host viewport so `ViewportPolicy`
    // and backend input geometry match what is on screen. Retry at a bounded rate
    // until a matching frame is actually published; a protocol acknowledgement
    // alone is not proof that input coordinates converged.
    if let Some(target) = explicit_viewport
        && !frame_matches_viewport(body.frame_size, Some(target), target)
    {
        input::cancel_pointer_capture(browser, state, body.image_rect, body.frame_size);
    }
    let Some(viewport) = body.viewport_size else {
        return;
    };
    if explicit_viewport.is_some() {
        // Remember changed host geometry for zoom/reset, without letting
        // intentional zoomed or pinned letterboxing trigger unzoomed retries
        // or interrupt an active pointer drag.
        if viewport.0 > 32
            && viewport.1 > 32
            && viewport != state.last_viewport
            && browser.try_send(BrowserCommand::SetViewport {
                width: viewport.0,
                height: viewport.1,
            })
        {
            state.last_viewport = viewport;
        }
        state.viewport_retry_count = 0;
        return;
    }
    let now = ui.input(|input| input.time);
    let frame_matches = frame_matches_viewport(body.frame_size, Some(viewport), state.last_viewport);
    // Keep the retry count cumulative for this target. A forced exact-size
    // capture can arrive before an older screencast frame; resetting here
    // would let that pair reopen the retry loop indefinitely.
    if viewport == state.last_viewport
        && !frame_matches
        && state.viewport_retry_count < MAX_VIEWPORT_CONVERGENCE_RETRIES
        && now < state.viewport_retry_at
    {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(state.viewport_retry_at - now));
    }
    if viewport.0 <= 32
        || viewport.1 <= 32
        || !viewport_command_due(
            body.frame_size,
            viewport,
            state.last_viewport,
            now,
            state.viewport_retry_at,
            state.viewport_retry_count,
        )
    {
        return;
    }
    input::cancel_pointer_capture(browser, state, body.image_rect, body.frame_size);
    if browser.try_send(BrowserCommand::SetViewport {
        width: viewport.0,
        height: viewport.1,
    }) {
        if viewport == state.last_viewport {
            state.viewport_retry_count = state.viewport_retry_count.saturating_add(1);
        } else {
            state.viewport_retry_count = 0;
        }
        state.last_viewport = viewport;
        state.viewport_retry_at = now + VIEWPORT_RETRY_INTERVAL_SECONDS;
    }
}

const fn page_focus_event_filter() -> egui::EventFilter {
    egui::EventFilter {
        tab: true,
        horizontal_arrows: true,
        vertical_arrows: true,
        escape: false,
    }
}

const fn page_keyboard_can_route(
    viewport_panel_focused: bool,
    url_focused: bool,
    other_widget_has_focus: bool,
) -> bool {
    viewport_panel_focused && !url_focused && !other_widget_has_focus
}

/// Whether pointer events may be mapped onto the frame. An adjustable
/// viewport must first publish a frame at the size that was sent; a fixed
/// one (a remote device) is ready as soon as any frame rendered, since its
/// coordinates are scaled from the frame's own size.
fn pointer_viewport_state(
    fixed_viewport: bool,
    frame_size: Option<[f32; 2]>,
    desired_viewport: Option<(u32, u32)>,
    sent_viewport: (u32, u32),
) -> input::PointerViewportState {
    let ready = if fixed_viewport {
        frame_size.is_some()
    } else {
        frame_matches_viewport(frame_size, desired_viewport, sent_viewport)
    };
    if ready {
        input::PointerViewportState::Ready
    } else {
        input::PointerViewportState::AwaitingFrame
    }
}

fn frame_matches_viewport(
    frame_size: Option<[f32; 2]>,
    desired_viewport: Option<(u32, u32)>,
    sent_viewport: (u32, u32),
) -> bool {
    let (Some(frame_size), Some(desired_viewport)) = (frame_size, desired_viewport) else {
        return false;
    };
    let (Ok(width), Ok(height)) = (u16::try_from(sent_viewport.0), u16::try_from(sent_viewport.1)) else {
        return false;
    };
    desired_viewport == sent_viewport
        && (frame_size[0] - f32::from(width)).abs() <= VIEWPORT_FRAME_TOLERANCE
        && (frame_size[1] - f32::from(height)).abs() <= VIEWPORT_FRAME_TOLERANCE
}

fn viewport_command_due(
    frame_size: Option<[f32; 2]>,
    desired_viewport: (u32, u32),
    sent_viewport: (u32, u32),
    now: f64,
    retry_at: f64,
    retry_count: u8,
) -> bool {
    desired_viewport != sent_viewport
        || (retry_count < MAX_VIEWPORT_CONVERGENCE_RETRIES
            && !frame_matches_viewport(frame_size, Some(desired_viewport), sent_viewport)
            && now >= retry_at)
}

#[cfg(test)]
mod tests {
    use egui::pos2;
    use horizon_core::browser::BackendKind;

    use super::input::PointerViewportState;
    use super::{
        BrowserUiState, MAX_VIEWPORT_CONVERGENCE_RETRIES, frame_matches_viewport, page_focus_event_filter,
        page_keyboard_can_route, pointer_viewport_state, viewport_command_due,
    };

    #[test]
    fn a_fixed_viewport_is_pointer_ready_once_any_frame_rendered() {
        // A device frame that never matches the panel still takes pointer input.
        assert!(matches!(
            pointer_viewport_state(true, Some([393.0, 852.0]), Some((1280, 720)), (0, 0)),
            PointerViewportState::Ready
        ));
        assert!(matches!(
            pointer_viewport_state(true, None, Some((1280, 720)), (0, 0)),
            PointerViewportState::AwaitingFrame
        ));
        // An adjustable viewport keeps waiting for the converged frame.
        assert!(matches!(
            pointer_viewport_state(false, Some([393.0, 852.0]), Some((1280, 720)), (1280, 720)),
            PointerViewportState::AwaitingFrame
        ));
        assert!(matches!(
            pointer_viewport_state(false, Some([1280.0, 720.0]), Some((1280, 720)), (1280, 720)),
            PointerViewportState::Ready
        ));
    }

    #[test]
    fn page_zoom_keeps_the_host_viewport_unscaled_for_viewport_policy() {
        use crate::test_egui::DiscardTextures;
        let context = egui::Context::default();
        let viewport_for = |percent| {
            let mut browser = horizon_core::browser::BrowserPanelState::inert();
            let mut state = BrowserUiState::default();
            state.zoom.select_ui(percent);
            let mut size = None;
            let output = context.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0))),
                    ..Default::default()
                },
                |ui| {
                    let body = super::render::show_body(ui, horizon_core::PanelId(1), &mut browser, &mut state, true);
                    size = body.viewport_size;
                },
            );
            let _ = output.discard_textures();
            (
                size.expect("the body always reports its host viewport"),
                state.zoom.effective_percent(),
            )
        };
        let (unscaled, base_percent) = viewport_for(100);
        assert_eq!(base_percent, 100);
        for percent in [200, 50] {
            let (host_at_zoom, applied_percent) = viewport_for(percent);
            assert_eq!(applied_percent, percent);
            assert_eq!(
                host_at_zoom, unscaled,
                "panel zoom must leave SetViewport host dimensions unscaled so browser_zoom never stacks"
            );
        }
    }

    #[test]
    fn supports_panel_zoom_distinguishes_zoom_overrides_from_explicit_pins_and_fixed_backends() {
        use horizon_core::browser::{BrowserConfig, BrowserPanelState, RemoteHostBackend};

        let local = BrowserPanelState::inert();
        assert!(super::supports_panel_zoom(&local));

        local
            .frame_slot
            .set_viewport_state_for_test(Some([640, 400]), 200, false);
        assert!(
            super::supports_panel_zoom(&local),
            "an unpinned page zoom keeps the zoom selector active"
        );

        local
            .frame_slot
            .set_viewport_state_for_test(Some([390, 844]), 150, true);
        assert!(
            !super::supports_panel_zoom(&local),
            "an explicit browser_resize pin switches the selector to disabled Fit"
        );

        local
            .frame_slot
            .set_viewport_state_for_test(Some([853, 533]), 150, false);
        assert!(super::supports_panel_zoom(&local));

        let remote = BrowserPanelState::inert_remote("target", "provider");
        assert!(!super::supports_panel_zoom(&remote));

        let backend = RemoteHostBackend::new("browser-vm", Some("work".to_string())).expect("host backend");
        let mut remote_host =
            BrowserPanelState::start_remote_host("zoom-host", &BrowserConfig::default(), None, &backend);
        assert!(!super::supports_panel_zoom(&remote_host));
        remote_host.stop();
    }

    #[test]
    fn pinned_host_layout_updates_do_not_cancel_an_active_page_drag() {
        use crate::test_egui::DiscardTextures;
        let context = egui::Context::default();
        let browser = horizon_core::browser::BrowserPanelState::inert();
        let mut state = super::BrowserUiState::default();
        state.captured_clicks[0] = Some(super::BrowserPointerClick {
            button: horizon_core::browser::BrowserButton::Left,
            position: egui::Pos2::ZERO,
            time: 0.0,
            count: 1,
        });
        let output = context.run_ui(egui::RawInput::default(), |ui| {
            for viewport_size in [Some((1280, 800)), Some((900, 600)), Some((900, 600))] {
                let body = super::render::BodyOutput {
                    image_rect: None,
                    native_select_menu: None,
                    frame_size: Some([390.0, 844.0]),
                    viewport_size,
                    pointer_target: true,
                    retry_clicked: false,
                    body_clicked: false,
                    keyboard_focus_id: None,
                };
                super::synchronize_viewport(ui, &browser, &mut state, &body, Some((390, 844)));
                assert!(state.captured_clicks[0].is_some());
            }
        });
        let _ = output.discard_textures();
    }

    #[test]
    fn changing_a_pin_cancels_a_drag_before_a_release_can_be_dropped() {
        use crate::test_egui::DiscardTextures;
        let context = egui::Context::default();
        let browser = horizon_core::browser::BrowserPanelState::inert();
        let output = context.run_ui(egui::RawInput::default(), |ui| {
            for frame_size in [None, Some([390.0, 844.0])] {
                let mut state = BrowserUiState::default();
                state.captured_clicks[0] = Some(super::BrowserPointerClick {
                    button: horizon_core::browser::BrowserButton::Left,
                    position: egui::Pos2::ZERO,
                    time: 0.0,
                    count: 1,
                });
                let body = super::render::BodyOutput {
                    image_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(390.0, 844.0))),
                    native_select_menu: None,
                    frame_size,
                    viewport_size: Some((900, 600)),
                    pointer_target: true,
                    retry_clicked: false,
                    body_clicked: false,
                    keyboard_focus_id: None,
                };
                super::synchronize_viewport(ui, &browser, &mut state, &body, Some((820, 1180)));
                assert!(state.captured_clicks.iter().all(Option::is_none));
            }
        });
        let _ = output.discard_textures();
    }

    #[test]
    fn pinned_viewport_rejects_old_frames_then_allows_scaled_pointer_input() {
        assert!(matches!(
            pointer_viewport_state(false, Some([1280.0, 800.0]), Some((390, 844)), (390, 844)),
            PointerViewportState::AwaitingFrame
        ));
        assert!(matches!(
            pointer_viewport_state(false, Some([390.0, 844.0]), Some((390, 844)), (390, 844)),
            PointerViewportState::Ready
        ));
        assert!(matches!(
            pointer_viewport_state(false, Some([390.0, 844.0]), Some((1280, 800)), (1280, 800)),
            PointerViewportState::AwaitingFrame
        ));
    }

    #[test]
    fn screenshots_survive_first_presentation_backend_switch_retry_and_theme_reset() {
        let ctx = egui::Context::default();
        let mut state = BrowserUiState::default();
        let capture = state
            .screenshots
            .export(
                &ctx,
                "panel".into(),
                egui::ColorImage::filled([2, 1], egui::Color32::RED),
                false,
            )
            .unwrap();
        state.synchronize_backend(BackendKind::ChromiumCdp);
        assert!(capture.path.exists());
        state.synchronize_backend(BackendKind::FirefoxBidi);
        assert!(capture.path.exists());
        // Retry clears the old session's rendering state before the replacement presents.
        state.reset_rendering();
        assert!(capture.path.exists());
        assert!(state.active_backend.is_none());
        state.synchronize_backend(BackendKind::ChromiumCdp);
        // Theme changes use the preserving theme reset.
        state.invalidate_theme();
        assert!(capture.path.exists());
        drop(state);
        assert!(!capture.path.exists());
    }

    #[test]
    fn an_appearance_change_keeps_the_panel_zoom() {
        let mut state = BrowserUiState {
            seq: 7,
            last_viewport: (800, 600),
            url_buffer: String::from("https://example.test/"),
            ..BrowserUiState::default()
        };
        state.zoom.select_ui(150);
        state.zoom.set_effective_percent(150);
        state.invalidate_theme();
        assert_eq!(state.zoom.requested_percent(), 150);
        assert_eq!(state.zoom.effective_percent(), 150);
        assert_eq!(state.seq, 0);
        assert_eq!(state.last_viewport, (0, 0));
        assert!(state.url_buffer.is_empty());
        assert!(state.active_backend.is_none());
    }

    #[test]
    fn backend_switch_resets_session_owned_viewport_and_input_caches() {
        let mut state = BrowserUiState::default();
        assert!(state.synchronize_backend(BackendKind::ChromiumCdp));
        state.seq = 42;
        state.last_viewport = (800, 600);
        state.viewport_retry_at = 12.5;
        state.viewport_retry_count = 3;
        state.last_mouse = Some(pos2(12.0, 34.0));
        state.url_buffer = String::from("https://example.test/");
        state.url_submit_enter_pending = true;
        state.zoom.select_ui(150);
        state.zoom.set_effective_percent(150);
        state.zoom.note_sent(150);

        assert!(!state.synchronize_backend(BackendKind::ChromiumCdp));
        assert_eq!(state.seq, 42);
        assert_eq!(state.last_viewport, (800, 600));

        assert!(state.synchronize_backend(BackendKind::FirefoxBidi));
        assert_eq!(state.active_backend, Some(BackendKind::FirefoxBidi));
        assert_eq!(state.seq, 0);
        assert_eq!(state.last_viewport, (0, 0));
        assert!((state.viewport_retry_at - 0.0).abs() < f64::EPSILON);
        assert_eq!(state.viewport_retry_count, 0);
        assert!(state.last_mouse.is_none());
        assert!(state.url_buffer.is_empty());
        assert!(!state.url_submit_enter_pending);
        assert_eq!(state.zoom.requested_percent(), 150);
        assert!(
            state.zoom.needs_send(),
            "replacement backend must receive the saved zoom"
        );
    }

    #[test]
    fn frame_slot_swap_forces_upload_even_when_sequence_number_matches() {
        let slot_a = std::sync::Arc::new(horizon_core::browser::FrameSlot::new());
        let slot_b = std::sync::Arc::new(horizon_core::browser::FrameSlot::new());
        let mut state = BrowserUiState::default();

        assert!(state.needs_frame_upload(&slot_a, 1));
        state.note_frame_uploaded(&slot_a, 1);
        assert!(!state.needs_frame_upload(&slot_a, 1));
        assert!(state.needs_frame_upload(&slot_a, 2));

        // Swapping to a fresh FrameSlot whose sequence starts back at 1 must still upload.
        assert!(state.needs_frame_upload(&slot_b, 1));
        state.note_frame_uploaded(&slot_b, 1);
        assert!(!state.needs_frame_upload(&slot_b, 1));
    }

    #[test]
    fn page_focus_keeps_navigation_keys_out_of_egui() {
        let filter = page_focus_event_filter();
        assert!(filter.tab);
        assert!(filter.horizontal_arrows);
        assert!(filter.vertical_arrows);
        assert!(!filter.escape);
    }

    #[test]
    fn pointer_input_waits_for_the_sent_viewport_frame() {
        assert!(frame_matches_viewport(
            Some([800.0, 600.0]),
            Some((800, 600)),
            (800, 600)
        ));
        assert!(frame_matches_viewport(
            Some([796.0, 604.0]),
            Some((800, 600)),
            (800, 600)
        ));
        assert!(!frame_matches_viewport(
            Some([795.0, 605.0]),
            Some((800, 600)),
            (800, 600)
        ));
        assert!(!frame_matches_viewport(
            Some([1280.0, 800.0]),
            Some((800, 600)),
            (800, 600)
        ));
        assert!(!frame_matches_viewport(
            Some([800.0, 600.0]),
            Some((900, 600)),
            (800, 600)
        ));
        assert!(!frame_matches_viewport(None, Some((800, 600)), (800, 600)));
    }

    #[test]
    fn mismatched_viewport_retries_only_after_the_bounded_interval() {
        assert!(viewport_command_due(
            Some([800.0, 600.0]),
            (900, 600),
            (800, 600),
            1.0,
            2.0,
            0
        ));
        assert!(!viewport_command_due(
            Some([805.0, 600.0]),
            (800, 600),
            (800, 600),
            1.0,
            2.0,
            0
        ));
        assert!(viewport_command_due(
            Some([805.0, 600.0]),
            (800, 600),
            (800, 600),
            2.0,
            2.0,
            0
        ));
        assert!(!viewport_command_due(
            Some([800.0, 600.0]),
            (800, 600),
            (800, 600),
            3.0,
            2.0,
            0
        ));
        assert!(!viewport_command_due(
            Some([805.0, 600.0]),
            (800, 600),
            (800, 600),
            3.0,
            2.0,
            MAX_VIEWPORT_CONVERGENCE_RETRIES
        ));
    }

    #[test]
    fn page_keyboard_requires_window_panel_and_egui_focus() {
        assert!(page_keyboard_can_route(true, false, false));
        assert!(!page_keyboard_can_route(false, false, false));
        assert!(!page_keyboard_can_route(true, true, false));
        assert!(!page_keyboard_can_route(true, false, true));
    }
    #[test]
    fn drop_geometry_tracks_viewport_coordinates_after_canvas_pan_and_zoom() {
        use crate::test_egui::DiscardTextures;
        let ctx = egui::Context::default();
        let _ = ctx
            .run_ui(egui::RawInput::default(), |ui| {
                let transform = egui::emath::TSTransform::new(egui::vec2(350.0, -50.0), 0.5);
                ctx.set_transform_layer(ui.layer_id(), transform);
                let mut state = BrowserUiState::default();
                let body = super::render::BodyOutput {
                    image_rect: Some(egui::Rect::from_min_size(
                        egui::pos2(100.0, 200.0),
                        egui::vec2(800.0, 400.0),
                    )),
                    native_select_menu: None,
                    frame_size: Some([800.0, 400.0]),
                    viewport_size: Some((800, 400)),
                    pointer_target: true,
                    retry_clicked: false,
                    body_clicked: false,
                    keyboard_focus_id: None,
                };
                state.update_drop_geometry(ui, &body, true, true, None);
                let (rect, size) = state.drop_geometry.unwrap();
                assert_eq!(
                    rect,
                    egui::Rect::from_min_max(egui::pos2(400.0, 50.0), egui::pos2(800.0, 250.0))
                );
                let pointer = egui::pos2(700.0, 100.0);
                assert!(rect.contains(pointer));
                assert!(!rect.contains(egui::pos2(700.0, 40.0)));
                let offset = pointer - rect.min;
                let coordinates = [offset.x / rect.width() * size[0], offset.y / rect.height() * size[1]];
                for (actual, expected) in coordinates.into_iter().zip([600.0, 100.0]) {
                    assert!((actual - expected).abs() <= f32::EPSILON);
                }
            })
            .discard_textures();
    }
}
