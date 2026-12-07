use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    BrowserFrame, BrowserFrameFormat, BrowserWatchDemand, MAX_BROWSER_FRAME_BYTES, MAX_BROWSER_VIEWPORT_HEIGHT,
    MAX_BROWSER_VIEWPORT_WIDTH, MIN_BROWSER_QUALITY, MIN_BROWSER_VIEWPORT_HEIGHT, MIN_BROWSER_VIEWPORT_WIDTH,
};

use crate::current_unix_millis;
use crate::sync::frame_pacing::{due_slot, export_interval, frame_wait};
use crate::sync::{SyncPanelRegistration, device, frame_jpeg};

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

    use super::{BrowserFrameExporter, frame_content_hash, scale_rgb_to_bounds};
    use crate::sync::SyncPanelRegistration;
    use crate::sync::browser::SyncBrowserHandle;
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
