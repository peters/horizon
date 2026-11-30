use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::machine_watch::{
    MachineNote, MachineWatchLink, PaneReport, Report, Shared, WatchRefusal, WatchedAgentState,
};

#[test]
fn classifies_ssh_refusal_reasons_with_changed_key_precedence() {
    let changed = "\
@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@
@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @
@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@
Host key verification failed.
";
    assert_eq!(WatchRefusal::of_ssh(changed), WatchRefusal::HostKeyChanged);
    assert_eq!(WatchRefusal::HostKeyChanged.code(), "host_key_changed");

    let untrusted = concat!(
        "No ECDSA host key is known for 203.0.113.42 and you have requested strict checking.\n",
        "Host key verification failed.\n",
    );
    assert_eq!(WatchRefusal::of_ssh(untrusted), WatchRefusal::HostNotTrusted);
    assert_eq!(WatchRefusal::HostNotTrusted.code(), "host_not_trusted");

    let auth = "root@203.0.113.42: Permission denied (publickey).\n";
    assert_eq!(WatchRefusal::of_ssh(auth), WatchRefusal::AuthFailed);
    assert_eq!(WatchRefusal::AuthFailed.code(), "auth_failed");

    let timeout = "ssh: connect to host 203.0.113.42 port 22: Connection timed out\n";
    assert_eq!(WatchRefusal::of_ssh(timeout), WatchRefusal::Other);
}

#[test]
fn wakes_only_when_snapshot_changes_and_clears_sessions_on_disconnect() {
    let shared = Shared::new();
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_cb = Arc::clone(&wakes);
    shared.set_on_change(Arc::new(move || {
        wakes_cb.fetch_add(1, Ordering::Relaxed);
    }));

    shared.set_link("gpu-box", MachineWatchLink::Connecting);
    assert_eq!(wakes.load(Ordering::Relaxed), 1);
    assert_eq!(shared.snapshot().version, 1);

    // Repeating same link causes zero wakes and no version bump.
    shared.set_link("gpu-box", MachineWatchLink::Connecting);
    assert_eq!(wakes.load(Ordering::Relaxed), 1);
    assert_eq!(shared.snapshot().version, 1);

    // Report with one blocked agent session updates snapshot & totals.
    let report = Report {
        note: None,
        sessions: vec!["build".to_owned(), "dev".to_owned()],
        panes: vec![PaneReport {
            pane: "%0".to_owned(),
            session: "dev".to_owned(),
            command: "claude".to_owned(),
            cwd: "/workspace/app".to_owned(),
            title: String::new(),
            claim: Some(WatchedAgentState::NeedsYou),
            command_lines: Vec::new(),
            rows: Vec::new(),
        }],
    };
    shared.apply_report("gpu-box", &report);
    assert_eq!(wakes.load(Ordering::Relaxed), 2);
    let snap = shared.snapshot();
    assert_eq!(snap.version, 2);
    assert_eq!(snap.needs_you, 1);
    assert_eq!(snap.done, 0);
    assert_eq!(snap.sessions("gpu-box").len(), 2);

    // Identical report and heartbeat cause ZERO wakes.
    shared.apply_report("gpu-box", &report);
    shared.answered("gpu-box");
    assert_eq!(wakes.load(Ordering::Relaxed), 2);
    assert_eq!(shared.snapshot().version, 2);

    // NoServer clears sessions and changes link.
    shared.apply_report(
        "gpu-box",
        &Report {
            note: Some(MachineNote::NoServer),
            sessions: Vec::new(),
            panes: Vec::new(),
        },
    );
    assert_eq!(wakes.load(Ordering::Relaxed), 3);
    assert_eq!(
        shared.snapshot().machine("gpu-box").map(|m| m.link),
        Some(MachineWatchLink::NoServer)
    );
    assert!(shared.snapshot().sessions("gpu-box").is_empty());

    // Offline clears any sessions.
    shared.apply_report("gpu-box", &report);
    shared.set_link("gpu-box", MachineWatchLink::Offline);
    assert_eq!(
        shared.snapshot().machine("gpu-box").map(|m| m.link),
        Some(MachineWatchLink::Offline)
    );
    assert!(shared.snapshot().sessions("gpu-box").is_empty());
}
