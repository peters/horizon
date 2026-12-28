mod picture_status;

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    BoardSummary, DeviceAction, DeviceActionKind, DeviceFrame as WireDeviceFrame, DeviceFrameAck, DeviceFrameFormat,
    DevicePanelMeta, DeviceWatchDemand, DeviceWatchTarget, InputOutcome, MAX_DEVICE_FPS, MAX_DEVICE_FRAME_BYTES,
    MAX_DEVICE_FRAMEBUFFER_HEIGHT, MAX_DEVICE_FRAMEBUFFER_WIDTH, MAX_DEVICE_H264_FPS, MAX_DEVICE_PIXELS,
    MAX_DEVICE_QUALITY, MAX_DEVICE_SCROLL_DELTA, MAX_DEVICE_TEXT_BYTES, MAX_DEVICE_WATCH_TARGETS, MIN_DEVICE_FPS,
    MIN_DEVICE_FRAMEBUFFER_HEIGHT, MIN_DEVICE_FRAMEBUFFER_WIDTH, MIN_DEVICE_QUALITY, validate_sync_id,
};
use image::{ImageFormat, ImageReader};
use thiserror::Error;

pub use super::browser::HomeDevicePicture;
use super::device_video::budget::EncodeBudgetController;
use super::device_video::encoder::{H264FrameRequest, H264PanelStream, H264PixelLayout, OpenH264EncoderFactory};
use super::device_video::{DeviceH264EncoderFactory, DeviceVideoLibraryManager, quality_to_bitrate_bps};
use super::{SyncPanelRegistration, frame_jpeg};
use crate::config::DeviceMirrorConfig;
use crate::device::{
    DeviceEventWaker, SyncDeviceMirrorHandle, WeakDeviceMirrorHandle, load_packed_dims, store_packed_dims,
};
use crate::{DeviceFrame as LocalDeviceFrame, DeviceInputCommand, DeviceSessionBridge, current_unix_millis};

/// Publisher-side handle exposing a local device panel's [`DeviceSessionBridge`] and `view_only`
/// flag to `horizon-sync-pub` off the UI thread.
#[derive(Clone, Debug)]
pub struct SyncDeviceHandle {
    bridge: Arc<DeviceSessionBridge>,
    view_only: bool,
    cached_dims: Arc<AtomicU64>,
}

impl SyncDeviceHandle {
    #[must_use]
    pub fn new(bridge: Arc<DeviceSessionBridge>, view_only: bool) -> Self {
        let cached_dims = bridge.cached_dims_slot();
        Self {
            bridge,
            view_only,
            cached_dims,
        }
    }
    #[must_use]
    pub fn bridge(&self) -> &Arc<DeviceSessionBridge> {
        &self.bridge
    }
    #[must_use]
    pub fn is_view_only(&self) -> bool {
        self.view_only
    }
    #[must_use]
    pub fn is_live(&self) -> bool {
        self.bridge.is_live()
    }
    /// Record the latest observed framebuffer `(width, height)` for zero-copy input coordinate mapping.
    pub fn set_cached_dims(&self, width: u32, height: u32) {
        store_packed_dims(&self.cached_dims, width, height);
    }
    /// Return cached framebuffer `(width, height)` without reading or copying any frame buffer.
    #[must_use]
    pub fn cached_dims(&self) -> Option<(u32, u32)> {
        load_packed_dims(&self.cached_dims)
    }
    #[must_use]
    pub fn latest_frame(&self) -> Option<LocalDeviceFrame> {
        self.bridge.latest_frame()
    }
    #[must_use]
    pub fn latest_frame_arc(&self) -> Option<Arc<LocalDeviceFrame>> {
        self.bridge.latest_frame_arc()
    }
    #[must_use]
    pub fn dispatch_input(&self, command: DeviceInputCommand) -> bool {
        self.bridge.dispatch_input(command)
    }
}

/// Typed validation and decode failure for an inbound Sync v2 `DeviceFrame`.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum DeviceFrameDecodeError {
    #[error("unsupported device frame format")]
    UnsupportedFormat,
    #[error("device frame payload length is outside protocol bounds")]
    PayloadOutOfBounds,
    #[error("invalid or corrupt JPEG header")]
    InvalidHeader,
    #[error("device frame dimensions {0}x{1} exceed protocol bounds")]
    DimensionsOutOfBounds(u32, u32),
    #[error("JPEG header {0:?} does not match wire dimensions {1:?}")]
    DimensionMismatch((u32, u32), (u32, u32)),
    #[error("JPEG pixel decode failed")]
    DecodeFailed,
}

#[derive(Default)]
struct DeviceExportState {
    demand: Option<DeviceWatchDemand>,
    bridge: Option<Weak<DeviceSessionBridge>>,
    wake_attached: bool,
    last_frame_seq: u64,
    last_dims: (u32, u32),
    last_content_hash: u64,
    next_rev: u64,
    last_sent_at: Option<Instant>,
    next_check_at: Option<Instant>,
    last_key_frame_epoch: u64,
    force_key_frame: bool,
    h264: Option<H264PanelStream>,
    h264_failures: u8,
}

/// Encode failures in a row for one panel after which the home stops H.264 and sends JPEG.
const MAX_H264_FAILURES_BEFORE_JPEG: u8 = 3;

struct PanelEncodeJob<'a> {
    fb_dims: (u32, u32),
    rgba: &'a [u8],
    demand: &'a DeviceWatchDemand,
    max_h: u32,
    asked_fps: u32,
    force_key_frame: bool,
    now: Instant,
}

struct EncodedDevicePayload {
    width: u32,
    height: u32,
    format: i32,
    data: Vec<u8>,
    key_frame: bool,
    stream_id: u64,
    budget_cost: Option<Duration>,
}

/// Off-UI-thread demand-driven device frame exporter owned by `SyncPublisher`.
/// Performs zero frame reads, zero resizes, and zero encodes while `active_watchers == 0`.
pub(crate) struct DeviceFrameExporter {
    config: DeviceMirrorConfig,
    library: Arc<DeviceVideoLibraryManager>,
    factory_override: Option<Arc<dyn DeviceH264EncoderFactory>>,
    sync_wake: Option<DeviceEventWaker>,
    next_stream_id: u64,
    panels: HashMap<String, DeviceExportState>,
}

impl Default for DeviceFrameExporter {
    fn default() -> Self {
        Self::new(
            DeviceMirrorConfig::default(),
            Arc::new(DeviceVideoLibraryManager::default()),
        )
    }
}

impl Drop for DeviceFrameExporter {
    fn drop(&mut self) {
        for st in self.panels.values_mut() {
            clear_bridge_demand(&mut st.bridge, &mut st.wake_attached);
        }
    }
}

fn clear_bridge_demand(bridge: &mut Option<Weak<DeviceSessionBridge>>, wake_attached: &mut bool) {
    *wake_attached = false;
    if let Some(bridge) = bridge.take().and_then(|weak| weak.upgrade()) {
        bridge.set_sync_demanded_fps(0);
        bridge.set_sync_wake(None);
    }
}

impl DeviceFrameExporter {
    pub(crate) fn new(config: DeviceMirrorConfig, library: Arc<DeviceVideoLibraryManager>) -> Self {
        Self {
            config,
            library,
            factory_override: None,
            sync_wake: None,
            next_stream_id: 0,
            panels: HashMap::new(),
        }
    }

    pub(crate) fn set_sync_wake(&mut self, wake: Option<DeviceEventWaker>) {
        self.sync_wake = wake;
    }

    #[cfg(test)]
    pub(crate) fn with_test_factory(
        config: DeviceMirrorConfig,
        factory: Option<Arc<dyn DeviceH264EncoderFactory>>,
    ) -> Self {
        Self::with_test_config(config, Arc::new(DeviceVideoLibraryManager::default()), factory)
    }

    #[cfg(test)]
    pub(crate) fn with_test_config(
        config: DeviceMirrorConfig,
        library: Arc<DeviceVideoLibraryManager>,
        factory: Option<Arc<dyn DeviceH264EncoderFactory>>,
    ) -> Self {
        Self {
            config,
            library,
            factory_override: factory,
            sync_wake: None,
            next_stream_id: 0,
            panels: HashMap::new(),
        }
    }

    pub(crate) fn reset(&mut self, budget: &mut EncodeBudgetController) {
        for (id, st) in &mut self.panels {
            budget.remove_panel(id);
            clear_bridge_demand(&mut st.bridge, &mut st.wake_attached);
            (
                st.demand,
                st.last_sent_at,
                st.next_check_at,
                st.last_frame_seq,
                st.last_dims,
                st.last_content_hash,
                st.last_key_frame_epoch,
                st.force_key_frame,
                st.h264,
            ) = (None, None, None, 0, (0, 0), 0, 0, false, None);
            st.h264_failures = 0;
        }
    }

    pub(crate) fn apply_demand(&mut self, demand: DeviceWatchDemand, budget: &mut EncodeBudgetController) {
        if horizon_sync_protocol::is_conversation_desktop_id(&demand.panel_id) {
            return;
        }
        let h264_failures = self.panels.get(&demand.panel_id).map_or(0, |st| st.h264_failures);
        let use_h264 = self
            .panel_encode_decision(&demand, h264_failures, self.library_reason())
            .is_h264();
        let asked_fps = self.asked_fps_for_decision(&demand, use_h264);
        let panel_id = demand.panel_id.clone();
        let entry = self.panels.entry(panel_id.clone()).or_default();
        if demand.active_watchers == 0 {
            (
                entry.demand,
                entry.last_sent_at,
                entry.next_check_at,
                entry.h264,
                entry.force_key_frame,
            ) = (None, None, None, None, false);
            clear_bridge_demand(&mut entry.bridge, &mut entry.wake_attached);
            budget.remove_panel(&panel_id);
            self.publish_demanded_fps(budget);
            return;
        }
        if self.config.video_codec.allows_h264() {
            let _ = self.library.request_ready();
        }
        let format_changed = entry.demand.as_ref().is_some_and(|prev| prev.format != demand.format);
        let epoch_rose = demand.key_frame_epoch > entry.last_key_frame_epoch;
        if epoch_rose {
            entry.last_key_frame_epoch = demand.key_frame_epoch;
            entry.force_key_frame = true;
        }
        if format_changed {
            entry.h264 = None;
            entry.force_key_frame = demand.format == DeviceFrameFormat::H264 as i32;
        }
        let grew = entry.demand.as_ref().is_none_or(|prev| {
            demand.max_width > prev.max_width || demand.max_height > prev.max_height || demand.quality > prev.quality
        });
        if grew || format_changed || epoch_rose {
            (
                entry.last_frame_seq,
                entry.last_dims,
                entry.last_content_hash,
                entry.last_sent_at,
                entry.next_check_at,
            ) = (0, (0, 0), 0, None, None);
        }
        entry.demand = Some(demand);
        if use_h264 {
            budget.set_panel_asked_fps(&panel_id, asked_fps);
        } else {
            budget.remove_panel(&panel_id);
        }
        self.publish_demanded_fps(budget);
    }

    pub(crate) fn prune_missing(&mut self, live: &HashSet<&str>, budget: &mut EncodeBudgetController) {
        for (id, st) in &mut self.panels {
            if !live.contains(id.as_str()) {
                clear_bridge_demand(&mut st.bridge, &mut st.wake_attached);
                budget.remove_panel(id);
            }
        }
        self.panels.retain(|id, _| live.contains(id.as_str()));
        self.publish_demanded_fps(budget);
    }

    pub(crate) fn has_active_watchers(&self) -> bool {
        self.panels.values().any(|state| state.demand.is_some())
    }

    pub(crate) fn export_due_frames(
        &mut self,
        node_id: &str,
        panels: &[&SyncPanelRegistration],
        now: Instant,
        budget: &mut EncodeBudgetController,
    ) -> Vec<WireDeviceFrame> {
        if budget.expire_idle(now) {
            self.publish_demanded_fps(budget);
        }
        panels
            .iter()
            .filter_map(|reg| {
                self.export_panel_frame(node_id, &reg.summary.panel_id, reg.device.as_ref()?, now, budget)
            })
            .collect()
    }

    /// The time until the exporter must look at a watched device panel again (H.264 or JPEG),
    /// so that the publisher can wait a shorter time than its usual poll. `None` when no
    /// watched stream has a scheduled check. The time counts from the last look, not from the
    /// last sent frame.
    pub(crate) fn next_frame_due_in(&self, now: Instant) -> Option<Duration> {
        self.panels
            .values()
            .filter(|st| st.demand.as_ref().is_some_and(|d| d.active_watchers > 0))
            .filter_map(|st| Some(st.next_check_at?.saturating_duration_since(now)))
            .min()
    }

    fn active_h264_factory(&self) -> Option<Arc<dyn DeviceH264EncoderFactory>> {
        if !self.config.video_codec.allows_h264() {
            return None;
        }
        if let Some(factory) = &self.factory_override {
            return Some(Arc::clone(factory));
        }
        self.library
            .ready_path()
            .map(|path| Arc::new(OpenH264EncoderFactory::new(path)) as Arc<dyn DeviceH264EncoderFactory>)
    }

    fn asked_fps_for_decision(&self, demand: &DeviceWatchDemand, use_h264: bool) -> u32 {
        let cap = if use_h264 {
            self.config.max_fps.clamp(MIN_DEVICE_FPS, MAX_DEVICE_H264_FPS)
        } else {
            self.config.max_fps.clamp(MIN_DEVICE_FPS, MAX_DEVICE_FPS)
        };
        demand.max_fps.clamp(MIN_DEVICE_FPS, cap)
    }

    fn publish_demanded_fps(&self, budget: &EncodeBudgetController) {
        let library_reason = self.library_reason();
        for st in self.panels.values() {
            let Some(bridge) = st.bridge.as_ref().and_then(Weak::upgrade) else {
                continue;
            };
            let fps = st
                .demand
                .as_ref()
                .filter(|d| d.active_watchers > 0)
                .map_or(0, |demand| {
                    let use_h264 = self
                        .panel_encode_decision(demand, st.h264_failures, library_reason)
                        .is_h264();
                    let asked = self.asked_fps_for_decision(demand, use_h264);
                    if use_h264 { budget.effective_fps(asked) } else { asked }
                });
            bridge.set_sync_demanded_fps(fps);
        }
    }

    fn prepare_panel_bridge(
        &mut self,
        panel_id: &str,
        device: &SyncDeviceHandle,
    ) -> Option<(DeviceWatchDemand, bool, u8)> {
        let st = self.panels.get_mut(panel_id)?;
        let demand = st.demand.as_ref().filter(|d| d.active_watchers > 0)?.clone();
        let same_bridge = st
            .bridge
            .as_ref()
            .and_then(Weak::upgrade)
            .is_some_and(|prev| Arc::ptr_eq(&prev, device.bridge()));
        if !same_bridge {
            clear_bridge_demand(&mut st.bridge, &mut st.wake_attached);
            st.bridge = Some(Arc::downgrade(device.bridge()));
        }
        if !st.wake_attached
            && let Some(wake) = &self.sync_wake
        {
            device.bridge().set_sync_wake(Some(Arc::clone(wake)));
            st.wake_attached = true;
        }
        Some((demand, st.force_key_frame, st.h264_failures))
    }

    fn export_panel_frame(
        &mut self,
        node_id: &str,
        panel_id: &str,
        device: &SyncDeviceHandle,
        now: Instant,
        budget: &mut EncodeBudgetController,
    ) -> Option<WireDeviceFrame> {
        let h264_factory = self.active_h264_factory();
        let library_reason = self.library_reason();
        let (demand, force_key_frame, h264_failures) = self.prepare_panel_bridge(panel_id, device)?;
        let use_h264 = self
            .panel_encode_decision(&demand, h264_failures, library_reason)
            .is_h264()
            && h264_factory.is_some();
        let asked_fps = self.asked_fps_for_decision(&demand, use_h264);
        let effective_fps = if use_h264 {
            budget.set_panel_asked_fps(panel_id, asked_fps);
            budget.effective_fps(asked_fps)
        } else {
            budget.remove_panel(panel_id);
            asked_fps
        };
        device.bridge().set_sync_demanded_fps(effective_fps);
        let min_interval = Duration::from_millis(1_000 / u64::from(effective_fps.max(1)));
        let st = self.panels.get_mut(panel_id)?;
        if !force_key_frame
            && let Some(prev) = st.last_sent_at
            && now.saturating_duration_since(prev) < min_interval
        {
            st.next_check_at = prev.checked_add(min_interval);
            return None;
        }
        // The next look at this panel is one interval from this one, also when the screen
        // did not change: a static screen must not make the publisher loop spin.
        st.next_check_at = now.checked_add(min_interval);
        let frame_data = device.latest_frame_arc()?;
        let (fb_w, fb_h) = (frame_data.width, frame_data.height);
        if !dims_within_protocol_cap(fb_w, fb_h) {
            return None;
        }
        device.set_cached_dims(fb_w, fb_h);
        if !force_key_frame
            && frame_data.seq != 0
            && st.last_frame_seq == frame_data.seq
            && st.last_dims == (fb_w, fb_h)
        {
            return None;
        }
        let expected_rgba = usize::try_from(u64::from(fb_w) * u64::from(fb_h))
            .ok()?
            .checked_mul(4)?;
        let rgba = frame_data.rgba.get(..expected_rgba)?;
        let hash = rgba_content_hash(fb_w, fb_h, rgba);
        (st.last_frame_seq, st.last_dims) = (frame_data.seq, (fb_w, fb_h));
        if !force_key_frame && st.last_content_hash == hash && hash != 0 {
            return None;
        }

        let max_h = demand
            .max_height
            .min(self.config.max_height)
            .clamp(MIN_DEVICE_FRAMEBUFFER_HEIGHT, MAX_DEVICE_FRAMEBUFFER_HEIGHT);
        let job = PanelEncodeJob {
            fb_dims: (fb_w, fb_h),
            rgba,
            demand: &demand,
            max_h,
            asked_fps,
            force_key_frame,
            now,
        };
        let encoded = self.encode_panel_payload(panel_id, &job, use_h264.then_some(h264_factory).flatten().as_deref());
        if let Some(cost) = encoded.as_ref().and_then(|payload| payload.budget_cost) {
            budget.record_encode_cost_at(panel_id, cost, now);
        }
        self.publish_demanded_fps(budget);

        let payload = encoded?;
        let st = self.panels.get_mut(panel_id)?;
        let slot_time = next_frame_slot(st.last_sent_at, min_interval, now);
        (st.last_content_hash, st.last_sent_at, st.next_rev) = (hash, Some(slot_time), st.next_rev.saturating_add(1));
        st.next_check_at = slot_time.checked_add(min_interval);
        Some(WireDeviceFrame {
            node_id: node_id.to_string(),
            panel_id: panel_id.to_string(),
            frame_rev: st.next_rev,
            framebuffer_width: fb_w,
            framebuffer_height: fb_h,
            encoded_width: payload.width,
            encoded_height: payload.height,
            format: payload.format,
            data: payload.data,
            captured_at_ms: u64::try_from(current_unix_millis()).unwrap_or(0),
            key_frame: payload.key_frame,
            stream_id: payload.stream_id,
        })
    }

    fn encode_panel_payload(
        &mut self,
        panel_id: &str,
        job: &PanelEncodeJob<'_>,
        h264_factory: Option<&dyn DeviceH264EncoderFactory>,
    ) -> Option<EncodedDevicePayload> {
        let (fb_dims, rgba, demand, max_h) = (job.fb_dims, job.rgba, job.demand, job.max_h);
        let st = self.panels.get_mut(panel_id)?;
        if let Some(factory) = h264_factory {
            let request = H264FrameRequest {
                fb_dims,
                pixels: rgba,
                layout: H264PixelLayout::Rgba,
                bounds: (demand.max_width, max_h),
                target_bitrate_bps: quality_to_bitrate_bps(demand.quality),
                max_fps: job.asked_fps,
                force_key_frame: job.force_key_frame,
                max_frame_bytes: MAX_DEVICE_FRAME_BYTES,
                now: job.now,
            };
            return match H264PanelStream::encode_bounded(&mut st.h264, factory, &mut self.next_stream_id, &request) {
                Ok(Some(out)) => {
                    st.h264_failures = 0;
                    if out.key_frame {
                        st.force_key_frame = false;
                    }
                    // Exclude the one-time encoder init/reinit spike from the moving-average budget
                    // so stream startup or resize does not throttle steady-state FPS down.
                    let budget_cost = (!out.encoder_initialized).then_some(out.encode_duration);
                    Some(EncodedDevicePayload {
                        width: out.encoded_width,
                        height: out.encoded_height,
                        format: DeviceFrameFormat::H264 as i32,
                        data: out.data,
                        key_frame: out.key_frame,
                        stream_id: out.stream_id,
                        budget_cost,
                    })
                }
                Ok(None) => None,
                Err(err) => {
                    tracing::warn!(panel_id, error = %err, "H.264 device encode failed; dropping stream");
                    // Encode the same source frame again on the next tick, also on a static screen.
                    (st.h264, st.last_frame_seq, st.last_content_hash) = (None, 0, 0);
                    st.h264_failures = st.h264_failures.saturating_add(1);
                    if st.h264_failures >= MAX_H264_FAILURES_BEFORE_JPEG {
                        self.library.mark_failed(&err.to_string());
                    }
                    None
                }
            };
        }
        st.h264 = None;
        st.force_key_frame = false;
        let (sw, sh, rgb) = scale_rgba_to_rgb_bounds(fb_dims.0, fb_dims.1, rgba, demand.max_width, max_h);
        let quality = u8::try_from(demand.quality.clamp(MIN_DEVICE_QUALITY, MAX_DEVICE_QUALITY)).unwrap_or(70);
        let (w, h, jpeg) = encode_bounded_device_jpeg(sw, sh, &rgb, quality)?;
        Some(EncodedDevicePayload {
            width: w,
            height: h,
            format: DeviceFrameFormat::Jpeg as i32,
            data: jpeg,
            key_frame: false,
            stream_id: 0,
            budget_cost: None,
        })
    }
}

/// True when the capability that the session advertised no longer matches the encoder state.
///
/// The capability set of a connection cannot change, so the publisher then connects again:
/// to add `device-video-v1` when the library became ready, and to remove it when the encoder
/// stopped, so that the hub asks for JPEG.
pub(crate) fn device_video_advert_is_stale(advertised: bool, can_encode: bool) -> bool {
    advertised != can_encode
}

/// The time that a frame sent at `now` takes in the frame schedule.
///
/// A frame that is less than one interval late keeps its scheduled time, so that a publisher
/// tick that is not a multiple of the interval still gives the asked frame rate on average.
fn next_frame_slot(last_slot: Option<Instant>, interval: Duration, now: Instant) -> Instant {
    let Some(scheduled) = last_slot.and_then(|prev| prev.checked_add(interval)) else {
        return now;
    };
    if scheduled <= now && now.saturating_duration_since(scheduled) < interval {
        scheduled
    } else {
        now
    }
}

/// Decode a validated `DeviceFrame` into `(width, height, rgb8)` on a worker thread,
/// checking JPEG header dimensions against protocol caps and wire geometry before allocating pixels.
///
/// # Errors
/// Returns [`DeviceFrameDecodeError`] on unsupported format, invalid/oversized headers,
/// wire-geometry mismatch, or JPEG decode failure.
pub fn decode_device_frame_rgb(frame: &WireDeviceFrame) -> Result<(u32, u32, Vec<u8>), DeviceFrameDecodeError> {
    if DeviceFrameFormat::try_from(frame.format).ok() != Some(DeviceFrameFormat::Jpeg) {
        return Err(DeviceFrameDecodeError::UnsupportedFormat);
    }
    if frame.data.is_empty() || frame.data.len() > MAX_DEVICE_FRAME_BYTES {
        return Err(DeviceFrameDecodeError::PayloadOutOfBounds);
    }
    let (fb_w, fb_h, enc_w, enc_h) = (
        frame.framebuffer_width,
        frame.framebuffer_height,
        frame.encoded_width,
        frame.encoded_height,
    );
    if !dims_within_protocol_cap(fb_w, fb_h) || !dims_within_protocol_cap(enc_w, enc_h) || enc_w > fb_w || enc_h > fb_h
    {
        return Err(DeviceFrameDecodeError::DimensionsOutOfBounds(
            enc_w.max(fb_w),
            enc_h.max(fb_h),
        ));
    }
    let (hdr_w, hdr_h) = ImageReader::with_format(Cursor::new(&frame.data), ImageFormat::Jpeg)
        .into_dimensions()
        .map_err(|_| DeviceFrameDecodeError::InvalidHeader)?;
    if !dims_within_protocol_cap(hdr_w, hdr_h) {
        return Err(DeviceFrameDecodeError::DimensionsOutOfBounds(hdr_w, hdr_h));
    }
    if (hdr_w, hdr_h) != (enc_w, enc_h) {
        return Err(DeviceFrameDecodeError::DimensionMismatch(
            (hdr_w, hdr_h),
            (enc_w, enc_h),
        ));
    }
    let decoded = ImageReader::with_format(Cursor::new(&frame.data), ImageFormat::Jpeg)
        .decode()
        .map_err(|_| DeviceFrameDecodeError::DecodeFailed)?
        .into_rgb8();
    if decoded.width() != hdr_w || decoded.height() != hdr_h {
        return Err(DeviceFrameDecodeError::DecodeFailed);
    }
    Ok((hdr_w, hdr_h, decoded.into_raw()))
}

/// Validate and dispatch a wire [`DeviceAction`] into a local home [`SyncDeviceHandle`].
#[must_use]
pub fn dispatch_device_action(handle: &SyncDeviceHandle, action: &DeviceAction) -> InputOutcome {
    if handle.is_view_only() {
        return InputOutcome::RoleDenied;
    }
    if !handle.is_live() {
        return InputOutcome::TargetMissing;
    }
    let Some(command) = device_action_to_command(handle, action) else {
        return InputOutcome::Unspecified;
    };
    if handle.dispatch_input(command) {
        InputOutcome::Delivered
    } else {
        InputOutcome::TargetMissing
    }
}

pub(crate) fn clamp_device_watch_targets(targets: Vec<DeviceWatchTarget>) -> Vec<DeviceWatchTarget> {
    let (mut seen, mut clean) = (HashSet::new(), Vec::new());
    for mut t in targets {
        if horizon_sync_protocol::is_conversation_desktop_id(&t.panel_id) {
            continue;
        }
        let valid = validate_sync_id(&t.node_id, "id").is_ok() && validate_sync_id(&t.panel_id, "id").is_ok();
        if valid && seen.insert((t.node_id.clone(), t.panel_id.clone())) && clean.len() < MAX_DEVICE_WATCH_TARGETS {
            t.max_width = t
                .max_width
                .clamp(MIN_DEVICE_FRAMEBUFFER_WIDTH, MAX_DEVICE_FRAMEBUFFER_WIDTH);
            t.max_height = t
                .max_height
                .clamp(MIN_DEVICE_FRAMEBUFFER_HEIGHT, MAX_DEVICE_FRAMEBUFFER_HEIGHT);
            t.preferred_format = match DeviceFrameFormat::try_from(t.preferred_format) {
                Ok(DeviceFrameFormat::H264) => DeviceFrameFormat::H264 as i32,
                _ => DeviceFrameFormat::Jpeg as i32,
            };
            let max_fps = if t.preferred_format == DeviceFrameFormat::H264 as i32 {
                MAX_DEVICE_H264_FPS
            } else {
                MAX_DEVICE_FPS
            };
            t.max_fps = t.max_fps.clamp(MIN_DEVICE_FPS, max_fps);
            t.quality = t.quality.clamp(MIN_DEVICE_QUALITY, MAX_DEVICE_QUALITY);
            clean.push(t);
        }
    }
    clean
}

fn device_action_to_command(handle: &SyncDeviceHandle, action: &DeviceAction) -> Option<DeviceInputCommand> {
    translate_action(action, || current_framebuffer_dims(handle))
}

impl DeviceInputCommand {
    pub(crate) fn from_device_action(action: &DeviceAction, dims: (u32, u32)) -> Option<Self> {
        if !dims_within_protocol_cap(dims.0, dims.1) {
            return None;
        }
        translate_action(action, || dims)
    }
}

fn translate_action(action: &DeviceAction, dims: impl FnOnce() -> (u32, u32)) -> Option<DeviceInputCommand> {
    match action.action.as_ref()? {
        DeviceActionKind::Pointer(p) if norm_pair_valid(p.x, p.y) => {
            let (fb_w, fb_h) = dims();
            Some(DeviceInputCommand::Pointer {
                x: norm_coord_to_u16(p.x, fb_w),
                y: norm_coord_to_u16(p.y, fb_h),
                button_mask: u8::try_from(p.button_mask).ok()?,
            })
        }
        DeviceActionKind::Scroll(s) if norm_pair_valid(s.x, s.y) => {
            let (dx, dy) = (
                s.delta_x.clamp(-MAX_DEVICE_SCROLL_DELTA, MAX_DEVICE_SCROLL_DELTA),
                s.delta_y.clamp(-MAX_DEVICE_SCROLL_DELTA, MAX_DEVICE_SCROLL_DELTA),
            );
            if dx == 0 && dy == 0 {
                return None;
            }
            let (fb_w, fb_h) = dims();
            Some(DeviceInputCommand::Scroll {
                x: norm_coord_to_u16(s.x, fb_w),
                y: norm_coord_to_u16(s.y, fb_h),
                delta_x: dx,
                delta_y: dy,
            })
        }
        DeviceActionKind::Key(k) if k.keysym > 0 => Some(DeviceInputCommand::Key {
            keysym: k.keysym,
            down: k.down,
        }),
        DeviceActionKind::Text(t)
            if !t.text.is_empty() && t.text.len() <= MAX_DEVICE_TEXT_BYTES && !t.text.as_bytes().contains(&0) =>
        {
            Some(DeviceInputCommand::Text(t.text.clone()))
        }
        _ => None,
    }
}

fn current_framebuffer_dims(handle: &SyncDeviceHandle) -> (u32, u32) {
    handle
        .cached_dims()
        .or_else(|| {
            handle
                .bridge()
                .frame_slot()
                .latest_dims()
                .filter(|&(w, h)| w > 0 && h > 0)
        })
        .unwrap_or((1_920, 1_080))
}

fn norm_pair_valid(x: f32, y: f32) -> bool {
    x.is_finite() && y.is_finite() && (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn norm_coord_to_u16(norm: f32, extent: u32) -> u16 {
    let max_px = extent.saturating_sub(1).min(u32::from(u16::MAX));
    let px = (f64::from(norm.clamp(0.0, 1.0)) * f64::from(max_px)).round() as u32;
    u16::try_from(px.min(max_px)).unwrap_or(u16::MAX)
}

fn dims_within_protocol_cap(width: u32, height: u32) -> bool {
    (1..=MAX_DEVICE_FRAMEBUFFER_WIDTH).contains(&width)
        && (1..=MAX_DEVICE_FRAMEBUFFER_HEIGHT).contains(&height)
        && u64::from(width)
            .checked_mul(u64::from(height))
            .is_some_and(|pixels| pixels <= MAX_DEVICE_PIXELS)
}

pub(super) fn rgba_content_hash(width: u32, height: u32, rgba: &[u8]) -> u64 {
    const SEED: u64 = 0xcbf2_9ce4_8422_2325;
    const MULTIPLIER: u64 = 0x517c_c1b7_2722_0a95;

    let mut hash = SEED;
    let dims = (u64::from(width) << 32) | u64::from(height);
    hash = (hash.rotate_left(5) ^ dims).wrapping_mul(MULTIPLIER);

    let (words, remainder) = rgba.as_chunks::<8>();
    for bytes in words {
        let word = u64::from_le_bytes(*bytes);
        hash = (hash.rotate_left(5) ^ word).wrapping_mul(MULTIPLIER);
    }

    if !remainder.is_empty() {
        let mut tail = [0u8; 8];
        tail[..remainder.len()].copy_from_slice(remainder);
        let word = u64::from_le_bytes(tail);
        hash = (hash.rotate_left(5) ^ word).wrapping_mul(MULTIPLIER);
        let rem_len = u64::try_from(remainder.len()).unwrap_or(0);
        hash = (hash.rotate_left(5) ^ rem_len).wrapping_mul(MULTIPLIER);
    }

    hash ^ (hash >> 32)
}

fn scale_rgba_to_rgb_bounds(src_w: u32, src_h: u32, rgba: &[u8], max_w: u32, max_h: u32) -> (u32, u32, Vec<u8>) {
    let max_w = max_w.clamp(MIN_DEVICE_FRAMEBUFFER_WIDTH, MAX_DEVICE_FRAMEBUFFER_WIDTH);
    let max_h = max_h.clamp(MIN_DEVICE_FRAMEBUFFER_HEIGHT, MAX_DEVICE_FRAMEBUFFER_HEIGHT);
    if src_w <= max_w && src_h <= max_h {
        let mut rgb = Vec::with_capacity((src_w as usize).saturating_mul(src_h as usize).saturating_mul(3));
        for &[r, g, b, _] in rgba.as_chunks::<4>().0 {
            rgb.extend_from_slice(&[r, g, b]);
        }
        return (src_w, src_h, rgb);
    }
    let scale = (f64::from(max_w) / f64::from(src_w)).min(f64::from(max_h) / f64::from(src_h));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let dst_w = ((f64::from(src_w) * scale).round() as u32).clamp(1, max_w.min(src_w));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let dst_h = ((f64::from(src_h) * scale).round() as u32).clamp(1, max_h.min(src_h));
    (dst_w, dst_h, scale_nearest_rgb((src_w, src_h), rgba, 4, (dst_w, dst_h)))
}

fn scale_nearest_rgb(src_dims: (u32, u32), src: &[u8], src_stride: usize, dst_dims: (u32, u32)) -> Vec<u8> {
    let (sw, sh, dw, dh) = (
        src_dims.0 as usize,
        src_dims.1 as usize,
        dst_dims.0 as usize,
        dst_dims.1 as usize,
    );
    let mut out = vec![0u8; dw.saturating_mul(dh).saturating_mul(3)];
    for y in 0..dh {
        let sy = (y * sh / dh).min(sh.saturating_sub(1));
        for x in 0..dw {
            let sx = (x * sw / dw).min(sw.saturating_sub(1));
            let (s_idx, d_idx) = ((sy * sw + sx) * src_stride, (y * dw + x) * 3);
            if let (Some(src_px), Some(dst_px)) = (src.get(s_idx..s_idx + 3), out.get_mut(d_idx..d_idx + 3)) {
                dst_px.copy_from_slice(src_px);
            }
        }
    }
    out
}

fn encode_bounded_device_jpeg(
    mut width: u32,
    mut height: u32,
    rgb: &[u8],
    initial_quality: u8,
) -> Option<(u32, u32, Vec<u8>)> {
    let min_q = u8::try_from(MIN_DEVICE_QUALITY).unwrap_or(30);
    let mut current_rgb = Cow::Borrowed(rgb);
    for scale_attempt in 0..3 {
        let qualities: &[u8] = if scale_attempt == 0 {
            &[initial_quality, initial_quality.min(60), initial_quality.min(45), min_q]
        } else {
            &[min_q]
        };
        let mut last_q = None;
        for &q in qualities {
            if last_q.replace(q) == Some(q) {
                continue;
            }
            if let Some(buf) = frame_jpeg::encode_rgb_jpeg(width, height, &current_rgb, q)
                && buf.len() <= MAX_DEVICE_FRAME_BYTES
            {
                return Some((width, height, buf));
            }
        }
        if width <= 1 && height <= 1 {
            break;
        }
        let next = ((width / 2).max(1), (height / 2).max(1));
        current_rgb = Cow::Owned(scale_nearest_rgb((width, height), &current_rgb, 3, next));
        (width, height) = next;
    }
    None
}

pub(crate) fn live_device_handles(slot: &mut Vec<WeakDeviceMirrorHandle>) -> Vec<SyncDeviceMirrorHandle> {
    let mut out = Vec::with_capacity(slot.len());
    slot.retain(|w| SyncDeviceMirrorHandle::from_weak(w).map(|h| out.push(h)).is_some());
    out
}

pub(crate) fn deliver_decoded_device_frame(
    handles: &[SyncDeviceMirrorHandle],
    frame: &WireDeviceFrame,
) -> DeviceFrameAck {
    if !handles.is_empty() {
        match decode_device_frame_rgb(frame) {
            Ok((w, h, rgb)) => {
                for handle in handles {
                    let _ = handle.apply_decoded_rgb(w, h, &rgb);
                }
            }
            Err(err) => tracing::debug!("ignored invalid synced device frame: {err}"),
        }
    }
    DeviceFrameAck {
        node_id: frame.node_id.clone(),
        panel_id: frame.panel_id.clone(),
        frame_rev: frame.frame_rev,
    }
}

pub(super) fn remote_device_meta(summary: &BoardSummary, node_id: &str, panel_id: &str) -> Option<DevicePanelMeta> {
    let meta = summary
        .panels
        .iter()
        .find(|p| p.node_id == node_id && p.panel_id == panel_id)
        .and_then(|p| p.device_meta.clone());
    if !horizon_sync_protocol::is_desktop_stream_panel(panel_id) {
        return meta;
    }
    // A disconnected publisher can leave a cached panel with connected metadata on the board.
    let online = summary.nodes.iter().any(|n| n.node_id == node_id && n.online);
    Some(meta.filter(|_| online).unwrap_or_default())
}

#[derive(Default)]
pub(super) struct DeviceMetaUpdates {
    pub(super) disconnected_desktops: Vec<(SyncDeviceMirrorHandle, DevicePanelMeta)>,
    pub(super) remaining: Vec<(SyncDeviceMirrorHandle, DevicePanelMeta)>,
}

pub(super) fn collect_device_meta_updates(
    mirrors: &mut HashMap<(String, String), Vec<WeakDeviceMirrorHandle>>,
    summary: &BoardSummary,
) -> DeviceMetaUpdates {
    let mut updates = DeviceMetaUpdates::default();
    for ((nid, pid), hs) in mirrors.iter_mut() {
        let handles = live_device_handles(hs);
        // Only a live TLS viewer can publish connected metadata for a direct screen.
        if !horizon_sync_protocol::is_conversation_desktop_id(pid)
            && let Some(meta) = remote_device_meta(summary, nid, pid)
        {
            for handle in handles {
                if !meta.connected && handle.is_desktop_stream() {
                    updates.disconnected_desktops.push((handle, meta.clone()));
                } else {
                    updates.remaining.push((handle, meta.clone()));
                }
            }
        }
    }
    mirrors.retain(|_, hs| !hs.is_empty());
    updates
}

#[cfg(test)]
mod tests {
    mod picture_status;

    use super::super::device_video;
    use super::*;

    #[test]
    fn rgba_content_hash_matches_for_equal_buffers() {
        let aligned: Vec<u8> = (0u8..32).collect();
        let aligned_copy = aligned.clone();
        assert_eq!(
            rgba_content_hash(4, 2, &aligned),
            rgba_content_hash(4, 2, &aligned_copy)
        );

        let with_remainder: Vec<u8> = (0u8..12).collect();
        let remainder_copy = with_remainder.clone();
        assert_eq!(
            rgba_content_hash(3, 1, &with_remainder),
            rgba_content_hash(3, 1, &remainder_copy)
        );
    }

    #[test]
    fn rgba_content_hash_changes_on_single_byte_edits_including_remainder() {
        let aligned: Vec<u8> = (0u8..32).collect();
        let base_aligned = rgba_content_hash(4, 2, &aligned);
        for index in [0usize, 15, 31] {
            let mut mutated = aligned.clone();
            mutated[index] ^= 0x01;
            assert_ne!(
                rgba_content_hash(4, 2, &mutated),
                base_aligned,
                "expected aligned hash change at byte {index}"
            );
        }

        let with_remainder: Vec<u8> = (0u8..19).collect();
        let base_rem = rgba_content_hash(3, 1, &with_remainder);
        for index in [0usize, 9, 16, 17, 18] {
            let mut mutated = with_remainder.clone();
            mutated[index] ^= 0x01;
            assert_ne!(
                rgba_content_hash(3, 1, &mutated),
                base_rem,
                "expected remainder hash change at byte {index}"
            );
        }
    }

    #[test]
    fn rgba_content_hash_changes_when_dimensions_differ() {
        let pixels: Vec<u8> = (0u8..24).collect();
        let h_6x1 = rgba_content_hash(6, 1, &pixels);
        let h_3x2 = rgba_content_hash(3, 2, &pixels);
        let h_2x3 = rgba_content_hash(2, 3, &pixels);
        let h_1x6 = rgba_content_hash(1, 6, &pixels);

        assert_ne!(h_6x1, h_3x2);
        assert_ne!(h_6x1, h_2x3);
        assert_ne!(h_6x1, h_1x6);
        assert_ne!(h_3x2, h_2x3);
        assert_ne!(h_3x2, h_1x6);
        assert_ne!(h_2x3, h_1x6);
    }

    #[test]
    fn clamp_device_watch_targets_preserves_h264_and_defaults_other_formats_to_jpeg() {
        let clamped = clamp_device_watch_targets(vec![
            DeviceWatchTarget {
                node_id: "node-a".into(),
                panel_id: "dev-h264".into(),
                max_width: 1_280,
                max_height: 720,
                max_fps: 15,
                quality: 75,
                preferred_format: DeviceFrameFormat::H264 as i32,
                key_frame_epoch: 2,
            },
            DeviceWatchTarget {
                node_id: "node-a".into(),
                panel_id: "dev-unspec".into(),
                max_width: 1_280,
                max_height: 720,
                max_fps: 10,
                quality: 70,
                preferred_format: DeviceFrameFormat::Unspecified as i32,
                key_frame_epoch: 0,
            },
        ]);
        assert_eq!(clamped.len(), 2);
        assert_eq!(clamped[0].preferred_format, DeviceFrameFormat::H264 as i32);
        assert_eq!(clamped[0].key_frame_epoch, 2);
        assert_eq!(clamped[1].preferred_format, DeviceFrameFormat::Jpeg as i32);
    }

    pub(super) struct FakeH264Factory {
        pub(super) oversized_until_width: u32,
    }

    struct FakeH264Encoder {
        width: u32,
        oversized_until_width: u32,
    }

    impl DeviceH264EncoderFactory for FakeH264Factory {
        fn create(
            &self,
            params: device_video::H264EncodeParams,
        ) -> Result<Box<dyn device_video::DeviceH264Encoder>, device_video::DeviceVideoError> {
            Ok(Box::new(FakeH264Encoder {
                width: params.width,
                oversized_until_width: self.oversized_until_width,
            }))
        }
    }

    impl device_video::DeviceH264Encoder for FakeH264Encoder {
        fn encode_rgba(
            &mut self,
            _rgba: &[u8],
            width: u32,
            _height: u32,
            force_key_frame: bool,
        ) -> Result<device_video::EncodedH264Frame, device_video::DeviceVideoError> {
            assert_eq!(width, self.width);
            let len = if self.oversized_until_width > 0 && self.width > self.oversized_until_width {
                MAX_DEVICE_FRAME_BYTES + 128
            } else if force_key_frame {
                128
            } else {
                32
            };
            let mut data = vec![0x00, 0x00, 0x00, 0x01, if force_key_frame { 0x65 } else { 0x41 }];
            data.resize(len, 0x22);
            Ok(device_video::EncodedH264Frame {
                data,
                key_frame: force_key_frame,
            })
        }
    }

    pub(super) fn push_synthetic_frame(bridge: &DeviceSessionBridge, width: u32, height: u32, seed: u8) {
        let len = (width as usize) * (height as usize) * 4;
        let mut rgba = vec![seed; len];
        for (idx, px) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            px[0] = seed.wrapping_add(u8::try_from(idx % 251).unwrap_or(0));
            px[3] = 255;
        }
        assert!(bridge.frame_slot().store_rgba(width, height, rgba));
    }

    pub(super) fn h264_demand(
        panel_id: &str,
        max_width: u32,
        max_height: u32,
        max_fps: u32,
        epoch: u64,
    ) -> DeviceWatchDemand {
        DeviceWatchDemand {
            node_id: "node-a".into(),
            panel_id: panel_id.into(),
            active_watchers: 1,
            max_width,
            max_height,
            max_fps,
            quality: 75,
            format: DeviceFrameFormat::H264 as i32,
            key_frame_epoch: epoch,
        }
    }

    #[test]
    fn sync_direct_desktop_home_rejects_retired_registrations_and_conversation_demand() {
        use horizon_sync_protocol::DESKTOP_STREAM_PANEL_ID;

        use crate::sync::catalog::{SyncNodeCatalog, published_panels};

        const RETIRED: &str = "desktop-stream-11111111-1111-4111-8111-111111111111";
        const DIRECT: &str = "desktop-direct-11111111-1111-4111-8111-111111111111";
        let mut catalog = SyncNodeCatalog::default();
        let mut exporter = DeviceFrameExporter::with_test_factory(DeviceMirrorConfig::default(), None);
        let mut budget = EncodeBudgetController::default();
        for id in [RETIRED, DIRECT, DESKTOP_STREAM_PANEL_ID, "vnc"] {
            let device = SyncDeviceHandle::new(Arc::new(DeviceSessionBridge::new()), false);
            let reg = SyncPanelRegistration::new_device(id, "ws", "Device", DevicePanelMeta::default(), device);
            assert_eq!(reg.device.is_some(), matches!(id, DESKTOP_STREAM_PANEL_ID | "vnc"));
            catalog.panels.push(reg);
            exporter.apply_demand(h264_demand(id, 320, 180, 30, 0), &mut budget);
        }
        assert_eq!(exporter.panels.len(), 2);
        assert!(exporter.panels.contains_key(DESKTOP_STREAM_PANEL_ID));
        assert!(exporter.panels.contains_key("vnc"));
        let ids = |enabled| {
            published_panels(&catalog, enabled)
                .into_iter()
                .map(|p| p.summary.panel_id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(false), [DESKTOP_STREAM_PANEL_ID, "vnc"]);
        assert_eq!(ids(true), [DIRECT, DESKTOP_STREAM_PANEL_ID, "vnc"]);
    }

    #[test]
    fn exporter_falls_back_to_jpeg_when_h264_encoder_is_absent() {
        let bridge = Arc::new(DeviceSessionBridge::new());
        push_synthetic_frame(&bridge, 320, 180, 10);
        let reg = SyncPanelRegistration::new_device(
            "dev-1",
            "ws-1",
            "Dev",
            DevicePanelMeta::default(),
            SyncDeviceHandle::new(Arc::clone(&bridge), false),
        );
        let mut exporter = DeviceFrameExporter::with_test_factory(DeviceMirrorConfig::default(), None);
        let mut budget = EncodeBudgetController::default();
        exporter.apply_demand(h264_demand("dev-1", 320, 180, 30, 0), &mut budget);

        let frames = exporter.export_due_frames("node-a", &[&reg], Instant::now(), &mut budget);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].format, DeviceFrameFormat::Jpeg as i32);
        assert!(!frames[0].key_frame);
        assert_eq!(frames[0].stream_id, 0);
    }

    #[test]
    fn exporter_h264_emits_key_frame_first_on_epoch_rise_each_90_frames_and_new_stream_on_resize() {
        let bridge = Arc::new(DeviceSessionBridge::new());
        let reg = SyncPanelRegistration::new_device(
            "dev-1",
            "ws-1",
            "Dev",
            DevicePanelMeta::default(),
            SyncDeviceHandle::new(Arc::clone(&bridge), false),
        );
        let factory = Arc::new(FakeH264Factory {
            oversized_until_width: 0,
        });
        let mut exporter = DeviceFrameExporter::with_test_factory(DeviceMirrorConfig::default(), Some(factory));
        let mut budget = EncodeBudgetController::default();
        exporter.apply_demand(h264_demand("dev-1", 320, 180, 30, 0), &mut budget);

        let t0 = Instant::now();
        // Frame 1: key frame first.
        push_synthetic_frame(&bridge, 320, 180, 1);
        let f1 = exporter.export_due_frames("node-a", &[&reg], t0, &mut budget);
        assert_eq!(f1.len(), 1);
        assert_eq!(f1[0].format, DeviceFrameFormat::H264 as i32);
        assert!(f1[0].key_frame);
        assert!(f1[0].stream_id > 0);
        assert_eq!(f1[0].frame_rev, 1);
        let stream_1 = f1[0].stream_id;

        // Frame 2: delta on same stream.
        push_synthetic_frame(&bridge, 320, 180, 2);
        let f2 = exporter.export_due_frames("node-a", &[&reg], t0 + Duration::from_millis(50), &mut budget);
        assert_eq!(f2.len(), 1);
        assert!(!f2[0].key_frame);
        assert_eq!(f2[0].stream_id, stream_1);
        assert_eq!(f2[0].frame_rev, 2);

        // Rising key_frame_epoch forces a key frame even when pixels are unchanged.
        exporter.apply_demand(h264_demand("dev-1", 320, 180, 30, 1), &mut budget);
        let f3 = exporter.export_due_frames("node-a", &[&reg], t0 + Duration::from_millis(55), &mut budget);
        assert_eq!(f3.len(), 1);
        assert!(f3[0].key_frame);
        assert_eq!(f3[0].stream_id, stream_1);
        assert_eq!(f3[0].frame_rev, 3);

        // 89 deltas followed by a forced periodic key frame on the 90th frame after f3.
        let mut t = t0 + Duration::from_millis(100);
        for step in 1..device_video::H264_KEY_FRAME_INTERVAL {
            push_synthetic_frame(&bridge, 320, 180, u8::try_from((step + 3) % 250).unwrap_or(1));
            t += Duration::from_millis(40);
            let out = exporter.export_due_frames("node-a", &[&reg], t, &mut budget);
            assert_eq!(out.len(), 1);
            assert!(!out[0].key_frame, "unexpected early key frame at step {step}");
        }
        push_synthetic_frame(&bridge, 320, 180, 200);
        t += Duration::from_millis(40);
        let periodic = exporter.export_due_frames("node-a", &[&reg], t, &mut budget);
        assert_eq!(periodic.len(), 1);
        assert!(periodic[0].key_frame, "expected periodic key frame at interval 90");

        // Framebuffer size change bumps stream_id and emits a key frame.
        push_synthetic_frame(&bridge, 400, 224, 201);
        t += Duration::from_millis(40);
        let resized = exporter.export_due_frames("node-a", &[&reg], t, &mut budget);
        assert_eq!(resized.len(), 1);
        assert!(resized[0].key_frame);
        assert_ne!(resized[0].stream_id, stream_1);
        assert_eq!((resized[0].encoded_width, resized[0].encoded_height), (320, 178));
    }

    #[test]
    fn exporter_h264_never_emits_frame_above_byte_cap() {
        let bridge = Arc::new(DeviceSessionBridge::new());
        push_synthetic_frame(&bridge, 640, 360, 7);
        let reg = SyncPanelRegistration::new_device(
            "dev-1",
            "ws-1",
            "Dev",
            DevicePanelMeta::default(),
            SyncDeviceHandle::new(Arc::clone(&bridge), false),
        );
        // Oversized at width 640, succeeds after halving to width 320.
        let factory = Arc::new(FakeH264Factory {
            oversized_until_width: 320,
        });
        let mut exporter = DeviceFrameExporter::with_test_factory(DeviceMirrorConfig::default(), Some(factory));
        let mut budget = EncodeBudgetController::default();
        exporter.apply_demand(h264_demand("dev-1", 640, 360, 30, 0), &mut budget);

        let frames = exporter.export_due_frames("node-a", &[&reg], Instant::now(), &mut budget);
        assert_eq!(frames.len(), 1);
        assert!(frames[0].data.len() <= MAX_DEVICE_FRAME_BYTES);
        assert_eq!(frames[0].encoded_width, 320);
        assert!(frames[0].key_frame);

        // The smaller stream stays: the next changed frame is a delta frame of the same stream.
        let shrunk_stream = frames[0].stream_id;
        push_synthetic_frame(&bridge, 640, 360, 8);
        let later = Instant::now() + Duration::from_secs(1);
        let next = exporter.export_due_frames("node-a", &[&reg], later, &mut budget);
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].stream_id, shrunk_stream);
        assert_eq!(next[0].encoded_width, 320);
        assert!(!next[0].key_frame);

        // Even if every retry exceeds the byte cap, the exporter drops the frame instead of sending it.
        let always_oversized = Arc::new(FakeH264Factory {
            oversized_until_width: 1,
        });
        let mut strict = DeviceFrameExporter::with_test_factory(DeviceMirrorConfig::default(), Some(always_oversized));
        strict.apply_demand(h264_demand("dev-1", 640, 360, 30, 0), &mut budget);
        assert!(
            strict
                .export_due_frames("node-a", &[&reg], Instant::now(), &mut budget)
                .is_empty()
        );
    }

    pub(super) struct FailingFirstFactory {
        pub(super) failures_left: std::sync::atomic::AtomicUsize,
    }

    impl DeviceH264EncoderFactory for FailingFirstFactory {
        fn create(
            &self,
            params: device_video::H264EncodeParams,
        ) -> Result<Box<dyn device_video::DeviceH264Encoder>, device_video::DeviceVideoError> {
            use std::sync::atomic::Ordering;
            if self.failures_left.load(Ordering::Relaxed) > 0 {
                self.failures_left.fetch_sub(1, Ordering::Relaxed);
                return Err(device_video::DeviceVideoError::EncoderInit("synthetic".into()));
            }
            Ok(Box::new(FakeH264Encoder {
                width: params.width,
                oversized_until_width: 0,
            }))
        }
    }

    #[test]
    fn exporter_h264_sends_a_static_frame_after_an_encoder_failure() {
        let bridge = Arc::new(DeviceSessionBridge::new());
        push_synthetic_frame(&bridge, 320, 180, 3);
        let reg = SyncPanelRegistration::new_device(
            "dev-1",
            "ws-1",
            "Dev",
            DevicePanelMeta::default(),
            SyncDeviceHandle::new(Arc::clone(&bridge), false),
        );
        let factory = Arc::new(FailingFirstFactory {
            failures_left: std::sync::atomic::AtomicUsize::new(1),
        });
        let mut exporter = DeviceFrameExporter::with_test_factory(DeviceMirrorConfig::default(), Some(factory));
        let mut budget = EncodeBudgetController::default();
        exporter.apply_demand(h264_demand("dev-1", 320, 180, 30, 0), &mut budget);

        let start = Instant::now();
        assert!(
            exporter
                .export_due_frames("node-a", &[&reg], start, &mut budget)
                .is_empty()
        );
        // The screen did not change, and the frame still goes out on the next tick.
        let frames = exporter.export_due_frames("node-a", &[&reg], start + Duration::from_secs(1), &mut budget);
        assert_eq!(frames.len(), 1);
        assert!(frames[0].key_frame);
    }

    #[test]
    fn exporter_h264_keeps_30_fps_when_the_publisher_tick_is_25_ms() {
        let bridge = Arc::new(DeviceSessionBridge::new());
        let reg = SyncPanelRegistration::new_device(
            "dev-1",
            "ws-1",
            "Dev",
            DevicePanelMeta::default(),
            SyncDeviceHandle::new(Arc::clone(&bridge), false),
        );
        let factory = Arc::new(FakeH264Factory {
            oversized_until_width: 0,
        });
        let mut exporter = DeviceFrameExporter::with_test_factory(DeviceMirrorConfig::default(), Some(factory));
        let mut budget = EncodeBudgetController::default();
        exporter.apply_demand(h264_demand("dev-1", 320, 180, 30, 0), &mut budget);

        let start = Instant::now();
        let mut sent = 0usize;
        for tick in 0..40u32 {
            push_synthetic_frame(&bridge, 320, 180, u8::try_from(tick).unwrap_or(0));
            let now = start + Duration::from_millis(u64::from(tick) * 25);
            sent += exporter.export_due_frames("node-a", &[&reg], now, &mut budget).len();
            let due = exporter.next_frame_due_in(now).expect("an active stream");
            assert!(due <= Duration::from_millis(34));
        }
        // 40 ticks cover 1 s: 30 frames each second, not one frame for each second tick.
        assert!((29..=31).contains(&sent), "sent {sent} frames in one second");
    }

    #[test]
    fn publisher_reconnects_when_the_video_capability_no_longer_matches() {
        assert!(device_video_advert_is_stale(false, true), "the library became ready");
        assert!(device_video_advert_is_stale(true, false), "the encoder stopped");
        assert!(!device_video_advert_is_stale(true, true));
        assert!(!device_video_advert_is_stale(false, false));
    }

    #[test]
    fn exporter_h264_static_screen_does_not_ask_for_a_short_wait() {
        let bridge = Arc::new(DeviceSessionBridge::new());
        push_synthetic_frame(&bridge, 320, 180, 5);
        let reg = SyncPanelRegistration::new_device(
            "dev-1",
            "ws-1",
            "Dev",
            DevicePanelMeta::default(),
            SyncDeviceHandle::new(Arc::clone(&bridge), false),
        );
        let factory = Arc::new(FakeH264Factory {
            oversized_until_width: 0,
        });
        let mut exporter = DeviceFrameExporter::with_test_factory(DeviceMirrorConfig::default(), Some(factory));
        let mut budget = EncodeBudgetController::default();
        exporter.apply_demand(h264_demand("dev-1", 320, 180, 30, 0), &mut budget);

        let start = Instant::now();
        assert_eq!(
            exporter.export_due_frames("node-a", &[&reg], start, &mut budget).len(),
            1
        );
        // The screen does not change. Each look moves the next look one frame interval on.
        for tick in 1..=20u64 {
            let now = start + Duration::from_millis(tick * 40);
            assert!(
                exporter
                    .export_due_frames("node-a", &[&reg], now, &mut budget)
                    .is_empty()
            );
            let due = exporter.next_frame_due_in(now).expect("an active stream");
            assert!(due >= Duration::from_millis(30), "tick {tick}: wait is {due:?}");
        }
    }

    #[test]
    fn exporter_publishes_demanded_fps_updates_on_demand_and_budget_and_clears_on_end() {
        let bridge = Arc::new(DeviceSessionBridge::new());
        let reg = SyncPanelRegistration::new_device(
            "dev-1",
            "ws-1",
            "Dev",
            DevicePanelMeta::default(),
            SyncDeviceHandle::new(Arc::clone(&bridge), false),
        );
        let factory = Arc::new(FakeH264Factory {
            oversized_until_width: 0,
        });
        let cfg = DeviceMirrorConfig {
            encode_budget_percent: 100,
            ..DeviceMirrorConfig::default()
        };
        let mut exporter = DeviceFrameExporter::with_test_factory(cfg, Some(factory));
        let mut budget = EncodeBudgetController::new(cfg.encode_budget_percent);
        assert_eq!(bridge.sync_demanded_fps(), 0);

        // H.264 demand publishes the demanded rate even before a frame is present.
        exporter.apply_demand(h264_demand("dev-1", 320, 180, 30, 0), &mut budget);
        let t0 = Instant::now();
        let _ = exporter.export_due_frames("node-a", &[&reg], t0, &mut budget);
        assert_eq!(bridge.sync_demanded_fps(), 30);

        // Demand changes (including JPEG) update the published rate immediately.
        exporter.apply_demand(h264_demand("dev-1", 320, 180, 24, 0), &mut budget);
        assert_eq!(bridge.sync_demanded_fps(), 24);
        exporter.apply_demand(
            DeviceWatchDemand {
                node_id: "node-a".into(),
                panel_id: "dev-1".into(),
                active_watchers: 1,
                max_width: 320,
                max_height: 180,
                max_fps: 10,
                quality: 75,
                format: DeviceFrameFormat::Jpeg as i32,
                key_frame_epoch: 0,
            },
            &mut budget,
        );
        assert_eq!(bridge.sync_demanded_fps(), 10);

        // Budget scaling lowers the published rate to the budget-scaled effective fps.
        exporter.apply_demand(h264_demand("dev-1", 320, 180, 30, 0), &mut budget);
        assert_eq!(bridge.sync_demanded_fps(), 30);
        // 50 ms/frame at 30 fps = 1500 ms/s > 1000 ms/s budget -> scale 2/3 -> 20 fps.
        budget.record_encode_cost("dev-1", Duration::from_millis(50));
        let _ = exporter.export_due_frames("node-a", &[&reg], t0 + Duration::from_millis(40), &mut budget);
        assert_eq!(bridge.sync_demanded_fps(), 20);

        // Last watcher leaving clears the bridge rate to 0.
        exporter.apply_demand(
            DeviceWatchDemand {
                active_watchers: 0,
                ..h264_demand("dev-1", 320, 180, 30, 0)
            },
            &mut budget,
        );
        assert_eq!(bridge.sync_demanded_fps(), 0);

        // Ending the publisher session (reset) clears the bridge rate to 0.
        exporter.apply_demand(h264_demand("dev-1", 320, 180, 30, 0), &mut budget);
        let _ = exporter.export_due_frames("node-a", &[&reg], t0 + Duration::from_millis(80), &mut budget);
        assert_eq!(bridge.sync_demanded_fps(), 30);
        exporter.reset(&mut budget);
        assert_eq!(bridge.sync_demanded_fps(), 0);

        // Closing the panel (prune_missing) clears the bridge rate to 0.
        exporter.apply_demand(h264_demand("dev-1", 320, 180, 30, 0), &mut budget);
        let _ = exporter.export_due_frames("node-a", &[&reg], t0 + Duration::from_millis(120), &mut budget);
        assert_eq!(bridge.sync_demanded_fps(), 30);
        exporter.prune_missing(&HashSet::new(), &mut budget);
        assert_eq!(bridge.sync_demanded_fps(), 0);

        // Dropping the exporter clears the bridge rate to 0.
        exporter.apply_demand(h264_demand("dev-1", 320, 180, 30, 0), &mut budget);
        let _ = exporter.export_due_frames("node-a", &[&reg], t0 + Duration::from_millis(160), &mut budget);
        assert_eq!(bridge.sync_demanded_fps(), 30);
        drop(exporter);
        assert_eq!(bridge.sync_demanded_fps(), 0);
    }

    #[test]
    fn encode_bounded_device_jpeg_roundtrips_at_min_and_max_device_quality() {
        let (w, h) = (64, 48);
        let rgb = vec![128u8; (w as usize) * (h as usize) * 3];
        let min_q = u8::try_from(MIN_DEVICE_QUALITY).expect("min device quality");
        let max_q = u8::try_from(MAX_DEVICE_QUALITY).expect("max device quality");

        for quality in [min_q, max_q] {
            let (enc_w, enc_h, jpeg) = encode_bounded_device_jpeg(w, h, &rgb, quality).expect("encode device jpeg");
            assert_eq!((enc_w, enc_h), (w, h));
            let decoded = ImageReader::with_format(Cursor::new(&jpeg), ImageFormat::Jpeg)
                .decode()
                .expect("decode device jpeg")
                .into_rgb8();
            assert_eq!(decoded.dimensions(), (w, h));
        }
    }

    #[test]
    fn exporter_h264_ignores_one_time_init_spike_in_budget_and_wires_sync_wake() {
        struct SlowInitFactory;
        impl DeviceH264EncoderFactory for SlowInitFactory {
            fn create(
                &self,
                params: device_video::H264EncodeParams,
            ) -> Result<Box<dyn device_video::DeviceH264Encoder>, device_video::DeviceVideoError> {
                std::thread::sleep(Duration::from_millis(60));
                Ok(Box::new(FakeH264Encoder {
                    width: params.width,
                    oversized_until_width: 0,
                }))
            }
        }

        let bridge = Arc::new(DeviceSessionBridge::new());
        push_synthetic_frame(&bridge, 320, 180, 1);
        let reg = SyncPanelRegistration::new_device(
            "dev-1",
            "ws-1",
            "Dev",
            DevicePanelMeta::default(),
            SyncDeviceHandle::new(Arc::clone(&bridge), false),
        );
        let wakes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let wakes_cb = Arc::clone(&wakes);
        let mut exporter =
            DeviceFrameExporter::with_test_factory(DeviceMirrorConfig::default(), Some(Arc::new(SlowInitFactory)));
        exporter.set_sync_wake(Some(Arc::new(move || {
            wakes_cb.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        })));
        let mut budget = EncodeBudgetController::default();

        // Unwatched: live frame does not wake the publisher.
        bridge.notify_live_frame();
        assert_eq!(wakes.load(std::sync::atomic::Ordering::Acquire), 0);

        exporter.apply_demand(h264_demand("dev-1", 320, 180, 30, 0), &mut budget);
        let t0 = Instant::now();
        let f1 = exporter.export_due_frames("node-a", &[&reg], t0, &mut budget);
        assert_eq!(f1.len(), 1);
        // Slow 60 ms one-time init must not poison the 50% budget down from 30 fps.
        assert_eq!(budget.effective_fps(30), 30);
        assert_eq!(bridge.sync_demanded_fps(), 30);

        // Watched: live frame wakes the publisher immediately.
        bridge.notify_live_frame();
        assert_eq!(wakes.load(std::sync::atomic::Ordering::Acquire), 1);

        // When watcher leaves, wake is detached so idle frames cause zero wakes.
        exporter.apply_demand(
            DeviceWatchDemand {
                active_watchers: 0,
                ..h264_demand("dev-1", 320, 180, 30, 0)
            },
            &mut budget,
        );
        bridge.notify_live_frame();
        assert_eq!(wakes.load(std::sync::atomic::Ordering::Acquire), 1);
    }

    #[test]
    fn cached_dims_survive_catalog_sync_handle_rebuilds_for_non_1080p_inputs() {
        use horizon_sync_protocol::{DevicePointerAction, DeviceScrollAction};

        let state = crate::DevicePanelState::new(crate::DeviceViewTarget::parse("127.0.0.1:5900").expect("target"));
        let received = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recv_cb = Arc::clone(&received);
        state.bridge().attach_live_arc_source(|| None, Arc::new(|| true));
        state.bridge().set_input_dispatcher(Some(Arc::new(move |cmd| {
            recv_cb.lock().expect("lock").push(cmd);
            true
        })));

        // First handle learns non-1080p dimensions (e.g. 2560x1440 from live frame or metadata).
        let handle_before = state.sync_handle();
        handle_before.set_cached_dims(2_560, 1_440);

        // Catalog rebuild constructs a brand-new SyncDeviceHandle and DevicePanelMeta without
        // explicit framebuffer size: shared bridge dims must survive instead of resetting to 0.
        let meta = state.sync_device_meta(None, true, Some("Workstation"));
        assert_eq!((meta.framebuffer_width, meta.framebuffer_height), (2_560, 1_440));
        let rebuilt_handle = state.sync_handle();
        assert_eq!(rebuilt_handle.cached_dims(), Some((2_560, 1_440)));

        // Even a registration built with zeroed metadata preserves previously known live dims.
        let zero_meta_reg =
            SyncPanelRegistration::new_device("dev-1", "ws-1", "Dev", DevicePanelMeta::default(), state.sync_handle());
        let handle_after = zero_meta_reg.device.expect("device handle");
        assert_eq!(handle_after.cached_dims(), Some((2_560, 1_440)));

        // Pointer and scroll actions map against 2560x1440 rather than falling back to 1920x1080.
        let ptr_action = DeviceAction {
            action: Some(DeviceActionKind::Pointer(DevicePointerAction {
                x: 0.5,
                y: 0.5,
                button_mask: 1,
            })),
        };
        let scroll_action = DeviceAction {
            action: Some(DeviceActionKind::Scroll(DeviceScrollAction {
                x: 1.0,
                y: 1.0,
                delta_x: 0,
                delta_y: -2,
            })),
        };
        assert_eq!(
            dispatch_device_action(&handle_after, &ptr_action),
            InputOutcome::Delivered
        );
        assert_eq!(
            dispatch_device_action(&handle_after, &scroll_action),
            InputOutcome::Delivered
        );

        let commands = received.lock().expect("lock");
        assert_eq!(
            commands.as_slice(),
            &[
                DeviceInputCommand::Pointer {
                    x: 1_280,
                    y: 720,
                    button_mask: 1,
                },
                DeviceInputCommand::Scroll {
                    x: 2_559,
                    y: 1_439,
                    delta_x: 0,
                    delta_y: -2,
                },
            ]
        );
    }

    #[test]
    fn exporter_jpeg_paces_next_frame_due_in_and_stays_quiet_on_static_screen() {
        let bridge = Arc::new(DeviceSessionBridge::new());
        let reg = SyncPanelRegistration::new_device(
            "dev-1",
            "ws-1",
            "Dev",
            DevicePanelMeta::default(),
            SyncDeviceHandle::new(Arc::clone(&bridge), false),
        );
        let mut exporter = DeviceFrameExporter::with_test_factory(DeviceMirrorConfig::default(), None);
        let mut budget = EncodeBudgetController::default();
        let jpeg_demand = DeviceWatchDemand {
            node_id: "node-a".into(),
            panel_id: "dev-1".into(),
            active_watchers: 1,
            max_width: 320,
            max_height: 180,
            max_fps: 15,
            quality: 75,
            format: DeviceFrameFormat::Jpeg as i32,
            key_frame_epoch: 0,
        };
        exporter.apply_demand(jpeg_demand.clone(), &mut budget);

        let start = Instant::now();
        push_synthetic_frame(&bridge, 320, 180, 1);
        let first = exporter.export_due_frames("node-a", &[&reg], start, &mut budget);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].format, DeviceFrameFormat::Jpeg as i32);

        // Checked 6 ms before the 66 ms interval ends: next_frame_due_in must return 6 ms
        // instead of None (which used to fall back to the 25 ms read-poll floor).
        let early = start + Duration::from_millis(60);
        push_synthetic_frame(&bridge, 320, 180, 2);
        assert!(
            exporter
                .export_due_frames("node-a", &[&reg], early, &mut budget)
                .is_empty()
        );
        assert_eq!(exporter.next_frame_due_in(early), Some(Duration::from_millis(6)));

        // At the due time (66 ms), the second JPEG frame exports immediately.
        let due = start + Duration::from_millis(66);
        let second = exporter.export_due_frames("node-a", &[&reg], due, &mut budget);
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].format, DeviceFrameFormat::Jpeg as i32);

        // Static screen keeps next_frame_due_in at one full interval (no busy-spin).
        let later = due + Duration::from_millis(70);
        assert!(
            exporter
                .export_due_frames("node-a", &[&reg], later, &mut budget)
                .is_empty()
        );
        assert_eq!(exporter.next_frame_due_in(later), Some(Duration::from_millis(66)));

        // Unwatching clears pacing immediately.
        exporter.apply_demand(
            DeviceWatchDemand {
                active_watchers: 0,
                ..jpeg_demand
            },
            &mut budget,
        );
        assert_eq!(exporter.next_frame_due_in(later), None);
    }

    #[test]
    fn jpeg_device_panel_is_excluded_from_h264_encode_budget() {
        let jpeg_bridge = Arc::new(DeviceSessionBridge::new());
        let h264_bridge = Arc::new(DeviceSessionBridge::new());
        let jpeg_reg = SyncPanelRegistration::new_device(
            "dev-jpeg",
            "ws-1",
            "JpegDev",
            DevicePanelMeta::default(),
            SyncDeviceHandle::new(Arc::clone(&jpeg_bridge), false),
        );
        let h264_reg = SyncPanelRegistration::new_device(
            "dev-h264",
            "ws-1",
            "H264Dev",
            DevicePanelMeta::default(),
            SyncDeviceHandle::new(Arc::clone(&h264_bridge), false),
        );
        let factory = Arc::new(FakeH264Factory {
            oversized_until_width: 0,
        });
        let cfg = DeviceMirrorConfig {
            encode_budget_percent: 100,
            ..DeviceMirrorConfig::default()
        };
        let mut exporter = DeviceFrameExporter::with_test_factory(cfg, Some(factory));
        let mut budget = EncodeBudgetController::new(cfg.encode_budget_percent);

        exporter.apply_demand(
            DeviceWatchDemand {
                node_id: "node-a".into(),
                panel_id: "dev-jpeg".into(),
                active_watchers: 1,
                max_width: 320,
                max_height: 180,
                max_fps: 10,
                quality: 75,
                format: DeviceFrameFormat::Jpeg as i32,
                key_frame_epoch: 0,
            },
            &mut budget,
        );
        exporter.apply_demand(h264_demand("dev-h264", 320, 180, 30, 0), &mut budget);

        let t0 = Instant::now();
        push_synthetic_frame(&jpeg_bridge, 320, 180, 1);
        push_synthetic_frame(&h264_bridge, 320, 180, 1);
        let out = exporter.export_due_frames("node-a", &[&jpeg_reg, &h264_reg], t0, &mut budget);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].format, DeviceFrameFormat::Jpeg as i32);
        assert_eq!(out[1].format, DeviceFrameFormat::H264 as i32);

        // Even under heavy H.264 load, the JPEG panel stays at its own 10 fps and is not charged.
        budget.record_encode_cost_at("dev-h264", Duration::from_millis(50), t0);
        // Recording against a JPEG panel is ignored because it is not registered in the H.264 budget.
        budget.record_encode_cost_at("dev-jpeg", Duration::from_millis(500), t0);
        let _ = exporter.export_due_frames(
            "node-a",
            &[&jpeg_reg, &h264_reg],
            t0 + Duration::from_millis(120),
            &mut budget,
        );
        assert_eq!(h264_bridge.sync_demanded_fps(), 20);
        assert_eq!(jpeg_bridge.sync_demanded_fps(), 10);
    }

    #[test]
    fn static_h264_device_panel_stops_throttling_active_panel_after_idle_window() {
        let idle_bridge = Arc::new(DeviceSessionBridge::new());
        let active_bridge = Arc::new(DeviceSessionBridge::new());
        let idle_reg = SyncPanelRegistration::new_device(
            "dev-idle",
            "ws-1",
            "IdleDev",
            DevicePanelMeta::default(),
            SyncDeviceHandle::new(Arc::clone(&idle_bridge), false),
        );
        let active_reg = SyncPanelRegistration::new_device(
            "dev-active",
            "ws-1",
            "ActiveDev",
            DevicePanelMeta::default(),
            SyncDeviceHandle::new(Arc::clone(&active_bridge), false),
        );
        let factory = Arc::new(FakeH264Factory {
            oversized_until_width: 0,
        });
        let cfg = DeviceMirrorConfig {
            encode_budget_percent: 100,
            ..DeviceMirrorConfig::default()
        };
        let mut exporter = DeviceFrameExporter::with_test_factory(cfg, Some(factory));
        let mut budget = EncodeBudgetController::new(cfg.encode_budget_percent);
        exporter.apply_demand(h264_demand("dev-idle", 320, 180, 30, 0), &mut budget);
        exporter.apply_demand(h264_demand("dev-active", 320, 180, 30, 0), &mut budget);

        let t0 = Instant::now();
        push_synthetic_frame(&idle_bridge, 320, 180, 1);
        push_synthetic_frame(&active_bridge, 320, 180, 1);
        let _ = exporter.export_due_frames("node-a", &[&idle_reg, &active_reg], t0, &mut budget);

        // Both panels active -> 25 ms * 30 fps each = 1500 ms/s > 1000 ms/s -> both throttled to 20 fps.
        budget.record_encode_cost_at("dev-idle", Duration::from_millis(25), t0);
        budget.record_encode_cost_at("dev-active", Duration::from_millis(25), t0);
        let _ = exporter.export_due_frames(
            "node-a",
            &[&idle_reg, &active_reg],
            t0 + Duration::from_millis(60),
            &mut budget,
        );
        assert_eq!(active_bridge.sync_demanded_fps(), 20);

        // After the idle panel produces no frames for 2 s, expire_idle clears its reservation and
        // the active panel recovers back to 30 fps.
        for step in 0..5u64 {
            let ts = t0 + Duration::from_secs(2) + Duration::from_millis(step * 40);
            budget.record_encode_cost_at("dev-active", Duration::from_millis(25), ts);
            let _ = exporter.export_due_frames("node-a", &[&idle_reg, &active_reg], ts, &mut budget);
        }
        assert_eq!(active_bridge.sync_demanded_fps(), 30);
    }
}
