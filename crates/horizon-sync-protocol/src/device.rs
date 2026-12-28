use std::collections::HashSet;

use crate::sanitize::ensure;
use crate::{
    DeviceAction, DeviceActionKind, DeviceFrame, DeviceFrameAck, DeviceFrameFormat, DeviceKeyAction, DevicePanelMeta,
    DevicePointerAction, DeviceScrollAction, DeviceTextAction, DeviceWatch, DeviceWatchDemand, DeviceWatchTarget,
    MAX_DEVICE_FPS, MAX_DEVICE_FRAME_BYTES, MAX_DEVICE_FRAMEBUFFER_HEIGHT, MAX_DEVICE_FRAMEBUFFER_WIDTH,
    MAX_DEVICE_H264_FPS, MAX_DEVICE_PIXELS, MAX_DEVICE_QUALITY, MAX_DEVICE_SCROLL_DELTA, MAX_DEVICE_TEXT_BYTES,
    MAX_DEVICE_WATCH_TARGETS, MAX_LABEL_CHARS, MIN_DEVICE_FPS, MIN_DEVICE_FRAMEBUFFER_HEIGHT,
    MIN_DEVICE_FRAMEBUFFER_WIDTH, MIN_DEVICE_QUALITY, ProtocolValidationError, sanitize_label, validate_sync_id,
};

type VResult<T = ()> = Result<T, ProtocolValidationError>;
use ProtocolValidationError as VErr;

/// Sanitize a VNC desktop name by flattening control and bidi-formatting characters and capping length.
#[must_use]
pub fn sanitize_device_desktop_name(raw: &str) -> String {
    let stripped: String = raw
        .chars()
        .map(|ch| {
            if matches!(
                ch,
                '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
            ) {
                ' '
            } else {
                ch
            }
        })
        .collect();
    sanitize_label(&stripped, MAX_LABEL_CHARS)
}

/// Aggregate active [`DeviceWatchTarget`] requests for a single `(node_id, panel_id)` into one
/// [`DeviceWatchDemand`], clamping each field to protocol bounds.
#[must_use]
pub fn aggregate_device_watch_demand<'a>(
    node_id: &str,
    panel_id: &str,
    targets: impl IntoIterator<Item = &'a DeviceWatchTarget>,
) -> DeviceWatchDemand {
    let mut active_watchers = 0u32;
    let mut max_width = 0u32;
    let mut max_height = 0u32;
    let mut max_fps = 0u32;
    let mut quality = 0u32;
    let mut all_h264 = true;

    for target in targets {
        active_watchers = active_watchers.saturating_add(1);
        max_width = max_width.max(clamp_width(target.max_width));
        max_height = max_height.max(clamp_height(target.max_height));
        max_fps = max_fps.max(clamp_fps_for_format(target.max_fps, target.preferred_format));
        quality = quality.max(clamp_quality(target.quality));
        if target.preferred_format != DeviceFrameFormat::H264 as i32 {
            all_h264 = false;
        }
    }

    if active_watchers == 0 {
        return DeviceWatchDemand {
            node_id: node_id.to_string(),
            panel_id: panel_id.to_string(),
            active_watchers: 0,
            max_width: 0,
            max_height: 0,
            max_fps: 0,
            quality: 0,
            format: DeviceFrameFormat::Unspecified as i32,
            key_frame_epoch: 0,
        };
    }

    let format = if all_h264 {
        DeviceFrameFormat::H264 as i32
    } else {
        DeviceFrameFormat::Jpeg as i32
    };
    DeviceWatchDemand {
        node_id: node_id.to_string(),
        panel_id: panel_id.to_string(),
        active_watchers,
        max_width,
        max_height,
        max_fps: clamp_fps_for_format(max_fps, format),
        quality,
        format,
        key_frame_epoch: 0,
    }
}

/// Shared identifier for the foreground, non-persistent desktop source.
pub const DESKTOP_STREAM_PANEL_ID: &str = "desktop-stream-screen";

/// Reserved by older conversation shares. Keep the ID recognizable for upgrade guidance.
#[must_use]
pub fn is_attended_desktop_id(panel_id: &str) -> bool {
    panel_id.strip_prefix("desktop-stream-").is_some_and(canonical_uuid)
}

/// A direct desktop uses the hub only to negotiate a connection grant.
#[must_use]
pub fn is_direct_desktop_id(panel_id: &str) -> bool {
    panel_id.strip_prefix("desktop-direct-").is_some_and(canonical_uuid)
}

fn canonical_uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, ch)| match index {
            8 | 13 | 18 | 23 => ch == b'-',
            _ => ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch),
        })
}

/// Neither a direct share nor a retired conversation share can use the media or input relay.
#[must_use]
pub fn is_conversation_desktop_id(panel_id: &str) -> bool {
    is_direct_desktop_id(panel_id) || is_attended_desktop_id(panel_id)
}

/// Matches the foreground display and single-session desktop shares.
#[must_use]
pub fn is_desktop_stream_panel(panel_id: &str) -> bool {
    panel_id == DESKTOP_STREAM_PANEL_ID || is_conversation_desktop_id(panel_id)
}

pub(crate) fn sanitize_device_panel_meta(mut meta: DevicePanelMeta, panel_id: &str) -> DevicePanelMeta {
    if is_attended_desktop_id(panel_id) {
        meta.connected = false;
        meta.framebuffer_width = 0;
        meta.framebuffer_height = 0;
    }
    let desktop = is_desktop_stream_panel(panel_id);
    meta.desktop_control &= desktop && meta.connected && !meta.view_only;
    if desktop && !meta.desktop_control {
        meta.view_only = true;
    }
    meta.desktop_name = sanitize_device_desktop_name(&meta.desktop_name);
    meta.framebuffer_width = meta.framebuffer_width.min(MAX_DEVICE_FRAMEBUFFER_WIDTH);
    meta.framebuffer_height = meta.framebuffer_height.min(MAX_DEVICE_FRAMEBUFFER_HEIGHT);
    meta
}

pub(crate) fn sanitize_device_watch(mut watch: DeviceWatch) -> VResult<DeviceWatch> {
    ensure(
        watch.targets.len() <= MAX_DEVICE_WATCH_TARGETS,
        VErr::CountExceeded("device_watch.targets", watch.targets.len(), MAX_DEVICE_WATCH_TARGETS),
    )?;
    // Older viewers can include conversation desktops. Keep their other watches.
    watch.targets.retain(|t| !is_conversation_desktop_id(&t.panel_id));
    let mut seen = HashSet::with_capacity(watch.targets.len());
    for target in &mut watch.targets {
        validate_sync_id(&target.node_id, "device_watch.node_id")?;
        validate_sync_id(&target.panel_id, "device_watch.panel_id")?;
        ensure(
            seen.insert((target.node_id.clone(), target.panel_id.clone())),
            VErr::IdentityConflict("device_watch.targets"),
        )?;
        target.max_width = clamp_width(target.max_width);
        target.max_height = clamp_height(target.max_height);
        target.preferred_format = DeviceFrameFormat::try_from(target.preferred_format).map_or(0, |v| v as i32);
        target.max_fps = clamp_fps_for_format(target.max_fps, target.preferred_format);
        target.quality = clamp_quality(target.quality);
    }
    Ok(watch)
}

pub(crate) fn sanitize_device_watch_demand(mut demand: DeviceWatchDemand) -> VResult<DeviceWatchDemand> {
    validate_sync_id(&demand.node_id, "device_watch_demand.node_id")?;
    validate_sync_id(&demand.panel_id, "device_watch_demand.panel_id")?;
    ensure(
        !is_conversation_desktop_id(&demand.panel_id),
        VErr::InvalidPayload("device_watch_demand.panel_id"),
    )?;
    demand.format = DeviceFrameFormat::try_from(demand.format).map_or(0, |v| v as i32);
    if demand.active_watchers > 0 {
        demand.max_width = clamp_width(demand.max_width);
        demand.max_height = clamp_height(demand.max_height);
        demand.max_fps = clamp_fps_for_format(demand.max_fps, demand.format);
        demand.quality = clamp_quality(demand.quality);
    }
    Ok(demand)
}

pub(crate) fn sanitize_device_frame(frame: DeviceFrame) -> VResult<DeviceFrame> {
    validate_sync_id(&frame.node_id, "device_frame.node_id")?;
    validate_sync_id(&frame.panel_id, "device_frame.panel_id")?;
    ensure(
        !is_conversation_desktop_id(&frame.panel_id),
        VErr::InvalidPayload("device_frame.panel_id"),
    )?;
    ensure(frame.frame_rev > 0, VErr::InvalidPayload("device_frame.frame_rev"))?;
    let fb_ok = dims_within_cap(frame.framebuffer_width, frame.framebuffer_height);
    let enc_ok = dims_within_cap(frame.encoded_width, frame.encoded_height)
        && frame.encoded_width <= frame.framebuffer_width
        && frame.encoded_height <= frame.framebuffer_height;
    ensure(fb_ok && enc_ok, VErr::InvalidGeometry("device_frame"))?;
    ensure(!frame.data.is_empty(), VErr::InvalidPayload("device_frame.data"))?;
    ensure(
        frame.data.len() <= MAX_DEVICE_FRAME_BYTES,
        VErr::FieldTooLong("device_frame.data", MAX_DEVICE_FRAME_BYTES),
    )?;
    let fmt = DeviceFrameFormat::try_from(frame.format).unwrap_or(DeviceFrameFormat::Unspecified);
    ensure(
        matches_encoded_magic(fmt, &frame.data),
        VErr::InvalidPayload("device_frame.format"),
    )?;
    match fmt {
        DeviceFrameFormat::Jpeg => {
            ensure(
                !frame.key_frame && frame.stream_id == 0,
                VErr::InvalidPayload("device_frame.format"),
            )?;
        }
        DeviceFrameFormat::H264 => {
            ensure(frame.stream_id > 0, VErr::InvalidPayload("device_frame.stream_id"))?;
        }
        DeviceFrameFormat::Unspecified => return Err(VErr::InvalidPayload("device_frame.format")),
    }
    Ok(frame)
}

fn dims_within_cap(width: u32, height: u32) -> bool {
    (1..=MAX_DEVICE_FRAMEBUFFER_WIDTH).contains(&width)
        && (1..=MAX_DEVICE_FRAMEBUFFER_HEIGHT).contains(&height)
        && u64::from(width)
            .checked_mul(u64::from(height))
            .is_some_and(|pixels| pixels <= MAX_DEVICE_PIXELS)
}

fn matches_encoded_magic(format: DeviceFrameFormat, data: &[u8]) -> bool {
    match format {
        DeviceFrameFormat::Jpeg => data.len() >= 3 && data[0] == 0xFF && data[1] == 0xD8 && data[2] == 0xFF,
        DeviceFrameFormat::H264 => data.starts_with(&[0x00, 0x00, 0x01]) || data.starts_with(&[0x00, 0x00, 0x00, 0x01]),
        DeviceFrameFormat::Unspecified => false,
    }
}

pub(crate) fn sanitize_device_frame_ack(ack: DeviceFrameAck) -> VResult<DeviceFrameAck> {
    validate_sync_id(&ack.node_id, "device_frame_ack.node_id")?;
    validate_sync_id(&ack.panel_id, "device_frame_ack.panel_id")?;
    ensure(
        !is_conversation_desktop_id(&ack.panel_id),
        VErr::InvalidPayload("device_frame_ack.panel_id"),
    )?;
    ensure(ack.frame_rev > 0, VErr::InvalidPayload("device_frame_ack.frame_rev"))?;
    Ok(ack)
}

pub(crate) fn sanitize_device_action(mut action: DeviceAction) -> VResult<DeviceAction> {
    action.action = Some(match action.action {
        Some(DeviceActionKind::Pointer(p)) => DeviceActionKind::Pointer(validate_pointer(p)?),
        Some(DeviceActionKind::Scroll(s)) => DeviceActionKind::Scroll(validate_scroll(s)?),
        Some(DeviceActionKind::Key(k)) => DeviceActionKind::Key(validate_key(k)?),
        Some(DeviceActionKind::Text(t)) => DeviceActionKind::Text(validate_text(t)?),
        None => return Err(VErr::InvalidPayload("device_action")),
    });
    Ok(action)
}

fn validate_pointer(p: DevicePointerAction) -> VResult<DevicePointerAction> {
    let coords_ok = p.x.is_finite() && p.y.is_finite() && (0.0..=1.0).contains(&p.x) && (0.0..=1.0).contains(&p.y);
    ensure(coords_ok, VErr::InvalidGeometry("device_action.pointer"))?;
    ensure(p.button_mask <= 0xFF, VErr::InvalidPayload("device_action.pointer"))?;
    Ok(p)
}

fn validate_scroll(s: DeviceScrollAction) -> VResult<DeviceScrollAction> {
    let coords_ok = s.x.is_finite() && s.y.is_finite() && (0.0..=1.0).contains(&s.x) && (0.0..=1.0).contains(&s.y);
    ensure(coords_ok, VErr::InvalidGeometry("device_action.scroll"))?;
    let delta_ok = (-MAX_DEVICE_SCROLL_DELTA..=MAX_DEVICE_SCROLL_DELTA).contains(&s.delta_x)
        && (-MAX_DEVICE_SCROLL_DELTA..=MAX_DEVICE_SCROLL_DELTA).contains(&s.delta_y)
        && (s.delta_x != 0 || s.delta_y != 0);
    ensure(delta_ok, VErr::InvalidPayload("device_action.scroll"))?;
    Ok(s)
}

fn validate_key(k: DeviceKeyAction) -> VResult<DeviceKeyAction> {
    ensure(k.keysym > 0, VErr::InvalidPayload("device_action.key"))?;
    Ok(k)
}

fn validate_text(t: DeviceTextAction) -> VResult<DeviceTextAction> {
    ensure(!t.text.is_empty(), VErr::InvalidPayload("device_action.text"))?;
    ensure(
        t.text.len() <= MAX_DEVICE_TEXT_BYTES,
        VErr::FieldTooLong("device_action.text", MAX_DEVICE_TEXT_BYTES),
    )?;
    ensure(
        !t.text.as_bytes().contains(&0),
        VErr::InvalidPayload("device_action.text"),
    )?;
    Ok(t)
}

fn clamp_width(w: u32) -> u32 {
    w.clamp(MIN_DEVICE_FRAMEBUFFER_WIDTH, MAX_DEVICE_FRAMEBUFFER_WIDTH)
}

fn clamp_height(h: u32) -> u32 {
    h.clamp(MIN_DEVICE_FRAMEBUFFER_HEIGHT, MAX_DEVICE_FRAMEBUFFER_HEIGHT)
}

fn clamp_fps_for_format(fps: u32, format: i32) -> u32 {
    let max_fps = if format == DeviceFrameFormat::H264 as i32 {
        MAX_DEVICE_H264_FPS
    } else {
        MAX_DEVICE_FPS
    };
    fps.clamp(MIN_DEVICE_FPS, max_fps)
}

fn clamp_quality(q: u32) -> u32 {
    q.clamp(MIN_DEVICE_QUALITY, MAX_DEVICE_QUALITY)
}
