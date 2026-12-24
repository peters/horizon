use std::collections::HashMap;
use std::net::TcpStream;
use std::sync::Barrier;
use std::time::Duration;

use horizon_sync_protocol::{
    DeviceRole, EnvelopePayload, PROTOCOL_VERSION, Ping, SyncEnvelope, decode_envelope, encode_envelope,
};
use tungstenite::client::client_with_config;
use tungstenite::{Message, WebSocket};

use super::*;
use crate::{HubConfig, HubHandle, build_bearer_ws_request, start_hub, unix_now_ms};

type Client = WebSocket<TcpStream>;

const DEVICES: [&str; 2] = ["dev-a", "dev-b"];
const INSTANCES: [[u8; CLIENT_INSTANCE_BYTES]; 2] = [[1; CLIENT_INSTANCE_BYTES], [2; CLIENT_INSTANCE_BYTES]];

struct Fixture {
    _tmp: tempfile::TempDir,
    hub: HubHandle,
    tokens: HashMap<&'static str, String>,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().expect("tempdir");
    let bind = "127.0.0.1:0".parse().expect("addr");
    let hub = start_hub(&HubConfig::new(bind, tmp.path().join("hub.sqlite"))).expect("start hub");
    let issue = |device| {
        let issued = hub.with_store(|s| s.issue_device(device, device, DeviceRole::Full, "", unix_now_ms()));
        (device, issued.expect("issue device").bearer_token.to_string())
    };
    let tokens = DEVICES.into_iter().map(issue).collect();
    Fixture { _tmp: tmp, hub, tokens }
}

fn send(client: &mut Client, payload: EnvelopePayload) {
    let frame = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    client.send(Message::Binary(frame.into())).expect("send");
}

/// The next payload, or `None` when the hub ended the connection.
fn receive(client: &mut Client) -> Option<EnvelopePayload> {
    loop {
        match client.read() {
            Ok(Message::Binary(frame)) => return decode_envelope(&frame).expect("decode").payload,
            Ok(Message::Close(_)) => return None,
            Ok(_) => {}
            Err(tungstenite::Error::Io(err)) if err.kind() == std::io::ErrorKind::WouldBlock => {
                panic!("the hub must send a frame or end the connection")
            }
            Err(_) => return None,
        }
    }
}

impl Fixture {
    /// The result is `None` when the hub ends the connection without a `Welcome`.
    fn connect(&self, device: &str, instance: &[u8], connect_number: u64) -> Option<Client> {
        let addr = self.hub.local_addr();
        let request = build_bearer_ws_request(&format!("ws://{addr}/sync"), &self.tokens[device]).expect("request");
        let stream = TcpStream::connect(addr).expect("connect");
        stream.set_read_timeout(Some(Duration::from_secs(5))).expect("timeout");
        let (mut client, _) = client_with_config(request, stream, None).expect("handshake");
        let hello = Hello {
            protocol_version: PROTOCOL_VERSION,
            device_id: device.into(),
            role: DeviceRole::Full as i32,
            client_instance: instance.into(),
            connect_number,
            ..Default::default()
        };
        send(&mut client, EnvelopePayload::Hello(hello));
        let welcome = receive(&mut client)?;
        assert!(matches!(welcome, EnvelopePayload::Welcome(_)));
        Some(client)
    }

    /// The numbers of the registered sessions of one run.
    fn registered(&self, device: &str, instance: &[u8]) -> Vec<u64> {
        let st = self.hub.shared().lock();
        st.sessions
            .values()
            .filter(|slot| slot.device_id == device)
            .filter_map(|slot| slot.client_run.as_ref())
            .filter(|run| run.instance == instance)
            .map(|run| run.connect_number)
            .collect()
    }
}

fn answers(client: &mut Client) -> bool {
    let ping = Ping {
        seq: 42,
        ..Default::default()
    };
    send(client, EnvelopePayload::Ping(ping));
    loop {
        match receive(client) {
            Some(EnvelopePayload::Pong(reply)) if reply.seq == 42 => return true,
            Some(_) => {}
            None => return false,
        }
    }
}

/// Reads the frames that the hub sent before it ended the connection. `receive` panics when it stays.
fn wait_for_end(client: &mut Client) {
    while receive(client).is_some() {}
}

#[test]
fn only_a_complete_claim_of_an_away_client_counts() {
    let takes_part = |len: usize, connect_number, node_id: &str| {
        let hello = Hello {
            client_instance: vec![1; len],
            connect_number,
            node_id: node_id.into(),
            ..Default::default()
        };
        ClientRun::from_hello(&hello).is_some()
    };
    assert!(takes_part(16, 1, ""));
    for len in [0, 15, 17] {
        assert!(!takes_part(len, 1, ""), "{len} bytes");
    }
    assert!(!takes_part(16, 0, ""));
    assert!(!takes_part(16, 1, "home"));
}

#[test]
fn a_new_connection_ends_only_the_older_one_of_its_run() {
    let fx = fixture();
    let [run, other_run] = INSTANCES;
    let mut old = fx.connect("dev-a", &run, 1).expect("welcome");
    let mut others = [
        fx.connect("dev-a", &other_run, 1).expect("another run of the device"),
        fx.connect("dev-b", &run, 1)
            .expect("another device with the same bytes"),
        fx.connect("dev-a", &[], 0).expect("an older client"),
        fx.connect("dev-a", &[], 0).expect("a second older client"),
        fx.connect("dev-a", &run[..15], 1)
            .expect("an instance that is too short"),
    ];

    let mut new = fx.connect("dev-a", &run, 2).expect("welcome");
    wait_for_end(&mut old);
    assert!(answers(&mut new));
    for (index, other) in others.iter_mut().enumerate() {
        assert!(answers(other), "connection {index} must stay");
    }
}

#[test]
fn a_connection_that_the_client_gave_up_gets_no_welcome() {
    let fx = fixture();
    let [run, _] = INSTANCES;
    let mut living = fx.connect("dev-a", &run, 5).expect("welcome");
    for number in [4, 5] {
        assert!(fx.connect("dev-a", &run, number).is_none(), "number {number}");
    }
    assert_eq!(fx.registered("dev-a", &run), [5]);
    assert!(answers(&mut living));
}

/// Connections of two runs of two devices reach the hub at the same time and in any order.
#[test]
fn a_run_has_at_most_one_session_after_each_welcome() {
    const NUMBERS: u64 = 6;
    let fx = fixture();
    let runs: Vec<_> = DEVICES
        .iter()
        .flat_map(|device| INSTANCES.iter().map(move |instance| (*device, instance)))
        .collect();
    for round in 0..4 {
        let numbers = round * NUMBERS + 1..=(round + 1) * NUMBERS;
        let start = Barrier::new(runs.len() * numbers.clone().count());
        let clients: Vec<_> = std::thread::scope(|scope| {
            let tries: Vec<_> = runs
                .iter()
                .flat_map(|run| numbers.clone().map(move |number| (*run, number)))
                .map(|((device, instance), number)| {
                    let (fx, start) = (&fx, &start);
                    scope.spawn(move || {
                        start.wait();
                        let client = fx.connect(device, instance, number);
                        let registered = fx.registered(device, instance);
                        assert_eq!(registered.len(), 1, "round {round}: {registered:?}");
                        client
                    })
                })
                .collect();
            tries.into_iter().map(|t| t.join().expect("client")).collect()
        });
        for (device, instance) in &runs {
            assert_eq!(fx.registered(device, *instance), [*numbers.end()], "round {round}");
        }
        drop(clients);
    }
}
