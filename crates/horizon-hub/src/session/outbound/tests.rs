use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use horizon_sync_protocol::{
    BoardSummary, DeviceRole, LineLogBatch, NodePublish, PanelKind, PanelSummary, RetentionPolicy, ScreenSnapshot,
    WorkspaceSummary,
};

mod lines;

use super::*;
use crate::auth::AuthenticatedDevice;
use crate::session::{SessionClientInfo, SessionSlot, collect_outbound_step, ensure_cursor};
use crate::{DeviceInfo, HubConfig, HubHandle, start_hub};

type PanelKey = (String, String);

const NODE: &str = "node-a";
const PANELS: usize = 13;
const CLIENT: u64 = 1_000;

/// A hub with one home, and a client session without a socket. The test takes the steps.
struct Fixture {
    hub: HubHandle,
    _poll: mio::Poll,
    _dir: tempfile::TempDir,
}

fn key(panel: &str) -> PanelKey {
    (NODE.into(), panel.into())
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let address = "127.0.0.1:0".parse().expect("address");
    let hub = start_hub(&HubConfig::new(address, dir.path().join("hub.sqlite"))).expect("hub");
    let poll = mio::Poll::new().expect("poll");
    let waker = Arc::new(mio::Waker::new(poll.registry(), mio::Token(1)).expect("waker"));
    let auth = AuthenticatedDevice {
        info: DeviceInfo {
            device_id: "dev-away".into(),
            display_name: "away".into(),
            role: DeviceRole::Full,
            node_id: String::new(),
            created_at_ms: 1,
            revoked_at_ms: None,
            last_seen_ms: 1,
        },
        token_sha256: [0; 32],
    };
    let slot = SessionSlot::new(
        &auth,
        "away".into(),
        None,
        [].into(),
        SessionClientInfo::unknown(),
        Arc::new(AtomicBool::new(false)),
        waker,
    );
    {
        let mut st = hub.shared().lock();
        st.store
            .issue_device("dev-home", "home", DeviceRole::Full, NODE, 1_000)
            .expect("device");
        st.store
            .register_node_online(NODE, "dev-home", "home", 0, 1_000)
            .expect("node");
        let publish = NodePublish {
            node_id: NODE.into(),
            catalog_rev: 1,
            workspaces: vec![WorkspaceSummary {
                node_id: NODE.into(),
                workspace_id: "ws".into(),
                name: "work".into(),
                ..Default::default()
            }],
            panels: (1..=PANELS).map(|number| panel_summary(&panel(number))).collect(),
            ..Default::default()
        };
        st.store.apply_node_publish(&publish, 1_001).expect("publish");
        st.panel_heads = st.store.load_panel_heads().expect("heads");
        st.sessions.insert(CLIENT, slot);
    }
    Fixture {
        hub,
        _poll: poll,
        _dir: dir,
    }
}

fn panel(number: usize) -> String {
    format!("p-{number}")
}

fn panel_summary(panel: &str) -> PanelSummary {
    PanelSummary {
        node_id: NODE.into(),
        panel_id: panel.into(),
        workspace_id: "ws".into(),
        title: panel.into(),
        kind: PanelKind::Shell as i32,
        ..Default::default()
    }
}

impl Fixture {
    fn state<T>(&self, change: impl FnOnce(&mut HubState) -> T) -> T {
        change(&mut self.hub.shared().lock())
    }

    fn slot<T>(&self, change: impl FnOnce(&mut SessionSlot) -> T) -> T {
        self.state(|st| change(st.sessions.get_mut(&CLIENT).expect("client")))
    }

    fn step(&self) -> Vec<EnvelopePayload> {
        collect_outbound_step(self.hub.shared(), CLIENT)
            .expect("step")
            .into_iter()
            .filter_map(|env| env.payload)
            .collect()
    }

    /// All steps until the hub has nothing more for the client.
    fn all_steps(&self) -> Vec<Vec<EnvelopePayload>> {
        std::iter::from_fn(|| Some(self.step()).filter(|step| !step.is_empty())).collect()
    }

    fn see(&self, panel: &str) {
        self.follow(panel);
        self.slot(|slot| slot.visible_panels.insert(key(panel)));
    }

    fn follow(&self, panel: &str) {
        self.slot(|slot| {
            ensure_cursor(&mut slot.cursors, &key(panel));
        });
    }

    /// Stores `lines` lines of `len` bytes and a screen that shows the last one.
    fn store_log(&self, panel: &str, epoch: u64, lines: usize, len: usize) {
        let batch = LineLogBatch {
            node_id: NODE.into(),
            panel_id: panel.into(),
            epoch,
            base_line_no: 0,
            start_line_no: 0,
            lines: (0..lines).map(|line| format!("{line:0len$}")).collect(),
        };
        let screen = screen(panel, epoch, 1, lines as u64);
        self.state(|st| {
            st.store
                .flush_staged_terminal_state(&[batch], &[(key(panel), screen)].into(), RetentionPolicy::default())
                .expect("store");
            st.panel_heads = st.store.load_panel_heads().expect("heads");
        });
    }

    fn live_screen(&self, screen: ScreenSnapshot) {
        self.slot(|slot| slot.coalesced_screens.insert(key(&screen.panel_id), screen));
    }
}

fn screen(panel: &str, epoch: u64, screen_rev: u64, tail_line_no: u64) -> ScreenSnapshot {
    ScreenSnapshot {
        node_id: NODE.into(),
        panel_id: panel.into(),
        epoch,
        screen_rev,
        tail_line_no,
        rows: 24,
        cols: 80,
        lines: vec!["$".into()],
        ..Default::default()
    }
}
