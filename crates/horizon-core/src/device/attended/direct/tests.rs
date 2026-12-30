use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, Receiver};
use std::thread::JoinHandle;
use std::time::Duration;

use super::*;

const LIMIT: Duration = Duration::from_secs(3);

impl DirectDesktop {
    // Exercise the real protocol worker with a private channel in place of SSH.
    pub(crate) fn test_channel(
        managed: bool,
        control: bool,
        channel: UnixStream,
        wake: DeviceEventWaker,
    ) -> (Self, JoinHandle<()>) {
        let profile = if managed { Profile::Managed } else { Profile::Attended };
        Self::test_profile(profile, control, channel, wake)
    }

    fn test_profile(
        profile: Profile,
        control: bool,
        channel: UnixStream,
        wake: DeviceEventWaker,
    ) -> (Self, JoinHandle<()>) {
        let session = Session::new(control, wake);
        let work = Arc::clone(&session);
        let join = thread::spawn(move || worker::drive(&work, profile, &channel));
        (Self(session), join)
    }
}

struct Fixture {
    desktop: DirectDesktop,
    peer: BufReader<UnixStream>,
    changed: Receiver<()>,
    join: JoinHandle<()>,
}

impl Fixture {
    fn new(managed: bool, control: bool) -> Self {
        let (local, peer) = UnixStream::pair().unwrap();
        peer.set_read_timeout(Some(LIMIT)).unwrap();
        let (notify, changed) = mpsc::channel();
        let (desktop, join) = DirectDesktop::test_channel(
            managed,
            control,
            local,
            Arc::new(move || {
                let _ = notify.send(());
            }),
        );
        Self {
            desktop,
            peer: BufReader::new(peer),
            changed,
            join,
        }
    }

    fn send(&mut self, line: &str) {
        self.peer.get_mut().write_all(format!("{line}\n").as_bytes()).unwrap();
    }

    fn expect(&mut self, line: &str) {
        let mut actual = String::new();
        self.peer.read_line(&mut actual).unwrap();
        assert_eq!(actual, format!("{line}\n"));
    }

    fn wait(&self) {
        self.changed.recv_timeout(LIMIT).unwrap();
    }

    fn approved() -> Self {
        let mut fixture = Self::new(false, false);
        fixture.send("READY direct-v1 view");
        fixture.wait();
        assert!(fixture.desktop.connected());
        fixture
    }
}

#[test]
fn sync_direct_desktop_requires_exact_profile_and_permission() {
    for (managed, control, response) in [
        (false, false, "READY view"),
        (false, false, "READY managed-direct-v1 view"),
        (true, true, "READY managed-v1 control"),
        (true, false, "READY direct-v1 view"),
        (true, true, "READY managed-direct-v1 view"),
        (false, false, "READY direct-v1 control"),
        (false, true, "READY direct-v1 view"),
    ] {
        let mut f = Fixture::new(managed, control);
        assert!(!f.desktop.progress().control);
        assert!(
            f.desktop
                .handle()
                .open(&[1; 32], false, device(), Arc::new(|| {}))
                .is_none()
        );
        f.send(response);
        f.wait();
        f.join.join().unwrap();
        assert!(f.desktop.stopped());
        assert!(f.desktop.error().is_some());
        assert!(!f.desktop.progress().control);
    }
}

#[test]
fn sync_unattended_desktop_accepts_only_its_own_control_reply() {
    for (response, accepted) in [
        ("READY unattended-direct-v1 control", true),
        ("READY unattended-direct-v1 view", false),
        ("READY managed-direct-v1 control", false),
        ("READY direct-v1 control", false),
    ] {
        let (local, mut peer) = UnixStream::pair().unwrap();
        let (notify, changed) = mpsc::channel();
        let wake = Arc::new(move || {
            let _ = notify.send(());
        });
        let (desktop, join) = DirectDesktop::test_profile(Profile::Unattended, true, local, wake);
        peer.write_all(format!("{response}\n").as_bytes()).unwrap();
        changed.recv_timeout(LIMIT).unwrap();
        assert_eq!(desktop.progress().control, accepted);
        assert_eq!(desktop.stopped(), !accepted);
        drop(desktop);
        join.join().unwrap();
    }
}

#[test]
fn sync_direct_desktop_cancel_during_approval_closes_channel_without_commands() {
    let mut f = Fixture::new(true, true);
    let handle = f.desktop.handle();
    drop(f.desktop);
    let mut line = String::new();
    assert_eq!(f.peer.read_line(&mut line).unwrap(), 0);
    f.join.join().unwrap();
    assert!(handle.progress().is_none());
}

#[test]
fn sync_direct_desktop_rejects_bad_endpoints_and_non_management_lines() {
    let pin = "f1".repeat(32);
    for line in [
        format!("OFFER 1 127.0.0.1 view {pin}"),
        format!("OFFER 1 100.100.100.100 view {pin}"),
        format!("OFFER 1 host.example view {pin}"),
        format!("OFFER 1 100.64.0.2 control {pin}"),
        format!("OFFER 2 100.64.0.2 view {pin}"),
        format!("OFFER 1 100.64.0.2 view {pin} extra"),
        "OFFER 1 100.64.0.2 view ff".into(),
        "JPEG 320 180 500".into(),
        "key 32 1".into(),
        "RENEWED 1".into(),
        "x".repeat(129),
    ] {
        let mut f = Fixture::approved();
        let grant = f
            .desktop
            .handle()
            .open(&[1; 32], false, device(), Arc::new(|| {}))
            .unwrap();
        f.expect(&format!("OPEN 1 view {}", "01".repeat(32)));
        f.send(&line);
        f.wait();
        assert!(f.desktop.stopped());
        assert_eq!(grant.take_reply().unwrap().outcome(), Outcome::Closed);
        f.join.join().unwrap();
    }
}

fn device() -> DirectWatcher {
    DirectWatcher::Device("Laptop".into())
}

#[test]
fn sync_direct_desktop_bounded_view_grant_expires_without_renewal_and_the_other_continues() {
    let mut f = Fixture::approved();
    let handle = f.desktop.handle();
    let open = |proof: &[u8], control| handle.open(proof, control, device(), Arc::new(|| {}));
    assert!(open(&[1; 32], true).is_none());
    assert!(open(&[1; 31], false).is_none());
    let grant = open(&[1; 32], false).unwrap();
    let other = handle
        .open(&[2; 32], false, DirectWatcher::Device(String::new()), Arc::new(|| {}))
        .unwrap();
    assert!(!grant.renew());
    f.expect(&format!("OPEN 1 view {}", "01".repeat(32)));
    f.expect(&format!("OPEN 2 view {}", "02".repeat(32)));
    for id in 1..=2 {
        f.send(&format!("OFFER {id} 100.64.0.2 view {}", "f1".repeat(32)));
        f.wait();
    }
    assert_eq!(f.desktop.viewers(), ["Laptop", "Another device"]);
    assert!(!handle.watched_here());
    assert!(!grant.renew());
    for grant in [&grant, &other] {
        assert_eq!(grant.take_reply().unwrap().outcome(), Outcome::Ready);
    }
    f.desktop.0.lock().grant(1).unwrap().deadline = Instant::now();
    f.desktop.0.signal();
    f.expect("CLOSE 1");
    assert!(!grant.renew());
    assert_eq!(grant.take_reply().unwrap().outcome(), Outcome::Closed);
    assert_eq!(f.desktop.viewers(), ["Another device"]);
    assert!(other.renew());
    f.expect("RENEW 2");
    let rest = (3..=MAX_DIRECT_DESKTOP_VIEWERS + 1).map(|_| open(&[3; 32], false));
    let rest: Vec<_> = rest.collect();
    assert!(rest.iter().all(Option::is_some));
    assert!(open(&[3; 32], false).is_none(), "the number of viewers has a limit");
    f.desktop.close();
    f.join.join().unwrap();
}
