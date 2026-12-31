//! The hub writes one end line for each session that it logged as connected (`SYNC-248`).

use std::collections::BTreeMap;
use std::net::TcpStream;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use horizon_hub::{HubConfig, HubHandle, build_bearer_ws_request, start_hub};
use horizon_sync_protocol::{
    CLIENT_SOFTWARE_DESKTOP, DeviceRole, EnvelopePayload, Hello, PROTOCOL_VERSION, SyncEnvelope, encode_envelope,
};
use tracing::field::{Field, Visit};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::SubscriberExt;
use tungstenite::client::client_with_config;
use tungstenite::{Message, WebSocket};

type Client = WebSocket<TcpStream>;
type Fields = BTreeMap<String, String>;

#[derive(Default)]
struct Recorder(Fields);

impl Visit for Recorder {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0.insert(field.name().to_string(), format!("{value:?}"));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.insert(field.name().to_string(), value.to_string());
    }
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<Fields>>>);

impl<S: tracing::Subscriber> Layer<S> for Log {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: tracing_subscriber::layer::Context<'_, S>) {
        let mut recorder = Recorder::default();
        event.record(&mut recorder);
        self.0.lock().unwrap_or_else(PoisonError::into_inner).push(recorder.0);
    }
}

impl Log {
    fn lines(&self, message: &str, device_id: &str) -> Vec<Fields> {
        let has = |line: &&Fields, field: &str, value: &str| line.get(field).is_some_and(|v| v == value);
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|line| has(line, "message", message) && has(line, "device_id", device_id))
            .cloned()
            .collect()
    }

    fn end_reasons(&self, device_id: &str) -> Vec<String> {
        let lines = self.lines("sync session ended", device_id);
        lines.iter().map(|line| line["reason"].clone()).collect()
    }

    fn wait_for_ends(&self, device_id: &str, count: usize) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.end_reasons(device_id).len() < count {
            assert!(Instant::now() < deadline, "no end line for {device_id}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn connect(hub: &HubHandle, token: &str, device_id: &str, connect_number: u64) -> Client {
    let addr = hub.local_addr();
    let request = build_bearer_ws_request(&format!("ws://{addr}/sync"), token).expect("request");
    let stream = TcpStream::connect(addr).expect("connect");
    stream.set_read_timeout(Some(Duration::from_secs(5))).expect("timeout");
    let (mut client, _) = client_with_config(request, stream, None).expect("handshake");
    let hello = Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: device_id.into(),
        role: DeviceRole::Full as i32,
        client_software: CLIENT_SOFTWARE_DESKTOP.into(),
        client_version: "0.2.7+a1b2c3d".into(),
        client_instance: vec![7; 16],
        connect_number,
        ..Default::default()
    };
    let payload = Some(EnvelopePayload::Hello(hello));
    let frame = encode_envelope(&SyncEnvelope { payload }).expect("encode");
    client.send(Message::Binary(frame.into())).expect("send");
    // The first frame is the Welcome, so the session is registered.
    client.read().expect("welcome");
    client
}

#[test]
fn hub_logs_one_end_line_with_its_reason_for_each_connected_session() {
    let log = Log::default();
    tracing::subscriber::set_global_default(tracing_subscriber::registry().with(log.clone())).expect("subscriber");
    let dir = tempfile::tempdir().expect("tempdir");
    let bind = "127.0.0.1:0".parse().expect("bind");
    let hub = start_hub(&HubConfig::new(bind, dir.path().join("hub.sqlite"))).expect("start hub");
    let issue = |device_id: &str| {
        hub.with_store(|s| s.issue_device(device_id, "Away", DeviceRole::Full, "", 1))
            .expect("issue device")
            .bearer_token
            .to_string()
    };

    let token = issue("dev-replaced");
    let _older = connect(&hub, &token, "dev-replaced", 1);
    let mut newer = connect(&hub, &token, "dev-replaced", 2);
    log.wait_for_ends("dev-replaced", 1);
    newer.close(None).expect("close");
    log.wait_for_ends("dev-replaced", 2);

    let _revoked = connect(&hub, &issue("dev-revoked"), "dev-revoked", 1);
    assert!(hub.revoke_device("dev-revoked").expect("revoke"));
    log.wait_for_ends("dev-revoked", 1);

    let _open = connect(&hub, &issue("dev-stop"), "dev-stop", 1);
    assert!(hub.stop_with_timeout(Duration::from_secs(5)), "all sessions must end");

    let expected = [
        ("dev-replaced", vec!["replaced", "closed_by_peer"]),
        ("dev-revoked", vec!["access_ended"]),
        ("dev-stop", vec!["hub_stopped"]),
    ];
    for (device_id, reasons) in expected {
        assert_eq!(log.end_reasons(device_id), reasons, "{device_id}");
        let connected = log.lines("sync session connected", device_id);
        assert_eq!(
            connected.len(),
            reasons.len(),
            "one end line for each session of {device_id}"
        );
        for line in log.lines("sync session ended", device_id) {
            assert_eq!(line["client_software"], CLIENT_SOFTWARE_DESKTOP);
            assert_eq!(line["client_version"], "0.2.7+a1b2c3d");
            assert!(line["duration_ms"].parse::<u64>().expect("duration") < 60_000);
        }
    }
}
