use horizon_sync_protocol::{
    BoardSummary, DeviceAction, DeviceActionKind, DeviceTextAction, DeviceWatchTarget, NodeSummary, PanelKind,
    PanelSummary, RetentionPolicy,
};

use super::super::{SyncSubscriber, connection};
use super::*;
use crate::DirectView;

const PANEL: &str = "desktop-direct-0aef348b-2395-4513-bab8-c987123456ef";

fn key() -> PanelKey {
    ("node".into(), PANEL.into())
}

fn watch(panel: &str) -> DeviceWatchTarget {
    DeviceWatchTarget {
        node_id: "node".into(),
        panel_id: panel.into(),
        max_fps: 60,
        ..Default::default()
    }
}

fn page(connected: bool) -> BoardSummary {
    BoardSummary {
        nodes: vec![NodeSummary {
            node_id: "node".into(),
            online: true,
            ..Default::default()
        }],
        panels: vec![PanelSummary {
            node_id: "node".into(),
            panel_id: PANEL.into(),
            kind: PanelKind::Device as i32,
            device_meta: Some(DevicePanelMeta {
                connected,
                desktop_control: true,
                ..Default::default()
            }),
            ..Default::default()
        }],
        ..Default::default()
    }
}

fn action() -> DeviceAction {
    DeviceAction {
        action: Some(DeviceActionKind::Text(DeviceTextAction { text: "sample".into() })),
    }
}

struct Fixture {
    sub: SyncSubscriber,
    mirror: SyncDeviceMirrorHandle,
}

impl Fixture {
    fn new(role: DeviceRole) -> Self {
        let policy = ("viewer".to_owned(), role, RetentionPolicy::default());
        let sub = SyncSubscriber(Arc::new(SharedSub::new(policy, SubscriberMem::default())), None);
        {
            let mut state = sub.0.lock();
            state.core.0 = true;
            state.core.3 = Some(page(true));
            state.granted_role = Some(role);
            state.note_live_board();
            state.direct.connected(&[CAPABILITY_DIRECT_DESKTOP_V1.into()]);
        }
        let (_, mirror) = crate::DevicePanelState::synced_mirror(None, role);
        sub.register_device_mirror("node", PANEL, &mirror);
        sub.set_device_watches(vec![watch(PANEL)]);
        Self { sub, mirror }
    }

    fn flush(&self, now: Instant) -> Vec<Request> {
        let (commands, wakes) = outbound(&mut self.sub.0.lock(), now);
        notify(wakes);
        commands
    }

    fn single(&self, op: Operation, now: Instant) -> Request {
        let mut cmds = self.flush(now);
        assert_eq!(cmds.len(), 1);
        let req = cmds.pop().unwrap();
        assert_eq!(req.operation(), op);
        req
    }

    fn attach(&self, id: u64) {
        let mut m = self.sub.0.lock();
        let grant = m.direct.active.get_mut(&key()).unwrap();
        assert_eq!(grant.id, id);
        grant.phase = Phase::Viewing(DirectViewer::test_session(grant.control));
    }

    fn frame(&self, id: u64) -> bool {
        mirrors::sink(Arc::downgrade(&self.sub.0), key(), id)(2, 2, vec![255; 16])
    }

    fn reply(&self, id: u64, outcome: Outcome) {
        let msg = Reply {
            node_id: "node".into(),
            panel_id: PANEL.into(),
            request_id: id,
            outcome: outcome as i32,
            ..Default::default()
        };
        assert!(reply(&self.sub.0, &msg, &BrowserVideoRuntime::default()));
    }

    fn offline(&self) {
        assert!(!self.mirror.can_interact());
        assert!(!self.mirror.set_interactive(true));
        assert!(self.mirror.frame_slot().latest().is_none());
        assert!(!self.mirror.send_action(action()));
    }
}

#[test]
fn sync_direct_desktop_subscriber_filters_old_and_direct_targets_without_losing_other_watches() {
    use horizon_sync_protocol::{BrowserWatchTarget, DESKTOP_STREAM_PANEL_ID, PanelRef};

    const RETIRED: &str = "desktop-stream-0aef348b-2395-4513-bab8-c987123456ef";
    let f = Fixture::new(DeviceRole::Full);
    let mut stale = page(true);
    stale.panels[0].panel_id = RETIRED.into();
    let (_, mirror) = crate::DevicePanelState::synced_mirror(stale.panels[0].device_meta.as_ref(), DeviceRole::Full);
    assert!(mirror.apply_decoded_rgb(1, 1, &[1; 3]));
    assert!(mirror.set_interactive(true));
    f.sub
        .0
        .lock()
        .core
        .3
        .as_mut()
        .expect("board")
        .panels
        .extend(stale.panels);
    f.sub.register_device_mirror("node", RETIRED, &mirror);
    assert!(mirror.frame_slot().latest().is_none());
    assert!(!mirror.can_interact());
    assert!(!mirror.apply_decoded_rgb(1, 1, &[2; 3]));
    f.sub.set_device_watches(vec![
        watch(RETIRED),
        watch(PANEL),
        watch("vnc"),
        watch(DESKTOP_STREAM_PANEL_ID),
    ]);
    f.sub.set_browser_watches(
        [RETIRED, PANEL, "browser"]
            .map(|id| BrowserWatchTarget {
                node_id: "node".into(),
                panel_id: id.into(),
                ..Default::default()
            })
            .into(),
    );
    f.sub.set_visible_panels(
        [RETIRED, PANEL, "terminal"]
            .map(|id| PanelRef {
                node_id: "node".into(),
                panel_id: id.into(),
            })
            .into(),
    );
    for id in [RETIRED, PANEL] {
        assert!(f.sub.send_device_action("node", id, action()).is_err());
    }
    assert!(f.sub.input_records().is_empty());
    assert_eq!(f.single(Operation::Open, Instant::now()).panel_id, PANEL);
    let mem = f.sub.0.lock();
    assert_eq!(mem.direct.desired.len(), 1);
    assert_eq!(mem.device_watches.len(), 2);
    assert_eq!(mem.device_watches[0].panel_id, "vnc");
    assert_eq!(mem.device_watches[1].panel_id, DESKTOP_STREAM_PANEL_ID);
    assert_eq!(mem.browser_watches.len(), 1);
    assert_eq!(mem.browser_watches[0].panel_id, "browser");
    assert_eq!(mem.visible_panels.len(), 1);
    assert_eq!(mem.visible_panels[0].panel_id, "terminal");
}

#[test]
fn sync_direct_desktop_subscriber_requires_live_board_and_capability_without_relay() {
    let f = Fixture::new(DeviceRole::Full);
    f.sub.set_device_watches(vec![watch(PANEL), watch("legacy")]);
    let now = Instant::now();
    {
        let mut mem = f.sub.0.lock();
        assert_eq!(mem.device_watches.len(), 1);
        assert_eq!(mem.device_watches[0].panel_id, "legacy");
        assert_eq!(mem.direct.desired[&key()], 60);
        mem.live_board_session = None;
    }
    assert!(f.flush(now).is_empty());
    {
        let mut mem = f.sub.0.lock();
        mem.note_live_board();
        mem.direct.connected(&[]);
    }
    assert!(f.flush(now).is_empty());
    assert!(f.sub.send_device_action("node", PANEL, action()).is_err());
    assert!(f.sub.input_records().is_empty());
    f.offline();
    f.sub.0.lock().direct.connected(&[CAPABILITY_DIRECT_DESKTOP_V1.into()]);
    let open = f.single(Operation::Open, now);
    assert!(open.control);
    assert_eq!(open.proof_sha256.len(), 32);
    let mem = f.sub.0.lock();
    let Phase::Opening(proof) = &mem.direct.active[&key()].phase else {
        panic!("expected a pending offer")
    };
    assert_eq!(open.proof_sha256, Sha256::digest(&proof[..]).to_vec());
}

#[test]
fn sync_direct_desktop_subscriber_gates_control_on_fresh_frame_opt_in_and_current_grant() {
    for role in [DeviceRole::Full, DeviceRole::ViewAndApprove] {
        let f = Fixture::new(role);
        let open = f.single(Operation::Open, Instant::now());
        assert_eq!(open.control, role == DeviceRole::Full);
        f.attach(open.request_id);
        f.offline();
        assert!(f.frame(open.request_id));
        assert_eq!(f.mirror.frame_slot().latest_dims(), Some((2, 2)));
        assert!(!f.mirror.send_action(action()));
        assert_eq!(f.mirror.set_interactive(true), open.control);
        assert_eq!(f.mirror.send_action(action()), open.control);
        assert!(f.sub.input_records().is_empty());
        f.sub.set_device_watches(Vec::new());
        f.offline();
        assert!(!f.frame(open.request_id));
        let close = f.single(Operation::Close, Instant::now());
        assert_eq!(close.request_id, open.request_id);
        assert!(!close.control && close.proof_sha256.is_empty());
    }
}

#[test]
fn sync_direct_desktop_subscriber_reconnect_replaces_proof_and_rejects_late_frames() {
    let f = Fixture::new(DeviceRole::Full);
    let old = f.single(Operation::Open, Instant::now());
    f.attach(old.request_id);
    assert!(f.frame(old.request_id));
    assert!(f.mirror.set_interactive(true));
    connection::on_session_disconnected(&f.sub.0);
    f.offline();
    assert!(f.flush(Instant::now()).is_empty());
    {
        let mut m = f.sub.0.lock();
        m.core.0 = true;
        m.direct.connected(&[CAPABILITY_DIRECT_DESKTOP_V1.into()]);
        m.note_live_board();
    }
    let fresh = f.single(Operation::Open, Instant::now());
    assert!(fresh.request_id > old.request_id);
    assert_ne!(fresh.proof_sha256, old.proof_sha256);
    f.attach(fresh.request_id);
    f.reply(old.request_id, Outcome::Closed);
    assert!(!f.frame(old.request_id));
    assert!(f.frame(fresh.request_id));
    assert!(!f.mirror.can_interact());
    f.reply(fresh.request_id, Outcome::Closed);
    f.offline();
    assert!(f.flush(Instant::now()).is_empty());
}

#[test]
fn sync_direct_desktop_subscriber_renews_once_and_expires_without_reply() {
    let f = Fixture::new(DeviceRole::Full);
    let start = Instant::now();
    let open = f.single(Operation::Open, start);
    f.attach(open.request_id);
    assert!(f.frame(open.request_id));
    assert_eq!(
        f.sub.0.lock().direct.next_wait(start),
        Some(DIRECT_DESKTOP_RENEW_INTERVAL)
    );
    let first = start + DIRECT_DESKTOP_RENEW_INTERVAL;
    let renew = f.single(Operation::Renew, first);
    assert_eq!(renew.request_id, open.request_id);
    assert!(renew.proof_sha256.is_empty() && !renew.control);
    let second = first + DIRECT_DESKTOP_RENEW_INTERVAL;
    assert!(f.flush(second).is_empty());
    f.reply(open.request_id, Outcome::Renewed);
    f.single(Operation::Renew, second);
    f.single(Operation::Close, first + DIRECT_DESKTOP_LEASE);
    f.offline();
    f.reply(open.request_id, Outcome::Renewed);
    assert!(!f.frame(open.request_id));
}

#[test]
fn sync_direct_desktop_terminal_reply_cancels_only_its_unsent_close() {
    for terminal in [Outcome::Closed, Outcome::Unavailable] {
        let f = Fixture::new(DeviceRole::Full);
        let start = Instant::now();
        let id = f.single(Operation::Open, start).request_id;
        f.attach(id);
        assert!(f.frame(id));
        f.single(Operation::Renew, start + DIRECT_DESKTOP_RENEW_INTERVAL);
        // The socket can close before the two signaling replies arrive.
        {
            let state = f.sub.0.lock();
            let Phase::Viewing(viewer) = &state.direct.active[&key()].phase else {
                panic!("expected an attached viewer")
            };
            viewer.close();
        }
        f.reply(id, Outcome::Renewed);
        f.offline();
        assert_eq!(f.sub.0.lock().direct.closing.len(), 1);
        f.reply(id + 1, terminal);
        assert_eq!(f.sub.0.lock().direct.closing.len(), 1);
        f.reply(id, terminal);
        assert!(f.flush(Instant::now()).is_empty());
        assert!(!f.frame(id));
    }
}

#[test]
fn sync_direct_desktop_subscriber_rejects_escalation_or_bad_pin_before_dial() {
    for (role, control, pin) in [
        (DeviceRole::ViewAndApprove, true, vec![1; 32]),
        (DeviceRole::Full, false, vec![1; 31]),
    ] {
        let f = Fixture::new(role);
        let open = f.single(Operation::Open, Instant::now());
        let msg = Reply {
            node_id: "node".into(),
            panel_id: PANEL.into(),
            request_id: open.request_id,
            outcome: Outcome::Ready as i32,
            ipv4: "100.64.0.2".into(),
            certificate_sha256: pin,
            control,
            viewer_name: String::new(),
        };
        assert!(reply(&f.sub.0, &msg, &BrowserVideoRuntime::default()));
        f.single(Operation::Close, Instant::now());
        f.offline();
        assert!(f.flush(Instant::now()).is_empty());
    }
}

#[test]
fn sync_direct_desktop_subscriber_removal_or_revoked_approval_drops_input_and_pixels() {
    for unregister in [false, true] {
        let f = Fixture::new(DeviceRole::Full);
        let open = f.single(Operation::Open, Instant::now());
        f.attach(open.request_id);
        assert!(f.frame(open.request_id));
        assert!(f.mirror.set_interactive(true));
        if unregister {
            f.sub.unregister_device_mirror("node", PANEL, &f.mirror);
        } else {
            let wakes = {
                let mut m = f.sub.0.lock();
                m.core.3 = Some(page(false));
                board_changed(&mut m)
            };
            notify(wakes);
        }
        f.offline();
        assert!(!f.frame(open.request_id));
        f.single(Operation::Close, Instant::now());
    }
}

#[test]
fn sync_direct_desktop_view_ends_on_a_refusal_and_survives_only_a_lost_home() {
    let f = Fixture::new(DeviceRole::Full);
    assert_eq!(f.mirror.direct_view(), DirectView::Closed);
    f.mirror.open_direct_view();
    let first = f.single(Operation::Open, Instant::now());
    connection::on_session_disconnected(&f.sub.0);
    assert_eq!(f.mirror.direct_view(), DirectView::Open);
    {
        let mut m = f.sub.0.lock();
        m.core.0 = true;
        m.direct.connected(&[CAPABILITY_DIRECT_DESKTOP_V1.into()]);
        m.note_live_board();
    }
    let second = f.single(Operation::Open, Instant::now());
    assert!(second.request_id > first.request_id);
    f.reply(second.request_id, Outcome::Unavailable);
    assert_eq!(f.mirror.direct_view(), DirectView::Ended(None));

    // The person gives the desktop back. This is not a failure, and a new request can follow.
    f.sub.set_device_watches(Vec::new());
    f.mirror.open_direct_view();
    f.sub.set_device_watches(vec![watch(PANEL)]);
    let third = f.single(Operation::Open, Instant::now());
    f.mirror.close_direct_view();
    f.sub.set_device_watches(Vec::new());
    assert_eq!(f.single(Operation::Close, Instant::now()).request_id, third.request_id);
    assert_eq!(f.mirror.direct_view(), DirectView::Closed);

    let (_, relayed) = crate::DevicePanelState::synced_mirror(None, DeviceRole::Full);
    f.sub.register_device_mirror("node", "vnc", &relayed);
    relayed.open_direct_view();
    assert_eq!(relayed.direct_view(), DirectView::Relayed);
}

#[test]
fn sync_direct_desktop_names_the_other_viewer_and_takes_over_one_time() {
    let f = Fixture::new(DeviceRole::Full);
    let refuse = |id, outcome: Outcome| {
        let msg = Reply {
            node_id: "node".into(),
            panel_id: PANEL.into(),
            request_id: id,
            outcome: outcome as i32,
            viewer_name: "Laptop".into(),
            ..Default::default()
        };
        assert!(reply(&f.sub.0, &msg, &BrowserVideoRuntime::default()));
    };
    f.sub.0.lock().direct.take_over = true;
    f.mirror.open_direct_view();
    let first = f.single(Operation::Open, Instant::now());
    assert!(!first.take_over);
    refuse(first.request_id, Outcome::Unavailable);
    assert_eq!(f.mirror.direct_view(), DirectView::Ended(Some("Laptop".into())));

    f.sub.set_device_watches(Vec::new());
    f.mirror.take_over_direct_view();
    f.sub.set_device_watches(vec![watch(PANEL)]);
    let second = f.single(Operation::Open, Instant::now());
    assert!(second.take_over);
    assert_eq!(f.mirror.direct_view(), DirectView::Open);

    // A reconnect is not a second request of the person.
    connection::on_session_disconnected(&f.sub.0);
    {
        let mut m = f.sub.0.lock();
        m.core.0 = true;
        m.direct.connected(&[
            CAPABILITY_DIRECT_DESKTOP_V1.into(),
            CAPABILITY_DIRECT_DESKTOP_TAKE_OVER_V1.into(),
        ]);
        m.note_live_board();
    }
    let third = f.single(Operation::Open, Instant::now());
    assert!(!third.take_over);
    refuse(third.request_id, Outcome::Closed);
    assert_eq!(f.mirror.direct_view(), DirectView::Ended(Some("Laptop".into())));
}
