use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    BrowserFrame, BrowserFrameAck, BrowserFrameFormat, BrowserWatch, BrowserWatchTarget, EnvelopePayload,
};

use super::{PanelKey, SharedSub, SubRun, send_payload};
use crate::sync::browser::{
    AwayBrowserPicture, AwayPictureInputs, BROWSER_VIDEO_ADVERTISED, BrowserPictureFormat, LibraryJpegReason,
    SyncBrowserMirrorHandle, WeakBrowserMirrorHandle, decode_browser_frame_rgb, library_state_jpeg_reason,
    resolve_away_picture,
};
use crate::sync::device_video::{
    DeviceH264DecoderFactory, DeviceVideoLibraryManager, H264AccessUnit, H264DecodeOutcome, H264PanelDecodeStream,
    OpenH264DecoderFactory,
};

/// Build the subscriber `Hello` capability list, including `browser-video-v1` only when
/// `browser_video` is true.
#[cfg(test)]
pub(crate) fn subscriber_hello_capabilities(browser_video: bool) -> Vec<String> {
    crate::sync::capabilities::sub_hello_capabilities(browser_video, false)
}

/// Minimum interval between key frame requests (`key_frame_epoch` bumps) for one panel.
pub(crate) const KEY_FRAME_REQUEST_INTERVAL: Duration = Duration::from_secs(1);

/// Consecutive H.264 decode failures on one panel before marking the runtime library failed
/// and falling back to JPEG until the app starts again.
pub(crate) const MAX_CONSECUTIVE_DECODE_FAILURES: u8 = 3;

/// Process-lifetime subscriber browser H.264 runtime state shared across reconnects.
pub(super) struct BrowserVideoRuntime {
    enabled: bool,
    allow_codec: bool,
    library: Arc<DeviceVideoLibraryManager>,
    #[cfg(test)]
    factory_override: Option<Arc<dyn DeviceH264DecoderFactory>>,
}

impl Default for BrowserVideoRuntime {
    fn default() -> Self {
        Self::new(
            BROWSER_VIDEO_ADVERTISED,
            false,
            Arc::new(DeviceVideoLibraryManager::default()),
        )
    }
}

impl BrowserVideoRuntime {
    pub(super) fn for_subscriber(
        shared: &Arc<SharedSub>,
        horizon_root: Option<std::path::PathBuf>,
        allow_codec: bool,
    ) -> Arc<Self> {
        let wake_ref = Arc::downgrade(shared);
        let wake = Arc::new(move || {
            if let Some(sh) = wake_ref.upgrade() {
                sh.wake_io();
            }
        });
        let allow_h264 = BROWSER_VIDEO_ADVERTISED && allow_codec;
        let library = Arc::new(DeviceVideoLibraryManager::new(horizon_root, allow_h264, Some(wake)));
        Arc::new(Self::new(BROWSER_VIDEO_ADVERTISED, allow_codec, library))
    }

    pub(super) fn new(enabled: bool, allow_codec: bool, library: Arc<DeviceVideoLibraryManager>) -> Self {
        Self {
            enabled,
            allow_codec,
            library,
            #[cfg(test)]
            factory_override: None,
        }
    }

    #[cfg(test)]
    pub(super) fn with_test_factory(
        enabled: bool,
        allow_codec: bool,
        library: Arc<DeviceVideoLibraryManager>,
        factory: Option<Arc<dyn DeviceH264DecoderFactory>>,
    ) -> Self {
        Self {
            enabled,
            allow_codec,
            library,
            factory_override: factory,
        }
    }

    pub(super) fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub(super) fn allow_codec(&self) -> bool {
        self.allow_codec
    }

    pub(super) fn library_reason(&self) -> Option<LibraryJpegReason> {
        self.library.with_state(library_state_jpeg_reason)
    }

    pub(super) fn allows_h264(&self) -> bool {
        self.enabled && self.allow_codec
    }

    /// True when the subscriber may advertise `browser-video-v1` in `Hello`.
    pub(super) fn can_advertise(&self) -> bool {
        self.allows_h264() && self.library.is_ready()
    }

    pub(super) fn request_library_if_needed(&self, has_watches: bool) {
        if has_watches && self.allows_h264() {
            let _ = self.library.request_ready();
        }
    }

    pub(super) fn direct_decoder_path(&self) -> Option<std::path::PathBuf> {
        if self.allows_h264() {
            self.library.ready_path()
        } else {
            None
        }
    }

    pub(super) fn active_factory(&self) -> Option<Arc<dyn DeviceH264DecoderFactory>> {
        if !self.can_advertise() {
            return None;
        }
        #[cfg(test)]
        if let Some(factory) = &self.factory_override {
            return Some(Arc::clone(factory));
        }
        self.library
            .ready_path()
            .map(|path| Arc::new(OpenH264DecoderFactory::new_browser(path)) as Arc<dyn DeviceH264DecoderFactory>)
    }
}

#[derive(Default)]
struct PanelVideoState {
    stream: H264PanelDecodeStream,
    consecutive_failures: u8,
}

#[derive(Default)]
struct KeyFrameEpochState {
    epoch: u64,
    needs_key_frame: bool,
    last_requested_at: Option<Instant>,
}

impl KeyFrameEpochState {
    fn request(&mut self, now: Instant) -> bool {
        self.needs_key_frame = true;
        if self
            .last_requested_at
            .is_some_and(|prev| now.saturating_duration_since(prev) < KEY_FRAME_REQUEST_INTERVAL)
        {
            return false;
        }
        self.epoch = self.epoch.saturating_add(1);
        self.last_requested_at = Some(now);
        true
    }

    fn on_key_frame_decoded(&mut self) {
        self.needs_key_frame = false;
    }

    fn on_unwatched(&mut self) {
        // Keep `epoch` so it never goes down within one connection.
        self.needs_key_frame = false;
        self.last_requested_at = None;
    }

    fn next_due(&self, now: Instant) -> Option<Duration> {
        if !self.needs_key_frame {
            return None;
        }
        Some(self.last_requested_at.map_or(Duration::ZERO, |prev| {
            KEY_FRAME_REQUEST_INTERVAL.saturating_sub(now.saturating_duration_since(prev))
        }))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LastStatusLibrary {
    #[default]
    Unset,
    Ready,
    Jpeg(LibraryJpegReason),
}

impl LastStatusLibrary {
    const fn from_reason(reason: Option<LibraryJpegReason>) -> Self {
        match reason {
            Some(reason) => Self::Jpeg(reason),
            None => Self::Ready,
        }
    }
}

/// Per-connection subscriber browser H.264 decode and watch-demand state.
///
/// Dropped automatically when the WebSocket session ends.
#[derive(Default)]
pub(super) struct SessionBrowserVideo {
    advertised: bool,
    hub_supported: bool,
    watched_panels: HashSet<PanelKey>,
    panels: HashMap<PanelKey, PanelVideoState>,
    key_frames: HashMap<PanelKey, KeyFrameEpochState>,
    last_decoded_format: HashMap<PanelKey, BrowserPictureFormat>,
    last_status_library: LastStatusLibrary,
    watch_dirty: bool,
}

impl SessionBrowserVideo {
    pub(super) fn new(advertised: bool, hub_supported: bool) -> Self {
        Self {
            advertised,
            hub_supported,
            watched_panels: HashSet::new(),
            panels: HashMap::new(),
            key_frames: HashMap::new(),
            last_decoded_format: HashMap::new(),
            last_status_library: LastStatusLibrary::Unset,
            watch_dirty: false,
        }
    }

    pub(super) fn is_h264_active(&self) -> bool {
        self.advertised && self.hub_supported
    }

    pub(super) fn capabilities_are_stale(&self, runtime: &BrowserVideoRuntime) -> bool {
        self.advertised != runtime.can_advertise()
    }

    pub(super) fn has_watch_dirty(&self) -> bool {
        self.watch_dirty
    }

    pub(super) fn take_watch_dirty(&mut self) -> bool {
        std::mem::take(&mut self.watch_dirty)
    }

    pub(super) fn next_key_frame_wait(&self, now: Instant) -> Option<Duration> {
        self.key_frames.values().filter_map(|kf| kf.next_due(now)).min()
    }

    pub(super) fn flush_deferred_key_frame_requests(&mut self, now: Instant) {
        for kf in self.key_frames.values_mut() {
            if kf.needs_key_frame
                && kf
                    .last_requested_at
                    .is_none_or(|prev| now.saturating_duration_since(prev) >= KEY_FRAME_REQUEST_INTERVAL)
                && kf.request(now)
            {
                self.watch_dirty = true;
            }
        }
    }

    /// Rewrite `BrowserWatchTarget` format and `key_frame_epoch` for the current connection,
    /// trigger off-UI-thread library readiness when permitted and watched, and drop decoder
    /// state for panels that are no longer watched.
    pub(super) fn prepare_browser_watch(
        &mut self,
        runtime: &BrowserVideoRuntime,
        raw_targets: &[BrowserWatchTarget],
    ) -> BrowserWatch {
        runtime.request_library_if_needed(!raw_targets.is_empty());
        self.watched_panels.clear();
        self.watched_panels
            .extend(raw_targets.iter().map(|t| (t.node_id.clone(), t.panel_id.clone())));
        self.panels.retain(|k, _| self.watched_panels.contains(k));
        self.last_decoded_format.retain(|k, _| self.watched_panels.contains(k));
        for (k, kf) in &mut self.key_frames {
            if !self.watched_panels.contains(k) {
                kf.on_unwatched();
            }
        }
        self.watch_dirty = false;

        let use_h264 = self.is_h264_active();
        let targets = raw_targets
            .iter()
            .map(|t| {
                let mut out = t.clone();
                if use_h264 {
                    out.preferred_format = BrowserFrameFormat::H264 as i32;
                    out.key_frame_epoch = self
                        .key_frames
                        .get(&(out.node_id.clone(), out.panel_id.clone()))
                        .map_or(0, |kf| kf.epoch);
                } else {
                    out.preferred_format = BrowserFrameFormat::Jpeg as i32;
                    out.key_frame_epoch = 0;
                }
                out
            })
            .collect();
        BrowserWatch { targets }
    }

    pub(super) fn picture_status_library_changed(&self, runtime: &BrowserVideoRuntime) -> bool {
        runtime.is_enabled()
            && self.last_status_library != LastStatusLibrary::Unset
            && self.last_status_library != LastStatusLibrary::from_reason(runtime.library_reason())
    }

    fn resolve_panel_picture(
        &self,
        runtime: &BrowserVideoRuntime,
        library_reason: Option<LibraryJpegReason>,
        key: &PanelKey,
    ) -> AwayBrowserPicture {
        resolve_away_picture(AwayPictureInputs {
            allow_codec: runtime.allow_codec(),
            library_reason,
            advertised: self.advertised,
            hub_supported: self.hub_supported,
            last_decoded: self.last_decoded_format.get(key).copied(),
        })
    }

    pub(super) fn panel_picture(&self, runtime: &BrowserVideoRuntime, key: &PanelKey) -> Option<AwayBrowserPicture> {
        if !runtime.is_enabled() {
            return None;
        }
        Some(self.resolve_panel_picture(runtime, runtime.library_reason(), key))
    }

    /// Update each live mirror handle's picture status for the current watch set,
    /// clearing unwatched panels so no stale status remains.
    pub(super) fn sync_watch_pictures(
        &mut self,
        runtime: &BrowserVideoRuntime,
        watched_targets: &[BrowserWatchTarget],
        mirror_handles: &[(PanelKey, Vec<SyncBrowserMirrorHandle>)],
    ) {
        if !runtime.is_enabled() {
            for (_, handles) in mirror_handles {
                apply_picture_to_handles(handles, None);
            }
            return;
        }
        let library_reason = runtime.library_reason();
        self.last_status_library = LastStatusLibrary::from_reason(library_reason);
        let watched: HashSet<(&str, &str)> = watched_targets
            .iter()
            .map(|t| (t.node_id.as_str(), t.panel_id.as_str()))
            .collect();
        for (key, handles) in mirror_handles {
            let status = if watched.contains(&(key.0.as_str(), key.1.as_str())) {
                Some(self.resolve_panel_picture(runtime, library_reason, key))
            } else {
                None
            };
            apply_picture_to_handles(handles, status);
        }
    }

    /// Decode an inbound `BrowserFrame` (JPEG or H.264) on the subscriber worker thread and
    /// push any decoded RGB8 picture into `handles`. Never panics; caller always sends ACK.
    pub(super) fn decode_browser_frame(
        &mut self,
        runtime: &BrowserVideoRuntime,
        frame: &BrowserFrame,
        handles: &[SyncBrowserMirrorHandle],
        now: Instant,
    ) {
        let key = (frame.node_id.clone(), frame.panel_id.clone());
        let watched = self.watched_panels.contains(&key);
        match BrowserFrameFormat::try_from(frame.format).ok() {
            Some(BrowserFrameFormat::Jpeg) => {
                self.panels.remove(&key);
                // The home sends JPEG now, so a key frame request that is still open has no use.
                if let Some(kf) = self.key_frames.get_mut(&key) {
                    kf.on_key_frame_decoded();
                }
                if handles.is_empty() {
                    return;
                }
                let existing_arc = handles[0].frame_slot().latest();
                let existing = existing_arc.as_deref().map(|f| (f.width, f.height, f.rgb.as_slice()));
                if let Some((w, h, rgb)) = decode_browser_frame_rgb(frame, existing) {
                    apply_decoded_rgb_to_handles(handles, w, h, rgb);
                    apply_scroll_overlay_to_handles(handles, frame.scroll_overlay.as_ref());
                    if watched {
                        self.last_decoded_format.insert(key.clone(), BrowserPictureFormat::Jpeg);
                        apply_picture_to_handles(handles, self.panel_picture(runtime, &key));
                    }
                }
            }
            Some(BrowserFrameFormat::H264) => {
                if handles.is_empty() {
                    return;
                }
                let Some(factory) = runtime.active_factory() else {
                    return;
                };
                let entry = self.panels.entry(key.clone()).or_default();
                let outcome = entry.stream.decode_frame(
                    factory.as_ref(),
                    H264AccessUnit {
                        stream_id: frame.stream_id,
                        frame_rev: frame.frame_rev,
                        key_frame: frame.key_frame,
                        data: &frame.data,
                    },
                );
                match outcome {
                    H264DecodeOutcome::Frame(decoded) => {
                        entry.consecutive_failures = 0;
                        if let Some(kf) = self.key_frames.get_mut(&key) {
                            kf.on_key_frame_decoded();
                        }
                        apply_decoded_rgb_to_handles(handles, decoded.width, decoded.height, decoded.rgb);
                        apply_scroll_overlay_to_handles(handles, frame.scroll_overlay.as_ref());
                        if watched {
                            self.last_decoded_format.insert(key.clone(), BrowserPictureFormat::H264);
                            apply_picture_to_handles(handles, self.panel_picture(runtime, &key));
                        }
                    }
                    H264DecodeOutcome::NoPictureYet => {
                        if frame.key_frame
                            && let Some(kf) = self.key_frames.get_mut(&key)
                        {
                            kf.on_key_frame_decoded();
                        }
                    }
                    H264DecodeOutcome::NeedsKeyFrame => {
                        if self.key_frames.entry(key).or_default().request(now) {
                            self.watch_dirty = true;
                        }
                    }
                    H264DecodeOutcome::DecodeError(err) => {
                        tracing::warn!(
                            node_id = %frame.node_id,
                            panel_id = %frame.panel_id,
                            error = %err,
                            "H.264 browser decode failed"
                        );
                        entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
                        if entry.consecutive_failures >= MAX_CONSECUTIVE_DECODE_FAILURES {
                            runtime.library.mark_failed(&err.to_string());
                            self.panels.clear();
                            self.last_decoded_format.clear();
                            if watched {
                                apply_picture_to_handles(handles, self.panel_picture(runtime, &key));
                            }
                        } else if self.key_frames.entry(key).or_default().request(now) {
                            self.watch_dirty = true;
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

pub(super) fn apply_browser_frame(ctx: &mut SubRun<'_>, video_rt: &BrowserVideoRuntime, frame: &BrowserFrame) -> bool {
    let key = (frame.node_id.clone(), frame.panel_id.clone());
    let now = Instant::now();
    let (handles, log_snap) = {
        let mut m = ctx.2.lock();
        let log_snap = m.input_latency.record_browser_frame(&key, now);
        let hs = m
            .browser_mirrors
            .get_mut(&key)
            .map_or_else(Vec::new, live_browser_handles);
        (hs, log_snap)
    };
    if let Some(snap) = log_snap {
        crate::sync::latency::log_latency_snapshot(&snap);
    }
    ctx.3.browser_video.decode_browser_frame(video_rt, frame, &handles, now);
    send_payload(
        ctx.0,
        EnvelopePayload::BrowserFrameAck(BrowserFrameAck {
            node_id: frame.node_id.clone(),
            panel_id: frame.panel_id.clone(),
            frame_rev: frame.frame_rev,
        }),
    )
    .is_ok()
}

pub(super) fn collect_browser_mirrors(
    mirrors: &mut HashMap<PanelKey, Vec<WeakBrowserMirrorHandle>>,
) -> Vec<(PanelKey, Vec<SyncBrowserMirrorHandle>)> {
    mirrors
        .iter_mut()
        .map(|(key, slot)| (key.clone(), live_browser_handles(slot)))
        .collect()
}

pub(super) fn clear_browser_pictures(handles: Vec<SyncBrowserMirrorHandle>) {
    for handle in handles {
        handle.set_picture(None);
    }
}

pub(super) fn live_browser_handles(slot: &mut Vec<WeakBrowserMirrorHandle>) -> Vec<SyncBrowserMirrorHandle> {
    let mut out = Vec::with_capacity(slot.len());
    slot.retain(|w| SyncBrowserMirrorHandle::from_weak(w).map(|h| out.push(h)).is_some());
    out
}

fn apply_decoded_rgb_to_handles(handles: &[SyncBrowserMirrorHandle], width: u32, height: u32, rgb: Vec<u8>) {
    for (idx, handle) in handles.iter().enumerate() {
        if idx + 1 == handles.len() {
            handle.apply_decoded_rgb(width, height, rgb);
            break;
        }
        handle.apply_decoded_rgb(width, height, rgb.clone());
    }
}

fn apply_scroll_overlay_to_handles(
    handles: &[SyncBrowserMirrorHandle],
    overlay: Option<&horizon_sync_protocol::BrowserScrollOverlay>,
) {
    for handle in handles {
        handle.apply_scroll_overlay(overlay);
    }
}

fn apply_picture_to_handles(handles: &[SyncBrowserMirrorHandle], picture: Option<AwayBrowserPicture>) {
    for handle in handles {
        handle.set_picture(picture);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use browserctl_core::FrameSlot;
    use horizon_sync_protocol::{
        BrowserFrame, BrowserFrameFormat, BrowserWatchTarget, CAPABILITY_BROWSER_VIDEO_V1, DeviceRole,
    };

    use super::*;
    use crate::sync::device_video::{
        DecodedRgbFrame, DeviceH264Decoder, DeviceH264DecoderFactory, DeviceVideoError, DeviceVideoLibraryState,
    };
    use crate::sync::frame_jpeg::encode_rgb_jpeg;

    enum FakeReply {
        Frame([u8; 3]),
        Error,
    }

    struct FakeDecoderFactory {
        replies: Arc<Mutex<VecDeque<FakeReply>>>,
    }

    impl FakeDecoderFactory {
        fn new(replies: impl IntoIterator<Item = FakeReply>) -> Arc<Self> {
            Arc::new(Self {
                replies: Arc::new(Mutex::new(replies.into_iter().collect())),
            })
        }
    }

    struct FakeDecoder {
        replies: Arc<Mutex<VecDeque<FakeReply>>>,
    }

    impl DeviceH264DecoderFactory for FakeDecoderFactory {
        fn create(&self) -> Result<Box<dyn DeviceH264Decoder>, DeviceVideoError> {
            Ok(Box::new(FakeDecoder {
                replies: Arc::clone(&self.replies),
            }))
        }
    }

    impl DeviceH264Decoder for FakeDecoder {
        fn decode(&mut self, _access_unit: &[u8]) -> Result<Option<DecodedRgbFrame>, DeviceVideoError> {
            let reply = self
                .replies
                .lock()
                .expect("lock")
                .pop_front()
                .unwrap_or(FakeReply::Frame([1, 2, 3]));
            match reply {
                FakeReply::Frame(rgb_px) => {
                    let mut rgb = Vec::with_capacity(4 * 2 * 3);
                    for _ in 0..(4 * 2) {
                        rgb.extend_from_slice(&rgb_px);
                    }
                    Ok(Some(DecodedRgbFrame {
                        width: 4,
                        height: 2,
                        rgb,
                    }))
                }
                FakeReply::Error => Err(DeviceVideoError::DecodeFailed("synthetic decode error".into())),
            }
        }
    }

    fn watch_target(panel_id: &str) -> BrowserWatchTarget {
        BrowserWatchTarget {
            node_id: "node-a".into(),
            panel_id: panel_id.into(),
            max_width: 640,
            max_height: 360,
            max_fps: 10,
            quality: 75,
            preferred_format: BrowserFrameFormat::Jpeg as i32,
            key_frame_epoch: 0,
        }
    }

    fn h264_frame(panel_id: &str, rev: u64, stream_id: u64, key_frame: bool) -> BrowserFrame {
        BrowserFrame {
            node_id: "node-a".into(),
            panel_id: panel_id.into(),
            frame_rev: rev,
            viewport_width: 4,
            viewport_height: 2,
            format: BrowserFrameFormat::H264 as i32,
            data: vec![0x00, 0x00, 0x00, 0x01, if key_frame { 0x65 } else { 0x41 }, 0x99],
            captured_at_ms: rev.saturating_mul(50),
            dirty_rect: None,
            key_frame,
            stream_id,
            scroll_overlay: None,
            field_focus: 0,
        }
    }

    fn jpeg_frame(panel_id: &str, rev: u64, color: [u8; 3]) -> BrowserFrame {
        let mut rgb = Vec::with_capacity(8 * 8 * 3);
        for _ in 0..64 {
            rgb.extend_from_slice(&color);
        }
        let data = encode_rgb_jpeg(8, 8, &rgb, 80).expect("encode jpeg");
        BrowserFrame {
            node_id: "node-a".into(),
            panel_id: panel_id.into(),
            frame_rev: rev,
            viewport_width: 8,
            viewport_height: 8,
            format: BrowserFrameFormat::Jpeg as i32,
            data,
            captured_at_ms: rev.saturating_mul(50),
            dirty_rect: None,
            key_frame: false,
            stream_id: 0,
            scroll_overlay: None,
            field_focus: 0,
        }
    }

    fn test_handle() -> SyncBrowserMirrorHandle {
        SyncBrowserMirrorHandle::new(Arc::new(FrameSlot::new()), DeviceRole::Full, None)
    }

    #[test]
    fn subscriber_hello_includes_browser_video_with_shipped_constant_and_omits_when_disabled() {
        let ready_lib = Arc::new(DeviceVideoLibraryManager::ready_for_test(None));
        let shipped = BrowserVideoRuntime::new(BROWSER_VIDEO_ADVERTISED, true, Arc::clone(&ready_lib));
        assert!(
            shipped.can_advertise(),
            "shipped BROWSER_VIDEO_ADVERTISED=true must advertise browser-video-v1 when ready"
        );
        let shipped_caps = subscriber_hello_capabilities(shipped.can_advertise());
        assert!(shipped_caps.iter().any(|c| c == CAPABILITY_BROWSER_VIDEO_V1));

        let mut shipped_session = SessionBrowserVideo::new(shipped.can_advertise(), true);
        let h264_watch = shipped_session.prepare_browser_watch(&shipped, &[watch_target("br-1")]);
        assert_eq!(h264_watch.targets[0].preferred_format, BrowserFrameFormat::H264 as i32);
        assert_eq!(h264_watch.targets[0].key_frame_epoch, 0);

        // Kill switch off keeps browser-video-v1 off and asks for JPEG even when library is ready.
        let disabled = BrowserVideoRuntime::new(false, true, Arc::clone(&ready_lib));
        assert!(!disabled.can_advertise());
        let disabled_caps = subscriber_hello_capabilities(disabled.can_advertise());
        assert!(!disabled_caps.iter().any(|c| c == CAPABILITY_BROWSER_VIDEO_V1));

        let mut disabled_session = SessionBrowserVideo::new(disabled.can_advertise(), true);
        let jpeg_watch = disabled_session.prepare_browser_watch(&disabled, &[watch_target("br-1")]);
        assert_eq!(jpeg_watch.targets[0].preferred_format, BrowserFrameFormat::Jpeg as i32);
        assert_eq!(jpeg_watch.targets[0].key_frame_epoch, 0);

        // Codec gate off disables advertisement even when library is ready.
        let codec_off = BrowserVideoRuntime::new(BROWSER_VIDEO_ADVERTISED, false, ready_lib);
        assert!(!codec_off.can_advertise());

        // Library not ready disables advertisement even when shipped constant and codec allow H.264.
        let idle_lib = Arc::new(DeviceVideoLibraryManager::with_state_for_test(
            DeviceVideoLibraryState::Idle,
        ));
        let not_ready = BrowserVideoRuntime::new(BROWSER_VIDEO_ADVERTISED, true, idle_lib);
        assert!(!not_ready.can_advertise());
    }

    #[test]
    fn h264_key_delta_gap_epoch_rate_limit_new_stream_and_jpeg_fallback_work() {
        let ready_lib = Arc::new(DeviceVideoLibraryManager::ready_for_test(None));
        let factory = FakeDecoderFactory::new([
            FakeReply::Frame([10, 20, 30]),
            FakeReply::Frame([40, 50, 60]),
            FakeReply::Frame([70, 80, 90]),
        ]);
        let runtime = BrowserVideoRuntime::with_test_factory(true, true, ready_lib, Some(factory));
        let mut session = SessionBrowserVideo::new(true, true);
        let handle = test_handle();
        let handles = [handle.clone()];
        let targets = [watch_target("br-1")];
        let t0 = Instant::now();

        let w0 = session.prepare_browser_watch(&runtime, &targets);
        assert_eq!(w0.targets[0].preferred_format, BrowserFrameFormat::H264 as i32);
        assert_eq!(w0.targets[0].key_frame_epoch, 0);

        // Key frame then delta gives two pictures.
        session.decode_browser_frame(&runtime, &h264_frame("br-1", 1, 1, true), &handles, t0);
        let pic1 = handle.frame_slot().latest().expect("pic1");
        assert_eq!(&pic1.rgb[..3], &[10, 20, 30]);

        session.decode_browser_frame(&runtime, &h264_frame("br-1", 2, 1, false), &handles, t0);
        let pic2 = handle.frame_slot().latest().expect("pic2");
        assert_eq!(&pic2.rgb[..3], &[40, 50, 60]);
        let seq_before_gap = pic2.seq;

        // frame_rev gap (2 -> 4): keeps last picture, bumps key_frame_epoch to 1.
        session.decode_browser_frame(&runtime, &h264_frame("br-1", 4, 1, false), &handles, t0);
        assert_eq!(handle.frame_slot().latest().expect("kept").seq, seq_before_gap);
        assert!(session.has_watch_dirty());
        let w1 = session.prepare_browser_watch(&runtime, &targets);
        assert_eq!(w1.targets[0].key_frame_epoch, 1);

        // Second gap within 1s is rate-limited (epoch stays 1).
        let t_mid = t0 + Duration::from_millis(500);
        session.decode_browser_frame(&runtime, &h264_frame("br-1", 5, 1, false), &handles, t_mid);
        assert!(!session.has_watch_dirty());
        assert_eq!(
            session.prepare_browser_watch(&runtime, &targets).targets[0].key_frame_epoch,
            1
        );

        // After 1s elapses, deferred flush advances epoch to 2.
        let t_due = t0 + KEY_FRAME_REQUEST_INTERVAL;
        session.flush_deferred_key_frame_requests(t_due);
        assert!(session.has_watch_dirty());
        let w2 = session.prepare_browser_watch(&runtime, &targets);
        assert_eq!(w2.targets[0].key_frame_epoch, 2);

        // New stream_id with key frame starts fresh and clears needs_key_frame.
        session.decode_browser_frame(&runtime, &h264_frame("br-1", 6, 2, true), &handles, t_due);
        let pic3 = handle.frame_slot().latest().expect("pic3");
        assert_eq!(&pic3.rgb[..3], &[70, 80, 90]);
        assert!(session.next_key_frame_wait(t_due).is_none());

        // JPEG still works when H.264 was active before, and drops H.264 stream state.
        session.decode_browser_frame(&runtime, &jpeg_frame("br-1", 7, [200, 10, 10]), &handles, t_due);
        let jpeg_pic = handle.frame_slot().latest().expect("jpeg pic");
        assert_eq!((jpeg_pic.width, jpeg_pic.height), (8, 8));
        assert!(jpeg_pic.seq > pic3.seq);
    }

    #[test]
    fn jpeg_frame_ends_an_open_key_frame_request() {
        let ready_lib = Arc::new(DeviceVideoLibraryManager::ready_for_test(None));
        let factory = FakeDecoderFactory::new([FakeReply::Frame([10, 20, 30])]);
        let runtime = BrowserVideoRuntime::with_test_factory(true, true, ready_lib, Some(factory));
        let mut session = SessionBrowserVideo::new(true, true);
        let handles = [test_handle()];
        let targets = [watch_target("br-1")];
        let t0 = Instant::now();

        // A delta frame without a key frame opens a request.
        session.decode_browser_frame(&runtime, &h264_frame("br-1", 1, 1, false), &handles, t0);
        assert_eq!(
            session.prepare_browser_watch(&runtime, &targets).targets[0].key_frame_epoch,
            1
        );
        assert!(session.next_key_frame_wait(t0).is_some());

        // The home changes to JPEG: the request ends and the epoch does not rise again.
        session.decode_browser_frame(&runtime, &jpeg_frame("br-1", 2, [200, 10, 10]), &handles, t0);
        assert!(session.next_key_frame_wait(t0).is_none());
        let later = t0 + KEY_FRAME_REQUEST_INTERVAL * 3;
        session.flush_deferred_key_frame_requests(later);
        assert!(!session.has_watch_dirty());
        assert_eq!(
            session.prepare_browser_watch(&runtime, &targets).targets[0].key_frame_epoch,
            1
        );
    }

    #[test]
    fn three_consecutive_decode_failures_mark_library_failed_and_make_capability_stale() {
        let ready_lib = Arc::new(DeviceVideoLibraryManager::ready_for_test(None));
        let factory = FakeDecoderFactory::new([FakeReply::Error, FakeReply::Error, FakeReply::Error]);
        let runtime = BrowserVideoRuntime::with_test_factory(true, true, Arc::clone(&ready_lib), Some(factory));
        let mut session = SessionBrowserVideo::new(true, true);
        let handle = test_handle();
        let handles = [handle];
        let t0 = Instant::now();

        for rev in 1..=2u64 {
            session.decode_browser_frame(&runtime, &h264_frame("br-1", rev, 1, true), &handles, t0);
            assert!(ready_lib.is_ready());
            assert!(!session.capabilities_are_stale(&runtime));
        }

        // Third consecutive failure marks the library failed and triggers reconnect without capability.
        session.decode_browser_frame(&runtime, &h264_frame("br-1", 3, 1, true), &handles, t0);
        assert!(matches!(ready_lib.state(), DeviceVideoLibraryState::Failed(_)));
        assert!(!ready_lib.is_ready());
        assert!(session.capabilities_are_stale(&runtime));
    }

    #[test]
    fn h264_frame_without_decoder_drops_cleanly_without_panic() {
        let runtime = BrowserVideoRuntime::default();
        let mut session = SessionBrowserVideo::new(false, false);
        let handle = test_handle();
        session.decode_browser_frame(
            &runtime,
            &h264_frame("br-1", 1, 1, true),
            std::slice::from_ref(&handle),
            Instant::now(),
        );
        assert!(handle.frame_slot().latest().is_none());
    }

    fn start_subscriber_with_browser_video(
        config: crate::sync::SyncSubscriberConfig,
        browser_video_enabled: bool,
        library: Arc<DeviceVideoLibraryManager>,
        factory: Option<Arc<dyn DeviceH264DecoderFactory>>,
    ) -> crate::sync::PubResult<crate::sync::SyncSubscriber> {
        use super::super::{
            SharedSub, SubscriberMem, SyncSubscriber, SyncSubscriberCache, now_ms, run_subscriber_worker,
        };

        config.validate()?;
        let mut cache = SyncSubscriberCache::open(&config.cache_path, &config.device_id, config.retention)?;
        cache.persist_inputs(&[], now_ms())?;
        let mut m = SubscriberMem::default();
        (m.dirty.1, (m.core.1, m.core.3, m.mirrors, (m.outbox.0, m.outbox.2))) = (true, cache.load_snapshot()?);
        m.dismissed = cache.load_dismissed_panels()?;
        let pol = (config.device_id.clone(), config.role, config.retention);
        let shared = Arc::new(SharedSub::new(pol, m));
        let bg = Arc::clone(&shared);
        let video_rt = Arc::new(BrowserVideoRuntime::with_test_factory(
            browser_video_enabled,
            config.allow_browser_video_h264,
            library,
            factory,
        ));
        let b = std::thread::Builder::new().name("horizon-sync-sub-test".into());
        let spawn = move || run_subscriber_worker(config, cache, &bg, &video_rt);
        Ok(SyncSubscriber(shared, Some(b.spawn(spawn)?)))
    }

    struct ColorTagEncoderFactory;
    struct ColorTagEncoder {
        width: u32,
        height: u32,
    }

    impl crate::sync::device_video::DeviceH264EncoderFactory for ColorTagEncoderFactory {
        fn create(
            &self,
            params: crate::sync::device_video::H264EncodeParams,
        ) -> Result<Box<dyn crate::sync::device_video::DeviceH264Encoder>, DeviceVideoError> {
            Ok(Box::new(ColorTagEncoder {
                width: params.width,
                height: params.height,
            }))
        }
    }

    impl crate::sync::device_video::DeviceH264Encoder for ColorTagEncoder {
        fn encode_rgba(
            &mut self,
            rgba: &[u8],
            width: u32,
            height: u32,
            force_key_frame: bool,
        ) -> Result<crate::sync::device_video::EncodedH264Frame, DeviceVideoError> {
            let color = [rgba[0], rgba[1], rgba[2]];
            let mut data = vec![0x00, 0x00, 0x00, 0x01, if force_key_frame { 0x65 } else { 0x41 }];
            data.extend_from_slice(&width.to_be_bytes());
            data.extend_from_slice(&height.to_be_bytes());
            data.extend_from_slice(&color);
            Ok(crate::sync::device_video::EncodedH264Frame {
                data,
                key_frame: force_key_frame,
            })
        }

        fn encode_rgb(
            &mut self,
            rgb: &[u8],
            width: u32,
            height: u32,
            force_key_frame: bool,
        ) -> Result<crate::sync::device_video::EncodedH264Frame, DeviceVideoError> {
            assert_eq!((width, height), (self.width, self.height));
            let color = [rgb[0], rgb[1], rgb[2]];
            let mut data = vec![0x00, 0x00, 0x00, 0x01, if force_key_frame { 0x65 } else { 0x41 }];
            data.extend_from_slice(&width.to_be_bytes());
            data.extend_from_slice(&height.to_be_bytes());
            data.extend_from_slice(&color);
            Ok(crate::sync::device_video::EncodedH264Frame {
                data,
                key_frame: force_key_frame,
            })
        }
    }

    struct ColorTagDecoderFactory {
        decoded_count: Arc<std::sync::atomic::AtomicUsize>,
    }

    struct ColorTagDecoder {
        decoded_count: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl DeviceH264DecoderFactory for ColorTagDecoderFactory {
        fn create(&self) -> Result<Box<dyn DeviceH264Decoder>, DeviceVideoError> {
            Ok(Box::new(ColorTagDecoder {
                decoded_count: Arc::clone(&self.decoded_count),
            }))
        }
    }

    impl DeviceH264Decoder for ColorTagDecoder {
        fn decode(&mut self, access_unit: &[u8]) -> Result<Option<DecodedRgbFrame>, DeviceVideoError> {
            if access_unit.len() < 16 {
                return Err(DeviceVideoError::InvalidBitstream);
            }
            let width = u32::from_be_bytes([access_unit[5], access_unit[6], access_unit[7], access_unit[8]]);
            let height = u32::from_be_bytes([access_unit[9], access_unit[10], access_unit[11], access_unit[12]]);
            let color = [access_unit[13], access_unit[14], access_unit[15]];
            let pixels = (width as usize) * (height as usize);
            let mut rgb = Vec::with_capacity(pixels * 3);
            for _ in 0..pixels {
                rgb.extend_from_slice(&color);
            }
            self.decoded_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(Some(DecodedRgbFrame { width, height, rgb }))
        }
    }

    fn solid_rgb(width: u32, height: u32, color: [u8; 3]) -> Vec<u8> {
        let pixels = (width as usize) * (height as usize);
        let mut rgb = Vec::with_capacity(pixels * 3);
        for _ in 0..pixels {
            rgb.extend_from_slice(&color);
        }
        rgb
    }

    fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if pred() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        pred()
    }

    fn make_browser_catalog(slot: Arc<FrameSlot>) -> crate::sync::SyncNodeCatalog {
        use horizon_sync_protocol::{BrowserPanelMeta, WorkspaceSummary};

        let handle = crate::sync::SyncBrowserHandle::new(slot, Arc::new(|| true), Arc::new(|_| true));
        let meta = BrowserPanelMeta {
            url: "https://example.com".into(),
            page_title: "Example".into(),
            loading: false,
            viewport_width: 320,
            viewport_height: 180,
            can_go_back: false,
            can_go_forward: false,
            browser_host_ref: None,
            engine: 0,
            available_engines: Vec::new(),
            viewport_control: 0,
            handoff: None,
        };
        let ws = WorkspaceSummary {
            workspace_id: "ws-1".into(),
            name: "Work".into(),
            ..Default::default()
        };
        let reg = crate::sync::SyncPanelRegistration::new_browser("br-1", "ws-1", "Browser", meta, handle);
        crate::sync::SyncNodeCatalog {
            workspaces: vec![ws],
            panels: vec![reg],
            machines: Vec::new(),
            pending_restart: None,
            desktops: Vec::new(),
        }
    }

    fn fast_test_sub_cfg(
        url: &str,
        token: &str,
        db: std::path::PathBuf,
        dev_id: &str,
        name: &str,
    ) -> crate::sync::SyncSubscriberConfig {
        let mut cfg = crate::sync::SyncSubscriberConfig::new(
            url,
            crate::sync::SyncSubscriberAuth::bearer(token),
            db,
            dev_id,
            name,
            DeviceRole::Full,
        );
        cfg.poll_interval = Duration::from_millis(15);
        cfg.reconnect_min = Duration::from_millis(50);
        cfg
    }

    #[test]
    fn real_hub_browser_h264_streams_key_delta_and_late_join_receives_cached_group() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use horizon_hub::{HubConfig, start_hub, unix_now_ms};

        use crate::sync::{SyncPublisher, SyncPublisherConfig};

        let tmp = tempfile::tempdir().expect("tmp");
        let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
        hub_cfg.flush_interval = Duration::from_millis(20);
        let hub = start_hub(&hub_cfg).expect("hub");
        let now = unix_now_ms();
        let (tok_pub, tok_sub1, tok_sub2) = hub.with_store(|s| {
            (
                s.issue_device("dev-home", "Home", DeviceRole::Full, "node-a", now)
                    .expect("pub")
                    .bearer_token,
                s.issue_device("dev-away-1", "Away1", DeviceRole::Full, "", now)
                    .expect("sub1")
                    .bearer_token,
                s.issue_device("dev-away-2", "Away2", DeviceRole::Full, "", now)
                    .expect("sub2")
                    .bearer_token,
            )
        });
        let url = format!("ws://{}/sync", hub.local_addr());

        let pub_slot = Arc::new(FrameSlot::new());
        let _ = pub_slot.store_rgb(320, 180, solid_rgb(320, 180, [210, 30, 30]));
        let mut pub_cfg = SyncPublisherConfig::new(&url, &tok_pub, "dev-home", "node-a", "Home");
        pub_cfg.poll_interval = Duration::from_millis(15);
        pub_cfg.reconnect_min = Duration::from_millis(50);
        let pub_lib = Arc::new(DeviceVideoLibraryManager::ready_for_test(None));
        let mut publisher =
            SyncPublisher::start_with_browser_video_for_test(pub_cfg, pub_lib, Arc::new(ColorTagEncoderFactory))
                .expect("start pub");
        publisher.set_catalog(make_browser_catalog(Arc::clone(&pub_slot)));

        let sub1_decoded = Arc::new(AtomicUsize::new(0));
        let sub1_cfg = fast_test_sub_cfg(&url, &tok_sub1, tmp.path().join("sub1.sqlite"), "dev-away-1", "Away1");
        let mut sub1 = start_subscriber_with_browser_video(
            sub1_cfg,
            true,
            Arc::new(DeviceVideoLibraryManager::ready_for_test(None)),
            Some(Arc::new(ColorTagDecoderFactory {
                decoded_count: Arc::clone(&sub1_decoded),
            })),
        )
        .expect("start sub1");

        assert!(wait_until(Duration::from_secs(3), || {
            sub1.board_summary()
                .is_some_and(|b| b.panels.iter().any(|p| p.panel_id == "br-1"))
        }));

        let handle1 = test_handle();
        sub1.attach_browser_mirror("node-a", "br-1", &handle1);
        sub1.set_browser_watches(vec![watch_target("br-1")]);

        // First frame (red key frame) decoded through H.264.
        assert!(wait_until(Duration::from_secs(4), || {
            handle1
                .frame_slot()
                .latest()
                .is_some_and(|f| f.rgb.get(..3) == Some(&[210, 30, 30]))
        }));

        // Second frame (green delta) decoded through H.264.
        let _ = pub_slot.store_rgb(320, 180, solid_rgb(320, 180, [30, 200, 60]));
        assert!(wait_until(Duration::from_secs(4), || {
            handle1
                .frame_slot()
                .latest()
                .is_some_and(|f| f.rgb.get(..3) == Some(&[30, 200, 60]))
        }));
        assert!(sub1_decoded.load(Ordering::SeqCst) >= 2);

        // Late-joining second watcher gets the cached key frame + delta from the hub group
        // without the home painting another frame.
        let sub2_decoded = Arc::new(AtomicUsize::new(0));
        let sub2_cfg = fast_test_sub_cfg(&url, &tok_sub2, tmp.path().join("sub2.sqlite"), "dev-away-2", "Away2");
        let mut sub2 = start_subscriber_with_browser_video(
            sub2_cfg,
            true,
            Arc::new(DeviceVideoLibraryManager::ready_for_test(None)),
            Some(Arc::new(ColorTagDecoderFactory {
                decoded_count: Arc::clone(&sub2_decoded),
            })),
        )
        .expect("start sub2");

        let handle2 = test_handle();
        sub2.attach_browser_mirror("node-a", "br-1", &handle2);
        sub2.set_browser_watches(vec![watch_target("br-1")]);

        assert!(wait_until(Duration::from_secs(4), || {
            handle2
                .frame_slot()
                .latest()
                .is_some_and(|f| f.rgb.get(..3) == Some(&[30, 200, 60]))
        }));
        assert!(sub2_decoded.load(Ordering::SeqCst) >= 2);

        assert!(sub2.shutdown(Duration::from_secs(2)));
        assert!(sub1.shutdown(Duration::from_secs(2)));
        assert!(publisher.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn real_hub_three_decode_failures_reconnect_without_capability_and_fall_back_to_jpeg() {
        use horizon_hub::{HubConfig, start_hub, unix_now_ms};

        use crate::sync::{SyncPublisher, SyncPublisherConfig, SyncSubscriberAuth, SyncSubscriberConfig};

        let tmp = tempfile::tempdir().expect("tmp");
        let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
        hub_cfg.flush_interval = Duration::from_millis(20);
        let hub = start_hub(&hub_cfg).expect("hub");
        let now = unix_now_ms();
        let (home_token, away_token) = hub.with_store(|s| {
            (
                s.issue_device("dev-home", "Home", DeviceRole::Full, "node-a", now)
                    .expect("pub")
                    .bearer_token,
                s.issue_device("dev-away", "Away", DeviceRole::Full, "", now)
                    .expect("sub")
                    .bearer_token,
            )
        });
        let url = format!("ws://{}/sync", hub.local_addr());

        let pub_slot = Arc::new(FrameSlot::new());
        let _ = pub_slot.store_rgb(320, 180, solid_rgb(320, 180, [180, 40, 40]));
        let mut pub_cfg = SyncPublisherConfig::new(&url, &home_token, "dev-home", "node-a", "Home");
        pub_cfg.poll_interval = Duration::from_millis(15);
        pub_cfg.reconnect_min = Duration::from_millis(50);
        let pub_lib = Arc::new(DeviceVideoLibraryManager::ready_for_test(None));
        let mut publisher =
            SyncPublisher::start_with_browser_video_for_test(pub_cfg, pub_lib, Arc::new(ColorTagEncoderFactory))
                .expect("start pub");
        publisher.set_catalog(make_browser_catalog(Arc::clone(&pub_slot)));

        // Always-failing H.264 decoder triggers 3 failures -> library marked Failed -> reconnect
        // without browser-video-v1 -> hub requests JPEG -> subscriber decodes JPEG frame!
        let sub_lib = Arc::new(DeviceVideoLibraryManager::ready_for_test(None));
        let failing_factory = FakeDecoderFactory::new([FakeReply::Error, FakeReply::Error, FakeReply::Error]);
        let mut sub_cfg = SyncSubscriberConfig::new(
            &url,
            SyncSubscriberAuth::bearer(&away_token),
            tmp.path().join("sub.sqlite"),
            "dev-away",
            "Away",
            DeviceRole::Full,
        );
        sub_cfg.poll_interval = Duration::from_millis(15);
        sub_cfg.reconnect_min = Duration::from_millis(50);
        let mut sub = start_subscriber_with_browser_video(sub_cfg, true, Arc::clone(&sub_lib), Some(failing_factory))
            .expect("start sub");

        let handle = test_handle();
        sub.attach_browser_mirror("node-a", "br-1", &handle);
        sub.set_browser_watches(vec![watch_target("br-1")]);

        // Drive distinct frames so the publisher emits 3 H.264 key frames (on rising epochs / changes)
        // and then a JPEG frame once the subscriber reconnects without browser-video-v1.
        let mut step = 0u8;
        assert!(wait_until(Duration::from_secs(6), || {
            step = step.wrapping_add(17);
            let _ = pub_slot.store_rgb(320, 180, solid_rgb(320, 180, [step, 200, 80]));
            matches!(sub_lib.state(), DeviceVideoLibraryState::Failed(_)) && handle.frame_slot().latest().is_some()
        }));

        assert!(sub.shutdown(Duration::from_secs(2)));
        assert!(publisher.shutdown(Duration::from_secs(2)));
    }

    #[derive(Clone, Copy, Debug)]
    enum PropReply {
        Frame([u8; 3]),
        NoPicture,
        DecodeError,
        FactoryError,
    }

    #[derive(Clone, Debug)]
    enum PropFrameKind {
        ValidJpeg,
        InvalidJpeg(Vec<u8>),
        H264 {
            stream_id: u64,
            frame_rev: u64,
            key_frame: bool,
            reply: PropReply,
        },
        UnknownFormat {
            format: i32,
            data: Vec<u8>,
        },
    }

    #[derive(Clone, Debug)]
    struct PropSessionStep {
        panel: usize,
        dt_ms: u64,
        kind: PropFrameKind,
        flush_deferred: bool,
    }

    struct PropDecoderFactory {
        reply: Arc<Mutex<PropReply>>,
        created: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl PropDecoderFactory {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                reply: Arc::new(Mutex::new(PropReply::Frame([1, 2, 3]))),
                created: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            })
        }
        fn set_reply(&self, reply: PropReply) {
            *self.reply.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = reply;
        }
        fn created_count(&self) -> usize {
            self.created.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    struct PropDecoder(Arc<Mutex<PropReply>>);

    impl DeviceH264DecoderFactory for PropDecoderFactory {
        fn create(&self) -> Result<Box<dyn DeviceH264Decoder>, DeviceVideoError> {
            self.created.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if matches!(
                *self.reply.lock().unwrap_or_else(std::sync::PoisonError::into_inner),
                PropReply::FactoryError
            ) {
                return Err(DeviceVideoError::DecoderInit("synthetic init error".into()));
            }
            Ok(Box::new(PropDecoder(Arc::clone(&self.reply))))
        }
    }

    impl DeviceH264Decoder for PropDecoder {
        fn decode(&mut self, _access_unit: &[u8]) -> Result<Option<DecodedRgbFrame>, DeviceVideoError> {
            match *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
                PropReply::Frame(px) => Ok(Some(DecodedRgbFrame {
                    width: 4,
                    height: 2,
                    rgb: px.repeat(8),
                })),
                PropReply::NoPicture => Ok(None),
                PropReply::DecodeError | PropReply::FactoryError => {
                    Err(DeviceVideoError::DecodeFailed("synthetic decode error".into()))
                }
            }
        }
    }

    #[derive(Default)]
    struct PanelEpochTracker {
        last_epoch: u64,
        last_rise_at: Option<Instant>,
    }

    fn prop_session_step_strategy() -> impl proptest::strategy::Strategy<Value = PropSessionStep> {
        use proptest::prelude::*;
        let reply = prop_oneof![
            3 => Just(PropReply::Frame([10, 20, 30])),
            1 => Just(PropReply::NoPicture),
            2 => Just(PropReply::DecodeError),
            1 => Just(PropReply::FactoryError),
        ];
        let h264 = (
            prop_oneof![Just(0u64), Just(1), Just(2), Just(u64::MAX)],
            prop_oneof![Just(0u64), 1u64..=8, Just(u64::MAX)],
            any::<bool>(),
            reply,
        )
            .prop_map(|(stream_id, frame_rev, key_frame, reply)| PropFrameKind::H264 {
                stream_id,
                frame_rev,
                key_frame,
                reply,
            });
        let kind = prop_oneof![
            2 => Just(PropFrameKind::ValidJpeg),
            2 => proptest::collection::vec(any::<u8>(), 0..=32).prop_map(PropFrameKind::InvalidJpeg),
            5 => h264,
            1 => (prop_oneof![Just(0i32), Just(-1), Just(99), any::<i32>()], proptest::collection::vec(any::<u8>(), 0..=16))
                .prop_map(|(format, data)| PropFrameKind::UnknownFormat { format, data }),
        ];
        (0usize..2, 0u64..=1_500, kind, any::<bool>()).prop_map(|(panel, dt_ms, kind, flush_deferred)| {
            PropSessionStep {
                panel,
                dt_ms,
                kind,
                flush_deferred,
            }
        })
    }

    fn build_prop_frame(panel_id: &str, step_idx: usize, valid_jpeg: &[u8], kind: &PropFrameKind) -> BrowserFrame {
        let rev = u64::try_from(step_idx + 1).expect("rev");
        let (format, data) = match kind {
            PropFrameKind::ValidJpeg => (BrowserFrameFormat::Jpeg as i32, valid_jpeg.to_vec()),
            PropFrameKind::InvalidJpeg(bytes) => (BrowserFrameFormat::Jpeg as i32, bytes.clone()),
            PropFrameKind::H264 {
                stream_id,
                frame_rev,
                key_frame,
                ..
            } => {
                return h264_frame(panel_id, *frame_rev, *stream_id, *key_frame);
            }
            PropFrameKind::UnknownFormat { format, data } => (*format, data.clone()),
        };
        BrowserFrame {
            node_id: "node-a".into(),
            panel_id: panel_id.into(),
            frame_rev: rev,
            viewport_width: 8,
            viewport_height: 8,
            format,
            data,
            captured_at_ms: rev.saturating_mul(50),
            dirty_rect: None,
            key_frame: false,
            stream_id: 0,
            scroll_overlay: None,
            field_focus: 0,
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(128))]

        #[test]
        fn session_browser_video_property_invariants(
            steps in proptest::collection::vec(prop_session_step_strategy(), 1..=48)
        ) {
            use std::sync::LazyLock;
            static VALID_JPEG: LazyLock<Vec<u8>> = LazyLock::new(|| jpeg_frame("br-1", 1, [40, 120, 200]).data);

            let ready_lib = Arc::new(DeviceVideoLibraryManager::ready_for_test(None));
            let factory = PropDecoderFactory::new();
            let runtime = BrowserVideoRuntime::with_test_factory(
                true, true, Arc::clone(&ready_lib), Some(Arc::clone(&factory) as Arc<dyn DeviceH264DecoderFactory>),
            );
            let mut session = SessionBrowserVideo::new(true, true);
            let handles = [[test_handle()], [test_handle()]];
            let targets = [watch_target("br-1"), watch_target("br-2")];
            let panel_ids = ["br-1", "br-2"];
            let mut trackers = [PanelEpochTracker::default(), PanelEpochTracker::default()];
            let mut now = Instant::now();
            let _ = session.prepare_browser_watch(&runtime, &targets);

            for (idx, step) in steps.iter().enumerate() {
                now += Duration::from_millis(step.dt_ms);
                let was_failed = matches!(ready_lib.state(), DeviceVideoLibraryState::Failed(_));
                let created_before = factory.created_count();
                if let PropFrameKind::H264 { reply, .. } = step.kind {
                    factory.set_reply(reply);
                }
                let frame = build_prop_frame(panel_ids[step.panel], idx, &VALID_JPEG, &step.kind);
                session.decode_browser_frame(&runtime, &frame, &handles[step.panel], now);
                if step.flush_deferred {
                    session.flush_deferred_key_frame_requests(now);
                }
                let watch = session.prepare_browser_watch(&runtime, &targets);
                if was_failed {
                    proptest::prop_assert!(matches!(ready_lib.state(), DeviceVideoLibraryState::Failed(_)));
                    proptest::prop_assert_eq!(factory.created_count(), created_before);
                }
                for (p, tracker) in trackers.iter_mut().enumerate() {
                    let epoch = watch.targets[p].key_frame_epoch;
                    proptest::prop_assert!(epoch >= tracker.last_epoch);
                    if epoch > tracker.last_epoch {
                        proptest::prop_assert_eq!(epoch, tracker.last_epoch + 1);
                        if let Some(prev) = tracker.last_rise_at {
                            proptest::prop_assert!(now.saturating_duration_since(prev) >= KEY_FRAME_REQUEST_INTERVAL);
                        }
                        tracker.last_rise_at = Some(now);
                        tracker.last_epoch = epoch;
                    }
                }
            }

            if !matches!(ready_lib.state(), DeviceVideoLibraryState::Failed(_)) {
                factory.set_reply(PropReply::DecodeError);
                for rev in 1..=u64::from(MAX_CONSECUTIVE_DECODE_FAILURES) {
                    session.decode_browser_frame(&runtime, &h264_frame("br-1", rev, 77, true), &handles[0], now);
                }
                proptest::prop_assert!(matches!(ready_lib.state(), DeviceVideoLibraryState::Failed(_)));
                let created_after_fail = factory.created_count();
                factory.set_reply(PropReply::Frame([1, 2, 3]));
                session.decode_browser_frame(&runtime, &h264_frame("br-2", 1, 88, true), &handles[1], now);
                proptest::prop_assert_eq!(factory.created_count(), created_after_fail);
            }
        }
    }

    #[test]
    fn away_picture_status_covers_every_reason_and_switch_off() {
        use crate::sync::browser::{AwayBrowserPicture, AwayJpegReason};

        let key = ("node-a".to_string(), "br-1".to_string());
        let targets = [watch_target("br-1")];
        let handle = test_handle();
        let mirrors = [(key, vec![handle.clone()])];
        let now = Instant::now();

        // Switch off gives None before and after decoding frames.
        let disabled_rt =
            BrowserVideoRuntime::new(false, true, Arc::new(DeviceVideoLibraryManager::ready_for_test(None)));
        let mut disabled_session = SessionBrowserVideo::new(false, true);
        let _ = disabled_session.prepare_browser_watch(&disabled_rt, &targets);
        disabled_session.sync_watch_pictures(&disabled_rt, &targets, &mirrors);
        assert_eq!(handle.picture(), None);
        disabled_session.decode_browser_frame(
            &disabled_rt,
            &jpeg_frame("br-1", 1, [10, 20, 30]),
            std::slice::from_ref(&handle),
            now,
        );
        assert_eq!(handle.picture(), None);

        // Each AwayJpegReason before first frame.
        let reason_cases = [
            (
                false,
                DeviceVideoLibraryState::Disabled,
                false,
                true,
                AwayJpegReason::CodecSetting,
            ),
            (
                true,
                DeviceVideoLibraryState::Idle,
                false,
                true,
                AwayJpegReason::LibraryLoading,
            ),
            (
                true,
                DeviceVideoLibraryState::Downloading,
                false,
                true,
                AwayJpegReason::LibraryLoading,
            ),
            (
                true,
                DeviceVideoLibraryState::Failed("err".into()),
                false,
                true,
                AwayJpegReason::LibraryFailed,
            ),
            (
                true,
                DeviceVideoLibraryState::UnsupportedTarget,
                false,
                true,
                AwayJpegReason::LibraryUnsupported,
            ),
            (
                true,
                DeviceVideoLibraryState::Ready {
                    version: "2.7.0",
                    path: std::path::PathBuf::from("test-openh264"),
                },
                true,
                false,
                AwayJpegReason::HomeHasNoH264,
            ),
        ];
        for (allow_codec, lib_state, advertised, hub_supported, expected) in reason_cases {
            let rt = BrowserVideoRuntime::new(
                true,
                allow_codec,
                Arc::new(DeviceVideoLibraryManager::with_state_for_test(lib_state)),
            );
            let mut session = SessionBrowserVideo::new(advertised, hub_supported);
            let _ = session.prepare_browser_watch(&rt, &targets);
            session.sync_watch_pictures(&rt, &targets, &mirrors);
            assert_eq!(handle.picture(), Some(AwayBrowserPicture::jpeg(expected)));
        }
    }

    #[test]
    fn away_picture_status_tracks_format_transitions_unwatch_and_decode_failures() {
        use crate::sync::browser::{AwayBrowserPicture, AwayJpegReason};

        let key = ("node-a".to_string(), "br-1".to_string());
        let targets = [watch_target("br-1")];
        let handle = test_handle();
        let mirrors = [(key, vec![handle.clone()])];
        let now = Instant::now();

        let ready_lib = Arc::new(DeviceVideoLibraryManager::ready_for_test(None));
        let factory = FakeDecoderFactory::new([
            FakeReply::Frame([1, 2, 3]),
            FakeReply::Frame([4, 5, 6]),
            FakeReply::Error,
            FakeReply::Error,
            FakeReply::Error,
        ]);
        let rt = BrowserVideoRuntime::with_test_factory(true, true, Arc::clone(&ready_lib), Some(factory));
        let mut session = SessionBrowserVideo::new(true, true);
        let _ = session.prepare_browser_watch(&rt, &targets);
        session.sync_watch_pictures(&rt, &targets, &mirrors);
        assert_eq!(handle.picture(), Some(AwayBrowserPicture::h264()));

        session.decode_browser_frame(&rt, &h264_frame("br-1", 1, 1, true), std::slice::from_ref(&handle), now);
        assert_eq!(handle.picture(), Some(AwayBrowserPicture::h264()));

        session.decode_browser_frame(
            &rt,
            &jpeg_frame("br-1", 2, [20, 40, 60]),
            std::slice::from_ref(&handle),
            now,
        );
        assert_eq!(
            handle.picture(),
            Some(AwayBrowserPicture::jpeg(AwayJpegReason::HomeSendsJpeg))
        );

        session.decode_browser_frame(&rt, &h264_frame("br-1", 3, 2, true), std::slice::from_ref(&handle), now);
        assert_eq!(handle.picture(), Some(AwayBrowserPicture::h264()));

        // Unwatch clears stale status.
        let _ = session.prepare_browser_watch(&rt, &[]);
        session.sync_watch_pictures(&rt, &[], &mirrors);
        assert_eq!(handle.picture(), None);

        // Re-watch, then three decode errors mark library failed and trigger capability staleness.
        let _ = session.prepare_browser_watch(&rt, &targets);
        session.sync_watch_pictures(&rt, &targets, &mirrors);
        assert_eq!(handle.picture(), Some(AwayBrowserPicture::h264()));
        for rev in 4..7 {
            session.decode_browser_frame(
                &rt,
                &h264_frame("br-1", rev, 3, true),
                std::slice::from_ref(&handle),
                now,
            );
        }
        assert!(session.capabilities_are_stale(&rt));
        assert_eq!(
            handle.picture(),
            Some(AwayBrowserPicture::jpeg(AwayJpegReason::LibraryFailed))
        );
    }

    #[test]
    fn real_hub_browser_picture_status_writes_only_on_change_and_clears_on_stop() {
        use std::sync::atomic::AtomicUsize;

        use horizon_hub::{HubConfig, start_hub, unix_now_ms};

        use crate::sync::browser::{AwayBrowserPicture, HomeBrowserPicture};
        use crate::sync::{SyncPublisher, SyncPublisherConfig};

        let tmp = tempfile::tempdir().expect("tempdir");
        let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
        hub_cfg.flush_interval = Duration::from_millis(20);
        let hub = start_hub(&hub_cfg).expect("hub");
        let now = unix_now_ms();
        let (publisher_token, subscriber_token) = hub.with_store(|s| {
            (
                s.issue_device("dev-home", "Home", DeviceRole::Full, "node-a", now)
                    .expect("pub")
                    .bearer_token,
                s.issue_device("dev-away", "Away", DeviceRole::Full, "", now)
                    .expect("sub")
                    .bearer_token,
            )
        });
        let url = format!("ws://{}/sync", hub.local_addr());

        let pub_slot = Arc::new(FrameSlot::new());
        let _ = pub_slot.store_rgb(320, 180, solid_rgb(320, 180, [210, 30, 30]));
        let mut pub_cfg = SyncPublisherConfig::new(&url, &publisher_token, "dev-home", "node-a", "Home");
        pub_cfg.poll_interval = Duration::from_millis(15);
        pub_cfg.reconnect_min = Duration::from_millis(50);
        let pub_lib = Arc::new(DeviceVideoLibraryManager::ready_for_test(None));
        let mut publisher =
            SyncPublisher::start_with_browser_video_for_test(pub_cfg, pub_lib, Arc::new(ColorTagEncoderFactory))
                .expect("start pub");
        publisher.set_catalog(make_browser_catalog(Arc::clone(&pub_slot)));

        let sub_decoded = Arc::new(AtomicUsize::new(0));
        let sub_cfg = fast_test_sub_cfg(
            &url,
            &subscriber_token,
            tmp.path().join("sub.sqlite"),
            "dev-away",
            "Away",
        );
        let mut sub = start_subscriber_with_browser_video(
            sub_cfg,
            true,
            Arc::new(DeviceVideoLibraryManager::ready_for_test(None)),
            Some(Arc::new(ColorTagDecoderFactory {
                decoded_count: Arc::clone(&sub_decoded),
            })),
        )
        .expect("start sub");

        assert!(wait_until(Duration::from_secs(3), || {
            sub.board_summary()
                .is_some_and(|b| b.panels.iter().any(|p| p.panel_id == "br-1"))
        }));

        let handle = test_handle();
        sub.attach_browser_mirror("node-a", "br-1", &handle);
        sub.set_browser_watches(vec![watch_target("br-1")]);

        assert!(wait_until(Duration::from_secs(4), || {
            handle.picture() == Some(AwayBrowserPicture::h264())
                && publisher.browser_pictures() == vec![HomeBrowserPicture::h264("br-1", "Browser", 1)]
        }));

        // Sending new frames with unchanged status must not write the publisher snapshot again.
        let writes_before = publisher.browser_picture_write_count();
        let _ = pub_slot.store_rgb(320, 180, solid_rgb(320, 180, [30, 200, 60]));
        assert!(wait_until(Duration::from_secs(4), || {
            handle
                .frame_slot()
                .latest()
                .is_some_and(|f| f.rgb.get(..3) == Some(&[30, 200, 60]))
        }));
        let _ = pub_slot.store_rgb(320, 180, solid_rgb(320, 180, [30, 60, 220]));
        assert!(wait_until(Duration::from_secs(4), || {
            handle
                .frame_slot()
                .latest()
                .is_some_and(|f| f.rgb.get(..3) == Some(&[30, 60, 220]))
        }));
        assert_eq!(publisher.browser_picture_write_count(), writes_before);

        // Unwatching clears both sides and triggers one write on the home.
        sub.set_browser_watches(Vec::new());
        assert!(wait_until(Duration::from_secs(4), || {
            handle.picture().is_none() && publisher.browser_pictures().is_empty()
        }));
        assert_eq!(publisher.browser_picture_write_count(), writes_before + 1);

        // Re-watch, then stop publisher and verify publisher clears its list.
        sub.set_browser_watches(vec![watch_target("br-1")]);
        assert!(wait_until(Duration::from_secs(4), || {
            publisher.browser_pictures() == vec![HomeBrowserPicture::h264("br-1", "Browser", 1)]
        }));
        assert!(publisher.shutdown(Duration::from_secs(2)));
        assert!(publisher.browser_pictures().is_empty());

        // Dropping the hub clears the away handle picture on disconnect.
        drop(hub);
        assert!(wait_until(Duration::from_secs(4), || handle.picture().is_none()));
        assert!(sub.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn away_picture_status_updates_when_library_fails_without_frame_or_watch_change() {
        use horizon_hub::{HubConfig, start_hub, unix_now_ms};

        use crate::sync::browser::{AwayBrowserPicture, AwayJpegReason};

        // Unit check: library Downloading -> Failed with no watch change or frame.
        let key = ("node-a".to_string(), "br-1".to_string());
        let targets = [watch_target("br-1")];
        let handle = test_handle();
        let mirrors = [(key, vec![handle.clone()])];
        let lib = Arc::new(DeviceVideoLibraryManager::with_state_for_test(
            DeviceVideoLibraryState::Downloading,
        ));
        let rt = BrowserVideoRuntime::new(true, true, Arc::clone(&lib));
        let mut session = SessionBrowserVideo::new(false, true);
        let _ = session.prepare_browser_watch(&rt, &targets);
        session.sync_watch_pictures(&rt, &targets, &mirrors);
        assert_eq!(
            handle.picture(),
            Some(AwayBrowserPicture::jpeg(AwayJpegReason::LibraryLoading))
        );
        assert!(!session.picture_status_library_changed(&rt));

        lib.mark_failed("download failed");
        assert!(!session.capabilities_are_stale(&rt));
        assert!(!session.has_watch_dirty());
        assert!(session.picture_status_library_changed(&rt));
        session.sync_watch_pictures(&rt, &targets, &mirrors);
        assert_eq!(
            handle.picture(),
            Some(AwayBrowserPicture::jpeg(AwayJpegReason::LibraryFailed))
        );
        assert!(!session.picture_status_library_changed(&rt));

        // Subscriber loop check: Downloading -> Failed updates the handle on the next pass
        // with no inbound frame and no watch change.
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
        hub_cfg.flush_interval = Duration::from_millis(20);
        let hub = start_hub(&hub_cfg).expect("hub");
        let subscriber_token = hub.with_store(|s| {
            s.issue_device("dev-away", "Away", DeviceRole::Full, "", unix_now_ms())
                .expect("sub")
                .bearer_token
        });
        let url = format!("ws://{}/sync", hub.local_addr());
        let sub_lib = Arc::new(DeviceVideoLibraryManager::with_state_for_test(
            DeviceVideoLibraryState::Downloading,
        ));
        let sub_cfg = fast_test_sub_cfg(
            &url,
            &subscriber_token,
            tmp.path().join("sub.sqlite"),
            "dev-away",
            "Away",
        );
        let mut sub =
            start_subscriber_with_browser_video(sub_cfg, true, Arc::clone(&sub_lib), None).expect("start sub");

        let live_handle = test_handle();
        sub.attach_browser_mirror("node-a", "br-1", &live_handle);
        sub.set_browser_watches(vec![watch_target("br-1")]);
        assert!(wait_until(Duration::from_secs(3), || {
            live_handle.picture() == Some(AwayBrowserPicture::jpeg(AwayJpegReason::LibraryLoading))
        }));

        sub_lib.mark_failed("download failed");
        assert!(wait_until(Duration::from_secs(3), || {
            live_handle.picture() == Some(AwayBrowserPicture::jpeg(AwayJpegReason::LibraryFailed))
        }));
        assert!(sub.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn late_frames_after_unwatch_do_not_write_status_or_pollute_rewatch() {
        use crate::sync::browser::AwayBrowserPicture;

        let key = ("node-a".to_string(), "br-1".to_string());
        let targets = [watch_target("br-1")];
        let handle = test_handle();
        let mirrors = [(key, vec![handle.clone()])];
        let now = Instant::now();

        let ready_lib = Arc::new(DeviceVideoLibraryManager::ready_for_test(None));
        let factory = FakeDecoderFactory::new([
            FakeReply::Frame([10, 20, 30]),
            FakeReply::Frame([40, 50, 60]),
            FakeReply::Error,
            FakeReply::Error,
            FakeReply::Error,
        ]);
        let rt = BrowserVideoRuntime::with_test_factory(true, true, Arc::clone(&ready_lib), Some(factory));
        let mut session = SessionBrowserVideo::new(true, true);

        // Watch and decode an H.264 frame.
        let _ = session.prepare_browser_watch(&rt, &targets);
        session.sync_watch_pictures(&rt, &targets, &mirrors);
        session.decode_browser_frame(&rt, &h264_frame("br-1", 1, 1, true), std::slice::from_ref(&handle), now);
        assert_eq!(handle.picture(), Some(AwayBrowserPicture::h264()));
        let seq_after_watched = handle.frame_slot().latest().expect("watched h264").seq;

        // Unwatch clears the status.
        let _ = session.prepare_browser_watch(&rt, &[]);
        session.sync_watch_pictures(&rt, &[], &mirrors);
        assert_eq!(handle.picture(), None);

        // Late H.264 frame still decodes into the slot but leaves status None.
        session.decode_browser_frame(&rt, &h264_frame("br-1", 2, 2, true), std::slice::from_ref(&handle), now);
        assert_eq!(handle.picture(), None);
        let seq_after_late_h264 = handle.frame_slot().latest().expect("late h264").seq;
        assert!(seq_after_late_h264 > seq_after_watched);

        // Late JPEG frame still decodes into the slot but leaves status None and does not record Jpeg.
        session.decode_browser_frame(
            &rt,
            &jpeg_frame("br-1", 3, [20, 40, 60]),
            std::slice::from_ref(&handle),
            now,
        );
        assert_eq!(handle.picture(), None);
        assert!(handle.frame_slot().latest().expect("late jpeg").seq > seq_after_late_h264);

        // Re-watching before any new picture must show the asked format (H.264), not HomeSendsJpeg.
        let _ = session.prepare_browser_watch(&rt, &targets);
        session.sync_watch_pictures(&rt, &targets, &mirrors);
        assert_eq!(handle.picture(), Some(AwayBrowserPicture::h264()));

        // Unwatch again; three decode failures mark the library failed without writing status to the unwatched panel.
        let _ = session.prepare_browser_watch(&rt, &[]);
        session.sync_watch_pictures(&rt, &[], &mirrors);
        assert_eq!(handle.picture(), None);
        for rev in 4..7 {
            session.decode_browser_frame(
                &rt,
                &h264_frame("br-1", rev, 3, true),
                std::slice::from_ref(&handle),
                now,
            );
        }
        assert!(matches!(ready_lib.state(), DeviceVideoLibraryState::Failed(_)));
        assert_eq!(handle.picture(), None);
    }

    #[test]
    fn frame_for_unwatched_panel_leaves_watched_and_unwatched_statuses_unchanged() {
        use crate::sync::browser::{AwayBrowserPicture, AwayJpegReason};

        let key1 = ("node-a".to_string(), "br-1".to_string());
        let key2 = ("node-a".to_string(), "br-2".to_string());
        let targets = [watch_target("br-1")];
        let handle1 = test_handle();
        let handle2 = test_handle();
        let mirrors = [(key1, vec![handle1.clone()]), (key2, vec![handle2.clone()])];
        let now = Instant::now();

        let ready_lib = Arc::new(DeviceVideoLibraryManager::ready_for_test(None));
        let factory = FakeDecoderFactory::new([FakeReply::Frame([10, 20, 30]), FakeReply::Frame([40, 50, 60])]);
        let rt = BrowserVideoRuntime::with_test_factory(true, true, ready_lib, Some(factory));
        let mut session = SessionBrowserVideo::new(true, true);

        let _ = session.prepare_browser_watch(&rt, &targets);
        session.sync_watch_pictures(&rt, &targets, &mirrors);
        assert_eq!(handle1.picture(), Some(AwayBrowserPicture::h264()));
        assert_eq!(handle2.picture(), None);

        // Late H.264 and JPEG frames for unwatched br-2 leave both handles unchanged.
        session.decode_browser_frame(
            &rt,
            &h264_frame("br-2", 1, 1, true),
            std::slice::from_ref(&handle2),
            now,
        );
        assert_eq!(handle1.picture(), Some(AwayBrowserPicture::h264()));
        assert_eq!(handle2.picture(), None);

        session.decode_browser_frame(
            &rt,
            &jpeg_frame("br-2", 2, [20, 40, 60]),
            std::slice::from_ref(&handle2),
            now,
        );
        assert_eq!(handle1.picture(), Some(AwayBrowserPicture::h264()));
        assert_eq!(handle2.picture(), None);

        // Watched br-1 updates to HomeSendsJpeg, and another frame for unwatched br-2 leaves both unchanged.
        session.decode_browser_frame(
            &rt,
            &jpeg_frame("br-1", 3, [50, 60, 70]),
            std::slice::from_ref(&handle1),
            now,
        );
        assert_eq!(
            handle1.picture(),
            Some(AwayBrowserPicture::jpeg(AwayJpegReason::HomeSendsJpeg))
        );
        assert_eq!(handle2.picture(), None);

        session.decode_browser_frame(
            &rt,
            &h264_frame("br-2", 4, 2, true),
            std::slice::from_ref(&handle2),
            now,
        );
        assert_eq!(
            handle1.picture(),
            Some(AwayBrowserPicture::jpeg(AwayJpegReason::HomeSendsJpeg))
        );
        assert_eq!(handle2.picture(), None);
    }

    #[test]
    fn subscriber_applies_and_clears_browser_scroll_overlay_on_mirror_slot() {
        let handle = test_handle();
        let factory = FakeDecoderFactory::new([FakeReply::Frame([10, 20, 30]), FakeReply::Frame([40, 50, 60])]);
        let ready_lib = Arc::new(DeviceVideoLibraryManager::ready_for_test(None));
        let rt = BrowserVideoRuntime::with_test_factory(true, true, ready_lib, Some(factory));
        let mut session = SessionBrowserVideo::new(true, true);
        let now = Instant::now();

        let mut frame = h264_frame("br-1", 1, 1, true);
        frame.scroll_overlay = Some(horizon_sync_protocol::BrowserScrollOverlay {
            scroll_x: 0.0,
            scroll_y: 180.0,
            viewport_width: 390.0,
            viewport_height: 700.0,
            client_width: 378.0,
            client_height: 700.0,
            content_width: 378.0,
            content_height: 2_400.0,
        });
        session.decode_browser_frame(&rt, &frame, std::slice::from_ref(&handle), now);
        let published = handle.page_scroll_state().expect("scroll state published");
        assert!((published.scroll_y - 180.0).abs() < f32::EPSILON);

        let cleared = h264_frame("br-1", 2, 1, false);
        session.decode_browser_frame(&rt, &cleared, std::slice::from_ref(&handle), now);
        assert!(handle.page_scroll_state().is_none());
    }
}
