use std::collections::HashSet;

use crate::sanitize::ensure;
use crate::{
    BrowserAction, BrowserActionKind, BrowserDirtyRect, BrowserEngine, BrowserFieldFocus, BrowserFrame,
    BrowserFrameAck, BrowserFrameFormat, BrowserHostRef, BrowserKeyEvent, BrowserPanelMeta, BrowserPointerEvent,
    BrowserScrollOverlay, BrowserViewportControl, BrowserViewportResize, BrowserWatch, BrowserWatchDemand,
    BrowserWatchTarget, BrowserWheelEvent, MAX_BROWSER_AVAILABLE_ENGINES, MAX_BROWSER_FPS, MAX_BROWSER_FRAME_BYTES,
    MAX_BROWSER_INSERT_TEXT_BYTES, MAX_BROWSER_KEY_LEN, MAX_BROWSER_PROFILE_LEN, MAX_BROWSER_QUALITY,
    MAX_BROWSER_SSH_TARGET_LEN, MAX_BROWSER_URL_LEN, MAX_BROWSER_VIEWPORT_HEIGHT, MAX_BROWSER_VIEWPORT_WIDTH,
    MAX_BROWSER_WATCH_TARGETS, MAX_COORDINATE_MAGNITUDE, MAX_LABEL_CHARS, MIN_BROWSER_FPS, MIN_BROWSER_QUALITY,
    MIN_BROWSER_VIEWPORT_HEIGHT, MIN_BROWSER_VIEWPORT_WIDTH, ProtocolValidationError, sanitize_label, validate_sync_id,
};

type VResult<T = ()> = Result<T, ProtocolValidationError>;
use ProtocolValidationError as VErr;

/// # Errors
/// Returns [`ProtocolValidationError::InvalidPayload`] or [`ProtocolValidationError::FieldTooLong`]
/// when `raw` is not a bounded `http://` or `https://` URL without control characters.
pub fn validate_browser_navigation_url(raw: &str) -> Result<String, ProtocolValidationError> {
    let trimmed = raw.trim();
    ensure(!trimmed.is_empty(), VErr::InvalidPayload("browser_action.navigate_url"))?;
    ensure(
        trimmed.len() <= MAX_BROWSER_URL_LEN,
        VErr::FieldTooLong("browser_action.navigate_url", MAX_BROWSER_URL_LEN),
    )?;
    ensure(
        !trimmed.chars().any(char::is_control) && !trimmed.chars().any(char::is_whitespace),
        VErr::InvalidPayload("browser_action.navigate_url"),
    )?;
    let lower = trimmed.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
        .ok_or(VErr::InvalidPayload("browser_action.navigate_url"))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    ensure(
        !authority.is_empty(),
        VErr::InvalidPayload("browser_action.navigate_url"),
    )?;
    Ok(trimmed.to_string())
}

/// Sanitize a display-only URL in [`BrowserPanelMeta`] by removing control characters and capping length.
#[must_use]
pub fn sanitize_browser_display_url(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_BROWSER_URL_LEN));
    for ch in raw.trim().chars().filter(|ch| !ch.is_control()) {
        if out.len() + ch.len_utf8() > MAX_BROWSER_URL_LEN {
            break;
        }
        out.push(ch);
    }
    out
}

/// Aggregate active [`BrowserWatchTarget`] requests for a single `(node_id, panel_id)` into one
/// [`BrowserWatchDemand`], clamping each field to protocol bounds.
#[must_use]
pub fn aggregate_browser_watch_demand<'a>(
    node_id: &str,
    panel_id: &str,
    targets: impl IntoIterator<Item = &'a BrowserWatchTarget>,
) -> BrowserWatchDemand {
    let mut active_watchers = 0u32;
    let mut max_width = 0u32;
    let mut max_height = 0u32;
    let mut max_fps = 0u32;
    let mut quality = 0u32;
    let mut saw_webp = false;
    let mut saw_jpeg = false;
    let mut saw_h264 = false;
    let mut all_h264 = true;

    for target in targets {
        active_watchers = active_watchers.saturating_add(1);
        max_width = max_width.max(clamp_width(target.max_width));
        max_height = max_height.max(clamp_height(target.max_height));
        max_fps = max_fps.max(clamp_fps(target.max_fps));
        quality = quality.max(clamp_quality(target.quality));
        let fmt = BrowserFrameFormat::try_from(target.preferred_format).unwrap_or(BrowserFrameFormat::Unspecified);
        if fmt != BrowserFrameFormat::H264 {
            all_h264 = false;
        }
        match fmt {
            BrowserFrameFormat::Webp => saw_webp = true,
            BrowserFrameFormat::Jpeg => saw_jpeg = true,
            BrowserFrameFormat::H264 => saw_h264 = true,
            BrowserFrameFormat::Unspecified => {}
        }
    }

    if active_watchers == 0 {
        return BrowserWatchDemand {
            node_id: node_id.to_string(),
            panel_id: panel_id.to_string(),
            active_watchers: 0,
            max_width: 0,
            max_height: 0,
            max_fps: 0,
            quality: 0,
            format: BrowserFrameFormat::Unspecified as i32,
            key_frame_epoch: 0,
        };
    }

    // Use H.264 only when every watcher asks for H.264; otherwise preserve the WebP/JPEG rule
    // and fall back to JPEG whenever H.264 and non-H.264 watchers disagree.
    let format = if all_h264 {
        BrowserFrameFormat::H264
    } else if saw_webp && !saw_jpeg && !saw_h264 {
        BrowserFrameFormat::Webp
    } else {
        BrowserFrameFormat::Jpeg
    };

    BrowserWatchDemand {
        node_id: node_id.to_string(),
        panel_id: panel_id.to_string(),
        active_watchers,
        max_width,
        max_height,
        max_fps,
        quality,
        format: format as i32,
        key_frame_epoch: 0,
    }
}

pub(crate) fn sanitize_browser_panel_meta(mut meta: BrowserPanelMeta) -> VResult<BrowserPanelMeta> {
    meta.handoff = meta
        .handoff
        .filter(|request| request.token != 0 && meta.browser_host_ref.is_none());
    meta.url = sanitize_browser_display_url(&meta.url);
    meta.page_title = sanitize_label(&meta.page_title, MAX_LABEL_CHARS);
    meta.viewport_width = meta.viewport_width.min(MAX_BROWSER_VIEWPORT_WIDTH);
    meta.viewport_height = meta.viewport_height.min(MAX_BROWSER_VIEWPORT_HEIGHT);
    if let Some(host_ref) = meta.browser_host_ref {
        meta.browser_host_ref = Some(sanitize_browser_host_ref(host_ref)?);
    }
    meta.engine = BrowserEngine::try_from(meta.engine).map_or(0, |v| v as i32);
    meta.viewport_control = BrowserViewportControl::try_from(meta.viewport_control).map_or(0, |v| v as i32);
    ensure(
        meta.available_engines.len() <= MAX_BROWSER_AVAILABLE_ENGINES,
        VErr::CountExceeded(
            "browser_meta.available_engines",
            meta.available_engines.len(),
            MAX_BROWSER_AVAILABLE_ENGINES,
        ),
    )?;
    let mut seen = HashSet::with_capacity(meta.available_engines.len());
    let mut deduped = Vec::with_capacity(meta.available_engines.len());
    for raw in meta.available_engines {
        let engine = BrowserEngine::try_from(raw).unwrap_or(BrowserEngine::Unspecified) as i32;
        if engine != BrowserEngine::Unspecified as i32 && seen.insert(engine) {
            deduped.push(engine);
        }
    }
    meta.available_engines = deduped;
    Ok(meta)
}

fn sanitize_browser_host_ref(mut host_ref: BrowserHostRef) -> VResult<BrowserHostRef> {
    host_ref.ssh_target = host_ref.ssh_target.trim().to_string();
    ensure(
        !host_ref.ssh_target.is_empty()
            && !host_ref.ssh_target.starts_with('-')
            && !host_ref.ssh_target.chars().any(|c| c.is_control() || c.is_whitespace()),
        VErr::InvalidPayload("browser_host_ref.ssh_target"),
    )?;
    ensure(
        host_ref.ssh_target.len() <= MAX_BROWSER_SSH_TARGET_LEN,
        VErr::FieldTooLong("browser_host_ref.ssh_target", MAX_BROWSER_SSH_TARGET_LEN),
    )?;
    host_ref.profile = host_ref.profile.trim().to_string();
    if !host_ref.profile.is_empty() {
        ensure(
            valid_browser_profile(&host_ref.profile),
            VErr::InvalidPayload("browser_host_ref.profile"),
        )?;
    }
    validate_sync_id(&host_ref.page_id, "browser_host_ref.page_id")?;
    Ok(host_ref)
}

fn valid_browser_profile(profile: &str) -> bool {
    let len = profile.chars().count();
    let ends_ok = profile
        .chars()
        .next()
        .zip(profile.chars().next_back())
        .is_some_and(|(a, b)| a.is_ascii_alphanumeric() && b.is_ascii_alphanumeric());
    (1..=MAX_BROWSER_PROFILE_LEN).contains(&len)
        && ends_ok
        && profile
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

pub(crate) fn sanitize_browser_watch(mut watch: BrowserWatch) -> VResult<BrowserWatch> {
    ensure(
        watch.targets.len() <= MAX_BROWSER_WATCH_TARGETS,
        VErr::CountExceeded("browser_watch.targets", watch.targets.len(), MAX_BROWSER_WATCH_TARGETS),
    )?;
    watch
        .targets
        .retain(|t| !crate::is_conversation_desktop_id(&t.panel_id));
    let mut seen = HashSet::with_capacity(watch.targets.len());
    for target in &mut watch.targets {
        validate_sync_id(&target.node_id, "browser_watch.node_id")?;
        validate_sync_id(&target.panel_id, "browser_watch.panel_id")?;
        ensure(
            seen.insert((target.node_id.clone(), target.panel_id.clone())),
            VErr::IdentityConflict("browser_watch.targets"),
        )?;
        target.max_width = clamp_width(target.max_width);
        target.max_height = clamp_height(target.max_height);
        target.max_fps = clamp_fps(target.max_fps);
        target.quality = clamp_quality(target.quality);
        target.preferred_format = BrowserFrameFormat::try_from(target.preferred_format).map_or(0, |v| v as i32);
    }
    Ok(watch)
}

pub(crate) fn sanitize_browser_watch_demand(mut demand: BrowserWatchDemand) -> VResult<BrowserWatchDemand> {
    validate_sync_id(&demand.node_id, "browser_watch_demand.node_id")?;
    validate_sync_id(&demand.panel_id, "browser_watch_demand.panel_id")?;
    ensure(
        !crate::is_conversation_desktop_id(&demand.panel_id),
        VErr::InvalidPayload("browser_watch_demand.panel_id"),
    )?;
    demand.format = BrowserFrameFormat::try_from(demand.format).map_or(0, |v| v as i32);
    if demand.active_watchers > 0 {
        demand.max_width = clamp_width(demand.max_width);
        demand.max_height = clamp_height(demand.max_height);
        demand.max_fps = clamp_fps(demand.max_fps);
        demand.quality = clamp_quality(demand.quality);
    }
    Ok(demand)
}

pub(crate) fn sanitize_browser_frame(mut frame: BrowserFrame) -> VResult<BrowserFrame> {
    validate_sync_id(&frame.node_id, "browser_frame.node_id")?;
    validate_sync_id(&frame.panel_id, "browser_frame.panel_id")?;
    ensure(
        !crate::is_conversation_desktop_id(&frame.panel_id),
        VErr::InvalidPayload("browser_frame.panel_id"),
    )?;
    ensure(frame.frame_rev > 0, VErr::InvalidPayload("browser_frame.frame_rev"))?;
    let dims_ok = (1..=MAX_BROWSER_VIEWPORT_WIDTH).contains(&frame.viewport_width)
        && (1..=MAX_BROWSER_VIEWPORT_HEIGHT).contains(&frame.viewport_height);
    ensure(dims_ok, VErr::InvalidGeometry("browser_frame"))?;
    ensure(!frame.data.is_empty(), VErr::InvalidPayload("browser_frame.data"))?;
    ensure(
        frame.data.len() <= MAX_BROWSER_FRAME_BYTES,
        VErr::FieldTooLong("browser_frame.data", MAX_BROWSER_FRAME_BYTES),
    )?;
    let fmt = BrowserFrameFormat::try_from(frame.format).unwrap_or(BrowserFrameFormat::Unspecified);
    ensure(
        matches_encoded_magic(fmt, &frame.data),
        VErr::InvalidPayload("browser_frame.format"),
    )?;
    match fmt {
        BrowserFrameFormat::Jpeg | BrowserFrameFormat::Webp => {
            ensure(
                !frame.key_frame && frame.stream_id == 0,
                VErr::InvalidPayload("browser_frame.format"),
            )?;
            if let Some(rect) = &frame.dirty_rect {
                validate_dirty_rect(rect, frame.viewport_width, frame.viewport_height)?;
            }
        }
        BrowserFrameFormat::H264 => {
            ensure(frame.stream_id > 0, VErr::InvalidPayload("browser_frame.stream_id"))?;
            ensure(
                frame.dirty_rect.is_none(),
                VErr::InvalidPayload("browser_frame.dirty_rect"),
            )?;
        }
        BrowserFrameFormat::Unspecified => return Err(VErr::InvalidPayload("browser_frame.format")),
    }
    if let Some(overlay) = &frame.scroll_overlay {
        validate_scroll_overlay(overlay)?;
    }
    // A kind that a newer home adds is unknown here, so a reader must hide the text.
    frame.field_focus = BrowserFieldFocus::try_from(frame.field_focus).unwrap_or(BrowserFieldFocus::Embedded) as i32;
    Ok(frame)
}

fn validate_scroll_overlay(overlay: &BrowserScrollOverlay) -> VResult {
    let valid_offset = |v: f32| v.is_finite() && (0.0..=MAX_COORDINATE_MAGNITUDE).contains(&v);
    let valid_span = |v: f32| v.is_finite() && v > 0.0 && v <= MAX_COORDINATE_MAGNITUDE;
    let ok = valid_offset(overlay.scroll_x)
        && valid_offset(overlay.scroll_y)
        && valid_span(overlay.viewport_width)
        && valid_span(overlay.viewport_height)
        && valid_span(overlay.client_width)
        && valid_span(overlay.client_height)
        && valid_span(overlay.content_width)
        && valid_span(overlay.content_height);
    ensure(ok, VErr::InvalidGeometry("browser_frame.scroll_overlay"))
}

fn matches_encoded_magic(format: BrowserFrameFormat, data: &[u8]) -> bool {
    match format {
        BrowserFrameFormat::Jpeg => data.len() >= 3 && data[0] == 0xFF && data[1] == 0xD8 && data[2] == 0xFF,
        BrowserFrameFormat::Webp => data.len() >= 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP",
        BrowserFrameFormat::H264 => {
            data.starts_with(&[0x00, 0x00, 0x01]) || data.starts_with(&[0x00, 0x00, 0x00, 0x01])
        }
        BrowserFrameFormat::Unspecified => false,
    }
}

fn validate_dirty_rect(rect: &BrowserDirtyRect, width: u32, height: u32) -> VResult {
    let ok = rect.width > 0
        && rect.height > 0
        && rect.x.checked_add(rect.width).is_some_and(|end| end <= width)
        && rect.y.checked_add(rect.height).is_some_and(|end| end <= height);
    ensure(ok, VErr::InvalidGeometry("browser_frame.dirty_rect"))
}

pub(crate) fn sanitize_browser_frame_ack(ack: BrowserFrameAck) -> VResult<BrowserFrameAck> {
    validate_sync_id(&ack.node_id, "browser_frame_ack.node_id")?;
    validate_sync_id(&ack.panel_id, "browser_frame_ack.panel_id")?;
    ensure(
        !crate::is_conversation_desktop_id(&ack.panel_id),
        VErr::InvalidPayload("browser_frame_ack.panel_id"),
    )?;
    ensure(ack.frame_rev > 0, VErr::InvalidPayload("browser_frame_ack.frame_rev"))?;
    Ok(ack)
}

pub(crate) fn sanitize_browser_action(mut action: BrowserAction) -> VResult<BrowserAction> {
    action.action = Some(match action.action {
        Some(BrowserActionKind::Pointer(p)) => BrowserActionKind::Pointer(validate_pointer(p)?),
        Some(BrowserActionKind::Wheel(w)) => BrowserActionKind::Wheel(validate_wheel(w)?),
        Some(BrowserActionKind::Key(k)) => BrowserActionKind::Key(validate_key(k)?),
        Some(BrowserActionKind::InsertText(t)) => BrowserActionKind::InsertText(sanitize_insert_text(&t)?),
        Some(BrowserActionKind::NavigateUrl(u)) => BrowserActionKind::NavigateUrl(validate_browser_navigation_url(&u)?),
        Some(BrowserActionKind::GoBack(true)) => BrowserActionKind::GoBack(true),
        Some(BrowserActionKind::GoForward(true)) => BrowserActionKind::GoForward(true),
        Some(BrowserActionKind::Reload(true)) => BrowserActionKind::Reload(true),
        Some(BrowserActionKind::HandBack(token)) if token != 0 => BrowserActionKind::HandBack(token),
        Some(BrowserActionKind::Resize(r)) => BrowserActionKind::Resize(validate_resize(r)?),
        _ => return Err(VErr::InvalidPayload("browser_action")),
    });
    Ok(action)
}

fn validate_pointer(p: BrowserPointerEvent) -> VResult<BrowserPointerEvent> {
    let coords_ok = p.norm_x.is_finite()
        && p.norm_y.is_finite()
        && (0.0..=1.0).contains(&p.norm_x)
        && (0.0..=1.0).contains(&p.norm_y);
    ensure(coords_ok, VErr::InvalidGeometry("browser_action.pointer"))?;
    let button_ok = if p.phase == 3 { p.button <= 0x1F } else { p.button <= 2 };
    ensure(
        button_ok && (1..=4).contains(&p.phase),
        VErr::InvalidPayload("browser_action.pointer"),
    )?;
    Ok(p)
}

fn validate_wheel(w: BrowserWheelEvent) -> VResult<BrowserWheelEvent> {
    let ok = w.norm_x.is_finite()
        && w.norm_y.is_finite()
        && (0.0..=1.0).contains(&w.norm_x)
        && (0.0..=1.0).contains(&w.norm_y)
        && w.delta_x.is_finite()
        && w.delta_y.is_finite()
        && w.delta_x.abs() <= MAX_COORDINATE_MAGNITUDE
        && w.delta_y.abs() <= MAX_COORDINATE_MAGNITUDE;
    ensure(ok, VErr::InvalidGeometry("browser_action.wheel"))?;
    Ok(w)
}

fn validate_key(k: BrowserKeyEvent) -> VResult<BrowserKeyEvent> {
    ensure(!k.key.is_empty(), VErr::InvalidPayload("browser_action.key"))?;
    ensure(
        k.key.len() <= MAX_BROWSER_KEY_LEN,
        VErr::FieldTooLong("browser_action.key", MAX_BROWSER_KEY_LEN),
    )?;
    ensure(
        !k.key.chars().any(char::is_control),
        VErr::InvalidPayload("browser_action.key"),
    )?;
    ensure(
        k.text.len() <= MAX_BROWSER_KEY_LEN,
        VErr::FieldTooLong("browser_action.key.text", MAX_BROWSER_KEY_LEN),
    )?;
    ensure(
        k.text
            .chars()
            .all(|c| !c.is_control() || matches!(c, '\r' | '\n' | '\t')),
        VErr::InvalidPayload("browser_action.key.text"),
    )?;
    Ok(k)
}

fn sanitize_insert_text(raw: &str) -> VResult<String> {
    ensure(
        raw.len() <= MAX_BROWSER_INSERT_TEXT_BYTES,
        VErr::FieldTooLong("browser_action.insert_text", MAX_BROWSER_INSERT_TEXT_BYTES),
    )?;
    let clean: String = raw
        .chars()
        .filter(|ch| matches!(ch, '\n' | '\t') || !ch.is_control())
        .collect();
    ensure(!clean.is_empty(), VErr::InvalidPayload("browser_action.insert_text"))?;
    Ok(clean)
}

fn validate_resize(r: BrowserViewportResize) -> VResult<BrowserViewportResize> {
    let ok = (MIN_BROWSER_VIEWPORT_WIDTH..=MAX_BROWSER_VIEWPORT_WIDTH).contains(&r.width)
        && (MIN_BROWSER_VIEWPORT_HEIGHT..=MAX_BROWSER_VIEWPORT_HEIGHT).contains(&r.height);
    ensure(ok, VErr::InvalidGeometry("browser_action.resize"))?;
    Ok(r)
}

fn clamp_width(w: u32) -> u32 {
    w.clamp(MIN_BROWSER_VIEWPORT_WIDTH, MAX_BROWSER_VIEWPORT_WIDTH)
}

fn clamp_height(h: u32) -> u32 {
    h.clamp(MIN_BROWSER_VIEWPORT_HEIGHT, MAX_BROWSER_VIEWPORT_HEIGHT)
}

fn clamp_fps(fps: u32) -> u32 {
    fps.clamp(MIN_BROWSER_FPS, MAX_BROWSER_FPS)
}

fn clamp_quality(q: u32) -> u32 {
    q.clamp(MIN_BROWSER_QUALITY, MAX_BROWSER_QUALITY)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn h264_frame(stream_id: u64, key_frame: bool, data: Vec<u8>) -> BrowserFrame {
        BrowserFrame {
            node_id: "node-a".into(),
            panel_id: "br-1".into(),
            frame_rev: 1,
            viewport_width: 640,
            viewport_height: 360,
            format: BrowserFrameFormat::H264 as i32,
            data,
            captured_at_ms: 100,
            dirty_rect: None,
            key_frame,
            stream_id,
            scroll_overlay: None,
            field_focus: 0,
        }
    }

    #[test]
    fn browser_frame_field_focus_keeps_known_kinds_and_hides_unknown_kinds() {
        for (sent, expected) in [
            (0, BrowserFieldFocus::Unspecified),
            (1, BrowserFieldFocus::Text),
            (2, BrowserFieldFocus::Password),
            (3, BrowserFieldFocus::Embedded),
            (4, BrowserFieldFocus::Embedded),
            (-1, BrowserFieldFocus::Embedded),
        ] {
            let mut frame = h264_frame(1, true, vec![0, 0, 0, 1, 0x67]);
            frame.field_focus = sent;
            let frame = sanitize_browser_frame(frame).expect("valid frame");
            assert_eq!(frame.field_focus(), expected, "sent {sent}");
        }
    }

    fn arb_frame() -> impl Strategy<Value = BrowserFrame> {
        let dims = (
            prop_oneof![Just(0u32), 1..=MAX_BROWSER_VIEWPORT_WIDTH, any::<u32>()],
            prop_oneof![Just(0u32), 1..=MAX_BROWSER_VIEWPORT_HEIGHT, any::<u32>()],
        );
        let fmt = prop_oneof![Just(0i32), Just(1), Just(2), Just(3), Just(-1), any::<i32>()];
        let rect = proptest::option::of(
            (any::<u32>(), any::<u32>(), any::<u32>(), any::<u32>())
                .prop_map(|(x, y, width, height)| BrowserDirtyRect { x, y, width, height }),
        );
        let payload = prop_oneof![
            proptest::collection::vec(any::<u8>(), 0..=64),
            proptest::collection::vec(any::<u8>(), 0..=32).prop_map(|t| [&[0, 0, 0, 1][..], &t].concat()),
            proptest::collection::vec(any::<u8>(), 0..=32).prop_map(|t| [&[0xFF, 0xD8, 0xFF][..], &t].concat()),
        ];
        (
            (".{0,32}", ".{0,32}"),
            any::<u64>(),
            dims,
            fmt,
            payload,
            any::<u64>(),
            rect,
            any::<bool>(),
            any::<u64>(),
        )
            .prop_map(
                |(
                    (node_id, panel_id),
                    frame_rev,
                    (viewport_width, viewport_height),
                    format,
                    data,
                    captured_at_ms,
                    dirty_rect,
                    key_frame,
                    stream_id,
                )| {
                    BrowserFrame {
                        node_id,
                        panel_id,
                        frame_rev,
                        viewport_width,
                        viewport_height,
                        format,
                        data,
                        captured_at_ms,
                        dirty_rect,
                        key_frame,
                        stream_id,
                        scroll_overlay: None,
                        field_focus: 0,
                    }
                },
            )
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn sanitize_browser_frame_never_panics_on_arbitrary_fields(frame in arb_frame()) {
            let _ = sanitize_browser_frame(frame);
        }

        #[test]
        fn sanitize_browser_frame_refuses_invalid_h264_frames(
            stream_id in 1..=u64::MAX,
            key_frame in any::<bool>(),
            extra_bytes in 1..=64usize,
            three_byte_sc in any::<bool>(),
            tail in proptest::collection::vec(any::<u8>(), 0..=64),
            bad_data in proptest::collection::vec(any::<u8>(), 0..=64)
                .prop_filter("no start code", |d| !d.starts_with(&[0, 0, 1]) && !d.starts_with(&[0, 0, 0, 1])),
            rect in (any::<u32>(), any::<u32>(), any::<u32>(), any::<u32>())
                .prop_map(|(x, y, width, height)| BrowserDirtyRect { x, y, width, height }),
        ) {
            let prefix: &[u8] = if three_byte_sc { &[0, 0, 1] } else { &[0, 0, 0, 1] };
            let valid_data = [prefix, &tail].concat();
            prop_assert!(sanitize_browser_frame(h264_frame(stream_id, key_frame, valid_data.clone())).is_ok());

            let mut oversized = vec![0, 0, 0, 1];
            oversized.resize(MAX_BROWSER_FRAME_BYTES + extra_bytes, 0x41);
            prop_assert!(matches!(
                sanitize_browser_frame(h264_frame(stream_id, key_frame, oversized)),
                Err(ProtocolValidationError::FieldTooLong("browser_frame.data", MAX_BROWSER_FRAME_BYTES))
            ));
            prop_assert!(sanitize_browser_frame(h264_frame(stream_id, key_frame, bad_data)).is_err());
            prop_assert!(matches!(
                sanitize_browser_frame(h264_frame(0, key_frame, valid_data.clone())),
                Err(ProtocolValidationError::InvalidPayload("browser_frame.stream_id"))
            ));
            let mut with_rect = h264_frame(stream_id, key_frame, valid_data);
            with_rect.dirty_rect = Some(rect);
            prop_assert!(matches!(
                sanitize_browser_frame(with_rect),
                Err(ProtocolValidationError::InvalidPayload("browser_frame.dirty_rect"))
            ));
        }
    }
}
