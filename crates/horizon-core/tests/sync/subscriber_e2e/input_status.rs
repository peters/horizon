use std::io::ErrorKind;
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::Path;

use horizon_core::sync::{SyncInputDelivery, SyncInputDispatch, SyncSubscriberCache};
use horizon_hub::{HubHandle, build_bearer_ws_request, unix_now_ms, ws_transport_config};
use horizon_sync_protocol::{
    DeviceRole, EnvelopePayload, InputOutcome, RetentionPolicy, SyncEnvelope, decode_and_sanitize_envelope,
    encode_envelope,
};
use rusqlite::Connection;
use tungstenite::{Message, WebSocket, client::client_with_config};

use super::{attach_new, ms, new_hub, pipe, start_node_command, start_sub, wait_until};

fn subscriber_token(hub: &HubHandle) -> String {
    hub.with_store(|store| store.issue_device("dev-sub", "away", DeviceRole::Full, "", unix_now_ms()))
        .expect("issue subscriber")
        .bearer_token
        .to_string()
}

fn count(db: &Connection, sql: &str) -> i64 {
    db.query_row(sql, [], |r| r.get(0)).expect("row count")
}

fn legacy_cache(path: &Path, store_id: &str, rows: i64) -> Connection {
    drop(SyncSubscriberCache::open(path, "dev-sub", RetentionPolicy::default()).expect("away cache"));
    let cache = Connection::open(path).expect("cache database");
    cache
        .execute("INSERT INTO sub_meta VALUES ('store_id', ?1)", [store_id])
        .expect("same store");
    for seq in 1..=rows {
        cache
            .execute(
                "INSERT INTO input_outbox VALUES (?1, 'dev-sub', 'home', 'shell', 0, 1, 1, NULL, '', X'00')",
                [seq],
            )
            .expect("old acknowledged row");
    }
    cache
}

/// Relay the first socket one frame at a time so the cut happens at an `InputStatus`.
struct Relay {
    away: WebSocket<TcpStream>,
    hub: WebSocket<TcpStream>,
}

impl Relay {
    fn accept(listener: &TcpListener, hub: &HubHandle, token: &str) -> Self {
        let away = tungstenite::accept(listener.accept().expect("away connection").0).expect("away upgrade");
        let addr = hub.local_addr();
        let request = build_bearer_ws_request(&format!("ws://{addr}/sync"), token).expect("hub request");
        let stream = TcpStream::connect(addr).expect("connect hub");
        let (hub, _) = client_with_config(request, stream, Some(ws_transport_config())).expect("hub upgrade");
        for socket in [&away, &hub] {
            socket.get_ref().set_read_timeout(Some(ms(2))).expect("read timeout");
            socket.get_ref().set_nodelay(true).expect("nodelay");
        }
        Self { away, hub }
    }

    /// Forward every frame that is ready in both directions. A slow runner can
    /// queue many frames between two steps, so one frame per step is too slow.
    fn step(&mut self, hold_results: bool) -> bool {
        loop {
            let mut moved = false;
            while let Some(msg) = read(&mut self.away) {
                self.hub.send(msg).expect("forward to hub");
                moved = true;
            }
            match self.step_from_hub(hold_results) {
                Some(true) => return true,
                Some(false) => moved = true,
                None => {}
            }
            if !moved {
                return false;
            }
        }
    }

    /// One frame from the hub: `Some(true)` when a held result stops the relay,
    /// `Some(false)` when a frame was forwarded, `None` when nothing was ready.
    fn step_from_hub(&mut self, hold_results: bool) -> Option<bool> {
        let msg = read(&mut self.hub)?;
        {
            if hold_results
                && let Message::Binary(bytes) = &msg
                && matches!(
                    decode_and_sanitize_envelope(bytes).expect("valid hub frame").payload,
                    Some(EnvelopePayload::InputStatus(_))
                )
            {
                return Some(true);
            }
            self.away.send(msg).expect("forward to away device");
        }
        Some(false)
    }

    fn cut(self) {
        for socket in [self.away, self.hub] {
            socket.get_ref().shutdown(Shutdown::Both).expect("cut socket");
        }
    }
}

fn read(socket: &mut WebSocket<TcpStream>) -> Option<Message> {
    match socket.read() {
        Ok(msg) => Some(msg),
        Err(tungstenite::Error::Io(err)) if matches!(err.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => None,
        Err(err) => panic!("read relay frame: {err}"),
    }
}

fn reconnect_subscriber(listener: &TcpListener, hub: &HubHandle) {
    listener.set_nonblocking(true).expect("bounded reconnect wait");
    wait_until("same subscriber reconnects", || {
        let Ok((away, _)) = listener.accept() else { return false };
        // On macOS an accepted socket inherits the non-blocking mode of the
        // listener; the relay threads need blocking reads.
        away.set_nonblocking(false).expect("blocking relay stream");
        let upstream = TcpStream::connect(hub.local_addr()).expect("reconnect to same hub");
        pipe(
            away.try_clone().expect("away stream"),
            upstream.try_clone().expect("hub stream"),
        );
        pipe(upstream, away);
        true
    });
}

#[test]
fn sync_recovers_64_lost_results_and_accepts_write_65() {
    let tmp = tempfile::tempdir().expect("test directory");
    let hub_path = tmp.path().join("hub.sqlite");
    let hub = new_hub(&hub_path);
    let hub_db = Connection::open(hub_path).expect("hub database");
    let token = subscriber_token(&hub);
    let listener = TcpListener::bind("127.0.0.1:0").expect("relay listener");
    let cache_path = tmp.path().join("away.sqlite");
    let mut sub = start_sub(
        listener.local_addr().expect("relay address"),
        (&token, false),
        &cache_path,
        DeviceRole::Full,
    );
    let mut relay = Relay::accept(&listener, &hub, &token);
    wait_until("away device online", || {
        relay.step(false);
        sub.is_online()
    });

    let mirror = attach_new(&sub, "home", "shell");
    let SyncInputDispatch::Tracked(first) = mirror.write_input_with_receipt(b"x") else {
        panic!("no receipt for the first write");
    };
    for _ in 1..64 {
        mirror.write_input(b"x");
    }
    wait_until("64 acknowledged writes before the publisher starts", || {
        relay.step(false);
        sub.input_records()
            .iter()
            .filter(|r| r.acked && r.outcome.is_none())
            .count()
            == 64
    });

    assert_eq!(sub.input_delivery(&first, "home", "shell"), SyncInputDelivery::Pending);
    let (mut publisher, mut home) = start_node_command(
        &hub,
        "home",
        "shell",
        "stty raw -echo && exec cat > received".into(),
        Some(tmp.path()),
        None,
    );
    wait_until("first result on the socket", || relay.step(true));
    let received = tmp.path().join("received");
    wait_until("64 home PTY bytes and 64 committed outcomes", || {
        std::fs::read(&received).is_ok_and(|bytes| bytes == [b'x'; 64])
            && count(
                &hub_db,
                "SELECT COUNT(*) FROM input_queue WHERE device_id='dev-sub' AND outcome=1",
            ) == 64
    });
    let confirmed_before_cut = count(&hub_db, "SELECT COUNT(*) FROM input_queue WHERE status_delivered=1");
    let cache = Connection::open(cache_path).expect("away database");
    assert_eq!(
        cache
            .execute(
                "UPDATE input_outbox SET created_at_ms=0 WHERE acked=1 AND outcome IS NULL",
                []
            )
            .expect("age acknowledged inputs past TTL"),
        64
    );
    assert!(matches!(
        mirror.write_input_with_receipt(b"!"),
        SyncInputDispatch::Refused
    ));
    assert_eq!(sub.last_input_error().as_deref(), Some("sync input outbox is full"));
    relay.cut();

    reconnect_subscriber(&listener, &hub);
    wait_until("all 64 results recovered after the cut", || {
        sub.input_records()
            .iter()
            .filter(|r| r.outcome == Some(InputOutcome::Delivered))
            .count()
            == 64
    });
    assert_eq!(confirmed_before_cut, 0);
    assert_eq!(
        sub.input_delivery(&first, "home", "shell"),
        SyncInputDelivery::Delivered
    );
    mirror.write_input(b"z");
    assert_eq!(sub.last_input_error(), None);
    let mut expected = vec![b'x'; 64];
    expected.push(b'z');
    wait_until("write 65 executes and the hub confirms all results", || {
        std::fs::read(&received).is_ok_and(|bytes| bytes == expected)
            && count(&hub_db, "SELECT COUNT(*) FROM input_queue WHERE status_delivered=1") == 65
            && sub
                .input_records()
                .iter()
                .any(|r| r.input_seq == 65 && r.outcome == Some(InputOutcome::Delivered))
    });
    assert!(sub.shutdown(ms(2_000)));
    assert!(publisher.shutdown(ms(2_000)));
    assert!(home.shutdown_with_timeout(ms(2_000)));
    assert_eq!(std::fs::read(received).expect("final PTY bytes"), expected);
}

#[test]
fn sync_same_store_reconciles_legacy_results_and_archives_only_pruned_sequences() {
    use horizon_core::Config;
    use horizon_sync_protocol::PRUNED_INPUT_STATUS_DETAIL;
    use rusqlite::params;

    let tmp = tempfile::tempdir().expect("directory");
    let hub_path = tmp.path().join("hub.sqlite");
    let hub = new_hub(&hub_path);
    let token = subscriber_token(&hub);
    let hub_db = Connection::open(hub_path).expect("hub database");
    // At watermark 261 the hub can prune sequences below 5. Sequence 2 still has pending work.
    for (seq, outcome, detail, flag) in [
        (2, 0, "", 0),
        (3, InputOutcome::TargetMissing as i32, "remote panel closed", 1),
        (261, 1, "", 1),
    ] {
        hub_db
            .execute(
                "INSERT INTO input_queue VALUES ('dev-sub', ?1, 'home', 'shell', 0, ?2, X'', ?3, ?4, ?5)",
                params![
                    seq,
                    i64::try_from(unix_now_ms() + 30_000).expect("timestamp"),
                    outcome,
                    detail,
                    flag
                ],
            )
            .expect("legacy hub row");
    }
    let cache_path = tmp.path().join("away.sqlite");
    let cache = legacy_cache(&cache_path, hub.store_id(), 5);
    cache
        .execute(
            "UPDATE input_outbox SET outcome=0, input_proto=NULL WHERE input_seq=4",
            [],
        )
        .expect("legacy unspecified outcome");
    let mut sub = start_sub(hub.local_addr(), (&token, false), &cache_path, DeviceRole::Full);
    wait_until("pruned result and retained failure", || {
        let rows = sub.input_records();
        super::status_of(&rows, 1) == Some(InputOutcome::Unspecified)
            && super::status_of(&rows, 3) == Some(InputOutcome::TargetMissing)
            && super::status_of(&rows, 4) == Some(InputOutcome::Unspecified)
    });
    let rows = sub.input_records();
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[0].detail, PRUNED_INPUT_STATUS_DETAIL);
    assert_eq!(rows[2].detail, "remote panel closed");
    assert!(rows[1].acked && rows[1].outcome.is_none());
    assert!(rows[4].acked && rows[4].outcome.is_none());
    let notice =
        Config::collect_input_failure_notice(None, &mut None, &rows[..1], &mut std::collections::HashSet::new());
    assert_eq!(notice.as_deref(), Some("Sync input to home has an unknown outcome"));
    assert!(sub.shutdown(ms(2_000)));
    assert_eq!(
        count(&cache, "SELECT COUNT(*) FROM input_outbox WHERE outcome IS NULL"),
        2
    );
    assert_eq!(
        count(
            &cache,
            "SELECT COUNT(*) FROM input_outbox WHERE outcome IS NOT NULL AND input_proto IS NULL"
        ),
        3
    );
}

#[test]
fn sync_old_hub_watermark_without_reconciliation_keeps_the_acknowledged_slot() {
    use horizon_sync_protocol::{InputStatus, PROTOCOL_VERSION, PRUNED_INPUT_STATUS_DETAIL, Ping, Welcome};

    let tmp = tempfile::tempdir().expect("directory");
    let path = tmp.path().join("away.sqlite");
    let cache = legacy_cache(&path, "original-store", 1);
    let listener = TcpListener::bind("127.0.0.1:0").expect("legacy hub listener");
    let mut sub = start_sub(
        listener.local_addr().expect("hub address"),
        ("fixture-bearer-123456", false),
        &path,
        DeviceRole::Full,
    );
    let mut ws = tungstenite::accept(listener.accept().expect("subscriber connection").0).expect("upgrade");
    ws.get_ref().set_read_timeout(Some(ms(40))).expect("timeout");
    assert!(matches!(ws.read().expect("Hello"), Message::Binary(_)));
    let ping = Ping {
        seq: 7,
        sent_at_ms: 43,
        node_health: None,
    };
    for payload in [
        EnvelopePayload::Welcome(Welcome {
            protocol_version: PROTOCOL_VERSION,
            store_id: "original-store".into(),
            role: DeviceRole::Full as i32,
            acked_input_seq: 300,
            ..Default::default()
        }),
        EnvelopePayload::InputStatus(InputStatus {
            device_id: "dev-sub".into(),
            input_seq: 1,
            detail: PRUNED_INPUT_STATUS_DETAIL.into(),
            ..Default::default()
        }),
        EnvelopePayload::Ping(ping),
    ] {
        let frame = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode frame");
        ws.send(Message::Binary(frame.into())).expect("send frame");
    }
    wait_until("subscriber processed the legacy hub frames", || {
        let Some(Message::Binary(bytes)) = read(&mut ws) else {
            return false;
        };
        match decode_and_sanitize_envelope(&bytes).expect("subscriber frame").payload {
            Some(EnvelopePayload::InputStatus(_) | EnvelopePayload::ClientInput(_)) => {
                panic!("unexpected query or input replay")
            }
            Some(EnvelopePayload::Pong(p)) => p.seq == ping.seq && p.sent_at_ms == ping.sent_at_ms,
            _ => false,
        }
    });
    assert_eq!(sub.input_records().len(), 1);
    assert!(sub.input_records()[0].outcome.is_none());
    assert_eq!(
        count(
            &cache,
            "SELECT COUNT(*) FROM input_outbox WHERE acked=1 AND outcome IS NULL"
        ),
        1
    );
    assert!(sub.shutdown(ms(2_000)));
}
