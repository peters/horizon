//! Exercise both roles on the real settings socket without the client-side role check.
use std::io::ErrorKind;
use std::net::TcpStream;
use std::time::{Duration, Instant};

use horizon_hub::build_pairing_ws_request;
use horizon_sync_protocol::{
    CAPABILITY_HOME_SETTINGS_V1, DeviceRole, EnvelopePayload as Payload, Hello, HomeSecretStatus, HomeSettingsAction,
    HomeSettingsOutcome, HomeSettingsRequest, PROTOCOL_VERSION, SyncEnvelope, decode_and_sanitize_envelope,
    encode_envelope,
};
use tungstenite::{Error, Message, WebSocket, error::ProtocolError};

use super::{ConfigStore, Home, SecretName, wait_until};

const NAME: &str = "HOME_ONLY_EXAMPLE";
const MARKER: &[u8] = b"synthetic-home-only-never-in-a-reply";

fn send(ws: &mut WebSocket<TcpStream>, payload: Payload) {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    ws.send(Message::Binary(bytes.into())).expect("write");
}

fn receive(ws: &mut WebSocket<TcpStream>, role: DeviceRole) -> Option<Payload> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        match ws.read() {
            Ok(Message::Binary(bytes)) => {
                assert!(
                    !bytes.windows(MARKER.len()).any(|part| part == MARKER),
                    "value in a frame"
                );
                if role != DeviceRole::Full {
                    assert!(
                        !bytes.windows(NAME.len()).any(|part| part == NAME.as_bytes()),
                        "name in a limited session"
                    );
                }
                let payload = decode_and_sanitize_envelope(&bytes)
                    .expect("valid frame")
                    .payload
                    .expect("payload");
                match payload {
                    Payload::Welcome(_) | Payload::HomeSettingsReply(_) => return Some(payload),
                    Payload::Error(_) => panic!("unexpected protocol error"),
                    _ => {}
                }
            }
            Ok(Message::Close(_))
            | Err(Error::ConnectionClosed | Error::Protocol(ProtocolError::ResetWithoutClosingHandshake)) => {
                return None;
            }
            Err(Error::Io(e)) if e.kind() == ErrorKind::ConnectionReset => return None,
            Err(error) => panic!("socket read failed with {:?}", std::mem::discriminant(&error)),
            _ => {}
        }
    }
    panic!("no response or disconnect")
}

fn inspect(home: &Home, role: DeviceRole) -> WebSocket<TcpStream> {
    let url = home.service.loopback_ws_url();
    let code = home.service.create_code(role).expect("private code");
    let request = build_pairing_ws_request(&url, code.code(), "probe", "Probe").expect("request");
    let addr = url
        .strip_prefix("ws://")
        .and_then(|s| s.strip_suffix("/sync"))
        .expect("loopback");
    let socket = TcpStream::connect(addr).expect("loopback connect");
    socket.set_read_timeout(Some(Duration::from_secs(5))).expect("timeout");
    let Ok((mut ws, _)) = tungstenite::client(request, socket) else {
        panic!("private upgrade failed");
    };
    send(
        &mut ws,
        Payload::Hello(Hello {
            protocol_version: PROTOCOL_VERSION,
            device_id: "probe".into(),
            display_name: "Probe".into(),
            role: role as i32,
            capabilities: vec![CAPABILITY_HOME_SETTINGS_V1.into()],
            ..Default::default()
        }),
    );
    let Some(Payload::Welcome(welcome)) = receive(&mut ws, role) else {
        panic!("no welcome");
    };
    assert_eq!(welcome.role(), role);
    assert_eq!(
        welcome.capabilities.iter().any(|c| c == CAPABILITY_HOME_SETTINGS_V1),
        role == DeviceRole::Full
    );
    // Send the same valid request even if the server withheld the capability.
    send(
        &mut ws,
        Payload::HomeSettingsRequest(HomeSettingsRequest {
            request_id: 1,
            node_id: "home-box".into(),
            revision: 0,
            action: Some(HomeSettingsAction::Inspect(true)),
        }),
    );
    ws
}

fn seeded_home(root: &std::path::Path) -> Home {
    let mut home = Home::new(root);
    let name = SecretName::parse(NAME).expect("test name");
    home.vault.put(&name, MARKER).expect("seed on home before pairing");
    home.config.secrets.names.push(NAME.into());
    ConfigStore::resolve(&home.path)
        .save(&home.config, None)
        .expect("save names");
    home
}

#[test]
fn sync_home_settings_full_inspect_returns_metadata_only_on_the_wire() {
    let root = tempfile::tempdir().expect("private root");
    let mut home = seeded_home(root.path());
    let mut ws = inspect(&home, DeviceRole::Full);
    let mut next = None;
    wait_until("home receives inspection", || {
        next = home.service.take_settings_call();
        next.is_some()
    });
    let job = next.expect("inspection");
    let result = job.execute(&mut home.config, &home.path, &home.vault);
    job.finish(result);
    let Some(Payload::HomeSettingsReply(reply)) = receive(&mut ws, DeviceRole::Full) else {
        panic!("missing reply");
    };
    assert_eq!(reply.outcome(), HomeSettingsOutcome::Ok);
    assert_eq!(reply.request_id, 1);
    let entries = reply.snapshot.expect("metadata").secrets;
    // Keep this pattern exhaustive. A new field needs a privacy decision.
    let [HomeSecretStatus { name, present }] = entries.as_slice() else {
        panic!("expected exactly one status");
    };
    assert_eq!(name, NAME);
    assert!(*present);
}

#[test]
fn sync_home_settings_limited_inspect_is_refused_by_the_hub_itself() {
    let root = tempfile::tempdir().expect("private root");
    let home = seeded_home(root.path());
    let mut ws = inspect(&home, DeviceRole::ViewAndApprove);
    assert!(receive(&mut ws, DeviceRole::ViewAndApprove).is_none());
    assert!(home.service.take_settings_call().is_none());
}
