use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use browserctl_core::{
    BrowserButton, BrowserCommand, BrowserEventWaker, BrowserInput, BrowserKey, BrowserModifiers, FrameSlot,
};
use horizon_sync_protocol::{
    BrowserAction, BrowserActionKind, BrowserFrame, BrowserFrameFormat, BrowserHostRef, BrowserKeyEvent,
    BrowserPanelMeta, BrowserPointerEvent, BrowserViewportResize, BrowserWatchDemand, BrowserWheelEvent, DeviceRole,
    MAX_BROWSER_FRAME_BYTES, MAX_BROWSER_VIEWPORT_HEIGHT, MAX_BROWSER_VIEWPORT_WIDTH, MIN_BROWSER_QUALITY,
    MIN_BROWSER_VIEWPORT_HEIGHT, MIN_BROWSER_VIEWPORT_WIDTH, validate_browser_navigation_url,
};
use image::{ImageFormat, ImageReader};

use super::frame_pacing::{due_slot, export_interval, frame_wait};
use super::{SyncPanelRegistration, device, frame_jpeg};
use crate::browser::RemoteHostBackend;
use crate::config::BrowserHostConfig;
use crate::current_unix_millis;

pub type SyncBrowserActionSink = Arc<dyn Fn(BrowserAction) -> bool + Send + Sync>;
pub type SyncBrowserLiveFn = Arc<dyn Fn() -> bool + Send + Sync>;

/// Publisher-side handle exposing a local browser panel's `FrameSlot`, liveness,
/// and interactive action sink to `horizon-sync-pub` off the UI thread.
#[derive(Clone)]
pub struct SyncBrowserHandle {
    frame_slot: Arc<FrameSlot>,
    live_check: SyncBrowserLiveFn,
    action_sink: SyncBrowserActionSink,
}

impl SyncBrowserHandle {
    #[must_use]
    pub fn new(frame_slot: Arc<FrameSlot>, live_check: SyncBrowserLiveFn, action_sink: SyncBrowserActionSink) -> Self {
        Self {
            frame_slot,
            live_check,
            action_sink,
        }
    }

    #[must_use]
    pub fn frame_slot(&self) -> &Arc<FrameSlot> {
        &self.frame_slot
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
    role: DeviceRole,
    meta: Mutex<Option<BrowserPanelMeta>>,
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
            role,
            meta: Mutex::new(initial_meta),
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
        self.0.role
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

    #[must_use]
    pub fn take_dirty(&self) -> bool {
        self.0.dirty.swap(false, Ordering::AcqRel)
    }

    pub fn apply_decoded_rgb(&self, width: u32, height: u32, rgb: Vec<u8>) {
        let _ = self.0.frame_slot.store_rgb(width, height, rgb);
        self.0.dirty.store(true, Ordering::Release);
        self.wake();
    }

    #[must_use]
    pub fn dispatch_command(&self, command: &BrowserCommand) -> bool {
        if self.0.role != DeviceRole::Full {
            return false;
        }
        let viewport = self.current_viewport();
        let Some(action) = browser_command_to_action(command, viewport) else {
            return false;
        };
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

#[derive(Default)]
struct PanelExportState {
    demand: Option<BrowserWatchDemand>,
    last_frame_seq: u64,
    last_content_hash: u64,
    next_rev: u64,
    last_slot: Option<Instant>,
}

/// Off-UI-thread demand-driven browser frame exporter owned by `SyncPublisher`.
///
/// Captures and encodes zero frames while `active_watchers == 0`.
#[derive(Default)]
pub(crate) struct BrowserFrameExporter {
    panels: HashMap<String, PanelExportState>,
}

impl BrowserFrameExporter {
    pub(crate) fn reset(&mut self) {
        for state in self.panels.values_mut() {
            state.demand = None;
            state.last_slot = None;
        }
    }

    pub(crate) fn apply_demand(&mut self, demand: BrowserWatchDemand) {
        let entry = self.panels.entry(demand.panel_id.clone()).or_default();
        if demand.active_watchers == 0 {
            entry.demand = None;
            entry.last_slot = None;
            return;
        }
        let bounds_grew = entry.demand.as_ref().is_none_or(|prev| {
            demand.max_width > prev.max_width || demand.max_height > prev.max_height || demand.quality > prev.quality
        });
        if bounds_grew {
            entry.last_frame_seq = 0;
            entry.last_content_hash = 0;
            entry.last_slot = None;
        }
        entry.demand = Some(demand);
    }

    pub(crate) fn prune_missing(&mut self, live: &HashSet<&str>) {
        self.panels.retain(|id, _| live.contains(id.as_str()));
    }

    pub(crate) fn next_frame_wait(&self, now: Instant) -> Option<Duration> {
        self.panels
            .values()
            .filter_map(|state| {
                let demand = state.demand.as_ref().filter(|d| d.active_watchers > 0)?;
                frame_wait(state.last_slot, now, export_interval(demand.max_fps))
            })
            .min()
    }

    pub(crate) fn has_active_watchers(&self) -> bool {
        self.panels
            .values()
            .any(|state| state.demand.as_ref().is_some_and(|d| d.active_watchers > 0))
    }

    pub(crate) fn export_due_frames(
        &mut self,
        node_id: &str,
        panels: &[&SyncPanelRegistration],
        now: Instant,
    ) -> Vec<BrowserFrame> {
        let mut out = Vec::new();
        for reg in panels {
            let Some(browser) = &reg.browser else { continue };
            let Some(state) = self.panels.get_mut(&reg.summary.panel_id) else {
                continue;
            };
            let Some(demand) = state.demand.as_ref().filter(|d| d.active_watchers > 0) else {
                continue;
            };
            let min_interval = export_interval(demand.max_fps);
            let Some(slot) = due_slot(state.last_slot, now, min_interval) else {
                continue;
            };
            let Some(frame_data) = browser.frame_slot.latest() else {
                continue;
            };
            let expected_rgb = (frame_data.width as usize)
                .saturating_mul(frame_data.height as usize)
                .saturating_mul(3);
            let Some(rgb) = frame_data
                .rgb
                .get(..expected_rgb)
                .filter(|_| frame_data.width > 0 && frame_data.height > 0)
            else {
                continue;
            };
            if state.last_frame_seq == frame_data.seq && state.last_frame_seq != 0 {
                continue;
            }
            let hash = frame_content_hash(frame_data.width, frame_data.height, rgb);
            state.last_frame_seq = frame_data.seq;
            if state.last_content_hash == hash && hash != 0 {
                continue;
            }
            let (enc_w, enc_h, scaled) = scale_rgb_to_bounds(
                frame_data.width,
                frame_data.height,
                rgb,
                demand.max_width,
                demand.max_height,
            );
            let quality = u8::try_from(demand.quality.clamp(MIN_BROWSER_QUALITY, 85)).unwrap_or(65);
            let Some(jpeg) = encode_bounded_jpeg(enc_w, enc_h, &scaled, quality) else {
                continue;
            };
            state.last_content_hash = hash;
            state.last_slot = Some(slot);
            state.next_rev = state.next_rev.saturating_add(1);
            out.push(BrowserFrame {
                node_id: node_id.to_string(),
                panel_id: reg.summary.panel_id.clone(),
                frame_rev: state.next_rev,
                viewport_width: enc_w,
                viewport_height: enc_h,
                format: BrowserFrameFormat::Jpeg as i32,
                data: jpeg,
                captured_at_ms: u64::try_from(current_unix_millis()).unwrap_or(0),
                dirty_rect: None,
                key_frame: false,
                stream_id: 0,
            });
        }
        out
    }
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

/// Convert a wire [`BrowserAction`] into local [`BrowserCommand`]s for the owning node.
#[must_use]
pub fn browser_action_to_commands(action: &BrowserAction, viewport: (u32, u32)) -> Vec<BrowserCommand> {
    let (vw, vh) = (f64::from(viewport.0.max(1)), f64::from(viewport.1.max(1)));
    match action.action.as_ref() {
        Some(BrowserActionKind::Pointer(p)) => pointer_to_commands(p, vw, vh),
        Some(BrowserActionKind::Wheel(w)) => vec![BrowserCommand::Input(BrowserInput::Wheel {
            x: f64::from(w.norm_x.clamp(0.0, 1.0)) * vw,
            y: f64::from(w.norm_y.clamp(0.0, 1.0)) * vh,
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
    let x = f64::from(p.norm_x.clamp(0.0, 1.0)) * vw;
    let y = f64::from(p.norm_y.clamp(0.0, 1.0)) * vh;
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
            edit_command: None,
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

/// Hash a packed RGB8 frame in 8-byte words after mixing in the dimensions.
/// Delegates to `device::rgba_content_hash`, which is layout-agnostic.
fn frame_content_hash(width: u32, height: u32, rgb: &[u8]) -> u64 {
    device::rgba_content_hash(width, height, rgb)
}

fn scale_rgb_to_bounds(src_w: u32, src_h: u32, rgb: &[u8], max_w: u32, max_h: u32) -> (u32, u32, Cow<'_, [u8]>) {
    let max_w = max_w.clamp(MIN_BROWSER_VIEWPORT_WIDTH, MAX_BROWSER_VIEWPORT_WIDTH);
    let max_h = max_h.clamp(MIN_BROWSER_VIEWPORT_HEIGHT, MAX_BROWSER_VIEWPORT_HEIGHT);
    if src_w <= max_w && src_h <= max_h {
        return (src_w, src_h, Cow::Borrowed(rgb));
    }
    let scale_w = f64::from(max_w) / f64::from(src_w);
    let scale_h = f64::from(max_h) / f64::from(src_h);
    let scale = scale_w.min(scale_h);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let dst_w = ((f64::from(src_w) * scale).round() as u32).clamp(1, max_w);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let dst_h = ((f64::from(src_h) * scale).round() as u32).clamp(1, max_h);
    let (sw, sh, dw, dh) = (src_w as usize, src_h as usize, dst_w as usize, dst_h as usize);
    let mut out = vec![0u8; dw.saturating_mul(dh).saturating_mul(3)];
    for y in 0..dh {
        let sy = (y * sh / dh).min(sh.saturating_sub(1));
        for x in 0..dw {
            let sx = (x * sw / dw).min(sw.saturating_sub(1));
            let s_idx = (sy * sw + sx) * 3;
            let d_idx = (y * dw + x) * 3;
            if let (Some(src_px), Some(dst_px)) = (rgb.get(s_idx..s_idx + 3), out.get_mut(d_idx..d_idx + 3)) {
                dst_px.copy_from_slice(src_px);
            }
        }
    }
    (dst_w, dst_h, Cow::Owned(out))
}

fn encode_bounded_jpeg(width: u32, height: u32, rgb: &[u8], initial_quality: u8) -> Option<Vec<u8>> {
    let min_q = u8::try_from(MIN_BROWSER_QUALITY).unwrap_or(20);
    let mut last_q = None;
    for q in [initial_quality, initial_quality.min(45), min_q] {
        if last_q.replace(q) == Some(q) {
            continue;
        }
        if let Some(buf) = frame_jpeg::encode_rgb_jpeg(width, height, rgb, q)
            && buf.len() <= MAX_BROWSER_FRAME_BYTES
        {
            return Some(buf);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use browserctl_core::FrameSlot;
    use horizon_sync_protocol::{BrowserFrameFormat, BrowserPanelMeta, BrowserWatchDemand};

    use super::{BrowserFrameExporter, SyncBrowserHandle, frame_content_hash, scale_rgb_to_bounds};
    use crate::sync::SyncPanelRegistration;
    use crate::sync::frame_pacing::{FRAME_LOOK_INTERVAL, FRAME_LOOK_WINDOW};

    fn solid_rgb(width: u32, height: u32, color: [u8; 3]) -> Vec<u8> {
        let pixels = (width as usize) * (height as usize);
        let mut rgb = Vec::with_capacity(pixels * 3);
        for _ in 0..pixels {
            rgb.extend_from_slice(&color);
        }
        rgb
    }

    fn test_panel(slot: Arc<FrameSlot>) -> SyncPanelRegistration {
        let handle = SyncBrowserHandle::new(slot, Arc::new(|| true), Arc::new(|_| true));
        let meta = BrowserPanelMeta {
            url: "https://example.com".into(),
            page_title: "Example".into(),
            loading: false,
            viewport_width: 160,
            viewport_height: 120,
            can_go_back: false,
            can_go_forward: false,
            browser_host_ref: None,
            engine: 0,
            available_engines: Vec::new(),
            viewport_control: 0,
        };
        SyncPanelRegistration::new_browser("br-1", "ws-1", "Browser", meta, handle)
    }

    fn watch_demand(active_watchers: u32, max_fps: u32) -> BrowserWatchDemand {
        BrowserWatchDemand {
            node_id: "node-a".into(),
            panel_id: "br-1".into(),
            active_watchers,
            max_width: 160,
            max_height: 120,
            max_fps,
            quality: 70,
            format: BrowserFrameFormat::Jpeg as i32,
            key_frame_epoch: 0,
        }
    }

    #[test]
    fn late_frame_keeps_schedule_phase_for_next_export() {
        let slot = Arc::new(FrameSlot::new());
        let reg = test_panel(Arc::clone(&slot));
        let panels = [&reg];
        let mut exporter = BrowserFrameExporter::default();
        exporter.apply_demand(watch_demand(1, 20));
        let base = Instant::now();

        let _ = slot.store_rgb(160, 120, solid_rgb(160, 120, [200, 30, 30]));
        assert_eq!(exporter.export_due_frames("node-a", &panels, base).len(), 1);

        // 3 ms late at base + 53 ms: exports and keeps slot at base + 50 ms.
        let _ = slot.store_rgb(160, 120, solid_rgb(160, 120, [30, 200, 30]));
        assert_eq!(
            exporter
                .export_due_frames("node-a", &panels, base + Duration::from_millis(53))
                .len(),
            1
        );

        // Next export is due at base + 100 ms (not base + 103 ms).
        let _ = slot.store_rgb(160, 120, solid_rgb(160, 120, [30, 30, 200]));
        assert_eq!(
            exporter
                .export_due_frames("node-a", &panels, base + Duration::from_millis(99))
                .len(),
            0
        );
        assert_eq!(
            exporter
                .export_due_frames("node-a", &panels, base + Duration::from_millis(100))
                .len(),
            1
        );
    }

    #[test]
    fn no_frame_goes_out_before_the_due_time() {
        let slot = Arc::new(FrameSlot::new());
        let reg = test_panel(Arc::clone(&slot));
        let panels = [&reg];
        let mut exporter = BrowserFrameExporter::default();
        exporter.apply_demand(watch_demand(1, 10));
        let base = Instant::now();

        let _ = slot.store_rgb(160, 120, solid_rgb(160, 120, [10, 20, 30]));
        assert_eq!(exporter.export_due_frames("node-a", &panels, base).len(), 1);

        let _ = slot.store_rgb(160, 120, solid_rgb(160, 120, [40, 50, 60]));
        assert_eq!(
            exporter
                .export_due_frames("node-a", &panels, base + Duration::from_millis(99))
                .len(),
            0
        );
        assert_eq!(
            exporter
                .export_due_frames("node-a", &panels, base + Duration::from_millis(100))
                .len(),
            1
        );
    }

    #[test]
    fn next_frame_wait_tracks_demand_due_time_look_window_and_still_page() {
        let slot = Arc::new(FrameSlot::new());
        let reg = test_panel(Arc::clone(&slot));
        let panels = [&reg];
        let mut exporter = BrowserFrameExporter::default();
        let base = Instant::now();

        // No demand: None.
        assert_eq!(exporter.next_frame_wait(base), None);

        // Zero active watchers: None.
        exporter.apply_demand(watch_demand(0, 20));
        assert_eq!(exporter.next_frame_wait(base), None);

        // Active watcher before first frame: None (normal poll finds first frame).
        exporter.apply_demand(watch_demand(1, 20));
        assert_eq!(exporter.next_frame_wait(base), None);

        // Export at base (interval 50 ms, next due at base + 50 ms).
        let _ = slot.store_rgb(160, 120, solid_rgb(160, 120, [100, 150, 200]));
        assert_eq!(exporter.export_due_frames("node-a", &panels, base).len(), 1);

        // Before due: time to due.
        assert_eq!(
            exporter.next_frame_wait(base + Duration::from_millis(32)),
            Some(Duration::from_millis(18))
        );

        // Inside look window: FRAME_LOOK_INTERVAL.
        assert_eq!(
            exporter.next_frame_wait(base + Duration::from_millis(50)),
            Some(FRAME_LOOK_INTERVAL)
        );
        assert_eq!(
            exporter.next_frame_wait(
                base + Duration::from_millis(50) + FRAME_LOOK_WINDOW.saturating_sub(Duration::from_millis(1))
            ),
            Some(FRAME_LOOK_INTERVAL)
        );

        // After look window: None.
        assert_eq!(
            exporter.next_frame_wait(base + Duration::from_millis(50) + FRAME_LOOK_WINDOW),
            None
        );

        // Removing watchers returns None even right after export.
        exporter.apply_demand(watch_demand(0, 20));
        assert_eq!(exporter.next_frame_wait(base + Duration::from_millis(10)), None);
    }

    #[test]
    fn unchanged_frame_at_due_time_sends_nothing_and_does_not_move_slot() {
        let slot = Arc::new(FrameSlot::new());
        let reg = test_panel(Arc::clone(&slot));
        let panels = [&reg];
        let mut exporter = BrowserFrameExporter::default();
        exporter.apply_demand(watch_demand(1, 20));
        let base = Instant::now();

        let _ = slot.store_rgb(160, 120, solid_rgb(160, 120, [90, 90, 90]));
        assert_eq!(exporter.export_due_frames("node-a", &panels, base).len(), 1);

        // Identical pixels at due time (base + 50 ms): nothing sent, slot stays at base.
        let _ = slot.store_rgb(160, 120, solid_rgb(160, 120, [90, 90, 90]));
        assert_eq!(
            exporter
                .export_due_frames("node-a", &panels, base + Duration::from_millis(50))
                .len(),
            0
        );
        // Because slot did not move to base + 50 ms, we are still in the look window of base + 50 ms.
        assert_eq!(
            exporter.next_frame_wait(base + Duration::from_millis(55)),
            Some(FRAME_LOOK_INTERVAL)
        );

        // When a changed frame arrives 5 ms later (still within interval / 4 = 12 ms),
        // it exports immediately without waiting another 50 ms.
        let _ = slot.store_rgb(160, 120, solid_rgb(160, 120, [180, 90, 90]));
        assert_eq!(
            exporter
                .export_due_frames("node-a", &panels, base + Duration::from_millis(55))
                .len(),
            1
        );
    }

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
        };
        assert!(super::decode_browser_frame_rgb(&frame, None).is_none());
    }

    #[test]
    fn frame_content_hash_detects_single_byte_and_dimension_changes() {
        // 5x3 RGB8 = 45 bytes (not a multiple of 8).
        let rgb: Vec<u8> = (0u8..45).collect();
        let base = frame_content_hash(5, 3, &rgb);
        for index in [0usize, 22, 44] {
            let mut mutated = rgb.clone();
            mutated[index] ^= 0x01;
            assert_ne!(
                frame_content_hash(5, 3, &mutated),
                base,
                "expected hash change at byte {index}"
            );
        }

        // Same 18-byte pixel buffer (6 pixels, not a multiple of 8) with distinct dimensions.
        let pixels: Vec<u8> = (0u8..18).collect();
        let hashes = [
            frame_content_hash(6, 1, &pixels),
            frame_content_hash(3, 2, &pixels),
            frame_content_hash(2, 3, &pixels),
            frame_content_hash(1, 6, &pixels),
        ];
        for i in 0..hashes.len() {
            for j in (i + 1)..hashes.len() {
                assert_ne!(hashes[i], hashes[j], "dimensions {i} and {j} collided");
            }
        }
    }

    #[test]
    fn scale_rgb_to_bounds_borrows_in_bounds_and_scales_oversize_frames() {
        let in_bounds = vec![42u8; 320 * 240 * 3];
        let (w, h, out) = scale_rgb_to_bounds(320, 240, &in_bounds, 640, 480);
        assert_eq!((w, h), (320, 240));
        assert!(matches!(out, Cow::Borrowed(_)));
        assert_eq!(out.as_ref(), in_bounds.as_slice());

        let oversize = vec![99u8; 640 * 320 * 3];
        let (sw, sh, scaled) = scale_rgb_to_bounds(640, 320, &oversize, 320, 240);
        assert_eq!((sw, sh), (320, 160));
        assert!(matches!(scaled, Cow::Owned(_)));
        assert_eq!(scaled.len(), 320 * 160 * 3);
    }
}
