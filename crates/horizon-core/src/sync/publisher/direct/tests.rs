mod loopback;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use super::super::published_panels;
use super::*;
use crate::sync::{
    SyncDeviceHandle, SyncDevicePanelMeta, SyncNodeCatalog, SyncPanelRegistration, SyncWorkspaceSummary,
};
use crate::{DeviceSessionBridge, DirectDesktop};

const PANEL: &str = "desktop-direct-0aef348b-2395-4513-bab8-c987123456ef";
const WAIT: Duration = Duration::from_secs(5);

struct Helper {
    desktop: DirectDesktop,
    channel: BufReader<UnixStream>,
    worker: JoinHandle<()>,
}

impl Helper {
    fn approved() -> Self {
        let (local, mut peer) = UnixStream::pair().unwrap();
        peer.set_read_timeout(Some(WAIT)).unwrap();
        let (tx, rx) = mpsc::channel();
        let (desktop, worker) = DirectDesktop::test_channel(
            true,
            true,
            local,
            Arc::new(move || {
                let _ = tx.send(());
            }),
        );
        writeln!(peer, "READY managed-direct-v1 control").unwrap();
        rx.recv_timeout(WAIT).unwrap();
        assert!(desktop.progress().control);
        Self {
            desktop,
            channel: BufReader::new(peer),
            worker,
        }
    }

    fn catalog(&self) -> SyncNodeCatalog {
        let meta = SyncDevicePanelMeta {
            framebuffer_width: 640,
            framebuffer_height: 360,
            connected: true,
            desktop_name: "Test".into(),
            desktop_control: true,
            view_only: false,
        };
        SyncNodeCatalog {
            workspaces: vec![SyncWorkspaceSummary {
                workspace_id: "ws".into(),
                name: "Test".into(),
                ..Default::default()
            }],
            panels: vec![SyncPanelRegistration::new_direct_desktop(
                PANEL,
                "ws",
                "Test",
                meta,
                Some(self.desktop.handle()),
            )],
            ..Default::default()
        }
    }

    fn expect(&mut self, line: &str) {
        let mut actual = String::new();
        self.channel.read_line(&mut actual).unwrap();
        assert_eq!(actual, format!("{line}\n"));
    }

    fn write(&mut self, line: &str) {
        writeln!(self.channel.get_mut(), "{line}").unwrap();
    }

    fn stop(self) {
        self.desktop.close();
        assert!(!self.desktop.progress().control);
        self.worker.join().unwrap();
    }
}

fn request(operation: Operation) -> Request {
    Request {
        node_id: "node".into(),
        panel_id: PANEL.into(),
        request_id: 47,
        operation: operation as i32,
        proof_sha256: if operation == Operation::Open {
            vec![7; 32]
        } else {
            Vec::new()
        },
        control: operation == Operation::Open,
        viewer_name: "Laptop".into(),
    }
}

#[test]
fn sync_direct_desktop_filter_requires_capability_and_excludes_all_media_handles() {
    let helper = Helper::approved();
    let mut catalog = helper.catalog();
    let bridge = Arc::new(DeviceSessionBridge::new());
    let media = SyncDeviceHandle::new(bridge, false);
    let meta = catalog.panels[0].summary.device_meta.clone().unwrap();
    let reserved = SyncPanelRegistration::new_device(PANEL, "ws", "Test", meta.clone(), media.clone());
    assert!(reserved.device.is_none());
    assert!(!reserved.summary.device_meta.unwrap().connected);
    catalog.panels.push(SyncPanelRegistration::new_device(
        "other",
        "ws",
        "Other",
        meta,
        media.clone(),
    ));
    let ids = |catalog: &SyncNodeCatalog, enabled| {
        published_panels(catalog, enabled)
            .into_iter()
            .map(|r| r.summary.panel_id.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&catalog, false), ["other"]);
    assert_eq!(ids(&catalog, true), [PANEL, "other"]);
    catalog.panels[0].device = Some(media);
    assert_eq!(ids(&catalog, true), ["other"]);
    catalog.panels[0].device = None;
    catalog.panels[0].summary.kind = PanelKind::Browser as i32;
    assert_eq!(ids(&catalog, true), ["other"]);
    helper.stop();
}

#[test]
fn sync_direct_desktop_reconnect_cannot_deliver_abandoned_offer_or_reuse_closed_id() {
    let mut helper = Helper::approved();
    let catalog = helper.catalog();
    let published = [catalog.panels[0].summary.clone()];
    let slot = PublisherSlot::default();
    *slot.catalog_lock() = Some(catalog);
    let (tx, rx) = mpsc::channel();
    let wake: SyncWakeFn = Arc::new(move || {
        tx.send(()).unwrap();
    });
    let mut grants = Grants::default();
    let caps = [CAPABILITY_DIRECT_DESKTOP_V1.into()];
    grants.welcome(&caps);
    let open = request(Operation::Open);
    assert!(grants.dispatch(&open, &published, &slot, &wake));
    helper.expect(&format!("OPEN 1 control {}", "07".repeat(32)));
    helper.write(&format!("OFFER 1 100.64.0.2 control {}", "10".repeat(32)));
    rx.recv_timeout(WAIT).unwrap();

    // A replacement publisher connection can receive the same hub ID after a restart.
    grants.welcome(&caps);
    helper.expect("CLOSE 1");
    rx.recv_timeout(WAIT).unwrap();
    assert!(grants.replies("node", &slot).is_empty());
    assert!(grants.dispatch(&open, &published, &slot, &wake));
    helper.expect(&format!("OPEN 2 control {}", "07".repeat(32)));
    helper.write("CLOSED 1");
    helper.write(&format!("OFFER 2 100.64.0.3 control {}", "ef".repeat(32)));
    rx.recv_timeout(WAIT).unwrap();
    let replies = grants.replies("node", &slot);
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0].request_id, 47);
    assert_eq!(replies[0].ipv4, "100.64.0.3");
    assert_eq!(replies[0].certificate_sha256, [0xef; 32]);
    assert!(replies[0].control);

    assert!(grants.dispatch(&request(Operation::Renew), &published, &slot, &wake));
    helper.expect("RENEW 2");
    helper.write("RENEWED 2");
    rx.recv_timeout(WAIT).unwrap();
    assert_eq!(grants.replies("node", &slot)[0].outcome(), Outcome::Renewed);
    assert!(grants.dispatch(&request(Operation::Close), &published, &slot, &wake));
    helper.expect("CLOSE 2");
    assert!(!grants.dispatch(&open, &published, &slot, &wake));
    assert!(!grants.dispatch(&request(Operation::Renew), &published, &slot, &wake));
    assert!(helper.desktop.viewers().is_empty());
    helper.stop();
}

#[test]
fn sync_direct_desktop_only_current_published_approval_can_issue_or_keep_grants() {
    let mut helper = Helper::approved();
    let slot = PublisherSlot::default();
    let mut catalog = helper.catalog();
    let published = [catalog.panels[0].summary.clone()];
    let mut limited = published.clone();
    limited[0].device_meta.as_mut().unwrap().view_only = true;
    *slot.catalog_lock() = Some(catalog.clone());
    let mut grants = Grants::default();
    grants.welcome(&[CAPABILITY_DIRECT_DESKTOP_V1.into()]);
    let wake: SyncWakeFn = Arc::new(|| {});
    let mut open = request(Operation::Open);
    for unavailable in [&[][..], &limited[..]] {
        assert!(!grants.dispatch(&open, unavailable, &slot, &wake));
        open.request_id += 1;
    }
    assert!(grants.dispatch(&open, &published, &slot, &wake));
    helper.expect(&format!("OPEN 1 control {}", "07".repeat(32)));
    catalog.panels[0].summary.device_meta.as_mut().unwrap().connected = false;
    *slot.catalog_lock() = Some(catalog);
    let reply = grants.replies("node", &slot).pop().unwrap();
    assert_eq!(reply.outcome(), Outcome::Closed);
    assert!(reply.certificate_sha256.is_empty());
    helper.expect("CLOSE 1");
    open.request_id += 1;
    assert!(!grants.dispatch(&open, &published, &slot, &wake));
    helper.stop();
}

#[test]
fn sync_direct_desktop_several_devices_hold_a_grant_for_one_panel_and_the_home_knows_their_names() {
    let mut helper = Helper::approved();
    let catalog = helper.catalog();
    let published = [catalog.panels[0].summary.clone()];
    let slot = PublisherSlot::default();
    *slot.catalog_lock() = Some(catalog);
    let (tx, rx) = mpsc::channel();
    let wake: SyncWakeFn = Arc::new(move || {
        tx.send(()).unwrap();
    });
    let mut grants = Grants::default();
    grants.welcome(&[
        CAPABILITY_DIRECT_DESKTOP_V1.into(),
        CAPABILITY_DIRECT_DESKTOP_VIEWERS_V1.into(),
    ]);
    for (id, name) in [(1, "Laptop"), (2, "Phone")] {
        let open = Request {
            request_id: 46 + id,
            viewer_name: name.into(),
            ..request(Operation::Open)
        };
        assert!(grants.dispatch(&open, &published, &slot, &wake));
        helper.expect(&format!("OPEN {id} control {}", "07".repeat(32)));
        helper.write(&format!("OFFER {id} 100.64.0.2 control {}", "10".repeat(32)));
        rx.recv_timeout(WAIT).unwrap();
        let replies = grants.replies("node", &slot);
        assert_eq!(replies.len(), 1);
        assert_eq!((replies[0].request_id, replies[0].home_views), (46 + id, false));
    }
    assert_eq!(helper.desktop.viewers(), ["Laptop", "Phone"]);
    // An older helper refuses the second viewer. The first one continues.
    helper.write("CLOSED 2");
    rx.recv_timeout(WAIT).unwrap();
    let replies = grants.replies("node", &slot);
    assert_eq!((replies[0].request_id, replies[0].outcome()), (48, Outcome::Closed));
    assert!(grants.dispatch(&request(Operation::Renew), &published, &slot, &wake));
    helper.expect("RENEW 1");
    assert_eq!(helper.desktop.viewers(), ["Laptop"]);
    helper.stop();
}
