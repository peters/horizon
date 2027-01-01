use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::mpsc;
use std::thread;

use super::*;
use crate::agent_work::WorkStore;

const PANEL: &str = "panel-1";
const OWNER: &str = "owner-1";

struct Home {
    folder: tempfile::TempDir,
    desk: PickupDesk,
    queue: PanelMessageQueueHandle,
    wakes: mpsc::Receiver<()>,
}

impl Home {
    /// A home that serves its hooks, with one launch and two waiting messages.
    fn new(kind: PanelKind) -> Self {
        let folder = tempfile::tempdir().expect("home");
        let root = folder.path();
        WorkStore::new(root)
            .register_owner(PANEL, kind, OWNER, None, root)
            .expect("launch");
        let (wake, wakes) = mpsc::channel();
        let desk = PickupDesk::new();
        desk.serve(root.to_path_buf(), move || {
            let _ = wake.send(());
        });
        let queue = PanelMessageQueueHandle::new();
        for text in ["Use blue", "Only the locks"] {
            queue.enqueue(text.into(), Vec::new(), None).expect("queued");
        }
        desk.set_waiting(HashSet::from([PANEL.to_owned()]));
        let home = Self {
            folder,
            desk,
            queue,
            wakes,
        };
        let _ = home.socket();
        home
    }

    fn socket(&self) -> PathBuf {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let found = std::fs::read_dir(socket_folder(self.folder.path())).ok();
            // The bind sets the mode of the socket last.
            let ready = found.and_then(|entries| {
                entries.flatten().find(|entry| {
                    entry
                        .metadata()
                        .is_ok_and(|meta| meta.permissions().mode() & 0o777 == 0o600)
                })
            });
            if let Some(entry) = ready {
                return entry.path();
            }
            assert!(Instant::now() < end, "no socket");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn hook(&self, owner: &str, kind: PanelKind) -> thread::JoinHandle<Option<String>> {
        let (root, owner) = (self.folder.path().to_path_buf(), owner.to_owned());
        thread::spawn(move || pick_up(&root, PANEL, &owner, kind))
    }

    fn woken(&self) {
        self.wakes.recv_timeout(Duration::from_secs(10)).expect("a wake");
    }

    fn hand_over(&self) {
        let batch = self.queue.waiting_batch().expect("messages");
        assert!(self.desk.begin(PANEL));
        self.desk.hand_over(PANEL, self.queue.clone(), batch.ids, batch.text);
    }
}

#[test]
fn a_hook_waits_until_the_messages_are_typed() {
    let home = Home::new(PanelKind::Claude);
    let hook = home.hook(OWNER, PanelKind::Claude);
    home.woken();
    assert!(home.desk.asks_between_steps(PANEL));
    assert_eq!(
        home.desk.open_request(PANEL, Instant::now()),
        Some(PickupCarrier::Typed)
    );
    assert!(home.desk.begin(PANEL));
    assert_eq!(home.desk.open_request(PANEL, Instant::now()), None, "only one time");
    assert!(!hook.is_finished(), "the agent waits for the Enter");
    home.desk.finish(PANEL, PickupAnswer::Typed);
    assert_eq!(hook.join().expect("hook"), None, "the hook itself gives no text");
}

#[test]
fn a_hook_gets_all_messages_as_one_text_and_they_leave_the_queue() {
    let home = Home::new(PanelKind::Agy);
    let hook = home.hook(OWNER, PanelKind::Agy);
    home.woken();
    home.hand_over();
    assert_eq!(
        hook.join().expect("hook").as_deref(),
        Some("Use blue\n\nOnly the locks")
    );
    assert!(home.queue.is_empty());
}

#[test]
fn messages_come_back_in_their_order_when_the_hook_ends_before_it_has_them() {
    let home = Home::new(PanelKind::Agy);
    let mut stream = UnixStream::connect(home.socket()).expect("connect");
    let call = PickupCall {
        panel: PANEL.into(),
        owner: OWNER.into(),
        carrier: PickupCarrier::Hook,
        announces: false,
    };
    let line = serde_json::to_string(&call).expect("json") + "\n";
    stream.write_all(line.as_bytes()).expect("call");
    home.woken();
    home.hand_over();
    let mut answer = String::new();
    BufReader::new(stream.try_clone().expect("clone"))
        .read_line(&mut answer)
        .expect("answer");
    assert!(answer.contains("Use blue"));
    let _ = home.queue.enqueue("Later".into(), Vec::new(), None).expect("queued");
    drop(stream);
    let end = Instant::now() + Duration::from_secs(10);
    while home.queue.len() < 3 && Instant::now() < end {
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(home.queue.previews(), ["Use blue", "Only the locks", "Later"]);
}

#[test]
fn a_message_that_the_person_took_out_does_not_go_to_the_hook() {
    let home = Home::new(PanelKind::Agy);
    let hook = home.hook(OWNER, PanelKind::Agy);
    home.woken();
    let batch = home.queue.waiting_batch().expect("messages");
    let _ = home.queue.remove_by_id(batch.ids[0]).expect("Edit");
    assert!(home.desk.begin(PANEL));
    home.desk.hand_over(PANEL, home.queue.clone(), batch.ids, batch.text);
    assert_eq!(hook.join().expect("hook"), None);
    assert_eq!(home.queue.previews(), ["Only the locks"]);
}

#[test]
fn another_launch_and_a_panel_without_messages_get_nothing_at_once() {
    let home = Home::new(PanelKind::Claude);
    assert_eq!(home.hook("owner-2", PanelKind::Claude).join().expect("hook"), None);
    assert!(!home.desk.asks_between_steps(PANEL), "another launch");

    home.desk.set_waiting(HashSet::new());
    let since = Instant::now();
    assert_eq!(home.hook(OWNER, PanelKind::Claude).join().expect("hook"), None);
    assert!(since.elapsed() < BEGIN_BOUND, "no wait without a message");
    assert_eq!(home.desk.open_request(PANEL, Instant::now()), None);
    assert!(home.desk.asks_between_steps(PANEL));
}

#[test]
fn a_hook_finds_the_horizon_that_has_the_messages() {
    let home = Home::new(PanelKind::Agy);
    let others: Vec<_> = (0..3).map(|_| PickupDesk::new()).collect();
    for other in &others {
        other.serve(home.folder.path().to_path_buf(), || {});
    }
    let end = Instant::now() + Duration::from_secs(10);
    while std::fs::read_dir(socket_folder(home.folder.path()))
        .expect("folder")
        .count()
        < 4
    {
        assert!(Instant::now() < end, "no sockets");
        thread::sleep(Duration::from_millis(5));
    }
    let hook = home.hook(OWNER, PanelKind::Agy);
    home.woken();
    home.hand_over();
    assert!(hook.join().expect("hook").is_some());
}

#[test]
fn an_announcement_takes_no_message_and_does_not_wait() {
    let home = Home::new(PanelKind::Claude);
    let since = Instant::now();
    announce(home.folder.path(), PANEL, OWNER, PanelKind::Claude);
    assert!(since.elapsed() < BEGIN_BOUND);
    home.woken();
    assert!(home.desk.asks_between_steps(PANEL));
    assert_eq!(home.desk.open_request(PANEL, Instant::now()), None);
    assert_eq!(home.queue.len(), 2);
}

#[test]
fn a_hook_ends_when_the_app_does_not_begin() {
    let home = Home::new(PanelKind::Claude);
    let since = Instant::now();
    assert_eq!(home.hook(OWNER, PanelKind::Claude).join().expect("hook"), None);
    assert!(since.elapsed() >= BEGIN_BOUND);
    assert!(!home.desk.begin(PANEL), "nothing goes out for a hook that ended");
    assert_eq!(home.queue.len(), 2);
}

#[test]
fn a_new_socket_removes_the_socket_of_an_ended_horizon_and_keeps_a_live_one() {
    let home = tempfile::tempdir().expect("home");
    let folder = socket_folder(home.path());
    let live = server::bind(&folder).expect("live");
    let ended = folder.join("ended.sock");
    drop(UnixListener::bind(&ended).expect("ended"));
    let _second = server::bind(&folder).expect("second");
    assert!(!ended.exists());
    assert_eq!(std::fs::read_dir(&folder).expect("folder").count(), 2);
    let mode = std::fs::metadata(&folder).expect("folder").permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    drop(live);
}

#[test]
fn each_agent_has_a_way_to_take_a_message_between_two_steps() {
    for (kind, carrier) in [
        (PanelKind::Claude, Some(PickupCarrier::Typed)),
        (PanelKind::Codex, Some(PickupCarrier::Typed)),
        (PanelKind::Pi, Some(PickupCarrier::Typed)),
        (PanelKind::Grok, Some(PickupCarrier::Typed)),
        (PanelKind::Agy, Some(PickupCarrier::Hook)),
        (PanelKind::Shell, None),
    ] {
        assert_eq!(PickupCarrier::of(kind), carrier, "{kind:?}");
    }
}
