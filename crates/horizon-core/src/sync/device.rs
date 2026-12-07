use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    BoardSummary, DeviceAction, DeviceActionKind, DeviceFrame as WireDeviceFrame, DeviceFrameAck, DeviceFrameFormat,
    DevicePanelMeta, DeviceWatchDemand, DeviceWatchTarget, InputOutcome, MAX_DEVICE_FPS, MAX_DEVICE_FRAME_BYTES,
    MAX_DEVICE_FRAMEBUFFER_HEIGHT, MAX_DEVICE_FRAMEBUFFER_WIDTH, MAX_DEVICE_PIXELS, MAX_DEVICE_QUALITY,
    MAX_DEVICE_SCROLL_DELTA, MAX_DEVICE_TEXT_BYTES, MAX_DEVICE_WATCH_TARGETS, MIN_DEVICE_FPS,
    MIN_DEVICE_FRAMEBUFFER_HEIGHT, MIN_DEVICE_FRAMEBUFFER_WIDTH, MIN_DEVICE_QUALITY, validate_sync_id,
};
use image::codecs::jpeg::JpegEncoder;
use image::{ColorType, ImageFormat, ImageReader};
use thiserror::Error;

use super::SyncPanelRegistration;
use crate::device::{SyncDeviceMirrorHandle, WeakDeviceMirrorHandle};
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
        Self {
            bridge,
            view_only,
            cached_dims: Arc::new(AtomicU64::new(0)),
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
        if width > 0 && height > 0 {
            let packed = (u64::from(width) << 32) | u64::from(height);
            self.cached_dims.store(packed, Ordering::Release);
        }
    }
    /// Return cached framebuffer `(width, height)` without reading or copying any frame buffer.
    #[must_use]
    pub fn cached_dims(&self) -> Option<(u32, u32)> {
        let packed = self.cached_dims.load(Ordering::Acquire);
        let width = u32::try_from(packed >> 32).unwrap_or(0);
        let height = u32::try_from(packed & u64::from(u32::MAX)).unwrap_or(0);
        (width > 0 && height > 0).then_some((width, height))
    }
    #[must_use]
    pub fn latest_frame(&self) -> Option<LocalDeviceFrame> {
        self.bridge.latest_frame()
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
    last_frame_seq: u64,
    last_dims: (u32, u32),
    last_content_hash: u64,
    next_rev: u64,
    last_sent_at: Option<Instant>,
}

/// Off-UI-thread demand-driven device frame exporter owned by `SyncPublisher`.
/// Performs zero frame reads, zero resizes, and zero JPEG encodes while `active_watchers == 0`.
#[derive(Default)]
pub(crate) struct DeviceFrameExporter {
    panels: HashMap<String, DeviceExportState>,
}

impl DeviceFrameExporter {
    pub(crate) fn reset(&mut self) {
        for st in self.panels.values_mut() {
            (
                st.demand,
                st.last_sent_at,
                st.last_frame_seq,
                st.last_dims,
                st.last_content_hash,
            ) = (None, None, 0, (0, 0), 0);
        }
    }

    pub(crate) fn apply_demand(&mut self, demand: DeviceWatchDemand) {
        let entry = self.panels.entry(demand.panel_id.clone()).or_default();
        if demand.active_watchers == 0 {
            (entry.demand, entry.last_sent_at) = (None, None);
            return;
        }
        let grew = entry.demand.as_ref().is_none_or(|prev| {
            demand.max_width > prev.max_width || demand.max_height > prev.max_height || demand.quality > prev.quality
        });
        if grew {
            (
                entry.last_frame_seq,
                entry.last_dims,
                entry.last_content_hash,
                entry.last_sent_at,
            ) = (0, (0, 0), 0, None);
        }
        entry.demand = Some(demand);
    }

    pub(crate) fn prune_missing(&mut self, live: &HashSet<&str>) {
        self.panels.retain(|id, _| live.contains(id.as_str()));
    }

    pub(crate) fn has_active_watchers(&self) -> bool {
        self.panels.values().any(|state| state.demand.is_some())
    }

    pub(crate) fn export_due_frames(
        &mut self,
        node_id: &str,
        panels: &[&SyncPanelRegistration],
        now: Instant,
    ) -> Vec<WireDeviceFrame> {
        panels
            .iter()
            .filter_map(|reg| self.export_panel_frame(node_id, &reg.summary.panel_id, reg.device.as_ref()?, now))
            .collect()
    }

    fn export_panel_frame(
        &mut self,
        node_id: &str,
        panel_id: &str,
        device: &SyncDeviceHandle,
        now: Instant,
    ) -> Option<WireDeviceFrame> {
        let st = self.panels.get_mut(panel_id)?;
        let demand = st.demand.as_ref().filter(|d| d.active_watchers > 0)?;
        let min_interval =
            Duration::from_millis(1_000 / u64::from(demand.max_fps.clamp(MIN_DEVICE_FPS, MAX_DEVICE_FPS)));
        if st
            .last_sent_at
            .is_some_and(|prev| now.saturating_duration_since(prev) < min_interval)
        {
            return None;
        }
        let frame_data = device.latest_frame()?;
        let (fb_w, fb_h) = (frame_data.width, frame_data.height);
        if !dims_within_protocol_cap(fb_w, fb_h) {
            return None;
        }
        device.set_cached_dims(fb_w, fb_h);
        let expected_rgba = usize::try_from(u64::from(fb_w) * u64::from(fb_h))
            .ok()?
            .checked_mul(4)?;
        let rgba = frame_data.rgba.get(..expected_rgba)?;
        if frame_data.seq != 0 && st.last_frame_seq == frame_data.seq && st.last_dims == (fb_w, fb_h) {
            return None;
        }
        let hash = rgba_content_hash(fb_w, fb_h, rgba);
        (st.last_frame_seq, st.last_dims) = (frame_data.seq, (fb_w, fb_h));
        if st.last_content_hash == hash && hash != 0 {
            return None;
        }
        let (sw, sh, rgb) = scale_rgba_to_rgb_bounds(fb_w, fb_h, rgba, demand.max_width, demand.max_height);
        let quality = u8::try_from(demand.quality.clamp(MIN_DEVICE_QUALITY, MAX_DEVICE_QUALITY)).unwrap_or(70);
        let (enc_w, enc_h, jpeg) = encode_bounded_device_jpeg(sw, sh, &rgb, quality)?;
        (st.last_content_hash, st.last_sent_at, st.next_rev) = (hash, Some(now), st.next_rev.saturating_add(1));
        Some(WireDeviceFrame {
            node_id: node_id.to_string(),
            panel_id: panel_id.to_string(),
            frame_rev: st.next_rev,
            framebuffer_width: fb_w,
            framebuffer_height: fb_h,
            encoded_width: enc_w,
            encoded_height: enc_h,
            format: DeviceFrameFormat::Jpeg as i32,
            data: jpeg,
            captured_at_ms: u64::try_from(current_unix_millis()).unwrap_or(0),
            key_frame: false,
            stream_id: 0,
        })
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
        let valid = validate_sync_id(&t.node_id, "id").is_ok() && validate_sync_id(&t.panel_id, "id").is_ok();
        if valid && seen.insert((t.node_id.clone(), t.panel_id.clone())) && clean.len() < MAX_DEVICE_WATCH_TARGETS {
            t.max_width = t
                .max_width
                .clamp(MIN_DEVICE_FRAMEBUFFER_WIDTH, MAX_DEVICE_FRAMEBUFFER_WIDTH);
            t.max_height = t
                .max_height
                .clamp(MIN_DEVICE_FRAMEBUFFER_HEIGHT, MAX_DEVICE_FRAMEBUFFER_HEIGHT);
            t.max_fps = t.max_fps.clamp(MIN_DEVICE_FPS, MAX_DEVICE_FPS);
            t.quality = t.quality.clamp(MIN_DEVICE_QUALITY, MAX_DEVICE_QUALITY);
            t.preferred_format = match DeviceFrameFormat::try_from(t.preferred_format) {
                Ok(DeviceFrameFormat::H264) => DeviceFrameFormat::H264 as i32,
                _ => DeviceFrameFormat::Jpeg as i32,
            };
            clean.push(t);
        }
    }
    clean
}

fn device_action_to_command(handle: &SyncDeviceHandle, action: &DeviceAction) -> Option<DeviceInputCommand> {
    match action.action.as_ref()? {
        DeviceActionKind::Pointer(p) if norm_pair_valid(p.x, p.y) => {
            let (fb_w, fb_h) = current_framebuffer_dims(handle);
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
            let (fb_w, fb_h) = current_framebuffer_dims(handle);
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

fn rgba_content_hash(width: u32, height: u32, rgba: &[u8]) -> u64 {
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
            let mut buf = Vec::new();
            if JpegEncoder::new_with_quality(&mut buf, q)
                .encode(&current_rgb, width, height, ColorType::Rgb8.into())
                .is_ok()
                && !buf.is_empty()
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

pub(crate) fn collect_device_meta_updates(
    mirrors: &mut HashMap<(String, String), Vec<WeakDeviceMirrorHandle>>,
    summary: &BoardSummary,
) -> Vec<(SyncDeviceMirrorHandle, DevicePanelMeta)> {
    let mut updates = Vec::new();
    for ((nid, pid), hs) in mirrors.iter_mut() {
        let meta = summary
            .panels
            .iter()
            .find(|p| p.node_id == *nid && p.panel_id == *pid)
            .and_then(|p| p.device_meta.clone());
        if let Some(m) = meta {
            updates.extend(live_device_handles(hs).into_iter().map(|h| (h, m.clone())));
        } else {
            let _ = live_device_handles(hs);
        }
    }
    mirrors.retain(|_, hs| !hs.is_empty());
    updates
}

#[cfg(test)]
mod tests {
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
}
