use horizon_sync_protocol::{
    BrowserFrame, BrowserFrameAck, BrowserFrameFormat, BrowserWatch, BrowserWatchDemand, BrowserWatchTarget,
    ClientInput, ClientInputPayload, DeviceAction, DeviceActionKind, DeviceFrame, DeviceFrameAck, DeviceFrameFormat,
    DeviceKeyAction, DeviceWatch, DeviceWatchDemand, DeviceWatchTarget, DirectDesktopOperation as Operation,
    DirectDesktopOutcome as Outcome, DirectDesktopReply as Reply, DirectDesktopRequest as Request,
    EnvelopePayload as Payload, MAX_DIRECT_DESKTOP_VIEWERS, SyncEnvelope, decode_and_sanitize_envelope,
    encode_envelope, is_attended_desktop_id, is_conversation_desktop_id, is_desktop_stream_panel, is_direct_desktop_id,
    is_direct_desktop_ipv4,
};

const RETIRED: &str = "desktop-stream-0aef348b-2395-4513-bab8-c987123456ef";
const PANEL: &str = "desktop-direct-0aef348b-2395-4513-bab8-c987123456ef";

fn clean(payload: Payload) -> Option<Payload> {
    let wire = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    decode_and_sanitize_envelope(&wire).ok()?.payload
}

fn valid(payload: Payload) {
    assert_eq!(clean(payload.clone()), Some(payload));
}

#[test]
fn sync_direct_desktop_ids_and_numeric_addresses_are_strict() {
    assert!(is_direct_desktop_id(PANEL));
    assert!(is_conversation_desktop_id(PANEL));
    assert!(is_conversation_desktop_id(RETIRED));
    assert!(!is_conversation_desktop_id("desktop-stream-screen"));
    assert!(is_desktop_stream_panel(PANEL));
    assert!(!is_attended_desktop_id(PANEL));
    for id in [
        "desktop-stream-screen",
        RETIRED,
        "desktop-direct-0AEF348B-2395-4513-BAB8-C987123456EF",
        "desktop-direct-",
        &PANEL[1..],
    ] {
        assert!(!is_direct_desktop_id(id));
    }
    for good in ["100.64.0.1", "100.127.255.254", "100.115.94.0", "100.100.1.1"] {
        assert!(is_direct_desktop_ipv4(good.parse().expect("test IPv4")));
    }
    for address in [
        "100.63.255.255",
        "100.128.0.0",
        "100.64.0.0",
        "100.127.255.255",
        "100.100.0.1",
        "100.100.100.100",
        "100.115.92.0",
        "100.115.93.255",
        "127.0.0.1",
        "0.0.0.0",
        "192.168.0.1",
    ] {
        assert!(
            !is_direct_desktop_ipv4(address.parse().expect("test IPv4")),
            "{address}"
        );
    }
}

#[test]
fn sync_direct_desktop_request_limits_proof_digest_and_role_to_open() {
    let open = Request {
        node_id: "node".into(),
        panel_id: PANEL.into(),
        request_id: 7,
        operation: Operation::Open as i32,
        control: true,
        proof_sha256: vec![42; 32],
        viewer_name: String::new(),
    };
    valid(Payload::DirectDesktopRequest(open.clone()));
    valid(Payload::DirectDesktopRequest(Request {
        viewer_name: "Laptop".into(),
        ..open.clone()
    }));
    for invalid in [
        Request {
            node_id: String::new(),
            ..open.clone()
        },
        Request {
            panel_id: RETIRED.into(),
            ..open.clone()
        },
        Request {
            panel_id: "other".into(),
            ..open.clone()
        },
        Request {
            request_id: 0,
            ..open.clone()
        },
        Request {
            operation: 0,
            ..open.clone()
        },
        Request {
            operation: 8,
            ..open.clone()
        },
        Request {
            proof_sha256: vec![1; 31],
            ..open.clone()
        },
        Request {
            proof_sha256: vec![1; 33],
            ..open.clone()
        },
    ] {
        assert!(clean(Payload::DirectDesktopRequest(invalid)).is_none());
    }
    for op in [Operation::Renew, Operation::Close] {
        let mut later = Request {
            operation: op as i32,
            control: false,
            ..open.clone()
        };
        assert!(clean(Payload::DirectDesktopRequest(later.clone())).is_none());
        later.proof_sha256.clear();
        valid(Payload::DirectDesktopRequest(later.clone()));
        for (control, name) in [(true, ""), (false, "Laptop")] {
            assert!(
                clean(Payload::DirectDesktopRequest(Request {
                    control,
                    viewer_name: name.into(),
                    ..later.clone()
                }))
                .is_none()
            );
        }
    }
}

#[test]
fn sync_direct_desktop_only_ready_can_carry_a_pinned_endpoint() {
    let ready = Reply {
        node_id: "node".into(),
        panel_id: PANEL.into(),
        request_id: 3,
        outcome: Outcome::Ready as i32,
        ipv4: "100.64.0.2".into(),
        certificate_sha256: vec![1; 32],
        control: true,
        viewer_names: vec!["Laptop".into()],
        home_views: true,
    };
    valid(Payload::DirectDesktopReply(ready.clone()));
    for address in [
        "",
        "lab.invalid",
        "::ffff:100.64.0.2",
        "100.64.0.2:33589",
        "100.100.100.100",
        "100.064.0.2",
    ] {
        assert!(
            clean(Payload::DirectDesktopReply(Reply {
                ipv4: address.into(),
                ..ready.clone()
            }))
            .is_none()
        );
    }
    for invalid in [
        Reply {
            request_id: 0,
            ..ready.clone()
        },
        Reply {
            outcome: 0,
            ..ready.clone()
        },
        Reply {
            outcome: 22,
            ..ready.clone()
        },
        Reply {
            certificate_sha256: vec![1; 31],
            ..ready.clone()
        },
        Reply {
            certificate_sha256: vec![1; 33],
            ..ready.clone()
        },
    ] {
        assert!(clean(Payload::DirectDesktopReply(invalid)).is_none());
    }
    for outcome in [Outcome::Renewed, Outcome::Closed, Outcome::Unavailable] {
        let mut later = Reply {
            outcome: outcome as i32,
            control: false,
            home_views: outcome == Outcome::Renewed,
            ..ready.clone()
        };
        assert!(clean(Payload::DirectDesktopReply(later.clone())).is_none());
        later.ipv4.clear();
        assert!(clean(Payload::DirectDesktopReply(later.clone())).is_none());
        later.certificate_sha256.clear();
        valid(Payload::DirectDesktopReply(later.clone()));
        later.control = true;
        assert!(clean(Payload::DirectDesktopReply(later)).is_none());
    }
}

#[test]
fn sync_direct_desktop_mixed_watch_keeps_the_foreground_and_ordinary_panels() {
    let target = |id: &str| DeviceWatchTarget {
        node_id: "node".into(),
        panel_id: id.into(),
        ..Default::default()
    };
    let Some(Payload::DeviceWatch(watch)) = clean(Payload::DeviceWatch(DeviceWatch {
        targets: vec![
            target(RETIRED),
            target("vnc"),
            target(PANEL),
            target("desktop-stream-screen"),
        ],
    })) else {
        panic!("ordinary watches should survive")
    };
    assert_eq!(watch.targets.len(), 2);
    assert_eq!(watch.targets[0].panel_id, "vnc");
    assert_eq!(watch.targets[1].panel_id, "desktop-stream-screen");
    let Some(Payload::BrowserWatch(watch)) = clean(Payload::BrowserWatch(BrowserWatch {
        targets: [PANEL, "browser", RETIRED]
            .map(|id| BrowserWatchTarget {
                node_id: "node".into(),
                panel_id: id.into(),
                ..Default::default()
            })
            .into(),
    })) else {
        panic!("ordinary browser should survive")
    };
    assert_eq!(watch.targets.len(), 1);
    assert_eq!(watch.targets[0].panel_id, "browser");
}

#[test]
fn sync_direct_desktop_has_no_frame_watch_or_input_relay() {
    for id in ["ordinary", PANEL, RETIRED] {
        for payload in relay_payloads(id) {
            assert_eq!(clean(payload).is_some(), id == "ordinary", "{id}");
        }
    }
}

fn relay_payloads(id: &str) -> [Payload; 7] {
    [
        Payload::BrowserWatchDemand(BrowserWatchDemand {
            node_id: "node".into(),
            panel_id: id.into(),
            ..Default::default()
        }),
        Payload::BrowserFrameAck(BrowserFrameAck {
            node_id: "node".into(),
            panel_id: id.into(),
            frame_rev: 1,
        }),
        Payload::BrowserFrame(BrowserFrame {
            node_id: "node".into(),
            panel_id: id.into(),
            frame_rev: 1,
            viewport_width: 320,
            viewport_height: 180,
            format: BrowserFrameFormat::Jpeg as i32,
            data: vec![0xFF, 0xD8, 0xFF, 0xE0],
            ..Default::default()
        }),
        Payload::DeviceWatchDemand(DeviceWatchDemand {
            node_id: "node".into(),
            panel_id: id.into(),
            ..Default::default()
        }),
        Payload::DeviceFrameAck(DeviceFrameAck {
            node_id: "node".into(),
            panel_id: id.into(),
            frame_rev: 1,
        }),
        Payload::DeviceFrame(DeviceFrame {
            node_id: "node".into(),
            panel_id: id.into(),
            frame_rev: 1,
            framebuffer_width: 320,
            framebuffer_height: 180,
            encoded_width: 320,
            encoded_height: 180,
            format: DeviceFrameFormat::Jpeg as i32,
            data: vec![0xFF, 0xD8, 0xFF, 0xE0],
            ..Default::default()
        }),
        Payload::ClientInput(ClientInput {
            device_id: "viewer".into(),
            input_seq: 1,
            target_node_id: "node".into(),
            target_panel_id: id.into(),
            payload: Some(ClientInputPayload::DeviceAction(DeviceAction {
                action: Some(DeviceActionKind::Key(DeviceKeyAction { keysym: 32, down: true })),
            })),
            ..Default::default()
        }),
    ]
}

#[test]
fn sync_direct_desktop_names_of_viewers_are_clean_bounded_and_the_home_shows_only_in_a_live_grant() {
    let named = |outcome: Outcome, names: Vec<String>, home_views| {
        clean(Payload::DirectDesktopReply(Reply {
            node_id: "node".into(),
            panel_id: PANEL.into(),
            request_id: 3,
            outcome: outcome as i32,
            viewer_names: names,
            home_views,
            ..Default::default()
        }))
    };
    let many = vec![" My\u{1b}[31m laptop\n".to_owned(); 20];
    for outcome in [Outcome::Unavailable, Outcome::Renewed] {
        let Some(Payload::DirectDesktopReply(reply)) = named(outcome, many.clone(), false) else {
            panic!("names are permitted")
        };
        assert_eq!(reply.viewer_names, vec!["My[31m laptop"; MAX_DIRECT_DESKTOP_VIEWERS]);
    }
    let Some(Payload::DirectDesktopReply(reply)) = named(Outcome::Renewed, vec!["\n".into()], true) else {
        panic!("the Home can show its own desktop")
    };
    assert!(reply.viewer_names.is_empty() && reply.home_views);
    for outcome in [Outcome::Unavailable, Outcome::Closed] {
        assert!(named(outcome, Vec::new(), true).is_none());
    }
}
