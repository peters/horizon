use horizon_sync_protocol::{
    CAPABILITY_DIRECT_DESKTOP_V1, CAPABILITY_DIRECT_DESKTOP_VIEWERS_V1, ClientInput, ClientInputPayload,
    DIRECT_DESKTOP_LEASE, DIRECT_DESKTOP_RENEW_INTERVAL, DeviceAction, DeviceActionKind, DeviceKeyAction,
    DevicePanelMeta, DirectDesktopOperation as Operation, DirectDesktopOutcome as Outcome, DirectDesktopReply as Reply,
    DirectDesktopRequest as Request, MAX_DIRECT_DESKTOP_VIEWERS,
};

use super::*;
use crate::device::direct::{published, reply, request, sweep};
use crate::server::{disconnect_device_sessions, dispatch_pending_inputs_to_node};
use crate::session::{SessionEnd, release_session, take_over_node};

const RETIRED: &str = "desktop-stream-0aef348b-2395-4513-bab8-c987123456ef";
const PANEL: &str = "desktop-direct-0aef348b-2395-4513-bab8-c987123456ef";
const HOME: u64 = CLIENT + 1;
const OTHER: u64 = CLIENT + 2;
const VIEWER_ID: u64 = 79;

fn add_session(st: &mut HubState, id: u64, device: &str, node: Option<&str>) {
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

fn source(st: &mut HubState, control: bool) {
    published(
        st,
        HOME,
        &[PanelSummary {
            kind: PanelKind::Device as i32,
            device_meta: Some(DevicePanelMeta {
                connected: true,
                desktop_control: control,
                view_only: !control,
                ..Default::default()
            }),
            ..panel_summary(PANEL)
        }],
    );
}

fn desktop() -> Fixture {
    let fixture = fixture();
    fixture.state(|st| {
        st.sessions
            .get_mut(&CLIENT)
            .expect("viewer")
            .capabilities
            .insert(CAPABILITY_DIRECT_DESKTOP_V1.into());
        add_session(st, HOME, "publisher", Some(NODE));
        add_session(st, OTHER, "other", None);
        source(st, true);
    });
    fixture
}

fn operation(op: Operation) -> Request {
    Request {
        node_id: NODE.into(),
        panel_id: PANEL.into(),
        request_id: VIEWER_ID,
        operation: op as i32,
        proof_sha256: if op == Operation::Open { vec![1; 32] } else { Vec::new() },
        control: op == Operation::Open,
        viewer_name: String::new(),
    }
}

fn response(id: u64, outcome: Outcome) -> Reply {
    let mut msg = Reply {
        node_id: NODE.into(),
        panel_id: PANEL.into(),
        request_id: id,
        outcome: outcome as i32,
        ..Default::default()
    };
    if outcome == Outcome::Ready {
        msg.ipv4 = "100.64.0.2".into();
        msg.certificate_sha256 = vec![2; 32];
        msg.control = true;
    }
    msg
}

fn drain(f: &Fixture, cid: u64) -> Vec<EnvelopePayload> {
    collect_outbound_step(f.hub.shared(), cid)
        .expect("step")
        .into_iter()
        .filter_map(|e| e.payload)
        .collect()
}

fn forwarded(f: &Fixture, op: Operation) -> u64 {
    let step = drain(f, HOME);
    let [EnvelopePayload::DirectDesktopRequest(r)] = step.as_slice() else {
        panic!("expected one request")
    };
    assert_eq!(r.operation(), op);
    r.request_id
}

fn received(f: &Fixture, cid: u64, outcome: Outcome) {
    let step = drain(f, cid);
    let [EnvelopePayload::DirectDesktopReply(r)] = step.as_slice() else {
        panic!("expected one reply")
    };
    assert_eq!(*r, response(VIEWER_ID, outcome));
}

fn start(f: &Fixture, now: Instant) -> u64 {
    f.state(|st| assert!(request(st, CLIENT, operation(Operation::Open), now)));
    let id = forwarded(f, Operation::Open);
    assert_ne!(id, 0);
    assert_ne!(id, VIEWER_ID);
    id
}

#[test]
fn sync_direct_desktop_binds_both_connections_and_requires_a_renewal_reply() {
    let f = desktop();
    let now = Instant::now();
    let id = start(&f, now);
    f.state(|st| {
        assert!(!reply(st, OTHER, response(id, Outcome::Ready), now));
        assert!(reply(st, HOME, response(id + 1, Outcome::Ready), now));
    });
    assert!(f.step().is_empty());
    assert!(drain(&f, HOME).is_empty());
    f.state(|st| assert!(reply(st, HOME, response(id, Outcome::Ready), now)));
    received(&f, CLIENT, Outcome::Ready);
    let renew = now + DIRECT_DESKTOP_RENEW_INTERVAL;
    f.state(|st| {
        assert!(request(st, OTHER, operation(Operation::Close), renew));
        assert!(request(st, CLIENT, operation(Operation::Renew), renew));
        assert!(request(st, CLIENT, operation(Operation::Renew), renew));
    });
    received(&f, OTHER, Outcome::Unavailable);
    assert_eq!(forwarded(&f, Operation::Renew), id);
    f.state(|st| assert!(reply(st, HOME, response(id, Outcome::Renewed), renew)));
    received(&f, CLIENT, Outcome::Renewed);
    f.state(|st| {
        sweep(st, now + DIRECT_DESKTOP_LEASE);
        assert!(request(
            st,
            CLIENT,
            operation(Operation::Renew),
            now + DIRECT_DESKTOP_LEASE
        ));
    });
    assert_eq!(forwarded(&f, Operation::Renew), id);
    f.state(|st| sweep(st, renew + DIRECT_DESKTOP_LEASE));
    assert_eq!(forwarded(&f, Operation::Close), id);
    received(&f, CLIENT, Outcome::Closed);
}

#[test]
fn sync_direct_desktop_drops_queued_grants_after_revoke_close_or_replacement() {
    for reason in 0..5 {
        let f = desktop();
        let now = Instant::now();
        let id = start(&f, now);
        f.state(|st| {
            assert!(reply(st, HOME, response(id, Outcome::Ready), now));
            match reason {
                0 => source(st, false),
                1 => published(st, HOME, &[]),
                2 => assert!(take_over_node(st, NODE, HOME + 20)),
                3 => assert!(request(st, CLIENT, operation(Operation::Close), now)),
                _ => disconnect_device_sessions(st, f.hub.shared(), "publisher"),
            }
        });
        received(&f, CLIENT, Outcome::Closed);
        if matches!(reason, 0 | 1 | 3) {
            assert_eq!(forwarded(&f, Operation::Close), id);
            f.state(|st| assert!(reply(st, HOME, response(id, Outcome::Ready), now)));
            assert!(f.step().is_empty());
        }
    }
}

#[test]
fn sync_direct_desktop_stale_open_cannot_escape_after_viewer_disconnect_or_timeout() {
    for reason in 0..3 {
        let f = desktop();
        f.state(|st| {
            let now = Instant::now();
            assert!(request(st, CLIENT, operation(Operation::Open), now));
            match reason {
                0 => assert!(release_session(st, CLIENT, SessionEnd::ConnectionLost, 2_000)),
                1 => {
                    let viewer = st.sessions[&CLIENT].device_id.clone();
                    disconnect_device_sessions(st, f.hub.shared(), &viewer);
                }
                _ => sweep(st, now + DIRECT_DESKTOP_LEASE),
            }
        });
        assert_ne!(forwarded(&f, Operation::Close), 0);
    }
}

#[test]
fn sync_direct_desktop_needs_a_live_source_negotiated_capability_and_full_access_for_control() {
    let f = desktop();
    let now = Instant::now();
    f.state(|st| {
        st.sessions.get_mut(&CLIENT).expect("viewer").role = DeviceRole::ViewAndApprove;
        assert!(request(st, CLIENT, operation(Operation::Open), now));
    });
    received(&f, CLIENT, Outcome::Unavailable);
    assert!(drain(&f, HOME).is_empty());
    f.state(|st| {
        let view = Request {
            control: false,
            request_id: VIEWER_ID + 1,
            ..operation(Operation::Open)
        };
        assert!(request(st, CLIENT, view.clone(), now));
        assert!(!request(st, CLIENT, view, now));
    });
    let id = forwarded(&f, Operation::Open);
    f.state(|st| assert!(reply(st, HOME, response(id, Outcome::Ready), now)));
    assert_eq!(
        f.step(),
        vec![EnvelopePayload::DirectDesktopReply(response(
            VIEWER_ID + 1,
            Outcome::Unavailable
        ))]
    );
    assert_eq!(forwarded(&f, Operation::Close), id);
    f.state(|st| {
        source(st, false);
        assert!(request(st, OTHER, operation(Operation::Open), now));
        st.sessions.get_mut(&CLIENT).expect("viewer").capabilities.clear();
        assert!(!request(st, CLIENT, operation(Operation::Open), now));
    });
    received(&f, OTHER, Outcome::Unavailable);
    assert!(drain(&f, HOME).is_empty());
}

#[test]
fn sync_direct_desktop_limits_opens_and_retries_close_on_a_full_queue() {
    let f = desktop();
    let now = Instant::now();
    f.state(|st| {
        published(st, HOME, &[]);
        for request_id in 1..=8 {
            assert!(request(
                st,
                CLIENT,
                Request {
                    request_id,
                    ..operation(Operation::Open)
                },
                now
            ));
        }
        source(st, true);
        assert!(request(st, CLIENT, operation(Operation::Open), now));
    });
    assert!(drain(&f, HOME).is_empty());
    assert_eq!(f.step().len(), 8);
    received(&f, CLIENT, Outcome::Unavailable);
    let later = now + DIRECT_DESKTOP_LEASE;
    f.state(|st| {
        assert!(request(
            st,
            CLIENT,
            Request {
                request_id: VIEWER_ID + 1,
                ..operation(Operation::Open)
            },
            later
        ));
    });
    let id = forwarded(&f, Operation::Open);
    f.state(|st| {
        let publisher = st.sessions.get_mut(&HOME).expect("publisher");
        while !publisher.is_control_queue_full() {
            publisher.push_control(pong(1));
        }
        published(st, HOME, &[]);
    });
    let steps = std::iter::from_fn(|| Some(drain(&f, HOME)).filter(|v| !v.is_empty()))
        .flatten()
        .collect::<Vec<_>>();
    assert_eq!(steps.len(), MAX_CONTROL_QUEUE + 1);
    assert!(matches!(steps.last(), Some(EnvelopePayload::DirectDesktopRequest(r))
        if r.operation() == Operation::Close && r.request_id == id));
}

#[test]
fn sync_direct_desktop_upgrade_refuses_queued_desktop_actions_and_preserves_ordinary_input() {
    let f = desktop();
    f.state(|st| {
        let now = crate::unix_now_ms();
        // Seed the durable queue as it could exist before the change to input validation.
        for (input_seq, target) in [(1, RETIRED), (2, PANEL), (3, PANELS[0])] {
            let input = ClientInput {
                device_id: "dev-away".into(),
                input_seq,
                target_node_id: NODE.into(),
                target_panel_id: target.into(),
                payload: Some(ClientInputPayload::DeviceAction(DeviceAction {
                    action: Some(DeviceActionKind::Key(DeviceKeyAction { keysym: 32, down: true })),
                })),
                ..Default::default()
            };
            let (_, status) = st
                .store
                .enqueue_client_input(DeviceRole::Full, &input, now)
                .expect("old row");
            assert!(status.is_none());
        }
        dispatch_pending_inputs_to_node(st, NODE, now);
        let pending = st.store.pending_inputs_for_node(NODE, now).expect("remaining input");
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].target_panel_id, PANELS[0]);
        let refused: i64 = st
            .store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM input_queue WHERE outcome = ?1",
                [InputOutcome::Refused as i32],
                |row| row.get(0),
            )
            .expect("refusals");
        assert_eq!(refused, 2);
    });
    let sent: Vec<_> = drain(&f, HOME)
        .into_iter()
        .filter_map(|msg| match msg {
            EnvelopePayload::ClientInput(input) => Some(input.input_seq),
            _ => None,
        })
        .collect();
    assert_eq!(sent, [3]);
}

fn named(id: u64, outcome: Outcome, names: &[&str]) -> Vec<EnvelopePayload> {
    vec![EnvelopePayload::DirectDesktopReply(Reply {
        viewer_names: names.iter().map(|&name| name.into()).collect(),
        ..response(id, outcome)
    })]
}

#[test]
fn sync_direct_desktop_several_devices_view_at_the_same_time_and_see_who_is_connected() {
    let f = desktop();
    let now = Instant::now();
    f.state(|st| {
        for (id, name) in [(CLIENT, "Laptop"), (OTHER, "Phone"), (HOME, "Home")] {
            let slot = st.sessions.get_mut(&id).expect("session");
            slot.display_name = name.into();
            slot.capabilities.insert(CAPABILITY_DIRECT_DESKTOP_VIEWERS_V1.into());
        }
    });
    let ask = |cid, name: &str| {
        // A device cannot choose the name that the Home sees.
        let open = Request {
            viewer_name: "Somebody else".into(),
            ..operation(Operation::Open)
        };
        f.state(|st| assert!(request(st, cid, open, now)));
        let step = drain(&f, HOME);
        let [EnvelopePayload::DirectDesktopRequest(open)] = step.as_slice() else {
            panic!("expected one request")
        };
        assert_eq!(open.viewer_name, name);
        open.request_id
    };
    let laptop = ask(CLIENT, "Laptop");
    let phone = ask(OTHER, "Phone");
    let answer = |id, outcome, home_views, at| {
        let msg = Reply {
            viewer_names: vec!["Not from the hub".into()],
            home_views,
            ..response(id, outcome)
        };
        f.state(|st| assert!(reply(st, HOME, msg, at)));
    };
    answer(laptop, Outcome::Ready, false, now);
    assert_eq!(f.step(), named(VIEWER_ID, Outcome::Ready, &[]));
    answer(phone, Outcome::Ready, true, now);
    assert_eq!(drain(&f, OTHER), named(VIEWER_ID, Outcome::Ready, &["Laptop", "Home"]));

    let renew = now + DIRECT_DESKTOP_RENEW_INTERVAL;
    f.state(|st| assert!(request(st, CLIENT, operation(Operation::Renew), renew)));
    assert_eq!(forwarded(&f, Operation::Renew), laptop);
    answer(laptop, Outcome::Renewed, false, renew);
    assert_eq!(f.step(), named(VIEWER_ID, Outcome::Renewed, &["Phone"]));

    // One end does not touch the other grant, and a device holds one grant for each desktop.
    f.state(|st| {
        let again = Request {
            request_id: VIEWER_ID + 1,
            ..operation(Operation::Open)
        };
        assert!(request(st, CLIENT, again, renew));
        assert!(request(st, OTHER, operation(Operation::Close), renew));
    });
    assert_eq!(f.step(), named(VIEWER_ID + 1, Outcome::Unavailable, &["Phone"]));
    received(&f, OTHER, Outcome::Closed);
    assert_eq!(forwarded(&f, Operation::Close), phone);
    let later = renew + DIRECT_DESKTOP_RENEW_INTERVAL;
    f.state(|st| assert!(request(st, CLIENT, operation(Operation::Renew), later)));
    assert_eq!(forwarded(&f, Operation::Renew), laptop);
}

#[test]
fn sync_direct_desktop_a_refusal_from_an_older_helper_names_the_connected_device() {
    let f = desktop();
    let now = Instant::now();
    f.state(|st| {
        for id in [CLIENT, OTHER] {
            let slot = st.sessions.get_mut(&id).expect("session");
            slot.capabilities.insert(CAPABILITY_DIRECT_DESKTOP_VIEWERS_V1.into());
        }
        st.sessions.get_mut(&CLIENT).expect("viewer").display_name = "Laptop".into();
    });
    let first = start(&f, now);
    f.state(|st| {
        assert!(reply(st, HOME, response(first, Outcome::Ready), now));
        assert!(request(st, OTHER, operation(Operation::Open), now));
    });
    let second = forwarded(&f, Operation::Open);
    f.state(|st| assert!(reply(st, HOME, response(second, Outcome::Unavailable), now)));
    assert_eq!(drain(&f, OTHER), named(VIEWER_ID, Outcome::Unavailable, &["Laptop"]));
    assert_eq!(f.step(), named(VIEWER_ID, Outcome::Ready, &[]));
}

#[test]
fn sync_direct_desktop_an_older_device_gets_no_names_and_the_number_of_viewers_has_a_limit() {
    let f = desktop();
    let now = Instant::now();
    let first = start(&f, now);
    f.state(|st| {
        assert!(reply(st, HOME, response(first, Outcome::Ready), now));
        for extra in 1..=u64::try_from(MAX_DIRECT_DESKTOP_VIEWERS).expect("small") {
            let id = OTHER + extra;
            add_session(st, id, &format!("viewer-{extra}"), None);
            assert!(request(st, id, operation(Operation::Open), now));
        }
    });
    received(&f, CLIENT, Outcome::Ready);
    let mut opens = 0;
    while !drain(&f, HOME).is_empty() {
        opens += 1;
    }
    assert!(opens > 0);
    let last = OTHER + u64::try_from(MAX_DIRECT_DESKTOP_VIEWERS).expect("small");
    received(&f, last, Outcome::Unavailable);
    assert!(drain(&f, last - 1).is_empty());
}
