use super::*;

#[test]
fn synced_desktop_rejects_late_frames_on_same_epoch_disconnect() {
    use horizon_sync_protocol::{DevicePanelMeta, NodeSummary, PanelKind, PanelSummary};

    const ID: &str = "desktop-stream-11111111-1111-4111-8111-111111111111";
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("sub-desktop.sqlite");
    let mut cache = SyncSubscriberCache::open(&db, "dev-away", RetentionPolicy::default()).expect("open");
    let pol = ("dev-away".to_string(), DeviceRole::Full, RetentionPolicy::default());
    let sub = SyncSubscriber(Arc::new(SharedSub::new(pol, SubscriberMem::default())), None);
    let live = DevicePanelMeta {
        connected: true,
        desktop_control: true,
        ..Default::default()
    };
    let mut board = BoardSummary {
        store_id: "s1".into(),
        board_rev: 1,
        nodes: vec![NodeSummary {
            node_id: "home".into(),
            online: true,
            ..Default::default()
        }],
        panels: vec![PanelSummary {
            node_id: "home".into(),
            panel_id: ID.into(),
            epoch: 1,
            kind: PanelKind::Device as i32,
            device_meta: Some(live.clone()),
            ..Default::default()
        }],
        ..Default::default()
    };
    {
        let mut state = sub.0.lock();
        state.core.0 = true;
        state.core.3 = Some(board.clone());
    }
    let (_, mirror) = crate::DevicePanelState::synced_mirror(Some(&live), DeviceRole::Full);
    sub.register_device_mirror("home", ID, &mirror);
    let offline = || {
        assert!(mirror.remote_view_only());
        assert!(!mirror.set_interactive(true));
        assert!(!mirror.apply_decoded_rgb(1, 1, &[1; 3]));
        assert!(mirror.frame_slot().latest().is_none());
    };
    offline(); // A cached board alone cannot open a desktop stream.
    assert!(apply_board_summary(&mut cache, &sub.0, &board));
    assert!(mirror.apply_decoded_rgb(1, 1, &[2; 3]));
    assert!(mirror.set_interactive(true));

    board.board_rev += 1;
    board.panels[0].device_meta = Some(DevicePanelMeta {
        connected: false,
        ..live.clone()
    });
    assert!(apply_board_summary(&mut cache, &sub.0, &board));
    assert!(!mirror.interactive_enabled());
    offline();
    board.board_rev += 1;
    board.panels[0].device_meta = Some(live);
    assert!(apply_board_summary(&mut cache, &sub.0, &board));
    assert!(mirror.frame_slot().latest().is_none());
    assert!(!mirror.can_interact());
    assert!(mirror.apply_decoded_rgb(1, 1, &[3; 3]));
    assert_eq!(mirror.frame_slot().latest_seq(), 2);

    board.board_rev += 1;
    board.nodes[0].online = false;
    assert!(apply_board_summary(&mut cache, &sub.0, &board));
    offline();
    board.board_rev += 1;
    board.nodes[0].online = true;
    assert!(apply_board_summary(&mut cache, &sub.0, &board));
    assert!(mirror.apply_decoded_rgb(1, 1, &[4; 3]));
    connection::on_session_disconnected(&sub.0);
    offline();
}

#[test]
fn synced_desktop_missing_metadata_closes_only_desktop_streams() {
    let pol = ("dev-away".to_string(), DeviceRole::Full, RetentionPolicy::default());
    let sub = SyncSubscriber(Arc::new(SharedSub::new(pol, SubscriberMem::default())), None);
    let (_, desktop) = crate::DevicePanelState::synced_mirror(None, DeviceRole::Full);
    let (_, vnc) = crate::DevicePanelState::synced_mirror(None, DeviceRole::Full);
    sub.register_device_mirror("home", horizon_sync_protocol::DESKTOP_STREAM_PANEL_ID, &desktop);
    sub.register_device_mirror("home", "device-1", &vnc);
    for mirror in [&desktop, &vnc] {
        mirror.apply_synced_meta(horizon_sync_protocol::DevicePanelMeta {
            connected: true,
            view_only: true,
            ..Default::default()
        });
        assert!(mirror.apply_decoded_rgb(1, 1, &[1; 3]));
    }
    let updates = collect_device_meta_updates(&mut sub.0.lock().device_mirrors, &BoardSummary::default());
    assert!(updates.remaining.is_empty());
    for (handle, meta) in updates.disconnected_desktops {
        handle.apply_synced_meta(meta);
    }
    assert!(desktop.frame_slot().latest().is_none());
    assert!(!desktop.apply_decoded_rgb(1, 1, &[2; 3]));
    connection::on_session_disconnected(&sub.0);
    assert!(vnc.frame_slot().latest().is_some());
    assert!(vnc.apply_decoded_rgb(1, 1, &[2; 3]));
}
