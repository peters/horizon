use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    BoardAction, BoardActionKind, BrowserAction, ClientInput, ClientInputPayload, ClosePanelAction, PromptAction,
    QuestionReply, SetAgentModelAction,
};

use super::{HeldPanelInputs, Hold, InputTime, MAX_HELD_PER_PANEL, MAX_HOLD};

/// An input that the sender made at the moment it arrived.
fn sent(start: Instant, arrived: Instant) -> InputTime {
    let elapsed = arrived.duration_since(start).as_millis();
    InputTime {
        arrived,
        sent_at_ms: 1_000 + u64::try_from(elapsed).expect("short test time"),
    }
}

pub(super) fn change_for(panel: &str) -> BoardAction {
    BoardAction {
        action: Some(BoardActionKind::SetAgentModel(SetAgentModelAction {
            panel_id: panel.into(),
            model_id: "model-a".into(),
            effort: "high".into(),
            ..Default::default()
        })),
    }
}

pub(super) fn input(panel: &str, seq: u64, payload: ClientInputPayload) -> ClientInput {
    ClientInput {
        device_id: "away-1".into(),
        input_seq: seq,
        target_node_id: "home".into(),
        target_panel_id: panel.into(),
        payload: Some(payload),
        ..Default::default()
    }
}

pub(super) fn text(panel: &str, seq: u64) -> ClientInput {
    input(
        panel,
        seq,
        ClientInputPayload::RawBytes(format!("line {seq}\n").into_bytes()),
    )
}

fn seqs(held: &[super::HeldInput]) -> Vec<u64> {
    held.iter().map(|h| h.input.input_seq).collect()
}

pub(super) fn held(hold: &Hold) -> bool {
    matches!(hold, Hold::Held)
}

#[test]
fn input_for_a_panel_without_a_model_change_is_delivered_at_once() {
    let mut inputs = HeldPanelInputs::default();
    inputs.begin(("away-1".into(), 1), &change_for("p-other"), Instant::now());
    assert!(matches!(inputs.try_hold(text("p-1", 2)), Hold::Deliver(_)));
    let close = BoardAction {
        action: Some(BoardActionKind::ClosePanel(ClosePanelAction { panel_id: "p-1".into() })),
    };
    inputs.begin(("away-1".into(), 3), &close, Instant::now());
    assert!(matches!(inputs.try_hold(text("p-1", 4)), Hold::Deliver(_)));
}

#[test]
fn text_and_prompt_answers_wait_for_the_model_change_and_come_back_in_order() {
    let mut inputs = HeldPanelInputs::default();
    let key = ("away-1".to_string(), 1);
    inputs.begin(key.clone(), &change_for("p-1"), Instant::now());
    assert!(held(&inputs.try_hold(text("p-1", 2))));
    let answer = input("p-1", 3, ClientInputPayload::PromptAction(PromptAction::default()));
    assert!(held(&inputs.try_hold(answer)));
    let reply = input(
        "p-1",
        4,
        ClientInputPayload::QuestionReply(QuestionReply {
            question_id: "0123456789abcdef".into(),
            text: "Yes".into(),
        }),
    );
    assert!(held(&inputs.try_hold(reply)));
    assert!(held(&inputs.try_hold(text("p-1", 5))));
    let browser = input("p-1", 6, ClientInputPayload::BrowserAction(BrowserAction::default()));
    assert!(matches!(inputs.try_hold(browser), Hold::Deliver(_)));

    let released = inputs.finish(&key);
    assert_eq!(seqs(&released), [2, 3, 4, 5]);
    assert!(matches!(inputs.try_hold(text("p-1", 7)), Hold::Deliver(_)));
    assert!(inputs.finish(&key).is_empty());
}

#[test]
fn a_second_copy_of_a_held_input_is_dropped() {
    let mut inputs = HeldPanelInputs::default();
    let key = ("away-1".to_string(), 1);
    inputs.begin(key.clone(), &change_for("p-1"), Instant::now());
    assert!(held(&inputs.try_hold(text("p-1", 2))));
    assert!(held(&inputs.try_hold(text("p-1", 2))));
    assert_eq!(seqs(&inputs.finish(&key)), [2]);
}

#[test]
fn input_stays_held_until_the_last_model_change_of_its_panel_ends() {
    let mut inputs = HeldPanelInputs::default();
    let (first, second) = (("away-1".to_string(), 1), ("away-2".to_string(), 1));
    inputs.begin(first.clone(), &change_for("p-1"), Instant::now());
    inputs.begin(second.clone(), &change_for("p-1"), Instant::now());
    assert!(held(&inputs.try_hold(text("p-1", 2))));
    assert!(inputs.finish(&first).is_empty());
    assert_eq!(seqs(&inputs.finish(&second)), [2]);
}

#[test]
fn a_full_panel_queue_refuses_more_input_and_other_panels_are_not_affected() {
    let mut inputs = HeldPanelInputs::default();
    let key = ("away-1".to_string(), 1);
    inputs.begin(key.clone(), &change_for("p-1"), Instant::now());
    for seq in 0..MAX_HELD_PER_PANEL as u64 {
        assert!(held(&inputs.try_hold(text("p-1", 10 + seq))));
    }
    assert!(matches!(inputs.try_hold(text("p-1", 999)), Hold::Full(_)));
    assert!(matches!(inputs.try_hold(text("p-2", 1000)), Hold::Deliver(_)));
    assert_eq!(inputs.finish(&key).len(), MAX_HELD_PER_PANEL);
}

#[test]
fn a_model_change_without_an_outcome_releases_its_input_after_the_hold_limit() {
    let mut inputs = HeldPanelInputs::default();
    let start = Instant::now();
    inputs.begin(("away-1".into(), 1), &change_for("p-1"), start);
    assert!(held(&inputs.try_hold(text("p-1", 2))));
    assert!(
        inputs
            .take_overdue(start + MAX_HOLD.saturating_sub(Duration::from_millis(1)))
            .is_empty()
    );
    assert_eq!(seqs(&inputs.take_overdue(start + MAX_HOLD)), [2]);
    assert!(matches!(inputs.try_hold(text("p-1", 3)), Hold::Deliver(_)));
}

#[test]
fn held_composer_paste_and_enter_release_in_order_with_enter_delay_and_no_reordering() {
    use horizon_conversation::composer::{
        BRACKETED_PASTE_END, BRACKETED_PASTE_START, PROMPT_SUBMIT_ENTER_DELAY, SUBMIT_ENTER_BYTES,
    };

    let mut inputs = HeldPanelInputs::default();
    let t0 = Instant::now();
    let key = ("away-1".to_string(), 1);
    inputs.begin(key.clone(), &change_for("p-1"), t0);

    let mut chunk1 = BRACKETED_PASTE_START.to_vec();
    chunk1.extend_from_slice(b"first part ");
    let mut chunk2 = b"second part".to_vec();
    chunk2.extend_from_slice(BRACKETED_PASTE_END);

    assert!(held(&inputs.try_hold_at(
        input("p-1", 2, ClientInputPayload::RawBytes(chunk1)),
        t0 + Duration::from_millis(10)
    )));
    assert!(held(&inputs.try_hold_at(
        input("p-1", 3, ClientInputPayload::RawBytes(chunk2)),
        t0 + Duration::from_millis(12)
    )));
    assert!(held(&inputs.try_hold_at(
        input("p-1", 4, ClientInputPayload::RawBytes(SUBMIT_ENTER_BYTES.to_vec())),
        t0 + Duration::from_millis(260)
    )));
    assert!(held(
        &inputs.try_hold_at(text("p-1", 5), t0 + Duration::from_millis(300))
    ));

    let release_t = t0 + Duration::from_millis(500);
    inputs.finish_and_queue(&key, release_t);

    // Paste chunks pop immediately in order; Enter and anything behind it wait PROMPT_SUBMIT_ENTER_DELAY.
    let p1 = inputs.pop_next_due_release(release_t).expect("chunk1");
    assert_eq!(p1.input.input_seq, 2);
    let _ = inputs.note_delivered(&p1.input, release_t);

    let p2 = inputs.pop_next_due_release(release_t).expect("chunk2");
    assert_eq!(p2.input.input_seq, 3);
    let _ = inputs.note_delivered(&p2.input, release_t);

    assert!(
        inputs
            .pop_next_due_release(release_t + PROMPT_SUBMIT_ENTER_DELAY.saturating_sub(Duration::from_millis(1)))
            .is_none(),
        "delayed Enter must wait PROMPT_SUBMIT_ENTER_DELAY after bracketed paste end"
    );

    // A new input arriving during the Enter delay must queue behind Enter, never jump ahead.
    assert!(held(
        &inputs.try_hold_at(text("p-1", 6), release_t + Duration::from_millis(100))
    ));
    assert!(
        inputs
            .pop_next_due_release(release_t + Duration::from_millis(100))
            .is_none()
    );

    let enter_t = release_t + PROMPT_SUBMIT_ENTER_DELAY;
    let p3 = inputs.pop_next_due_release(enter_t).expect("enter");
    assert_eq!(p3.input.input_seq, 4);
    let _ = inputs.note_delivered(&p3.input, enter_t);

    let p4 = inputs.pop_next_due_release(enter_t).expect("after");
    assert_eq!(p4.input.input_seq, 5);
    let p5 = inputs.pop_next_due_release(enter_t).expect("late");
    assert_eq!(p5.input.input_seq, 6);
    assert!(inputs.pop_next_due_release(enter_t).is_none());
}

#[test]
fn hold_starting_between_paste_and_delayed_enter_does_not_split_them() {
    use horizon_conversation::composer::{
        BRACKETED_PASTE_END, BRACKETED_PASTE_START, PROMPT_SUBMIT_ENTER_DELAY, SUBMIT_ENTER_BYTES,
    };

    let mut inputs = HeldPanelInputs::default();
    let t0 = Instant::now();

    let mut paste = BRACKETED_PASTE_START.to_vec();
    paste.extend_from_slice(b"hello agent");
    paste.extend_from_slice(BRACKETED_PASTE_END);
    let paste_in = input("p-1", 1, ClientInputPayload::RawBytes(paste));
    assert!(matches!(inputs.try_hold_at(paste_in.clone(), t0), Hold::Deliver(_)));
    assert!(inputs.note_delivered(&paste_in, t0).is_empty());

    // A SetAgentModel arrives between paste and its delayed Enter: it is deferred until Enter lands.
    let model_key = ("away-1".to_string(), 2);
    let model_item = crate::sync::SyncInboundBoardAction {
        device_id: "away-1".into(),
        input_seq: 2,
        action: change_for("p-1"),
    };
    assert!(
        inputs
            .begin_or_defer(model_key.clone(), model_item, 999_999, t0 + Duration::from_millis(50))
            .is_none()
    );
    assert_eq!(inputs.deferred_board_actions_len(), 1);

    // An unrelated input sent after SetAgentModel is still held.
    assert!(held(
        &inputs.try_hold_at(text("p-1", 3), t0 + Duration::from_millis(100))
    ));

    // The paste's delayed Enter arrives and is delivered immediately (not split behind SetAgentModel).
    let enter_t = t0 + PROMPT_SUBMIT_ENTER_DELAY;
    let enter_in = input("p-1", 4, ClientInputPayload::RawBytes(SUBMIT_ENTER_BYTES.to_vec()));
    assert!(matches!(
        inputs.try_hold_at(enter_in.clone(), enter_t),
        Hold::Deliver(_)
    ));
    let ready_actions = inputs.note_delivered(&enter_in, enter_t);
    assert_eq!(ready_actions.len(), 1);
    assert_eq!(ready_actions[0].0.input_seq, 2);
    assert_eq!(inputs.deferred_board_actions_len(), 0);

    // Unrelated input stays held until SetAgentModel finishes.
    assert_eq!(seqs(&inputs.finish(&model_key)), [3]);
}

#[test]
fn paste_without_enter_releases_deferred_model_change_after_grace() {
    use horizon_conversation::composer::{BRACKETED_PASTE_END, BRACKETED_PASTE_START};

    let mut inputs = HeldPanelInputs::default();
    let t0 = Instant::now();
    let mut paste = BRACKETED_PASTE_START.to_vec();
    paste.extend_from_slice(b"no enter");
    paste.extend_from_slice(BRACKETED_PASTE_END);
    let paste_in = input("p-1", 1, ClientInputPayload::RawBytes(paste));
    assert!(inputs.note_delivered(&paste_in, t0).is_empty());

    let model_item = crate::sync::SyncInboundBoardAction {
        device_id: "away-1".into(),
        input_seq: 2,
        action: change_for("p-1"),
    };
    assert!(
        inputs
            .begin_or_defer(
                ("away-1".into(), 2),
                model_item,
                999_999,
                t0 + Duration::from_millis(20)
            )
            .is_none()
    );
    assert!(
        inputs
            .take_ready_board_actions(t0 + super::PASTE_ENTER_GRACE.saturating_sub(Duration::from_millis(1)))
            .is_empty()
    );
    let ready = inputs.take_ready_board_actions(t0 + super::PASTE_ENTER_GRACE);
    assert_eq!(ready.len(), 1);
    assert_eq!(ready[0].0.input_seq, 2);
}

#[test]
fn held_paste_enter_delay_measures_from_actual_write_not_pop_time() {
    use horizon_conversation::composer::{
        BRACKETED_PASTE_END, BRACKETED_PASTE_START, PROMPT_SUBMIT_ENTER_DELAY, SUBMIT_ENTER_BYTES,
    };

    let mut inputs = HeldPanelInputs::default();
    let t0 = Instant::now();
    let key = ("away-1".to_string(), 1);
    inputs.begin(key.clone(), &change_for("p-1"), t0);

    let mut paste = BRACKETED_PASTE_START.to_vec();
    paste.extend_from_slice(b"held payload");
    paste.extend_from_slice(BRACKETED_PASTE_END);

    assert!(held(&inputs.try_hold_at(
        input("p-1", 2, ClientInputPayload::RawBytes(paste)),
        t0 + Duration::from_millis(10)
    )));
    assert!(held(&inputs.try_hold_at(
        input("p-1", 3, ClientInputPayload::RawBytes(SUBMIT_ENTER_BYTES.to_vec())),
        t0 + Duration::from_millis(20)
    )));

    let pop_t = t0 + Duration::from_millis(100);
    inputs.finish_and_queue(&key, pop_t);

    // Pop paste at `pop_t`, then simulate a slow PTY write completing 100 ms later at `written_t`.
    let popped = inputs.pop_next_due_release(pop_t).expect("paste");
    assert_eq!(popped.input.input_seq, 2);
    let written_t = pop_t + Duration::from_millis(100);
    let _ = inputs.note_delivered(&popped.input, written_t);

    // Enter must NOT be due at `pop_t + PROMPT_SUBMIT_ENTER_DELAY` or even 1 ms before `written_t + delay`.
    assert!(
        inputs.pop_next_due_release(pop_t + PROMPT_SUBMIT_ENTER_DELAY).is_none(),
        "Enter delay must be anchored to the actual paste write instant, not the earlier pop instant"
    );
    assert!(
        inputs
            .pop_next_due_release(written_t + PROMPT_SUBMIT_ENTER_DELAY.saturating_sub(Duration::from_millis(1)))
            .is_none(),
        "Enter must wait the full PROMPT_SUBMIT_ENTER_DELAY after the paste write completes"
    );

    let enter_t = written_t + PROMPT_SUBMIT_ENTER_DELAY;
    assert_eq!(inputs.next_wake(), Some(enter_t));
    let enter = inputs.pop_next_due_release(enter_t).expect("enter");
    assert_eq!(enter.input.input_seq, 3);
}

#[test]
fn refused_paste_pairs_with_enter_within_grace_and_expires_after_grace() {
    use horizon_conversation::composer::{BRACKETED_PASTE_END, BRACKETED_PASTE_START, SUBMIT_ENTER_BYTES};

    let mut inputs = HeldPanelInputs::default();
    let t0 = Instant::now();
    let mut paste = BRACKETED_PASTE_START.to_vec();
    paste.extend_from_slice(b"rm -rf /");
    paste.extend_from_slice(BRACKETED_PASTE_END);

    assert!(inputs.is_composer_paste_input("p-1", "away-1", &paste, t0));
    inputs.record_refused_paste("p-1", "away-1", &paste, "permission open".into(), sent(t0, t0));

    // Paired Enter from the same device within PASTE_ENTER_GRACE is refused.
    assert_eq!(
        inputs.check_refused_paste_continuation(
            "p-1",
            "away-1",
            SUBMIT_ENTER_BYTES,
            sent(
                t0,
                t0 + super::PASTE_ENTER_GRACE.saturating_sub(Duration::from_millis(1))
            ),
        ),
        Some("permission open".into())
    );
    // A subsequent bare Enter after the paired Enter was consumed passes.
    assert_eq!(
        inputs.check_refused_paste_continuation(
            "p-1",
            "away-1",
            SUBMIT_ENTER_BYTES,
            sent(
                t0,
                t0 + super::PASTE_ENTER_GRACE.saturating_sub(Duration::from_millis(1))
            ),
        ),
        None
    );

    // Record another refused paste; after PASTE_ENTER_GRACE expires, bare Enter passes as normal.
    inputs.record_refused_paste("p-1", "away-1", &paste, "permission open".into(), sent(t0, t0));
    // Another device's bare Enter is unaffected while away-1's refused paste is pending.
    assert_eq!(
        inputs.check_refused_paste_continuation(
            "p-1",
            "away-2",
            SUBMIT_ENTER_BYTES,
            sent(t0, t0 + Duration::from_millis(50))
        ),
        None
    );
    // After grace expires, away-1's Enter is treated as a normal Enter.
    assert_eq!(
        inputs.check_refused_paste_continuation(
            "p-1",
            "away-1",
            SUBMIT_ENTER_BYTES,
            sent(t0, t0 + super::PASTE_ENTER_GRACE)
        ),
        None
    );
}

#[test]
fn refused_chunked_paste_including_split_end_marker_refuses_all_chunks_and_enter() {
    use horizon_conversation::composer::{BRACKETED_PASTE_START, SUBMIT_ENTER_BYTES};

    let mut inputs = HeldPanelInputs::default();
    let t0 = Instant::now();
    let mut chunk1 = BRACKETED_PASTE_START.to_vec();
    chunk1.extend_from_slice(b"first ");
    let chunk2 = b"second \x1b[20";
    let chunk3 = b"1~";

    assert!(inputs.is_composer_paste_input("p-1", "away-1", &chunk1, t0));
    inputs.record_refused_paste("p-1", "away-1", &chunk1, "permission open".into(), sent(t0, t0));

    assert_eq!(
        inputs.check_refused_paste_continuation("p-1", "away-1", chunk2, sent(t0, t0 + Duration::from_millis(10))),
        Some("permission open".into())
    );
    assert_eq!(
        inputs.check_refused_paste_continuation("p-1", "away-1", chunk3, sent(t0, t0 + Duration::from_millis(20))),
        Some("permission open".into())
    );
    assert_eq!(
        inputs.check_refused_paste_continuation(
            "p-1",
            "away-1",
            SUBMIT_ENTER_BYTES,
            sent(t0, t0 + Duration::from_millis(270))
        ),
        Some("permission open".into())
    );
    // Bare Enter after the refused paste+Enter sequence completes passes.
    assert_eq!(
        inputs.check_refused_paste_continuation(
            "p-1",
            "away-1",
            SUBMIT_ENTER_BYTES,
            sent(t0, t0 + Duration::from_millis(280))
        ),
        None
    );
}

#[test]
fn inflight_paste_continuation_and_enter_are_classified_as_composer_submit() {
    use horizon_conversation::composer::{BRACKETED_PASTE_END, BRACKETED_PASTE_START, SUBMIT_ENTER_BYTES};

    let mut inputs = HeldPanelInputs::default();
    let t0 = Instant::now();

    // 1. In-flight paste started before prompt opened: continuation chunk is classified as composer paste.
    let mut start = BRACKETED_PASTE_START.to_vec();
    start.extend_from_slice(b"part one");
    let start_in = input("p-1", 1, ClientInputPayload::RawBytes(start));
    let _ = inputs.note_delivered(&start_in, t0);

    let mut end = b"part two".to_vec();
    end.extend_from_slice(BRACKETED_PASTE_END);
    assert!(inputs.is_composer_paste_input("p-1", "away-1", &end, t0 + Duration::from_millis(20)));
    assert!(!inputs.is_composer_paste_input("p-1", "away-2", &end, t0 + Duration::from_millis(20)));

    // Refusing the continuation chunk records AwaitingEnter so the follow-up Enter is also refused.
    inputs.record_refused_paste(
        "p-1",
        "away-1",
        &end,
        "permission open".into(),
        sent(t0, t0 + Duration::from_millis(20)),
    );
    assert_eq!(
        inputs.check_refused_paste_continuation(
            "p-1",
            "away-1",
            SUBMIT_ENTER_BYTES,
            sent(t0, t0 + Duration::from_millis(270))
        ),
        Some("permission open".into())
    );

    // 2. Full paste delivered before prompt opened: its delayed Enter is classified as composer submit.
    let mut full = BRACKETED_PASTE_START.to_vec();
    full.extend_from_slice(b"already pasted");
    full.extend_from_slice(BRACKETED_PASTE_END);
    let full_in = input("p-1", 2, ClientInputPayload::RawBytes(full));
    let _ = inputs.note_delivered(&full_in, t0 + Duration::from_millis(400));

    assert!(inputs.is_composer_paste_input("p-1", "away-1", SUBMIT_ENTER_BYTES, t0 + Duration::from_millis(650),));
    assert!(!inputs.is_composer_paste_input("p-1", "away-1", b"1", t0 + Duration::from_millis(650),));
    inputs.record_refused_paste(
        "p-1",
        "away-1",
        SUBMIT_ENTER_BYTES,
        "permission open".into(),
        sent(t0, t0 + Duration::from_millis(650)),
    );
    // Refusing the paired Enter clears active_pastes so a subsequent bare Enter passes.
    assert!(!inputs.is_composer_paste_input("p-1", "away-1", SUBMIT_ENTER_BYTES, t0 + Duration::from_millis(700),));
}

#[test]
fn a_refused_paste_keeps_the_enter_that_the_network_held_back() {
    let start = Instant::now();
    let refuse = |held: &mut HeldPanelInputs| {
        let paste = b"\x1b[200~message\x1b[201~".to_vec();
        held.record_refused_paste("p-1", "away-1", &paste, "permission open".into(), sent(start, start));
    };
    let enter = |held: &mut HeldPanelInputs, arrived_ms: u64, sent_at_ms: u64| {
        let time = InputTime {
            arrived: start + Duration::from_millis(arrived_ms),
            sent_at_ms: 1_000 + sent_at_ms,
        };
        held.check_refused_paste_continuation("p-1", "away-1", b"\r", time)
    };

    let mut held = HeldPanelInputs::default();
    refuse(&mut held);
    assert_eq!(enter(&mut held, 12_000, 250).as_deref(), Some("permission open"));
    assert_eq!(enter(&mut held, 12_010, 260), None, "one paste takes one Enter");

    refuse(&mut held);
    assert_eq!(enter(&mut held, 12_000, 11_900), None, "a later Enter is a new key");

    refuse(&mut held);
    // A device can write an input that lives 35 seconds, and the link can use all of them.
    assert_eq!(enter(&mut held, 35_000, 250).as_deref(), Some("permission open"));

    refuse(&mut held);
    assert_eq!(enter(&mut held, 60_000, 250), None, "the refusal is not kept for ever");
}
