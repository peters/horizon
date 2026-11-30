use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::machine_watch::{
    MAX_LINE_BYTES, MAX_REFUSAL_BYTES, MAX_WATCHED_MACHINES, MachineWatch, MachineWatchLink, STOP_TIMEOUT,
    WatchRefusal, WatchTarget, WatchedAgentState,
};

fn fast_delay(_attempt: u32) -> Duration {
    Duration::from_millis(25)
}

fn write_script(dir: &Path, name: &str, body: &str) -> String {
    let path = dir.join(name);
    std::fs::write(&path, body).expect("write script");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    path.display().to_string()
}

fn wait_until(what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if cond() {
            return;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    panic!("timed out waiting for {what}");
}

fn dummy_target(name: &str) -> WatchTarget {
    WatchTarget {
        machine: name.to_owned(),
        args: vec![name.to_owned(), "sh".to_owned()],
    }
}

#[test]
fn starts_zero_threads_when_empty_or_disabled() {
    let watch = MachineWatch::with_program("/bin/false");
    assert_eq!(watch.active_reader_count(), 0);

    watch.reconcile_targets(&[], true);
    assert_eq!(watch.active_reader_count(), 0);
    assert!(watch.snapshot().machines.is_empty());

    watch.reconcile_targets(&[dummy_target("box-1")], false);
    assert_eq!(watch.active_reader_count(), 0);
    assert!(watch.snapshot().machines.is_empty());
}

#[test]
fn drops_malformed_and_overlong_reports_keeps_previous_and_stops_cleanly() {
    let temp = tempfile::tempdir().expect("tempdir");
    let overlong_len = MAX_LINE_BYTES + 256;
    let script = write_script(
        temp.path(),
        "fake-ssh.sh",
        &format!(
            r"#!/bin/sh
cat >/dev/null
printf 'HZ\t1\nS\tbuild\nS\tagent-1\n'
printf 'P\t%%0\tbuild\tcargo\t/workspace/horizon\tbuild\t\n'
printf 'P\t%%1\tagent-1\tclaude\t/workspace/app\t\tworking\nZ\n'
printf 'B\n'
printf 'HZ\t99\nZ\n'
printf 'HZ\t1\nS\t'
head -c {overlong_len} /dev/zero | tr '\0' 'a'
printf '\nZ\n'
printf 'HZ\t1\nS\tbuild\nS\tagent-1\n'
printf 'P\t%%0\tbuild\tcargo\t/workspace/horizon\tbuild\t\n'
printf 'P\t%%1\tagent-1\tclaude\t/workspace/app\t\tdone\nZ\n'
exec sleep 30
"
        ),
    );

    let watch = MachineWatch::with_program_and_delay(script, fast_delay);
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_cb = Arc::clone(&wakes);
    watch.set_on_change(Arc::new(move || {
        wakes_cb.fetch_add(1, Ordering::Relaxed);
    }));

    watch.reconcile_targets(&[dummy_target("gpu-1")], true);
    assert_eq!(watch.active_reader_count(), 1);

    wait_until("agent-1 reaches Done after valid/malformed/overlong sequence", || {
        watch
            .snapshot()
            .sessions("gpu-1")
            .iter()
            .find(|s| s.name == "agent-1")
            .and_then(|s| s.agent.as_ref())
            .is_some_and(|a| a.state == WatchedAgentState::Done)
    });

    let snap = watch.snapshot();
    assert_eq!(snap.machine("gpu-1").map(|m| m.link), Some(MachineWatchLink::Connected));
    let names: Vec<&str> = snap.sessions("gpu-1").iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, vec!["agent-1", "build"]);
    assert!(wakes.load(Ordering::Relaxed) >= 2);

    // Stopping kills the sleeping child well within STOP_TIMEOUT.
    let started = Instant::now();
    watch.stop_all();
    assert!(started.elapsed() < STOP_TIMEOUT);
    assert_eq!(watch.active_reader_count(), 0);
    assert!(watch.snapshot().machines.is_empty());
}

#[test]
fn enforces_max_watched_machines_and_classifies_large_stderr_refusal() {
    let temp = tempfile::tempdir().expect("tempdir");
    let padding = MAX_REFUSAL_BYTES * 4;
    let script = write_script(
        temp.path(),
        "refuse-ssh.sh",
        &format!(
            r"#!/bin/sh
cat >/dev/null
head -c {padding} /dev/zero | tr '\0' 'x' >&2
printf '\nHost key verification failed.\n' >&2
exit 255
"
        ),
    );

    let watch = MachineWatch::with_program_and_delay(script, fast_delay);
    let mut targets = Vec::new();
    for i in 1..=(MAX_WATCHED_MACHINES + 2) {
        targets.push(dummy_target(&format!("box-{i:02}")));
    }
    watch.reconcile_targets(&targets, true);
    assert_eq!(watch.active_reader_count(), MAX_WATCHED_MACHINES);

    wait_until("first machine classified as HostNotTrusted", || {
        watch.snapshot().machine("box-01").map(|m| m.link)
            == Some(MachineWatchLink::Refused(WatchRefusal::HostNotTrusted))
    });

    let snap = watch.snapshot();
    assert_eq!(
        snap.machine(&format!("box-{:02}", MAX_WATCHED_MACHINES + 1))
            .map(|m| m.link),
        Some(MachineWatchLink::LimitReached)
    );
    assert_eq!(
        snap.machine(&format!("box-{:02}", MAX_WATCHED_MACHINES + 2))
            .map(|m| m.link),
        Some(MachineWatchLink::LimitReached)
    );

    watch.stop_all();
    assert_eq!(watch.active_reader_count(), 0);
}
