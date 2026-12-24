use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use horizon_conversation::composer::{BRACKETED_PASTE_END, BRACKETED_PASTE_START, SUBMIT_ENTER_BYTES};
use horizon_sync_protocol::ClientInputPayload;

use super::super::tests::{change_for, held, input, text};
use super::super::{HeldPanelInputs, Hold, MAX_HELD_PER_PANEL, MAX_HOLD, PASTE_ENTER_GRACE};
use super::{HoldEntry, HomeInputHolds, MAX_USE, PanelInputHoldState};

const PANEL: &str = "p-1";

#[derive(Default)]
struct Home {
    inputs: HeldPanelInputs,
    holds: HomeInputHolds,
}

impl Home {
    fn ask(&mut self, panel: &str, now: Instant) -> Arc<HoldEntry> {
        let entry = self.holds.request(panel);
        self.settle(now);
        entry
    }

    fn settle(&mut self, now: Instant) {
        self.inputs.settle_holds(&self.holds, now);
    }

    fn release(&mut self, entry: &HoldEntry, now: Instant) {
        entry.is_released.store(true, Ordering::Release);
        self.settle(now);
    }

    fn send(&mut self, seq: u64, now: Instant) -> Hold {
        self.inputs.try_hold_at(text(PANEL, seq), now)
    }

    /// Write each input that is free now and return the sequences in the order of the writes.
    fn write_free(&mut self, now: Instant) -> Vec<u64> {
        std::iter::from_fn(|| {
            let next = self.inputs.pop_next_due_release(now)?;
            let _ = self.inputs.note_delivered(&next.input, now);
            Some(next.input.input_seq)
        })
        .collect()
    }
}

#[test]
fn input_waits_for_the_end_of_a_hold_and_comes_back_one_time_in_order() {
    let mut home = Home::default();
    let now = Instant::now();
    assert!(matches!(home.send(1, now), Hold::Deliver(_)));

    let hold = home.ask(PANEL, now);
    assert_eq!(hold.state_at(now), PanelInputHoldState::Active);
    assert!(held(&home.send(2, now)));
    assert!(held(&home.send(3, now)));
    assert!(held(&home.send(2, now)), "the hub sent the same input again");
    assert!(matches!(home.inputs.try_hold_at(text("p-2", 4), now), Hold::Deliver(_)));
    home.settle(now);
    assert!(home.write_free(now).is_empty());

    home.release(&hold, now);
    assert_eq!(home.write_free(now), [2, 3]);
    assert!(matches!(home.send(5, now), Hold::Deliver(_)));
    home.settle(now);
    assert!(home.write_free(now).is_empty());
    assert!(home.holds.entries_lock().is_empty());
}

#[test]
fn a_hold_waits_for_the_end_of_a_paste_and_for_its_enter() {
    let mut home = Home::default();
    let start = Instant::now();
    let raw = |seq, bytes: &[u8]| input(PANEL, seq, ClientInputPayload::RawBytes(bytes.to_vec()));
    let paste = raw(1, &[BRACKETED_PASTE_START, b"hello", BRACKETED_PASTE_END].concat());
    assert!(matches!(
        home.inputs.try_hold_at(paste.clone(), start),
        Hold::Deliver(_)
    ));
    let _ = home.inputs.note_delivered(&paste, start);

    let hold = home.ask(PANEL, start);
    assert_eq!(hold.state_at(start), PanelInputHoldState::Waiting);
    let later = start + Duration::from_millis(300);
    let enter = raw(2, SUBMIT_ENTER_BYTES);
    assert!(matches!(
        home.inputs.try_hold_at(enter.clone(), later),
        Hold::Deliver(_)
    ));
    let _ = home.inputs.note_delivered(&enter, later);
    home.settle(later);
    assert_eq!(hold.state_at(later), PanelInputHoldState::Active);
}

#[test]
fn a_paste_without_its_enter_does_not_block_a_hold_for_ever() {
    let mut home = Home::default();
    let start = Instant::now();
    let paste = input(
        PANEL,
        1,
        ClientInputPayload::RawBytes([BRACKETED_PASTE_START, b"hello", BRACKETED_PASTE_END].concat()),
    );
    let _ = home.inputs.note_delivered(&paste, start);
    let hold = home.ask(PANEL, start);
    assert_eq!(hold.state_at(start), PanelInputHoldState::Waiting);

    let end = start + PASTE_ENTER_GRACE;
    home.settle(end);
    assert_eq!(hold.state_at(end), PanelInputHoldState::Active);
}

#[test]
fn a_hold_waits_for_a_model_change_and_for_the_input_that_it_freed() {
    let mut home = Home::default();
    let now = Instant::now();
    let change = ("away-1".to_owned(), 1);
    home.inputs.begin(change.clone(), &change_for(PANEL), now);
    assert!(held(&home.send(2, now)));

    let hold = home.ask(PANEL, now);
    assert_eq!(hold.state_at(now), PanelInputHoldState::Waiting);
    home.inputs.finish_and_queue(&change, now);
    home.settle(now);
    assert_eq!(hold.state_at(now), PanelInputHoldState::Waiting);

    assert_eq!(home.write_free(now), [2]);
    home.settle(now);
    assert_eq!(hold.state_at(now), PanelInputHoldState::Active);
}

#[test]
fn a_model_change_that_arrives_during_a_hold_keeps_the_input_until_both_ended() {
    let mut home = Home::default();
    let now = Instant::now();
    let hold = home.ask(PANEL, now);
    // The number of the action is the number of the hold. The empty sender keeps the two apart.
    let change = ("away-1".to_owned(), hold.id);
    home.inputs.begin(change.clone(), &change_for(PANEL), now);
    assert!(held(&home.send(2, now)));

    home.release(&hold, now);
    assert!(home.write_free(now).is_empty());
    home.inputs.finish_and_queue(&change, now);
    assert_eq!(home.write_free(now), [2]);
}

#[test]
fn a_second_hold_of_one_panel_waits_for_the_first_and_for_its_input() {
    let mut home = Home::default();
    let now = Instant::now();
    let first = home.ask(PANEL, now);
    let second = home.ask(PANEL, now);
    assert_eq!(second.state_at(now), PanelInputHoldState::Waiting);
    assert!(held(&home.send(1, now)));

    home.release(&first, now);
    assert_eq!(second.state_at(now), PanelInputHoldState::Waiting);
    assert_eq!(home.write_free(now), [1]);
    home.settle(now);
    assert_eq!(second.state_at(now), PanelInputHoldState::Active);
}

#[test]
fn a_hold_that_is_dropped_before_the_grant_never_starts() {
    let mut home = Home::default();
    let now = Instant::now();
    let hold = home.holds.request(PANEL);
    home.release(&hold, now);
    assert!(matches!(home.send(1, now), Hold::Deliver(_)));
    assert!(home.holds.entries_lock().is_empty());
}

#[test]
fn the_owner_must_stop_before_the_time_limit_frees_the_input() {
    let mut home = Home::default();
    let start = Instant::now();
    let hold = home.ask(PANEL, start);
    assert!(held(&home.send(1, start)));

    let last_use = start + MAX_USE;
    assert_eq!(
        hold.state_at(last_use.checked_sub(Duration::from_millis(1)).expect("time")),
        PanelInputHoldState::Active
    );
    home.settle(last_use);
    assert_eq!(hold.state_at(last_use), PanelInputHoldState::Ended);
    assert!(home.write_free(last_use).is_empty(), "the input is not free yet");

    let end = start + MAX_HOLD;
    home.settle(end);
    assert_eq!(home.write_free(end), [1]);
    assert_eq!(hold.state_at(end), PanelInputHoldState::Ended);
    home.settle(end);
    assert!(
        matches!(home.send(2, end), Hold::Deliver(_)),
        "an ended hold does not start again"
    );
    home.release(&hold, end);
    assert!(home.write_free(end).is_empty());
}

#[test]
fn a_full_queue_refuses_more_input_and_keeps_the_rest() {
    let mut home = Home::default();
    let now = Instant::now();
    let hold = home.ask(PANEL, now);
    let last = u64::try_from(MAX_HELD_PER_PANEL).expect("small limit");
    for seq in 1..=last {
        assert!(held(&home.send(seq, now)));
    }
    assert!(matches!(home.send(last + 1, now), Hold::Full(_)));
    home.release(&hold, now);
    assert_eq!(home.write_free(now), (1..=last).collect::<Vec<_>>());
}
