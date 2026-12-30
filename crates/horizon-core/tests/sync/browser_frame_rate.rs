use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use horizon_core::browser::{BrowserPanelState, FrameSlot};
use horizon_core::sync::{
    SyncBrowserFrameFormat, SyncBrowserHandle, SyncBrowserPanelMeta, SyncBrowserWatchTarget, SyncDeviceRole,
    SyncNodeCatalog, SyncPanelRegistration, SyncPublisher, SyncPublisherConfig, SyncSubscriber, SyncSubscriberAuth,
    SyncSubscriberConfig, SyncWorkspaceSummary,
};
use horizon_hub::{HubConfig, start_hub, unix_now_ms};
use tempfile::TempDir;

const SRC_WIDTH: u32 = 440;
const SRC_HEIGHT: u32 = 754;
const WATCH_WIDTH: u32 = 420;
const WATCH_HEIGHT: u32 = 720;
const WATCH_QUALITY: u32 = 68;
const FEED_INTERVAL: Duration = Duration::from_millis(16);
const MEASURE_WINDOW: Duration = Duration::from_secs(5);
const STILL_WINDOW: Duration = Duration::from_secs(2);

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    pred()
}

fn home_pub_cfg(url: &str, token: &str) -> SyncPublisherConfig {
    let mut cfg = SyncPublisherConfig::new(url, token, "dev-node-a", "node-a", "Home");
    cfg.poll_interval = Duration::from_millis(35);
    cfg.reconnect_min = Duration::from_millis(100);
    cfg
}

fn away_sub_cfg(url: &str, token: &str, db: std::path::PathBuf) -> SyncSubscriberConfig {
    let mut cfg = SyncSubscriberConfig::new(
        url,
        SyncSubscriberAuth::bearer(token),
        db,
        "dev-away",
        "Away",
        SyncDeviceRole::Full,
    );
    cfg.poll_interval = Duration::from_millis(15);
    cfg.reconnect_min = Duration::from_millis(100);
    cfg
}

fn browser_catalog(slot: Arc<FrameSlot>) -> SyncNodeCatalog {
    let handle = SyncBrowserHandle::new(slot, Arc::new(|| true), Arc::new(|_| true));
    let meta = SyncBrowserPanelMeta {
        url: "https://example.com/stream".into(),
        page_title: "Stream".into(),
        loading: false,
        viewport_width: SRC_WIDTH,
        viewport_height: SRC_HEIGHT,
        can_go_back: false,
        can_go_forward: false,
        browser_host_ref: None,
        engine: 0,
        available_engines: Vec::new(),
        viewport_control: 0,
        handoff: None,
    };
    let ws = SyncWorkspaceSummary {
        workspace_id: "ws-1".into(),
        name: "Work".into(),
        ..Default::default()
    };
    let reg = SyncPanelRegistration::new_browser("br-1", "ws-1", "Browser", meta, handle);
    SyncNodeCatalog {
        workspaces: vec![ws],
        panels: vec![reg],
        machines: Vec::new(),
        pending_restart: None,
        desktops: Vec::new(),
    }
}

fn paint_band(buf: &mut [u8], row_start: usize, band_rows: usize, color: [u8; 3]) {
    let row_bytes = (SRC_WIDTH as usize) * 3;
    let total_rows = SRC_HEIGHT as usize;
    for r in 0..band_rows {
        let row = (row_start + r) % total_rows;
        let start = row * row_bytes;
        let end = start + row_bytes;
        for px in buf[start..end].as_chunks_mut::<3>().0 {
            *px = color;
        }
    }
}

fn latest_seq(slot: &FrameSlot) -> u64 {
    slot.latest().map_or(0, |f| f.seq)
}

fn spawn_feeder(slot: Arc<FrameSlot>, active: Arc<AtomicBool>, stop: Arc<AtomicBool>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let bg = [28u8, 32, 40];
        let band_rows = 16usize;
        let mut buf = vec![0u8; (SRC_WIDTH as usize) * (SRC_HEIGHT as usize) * 3];
        for px in buf.as_chunks_mut::<3>().0 {
            *px = bg;
        }
        let mut prev_row = 0usize;
        let mut tick = 0usize;
        let mut next_tick = Instant::now();
        while !stop.load(Ordering::Acquire) {
            if active.load(Ordering::Acquire) {
                paint_band(&mut buf, prev_row, band_rows, bg);
                let row = (tick * 7) % (SRC_HEIGHT as usize);
                let color = [
                    u8::try_from((tick * 31) % 251 + 4).unwrap_or(120),
                    u8::try_from((tick * 53) % 251 + 4).unwrap_or(180),
                    u8::try_from((tick * 79) % 251 + 4).unwrap_or(220),
                ];
                paint_band(&mut buf, row, band_rows, color);
                prev_row = row;
                let _ = slot.store_rgb(SRC_WIDTH, SRC_HEIGHT, buf.clone());
                tick = tick.saturating_add(1);
            }
            next_tick += FEED_INTERVAL;
            let now = Instant::now();
            if next_tick > now {
                std::thread::sleep(next_tick - now);
            } else {
                next_tick = now;
            }
        }
    })
}

fn measure_rate(sub: &SyncSubscriber, slot: &FrameSlot, requested: u32) -> f64 {
    sub.set_browser_watches(vec![SyncBrowserWatchTarget {
        node_id: "node-a".into(),
        panel_id: "br-1".into(),
        max_width: WATCH_WIDTH,
        max_height: WATCH_HEIGHT,
        max_fps: requested,
        quality: WATCH_QUALITY,
        preferred_format: SyncBrowserFrameFormat::Jpeg as i32,
        key_frame_epoch: 0,
    }]);

    let before_warmup = latest_seq(slot);
    assert!(wait_until(Duration::from_secs(3), || {
        latest_seq(slot) >= before_warmup + 2
    }));
    std::thread::sleep(Duration::from_millis(250));

    let start = Instant::now();
    let mut last_seq = latest_seq(slot);
    let mut frames = 0u32;
    while start.elapsed() < MEASURE_WINDOW {
        let seq = latest_seq(slot);
        if seq != last_seq {
            let delta = u32::try_from(seq.saturating_sub(last_seq)).unwrap_or(u32::MAX);
            frames = frames.saturating_add(delta);
            last_seq = seq;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let elapsed = start.elapsed().as_secs_f64();
    f64::from(frames) / elapsed
}

#[test]
#[ignore = "real-time measurement; run it from the procedure sync-mirror-browser-view"]
fn browser_frame_rate_matches_watch_request_and_stays_quiet_when_still() {
    let tmp = TempDir::new().expect("tmp");
    let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    hub_cfg.flush_interval = Duration::from_millis(30);
    let hub = start_hub(&hub_cfg).expect("hub");
    let now = unix_now_ms();
    let (publisher_token, subscriber_token) = hub.with_store(|s| {
        (
            s.issue_device("dev-node-a", "Home", SyncDeviceRole::Full, "node-a", now)
                .expect("pub")
                .bearer_token,
            s.issue_device("dev-away", "Away", SyncDeviceRole::Full, "", now)
                .expect("sub")
                .bearer_token,
        )
    });

    let url = format!("ws://{}/sync", hub.local_addr());
    let pub_slot = Arc::new(FrameSlot::new());
    let mut publisher = SyncPublisher::start(home_pub_cfg(&url, &publisher_token)).expect("pub");
    publisher.set_catalog(browser_catalog(Arc::clone(&pub_slot)));

    let mut sub =
        SyncSubscriber::start(away_sub_cfg(&url, &subscriber_token, tmp.path().join("sub.sqlite"))).expect("sub");

    assert!(wait_until(Duration::from_secs(3), || {
        sub.board_summary().is_some_and(|b| {
            b.panels
                .iter()
                .any(|p| p.panel_id == "br-1" && p.browser_meta.is_some())
        })
    }));

    let (mirror_panel, mirror_handle) = BrowserPanelState::synced_mirror("m-br-1", None, SyncDeviceRole::Full);
    sub.attach_browser_mirror("node-a", "br-1", &mirror_handle);

    let feed_active = Arc::new(AtomicBool::new(true));
    let feed_stop = Arc::new(AtomicBool::new(false));
    let feeder = spawn_feeder(Arc::clone(&pub_slot), Arc::clone(&feed_active), Arc::clone(&feed_stop));

    let mut results = Vec::new();
    for requested in [10u32, 20u32] {
        let delivered = measure_rate(&sub, &mirror_panel.frame_slot, requested);
        println!("requested={requested} delivered={delivered:.1}");
        results.push((requested, delivered));
    }

    feed_active.store(false, Ordering::Release);
    std::thread::sleep(Duration::from_millis(250));
    let still_start_seq = latest_seq(&mirror_panel.frame_slot);
    std::thread::sleep(STILL_WINDOW);
    let still_end_seq = latest_seq(&mirror_panel.frame_slot);

    feed_stop.store(true, Ordering::Release);
    let _ = feeder.join();
    assert!(sub.shutdown(Duration::from_secs(2)));
    assert!(publisher.shutdown(Duration::from_secs(2)));
    drop(hub);

    for (requested, delivered) in results {
        let min_rate = 0.95 * f64::from(requested);
        let max_rate = f64::from(requested) + 1.0;
        assert!(
            delivered >= min_rate && delivered <= max_rate,
            "requested {requested} fps, delivered {delivered:.2} fps (expected {min_rate:.2}..={max_rate:.2})"
        );
    }
    assert_eq!(
        still_end_seq,
        still_start_seq,
        "expected no frames during still phase, got {}",
        still_end_seq.saturating_sub(still_start_seq)
    );
}
