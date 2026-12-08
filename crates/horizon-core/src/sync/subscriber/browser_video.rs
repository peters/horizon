use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    BrowserFrame, BrowserFrameAck, BrowserFrameFormat, BrowserWatch, BrowserWatchTarget, CAPABILITY_BOARD_ACTIONS_V1,
    CAPABILITY_BROWSER_ENGINE_V1, CAPABILITY_BROWSER_FRAMES_V1, CAPABILITY_BROWSER_HOST_REF_V1,
    CAPABILITY_BROWSER_VIDEO_V1, CAPABILITY_DEVICE_FRAMES_V1, CAPABILITY_INPUT_STATUS_RECONCILE_V1,
    CAPABILITY_PANEL_FILE_FETCH_V1, CAPABILITY_PANEL_FILE_TRANSFER_V1, EnvelopePayload,
};

use super::{PanelKey, SharedSub, SubRun, send_payload};
use crate::sync::browser::{
    BROWSER_VIDEO_ADVERTISED, SyncBrowserMirrorHandle, WeakBrowserMirrorHandle, decode_browser_frame_rgb,
};
use crate::sync::device_video::{
    DeviceH264DecoderFactory, DeviceVideoLibraryManager, H264AccessUnit, H264DecodeOutcome, H264PanelDecodeStream,
    OpenH264DecoderFactory,
};

/// Build the subscriber `Hello` capability list, including `browser-video-v1` only when
/// `browser_video` is true.
pub(crate) fn subscriber_hello_capabilities(browser_video: bool) -> Vec<String> {
    let mut caps = vec![
        CAPABILITY_INPUT_STATUS_RECONCILE_V1.into(),
        "line_log_v2".into(),
        "paged_scrollback_v2".into(),
        CAPABILITY_BOARD_ACTIONS_V1.into(),
        CAPABILITY_BROWSER_ENGINE_V1.into(),
        CAPABILITY_BROWSER_FRAMES_V1.into(),
        CAPABILITY_BROWSER_HOST_REF_V1.into(),
        CAPABILITY_DEVICE_FRAMES_V1.into(),
        CAPABILITY_PANEL_FILE_FETCH_V1.into(),
        CAPABILITY_PANEL_FILE_TRANSFER_V1.into(),
    ];
    if browser_video {
        caps.push(CAPABILITY_BROWSER_VIDEO_V1.into());
    }
    caps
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

    pub(super) fn allows_h264(&self) -> bool {
        self.enabled && self.allow_codec
    }

    /// True when the subscriber may advertise `browser-video-v1` in `Hello`.
    pub(super) fn can_advertise(&self) -> bool {
        self.allows_h264() && self.library.is_ready()
    }

    pub(super) fn request_library_if_needed(&self, has_browser_watches: bool) {
        if has_browser_watches && self.allows_h264() {
            let _ = self.library.request_ready();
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

/// Per-connection subscriber browser H.264 decode and watch-demand state.
///
/// Dropped automatically when the WebSocket session ends.
#[derive(Default)]
pub(super) struct SessionBrowserVideo {
    advertised: bool,
    hub_supported: bool,
    panels: HashMap<PanelKey, PanelVideoState>,
    key_frames: HashMap<PanelKey, KeyFrameEpochState>,
    watch_dirty: bool,
}

impl SessionBrowserVideo {
    pub(super) fn new(advertised: bool, hub_supported: bool) -> Self {
        Self {
            advertised,
            hub_supported,
            panels: HashMap::new(),
            key_frames: HashMap::new(),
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
        let watched: HashSet<(&str, &str)> = raw_targets
            .iter()
            .map(|t| (t.node_id.as_str(), t.panel_id.as_str()))
            .collect();
        self.panels
            .retain(|k, _| watched.contains(&(k.0.as_str(), k.1.as_str())));
        for (k, kf) in &mut self.key_frames {
            if !watched.contains(&(k.0.as_str(), k.1.as_str())) {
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
        }
    }

    fn test_handle() -> SyncBrowserMirrorHandle {
        SyncBrowserMirrorHandle::new(Arc::new(FrameSlot::new()), DeviceRole::Full, None)
    }

    #[test]
    fn subscriber_hello_omits_browser_video_with_shipped_constant_and_includes_when_ready() {
        let ready_lib = Arc::new(DeviceVideoLibraryManager::ready_for_test(None));
        let shipped = BrowserVideoRuntime::new(BROWSER_VIDEO_ADVERTISED, true, Arc::clone(&ready_lib));
        assert!(
            !shipped.can_advertise(),
            "shipped BROWSER_VIDEO_ADVERTISED=false must keep browser-video-v1 off"
        );
        let shipped_caps = subscriber_hello_capabilities(shipped.can_advertise());
        assert!(!shipped_caps.iter().any(|c| c == CAPABILITY_BROWSER_VIDEO_V1));

        let mut shipped_session = SessionBrowserVideo::new(shipped.can_advertise(), true);
        let watch = shipped_session.prepare_browser_watch(&shipped, &[watch_target("br-1")]);
        assert_eq!(watch.targets[0].preferred_format, BrowserFrameFormat::Jpeg as i32);
        assert_eq!(watch.targets[0].key_frame_epoch, 0);

        let enabled = BrowserVideoRuntime::new(true, true, Arc::clone(&ready_lib));
        assert!(enabled.can_advertise());
        let enabled_caps = subscriber_hello_capabilities(enabled.can_advertise());
        assert!(enabled_caps.iter().any(|c| c == CAPABILITY_BROWSER_VIDEO_V1));

        let mut enabled_session = SessionBrowserVideo::new(enabled.can_advertise(), true);
        let h264_watch = enabled_session.prepare_browser_watch(&enabled, &[watch_target("br-1")]);
        assert_eq!(h264_watch.targets[0].preferred_format, BrowserFrameFormat::H264 as i32);
        assert_eq!(h264_watch.targets[0].key_frame_epoch, 0);

        // Codec gate off disables advertisement even when library is ready.
        let codec_off = BrowserVideoRuntime::new(true, false, ready_lib);
        assert!(!codec_off.can_advertise());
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
        use std::sync::atomic::AtomicBool;
        use std::sync::{Condvar, Mutex};

        use super::super::{
            SharedSub, SubscriberMem, SyncSubscriber, SyncSubscriberCache, now_ms, run_subscriber_worker,
        };
        use crate::sync::ws_poll::WsWakeSlot;

        config.validate()?;
        let mut cache = SyncSubscriberCache::open(&config.cache_path, &config.device_id, config.retention)?;
        cache.persist_inputs(&[], now_ms())?;
        let mut m = SubscriberMem::default();
        (m.dirty.1, (m.core.1, m.core.3, m.mirrors, (m.outbox.0, m.outbox.2))) = (true, cache.load_snapshot()?);
        m.dismissed = cache.load_dismissed_panels()?;
        let pol = (config.device_id.clone(), config.role, config.retention);
        let shared = Arc::new(SharedSub(
            pol,
            Mutex::new(m),
            AtomicBool::new(false),
            Condvar::new(),
            WsWakeSlot::default(),
        ));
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
}
