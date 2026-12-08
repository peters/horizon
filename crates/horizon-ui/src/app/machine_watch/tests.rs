use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use egui::RawInput;
use horizon_core::machine_watch::{MachineWatch, MachineWatchLink, WatchRefusal, WatchedAgentState};
use horizon_core::notify::{Notice, Sink};
use horizon_core::{
    NotificationSetting, PanelKind, RemoteHost, RemoteHostSources, RemoteHostStatus, RuntimeState, SshConnection,
    SshConnectionStatus, StartupDecision,
};

use crate::app::notify::Notifications;
use crate::app::test_support::{raw_input, run_app_frame_with_input, test_app_with_startup};

use super::MachineWatchController;

#[derive(Clone, Default)]
struct RecordingSink(Arc<Mutex<Vec<String>>>);

impl RecordingSink {
    fn notices(&self) -> Vec<String> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl Sink for RecordingSink {
    fn send(&self, notice: Notice) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).push(notice.body);
    }
}

fn ephemeral() -> StartupDecision {
    StartupDecision::Ephemeral {
        runtime_state: Box::new(RuntimeState::default()),
    }
}

fn registered_host(name: &str) -> RemoteHost {
    RemoteHost {
        label: name.to_owned(),
        ssh_connection: SshConnection {
            host: "127.0.0.1".to_owned(),
            port: Some(2222),
            user: Some("root".to_owned()),
            identity_file: Some("/tmp/fake-key".to_owned()),
            extra_args: vec![
                "-o".to_owned(),
                "IdentitiesOnly=yes".to_owned(),
                "-o".to_owned(),
                "IdentityAgent=none".to_owned(),
                "-o".to_owned(),
                "UserKnownHostsFile=/tmp/fake-kh".to_owned(),
            ],
            ..SshConnection::default()
        },
        sources: RemoteHostSources {
            machines_file: true,
            ssh_config: false,
            tailscale: false,
        },
        status: RemoteHostStatus::Online,
        last_seen_secs: None,
        os: None,
        hostname: None,
        tags: Vec::new(),
        ips: Vec::new(),
        default_folder: Some("/workspace/repo".to_owned()),
        machine_facts: None,
    }
}

fn wait_until(what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if cond() {
            return;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    panic!("timed out waiting for {what}");
}

#[test]
fn zero_threads_and_zero_repaints_when_catalog_has_no_registered_machines() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    let repaints = Arc::new(AtomicUsize::new(0));
    let repaints_cb = Arc::clone(&repaints);
    ctx.set_request_repaint_callback(move |_| {
        repaints_cb.fetch_add(1, Ordering::Relaxed);
    });

    app.poll_machine_watch(&ctx);
    app.poll_machine_watch(&ctx);

    assert!(app.machine_watch.worker.is_none());
    assert_eq!(app.machine_watch.watch.active_reader_count(), 0);
    assert_eq!(repaints.load(Ordering::Relaxed), 0);
}

#[test]
fn open_watched_machine_session_attaches_once_and_re_focuses_on_second_click() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    app.initial_pan_done = true;
    app.root_viewport_stabilizer = None;
    app.remote_hosts_catalog.hosts.push(registered_host("gpu-box"));

    assert!(app.open_watched_machine_session("gpu-box", "Bad Name", &ctx).is_none());

    let first = app
        .open_watched_machine_session("gpu-box", "build", &ctx)
        .expect("opens new tmux attach panel");
    assert_eq!(app.board.panels.len(), 1);
    let panel = app.board.panel(first).expect("panel");
    assert_eq!(panel.kind, PanelKind::Ssh);
    assert_eq!(panel.machine(), Some("gpu-box"));
    assert_eq!(panel.machine_session(), None);
    assert!(panel.attaches_a_tmux_session());
    assert_eq!(
        panel.ssh_connection.as_ref().and_then(|c| c.remote_command.as_deref()),
        Some("tmux -u new-session -A -s build \\; set-option status off")
    );
    assert!(app.open_machine_sessions_for("gpu-box").contains("build"));

    // Create another workspace/panel and shift focus away, then re-click `build`.
    let second_ws = app.board.create_workspace("other");
    let other_panel = app
        .board
        .create_panel(
            horizon_core::PanelOptions {
                kind: PanelKind::Device,
                command: Some("127.0.0.1:5900".to_owned()),
                ..horizon_core::PanelOptions::default()
            },
            second_ws,
        )
        .expect("other panel");
    app.board.focus(other_panel);
    assert_eq!(app.board.focused, Some(other_panel));

    let focused = app
        .open_watched_machine_session("gpu-box", "build", &ctx)
        .expect("focuses existing panel");
    assert_eq!(focused, first);
    assert_eq!(app.board.panels.len(), 2, "must not open a duplicate panel");
    assert_eq!(app.board.focused, Some(first));
}

#[cfg(unix)]
fn write_mock_ssh_script(
    dir: &std::path::Path,
    attached_trigger: &std::path::Path,
    unattached_trigger: &std::path::Path,
) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt as _;

    let script_path = dir.join("mock-ssh.sh");
    std::fs::write(
        &script_path,
        format!(
            r"#!/bin/sh
cat >/dev/null
printf 'HZ\t1\nS\tagent-unattached\nS\tagent-attached\n'
printf 'P\t%%0\tagent-unattached\tclaude\t/workspace/a\t\tworking\n'
printf 'P\t%%1\tagent-attached\tclaude\t/workspace/b\t\tworking\nZ\n'
while [ ! -f '{attached}' ]; do sleep 0.05; done
printf 'HZ\t1\nS\tagent-unattached\nS\tagent-attached\n'
printf 'P\t%%0\tagent-unattached\tclaude\t/workspace/a\t\tworking\n'
printf 'P\t%%1\tagent-attached\tclaude\t/workspace/b\t\tblocked\nZ\n'
while [ ! -f '{unattached}' ]; do sleep 0.05; done
printf 'HZ\t1\nS\tagent-unattached\nS\tagent-attached\n'
printf 'P\t%%0\tagent-unattached\tclaude\t/workspace/a\t\tdone\n'
printf 'P\t%%1\tagent-attached\tclaude\t/workspace/b\t\tblocked\nZ\n'
exec sleep 30
",
            attached = attached_trigger.display(),
            unattached = unattached_trigger.display(),
        ),
    )
    .expect("write mock ssh");
    std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    script_path
}

#[cfg(unix)]
fn attach_session_in_second_workspace(app: &mut crate::app::HorizonApp, ctx: &egui::Context) -> horizon_core::PanelId {
    let local_ws = app.board.create_workspace("local");
    let _local_panel = app
        .board
        .create_panel(
            horizon_core::PanelOptions {
                kind: PanelKind::Device,
                command: Some("127.0.0.1:5900".to_owned()),
                ..horizon_core::PanelOptions::default()
            },
            local_ws,
        )
        .expect("local panel");
    let cloud_ws = app.board.create_workspace("cloud");
    app.board.focus_workspace(cloud_ws);
    app.open_watched_machine_session("gpu-box", "agent-attached", ctx)
        .expect("attach panel")
}

#[cfg(unix)]
#[test]
fn unfocused_notifications_cover_attached_and_unattached_remote_sessions_without_duplicates() {
    let (temp, ctx, mut app) = test_app_with_startup(ephemeral());
    app.initial_pan_done = true;
    app.root_viewport_stabilizer = None;

    let attached_trigger = temp.path().join("trigger-attached");
    let unattached_trigger = temp.path().join("trigger-unattached");
    let script_path = write_mock_ssh_script(temp.path(), &attached_trigger, &unattached_trigger);

    let watch = Arc::new(MachineWatch::with_program_and_delay(
        script_path.display().to_string(),
        |_| Duration::from_millis(50),
    ));
    let sink = RecordingSink::default();
    app.notifications = Notifications::with_sink(Box::new(sink.clone()));
    app.machine_watch = MachineWatchController::with_watch(Arc::clone(&watch));
    app.remote_hosts_last_refresh = Some(Instant::now());
    app.remote_hosts_catalog.hosts.push(registered_host("gpu-box"));
    let attached = attach_session_in_second_workspace(&mut app, &ctx);

    let mut frame_input = raw_input([1200.0, 800.0], None);
    frame_input.focused = false;
    let _ = run_app_frame_with_input(&ctx, &mut app, frame_input);

    wait_until("initial Working snapshot arrives", || {
        watch.snapshot().machine("gpu-box").map(|m| m.link) == Some(MachineWatchLink::Connected)
    });
    app.poll_machine_watch(&ctx);
    assert!(sink.notices().is_empty());
    assert_eq!(
        app.panel_attention_of(app.board.panel(attached).expect("panel")),
        horizon_core::Attention::Working
    );

    // 1. Transition the ATTACHED session to `blocked` (NeedsYou) while unfocused in `logic_pass`.
    std::fs::write(&attached_trigger, b"go").expect("attached trigger");
    wait_until("attached NeedsYou snapshot arrives", || {
        watch
            .snapshot()
            .sessions("gpu-box")
            .iter()
            .find(|s| s.name == "agent-attached")
            .and_then(|s| s.agent.as_ref())
            .is_some_and(|a| a.state == WatchedAgentState::NeedsYou)
    });

    let unfocused = RawInput {
        focused: false,
        time: Some(ctx.input(|i| i.time)),
        ..RawInput::default()
    };
    let _ = ctx.run_logic(&unfocused, |ctx| app.logic_pass(ctx));
    assert!(app.notifications.waiting());
    assert_eq!(
        app.panel_attention_of(app.board.panel(attached).expect("panel")),
        horizon_core::Attention::NeedsYou
    );

    let flush_1 = Instant::now() + horizon_core::notify::GROUP + Duration::from_millis(50);
    app.notifications.poll(true, flush_1, &ctx);
    assert_eq!(
        sink.notices(),
        vec!["agent-attached \u{00B7} gpu-box needs you \u{00B7} cloud".to_owned()],
    );

    // 2. Transition the UNATTACHED session to `done` while unfocused; attached stays `blocked` without re-notifying.
    std::fs::write(&unattached_trigger, b"go").expect("unattached trigger");
    wait_until("unattached Done snapshot arrives", || {
        watch
            .snapshot()
            .sessions("gpu-box")
            .iter()
            .find(|s| s.name == "agent-unattached")
            .and_then(|s| s.agent.as_ref())
            .is_some_and(|a| a.state == WatchedAgentState::Done)
    });
    let _ = ctx.run_logic(&unfocused, |ctx| app.logic_pass(ctx));
    let flush_2 = flush_1 + horizon_core::notify::SPACING + horizon_core::notify::GROUP + Duration::from_millis(50);
    app.notifications.poll(true, flush_2, &ctx);
    assert_eq!(
        sink.notices(),
        vec![
            "agent-attached \u{00B7} gpu-box needs you \u{00B7} cloud".to_owned(),
            "gpu-box \u{00B7} agent-unattached is done".to_owned(),
        ],
    );

    app.template_config.features.watch_machine_sessions = false;
    app.poll_machine_watch(&ctx);
    wait_until("readers stopped when feature disabled", || {
        watch.active_reader_count() == 0 && watch.snapshot().machines.is_empty()
    });

    app.template_config.features.notifications = NotificationSetting::Off;
    app.note_panel_changes(
        vec![(
            "gpu-box \u{00B7} agent-unattached".to_owned(),
            horizon_core::ChangeKind::NeedsYou,
        )],
        &ctx,
    );
    assert!(!app.notifications.waiting());
}

#[cfg(unix)]
fn write_reconnect_ssh_script(
    dir: &std::path::Path,
    drop_trigger: &std::path::Path,
    reconnect_trigger: &std::path::Path,
) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt as _;

    let script_path = dir.join("mock-reconnect-ssh.sh");
    let count_path = dir.join("connect-count");
    std::fs::write(
        &script_path,
        format!(
            r"#!/bin/sh
cat >/dev/null
if [ ! -f '{count}' ]; then
  printf '1' > '{count}'
  printf 'HZ\t1\nS\tblocked-job\nS\tworking-job\n'
  printf 'P\t%%0\tblocked-job\tclaude\t/workspace/a\t\tblocked\n'
  printf 'P\t%%1\tworking-job\tcodex\t/workspace/b\t{spinner} Working | b\t\nZ\n'
  while [ ! -f '{drop}' ]; do sleep 0.02; done
  exit 255
fi
while [ ! -f '{reconnect}' ]; do sleep 0.02; done
printf 'HZ\t1\nS\tblocked-job\nS\tworking-job\n'
printf 'P\t%%0\tblocked-job\tclaude\t/workspace/a\t\tblocked\n'
printf 'P\t%%1\tworking-job\tcodex\t/workspace/b\tb\t\nZ\n'
exec sleep 30
",
            count = count_path.display(),
            spinner = '\u{280B}',
            drop = drop_trigger.display(),
            reconnect = reconnect_trigger.display(),
        ),
    )
    .expect("write reconnect mock ssh");
    std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    script_path
}

#[cfg(unix)]
#[test]
fn reconnect_after_offline_deduplicates_needs_you_and_notifies_working_to_done_once() {
    let (temp, ctx, mut app) = test_app_with_startup(ephemeral());
    app.initial_pan_done = true;
    app.root_viewport_stabilizer = None;

    let drop_trigger = temp.path().join("drop");
    let reconnect_trigger = temp.path().join("reconnect");
    let script_path = write_reconnect_ssh_script(temp.path(), &drop_trigger, &reconnect_trigger);

    let watch = Arc::new(MachineWatch::with_program_and_delay(
        script_path.display().to_string(),
        |_| Duration::from_millis(40),
    ));
    let sink = RecordingSink::default();
    app.notifications = Notifications::with_sink(Box::new(sink.clone()));
    app.machine_watch = MachineWatchController::with_watch(Arc::clone(&watch));
    app.remote_hosts_last_refresh = Some(Instant::now());
    app.remote_hosts_catalog.hosts.push(registered_host("gpu-box"));

    let mut unfocused_frame = raw_input([1200.0, 800.0], None);
    unfocused_frame.focused = false;
    let _ = run_app_frame_with_input(&ctx, &mut app, unfocused_frame);

    wait_until("initial blocked and working sessions arrive", || {
        watch.snapshot().machine("gpu-box").map(|m| m.link) == Some(MachineWatchLink::Connected)
    });
    app.poll_machine_watch(&ctx);
    let flush_1 = Instant::now() + horizon_core::notify::GROUP + Duration::from_millis(50);
    app.notifications.poll(false, flush_1, &ctx);
    assert_eq!(
        sink.notices(),
        vec!["gpu-box \u{00B7} blocked-job needs you".to_owned()],
        "initial NeedsYou notifies once"
    );

    // Drop the SSH connection so the machine transitions to Offline.
    std::fs::write(&drop_trigger, b"drop").expect("drop trigger");
    wait_until("machine transitions to Offline", || {
        watch.snapshot().machine("gpu-box").map(|m| m.link) == Some(MachineWatchLink::Offline)
    });
    app.poll_machine_watch(&ctx);
    assert!(watch.snapshot().sessions("gpu-box").is_empty());

    // Reconnect: blocked-job is still NeedsYou (must NOT re-notify), while
    // working-job finished offline (must transition to Done and notify once).
    std::fs::write(&reconnect_trigger, b"reconnect").expect("reconnect trigger");
    wait_until("machine reconnects with Done working-job", || {
        let snap = watch.snapshot();
        snap.machine("gpu-box").map(|m| m.link) == Some(MachineWatchLink::Connected)
            && snap
                .sessions("gpu-box")
                .iter()
                .find(|s| s.name == "working-job")
                .and_then(|s| s.agent.as_ref())
                .is_some_and(|a| a.state == WatchedAgentState::Done)
    });
    app.poll_machine_watch(&ctx);
    let flush_2 = flush_1 + horizon_core::notify::GROUP + Duration::from_millis(50);
    app.notifications.poll(false, flush_2, &ctx);
    assert_eq!(
        sink.notices(),
        vec![
            "gpu-box \u{00B7} blocked-job needs you".to_owned(),
            "gpu-box \u{00B7} working-job is done".to_owned(),
        ],
        "reconnect must not duplicate NeedsYou and must emit Done once for working-job"
    );
}

#[cfg(unix)]
fn write_refusal_retry_ssh_script(
    dir: &std::path::Path,
    attempts_path: &std::path::Path,
    release_second_path: &std::path::Path,
) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt as _;

    let script_path = dir.join("mock-refusal-retry-ssh.sh");
    std::fs::write(
        &script_path,
        format!(
            r#"#!/bin/sh
cat >/dev/null
printf 'x\n' >> '{attempts}'
n=$(wc -l < '{attempts}' | tr -d ' ')
if [ "$n" = "2" ]; then
  while [ ! -f '{release}' ]; do sleep 0.02; done
fi
printf 'Permission denied (publickey).\n' >&2
exit 255
"#,
            attempts = attempts_path.display(),
            release = release_second_path.display(),
        ),
    )
    .expect("write refusal retry mock ssh");
    std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    script_path
}

#[cfg(unix)]
fn attempt_count(path: &std::path::Path) -> usize {
    std::fs::read_to_string(path).map_or(0, |contents| contents.lines().count())
}

#[cfg(unix)]
#[test]
fn permanent_refusal_retries_only_once_while_same_ssh_panel_stays_connected() {
    let (temp, ctx, mut app) = test_app_with_startup(ephemeral());
    app.initial_pan_done = true;
    app.root_viewport_stabilizer = None;

    let attempts_path = temp.path().join("attempts");
    let release_second = temp.path().join("release-second");
    let script_path = write_refusal_retry_ssh_script(temp.path(), &attempts_path, &release_second);

    let watch = Arc::new(MachineWatch::with_program_and_delay(
        script_path.display().to_string(),
        |_| Duration::from_millis(25),
    ));
    app.machine_watch = MachineWatchController::with_watch(Arc::clone(&watch));
    app.remote_hosts_last_refresh = Some(Instant::now());
    app.remote_hosts_catalog.hosts.push(registered_host("gpu-box"));

    let panel_id = app
        .open_watched_machine_session("gpu-box", "shell", &ctx)
        .expect("open ssh panel");
    app.board.panel_mut(panel_id).expect("ssh panel").ssh_status = Some(SshConnectionStatus::Connecting);

    app.poll_machine_watch(&ctx);
    wait_until("initial AuthFailed refusal", || {
        watch.snapshot().machine("gpu-box").map(|m| m.link) == Some(MachineWatchLink::Refused(WatchRefusal::AuthFailed))
    });
    app.poll_machine_watch(&ctx);
    assert_eq!(attempt_count(&attempts_path), 1);
    assert!(app.machine_watch.retried_refusals.is_empty());

    // Once the interactive SSH panel connects, the controller retries exactly once.
    app.board.panel_mut(panel_id).expect("ssh panel").ssh_status = Some(SshConnectionStatus::Connected);
    app.poll_machine_watch(&ctx);
    wait_until("retry transitions to Connecting", || {
        attempt_count(&attempts_path) == 2
            && watch.snapshot().machine("gpu-box").map(|m| m.link) == Some(MachineWatchLink::Connecting)
    });

    // Polling while the retry is in flight (`Connecting`) must keep the retry guard.
    app.poll_machine_watch(&ctx);
    app.poll_machine_watch(&ctx);
    assert!(app.machine_watch.retried_refusals.contains("gpu-box"));

    // Letting the retry fail back to `Refused(AuthFailed)` must NOT re-trigger while
    // the same SSH panel stays `Connected`.
    std::fs::write(&release_second, b"go").expect("release second attempt");
    wait_until("second attempt fails back to AuthFailed", || {
        watch.snapshot().machine("gpu-box").map(|m| m.link) == Some(MachineWatchLink::Refused(WatchRefusal::AuthFailed))
    });
    for _ in 0..5 {
        app.poll_machine_watch(&ctx);
    }
    std::thread::sleep(Duration::from_millis(150));
    app.poll_machine_watch(&ctx);
    assert_eq!(
        attempt_count(&attempts_path),
        2,
        "Refused -> Retry -> Connecting -> Refused while the same panel stays connected must send only one Retry"
    );

    // Disconnecting the SSH panel clears the guard; reconnecting arms one fresh retry.
    app.board.panel_mut(panel_id).expect("ssh panel").ssh_status = Some(SshConnectionStatus::Disconnected);
    app.poll_machine_watch(&ctx);
    assert!(!app.machine_watch.retried_refusals.contains("gpu-box"));

    let version_before = watch.snapshot().version;
    app.board.panel_mut(panel_id).expect("ssh panel").ssh_status = Some(SshConnectionStatus::Connected);
    app.poll_machine_watch(&ctx);
    wait_until("third attempt runs after panel disconnect and reconnect", || {
        let snap = watch.snapshot();
        snap.version >= version_before + 2
            && attempt_count(&attempts_path) == 3
            && snap.machine("gpu-box").map(|m| m.link) == Some(MachineWatchLink::Refused(WatchRefusal::AuthFailed))
    });
    for _ in 0..3 {
        app.poll_machine_watch(&ctx);
    }
    std::thread::sleep(Duration::from_millis(100));
    app.poll_machine_watch(&ctx);
    assert_eq!(
        attempt_count(&attempts_path),
        3,
        "re-armed retry must also fire at most once while connected"
    );
}

#[cfg(unix)]
fn write_concurrent_seen_ssh_script(dir: &std::path::Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt as _;

    let script_path = dir.join("mock-concurrent-seen-ssh.sh");
    let d = dir.display();
    std::fs::write(
        &script_path,
        format!(
            r#"#!/bin/sh
cat >/dev/null
emit() {{
  printf 'HZ\t1\nS\tsession-a\nS\tsession-b\nS\tsession-c\nS\tsession-tick\n'
  printf 'P\t%%0\tsession-a\tclaude\t/workspace/a\t\t%s\n' "$1"
  printf 'P\t%%1\tsession-b\tclaude\t/workspace/b\t\t%s\n' "$2"
  printf 'P\t%%2\tsession-c\tclaude\t/workspace/c\t\t%s\n' "$3"
  printf 'P\t%%3\tsession-tick\tclaude\t/workspace/t\t\t%s\nZ\n' "$4"
}}
emit working working working working
emit done working done working
while [ ! -f '{d}/b_needs_1' ]; do sleep 0.02; done
emit done blocked done working
while [ ! -f '{d}/unfocused_1' ]; do sleep 0.02; done
emit done blocked done idle
while [ ! -f '{d}/b_working' ]; do sleep 0.02; done
emit done working done working
while [ ! -f '{d}/b_needs_2' ]; do sleep 0.02; done
emit done blocked done working
while [ ! -f '{d}/unfocused_2' ]; do sleep 0.02; done
emit done blocked done idle
exec sleep 30
"#
        ),
    )
    .expect("write concurrent seen script");
    std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    script_path
}

#[cfg(unix)]
fn watched_state(watch: &MachineWatch, session: &str) -> Option<WatchedAgentState> {
    watch
        .snapshot()
        .sessions("gpu-box")
        .iter()
        .find(|s| s.name == session)
        .and_then(|s| s.agent.as_ref())
        .map(|a| a.state)
}

#[cfg(unix)]
fn assert_no_stale_unfocused_notice(
    app: &mut crate::app::HorizonApp,
    ctx: &egui::Context,
    watch: &MachineWatch,
    gate: &std::path::Path,
    sink: &RecordingSink,
    flush_at: Instant,
) {
    std::fs::write(gate, b"1").expect("gate");
    wait_until("tick session Idle", || {
        watched_state(watch, "session-tick") == Some(WatchedAgentState::Idle)
    });
    let unfocused = RawInput {
        focused: false,
        time: Some(ctx.input(|i| i.time)),
        ..RawInput::default()
    };
    let _ = ctx.run_logic(&unfocused, |ctx| app.logic_pass(ctx));
    app.notifications.poll(true, flush_at, ctx);
    assert_eq!(sink.notices(), Vec::<String>::new());
}

#[cfg(unix)]
#[test]
fn marking_session_seen_preserves_concurrent_peer_transitions_and_suppresses_stale_notifications() {
    let (temp, ctx, mut app) = test_app_with_startup(ephemeral());
    app.initial_pan_done = true;
    app.root_viewport_stabilizer = None;

    let sink = RecordingSink::default();
    app.notifications = Notifications::with_sink(Box::new(sink.clone()));
    let script_path = write_concurrent_seen_ssh_script(temp.path());
    let watch = Arc::new(MachineWatch::with_program_and_delay(
        script_path.display().to_string(),
        |_| Duration::from_millis(20),
    ));
    app.machine_watch = MachineWatchController::with_watch(Arc::clone(&watch));
    app.remote_hosts_last_refresh = Some(Instant::now());
    let _ = run_app_frame_with_input(&ctx, &mut app, raw_input([1200.0, 800.0], None));
    app.remote_hosts_catalog.hosts.push(registered_host("gpu-box"));

    let ws = app.board.create_workspace("main");
    let local_panel = app
        .board
        .create_panel(
            horizon_core::PanelOptions {
                kind: PanelKind::Device,
                command: Some("127.0.0.1:5900".to_owned()),
                ..horizon_core::PanelOptions::default()
            },
            ws,
        )
        .expect("local panel");
    let panel_a = app
        .open_watched_machine_session("gpu-box", "session-a", &ctx)
        .expect("attach session-a");
    app.board.focus(local_panel);
    app.poll_machine_watch(&ctx);

    wait_until("initial Done/Working snapshot", || {
        watched_state(&watch, "session-a") == Some(WatchedAgentState::Done)
    });
    app.poll_machine_watch(&ctx);
    assert_eq!(
        app.panel_attention_of(app.board.panel(panel_a).expect("panel_a")),
        horizon_core::Attention::Done
    );

    // 1. `session-b` transitions Working -> NeedsYou right before `note_panel_attention_look(panel_a)`.
    std::fs::write(temp.path().join("b_needs_1"), b"1").expect("b_needs_1");
    wait_until("session-b NeedsYou #1", || {
        watched_state(&watch, "session-b") == Some(WatchedAgentState::NeedsYou)
    });
    app.note_panel_attention_look(panel_a);
    assert_eq!(
        app.panel_attention_of(app.board.panel(panel_a).expect("panel_a")),
        horizon_core::Attention::Idle
    );
    let waiting_b = app
        .unattached_waiting_machine_sessions()
        .into_iter()
        .find(|s| s.session == "session-b")
        .expect("session-b waiting");
    assert_eq!(waiting_b.attention, horizon_core::Attention::NeedsYou);
    assert!(waiting_b.since_millis > 0);

    let flush_1 = Instant::now() + horizon_core::notify::GROUP + Duration::from_millis(50);
    assert_no_stale_unfocused_notice(&mut app, &ctx, &watch, &temp.path().join("unfocused_1"), &sink, flush_1);

    // 2. Re-arm `session-b` to Working, then transition Working -> NeedsYou right before `open_watched_machine_session`.
    std::fs::write(temp.path().join("b_working"), b"1").expect("b_working");
    wait_until("session-b Working", || {
        watched_state(&watch, "session-b") == Some(WatchedAgentState::Working)
    });
    let focused = RawInput {
        focused: true,
        time: Some(ctx.input(|i| i.time)),
        ..RawInput::default()
    };
    let _ = ctx.run_logic(&focused, |ctx| app.poll_machine_watch(ctx));

    std::fs::write(temp.path().join("b_needs_2"), b"1").expect("b_needs_2");
    wait_until("session-b NeedsYou #2", || {
        watched_state(&watch, "session-b") == Some(WatchedAgentState::NeedsYou)
    });
    let panel_c = app
        .open_watched_machine_session("gpu-box", "session-c", &ctx)
        .expect("attach session-c");
    assert_eq!(
        app.panel_attention_of(app.board.panel(panel_c).expect("panel_c")),
        horizon_core::Attention::Idle
    );
    let waiting_b_2 = app
        .unattached_waiting_machine_sessions()
        .into_iter()
        .find(|s| s.session == "session-b")
        .expect("session-b waiting");
    assert!(waiting_b_2.since_millis > 0);

    let flush_2 = flush_1 + horizon_core::notify::SPACING + horizon_core::notify::GROUP + Duration::from_millis(50);
    assert_no_stale_unfocused_notice(&mut app, &ctx, &watch, &temp.path().join("unfocused_2"), &sink, flush_2);
}

#[test]
fn latest_agent_activity_survives_session_exit_and_drops_when_machine_unwatched() {
    use horizon_core::machine_watch::{MachineWatchSnapshot, MachineWatchState, WatchedAgent, WatchedSession};

    let (_temp, _ctx, mut app) = test_app_with_startup(ephemeral());
    let t0 = 1_765_000_000_000_i64;

    let session = |name: &str, state: WatchedAgentState| WatchedSession {
        name: name.to_owned(),
        agent: Some(WatchedAgent {
            kind: PanelKind::Claude,
            state,
            label: "app".to_owned(),
        }),
        folder: None,
        command: None,
    };
    let machine = |name: &str, sessions: Vec<WatchedSession>| MachineWatchState {
        machine: name.to_owned(),
        link: MachineWatchLink::Connected,
        sessions,
    };

    // First observation: GPU-Box is NeedsYou, Idle-Box is Idle.
    app.observe_machine_watch_snapshot_at(
        Arc::new(MachineWatchSnapshot {
            version: 1,
            machines: vec![
                machine("GPU-Box", vec![session("agent-1", WatchedAgentState::NeedsYou)]),
                machine("Idle-Box", vec![session("agent-2", WatchedAgentState::Idle)]),
            ],
            needs_you: 1,
            done: 0,
        }),
        t0,
    );
    assert_eq!(app.machine_watch.latest_agent_activity_millis("gpu-box"), None);
    assert_eq!(app.machine_watch.latest_agent_activity_millis("idle-box"), None);

    // Both sessions disappear at t1:
    // - GPU-Box was NeedsYou -> records t1 (case-insensitive lookup matches).
    // - Idle-Box was first-observed Idle -> does not record.
    let t1 = t0 + 60_000;
    app.observe_machine_watch_snapshot_at(
        Arc::new(MachineWatchSnapshot {
            version: 2,
            machines: vec![machine("GPU-Box", Vec::new()), machine("Idle-Box", Vec::new())],
            needs_you: 0,
            done: 0,
        }),
        t1,
    );
    assert_eq!(app.machine_watch.latest_agent_activity_millis("gpu-box"), Some(t1));
    assert_eq!(app.machine_watch.latest_agent_activity_millis("GPU-BOX"), Some(t1));
    assert_eq!(app.machine_watch.latest_agent_activity_millis("idle-box"), None);

    // GPU-Box leaves the watch set at t2 -> its activity entry is dropped.
    let t2 = t1 + 60_000;
    app.observe_machine_watch_snapshot_at(
        Arc::new(MachineWatchSnapshot {
            version: 3,
            machines: vec![machine("Idle-Box", Vec::new())],
            needs_you: 0,
            done: 0,
        }),
        t2,
    );
    assert_eq!(app.machine_watch.latest_agent_activity_millis("gpu-box"), None);
}
