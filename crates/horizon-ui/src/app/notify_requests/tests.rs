use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use horizon_core::browser::manifest::AgentIdentity;
use horizon_core::browser::manifest::notify::NotifyInput;
use horizon_core::push_alerts::relay::PushTarget;
use horizon_core::push_alerts::runtime::PUSH_ALERTS_FILENAME;
use horizon_core::push_alerts::store::PersistedPushState;
use horizon_core::sync::{SyncHomeConfig, SyncHomeService};
use horizon_core::{PanelId, PanelKind, PanelOptions, browser_actor};

use super::*;
use crate::app::test_support::{test_app, wake_counter};

const TIMEOUT: Duration = Duration::from_secs(60);

fn add_panel(app: &mut HorizonApp, kind: PanelKind) -> PanelId {
    let workspace = app.board.create_workspace("example/board");
    let options = PanelOptions {
        name: Some("Board agent".into()),
        kind,
        command: Some("/bin/sh".into()),
        args: vec!["-c".into(), "read -r _".into()],
        ..PanelOptions::default()
    };
    app.board.create_panel(options, workspace).expect("create panel")
}

fn request(app: &HorizonApp, panel: PanelId, message: &str) -> notify::Request {
    let local_id = &app.board.panel(panel).expect("panel").local_id;
    notify::Request {
        request_id: format!("action-{}", message.len()),
        actor: browser_actor(local_id),
        host_instance: manifest::host_instance().to_owned(),
        deadline_at_millis: manifest::now_millis() + 60_000,
        input: NotifyInput {
            message: message.into(),
        },
    }
}

/// A home whose alerts go to a relay address on this computer where nothing listens.
fn attach_home(app: &mut HorizonApp, root: &Path, registered: bool) {
    if registered {
        let mut state = PersistedPushState::generate().expect("state");
        state.target = Some(PushTarget {
            relay_url: "https://127.0.0.1:1".into(),
            relay_device_id: "dev_1".into(),
            sealing_public_key: [9; 32],
            home_id: "home-id-1".into(),
            owner_device_id: None,
        });
        state.save_atomic(&root.join(PUSH_ALERTS_FILENAME)).expect("save");
    }
    let config = SyncHomeConfig::new(root.to_path_buf(), "node-home-notify", "Home")
        .with_port(0)
        .with_tailnet_ips(Vec::new());
    app.sync.disable_home_tailscale_probe_for_test();
    let home = SyncHomeService::start(config).expect("home");
    app.attach_sync_home_service(Arc::new(Mutex::new(home)));
}

fn code(outcome: Option<NotifyOutcome>) -> String {
    let outcome = outcome.expect("answer");
    assert!(!outcome.accepted);
    outcome.code.expect("code")
}

#[test]
fn notify_requests_that_cannot_reach_the_person_get_a_typed_refusal_and_keep_no_message() {
    let (_tmp, mut app) = test_app();
    let agent = add_panel(&mut app, PanelKind::Codex);
    let shell = add_panel(&mut app, PanelKind::Shell);
    let good = request(&app, agent, "Look");

    let mut other_host = good.clone();
    other_host.host_instance = "other-host".into();
    assert_eq!(code(app.apply_notify_request(&other_host)), "wrong_host");
    let mut expired = good.clone();
    expired.deadline_at_millis = manifest::now_millis() - 1;
    assert_eq!(code(app.apply_notify_request(&expired)), "request_expired");
    let empty = request(&app, agent, " \n");
    assert_eq!(code(app.apply_notify_request(&empty)), "empty_message");
    let from_shell = request(&app, shell, "Look");
    assert_eq!(code(app.apply_notify_request(&from_shell)), "caller_not_agent_panel");
    assert_eq!(code(app.apply_notify_request(&good)), "no_home");

    let root = tempfile::tempdir().expect("home root");
    attach_home(&mut app, root.path(), false);
    assert_eq!(code(app.apply_notify_request(&good)), "no_device");
    app.sync.set_test_mirror(agent);
    assert_eq!(code(app.apply_notify_request(&good)), "caller_not_agent_panel");
    assert_eq!((app.agent_notice_stamp(), app.collect_agent_notices().len()), (0, 0));
}

#[test]
fn an_accepted_notify_message_reaches_the_alerts_of_the_home_one_time_with_its_panel() {
    let (_tmp, mut app) = test_app();
    let agent = add_panel(&mut app, PanelKind::Agy);
    let root = tempfile::tempdir().expect("home root");
    attach_home(&mut app, root.path(), true);

    let first = request(&app, agent, "Approve the login\non your phone");
    {
        let home = Arc::clone(app.sync.home_for_notices().expect("home"));
        let _busy = home.lock().expect("home lock");
        assert_eq!(
            app.apply_notify_request(&first),
            None,
            "a busy home gives no answer yet"
        );
    }
    assert_eq!(app.apply_notify_request(&first), Some(NotifyOutcome::accepted()));
    let stamp = app.agent_notice_stamp();
    assert_ne!(stamp, 0);
    let inputs = app.collect_agent_notices();
    assert_eq!(inputs.len(), 1);
    assert_eq!(
        (inputs[0].call_id.as_str(), inputs[0].text.as_str()),
        (first.request_id.as_str(), "Approve the login on your phone")
    );
    assert_eq!(inputs[0].panel_label, "Board agent");
    assert_eq!(inputs[0].workspace_label.as_deref(), Some("example/board"));

    let newer = request(&app, agent, "The build is ready");
    assert_eq!(app.apply_notify_request(&newer), Some(NotifyOutcome::accepted()));
    assert_ne!(app.agent_notice_stamp(), stamp);
    assert_eq!(app.collect_agent_notices().len(), 1, "a panel keeps its newest message");

    let store = root.path().join(PUSH_ALERTS_FILENAME);
    let deadline = Instant::now() + TIMEOUT;
    loop {
        app.sync_push_alerts(&egui::Context::default());
        let stored = std::fs::read_to_string(&store).expect("store");
        assert!(!stored.contains("build is ready"), "no text on disk");
        if stored.contains(&newer.request_id) {
            break;
        }
        assert!(Instant::now() < deadline, "the home did not take the message");
        std::thread::sleep(Duration::from_millis(20));
    }

    let now = u64::try_from(manifest::now_millis()).expect("clock") / 1_000;
    let home = Arc::clone(app.sync.home_for_notices().expect("home"));
    home.lock().expect("home lock").record_local_input(now);
    assert_eq!(code(app.apply_notify_request(&first)), "person_at_home");
}

#[test]
fn old_notify_messages_go_away_when_a_new_one_comes() {
    let message = |call: &str, sent_at| AgentNotice {
        call: call.into(),
        text: "Look".into(),
        sent_at,
    };
    let mut state = NotifyClaimState::default();
    state.keep("a".into(), message("1", 1_000));
    state.keep("b".into(), message("2", 1_000 + NOTICE_FRESH_SECS));
    assert_eq!(state.messages.len(), 2);
    state.keep("c".into(), message("3", 1_001 + NOTICE_FRESH_SECS));
    assert!(!state.messages.contains_key("a"));
    assert_eq!(state.messages.len(), 2);
}

#[test]
fn a_queued_notify_request_wakes_the_host_and_gets_its_answer() {
    let (_tmp, mut app) = test_app();
    let agent = add_panel(&mut app, PanelKind::Codex);
    app.settle_browser_host_io();
    let (ctx, wakes) = wake_counter();
    app.browser_create_host.io.wake_with(&ctx);
    let root = tempfile::tempdir().expect("queue root");
    app.drain_notify_requests(&ctx, Some(root.path()));
    app.settle_browser_host_io();
    assert_eq!(wakes.load(Ordering::Relaxed), 0, "an empty queue wakes nothing");

    let actor = request(&app, agent, "Look").actor;
    let identity = AgentIdentity::new(&actor, Some(manifest::host_instance()));
    let input = NotifyInput { message: "Look".into() };
    let queued = notify::enqueue_at(root.path(), identity, input, TIMEOUT).expect("enqueue");
    app.notify_claim.work.force_gates_due();
    app.drain_notify_requests(&ctx, Some(root.path()));
    assert!(app.device_claims_outstanding());
    app.settle_browser_host_io();
    assert!(wakes.load(Ordering::Relaxed) >= 1);
    assert!(app.drain_notify_requests(&ctx, Some(root.path())));
    app.settle_browser_host_io();
    let outcome = notify::take_result_at(root.path(), &queued).expect("result");
    assert_eq!(code(outcome), "no_home");
    assert!(!app.notify_claim.outstanding());
}
