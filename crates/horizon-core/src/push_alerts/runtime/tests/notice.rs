//! Runtime tests for the messages that an agent chose to send to the person.

use super::watch::{open_sealed, register_with_key};
use super::*;
use crate::push_alerts::{ALERTS_PER_HOUR, NOTICE_FRESH_SECS};

type TestEngine = RuntimeEngine<MockBroadcaster, MockTransport>;

fn notice(call: &str, panel: &str, text: &str, sent_at: u64) -> AgentNoticeInput {
    AgentNoticeInput {
        call_id: call.into(),
        panel_id: panel.into(),
        panel_label: "Agent\nOne".into(),
        workspace_label: Some("Main".into()),
        text: text.into(),
        sent_at,
    }
}

fn engine_at(path: &Path, present: &[&str]) -> (TestEngine, MockTransport) {
    let tx = MockTransport::new();
    let engine = RuntimeEngine::load_or_init(
        path.to_path_buf(),
        "home-1".into(),
        MockBroadcaster::new(present),
        tx.clone(),
    );
    (engine.expect("engine"), tx)
}

/// One pass of the worker.
fn pass(engine: &mut TestEngine, now: u64, input_at: Option<u64>, notices: Vec<AgentNoticeInput>) {
    engine.receive_notices(notices, now, input_at);
    engine.step(now, input_at, None, Vec::new(), &AtomicBool::new(false));
}

#[test]
fn a_notice_goes_out_at_once_with_its_sealed_text_also_while_the_device_is_present() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join(PUSH_ALERTS_FILENAME);
    let (mut engine, tx) = engine_at(&path, &[OWNER]);
    let (reg, priv_key, pub_key) = register_with_key(None);
    engine.handle_register(reg, OWNER);

    let text = "Approve the login\non your phone";
    pass(&mut engine, 1_000, None, vec![notice("t1", "panel-1", text, 999)]);
    let bodies = tx.sent_bodies();
    assert_eq!(bodies.len(), 1);
    assert_eq!((&bodies[0]["badge"], &bodies[0]["sound"]), (&0.into(), &true.into()));
    assert!(
        !bodies[0].to_string().contains("Approve"),
        "the relay cannot read the text"
    );
    let sealed = open_sealed(priv_key, &pub_key, &bodies[0]);
    assert_eq!(sealed.kind.as_deref(), Some("notice"));
    assert_eq!(sealed.panel_id.as_deref(), Some("panel-1"));
    assert_eq!(sealed.panel_label, "Agent One");
    assert_eq!(sealed.prompt_label, "Approve the login on your phone");
    assert_eq!(engine.wire_state().unhandled.len(), 0, "a notice is not an open prompt");

    // The list keeps the notice, and a restart reads the log again.
    pass(&mut engine, 1_001, None, vec![notice("t1", "panel-1", text, 999)]);
    assert_eq!(tx.sent_count(), 1);
    let stored = std::fs::read_to_string(&path).expect("store");
    assert!(stored.contains("t1") && !stored.contains("Approve"), "no text on disk");
    let (mut restarted, tx) = engine_at(&path, &[]);
    pass(&mut restarted, 1_010, None, vec![notice("t1", "panel-1", text, 999)]);
    assert_eq!(tx.sent_count(), 0);
}

#[test]
fn old_empty_and_invalid_notices_and_local_input_give_no_alert() {
    let dir = tempdir().expect("tempdir");
    let (mut engine, tx) = engine_at(&dir.path().join(PUSH_ALERTS_FILENAME), &[]);
    pass(
        &mut engine,
        10_000,
        None,
        vec![notice("t0", "panel-1", "No target", 10_000)],
    );
    assert!(engine.persisted.seen_notice_ids.is_empty(), "no target takes nothing");

    engine.handle_register(sample_register(None), OWNER);
    let edge = 10_000 - NOTICE_FRESH_SECS;
    let refused = vec![
        notice("t1", "panel-1", "Too old", edge - 1),
        notice("t2", "panel-2", " \n\t", 10_000),
        notice("", "panel-3", "No call", 10_000),
        notice("t4", "", "No panel", 10_000),
    ];
    pass(&mut engine, 10_000, None, refused);
    let at_home = vec![notice("t5", "panel-5", "The person is here", 10_000)];
    pass(&mut engine, 10_000, Some(10_000 - LOCAL_PRESENCE_SECS + 1), at_home);
    assert_eq!(tx.sent_count(), 0);

    pass(
        &mut engine,
        10_000,
        None,
        vec![notice("t6", "panel-6", "Just in time", edge)],
    );
    assert_eq!(tx.sent_count(), 1);
}

#[test]
fn quiet_hours_and_the_hourly_limit_hold_the_newest_notice_of_each_agent() {
    let dir = tempdir().expect("tempdir");
    let (mut engine, tx) = engine_at(&dir.path().join(PUSH_ALERTS_FILENAME), &[]);
    let quiet = WireQuietHours {
        enabled: true,
        start_minute: 0,
        end_minute: 60,
        timezone: "UTC".into(),
    };
    let (reg, priv_key, pub_key) = register_with_key(Some(quiet));
    engine.handle_register(reg, OWNER);
    let day = 86_400 * 100;
    let night = vec![
        notice("t1", "panel-1", "Build started", day + 1),
        notice("t2", "panel-1", "Build is ready", day + 2),
    ];
    pass(&mut engine, day + 3, None, night);
    pass(&mut engine, day + 3_599, None, Vec::new());
    assert_eq!(tx.sent_count(), 0);
    pass(&mut engine, day + 3_600, None, Vec::new());
    let bodies = tx.sent_bodies();
    assert_eq!(bodies.len(), 1);
    assert_eq!(
        open_sealed(priv_key, &pub_key, &bodies[0]).prompt_label,
        "Build is ready"
    );

    let start = day + 10_000;
    let burst = (0..=ALERTS_PER_HOUR).map(|n| notice(&format!("b{n}"), &format!("panel-b{n}"), "Look", start));
    pass(&mut engine, start, None, burst.collect());
    for second in 1..20 {
        pass(&mut engine, start + second, None, Vec::new());
    }
    assert_eq!(tx.sent_count(), 1 + ALERTS_PER_HOUR);
    pass(&mut engine, start + 3_601, None, Vec::new());
    assert_eq!(tx.sent_count(), 2 + ALERTS_PER_HOUR);
}

#[test]
fn a_cleared_target_drops_the_notices_that_wait() {
    let dir = tempdir().expect("tempdir");
    let (mut engine, tx) = engine_at(&dir.path().join(PUSH_ALERTS_FILENAME), &[]);
    engine.handle_register(sample_register(None), OWNER);
    engine.receive_notices(vec![notice("t1", "panel-1", "Look", 1_000)], 1_000, None);
    engine.handle_clear();
    pass(&mut engine, 1_000, None, Vec::new());
    engine.handle_register(sample_register(None), OTHER);
    pass(&mut engine, 1_001, None, Vec::new());
    assert_eq!(tx.sent_count(), 0);
}
