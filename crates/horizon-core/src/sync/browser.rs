mod exporter;
mod picture_status;

use std::io::Cursor;
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use browserctl_core::{
    BrowserButton, BrowserCommand, BrowserEditCommand, BrowserEventWaker, BrowserInput, BrowserKey, BrowserModifiers,
    FieldFocus, FrameSlot, PageScrollState,
};
use horizon_sync_protocol::{
    BrowserAction, BrowserActionKind, BrowserFieldFocus, BrowserFrame, BrowserFrameFormat, BrowserHostRef,
    BrowserKeyEvent, BrowserPanelMeta, BrowserPointerEvent, BrowserScrollOverlay, BrowserViewportResize,
    BrowserWheelEvent, DeviceRole, MAX_BROWSER_VIEWPORT_HEIGHT, MAX_BROWSER_VIEWPORT_WIDTH, MAX_COORDINATE_MAGNITUDE,
    MIN_BROWSER_VIEWPORT_HEIGHT, MIN_BROWSER_VIEWPORT_WIDTH, validate_browser_navigation_url,
};
use image::{ImageFormat, ImageReader};

use crate::browser::RemoteHostBackend;
use crate::config::BrowserHostConfig;

pub use self::exporter::browser_video_codec_allows_h264;
pub(crate) use self::exporter::{BROWSER_VIDEO_ADVERTISED, BrowserFrameExporter, can_advertise_browser_video};
pub use self::picture_status::{
    AwayBrowserPicture, AwayJpegReason, BrowserPictureFormat, HomeBrowserPicture, HomeDevicePicture, HomeJpegReason,
    HomePanelPicture,
};
pub(crate) use self::picture_status::{
    AwayPictureInputs, LibraryJpegReason, library_state_jpeg_reason, resolve_away_picture,
};

pub type SyncBrowserActionSink = Arc<dyn Fn(BrowserAction) -> bool + Send + Sync>;
pub type SyncBrowserLiveFn = Arc<dyn Fn() -> bool + Send + Sync>;
#[cfg(test)]
pub(crate) type SyncBrowserScrollFn = Arc<dyn Fn() -> Option<PageScrollState> + Send + Sync>;
#[cfg(test)]
pub(crate) type SyncBrowserFieldFocusFn = Arc<dyn Fn() -> FieldFocus + Send + Sync>;

/// Publisher-side handle exposing a local browser panel's `FrameSlot`, liveness,
/// and interactive action sink to `horizon-sync-pub` off the UI thread.
#[derive(Clone)]
pub struct SyncBrowserHandle {
    frame_slot: Arc<Mutex<Arc<FrameSlot>>>,
    live_check: SyncBrowserLiveFn,
    action_sink: SyncBrowserActionSink,
    #[cfg(test)]
    scroll_override: Option<SyncBrowserScrollFn>,
    #[cfg(test)]
    field_focus_override: Option<SyncBrowserFieldFocusFn>,
}

impl SyncBrowserHandle {
    #[must_use]
    pub fn new(frame_slot: Arc<FrameSlot>, live_check: SyncBrowserLiveFn, action_sink: SyncBrowserActionSink) -> Self {
        Self::new_shared(Arc::new(Mutex::new(frame_slot)), live_check, action_sink)
    }

    #[must_use]
    pub fn new_shared(
        frame_slot: Arc<Mutex<Arc<FrameSlot>>>,
        live_check: SyncBrowserLiveFn,
        action_sink: SyncBrowserActionSink,
    ) -> Self {
        Self {
            frame_slot,
            live_check,
            action_sink,
            #[cfg(test)]
            scroll_override: None,
            #[cfg(test)]
            field_focus_override: None,
        }
    }

    #[must_use]
    pub fn frame_slot(&self) -> Arc<FrameSlot> {
        Arc::clone(&self.frame_slot.lock().unwrap_or_else(PoisonError::into_inner))
    }

    #[must_use]
    pub fn page_scroll_state(&self) -> Option<PageScrollState> {
        #[cfg(test)]
        if let Some(reader) = &self.scroll_override {
            return reader();
        }
        self.frame_slot().page_scroll_state()
    }

    /// Wire kind of the focused field, so an away device can hide a password.
    #[must_use]
    pub fn field_focus(&self) -> BrowserFieldFocus {
        #[cfg(test)]
        if let Some(reader) = &self.field_focus_override {
            return field_focus_to_wire(reader());
        }
        field_focus_to_wire(self.frame_slot().field_focus())
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_field_focus_override(mut self, reader: SyncBrowserFieldFocusFn) -> Self {
        self.field_focus_override = Some(reader);
        self
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_scroll_override(mut self, reader: SyncBrowserScrollFn) -> Self {
        self.scroll_override = Some(reader);
        self
    }

    #[must_use]
    pub fn is_live(&self) -> bool {
        (self.live_check)()
    }

    #[must_use]
    pub fn dispatch_action(&self, action: &BrowserAction) -> bool {
        (self.action_sink)(action.clone())
    }
}

struct SyncBrowserMirrorInner {
    frame_slot: Arc<FrameSlot>,
    role: Mutex<DeviceRole>,
    home_online: AtomicBool,
    home_run_id: AtomicU64,
    meta: Mutex<Option<BrowserPanelMeta>>,
    picture: Mutex<Option<AwayBrowserPicture>>,
    scroll_overlay: Mutex<Option<PageScrollState>>,
    waker: Mutex<Option<BrowserEventWaker>>,
    action_sink: Mutex<Option<SyncBrowserActionSink>>,
    dirty: AtomicBool,
}

/// Subscriber-side handle linking a mirrored `BrowserPanelState` to `SyncSubscriber`
/// for off-UI-thread `BrowserFrame` decoding into `FrameSlot` and `BrowserAction` routing.
#[derive(Clone)]
pub struct SyncBrowserMirrorHandle(Arc<SyncBrowserMirrorInner>);

#[derive(Clone)]
pub(crate) struct WeakBrowserMirrorHandle(Weak<SyncBrowserMirrorInner>);

impl WeakBrowserMirrorHandle {
    pub(crate) fn strong_count(&self) -> usize {
        self.0.strong_count()
    }
}

impl SyncBrowserMirrorHandle {
    #[must_use]
    pub fn new(frame_slot: Arc<FrameSlot>, role: DeviceRole, initial_meta: Option<BrowserPanelMeta>) -> Self {
        Self(Arc::new(SyncBrowserMirrorInner {
            frame_slot,
            role: Mutex::new(role),
            home_online: AtomicBool::new(true),
            home_run_id: AtomicU64::new(0),
            meta: Mutex::new(initial_meta),
            picture: Mutex::new(None),
            scroll_overlay: Mutex::new(None),
            waker: Mutex::new(None),
            action_sink: Mutex::new(None),
            dirty: AtomicBool::new(true),
        }))
    }

    pub(crate) fn downgrade(&self) -> WeakBrowserMirrorHandle {
        WeakBrowserMirrorHandle(Arc::downgrade(&self.0))
    }

    pub(crate) fn from_weak(w: &WeakBrowserMirrorHandle) -> Option<Self> {
        w.0.upgrade().map(Self)
    }

    #[must_use]
    pub fn role(&self) -> DeviceRole {
        *self.0.role.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set_role(&self, role: DeviceRole) {
        let mut guard = self.0.role.lock().unwrap_or_else(PoisonError::into_inner);
        if *guard != role {
            *guard = role;
            self.0.dirty.store(true, Ordering::Release);
            drop(guard);
            self.wake();
        }
    }

    #[must_use]
    pub fn is_home_online(&self) -> bool {
        self.0.home_online.load(Ordering::Acquire)
    }

    pub fn set_home_online(&self, online: bool) {
        let changed = self.0.home_online.swap(online, Ordering::AcqRel) != online;
        let cleared_run = !online && self.0.home_run_id.swap(0, Ordering::AcqRel) != 0;
        let mut cleared_picture = false;
        if changed && !online {
            let mut guard = self.0.picture.lock().unwrap_or_else(PoisonError::into_inner);
            if guard.take().is_some() {
                cleared_picture = true;
            }
        }
        if changed || cleared_run || cleared_picture {
            self.0.dirty.store(true, Ordering::Release);
            self.wake();
        }
    }

    #[must_use]
    pub fn home_run_id(&self) -> Option<NonZeroU64> {
        NonZeroU64::new(self.0.home_run_id.load(Ordering::Acquire))
    }

    pub fn set_home_run_id(&self, run_id: u64) {
        if self.0.home_run_id.swap(run_id, Ordering::AcqRel) != run_id {
            self.0.dirty.store(true, Ordering::Release);
            self.wake();
        }
    }

    #[must_use]
    pub fn frame_slot(&self) -> &Arc<FrameSlot> {
        &self.0.frame_slot
    }

    pub fn set_action_sink(&self, sink: Option<SyncBrowserActionSink>) {
        *self.0.action_sink.lock().unwrap_or_else(PoisonError::into_inner) = sink;
    }

    pub fn set_waker(&self, waker: BrowserEventWaker) {
        *self.0.waker.lock().unwrap_or_else(PoisonError::into_inner) = Some(waker);
    }

    #[must_use]
    pub fn needs_waker(&self) -> bool {
        self.0.waker.lock().unwrap_or_else(PoisonError::into_inner).is_none()
    }

    pub fn apply_meta(&self, meta: BrowserPanelMeta) {
        let mut guard = self.0.meta.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.as_ref() != Some(&meta) {
            *guard = Some(meta);
            self.0.dirty.store(true, Ordering::Release);
            drop(guard);
            self.wake();
        }
    }

    #[must_use]
    pub fn meta(&self) -> Option<BrowserPanelMeta> {
        self.0.meta.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Read the latest meta in place, without a copy of its strings.
    pub fn with_meta<R>(&self, read: impl FnOnce(Option<&BrowserPanelMeta>) -> R) -> R {
        read(self.0.meta.lock().unwrap_or_else(PoisonError::into_inner).as_ref())
    }

    /// Current picture format status for this mirrored browser panel, or `None` when not watched
    /// or not connected.
    #[must_use]
    pub fn picture(&self) -> Option<AwayBrowserPicture> {
        *self.0.picture.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn set_picture(&self, picture: Option<AwayBrowserPicture>) {
        let mut guard = self.0.picture.lock().unwrap_or_else(PoisonError::into_inner);
        if *guard != picture {
            *guard = picture;
            self.0.dirty.store(true, Ordering::Release);
            drop(guard);
            self.wake();
        }
    }

    #[doc(hidden)]
    pub fn set_picture_for_tests(&self, picture: Option<AwayBrowserPicture>) {
        self.set_picture(picture);
    }

    #[must_use]
    pub fn take_dirty(&self) -> bool {
        self.0.dirty.swap(false, Ordering::AcqRel)
    }

    pub fn apply_decoded_rgb(&self, width: u32, height: u32, rgb: Vec<u8>) {
        let _ = self.0.frame_slot.store_rgb(width, height, rgb);
        self.0.dirty.store(true, Ordering::Release);
        self.wake();
    }

    pub fn apply_scroll_overlay(&self, overlay: Option<&BrowserScrollOverlay>) {
        let next = overlay.and_then(page_scroll_from_overlay);
        let mut guard = self.0.scroll_overlay.lock().unwrap_or_else(PoisonError::into_inner);
        if *guard != next {
            *guard = next;
            self.0.dirty.store(true, Ordering::Release);
            drop(guard);
            self.wake();
        }
    }

    #[must_use]
    pub fn page_scroll_state(&self) -> Option<PageScrollState> {
        *self.0.scroll_overlay.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[must_use]
    pub fn dispatch_command(&self, command: &BrowserCommand) -> bool {
        if !self.is_home_online() || self.role() != DeviceRole::Full {
            return false;
        }
        let viewport = self.current_viewport();
        let Some(action) = browser_command_to_action(command, viewport) else {
            return false;
        };
        self.dispatch_action(action)
    }

    pub(crate) fn dispatch_hand_back(&self, token: u64) -> bool {
        if !self.is_home_online() || self.role() != DeviceRole::Full || token == 0 {
            return false;
        }
        let current = self.with_meta(|meta| meta.and_then(|m| m.handoff.as_ref()).map(|r| r.token));
        current == Some(token)
            && self.dispatch_action(BrowserAction {
                action: Some(BrowserActionKind::HandBack(token)),
            })
    }

    fn dispatch_action(&self, action: BrowserAction) -> bool {
        let sink = self
            .0
            .action_sink
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        sink.is_some_and(|f| f(action))
    }

    fn current_viewport(&self) -> (u32, u32) {
        if let Some(frame) = self.0.frame_slot.latest()
            && frame.width > 0
            && frame.height > 0
        {
            return (frame.width, frame.height);
        }
        let guard = self.0.meta.lock().unwrap_or_else(PoisonError::into_inner);
        guard
            .as_ref()
            .filter(|m| m.viewport_width > 0 && m.viewport_height > 0)
            .map_or((1_280, 720), |m| (m.viewport_width, m.viewport_height))
    }

    fn wake(&self) {
        let waker = self.0.waker.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(cb) = waker {
            cb();
        }
    }
}

/// Strictly match an untrusted remote `BrowserHostRef` against this computer's own
/// locally configured `BrowserHostConfig`. Never initiates SSH for any unmatched target.
#[must_use]
pub fn match_local_browser_host_ref(
    local: Option<&BrowserHostConfig>,
    host_ref: &BrowserHostRef,
) -> Option<RemoteHostBackend> {
    let cfg = local?;
    let local_target = cfg.ssh_target()?;
    if local_target != host_ref.ssh_target.trim() {
        return None;
    }
    let local_profile = cfg.profile().unwrap_or("");
    if local_profile != host_ref.profile.trim() {
        return None;
    }
    RemoteHostBackend::new(local_target, cfg.profile().map(str::to_string)).ok()
}

/// Decode a validated `BrowserFrame` into `(width, height, rgb8)` on a worker thread,
/// verifying image header dimensions against protocol caps before allocating pixel buffers.
#[must_use]
pub fn decode_browser_frame_rgb(
    frame: &BrowserFrame,
    existing: Option<(u32, u32, &[u8])>,
) -> Option<(u32, u32, Vec<u8>)> {
    if BrowserFrameFormat::try_from(frame.format).ok() != Some(BrowserFrameFormat::Jpeg) {
        return None;
    }
    let reader = ImageReader::with_format(Cursor::new(&frame.data), ImageFormat::Jpeg);
    let (dec_w, dec_h) = reader.into_dimensions().ok()?;
    let dims_ok =
        (1..=MAX_BROWSER_VIEWPORT_WIDTH).contains(&dec_w) && (1..=MAX_BROWSER_VIEWPORT_HEIGHT).contains(&dec_h);
    if !dims_ok {
        return None;
    }
    let decoded = ImageReader::with_format(Cursor::new(&frame.data), ImageFormat::Jpeg)
        .decode()
        .ok()?
        .into_rgb8();
    let tile_rgb = decoded.into_raw();
    if let Some(rect) = &frame.dirty_rect {
        if dec_w != rect.width || dec_h != rect.height {
            return None;
        }
        let (base_w, base_h, base_rgb) = existing?;
        if base_w != frame.viewport_width || base_h != frame.viewport_height {
            return None;
        }
        let mut merged = base_rgb.to_vec();
        blit_rgb_rect(
            &mut merged,
            base_w,
            (rect.x, rect.y, rect.width, rect.height),
            &tile_rgb,
        )?;
        return Some((base_w, base_h, merged));
    }
    Some((dec_w, dec_h, tile_rgb))
}

fn blit_rgb_rect(dst: &mut [u8], dst_w: u32, rect: (u32, u32, u32, u32), src: &[u8]) -> Option<()> {
    let (rx, ry, rw, rh) = (
        usize::try_from(rect.0).ok()?,
        usize::try_from(rect.1).ok()?,
        usize::try_from(rect.2).ok()?,
        usize::try_from(rect.3).ok()?,
    );
    let dw = usize::try_from(dst_w).ok()?;
    let row_bytes = rw.checked_mul(3)?;
    for row in 0..rh {
        let dst_off = ry.checked_add(row)?.checked_mul(dw)?.checked_add(rx)?.checked_mul(3)?;
        let src_off = row.checked_mul(row_bytes)?;
        let dst_slice = dst.get_mut(dst_off..dst_off.checked_add(row_bytes)?)?;
        let src_slice = src.get(src_off..src_off.checked_add(row_bytes)?)?;
        dst_slice.copy_from_slice(src_slice);
    }
    Some(())
}

/// Convert a sampled [`PageScrollState`] into a protocol-bounded wire
/// [`BrowserScrollOverlay`] when the page is scrollable along at least one axis.
/// Drops overlays with non-finite or out-of-range spans and clamps scroll
/// offsets to `[0, MAX_COORDINATE_MAGNITUDE]` so the home publisher never emits
/// a frame that protocol validation rejects.
#[must_use]
pub fn scroll_overlay_from_page_scroll(state: PageScrollState) -> Option<BrowserScrollOverlay> {
    let valid_span = |v: f32| v.is_finite() && v > 0.0 && v <= MAX_COORDINATE_MAGNITUDE;
    if !state.is_valid()
        || !state.scroll_x.is_finite()
        || !state.scroll_y.is_finite()
        || !valid_span(state.viewport_width)
        || !valid_span(state.viewport_height)
        || !valid_span(state.client_width)
        || !valid_span(state.client_height)
        || !valid_span(state.content_width)
        || !valid_span(state.content_height)
    {
        return None;
    }
    let scrollable = state.is_vertically_scrollable() || state.content_width > state.client_width + f32::EPSILON;
    if !scrollable {
        return None;
    }
    Some(BrowserScrollOverlay {
        scroll_x: state.scroll_x.clamp(0.0, MAX_COORDINATE_MAGNITUDE),
        scroll_y: state.scroll_y.clamp(0.0, MAX_COORDINATE_MAGNITUDE),
        viewport_width: state.viewport_width,
        viewport_height: state.viewport_height,
        client_width: state.client_width,
        client_height: state.client_height,
        content_width: state.content_width,
        content_height: state.content_height,
    })
}

/// Convert a validated wire [`BrowserScrollOverlay`] back into a [`PageScrollState`].
#[must_use]
pub fn page_scroll_from_overlay(overlay: &BrowserScrollOverlay) -> Option<PageScrollState> {
    let candidate = PageScrollState {
        scroll_x: overlay.scroll_x,
        scroll_y: overlay.scroll_y,
        viewport_width: overlay.viewport_width,
        viewport_height: overlay.viewport_height,
        client_width: overlay.client_width,
        client_height: overlay.client_height,
        content_width: overlay.content_width,
        content_height: overlay.content_height,
    };
    candidate.is_valid().then_some(candidate)
}

fn viewport_coord(norm: f32, span: f64) -> f64 {
    (f64::from(norm.clamp(0.0, 1.0)) * span).min((span - 1.0).max(0.0))
}

/// Convert a wire [`BrowserAction`] into local [`BrowserCommand`]s for the owning node.
#[must_use]
pub fn browser_action_to_commands(action: &BrowserAction, viewport: (u32, u32)) -> Vec<BrowserCommand> {
    let (vw, vh) = (f64::from(viewport.0.max(1)), f64::from(viewport.1.max(1)));
    match action.action.as_ref() {
        Some(BrowserActionKind::Pointer(p)) => pointer_to_commands(p, vw, vh),
        Some(BrowserActionKind::Wheel(w)) => vec![BrowserCommand::Input(BrowserInput::Wheel {
            x: viewport_coord(w.norm_x, vw),
            y: viewport_coord(w.norm_y, vh),
            delta_x: f64::from(w.delta_x),
            delta_y: f64::from(w.delta_y),
            modifiers: BrowserModifiers::none(),
        })],
        Some(BrowserActionKind::Key(k)) => key_to_commands(k),
        Some(BrowserActionKind::InsertText(text)) if !text.is_empty() => {
            vec![BrowserCommand::Input(BrowserInput::InsertText { text: text.clone() })]
        }
        Some(BrowserActionKind::NavigateUrl(url)) => validate_browser_navigation_url(url)
            .ok()
            .map(|clean| vec![BrowserCommand::Navigate(clean)])
            .unwrap_or_default(),
        Some(BrowserActionKind::GoBack(true)) => vec![BrowserCommand::Back],
        Some(BrowserActionKind::GoForward(true)) => vec![BrowserCommand::Forward],
        Some(BrowserActionKind::Reload(true)) => vec![BrowserCommand::Reload],
        Some(BrowserActionKind::Resize(r)) => vec![BrowserCommand::SetViewport {
            width: r.width.clamp(MIN_BROWSER_VIEWPORT_WIDTH, MAX_BROWSER_VIEWPORT_WIDTH),
            height: r.height.clamp(MIN_BROWSER_VIEWPORT_HEIGHT, MAX_BROWSER_VIEWPORT_HEIGHT),
        }],
        _ => Vec::new(),
    }
}

/// Convert a UI [`BrowserCommand`] into a wire [`BrowserAction`] for forwarding to the owning node.
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub fn browser_command_to_action(command: &BrowserCommand, viewport: (u32, u32)) -> Option<BrowserAction> {
    let (vw, vh) = (f64::from(viewport.0.max(1)), f64::from(viewport.1.max(1)));
    let norm = |v: f64, max: f64| ((v / max).clamp(0.0, 1.0)) as f32;
    let action = match command {
        BrowserCommand::Navigate(url) => BrowserActionKind::NavigateUrl(validate_browser_navigation_url(url).ok()?),
        BrowserCommand::Back => BrowserActionKind::GoBack(true),
        BrowserCommand::Forward => BrowserActionKind::GoForward(true),
        BrowserCommand::Reload => BrowserActionKind::Reload(true),
        BrowserCommand::SetViewport { width, height } => BrowserActionKind::Resize(BrowserViewportResize {
            width: (*width).clamp(MIN_BROWSER_VIEWPORT_WIDTH, MAX_BROWSER_VIEWPORT_WIDTH),
            height: (*height).clamp(MIN_BROWSER_VIEWPORT_HEIGHT, MAX_BROWSER_VIEWPORT_HEIGHT),
        }),
        BrowserCommand::Input(inp) => match inp {
            BrowserInput::MousePress {
                x,
                y,
                button,
                modifiers,
                ..
            } => BrowserActionKind::Pointer(BrowserPointerEvent {
                norm_x: norm(*x, vw),
                norm_y: norm(*y, vh),
                button: button_to_wire(*button),
                phase: 1,
                modifiers: modifiers_to_wire(*modifiers),
            }),
            BrowserInput::MouseRelease {
                x,
                y,
                button,
                modifiers,
                ..
            } => BrowserActionKind::Pointer(BrowserPointerEvent {
                norm_x: norm(*x, vw),
                norm_y: norm(*y, vh),
                button: button_to_wire(*button),
                phase: 2,
                modifiers: modifiers_to_wire(*modifiers),
            }),
            BrowserInput::MouseMove {
                x,
                y,
                buttons,
                modifiers,
            } => BrowserActionKind::Pointer(BrowserPointerEvent {
                norm_x: norm(*x, vw),
                norm_y: norm(*y, vh),
                button: *buttons & 0x1F,
                phase: 3,
                modifiers: modifiers_to_wire(*modifiers),
            }),
            BrowserInput::Wheel {
                x, y, delta_x, delta_y, ..
            } => BrowserActionKind::Wheel(BrowserWheelEvent {
                norm_x: norm(*x, vw),
                norm_y: norm(*y, vh),
                delta_x: *delta_x as f32,
                delta_y: *delta_y as f32,
            }),
            BrowserInput::KeyDown {
                key, text, modifiers, ..
            } => BrowserActionKind::Key(BrowserKeyEvent {
                key: browser_key_to_wire(*key),
                modifiers: modifiers_to_wire(*modifiers),
                down: true,
                text: text.clone().unwrap_or_default(),
            }),
            BrowserInput::KeyUp { key, modifiers, .. } => BrowserActionKind::Key(BrowserKeyEvent {
                key: browser_key_to_wire(*key),
                modifiers: modifiers_to_wire(*modifiers),
                down: false,
                text: String::new(),
            }),
            BrowserInput::InsertText { text } if !text.is_empty() => BrowserActionKind::InsertText(text.clone()),
            BrowserInput::InsertText { .. } => return None,
        },
        _ => return None,
    };
    Some(BrowserAction { action: Some(action) })
}

fn pointer_to_commands(p: &BrowserPointerEvent, vw: f64, vh: f64) -> Vec<BrowserCommand> {
    let x = viewport_coord(p.norm_x, vw);
    let y = viewport_coord(p.norm_y, vh);
    let button = wire_to_button(p.button);
    let modifiers = wire_to_modifiers(p.modifiers);
    match p.phase {
        1 => vec![BrowserCommand::Input(BrowserInput::MousePress {
            x,
            y,
            button,
            click_count: 1,
            buttons: button_mask(button),
            modifiers,
        })],
        2 => vec![BrowserCommand::Input(BrowserInput::MouseRelease {
            x,
            y,
            button,
            click_count: 1,
            buttons: 0,
            modifiers,
        })],
        3 => vec![BrowserCommand::Input(BrowserInput::MouseMove {
            x,
            y,
            buttons: p.button & 0x1F,
            modifiers,
        })],
        4 => vec![
            BrowserCommand::Input(BrowserInput::MousePress {
                x,
                y,
                button,
                click_count: 1,
                buttons: button_mask(button),
                modifiers,
            }),
            BrowserCommand::Input(BrowserInput::MouseRelease {
                x,
                y,
                button,
                click_count: 1,
                buttons: 0,
                modifiers,
            }),
        ],
        _ => Vec::new(),
    }
}

const fn field_focus_to_wire(focus: FieldFocus) -> BrowserFieldFocus {
    match focus {
        FieldFocus::None => BrowserFieldFocus::Unspecified,
        FieldFocus::Text => BrowserFieldFocus::Text,
        FieldFocus::Password => BrowserFieldFocus::Password,
        FieldFocus::Embedded => BrowserFieldFocus::Embedded,
    }
}

/// The away device does not know the platform of the home, so Ctrl+A and Cmd+A
/// both select all. Chromium on macOS needs the named command for that.
fn wire_edit_command(key: BrowserKey, modifiers: BrowserModifiers) -> Option<BrowserEditCommand> {
    let primary = modifiers.ctrl != modifiers.meta;
    (primary && !modifiers.alt && !modifiers.shift && matches!(key, BrowserKey::Char('a' | 'A')))
        .then_some(BrowserEditCommand::SelectAll)
}

fn key_to_commands(k: &BrowserKeyEvent) -> Vec<BrowserCommand> {
    let Some(key) = wire_to_browser_key(&k.key) else {
        return Vec::new();
    };
    let modifiers = wire_to_modifiers(k.modifiers);
    if k.down {
        let text = if !k.text.is_empty() {
            Some(k.text.clone())
        } else if let BrowserKey::Char(c) = key
            && !modifiers.ctrl
            && !modifiers.alt
            && !modifiers.meta
        {
            Some(if modifiers.shift {
                c.to_uppercase().to_string()
            } else {
                c.to_string()
            })
        } else {
            None
        };
        vec![BrowserCommand::Input(BrowserInput::KeyDown {
            physical_key: Some(key),
            key,
            text,
            modifiers,
            repeat: false,
            edit_command: wire_edit_command(key, modifiers),
        })]
    } else {
        vec![BrowserCommand::Input(BrowserInput::KeyUp {
            physical_key: Some(key),
            key,
            text: None,
            modifiers,
        })]
    }
}

const fn button_to_wire(b: BrowserButton) -> u32 {
    match b {
        BrowserButton::Left => 0,
        BrowserButton::Middle => 1,
        BrowserButton::Right => 2,
    }
}

const fn wire_to_button(b: u32) -> BrowserButton {
    match b {
        1 => BrowserButton::Middle,
        2 => BrowserButton::Right,
        _ => BrowserButton::Left,
    }
}

const fn button_mask(b: BrowserButton) -> u32 {
    match b {
        BrowserButton::Left => 1,
        BrowserButton::Right => 2,
        BrowserButton::Middle => 4,
    }
}

const fn modifiers_to_wire(m: BrowserModifiers) -> u32 {
    (m.shift as u32) | ((m.ctrl as u32) << 1) | ((m.alt as u32) << 2) | ((m.meta as u32) << 3)
}

const fn wire_to_modifiers(bits: u32) -> BrowserModifiers {
    BrowserModifiers {
        shift: (bits & 1) != 0,
        ctrl: (bits & 2) != 0,
        alt: (bits & 4) != 0,
        meta: (bits & 8) != 0,
    }
}

fn browser_key_to_wire(key: BrowserKey) -> String {
    match key {
        BrowserKey::Char(c) => c.to_string(),
        BrowserKey::ArrowUp => "ArrowUp".into(),
        BrowserKey::ArrowDown => "ArrowDown".into(),
        BrowserKey::ArrowLeft => "ArrowLeft".into(),
        BrowserKey::ArrowRight => "ArrowRight".into(),
        BrowserKey::Enter => "Enter".into(),
        BrowserKey::Tab => "Tab".into(),
        BrowserKey::Escape => "Escape".into(),
        BrowserKey::Space => "Space".into(),
        BrowserKey::Backspace => "Backspace".into(),
        BrowserKey::Delete => "Delete".into(),
        BrowserKey::Home => "Home".into(),
        BrowserKey::End => "End".into(),
        BrowserKey::PageUp => "PageUp".into(),
        BrowserKey::PageDown => "PageDown".into(),
        BrowserKey::Insert => "Insert".into(),
        BrowserKey::F1 => "F1".into(),
        BrowserKey::F2 => "F2".into(),
        BrowserKey::F3 => "F3".into(),
        BrowserKey::F4 => "F4".into(),
        BrowserKey::F5 => "F5".into(),
        BrowserKey::F6 => "F6".into(),
        BrowserKey::F7 => "F7".into(),
        BrowserKey::F8 => "F8".into(),
        BrowserKey::F9 => "F9".into(),
        BrowserKey::F10 => "F10".into(),
        BrowserKey::F11 => "F11".into(),
        BrowserKey::F12 => "F12".into(),
        BrowserKey::F13 => "F13".into(),
        BrowserKey::F14 => "F14".into(),
        BrowserKey::F15 => "F15".into(),
    }
}

fn wire_to_browser_key(raw: &str) -> Option<BrowserKey> {
    let key = match raw {
        "ArrowUp" => BrowserKey::ArrowUp,
        "ArrowDown" => BrowserKey::ArrowDown,
        "ArrowLeft" => BrowserKey::ArrowLeft,
        "ArrowRight" => BrowserKey::ArrowRight,
        "Enter" => BrowserKey::Enter,
        "Tab" => BrowserKey::Tab,
        "Escape" => BrowserKey::Escape,
        "Space" | " " => BrowserKey::Space,
        "Backspace" => BrowserKey::Backspace,
        "Delete" => BrowserKey::Delete,
        "Home" => BrowserKey::Home,
        "End" => BrowserKey::End,
        "PageUp" => BrowserKey::PageUp,
        "PageDown" => BrowserKey::PageDown,
        "Insert" => BrowserKey::Insert,
        "F1" => BrowserKey::F1,
        "F2" => BrowserKey::F2,
        "F3" => BrowserKey::F3,
        "F4" => BrowserKey::F4,
        "F5" => BrowserKey::F5,
        "F6" => BrowserKey::F6,
        "F7" => BrowserKey::F7,
        "F8" => BrowserKey::F8,
        "F9" => BrowserKey::F9,
        "F10" => BrowserKey::F10,
        "F11" => BrowserKey::F11,
        "F12" => BrowserKey::F12,
        "F13" => BrowserKey::F13,
        "F14" => BrowserKey::F14,
        "F15" => BrowserKey::F15,
        other => {
            let mut chars = other.chars();
            let ch = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            BrowserKey::Char(ch)
        }
    };
    Some(key)
}

#[cfg(test)]
mod tests {
    use horizon_sync_protocol::BrowserFrameFormat;

    #[test]
    fn decode_browser_frame_rejects_h264_without_panic() {
        let frame = horizon_sync_protocol::BrowserFrame {
            node_id: "node-a".into(),
            panel_id: "br-1".into(),
            frame_rev: 1,
            viewport_width: 1_280,
            viewport_height: 720,
            format: BrowserFrameFormat::H264 as i32,
            data: vec![0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x1E],
            captured_at_ms: 100,
            dirty_rect: None,
            key_frame: true,
            stream_id: 1,
            scroll_overlay: None,
            field_focus: 0,
        };
        assert!(super::decode_browser_frame_rgb(&frame, None).is_none());
    }

    #[test]
    fn select_all_from_the_wire_names_the_edit_command() {
        let edit_command = |key: &str, modifiers| {
            let commands = super::key_to_commands(&horizon_sync_protocol::BrowserKeyEvent {
                key: key.into(),
                modifiers,
                down: true,
                text: String::new(),
            });
            let [
                browserctl_core::BrowserCommand::Input(browserctl_core::BrowserInput::KeyDown {
                    text,
                    edit_command,
                    ..
                }),
            ] = commands.as_slice()
            else {
                panic!("expected one key down");
            };
            assert_eq!(*text, None);
            *edit_command
        };
        let (shift, ctrl, alt, meta) = (1, 2, 4, 8);
        let select_all = Some(browserctl_core::BrowserEditCommand::SelectAll);
        assert_eq!(edit_command("a", ctrl), select_all);
        assert_eq!(edit_command("a", meta), select_all);
        for modifiers in [ctrl | shift, ctrl | alt, ctrl | meta] {
            assert_eq!(edit_command("a", modifiers), None);
        }
        assert_eq!(edit_command("b", ctrl), None);
        assert_eq!(edit_command("Backspace", 0), None);
    }

    #[test]
    fn wheel_and_pointer_coords_stay_within_viewport_bounds() {
        let action = horizon_sync_protocol::BrowserAction {
            action: Some(horizon_sync_protocol::BrowserActionKind::Wheel(
                horizon_sync_protocol::BrowserWheelEvent {
                    norm_x: 1.0,
                    norm_y: 1.0,
                    delta_x: 0.0,
                    delta_y: 120.0,
                },
            )),
        };
        let cmds = super::browser_action_to_commands(&action, (390, 700));
        assert_eq!(cmds.len(), 1);
        let browserctl_core::BrowserCommand::Input(browserctl_core::BrowserInput::Wheel { x, y, delta_y, .. }) =
            &cmds[0]
        else {
            panic!("expected wheel input");
        };
        assert!((*x - 389.0).abs() < f64::EPSILON);
        assert!((*y - 699.0).abs() < f64::EPSILON);
        assert!((*delta_y - 120.0).abs() < f64::EPSILON);
    }

    #[test]
    fn mirrored_pointer_click_and_wheel_roundtrip_into_viewport_input_commands() {
        use browserctl_core::{BrowserButton, BrowserCommand, BrowserInput, BrowserModifiers};

        let viewport = (800, 600);
        let modifiers = BrowserModifiers {
            shift: true,
            ..BrowserModifiers::none()
        };
        let inputs = [
            BrowserCommand::Input(BrowserInput::MouseMove {
                x: 55.0,
                y: 155.0,
                buttons: 0,
                modifiers: BrowserModifiers::none(),
            }),
            BrowserCommand::Input(BrowserInput::MousePress {
                x: 55.0,
                y: 155.0,
                button: BrowserButton::Left,
                click_count: 1,
                buttons: 1,
                modifiers,
            }),
            BrowserCommand::Input(BrowserInput::MouseMove {
                x: 120.0,
                y: 155.0,
                buttons: 1,
                modifiers,
            }),
            BrowserCommand::Input(BrowserInput::MouseRelease {
                x: 120.0,
                y: 155.0,
                button: BrowserButton::Left,
                click_count: 1,
                buttons: 0,
                modifiers,
            }),
            BrowserCommand::Input(BrowserInput::Wheel {
                x: 55.0,
                y: 155.0,
                delta_x: 0.0,
                delta_y: 180.0,
                modifiers: BrowserModifiers::none(),
            }),
        ];

        let decoded: Vec<BrowserCommand> = inputs
            .iter()
            .map(|cmd| super::browser_command_to_action(cmd, viewport).expect("encode wire browser action"))
            .flat_map(|action| super::browser_action_to_commands(&action, viewport))
            .collect();
        assert_eq!(decoded.len(), 5);
        assert!(matches!(
            decoded[0],
            BrowserCommand::Input(BrowserInput::MouseMove { x, y, buttons: 0, .. })
                if (x - 55.0).abs() < 0.5 && (y - 155.0).abs() < 0.5
        ));
        assert!(matches!(
            decoded[1],
            BrowserCommand::Input(BrowserInput::MousePress {
                x,
                y,
                button: BrowserButton::Left,
                buttons: 1,
                modifiers: m,
                ..
            }) if (x - 55.0).abs() < 0.5 && (y - 155.0).abs() < 0.5 && m == modifiers
        ));
        assert!(matches!(
            decoded[2],
            BrowserCommand::Input(BrowserInput::MouseMove {
                x,
                y,
                buttons: 1,
                modifiers: m,
            }) if (x - 120.0).abs() < 0.5 && (y - 155.0).abs() < 0.5 && m == modifiers
        ));
        assert!(matches!(
            decoded[3],
            BrowserCommand::Input(BrowserInput::MouseRelease {
                x,
                y,
                button: BrowserButton::Left,
                buttons: 0,
                modifiers: m,
                ..
            }) if (x - 120.0).abs() < 0.5 && (y - 155.0).abs() < 0.5 && m == modifiers
        ));
        assert!(matches!(
            decoded[4],
            BrowserCommand::Input(BrowserInput::Wheel { x, y, delta_y, .. })
                if (x - 55.0).abs() < 0.5 && (y - 155.0).abs() < 0.5 && (delta_y - 180.0).abs() < f64::EPSILON
        ));
    }

    #[test]
    fn scroll_overlay_maps_scrollable_pages_and_skips_non_scrollable() {
        let scrollable = browserctl_core::PageScrollState {
            scroll_x: -4.0,
            scroll_y: 240.0,
            viewport_width: 390.0,
            viewport_height: 700.0,
            client_width: 378.0,
            client_height: 700.0,
            content_width: 378.0,
            content_height: 2_800.0,
        };
        let overlay = super::scroll_overlay_from_page_scroll(scrollable).expect("scrollable overlay");
        assert!(overlay.scroll_x.abs() < f32::EPSILON);
        assert!((overlay.scroll_y - 240.0).abs() < f32::EPSILON);
        let roundtrip = super::page_scroll_from_overlay(&overlay).expect("roundtrip");
        assert_eq!(roundtrip.content_height, 2_800.0);

        let non_scrollable = browserctl_core::PageScrollState {
            content_height: 700.0,
            ..scrollable
        };
        assert!(super::scroll_overlay_from_page_scroll(non_scrollable).is_none());

        // Over-limit content spans and non-finite offsets are dropped instead of emitting invalid wire frames.
        let over_limit_content = browserctl_core::PageScrollState {
            content_height: horizon_sync_protocol::MAX_COORDINATE_MAGNITUDE + 1.0,
            ..scrollable
        };
        assert!(super::scroll_overlay_from_page_scroll(over_limit_content).is_none());

        let nan_offset = browserctl_core::PageScrollState {
            scroll_y: f32::NAN,
            ..scrollable
        };
        assert!(super::scroll_overlay_from_page_scroll(nan_offset).is_none());

        // Over-limit finite scroll offsets clamp into protocol bounds.
        let clamped_offset = super::scroll_overlay_from_page_scroll(browserctl_core::PageScrollState {
            scroll_y: horizon_sync_protocol::MAX_COORDINATE_MAGNITUDE + 500.0,
            ..scrollable
        })
        .expect("clamped overlay");
        assert!((clamped_offset.scroll_y - horizon_sync_protocol::MAX_COORDINATE_MAGNITUDE).abs() < f32::EPSILON);
    }
}
