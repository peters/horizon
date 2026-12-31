use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    BrowserFrame, BrowserFrameFormat, BrowserScrollOverlay, BrowserWatchDemand, MAX_BROWSER_FPS,
    MAX_BROWSER_FRAME_BYTES, MAX_BROWSER_VIEWPORT_HEIGHT, MAX_BROWSER_VIEWPORT_WIDTH, MIN_BROWSER_FPS,
    MIN_BROWSER_QUALITY, MIN_BROWSER_VIEWPORT_HEIGHT, MIN_BROWSER_VIEWPORT_WIDTH,
};

use super::{
    BrowserPictureFormat, HomeBrowserPicture, HomeJpegReason, LibraryJpegReason, SyncBrowserHandle,
    library_state_jpeg_reason, scroll_overlay_from_page_scroll,
};
use crate::config::DeviceMirrorConfig;
use crate::current_unix_millis;
use crate::sync::device_video::budget::EncodeBudgetController;
use crate::sync::device_video::encoder::{H264FrameRequest, H264PanelStream, H264PixelLayout, OpenH264EncoderFactory};
use crate::sync::device_video::{DeviceH264EncoderFactory, DeviceVideoLibraryManager, browser_quality_to_bitrate_bps};
use crate::sync::frame_pacing::{due_slot, export_interval, frame_wait};
use crate::sync::{SyncPanelRegistration, device, frame_jpeg};

/// Compile-time kill switch for H.264 browser mirroring on both home and away sides.
/// Shipped on (`true`); set to `false` only to disable H.264 browser mirroring in code.
pub(crate) const BROWSER_VIDEO_ADVERTISED: bool = true;

/// Encode failures in a row for one browser panel after which the home stops H.264 and sends JPEG.
const MAX_BROWSER_H264_FAILURES_BEFORE_JPEG: u8 = 3;

/// Run-time codec gate for browser H.264 mirroring.
/// Kept in one function so a dedicated browser video setting key later is a one-line change.
#[must_use]
pub const fn browser_video_codec_allows_h264(device_mirror: DeviceMirrorConfig) -> bool {
    device_mirror.video_codec.allows_h264()
}

/// True when the home may advertise `browser-video-v1` in its `Hello`.
pub(crate) const fn can_advertise_browser_video(
    device_mirror: DeviceMirrorConfig,
    library_ready: bool,
    browser_video_enabled: bool,
) -> bool {
    browser_video_enabled && browser_video_codec_allows_h264(device_mirror) && library_ready
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HomeEncodeDecision {
    H264,
    Jpeg(HomeJpegReason),
}

impl HomeEncodeDecision {
    const fn is_h264(self) -> bool {
        matches!(self, Self::H264)
    }

    fn matches(self, format: BrowserPictureFormat, reason: Option<HomeJpegReason>) -> bool {
        match self {
            Self::H264 => format == BrowserPictureFormat::H264 && reason.is_none(),
            Self::Jpeg(expected) => format == BrowserPictureFormat::Jpeg && reason == Some(expected),
        }
    }
}

#[derive(Default)]
struct PanelExportState {
    demand: Option<BrowserWatchDemand>,
    last_slot_ptr: usize,
    last_frame_seq: u64,
    last_content_hash: u64,
    last_scroll_overlay: Option<BrowserScrollOverlay>,
    last_field_focus: i32,
    next_rev: u64,
    last_slot: Option<Instant>,
    last_key_frame_epoch: u64,
    force_key_frame: bool,
    h264: Option<H264PanelStream>,
    h264_failures: u8,
}

/// Off-UI-thread demand-driven browser frame exporter owned by `SyncPublisher`.
///
/// Captures and encodes zero frames while `active_watchers == 0`.
pub(crate) struct BrowserFrameExporter {
    device_mirror: DeviceMirrorConfig,
    browser_video_enabled: bool,
    library: Arc<DeviceVideoLibraryManager>,
    factory_override: Option<Arc<dyn DeviceH264EncoderFactory>>,
    next_stream_id: u64,
    panels: HashMap<String, PanelExportState>,
}

impl Default for BrowserFrameExporter {
    fn default() -> Self {
        Self::new(
            DeviceMirrorConfig::default(),
            Arc::new(DeviceVideoLibraryManager::default()),
        )
    }
}

impl BrowserFrameExporter {
    pub(crate) fn new(device_mirror: DeviceMirrorConfig, library: Arc<DeviceVideoLibraryManager>) -> Self {
        Self {
            device_mirror,
            browser_video_enabled: BROWSER_VIDEO_ADVERTISED,
            library,
            factory_override: None,
            next_stream_id: 0,
            panels: HashMap::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_test_config(
        device_mirror: DeviceMirrorConfig,
        browser_video_enabled: bool,
        library: Arc<DeviceVideoLibraryManager>,
        factory: Option<Arc<dyn DeviceH264EncoderFactory>>,
    ) -> Self {
        Self {
            device_mirror,
            browser_video_enabled,
            library,
            factory_override: factory,
            next_stream_id: 0,
            panels: HashMap::new(),
        }
    }

    fn allows_h264(&self) -> bool {
        self.browser_video_enabled && browser_video_codec_allows_h264(self.device_mirror)
    }

    fn active_h264_factory(&self) -> Option<Arc<dyn DeviceH264EncoderFactory>> {
        if !self.allows_h264() {
            return None;
        }
        if let Some(factory) = &self.factory_override {
            return Some(Arc::clone(factory));
        }
        self.library
            .ready_path()
            .map(|path| Arc::new(OpenH264EncoderFactory::new(path)) as Arc<dyn DeviceH264EncoderFactory>)
    }

    fn library_reason(&self) -> Option<LibraryJpegReason> {
        if self.factory_override.is_some() {
            return None;
        }
        self.library.with_state(library_state_jpeg_reason)
    }

    fn panel_encode_decision(
        &self,
        demand: &BrowserWatchDemand,
        h264_failures: u8,
        library_reason: Option<LibraryJpegReason>,
    ) -> HomeEncodeDecision {
        if !self.browser_video_enabled || !browser_video_codec_allows_h264(self.device_mirror) {
            return HomeEncodeDecision::Jpeg(HomeJpegReason::CodecSetting);
        }
        if h264_failures >= MAX_BROWSER_H264_FAILURES_BEFORE_JPEG {
            return HomeEncodeDecision::Jpeg(HomeJpegReason::EncoderFailed);
        }
        if let Some(reason) = library_reason {
            return HomeEncodeDecision::Jpeg(reason.into_home());
        }
        if demand.format != BrowserFrameFormat::H264 as i32 {
            return HomeEncodeDecision::Jpeg(HomeJpegReason::NotAllWatchersAsked);
        }
        HomeEncodeDecision::H264
    }

    pub(crate) fn picture_statuses<'a>(&self, title_for: impl Fn(&str) -> &'a str) -> Vec<HomeBrowserPicture> {
        if !self.browser_video_enabled {
            return Vec::new();
        }
        let library_reason = self.library_reason();
        let mut out: Vec<HomeBrowserPicture> = self
            .panels
            .iter()
            .filter_map(|(panel_id, state)| {
                let demand = state.demand.as_ref().filter(|d| d.active_watchers > 0)?;
                let title = title_for(panel_id);
                let pic = match self.panel_encode_decision(demand, state.h264_failures, library_reason) {
                    HomeEncodeDecision::H264 => HomeBrowserPicture::h264(panel_id, title, demand.active_watchers),
                    HomeEncodeDecision::Jpeg(reason) => {
                        HomeBrowserPicture::jpeg(panel_id, title, demand.active_watchers, reason)
                    }
                };
                Some(pic)
            })
            .collect();
        out.sort_by(|a, b| a.panel_id().cmp(b.panel_id()));
        out
    }

    pub(crate) fn has_picture_status_change<'a>(
        &self,
        current: &[HomeBrowserPicture],
        title_for: impl Fn(&str) -> &'a str,
    ) -> bool {
        if !self.browser_video_enabled {
            return !current.is_empty();
        }
        let active_count = self
            .panels
            .values()
            .filter(|state| state.demand.as_ref().is_some_and(|d| d.active_watchers > 0))
            .count();
        if active_count != current.len() {
            return true;
        }
        if current.is_empty() {
            return false;
        }
        let library_reason = self.library_reason();
        for entry in current {
            let Some(state) = self.panels.get(entry.panel_id()) else {
                return true;
            };
            let Some(demand) = state.demand.as_ref().filter(|d| d.active_watchers > 0) else {
                return true;
            };
            if demand.active_watchers != entry.watchers() || title_for(entry.panel_id()) != entry.title() {
                return true;
            }
            if !self
                .panel_encode_decision(demand, state.h264_failures, library_reason)
                .matches(entry.format(), entry.jpeg_reason())
            {
                return true;
            }
        }
        false
    }

    pub(crate) fn reset(&mut self, budget: &mut EncodeBudgetController) {
        for (id, state) in &mut self.panels {
            budget.remove_panel(id);
            (
                state.demand,
                state.last_slot_ptr,
                state.last_slot,
                state.last_key_frame_epoch,
                state.force_key_frame,
                state.h264,
                state.h264_failures,
                state.last_scroll_overlay,
                state.last_field_focus,
            ) = (None, 0, None, 0, false, None, 0, None, 0);
        }
    }

    pub(crate) fn apply_demand(&mut self, demand: BrowserWatchDemand, budget: &mut EncodeBudgetController) {
        let panel_id = demand.panel_id.clone();
        let allows_h264 = self.allows_h264();
        let h264_failures = self.panels.get(&panel_id).map_or(0, |s| s.h264_failures);
        let library_reason = self.library_reason();
        let use_h264 = self
            .panel_encode_decision(&demand, h264_failures, library_reason)
            .is_h264();
        let entry = self.panels.entry(panel_id.clone()).or_default();
        if demand.active_watchers == 0 {
            (
                entry.demand,
                entry.last_slot_ptr,
                entry.last_slot,
                entry.h264,
                entry.force_key_frame,
                entry.last_scroll_overlay,
                entry.last_field_focus,
            ) = (None, 0, None, None, false, None, 0);
            budget.remove_panel(&panel_id);
            return;
        }
        if allows_h264 {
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
            entry.force_key_frame = demand.format == BrowserFrameFormat::H264 as i32;
        }
        let bounds_grew = entry.demand.as_ref().is_none_or(|prev| {
            demand.max_width > prev.max_width || demand.max_height > prev.max_height || demand.quality > prev.quality
        });
        if bounds_grew || format_changed || epoch_rose {
            entry.last_frame_seq = 0;
            entry.last_content_hash = 0;
            entry.last_scroll_overlay = None;
            entry.last_field_focus = 0;
            entry.last_slot = None;
        }
        let asked_fps = demand.max_fps.clamp(MIN_BROWSER_FPS, MAX_BROWSER_FPS);
        entry.demand = Some(demand);
        if use_h264 {
            budget.set_panel_asked_fps(&panel_id, asked_fps);
        } else {
            budget.remove_panel(&panel_id);
        }
    }

    pub(crate) fn prune_missing(&mut self, live: &HashSet<&str>, budget: &mut EncodeBudgetController) {
        for id in self.panels.keys() {
            if !live.contains(id.as_str()) {
                budget.remove_panel(id);
            }
        }
        self.panels.retain(|id, _| live.contains(id.as_str()));
    }

    pub(crate) fn next_frame_wait(&self, now: Instant, budget: &EncodeBudgetController) -> Option<Duration> {
        let library_reason = self.library_reason();
        self.panels
            .values()
            .filter_map(|state| {
                let demand = state.demand.as_ref().filter(|d| d.active_watchers > 0)?;
                let use_h264 = self
                    .panel_encode_decision(demand, state.h264_failures, library_reason)
                    .is_h264();
                let fps = if use_h264 {
                    budget.effective_fps(demand.max_fps.clamp(MIN_BROWSER_FPS, MAX_BROWSER_FPS))
                } else {
                    demand.max_fps
                };
                frame_wait(state.last_slot, now, export_interval(fps))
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
        budget: &mut EncodeBudgetController,
    ) -> Vec<BrowserFrame> {
        let _ = budget.expire_idle(now);
        let h264_factory = self.active_h264_factory();
        let pass = BrowserExportPass {
            node_id,
            now,
            h264_factory: h264_factory.as_deref(),
            library_reason: self.library_reason(),
        };
        panels
            .iter()
            .filter_map(|reg| self.export_panel_frame(&pass, &reg.summary.panel_id, reg.browser.as_ref()?, budget))
            .collect()
    }

    fn export_panel_frame(
        &mut self,
        pass: &BrowserExportPass<'_>,
        panel_id: &str,
        browser: &SyncBrowserHandle,
        budget: &mut EncodeBudgetController,
    ) -> Option<BrowserFrame> {
        let BrowserExportPass {
            node_id,
            now,
            h264_factory,
            library_reason,
        } = *pass;
        let (demand, use_h264) = {
            let state = self.panels.get(panel_id)?;
            let demand = state.demand.as_ref().filter(|d| d.active_watchers > 0)?.clone();
            let use_h264 = self
                .panel_encode_decision(&demand, state.h264_failures, library_reason)
                .is_h264()
                && h264_factory.is_some();
            (demand, use_h264)
        };
        let state = self.panels.get_mut(panel_id)?;
        let asked_fps = demand.max_fps.clamp(MIN_BROWSER_FPS, MAX_BROWSER_FPS);
        let effective_fps = if use_h264 {
            budget.set_panel_asked_fps(panel_id, asked_fps);
            budget.effective_fps(asked_fps)
        } else {
            budget.remove_panel(panel_id);
            demand.max_fps
        };
        let current_slot = browser.frame_slot();
        let slot_ptr = Arc::as_ptr(&current_slot) as usize;
        let slot_swapped = state.last_slot_ptr != 0 && state.last_slot_ptr != slot_ptr;
        if slot_swapped {
            state.last_frame_seq = 0;
            state.last_content_hash = 0;
            state.last_scroll_overlay = None;
            state.last_slot = None;
            state.h264 = None;
            if use_h264 {
                state.force_key_frame = true;
            }
        }
        state.last_slot_ptr = slot_ptr;
        let min_interval = export_interval(effective_fps);
        let force_key = use_h264 && state.force_key_frame;
        let slot = if force_key {
            due_slot(state.last_slot, now, min_interval).unwrap_or(now)
        } else {
            due_slot(state.last_slot, now, min_interval)?
        };
        let frame_data = current_slot.latest()?;
        let expected_rgb = (frame_data.width as usize)
            .saturating_mul(frame_data.height as usize)
            .saturating_mul(3);
        let rgb = frame_data
            .rgb
            .get(..expected_rgb)
            .filter(|_| frame_data.width > 0 && frame_data.height > 0)?;
        let scroll_overlay = browser.page_scroll_state().and_then(scroll_overlay_from_page_scroll);
        let field_focus = browser.field_focus() as i32;
        let page_state_changed = state.last_scroll_overlay != scroll_overlay || state.last_field_focus != field_focus;
        if !force_key && !page_state_changed && state.last_frame_seq == frame_data.seq && state.last_frame_seq != 0 {
            return None;
        }
        let hash = frame_content_hash(frame_data.width, frame_data.height, rgb);
        state.last_frame_seq = frame_data.seq;
        if !force_key && !page_state_changed && state.last_content_hash == hash && hash != 0 {
            return None;
        }
        let job = BrowserEncodeJob {
            dims: (frame_data.width, frame_data.height),
            rgb,
            demand: &demand,
            asked_fps,
            force_key_frame: force_key,
            h264_factory: h264_factory.filter(|_| use_h264),
            now,
        };
        let encoded = self.encode_browser_payload(panel_id, &job, budget)?;
        let state = self.panels.get_mut(panel_id)?;
        state.last_content_hash = hash;
        state.last_scroll_overlay = scroll_overlay;
        state.last_field_focus = field_focus;
        state.last_slot = Some(slot);
        state.next_rev = state.next_rev.saturating_add(1);
        Some(BrowserFrame {
            node_id: node_id.to_string(),
            panel_id: panel_id.to_string(),
            frame_rev: state.next_rev,
            viewport_width: encoded.width,
            viewport_height: encoded.height,
            format: encoded.format as i32,
            data: encoded.data,
            captured_at_ms: u64::try_from(current_unix_millis()).unwrap_or(0),
            dirty_rect: None,
            key_frame: encoded.key_frame,
            stream_id: encoded.stream_id,
            scroll_overlay,
            field_focus,
        })
    }

    fn encode_browser_payload(
        &mut self,
        panel_id: &str,
        job: &BrowserEncodeJob<'_>,
        budget: &mut EncodeBudgetController,
    ) -> Option<EncodedBrowserPayload> {
        let BrowserEncodeJob {
            dims,
            rgb,
            demand,
            asked_fps,
            force_key_frame,
            h264_factory,
            now,
        } = *job;
        let state = self.panels.get_mut(panel_id)?;
        if let Some(factory) = h264_factory {
            let bounds = (
                demand
                    .max_width
                    .clamp(MIN_BROWSER_VIEWPORT_WIDTH, MAX_BROWSER_VIEWPORT_WIDTH),
                demand
                    .max_height
                    .clamp(MIN_BROWSER_VIEWPORT_HEIGHT, MAX_BROWSER_VIEWPORT_HEIGHT),
            );
            let request = H264FrameRequest {
                fb_dims: dims,
                pixels: rgb,
                layout: H264PixelLayout::Rgb,
                bounds,
                target_bitrate_bps: browser_quality_to_bitrate_bps(demand.quality),
                max_fps: asked_fps,
                force_key_frame,
                max_frame_bytes: MAX_BROWSER_FRAME_BYTES,
                now,
            };
            let res = H264PanelStream::encode_bounded(&mut state.h264, factory, &mut self.next_stream_id, &request);
            return match res {
                Ok(Some(out)) => {
                    if !out.encoder_initialized {
                        budget.record_encode_cost_at(panel_id, out.encode_duration, now);
                    }
                    state.h264_failures = 0;
                    if out.key_frame {
                        state.force_key_frame = false;
                    }
                    Some(EncodedBrowserPayload {
                        width: out.encoded_width,
                        height: out.encoded_height,
                        format: BrowserFrameFormat::H264,
                        data: out.data,
                        key_frame: out.key_frame,
                        stream_id: out.stream_id,
                    })
                }
                Ok(None) => None,
                Err(err) => {
                    tracing::warn!(panel_id, error = %err, "H.264 browser encode failed; dropping stream");
                    (state.h264, state.last_frame_seq, state.last_content_hash) = (None, 0, 0);
                    state.h264_failures = state.h264_failures.saturating_add(1);
                    if state.h264_failures >= MAX_BROWSER_H264_FAILURES_BEFORE_JPEG {
                        self.library.mark_failed(&err.to_string());
                    }
                    None
                }
            };
        }
        state.h264 = None;
        state.force_key_frame = false;
        let (enc_w, enc_h, scaled) = scale_rgb_to_bounds(dims.0, dims.1, rgb, demand.max_width, demand.max_height);
        let quality = u8::try_from(demand.quality.clamp(MIN_BROWSER_QUALITY, 85)).unwrap_or(65);
        encode_bounded_jpeg(enc_w, enc_h, &scaled, quality).map(|data| EncodedBrowserPayload {
            width: enc_w,
            height: enc_h,
            format: BrowserFrameFormat::Jpeg,
            data,
            key_frame: false,
            stream_id: 0,
        })
    }
}

/// Per-pass export parameters shared across all panels in one `export_due_frames` call.
#[derive(Clone, Copy)]
struct BrowserExportPass<'a> {
    node_id: &'a str,
    now: Instant,
    h264_factory: Option<&'a dyn DeviceH264EncoderFactory>,
    library_reason: Option<LibraryJpegReason>,
}

/// One source frame and the demand that it is encoded for.
#[derive(Clone, Copy)]
struct BrowserEncodeJob<'a> {
    dims: (u32, u32),
    rgb: &'a [u8],
    demand: &'a BrowserWatchDemand,
    asked_fps: u32,
    force_key_frame: bool,
    h264_factory: Option<&'a dyn DeviceH264EncoderFactory>,
    now: Instant,
}

/// One encoded payload with the fields that its `BrowserFrame` needs.
struct EncodedBrowserPayload {
    width: u32,
    height: u32,
    format: BrowserFrameFormat,
    data: Vec<u8>,
    key_frame: bool,
    stream_id: u64,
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
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use browserctl_core::FrameSlot;
    use horizon_sync_protocol::{
        BrowserFrame, BrowserFrameFormat, BrowserPanelMeta, BrowserWatchDemand, DeviceFrameFormat, DevicePanelMeta,
        DeviceWatchDemand, MAX_BROWSER_FRAME_BYTES,
    };

    use super::{BrowserFrameExporter, SyncBrowserHandle, frame_content_hash, scale_rgb_to_bounds};
    use crate::DeviceSessionBridge;
    use crate::config::{DeviceMirrorConfig, DeviceMirrorVideoCodec};
    use crate::sync::SyncPanelRegistration;
    use crate::sync::device::{DeviceFrameExporter, SyncDeviceHandle};
    use crate::sync::device_video::budget::EncodeBudgetController;
    use crate::sync::device_video::{
        DeviceH264Encoder, DeviceH264EncoderFactory, DeviceVideoError, DeviceVideoLibraryManager,
        DeviceVideoLibraryState, EncodedH264Frame, H264_KEY_FRAME_INTERVAL, H264EncodeParams,
    };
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
            handoff: None,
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

    fn h264_demand(panel_id: &str, max_width: u32, max_height: u32, max_fps: u32, epoch: u64) -> BrowserWatchDemand {
        BrowserWatchDemand {
            node_id: "node-a".into(),
            panel_id: panel_id.into(),
            active_watchers: 1,
            max_width,
            max_height,
            max_fps,
            quality: 75,
            format: BrowserFrameFormat::H264 as i32,
            key_frame_epoch: epoch,
        }
    }

    struct FakeH264Factory {
        oversized_until_width: u32,
    }

    struct FakeH264Encoder {
        width: u32,
        height: u32,
        oversized_until_width: u32,
    }

    impl DeviceH264EncoderFactory for FakeH264Factory {
        fn create(&self, params: H264EncodeParams) -> Result<Box<dyn DeviceH264Encoder>, DeviceVideoError> {
            Ok(Box::new(FakeH264Encoder {
                width: params.width,
                height: params.height,
                oversized_until_width: self.oversized_until_width,
            }))
        }
    }

    impl DeviceH264Encoder for FakeH264Encoder {
        fn encode_rgba(
            &mut self,
            _rgba: &[u8],
            width: u32,
            height: u32,
            force_key_frame: bool,
        ) -> Result<EncodedH264Frame, DeviceVideoError> {
            assert_eq!((width, height), (self.width, self.height));
            let len = if self.oversized_until_width > 0 && self.width > self.oversized_until_width {
                MAX_BROWSER_FRAME_BYTES + 128
            } else if force_key_frame {
                128
            } else {
                32
            };
            let mut data = vec![0x00, 0x00, 0x00, 0x01, if force_key_frame { 0x65 } else { 0x41 }];
            data.resize(len, 0x22);
            Ok(EncodedH264Frame {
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
        ) -> Result<EncodedH264Frame, DeviceVideoError> {
            assert_eq!(rgb.len(), (width as usize) * (height as usize) * 3);
            self.encode_rgba(&[], width, height, force_key_frame)
        }
    }

    struct FailingFactory {
        failures_left: AtomicUsize,
    }

    impl DeviceH264EncoderFactory for FailingFactory {
        fn create(&self, params: H264EncodeParams) -> Result<Box<dyn DeviceH264Encoder>, DeviceVideoError> {
            if self.failures_left.load(Ordering::Relaxed) > 0 {
                self.failures_left.fetch_sub(1, Ordering::Relaxed);
                return Err(DeviceVideoError::EncoderInit("synthetic".into()));
            }
            Ok(Box::new(FakeH264Encoder {
                width: params.width,
                height: params.height,
                oversized_until_width: 0,
            }))
        }
    }

    #[test]
    fn late_frame_keeps_schedule_phase_for_next_export() {
        let slot = Arc::new(FrameSlot::new());
        let reg = test_panel(Arc::clone(&slot));
        let panels = [&reg];
        let mut exporter = BrowserFrameExporter::default();
        let mut budget = EncodeBudgetController::default();
        exporter.apply_demand(watch_demand(1, 20), &mut budget);
        let base = Instant::now();

        let _ = slot.store_rgb(160, 120, solid_rgb(160, 120, [200, 30, 30]));
        assert_eq!(
            exporter.export_due_frames("node-a", &panels, base, &mut budget).len(),
            1
        );

        // 3 ms late at base + 53 ms: exports and keeps slot at base + 50 ms.
        let _ = slot.store_rgb(160, 120, solid_rgb(160, 120, [30, 200, 30]));
        assert_eq!(
            exporter
                .export_due_frames("node-a", &panels, base + Duration::from_millis(53), &mut budget)
                .len(),
            1
        );

        // Next export is due at base + 100 ms (not base + 103 ms).
        let _ = slot.store_rgb(160, 120, solid_rgb(160, 120, [30, 30, 200]));
        assert_eq!(
            exporter
                .export_due_frames("node-a", &panels, base + Duration::from_millis(99), &mut budget)
                .len(),
            0
        );
        assert_eq!(
            exporter
                .export_due_frames("node-a", &panels, base + Duration::from_millis(100), &mut budget)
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
        let mut budget = EncodeBudgetController::default();
        exporter.apply_demand(watch_demand(1, 10), &mut budget);
        let base = Instant::now();

        let _ = slot.store_rgb(160, 120, solid_rgb(160, 120, [10, 20, 30]));
        assert_eq!(
            exporter.export_due_frames("node-a", &panels, base, &mut budget).len(),
            1
        );

        let _ = slot.store_rgb(160, 120, solid_rgb(160, 120, [40, 50, 60]));
        assert_eq!(
            exporter
                .export_due_frames("node-a", &panels, base + Duration::from_millis(99), &mut budget)
                .len(),
            0
        );
        assert_eq!(
            exporter
                .export_due_frames("node-a", &panels, base + Duration::from_millis(100), &mut budget)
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
        let mut budget = EncodeBudgetController::default();
        let base = Instant::now();

        // No demand: None.
        assert_eq!(exporter.next_frame_wait(base, &budget), None);

        // Zero active watchers: None.
        exporter.apply_demand(watch_demand(0, 20), &mut budget);
        assert_eq!(exporter.next_frame_wait(base, &budget), None);

        // Active watcher before first frame: None (normal poll finds first frame).
        exporter.apply_demand(watch_demand(1, 20), &mut budget);
        assert_eq!(exporter.next_frame_wait(base, &budget), None);

        // Export at base (interval 50 ms, next due at base + 50 ms).
        let _ = slot.store_rgb(160, 120, solid_rgb(160, 120, [100, 150, 200]));
        assert_eq!(
            exporter.export_due_frames("node-a", &panels, base, &mut budget).len(),
            1
        );

        // Before due: time to due.
        assert_eq!(
            exporter.next_frame_wait(base + Duration::from_millis(32), &budget),
            Some(Duration::from_millis(18))
        );

        // Inside look window: FRAME_LOOK_INTERVAL.
        assert_eq!(
            exporter.next_frame_wait(base + Duration::from_millis(50), &budget),
            Some(FRAME_LOOK_INTERVAL)
        );
        assert_eq!(
            exporter.next_frame_wait(
                base + Duration::from_millis(50) + FRAME_LOOK_WINDOW.saturating_sub(Duration::from_millis(1)),
                &budget,
            ),
            Some(FRAME_LOOK_INTERVAL)
        );

        // After look window: None.
        assert_eq!(
            exporter.next_frame_wait(base + Duration::from_millis(50) + FRAME_LOOK_WINDOW, &budget),
            None
        );

        // Removing watchers returns None even right after export.
        exporter.apply_demand(watch_demand(0, 20), &mut budget);
        assert_eq!(
            exporter.next_frame_wait(base + Duration::from_millis(10), &budget),
            None
        );
    }

    #[test]
    fn unchanged_frame_at_due_time_sends_nothing_and_does_not_move_slot() {
        let slot = Arc::new(FrameSlot::new());
        let reg = test_panel(Arc::clone(&slot));
        let panels = [&reg];
        let mut exporter = BrowserFrameExporter::default();
        let mut budget = EncodeBudgetController::default();
        exporter.apply_demand(watch_demand(1, 20), &mut budget);
        let base = Instant::now();

        let _ = slot.store_rgb(160, 120, solid_rgb(160, 120, [90, 90, 90]));
        assert_eq!(
            exporter.export_due_frames("node-a", &panels, base, &mut budget).len(),
            1
        );

        // Identical pixels at due time (base + 50 ms): nothing sent, slot stays at base.
        let _ = slot.store_rgb(160, 120, solid_rgb(160, 120, [90, 90, 90]));
        assert_eq!(
            exporter
                .export_due_frames("node-a", &panels, base + Duration::from_millis(50), &mut budget)
                .len(),
            0
        );
        // Because slot did not move to base + 50 ms, we are still in the look window of base + 50 ms.
        assert_eq!(
            exporter.next_frame_wait(base + Duration::from_millis(55), &budget),
            Some(FRAME_LOOK_INTERVAL)
        );

        // When a changed frame arrives 5 ms later (still within interval / 4 = 12 ms),
        // it exports immediately without waiting another 50 ms.
        let _ = slot.store_rgb(160, 120, solid_rgb(160, 120, [180, 90, 90]));
        assert_eq!(
            exporter
                .export_due_frames("node-a", &panels, base + Duration::from_millis(55), &mut budget)
                .len(),
            1
        );
    }

    #[test]
    fn browser_exporter_uses_jpeg_when_demand_is_jpeg_gate_is_off_or_library_is_not_ready() {
        let slot = Arc::new(FrameSlot::new());
        let _ = slot.store_rgb(320, 180, solid_rgb(320, 180, [40, 80, 120]));
        let reg = test_panel(Arc::clone(&slot));
        let panels = [&reg];
        let factory = Arc::new(FakeH264Factory {
            oversized_until_width: 0,
        });
        let base = Instant::now();

        // 1. Demand is JPEG even with gate on and factory ready -> JPEG.
        let mut budget = EncodeBudgetController::default();
        let mut exp = BrowserFrameExporter::with_test_config(
            DeviceMirrorConfig::default(),
            true,
            Arc::new(DeviceVideoLibraryManager::default()),
            Some(Arc::clone(&factory) as Arc<dyn DeviceH264EncoderFactory>),
        );
        exp.apply_demand(watch_demand(1, 20), &mut budget);
        let frames = exp.export_due_frames("node-a", &panels, base, &mut budget);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].format, BrowserFrameFormat::Jpeg as i32);
        assert!(!frames[0].key_frame);
        assert_eq!(frames[0].stream_id, 0);

        // 2. Compile-time gate off -> JPEG even with H.264 demand and factory.
        let mut exp_off = BrowserFrameExporter::with_test_config(
            DeviceMirrorConfig::default(),
            false,
            Arc::new(DeviceVideoLibraryManager::default()),
            Some(Arc::clone(&factory) as Arc<dyn DeviceH264EncoderFactory>),
        );
        exp_off.apply_demand(h264_demand("br-1", 320, 180, 20, 0), &mut budget);
        let frames = exp_off.export_due_frames("node-a", &panels, base, &mut budget);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].format, BrowserFrameFormat::Jpeg as i32);
        assert_eq!(frames[0].stream_id, 0);

        // 3. Run-time codec gate set to jpeg -> JPEG even with H.264 demand.
        let jpeg_cfg = DeviceMirrorConfig {
            video_codec: DeviceMirrorVideoCodec::Jpeg,
            ..DeviceMirrorConfig::default()
        };
        let mut exp_codec_off = BrowserFrameExporter::with_test_config(
            jpeg_cfg,
            true,
            Arc::new(DeviceVideoLibraryManager::default()),
            Some(factory),
        );
        exp_codec_off.apply_demand(h264_demand("br-1", 320, 180, 20, 0), &mut budget);
        let frames = exp_codec_off.export_due_frames("node-a", &panels, base, &mut budget);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].format, BrowserFrameFormat::Jpeg as i32);

        // 4. Library not ready (no factory override, disabled manager) -> JPEG.
        let mut exp_no_lib = BrowserFrameExporter::with_test_config(
            DeviceMirrorConfig::default(),
            true,
            Arc::new(DeviceVideoLibraryManager::default()),
            None,
        );
        exp_no_lib.apply_demand(h264_demand("br-1", 320, 180, 20, 0), &mut budget);
        let frames = exp_no_lib.export_due_frames("node-a", &panels, base, &mut budget);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].format, BrowserFrameFormat::Jpeg as i32);
    }

    /// Exports with an encode budget that holds no measured cost. The budget measures real
    /// encode time, so a slow machine can lower the frame rate below the steps of a test
    /// that drives the frame clock itself. The budget has its own tests.
    fn export_with_empty_budget(
        exporter: &mut BrowserFrameExporter,
        panels: &[&SyncPanelRegistration],
        now: Instant,
        budget: &mut EncodeBudgetController,
    ) -> Vec<BrowserFrame> {
        budget.reset();
        exporter.export_due_frames("node-a", panels, now, budget)
    }

    #[test]
    fn browser_exporter_h264_key_frame_delta_epoch_periodic_90_resize_odd_dims_and_jpeg_switch() {
        let slot = Arc::new(FrameSlot::new());
        let reg = test_panel(Arc::clone(&slot));
        let panels = [&reg];
        let factory = Arc::new(FakeH264Factory {
            oversized_until_width: 0,
        });
        let mut budget = EncodeBudgetController::default();
        let mut exporter = BrowserFrameExporter::with_test_config(
            DeviceMirrorConfig::default(),
            true,
            Arc::new(DeviceVideoLibraryManager::default()),
            Some(factory),
        );
        exporter.apply_demand(h264_demand("br-1", 640, 360, 20, 0), &mut budget);

        let t0 = Instant::now();
        // Odd source dimensions (321x181) produce even encoded dimensions not above source (320x180).
        let _ = slot.store_rgb(321, 181, solid_rgb(321, 181, [10, 20, 30]));
        let f1 = export_with_empty_budget(&mut exporter, &panels, t0, &mut budget);
        assert_eq!(f1.len(), 1);
        assert_eq!(f1[0].format, BrowserFrameFormat::H264 as i32);
        assert!(f1[0].key_frame);
        assert!(f1[0].stream_id > 0);
        assert_eq!((f1[0].viewport_width, f1[0].viewport_height), (320, 180));
        assert!(f1[0].dirty_rect.is_none());
        let stream_1 = f1[0].stream_id;

        // Unchanged page sends nothing.
        assert!(
            export_with_empty_budget(&mut exporter, &panels, t0 + Duration::from_millis(60), &mut budget).is_empty()
        );

        // Changed page produces a delta on the same stream.
        let _ = slot.store_rgb(321, 181, solid_rgb(321, 181, [20, 30, 40]));
        let f2 = export_with_empty_budget(&mut exporter, &panels, t0 + Duration::from_millis(60), &mut budget);
        assert_eq!(f2.len(), 1);
        assert!(!f2[0].key_frame);
        assert_eq!(f2[0].stream_id, stream_1);

        // Rising key_frame_epoch forces a key frame even when the page is unchanged.
        exporter.apply_demand(h264_demand("br-1", 640, 360, 20, 1), &mut budget);
        let f3 = export_with_empty_budget(&mut exporter, &panels, t0 + Duration::from_millis(65), &mut budget);
        assert_eq!(f3.len(), 1);
        assert!(f3[0].key_frame);
        assert_eq!(f3[0].stream_id, stream_1);

        // 89 deltas followed by a periodic key frame on the 90th frame.
        let mut t = t0 + Duration::from_millis(120);
        for step in 1..H264_KEY_FRAME_INTERVAL {
            let c = u8::try_from((step + 50) % 250).unwrap_or(1);
            let _ = slot.store_rgb(321, 181, solid_rgb(321, 181, [c, c.wrapping_add(1), c.wrapping_add(2)]));
            t += Duration::from_millis(55);
            let out = export_with_empty_budget(&mut exporter, &panels, t, &mut budget);
            assert_eq!(out.len(), 1);
            assert!(!out[0].key_frame, "unexpected early key frame at step {step}");
        }
        let _ = slot.store_rgb(321, 181, solid_rgb(321, 181, [240, 10, 10]));
        t += Duration::from_millis(55);
        let periodic = export_with_empty_budget(&mut exporter, &panels, t, &mut budget);
        assert_eq!(periodic.len(), 1);
        assert!(periodic[0].key_frame, "expected periodic key frame at interval 90");

        // Size change bumps stream_id and emits a key frame.
        let _ = slot.store_rgb(480, 270, solid_rgb(480, 270, [5, 100, 200]));
        t += Duration::from_millis(55);
        let resized = export_with_empty_budget(&mut exporter, &panels, t, &mut budget);
        assert_eq!(resized.len(), 1);
        assert!(resized[0].key_frame);
        assert_ne!(resized[0].stream_id, stream_1);
        assert_eq!((resized[0].viewport_width, resized[0].viewport_height), (480, 270));
        let stream_2 = resized[0].stream_id;

        // Switching demand back to JPEG drops the stream and emits JPEG.
        exporter.apply_demand(watch_demand(1, 20), &mut budget);
        t += Duration::from_millis(55);
        let jpeg = export_with_empty_budget(&mut exporter, &panels, t, &mut budget);
        assert_eq!(jpeg.len(), 1);
        assert_eq!(jpeg[0].format, BrowserFrameFormat::Jpeg as i32);
        assert!(!jpeg[0].key_frame);
        assert_eq!(jpeg[0].stream_id, 0);

        // Switching back to H.264 starts a fresh stream with a key frame.
        exporter.apply_demand(h264_demand("br-1", 640, 360, 20, 1), &mut budget);
        t += Duration::from_millis(55);
        let back = export_with_empty_budget(&mut exporter, &panels, t, &mut budget);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].format, BrowserFrameFormat::H264 as i32);
        assert!(back[0].key_frame);
        assert_ne!(back[0].stream_id, stream_2);
    }

    #[test]
    fn browser_exporter_h264_steps_down_oversized_frames_and_never_exceeds_byte_cap() {
        let slot = Arc::new(FrameSlot::new());
        let _ = slot.store_rgb(640, 360, solid_rgb(640, 360, [15, 25, 35]));
        let reg = test_panel(Arc::clone(&slot));
        let panels = [&reg];
        let mut budget = EncodeBudgetController::default();

        // Oversized at width 640, succeeds after halving to 320.
        let factory = Arc::new(FakeH264Factory {
            oversized_until_width: 320,
        });
        let mut exporter = BrowserFrameExporter::with_test_config(
            DeviceMirrorConfig::default(),
            true,
            Arc::new(DeviceVideoLibraryManager::default()),
            Some(factory),
        );
        exporter.apply_demand(h264_demand("br-1", 640, 360, 20, 0), &mut budget);
        let frames = exporter.export_due_frames("node-a", &panels, Instant::now(), &mut budget);
        assert_eq!(frames.len(), 1);
        assert!(frames[0].data.len() <= MAX_BROWSER_FRAME_BYTES);
        assert_eq!((frames[0].viewport_width, frames[0].viewport_height), (320, 180));
        assert!(frames[0].key_frame);

        // If every retry still exceeds MAX_BROWSER_FRAME_BYTES, drop the frame instead of sending it.
        let always_oversized = Arc::new(FakeH264Factory {
            oversized_until_width: 1,
        });
        let mut strict = BrowserFrameExporter::with_test_config(
            DeviceMirrorConfig::default(),
            true,
            Arc::new(DeviceVideoLibraryManager::default()),
            Some(always_oversized),
        );
        strict.apply_demand(h264_demand("br-1", 640, 360, 20, 0), &mut budget);
        assert!(
            strict
                .export_due_frames("node-a", &panels, Instant::now(), &mut budget)
                .is_empty()
        );
    }

    #[test]
    fn browser_exporter_h264_retries_after_error_and_falls_back_to_jpeg_after_three_failures() {
        let slot = Arc::new(FrameSlot::new());
        let _ = slot.store_rgb(320, 180, solid_rgb(320, 180, [50, 60, 70]));
        let reg = test_panel(Arc::clone(&slot));
        let panels = [&reg];
        let mut budget = EncodeBudgetController::default();

        // Single failure retries the same unchanged frame on the next tick.
        let lib_once = Arc::new(DeviceVideoLibraryManager::new(None, true, None));
        let factory_once = Arc::new(FailingFactory {
            failures_left: AtomicUsize::new(1),
        });
        let mut exp_once = BrowserFrameExporter::with_test_config(
            DeviceMirrorConfig::default(),
            true,
            Arc::clone(&lib_once),
            Some(factory_once),
        );
        exp_once.apply_demand(h264_demand("br-1", 320, 180, 20, 0), &mut budget);
        let t0 = Instant::now();
        assert!(
            exp_once
                .export_due_frames("node-a", &panels, t0, &mut budget)
                .is_empty()
        );
        let recovered = exp_once.export_due_frames("node-a", &panels, t0 + Duration::from_secs(1), &mut budget);
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].format, BrowserFrameFormat::H264 as i32);
        assert!(recovered[0].key_frame);

        // Three consecutive failures mark the shared library manager failed and fall back to JPEG.
        let lib_fail = Arc::new(DeviceVideoLibraryManager::new(None, true, None));
        let factory_fail = Arc::new(FailingFactory {
            failures_left: AtomicUsize::new(10),
        });
        let mut exp_fail = BrowserFrameExporter::with_test_config(
            DeviceMirrorConfig::default(),
            true,
            Arc::clone(&lib_fail),
            Some(factory_fail),
        );
        exp_fail.apply_demand(h264_demand("br-1", 320, 180, 20, 0), &mut budget);
        for tick in 0..3u64 {
            assert!(
                exp_fail
                    .export_due_frames("node-a", &panels, t0 + Duration::from_secs(tick), &mut budget)
                    .is_empty()
            );
        }
        assert!(matches!(lib_fail.state(), DeviceVideoLibraryState::Failed(_)));
        let fallback = exp_fail.export_due_frames("node-a", &panels, t0 + Duration::from_secs(3), &mut budget);
        assert_eq!(fallback.len(), 1);
        assert_eq!(fallback[0].format, BrowserFrameFormat::Jpeg as i32);
        assert!(!fallback[0].key_frame);
        assert_eq!(fallback[0].stream_id, 0);
    }

    #[test]
    fn shared_encode_budget_lowers_both_device_and_browser_panels_when_over_budget() {
        let mut budget = EncodeBudgetController::new(100);
        let factory: Arc<dyn DeviceH264EncoderFactory> = Arc::new(FakeH264Factory {
            oversized_until_width: 0,
        });

        let browser_slot = Arc::new(FrameSlot::new());
        let _ = browser_slot.store_rgb(320, 180, solid_rgb(320, 180, [10, 20, 30]));
        let browser_reg = test_panel(Arc::clone(&browser_slot));
        let mut browser_exporter = BrowserFrameExporter::with_test_config(
            DeviceMirrorConfig::default(),
            true,
            Arc::new(DeviceVideoLibraryManager::default()),
            Some(Arc::clone(&factory)),
        );
        browser_exporter.apply_demand(h264_demand("br-1", 320, 180, 20, 0), &mut budget);

        let device_bridge = Arc::new(DeviceSessionBridge::new());
        let device_reg = SyncPanelRegistration::new_device(
            "dev-1",
            "ws-1",
            "Dev",
            DevicePanelMeta::default(),
            SyncDeviceHandle::new(Arc::clone(&device_bridge), false),
        );
        let mut device_exporter = DeviceFrameExporter::with_test_factory(
            DeviceMirrorConfig {
                encode_budget_percent: 100,
                ..DeviceMirrorConfig::default()
            },
            Some(factory),
        );
        device_exporter.apply_demand(
            DeviceWatchDemand {
                node_id: "node-a".into(),
                panel_id: "dev-1".into(),
                active_watchers: 1,
                max_width: 320,
                max_height: 180,
                max_fps: 30,
                quality: 75,
                format: DeviceFrameFormat::H264 as i32,
                key_frame_epoch: 0,
            },
            &mut budget,
        );

        let t0 = Instant::now();
        let _ = browser_exporter.export_due_frames("node-a", &[&browser_reg], t0, &mut budget);
        let _ = device_exporter.export_due_frames("node-a", &[&device_reg], t0, &mut budget);
        assert_eq!(device_bridge.sync_demanded_fps(), 30);

        // Browser 30 ms * 20 fps = 600 ms/s, device 30 ms * 30 fps = 900 ms/s -> 1500 ms/s > 1000 ms/s.
        // Neither panel alone exceeds 1000 ms/s, but the sum scales both by 2/3 -> browser 13 fps, device 20 fps.
        for _ in 0..40 {
            budget.record_encode_cost("br-1", Duration::from_millis(30));
            budget.record_encode_cost("dev-1", Duration::from_millis(30));
        }
        assert_eq!(budget.effective_fps(20), 13);
        assert_eq!(budget.effective_fps(30), 20);

        // Device exporter sees the lowered budget rate on the bridge.
        let _ =
            device_exporter.export_due_frames("node-a", &[&device_reg], t0 + Duration::from_millis(60), &mut budget);
        assert_eq!(device_bridge.sync_demanded_fps(), 20);

        // Browser exporter paces at 13 fps (76 ms interval), not 20 fps (50 ms interval).
        let _ = browser_slot.store_rgb(320, 180, solid_rgb(320, 180, [40, 50, 60]));
        assert!(
            browser_exporter
                .export_due_frames("node-a", &[&browser_reg], t0 + Duration::from_millis(55), &mut budget)
                .is_empty(),
            "browser panel must wait for the budget-lowered interval"
        );
        assert_eq!(
            browser_exporter
                .export_due_frames("node-a", &[&browser_reg], t0 + Duration::from_millis(80), &mut budget)
                .len(),
            1
        );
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

    #[test]
    fn picture_statuses_cover_every_home_reason_and_switch_off_is_empty() {
        use super::{HomeBrowserPicture, HomeJpegReason};

        let mut budget = EncodeBudgetController::new(25);
        let ready_lib = Arc::new(DeviceVideoLibraryManager::ready_for_test(None));
        let make_jpeg_demand = |panel_id: &str, active_watchers: u32| {
            let mut d = watch_demand(active_watchers, 15);
            d.panel_id = panel_id.into();
            d
        };
        let make_h264_demand = |panel_id: &str, active_watchers: u32| {
            let mut d = h264_demand(panel_id, 320, 180, 15, 0);
            d.active_watchers = active_watchers;
            d
        };

        // Switch off always reports an empty list even with active watchers.
        let mut disabled_exporter =
            BrowserFrameExporter::with_test_config(DeviceMirrorConfig::default(), false, Arc::clone(&ready_lib), None);
        disabled_exporter.apply_demand(make_h264_demand("br-1", 2), &mut budget);
        assert!(disabled_exporter.picture_statuses(|_| "Docs").is_empty());
        assert!(!disabled_exporter.has_picture_status_change(&[], |_| "Docs"));

        // Ready + H.264 demand -> H264; JPEG demand -> NotAllWatchersAsked; sorted by panel_id.
        let mut ready_exporter =
            BrowserFrameExporter::with_test_config(DeviceMirrorConfig::default(), true, Arc::clone(&ready_lib), None);
        ready_exporter.apply_demand(make_jpeg_demand("br-b", 2), &mut budget);
        ready_exporter.apply_demand(make_h264_demand("br-a", 1), &mut budget);
        ready_exporter.apply_demand(make_h264_demand("br-c", 0), &mut budget);

        let title_for = |id: &str| match id {
            "br-a" => "Alpha",
            "br-b" => "Beta",
            _ => "",
        };
        let statuses = ready_exporter.picture_statuses(title_for);
        assert_eq!(
            statuses,
            vec![
                HomeBrowserPicture::h264("br-a", "Alpha", 1),
                HomeBrowserPicture::jpeg("br-b", "Beta", 2, HomeJpegReason::NotAllWatchersAsked),
            ]
        );
        assert!(!ready_exporter.has_picture_status_change(&statuses, title_for));
        assert!(ready_exporter.has_picture_status_change(&statuses, |_| "Renamed"));

        // Codec setting disabled -> CodecSetting (even when demand is JPEG or library failed).
        let jpeg_cfg = DeviceMirrorConfig {
            video_codec: crate::config::DeviceMirrorVideoCodec::Jpeg,
            ..DeviceMirrorConfig::default()
        };
        let failed_lib = Arc::new(DeviceVideoLibraryManager::with_state_for_test(
            crate::sync::device_video::DeviceVideoLibraryState::Failed("load error".into()),
        ));
        let mut codec_exporter = BrowserFrameExporter::with_test_config(jpeg_cfg, true, Arc::clone(&failed_lib), None);
        codec_exporter.apply_demand(make_jpeg_demand("br-1", 1), &mut budget);
        assert_eq!(
            codec_exporter.picture_statuses(|_| "Docs"),
            vec![HomeBrowserPicture::jpeg(
                "br-1",
                "Docs",
                1,
                HomeJpegReason::CodecSetting
            )]
        );

        // Library states: Idle, Downloading, Failed, UnsupportedTarget.
        let cases = [
            (
                crate::sync::device_video::DeviceVideoLibraryState::Idle,
                HomeJpegReason::LibraryLoading,
            ),
            (
                crate::sync::device_video::DeviceVideoLibraryState::Downloading,
                HomeJpegReason::LibraryLoading,
            ),
            (
                crate::sync::device_video::DeviceVideoLibraryState::Failed("boom".into()),
                HomeJpegReason::LibraryFailed,
            ),
            (
                crate::sync::device_video::DeviceVideoLibraryState::UnsupportedTarget,
                HomeJpegReason::LibraryUnsupported,
            ),
        ];
        for (state, expected_reason) in cases {
            let lib = Arc::new(DeviceVideoLibraryManager::with_state_for_test(state));
            let mut exporter = BrowserFrameExporter::with_test_config(DeviceMirrorConfig::default(), true, lib, None);
            exporter.apply_demand(make_h264_demand("br-1", 1), &mut budget);
            assert_eq!(
                exporter.picture_statuses(|_| "Docs"),
                vec![HomeBrowserPicture::jpeg("br-1", "Docs", 1, expected_reason)]
            );
        }
    }

    #[test]
    fn picture_statuses_report_encoder_failed_after_three_failures_and_clear_on_reset() {
        use super::{HomeBrowserPicture, HomeJpegReason, MAX_BROWSER_H264_FAILURES_BEFORE_JPEG};

        let mut budget = EncodeBudgetController::new(25);
        let ready_lib = Arc::new(DeviceVideoLibraryManager::ready_for_test(None));
        let failing_factory: Arc<dyn DeviceH264EncoderFactory> = Arc::new(FailingFactory {
            failures_left: AtomicUsize::new(10),
        });
        let mut exporter = BrowserFrameExporter::with_test_config(
            DeviceMirrorConfig::default(),
            true,
            Arc::clone(&ready_lib),
            Some(failing_factory),
        );
        let slot = Arc::new(FrameSlot::new());
        let reg = test_panel(Arc::clone(&slot));
        let _ = slot.store_rgb(320, 180, solid_rgb(320, 180, [10, 20, 30]));
        exporter.apply_demand(h264_demand("br-1", 320, 180, 15, 0), &mut budget);
        assert_eq!(
            exporter.picture_statuses(|_| "Docs"),
            vec![HomeBrowserPicture::h264("br-1", "Docs", 1)]
        );

        let t0 = Instant::now();
        for step in 0..u64::from(MAX_BROWSER_H264_FAILURES_BEFORE_JPEG) {
            let _ = exporter.export_due_frames("node-a", &[&reg], t0 + Duration::from_millis(step * 80), &mut budget);
        }
        assert_eq!(
            exporter.picture_statuses(|_| "Docs"),
            vec![HomeBrowserPicture::jpeg(
                "br-1",
                "Docs",
                1,
                HomeJpegReason::EncoderFailed,
            )]
        );

        exporter.reset(&mut budget);
        assert!(exporter.picture_statuses(|_| "Docs").is_empty());
        exporter.apply_demand(h264_demand("br-1", 320, 180, 15, 0), &mut budget);
        assert_eq!(
            exporter.picture_statuses(|_| "Docs"),
            vec![HomeBrowserPicture::h264("br-1", "Docs", 1)]
        );
    }

    #[test]
    fn browser_exporter_h264_ignores_one_time_init_spike_in_budget() {
        struct SlowInitFactory;

        impl DeviceH264EncoderFactory for SlowInitFactory {
            fn create(&self, params: H264EncodeParams) -> Result<Box<dyn DeviceH264Encoder>, DeviceVideoError> {
                std::thread::sleep(Duration::from_millis(45));
                Ok(Box::new(FakeH264Encoder {
                    width: params.width,
                    height: params.height,
                    oversized_until_width: 0,
                }))
            }
        }

        let slot = Arc::new(FrameSlot::new());
        let reg = test_panel(Arc::clone(&slot));
        let ready_lib = Arc::new(DeviceVideoLibraryManager::ready_for_test(None));
        let mut exporter = BrowserFrameExporter::with_test_config(
            DeviceMirrorConfig::default(),
            true,
            ready_lib,
            Some(Arc::new(SlowInitFactory)),
        );
        let mut budget = EncodeBudgetController::new(25);
        exporter.apply_demand(h264_demand("br-1", 160, 120, 20, 0), &mut budget);

        let t0 = Instant::now();
        let _ = slot.store_rgb(160, 120, solid_rgb(160, 120, [10, 20, 30]));
        assert_eq!(exporter.export_due_frames("node-a", &[&reg], t0, &mut budget).len(), 1);
        assert_eq!(
            budget.effective_fps(20),
            20,
            "one-time library load/encoder init spike must not throttle steady-state browser FPS"
        );

        let _ = slot.store_rgb(160, 120, solid_rgb(160, 120, [40, 50, 60]));
        assert_eq!(
            exporter
                .export_due_frames("node-a", &[&reg], t0 + Duration::from_millis(60), &mut budget)
                .len(),
            1
        );
        assert_eq!(budget.effective_fps(20), 20);
    }

    #[test]
    fn browser_exporter_emits_scroll_overlay_and_updates_when_scroll_moves() {
        let slot = Arc::new(FrameSlot::new());
        let scroll_state = Arc::new(std::sync::Mutex::new(None));
        let scroll_reader = Arc::clone(&scroll_state);
        let handle = SyncBrowserHandle::new(Arc::clone(&slot), Arc::new(|| true), Arc::new(|_| true))
            .with_scroll_override(Arc::new(move || {
                *scroll_reader.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
            }));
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
            handoff: None,
        };
        let reg = SyncPanelRegistration::new_browser("br-1", "ws-1", "Browser", meta, handle);
        let mut exporter = BrowserFrameExporter::default();
        let mut budget = EncodeBudgetController::default();
        exporter.apply_demand(
            BrowserWatchDemand {
                node_id: "node-a".into(),
                panel_id: "br-1".into(),
                active_watchers: 1,
                max_width: 390,
                max_height: 700,
                max_fps: 20,
                quality: 75,
                format: BrowserFrameFormat::Jpeg as i32,
                key_frame_epoch: 0,
            },
            &mut budget,
        );

        let t0 = Instant::now();
        let _ = slot.store_rgb(160, 120, solid_rgb(160, 120, [255, 255, 255]));
        *scroll_state.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(browserctl_core::PageScrollState {
                scroll_x: 0.0,
                scroll_y: 0.0,
                viewport_width: 390.0,
                viewport_height: 700.0,
                client_width: 378.0,
                client_height: 700.0,
                content_width: 378.0,
                content_height: 2_800.0,
            });
        let first = exporter.export_due_frames("node-a", &[&reg], t0, &mut budget);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].scroll_overlay.as_ref().map(|o| o.scroll_y), Some(0.0));

        // Scroll position changes over identical pixels still emit a frame with the new overlay.
        *scroll_state.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(browserctl_core::PageScrollState {
                scroll_x: 0.0,
                scroll_y: 420.0,
                viewport_width: 390.0,
                viewport_height: 700.0,
                client_width: 378.0,
                client_height: 700.0,
                content_width: 378.0,
                content_height: 2_800.0,
            });
        let second = exporter.export_due_frames("node-a", &[&reg], t0 + Duration::from_millis(80), &mut budget);
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].scroll_overlay.as_ref().map(|o| o.scroll_y), Some(420.0));

        // Clearing scroll state clears the overlay on the emitted frame.
        *scroll_state.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        let third = exporter.export_due_frames("node-a", &[&reg], t0 + Duration::from_millis(160), &mut budget);
        assert_eq!(third.len(), 1);
        assert!(third[0].scroll_overlay.is_none());
    }

    #[test]
    fn browser_exporter_sends_the_field_focus_when_it_changes_over_identical_pixels() {
        use browserctl_core::FieldFocus;
        use horizon_sync_protocol::BrowserFieldFocus;

        let slot = Arc::new(FrameSlot::new());
        let focus = Arc::new(std::sync::Mutex::new(FieldFocus::None));
        let reader = Arc::clone(&focus);
        let handle = SyncBrowserHandle::new(Arc::clone(&slot), Arc::new(|| true), Arc::new(|_| true))
            .with_field_focus_override(Arc::new(move || {
                *reader.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
            }));
        let reg = SyncPanelRegistration::new_browser("br-1", "ws-1", "Browser", BrowserPanelMeta::default(), handle);
        let mut exporter = BrowserFrameExporter::default();
        let mut budget = EncodeBudgetController::default();
        exporter.apply_demand(
            BrowserWatchDemand {
                node_id: "node-a".into(),
                panel_id: "br-1".into(),
                active_watchers: 1,
                max_width: 390,
                max_height: 700,
                max_fps: 20,
                quality: 75,
                format: BrowserFrameFormat::Jpeg as i32,
                key_frame_epoch: 0,
            },
            &mut budget,
        );
        let _ = slot.store_rgb(160, 120, solid_rgb(160, 120, [255, 255, 255]));
        let mut now = Instant::now();
        let mut sent = Vec::new();
        for kind in [
            FieldFocus::None,
            FieldFocus::Text,
            FieldFocus::Text,
            FieldFocus::Password,
            FieldFocus::Embedded,
            FieldFocus::None,
        ] {
            *focus.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = kind;
            let frames = exporter.export_due_frames("node-a", &[&reg], now, &mut budget);
            sent.extend(frames.iter().map(horizon_sync_protocol::BrowserFrame::field_focus));
            now += Duration::from_millis(80);
        }
        assert_eq!(
            sent,
            [
                BrowserFieldFocus::Unspecified,
                BrowserFieldFocus::Text,
                BrowserFieldFocus::Password,
                BrowserFieldFocus::Embedded,
                BrowserFieldFocus::Unspecified,
            ]
        );
    }
}
