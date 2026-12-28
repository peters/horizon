use horizon_sync_protocol::{DevicePanelMeta, Ping};

use super::*;
use crate::server::disconnect_device_sessions;
use crate::session::{dispatch_payload, release_session};

const PANEL: &str = "desktop-stream-0aef348b-2395-4513-bab8-c987123456ef";
const HOME: u64 = CLIENT + 1;
const SECOND: u64 = CLIENT + 2;

pub(super) fn add_session(st: &mut HubState, id: u64, device: &str, node: Option<&str>) {
    let viewer = &st.sessions[&CLIENT];
    let auth = AuthenticatedDevice {
        info: DeviceInfo {
            device_id: device.into(),
            display_name: device.into(),
            role: DeviceRole::Full,
            node_id: node.unwrap_or_default().into(),
            created_at_ms: 1,
            revoked_at_ms: None,
            last_seen_ms: 1,
        },
        token_sha256: [0; 32],
    };
    let slot = SessionSlot::new(
        &auth,
        device.into(),
        node.map(str::to_owned),
        viewer.capabilities.clone(),
        SessionClientInfo::unknown(),
        Arc::new(AtomicBool::new(false)),
        Arc::clone(&viewer.waker),
    );
    st.sessions.insert(id, slot);
    if let Some(node) = node {
        st.active_node_conn.insert(node.into(), id);
    }
}

fn send(st: &mut HubState, payload: EnvelopePayload) {
    assert!(dispatch_payload(
        st,
        HOME,
        "dev-home",
        DeviceRole::Full,
        Some(NODE),
        payload,
        2_000
    ));
}

fn publish(st: &mut HubState, rev: u64, connected: Option<bool>) {
    let desktop = PanelSummary {
        kind: PanelKind::Device as i32,
        device_meta: connected.map(|connected| DevicePanelMeta {
            connected,
            view_only: true,
            ..Default::default()
        }),
        ..panel_summary(PANEL)
    };
    send(
        st,
        EnvelopePayload::NodePublish(NodePublish {
            node_id: NODE.into(),
            catalog_rev: rev,
            panels: vec![desktop, panel_summary("p-1")],
            ..Default::default()
        }),
    );
}

fn desktop() -> Fixture {
    let client = fixture();
    client.state(|st| {
        add_session(st, HOME, "dev-home", Some(NODE));
        publish(st, 2, Some(true));
    });
    client
}

fn watch(st: &mut HubState, id: u64, format: DeviceFrameFormat) {
    let targets = vec![DeviceWatchTarget {
        node_id: NODE.into(),
        panel_id: PANEL.into(),
        preferred_format: format as i32,
        ..Default::default()
    }];
    apply_device_watch(st, id, DeviceWatch { targets }, Instant::now());
}

fn clear(st: &mut HubState) {
    apply_device_watch(st, CLIENT, DeviceWatch::default(), Instant::now());
}

fn resume_ping(st: &HubState) -> Ping {
    let mut queue = st.sessions[&HOME].control_queue.iter().rev();
    let Some(EnvelopePayload::Ping(ping)) = queue.next().and_then(|e| e.payload.as_ref()) else {
        panic!("publisher needs a pause receipt");
    };
    assert!(matches!(queue.next().and_then(|e| e.payload.as_ref()),
        Some(EnvelopePayload::DeviceWatchDemand(d)) if d.active_watchers == 0 && d.panel_id == PANEL));
    *ping
}

fn reply(ping: &Ping) -> EnvelopePayload {
    EnvelopePayload::Pong(Pong {
        seq: ping.seq,
        sent_at_ms: ping.sent_at_ms,
        node_health: Vec::new(),
    })
}

#[test]
fn sync_attended_desktop_last_watch_discards_cached_and_in_flight_jpegs() {
    let client = desktop();
    client.state(|st| {
        send(st, EnvelopePayload::DeviceFrame(device_jpeg_frame(PANEL, 1)));
        assert_eq!(st.device_frames.total_bytes(), 0);
        watch(st, CLIENT, DeviceFrameFormat::Jpeg);
        send(st, EnvelopePayload::DeviceFrame(device_jpeg_frame(PANEL, 2)));
        send(st, EnvelopePayload::DeviceFrame(device_jpeg_frame("p-1", 1)));
        assert_eq!(st.device_frames.len(), 2);
        clear(st);
        assert_eq!(st.device_frames.total_bytes(), 64, "ordinary device remains cached");
        send(st, EnvelopePayload::DeviceFrame(device_jpeg_frame(PANEL, 3)));
        watch(st, CLIENT, DeviceFrameFormat::Jpeg);
        let receipt = resume_ping(st);
        send(st, EnvelopePayload::DeviceFrame(device_jpeg_frame(PANEL, 4)));
        send(
            st,
            reply(&Ping {
                seq: receipt.seq ^ 1,
                ..receipt
            }),
        );
        send(st, EnvelopePayload::DeviceFrame(device_jpeg_frame(PANEL, 5)));
        assert_eq!(st.device_frames.len(), 1);
        assert_eq!(resume_ping(st), receipt);
        send(st, reply(&receipt));
        assert!(
            matches!(st.sessions[&HOME].control_queue.back().and_then(|env| env.payload.as_ref()),
            Some(EnvelopePayload::DeviceWatchDemand(d)) if d.active_watchers == 1)
        );
        send(st, EnvelopePayload::DeviceFrame(device_jpeg_frame(PANEL, 6)));
    });
    assert!(
        client
            .step()
            .iter()
            .any(|payload| matches!(payload, EnvelopePayload::DeviceFrame(f)
        if f.panel_id == PANEL && f.frame_rev == 6))
    );
}

#[test]
fn sync_attended_desktop_video_survives_one_watcher_leaving_and_stops_on_final_revoke() {
    let client = desktop();
    client.state(|st| {
        add_session(st, SECOND, "other", None);
        watch(st, CLIENT, DeviceFrameFormat::H264);
        watch(st, SECOND, DeviceFrameFormat::H264);
        for rev in 1..=2 {
            send(
                st,
                EnvelopePayload::DeviceFrame(DeviceFrame {
                    format: DeviceFrameFormat::H264 as i32,
                    data: video_data(rev == 1),
                    key_frame: rev == 1,
                    stream_id: 1,
                    ..device_jpeg_frame(PANEL, rev)
                }),
            );
        }
        assert_eq!(st.device_frames.total_bytes(), 128);
        assert!(release_session(st, SECOND, 2_001));
        assert_eq!(st.device_frames.total_bytes(), 128);
        disconnect_device_sessions(st, client.hub.shared(), "dev-away");
        assert_eq!(st.device_frames.total_bytes(), 0);
        assert!(!st.device_demands.contains_key(&key(PANEL)));
        assert!(release_session(st, CLIENT, 2_002));
        assert_eq!(st.device_frames.total_bytes(), 0);
    });
}

#[test]
fn sync_attended_desktop_requires_live_metadata_and_a_current_publisher() {
    let client = desktop();
    client.state(|st| {
        watch(st, CLIENT, DeviceFrameFormat::Jpeg);
        for (rev, connected) in [(3, Some(false)), (5, None)] {
            send(st, EnvelopePayload::DeviceFrame(device_jpeg_frame(PANEL, rev)));
            assert_eq!(st.device_frames.len(), 1);
            publish(st, rev, connected);
            send(st, EnvelopePayload::DeviceFrame(device_jpeg_frame(PANEL, rev + 1)));
            assert_eq!(st.device_frames.len(), 0);
            publish(st, rev + 1, Some(true));
        }
        send(st, EnvelopePayload::DeviceFrame(device_jpeg_frame(PANEL, 7)));
        assert_eq!(st.device_frames.len(), 1);
        disconnect_device_sessions(st, client.hub.shared(), "dev-home");
        assert_eq!(st.device_frames.len(), 0);
        assert!(!st.device_demands.contains_key(&key(PANEL)));
    });
}

#[test]
fn sync_attended_desktop_retries_a_pause_when_the_control_queue_is_full() {
    let client = desktop();
    client.state(|st| {
        watch(st, CLIENT, DeviceFrameFormat::Jpeg);
        let home = st.sessions.get_mut(&HOME).expect("home");
        while home.try_push_control(pong(1)) {}
        clear(st);
        watch(st, CLIENT, DeviceFrameFormat::Jpeg);
        clear(st);
        watch(st, CLIENT, DeviceFrameFormat::Jpeg);
        send(st, EnvelopePayload::DeviceFrame(device_jpeg_frame(PANEL, 1)));
        assert_eq!(st.device_frames.len(), 0);
    });
    collect_outbound_step(client.hub.shared(), HOME).expect("make space");
    client.state(|st| {
        let ping = resume_ping(st);
        send(st, reply(&ping));
        send(st, EnvelopePayload::DeviceFrame(device_jpeg_frame(PANEL, 2)));
        assert_eq!(st.device_frames.len(), 1);
    });
}
