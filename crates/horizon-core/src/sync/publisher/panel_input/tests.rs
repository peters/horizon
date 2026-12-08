use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    BoardAction, BoardActionKind, BrowserAction, ClientInput, ClientInputPayload, ClosePanelAction, PromptAction,
    SetAgentModelAction,
};

use super::{HeldPanelInputs, Hold, MAX_HELD_PER_PANEL, MAX_HOLD};

fn change_for(panel: &str) -> BoardAction {
    BoardAction {
        action: Some(BoardActionKind::SetAgentModel(SetAgentModelAction {
            panel_id: panel.into(),
            model_id: "model-a".into(),
            effort: "high".into(),
        })),
    }
}

fn input(panel: &str, seq: u64, payload: ClientInputPayload) -> ClientInput {
    ClientInput {
        device_id: "away-1".into(),
        input_seq: seq,
        target_node_id: "home".into(),
        target_panel_id: panel.into(),
        payload: Some(payload),
        ..Default::default()
    }
}

fn text(panel: &str, seq: u64) -> ClientInput {
    input(
        panel,
        seq,
        ClientInputPayload::RawBytes(format!("line {seq}\n").into_bytes()),
    )
}

fn seqs(held: &[super::HeldInput]) -> Vec<u64> {
    held.iter().map(|h| h.input.input_seq).collect()
}

fn held(hold: &Hold) -> bool {
    matches!(hold, Hold::Held)
}

#[test]
fn input_for_a_panel_without_a_model_change_is_delivered_at_once() {
    let mut inputs = HeldPanelInputs::default();
    inputs.begin(("away-1".into(), 1), &change_for("p-other"), Instant::now());
    assert!(matches!(inputs.try_hold(text("p-1", 2), 10), Hold::Deliver(_)));
    let close = BoardAction {
        action: Some(BoardActionKind::ClosePanel(ClosePanelAction { panel_id: "p-1".into() })),
    };
    inputs.begin(("away-1".into(), 3), &close, Instant::now());
    assert!(matches!(inputs.try_hold(text("p-1", 4), 10), Hold::Deliver(_)));
}

#[test]
fn text_and_prompt_answers_wait_for_the_model_change_and_come_back_in_order() {
    let mut inputs = HeldPanelInputs::default();
    let key = ("away-1".to_string(), 1);
    inputs.begin(key.clone(), &change_for("p-1"), Instant::now());
    assert!(held(&inputs.try_hold(text("p-1", 2), 100)));
    let answer = input("p-1", 3, ClientInputPayload::PromptAction(PromptAction::default()));
    assert!(held(&inputs.try_hold(answer, 101)));
    assert!(held(&inputs.try_hold(text("p-1", 4), 102)));
    let browser = input("p-1", 5, ClientInputPayload::BrowserAction(BrowserAction::default()));
    assert!(matches!(inputs.try_hold(browser, 103), Hold::Deliver(_)));

    let released = inputs.finish(&key);
    assert_eq!(seqs(&released), [2, 3, 4]);
    assert_eq!(released[0].received_at_ms, 100);
    assert!(matches!(inputs.try_hold(text("p-1", 6), 104), Hold::Deliver(_)));
    assert!(inputs.finish(&key).is_empty());
}

#[test]
fn a_second_copy_of_a_held_input_is_dropped() {
    let mut inputs = HeldPanelInputs::default();
    let key = ("away-1".to_string(), 1);
    inputs.begin(key.clone(), &change_for("p-1"), Instant::now());
    assert!(held(&inputs.try_hold(text("p-1", 2), 100)));
    assert!(held(&inputs.try_hold(text("p-1", 2), 200)));
    assert_eq!(seqs(&inputs.finish(&key)), [2]);
}

#[test]
fn input_stays_held_until_the_last_model_change_of_its_panel_ends() {
    let mut inputs = HeldPanelInputs::default();
    let (first, second) = (("away-1".to_string(), 1), ("away-2".to_string(), 1));
    inputs.begin(first.clone(), &change_for("p-1"), Instant::now());
    inputs.begin(second.clone(), &change_for("p-1"), Instant::now());
    assert!(held(&inputs.try_hold(text("p-1", 2), 100)));
    assert!(inputs.finish(&first).is_empty());
    assert_eq!(seqs(&inputs.finish(&second)), [2]);
}

#[test]
fn a_full_panel_queue_refuses_more_input_and_other_panels_are_not_affected() {
    let mut inputs = HeldPanelInputs::default();
    let key = ("away-1".to_string(), 1);
    inputs.begin(key.clone(), &change_for("p-1"), Instant::now());
    for seq in 0..MAX_HELD_PER_PANEL as u64 {
        assert!(held(&inputs.try_hold(text("p-1", 10 + seq), 100)));
    }
    assert!(matches!(inputs.try_hold(text("p-1", 999), 100), Hold::Full(_)));
    assert!(matches!(inputs.try_hold(text("p-2", 1000), 100), Hold::Deliver(_)));
    assert_eq!(inputs.finish(&key).len(), MAX_HELD_PER_PANEL);
}

#[test]
fn a_model_change_without_an_outcome_releases_its_input_after_the_hold_limit() {
    let mut inputs = HeldPanelInputs::default();
    let start = Instant::now();
    inputs.begin(("away-1".into(), 1), &change_for("p-1"), start);
    assert!(held(&inputs.try_hold(text("p-1", 2), 100)));
    assert!(
        inputs
            .take_overdue(start + MAX_HOLD.saturating_sub(Duration::from_millis(1)))
            .is_empty()
    );
    assert_eq!(seqs(&inputs.take_overdue(start + MAX_HOLD)), [2]);
    assert!(matches!(inputs.try_hold(text("p-1", 3), 100), Hold::Deliver(_)));
}
