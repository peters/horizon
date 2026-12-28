use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// Callback invoked when a [`DeviceFrameSlot`] receives or clears a frame.
pub type DeviceEventWaker = Arc<dyn Fn() + Send + Sync>;

/// Lazy off-UI-thread reader returning the latest live VNC desktop frame.
pub type DeviceFrameReader = Arc<dyn Fn() -> Option<DeviceFrame> + Send + Sync>;

/// Off-UI-thread liveness probe for an attached device session.
pub type DeviceLiveFn = Arc<dyn Fn() -> bool + Send + Sync>;

/// Off-UI-thread VNC input command forwarded to an active local device session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceInputCommand {
    /// Absolute framebuffer pointer position `(x, y)` and RFB button bitmask.
    Pointer { x: u16, y: u16, button_mask: u8 },
    /// Scroll wheel step deltas at framebuffer position `(x, y)`.
    Scroll { x: u16, y: u16, delta_x: i32, delta_y: i32 },
    /// X11 keysym press or release.
    Key { keysym: u32, down: bool },
    /// UTF-8 text injection.
    Text(String),
}

/// Off-UI-thread input sink registered by an active local device session.
pub type DeviceInputDispatcher = Arc<dyn Fn(DeviceInputCommand) -> bool + Send + Sync>;

/// A single validated tightly packed `RGBA8` device desktop frame (top-down).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// Monotonic frame sequence number (`0` only if constructed without a sequence).
    pub seq: u64,
}

impl DeviceFrame {
    /// Upper bound on pixels per frame (`3840 × 2160` = `8_294_400` pixels, matching `appctl-vnc`).
    pub const MAX_PIXELS: u64 = 8_294_400;

    /// Build a validated tightly packed `RGBA8` frame.
    ///
    /// Returns `None` if either dimension is zero, the pixel count exceeds
    /// [`Self::MAX_PIXELS`], or `rgba.len()` does not match `width * height * 4`.
    #[must_use]
    pub fn new(width: u32, height: u32, rgba: Vec<u8>, seq: u64) -> Option<Self> {
        let expected = expected_byte_len(width, height, 4)?;
        if rgba.len() != expected {
            return None;
        }
        Some(Self {
            width,
            height,
            rgba,
            seq,
        })
    }
}

fn expected_byte_len(width: u32, height: u32, channels: usize) -> Option<usize> {
    if width == 0 || height == 0 {
        return None;
    }
    let pixels = u64::from(width).checked_mul(u64::from(height))?;
    if pixels > DeviceFrame::MAX_PIXELS {
        return None;
    }
    usize::try_from(pixels).ok()?.checked_mul(channels)
}

/// Thread-safe latest-frame slot for mirrored or pushed `RGBA8` device frames.
#[derive(Default)]
pub struct DeviceFrameSlot {
    frame: Mutex<Option<Arc<DeviceFrame>>>,
    seq: AtomicU64,
    waker: Mutex<Option<DeviceEventWaker>>,
}

impl fmt::Debug for DeviceFrameSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let frame_summary = self
            .frame
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|frame| (frame.width, frame.height, frame.seq));
        let has_waker = self.waker.lock().unwrap_or_else(PoisonError::into_inner).is_some();
        f.debug_struct("DeviceFrameSlot")
            .field("frame", &frame_summary)
            .field("seq", &self.seq.load(Ordering::Acquire))
            .field("has_waker", &has_waker)
            .finish()
    }
}

impl DeviceFrameSlot {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Store a validated `RGBA8` frame, advance the monotonic sequence, and wake listeners.
    ///
    /// Invalid dimensions or byte counts leave the existing frame and sequence untouched.
    #[must_use]
    pub fn store_rgba(&self, width: u32, height: u32, rgba: Vec<u8>) -> bool {
        if !self.stage_rgba(width, height, rgba) {
            return false;
        }
        self.wake();
        true
    }

    /// The caller can change the image under a grant lock and wake the UI after unlocking.
    pub(crate) fn stage_rgba(&self, width: u32, height: u32, rgba: Vec<u8>) -> bool {
        let Some(expected) = expected_byte_len(width, height, 4) else {
            return false;
        };
        if rgba.len() != expected {
            return false;
        }
        {
            let mut guard = self.frame.lock().unwrap_or_else(PoisonError::into_inner);
            let next_seq = self.seq.fetch_add(1, Ordering::AcqRel).saturating_add(1);
            *guard = Some(Arc::new(DeviceFrame {
                width,
                height,
                rgba,
                seq: next_seq,
            }));
        }
        true
    }

    /// Convert a tightly packed `RGB8` buffer to opaque `RGBA8` (`alpha = 255`) and store it.
    ///
    /// Invalid dimensions or byte counts leave the existing frame and sequence untouched.
    #[must_use]
    pub fn store_rgb(&self, width: u32, height: u32, rgb: &[u8]) -> bool {
        Self::rgba_from_rgb(width, height, rgb).is_some_and(|rgba| self.store_rgba(width, height, rgba))
    }

    pub(crate) fn rgba_from_rgb(width: u32, height: u32, rgb: &[u8]) -> Option<Vec<u8>> {
        if rgb.len() != expected_byte_len(width, height, 3)? {
            return None;
        }
        let expected_rgba = expected_byte_len(width, height, 4)?;
        let mut rgba = Vec::with_capacity(expected_rgba);
        for &[r, g, b] in rgb.as_chunks::<3>().0 {
            rgba.extend_from_slice(&[r, g, b, u8::MAX]);
        }
        Some(rgba)
    }

    /// Return the latest stored frame, if any.
    #[must_use]
    pub fn latest(&self) -> Option<Arc<DeviceFrame>> {
        self.frame.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Return the latest stored frame's `(width, height)` without cloning its pixel buffer.
    #[must_use]
    pub fn latest_dims(&self) -> Option<(u32, u32)> {
        self.frame
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|frame| (frame.width, frame.height))
    }

    /// Return the monotonic sequence counter of the last stored frame (`0` before the first store).
    #[must_use]
    pub fn latest_seq(&self) -> u64 {
        self.seq.load(Ordering::Acquire)
    }

    /// Register or replace the callback invoked when frames arrive or are cleared.
    pub fn set_waker(&self, waker: DeviceEventWaker) {
        *self.waker.lock().unwrap_or_else(PoisonError::into_inner) = Some(waker);
    }

    /// True when no wake callback has been registered yet.
    #[must_use]
    pub fn needs_waker(&self) -> bool {
        self.waker.lock().unwrap_or_else(PoisonError::into_inner).is_none()
    }

    /// Drop any stored frame while keeping the sequence counter monotonic.
    pub fn clear(&self) {
        if self.clear_silent() {
            self.wake();
        }
    }

    pub(crate) fn clear_silent(&self) -> bool {
        self.frame
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .is_some()
    }

    pub(crate) fn notify_waker(&self) {
        self.wake();
    }

    fn wake(&self) {
        let waker = self.waker.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(callback) = waker {
            callback();
        }
    }
}

enum LiveFrameReader {
    Owned(DeviceFrameReader),
    Shared(Arc<dyn Fn() -> Option<Arc<DeviceFrame>> + Send + Sync>),
}

struct LiveDeviceSource {
    reader: LiveFrameReader,
    live_check: DeviceLiveFn,
}

type DeviceSyncRateListener = Arc<dyn Fn(u32) + Send + Sync>;

/// Off-UI-thread bridge connecting a [`crate::DevicePanelState`] to either a live
/// local VNC session or a mirrored [`DeviceFrameSlot`].
pub struct DeviceSessionBridge {
    frame_slot: Arc<DeviceFrameSlot>,
    live: Mutex<Option<LiveDeviceSource>>,
    input_dispatcher: Mutex<Option<DeviceInputDispatcher>>,
    cached_dims: Arc<AtomicU64>,
    sync_demanded_fps: AtomicU32,
    has_sync_wake: AtomicBool,
    sync_wake: Mutex<Option<DeviceEventWaker>>,
    sync_rate_listener: Mutex<Option<DeviceSyncRateListener>>,
}

pub(crate) fn store_packed_dims(slot: &AtomicU64, width: u32, height: u32) {
    if width > 0 && height > 0 {
        let packed = (u64::from(width) << 32) | u64::from(height);
        slot.store(packed, Ordering::Release);
    }
}

pub(crate) fn load_packed_dims(slot: &AtomicU64) -> Option<(u32, u32)> {
    let packed = slot.load(Ordering::Acquire);
    let width = u32::try_from(packed >> 32).unwrap_or(0);
    let height = u32::try_from(packed & u64::from(u32::MAX)).unwrap_or(0);
    (width > 0 && height > 0).then_some((width, height))
}

impl Default for DeviceSessionBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for DeviceSessionBridge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let has_live_source = self.live.lock().unwrap_or_else(PoisonError::into_inner).is_some();
        let has_input_dispatcher = self
            .input_dispatcher
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some();
        let has_sync_rate_listener = self
            .sync_rate_listener
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some();
        f.debug_struct("DeviceSessionBridge")
            .field("frame_slot", &self.frame_slot)
            .field("has_live_source", &has_live_source)
            .field("has_input_dispatcher", &has_input_dispatcher)
            .field("cached_dims", &self.cached_dims())
            .field("has_sync_wake", &self.has_sync_wake.load(Ordering::Acquire))
            .field("has_sync_rate_listener", &has_sync_rate_listener)
            .field("sync_demanded_fps", &self.sync_demanded_fps())
            .finish_non_exhaustive()
    }
}

impl DeviceSessionBridge {
    #[must_use]
    pub fn new() -> Self {
        Self {
            frame_slot: Arc::new(DeviceFrameSlot::new()),
            live: Mutex::new(None),
            input_dispatcher: Mutex::new(None),
            cached_dims: Arc::new(AtomicU64::new(0)),
            sync_demanded_fps: AtomicU32::new(0),
            has_sync_wake: AtomicBool::new(false),
            sync_wake: Mutex::new(None),
            sync_rate_listener: Mutex::new(None),
        }
    }

    /// Record the latest known live framebuffer `(width, height)` on this bridge so all
    /// [`crate::sync::SyncDeviceHandle`] instances built across catalog rebuilds share it.
    pub fn set_cached_dims(&self, width: u32, height: u32) {
        store_packed_dims(&self.cached_dims, width, height);
    }

    /// Return the latest known live framebuffer `(width, height)`, if non-zero.
    #[must_use]
    pub fn cached_dims(&self) -> Option<(u32, u32)> {
        load_packed_dims(&self.cached_dims)
    }

    /// Return the shared atomic framebuffer dimension slot for [`crate::sync::SyncDeviceHandle`].
    #[must_use]
    pub(crate) fn cached_dims_slot(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.cached_dims)
    }

    /// Attach a lazy live frame reader and liveness check for an active VNC session.
    pub fn attach_live_source(&self, reader: DeviceFrameReader, live_check: DeviceLiveFn) {
        *self.live.lock().unwrap_or_else(PoisonError::into_inner) = Some(LiveDeviceSource {
            reader: LiveFrameReader::Owned(reader),
            live_check,
        });
    }

    /// Attach a zero-copy shared live frame reader and liveness check for an active VNC session.
    pub fn attach_live_arc_source(
        &self,
        reader: impl Fn() -> Option<Arc<DeviceFrame>> + Send + Sync + 'static,
        live_check: DeviceLiveFn,
    ) {
        *self.live.lock().unwrap_or_else(PoisonError::into_inner) = Some(LiveDeviceSource {
            reader: LiveFrameReader::Shared(Arc::new(reader)),
            live_check,
        });
    }

    /// Detach any attached live session source, input dispatcher, rate listener, and cached dims.
    pub fn detach_live_source(&self) {
        *self.live.lock().unwrap_or_else(PoisonError::into_inner) = None;
        *self.input_dispatcher.lock().unwrap_or_else(PoisonError::into_inner) = None;
        *self.sync_rate_listener.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.cached_dims.store(0, Ordering::Release);
    }

    /// Register or clear an off-UI-thread VNC input dispatcher for an active local session.
    pub fn set_input_dispatcher(&self, dispatcher: Option<DeviceInputDispatcher>) {
        *self.input_dispatcher.lock().unwrap_or_else(PoisonError::into_inner) = dispatcher;
    }

    /// Register or clear a callback invoked immediately whenever a watched live VNC source
    /// produces a new frame.
    pub fn set_sync_wake(&self, wake: Option<DeviceEventWaker>) {
        let present = wake.is_some();
        *self.sync_wake.lock().unwrap_or_else(PoisonError::into_inner) = wake;
        self.has_sync_wake.store(present, Ordering::Release);
    }

    /// Notify any active sync watcher wake callback that a live VNC frame arrived.
    ///
    /// Costs one atomic load when no sync watcher is active.
    pub fn notify_live_frame(&self) {
        if !self.has_sync_wake.load(Ordering::Acquire) {
            return;
        }
        let wake = self.sync_wake.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(callback) = wake {
            callback();
        }
    }

    /// Register or clear a callback invoked off-thread when [`Self::set_sync_demanded_fps`] changes.
    pub fn set_sync_rate_listener(&self, listener: Option<Arc<dyn Fn(u32) + Send + Sync>>) {
        let initial = listener.clone();
        *self.sync_rate_listener.lock().unwrap_or_else(PoisonError::into_inner) = listener;
        let current = self.sync_demanded_fps();
        if current > 0
            && let Some(cb) = initial
        {
            cb(current);
        }
    }

    /// Forward an input command to the attached local session dispatcher, if any.
    #[must_use]
    pub fn dispatch_input(&self, command: DeviceInputCommand) -> bool {
        let dispatcher = self
            .input_dispatcher
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        dispatcher.is_some_and(|send| send(command))
    }

    /// Read the latest frame as a shared `Arc`, avoiding full-framebuffer clones on unchanged polls.
    #[must_use]
    pub fn latest_frame_arc(&self) -> Option<Arc<DeviceFrame>> {
        enum ReaderKind {
            Owned(DeviceFrameReader),
            Shared(Arc<dyn Fn() -> Option<Arc<DeviceFrame>> + Send + Sync>),
        }
        let reader = self
            .live
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|source| match &source.reader {
                LiveFrameReader::Owned(r) => ReaderKind::Owned(Arc::clone(r)),
                LiveFrameReader::Shared(r) => ReaderKind::Shared(Arc::clone(r)),
            });
        let frame = match reader {
            Some(ReaderKind::Shared(r)) => r(),
            Some(ReaderKind::Owned(r)) => r().map(Arc::new),
            None => self.frame_slot.latest(),
        };
        if let Some(ref frame) = frame {
            self.set_cached_dims(frame.width, frame.height);
        }
        frame
    }

    /// Read the latest frame from the attached live source, or fall back to [`DeviceFrameSlot`].
    #[must_use]
    pub fn latest_frame(&self) -> Option<DeviceFrame> {
        self.latest_frame_arc().map(Arc::unwrap_or_clone)
    }

    /// Return whether the attached live source is live, or whether [`DeviceFrameSlot`] holds a frame.
    #[must_use]
    pub fn is_live(&self) -> bool {
        let live_check = self
            .live
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|source| Arc::clone(&source.live_check));
        if let Some(live_check) = live_check {
            return live_check();
        }
        self.frame_slot.latest().is_some()
    }

    /// Access the underlying [`DeviceFrameSlot`] for pushed or mirrored frames.
    #[must_use]
    pub fn frame_slot(&self) -> &Arc<DeviceFrameSlot> {
        &self.frame_slot
    }

    /// Record the frame rate (in frames per second) demanded by active sync watchers,
    /// or `0` when no watcher is active.
    pub fn set_sync_demanded_fps(&self, fps: u32) {
        let prev = self.sync_demanded_fps.swap(fps, Ordering::AcqRel);
        if prev != fps {
            let listener = self
                .sync_rate_listener
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            if let Some(cb) = listener {
                cb(fps);
            }
        }
    }

    /// Return the frame rate (in frames per second) demanded by active sync watchers,
    /// or `0` when no watcher is active.
    #[must_use]
    pub fn sync_demanded_fps(&self) -> u32 {
        self.sync_demanded_fps.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

    use super::{DeviceFrame, DeviceFrameSlot, DeviceInputCommand, DeviceSessionBridge};

    #[test]
    fn device_frame_validates_dimensions_and_rgba_length() {
        assert!(DeviceFrame::new(0, 1, Vec::new(), 1).is_none());
        assert!(DeviceFrame::new(1, 0, Vec::new(), 1).is_none());
        assert!(DeviceFrame::new(2, 2, vec![0; 15], 1).is_none());
        assert!(DeviceFrame::new(2, 2, vec![0; 17], 1).is_none());
        assert!(DeviceFrame::new(u32::MAX, u32::MAX, Vec::new(), 1).is_none());
        assert!(DeviceFrame::new(3840, 2161, Vec::new(), 1).is_none());
        assert!(DeviceFrame::new(3841, 2160, Vec::new(), 1).is_none());

        let frame = DeviceFrame::new(2, 1, vec![1, 2, 3, 255, 4, 5, 6, 128], 7).expect("valid frame");
        assert_eq!(frame.width, 2);
        assert_eq!(frame.height, 1);
        assert_eq!(frame.rgba, vec![1, 2, 3, 255, 4, 5, 6, 128]);
        assert_eq!(frame.seq, 7);
    }

    #[test]
    fn frame_slot_stores_rgba_and_rgb_monotonically_with_waker_and_clear() {
        let slot = DeviceFrameSlot::new();
        assert!(slot.latest().is_none());
        assert_eq!(slot.latest_seq(), 0);
        assert!(slot.needs_waker());

        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_cb = Arc::clone(&wakes);
        slot.set_waker(Arc::new(move || {
            wakes_cb.fetch_add(1, Ordering::AcqRel);
        }));
        assert!(!slot.needs_waker());

        // Invalid stores leave state, sequence, and waker untouched.
        assert!(!slot.store_rgba(0, 1, Vec::new()));
        assert!(!slot.store_rgba(2, 2, vec![0; 12]));
        assert!(!slot.store_rgba(3840, 2161, Vec::new()));
        assert!(!slot.store_rgb(1, 0, &[]));
        assert!(!slot.store_rgb(2, 2, &[0; 10]));
        assert!(!slot.store_rgb(3840, 2161, &[]));
        assert!(slot.latest().is_none());
        assert_eq!(slot.latest_seq(), 0);
        assert_eq!(wakes.load(Ordering::Acquire), 0);

        // Valid RGB8 store expands to RGBA8 with alpha = 255.
        assert!(slot.store_rgb(2, 1, &[10, 20, 30, 40, 50, 60]));
        let first = slot.latest().expect("stored rgb frame");
        assert_eq!(first.width, 2);
        assert_eq!(first.height, 1);
        assert_eq!(first.rgba, vec![10, 20, 30, 255, 40, 50, 60, 255]);
        assert_eq!(first.seq, 1);
        assert_eq!(slot.latest_seq(), 1);
        assert_eq!(wakes.load(Ordering::Acquire), 1);

        // Valid RGBA8 store bumps sequence monotonically.
        assert!(slot.store_rgba(1, 1, vec![7, 8, 9, 200]));
        let second = slot.latest().expect("stored rgba frame");
        assert_eq!(second.width, 1);
        assert_eq!(second.height, 1);
        assert_eq!(second.rgba, vec![7, 8, 9, 200]);
        assert_eq!(second.seq, 2);
        assert_eq!(slot.latest_seq(), 2);
        assert_eq!(wakes.load(Ordering::Acquire), 2);

        // Clearing removes the frame, wakes once, and keeps seq monotonic.
        slot.clear();
        assert!(slot.latest().is_none());
        assert_eq!(slot.latest_seq(), 2);
        assert_eq!(wakes.load(Ordering::Acquire), 3);

        // Second clear on an empty slot does not wake spuriously.
        slot.clear();
        assert_eq!(wakes.load(Ordering::Acquire), 3);

        // Storing after clear continues monotonic sequence numbering.
        assert!(slot.store_rgba(1, 1, vec![1, 2, 3, 255]));
        let third = slot.latest().expect("stored after clear");
        assert_eq!(third.seq, 3);
        assert_eq!(slot.latest_seq(), 3);
        assert_eq!(wakes.load(Ordering::Acquire), 4);
    }

    #[test]
    fn session_bridge_uses_lazy_live_source_and_falls_back_to_frame_slot() {
        let bridge = DeviceSessionBridge::new();
        assert!(!bridge.is_live());
        assert!(bridge.latest_frame().is_none());

        // Fallback to frame_slot when no live source is attached.
        assert!(bridge.frame_slot().store_rgb(1, 1, &[11, 22, 33]));
        assert!(bridge.is_live());
        let fallback = bridge.latest_frame().expect("slot fallback frame");
        assert_eq!(fallback.rgba, vec![11, 22, 33, 255]);
        assert_eq!(fallback.seq, 1);

        // Attaching a live source overrides both latest_frame and is_live lazily.
        let reader_calls = Arc::new(AtomicU64::new(0));
        let reader_calls_cb = Arc::clone(&reader_calls);
        let live_flag = Arc::new(AtomicBool::new(true));
        let live_flag_cb = Arc::clone(&live_flag);

        bridge.attach_live_source(
            Arc::new(move || {
                let call = reader_calls_cb.fetch_add(1, Ordering::AcqRel) + 1;
                DeviceFrame::new(1, 1, vec![99, 88, 77, 255], call)
            }),
            Arc::new(move || live_flag_cb.load(Ordering::Acquire)),
        );

        // Reader must not run until latest_frame() is actually requested.
        assert!(bridge.is_live());
        assert_eq!(reader_calls.load(Ordering::Acquire), 0);

        let live_frame = bridge.latest_frame().expect("live reader frame");
        assert_eq!(reader_calls.load(Ordering::Acquire), 1);
        assert_eq!(live_frame.rgba, vec![99, 88, 77, 255]);
        assert_eq!(live_frame.seq, 1);

        live_flag.store(false, Ordering::Release);
        assert!(!bridge.is_live());
        assert_eq!(reader_calls.load(Ordering::Acquire), 1);

        // Detaching returns to frame_slot fallback.
        bridge.detach_live_source();
        assert!(bridge.is_live());
        let after_detach = bridge.latest_frame().expect("fallback after detach");
        assert_eq!(after_detach.rgba, vec![11, 22, 33, 255]);
        assert_eq!(reader_calls.load(Ordering::Acquire), 1);

        bridge.frame_slot().clear();
        assert!(!bridge.is_live());
        assert!(bridge.latest_frame().is_none());
    }

    #[test]
    fn session_bridge_dispatches_input_and_clears_dispatcher_on_detach() {
        let bridge = DeviceSessionBridge::new();
        let cmd = DeviceInputCommand::Key {
            keysym: 0x0061,
            down: true,
        };
        assert!(!bridge.dispatch_input(cmd.clone()));

        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen_cb = Arc::clone(&seen);
        bridge.set_input_dispatcher(Some(Arc::new(move |ev| {
            seen_cb.lock().expect("lock").push(ev);
            true
        })));
        assert!(bridge.dispatch_input(cmd.clone()));
        assert_eq!(seen.lock().expect("lock").as_slice(), std::slice::from_ref(&cmd));

        bridge.detach_live_source();
        assert!(!bridge.dispatch_input(cmd));
    }

    #[test]
    fn session_bridge_tracks_sync_demanded_fps() {
        let bridge = DeviceSessionBridge::new();
        assert_eq!(bridge.sync_demanded_fps(), 0);
        bridge.set_sync_demanded_fps(30);
        assert_eq!(bridge.sync_demanded_fps(), 30);
        bridge.set_sync_demanded_fps(0);
        assert_eq!(bridge.sync_demanded_fps(), 0);
    }

    #[test]
    fn session_bridge_shared_arc_reader_waker_and_rate_listener() {
        let bridge = DeviceSessionBridge::new();
        let shared = Arc::new(DeviceFrame::new(2, 1, vec![1, 2, 3, 255, 4, 5, 6, 255], 7).expect("frame"));
        let source = Arc::clone(&shared);
        bridge.attach_live_arc_source(move || Some(Arc::clone(&source)), Arc::new(|| true));

        let a = bridge.latest_frame_arc().expect("first arc");
        let b = bridge.latest_frame_arc().expect("second arc");
        assert!(Arc::ptr_eq(&a, &shared));
        assert!(Arc::ptr_eq(&a, &b));

        let wakes = Arc::new(AtomicUsize::new(0));
        bridge.notify_live_frame();
        assert_eq!(wakes.load(Ordering::Acquire), 0);
        let wakes_cb = Arc::clone(&wakes);
        bridge.set_sync_wake(Some(Arc::new(move || {
            wakes_cb.fetch_add(1, Ordering::AcqRel);
        })));
        bridge.notify_live_frame();
        assert_eq!(wakes.load(Ordering::Acquire), 1);
        bridge.set_sync_wake(None);
        bridge.notify_live_frame();
        assert_eq!(wakes.load(Ordering::Acquire), 1);

        let seen_rates = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen_cb = Arc::clone(&seen_rates);
        bridge.set_sync_demanded_fps(24);
        bridge.set_sync_rate_listener(Some(Arc::new(move |fps| {
            seen_cb.lock().expect("lock").push(fps);
        })));
        bridge.set_sync_demanded_fps(24);
        bridge.set_sync_demanded_fps(30);
        bridge.set_sync_demanded_fps(0);
        bridge.detach_live_source();
        bridge.set_sync_demanded_fps(15);
        assert_eq!(*seen_rates.lock().expect("lock"), vec![24, 30, 0]);
    }

    #[test]
    fn session_bridge_shares_cached_dims_updates_on_frame_read_and_clears_on_detach() {
        let bridge = DeviceSessionBridge::new();
        assert_eq!(bridge.cached_dims(), None);

        // Zero dimensions are ignored.
        bridge.set_cached_dims(0, 1_080);
        bridge.set_cached_dims(1_920, 0);
        assert_eq!(bridge.cached_dims(), None);

        bridge.set_cached_dims(2_560, 1_440);
        assert_eq!(bridge.cached_dims(), Some((2_560, 1_440)));

        // Shared atomic slot observes updates made through the bridge.
        let slot = bridge.cached_dims_slot();
        assert!(Arc::ptr_eq(&slot, &bridge.cached_dims_slot()));

        // Reading a live frame updates cached_dims to the live framebuffer geometry.
        let portrait = Arc::new(DeviceFrame::new(3, 5, vec![255; 3 * 5 * 4], 4).expect("frame"));
        let source = Arc::clone(&portrait);
        bridge.attach_live_arc_source(move || Some(Arc::clone(&source)), Arc::new(|| true));
        let _ = bridge.latest_frame_arc();
        assert_eq!(bridge.cached_dims(), Some((3, 5)));

        // Detaching clears stale dimensions from the disconnected session.
        bridge.detach_live_source();
        assert_eq!(bridge.cached_dims(), None);
    }
}
