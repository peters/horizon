//! Startup settle window and restart behavior for plain-text agent question alerts.

use super::*;
use crate::agent_work::sync_why::plain_question_prompt_id;
use crate::push_alerts::{PlainQuestion, QUESTION_ALERT_DELAY_SECS, plain_question_asks_hash};

fn plain_input(qid: &str, panel_id: &str, text: &str) -> PromptInput {
    PromptInput {
        prompt_id: plain_question_prompt_id(qid, panel_id).expect("valid prompt id"),
        panel_id: panel_id.to_owned(),
        panel_label: "Board task".to_owned(),
        workspace_label: Some("example/board".to_owned()),
        kind: PromptKindLabel::Question,
        question: Some(PlainQuestion {
            id: qid.to_owned(),
            text: text.to_owned(),
            asks: plain_question_asks_hash(1, "Check example/board"),
        }),
    }
}

fn new_engine(path: PathBuf, tx: MockTransport) -> RuntimeEngine<MockBroadcaster, MockTransport> {
    RuntimeEngine::load_or_init(path, "home-1".into(), MockBroadcaster::new(&[]), tx).expect("init")
}

#[test]
fn start_settle_keeps_missing_stored_mutes_unknown_and_waits_for_list_on_due_question() {
    let stop = AtomicBool::new(false);

    // 1. Stored question missing at second 5 stays, and is resolved at second 91.
    let dir = tempdir().expect("dir 1");
    let path = dir.path().join(PUSH_ALERTS_FILENAME);
    let stored_q = plain_input("aaaaaaaaaaaaaaaa", "panel-1", "Merge #10?");
    {
        let mut engine = new_engine(path.clone(), MockTransport::new());
        engine.handle_register(sample_register(None), OWNER);
        engine.step(1_000, None, None, Vec::new(), &stop);
        engine.step(1_100, None, Some(vec![stored_q]), Vec::new(), &stop);
        engine.step(1_100 + QUESTION_ALERT_DELAY_SECS, None, None, Vec::new(), &stop);
        assert_eq!(engine.wire_state().unhandled.len(), 1);
    }
    let tx = MockTransport::new();
    let mut engine = new_engine(path, tx.clone());
    engine.step(2_000, None, None, Vec::new(), &stop);
    engine.step(2_005, None, Some(Vec::new()), Vec::new(), &stop);
    assert_eq!((engine.wire_state().unhandled.len(), tx.sent_count()), (1, 0));
    engine.step(2_091, None, None, Vec::new(), &stop);
    assert!(engine.wire_state().unhandled.is_empty());
    assert_eq!(tx.sent_bodies()[0]["remove"], true);

    // 2. Unknown question at second 5 never alerts (also at 500); unknown question at second 91 does.
    let dir2 = tempdir().expect("dir 2");
    let tx2 = MockTransport::new();
    let mut engine2 = new_engine(dir2.path().join(PUSH_ALERTS_FILENAME), tx2.clone());
    engine2.handle_register(sample_register(None), OWNER);
    let old_q = plain_input("bbbbbbbbbbbbbbbb", "panel-1", "Old question?");
    let new_q = plain_input("cccccccccccccccc", "panel-2", "New question?");
    engine2.step(3_000, None, None, Vec::new(), &stop);
    engine2.step(3_005, None, Some(vec![old_q.clone()]), Vec::new(), &stop);
    engine2.step(3_500, None, Some(vec![old_q.clone()]), Vec::new(), &stop);
    assert!(engine2.wire_state().unhandled.is_empty() && tx2.sent_count() == 0);
    engine2.step(3_501, None, Some(vec![old_q, new_q]), Vec::new(), &stop);
    assert_eq!(engine2.wire_state().unhandled.len(), 1);
    engine2.step(3_501 + QUESTION_ALERT_DELAY_SECS - 1, None, None, Vec::new(), &stop);
    assert_eq!(tx2.sent_count(), 0);
    engine2.step(3_501 + QUESTION_ALERT_DELAY_SECS, None, None, Vec::new(), &stop);
    assert_eq!(tx2.sent_count(), 1);

    // 3. Unknown question right at second 91 also alerts; stored due question waits for list and keeps push_id.
    let dir3 = tempdir().expect("dir 3");
    let path3 = dir3.path().join(PUSH_ALERTS_FILENAME);
    let due_q = plain_input("dddddddddddddddd", "panel-1", "Approve deploy?");
    let expected_push_id = {
        let mut s = PushAlertScheduler::new();
        s.record_prompt(due_q.clone(), 4_091, Presence::default())
            .expect("record");
        let sent = s.poll(4_091 + QUESTION_ALERT_DELAY_SECS, Presence::default());
        base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, sent[0].push_id)
    };
    {
        let mut engine3 = new_engine(path3.clone(), MockTransport::new());
        engine3.handle_register(sample_register(None), OWNER);
        engine3.step(4_000, None, None, Vec::new(), &stop);
        engine3.step(4_091, None, Some(vec![due_q.clone()]), Vec::new(), &stop);
        assert_eq!(engine3.wire_state().unhandled.len(), 1);
    }
    let tx3 = MockTransport::new();
    let mut restarted = new_engine(path3, tx3.clone());
    restarted.step(4_300, None, None, Vec::new(), &stop);
    assert_eq!(tx3.sent_count(), 0);
    restarted.step(4_305, None, Some(vec![due_q]), Vec::new(), &stop);
    let bodies = tx3.sent_bodies();
    assert_eq!(bodies.len(), 1);
    assert_eq!(bodies[0]["push_id"], expected_push_id);
}
